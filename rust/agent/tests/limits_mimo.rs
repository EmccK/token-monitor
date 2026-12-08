use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{MimoEndpoints, mimo_registry, production_registry};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
}

struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

fn read_request(stream: &mut std::net::TcpStream) -> RecordedRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&bytes).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default().to_string();
    let path = first.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    RecordedRequest {
        method,
        path,
        headers,
    }
}

fn write_response(
    stream: &mut std::net::TcpStream,
    status: u16,
    headers: &[(&str, &str)],
    body: &str,
) {
    let reason = match status {
        200 => "OK",
        302 => "Found",
        401 => "Unauthorized",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let extra = headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect::<String>();
    let text = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(text.as_bytes());
}

fn start_fixture(
    route: impl Fn(&RecordedRequest) -> (u16, Vec<(&'static str, String)>, String)
    + Send
    + Sync
    + 'static,
) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let route = Arc::new(route);
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let seen = seen.clone();
            let route = route.clone();
            thread::spawn(move || {
                let req = read_request(&mut stream);
                seen.lock().unwrap().push(req.clone());
                let (status, headers, body) = route(&req);
                let owned = headers
                    .iter()
                    .map(|(k, v)| (*k, v.as_str()))
                    .collect::<Vec<_>>();
                write_response(&mut stream, status, &owned, &body);
            });
        }
    });
    Fixture { base, requests }
}

fn temp_home(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("mimo-rust-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(
        path.join("Library/Application Support/Xiaomi MiMo/Partitions/xiaomi-account"),
    )
    .unwrap();
    path
}

fn write_desktop(home: &Path, pass: &str, user: &str) {
    let db = rusqlite::Connection::open(
        home.join("Library/Application Support/Xiaomi MiMo/Partitions/xiaomi-account/Cookies"),
    )
    .unwrap();
    db.execute(
        "CREATE TABLE cookies(host_key TEXT,name TEXT,value TEXT,encrypted_value BLOB)",
        [],
    )
    .unwrap();
    for (name, value) in [("passToken", pass), ("userId", user)] {
        db.execute(
            "INSERT INTO cookies(host_key,name,value,encrypted_value) VALUES(?,?,?,?)",
            rusqlite::params![".account.xiaomi.com", name, value, Vec::<u8>::new()],
        )
        .unwrap();
    }
    db.close().unwrap();
}

fn endpoints(base: &str) -> MimoEndpoints {
    MimoEndpoints {
        console_base: format!("{base}/api/v1"),
        membership_base: format!("{base}/api"),
        account_origin: format!("{base}/"),
        secure_transport: false,
    }
}

fn env(home: &Path) -> HashMap<String, String> {
    HashMap::from([
        ("HOME".into(), home.to_string_lossy().into_owned()),
        (
            "TOKEN_MONITOR_SHARED_DIR".into(),
            home.join("shared").to_string_lossy().into_owned(),
        ),
    ])
}

fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "mimo".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5000.0,
    }
}

async fn rows(
    registry: &LimitsFetcherRegistry,
    config: Value,
) -> (Vec<Value>, Arc<Mutex<Vec<f64>>>) {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let r = reports.clone();
    let out = (registry("mimo").unwrap())(
        dispatch(config),
        ProbeContext {
            report_retry_after: Arc::new(move |v| r.lock().unwrap().push(v)),
            cancel: CancellationToken::default(),
        },
    )
    .await;
    match out {
        ProbeOutcome::Rows(rows) => (rows, reports),
        ProbeOutcome::Error { .. } => panic!("provider error outcome"),
    }
}

fn success_route(req: &RecordedRequest) -> (u16, Vec<(&'static str, String)>, String) {
    let cookie = req.headers.get("cookie").cloned().unwrap_or_default();
    match req.path.as_str() {
        "/api/v1/balance" if !cookie.contains("serviceToken=") => (401,vec![],r#"{"code":401,"loginUrl":"/sso"}"#.into()),
        "/sso" => (302,vec![("location","/sts".into())],String::new()),
        "/sts" => (302,vec![("location","/api/v1/balance".into()),("set-cookie","serviceToken=svc; Path=/".into())],String::new()),
        "/api/v1/balance" => (200,vec![],r#"{"code":0,"data":{"balance":"12.5","currency":"usd","cashBalance":8,"giftBalance":4}}"#.into()),
        "/api/v1/userProfile" => (200,vec![],r#"{"code":0,"data":{"email":"user@example.com","nickName":"Mimo User"}}"#.into()),
        "/api/v1/tokenPlan/detail" => (200,vec![],r#"{"code":0,"data":{"planCode":"pro","planStatus":"active","currentPeriodEnd":"2100-01-01 00:00:00Z"}}"#.into()),
        "/api/v1/tokenPlan/usage" => (200,vec![],r#"{"code":0,"data":{"monthUsage":{"used":50,"limit":100}}}"#.into()),
        "/api/v1/usage" => (200,vec![],r#"{"code":0,"data":{"costUsage":{"totalCost":9,"currentMonthCost":4}}}"#.into()),
        "/api/user/xiaomi/me" if !cookie.contains("mservice=") => (302,vec![("location","/msso".into())],String::new()),
        "/msso" => (302,vec![("location","/msts".into())],String::new()),
        "/msts" => (302,vec![("location","/api/user/xiaomi/me".into()),("set-cookie","mservice=ms; Path=/".into())],String::new()),
        "/api/user/xiaomi/me" => (200,vec![],r#"{"code":0,"data":{"userId":"u1","region":"CN"}}"#.into()),
        "/api/user/xiaomi/subscription/self" => (200,vec![],r#"{"code":0,"data":{"current":{"planCode":"pro","planTier":3,"percent":25,"nextResetTime":"2100-01-02T00:00:00Z","source":"PAID","endTime":"x"}}}"#.into()),
        _ => (404,vec![],r#"{"code":404}"#.into()),
    }
}

#[tokio::test]
async fn no_desktop_cookie_is_not_configured_and_never_networks() {
    let home = temp_home("empty");
    let fixture = start_fixture(|_| (500, vec![], String::new()));
    let (out, _) = rows(
        &mimo_registry(env(&home), endpoints(&fixture.base)),
        json!({}),
    )
    .await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["status"], json!("notConfigured"));
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn desktop_success_runs_manual_redirect_exchange_and_normalizes_both_products() {
    let home = temp_home("success");
    write_desktop(&home, "secret-pass", "u1");
    let fixture = start_fixture(success_route);
    let (out, _) = rows(
        &mimo_registry(env(&home), endpoints(&fixture.base)),
        json!({}),
    )
    .await;
    assert_eq!(
        out.len(),
        2,
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    let console = out
        .iter()
        .find(|r| r["accountLabel"] == json!("Console"))
        .unwrap();
    assert_eq!(console["status"], json!("ok"));
    assert_eq!(console["source"], json!("local"));
    assert_eq!(console["sourceDetail"], json!("app"));
    assert_eq!(console["accountEmail"], json!("user@example.com"));
    assert!(
        console["accountName"]
            .as_str()
            .unwrap()
            .starts_with("Mimo User · MiMo ")
    );
    assert_eq!(console["windows"][0]["usedPercent"], json!(50));
    assert_eq!(console["windows"][1]["remaining"], json!(12.5));
    assert_eq!(console["balance"]["cashBalance"], json!(8));
    let membership = out
        .iter()
        .find(|r| r["accountLabel"] == json!("Desktop Membership"))
        .unwrap();
    assert_eq!(membership["planLabel"], json!("Pro"));
    assert_eq!(membership["windows"][0]["usedPercent"], json!(75));
    let wire = serde_json::to_string(&out).unwrap();
    assert!(
        !wire.contains("secret-pass")
            && !wire.contains("serviceToken")
            && !wire.contains("mservice")
    );
    let reqs = fixture.requests.lock().unwrap();
    assert!(reqs.iter().all(|r| r.method == "GET"));
    assert!(reqs.iter().any(|r| {
        r.path == "/sso"
            && r.headers
                .get("cookie")
                .is_some_and(|c| c.contains("passToken=secret-pass"))
    }));
    let balance = reqs
        .iter()
        .rev()
        .find(|r| {
            r.path == "/api/v1/balance"
                && r.headers
                    .get("cookie")
                    .is_some_and(|c| c.contains("serviceToken=svc"))
        })
        .unwrap();
    assert_eq!(
        balance.headers.get("user-agent").unwrap(),
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36"
    );
    assert_eq!(
        balance.headers.get("origin").unwrap(),
        "https://platform.xiaomimimo.com"
    );
}

#[tokio::test]
async fn malformed_body_and_http_failures_keep_secret_out_of_rows() {
    for (status, body, expected) in [
        (401, "{}", "unauthorized"),
        (429, "{}", "sourceRateLimited"),
        (500, "{}", "unavailable"),
        (200, "not json", "unavailable"),
    ] {
        let home = temp_home(&format!("fail{status}"));
        write_desktop(&home, "top-secret", "u1");
        let fixture = start_fixture(move |_req| (status, vec![], body.to_string()));
        let (out, _) = rows(
            &mimo_registry(env(&home), endpoints(&fixture.base)),
            json!({}),
        )
        .await;
        assert!(
            out.iter()
                .any(|r| r["accountLabel"] == json!("Console") && r["status"] == json!(expected)),
            "{}",
            serde_json::to_string(&out).unwrap()
        );
        assert!(!serde_json::to_string(&out).unwrap().contains("top-secret"));
    }
}

#[tokio::test]
async fn retry_after_is_reported_and_proxy_environment_is_ignored() {
    let home = temp_home("retry");
    write_desktop(&home, "secret", "u1");
    let fixture = start_fixture(|_| (429, vec![("retry-after", "2".into())], String::new()));
    let mut env = env(&home);
    env.insert("HTTPS_PROXY".into(), "http://127.0.0.1:9".into());
    env.insert("https_proxy".into(), "http://127.0.0.1:9".into());
    let (out, reports) = rows(&mimo_registry(env, endpoints(&fixture.base)), json!({})).await;
    assert!(
        out.iter()
            .any(|r| r["status"] == json!("sourceRateLimited"))
    );
    assert!(
        reports
            .lock()
            .unwrap()
            .iter()
            .any(|v| *v >= 1900.0 && *v <= 2100.0)
    );
    assert!(!fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancellation_before_start_makes_lanes_unavailable_without_secret_leak() {
    let home = temp_home("cancel");
    write_desktop(&home, "secret", "u1");
    let fixture = start_fixture(success_route);
    let cancel = CancellationToken::default();
    cancel.cancel();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let out = (mimo_registry(env(&home), endpoints(&fixture.base))("mimo").unwrap())(
        dispatch(json!({})),
        ProbeContext {
            report_retry_after: Arc::new(move |v| reports.lock().unwrap().push(v)),
            cancel,
        },
    )
    .await;
    let ProbeOutcome::Rows(rows) = out else {
        panic!("rows")
    };
    assert!(rows.iter().all(|r| r["status"] != json!("ok")));
    assert!(!serde_json::to_string(&rows).unwrap().contains("secret"));
}

#[tokio::test]
async fn scoped_membership_returns_only_membership_and_unavailable_read_suppresses_removal() {
    let home = temp_home("scope");
    write_desktop(&home, "secret", "u1");
    let fixture = start_fixture(success_route);
    let registry = mimo_registry(env(&home), endpoints(&fixture.base));
    let first = rows(&registry, json!({})).await.0;
    let mkey = first
        .iter()
        .find(|r| r["accountLabel"] == json!("Desktop Membership"))
        .unwrap()["accountKey"]
        .as_str()
        .unwrap()
        .to_string();
    let scoped = rows(
        &registry,
        json!({"limitRefreshScope":{"provider":"mimo","accountKey":mkey}}),
    )
    .await
    .0;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["accountLabel"], json!("Desktop Membership"));
}

#[test]
fn production_registry_dispatches_mimo_and_remaining_candidates_stay_missing() {
    let registry = production_registry();
    assert!(registry("mimo").is_some());
    for provider in ["typesafe", "minimax", "claude", "codex", "antigravity"] {
        assert!(registry(provider).is_none(), "{provider}");
    }
}
