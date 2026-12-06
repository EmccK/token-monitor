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
    kimi_registry, kimi_registry_with_timeouts, registry_from_env,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const CODE: &str = "code-secret";
const WEB: &str = "web-secret";

#[derive(Clone)]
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
struct Answer {
    status: u16,
    body: String,
    retry_after: Option<String>,
    delay_ms: u64,
}
fn answer(status: u16, body: impl std::fmt::Display) -> Answer {
    Answer {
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
    let mut buffer = [0u8; 4096];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buffer).unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    let head_end = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..head_end]);
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default().to_string();
    let path = first.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    let mut len = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap_or(0);
            }
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let mut body = bytes[head_end + 4..].to_vec();
    while body.len() < len {
        let n = stream.read(&mut buffer).unwrap_or(0);
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..n]);
    }
    body.truncate(len);
    RecordedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    }
}
fn fixture(route: impl Fn(&RecordedRequest) -> Answer + Send + Sync + 'static) -> Fixture {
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
                    .map(|v| format!("retry-after: {v}\r\n"))
                    .unwrap_or_default();
                let redirect = if answer.status == 302 {
                    "location: /final\r\n"
                } else {
                    ""
                };
                let wire = format!(
                    "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}{}connection: close\r\n\r\n{}",
                    answer.status,
                    answer.body.len(),
                    retry,
                    redirect,
                    answer.body
                );
                let _ = stream.write_all(wire.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}

fn endpoints(f: &Fixture) -> (String, String, String) {
    (
        format!("{}/code", f.base),
        format!("{}/web", f.base),
        format!("{}/membership", f.base),
    )
}
fn registry_for(f: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    let (code, web, membership) = endpoints(f);
    kimi_registry(env, code, web, membership)
}
fn registry_timeout(
    f: &Fixture,
    env: HashMap<String, String>,
    timeout: u64,
    grace: u64,
) -> LimitsFetcherRegistry {
    let (code, web, membership) = endpoints(f);
    kimi_registry_with_timeouts(env, code, web, membership, timeout, grace)
}
fn env_key(value: &str) -> HashMap<String, String> {
    HashMap::from([(String::from("KIMI_CODE_API_KEY"), String::from(value))])
}
fn env_web(value: &str) -> HashMap<String, String> {
    HashMap::from([(String::from("KIMI_AUTH_TOKEN"), String::from(value))])
}
fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("kimi"),
        config,
        scope: json!({}),
        reason: String::from("test"),
        deadline_ms: 5_000.0,
    }
}
fn context(cancel: CancellationToken, reports: Arc<Mutex<Vec<f64>>>) -> ProbeContext {
    ProbeContext {
        report_retry_after: Arc::new(move |v| reports.lock().unwrap().push(v)),
        cancel,
    }
}
async fn fetch_rows(registry: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    let outcome = registry("kimi").unwrap()(
        dispatch(config),
        context(
            CancellationToken::default(),
            Arc::new(Mutex::new(Vec::new())),
        ),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    rows
}
async fn fetch_row(registry: &LimitsFetcherRegistry, config: Value) -> Value {
    fetch_rows(registry, config)
        .await
        .into_iter()
        .next()
        .unwrap()
}
fn code_full_body() -> String {
    json!({
        "usage":{"used":90,"limit":100},
        "usages":{
            "limit_5h":{"used_ratio":0.1,"reset_time":"2026-09-15T12:49:10Z"},
            "limit_month_total":{"used_ratio":0.3,"reset_time":"2026-10-15T07:49:10Z"},
            "limit_month_code":{"used_ratio":0.12}
        }
    })
    .to_string()
}
fn web_usage_body() -> String {
    json!({"usages":[{
        "scope":"FEATURE_CODING",
        "detail":{"used":20,"limit":100},
        "limits":[{"detail":{"used":40,"limit":50},"window":{"duration":300,"timeUnit":"TIME_UNIT_MINUTE"}}]
    }]}).to_string()
}
fn membership_body() -> String {
    json!({
        "subscriptionBalance":{"feature":"FEATURE_OMNI","type":"SUBSCRIPTION","amountUsedRatio":0.25},
        "ratelimitCode7d":{"ratio":0.48,"enabled":true}
    }).to_string()
}

#[tokio::test]
async fn kimi_missing_credentials_never_networks() {
    let f = fixture(|_| answer(200, "{}"));
    let row = fetch_row(&registry_for(&f, HashMap::new()), json!({})).await;
    assert_eq!(row["provider"], json!("kimi"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["status"], json!("notConfigured"));
    assert_eq!(f.requests.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn kimi_code_success_shape_normalizes_and_skips_complete_web() {
    let f = fixture(|req| {
        assert_eq!(req.path, "/code");
        answer(200, code_full_body())
    });
    let row = fetch_row(
        &registry_for(&f, env_key(CODE)),
        json!({"kimiWebAccessToken":WEB}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(
        row["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["kind"].as_str().unwrap().to_string())
            .collect::<Vec<_>>(),
        ["session", "weekly", "billing"]
    );
    assert_eq!(row["windows"][0]["usedPercent"], json!(10));
    assert_eq!(row["windows"][1]["usedPercent"], json!(90));
    assert_eq!(row["windows"][1]["windowMinutes"], json!(10080));
    assert_eq!(row["windows"][2]["detail"], json!("Kimi 18% · Code 12%"));
    assert_eq!(row["windows"][0]["productId"], json!("kimi"));
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(
        requests[0].headers["authorization"],
        format!("Bearer {CODE}")
    );
    assert_eq!(requests[0].headers["accept"], "application/json");
    assert!(!row.to_string().contains(CODE));
}

#[tokio::test]
async fn kimi_web_fills_missing_windows_and_membership_does_not_displace_usage_detail() {
    let f = fixture(|req| {
        match req.path.as_str() {
        "/code" => answer(200, json!({"usages":{"limit_5h":{"used_ratio":0.1},"limit_month_total":{"used_ratio":0.4}}}).to_string()),
        "/web" => answer(200, web_usage_body()),
        "/membership" => answer(200, membership_body()),
        path => panic!("unexpected {path}"),
    }
    });
    let mut env = env_key(CODE);
    env.insert(String::from("KIMI_AUTH_TOKEN"), String::from(WEB));
    let row = fetch_row(&registry_for(&f, env), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(
        row["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["kind"].as_str().unwrap().to_string())
            .collect::<Vec<_>>(),
        ["session", "weekly", "billing"]
    );
    assert_eq!(row["windows"][0]["usedPercent"], json!(10));
    assert_eq!(row["windows"][1]["usedPercent"], json!(20));
    assert_eq!(row["windows"][2]["usedPercent"], json!(40));
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let web = requests.iter().find(|r| r.path == "/web").unwrap();
    assert_eq!(web.method, "POST");
    assert_eq!(web.body, json!({"scope":["FEATURE_CODING"]}).to_string());
    assert_eq!(web.headers["authorization"], format!("Bearer {WEB}"));
    assert_eq!(web.headers["cookie"], format!("kimi-auth={WEB}"));
    assert_eq!(web.headers["connect-protocol-version"], "1");
    let membership = requests.iter().find(|r| r.path == "/membership").unwrap();
    assert_eq!(membership.body, "{}");
}

#[tokio::test]
async fn kimi_http_errors_retry_after_and_secret_boundaries_hold() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let f = fixture(move |_| {
            let mut a = answer(status, "{}");
            if status == 429 {
                a.retry_after = Some(String::from("0.3"));
            }
            a
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = registry_for(&f, env_key(CODE))("kimi").unwrap()(
            dispatch(json!({})),
            context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!(expected));
        if status == 429 {
            assert_eq!(reports.lock().unwrap().len(), 1);
        }
        assert!(!rows[0].to_string().contains(CODE));
    }

    let f = fixture(|_| {
        let mut a = answer(429, "{}");
        a.retry_after = Some(String::from("0.3"));
        a
    });
    let config = config_from_agent(true, "kimi", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry_for(&f, env_key(CODE))));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while f.requests.lock().unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Retry-After retry");
    assert!(!handle.current_snapshot().to_string().contains(CODE));
    handle.stop();
}

#[tokio::test]
async fn kimi_credential_priority_cleaning_and_invalid_headers_never_network() {
    let f = fixture(|_| answer(200, code_full_body()));
    let mut env = env_key("env-key");
    env.insert(String::from("KIMI_AUTH_TOKEN"), String::from("env-web"));
    let row = fetch_row(&registry_for(&f, env), json!({"kimiApiKey":"  \"explicit-key\"  ","kimiWebAccessToken":"Bearer access_token=jwt.token.value"})).await;
    assert_eq!(row["status"], json!("ok"));
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].headers["authorization"], "Bearer explicit-key");
    }
    assert!(!row.to_string().contains("explicit-key"));
    let before = f.requests.lock().unwrap().len();
    let row = fetch_row(
        &registry_for(&f, HashMap::new()),
        json!({"kimiWebAccessToken":"Ā-web"}),
    )
    .await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(f.requests.lock().unwrap().len(), before);
}

#[tokio::test]
async fn kimi_deadline_cancellation_and_membership_grace_abort_inflight_requests() {
    for use_cancel in [true, false] {
        let f = fixture(|req| {
            let mut a = answer(
                200,
                if req.path == "/code" {
                    code_full_body()
                } else {
                    "{}".to_string()
                },
            );
            a.delay_ms = if req.path == "/code" { 0 } else { 2_000 };
            a
        });
        let registry = registry_timeout(&f, env_web(WEB), if use_cancel { 3_000 } else { 80 }, 500);
        let cancel = CancellationToken::default();
        let task = tokio::spawn(registry("kimi").unwrap()(
            dispatch(json!({})),
            context(cancel.clone(), Arc::new(Mutex::new(Vec::new()))),
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        if use_cancel {
            cancel.cancel();
        }
        let outcome = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!("unavailable"));
    }

    let f = fixture(|req| {
        let mut a = answer(
            200,
            if req.path == "/web" {
                web_usage_body()
            } else {
                membership_body()
            },
        );
        if req.path == "/membership" {
            a.delay_ms = 500;
        }
        a
    });
    let started = Instant::now();
    let row = fetch_row(&registry_timeout(&f, env_web(WEB), 2_000, 20), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert!(started.elapsed() < Duration::from_millis(400));
    assert_eq!(
        row["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["kind"].as_str().unwrap().to_string())
            .collect::<Vec<_>>(),
        ["session", "weekly"]
    );
}

#[tokio::test]
async fn kimi_dispatch_registry_regression_and_unported_ids_stay_not_configured() {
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
    ] {
        assert!(production(provider).is_some(), "{provider}");
    }
    for provider in [
        "copilot",
        "devin",
        "typesafe",
        "deepseek",
        "ollama",
        "thirdparty",
    ] {
        assert!(production(provider).is_none(), "{provider}");
    }
}
