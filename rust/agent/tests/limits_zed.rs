use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{
    LimitsFetcherRegistry, ProbeContext, config_from_agent, spawn_limits_runtime,
};
use token_monitor_agent::limitsproviders::{
    opendesign_registry, openrouter_registry, zaiteam_registry, zed_registry,
    zed_registry_with_timeouts,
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
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let extra = retry_after
        .map(|value| format!("retry-after: {value}\r\n"))
        .unwrap_or_default();
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}",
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

fn usage_body() -> String {
    String::from(
        r#"{"plan":"token_based_zed_student","current_usage":{"token_spend_in_cents":250,"token_spend":{"spend_in_cents":250,"limit_in_cents":1000,"updated_at":"2026-09-02T01:02:03.000Z"},"edit_predictions":{"used":500,"limit":2000,"remaining":1500}}}"#,
    )
}

fn unlimited_usage_body() -> String {
    String::from(
        r#"{"plan":"free","current_usage":{"token_spend_in_cents":0,"token_spend":{"spend_in_cents":0,"limit_in_cents":0},"edit_predictions":{"used":0,"limit":null,"remaining":null}}}"#,
    )
}

fn subscription_body() -> String {
    String::from(
        r#"{"subscription":{"id":1596962,"name":"Zed Student","status":"active","period":{"start_at":"2026-09-01T00:00:00.000Z","end_at":"2026-10-01T00:00:00.000Z"}}}"#,
    )
}

fn zed_fixture(
    usage_status: u16,
    subscription_status: u16,
    retry_after: Option<String>,
) -> Fixture {
    start_fixture(move |path| {
        if path == "/api/billing/usage" {
            (
                usage_status,
                if usage_status == 200 {
                    usage_body()
                } else {
                    String::from("{}")
                },
                retry_after.clone(),
            )
        } else {
            (
                subscription_status,
                if subscription_status == 200 {
                    subscription_body()
                } else {
                    String::from("{}")
                },
                None,
            )
        }
    })
}

fn env_credentials() -> HashMap<String, String> {
    HashMap::from([(
        String::from("TOKEN_MONITOR_ZED_COOKIE"),
        String::from("zed.session=session-secret; c15t=challenge; analytics=drop"),
    )])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    zed_registry(
        env,
        format!("{}/api/billing/usage", fixture.base),
        format!("{}/api/billing/subscription", fixture.base),
    )
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("zed"),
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

async fn fetch_row(registry: &LimitsFetcherRegistry, config: Value) -> Value {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("zed").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows.into_iter().next().unwrap()
}

#[tokio::test]
async fn zed_success_matches_js_windows_identity_headers_and_no_secret_leak() {
    let fixture = zed_fixture(200, 200, None);
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    assert_eq!(row["provider"], json!("zed"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["planLabel"], json!("Zed Student"));
    assert_eq!(
        row["accountKey"],
        json!("sha256:4c90a3f910ddbba11a953d31fb8295395567f992933d660739ba2804883092bb")
    );
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["limitId"], json!("zed.token-spend"));
    assert_eq!(windows[0]["used"], json!(2.5));
    assert_eq!(windows[0]["limit"], json!(10));
    assert_eq!(windows[0]["remaining"], json!(7.5));
    assert_eq!(windows[0]["usedPercent"], json!(25));
    assert_eq!(windows[0]["remainingPercent"], json!(75));
    assert_eq!(windows[0]["resetsAt"], json!("2026-10-01T00:00:00.000Z"));
    assert_eq!(windows[0]["currency"], json!("USD"));
    assert_eq!(windows[0]["productId"], json!("zed"));
    assert_eq!(windows[1]["limitId"], json!("zed.edit-predictions"));
    assert_eq!(windows[1]["used"], json!(500));
    assert_eq!(windows[1]["limit"], json!(2000));
    assert_eq!(windows[1]["usedPercent"], json!(25));
    assert_eq!(windows[1]["showMeter"], json!(true));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let usage = requests
        .iter()
        .find(|request| request.path == "/api/billing/usage")
        .unwrap();
    assert_eq!(
        usage.headers.get("cookie").map(String::as_str),
        Some("zed.session=session-secret; c15t=challenge")
    );
    assert_eq!(
        usage.headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        usage.headers.get("accept-language").map(String::as_str),
        Some("en-US,en;q=0.9")
    );
    assert!(usage.headers.get("user-agent").is_some_and(|value| {
        value.starts_with("Mozilla/5.0") && value.contains("Chrome/143.0.0.0")
    }));
    let wire = row.to_string();
    for secret in ["session-secret", "challenge", "analytics=drop"] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
}

#[tokio::test]
async fn zed_unlimited_and_free_plan_match_js_normalize() {
    let fixture = start_fixture(|path| {
        if path == "/api/billing/usage" {
            (200, unlimited_usage_body(), None)
        } else {
            (404, String::from("{}"), None)
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["planLabel"], json!("Free"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["limitId"], json!("zed.edit-predictions"));
    assert_eq!(windows[0]["detail"], json!("Unlimited"));
    assert_eq!(windows[0]["usedPercent"], json!(null));
    assert_eq!(windows[0]["remainingPercent"], json!(null));
    assert_eq!(windows[0]["showMeter"], json!(false));
}

#[tokio::test]
async fn zed_usage_http_error_mapping_and_retry_after_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = zed_fixture(status, 200, (status == 429).then(|| String::from("0.7")));
        let registry = registry_for(&fixture, env_credentials());
        let fetcher = registry("zed").unwrap();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = fetcher(
            dispatch_request(json!({})),
            probe_context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!(expected), "HTTP {status}");
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[700.0]);
        } else {
            assert!(reports.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn zed_subscription_failure_is_optional_and_drops_reset() {
    let fixture = zed_fixture(200, 500, None);
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["planLabel"], json!("Zed Student"));
    let token = row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|window| window["limitId"] == json!("zed.token-spend"))
        .unwrap();
    assert_eq!(token["resetsAt"], json!(null));
}

#[tokio::test]
async fn zed_retry_after_enters_runtime_backoff() {
    let fixture = zed_fixture(429, 200, Some(String::from("0.3")));
    let registry = registry_for(&fixture, env_credentials());
    let config = config_from_agent(true, "zed", "fixed", 300_000.0).unwrap();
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
                .filter(|request| request.path == "/api/billing/usage")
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
async fn zed_missing_or_invalid_credentials_never_touch_network() {
    let fixture = zed_fixture(200, 200, None);
    let cases: Vec<(HashMap<String, String>, Value)> = vec![
        (HashMap::new(), json!({})),
        (HashMap::new(), json!({"zedCookie":"c15t=only"})),
        (
            HashMap::new(),
            json!({"zedCookie":"zed.session=abc\nInjected: yes"}),
        ),
        (HashMap::new(), json!({"zedCookie": 42})),
        (
            HashMap::from([(String::from("ZED_COOKIE"), String::from("other=value"))]),
            json!({}),
        ),
    ];
    for (env, config) in cases {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(&registry_for(&fixture, env), config).await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }
}

#[tokio::test]
async fn zed_credential_priority_cleaning_whitelist_and_explicit_invalid_fallback_match_js() {
    let fixture = zed_fixture(200, 200, None);
    let env = HashMap::from([
        (
            String::from("TOKEN_MONITOR_ZED_COOKIE"),
            String::from("zed.session=env-session"),
        ),
        (
            String::from("ZED_COOKIE"),
            String::from("zed.session=alias-session"),
        ),
    ]);
    let row = fetch_row(
        &registry_for(&fixture, env),
        json!({"zedCookie":"  \"Cookie:\u{feff} analytics=drop; zed.session=abc=def; c15t=xyz; __cf_bm=cf; cf_clearance=clear; other=no\"  "}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    let observed_cookie = {
        let requests = fixture.requests.lock().unwrap();
        requests
            .iter()
            .find(|request| request.path == "/api/billing/usage")
            .unwrap()
            .headers
            .get("cookie")
            .cloned()
    };
    assert_eq!(
        observed_cookie.as_deref(),
        Some("zed.session=abc=def; c15t=xyz; __cf_bm=cf; cf_clearance=clear")
    );

    let before = fixture.requests.lock().unwrap().len();
    let env = HashMap::from([(
        String::from("ZED_COOKIE"),
        String::from("zed.session=env-fallback"),
    )]);
    let row = fetch_row(
        &registry_for(&fixture, env),
        json!({"zedCookie":"c15t=invalid-without-session"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if fixture.requests.lock().unwrap().len() >= before + 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let observed_cookie = {
        let requests = fixture.requests.lock().unwrap();
        requests
            .iter()
            .skip(before)
            .find(|request| request.path == "/api/billing/usage")
            .unwrap()
            .headers
            .get("cookie")
            .cloned()
    };
    assert_eq!(observed_cookie.as_deref(), Some("zed.session=env-fallback"));
}

#[tokio::test]
async fn zed_cancellation_and_provider_deadline_interrupt_in_flight_requests() {
    for use_cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                thread::spawn(move || {
                    let _request = read_head(&mut stream);
                    thread::sleep(Duration::from_secs(3));
                    write_response(&mut stream, 200, "{}", None);
                });
            }
        });
        let (usage_timeout, subscription_timeout) =
            if use_cancel { (3_000, 3_000) } else { (80, 80) };
        let registry = zed_registry_with_timeouts(
            env_credentials(),
            format!("{base}/api/billing/usage"),
            format!("{base}/api/billing/subscription"),
            usage_timeout,
            subscription_timeout,
        );
        let fetcher = registry("zed").unwrap();
        let cancel = CancellationToken::default();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let started = Instant::now();
        let task = tokio::spawn(fetcher(
            dispatch_request(json!({})),
            probe_context(cancel.clone(), reports),
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        if use_cancel {
            cancel.cancel();
        }
        let outcome = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!("unavailable"));
    }
}

#[tokio::test]
async fn zed_global_fetch_transport_ignores_proxy_env_and_rejects_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let seen = seen.clone();
            thread::spawn(move || {
                let request = read_head(&mut stream);
                seen.lock().unwrap().push(request.clone());
                let response = if request.path == "/final" {
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        usage_body().len(),
                        usage_body()
                    )
                } else {
                    String::from(
                        "HTTP/1.1 302 Found\r\nlocation: /final\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                };
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    let mut env = env_credentials();
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    env.insert(
        String::from("HTTPS_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    env.insert(
        String::from("ALL_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    let registry = zed_registry(
        env,
        format!("{base}/api/billing/usage"),
        format!("{base}/api/billing/subscription"),
    );
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(
        !requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path == "/final")
    );
}

#[tokio::test]
async fn zed_numeric_strings_and_nullish_zero_fallback_match_js() {
    let body = String::from(
        r#"{"plan":"token_based_zed_pro","current_usage":{"token_spend_in_cents":"0","token_spend":{"spend_in_cents":250,"limit_in_cents":"1000"},"edit_predictions":{"used":"500","limit":"2000","remaining":"1500"}}}"#,
    );
    let fixture = start_fixture(move |path| {
        if path == "/api/billing/usage" {
            (200, body.clone(), None)
        } else {
            (200, subscription_body(), None)
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let token = &row["windows"].as_array().unwrap()[0];
    assert_eq!(token["used"], json!(0));
    assert_eq!(token["usedPercent"], json!(0));
    let edit = &row["windows"].as_array().unwrap()[1];
    assert_eq!(edit["used"], json!(500));
    assert_eq!(edit["limit"], json!(2000));
}

#[tokio::test]
async fn zed_usage_failure_does_not_wait_for_delayed_subscription() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            thread::spawn(move || {
                let request = read_head(&mut stream);
                if request.path == "/api/billing/subscription" {
                    thread::sleep(Duration::from_millis(500));
                    write_response(&mut stream, 200, &subscription_body(), None);
                } else {
                    write_response(&mut stream, 500, "{}", None);
                }
            });
        }
    });
    let registry = zed_registry(
        env_credentials(),
        format!("{base}/api/billing/usage"),
        format!("{base}/api/billing/subscription"),
    );
    let started = Instant::now();
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(started.elapsed() < Duration::from_millis(400));
}

#[tokio::test]
async fn zed_monitor_env_wins_over_compatibility_env() {
    let fixture = zed_fixture(200, 200, None);
    let env = HashMap::from([
        (
            String::from("TOKEN_MONITOR_ZED_COOKIE"),
            String::from("zed.session=monitor-session"),
        ),
        (
            String::from("ZED_COOKIE"),
            String::from("zed.session=compat-session"),
        ),
    ]);
    let row = fetch_row(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if fixture.requests.lock().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let cookie = {
        let requests = fixture.requests.lock().unwrap();
        requests
            .iter()
            .find(|request| request.path == "/api/billing/usage")
            .unwrap()
            .headers
            .get("cookie")
            .cloned()
    };
    assert_eq!(cookie.as_deref(), Some("zed.session=monitor-session"));
}

fn simple_fixture(path_body: Vec<(&'static str, &'static str)>) -> Fixture {
    start_fixture(move |path| {
        for (prefix, body) in &path_body {
            if path.starts_with(prefix) {
                return (200, String::from(*body), None);
            }
        }
        (200, String::from("{}"), None)
    })
}

fn combined4(
    openrouter: LimitsFetcherRegistry,
    opendesign: LimitsFetcherRegistry,
    zaiteam: LimitsFetcherRegistry,
    zed: LimitsFetcherRegistry,
) -> LimitsFetcherRegistry {
    Arc::new(move |provider| {
        openrouter(provider)
            .or_else(|| opendesign(provider))
            .or_else(|| zaiteam(provider))
            .or_else(|| zed(provider))
    })
}

#[tokio::test]
async fn openrouter_opendesign_zaiteam_zed_and_unported_provider_dispatch_by_id() {
    let openrouter = simple_fixture(vec![
        (
            "/api/v1/key",
            r#"{"data":{"usage":2,"limit":10,"limit_remaining":8,"limit_reset":"monthly","is_free_tier":false}}"#,
        ),
        (
            "/api/v1/credits",
            r#"{"data":{"total_credits":20,"total_usage":5}}"#,
        ),
    ]);
    let opendesign = simple_fixture(vec![
        (
            "/api/v1/workspaces/current",
            r#"{"workspaceId":"workspace-a","workspaceName":"Design Studio","personalMembershipTier":"pro"}"#,
        ),
        (
            "/api/v1/workspaces/workspace-a/billing/coding-plan-usage",
            r#"{"workspaceId":"workspace-a","eligible":true,"tier":"pro","windows":[{"durationSeconds":18000,"usedCredits":0,"limitCredits":20}]}"#,
        ),
    ]);
    let zaiteam = simple_fixture(vec![(
        "/api/monitor/usage/quota/limit",
        r#"{"code":200,"data":{"level":"max","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"usage":1000,"currentValue":120,"remaining":850,"percentage":12.5}]},"success":true}"#,
    )]);
    let zed = zed_fixture(200, 200, None);
    let openrouter_registry = openrouter_registry(
        HashMap::from([(
            String::from("OPENROUTER_API_KEY"),
            String::from("sk-openrouter-secret"),
        )]),
        format!("{}/api/v1/key", openrouter.base),
        format!("{}/api/v1/credits", openrouter.base),
    );
    let opendesign_registry = opendesign_registry(
        HashMap::from([(
            String::from("OPENDESIGN_COOKIE"),
            String::from("session=opendesign-secret"),
        )]),
        format!("{}/api/v1/workspaces/", opendesign.base),
    );
    let zaiteam_registry = zaiteam_registry(
        HashMap::from([
            (String::from("ZAI_TEAM_API_KEY"), String::from("team-key")),
            (
                String::from("ZAI_TEAM_ORGANIZATION_ID"),
                String::from("org-xxx"),
            ),
            (
                String::from("ZAI_TEAM_PROJECT_ID"),
                String::from("proj_xxx"),
            ),
        ]),
        format!("{}/api/monitor/usage/quota/limit?type=2", zaiteam.base),
    );
    let zed_registry = registry_for(&zed, env_credentials());
    let registry = combined4(
        openrouter_registry,
        opendesign_registry,
        zaiteam_registry,
        zed_registry,
    );
    let config = config_from_agent(
        true,
        "openrouter,opendesign,zaiteam,zed,claude",
        "fixed",
        300_000.0,
    )
    .unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    let rows = handle.current_snapshot()["providers"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rows.len(), 5);
    for provider in ["openrouter", "opendesign", "zaiteam", "zed"] {
        assert_eq!(
            rows.iter()
                .find(|row| row["provider"] == json!(provider))
                .unwrap()["status"],
            json!("ok"),
            "{provider}"
        );
    }
    assert_eq!(
        rows.iter()
            .find(|row| row["provider"] == json!("claude"))
            .unwrap()["status"],
        json!("notConfigured")
    );
    let wire = handle.current_snapshot().to_string();
    for secret in [
        "team-key",
        "org-xxx",
        "proj_xxx",
        "sk-openrouter-secret",
        "opendesign-secret",
        "session-secret",
    ] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
    handle.stop();
}
