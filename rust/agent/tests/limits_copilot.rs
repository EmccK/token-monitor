use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{
    LimitsFetcherRegistry, ProbeContext, config_from_agent, spawn_limits_runtime,
};
use token_monitor_agent::limitsproviders::{
    copilot_registry, copilot_registry_with_timeout, registry_from_env,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const TOKEN: &str = "gho-secret";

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
    retry_after: Option<String>,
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
fn usage_body() -> String {
    json!({
        "copilot_plan":"pro",
        "quota_reset_date":"2026-07-01",
        "quota_snapshots":{
            "premium_interactions":{"entitlement":500,"remaining":450,"percent_remaining":90,"quota_id":"premium_interactions"},
            "chat":{"entitlement":300,"remaining":150,"percent_remaining":50,"quota_id":"chat"}
        }
    }).to_string()
}
fn identity_body() -> String {
    json!({"login":"octocat","id":42}).to_string()
}
fn ok_fixture() -> Fixture {
    start_fixture(|path| match path {
        "/copilot_internal/user" => answer(200, usage_body()),
        "/user" => answer(200, identity_body()),
        _ => answer(404, "{}"),
    })
}
fn env_token() -> HashMap<String, String> {
    HashMap::from([(String::from("COPILOT_API_TOKEN"), String::from(TOKEN))])
}
fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    copilot_registry(env, fixture.base.clone())
}
fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("copilot"),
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
async fn fetch_rows_with(
    registry: &LimitsFetcherRegistry,
    config: Value,
    reports: Arc<Mutex<Vec<f64>>>,
) -> Vec<Value> {
    let outcome = registry("copilot").unwrap()(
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
async fn copilot_success_matches_js_normalize_parallel_requests_headers_and_secret_hygiene() {
    let fixture = ok_fixture();
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["provider"], json!("copilot"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountName"], json!("octocat"));
    assert_eq!(row["accountLabel"], json!("Pro"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["kind"], json!("billing"));
    assert_eq!(windows[0]["label"], json!("Premium"));
    assert_eq!(windows[0]["usedPercent"], json!(10));
    assert_eq!(windows[0]["remainingPercent"], json!(90));
    assert_eq!(windows[0]["resetsAt"], json!("2026-07-01T00:00:00.000Z"));
    assert_eq!(windows[0]["productId"], json!("copilot"));
    assert_eq!(windows[1]["label"], json!("Chat"));
    assert_eq!(windows[1]["usedPercent"], json!(50));
    {
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().any(|r| r.path == "/copilot_internal/user"));
        assert!(requests.iter().any(|r| r.path == "/user"));
        let usage = requests
            .iter()
            .find(|r| r.path == "/copilot_internal/user")
            .unwrap();
        assert_eq!(
            usage.headers.get("authorization").map(String::as_str),
            Some(format!("token {TOKEN}").as_str())
        );
        assert_eq!(
            usage.headers.get("accept").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            usage.headers.get("editor-version").map(String::as_str),
            Some("vscode/1.96.2")
        );
        assert_eq!(
            usage
                .headers
                .get("editor-plugin-version")
                .map(String::as_str),
            Some("copilot-chat/0.26.7")
        );
        assert_eq!(
            usage.headers.get("user-agent").map(String::as_str),
            Some("GitHubCopilotChat/0.26.7")
        );
        assert_eq!(
            usage
                .headers
                .get("x-github-api-version")
                .map(String::as_str),
            Some("2025-04-01")
        );
        let identity = requests.iter().find(|r| r.path == "/user").unwrap();
        assert_eq!(
            identity.headers.get("authorization").map(String::as_str),
            Some(format!("token {TOKEN}").as_str())
        );
        assert!(!identity.headers.contains_key("editor-version"));
        let wire = row.to_string();
        assert!(!wire.contains(TOKEN));
        assert!(!wire.contains("octocat-secret"));
    }

    let row = fetch_row(
        &registry_for(&fixture, env_token()),
        json!({"sourceDetail":"managed"}),
    )
    .await;
    assert_eq!(row["sourceDetail"], json!("managed"));
}

#[tokio::test]
async fn copilot_http_mapping_retry_after_redirect_and_transport_shape_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(move |path| {
            let mut out = answer(
                if path == "/copilot_internal/user" {
                    status
                } else {
                    200
                },
                if path == "/copilot_internal/user" {
                    String::from("{}")
                } else {
                    identity_body()
                },
            );
            if path == "/copilot_internal/user" && status == 429 {
                out.retry_after = Some(String::from("0.7"));
            }
            out
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let rows = fetch_rows_with(
            &registry_for(&fixture, env_token()),
            json!({}),
            reports.clone(),
        )
        .await;
        assert_eq!(rows[0]["status"], json!(expected), "HTTP {status}");
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[700.0]);
        } else {
            assert!(reports.lock().unwrap().is_empty());
        }
    }

    // Promise.all is fail-fast for the usage arm: the slow identity request is
    // left unobserved instead of delaying the 401 row until its own deadline.
    let fixture = start_fixture(|path| {
        let mut out = answer(
            if path == "/copilot_internal/user" {
                401
            } else {
                200
            },
            if path == "/copilot_internal/user" {
                String::from("{}")
            } else {
                identity_body()
            },
        );
        if path == "/user" {
            out.delay_ms = 500;
        }
        out
    });
    let started = std::time::Instant::now();
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("unauthorized"));
    assert!(
        started.elapsed() < Duration::from_millis(350),
        "usage failure waited for the soft identity arm: {:?}",
        started.elapsed()
    );

    // Missing-quota validation is part of the usage promise too: it rejects
    // into Promise.all immediately rather than after the soft identity arm.
    let fixture = start_fixture(|path| {
        let mut out = answer(
            200,
            if path == "/copilot_internal/user" {
                String::from(r#"{"copilot_plan":"pro"}"#)
            } else {
                identity_body()
            },
        );
        if path == "/user" {
            out.delay_ms = 500;
        }
        out
    });
    let started = std::time::Instant::now();
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(
        started.elapsed() < Duration::from_millis(350),
        "quota validation waited for the soft identity arm: {:?}",
        started.elapsed()
    );

    let fixture = start_fixture(|path| {
        let mut out = match path {
            "/copilot_internal/user" => answer(302, ""),
            "/redirected" => answer(200, usage_body()),
            "/user" => answer(200, identity_body()),
            _ => answer(404, "{}"),
        };
        if path == "/copilot_internal/user" {
            out.location = Some(String::from("/redirected"));
        }
        out
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.path == "/redirected")
    );

    let mut proxied = env_token();
    proxied.insert(
        String::from("HTTPS_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    proxied.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    let fixture = ok_fixture();
    let row = fetch_row(&registry_for(&fixture, proxied), json!({})).await;
    assert_eq!(
        row["status"],
        json!("ok"),
        "headless global fetch does not read proxy env"
    );
}

#[tokio::test]
async fn copilot_credentials_precedence_cleaning_and_absent_values_match_js() {
    let fixture = ok_fixture();
    let mut env = HashMap::new();
    env.insert(
        String::from("COPILOT_API_TOKEN"),
        String::from(" 'env-secret' "),
    );
    env.insert(
        String::from("GITHUB_COPILOT_TOKEN"),
        String::from("generic-secret"),
    );
    let registry = registry_for(&fixture, env);
    let row = fetch_row(
        &registry,
        json!({"copilotApiToken":" \"explicit-secret\" "}).clone(),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0]
            .headers
            .get("authorization")
            .unwrap(),
        "token explicit-secret"
    );

    let fixture = ok_fixture();
    let mut env = HashMap::new();
    env.insert(
        String::from("COPILOT_API_TOKEN"),
        String::from("env-secret"),
    );
    let registry = registry_for(&fixture, env);
    let row = fetch_row(
        &registry,
        json!({"copilotApiToken":1,"copilotToken":"other-secret"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0]
            .headers
            .get("authorization")
            .unwrap(),
        "token env-secret"
    );

    let fixture = ok_fixture();
    let registry = registry_for(&fixture, HashMap::new());
    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("notConfigured"));
    assert_eq!(
        fixture.requests.lock().unwrap().len(),
        before,
        "no credential must not network"
    );
}

#[tokio::test]
async fn copilot_non_bytestring_token_fails_before_network_and_scoped_absent_credential_emits_nothing()
 {
    let fixture = ok_fixture();
    let registry = registry_for(&fixture, HashMap::new());
    let row = fetch_row(&registry, json!({"copilotApiToken":"gho-Ā"})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(fixture.requests.lock().unwrap().is_empty());
    assert!(!row.to_string().contains("gho-Ā"));

    // Enterprise host selection and normalization feed the token-hash identity
    // namespace even when the non-ByteString credential fails before network.
    let mut env = HashMap::new();
    env.insert(
        String::from("COPILOT_ENTERPRISE_HOST"),
        String::from("env-one.example.com"),
    );
    env.insert(
        String::from("GITHUB_ENTERPRISE_HOST"),
        String::from("env-two.example.com"),
    );
    let registry = registry_for(&fixture, env);
    let row = fetch_row(
        &registry,
        json!({"copilotApiToken":"gho-Ā","copilotEnterpriseHost":"https://Corp.Example.com:8443/path"}),
    )
    .await;
    assert_eq!(
        row["accountKey"],
        json!("sha256:37ee6e9627c6a893c533c4d051ef92422b99cf6e3beea039b0cc5892aedc887f")
    );
    let row = fetch_row(
        &registry,
        json!({"copilotApiToken":"gho-Ā","copilotEnterpriseHost":""}),
    )
    .await;
    assert_eq!(
        row["accountKey"],
        json!("sha256:a096b517eb9bee4427bb1264da5d8a33c5e206af51056b94f64f6ca2fe02eac1")
    );

    let rows = fetch_rows(
        &registry,
        json!({"limitRefreshScope":{"provider":"copilot","accountKey":"sha256:missing"}}),
    )
    .await;
    assert!(
        rows.is_empty(),
        "JS drops the unscoped notConfigured row for an account refresh"
    );
}

#[tokio::test]
async fn copilot_quota_fallbacks_unlimited_and_token_based_rows_match_js() {
    let dynamic = json!({
        "copilotPlan":"free",
        "quotaSnapshots":{"zz-other":{"entitlement":50,"remaining":25},"chat_messages":{"entitlement":0,"remaining":0,"unlimited":true}}
    }).to_string();
    let fixture = start_fixture(move |path| {
        answer(
            200,
            if path == "/copilot_internal/user" {
                dynamic.clone()
            } else {
                identity_body()
            },
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 1);
    assert_eq!(row["windows"][0]["label"], json!("Chat"));
    assert_eq!(row["windows"][0]["usedPercent"], json!(0));
    assert_eq!(row["windows"][0]["remainingPercent"], json!(100));
    assert_eq!(row["windows"][0]["resetsAt"], json!(null));

    // Quota numeric strings use Number, not parseFloat: trailing junk rejects
    // the field, while JavaScript's hexadecimal numeric literal syntax is valid.
    let strict_number_quotas = json!({
        "copilot_plan":"free",
        "quota_snapshots":{"premium_interactions":{"entitlement":"100junk","remaining":"25"}}
    })
    .to_string();
    let fixture = start_fixture(move |path| {
        answer(
            200,
            if path == "/copilot_internal/user" {
                strict_number_quotas.clone()
            } else {
                identity_body()
            },
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));

    let hex_quotas = json!({
        "copilot_plan":"free",
        "quota_snapshots":{"chat":{"entitlement":"0x10","remaining":"1"}}
    })
    .to_string();
    let fixture = start_fixture(move |path| {
        answer(
            200,
            if path == "/copilot_internal/user" {
                hex_quotas.clone()
            } else {
                identity_body()
            },
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"][0]["usedPercent"], json!(93.75));

    // Arrays are objects for Object.entries in JS: numeric entries have no
    // premium/chat classification, but the first usable entry becomes Chat.
    let array_quotas = json!({
        "copilot_plan":"free",
        "quota_snapshots":[{"entitlement":50,"remaining":25}]
    })
    .to_string();
    let fixture = start_fixture(move |path| {
        answer(
            200,
            if path == "/copilot_internal/user" {
                array_quotas.clone()
            } else {
                identity_body()
            },
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 1);
    assert_eq!(row["windows"][0]["label"], json!("Chat"));
    assert_eq!(row["windows"][0]["usedPercent"], json!(50));

    let monthly = json!({"copilot_plan":"free","monthly_quotas":{"chat":500,"completions":300},"limited_user_quotas":{"chat":125,"completions":60}}).to_string();
    let fixture = start_fixture(move |path| {
        answer(
            200,
            if path == "/copilot_internal/user" {
                monthly.clone()
            } else {
                identity_body()
            },
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["windows"][0]["usedPercent"], json!(80));
    assert_eq!(row["windows"][1]["usedPercent"], json!(75));

    let token_based = json!({"copilot_plan":"business","token_based_billing":true}).to_string();
    let fixture = start_fixture(move |path| {
        answer(
            200,
            if path == "/copilot_internal/user" {
                token_based.clone()
            } else {
                identity_body()
            },
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_token()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(row["accountName"], json!("octocat"));
    assert!(row["windows"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn copilot_identity_cache_and_previous_fallback_removal_match_headless_contract() {
    let identity_calls = Arc::new(Mutex::new(0usize));
    let counted = identity_calls.clone();
    let fixture = start_fixture(move |path| {
        if path == "/user" {
            let mut count = counted.lock().unwrap();
            *count += 1;
            return answer(
                if *count == 1 { 500 } else { 200 },
                if *count == 1 {
                    String::from("{}")
                } else {
                    identity_body()
                },
            );
        }
        answer(200, usage_body())
    });
    let registry = registry_for(&fixture, env_token());
    let first = fetch_row(&registry, json!({})).await;
    let fallback_key = first["accountKey"].as_str().unwrap().to_string();
    assert_eq!(first["status"], json!("ok"));
    assert_eq!(first["accountName"], json!(""));

    let second_rows = fetch_rows(&registry, json!({
        "previousLimits":{"providers":[{"provider":"copilot","accountKey":fallback_key,"status":"ok","updatedAt":"2026-01-01T00:00:00.000Z","windows":[]}]}
    })).await;
    assert_eq!(second_rows.len(), 2);
    assert_eq!(second_rows[0]["status"], json!("ok"));
    assert_eq!(second_rows[0]["accountName"], json!("octocat"));
    assert_ne!(second_rows[0]["accountKey"], json!(fallback_key));
    assert_eq!(
        second_rows[1],
        json!({"provider":"copilot","accountKey":fallback_key,"removed":true})
    );

    let scoped = fetch_rows(&registry, json!({"limitRefreshScope":{"provider":"copilot","accountKey":second_rows[0]["accountKey"]}})).await;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["accountKey"], second_rows[0]["accountKey"]);

    // The third identity lookup fails again; the runtime-lifetime cache now
    // retains the proven server identity instead of regressing to the token hash.
    let third = fetch_row(&registry, json!({})).await;
    assert_eq!(third["status"], json!("ok"));
    assert_eq!(third["accountKey"], second_rows[0]["accountKey"]);
    assert_eq!(third["accountName"], json!("octocat"));
}

#[tokio::test]
async fn copilot_per_request_deadline_interrupts_stalled_body_and_cancellation_stops_network() {
    let fixture = start_fixture(|path| {
        let mut out = answer(
            200,
            if path == "/copilot_internal/user" {
                usage_body()
            } else {
                identity_body()
            },
        );
        if path == "/copilot_internal/user" {
            out.delay_ms = 80;
        }
        out
    });
    let registry = copilot_registry_with_timeout(env_token(), fixture.base.clone(), 20);
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));

    let fixture = start_fixture(|path| {
        let mut out = answer(
            200,
            if path == "/copilot_internal/user" {
                usage_body()
            } else {
                identity_body()
            },
        );
        out.delay_ms = 300;
        out
    });
    let registry = registry_for(&fixture, env_token());
    let cancel = CancellationToken::default();
    let cancel_clone = cancel.clone();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let fetcher = registry("copilot").unwrap();
    let task = tokio::spawn(async move {
        fetcher(
            dispatch_request(json!({})),
            probe_context(cancel_clone, reports),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    cancel.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn copilot_retry_after_enters_runtime_backoff() {
    let fixture = start_fixture(|path| {
        let mut out = answer(
            if path == "/copilot_internal/user" {
                429
            } else {
                200
            },
            if path == "/copilot_internal/user" {
                String::from("{}")
            } else {
                identity_body()
            },
        );
        if path == "/copilot_internal/user" {
            out.retry_after = Some(String::from("0.3"));
        }
        out
    });
    let registry = registry_for(&fixture, env_token());
    let config = config_from_agent(true, "copilot", "fixed", 300_000.0).unwrap();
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
                .filter(|r| r.path == "/copilot_internal/user")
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
async fn copilot_dispatch_registry_regression_and_unported_ids_stay_not_configured() {
    let production = registry_from_env(HashMap::new());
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
        "qoder",
        "workbuddy",
        "kimi",
        "deepseek",
        "copilot",
    ] {
        assert!(production(provider).is_some(), "{provider}");
    }
    for provider in [
        "claude",
        "codex",
        "devin",
        "ollama",
        "typesafe",
        "thirdparty",
    ] {
        assert!(production(provider).is_none(), "{provider}");
    }
}
