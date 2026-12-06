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
    commandcode_registry, mistral_registry, mistral_registry_with_timeouts, notion_registry,
    opendesign_registry, openrouter_registry, registry_from_env, stepfun_registry, trae_registry,
    zaiteam_registry, zed_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const SUBSCRIPTION_PATH: &str = "/subscription";
const CREDITS_PATH: &str = "/api/billing/credits";
const VIBE_PATH_PREFIX: &str = "/api-ui/trpc/billing.vibeUsage";
const COOKIE: &str = "ory_session_test=session; csrftoken=csrf; admin_only=private";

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
    cf_mitigated: Option<String>,
    delay_ms: u64,
}

fn response(status: u16, body: impl std::fmt::Display) -> FixtureResponse {
    FixtureResponse {
        status,
        body: body.to_string(),
        retry_after: None,
        cf_mitigated: None,
        delay_ms: 0,
    }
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
                let answer = route(&request);
                if answer.delay_ms > 0 {
                    thread::sleep(Duration::from_millis(answer.delay_ms));
                }
                let retry = answer
                    .retry_after
                    .map(|value| format!("retry-after: {value}\r\n"))
                    .unwrap_or_default();
                let challenge = answer
                    .cf_mitigated
                    .map(|value| format!("cf-mitigated: {value}\r\n"))
                    .unwrap_or_default();
                let redirect = if answer.status == 302 {
                    "location: /final\r\n"
                } else {
                    ""
                };
                let wire = format!(
                    "HTTP/1.1 {} X\r\ncontent-length: {}\r\n{}{}{}connection: close\r\n\r\n{}",
                    answer.status,
                    answer.body.len(),
                    retry,
                    challenge,
                    redirect,
                    answer.body
                );
                let _ = stream.write_all(wire.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}

fn budget(percentage: f64, amount: f64) -> Value {
    json!({
        "usage_percentage": percentage,
        "initial_budget": amount,
        "currency": "eur",
        "reset_at": "2026-12-01T00:00:00Z"
    })
}

fn flight(chunks: &[String]) -> String {
    chunks
        .iter()
        .map(|chunk| {
            format!(
                "<script>self.__next_f.push({})</script>",
                serde_json::to_string(&json!([1, chunk])).unwrap()
            )
        })
        .collect()
}

fn flight_row(value: Value) -> String {
    format!("a:{}\n", serde_json::to_string(&value).unwrap())
}

fn subscription_page(api: Value, vibe: Value) -> String {
    flight(&[flight_row(json!({
        "nested": [{"budget": {"api_budget": api, "vibe_budget": vibe}}]
    }))])
}

fn default_page() -> String {
    subscription_page(budget(25.0, 20.0), budget(50.0, 10.0))
}

fn credits_body() -> String {
    json!({
        "wallet_amount": 12,
        "credit_notes_amount": 3,
        "ongoing_usage_balance": 2,
        "currency": "EUR"
    })
    .to_string()
}

fn mistral_fixture(
    subscription_status: u16,
    subscription_body: String,
    credits_status: u16,
) -> Fixture {
    start_fixture(move |request| {
        if request.path == SUBSCRIPTION_PATH {
            response(subscription_status, subscription_body.clone())
        } else if request.path == CREDITS_PATH {
            response(credits_status, credits_body())
        } else {
            response(404, "{}")
        }
    })
}

fn env_cookie(value: &str) -> HashMap<String, String> {
    HashMap::from([(
        String::from("TOKEN_MONITOR_MISTRAL_COOKIE"),
        String::from(value),
    )])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    mistral_registry(
        env,
        fixture.base.clone(),
        format!(
            "{fixture_base}{VIBE_PATH_PREFIX}?batch=1&input=x",
            fixture_base = fixture.base
        ),
    )
}

fn registry_with_timeouts(
    fixture: &Fixture,
    env: HashMap<String, String>,
    fetch_timeout_ms: u64,
    request_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    mistral_registry_with_timeouts(
        env,
        fixture.base.clone(),
        format!(
            "{fixture_base}{VIBE_PATH_PREFIX}?batch=1&input=x",
            fixture_base = fixture.base
        ),
        fetch_timeout_ms,
        request_timeout_ms,
    )
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("mistral"),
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
    let outcome = registry("mistral").unwrap()(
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
async fn mistral_success_matches_js_normalization_headers_order_and_no_secret_leak() {
    let fixture = mistral_fixture(200, default_page(), 200);
    let row = fetch_row(&registry_for(&fixture, env_cookie(COOKIE)), json!({})).await;
    assert_eq!(row["provider"], json!("mistral"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["accountKey"], json!(""));
    assert_eq!(row["accountLabel"], json!(""));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0]["kind"], json!("billing"));
    assert_eq!(windows[0]["label"], json!("Included API"));
    assert_eq!(windows[0]["used"], json!(5));
    assert_eq!(windows[0]["limit"], json!(20));
    assert_eq!(windows[0]["remaining"], json!(15));
    assert_eq!(windows[0]["usedPercent"], json!(25));
    assert_eq!(windows[0]["remainingPercent"], json!(75));
    assert_eq!(windows[0]["currency"], json!("EUR"));
    assert_eq!(windows[0]["resetsAt"], json!("2026-12-01T00:00:00.000Z"));
    assert_eq!(windows[1]["label"], json!("Included Vibe Code"));
    assert_eq!(windows[2]["metric"], json!("credits"));
    assert_eq!(windows[2]["label"], json!("Balance"));
    assert_eq!(windows[2]["remaining"], json!(13));
    assert_eq!(windows[2]["showMeter"], json!(false));
    for window in windows {
        assert_eq!(window["productId"], json!("mistral"));
    }
    let wire = row.to_string();
    assert!(!wire.contains("private"));
    assert!(!wire.contains("session"));
    assert!(!wire.contains("csrf"));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "no fallback when subscription has Vibe");
    assert_eq!(requests[0].method, "GET");
    assert!(requests[0].body.is_empty());
    let paths: Vec<&str> = requests
        .iter()
        .map(|request| request.path.as_str())
        .collect();
    assert!(paths.contains(&SUBSCRIPTION_PATH));
    assert!(paths.contains(&CREDITS_PATH));
    for request in requests.iter() {
        assert_eq!(request.headers["cookie"], COOKIE);
        assert_eq!(request.headers["x-csrftoken"], "csrf");
        assert_eq!(request.headers["accept-language"], "en-US,en;q=0.9");
        assert!(request.headers["user-agent"].contains("Chrome/"));
        if request.path == SUBSCRIPTION_PATH {
            assert_eq!(request.headers["accept"], "text/html");
        } else {
            assert_eq!(request.headers["accept"], "application/json");
        }
    }
}

#[tokio::test]
async fn mistral_split_flight_and_binary_payloads_match_js_parser() {
    let stream =
        flight_row(json!({"budget":{"api_budget":budget(25.0,20.0),"vibe_budget":Value::Null}}));
    let split = stream.split_at(41);
    let split_page = flight(&[String::from(split.0), String::from(split.1)]);
    let fixture = mistral_fixture(200, split_page, 503);
    let row = fetch_row(
        &registry_for(&fixture, env_cookie("ory_session_x=a")),
        json!({}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 1);
    assert_eq!(row["windows"][0]["usedPercent"], json!(25));

    let fake = format!(
        "中文\n{}",
        flight_row(json!({"budget":{"api_budget":budget(99.0,20.0)}}))
    );
    let binary = format!("1:T{:x},{}", fake.len(), fake)
        + &flight_row(json!({"budget":{"api_budget":budget(12.0,20.0)}}));
    let fixture = mistral_fixture(200, flight(&[binary]), 503);
    let row = fetch_row(
        &registry_for(&fixture, env_cookie("ory_session_x=a")),
        json!({}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"][0]["usedPercent"], json!(12));

    for page in [
        flight(&[String::from("a:{broken}\n")]),
        String::from("<html>sign in</html>"),
    ] {
        let fixture = mistral_fixture(200, page, 503);
        let row = fetch_row(
            &registry_for(&fixture, env_cookie("ory_session_x=a")),
            json!({}),
        )
        .await;
        assert_eq!(row["status"], json!("unavailable"));
    }

    let valid = flight_row(json!({"budget":{"api_budget":budget(12.0,20.0)}}));
    let malformed_container = String::from("[1,{\"x\":}]");
    let malformed_page = format!(
        "<script>self.__next_f.push({})</script>{}",
        malformed_container,
        flight(std::slice::from_ref(&valid))
    );
    let fixture = mistral_fixture(200, malformed_page, 503);
    let row = fetch_row(
        &registry_for(&fixture, env_cookie("ory_session_x=a")),
        json!({}),
    )
    .await;
    assert_eq!(
        row["status"],
        json!("unavailable"),
        "invalid Flight JSON must fail the parse"
    );

    let duplicate = flight(&[valid.clone() + &valid]);
    let fixture = mistral_fixture(200, duplicate, 503);
    let row = fetch_row(
        &registry_for(&fixture, env_cookie("ory_session_x=a")),
        json!({}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 1);
    let conflict =
        flight(&[valid + &flight_row(json!({"budget":{"api_budget":budget(40.0,20.0)}}))]);
    let fixture = mistral_fixture(200, conflict, 503);
    let row = fetch_row(
        &registry_for(&fixture, env_cookie("ory_session_x=a")),
        json!({}),
    )
    .await;
    assert_eq!(row["status"], json!("unavailable"));
}

#[tokio::test]
async fn mistral_partial_success_and_vibe_fallback_cookie_filtering_match_js() {
    for failed_path in [SUBSCRIPTION_PATH, CREDITS_PATH] {
        let fixture = start_fixture(move |request| {
            if request.path == failed_path {
                response(503, "{}")
            } else if request.path == SUBSCRIPTION_PATH {
                response(200, default_page())
            } else if request.path == CREDITS_PATH {
                response(200, credits_body())
            } else {
                response(404, "{}")
            }
        });
        let row = fetch_row(&registry_for(&fixture, env_cookie(COOKIE)), json!({})).await;
        assert_eq!(row["status"], json!("ok"));
        assert_eq!(
            row["windows"].as_array().unwrap().len(),
            if failed_path == SUBSCRIPTION_PATH {
                1
            } else {
                2
            }
        );
    }

    let fixture = start_fixture(move |request| {
        if request.path == SUBSCRIPTION_PATH {
            response(200, subscription_page(budget(25.0, 20.0), Value::Null))
        } else if request.path == CREDITS_PATH {
            response(503, "{}")
        } else if request.path.starts_with(VIBE_PATH_PREFIX) {
            response(
                200,
                json!([{ "result": {"data": {"json": {"usage_percentage": 80}}}}]).to_string(),
            )
        } else {
            response(404, "{}")
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie(COOKIE)), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        row["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|window| window["usedPercent"].as_f64().unwrap())
            .collect::<Vec<_>>(),
        vec![25.0, 80.0]
    );
    let requests = fixture.requests.lock().unwrap();
    let vibe = requests
        .iter()
        .find(|request| request.path.starts_with(VIBE_PATH_PREFIX))
        .expect("missing fallback request");
    assert_eq!(
        vibe.headers["cookie"],
        "ory_session_test=session; csrftoken=csrf"
    );
    assert!(!vibe.headers["cookie"].contains("admin_only"));
}

#[tokio::test]
async fn mistral_budget_credit_and_vibe_validation_edges_match_js() {
    let overage = subscription_page(budget(10.0, 0.0), budget(125.0, 20.0));
    let fixture = mistral_fixture(200, overage, 503);
    let row = fetch_row(
        &registry_for(&fixture, env_cookie("ory_session_x=a")),
        json!({}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 1);
    assert_eq!(row["windows"][0]["usedPercent"], json!(100));
    assert_eq!(row["windows"][0]["used"], json!(25));
    assert_eq!(row["windows"][0]["remaining"], json!(0));

    let invalid_only = subscription_page(budget(10.0, 0.0), Value::Null);
    let fixture = mistral_fixture(200, invalid_only, 503);
    let row = fetch_row(
        &registry_for(&fixture, env_cookie("ory_session_x=a")),
        json!({}),
    )
    .await;
    assert_eq!(row["status"], json!("unavailable"));

    for body in [
        json!({"wallet_amount":"12","currency":"EUR"}).to_string(),
        json!({"wallet_amount":null,"currency":"EUR"}).to_string(),
        json!({"wallet_amount":12,"currency":""}).to_string(),
    ] {
        let fixture_body = body.clone();
        let fixture = start_fixture(move |request| {
            if request.path == SUBSCRIPTION_PATH {
                response(200, subscription_page(budget(25.0, 20.0), Value::Null))
            } else {
                response(200, fixture_body.clone())
            }
        });
        let row = fetch_row(
            &registry_for(&fixture, env_cookie("ory_session_x=a")),
            json!({}),
        )
        .await;
        assert_eq!(row["status"], json!("ok"), "{body}");
        assert!(
            !row["windows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|window| window["metric"] == json!("credits")),
            "{body}"
        );
    }

    let fixture = start_fixture(|request| {
        if request.path == SUBSCRIPTION_PATH {
            response(200, subscription_page(budget(25.0, 20.0), Value::Null))
        } else if request.path == CREDITS_PATH {
            response(200, json!({"wallet_amount":0,"currency":"usd"}).to_string())
        } else {
            response(
                200,
                json!([{ "result": {"data": {"json": {"usage_percentage": 42, "reset_at": "invalid"}}}}]).to_string(),
            )
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie(COOKIE)), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    let vibe = windows
        .iter()
        .find(|window| window["label"] == json!("Included Vibe Code"))
        .unwrap();
    assert_eq!(vibe["usedPercent"], json!(42));
    assert_eq!(vibe["resetsAt"], Value::Null);
    let balance = windows
        .iter()
        .find(|window| window["metric"] == json!("credits"))
        .unwrap();
    assert_eq!(balance["remaining"], json!(0));
    assert_eq!(balance["currency"], json!("USD"));
}

#[tokio::test]
async fn mistral_statuses_challenge_redirect_retry_after_and_failure_precedence_match_js() {
    for (status, challenge, expected) in [
        (401, None, "unauthorized"),
        (403, None, "unauthorized"),
        (302, None, "unauthorized"),
        (429, None, "sourceRateLimited"),
        (500, None, "unavailable"),
        (403, Some("challenge"), "unavailable"),
    ] {
        let fixture = start_fixture(move |_request| {
            let mut answer = response(status, "{}");
            if status == 429 {
                answer.retry_after = Some(String::from("0.3"));
            }
            answer.cf_mitigated = challenge.map(String::from);
            answer
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = registry_for(&fixture, env_cookie("ory_session_x=a"))("mistral").unwrap()(
            dispatch_request(json!({})),
            probe_context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!(expected), "status {status}");
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[300.0, 300.0]);
        }
    }

    let fixture = start_fixture(|request| {
        if request.path == SUBSCRIPTION_PATH {
            response(500, "{}")
        } else {
            response(401, "{}")
        }
    });
    let row = fetch_row(
        &registry_for(&fixture, env_cookie("ory_session_x=a")),
        json!({}),
    )
    .await;
    assert_eq!(row["status"], json!("unauthorized"));
}

#[tokio::test]
async fn mistral_invalid_missing_or_shadowed_credentials_do_not_touch_network() {
    let fixture = mistral_fixture(200, default_page(), 200);
    for (env, config) in [
        (HashMap::new(), json!({})),
        (
            env_cookie("ory_session_env=valid"),
            json!({"mistralCookie":"key"}),
        ),
        (
            env_cookie("ory_session_env=valid"),
            json!({"mistralCookie":"csrftoken=c"}),
        ),
        (
            env_cookie("ory_session_env=valid"),
            json!({"mistralCookie":"ory_session_x="}),
        ),
        (
            env_cookie("ory_session_env=valid"),
            json!({"mistralCookie":"ory_session_=bare"}),
        ),
        (
            env_cookie("ory_session_env=valid"),
            json!({"mistralCookie":"ory_session_x=a\r\nInjected: yes"}),
        ),
        (
            env_cookie("ory_session_env=valid"),
            json!({"mistralCookie":"ory_session_x=a; malformed"}),
        ),
        (
            env_cookie("ory_session_env=valid"),
            json!({"mistralCookie":{"nested":true}}),
        ),
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(&registry_for(&fixture, env), config).await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }
}

#[tokio::test]
async fn mistral_credential_precedence_truthiness_prefix_and_unicode_trim_match_js() {
    let fixture = mistral_fixture(200, default_page(), 200);
    let both = HashMap::from([
        (
            String::from("TOKEN_MONITOR_MISTRAL_COOKIE"),
            String::from("ory_session_monitor=env"),
        ),
        (
            String::from("MISTRAL_COOKIE"),
            String::from("ory_session_alias=env"),
        ),
    ]);
    let row = fetch_row(
        &registry_for(&fixture, both.clone()),
        json!({"mistralCookie":"\u{feff}Cookie: ory_session_explicit=one=two; csrftoken=c\u{feff}"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.headers["cookie"].contains("ory_session_explicit=one=two"))
    );

    let before = fixture.requests.lock().unwrap().len();
    for config in [
        json!({"mistralCookie":null}),
        json!({"mistralCookie":""}),
        json!({"mistralCookie":false}),
        json!({"mistralCookie":0}),
    ] {
        let row = fetch_row(&registry_for(&fixture, both.clone()), config).await;
        assert_eq!(row["status"], json!("ok"));
    }
    let uses_monitor_env = fixture.requests.lock().unwrap()[before..]
        .iter()
        .all(|request| request.headers["cookie"].starts_with("ory_session_monitor=env"));
    assert!(uses_monitor_env);

    let alias_only = HashMap::from([(
        String::from("MISTRAL_COOKIE"),
        String::from("ory_session_alias=env"),
    )]);
    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(&registry_for(&fixture, alias_only), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert!(
        fixture.requests.lock().unwrap()[before..]
            .iter()
            .all(|request| request.headers["cookie"].starts_with("ory_session_alias=env"))
    );
}

#[tokio::test]
async fn mistral_timeout_partial_success_cancellation_and_deadline_interrupt_network() {
    let hanging = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", hanging.local_addr().unwrap());
    thread::spawn(move || {
        while let Ok((mut stream, _)) = hanging.accept() {
            thread::spawn(move || {
                let request = read_request(&mut stream);
                if request.path == SUBSCRIPTION_PATH {
                    let body = default_page();
                    let wire = format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(wire.as_bytes());
                } else {
                    thread::sleep(Duration::from_secs(2));
                }
            });
        }
    });
    let fixture = Fixture {
        base,
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let registry = registry_with_timeouts(&fixture, env_cookie("ory_session_x=a"), 1_500, 80);
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 2);

    for use_cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = Fixture {
            base: format!("http://{}", listener.local_addr().unwrap()),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                thread::spawn(move || {
                    let _request = read_request(&mut stream);
                    thread::sleep(Duration::from_secs(2));
                });
            }
        });
        let registry = registry_with_timeouts(
            &slow,
            env_cookie("ory_session_x=a"),
            if use_cancel { 3_000 } else { 120 },
            if use_cancel { 3_000 } else { 80 },
        );
        let cancel = CancellationToken::default();
        let started = Instant::now();
        let task = tokio::spawn(registry("mistral").unwrap()(
            dispatch_request(json!({})),
            probe_context(cancel.clone(), Arc::new(Mutex::new(Vec::new()))),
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
async fn mistral_direct_transport_ignores_proxy_env_and_rejects_redirects() {
    let fixture = start_fixture(|request| {
        if request.path == "/final" {
            response(200, default_page())
        } else {
            response(302, "")
        }
    });
    let mut env = env_cookie("ory_session_x=a");
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        env.insert(String::from(name), String::from("http://127.0.0.1:9"));
    }
    let row = fetch_row(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(row["status"], json!("unauthorized"));
    assert!(
        !fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path == "/final")
    );
}

#[tokio::test]
async fn mistral_retry_after_enters_runtime_backoff() {
    let fixture = start_fixture(|_request| {
        let mut answer = response(429, "{}");
        answer.retry_after = Some(String::from("0.3"));
        answer
    });
    let registry = registry_for(&fixture, env_cookie("ory_session_x=a"));
    let config = config_from_agent(true, "mistral", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture.requests.lock().unwrap().len() >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Retry-After did not produce a retry");
    assert!(
        !handle
            .current_snapshot()
            .to_string()
            .contains("ory_session_x")
    );
    handle.stop();
}

#[tokio::test]
async fn mistral_dispatch_registry_regression_and_unported_ids_stay_not_configured() {
    let fixture = mistral_fixture(200, default_page(), 200);
    let registry = registry_for(&fixture, env_cookie("ory_session_x=a"));
    assert!(registry("mistral").is_some());
    assert!(registry("copilot").is_none());

    let mut env = HashMap::new();
    env.insert(
        String::from("TOKEN_MONITOR_MISTRAL_COOKIE"),
        String::from("ory_session_x=a"),
    );
    let production = registry_from_env(env);
    assert!(production("mistral").is_some());
    for provider in [
        "openrouter",
        "opendesign",
        "zaiteam",
        "zed",
        "notion",
        "trae",
        "commandcode",
        "stepfun",
        "mistral",
    ] {
        assert!(production(provider).is_some(), "{provider}");
    }
    assert!(production("qoder").is_some());
    assert!(production("copilot").is_some());
    assert!(production("muse").is_some());
    assert!(production("factory").is_some());
    for provider in ["typesafe", "thirdparty"] {
        assert!(production(provider).is_none(), "{provider}");
    }

    let empty = HashMap::new();
    assert!(
        openrouter_registry(empty.clone(), String::new(), String::new())("openrouter").is_some()
    );
    assert!(opendesign_registry(empty.clone(), String::new())("opendesign").is_some());
    assert!(zaiteam_registry(empty.clone(), String::new())("zaiteam").is_some());
    assert!(zed_registry(empty.clone(), String::new(), String::new())("zed").is_some());
    assert!(notion_registry(empty.clone(), String::new(), String::new())("notion").is_some());
    assert!(trae_registry(empty.clone(), String::new())("trae").is_some());
    assert!(
        commandcode_registry(empty.clone(), String::new(), String::new())("commandcode").is_some()
    );
    assert!(
        stepfun_registry(empty, String::new(), String::new(), String::new())("stepfun").is_some()
    );
}
