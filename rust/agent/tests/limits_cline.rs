use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;
use std::time::Duration;
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    cline_registry, cline_registry_with_timeout, production_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};
#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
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
    let mut buffer = [0u8; 1024];
    while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    let head_end = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|p| p + 4)
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let first: Vec<String> = lines
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .map(String::from)
        .collect();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while bytes.len() < head_end + length {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    RecordedRequest {
        method: first.first().cloned().unwrap_or_default(),
        path: first.get(1).cloned().unwrap_or_default(),
        headers,
        body: String::from_utf8_lossy(&bytes[head_end..(head_end + length).min(bytes.len())])
            .into_owned(),
    }
}

fn write_response(
    stream: &mut std::net::TcpStream,
    status: u16,
    body: &str,
    retry_after: Option<&str>,
) {
    let reason = match status {
        200 => "OK",
        301 => "Moved Permanently",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let extra = retry_after
        .map(|v| format!("retry-after: {v}\r\n"))
        .unwrap_or_default();
    let redirect = if status == 301 {
        "location: /moved\r\n"
    } else {
        ""
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}{redirect}connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn start_fixture(
    route: impl Fn(&str) -> (u16, String, Option<String>) + Send + Sync + 'static,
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
                seen.lock().unwrap().push(request.clone());
                let (status, body, retry_after) = route(&request.path);
                write_response(&mut stream, status, &body, retry_after.as_deref());
            });
        }
    });
    Fixture { base, requests }
}

fn write_providers(home: &std::path::Path, providers: Value) {
    let settings = home.join("settings");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(
        settings.join("providers.json"),
        json!({"version":1,"providers":providers}).to_string(),
    )
    .unwrap();
}

fn temp_home() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "token-monitor-cline-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    cline_registry(env, fixture.base.clone())
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("cline"),
        config,
        scope: json!({}),
        reason: String::from("test"),
        deadline_ms: 5_000.0,
    }
}

async fn fetch_rows_with_reports(
    registry: &LimitsFetcherRegistry,
    config: Value,
) -> (Vec<Value>, Vec<f64>) {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let seen = reports.clone();
    let outcome = registry("cline").unwrap()(
        dispatch_request(config),
        ProbeContext {
            report_retry_after: Arc::new(move |value| seen.lock().unwrap().push(value)),
            cancel: CancellationToken::default(),
        },
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    (rows, reports.lock().unwrap().clone())
}

async fn fetch_rows_with_cancel(
    registry: &LimitsFetcherRegistry,
    config: Value,
    cancel: CancellationToken,
) -> Vec<Value> {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let seen = reports.clone();
    let outcome = registry("cline").unwrap()(
        dispatch_request(config),
        ProbeContext {
            report_retry_after: Arc::new(move |value| seen.lock().unwrap().push(value)),
            cancel,
        },
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows
}

fn env_with_key(home: &std::path::Path, key: &str) -> HashMap<String, String> {
    HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (String::from("CLINE_API_KEY"), String::from(key)),
    ])
}

fn routed_body(path: &str) -> String {
    if path.starts_with("/api/v1/users/me/plan/usage-limits") || path == "/moved" {
        r#"{"success":true,"data":{"limits":[{"type":"weekly","percentUsed":40}]}}"#
    } else if path == "/api/v1/users/me" {
        r#"{"success":true,"data":{"id":"usr-1","email":"Key@Example.com"}}"#
    } else if path.contains("/balance") {
        r#"{"success":true,"data":{"userId":"usr-1","balance":500000}}"#
    } else {
        r#"{"success":true,"data":{"items":[]}}"#
    }
    .to_string()
}

#[tokio::test]
async fn cline_api_key_success_shape_order_identity_balance_spend_and_secret_hygiene() {
    let fixture = start_fixture(|path| {
        let body = if path.starts_with("/api/v1/users/me/plan/usage-limits") {
            r#"{"success":true,"data":{"limits":[{"type":"weekly","percentUsed":40,"resetsAt":"2026-09-28T00:00:00Z"}]}}"#
        } else if path == "/api/v1/users/me" {
            r#"{"success":true,"data":{"id":"usr-1","email":"Key@Example.com"}}"#
        } else if path.starts_with("/api/v1/users/usr-1/balance") {
            r#"{"success":true,"data":{"userId":"usr-1","balance":500000}}"#
        } else {
            r#"{"success":true,"data":{"items":[{"aiModelName":"kimi","costUsd":2364975},{"aiModelName":"cline-free/kimi","costUsd":2179200}]}}"#
        }.to_string();
        (200, body, None)
    });
    let home = temp_home();
    let env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("CLINE_API_KEY"),
            String::from("  'sk-secret'  "),
        ),
    ]);
    let (rows, _) = fetch_rows_with_reports(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["accountEmail"], json!("key@example.com"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(row["windows"][0]["kind"], json!("weekly"));
    assert_eq!(row["windows"][1]["metric"], json!("credits"));
    assert_eq!(row["windows"][1]["remaining"], json!(0.5));
    assert_eq!(row["windows"][2]["metric"], json!("spend"));
    assert_eq!(row["windows"][2]["used"], json!(0.02364975));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].path, "/api/v1/users/me/plan/usage-limits");
    assert_eq!(requests[1].path, "/api/v1/users/me");
    assert_eq!(requests[2].path, "/api/v1/users/usr-1/balance");
    assert!(
        requests[3]
            .path
            .starts_with("/api/v1/users/usr-1/usages/daily?startDate=")
    );
    assert!(
        requests
            .iter()
            .all(|r| r.headers.get("authorization") == Some(&String::from("Bearer sk-secret")))
    );
    assert!(requests.iter().all(|r| r.method == "GET"));
    assert!(requests.iter().all(|r| r.body.is_empty()));
    assert!(
        requests
            .iter()
            .all(|r| r.headers.get("accept") == Some(&String::from("application/json")))
    );
    assert!(format!("{rows:?}").find("sk-secret").is_none());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cline_discovered_signin_uses_workos_token_and_collapses_same_account_api_key() {
    let fixture = start_fixture(|path| {
        if path.starts_with("/api/v1/users/me/plan/usage-limits") {
            (
                200,
                r#"{"success":true,"data":{"limits":[{"type":"five_hour","percentUsed":3}]}}"#
                    .into(),
                None,
            )
        } else if path == "/api/v1/users/me" {
            (
                200,
                r#"{"success":true,"data":{"id":"usr-1","email":"User@Example.com"}}"#.into(),
                None,
            )
        } else if path.contains("/balance") {
            (
                200,
                r#"{"success":true,"data":{"userId":"usr-1","balance":0}}"#.into(),
                None,
            )
        } else {
            (200, r#"{"success":true,"data":{"items":[]}}"#.into(), None)
        }
    });
    let home = temp_home();
    write_providers(
        &home,
        json!({"cline":{"settings":{"auth":{"accessToken":"jwt-bare","accountId":"usr-1","metadata":{"userInfo":{"email":"User@Example.com"}}}}}}),
    );
    let mut env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("CLINE_DATA_DIR"),
            home.to_string_lossy().into_owned(),
        ),
    ]);
    env.insert(String::from("CLINE_API_KEY"), String::from("sk-key"));
    let (rows, _) = fetch_rows_with_reports(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(
        rows.len(),
        1,
        "duplicate upstream identity must collapse: {rows:?}"
    );
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    assert_eq!(
        rows[0]["accountKeyAliases"].as_array().map(Vec::len),
        Some(1)
    );
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests[0].headers.get("authorization"),
        Some(&String::from("Bearer workos:jwt-bare"))
    );
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cline_http_status_retry_after_and_unconfigured_no_network() {
    let fixture = start_fixture(|path| {
        if path.contains("usage-limits") {
            (429, "{}".into(), Some("2".into()))
        } else {
            (200, r#"{"success":true,"data":{}}"#.into(), None)
        }
    });
    let env = HashMap::from([
        (String::from("CLINE_API_KEY"), String::from("sk")),
        (
            String::from("HOME"),
            temp_home().to_string_lossy().into_owned(),
        ),
    ]);
    let (rows, reports) = fetch_rows_with_reports(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(rows[0]["status"], json!("sourceRateLimited"));
    assert_eq!(reports, vec![2000.0]);
    let fixture2 = start_fixture(|_| (200, "{}".into(), None));
    let env = HashMap::from([(
        String::from("HOME"),
        temp_home().to_string_lossy().into_owned(),
    )]);
    let (rows2, _) = fetch_rows_with_reports(&registry_for(&fixture2, env), json!({})).await;
    assert!(rows2.is_empty());
    assert!(fixture2.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cline_http_statuses_stop_only_on_unauthorized_and_keep_credit_lane() {
    for (status, expected, request_count) in [
        (401u16, "unauthorized", 1usize),
        (403, "unavailable", 4),
        (500, "unavailable", 4),
    ] {
        let fixture = start_fixture(move |path| {
            if path.starts_with("/api/v1/users/me/plan/usage-limits") {
                (status, String::from("{}"), None)
            } else {
                (200, routed_body(path), None)
            }
        });
        let home = temp_home();
        let (rows, _) = fetch_rows_with_reports(
            &registry_for(&fixture, env_with_key(&home, "sk-status")),
            json!({}),
        )
        .await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], json!(expected));
        assert_eq!(fixture.requests.lock().unwrap().len(), request_count);
        if status == 401 {
            assert!(
                rows[0]["accountKey"]
                    .as_str()
                    .unwrap()
                    .starts_with("sha256:")
            );
            assert!(rows[0]["windows"].as_array().unwrap().is_empty());
        } else {
            assert!(
                rows[0]["accountKey"]
                    .as_str()
                    .unwrap()
                    .starts_with("sha256:")
            );
            assert_eq!(rows[0]["windows"].as_array().unwrap().len(), 1);
            assert_eq!(rows[0]["windows"][0]["metric"], json!("credits"));
        }
        std::fs::remove_dir_all(home).ok();
    }
}

#[tokio::test]
async fn cline_planless_404_is_no_plan_answer_until_credit_availability_is_known() {
    let with_credit = start_fixture(|path| {
        if path.starts_with("/api/v1/users/me/plan/usage-limits") {
            (404, String::from("{}"), None)
        } else {
            (200, routed_body(path), None)
        }
    });
    let home = temp_home();
    let (rows, _) = fetch_rows_with_reports(
        &registry_for(&with_credit, env_with_key(&home, "sk-planless")),
        json!({}),
    )
    .await;
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["windows"].as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["windows"][0]["metric"], json!("credits"));
    std::fs::remove_dir_all(home).ok();

    let no_credit = start_fixture(|path| {
        if path.starts_with("/api/v1/users/me/plan/usage-limits") {
            (404, String::from("{}"), None)
        } else if path.contains("/balance") {
            (500, String::from("{}"), None)
        } else {
            (200, routed_body(path), None)
        }
    });
    let home = temp_home();
    let (rows, _) = fetch_rows_with_reports(
        &registry_for(&no_credit, env_with_key(&home, "sk-planless")),
        json!({}),
    )
    .await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert!(
        rows[0]["accountKey"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert!(rows[0]["windows"].as_array().unwrap().is_empty());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cline_invalid_or_anti_bot_plan_body_is_unavailable_but_does_not_hide_credit() {
    let fixture = start_fixture(|path| {
        if path.starts_with("/api/v1/users/me/plan/usage-limits") {
            (
                200,
                String::from("<html><title>Just a moment</title></html>"),
                None,
            )
        } else {
            (200, routed_body(path), None)
        }
    });
    let home = temp_home();
    let (rows, _) = fetch_rows_with_reports(
        &registry_for(&fixture, env_with_key(&home, "sk-antibot")),
        json!({}),
    )
    .await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert_eq!(rows[0]["windows"].as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["windows"][0]["metric"], json!("credits"));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cline_follows_redirects_and_plain_fetch_lane_does_not_use_env_proxy() {
    let fixture = start_fixture(|path| {
        if path.starts_with("/api/v1/users/me/plan/usage-limits") {
            (301, String::new(), None)
        } else {
            (200, routed_body(path), None)
        }
    });
    let home = temp_home();
    let mut env = env_with_key(&home, "sk-redirect");
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    let (rows, _) = fetch_rows_with_reports(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(rows[0]["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests[0].path, "/api/v1/users/me/plan/usage-limits");
    assert_eq!(requests[1].path, "/moved");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cline_cancelled_probe_never_reaches_network_or_commits_retirement() {
    let fixture = start_fixture(|_| (200, String::from("{}"), None));
    let home = temp_home();
    let registry = registry_for(&fixture, env_with_key(&home, "sk-cancelled"));
    let cancel = CancellationToken::default();
    cancel.cancel();
    let rows = fetch_rows_with_cancel(
        &registry,
        json!({"previousLimits":{"providers":[{"provider":"cline","accountKey":"sha256:held","status":"ok","windows":[{}]}]}}),
        cancel,
    )
    .await;
    assert!(rows.is_empty());
    assert!(fixture.requests.lock().unwrap().is_empty());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cline_request_timeout_maps_to_unavailable_without_deadlocking_probe() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || while let Ok((_stream, _)) = listener.accept() {});
    let home = temp_home();
    let registry = cline_registry_with_timeout(env_with_key(&home, "sk-timeout"), base, 20);
    let started = std::time::Instant::now();
    let (rows, _) = fetch_rows_with_reports(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert!(started.elapsed() < Duration::from_secs(2));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cline_malformed_discovery_protects_app_rows_while_signed_out_store_retires() {
    let fixture = start_fixture(|_| panic!("discovery failures must not reach the network"));
    let home = temp_home();
    let settings = home.join("settings");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("providers.json"), "{ not json").unwrap();
    let env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("CLINE_DATA_DIR"),
            home.to_string_lossy().into_owned(),
        ),
    ]);
    let previous = json!({"previousLimits":{"providers":[{"provider":"cline","accountKey":"sha256:previous-app","sourceDetail":"app","status":"ok","windows":[{}]}]}});
    let (rows, _) =
        fetch_rows_with_reports(&registry_for(&fixture, env.clone()), previous.clone()).await;
    assert!(
        rows.is_empty(),
        "unavailable discovery must suppress retirement: {rows:?}"
    );

    write_providers(&home, json!({"cline":{"settings":{"auth":{}}}}));
    let (rows, _) = fetch_rows_with_reports(&registry_for(&fixture, env), previous).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["removed"], json!(true));
    assert_eq!(rows[0]["accountKey"], json!("sha256:previous-app"));
    assert!(fixture.requests.lock().unwrap().is_empty());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cline_scoped_refresh_selects_only_requested_discovered_identity() {
    let fixture = start_fixture(|path| (200, routed_body(path), None));
    let home = temp_home();
    write_providers(
        &home,
        json!({"cline":{"settings":{"auth":{"accessToken":"workos:stored","accountId":"usr-1","metadata":{"userInfo":{"email":"User@Example.com"}}}}}}),
    );
    let mut env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("CLINE_DATA_DIR"),
            home.to_string_lossy().into_owned(),
        ),
    ]);
    env.insert(String::from("CLINE_API_KEY"), String::from("sk-key"));
    let registry = registry_for(&fixture, env);
    let (initial, _) = fetch_rows_with_reports(&registry, json!({})).await;
    assert_eq!(initial.len(), 1);
    let target = initial[0]["accountKey"].as_str().unwrap().to_string();
    assert_eq!(initial[0]["sourceDetail"], json!("app"));
    let before = fixture.requests.lock().unwrap().len();
    let (scoped, _) = fetch_rows_with_reports(
        &registry,
        json!({
            "limitRefreshScope":{"provider":"cline","accountKey":target},
            "previousLimits":{"providers":initial}
        }),
    )
    .await;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["accountKey"], json!(target));
    assert_eq!(scoped[0]["sourceDetail"], json!("app"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before + 3);
    std::fs::remove_dir_all(home).ok();
}

#[test]
fn cline_production_registry_dispatch_positive_and_other_unported_negative() {
    assert!(production_registry()("cline").is_some());
    assert!(production_registry()("codex").is_none());
    assert!(production_registry()("typesafe").is_none());
}
