use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    devin_registry, devin_registry_with_timeout, registry_from_env,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const TOKEN: &str = "devin-secret";

#[derive(Clone)]
struct RecordedRequest {
    path: String,
    headers: HashMap<String, String>,
}
struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}
struct Answer {
    status: u16,
    body: String,
    retry_after: Option<&'static str>,
    delay_ms: u64,
    location: Option<String>,
}
fn answer(status: u16, body: impl std::fmt::Display) -> Answer {
    Answer {
        status,
        body: body.to_string(),
        retry_after: None,
        delay_ms: 0,
        location: None,
    }
}
fn read_request(stream: &mut std::net::TcpStream) -> RecordedRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 4096];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buffer).unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    let end = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..end]);
    let mut lines = head.split("\r\n");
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
fn start_fixture(route: impl Fn(&str) -> Answer + Send + Sync + 'static) -> Fixture {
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
                let answer = route(&request.path);
                if answer.delay_ms > 0 {
                    thread::sleep(Duration::from_millis(answer.delay_ms));
                }
                let retry = answer
                    .retry_after
                    .map(|v| format!("retry-after: {v}\r\n"))
                    .unwrap_or_default();
                let location = answer
                    .location
                    .map(|v| format!("location: {v}\r\n"))
                    .unwrap_or_default();
                let wire = format!(
                    "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}{}connection: close\r\n\r\n{}",
                    answer.status,
                    answer.body.len(),
                    retry,
                    location,
                    answer.body
                );
                let _ = stream.write_all(wire.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}
fn quota_path() -> &'static str {
    "/api/org_example/billing/quota/usage"
}
fn quota_body() -> String {
    json!({
        "plan_name":"pro",
        "daily_percentage":0.12,
        "weekly_percentage":42,
        "daily_reset_at":"2026-09-24T08:00:00+08:00",
        "weekly_reset_at":1790467200,
        "overage_balance":10
    })
    .to_string()
}
fn ok_fixture() -> Fixture {
    start_fixture(|path| match path {
        p if p == quota_path() => answer(200, quota_body()),
        "/api/users/current-membership" => answer(
            200,
            json!({"org":{"org_id":"org_example"},"user":{"email":"member@example.com"}}),
        ),
        _ => answer(404, "{}"),
    })
}
fn env_token() -> HashMap<String, String> {
    HashMap::from([
        (
            "TOKEN_MONITOR_DEVIN_BEARER_TOKEN".into(),
            format!("Bearer {TOKEN}"),
        ),
        ("DEVIN_ORG".into(), "org_example".into()),
    ])
}
fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    devin_registry(env, fixture.base.clone())
}
fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "devin".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5_000.0,
    }
}
fn probe_context(cancel: CancellationToken, reports: Arc<Mutex<Vec<f64>>>) -> ProbeContext {
    ProbeContext {
        report_retry_after: Arc::new(move |v| reports.lock().unwrap().push(v)),
        cancel,
    }
}
async fn fetch_rows_with(
    registry: &LimitsFetcherRegistry,
    config: Value,
    reports: Arc<Mutex<Vec<f64>>>,
) -> Vec<Value> {
    let outcome = registry("devin").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows
}
async fn fetch_rows(registry: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    fetch_rows_with(registry, config, Arc::new(Mutex::new(Vec::new()))).await
}
async fn fetch_row(registry: &LimitsFetcherRegistry, config: Value) -> Value {
    fetch_rows(registry, config)
        .await
        .into_iter()
        .next()
        .unwrap()
}

#[tokio::test]
async fn devin_success_matches_js_normalize_headers_identity_and_secret_hygiene() {
    let fixture = ok_fixture();
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["provider"], json!("devin"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["accountLabel"], json!("Pro"));
    assert_eq!(row["planLabel"], json!("Pro"));
    assert_eq!(row["accountName"], json!("org_example"));
    assert_eq!(row["accountEmail"], json!("member@example.com"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0]["kind"], json!("daily"));
    assert_eq!(windows[0]["usedPercent"], json!(12));
    assert_eq!(windows[0]["resetsAt"], json!("2026-09-24T00:00:00.000Z"));
    assert_eq!(windows[0]["windowMinutes"], json!(1440));
    assert_eq!(windows[1]["kind"], json!("weekly"));
    assert_eq!(windows[1]["usedPercent"], json!(42));
    assert_eq!(windows[1]["resetsAt"], json!("2026-09-27T00:00:00.000Z"));
    assert_eq!(windows[2]["metric"], json!("credits"));
    assert_eq!(windows[2]["remaining"], json!(10));
    assert_eq!(windows[2]["productId"], json!("devin"));
    assert_eq!(row["balance"]["amount"], json!(10));
    assert_eq!(row["balance"]["currency"], json!("USD"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let quota = requests.iter().find(|r| r.path == quota_path()).unwrap();
    assert_eq!(
        quota.headers.get("authorization").map(String::as_str),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(
        quota.headers.get("x-cog-org-id").map(String::as_str),
        Some("org_example")
    );
    assert_eq!(
        quota.headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        quota.headers.get("accept-language").map(String::as_str),
        Some("en-US,en;q=0.9")
    );
    assert!(
        quota
            .headers
            .get("user-agent")
            .is_some_and(|v| v.contains("Chrome/"))
    );
    assert!(!row.to_string().contains(TOKEN));
}

#[tokio::test]
async fn devin_quota_fallback_subscription_lookup_and_slug_normalization_match_js() {
    let fixture = start_fixture(|path| {
        if path == quota_path() {
            return answer(404, "{}");
        }
        if path == "/api/organizations/org_example/billing/quota/usage" {
            return answer(
                200,
                json!({"daily_percentage":0,"weekly_percentage":25,"overage_balance":10}),
            );
        }
        if path == "/api/billing/subscription" {
            return answer(200, json!({"slug":"teams-v2","status":"active"}));
        }
        answer(404, "{}")
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["planLabel"], json!("Teams"));
    assert_eq!(row["accountLabel"], json!("Teams"));
    let paths: Vec<_> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.path.clone())
        .collect();
    assert_eq!(paths[0], quota_path());
    assert_eq!(
        paths[1],
        "/api/organizations/org_example/billing/quota/usage"
    );
    assert!(paths.contains(&"/api/billing/subscription".to_string()));
}

#[tokio::test]
async fn devin_http_mapping_retry_after_and_auth1_notconfigured_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(move |_| {
            let mut out = answer(status, "{}");
            if status == 429 {
                out.retry_after = Some("2");
            }
            out
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let row = fetch_rows_with(
            &registry_for(&fixture, env_token()),
            json!({}),
            reports.clone(),
        )
        .await
        .into_iter()
        .next()
        .unwrap();
        assert_eq!(row["status"], json!(expected));
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[2000.0, 2000.0]);
        }
    }
    let fixture = start_fixture(|_| {
        answer(
            401,
            json!({"detail":"No organizations found for auth1 user"}),
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("notConfigured"));
}

#[tokio::test]
async fn devin_nested_fallback_hidden_windows_cents_balance_and_balance_zero_match_js() {
    let fixture = start_fixture(|path| {
        if path == quota_path() {
            answer(
                200,
                json!({
                    "hide_daily_quota":true,
                    "quota_usage":{"weekly_quota":{"remaining_percent":0.25,"next_reset_at":1790467200000_i64}},
                    "overage_balance_cents":7087
                }),
            )
        } else {
            answer(404, "{}")
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["kind"], json!("weekly"));
    assert_eq!(windows[0]["usedPercent"], json!(75));
    assert_eq!(windows[1]["remaining"], json!(70.87));

    let fixture = start_fixture(|path| {
        if path == quota_path() {
            answer(
                200,
                json!({"has_quota_allocation":false,"daily_percentage":0,"weekly_percentage":0,"overage_balance":0}),
            )
        } else {
            answer(404, "{}")
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["kind"], json!("billing"));
    assert_eq!(windows[0]["remaining"], json!(0));
}

#[tokio::test]
async fn devin_credential_chain_cleaning_url_organization_and_no_network_cases_match_js() {
    let fixture = ok_fixture();
    let env = HashMap::from([("DEVIN_ORG".into(), "example-org".into())]);
    let row = fetch_row(&registry_for(&fixture, env), json!({"devinBearerToken":"  ", "devinOrganization":"https://app.devin.ai/org/example-org/settings/usage"})).await;
    assert_eq!(row["status"], json!("notConfigured"));
    assert!(fixture.requests.lock().unwrap().is_empty());

    let fixture = start_fixture(|path| {
        if path == "/api/org_example/billing/quota/usage" {
            answer(200, quota_body())
        } else {
            answer(404, "{}")
        }
    });
    let env = HashMap::from([
        (
            "DEVIN_AUTHORIZATION".into(),
            format!("authorization: bearer {TOKEN}"),
        ),
        ("DEVIN_ORGANIZATION".into(), "org_example".into()),
    ]);
    let row = fetch_row(&devin_registry(env, fixture.base.clone()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0]
            .headers
            .get("authorization")
            .unwrap(),
        &format!("Bearer {TOKEN}")
    );
}

#[tokio::test]
async fn devin_membership_cache_uses_token_org_key_and_negative_retry_inside_closure() {
    let membership_calls = Arc::new(Mutex::new(0usize));
    let count = membership_calls.clone();
    let fixture = start_fixture(move |path| {
        if path == "/api/users/current-membership" {
            *count.lock().unwrap() += 1;
            answer(
                200,
                json!({"org":{"org_id":"org_example"},"user":{"email":"member@example.com"}}),
            )
        } else if path == quota_path() {
            answer(200, quota_body())
        } else {
            answer(404, "{}")
        }
    });
    let registry = registry_for(&fixture, env_token());
    let first = fetch_row(&registry, json!({})).await;
    let second = fetch_row(&registry, json!({})).await;
    assert_eq!(first["accountEmail"], json!("member@example.com"));
    assert_eq!(second["accountEmail"], json!("member@example.com"));
    assert_eq!(*membership_calls.lock().unwrap(), 1);

    let token_registry = registry.clone();
    let mut env = env_token();
    env.insert(
        "TOKEN_MONITOR_DEVIN_BEARER_TOKEN".into(),
        "Bearer second-secret".into(),
    );
    let registry = devin_registry(env, fixture.base.clone());
    let _ = token_registry;
    let _ = fetch_row(&registry, json!({})).await;
    assert_eq!(*membership_calls.lock().unwrap(), 2);
}

#[tokio::test]
async fn devin_redirect_deadline_cancellation_and_transport_shape_match_headless_js() {
    let fixture = start_fixture(|path| {
        if path == quota_path() {
            let mut out = answer(302, "");
            out.location = Some("/redirected".into());
            out
        } else if path == "/redirected" {
            answer(200, quota_body())
        } else {
            answer(404, "{}")
        }
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| !r.headers.contains_key("referer"))
    );

    let fixture = start_fixture(|path| {
        let mut out = answer(
            200,
            if path == quota_path() {
                quota_body()
            } else {
                "{}".into()
            },
        );
        out.delay_ms = 200;
        out
    });
    let registry = devin_registry_with_timeout(env_token(), fixture.base.clone(), 30);
    let started = Instant::now();
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(started.elapsed() < Duration::from_millis(500));

    let fixture = ok_fixture();
    let registry = registry_for(&fixture, env_token());
    let cancel = CancellationToken::default();
    cancel.cancel();
    let outcome = registry("devin").unwrap()(
        dispatch_request(json!({})),
        probe_context(cancel, Arc::new(Mutex::new(Vec::new()))),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn production_registry_dispatches_devin_but_leaves_other_unported_missing() {
    let registry = registry_from_env(HashMap::new());
    assert!(registry("devin").is_some());
    assert!(registry("kiro").is_some());
    assert!(registry("openrouter").is_some());
    assert!(registry("copilot").is_some());
    assert!(registry("deepseek").is_some());
    assert!(registry("ollama").is_some());
    assert!(registry("muse").is_some());
    assert!(registry("factory").is_some());
    assert!(registry("volcengine").is_some());
    assert!(registry("typesafe").is_none());
}
