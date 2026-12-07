use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{opencode_registry, registry_from_env};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone)]
struct Recorded {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}
struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
}
struct Answer {
    status: u16,
    body: String,
    retry_after: Option<&'static str>,
    location: Option<&'static str>,
    delay_ms: u64,
}
fn answer(status: u16, body: impl std::fmt::Display) -> Answer {
    Answer {
        status,
        body: body.to_string(),
        retry_after: None,
        location: None,
        delay_ms: 0,
    }
}
fn read_request(stream: &mut std::net::TcpStream) -> Recorded {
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
    let end = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..end]);
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut length = 0usize;
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((n, v)) = line.split_once(':') {
            let name = n.trim().to_ascii_lowercase();
            let value = v.trim().to_string();
            if name == "content-length" {
                length = value.parse().unwrap_or(0)
            }
            headers.insert(name, value);
        }
    }
    while bytes.len() < end + 4 + length {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let body =
        String::from_utf8_lossy(bytes.get(end + 4..end + 4 + length).unwrap_or(&[])).to_string();
    Recorded {
        method,
        path,
        headers,
        body,
    }
}
fn start_fixture(route: impl Fn(&Recorded) -> Answer + Send + Sync + 'static) -> Fixture {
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
                let request = read_request(&mut stream);
                seen.lock().unwrap().push(request.clone());
                let a = route(&request);
                if a.delay_ms > 0 {
                    thread::sleep(Duration::from_millis(a.delay_ms))
                }
                let retry = a
                    .retry_after
                    .map(|v| format!("retry-after: {v}\r\n"))
                    .unwrap_or_default();
                let location = a
                    .location
                    .map(|v| format!("location: {v}\r\n"))
                    .unwrap_or_default();
                let wire = format!(
                    "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}{}connection: close\r\n\r\n{}",
                    a.status,
                    a.body.len(),
                    retry,
                    location,
                    a.body
                );
                let _ = stream.write_all(wire.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}
fn registry(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    opencode_registry(env, fixture.base.clone())
}
fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "opencode".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5_000.0,
    }
}
async fn rows_with(
    reg: &LimitsFetcherRegistry,
    config: Value,
    cancel: CancellationToken,
    reports: Arc<Mutex<Vec<f64>>>,
) -> Vec<Value> {
    let outcome = reg("opencode").unwrap()(
        dispatch(config),
        ProbeContext {
            report_retry_after: Arc::new(move |v| reports.lock().unwrap().push(v)),
            cancel,
        },
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    rows
}
async fn rows(
    reg: &LimitsFetcherRegistry,
    config: Value,
    reports: Arc<Mutex<Vec<f64>>>,
) -> Vec<Value> {
    rows_with(reg, config, CancellationToken::default(), reports).await
}
async fn row(reg: &LimitsFetcherRegistry, config: Value) -> Value {
    rows(reg, config, Arc::new(Mutex::new(Vec::new())))
        .await
        .into_iter()
        .next()
        .unwrap()
}
fn temp_home() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "opencode-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(path.join(".local/share/opencode")).unwrap();
    path
}
fn write_auth(home: &std::path::Path, key: &str) {
    std::fs::write(
        home.join(".local/share/opencode/auth.json"),
        json!({"opencode-go":{"type":"api","key":key}}).to_string(),
    )
    .unwrap();
}
fn go_usage() -> String {
    json!({"usage":{"rolling":{"percent":25,"resetsAt":"2026-10-23T18:00:00Z"},"weekly":{"percent":50,"resetsAt":"2026-10-26T00:00:00Z"},"monthly":{"percent":75,"resetsAt":"2026-11-01T00:00:00Z"}}}).to_string()
}

#[tokio::test]
async fn missing_credentials_do_not_touch_network() {
    let fixture = start_fixture(|_| answer(200, "{}"));
    let reg = registry(&fixture, HashMap::new());
    let row = row(&reg, json!({})).await;
    assert_eq!(row["status"], json!("notConfigured"));
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn auth_file_key_is_cleaned_and_api_success_is_normalized() {
    let home = temp_home();
    write_auth(&home, "  'quoted-secret'  ");
    let fixture = start_fixture(|request| {
        if request.path == "/zen/go/v1/usage" {
            answer(200, go_usage())
        } else {
            answer(404, "{}")
        }
    });
    let reg = registry(
        &fixture,
        HashMap::from([("HOME".into(), home.to_string_lossy().into_owned())]),
    );
    let row = row(&reg, json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["accountLabel"], json!("Go"));
    assert_eq!(row["windows"][0]["kind"], json!("session"));
    assert_eq!(row["windows"][0]["usedPercent"], json!(25));
    assert_eq!(row["windows"][0]["productId"], json!("go"));
    assert_eq!(row["windows"][1]["usedPercent"], json!(50));
    assert_eq!(row["windows"][2]["usedPercent"], json!(75));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        "Bearer quoted-secret"
    );
    assert!(!row.to_string().contains("quoted-secret"));
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn inline_auth_content_precedes_file_and_malformed_inline_falls_back() {
    let home = temp_home();
    write_auth(&home, "file-secret");
    let fixture = start_fixture(|_| answer(200, go_usage()));
    let inline = json!({"opencode-go":{"type":"api","key":" inline-secret "}}).to_string();
    let env = HashMap::from([
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("OPENCODE_AUTH_CONTENT".into(), inline),
    ]);
    let first_row = row(&registry(&fixture, env), json!({})).await;
    assert_eq!(first_row["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0].headers["authorization"],
        "Bearer inline-secret"
    );

    let fixture = start_fixture(|_| answer(200, go_usage()));
    let env = HashMap::from([
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("OPENCODE_AUTH_CONTENT".into(), "{broken".into()),
    ]);
    let second_row = row(&registry(&fixture, env), json!({})).await;
    assert_eq!(second_row["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0].headers["authorization"],
        "Bearer file-secret"
    );
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn api_error_mapping_and_retry_after_reporting() {
    for (status, expected) in [
        (401, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(move |_| {
            let mut a = answer(status, "{}");
            if status == 429 {
                a.retry_after = Some("7")
            }
            a
        });
        let env = HashMap::from([("TOKEN_MONITOR_OPENCODE_API_KEY".into(), "secret".into())]);
        let reports = Arc::new(Mutex::new(Vec::new()));
        let rows = rows(&registry(&fixture, env), json!({}), reports.clone()).await;
        assert_eq!(rows[0]["status"], json!(expected));
        assert!(
            rows[0]["accountKey"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        if status == 429 {
            assert_eq!(*reports.lock().unwrap(), vec![7000.0])
        } else {
            assert!(reports.lock().unwrap().is_empty())
        }
    }
    let fixture = start_fixture(|_| {
        answer(
            403,
            json!({"error":{"type":"EntitlementError"}}).to_string(),
        )
    });
    let env = HashMap::from([("TOKEN_MONITOR_OPENCODE_API_KEY".into(), "secret".into())]);
    let row = row(&registry(&fixture, env), json!({})).await;
    assert_eq!(row["status"], json!("notConfigured"));
}

#[tokio::test]
async fn console_cookie_success_workspace_cache_request_shape_and_identity() {
    let fixture = start_fixture(|request| {
        match request.path.as_str() {
        "/console/api/orgs" => answer(200, json!([{"id":"wrk_console"}]).to_string()),
        "/console/api/go/status" => answer(200, json!({"access":{"endsAt":"2026-11-01T00:00:00Z","meters":{"fiveHour":{"usedMicroCents":300000000,"limitMicroCents":1200000000,"resetsAt":"2026-10-23T18:00:00Z"},"week":{"usedMicroCents":"600000000","limitMicroCents":"1200000000"},"month":{"usedMicroCents":900000000,"limitMicroCents":1200000000}}}}).to_string()),
        "/console/api/billing/status" => answer(200, json!({"billingMode":"prepaid","mode":"pay-as-you-go","balanceMicroCents":"123456789"}).to_string()),
        _ => answer(404, "{}"),
    }
    });
    let reg = registry(&fixture, HashMap::new());
    let row = row(
        &reg,
        json!({"opencodeCookie":"__Host-console_session=session-secret"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["accountLabel"], json!("Go"));
    assert_eq!(row["accountKey"], row["webAccountKey"]);
    assert_eq!(row["balanceUsd"], json!(1.23456789));
    let kinds: Vec<_> = row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["kind"].as_str().unwrap().to_string())
        .collect();
    assert!(kinds.contains(&"session".to_string()));
    assert!(kinds.contains(&"weekly".to_string()));
    assert!(kinds.contains(&"billing".to_string()));
    assert!(
        row["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["metric"] == json!("credits"))
    );
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.path == "/console/api/orgs")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.path == "/console/api/go/status")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.path == "/console/api/billing/status")
            .count(),
        1
    );
    for request in requests.iter() {
        assert_eq!(
            request.headers.get("cookie").unwrap(),
            "__Host-console_session=session-secret"
        );
        assert!(
            request
                .headers
                .get("user-agent")
                .unwrap()
                .contains("Chrome/")
        );
        if request.path != "/console/api/orgs" {
            assert_eq!(request.headers.get("x-org-id").unwrap(), "wrk_console")
        }
    }
    assert!(!row.to_string().contains("session-secret"));
}

#[tokio::test]
async fn console_manual_redirect_is_not_followed() {
    let fixture = start_fixture(|request| {
        let mut a = answer(302, "");
        a.location = Some("/console/api/orgs");
        if request.path == "/console/api/orgs" {
            a
        } else {
            answer(404, "{}")
        }
    });
    let reg = registry(&fixture, HashMap::new());
    let row = row(
        &reg,
        json!({"opencodeCookie":"__Host-console_session=session-secret"}),
    )
    .await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn console_rate_limit_falls_back_to_legacy_once_per_probe_context() {
    let fixture = start_fixture(|request| {
        if request.path == "/console/api/orgs" {
            answer(429, "{}")
        } else if request.path.starts_with("/_server?id=def399") {
            answer(200, r#"{"rows":[{"id":"wrk_fallback"}]}"#)
        } else if request.path == "/workspace/wrk_fallback/go" {
            answer(
                200,
                "rollingUsage:{usagePercent:33,resetInSec:90} weeklyUsage:{usagePercent:44,resetInSec:900}",
            )
        } else if request.path.starts_with("/_server?id=7abe") {
            answer(200, "null")
        } else {
            answer(404, "{}")
        }
    });
    let reg = registry(&fixture, HashMap::new());
    let row = row(
        &reg,
        json!({"opencodeCookie":"__Host-console_session=console-secret; auth=legacy-secret"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(
        row["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["kind"] == json!("session"))
            .unwrap()["usedPercent"],
        json!(33)
    );
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.path == "/console/api/orgs")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.path.starts_with("/_server?id=def399"))
            .count(),
        1
    );
}

#[tokio::test]
async fn legacy_cookie_success_dedupes_workspace_and_supplements_zen_windows() {
    let fixture = start_fixture(|request| {
        if request.path.starts_with("/_server?id=def399") {
            answer(200, r#"{"rows":[{"id":"wrk_legacy"}]}"#)
        } else if request.path == "/workspace/wrk_legacy/go" {
            answer(
                200,
                "rollingUsage:{usagePercent:42,resetInSec:1800} weeklyUsage:{usagePercent:21,resetInSec:3600} monthlyUsage:{usagePercent:7,resetInSec:7200}",
            )
        } else if request.path.starts_with("/_server?id=7abe") {
            answer(
                200,
                "rollingUsage:{usagePercent:99,resetInSec:99} weeklyUsage:{usagePercent:12,resetInSec:7200} balanceUSD:8.5",
            )
        } else {
            answer(404, "{}")
        }
    });
    let reg = registry(&fixture, HashMap::new());
    let row = row(
        &reg,
        json!({"opencodeCookie":"cookie: auth=legacy-secret; other=1"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["balanceUsd"], json!(8.5));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(
        windows
            .iter()
            .filter(|w| w["kind"] == json!("session"))
            .count(),
        1
    );
    assert_eq!(
        windows
            .iter()
            .find(|w| w["kind"] == json!("session"))
            .unwrap()["usedPercent"],
        json!(42)
    );
    assert_eq!(
        windows
            .iter()
            .find(|w| w["kind"] == json!("weekly"))
            .unwrap()["usedPercent"],
        json!(21)
    );
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.path.starts_with("/_server?id=def399"))
            .count(),
        1
    );
    assert!(
        requests
            .iter()
            .any(|r| r.path == "/workspace/wrk_legacy/go" && r.method == "GET")
    );
    let server = requests
        .iter()
        .find(|r| r.path.starts_with("/_server?id=7abe"))
        .unwrap();
    assert_eq!(server.headers.get("x-server-id").unwrap().len(), 64);
    assert_eq!(
        server.headers.get("cookie").unwrap(),
        "auth=legacy-secret; other=1"
    );
    assert!(server.body.is_empty());
    assert!(!row.to_string().contains("legacy-secret"));
}

#[tokio::test]
async fn local_sqlite_estimate_is_opt_in_and_no_write_occurs() {
    let home = temp_home();
    let db_path = home.join(".local/share/opencode/opencode.db");
    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.execute_batch("CREATE TABLE message(id TEXT PRIMARY KEY, data TEXT, time_created INTEGER)")
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    for (id, cost) in [("a", 1.5), ("b", 2.0)] {
        db.execute("INSERT INTO message VALUES (?1,?2,?3)", rusqlite::params![id, json!({"providerID":"opencode-go","role":"assistant","cost":cost,"time":{"created":now-1000}}).to_string(), now-1000]).unwrap();
    }
    drop(db);
    let before = std::fs::read(&db_path).unwrap();
    let reg = registry(
        &Fixture {
            base: String::new(),
            requests: Arc::new(Mutex::new(Vec::new())),
        },
        HashMap::from([("HOME".into(), home.to_string_lossy().into_owned())]),
    );
    let row = row(&reg, json!({"opencodeLocalLimitsEnabled":true})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("local"));
    assert_eq!(row["windows"][0]["source"], json!("local"));
    assert_eq!(row["windows"][0]["used"], json!(3.5));
    assert_eq!(std::fs::read(&db_path).unwrap(), before);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn malformed_success_body_is_unavailable() {
    let fixture = start_fixture(|_| answer(200, "{not-json"));
    let env = HashMap::from([(
        String::from("TOKEN_MONITOR_OPENCODE_API_KEY"),
        String::from("secret"),
    )]);
    let row = row(&registry(&fixture, env), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
}

#[tokio::test]
async fn ambient_key_and_cookie_are_multi_account_and_scope_preserves_profile_shape() {
    let fixture = start_fixture(|request| {
        if request.path == "/zen/go/v1/usage" {
            answer(200, go_usage())
        } else if request.path.starts_with("/_server?id=def399") {
            answer(200, r#"{"rows":[{"id":"wrk_scoped"}]}"#)
        } else if request.path == "/workspace/wrk_scoped/go" {
            answer(
                200,
                "rollingUsage:{usagePercent:10,resetInSec:60} weeklyUsage:{usagePercent:20,resetInSec:600}",
            )
        } else if request.path.starts_with("/_server?id=7abe") {
            answer(200, "null")
        } else {
            answer(404, "{}")
        }
    });
    let cookie = "auth=scoped-secret";
    let env = HashMap::from([
        (
            String::from("TOKEN_MONITOR_OPENCODE_API_KEY"),
            String::from("ambient-secret"),
        ),
        (
            String::from("TOKEN_MONITOR_OPENCODE_COOKIE"),
            String::from(cookie),
        ),
    ]);
    let reg = registry(&fixture, env);
    let unscoped = rows(
        &reg,
        json!({"opencodeCookie":cookie}),
        Arc::new(Mutex::new(Vec::new())),
    )
    .await;
    assert_eq!(unscoped.len(), 2);
    assert!(
        unscoped
            .iter()
            .any(|row| row["accountName"] == json!("default"))
    );
    assert!(
        unscoped
            .iter()
            .any(|row| row["accountName"] == json!("Auto-detected"))
    );

    let scoped = rows(
        &reg,
        json!({
            "opencodeCookie": cookie,
            "limitRefreshScope": {"provider":"opencode","accountName":"default"}
        }),
        Arc::new(Mutex::new(Vec::new())),
    )
    .await;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["accountName"], json!("default"));
    assert_eq!(scoped[0]["accountLabel"], json!("default"));
    assert_eq!(scoped[0]["planLabel"], json!("Go"));
    assert!(
        !scoped
            .iter()
            .any(|row| row["accountName"] == json!("Auto-detected"))
    );
}

#[tokio::test]
async fn cancellation_is_cooperative_and_does_not_publish_success() {
    let fixture = start_fixture(|_| {
        let mut a = answer(200, go_usage());
        a.delay_ms = 500;
        a
    });
    let env = HashMap::from([("TOKEN_MONITOR_OPENCODE_API_KEY".into(), "secret".into())]);
    let reg = registry(&fixture, env);
    let cancel = CancellationToken::default();
    cancel.cancel();
    let rows = rows_with(&reg, json!({}), cancel, Arc::new(Mutex::new(Vec::new()))).await;
    assert_ne!(rows[0]["status"], json!("ok"));
}

#[tokio::test]
async fn production_registry_dispatches_opencode_and_keeps_unported_negative() {
    let registry = registry_from_env(HashMap::new());
    assert!(registry("opencode").is_some());
    assert!(registry("typesafe").is_none());
    assert!(registry("grok").is_none());
    assert!(registry("zai").is_none());
    assert!(registry("alibaba").is_none());
    assert!(registry("minimax").is_none());
    assert!(registry("mimo").is_none());
    assert!(registry("claude").is_none());
    assert!(registry("codex").is_none());
    assert!(registry("antigravity").is_none());
}
