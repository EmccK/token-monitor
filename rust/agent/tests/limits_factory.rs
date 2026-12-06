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
use token_monitor_agent::limitsdriver::{
    LimitsFetcherRegistry, ProbeContext, config_from_agent, spawn_limits_runtime,
};
use token_monitor_agent::limitsproviders::{
    factory_registry, factory_registry_with_timeout, production_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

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
            "token-monitor-factory-test-{}-{}",
            std::process::id(),
            NEXT_HOME_ID.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(path.join(".factory")).unwrap();
        Self { path }
    }

    fn write_env(&self, contents: &str) {
        std::fs::write(self.path.join(".factory").join(".env"), contents).unwrap();
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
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
        "location: /moved-auth\r\n"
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

fn auth_body() -> String {
    String::from(
        r#"{"organization":{"name":"Factory Team","subscription":{"factoryTier":"team"}},"userProfile":{"id":"user-1","email":"dev@example.com"}}"#,
    )
}

fn token_limits_body() -> String {
    String::from(
        r#"{"usesTokenRateLimitsBilling":true,"limits":{"standard":{"fiveHour":{"usedPercent":12.5,"secondsRemaining":1800},"weekly":{"usedPercent":25,"windowEnd":"2099-09-14T12:00:00Z"},"monthly":{"usedPercent":40,"windowEnd":2588192000000}},"core":{"fiveHour":{"usedPercent":5,"secondsRemaining":900},"weekly":{"usedPercent":10},"monthly":{"usedPercent":0,"secondsRemaining":1e300}}},"extraUsageBalanceCents":1234}"#,
    )
}

fn factory_fixture(status: u16, retry_after: Option<String>) -> Fixture {
    start_fixture(move |path| match path {
        "/api/app/auth/me" => (
            status,
            if status == 200 {
                auth_body()
            } else {
                String::from("{}")
            },
            retry_after.clone(),
        ),
        "/api/billing/limits" => (200, token_limits_body(), None),
        _ => (404, String::from("{}"), None),
    })
}

fn env_with_home(home: &TestHome) -> HashMap<String, String> {
    HashMap::from([(
        String::from("HOME"),
        home.path.to_string_lossy().into_owned(),
    )])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    factory_registry(env, fixture.base.clone(), fixture.base.clone())
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("factory"),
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
    let outcome = registry("factory").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows
}

#[tokio::test]
async fn factory_token_rate_success_matches_js_windows_identity_headers_and_secret_hygiene() {
    let home = TestHome::new();
    let fixture = factory_fixture(200, None);
    let mut env = env_with_home(&home);
    env.insert(String::from("FACTORY_API_KEY"), String::from("env-key"));
    let registry = registry_for(&fixture, env);
    let rows = fetch_rows(&registry, json!({"factoryApiKey":" 'settings-key' "})).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["provider"], json!("factory"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["sourceDetail"], json!(""));
    assert_eq!(
        row["accountKey"],
        json!("sha256:289bc42f0d7df61ad25f46d7b09eebbf0d0d32532bdaf8ee5a4e525587e64f35")
    );
    assert_eq!(row["accountEmail"], json!("dev@example.com"));
    assert_eq!(row["accountName"], json!("Factory Team"));
    assert_eq!(row["planLabel"], json!("Team"));
    assert_eq!(row["balance"]["amount"], json!(12.34));
    assert_eq!(row["balance"]["currency"], json!("USD"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(
        windows
            .iter()
            .map(|window| window["label"].clone())
            .collect::<Vec<_>>(),
        vec![
            json!("5-hour"),
            json!("Core 5-hour"),
            json!("Weekly"),
            json!("Core Weekly"),
            json!("Monthly"),
            json!("Core Monthly"),
            json!("Balance")
        ]
    );
    assert_eq!(windows[0]["usedPercent"], json!(12.5));
    assert_eq!(windows[0]["windowMinutes"], json!(300));
    assert!(windows[0]["resetsAt"].as_str().is_some());
    assert_eq!(windows[0]["productId"], json!("factory"));
    assert_eq!(windows[5]["resetsAt"], json!(null));
    assert_eq!(windows[6]["remaining"], json!(12.34));
    assert_eq!(windows[6]["currency"], json!("USD"));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let auth = requests
        .iter()
        .find(|request| request.path == "/api/app/auth/me")
        .unwrap();
    assert_eq!(
        auth.headers.get("authorization").map(String::as_str),
        Some("Bearer settings-key")
    );
    assert_eq!(
        auth.headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        auth.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        auth.headers.get("origin").map(String::as_str),
        Some("https://app.factory.ai")
    );
    assert_eq!(
        auth.headers.get("referer").map(String::as_str),
        Some("https://app.factory.ai/")
    );
    assert_eq!(
        auth.headers.get("x-factory-client").map(String::as_str),
        Some("web-app")
    );
    let wire = row.to_string();
    for secret in ["settings-key", "file-key"] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
}

#[tokio::test]
async fn factory_env_file_is_ambient_and_exact_duplicate_environment_collapses() {
    let home = TestHome::new();
    home.write_env("  export FACTORY_API_KEY='factory-api-key' # Droid key\n");
    let fixture = factory_fixture(200, None);
    let mut env = env_with_home(&home);
    env.insert(
        String::from("FACTORY_API_KEY"),
        String::from("factory-api-key"),
    );
    let rows = fetch_rows(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    // Two owners share one credential fingerprint: the successful answer is reused,
    // so the upstream account is probed once and emitted once.
    assert_eq!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.path == "/api/app/auth/me")
            .count(),
        1
    );
}

#[tokio::test]
async fn factory_legacy_usage_fallback_matches_js_shape() {
    let home = TestHome::new();
    home.write_env("FACTORY_API_KEY=factory-api-key\n");
    let fixture = start_fixture(|path| match path {
        "/api/app/auth/me" => (200, auth_body(), None),
        "/api/billing/limits" => (
            200,
            String::from(
                r#"{"usesTokenRateLimitsBilling":false,"limits":{"standard":{"fiveHour":{"usedPercent":99,"secondsRemaining":60}}}}"#,
            ),
            None,
        ),
        "/api/organization/subscription/usage?useCache=true&userId=user-1" => (
            200,
            String::from(
                r#"{"usage":{"endDate":2589344000000,"standard":{"userTokens":250,"totalAllowance":1000,"usedRatio":0.25},"premium":{"userTokens":50,"totalAllowance":100,"usedRatio":0.5}}}"#,
            ),
            None,
        ),
        _ => (404, String::from("{}"), None),
    });
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    let labels: Vec<Value> = rows[0]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|window| window["label"].clone())
        .collect();
    assert_eq!(labels, vec![json!("Standard"), json!("Premium")]);
    assert_eq!(rows[0]["windows"][0]["usedPercent"], json!(25));
    assert_eq!(rows[0]["windows"][1]["usedPercent"], json!(50));
}

#[tokio::test]
async fn factory_http_error_mapping_and_retry_after_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let home = TestHome::new();
        home.write_env("FACTORY_API_KEY=factory-api-key\n");
        let fixture = factory_fixture(status, (status == 429).then(|| String::from("0.7")));
        let registry = registry_for(&fixture, env_with_home(&home));
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = registry("factory").unwrap()(
            dispatch_request(json!({})),
            probe_context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], json!(expected), "HTTP {status}");
        assert_eq!(rows[0]["source"], json!(""));
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
        if status == 429 {
            assert!(reports.lock().unwrap().iter().all(|value| *value == 700.0));
            assert!(!reports.lock().unwrap().is_empty());
        } else {
            assert!(reports.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn factory_host_fallback_and_classified_error_aggregation_match_js() {
    let home = TestHome::new();
    home.write_env("FACTORY_API_KEY=factory-api-key\n");
    let api = start_fixture(|path| match path {
        "/api/app/auth/me" => (401, String::from("{}"), None),
        "/api/billing/limits" => (200, token_limits_body(), None),
        _ => (404, String::from("{}"), None),
    });
    let app = start_fixture(|path| match path {
        "/api/app/auth/me" => (200, auth_body(), None),
        "/api/organization/subscription/usage?useCache=true&userId=user-1" => (
            200,
            String::from(
                r#"{"usage":{"endDate":2589344000000,"standard":{"userTokens":250,"totalAllowance":1000,"usedRatio":0.25}}}"#,
            ),
            None,
        ),
        _ => (404, String::from("{}"), None),
    });
    let registry = factory_registry(env_with_home(&home), api.base.clone(), app.base.clone());
    let rows = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert!(
        api.requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path == "/api/app/auth/me")
    );
    assert!(
        app.requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path == "/api/app/auth/me")
    );

    let rate_limited_api = start_fixture(|path| match path {
        "/api/app/auth/me" => (200, auth_body(), None),
        "/api/billing/limits" => (429, String::from("{}"), Some(String::from("1"))),
        "/api/organization/subscription/usage?useCache=true&userId=user-1" => {
            (200, String::from("{}"), None)
        }
        _ => (404, String::from("{}"), None),
    });
    let registry = factory_registry(
        env_with_home(&home),
        rate_limited_api.base.clone(),
        rate_limited_api.base.clone(),
    );
    let rows = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("sourceRateLimited"));
}

#[tokio::test]
async fn factory_retry_after_enters_runtime_backoff() {
    let home = TestHome::new();
    home.write_env("FACTORY_API_KEY=factory-api-key\n");
    let fixture = factory_fixture(429, Some(String::from("0.3")));
    let registry = registry_for(&fixture, env_with_home(&home));
    let config = config_from_agent(true, "factory", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.path == "/api/app/auth/me")
                .count()
                >= 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Retry-After did not produce a retry");
    handle.stop();
}

#[tokio::test]
async fn factory_missing_or_invalid_credentials_never_touch_network() {
    let home = TestHome::new();
    let fixture = factory_fixture(200, None);
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert!(
        rows.is_empty(),
        "account-slot providers publish no fabricated row when no account exists"
    );
    assert!(fixture.requests.lock().unwrap().is_empty());

    home.write_env(&"x".repeat(256 * 1024 + 1));
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert!(rows.is_empty());
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn factory_identity_movement_aliases_and_retires_previous_key_across_probes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let home = TestHome::new();
    home.write_env("FACTORY_API_KEY=key\n");
    let generation = Arc::new(AtomicUsize::new(1));
    let route_generation = generation.clone();
    let fixture = start_fixture(move |path| {
        let user = if route_generation.load(Ordering::SeqCst) == 1 {
            "user-1"
        } else {
            "user-2"
        };
        match path {
            "/api/app/auth/me" => (
                200,
                format!(
                    r#"{{"organization":{{"name":"Org","subscription":{{"factoryTier":"team"}}}},"userProfile":{{"id":"{user}","email":"dev@example.com"}}}}"#
                ),
                None,
            ),
            "/api/billing/limits" => (
                200,
                String::from(
                    r#"{"usesTokenRateLimitsBilling":true,"limits":{"standard":{"fiveHour":{"usedPercent":1,"secondsRemaining":10}}}}"#,
                ),
                None,
            ),
            _ => (404, String::from("{}"), None),
        }
    });
    let registry = registry_for(&fixture, env_with_home(&home));
    let first = fetch_rows(&registry, json!({})).await;
    assert_eq!(first.len(), 1);
    let user1 = first[0]["accountKey"].as_str().unwrap().to_string();
    assert_eq!(
        user1,
        "sha256:289bc42f0d7df61ad25f46d7b09eebbf0d0d32532bdaf8ee5a4e525587e64f35"
    );
    assert!(
        first[0]["accountKeyAliases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|alias| alias.as_str()
                == Some("sha256:5c57fd1053d56ebd6f6cab785d444e335138704d20c427c3890673d9ed7eafc1"))
    );

    generation.store(2, Ordering::SeqCst);
    let second = fetch_rows(&registry, json!({"previousLimits":{"providers":first}})).await;
    assert_eq!(second.len(), 2);
    assert_eq!(
        second[0]["accountKey"],
        json!("sha256:65bf4ec98e5505c98f83498370d6fd4c340c09523f83b50cf0a9183b280bcb4f")
    );
    let aliases: Vec<&str> = second[0]["accountKeyAliases"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(aliases.contains(&user1.as_str()));
    assert!(
        aliases
            .contains(&"sha256:5c57fd1053d56ebd6f6cab785d444e335138704d20c427c3890673d9ed7eafc1")
    );
    assert_eq!(
        second[1],
        json!({
            "provider": "factory",
            "accountKey": user1,
            "removed": true
        })
    );
}

#[tokio::test]
async fn factory_account_scoped_refresh_selects_the_matching_account() {
    let home = TestHome::new();
    home.write_env("FACTORY_API_KEY=factory-api-key\n");
    let fixture = factory_fixture(200, None);
    let registry = registry_for(&fixture, env_with_home(&home));
    let first = fetch_rows(&registry, json!({})).await;
    let key = first[0]["accountKey"].as_str().unwrap().to_string();
    let before = fixture.requests.lock().unwrap().len();
    let scoped = fetch_rows(
        &registry,
        json!({
            "previousLimits": {"providers": first},
            "limitRefreshScope": {"provider": "factory", "accountKey": key}
        }),
    )
    .await;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["status"], json!("ok"));
    assert!(fixture.requests.lock().unwrap().len() > before);
}

#[tokio::test]
async fn factory_malformed_success_body_is_unavailable_without_secret_leak() {
    let home = TestHome::new();
    home.write_env("FACTORY_API_KEY=body-secret\n");
    let fixture = start_fixture(|_path| (200, String::from("not-json"), None));
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert!(!rows[0].to_string().contains("body-secret"));
}

#[cfg(unix)]
#[tokio::test]
async fn factory_env_file_symlink_is_not_followed() {
    let home = TestHome::new();
    let target = home.path.join("real-env");
    std::fs::write(&target, "FACTORY_API_KEY=linked-secret\n").unwrap();
    std::os::unix::fs::symlink(&target, home.path.join(".factory").join(".env")).unwrap();
    let fixture = factory_fixture(200, None);
    let rows = fetch_rows(&registry_for(&fixture, env_with_home(&home)), json!({})).await;
    assert!(rows.is_empty());
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn factory_cancellation_and_request_deadline_are_bounded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            thread::spawn(move || {
                let _ = read_head(&mut stream);
                thread::sleep(Duration::from_millis(500));
                write_response(&mut stream, 200, &auth_body(), None);
            });
        }
    });
    let home = TestHome::new();
    home.write_env("FACTORY_API_KEY=factory-api-key\n");
    let registry = factory_registry_with_timeout(env_with_home(&home), base.clone(), base, 40);
    let started = Instant::now();
    let rows = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert!(started.elapsed() < Duration::from_millis(300));

    let cancel = CancellationToken::default();
    cancel.cancel();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome =
        registry("factory").unwrap()(dispatch_request(json!({})), probe_context(cancel, reports))
            .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert!(rows.len() <= 1);
}

#[tokio::test]
async fn factory_follows_same_origin_redirect_and_ignores_proxy_environment() {
    let home = TestHome::new();
    home.write_env("FACTORY_API_KEY=factory-api-key\n");
    let fixture = start_fixture(|path| match path {
        "/api/app/auth/me" => (301, String::from(""), None),
        "/moved-auth" => (200, auth_body(), None),
        "/api/billing/limits" => (200, token_limits_body(), None),
        _ => (404, String::from("{}"), None),
    });
    let mut env = env_with_home(&home);
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    env.insert(
        String::from("HTTPS_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    let rows = fetch_rows(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    let paths: Vec<String> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.path.clone())
        .collect();
    assert_eq!(&paths[..2], &["/api/app/auth/me", "/moved-auth"]);
}

#[test]
fn production_registry_dispatches_factory_and_unported_stay_missing() {
    let registry = production_registry();
    assert!(registry("factory").is_some());
    for provider in ["claude", "codex", "opencode", "manus", "typesafe"] {
        assert!(
            registry(provider).is_none(),
            "{provider} must stay missing-fetcher"
        );
    }
}
