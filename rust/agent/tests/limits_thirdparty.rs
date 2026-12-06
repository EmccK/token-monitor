use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{
    LimitsFetcherRegistry, ProbeContext, config_from_agent, spawn_limits_runtime,
};
use token_monitor_agent::limitsproviders::{
    production_registry, thirdparty_registry, thirdparty_registry_with_enrichment_timeout,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const ACCESS: &str = "newapi-access-secret";
const API_KEY: &str = "newapi-key-secret";

#[derive(Clone)]
struct RecordedRequest {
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
    let mut buffer = [0u8; 4096];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buffer).unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    let end = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..end]);
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    RecordedRequest { path, headers }
}

fn make_fixture(route: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> Fixture {
    make_fixture_full(move |path, _| route(path))
}

fn make_fixture_full(
    route: impl Fn(&str, usize) -> (u16, String) + Send + Sync + 'static,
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
                let request = read_request(&mut stream);
                let ordinal = {
                    let mut guard = seen.lock().unwrap();
                    guard.push(request.clone());
                    guard.len()
                };
                let (status, body) = route(&request.path, ordinal);
                let retry = if status == 429 {
                    "retry-after: 0.1\r\n"
                } else {
                    ""
                };
                let wire = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}connection: close\r\n\r\n{}",
                    body.len(),
                    retry,
                    body
                );
                let _ = stream.write_all(wire.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}

fn ok_routes(path: &str) -> (u16, String) {
    match path.split('?').next().unwrap_or(path) {
        "/api/status" => (200, json!({"success":true,"data":{"quota_per_unit":2,"enable_data_export":true}}).to_string()),
        "/api/user/self" => (200, json!({"success":true,"data":{"quota":120,"used_quota":40,"request_count":7,"group":"vip"}}).to_string()),
        "/api/data/self" => (200, json!({"success":true,"data":[{"quota":2},{"quota":4}]}).to_string()),
        "/api/usage/token/" => (200, json!({"success":true,"data":{"total_available":50,"total_used":25,"expires_at":1800000000}}).to_string()),
        _ => (404, json!({"success":false}).to_string()),
    }
}

fn account_env(base: &str) -> HashMap<String, String> {
    HashMap::from([
        (
            "TOKEN_MONITOR_NEWAPI_BASE_URL".into(),
            format!("'{base}/v1'"),
        ),
        (
            "TOKEN_MONITOR_NEWAPI_ACCESS_TOKEN".into(),
            format!("  \"{ACCESS}\"  "),
        ),
        ("TOKEN_MONITOR_NEWAPI_USER_ID".into(), String::from("42")),
        (
            "TOKEN_MONITOR_NEWAPI_API_KEY".into(),
            String::from("shadowed-api-key"),
        ),
        ("TZ".into(), String::from("UTC")),
    ])
}

fn token_env(base: &str) -> HashMap<String, String> {
    HashMap::from([
        ("TOKEN_MONITOR_NEWAPI_BASE_URL".into(), base.to_string()),
        ("TOKEN_MONITOR_NEWAPI_API_KEY".into(), API_KEY.into()),
        ("TZ".into(), String::from("UTC")),
    ])
}

fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "thirdparty".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5000.0,
    }
}

async fn rows_with_reports(reg: &LimitsFetcherRegistry, config: Value) -> (Vec<Value>, Vec<f64>) {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let seen = reports.clone();
    let ProbeOutcome::Rows(rows) = reg("thirdparty").unwrap()(
        dispatch(config),
        ProbeContext {
            report_retry_after: Arc::new(move |ms| seen.lock().unwrap().push(ms)),
            cancel: CancellationToken::default(),
        },
    )
    .await
    else {
        panic!("rows")
    };
    (rows, reports.lock().unwrap().clone())
}

async fn rows(reg: &LimitsFetcherRegistry) -> Vec<Value> {
    rows_with_reports(reg, json!({})).await.0
}

#[tokio::test]
async fn newapi_account_success_matches_js_shape_headers_identity_and_secret_hygiene() {
    let fixture = make_fixture(ok_routes);
    let registry = thirdparty_registry(account_env(&fixture.base));
    let out = rows(&registry).await;
    assert_eq!(out.len(), 1);
    let row = &out[0];
    assert_eq!(row["provider"], json!("thirdparty"));
    assert_eq!(row["adapterId"], json!("newapi-account"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["accountName"], json!("environment"));
    assert_eq!(row["accountLabel"], json!("environment"));
    assert_eq!(row["planLabel"], json!("Account"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(row["windows"][0]["productId"], json!("thirdparty"));
    assert_eq!(row["windows"][0]["metric"], json!("credits"));
    assert_eq!(row["windows"][0]["used"], json!(20));
    assert_eq!(row["windows"][0]["limit"], json!(80));
    assert_eq!(row["windows"][0]["remaining"], json!(60));
    assert_eq!(row["windows"][0]["usedPercent"], json!(25));
    assert_eq!(row["balance"]["amount"], json!(60));
    assert_eq!(row["balance"]["allTimeSpend"], json!(20));
    assert_eq!(row["balance"]["requestCount"], json!(7));
    assert_eq!(row["balance"]["quotaGroup"], json!("vip"));
    assert_eq!(row["balance"]["todaySpend"], json!(3));
    assert_eq!(row["balance"]["weekSpend"], json!(3));
    assert_eq!(row["balance"]["monthSpend"], json!(3));
    let serialized = serde_json::to_string(row).unwrap();
    assert!(!serialized.contains(ACCESS));
    assert!(!serialized.contains("newapi-access"));

    let requests = fixture.requests.lock().unwrap().clone();
    let self_req = requests
        .iter()
        .find(|r| r.path == "/api/user/self")
        .expect("self request");
    assert_eq!(
        self_req.headers.get("authorization").unwrap(),
        &format!("Bearer {ACCESS}")
    );
    assert_eq!(self_req.headers.get("new-api-user").unwrap(), "42");
    assert_eq!(self_req.headers.get("accept").unwrap(), "application/json");
    assert!(requests.iter().any(|r| r.path == "/api/status"));
    let data_paths = requests
        .iter()
        .filter(|r| r.path.starts_with("/api/data/self?"))
        .count();
    assert_eq!(data_paths, 3, "today/week/month enrichment requests");
    assert!(
        !requests.iter().any(|r| r.path == "/api/usage/token/"),
        "access token lane shadows the API key"
    );
}

#[tokio::test]
async fn newapi_token_success_uses_token_lane_and_expiry() {
    let fixture = make_fixture(ok_routes);
    let registry = thirdparty_registry(token_env(&fixture.base));
    let out = rows(&registry).await;
    let row = &out[0];
    assert_eq!(row["adapterId"], json!("newapi-token"));
    assert_eq!(row["planLabel"], json!("API key"));
    assert_eq!(row["windows"][0]["label"], json!("Token quota"));
    assert_eq!(row["windows"][0]["remaining"], json!(25));
    assert_eq!(row["windows"][0]["limit"], json!(37.5));
    assert_eq!(
        row["balance"]["expiresAt"],
        json!("2027-01-15T08:00:00.000Z")
    );
    let requests = fixture.requests.lock().unwrap().clone();
    let token_req = requests
        .iter()
        .find(|r| r.path == "/api/usage/token/")
        .expect("token request");
    assert_eq!(
        token_req.headers.get("authorization").unwrap(),
        &format!("Bearer {API_KEY}")
    );
    assert!(!requests.iter().any(|r| r.path == "/api/user/self"));
}

#[tokio::test]
async fn status_quota_errors_retry_after_and_optional_enrichment_failure_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = make_fixture(move |path| {
            if path == "/api/user/self" {
                (status, "{}".into())
            } else {
                ok_routes(path)
            }
        });
        let registry = thirdparty_registry(account_env(&fixture.base));
        let (out, reports) = rows_with_reports(&registry, json!({})).await;
        assert_eq!(out[0]["status"], json!(expected));
        if status == 429 {
            assert!(
                reports.iter().any(|ms| *ms > 0.0),
                "Retry-After must reach runtime"
            );
        }
        assert!(out[0]["windows"].as_array().unwrap().is_empty());
    }

    let fixture = make_fixture(|path| {
        if path.starts_with("/api/data/self") {
            (500, "{}".into())
        } else {
            ok_routes(path)
        }
    });
    let registry = thirdparty_registry(account_env(&fixture.base));
    let out = rows(&registry).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert!(out[0]["balance"]["todaySpend"].is_null());

    let fixture = make_fixture(|path| {
        if path == "/api/status" {
            (500, "{}".into())
        } else {
            ok_routes(path)
        }
    });
    let registry = thirdparty_registry(account_env(&fixture.base));
    let out = rows(&registry).await;
    assert_eq!(out[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn missing_or_shadowed_environment_never_networks_and_scoped_refresh_filters() {
    let fixture = make_fixture(ok_routes);
    let registry = thirdparty_registry(HashMap::new());
    let out = rows(&registry).await;
    assert_eq!(out[0]["status"], json!("notConfigured"));
    assert!(fixture.requests.lock().unwrap().is_empty());

    let mut env = account_env(&fixture.base);
    env.insert(
        "TOKEN_MONITOR_NEWAPI_BASE_URL".into(),
        String::from("not a url"),
    );
    env.insert("TOKEN_MONITOR_NEWAPI_API_KEY".into(), API_KEY.into());
    let registry = thirdparty_registry(env);
    let out = rows(&registry).await;
    assert_eq!(
        out[0]["status"],
        json!("notConfigured"),
        "access-token lane must not fall back to api key"
    );

    let registry = thirdparty_registry(account_env(&fixture.base));
    let out = rows_with_reports(
        &registry,
        json!({"limitRefreshScope":{"provider":"thirdparty","accountName":"other"}}),
    )
    .await
    .0;
    assert_eq!(out[0]["status"], json!("notConfigured"));
}

#[tokio::test]
async fn cancellation_malformed_success_redirect_and_enrichment_timeout_are_bounded() {
    let fixture = make_fixture(ok_routes);
    let registry = thirdparty_registry(account_env(&fixture.base));
    let cancel = CancellationToken::default();
    cancel.cancel();
    let ProbeOutcome::Rows(out) = registry("thirdparty").unwrap()(
        dispatch(json!({})),
        ProbeContext {
            report_retry_after: Arc::new(|_| {}),
            cancel,
        },
    )
    .await
    else {
        panic!("rows")
    };
    assert_eq!(out[0]["status"], json!("unavailable"));

    let fixture = make_fixture(|path| {
        if path == "/api/user/self" {
            (
                200,
                json!({"success":true,"data":{"quota":"bad","used_quota":1}}).to_string(),
            )
        } else {
            ok_routes(path)
        }
    });
    let registry = thirdparty_registry(account_env(&fixture.base));
    assert_eq!(rows(&registry).await[0]["status"], json!("unavailable"));

    let fixture = make_fixture(|path| {
        if path == "/api/user/self" {
            (302, "{}".into())
        } else {
            ok_routes(path)
        }
    });
    let registry = thirdparty_registry(account_env(&fixture.base));
    assert_eq!(rows(&registry).await[0]["status"], json!("unavailable"));

    let fixture = make_fixture_full(|path, _| {
        if path.starts_with("/api/data/self") {
            thread::sleep(Duration::from_millis(120));
        }
        ok_routes(path)
    });
    let registry = thirdparty_registry_with_enrichment_timeout(account_env(&fixture.base), 20);
    let started = std::time::Instant::now();
    let out = rows(&registry).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert!(out[0]["balance"]["todaySpend"].is_null());
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
async fn body_rejection_and_fail_closed_proxy_do_not_become_success_or_direct_network() {
    let fixture = make_fixture(|path| {
        if path == "/api/user/self" {
            (200, json!({"success":false,"data":{"quota":1}}).to_string())
        } else {
            ok_routes(path)
        }
    });
    let registry = thirdparty_registry(account_env(&fixture.base));
    assert_eq!(rows(&registry).await[0]["status"], json!("unavailable"));

    let fixture = make_fixture(ok_routes);
    let mut env = account_env(&fixture.base);
    env.insert("http_proxy".into(), String::new());
    env.insert("HTTP_PROXY".into(), String::from("http://127.0.0.1:1"));
    let registry = thirdparty_registry(env);
    let out = rows(&registry).await;
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert!(
        !fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.path == "/api/user/self"),
        "an invalid proxy must fail closed rather than fall back to a direct request"
    );
}

#[tokio::test]
async fn retry_after_enters_runtime_backoff_and_dispatches_retry() {
    let fixture = make_fixture(|path| {
        if path == "/api/user/self" {
            (429, "{}".into())
        } else {
            ok_routes(path)
        }
    });
    let registry = thirdparty_registry(account_env(&fixture.base));
    let config = config_from_agent(true, "thirdparty", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let count = fixture
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.path == "/api/user/self")
                .count();
            if count >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("Retry-After did not produce a retry");
    handle.stop();
}

#[tokio::test]
async fn production_registry_dispatches_thirdparty_and_unported_stay_missing() {
    let registry = production_registry();
    assert!(registry("thirdparty").is_some());
    assert!(registry("cline").is_some());
    for provider in ["grok", "opencode", "typesafe", "claude", "codex", "cursor"] {
        assert!(
            registry(provider).is_none(),
            "{provider} must stay missing-fetcher"
        );
    }
}
