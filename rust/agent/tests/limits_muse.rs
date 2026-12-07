use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    muse_registry, muse_registry_with_timeouts, registry_from_env,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const ACTION: &str = "40447f7d32b58c622904d92f8ac01a13f4798568bd";
const FREE: &str = "1:{\"success\":true,\"subscription\":{\"tier\":{\"name\":\"Muse Free\"},\"usage\":{\"percentUsed\":28,\"resetsAt\":1790634838},\"usageRowValueLabel\":\"28% used\",\"agreement\":null}}";
const PAID: &str = "0:{\"a\":\"$@1\"}\n1:{\"success\":true,\"subscription\":{\"tier\":{\"name\":\"Maximum\"},\"usage\":{\"percentUsed\":3,\"resetsAt\":1790634838},\"usageRowValueLabel\":\"3% used (2.8B tokens left)\",\"topupBalance\":60000000,\"topupTotal\":80000000,\"topupRowValueLabel\":\"25% used (1.5B tokens left)\"}}";

#[derive(Clone)]
struct Recorded {
    path: String,
    method: String,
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
    cf_mitigated: Option<&'static str>,
    delay_ms: u64,
}
fn answer(status: u16, body: impl std::fmt::Display) -> Answer {
    Answer {
        status,
        body: body.to_string(),
        retry_after: None,
        location: None,
        cf_mitigated: None,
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
    let head = String::from_utf8_lossy(&bytes[..end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    let mut length = 0usize;
    for line in lines {
        if let Some((n, v)) = line.split_once(':') {
            let name = n.trim().to_ascii_lowercase();
            let value = v.trim().to_string();
            if name == "content-length" {
                length = value.parse().unwrap_or(0);
            }
            headers.insert(name, value);
        }
    }
    let mut body = bytes[end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
    }
    Recorded {
        path,
        method,
        headers,
        body: String::from_utf8_lossy(&body[..length.min(body.len())]).to_string(),
    }
}
fn start_fixture(route: impl Fn(&str, &str) -> Answer + Send + Sync + 'static) -> Fixture {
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
                let a = route(&req.method, &req.path);
                if a.delay_ms > 0 {
                    thread::sleep(Duration::from_millis(a.delay_ms))
                }
                let retry = a
                    .retry_after
                    .map(|v| format!("retry-after: {v}\r\n"))
                    .unwrap_or_default();
                let loc = a
                    .location
                    .map(|v| format!("location: {v}\r\n"))
                    .unwrap_or_default();
                let cf = a
                    .cf_mitigated
                    .map(|v| format!("cf-mitigated: {v}\r\n"))
                    .unwrap_or_default();
                let wire = format!(
                    "HTTP/1.1 {} X\r\ncontent-length: {}\r\n{}{}{}connection: close\r\n\r\n{}",
                    a.status,
                    a.body.len(),
                    retry,
                    loc,
                    cf,
                    a.body
                );
                let _ = stream.write_all(wire.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}
fn web_route(method: &str, path: &str, action_body: &'static str) -> Answer {
    if method == "POST" && path == "/" {
        return answer(200, action_body);
    }
    match path {
        "/" => answer(
            200,
            "<script src=\"/_next/static/chunks/app.js\"></script><script src=\"/_next/static/chunks/loader.js\"></script>",
        ),
        "/_next/static/chunks/app.js" => answer(
            200,
            "e.A(434304).then(({preloadHatchSettingsData:e})=>e({}))",
        ),
        "/_next/static/chunks/loader.js" => answer(
            200,
            "},434304,s=>{s.v(t=>Promise.all([\"static/chunks/settings.js\"].map(t=>s.l(t))))}",
        ),
        "/_next/static/chunks/settings.js" => answer(
            200,
            format!(
                "(0,d.createServerReference)(\"{ACTION}\",d.callServer,void 0,d.findSourceMapURL,\"fetchSubscriptionAction\")"
            ),
        ),
        _ => answer(404, ""),
    }
}
fn web_fixture(action_body: &'static str) -> Fixture {
    start_fixture(move |method, path| web_route(method, path, action_body))
}
fn registry(f: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    muse_registry(env, f.base.clone())
}
fn cookie_env() -> HashMap<String, String> {
    HashMap::from([(
        "TOKEN_MONITOR_MUSE_WEB_COOKIE".into(),
        "hatch_sess=fixture; other=value".into(),
    )])
}
fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "muse".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5000.0,
    }
}
async fn rows_with(
    reg: &LimitsFetcherRegistry,
    config: Value,
    reports: Arc<Mutex<Vec<f64>>>,
    cancel: CancellationToken,
) -> Vec<Value> {
    let out = reg("muse").unwrap()(
        dispatch(config),
        ProbeContext {
            report_retry_after: Arc::new(move |v| reports.lock().unwrap().push(v)),
            cancel,
        },
    )
    .await;
    let ProbeOutcome::Rows(rows) = out else {
        panic!("rows")
    };
    rows
}
async fn rows(reg: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    rows_with(
        reg,
        config,
        Arc::new(Mutex::new(Vec::new())),
        CancellationToken::default(),
    )
    .await
}
fn web(rows: &[Value]) -> Value {
    rows.iter()
        .find(|row| row["source"] == json!("web"))
        .cloned()
        .expect("web row")
}

#[tokio::test]
async fn web_success_discovery_request_shape_normalize_cache_and_secret_hygiene() {
    let f = web_fixture(PAID);
    let reg = registry(&f, cookie_env());
    let first = web(&rows(&reg, json!({})).await);
    assert_eq!(first["status"], json!("ok"));
    assert_eq!(first["planLabel"], json!("Maximum"));
    assert_eq!(first["accountLabel"], json!("Muse Meta"));
    assert_eq!(first["accountKey"], json!(""));
    assert_eq!(first["windows"][0]["kind"], json!("weekly"));
    assert_eq!(first["windows"][0]["windowMinutes"], json!(10080));
    assert_eq!(first["windows"][0]["usedPercent"], json!(3));
    assert_eq!(
        first["windows"][0]["resetDescription"],
        json!("2.8B tokens left")
    );
    assert_eq!(first["windows"][1]["remaining"], json!(60));
    assert_eq!(first["windows"][1]["currency"], json!("USD"));
    assert_eq!(first["windows"][1]["showMeter"], json!(false));
    let seen = f.requests.lock().unwrap().clone();
    let posts: Vec<_> = seen.iter().filter(|r| r.method == "POST").collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0].headers["cookie"],
        "hatch_sess=fixture; other=value"
    );
    assert_eq!(posts[0].headers["next-action"], ACTION);
    assert_eq!(posts[0].headers["content-type"], "text/plain;charset=UTF-8");
    assert_eq!(posts[0].headers["sec-fetch-site"], "same-origin");
    assert_eq!(posts[0].body, "[{\"includeAgreement\":true}]");
    assert!(
        seen.iter()
            .filter(|r| r.path.starts_with("/_next/"))
            .all(|r| !r.headers.contains_key("cookie"))
    );
    assert!(
        seen.iter()
            .all(|r| r.headers["user-agent"].contains("Mozilla/5.0"))
    );
    assert!(
        !serde_json::to_string(&first)
            .unwrap()
            .contains("hatch_sess=fixture")
    );
    let second = web(&rows(&reg, json!({})).await);
    assert_eq!(second["status"], json!("ok"));
    let later = f.requests.lock().unwrap().clone();
    assert_eq!(
        later.len(),
        seen.len() + 1,
        "successful discovery is cached in the fetcher closure"
    );
    assert_eq!(later.last().unwrap().method, "POST");
}

#[tokio::test]
async fn web_http_redirect_challenge_malformed_and_retry_after_mapping() {
    for (code, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let f = start_fixture(move |_, _| {
            let mut a = answer(code, "");
            if code == 429 {
                a.retry_after = Some("0.25")
            }
            a
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let out = rows_with(
            &registry(&f, cookie_env()),
            json!({}),
            reports.clone(),
            CancellationToken::default(),
        )
        .await;
        assert_eq!(web(&out)["status"], json!(expected));
        if code == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), [250.0]);
        }
    }
    let f = start_fixture(|_, _| {
        let mut a = answer(307, "");
        a.location = Some("https://auth.muse.ai/login");
        a
    });
    assert_eq!(
        web(&rows(&registry(&f, cookie_env()), json!({})).await)["status"],
        json!("unauthorized")
    );
    let f = start_fixture(|_, _| {
        let mut a = answer(403, "");
        a.cf_mitigated = Some("challenge");
        a
    });
    assert_eq!(
        web(&rows(&registry(&f, cookie_env()), json!({})).await)["status"],
        json!("unavailable")
    );
    let f = web_fixture("1:{\"success\":false}");
    assert_eq!(
        web(&rows(&registry(&f, cookie_env()), json!({})).await)["status"],
        json!("unavailable")
    );
}

#[tokio::test]
async fn credential_priority_cleaning_no_credential_timeout_and_cancellation() {
    let f = web_fixture(FREE);
    let env = HashMap::from([
        (
            "TOKEN_MONITOR_MUSE_WEB_COOKIE".into(),
            "Cookie: hatch_sess=monitor==; x=1".into(),
        ),
        ("MUSE_WEB_COOKIE".into(), "hatch_sess=legacy".into()),
    ]);
    let reg = registry(&f, env);
    let _ = rows(&reg, json!({})).await;
    assert!(f.requests.lock().unwrap().iter().any(|r| {
        r.headers
            .get("cookie")
            .is_some_and(|v| v == "hatch_sess=monitor==; x=1")
    }));

    let f = web_fixture(FREE);
    let reg = registry(&f, cookie_env());
    let _ = rows(&reg, json!({"museWebCookie":"bare-token"})).await;
    assert!(
        f.requests.lock().unwrap().is_empty(),
        "truthy invalid explicit cookie shadows env and never reaches the wire"
    );

    let f = web_fixture(FREE);
    let reg = registry(&f, HashMap::new());
    let out = rows(&reg, json!({})).await;
    assert_eq!(web(&out)["removed"], json!(true));
    assert!(f.requests.lock().unwrap().is_empty());

    let slow = start_fixture(|_, _| {
        let mut a = answer(200, "");
        a.delay_ms = 200;
        a
    });
    let reg = muse_registry_with_timeouts(cookie_env(), slow.base.clone(), 30, 15_000);
    assert_eq!(
        web(&rows(&reg, json!({})).await)["status"],
        json!("unavailable")
    );

    let f = web_fixture(FREE);
    let cancel = CancellationToken::default();
    cancel.cancel();
    let out = rows_with(
        &registry(&f, cookie_env()),
        json!({}),
        Arc::new(Mutex::new(Vec::new())),
        cancel,
    )
    .await;
    assert_eq!(web(&out)["status"], json!("unavailable"));
    assert!(f.requests.lock().unwrap().is_empty());
}

#[cfg(unix)]
fn fake_cli(body: &str, stderr: &str, code: i32) -> (String, HashMap<String, String>) {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("tm-muse-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s' '{}' \nprintf '%s' '{}' >&2\nexit {}\n",
        body.replace('\\', "\\\\").replace('\'', "'\\''"),
        stderr.replace('\\', "\\\\").replace('\'', "'\\''"),
        code
    );
    let file = dir.join("muse");
    std::fs::write(&file, script).unwrap();
    let mut permissions = std::fs::metadata(&file).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&file, permissions).unwrap();
    let env = HashMap::from([
        ("PATH".into(), dir.to_string_lossy().to_string()),
        (
            "HOME".into(),
            dir.join("none").to_string_lossy().to_string(),
        ),
    ]);
    (dir.to_string_lossy().to_string(), env)
}

#[cfg(unix)]
#[tokio::test]
async fn cli_success_process_shape_and_failure_mapping() {
    let payload = json!({"schemaVersion":1,"allowance":{"tier":"Power Usage","window":{"usedPercent":25,"windowDurationMins":300,"resetsAtMs":1790634838000i64},"weekly":{"usedPercent":80,"resetsAtMs":1791234838000i64}}}).to_string();
    let (_dir, env) = fake_cli(&payload, "", 0);
    let f = web_fixture(FREE);
    let out = rows(&registry(&f, env), json!({})).await;
    let cli = out
        .iter()
        .find(|row| row["source"] == json!("cli"))
        .unwrap();
    assert_eq!(cli["status"], json!("ok"));
    assert_eq!(cli["planLabel"], json!("Power Usage"));
    assert_eq!(cli["windows"][0]["usedPercent"], json!(25));
    assert_eq!(cli["windows"][0]["remainingPercent"], json!(75));
    assert_eq!(cli["windows"][0]["windowMinutes"], json!(300));
    assert_eq!(cli["windows"][0]["productId"], json!("code"));
    assert_eq!(cli["windows"][1]["kind"], json!("weekly"));

    let (_dir, env) = fake_cli("", "not logged in: run `muse login` first", 1);
    let out = rows(&registry(&f, env), json!({})).await;
    assert_eq!(
        out.iter()
            .find(|row| row["source"] == json!("cli"))
            .unwrap()["status"],
        json!("unauthorized")
    );
    let (_dir, env) = fake_cli("not json", "", 0);
    let out = rows(&registry(&f, env), json!({})).await;
    assert_eq!(
        out.iter()
            .find(|row| row["source"] == json!("cli"))
            .unwrap()["status"],
        json!("unavailable")
    );
}

#[tokio::test]
async fn production_registry_dispatches_muse_and_unported_stay_missing() {
    let reg = registry_from_env(HashMap::new());
    assert!(reg("muse").is_some());
    assert!(reg("factory").is_some());
    assert!(reg("kiro").is_some());
    assert!(reg("ollama").is_some());
    assert!(reg("deepseek").is_some());
    assert!(reg("volcengine").is_some());
    assert!(reg("typesafe").is_none());
}
