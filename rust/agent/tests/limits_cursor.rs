use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    CursorEndpoints, cursor_registry, cursor_registry_with_timeouts, production_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Clone)]
struct FixtureResponse {
    status: u16,
    body: String,
    retry_after: Option<String>,
    delay_ms: u64,
}

impl FixtureResponse {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body: body.to_string(),
            retry_after: None,
            delay_ms: 0,
        }
    }
}

struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

static NEXT_HOME_ID: AtomicUsize = AtomicUsize::new(0);

fn temp_home() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "token-monitor-cursor-test-{}-{}",
        std::process::id(),
        NEXT_HOME_ID.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn write_credentials(home: &std::path::Path, contents: &str) {
    let dir = home.join(".config").join("tokscale");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cursor-credentials.json"), contents).unwrap();
}

fn write_credentials_json(home: &std::path::Path, accounts: Value, active: Option<&str>) {
    write_credentials(
        home,
        json!({"activeAccountId":active,"accounts":accounts})
            .to_string()
            .as_str(),
    );
}

fn env_with_home(home: &std::path::Path) -> HashMap<String, String> {
    HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())])
}

fn endpoints(base: &str) -> CursorEndpoints {
    CursorEndpoints {
        usage_summary: format!("{base}/api/usage-summary"),
        auth_me: format!("{base}/api/auth/me"),
        request_usage: format!("{base}/api/usage"),
        sand_usage: format!("{base}/api/dashboard/get-sand-usage-status"),
        plan_info: format!("{base}/api/dashboard/get-plan-info"),
        prepaid_billing: format!("{base}/api/dashboard/get-user-prepaid-billing"),
        current_period_usage: format!("{base}/rpc/GetCurrentPeriodUsage"),
    }
}

fn session(user: &str, access: &str) -> String {
    format!("{user}%3A%3A{access}")
}

fn read_request(stream: &mut std::net::TcpStream) -> RecordedRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 2048];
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
        .map(|position| position + 4)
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
        .and_then(|value| value.parse().ok())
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

fn write_response(stream: &mut std::net::TcpStream, response: &FixtureResponse) {
    let reason = match response.status {
        200 => "OK",
        301 => "Moved Permanently",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let retry = response
        .retry_after
        .as_ref()
        .map(|value| format!("retry-after: {value}\r\n"))
        .unwrap_or_default();
    let location = if response.status == 301 {
        "location: /moved\r\n"
    } else {
        ""
    };
    let wire = format!(
        "HTTP/1.1 {} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}{}connection: close\r\n\r\n{}",
        response.status,
        reason,
        response.body.len(),
        retry,
        location,
        response.body
    );
    let _ = stream.write_all(wire.as_bytes());
}

fn start_fixture(
    route: impl Fn(&RecordedRequest) -> FixtureResponse + Send + Sync + 'static,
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
                let response = route(&request);
                if response.delay_ms > 0 {
                    thread::sleep(Duration::from_millis(response.delay_ms));
                }
                write_response(&mut stream, &response);
            });
        }
    });
    Fixture { base, requests }
}

fn legacy_summary() -> Value {
    json!({
        "billingCycleEnd":"2026-06-01T00:00:00Z",
        "membershipType":"pro",
        "individualUsage":{"plan":{"totalPercentUsed":70}}
    })
}

fn legacy_user() -> Value {
    json!({"email":"alpha@example.com","name":"Alpha","sub":"user_alpha"})
}

fn legacy_route(request: &RecordedRequest) -> FixtureResponse {
    match request.path.as_str() {
        "/api/usage-summary" => FixtureResponse::json(200, legacy_summary()),
        "/api/auth/me" => FixtureResponse::json(200, legacy_user()),
        "/api/usage?user=user_alpha" => FixtureResponse::json(
            200,
            json!({"gpt-4":{"numRequestsTotal":7,"maxRequestUsage":10}}),
        ),
        "/api/dashboard/get-sand-usage-status" | "/api/dashboard/get-plan-info" => {
            FixtureResponse::json(200, json!({}))
        }
        _ => FixtureResponse::json(404, json!({})),
    }
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("cursor"),
        config,
        scope: json!({}),
        reason: String::from("test"),
        deadline_ms: 5_000.0,
    }
}

fn probe_context(cancel: CancellationToken, reports: Arc<Mutex<Vec<f64>>>) -> ProbeContext {
    ProbeContext {
        report_retry_after: Arc::new(move |value| reports.lock().unwrap().push(value)),
        cancel,
    }
}

async fn fetch_rows_with_cancel(
    registry: &LimitsFetcherRegistry,
    config: Value,
    cancel: CancellationToken,
) -> (Vec<Value>, Vec<f64>) {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("cursor").unwrap()(
        dispatch_request(config),
        probe_context(cancel, reports.clone()),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("cursor must return rows")
    };
    (rows, reports.lock().unwrap().clone())
}

async fn fetch_rows(registry: &LimitsFetcherRegistry, config: Value) -> (Vec<Value>, Vec<f64>) {
    fetch_rows_with_cancel(registry, config, CancellationToken::default()).await
}

fn count_path(requests: &[RecordedRequest], path: &str) -> usize {
    requests
        .iter()
        .filter(|request| request.path == path)
        .count()
}

fn position_path(requests: &[RecordedRequest], path: &str) -> usize {
    requests
        .iter()
        .position(|request| request.path == path)
        .unwrap_or(usize::MAX)
}

fn one_account(home: &std::path::Path, token: &str) {
    write_credentials_json(
        home,
        json!({
            "acct":{"sessionToken":token,"userId":"user_alpha","label":"Stored Alpha"}
        }),
        Some("acct"),
    );
}

#[tokio::test]
async fn missing_bad_or_empty_credentials_return_not_configured_without_network() {
    let fixture = start_fixture(legacy_route);
    for contents in [
        None,
        Some(String::from("{not-json")),
        Some(json!({"accounts":{}}).to_string()),
        Some(json!({"accounts":{"bad":{"sessionToken":""},"alsoBad":1}}).to_string()),
    ] {
        let home = temp_home();
        if let Some(contents) = contents {
            write_credentials(&home, &contents);
        }
        let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
        let (rows, _) = fetch_rows(&registry, json!({})).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["provider"], json!("cursor"));
        assert_eq!(rows[0]["status"], json!("notConfigured"));
        assert_eq!(rows[0]["source"], json!("web"));
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
        std::fs::remove_dir_all(home).ok();
    }
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn legacy_success_matches_js_shape_request_concurrency_headers_and_secret_hygiene() {
    let fixture = start_fixture(legacy_route);
    let home = temp_home();
    let token = session("user_alpha", "header.payload.signature");
    one_account(&home, &token);
    let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
    let (rows, reports) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["provider"], json!("cursor"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(
        row["accountLabel"],
        json!(""),
        "normalization intentionally strips email-shaped labels while preserving accountEmail"
    );
    assert_eq!(row["accountEmail"], json!("alpha@example.com"));
    assert_eq!(row["planLabel"], json!("Pro"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert!(row.get("invalidateCachedWindowLabels").is_none());
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["productId"], json!("cursor"));
    assert_eq!(windows[0]["label"], json!("Requests"));
    assert_eq!(windows[0]["kind"], json!("billing"));
    assert_eq!(windows[0]["used"], json!(7));
    assert_eq!(windows[0]["limit"], json!(10));
    assert_eq!(windows[0]["remaining"], json!(3));
    assert_eq!(windows[0]["usedPercent"], json!(70));
    assert_eq!(windows[0]["resetsAt"], json!("2026-06-01T00:00:00.000Z"));
    assert_eq!(windows[0]["resetDescription"], json!("Cursor pro"));
    assert!(reports.is_empty());
    let serialized = serde_json::to_string(row).unwrap();
    assert!(!serialized.contains(&token));
    assert!(!serialized.contains("header.payload.signature"));

    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(count_path(&requests, "/api/usage-summary"), 1);
    assert_eq!(count_path(&requests, "/api/auth/me"), 1);
    assert_eq!(count_path(&requests, "/api/usage?user=user_alpha"), 1);
    assert_eq!(
        count_path(&requests, "/api/dashboard/get-sand-usage-status"),
        1
    );
    assert_eq!(count_path(&requests, "/api/dashboard/get-plan-info"), 1);
    assert_eq!(
        count_path(&requests, "/api/dashboard/get-user-prepaid-billing"),
        0
    );
    assert_eq!(count_path(&requests, "/rpc/GetCurrentPeriodUsage"), 0);
    assert!(
        position_path(&requests, "/api/usage?user=user_alpha")
            > position_path(&requests, "/api/auth/me"),
        "legacy request usage is causally after auth/me identity resolution"
    );
    let summary = requests
        .iter()
        .find(|request| request.path == "/api/usage-summary")
        .unwrap();
    assert_eq!(summary.method, "GET");
    assert_eq!(summary.headers.get("accept").unwrap(), "*/*");
    assert_eq!(
        summary.headers.get("accept-language").unwrap(),
        "en-US,en;q=0.9"
    );
    assert_eq!(
        summary.headers.get("referer").unwrap(),
        "https://cursor.com/dashboard"
    );
    assert_eq!(summary.headers.get("user-agent").unwrap(), USER_AGENT);
    assert_eq!(
        summary.headers.get("cookie").unwrap(),
        &format!("WorkosCursorSessionToken={token}")
    );
    assert!(!summary.headers.contains_key("authorization"));
    for path in [
        "/api/dashboard/get-sand-usage-status",
        "/api/dashboard/get-plan-info",
    ] {
        let dashboard = requests
            .iter()
            .find(|request| request.path == path)
            .unwrap();
        assert_eq!(dashboard.method, "POST");
        assert_eq!(dashboard.body, "{}");
        assert_eq!(dashboard.headers.get("accept").unwrap(), "application/json");
        assert_eq!(
            dashboard.headers.get("content-type").unwrap(),
            "application/json"
        );
        assert_eq!(
            dashboard.headers.get("origin").unwrap(),
            "https://cursor.com"
        );
        assert!(!dashboard.headers.contains_key("authorization"));
    }
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn unified_success_prefers_current_period_and_uses_prepaid_balance() {
    let access = "header.payload.signature";
    let fixture = start_fixture(move |request| match request.path.as_str() {
        "/api/usage-summary" => FixtureResponse::json(
            200,
            json!({"billingCycleEnd":"2026-06-01T00:00:00Z","membershipType":"pro_plus","individualUsage":{"plan":{"used":500,"limit":2000}}}),
        ),
        "/api/auth/me" => FixtureResponse::json(200, legacy_user()),
        "/api/usage?user=user_alpha" => FixtureResponse::json(200, json!({})),
        "/api/dashboard/get-sand-usage-status" => FixtureResponse::json(
            200,
            json!({"usagePercent":45,"isUnified":true,"hasNonZeroIncludedLimit":true}),
        ),
        "/api/dashboard/get-plan-info" => FixtureResponse::json(
            200,
            json!({"isMerged":true,"planInfo":{"planName":"Premium","includedUsagePeriod":"INCLUDED_USAGE_PERIOD_WEEKLY","includedUsageResetsAt":"1792800000000","billingCycleEnd":"1793179761487"}}),
        ),
        "/api/dashboard/get-user-prepaid-billing" => FixtureResponse::json(
            200,
            json!({"billingMode":"PREPAID_BILLING_MODE_PREPAID","availableCents":"1446"}),
        ),
        "/rpc/GetCurrentPeriodUsage" => {
            FixtureResponse::json(200, json!({"planUsage":{"totalPercentUsed":"12.5"}}))
        }
        _ => FixtureResponse::json(404, json!({})),
    });
    let home = temp_home();
    let token = session("user_alpha", access);
    one_account(&home, &token);
    let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    let row = &rows[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["planLabel"], json!("Pro+"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["label"], json!("Included usage"));
    assert_eq!(windows[0]["kind"], json!("weekly"));
    assert_eq!(windows[0]["usedPercent"], json!(12.5));
    assert_eq!(windows[0]["windowMinutes"], json!(10080));
    assert_eq!(windows[0]["resetsAt"], json!("2026-10-24T00:00:00.000Z"));
    assert_eq!(windows[1]["label"], json!("Prepaid balance"));
    assert_eq!(windows[1]["metric"], json!("credits"));
    assert_eq!(windows[1]["currency"], json!("USD"));
    assert_eq!(windows[1]["remaining"], json!(14.46));
    assert_eq!(windows[1]["showMeter"], json!(false));
    assert_eq!(windows[1]["productId"], json!("cursor"));

    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(
        count_path(&requests, "/api/dashboard/get-user-prepaid-billing"),
        1
    );
    assert_eq!(count_path(&requests, "/rpc/GetCurrentPeriodUsage"), 1);
    let current = requests
        .iter()
        .find(|request| request.path == "/rpc/GetCurrentPeriodUsage")
        .unwrap();
    assert_eq!(current.method, "POST");
    assert_eq!(current.body, "{}");
    assert_eq!(current.headers.get("accept").unwrap(), "application/json");
    assert_eq!(
        current.headers.get("content-type").unwrap(),
        "application/json"
    );
    assert_eq!(
        current.headers.get("connect-protocol-version").unwrap(),
        "1"
    );
    assert_eq!(
        current.headers.get("authorization").unwrap(),
        &format!("Bearer {access}")
    );
    assert!(!current.headers.contains_key("cookie"));
    let serialized = serde_json::to_string(row).unwrap();
    assert!(!serialized.contains(access));
    assert!(!serialized.contains(&token));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn unknown_plan_keeps_independent_windows_and_invalidates_legacy_labels() {
    let fixture = start_fixture(|request| match request.path.as_str() {
        "/api/usage-summary" => FixtureResponse::json(
            200,
            json!({
                "billingCycleEnd":"2026-06-01T00:00:00Z",
                "membershipType":"enterprise",
                "individualUsage":{
                    "plan":{"totalPercentUsed":12,"autoPercentUsed":20,"apiPercentUsed":30},
                    "overall":{"used":1000,"limit":2000,"remaining":1000},
                    "onDemand":{"used":500}
                },
                "teamUsage":{"pooled":{"used":1000,"limit":2000,"remaining":1000}}
            }),
        ),
        "/api/auth/me" => FixtureResponse::json(200, json!({})),
        "/api/dashboard/get-sand-usage-status" | "/api/dashboard/get-plan-info" => {
            FixtureResponse::json(500, json!({}))
        }
        _ => FixtureResponse::json(404, json!({})),
    });
    let home = temp_home();
    one_account(&home, "opaque-token");
    let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    let row = &rows[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!("Stored Alpha"));
    assert_eq!(row["planLabel"], json!("Enterprise"));
    assert_eq!(
        row["invalidateCachedWindowLabels"],
        json!(["Requests", "Cursor Models", "Other Models", "Overall"])
    );
    let labels: Vec<Value> = row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|window| window["label"].clone())
        .collect();
    assert_eq!(labels, vec![json!("Team pool"), json!("On-demand spend")]);
    assert!(!labels.contains(&json!("Requests")));
    assert!(!labels.contains(&json!("Cursor Models")));
    assert!(!labels.contains(&json!("Other Models")));
    assert!(!labels.contains(&json!("Overall")));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn accounts_are_normalized_active_first_then_js_label_sorted() {
    let fixture = start_fixture(|request| match request.path.as_str() {
        "/api/usage-summary" => FixtureResponse::json(200, legacy_summary()),
        "/api/auth/me" => FixtureResponse::json(200, json!({})),
        "/api/dashboard/get-sand-usage-status" | "/api/dashboard/get-plan-info" => {
            FixtureResponse::json(200, json!({}))
        }
        _ => FixtureResponse::json(404, json!({})),
    });
    let home = temp_home();
    write_credentials_json(
        &home,
        json!({
            "id-bravo":{"sessionToken":"bravo-token","label":"Bravo"},
            "bad-empty":{"sessionToken":""},
            "id-zulu":{"sessionToken":"zulu-token","label":"Zulu"},
            "bad-shape":1,
            "id-alpha":{"sessionToken":"alpha-token","label":"Alpha"}
        }),
        Some("id-zulu"),
    );
    let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    let labels: Vec<Value> = rows.iter().map(|row| row["accountLabel"].clone()).collect();
    assert_eq!(labels, vec![json!("Zulu"), json!("Alpha"), json!("Bravo")]);
    assert!(rows.iter().all(|row| row["status"] == json!("ok")));
    assert_eq!(
        count_path(&fixture.requests.lock().unwrap(), "/api/usage-summary"),
        3
    );
    let serialized = serde_json::to_string(&rows).unwrap();
    for secret in ["alpha-token", "bravo-token", "zulu-token"] {
        assert!(!serialized.contains(secret));
    }
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn auth_me_identity_is_cached_for_one_hour_within_registry_lifetime() {
    let fixture = start_fixture(legacy_route);
    let home = temp_home();
    one_account(&home, &session("user_alpha", "header.payload.signature"));
    let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
    let (first, _) = fetch_rows(&registry, json!({})).await;
    let (second, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(first[0]["status"], json!("ok"));
    assert_eq!(second[0]["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(count_path(&requests, "/api/auth/me"), 1);
    assert_eq!(count_path(&requests, "/api/usage-summary"), 2);
    assert_eq!(count_path(&requests, "/api/usage?user=user_alpha"), 2);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn http_errors_and_body_errors_map_like_direct_node_https_without_retry_after_reporting() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "unavailable"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(move |request| {
            if request.path == "/api/usage-summary" {
                let mut response = FixtureResponse::json(status, json!({"error":"fixture"}));
                if status == 429 {
                    response.retry_after = Some(String::from("0.1"));
                }
                response
            } else {
                legacy_route(request)
            }
        });
        let home = temp_home();
        one_account(&home, "status-token");
        let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
        let (rows, reports) = fetch_rows(&registry, json!({})).await;
        assert_eq!(rows[0]["status"], json!(expected), "status {status}");
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
        assert!(
            reports.is_empty(),
            "direct node:https transport never aggregates Retry-After"
        );
        std::fs::remove_dir_all(home).ok();
    }

    let fixture = start_fixture(|request| {
        if request.path == "/api/usage-summary" {
            FixtureResponse {
                status: 200,
                body: String::from("{not-json"),
                retry_after: None,
                delay_ms: 0,
            }
        } else {
            legacy_route(request)
        }
    });
    let home = temp_home();
    one_account(&home, "bad-body-token");
    let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn redirects_are_not_followed_and_proxy_environment_is_not_read() {
    let redirect_fixture = start_fixture(|request| {
        if request.path == "/api/usage-summary" {
            FixtureResponse::json(301, json!({}))
        } else {
            legacy_route(request)
        }
    });
    let home = temp_home();
    one_account(&home, "redirect-token");
    let registry = cursor_registry(env_with_home(&home), endpoints(&redirect_fixture.base));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert_eq!(
        count_path(&redirect_fixture.requests.lock().unwrap(), "/moved"),
        0
    );
    std::fs::remove_dir_all(&home).ok();

    let fixture = start_fixture(legacy_route);
    let home = temp_home();
    one_account(&home, &session("user_alpha", "header.payload.signature"));
    let mut env = env_with_home(&home);
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    env.insert(
        String::from("HTTPS_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    env.insert(
        String::from("ALL_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    let registry = cursor_registry(env, endpoints(&fixture.base));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("ok"));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn cancellation_and_fetch_deadline_interrupt_in_flight_requests() {
    for use_cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let accepted = Arc::new(Mutex::new(0usize));
        {
            let accepted = accepted.clone();
            thread::spawn(move || {
                while let Ok((mut stream, _)) = listener.accept() {
                    let accepted = accepted.clone();
                    thread::spawn(move || {
                        let _request = read_request(&mut stream);
                        *accepted.lock().unwrap() += 1;
                        thread::sleep(Duration::from_secs(3));
                    });
                }
            });
        }
        let home = temp_home();
        one_account(&home, "cancel-token");
        let registry =
            cursor_registry_with_timeouts(env_with_home(&home), endpoints(&base), 80, 80);
        let cancel = CancellationToken::default();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let started = Instant::now();
        let task = tokio::spawn(registry("cursor").unwrap()(
            dispatch_request(json!({})),
            probe_context(cancel.clone(), reports),
        ));
        tokio::time::timeout(Duration::from_secs(1), async {
            while *accepted.lock().unwrap() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        if use_cancel {
            cancel.cancel();
        }
        let outcome = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("cursor must return rows")
        };
        assert_eq!(
            rows[0]["status"],
            json!("unavailable"),
            "use_cancel={use_cancel}"
        );
        std::fs::remove_dir_all(home).ok();
    }
}

#[tokio::test]
async fn current_period_timeout_is_best_effort_and_preserves_sand_fallback() {
    let access = "header.payload.signature";
    let fixture = start_fixture(move |request| {
        let mut response = match request.path.as_str() {
            "/api/usage-summary" => FixtureResponse::json(200, legacy_summary()),
            "/api/auth/me" => FixtureResponse::json(200, legacy_user()),
            "/api/usage?user=user_alpha" => FixtureResponse::json(200, json!({})),
            "/api/dashboard/get-sand-usage-status" => FixtureResponse::json(
                200,
                json!({"usagePercent":45,"isUnified":true,"hasNonZeroIncludedLimit":true}),
            ),
            "/api/dashboard/get-plan-info" => FixtureResponse::json(
                200,
                json!({"isMerged":true,"planInfo":{"includedUsagePeriod":"INCLUDED_USAGE_PERIOD_WEEKLY","includedUsageResetsAt":"1792800000000"}}),
            ),
            "/api/dashboard/get-user-prepaid-billing" => FixtureResponse::json(200, json!({})),
            "/rpc/GetCurrentPeriodUsage" => {
                FixtureResponse::json(200, json!({"planUsage":{"totalPercentUsed":1}}))
            }
            _ => FixtureResponse::json(404, json!({})),
        };
        if request.path == "/rpc/GetCurrentPeriodUsage" {
            response.delay_ms = 500;
        }
        response
    });
    let home = temp_home();
    one_account(&home, &session("user_alpha", access));
    let registry =
        cursor_registry_with_timeouts(env_with_home(&home), endpoints(&fixture.base), 1_000, 80);
    let started = Instant::now();
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["windows"][0]["usedPercent"], json!(45));
    assert_eq!(
        count_path(
            &fixture.requests.lock().unwrap(),
            "/rpc/GetCurrentPeriodUsage"
        ),
        1
    );
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn disabled_accounts_return_not_configured_without_network() {
    let fixture = start_fixture(legacy_route);
    let home = temp_home();
    one_account(&home, "disabled-token");
    let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
    let (rows, _) = fetch_rows(
        &registry,
        json!({"cursorDisabledAccountIds":["acct", false, 0, null]}),
    )
    .await;
    assert_eq!(rows[0]["status"], json!("notConfigured"));
    assert!(fixture.requests.lock().unwrap().is_empty());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn canonical_api_subject_keys_accounts_independent_of_local_store_id() {
    let fixture = start_fixture(legacy_route);
    let mut keys = Vec::new();
    for local_id in ["local-one", "local-two"] {
        let home = temp_home();
        write_credentials_json(
            &home,
            json!({local_id:{"sessionToken":session("user_alpha", "header.payload.signature")}}),
            Some(local_id),
        );
        let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
        let (rows, _) = fetch_rows(&registry, json!({})).await;
        keys.push(rows[0]["accountKey"].clone());
        std::fs::remove_dir_all(home).ok();
    }
    assert_eq!(keys[0], keys[1]);
    assert!(keys[0].as_str().unwrap().starts_with("sha256:"));
}

#[tokio::test]
async fn unified_monthly_period_preserves_explicit_zero_and_monthly_summary_fallback() {
    for (current_status, sand_status, expected_percent) in [(200, 200, 0.0), (500, 500, 30.0)] {
        let fixture = start_fixture(move |request| match request.path.as_str() {
            "/api/usage-summary" => FixtureResponse::json(
                200,
                json!({"individualUsage":{"plan":{"totalPercentUsed":30}},"membershipType":"unified_ultra"}),
            ),
            "/api/auth/me" => FixtureResponse::json(200, legacy_user()),
            "/api/usage?user=user_alpha" => FixtureResponse::json(200, json!({})),
            "/api/dashboard/get-sand-usage-status" => FixtureResponse::json(
                sand_status,
                json!({"usagePercent":45,"isUnified":true,"hasNonZeroIncludedLimit":true}),
            ),
            "/api/dashboard/get-plan-info" => FixtureResponse::json(
                200,
                json!({"isMerged":true,"planInfo":{"includedUsagePeriod":"INCLUDED_USAGE_PERIOD_MONTHLY","billingCycleEnd":"1793179761487"}}),
            ),
            "/api/dashboard/get-user-prepaid-billing" => FixtureResponse::json(200, json!({})),
            "/rpc/GetCurrentPeriodUsage" => {
                FixtureResponse::json(current_status, json!({"planUsage":{"totalPercentUsed":0}}))
            }
            _ => FixtureResponse::json(404, json!({})),
        });
        let home = temp_home();
        one_account(&home, &session("user_alpha", "header.payload.signature"));
        let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
        let (rows, _) = fetch_rows(&registry, json!({})).await;
        assert_eq!(rows[0]["status"], json!("ok"));
        assert_eq!(rows[0]["planLabel"], json!("Ultra"));
        let windows = rows[0]["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["label"], json!("Included usage"));
        assert_eq!(windows[0]["kind"], json!("billing"));
        assert_eq!(
            windows[0]["usedPercent"].as_f64().unwrap(),
            expected_percent
        );
        assert_eq!(windows[0]["windowMinutes"], json!(null));
        assert_eq!(windows[0]["resetsAt"], json!("2026-10-28T09:29:21.487Z"));
        std::fs::remove_dir_all(home).ok();
    }
}

#[tokio::test]
async fn out_of_range_plan_timestamps_stay_unknown_without_failing_account() {
    let fixture = start_fixture(|request| match request.path.as_str() {
        "/api/usage-summary" => FixtureResponse::json(200, legacy_summary()),
        "/api/auth/me" => FixtureResponse::json(200, legacy_user()),
        "/api/usage?user=user_alpha" => FixtureResponse::json(200, json!({})),
        "/api/dashboard/get-sand-usage-status" => FixtureResponse::json(
            200,
            json!({"usagePercent":45,"isUnified":true,"hasNonZeroIncludedLimit":true}),
        ),
        "/api/dashboard/get-plan-info" => FixtureResponse::json(
            200,
            json!({"isMerged":true,"planInfo":{"includedUsagePeriod":"INCLUDED_USAGE_PERIOD_WEEKLY","includedUsageResetsAt":"8640000000000001","billingCycleEnd":8640000000000001i64}}),
        ),
        "/api/dashboard/get-user-prepaid-billing" => FixtureResponse::json(200, json!({})),
        "/rpc/GetCurrentPeriodUsage" => FixtureResponse::json(500, json!({})),
        _ => FixtureResponse::json(404, json!({})),
    });
    let home = temp_home();
    one_account(&home, &session("user_alpha", "header.payload.signature"));
    let registry = cursor_registry(env_with_home(&home), endpoints(&fixture.base));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["windows"][0]["label"], json!("Included usage"));
    assert_eq!(rows[0]["windows"][0]["usedPercent"], json!(45));
    assert_eq!(rows[0]["windows"][0]["resetsAt"], json!(null));
    std::fs::remove_dir_all(home).ok();
}

#[test]
fn production_registry_dispatches_cursor_and_unported_providers_stay_missing() {
    let registry = production_registry();
    assert!(registry("cursor").is_some());
    for provider in ["claude", "codex", "opencode", "typesafe", "grok"] {
        assert!(
            registry(provider).is_none(),
            "{provider} must stay missing-fetcher"
        );
    }
}
