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
    notion_registry, notion_registry_with_timeout, opendesign_registry, openrouter_registry,
    zaiteam_registry, zed_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const USER: &str = "8f24ac06-1807-4d51-9317-87d2f1a5f394";
const SPACE: &str = "f190126b-0445-43ec-94dd-f069ad1aa064";
const SPACES_BODY: &str = include_str!("../../../tests/fixtures/notionSpaces.json");
const ALLOWANCE_BODY: &str = include_str!("../../../tests/fixtures/notionAllowance.json");
const PERSONAL_BODY: &str = include_str!("../../../tests/fixtures/notionPersonalAllowances.json");
const ACCOUNT_KEY: &str = "sha256:5b242a39bc61c38704e0686b683794e3f1d7c29a9868f542dc6ab286a00d1613";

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

#[derive(Clone)]
struct FixtureResponse {
    status: u16,
    body: String,
    retry_after: Option<String>,
    cf_challenge: bool,
}

fn response(status: u16, body: impl Into<String>) -> FixtureResponse {
    FixtureResponse {
        status,
        body: body.into(),
        retry_after: None,
        cf_challenge: false,
    }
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
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_string();
    let path = request_line.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            if name == "content-length" {
                content_length = value.parse().unwrap_or(0);
            }
            headers.insert(name, value);
        }
    }
    let mut body = bytes[head_end + 4..].to_vec();
    while body.len() < content_length {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..count]);
    }
    body.truncate(content_length);
    RecordedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    }
}

fn write_response(stream: &mut std::net::TcpStream, response: &FixtureResponse) {
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let retry_after = response
        .retry_after
        .as_ref()
        .map(|value| format!("retry-after: {value}\r\n"))
        .unwrap_or_default();
    let challenge = if response.cf_challenge {
        "cf-mitigated: challenge\r\n"
    } else {
        ""
    };
    let body = response.body.as_bytes();
    let text = format!(
        "HTTP/1.1 {} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}{}connection: close\r\n\r\n",
        response.status,
        reason,
        body.len(),
        retry_after,
        challenge
    );
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.write_all(body);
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
                write_response(&mut stream, &route(&request));
            });
        }
    });
    Fixture { base, requests }
}

fn notion_fixture(spaces_status: u16, allowance_status: u16) -> Fixture {
    start_fixture(move |request| {
        if request.path == "/api/v3/getSpaces" {
            response(
                spaces_status,
                if spaces_status == 200 {
                    SPACES_BODY
                } else {
                    "{}"
                },
            )
        } else {
            response(
                allowance_status,
                if allowance_status == 200 {
                    ALLOWANCE_BODY
                } else {
                    "{}"
                },
            )
        }
    })
}

fn notion_env() -> HashMap<String, String> {
    HashMap::from([
        (
            String::from("TOKEN_MONITOR_NOTION_COOKIE"),
            String::from("fixture-secret-notion-session"),
        ),
        (
            String::from("TOKEN_MONITOR_NOTION_WORKSPACE_ID"),
            SPACE.replace('-', "").to_uppercase(),
        ),
    ])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    notion_registry(
        env,
        format!("{}/api/v3/getSpaces", fixture.base),
        format!("{}/api/v3/getCreditRateLimitStatus", fixture.base),
    )
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("notion"),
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

fn wall_now_ms_test() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        * 1000.0
}

async fn fetch_row(registry: &LimitsFetcherRegistry, config: Value) -> Value {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("notion").unwrap()(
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
async fn notion_success_matches_js_windows_identity_requests_and_no_secret_leak() {
    let fixture = notion_fixture(200, 200);
    let row = fetch_row(&registry_for(&fixture, notion_env()), json!({})).await;
    assert_eq!(row["provider"], json!("notion"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountKey"], json!(ACCOUNT_KEY));
    assert_eq!(row["planLabel"], json!("Business"));
    assert_eq!(row["accountEmail"], json!(""));
    assert_eq!(row["accountName"], json!(""));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["kind"], json!("session"));
    assert_eq!(windows[0]["label"], json!("Rolling"));
    assert_eq!(windows[0]["used"], json!(12.5));
    assert_eq!(windows[0]["limit"], json!(50));
    assert_eq!(windows[0]["remaining"], json!(37.5));
    assert_eq!(windows[0]["usedPercent"], json!(25));
    assert_eq!(windows[0]["remainingPercent"], json!(75));
    let rolling_reset =
        jssemantics::parse_lenient_date_ms(windows[0]["resetsAt"].as_str().unwrap()).unwrap();
    assert!(((rolling_reset as f64) - (wall_now_ms_test() + 900_000.0)).abs() < 5_000.0);
    assert_eq!(windows[0]["windowMinutes"], json!(360));
    assert_eq!(windows[0]["productId"], json!("notion"));
    assert_eq!(windows[1]["kind"], json!("billing"));
    assert_eq!(windows[1]["label"], json!("Monthly"));
    assert_eq!(windows[1]["used"], json!(90));
    assert_eq!(windows[1]["limit"], json!(200));
    assert_eq!(windows[1]["usedPercent"], json!(45));
    assert_eq!(windows[1]["resetsAt"], json!("2026-11-01T00:00:00.000Z"));
    assert_eq!(windows[1]["resetDescription"], json!("Monthly"));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/api/v3/getSpaces");
    assert_eq!(requests[0].body, "{}");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].path, "/api/v3/getCreditRateLimitStatus");
    assert_eq!(requests[1].body, json!({"spaceId": SPACE}).to_string());
    for request in requests.iter() {
        assert_eq!(
            request.headers.get("cookie").map(String::as_str),
            Some("token_v2=fixture-secret-notion-session")
        );
        assert_eq!(
            request.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            request.headers.get("accept").map(String::as_str),
            Some("application/json")
        );
        assert!(!request.headers.contains_key("referer"));
    }
    let wire = row.to_string();
    for secret in [
        "fixture-secret-notion-session",
        USER,
        SPACE,
        "do-not-publish@example.invalid",
        "Private fixture user",
        "Private paid workspace",
    ] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
}

#[tokio::test]
async fn notion_personal_allowances_match_js_normalize() {
    let fixture = start_fixture(|request| {
        if request.path == "/api/v3/getSpaces" {
            response(200, SPACES_BODY)
        } else {
            response(200, PERSONAL_BODY)
        }
    });
    let row = fetch_row(&registry_for(&fixture, notion_env()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["label"], json!("Standard"));
    assert_eq!(windows[0]["used"], json!(134.66869));
    assert_eq!(windows[0]["limit"], json!(1500));
    assert_eq!(windows[0]["remaining"], json!(1365.33131));
    assert_eq!(windows[0]["resetsAt"], json!("2026-11-28T14:00:00.000Z"));
    assert_eq!(windows[1]["label"], json!("Select"));
    assert_eq!(windows[1]["used"], json!(0));
    assert_eq!(windows[1]["limit"], json!(500));
    assert_eq!(windows[1]["usedPercent"], json!(0));
}

#[tokio::test]
async fn notion_http_error_mapping_retry_after_and_identity_propagation_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        for fail_spaces in [true, false] {
            let fixture = notion_fixture(if fail_spaces { status } else { 200 }, status);
            let registry = registry_for(&fixture, notion_env());
            let fetcher = registry("notion").unwrap();
            let reports = Arc::new(Mutex::new(Vec::new()));
            if status == 429 {
                // The fixture response builder is shared; use a redirect-free direct probe and
                // verify the runtime-level backoff in the dedicated test below.
            }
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
            assert_eq!(
                rows[0]["accountKey"].is_string() && rows[0]["accountKey"] == json!(ACCOUNT_KEY),
                !fail_spaces,
                "identity propagation for HTTP {status}"
            );
            let request_count = fixture.requests.lock().unwrap().len();
            assert_eq!(request_count, if fail_spaces { 1 } else { 2 });
        }
    }
}

#[tokio::test]
async fn notion_429_retry_after_is_reported_and_enters_runtime_backoff() {
    let fixture = start_fixture(|request| {
        let mut first = response(429, "{}");
        first.retry_after = Some(String::from("0.3"));
        if request.path == "/api/v3/getSpaces" {
            first
        } else {
            response(200, ALLOWANCE_BODY)
        }
    });
    let registry = registry_for(&fixture, notion_env());
    let fetcher = registry("notion").unwrap();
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

    let config = config_from_agent(true, "notion", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture.requests.lock().unwrap().len() >= 2 {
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
async fn notion_missing_invalid_or_shadowed_credentials_never_touch_network() {
    let fixture = notion_fixture(200, 200);
    let valid = notion_env();
    let cases: Vec<(HashMap<String, String>, Value, &str)> = vec![
        (HashMap::new(), json!({}), "notConfigured"),
        (
            valid.clone(),
            json!({"notionCookie":"token_v2="}),
            "unavailable",
        ),
        (
            valid.clone(),
            json!({"notionCookie":false}),
            "notConfigured",
        ),
        (
            valid.clone(),
            json!({"notionWorkspaceId":"invalid"}),
            "unavailable",
        ),
        (
            HashMap::from([(
                String::from("NOTION_COOKIE"),
                String::from("token_v2=valid"),
            )]),
            json!({}),
            "unavailable",
        ),
        (
            HashMap::from([(String::from("NOTION_WORKSPACE_ID"), String::from("invalid"))]),
            json!({}),
            "notConfigured",
        ),
    ];
    for (env, config, expected) in cases {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(&registry_for(&fixture, env), config).await;
        assert_eq!(row["status"], json!(expected));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }
}

#[tokio::test]
async fn notion_credential_priority_cleaning_and_unicode_trim_match_js() {
    let fixture = notion_fixture(200, 200);
    let env = HashMap::from([
        (
            String::from("TOKEN_MONITOR_NOTION_COOKIE"),
            String::from("monitor-secret"),
        ),
        (String::from("NOTION_COOKIE"), String::from("compat-secret")),
        (
            String::from("TOKEN_MONITOR_NOTION_WORKSPACE_ID"),
            String::from(SPACE),
        ),
    ]);
    let row = fetch_row(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0]
            .headers
            .get("cookie")
            .map(String::as_str),
        Some("token_v2=monitor-secret")
    );

    let before = fixture.requests.lock().unwrap().len();
    let env = notion_env();
    let row = fetch_row(
        &registry_for(&fixture, env),
        json!({"notionCookie":"\u{feff}Cookie: other=private; token_v2=explicit-secret; locale=en-US\u{feff}"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[before]
            .headers
            .get("cookie")
            .map(String::as_str),
        Some("token_v2=explicit-secret")
    );

    // Empty strings are not truthy explicit replacements in JS: they fall through to env.
    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(
        &registry_for(&fixture, notion_env()),
        json!({"notionCookie":"", "notionWorkspaceId":""}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[before]
            .headers
            .get("cookie")
            .map(String::as_str),
        Some("token_v2=fixture-secret-notion-session")
    );

    for invalid in [
        "curl https://app.notion.com",
        "token_v2=one; token_v2=two",
        "\"token_v2=quoted\"",
        "token_v2=bad value",
        "token_v2=bad\tvalue",
        "Cookie: token_v2=valid;",
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(
            &registry_for(&fixture, notion_env()),
            json!({"notionCookie": invalid}),
        )
        .await;
        assert_eq!(row["status"], json!("unavailable"), "{invalid}");
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }
}

#[tokio::test]
async fn notion_strict_allowance_or_unknown_workspace_fails_closed() {
    let mut invalid: Value = serde_json::from_str(ALLOWANCE_BODY).unwrap();
    invalid["window"]["used"] = json!("25");
    let invalid_body = invalid.to_string();
    let fixture = start_fixture(move |request| {
        if request.path == "/api/v3/getSpaces" {
            response(200, SPACES_BODY)
        } else {
            response(200, invalid_body.clone())
        }
    });
    let row = fetch_row(&registry_for(&fixture, notion_env()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(row["accountKey"], json!(ACCOUNT_KEY));
    assert!(row["windows"].as_array().unwrap().is_empty());

    let fixture = notion_fixture(200, 200);
    let row = fetch_row(
        &registry_for(&fixture, notion_env()),
        json!({"notionWorkspaceId":"97db9e20-9b7b-4712-9474-a476fc965c82"}),
    )
    .await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(row["accountKey"], json!(""));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn notion_cancellation_and_provider_deadline_interrupt_in_flight_requests() {
    for use_cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                thread::spawn(move || {
                    let _request = read_request(&mut stream);
                    thread::sleep(Duration::from_secs(3));
                    write_response(&mut stream, &response(200, SPACES_BODY));
                });
            }
        });
        let registry = notion_registry_with_timeout(
            notion_env(),
            format!("{base}/api/v3/getSpaces"),
            format!("{base}/api/v3/getCreditRateLimitStatus"),
            if use_cancel { 3_000 } else { 80 },
        );
        let fetcher = registry("notion").unwrap();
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
async fn notion_transport_ignores_proxy_env_and_redirect_error_does_not_follow() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = requests.clone();
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let seen = seen.clone();
            thread::spawn(move || {
                let request = read_request(&mut stream);
                seen.lock().unwrap().push(request.clone());
                if request.path == "/final" {
                    write_response(&mut stream, &response(200, SPACES_BODY));
                } else {
                    let body = "";
                    let text = format!(
                        "HTTP/1.1 302 Found\r\nlocation: /final\r\ncontent-length: 0\r\nconnection: close\r\n\r\n{body}"
                    );
                    let _ = stream.write_all(text.as_bytes());
                }
            });
        }
    });
    let mut env = notion_env();
    for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        env.insert(String::from(key), String::from("http://127.0.0.1:9"));
    }
    let registry = notion_registry(
        env,
        format!("{base}/api/v3/getSpaces"),
        format!("{base}/api/v3/getCreditRateLimitStatus"),
    );
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(!requests.iter().any(|request| request.path == "/final"));
}

#[tokio::test]
async fn notion_explicit_cf_challenge_is_unavailable_not_unauthorized() {
    let fixture = start_fixture(|_request| {
        let mut result = response(403, "{}");
        result.cf_challenge = true;
        result
    });
    let row = fetch_row(&registry_for(&fixture, notion_env()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
}

fn simple_fixture(path_body: Vec<(&'static str, &'static str)>) -> Fixture {
    start_fixture(move |request| {
        for (path, body) in &path_body {
            if request.path.starts_with(path) {
                return response(200, *body);
            }
        }
        response(200, "{}")
    })
}

fn combined5(
    openrouter: LimitsFetcherRegistry,
    opendesign: LimitsFetcherRegistry,
    zaiteam: LimitsFetcherRegistry,
    zed: LimitsFetcherRegistry,
    notion: LimitsFetcherRegistry,
) -> LimitsFetcherRegistry {
    Arc::new(move |provider| {
        openrouter(provider)
            .or_else(|| opendesign(provider))
            .or_else(|| zaiteam(provider))
            .or_else(|| zed(provider))
            .or_else(|| notion(provider))
    })
}

#[tokio::test]
async fn all_ported_providers_and_unported_provider_dispatch_by_id() {
    let openrouter_fixture = simple_fixture(vec![
        (
            "/api/v1/key",
            r#"{"data":{"usage":2,"limit":10,"limit_remaining":8,"limit_reset":"monthly","is_free_tier":false}}"#,
        ),
        (
            "/api/v1/credits",
            r#"{"data":{"total_credits":20,"total_usage":5}}"#,
        ),
    ]);
    let opendesign_fixture = simple_fixture(vec![
        (
            "/api/v1/workspaces/current",
            r#"{"workspaceId":"workspace-a","workspaceName":"Design Studio","personalMembershipTier":"pro"}"#,
        ),
        (
            "/api/v1/workspaces/workspace-a/billing/coding-plan-usage",
            r#"{"workspaceId":"workspace-a","eligible":true,"tier":"pro","windows":[{"durationSeconds":18000,"usedCredits":0,"limitCredits":20}]}"#,
        ),
    ]);
    let zaiteam_fixture = simple_fixture(vec![(
        "/api/monitor/usage/quota/limit",
        r#"{"code":200,"data":{"level":"max","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"usage":1000,"currentValue":120,"remaining":850,"percentage":12.5}]},"success":true}"#,
    )]);
    let zed_fixture = simple_fixture(vec![
        (
            "/api/billing/usage",
            r#"{"plan":"token_based_zed_student","current_usage":{"token_spend_in_cents":250,"token_spend":{"spend_in_cents":250,"limit_in_cents":1000,"updated_at":"2026-09-02T01:02:03.000Z"},"edit_predictions":{"used":500,"limit":2000,"remaining":1500}}}"#,
        ),
        (
            "/api/billing/subscription",
            r#"{"subscription":{"id":1596962,"name":"Zed Student","status":"active","period":{"start_at":"2026-09-01T00:00:00.000Z","end_at":"2026-10-01T00:00:00.000Z"}}}"#,
        ),
    ]);
    let notion_fixture = notion_fixture(200, 200);
    let openrouter = openrouter_registry(
        HashMap::from([(
            String::from("OPENROUTER_API_KEY"),
            String::from("sk-openrouter-secret"),
        )]),
        format!("{}/api/v1/key", openrouter_fixture.base),
        format!("{}/api/v1/credits", openrouter_fixture.base),
    );
    let opendesign = opendesign_registry(
        HashMap::from([(
            String::from("OPENDESIGN_COOKIE"),
            String::from("session=opendesign-secret"),
        )]),
        format!("{}/api/v1/workspaces/", opendesign_fixture.base),
    );
    let zaiteam = zaiteam_registry(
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
        format!(
            "{}/api/monitor/usage/quota/limit?type=2",
            zaiteam_fixture.base
        ),
    );
    let zed = zed_registry(
        HashMap::from([(
            String::from("TOKEN_MONITOR_ZED_COOKIE"),
            String::from("zed.session=zed-secret"),
        )]),
        format!("{}/api/billing/usage", zed_fixture.base),
        format!("{}/api/billing/subscription", zed_fixture.base),
    );
    let notion = registry_for(&notion_fixture, notion_env());
    let registry = combined5(openrouter, opendesign, zaiteam, zed, notion);
    let config = config_from_agent(
        true,
        "openrouter,opendesign,zaiteam,zed,notion,claude",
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
    assert_eq!(rows.len(), 6);
    for provider in ["openrouter", "opendesign", "zaiteam", "zed", "notion"] {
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
        "zed-secret",
        "fixture-secret-notion-session",
    ] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
    handle.stop();
}
