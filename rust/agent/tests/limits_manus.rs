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

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    manus_registry, manus_registry_with_timeout, production_registry,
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

static NEXT_HOME_ID: AtomicUsize = AtomicUsize::new(0);

struct TestHome {
    path: PathBuf,
}

impl TestHome {
    fn new() -> Self {
        let unique = format!(
            "token-monitor-manus-test-{}-{}",
            std::process::id(),
            NEXT_HOME_ID.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(
            path.join("Library")
                .join("Application Support")
                .join("Manus"),
        )
        .unwrap();
        Self { path }
    }

    fn cookie_path(&self) -> PathBuf {
        self.path
            .join("Library")
            .join("Application Support")
            .join("Manus")
            .join("Cookies")
    }

    fn write_cookie_db(&self, value: &str) {
        let db = rusqlite::Connection::open(self.cookie_path()).unwrap();
        db.execute(
            "CREATE TABLE cookies(host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO cookies(host_key,name,value,encrypted_value) VALUES(?,?,?,?)",
            rusqlite::params!["api.manus.im", "session_id", value, Vec::<u8>::new()],
        )
        .unwrap();
        db.close().unwrap();
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn b64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let a = chunk[0] as u32;
        let b = chunk.get(1).copied().unwrap_or(0) as u32;
        let c = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (a << 16) | (b << 8) | c;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        }
    }
    out
}

fn token(user_id: &str, email: &str) -> String {
    let payload = if user_id.is_empty() {
        String::from("{}")
    } else {
        json!({"user_id":user_id,"email":email}).to_string()
    };
    format!("aaaa.{}.cccc", b64url(payload.as_bytes()))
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

fn credits_body() -> String {
    String::from(
        r#"{"totalCredits":"900","freeCredits":1,"refreshCredits":150,"maxRefreshCredits":"200","refreshInterval":" Daily ","nextRefreshTime":1767225600000,"proMonthlyCredits":1000,"periodicCredits":"250"}"#,
    )
}

fn fixture_with_body(status: u16, body: String, retry_after: Option<String>) -> Fixture {
    start_fixture(move |_| (status, body.clone(), retry_after.clone()))
}

fn manus_fixture(status: u16, retry_after: Option<String>) -> Fixture {
    fixture_with_body(
        status,
        if status == 200 {
            credits_body()
        } else {
            String::from("{}")
        },
        retry_after,
    )
}

fn env_with_home(home: &TestHome) -> HashMap<String, String> {
    HashMap::from([(
        String::from("HOME"),
        home.path.to_string_lossy().into_owned(),
    )])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    manus_registry(
        env,
        format!("{}/user.v1.UserService/GetAvailableCredits", fixture.base),
    )
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("manus"),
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

async fn fetch_rows(registry: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("manus").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows
}

async fn fetch_rows_with_reports(
    registry: &LimitsFetcherRegistry,
    config: Value,
) -> (Vec<Value>, Vec<f64>) {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("manus").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports.clone()),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    (rows, reports.lock().unwrap().clone())
}

#[tokio::test]
async fn manus_success_matches_js_windows_identity_headers_body_and_secret_hygiene() {
    let home = TestHome::new();
    let fixture = manus_fixture(200, None);
    let secret = token("user-1", "User@Example.com");
    let mut env = env_with_home(&home);
    env.insert(
        String::from("MANUS_SESSION_TOKEN"),
        String::from("env-secret"),
    );
    let rows = fetch_rows(
        &registry_for(&fixture, env),
        json!({"manusSessionToken":format!("  'cookie: other=1; session_id={secret}; theme=dark'  ")}),
    )
    .await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["provider"], json!("manus"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["sourceDetail"], json!("managed"));
    assert_eq!(row["accountEmail"], json!("user@example.com"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(row["balance"]["amount"], json!(900));
    assert_eq!(row["balance"]["currency"], json!("CREDITS"));
    let labels: Vec<Value> = row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["label"].clone())
        .collect();
    assert_eq!(
        labels,
        vec![json!("Daily"), json!("Monthly"), json!("Credits")]
    );
    assert_eq!(row["windows"][0]["kind"], json!("daily"));
    assert_eq!(row["windows"][0]["used"], json!(50));
    assert_eq!(row["windows"][0]["limit"], json!(200));
    assert_eq!(row["windows"][0]["remaining"], json!(150));
    assert_eq!(row["windows"][0]["usedPercent"], json!(25));
    assert_eq!(row["windows"][0]["windowMinutes"], json!(1440));
    assert_eq!(row["windows"][1]["used"], json!(750));
    assert_eq!(row["windows"][1]["remainingPercent"], json!(25));
    assert_eq!(row["windows"][2]["metric"], json!("credits"));
    assert_eq!(row["windows"][2]["showMeter"], json!(false));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/user.v1.UserService/GetAvailableCredits");
    assert_eq!(requests[0].body, "{}");
    assert_eq!(
        requests[0].headers["authorization"],
        format!("Bearer {secret}")
    );
    assert_eq!(requests[0].headers["accept"], "application/json");
    assert_eq!(requests[0].headers["content-type"], "application/json");
    assert_eq!(requests[0].headers["connect-protocol-version"], "1");
    assert!(requests[0].headers["user-agent"].contains("Mozilla/5.0"));
    assert!(!row.to_string().contains(&secret));
    assert!(!row.to_string().contains("env-secret"));
}

#[tokio::test]
async fn manus_env_precedence_and_truthy_explicit_shadow_match_js() {
    let home = TestHome::new();
    let fixture = manus_fixture(200, None);
    let first = token("first", "first@example.com");
    let second = token("second", "second@example.com");
    let mut env = env_with_home(&home);
    env.insert(
        String::from("TOKEN_MONITOR_MANUS_SESSION_TOKEN"),
        first.clone(),
    );
    env.insert(String::from("MANUS_SESSION_TOKEN"), second.clone());
    let registry = registry_for(&fixture, env);
    let rows = fetch_rows(&registry, json!({"manusSessionToken":""})).await;
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0].headers["authorization"],
        format!("Bearer {first}")
    );

    let before = fixture.requests.lock().unwrap().len();
    let rows = fetch_rows(&registry, json!({"manusSessionToken":true})).await;
    assert_eq!(rows[0]["status"], json!("unauthorized"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before);
}

#[tokio::test]
async fn manus_http_statuses_retry_after_redirect_and_malformed_success_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
        (301, "unavailable"),
    ] {
        let home = TestHome::new();
        let fixture = manus_fixture(status, Some(String::from("2")));
        let secret = token("user-errors", "");
        let (rows, reports) = fetch_rows_with_reports(
            &registry_for(&fixture, env_with_home(&home)),
            json!({"manusSessionToken":secret}),
        )
        .await;
        assert_eq!(rows[0]["status"], json!(expected));
        assert_eq!(rows[0]["source"], json!("web"));
        assert!(
            rows[0]["accountKey"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        assert!(!rows[0].to_string().contains(&secret));
        if status >= 400 {
            assert_eq!(reports, vec![2000.0]);
        }
    }
    for body in [
        String::from("not-json"),
        String::from("{}"),
        String::from(r#"{"totalCredits":"oops"}"#),
    ] {
        let home = TestHome::new();
        let fixture = fixture_with_body(200, body, None);
        let rows = fetch_rows(
            &registry_for(&fixture, env_with_home(&home)),
            json!({"manusSessionToken":token("bad", "")}),
        )
        .await;
        assert_eq!(rows[0]["status"], json!("unavailable"));
    }
}

#[tokio::test]
async fn manus_timeout_maps_to_unavailable_and_missing_credentials_touch_no_network() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || while let Ok((_stream, _)) = listener.accept() {});
    let home = TestHome::new();
    let registry = manus_registry_with_timeout(
        env_with_home(&home),
        format!("{base}/user.v1.UserService/GetAvailableCredits"),
        40,
    );
    let rows = fetch_rows(&registry, json!({"manusSessionToken":token("slow", "")})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));

    let fixture = manus_fixture(200, None);
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert!(rows.is_empty());
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn manus_sqlite_desktop_discovery_uses_app_lane() {
    let home = TestHome::new();
    let secret = token("desktop-user", "desktop@example.com");
    home.write_cookie_db(&secret);
    let fixture = manus_fixture(200, None);
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["source"], json!("local"));
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    assert_eq!(rows[0]["accountEmail"], json!("desktop@example.com"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
    assert_eq!(
        fixture.requests.lock().unwrap()[0].headers["authorization"],
        format!("Bearer {secret}")
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn manus_ambient_environment_duplicate_collapses_and_reuses_success() {
    let home = TestHome::new();
    let secret = token("same-user", "same@example.com");
    home.write_cookie_db(&secret);
    let fixture = manus_fixture(200, None);
    let mut env = env_with_home(&home);
    env.insert(
        String::from("MANUS_SESSION_TOKEN"),
        format!("other=1; session_id={secret}"),
    );
    let rows = fetch_rows(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn manus_desktop_retirement_and_discovery_failure_protection_follow_account_slots() {
    let home = TestHome::new();
    let secret = token("retire-user", "");
    home.write_cookie_db(&secret);
    let fixture = manus_fixture(200, None);
    let registry = registry_for(&fixture, env_with_home(&home));
    let first = fetch_rows(&registry, json!({})).await;
    let key = first[0]["accountKey"].as_str().unwrap().to_string();
    std::fs::remove_file(home.cookie_path()).unwrap();
    let second = fetch_rows(
        &registry,
        json!({"previousLimits":{"providers":first.clone()}}),
    )
    .await;
    assert!(
        second
            .iter()
            .any(|row| row["removed"] == json!(true) && row["accountKey"] == json!(key))
    );

    std::fs::write(home.cookie_path(), b"not sqlite").unwrap();
    let third = fetch_rows(&registry, json!({"previousLimits":{"providers":first}})).await;
    assert!(!third.iter().any(|row| row["removed"] == json!(true)));
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn manus_scoped_refresh_probes_only_requested_identity() {
    let home = TestHome::new();
    let desktop = token("desktop-scope", "");
    let managed = token("managed-scope", "");
    home.write_cookie_db(&desktop);
    let fixture = manus_fixture(200, None);
    let mut env = env_with_home(&home);
    env.insert(String::from("MANUS_SESSION_TOKEN"), managed);
    let registry = registry_for(&fixture, env);
    let initial = fetch_rows(&registry, json!({})).await;
    assert_eq!(initial.len(), 2);
    let target = initial
        .iter()
        .find(|row| row["sourceDetail"] == json!("app"))
        .unwrap()["accountKey"]
        .as_str()
        .unwrap()
        .to_string();
    let before = fixture.requests.lock().unwrap().len();
    let scoped = fetch_rows(
        &registry,
        json!({
            "limitRefreshScope":{"provider":"manus","accountKey":target},
            "previousLimits":{"providers":initial}
        }),
    )
    .await;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["sourceDetail"], json!("app"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before + 1);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn manus_encrypted_only_cookie_is_discovery_failure_not_sign_out() {
    let home = TestHome::new();
    let previous_key = String::from("sha256:previous-manus-app");
    let db = rusqlite::Connection::open(home.cookie_path()).unwrap();
    db.execute(
        "CREATE TABLE cookies(host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO cookies(host_key,name,value,encrypted_value) VALUES(?,?,?,?)",
        rusqlite::params!["api.manus.im", "session_id", "", vec![1u8, 2, 3]],
    )
    .unwrap();
    db.close().unwrap();
    let fixture = manus_fixture(200, None);
    let rows = fetch_rows(
        &registry_for(&fixture, env_with_home(&home)),
        json!({"previousLimits":{"providers":[{"provider":"manus","accountKey":previous_key,"sourceDetail":"app","status":"ok","windows":[{}]}]}}),
    )
    .await;
    assert!(!rows.iter().any(|row| row["removed"] == json!(true)));
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn manus_cancellation_stops_accounts_without_committing_retirement() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || while let Ok((_stream, _)) = listener.accept() {});
    let home = TestHome::new();
    let registry = manus_registry_with_timeout(
        env_with_home(&home),
        format!("{base}/user.v1.UserService/GetAvailableCredits"),
        5_000,
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("manus").unwrap()(
        dispatch_request(json!({
            "manusSessionToken":token("cancelled", ""),
            "previousLimits":{"providers":[{"provider":"manus","accountKey":"sha256:held","status":"ok","windows":[{}]}]}
        })),
        probe_context(cancel, reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    assert!(rows.is_empty());
}

#[test]
fn production_registry_dispatches_manus_and_unported_stay_missing() {
    let registry = production_registry();
    assert!(registry("manus").is_some(), "manus must be registered");
    for provider in [
        "alibaba",
        "antigravity",
        "claude",
        "cline",
        "codex",
        "cursor",
        "grok",
        "mimo",
        "minimax",
        "opencode",
        "thirdparty",
        "typesafe",
        "volcengine",
        "zai",
    ] {
        assert!(
            registry(provider).is_none(),
            "{provider} must stay missing-fetcher"
        );
    }
}
