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
    hark_registry, hark_registry_with_timeout, production_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const SESSION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbbbbbbb+/=";
const ENCODED_SESSION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbbbbbbb%2B%2F%3D";

#[derive(Clone, Debug)]
struct RecordedRequest {
    path: String,
    headers: HashMap<String, String>,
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
            "token-monitor-hark-test-{}-{}",
            std::process::id(),
            NEXT_HOME_ID.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(path.join("Library").join("HTTPStorages")).unwrap();
        Self { path }
    }

    fn cookie_path(&self) -> PathBuf {
        self.path
            .join("Library")
            .join("HTTPStorages")
            .join("com.harklabs.hark.mac.binarycookies")
    }

    fn write_cookies(&self, bytes: &[u8]) {
        std::fs::write(self.cookie_path(), bytes).unwrap();
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn u32be(value: u32, out: &mut Vec<u8>) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn cookie_record(name: &str, value: &str, domain: &str) -> Vec<u8> {
    let path = "/";
    let header = 48usize;
    let url_offset = header;
    let name_offset = url_offset + domain.len() + 1;
    let path_offset = name_offset + name.len() + 1;
    let value_offset = path_offset + path.len() + 1;
    let end = value_offset + value.len() + 1;
    let mut record = vec![0u8; end];
    record[0..4].copy_from_slice(&(end as u32).to_le_bytes());
    record[16..20].copy_from_slice(&(url_offset as u32).to_le_bytes());
    record[20..24].copy_from_slice(&(name_offset as u32).to_le_bytes());
    record[24..28].copy_from_slice(&(path_offset as u32).to_le_bytes());
    record[28..32].copy_from_slice(&(value_offset as u32).to_le_bytes());
    record[url_offset..url_offset + domain.len()].copy_from_slice(domain.as_bytes());
    record[name_offset..name_offset + name.len()].copy_from_slice(name.as_bytes());
    record[path_offset..path_offset + path.len()].copy_from_slice(path.as_bytes());
    record[value_offset..value_offset + value.len()].copy_from_slice(value.as_bytes());
    record
}

fn cookie_page(records: &[Vec<u8>]) -> Vec<u8> {
    let table = 8 + records.len() * 4;
    let mut cursor = table;
    let mut offsets = Vec::new();
    for record in records {
        offsets.push(cursor);
        cursor += record.len();
    }
    let mut page = vec![0u8; cursor];
    page[0..4].copy_from_slice(&0x0000_0100u32.to_be_bytes());
    page[4..8].copy_from_slice(&(records.len() as u32).to_le_bytes());
    for (index, offset) in offsets.iter().enumerate() {
        page[8 + index * 4..12 + index * 4].copy_from_slice(&(*offset as u32).to_le_bytes());
    }
    for (record, offset) in records.iter().zip(offsets) {
        page[offset..offset + record.len()].copy_from_slice(record);
    }
    page
}

fn cookie_file(records: &[Vec<u8>]) -> Vec<u8> {
    let page = cookie_page(records);
    let mut file = Vec::new();
    file.extend_from_slice(b"cook");
    u32be(1, &mut file);
    u32be(page.len() as u32, &mut file);
    file.extend_from_slice(&page);
    file
}

fn hark_cookie_fixture(value: &str) -> Vec<u8> {
    cookie_file(&[
        cookie_record("_ga", "ignored", ".hark.com"),
        cookie_record("__Secure-hark.session_token", value, ".hark.com"),
    ])
}

fn read_head(stream: &mut std::net::TcpStream) -> RecordedRequest {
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
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.split("\r\n");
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
        .map(|value| format!("retry-after: {value}\r\n"))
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
                let request = read_head(&mut stream);
                seen.lock().unwrap().push(request.clone());
                let (status, body, retry_after) = route(&request.path);
                write_response(&mut stream, status, &body, retry_after.as_deref());
            });
        }
    });
    Fixture { base, requests }
}

fn summary_body() -> String {
    String::from(
        r#"{"plan":{"id":"scale","name":"hark pro³","unlimited":false},"meters":{"harkTokens":{"dailyUsed":1,"dailyLimit":16,"dailyResetsAt":"2026-11-10T00:00:00Z","poolUsed":2,"poolLimit":80,"poolResetsAt":"2026-12-01T00:00:00Z"},"perFeature":[{"feature":"message","period":"month","countUsed":3,"countLimit":10,"harkUsed":4,"harkLimit":20,"resetsAt":"2026-12-01T00:00:00Z"},{"feature":"browser_session","meter":"instances","period":"day","countUsed":1,"countLimit":2}]},"autoTopup":{"enabled":true,"spentThisPeriodMinor":250}}"#,
    )
}

fn fixture_with_body(status: u16, body: String, retry_after: Option<String>) -> Fixture {
    start_fixture(move |_path| (status, body.clone(), retry_after.clone()))
}

fn hark_fixture(status: u16, retry_after: Option<String>) -> Fixture {
    fixture_with_body(
        status,
        if status == 200 {
            summary_body()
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
    hark_registry(env, format!("{}/api/billing/summary", fixture.base))
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("hark"),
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
    let outcome = registry("hark").unwrap()(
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
    let outcome = registry("hark").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports.clone()),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    let values = reports.lock().unwrap().clone();
    (rows, values)
}

#[tokio::test]
async fn hark_success_matches_js_windows_identity_headers_and_secret_hygiene() {
    let home = TestHome::new();
    let fixture = hark_fixture(200, None);
    let mut env = env_with_home(&home);
    env.insert(String::from("HARK_COOKIE"), String::from("env-secret"));
    let registry = registry_for(&fixture, env);
    let rows = fetch_rows(
        &registry,
        json!({"harkCookie":format!("  '__Secure-hark.session_token={ENCODED_SESSION}'  ")}),
    )
    .await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["provider"], json!("hark"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["sourceDetail"], json!("managed"));
    assert_eq!(row["planLabel"], json!("Hark Pro 3"));
    assert_eq!(
        row["accountKey"],
        json!("sha256:48e558a4bdd95536f7de69c22019027fbeaf2b7caacf78276117fe1fd5ae2fef")
    );
    let labels: Vec<Value> = row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|window| window["label"].clone())
        .collect();
    assert_eq!(
        labels,
        vec![
            json!("Daily"),
            json!("Monthly"),
            json!("Monthly Messages"),
            json!("Monthly Messages tokens"),
            json!("Top-up")
        ]
    );
    assert_eq!(row["windows"][0]["used"], json!(1));
    assert_eq!(row["windows"][0]["limit"], json!(16));
    assert_eq!(row["windows"][0]["remaining"], json!(15));
    assert_eq!(row["windows"][2]["kind"], json!("billing"));
    assert_eq!(row["windows"][4]["metric"], json!("spend"));
    assert_eq!(row["windows"][4]["used"], json!(2.5));
    assert_eq!(row["windows"][4]["showMeter"], json!(false));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/api/billing/summary");
    assert_eq!(
        requests[0].headers.get("cookie").map(String::as_str),
        Some(format!("__Secure-hark.session_token={ENCODED_SESSION}").as_str())
    );
    assert_eq!(
        requests[0].headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert!(requests[0].headers.contains_key("user-agent"));
    let wire = row.to_string();
    for secret in [SESSION, ENCODED_SESSION, "env-secret"] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
}

#[tokio::test]
async fn hark_encoded_and_bare_spellings_share_identity() {
    let home = TestHome::new();
    let fixture = hark_fixture(200, None);
    let registry = registry_for(&fixture, env_with_home(&home));
    let encoded = fetch_rows(&registry, json!({"harkCookie":ENCODED_SESSION})).await;
    let bare = fetch_rows(&registry, json!({"harkCookie":SESSION})).await;
    assert_eq!(encoded[0]["accountKey"], bare[0]["accountKey"]);
    let cookies: Vec<String> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.headers["cookie"].clone())
        .collect();
    assert_eq!(
        cookies,
        vec![
            format!("__Secure-hark.session_token={ENCODED_SESSION}"),
            format!("__Secure-hark.session_token={SESSION}")
        ]
    );
}

#[tokio::test]
async fn hark_env_precedence_and_truthy_explicit_shadow_match_js() {
    let home = TestHome::new();
    let fixture = hark_fixture(200, None);
    let mut env = env_with_home(&home);
    env.insert(
        String::from("TOKEN_MONITOR_HARK_COOKIE"),
        String::from(ENCODED_SESSION),
    );
    env.insert(String::from("HARK_COOKIE"), String::from(SESSION));
    let registry = registry_for(&fixture, env);
    let rows = fetch_rows(&registry, json!({"harkCookie":""})).await;
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0].headers["cookie"],
        format!("__Secure-hark.session_token={ENCODED_SESSION}")
    );

    let before = fixture.requests.lock().unwrap().len();
    let rows = fetch_rows(&registry, json!({"harkCookie":true})).await;
    assert_eq!(rows[0]["status"], json!("unauthorized"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before);
}

#[tokio::test]
async fn hark_http_statuses_and_retry_after_match_js_classification() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let home = TestHome::new();
        let fixture = hark_fixture(status, Some(String::from("2")));
        let registry = registry_for(&fixture, env_with_home(&home));
        let (rows, reports) =
            fetch_rows_with_reports(&registry, json!({"harkCookie":SESSION})).await;
        assert_eq!(rows[0]["status"], json!(expected));
        assert_eq!(rows[0]["source"], json!("web"));
        assert!(
            rows[0]["accountKey"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        assert!(!rows[0].to_string().contains(SESSION));
        if status >= 400 {
            assert_eq!(reports, vec![2000.0]);
        }
    }
}

#[tokio::test]
async fn hark_malformed_success_and_bad_credentials_have_js_outcomes() {
    for body in [
        String::from("not-json"),
        String::from("{}"),
        String::from(
            r#"{"plan":{"unlimited":false},"meters":{"harkTokens":{"dailyUsed":"oops","dailyLimit":10,"poolUsed":1,"poolLimit":10}}}"#,
        ),
    ] {
        let home = TestHome::new();
        let fixture = fixture_with_body(200, body, None);
        let rows = fetch_rows(
            &registry_for(&fixture, env_with_home(&home)),
            json!({"harkCookie":SESSION}),
        )
        .await;
        assert_eq!(rows[0]["status"], json!("unavailable"));
    }

    let home = TestHome::new();
    let fixture = hark_fixture(200, None);
    let rows = fetch_rows(
        &registry_for(&fixture, env_with_home(&home)),
        json!({"harkCookie":"not a session"}),
    )
    .await;
    assert_eq!(rows[0]["status"], json!("unauthorized"));
    assert!(
        rows[0]["accountKey"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"),
        "the account-slot lane files keyless failures under its provisional key"
    );
    assert!(fixture.requests.lock().unwrap().is_empty());

    let rows = fetch_rows(
        &registry_for(&fixture, env_with_home(&home)),
        json!({"harkCookie":123}),
    )
    .await;
    assert_eq!(rows[0]["status"], json!("unauthorized"));
}

#[tokio::test]
async fn hark_missing_credentials_publish_no_rows_and_never_touch_network() {
    let home = TestHome::new();
    let fixture = hark_fixture(200, None);
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert!(rows.is_empty());
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn hark_binarycookies_desktop_discovery_uses_app_lane() {
    let home = TestHome::new();
    home.write_cookies(&hark_cookie_fixture(ENCODED_SESSION));
    let fixture = hark_fixture(200, None);
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["source"], json!("local"));
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].headers["cookie"],
        format!("__Secure-hark.session_token={ENCODED_SESSION}")
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn hark_ambient_and_environment_duplicates_collapse_and_reuse_success() {
    let home = TestHome::new();
    home.write_cookies(&hark_cookie_fixture(SESSION));
    let fixture = hark_fixture(200, None);
    let mut env = env_with_home(&home);
    env.insert(String::from("HARK_COOKIE"), String::from(SESSION));
    let rows = fetch_rows(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn hark_spelling_alias_survives_ambient_environment_duplicate_collapse() {
    let home = TestHome::new();
    home.write_cookies(&hark_cookie_fixture(ENCODED_SESSION));
    let fixture = hark_fixture(200, None);
    let mut env = env_with_home(&home);
    env.insert(String::from("HARK_COOKIE"), String::from(SESSION));
    let rows = fetch_rows(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["accountKey"],
        json!("sha256:48e558a4bdd95536f7de69c22019027fbeaf2b7caacf78276117fe1fd5ae2fef")
    );
    let aliases: Vec<&str> = rows[0]["accountKeyAliases"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        aliases
            .contains(&"sha256:7e0fc29ddaf35b36e99547ce9d7a88f2ba8c607ebd72d889afdec0a383126e61"),
        "missing spelling alias in {aliases:?}"
    );
    assert_eq!(fixture.requests.lock().unwrap().len(), 2);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn hark_desktop_retirement_and_read_failure_protection_follow_account_slots() {
    let home = TestHome::new();
    home.write_cookies(&hark_cookie_fixture(SESSION));
    let fixture = hark_fixture(200, None);
    let registry = registry_for(&fixture, env_with_home(&home));
    let first = fetch_rows(&registry, json!({})).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["sourceDetail"], json!("app"));

    std::fs::remove_file(home.cookie_path()).unwrap();
    let second = fetch_rows(&registry, json!({"previousLimits":{"providers":first}})).await;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0]["removed"], json!(true));
    assert_eq!(second[0]["accountKey"], first[0]["accountKey"]);

    home.write_cookies(&hark_cookie_fixture(SESSION));
    let third = fetch_rows(&registry, json!({})).await;
    home.write_cookies(b"not a cookie store");
    let fourth = fetch_rows(&registry, json!({"previousLimits":{"providers":third}})).await;
    assert!(
        fourth
            .iter()
            .all(|row| row.get("removed") != Some(&json!(true))),
        "an unreadable app store must not prove sign-out: {fourth:?}"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn hark_account_scoped_refresh_selects_the_matching_account() {
    let home = TestHome::new();
    home.write_cookies(&hark_cookie_fixture(SESSION));
    let fixture = hark_fixture(200, None);
    let registry = registry_for(&fixture, env_with_home(&home));
    let first = fetch_rows(&registry, json!({})).await;
    let key = first[0]["accountKey"].as_str().unwrap().to_string();
    let before = fixture.requests.lock().unwrap().len();
    let scoped = fetch_rows(
        &registry,
        json!({
            "previousLimits": {"providers": first},
            "limitRefreshScope": {"provider": "hark", "accountKey": key}
        }),
    )
    .await;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["status"], json!("ok"));
    assert_eq!(scoped[0]["accountKey"], json!(key));
    assert!(fixture.requests.lock().unwrap().len() > before);
}

#[tokio::test]
async fn hark_deadline_cancellation_redirect_and_proxy_behavior_are_bounded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            thread::spawn(move || {
                let _ = read_head(&mut stream);
                thread::sleep(Duration::from_millis(500));
                write_response(&mut stream, 200, &summary_body(), None);
            });
        }
    });
    let home = TestHome::new();
    let registry = hark_registry_with_timeout(env_with_home(&home), base, 40);
    let started = Instant::now();
    let rows = fetch_rows(&registry, json!({"harkCookie":SESSION})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert!(started.elapsed() < Duration::from_millis(300));

    let cancel = CancellationToken::default();
    cancel.cancel();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("hark").unwrap()(
        dispatch_request(json!({"harkCookie":SESSION})),
        probe_context(cancel, reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert!(rows.len() <= 1);

    let home = TestHome::new();
    let redirect_fixture = fixture_with_body(301, String::from(""), None);
    let mut env = env_with_home(&home);
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    env.insert(
        String::from("HTTPS_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    let rows = fetch_rows(
        &registry_for(&redirect_fixture, env),
        json!({"harkCookie":SESSION}),
    )
    .await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert_eq!(redirect_fixture.requests.lock().unwrap().len(), 1);
}

#[test]
fn production_registry_dispatches_hark_and_unported_stay_missing() {
    let registry = production_registry();
    assert!(registry("hark").is_some());
    for provider in ["claude", "codex", "opencode", "manus", "typesafe"] {
        assert!(
            registry(provider).is_none(),
            "{provider} must stay missing-fetcher"
        );
    }
}
