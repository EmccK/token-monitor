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
    ollama_registry, ollama_registry_with_timeout, registry_from_env,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone)]
struct Recorded {
    path: String,
    method: String,
    headers: HashMap<String, String>,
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
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((n, v)) = line.split_once(':') {
            headers.insert(n.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Recorded {
        path,
        method,
        headers,
    }
}
fn start_fixture(route: impl Fn(&str) -> Answer + Send + Sync + 'static) -> Fixture {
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
                let a = route(&req.path);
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
                let wire = format!(
                    "HTTP/1.1 {} X\r\ncontent-length: {}\r\n{}{}connection: close\r\n\r\n{}",
                    a.status,
                    a.body.len(),
                    retry,
                    loc,
                    a.body
                );
                let _ = stream.write_all(wire.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}
fn registry(f: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    ollama_registry(
        env,
        format!("{}/settings", f.base),
        format!("{}/api/balance", f.base),
        format!("{}/api/me", f.base),
    )
}
fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "ollama".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5000.0,
    }
}
async fn rows(
    reg: &LimitsFetcherRegistry,
    config: Value,
    reports: Arc<Mutex<Vec<f64>>>,
) -> Vec<Value> {
    let out = reg("ollama").unwrap()(
        dispatch(config),
        ProbeContext {
            report_retry_after: Arc::new(move |v| reports.lock().unwrap().push(v)),
            cancel: CancellationToken::default(),
        },
    )
    .await;
    let ProbeOutcome::Rows(rows) = out else {
        panic!("rows")
    };
    rows
}
async fn row(reg: &LimitsFetcherRegistry, config: Value) -> Value {
    rows(reg, config, Arc::new(Mutex::new(Vec::new())))
        .await
        .into_iter()
        .next()
        .unwrap()
}
fn balance() -> String {
    json!({"included":{"session":{"remaining_percent":85.61,"resets_at":"2026-10-23T14:00:00Z"},"weekly":{"remaining_percent":33.37,"resets_at":"2026-10-26T00:00:00Z"}}}).to_string()
}
fn api_fixture() -> Fixture {
    start_fixture(|path| match path {
        "/api/balance" => answer(200, balance()),
        "/api/me" => answer(200, json!({"Email":"User@Example.COM","Plan":"Pro"})),
        _ => answer(404, "{}"),
    })
}
fn key_env() -> HashMap<String, String> {
    HashMap::from([("OLLAMA_API_KEY".into(), "secret-key".into())])
}

#[tokio::test]
async fn api_success_normalize_request_shape_identity_cache_and_secret_hygiene() {
    let f = api_fixture();
    let reg = registry(&f, key_env());
    let first = row(&reg, json!({})).await;
    assert_eq!(first["status"], json!("ok"));
    assert_eq!(first["source"], json!("api"));
    assert_eq!(first["accountEmail"], json!("user@example.com"));
    assert_eq!(first["accountLabel"], json!("Pro"));
    assert_eq!(first["windows"][0]["usedPercent"], json!(14.39));
    assert_eq!(first["windows"][1]["usedPercent"], json!(66.63));
    assert_eq!(first["windows"][0]["productId"], json!("ollama"));
    let seen = f.requests.lock().unwrap().clone();
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[0].path, "/api/balance");
    assert_eq!(seen[0].headers["authorization"], "Bearer secret-key");
    assert_eq!(seen[0].headers["accept"], "application/json");
    assert_eq!(seen[1].method, "POST");
    assert_eq!(seen[1].path, "/api/me");
    assert_eq!(seen[1].headers["content-type"], "application/json");
    drop(seen);
    let text = serde_json::to_string(&first).unwrap();
    assert!(!text.contains("secret-key"));
    let second = row(&reg, json!({})).await;
    assert_eq!(second["accountKey"], first["accountKey"]);
    assert_eq!(
        f.requests.lock().unwrap().len(),
        3,
        "identity is cached; only balance is repeated"
    );
}
#[tokio::test]
async fn api_status_mapping_retry_after_no_cookie_fallback_and_identity_removal() {
    for (code, status) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let f = start_fixture(move |path| {
            let mut a = answer(if path == "/api/balance" { code } else { 200 }, "{}");
            if code == 429 {
                a.retry_after = Some("0.25")
            }
            a
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let reg = registry(&f, key_env());
        let r = rows(&reg, json!({}), reports.clone()).await;
        assert_eq!(r[0]["status"], json!(status));
        assert!(
            f.requests
                .lock()
                .unwrap()
                .iter()
                .all(|q| !q.headers.contains_key("cookie"))
        );
        if code == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), [250.0]);
        }
    }
    let f = start_fixture(|path| match path {
        "/api/balance" => answer(200, balance()),
        "/api/me" => answer(500, "{}"),
        _ => answer(404, "{}"),
    });
    let reg = registry(&f, key_env());
    let first = row(&reg, json!({})).await;
    let fallback = first["accountKey"].as_str().unwrap().to_string();
    let f2 = api_fixture();
    let reg2 = registry(&f2, key_env());
    let out=rows(&reg2,json!({"previousLimits":{"providers":[{"provider":"ollama","accountKey":fallback.clone()}]}}),Arc::new(Mutex::new(Vec::new()))).await;
    assert!(
        out.iter()
            .any(|r| r["removed"] == json!(true) && r["accountKey"] == json!(fallback))
    );
}
fn settings_html() -> &'static str {
    r#"<html><span id="header-email">User@Example.COM</span><span>Cloud Usage</span><span>Pro</span><div>Session usage</div><div>12.5% used</div><time data-time="2026-07-09T08:00:00Z"></time><div>Weekly usage</div><div>10.3% used</div></html>"#
}
fn cookie_env() -> HashMap<String, String> {
    HashMap::from([(
        "OLLAMA_COOKIE".into(),
        "wos-session=cookie-secret; aid=1".into(),
    )])
}
#[tokio::test]
async fn web_success_manual_redirects_cookie_scope_html_and_signout_mapping() {
    let f = start_fixture(|path| match path {
        "/settings" => {
            let mut a = answer(302, "");
            a.location = Some("/settings/");
            a
        }
        "/settings/" => answer(200, settings_html()),
        _ => answer(404, ""),
    });
    let reg = registry(&f, cookie_env());
    let r = row(&reg, json!({})).await;
    assert_eq!(r["status"], json!("ok"));
    assert_eq!(r["source"], json!("web"));
    assert_eq!(r["accountEmail"], json!("user@example.com"));
    assert_eq!(r["windows"][0]["usedPercent"], json!(12.5));
    assert_eq!(r["windows"][0]["windowMinutes"], json!(300));
    assert_eq!(r["windows"][1]["windowMinutes"], json!(10080));
    let seen = f.requests.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0].headers["cookie"],
        "wos-session=cookie-secret; aid=1"
    );
    assert_eq!(
        seen[1].headers["cookie"],
        "wos-session=cookie-secret; aid=1"
    );
    assert!(seen[0].headers["accept"].starts_with("text/html"));
    drop(seen);
    for (path, status) in [("/signin", 302), ("/elsewhere", 302)] {
        let f = start_fixture(move |p| {
            if p == "/settings" {
                let mut a = answer(status, "");
                a.location = Some(if path == "/signin" {
                    "https://ollama.com/signin"
                } else {
                    path
                });
                a
            } else {
                answer(200, "<html></html>")
            }
        });
        let reg = registry(&f, cookie_env());
        let r = row(&reg, json!({})).await;
        assert_eq!(
            r["status"],
            json!(if path == "/signin" {
                "unauthorized"
            } else {
                "unavailable"
            })
        );
    }
    let f = start_fixture(|path| match path {
        "/settings" => answer(
            200,
            "<form action='/signin'><input type='email'><input type='password'></form>",
        ),
        _ => answer(404, ""),
    });
    let reg = registry(&f, cookie_env());
    assert_eq!(row(&reg, json!({})).await["status"], json!("unauthorized"));
    for (code, status) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let f = start_fixture(move |_| answer(code, ""));
        let reg = registry(&f, cookie_env());
        assert_eq!(row(&reg, json!({})).await["status"], json!(status));
    }
}
#[tokio::test]
async fn credential_priority_cleaning_scope_filter_timeout_and_cancel() {
    let f = api_fixture();
    let env = HashMap::from([
        ("TOKEN_MONITOR_OLLAMA_API_KEY".into(), "tm-key".into()),
        ("OLLAMA_API_KEY".into(), "legacy".into()),
        ("OLLAMA_COOKIE".into(), "wos-session=web".into()),
    ]);
    let reg = registry(&f, env);
    let _ = row(&reg, json!({})).await;
    assert!(
        f.requests
            .lock()
            .unwrap()
            .iter()
            .all(|q| q.path.starts_with("/api/") && q.headers["authorization"] == "Bearer tm-key")
    );
    let reg = registry(&f, HashMap::new());
    assert_eq!(row(&reg, json!({})).await["status"], json!("notConfigured"));
    assert!(
        f.requests
            .lock()
            .unwrap()
            .iter()
            .all(|q| q.headers["authorization"] != "Bearer ''")
    );
    let f = start_fixture(|path| match path {
        "/api/balance" => answer(200, balance()),
        "/api/me" => answer(200, json!({"email":"scoped@example.com"})),
        _ => answer(404, "{}"),
    });
    let reg = registry(
        &f,
        HashMap::from([("OLLAMA_API_KEY".into(), "secret-key".into())]),
    );
    let out = rows(
        &reg,
        json!({"limitRefreshScope":{"provider":"ollama","accountKey":"sha256:other"}}),
        Arc::new(Mutex::new(Vec::new())),
    )
    .await;
    assert!(out.is_empty());
    let slow = start_fixture(|_| {
        let mut a = answer(200, balance());
        a.delay_ms = 200;
        a
    });
    let reg = ollama_registry_with_timeout(
        key_env(),
        format!("{}/settings", slow.base),
        format!("{}/api/balance", slow.base),
        format!("{}/api/me", slow.base),
        30,
    );
    assert_eq!(row(&reg, json!({})).await["status"], json!("unavailable"));
    let f = api_fixture();
    let reg = registry(&f, key_env());
    let cancel = CancellationToken::default();
    cancel.cancel();
    let out = reg("ollama").unwrap()(
        dispatch(json!({})),
        ProbeContext {
            report_retry_after: Arc::new(|_| {}),
            cancel,
        },
    )
    .await;
    let ProbeOutcome::Rows(rows) = out else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("unavailable"));
}
#[tokio::test]
async fn production_registry_dispatches_ollama_and_unported_stay_missing() {
    let reg = registry_from_env(HashMap::new());
    assert!(reg("ollama").is_some());
    assert!(reg("muse").is_some());
    assert!(reg("factory").is_some());
    assert!(reg("kiro").is_some());
    assert!(reg("devin").is_some());
    assert!(reg("deepseek").is_some());
    assert!(reg("volcengine").is_some());
    assert!(reg("typesafe").is_none());
}
