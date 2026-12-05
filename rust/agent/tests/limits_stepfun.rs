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
use token_monitor_agent::limitsproviders::{stepfun_registry, stepfun_registry_with_timeouts};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const RATE_PATH: &str = "/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit";
const PLAN_PATH: &str = "/api/step.openapi.devcenter.Dashboard/GetStepPlanStatus";
const REFRESH_PATH: &str = "/passport/proto.api.passport.v1.PassportService/RefreshToken";
const TOKEN: &str = "header.eyJkZXZpY2VfaWQiOiJmaXh0dXJlLWRldmljZSJ9.sig...refresh-secret";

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
                let redirect = if answer.status == 302 {
                    "location: /final\r\n"
                } else {
                    ""
                };
                let wire = format!(
                    "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}{}{}connection: close\r\n\r\n{}",
                    answer.status,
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

fn success_rate_body() -> String {
    json!({
        "status": 1,
        "five_hour_usage_left_rate": 0.25,
        "five_hour_usage_reset_time": 1_780_000_000,
        "weekly_usage_left_rate": "0.5",
        "weekly_usage_reset_time": "1781000000"
    })
    .to_string()
}

fn plan_body() -> String {
    json!({"status":1,"subscription":{"name":"Pro Plan"}}).to_string()
}

fn stepfun_fixture(rate_status: u16, rate_body: String, plan_status: u16) -> Fixture {
    start_fixture(move |request| {
        if request.path == RATE_PATH {
            response(rate_status, rate_body.clone())
        } else if request.path == PLAN_PATH {
            if plan_status == 200 {
                response(plan_status, plan_body())
            } else {
                response(plan_status, "{}")
            }
        } else {
            response(401, "{}")
        }
    })
}

fn env_token(value: &str) -> HashMap<String, String> {
    HashMap::from([(String::from("STEPFUN_TOKEN"), String::from(value))])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    stepfun_registry(
        env,
        format!("{}{}", fixture.base, RATE_PATH),
        format!("{}{}", fixture.base, PLAN_PATH),
        format!("{}{}", fixture.base, REFRESH_PATH),
    )
}

fn registry_with_timeouts(
    fixture: &Fixture,
    env: HashMap<String, String>,
    fetch_timeout_ms: u64,
    plan_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    stepfun_registry_with_timeouts(
        env,
        format!("{}{}", fixture.base, RATE_PATH),
        format!("{}{}", fixture.base, PLAN_PATH),
        format!("{}{}", fixture.base, REFRESH_PATH),
        fetch_timeout_ms,
        plan_timeout_ms,
    )
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("stepfun"),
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
    let outcome = registry("stepfun").unwrap()(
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
    let digest = Sha256::digest(format!("stepfun\0{seed}\0").as_bytes());
    format!("sha256:{}", hex_bytes(&digest))
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test]
async fn stepfun_success_matches_js_windows_identity_headers_body_and_no_secret_leak() {
    let fixture = stepfun_fixture(200, success_rate_body(), 200);
    let row = fetch_row(&registry_for(&fixture, env_token(TOKEN)), json!({})).await;
    assert_eq!(row["provider"], json!("stepfun"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!("Pro Plan"));
    assert_eq!(
        row["accountKey"],
        json!(expected_account_key("refresh-secret"))
    );
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["kind"], json!("session"));
    assert_eq!(windows[0]["label"], json!("5-hour"));
    assert_eq!(windows[0]["usedPercent"], json!(75));
    assert_eq!(windows[0]["remainingPercent"], json!(25));
    assert_eq!(windows[0]["resetsAt"], json!("2026-05-28T20:26:40.000Z"));
    assert_eq!(windows[0]["windowMinutes"], json!(300));
    assert_eq!(windows[1]["kind"], json!("weekly"));
    assert_eq!(windows[1]["usedPercent"], json!(50));
    assert_eq!(windows[1]["resetsAt"], json!("2026-06-09T10:13:20.000Z"));
    for window in windows {
        assert_eq!(window["productId"], json!("stepfun"));
    }
    let wire = row.to_string();
    assert!(!wire.contains("refresh-secret"));
    assert!(!wire.contains("Oasis-Token"));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, RATE_PATH);
    assert_eq!(requests[1].path, PLAN_PATH);
    for request in requests.iter() {
        assert_eq!(request.method, "POST");
        assert_eq!(request.body, "{}");
        assert_eq!(request.headers["content-type"], "application/json");
        assert_eq!(request.headers["accept"], "application/json");
        assert_eq!(request.headers["oasis-appid"], "10300");
        assert_eq!(request.headers["oasis-platform"], "web");
        assert_eq!(request.headers["oasis-webid"], "fixture-device");
        assert_eq!(
            request.headers["cookie"],
            format!("Oasis-Token={TOKEN}; Oasis-Webid=fixture-device")
        );
        assert!(request.headers["user-agent"].contains("Chrome/"));
    }
}

#[tokio::test]
async fn stepfun_credit_modes_match_js_bucket_fraction_and_reset_rules() {
    for body in [
        json!({
            "status":1,
            "plan_family":2,
            "plan_credit_rate_limit":{
                "subscription_credit_left_rate":0.4,
                "subscription_credit_reset_time":1790000000
            }
        }),
        json!({
            "status":1,
            "plan_credit_rate_limit":{
                "credit_buckets":[
                    {"credit_total":"100","credit_residual":"25"},
                    {"credit_total":100,"credit_residual":50}
                ],
                "subscription_credit_reset_time":1790000000
            }
        }),
    ] {
        let fixture = stepfun_fixture(200, body.to_string(), 500);
        let row = fetch_row(&registry_for(&fixture, env_token(TOKEN)), json!({})).await;
        assert_eq!(row["status"], json!("ok"));
        assert_eq!(row["accountLabel"], json!(""));
        let windows = row["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["kind"], json!("billing"));
        assert_eq!(windows[0]["label"], json!("Credit"));
        let expected = if body.to_string().contains("credit_buckets") {
            62.5
        } else {
            60.0
        };
        assert_eq!(windows[0]["usedPercent"].as_f64(), Some(expected));
        assert_eq!(windows[0]["resetsAt"], json!("2026-09-21T14:13:20.000Z"));
        assert_eq!(windows[0]["windowMinutes"], json!(43200));
    }
}

#[tokio::test]
async fn stepfun_http_statuses_map_like_js_and_retry_after_is_reported() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(move |request| {
            let mut answer = response(status, "{}");
            if status == 429 {
                answer.retry_after = Some(String::from("0.3"));
            }
            if request.path == RATE_PATH || request.path == REFRESH_PATH {
                answer
            } else {
                response(500, "{}")
            }
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = registry_for(&fixture, env_token(TOKEN))("stepfun").unwrap()(
            dispatch_request(json!({})),
            probe_context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!(expected), "status {status}");
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[300.0]);
            assert_eq!(fixture.requests.lock().unwrap().len(), 1);
        } else if status == 401 || status == 403 {
            assert_eq!(fixture.requests.lock().unwrap().len(), 2);
        } else {
            assert_eq!(fixture.requests.lock().unwrap().len(), 1);
        }
    }
}

#[tokio::test]
async fn stepfun_body_auth_failure_refreshes_once_and_uses_renewed_token() {
    let attempts = Arc::new(Mutex::new(0usize));
    let attempts_route = attempts.clone();
    let fixture = start_fixture(move |request| {
        if request.path == RATE_PATH {
            let mut count = attempts_route.lock().unwrap();
            *count += 1;
            if *count == 1 {
                response(200, r#"{"status":0,"message":"TOKEN_EXPIRED"}"#)
            } else {
                response(200, success_rate_body())
            }
        } else if request.path == REFRESH_PATH {
            response(
                200,
                r#"{"accessToken":{"raw":"new-access"},"refreshToken":{"raw":"new-refresh"}}"#,
            )
        } else {
            response(200, plan_body())
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_token(TOKEN)), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        row["accountKey"],
        json!(expected_account_key("new-refresh"))
    );
    let requests = fixture.requests.lock().unwrap();
    let paths: Vec<&str> = requests
        .iter()
        .map(|request| request.path.as_str())
        .collect();
    assert_eq!(paths, vec![RATE_PATH, REFRESH_PATH, RATE_PATH, PLAN_PATH]);
    assert!(requests[2].headers["cookie"].starts_with("Oasis-Token=new-access...new-refresh"));
    assert!(requests[3].headers["cookie"].starts_with("Oasis-Token=new-access...new-refresh"));
    assert!(!row.to_string().contains("new-access"));
    assert!(!row.to_string().contains("new-refresh"));
}

#[tokio::test]
async fn stepfun_refresh_rejection_keeps_original_auth_and_transient_refresh_wins() {
    for (refresh_status, expected) in [(401, "unauthorized"), (429, "sourceRateLimited")] {
        let fixture = start_fixture(move |request| {
            if request.path == RATE_PATH {
                response(401, "{}")
            } else if request.path == REFRESH_PATH {
                response(refresh_status, "{}")
            } else {
                response(500, "{}")
            }
        });
        let row = fetch_row(&registry_for(&fixture, env_token(TOKEN)), json!({})).await;
        assert_eq!(row["status"], json!(expected));
        let requests = fixture.requests.lock().unwrap();
        let paths: Vec<&str> = requests
            .iter()
            .map(|request| request.path.as_str())
            .collect();
        assert_eq!(paths, vec![RATE_PATH, REFRESH_PATH]);
    }
}

#[tokio::test]
async fn stepfun_invalid_or_missing_credentials_do_not_touch_network() {
    let fixture = stepfun_fixture(200, success_rate_body(), 200);
    for (env, config) in [
        (HashMap::new(), json!({})),
        (env_token(TOKEN), json!({"stepfunToken":"   "})),
        (env_token(TOKEN), json!({"stepfunToken":"bare;bad"})),
        (env_token(TOKEN), json!({"stepfunToken":"bad\ntoken"})),
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(&registry_for(&fixture, env), config).await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }
}

#[tokio::test]
async fn stepfun_credential_precedence_truthiness_shadowing_and_unicode_trim_match_js() {
    let fixture = stepfun_fixture(200, success_rate_body(), 200);
    let both = HashMap::from([
        (
            String::from("TOKEN_MONITOR_STEPFUN_TOKEN"),
            String::from("monitor-secret"),
        ),
        (
            String::from("STEPFUN_TOKEN"),
            String::from("generic-secret"),
        ),
    ]);
    let row = fetch_row(
        &registry_for(&fixture, both),
        json!({"stepfunToken":"\u{feff} explicit-secret \u{feff}"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request.headers["cookie"].starts_with("Oasis-Token=explicit-secret;"))
    );

    let before = fixture.requests.lock().unwrap().len();
    let env = env_token("env-secret");
    for config in [
        json!({"stepfunToken":null}),
        json!({"stepfunToken":""}),
        json!({"stepfunToken":false}),
        json!({"stepfunToken":0}),
    ] {
        let row = fetch_row(&registry_for(&fixture, env.clone()), config).await;
        assert_eq!(row["status"], json!("ok"));
    }
    let requests = fixture.requests.lock().unwrap().clone();
    let new_requests = &requests[before..];
    assert_eq!(new_requests.len(), 8);
    assert!(
        new_requests
            .iter()
            .all(|request| request.headers["cookie"].starts_with("Oasis-Token=env-secret;"))
    );
}

#[tokio::test]
async fn stepfun_cookie_extraction_and_prefix_strip_match_js() {
    let fixture = stepfun_fixture(200, success_rate_body(), 200);
    for input in [
        "other=1; Oasis-Token=access-secret...refresh-secret; x=2",
        "Oasis-Token: access-secret...refresh-secret",
        "oasis-token : access-secret...refresh-secret",
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(
            &registry_for(&fixture, env_token("wrong-secret")),
            json!({"stepfunToken":input}),
        )
        .await;
        assert_eq!(row["status"], json!("ok"), "{input}");
        assert_eq!(
            row["accountKey"],
            json!(expected_account_key("refresh-secret"))
        );
        let requests = fixture.requests.lock().unwrap();
        assert!(
            requests[before..]
                .iter()
                .any(|request| request.headers["cookie"]
                    .starts_with("Oasis-Token=access-secret...refresh-secret;")),
            "{input}"
        );
    }
}

#[tokio::test]
async fn stepfun_header_values_follow_js_bytestring_rules() {
    let fixture = stepfun_fixture(200, success_rate_body(), 200);
    let row = fetch_row(&registry_for(&fixture, env_token("é-secret")), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request.headers["cookie"].starts_with("Oasis-Token=�-secret;")),
        "latin-1 byte should not be UTF-8 re-encoded: {:?}",
        requests
            .iter()
            .map(|request| &request.headers["cookie"])
            .collect::<Vec<_>>()
    );

    let before = requests.len();
    drop(requests);
    let row = fetch_row(&registry_for(&fixture, env_token("Ā-secret")), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before);
}

#[tokio::test]
async fn stepfun_plan_failure_is_soft_but_cancellation_and_deadline_interrupt_probe() {
    let fixture = stepfun_fixture(200, success_rate_body(), 500);
    let row = fetch_row(&registry_for(&fixture, env_token(TOKEN)), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!(""));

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
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                    );
                });
            }
        });
        let registry = registry_with_timeouts(
            &slow,
            env_token(TOKEN),
            if use_cancel { 3_000 } else { 80 },
            1_500,
        );
        let cancel = CancellationToken::default();
        let started = Instant::now();
        let task = tokio::spawn(registry("stepfun").unwrap()(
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
async fn stepfun_direct_transport_ignores_proxy_env_and_rejects_redirects() {
    let fixture = start_fixture(|request| {
        if request.path == "/final" {
            response(200, success_rate_body())
        } else {
            response(302, "")
        }
    });
    let mut env = env_token(TOKEN);
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        env.insert(String::from(name), String::from("http://127.0.0.1:9"));
    }
    let row = fetch_row(&registry_for(&fixture, env), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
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
async fn stepfun_retry_after_enters_runtime_backoff() {
    let fixture = start_fixture(|request| {
        if request.path == RATE_PATH {
            let mut answer = response(429, "{}");
            answer.retry_after = Some(String::from("0.3"));
            answer
        } else {
            response(500, "{}")
        }
    });
    let registry = registry_for(&fixture, env_token(TOKEN));
    let config = config_from_agent(true, "stepfun", "fixed", 300_000.0).unwrap();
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
                .filter(|request| request.path == RATE_PATH)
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
    let wire = handle.current_snapshot().to_string();
    assert!(!wire.contains("refresh-secret"));
    handle.stop();
}
