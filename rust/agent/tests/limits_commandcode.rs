use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{
    LimitsFetcherRegistry, ProbeContext, config_from_agent, spawn_limits_runtime,
};
use token_monitor_agent::limitsproviders::{
    commandcode_registry, commandcode_registry_with_timeouts,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const SESSION: &str = "__Secure-commandcode_prod_.session_token=fixture-session";
const SESSION_DATA: &str = "__Secure-commandcode_prod_.session_data=cache-data";
const CREDITS_PATH: &str = "/internal/billing/credits";
const SUBSCRIPTIONS_PATH: &str = "/internal/billing/subscriptions";

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
}

struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

#[derive(Clone)]
struct FixtureResponse {
    status: u16,
    body: String,
    retry_after: Option<String>,
    delay_ms: u64,
}

fn response(status: u16, body: impl std::fmt::Display) -> FixtureResponse {
    FixtureResponse {
        status,
        body: body.to_string(),
        retry_after: None,
        delay_ms: 0,
    }
}

fn read_head(stream: &mut std::net::TcpStream) -> RecordedRequest {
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
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_string();
    let path = request_line.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    RecordedRequest {
        method,
        path,
        headers,
    }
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
                let request = read_head(&mut stream);
                seen.lock().unwrap().push(request.clone());
                let answer = route(&request);
                if answer.delay_ms > 0 {
                    thread::sleep(Duration::from_millis(answer.delay_ms));
                }
                let reason = match answer.status {
                    200 => "OK",
                    302 => "Found",
                    401 => "Unauthorized",
                    403 => "Forbidden",
                    429 => "Too Many Requests",
                    _ => "Error",
                };
                let retry = answer
                    .retry_after
                    .map(|value| format!("retry-after: {value}\r\n"))
                    .unwrap_or_default();
                let redirect = if answer.status == 302 {
                    "location: /final\r\n"
                } else {
                    ""
                };
                let wire = format!(
                    "HTTP/1.1 {} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}{}{}connection: close\r\n\r\n{}",
                    answer.status,
                    reason,
                    answer.body.len(),
                    retry,
                    redirect,
                    "",
                    answer.body
                );
                let _ = stream.write_all(wire.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}

fn credits_body() -> String {
    String::from(
        r#"{"credits":{"belowThreshold":false,"creditThreshold":0,"monthlyCredits":8.7784,"purchasedCredits":0,"premiumMonthlyCredits":0,"opensourceMonthlyCredits":8.7784},"windowLimits":{"limited":true,"exceeded":null,"fiveHour":{"used":1.2216,"cap":3,"exceeded":false,"resetAt":1786700000000},"weekly":{"used":1.2216,"cap":6,"exceeded":false,"resetAt":1787000000000}}}"#,
    )
}

fn subscription_body() -> String {
    String::from(
        r#"{"success":true,"data":{"id":"sub_1","status":"active","userId":"user-abc","metadata":{"commandCodeUserId":"user-abc"},"currentPeriodStart":"2026-05-06T07:28:50.000Z","currentPeriodEnd":"2026-06-06T07:28:50.000Z","planId":"individual-go"}}"#,
    )
}

fn commandcode_fixture(credits_status: u16, subscription_status: u16) -> Fixture {
    start_fixture(move |request| {
        if request.path == CREDITS_PATH {
            if credits_status == 200 {
                response(credits_status, credits_body())
            } else {
                response(credits_status, "{}")
            }
        } else if subscription_status == 200 {
            response(subscription_status, subscription_body())
        } else {
            response(subscription_status, "{}")
        }
    })
}

fn env_credentials() -> HashMap<String, String> {
    HashMap::from([(
        String::from("COMMANDCODE_COOKIE"),
        format!("{SESSION}; {SESSION_DATA}; analytics=drop"),
    )])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    commandcode_registry(
        env,
        format!("{}{}", fixture.base, CREDITS_PATH),
        format!("{}{}", fixture.base, SUBSCRIPTIONS_PATH),
    )
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("commandcode"),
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
    let outcome = registry("commandcode").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows.into_iter().next().unwrap()
}

fn expected_account_key(seed: &str) -> String {
    let digest = Sha256::digest(format!("commandcode\0{seed}\0").as_bytes());
    format!("sha256:{}", hex_bytes(&digest))
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test]
async fn commandcode_success_matches_js_windows_identity_headers_and_no_secret_leak() {
    let fixture = commandcode_fixture(200, 200);
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    assert_eq!(row["provider"], json!("commandcode"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!("Go"));
    assert_eq!(row["accountKey"], json!(expected_account_key("user-abc")));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0]["kind"], json!("session"));
    assert_eq!(windows[0]["used"], json!(1.2216));
    assert_eq!(windows[0]["limit"], json!(3));
    assert_eq!(windows[0]["windowMinutes"], json!(300));
    assert_eq!(windows[0]["resetsAt"].as_str().unwrap().len(), 24);
    assert_eq!(windows[1]["kind"], json!("weekly"));
    assert_eq!(windows[1]["limit"], json!(6));
    assert_eq!(windows[2]["kind"], json!("billing"));
    assert_eq!(windows[2]["label"], json!("Monthly"));
    assert_eq!(windows[2]["metric"], json!("credits"));
    assert_eq!(windows[2]["limit"], json!(10));
    assert_eq!(windows[2]["remaining"], json!(8.7784));
    assert!((windows[2]["used"].as_f64().unwrap() - 1.2216).abs() < 0.000001);
    assert_eq!(windows[2]["currency"], json!("USD"));
    assert_eq!(windows[2]["resetsAt"], json!("2026-06-06T07:28:50.000Z"));
    assert_eq!(windows[2]["windowMinutes"], json!(31 * 1440));
    assert_eq!(windows[2]["showMeter"], json!(true));
    for window in windows {
        assert_eq!(window["productId"], json!("commandcode"));
    }

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for path in [CREDITS_PATH, SUBSCRIPTIONS_PATH] {
        let request = requests
            .iter()
            .find(|request| request.path == path)
            .unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.headers.get("cookie").map(String::as_str),
            Some(
                "__Secure-commandcode_prod_.session_token=fixture-session; __Secure-commandcode_prod_.session_data=cache-data"
            )
        );
        assert_eq!(
            request.headers.get("accept").map(String::as_str),
            Some("application/json, text/plain, */*")
        );
        assert_eq!(
            request.headers.get("origin").map(String::as_str),
            Some("https://commandcode.ai")
        );
        assert_eq!(
            request.headers.get("referer").map(String::as_str),
            Some("https://commandcode.ai/")
        );
        assert!(request.headers.get("user-agent").is_some_and(|value| {
            value.starts_with("Mozilla/5.0") && value.contains("Chrome/143.0.0.0")
        }));
    }
    let wire = row.to_string();
    for secret in [
        "fixture-session",
        "cache-data",
        "analytics=drop",
        "user-abc",
    ] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
}

#[tokio::test]
async fn commandcode_http_body_and_network_failure_mapping_matches_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = commandcode_fixture(status, 200);
        let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
        assert_eq!(row["status"], json!(expected), "HTTP {status}");
        assert!(row["windows"].as_array().unwrap().is_empty());
    }
    for body in [r#"{"unexpected":true}"#, "not-json"] {
        let fixture = start_fixture(move |request| {
            if request.path == CREDITS_PATH {
                response(200, body)
            } else {
                response(200, subscription_body())
            }
        });
        let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
        assert_eq!(row["status"], json!("unavailable"));
        assert!(row["windows"].as_array().unwrap().is_empty());
    }
}

#[tokio::test]
async fn commandcode_retry_after_is_reported_and_enters_runtime_backoff() {
    let fixture = start_fixture(|request| {
        if request.path == CREDITS_PATH {
            let mut answer = response(429, "{}");
            answer.retry_after = Some(String::from("0.3"));
            answer
        } else {
            response(200, subscription_body())
        }
    });
    let registry = registry_for(&fixture, env_credentials());
    let fetcher = registry("commandcode").unwrap();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = fetcher(
        dispatch_request(json!({})),
        probe_context(CancellationToken::default(), reports.clone()),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("sourceRateLimited"));
    assert_eq!(reports.lock().unwrap().as_slice(), &[300.0]);

    let config = config_from_agent(true, "commandcode", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture.requests.lock().unwrap().len() >= 3 {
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
async fn commandcode_missing_or_invalid_credentials_never_touch_network() {
    let fixture = commandcode_fixture(200, 200);
    for (env, config) in [
        (HashMap::new(), json!({})),
        (
            HashMap::new(),
            json!({"commandcodeCookie":"sidebar=open; analytics=x"}),
        ),
        (
            HashMap::new(),
            json!({"commandcodeCookie":"better-auth.session_token=foreign"}),
        ),
        (HashMap::new(), json!({"commandcodeCookie":42})),
        (
            HashMap::from([(
                String::from("TOKEN_MONITOR_COMMANDCODE_COOKIE"),
                String::from("other=x"),
            )]),
            json!({}),
        ),
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(&registry_for(&fixture, env), config).await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }
}

#[tokio::test]
async fn commandcode_priority_cleaning_whitelist_unicode_trim_and_invalid_explicit_fallback_match_js()
 {
    let fixture = commandcode_fixture(200, 200);
    let env = HashMap::from([
        (
            String::from("COMMANDCODE_COOKIE"),
            format!("Cookie: analytics=drop; {SESSION}; extra=no"),
        ),
        (
            String::from("TOKEN_MONITOR_COMMANDCODE_COOKIE"),
            String::from("other=fallback-not-used"),
        ),
    ]);
    let row = fetch_row(
        &registry_for(&fixture, env),
        json!({"commandcodeCookie":"  \"\u{feff}analytics=drop; __Host-commandcode_prod_.session_token=explicit; other=no\"  "}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    let cookie = {
        let requests = fixture.requests.lock().unwrap();
        requests
            .iter()
            .find(|request| request.path == CREDITS_PATH)
            .unwrap()
            .headers
            .get("cookie")
            .cloned()
    };
    assert_eq!(
        cookie.as_deref(),
        Some("__Host-commandcode_prod_.session_token=explicit")
    );

    let env = HashMap::from([(
        String::from("COMMANDCODE_COOKIE"),
        format!("{SESSION}; {SESSION_DATA}"),
    )]);
    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(
        &registry_for(&fixture, env),
        json!({"commandcodeCookie":"better-auth.session_token=foreign"}),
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
}

#[tokio::test]
async fn commandcode_curl_capture_origin_and_cookie_header_rules_match_js() {
    let fixture = commandcode_fixture(200, 200);
    let accepted = format!(
        "curl 'https://api.commandcode.ai/internal/billing/credits' -H 'accept: application/json' -H 'cookie: {SESSION}; {SESSION_DATA}; _ga=drop'"
    );
    let row = fetch_row(
        &registry_for(&fixture, HashMap::new()),
        json!({"commandcodeCookie": accepted}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));

    for capture in [
        format!("curl 'https://evil.example/api/me' -H 'cookie: {SESSION}'"),
        format!("curl 'https://commandcode.ai.evil.example/api/me' -H 'cookie: {SESSION}'"),
        format!("curl -H 'cookie: {SESSION}'"),
        String::from("curl 'https://api.commandcode.ai/x' -H 'user-agent: Mozilla'"),
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(
            &registry_for(&fixture, HashMap::new()),
            json!({"commandcodeCookie": capture}),
        )
        .await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }
}

#[tokio::test]
async fn commandcode_subscription_soft_failure_and_plan_catalog_trust_match_js() {
    let fixture = commandcode_fixture(200, 503);
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!(""));
    let monthly = row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|window| window["label"] == json!("Monthly"))
        .unwrap();
    assert_eq!(monthly["remaining"], json!(8.7784));
    assert_eq!(monthly["limit"], Value::Null);
    assert_eq!(monthly["showMeter"], json!(false));
    assert_eq!(
        row["accountKey"],
        json!(expected_account_key("fixture-session"))
    );

    let stale_caps = String::from(
        r#"{"credits":{"monthlyCredits":10,"purchasedCredits":0,"windowLimits":{"fiveHour":{"used":0,"cap":3,"resetAt":0},"weekly":{"used":0,"cap":25,"resetAt":0}}}}"#,
    );
    let fixture = start_fixture(move |request| {
        if request.path == CREDITS_PATH {
            response(200, &stale_caps)
        } else {
            response(200, subscription_body())
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    let monthly = row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|window| window["label"] == json!("Monthly"))
        .unwrap();
    assert_eq!(row["accountLabel"], json!("Go"));
    assert_eq!(monthly["limit"], Value::Null);
    assert_eq!(monthly["showMeter"], json!(false));
}

#[tokio::test]
async fn commandcode_numeric_strings_snake_case_and_topup_match_js_normalize() {
    let credits = String::from(
        r#"{"credits":{"monthly_credits":"7.25","purchased_credits":"2","window_limits":{"five_hour":{"cap":"4","used":"1","resetAt":"1780200000"},"weekly":{"cap":6,"used":3,"resetAt":1780300000000}}}}"#,
    );
    let fixture = start_fixture(move |request| {
        if request.path == CREDITS_PATH {
            response(200, credits.clone())
        } else {
            response(200, subscription_body())
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let windows = row["windows"].as_array().unwrap();
    let session = windows
        .iter()
        .find(|window| window["kind"] == json!("session"))
        .unwrap();
    assert_eq!(session["used"], json!(1));
    assert_eq!(session["limit"], json!(4));
    assert_eq!(session["usedPercent"], json!(25));
    assert_eq!(session["resetsAt"], json!("2026-05-31T04:00:00.000Z"));
    let billing: Vec<_> = windows
        .iter()
        .filter(|window| window["kind"] == json!("billing"))
        .collect();
    assert_eq!(billing.len(), 2);
    assert_eq!(billing[1]["label"], json!("Top-up"));
    assert_eq!(billing[1]["remaining"], json!(2));
    assert_eq!(billing[1]["limit"], Value::Null);
    assert_eq!(billing[1]["showMeter"], json!(false));
}

#[tokio::test]
async fn commandcode_cancellation_and_provider_deadline_interrupt_in_flight_requests() {
    for use_cancel in [true, false] {
        let fixture = start_fixture(|_request| {
            let mut answer = response(200, "{}");
            answer.delay_ms = 3_000;
            answer
        });
        let (credits_timeout, subscription_timeout) =
            if use_cancel { (3_000, 3_000) } else { (80, 80) };
        let registry = commandcode_registry_with_timeouts(
            env_credentials(),
            format!("{}{}", fixture.base, CREDITS_PATH),
            format!("{}{}", fixture.base, SUBSCRIPTIONS_PATH),
            credits_timeout,
            subscription_timeout,
        );
        let fetcher = registry("commandcode").unwrap();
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
async fn commandcode_fast_credits_failure_does_not_wait_for_subscription_deadline() {
    let fixture = start_fixture(|request| {
        if request.path == CREDITS_PATH {
            response(401, "{}")
        } else {
            let mut answer = response(200, subscription_body());
            answer.delay_ms = 600;
            answer
        }
    });
    let registry = commandcode_registry_with_timeouts(
        env_credentials(),
        format!("{}{}", fixture.base, CREDITS_PATH),
        format!("{}{}", fixture.base, SUBSCRIPTIONS_PATH),
        200,
        5_000,
    );
    let started = Instant::now();
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("unauthorized"));
    assert!(started.elapsed() < Duration::from_millis(400));
}

#[tokio::test]
async fn commandcode_global_fetch_transport_ignores_proxy_env_and_follows_redirects() {
    let fixture = start_fixture(|request| {
        if request.path == "/final" {
            response(200, credits_body())
        } else if request.path == CREDITS_PATH {
            response(302, "")
        } else {
            response(200, subscription_body())
        }
    });
    let mut env = env_credentials();
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        env.insert(String::from(name), String::from("http://127.0.0.1:9"));
    }
    let registry = commandcode_registry(
        env,
        format!("{}{}", fixture.base, CREDITS_PATH),
        format!("{}{}", fixture.base, SUBSCRIPTIONS_PATH),
    );
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path == "/final")
    );
}
