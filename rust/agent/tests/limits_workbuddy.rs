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
use token_monitor_agent::limitsproviders::{workbuddy_registry, workbuddy_registry_with_timeout};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const PERSONAL_PATH: &str = "/v2/billing/meter/get-user-resource";
const ENTERPRISE_PATH: &str = "/v2/billing/meter/get-enterprise-user-usage";
const TOKEN: &str = "wb-secret-token";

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
fn personal_body() -> String {
    json!({"code":0,"data":{"Accounts":[
        {"Status":0,"UserId":"server-user","CycleCapacitySizePrecise":200,"CycleCapacityRemainPrecise":50,"CycleCapacityUsedPrecise":125},
        {"Status":3,"CycleCapacitySizePrecise":999,"CycleCapacityRemainPrecise":999}
    ]}}).to_string()
}
fn env_token(value: &str) -> HashMap<String, String> {
    HashMap::from([(
        String::from("TOKEN_MONITOR_WORKBUDDY_ACCESS_TOKEN"),
        String::from(value),
    )])
}
fn registry_for(f: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    workbuddy_registry(env, f.base.clone(), f.base.clone())
}
fn registry_timeout(
    f: &Fixture,
    env: HashMap<String, String>,
    timeout: u64,
) -> LimitsFetcherRegistry {
    workbuddy_registry_with_timeout(env, f.base.clone(), f.base.clone(), timeout)
}
fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("workbuddy"),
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
    let outcome = registry("workbuddy").unwrap()(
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
fn key(seed: &str) -> String {
    format!(
        "sha256:{}",
        Sha256::digest(format!("workbuddy\0{seed}\0").as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

#[tokio::test]
async fn workbuddy_personal_success_matches_request_shape_identity_windows_and_no_secret_leak() {
    let f = fixture(|_| answer(200, personal_body()));
    let env = env_token(TOKEN);
    let row = fetch_row(&registry_for(&f, env), json!({"workbuddyUserId":"user-1","workbuddyLocale":"zh-CN","workbuddyDepartmentInfo":"R&D"})).await;
    assert_eq!(row["provider"], json!("workbuddy"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["sourceDetail"], json!("unknown"));
    assert_eq!(row["region"], json!("cn"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!("Personal"));
    assert_eq!(row["accountKey"], json!(key("user:user-1")));
    assert_eq!(row["balance"]["amount"], json!(50));
    assert_eq!(row["balance"]["currency"], json!("CREDITS"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["kind"], json!("billing"));
    assert_eq!(windows[0]["metric"], json!("credits"));
    assert_eq!(windows[0]["used"], json!(125));
    assert_eq!(windows[0]["limit"], json!(200));
    assert_eq!(windows[0]["remaining"], json!(50));
    assert_eq!(windows[0]["usedPercent"], json!(62.5));
    assert_eq!(windows[0]["productId"], json!("workbuddy"));
    assert!(!row.to_string().contains(TOKEN));
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, PERSONAL_PATH);
    assert_eq!(request.headers["accept"], "application/json");
    assert_eq!(request.headers["content-type"], "application/json");
    assert_eq!(request.headers["authorization"], format!("Bearer {TOKEN}"));
    assert_eq!(request.headers["x-user-id"], "user-1");
    assert_eq!(request.headers["accept-language"], "zh");
    assert_eq!(request.headers["x-department-info"], "R&D");
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body["PageNumber"], json!(1));
    assert_eq!(body["PageSize"], json!(100));
    assert_eq!(body["ProductCode"], json!("p_tcaca"));
    assert_eq!(body["Status"], json!([0, 3]));
    assert!(
        body["PackageEndTimeRangeBegin"]
            .as_str()
            .unwrap()
            .matches('-')
            .count()
            == 2
    );
    assert!(
        body["PackageEndTimeRangeEnd"]
            .as_str()
            .unwrap()
            .contains(':')
    );
}

#[tokio::test]
async fn workbuddy_enterprise_success_unlimited_and_empty_personal_package_follow_js() {
    let enterprise = json!({"code":200,"data":{"data":{"limitNum":-1,"credit":7,"cycleResetTime":1780000000000i64,"TenantId":"tenant-1"}}}).to_string();
    let f = fixture(move |req| {
        if req.path == ENTERPRISE_PATH {
            answer(200, enterprise.clone())
        } else {
            answer(500, "{}")
        }
    });
    let row = fetch_row(
        &registry_for(&f, env_token(TOKEN)),
        json!({"workbuddyEnterpriseId":"ent-1","workbuddyUserId":"user-1"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!("Enterprise"));
    assert_eq!(row["accountKey"], json!(key("enterprise:ent-1:user-1")));
    assert_eq!(row["windows"][0]["detail"], json!("unlimited"));
    assert_eq!(
        row["windows"][0]["resetsAt"],
        json!("2026-05-28T20:26:40.000Z")
    );
    assert_eq!(row["balance"]["amount"], json!(null));
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests[0].path, ENTERPRISE_PATH);
        assert_eq!(requests[0].body, "{}");
        assert_eq!(requests[0].headers["x-enterprise-id"], "ent-1");
        assert_eq!(requests[0].headers["x-tenant-id"], "ent-1");
    }

    let empty = fixture(|_| answer(200, r#"{"code":0,"data":{"Accounts":[]}}"#));
    let row = fetch_row(&registry_for(&empty, env_token(TOKEN)), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"], json!([]));
    assert_eq!(row["balance"], json!(null));
}

#[tokio::test]
async fn workbuddy_statuses_body_codes_retry_after_and_parse_failures_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
        (400, "error"),
    ] {
        let f = fixture(move |_| {
            let mut a = answer(status, r#"{"code":0}"#);
            if status == 429 {
                a.retry_after = Some(String::from("0.3"));
            }
            a
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = registry_for(&f, env_token(TOKEN))("workbuddy").unwrap()(
            dispatch(json!({})),
            context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!(expected), "{status}");
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[300.0]);
        }
    }
    for (body, expected) in [
        (r#"{"code":401,"data":{"Accounts":[]}}"#, "unauthorized"),
        (
            r#"{"code":429,"data":{"Accounts":[]}}"#,
            "sourceRateLimited",
        ),
        (r#"{"code":500,"data":{"Accounts":[]}}"#, "unavailable"),
        (r#"{"code":"bad","data":{"Accounts":[]}}"#, "error"),
        ("not-json", "unavailable"),
        (
            r#"{"code":0,"data":{"Accounts":[{"Status":0}]}}"#,
            "unavailable",
        ),
    ] {
        let f = fixture(move |_| answer(200, body));
        let row = fetch_row(&registry_for(&f, env_token(TOKEN)), json!({})).await;
        assert_eq!(row["status"], json!(expected), "{body}");
    }
}

#[tokio::test]
async fn workbuddy_credentials_precedence_cleaning_shadowing_and_no_network_match_js() {
    let f = fixture(|_| answer(200, personal_body()));
    let mut env = env_token("env-secret");
    env.insert(
        String::from("WORKBUDDY_ACCESS_TOKEN"),
        String::from("generic-secret"),
    );
    for config in [
        json!({"workbuddyAccessToken":"  authorization: Bearer ' explicit-secret ' \u{feff}"}),
        json!({"workbuddyAccessToken":null}),
        json!({"workbuddyAccessToken":false}),
        json!({"workbuddyAccessToken":0}),
    ] {
        let before = f.requests.lock().unwrap().len();
        let row = fetch_row(&registry_for(&f, env.clone()), config.clone()).await;
        assert_eq!(row["status"], json!("ok"), "{config}");
        let requests = f.requests.lock().unwrap();
        let expected = if config["workbuddyAccessToken"].as_str().is_some() {
            "Bearer explicit-secret"
        } else {
            "Bearer env-secret"
        };
        assert_eq!(
            requests[before].headers["authorization"], expected,
            "{config}"
        );
    }
    let before = f.requests.lock().unwrap().len();
    let row = fetch_row(&registry_for(&f, HashMap::new()), json!({})).await;
    assert_eq!(row["status"], json!("notConfigured"));
    assert_eq!(f.requests.lock().unwrap().len(), before);
    let shadowed = fetch_row(
        &registry_for(&f, env_token("env-secret")),
        json!({"workbuddyAccessToken":"   "}),
    )
    .await;
    assert_eq!(shadowed["status"], json!("ok"));
    assert_eq!(f.requests.lock().unwrap().len(), before + 1);
}

#[tokio::test]
async fn workbuddy_scope_removals_and_identity_fallback_match_js() {
    let f = fixture(|_| answer(200, personal_body()));
    let registry = registry_for(&f, env_token(TOKEN));
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["accountKey"], json!(key("account:server-user")));
    let scoped = fetch_rows(
        &registry,
        json!({"limitRefreshScope":{"provider":"workbuddy","accountKey":"wrong"}}),
    )
    .await;
    assert!(scoped.is_empty());
    let rows = fetch_rows(&registry, json!({"previousLimits":{"providers":[
        {"provider":"workbuddy","accountKey":key("account:old-user"),"sourceDetail":"unknown"},
        {"provider":"workbuddy","accountKey":key("account:server-user"),"sourceDetail":"unknown"},
        {"provider":"workbuddy","accountKey":"managed-old","sourceDetail":"managed"}
    ]}})).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[1],
        json!({"provider":"workbuddy","accountKey":key("account:old-user"),"removed":true})
    );
}

#[tokio::test]
async fn workbuddy_headers_bytestring_realm_domain_ai_fallback_and_redirect_transport_match_js() {
    let f = fixture(|req| {
        if req.path == "/final" {
            answer(200, personal_body())
        } else {
            answer(302, "")
        }
    });
    let mut env = env_token(TOKEN);
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        env.insert(String::from(name), String::from("http://127.0.0.1:9"));
    }
    let row = fetch_row(&registry_for(&f, env), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(
        !f.requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.path == "/final")
    );

    let f = fixture(|_| answer(200, personal_body()));
    let before = f.requests.lock().unwrap().len();
    for config in [
        json!({"workbuddyAccessToken":"Ā-secret"}),
        json!({"workbuddyRealm":"ai","workbuddyDomain":"copilot.tencent.com"}),
        json!({"workbuddyRealm":"mars"}),
    ] {
        let row = fetch_row(&registry_for(&f, env_token(TOKEN)), config).await;
        assert_eq!(row["status"], json!("unavailable"));
    }
    assert_eq!(f.requests.lock().unwrap().len(), before);

    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let ai = fixture(move |req| {
        seen.lock().unwrap().push(req.path.clone());
        if seen.lock().unwrap().len() == 1 {
            answer(404, "{}")
        } else {
            answer(200, personal_body())
        }
    });
    let row = fetch_row(
        &registry_for(&ai, env_token(TOKEN)),
        json!({"workbuddyRealm":"ai","workbuddyDomain":"www.workbuddy.ai"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["region"], json!("ai"));
    let paths = calls.lock().unwrap().clone();
    assert_eq!(
        paths,
        vec![
            String::from("/billing/meter/get-user-resource"),
            PERSONAL_PATH.to_string()
        ]
    );
}

#[tokio::test]
async fn workbuddy_cancellation_deadline_and_retry_after_runtime_backoff_hold() {
    for use_cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = Fixture {
            base: format!("http://{}", listener.local_addr().unwrap()),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                thread::spawn(move || {
                    let _ = read_request(&mut stream);
                    thread::sleep(Duration::from_secs(2));
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                    );
                });
            }
        });
        let registry =
            registry_timeout(&slow, env_token(TOKEN), if use_cancel { 3_000 } else { 80 });
        let cancel = CancellationToken::default();
        let started = Instant::now();
        let task = tokio::spawn(registry("workbuddy").unwrap()(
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
        assert!(started.elapsed() < Duration::from_secs(1));
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!("unavailable"));
    }

    let f = fixture(|_| {
        let mut a = answer(429, "{}");
        a.retry_after = Some(String::from("0.3"));
        a
    });
    let registry = registry_for(&f, env_token(TOKEN));
    let config = config_from_agent(true, "workbuddy", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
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
    assert!(!handle.current_snapshot().to_string().contains(TOKEN));
    handle.stop();
}
