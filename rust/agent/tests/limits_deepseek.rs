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
    deepseek_registry, deepseek_registry_with_timeout, registry_from_env,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const KEY: &str = "sk-deepseek-secret";
const WEB: &str = "console-secret";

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
fn fixture(route: impl Fn(&RecordedRequest, usize) -> Answer + Send + Sync + 'static) -> Fixture {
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
                let ordinal = {
                    let mut guard = seen.lock().unwrap();
                    guard.push(request.clone());
                    guard.len()
                };
                let answer = route(&request, ordinal);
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
fn balance_body(paid: f64) -> String {
    json!({"is_available":true,"balance_infos":[{"currency":"USD","total_balance":100.0,"granted_balance":20.0,"topped_up_balance":paid}]}).to_string()
}
fn console_body(path: &str) -> String {
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut start = "0".to_string();
    let mut end = "0".to_string();
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            if k == "start" {
                start = v.to_string();
            }
            if k == "end" {
                end = v.to_string();
            }
        }
    }
    json!({
        "code": 0,
        "data": {
            "biz_code": 0,
            "biz_data": {
                "start": serde_json::from_str::<Value>(&start).unwrap_or(json!(0)),
                "end": serde_json::from_str::<Value>(&end).unwrap_or(json!(0)),
                "data": [{
                    "currency": "USD",
                    "series": [
                        {"model":"server-tool-search","buckets":[{"cost":2.0},{"cost":"3"}]},
                        {"model":"chat","buckets":[{"cost":99}]}
                    ],
                    "function_series": [
                        {"model":"server-tool-fetch","buckets":[{"cost":1.25}]}
                    ]
                }]
            }
        }
    })
    .to_string()
}
fn temp_dir(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "tm-deepseek-{tag}-{}-{}",
        std::process::id(),
        wall_nanos()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}
fn wall_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}
fn env_key(dir: &std::path::Path, key: &str) -> HashMap<String, String> {
    HashMap::from([
        (String::from("DEEPSEEK_API_KEY"), String::from(key)),
        (
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            dir.to_string_lossy().to_string(),
        ),
    ])
}
fn registry_for(f: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    deepseek_registry(
        env,
        format!("{}/balance", f.base),
        format!("{}/console", f.base),
    )
}
fn registry_timeout(
    f: &Fixture,
    env: HashMap<String, String>,
    timeout: u64,
) -> LimitsFetcherRegistry {
    deepseek_registry_with_timeout(
        env,
        format!("{}/balance", f.base),
        format!("{}/console", f.base),
        timeout,
    )
}
fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("deepseek"),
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
    let outcome = registry("deepseek").unwrap()(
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
fn ok_route(req: &RecordedRequest, ordinal: usize) -> Answer {
    if req.path.starts_with("/console") {
        return answer(200, console_body(&req.path));
    }
    if req.path == "/balance" {
        return answer(200, balance_body(if ordinal <= 1 { 80.0 } else { 70.0 }));
    }
    answer(404, "{}")
}

#[tokio::test]
async fn deepseek_missing_credentials_never_networks() {
    let dir = temp_dir("missing");
    let f = fixture(|_, _| answer(200, "{}"));
    let row = fetch_row(
        &registry_for(
            &f,
            HashMap::from([(
                String::from("TOKEN_MONITOR_SHARED_DIR"),
                dir.to_string_lossy().to_string(),
            )]),
        ),
        json!({}),
    )
    .await;
    assert_eq!(row["provider"], json!("deepseek"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["status"], json!("notConfigured"));
    assert_eq!(f.requests.lock().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn deepseek_success_shape_request_console_cache_and_persistent_spend() {
    let dir = temp_dir("success");
    let f = fixture(ok_route);
    let mut env = env_key(&dir, KEY);
    env.insert(String::from("TZ"), String::from("Asia/Kolkata"));
    let registry = registry_for(&f, env);
    let first = fetch_row(
        &registry,
        json!({"deepseekWebToken":format!("Authorization: Bearer {WEB}")}),
    )
    .await;
    assert_eq!(first["status"], json!("ok"));
    assert_eq!(first["source"], json!("api"));
    assert_eq!(first["accountLabel"], json!("Pay-as-you-go"));
    assert!(first["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(first["windows"][0]["kind"], json!("billing"));
    assert_eq!(first["windows"][0]["metric"], json!("credits"));
    assert_eq!(first["windows"][0]["remaining"], json!(100));
    assert_eq!(first["windows"][0]["currency"], json!("USD"));
    assert_eq!(first["windows"][0]["productId"], json!("deepseek"));
    assert_eq!(first["balance"]["amount"], json!(100));
    assert_eq!(first["balance"]["todaySpend"], json!(0));
    assert_eq!(first["balance"]["searchSpend"], json!(5));
    assert_eq!(first["balance"]["fetchSpend"], json!(1.25));
    assert!(!first.to_string().contains(KEY));
    assert!(!first.to_string().contains(WEB));

    let second = fetch_row(
        &registry,
        json!({"deepseekWebToken":format!("Authorization: Bearer {WEB}")}),
    )
    .await;
    assert_eq!(second["status"], json!("ok"));
    assert_eq!(second["balance"]["todaySpend"], json!(10));
    assert_eq!(second["balance"]["weekSpend"], json!(10));
    assert_eq!(second["balance"]["monthSpend"], json!(10));
    assert_eq!(second["balance"]["allTimeSpend"], json!(10));
    assert_eq!(second["balance"]["monthSinceTracking"], json!(true));
    assert_eq!(second["balance"]["searchSpend"], json!(5));

    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.iter().filter(|r| r.path == "/balance").count(), 2);
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.path.starts_with("/console"))
            .count(),
        1
    );
    assert_eq!(requests[0].path, "/balance");
    assert_eq!(
        requests[0].headers["authorization"],
        format!("Bearer {KEY}")
    );
    assert_eq!(requests[0].headers["accept"], "application/json");
    assert!(requests[1].path.starts_with("/console?start="));
    assert!(requests[1].path.contains("&end="));
    assert!(requests[1].path.contains("&tz=19800"));
    let query = requests[1].path.split_once('?').unwrap().1;
    let start: f64 = query
        .split('&')
        .find_map(|p| p.strip_prefix("start="))
        .unwrap()
        .parse()
        .unwrap();
    let end: f64 = query
        .split('&')
        .find_map(|p| p.strip_prefix("end="))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!((start + 19800.0) % 86400.0, 0.0);
    assert_eq!((end + 19800.0) % 86400.0, 0.0);
    assert!(end > start);
    assert_eq!(
        requests[1].headers["authorization"],
        format!("Bearer {WEB}")
    );
    assert_eq!(requests[1].headers["accept"], "*/*");
    drop(requests);

    let store: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("deepseek-balance-v2.json")).unwrap(),
    )
    .unwrap();
    let entry = store.as_object().unwrap().values().next().unwrap();
    assert_eq!(entry["version"], json!(2));
    assert_eq!(entry["currency"], json!("USD"));
    assert_eq!(entry["lastPaid"], json!(70));
    assert_eq!(entry["allTimeSpend"], json!(10));
    assert_eq!(entry["dailySpend"].as_object().unwrap().len(), 1);
    assert!(
        !std::fs::read_to_string(dir.join("deepseek-balance-v2.json"))
            .unwrap()
            .contains(KEY)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn deepseek_explicit_key_shadows_env_and_env_priority_and_cleaning_match_js() {
    let dir = temp_dir("credentials");
    let f = fixture(|req, _| {
        if req.path == "/balance" {
            answer(200, balance_body(80.0))
        } else {
            answer(404, "{}")
        }
    });
    let mut env = env_key(&dir, "  \"env-first\"  ");
    env.insert(String::from("DEEPSEEK_KEY"), String::from("env-second"));
    let registry = registry_for(&f, env);
    fetch_row(&registry, json!({"deepseekApiKey":" 'explicit-key' "})).await;
    assert_eq!(
        f.requests.lock().unwrap()[0].headers["authorization"],
        "Bearer explicit-key"
    );
    fetch_row(&registry, json!({})).await;
    assert_eq!(
        f.requests.lock().unwrap()[1].headers["authorization"],
        "Bearer env-first"
    );
    let mut fallback =
        HashMap::from([(String::from("DEEPSEEK_KEY"), String::from(" env-second "))]);
    fallback.insert(
        String::from("TOKEN_MONITOR_SHARED_DIR"),
        dir.to_string_lossy().to_string(),
    );
    fetch_row(&registry_for(&f, fallback), json!({})).await;
    assert_eq!(
        f.requests.lock().unwrap()[2].headers["authorization"],
        "Bearer env-second"
    );
    let before = f.requests.lock().unwrap().len();
    let row = fetch_row(
        &registry_for(&f, env_key(&dir, KEY)),
        json!({"deepseekApiKey":"sk-Ā"}),
    )
    .await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(f.requests.lock().unwrap().len(), before);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn deepseek_status_mapping_and_retry_after_match_fetchjson_contract() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unavailable"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let dir = temp_dir("status");
        let f = fixture(move |_, _| {
            let mut a = answer(status, "{}");
            if status == 429 {
                a.retry_after = Some(String::from("0.7"));
            }
            a
        });
        let registry = registry_for(&f, env_key(&dir, KEY));
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = registry("deepseek").unwrap()(
            dispatch(json!({})),
            context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!(expected), "status {status}");
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[700.0]);
        }
        assert!(!dir.join("deepseek-balance-v2.json").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    let dir = temp_dir("retry-runtime");
    let f = fixture(|_, _| {
        let mut a = answer(429, "{}");
        a.retry_after = Some(String::from("0.3"));
        a
    });
    let config = config_from_agent(true, "deepseek", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry_for(&f, env_key(&dir, KEY))));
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
    assert!(!handle.current_snapshot().to_string().contains(KEY));
    handle.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn deepseek_malformed_body_and_console_failure_do_not_invent_or_block_balance() {
    let dir = temp_dir("malformed");
    let bad = fixture(|_, _| answer(200, json!({"balance_infos":[]}).to_string()));
    let row = fetch_row(&registry_for(&bad, env_key(&dir, KEY)), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));

    let console_bad = fixture(|req, _| {
        if req.path.starts_with("/console") {
            return answer(200, json!({"code":1}).to_string());
        }
        answer(200, balance_body(80.0))
    });
    let registry = registry_for(&console_bad, env_key(&dir, KEY));
    for _ in 0..2 {
        let row = fetch_row(&registry, json!({"deepseekWebToken":WEB})).await;
        assert_eq!(row["status"], json!("ok"));
        assert!(row["balance"].get("searchSpend").is_none());
    }
    assert_eq!(
        console_bad
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.path.starts_with("/console"))
            .count(),
        2
    );

    let no_console = fixture(|req, _| {
        if req.path == "/balance" {
            answer(200, balance_body(80.0))
        } else {
            answer(404, "{}")
        }
    });
    let row = fetch_row(
        &registry_for(&no_console, env_key(&dir, KEY)),
        json!({"deepseekWebToken":"Bearer token with space"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert!(
        !no_console
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path.starts_with("/console"))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn deepseek_redirect_is_followed_without_proxy_and_cancel_stops_in_flight_io() {
    let dir = temp_dir("redirect");
    let f = fixture(|req, _| {
        if req.path == "/redirect" {
            let mut a = answer(302, "");
            a.location = Some(String::from("/final"));
            return a;
        }
        answer(200, balance_body(80.0))
    });
    let mut env = env_key(&dir, KEY);
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    env.insert(
        String::from("HTTPS_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    let registry = deepseek_registry(
        env,
        format!("{}/redirect", f.base),
        format!("{}/console", f.base),
    );
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert!(
        f.requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.path == "/final")
    );

    let slowdir = temp_dir("cancel");
    let slow = fixture(|_, _| {
        let mut a = answer(200, balance_body(80.0));
        a.delay_ms = 500;
        a
    });
    let registry = registry_timeout(&slow, env_key(&slowdir, KEY), 2_000);
    let cancel = CancellationToken::default();
    let probe_cancel = cancel.clone();
    let started = Instant::now();
    let probe = tokio::spawn(async move {
        registry("deepseek").unwrap()(
            dispatch(json!({})),
            context(probe_cancel, Arc::new(Mutex::new(Vec::new()))),
        )
        .await
    });
    thread::sleep(Duration::from_millis(50));
    cancel.cancel();
    let outcome = probe.await.unwrap();
    assert!(started.elapsed() < Duration::from_millis(450));
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("unavailable"));

    let timeout_cancel = CancellationToken::default();
    let started = Instant::now();
    let outcome = registry_timeout(&slow, env_key(&slowdir, KEY), 60)("deepseek").unwrap()(
        dispatch(json!({})),
        context(timeout_cancel, Arc::new(Mutex::new(Vec::new()))),
    )
    .await;
    assert!(started.elapsed() < Duration::from_millis(450));
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("unavailable"));
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(slowdir);
}

#[tokio::test]
async fn deepseek_legacy_store_migrates_to_versioned_store_without_touching_legacy() {
    let dir = temp_dir("legacy");
    let account_key = "sha256:118f8ba051d271487f994d04b6b77d06e1a59cf23eb5097b3a743dfd4d0b421e";
    let legacy = json!({
        account_key: {
            "currency":"USD",
            "snapshots":[
                {"ts":1_780_000_000_000_i64,"paid":20},
                {"ts":1_780_000_100_000_i64,"paid":15}
            ]
        }
    });
    std::fs::write(
        dir.join("deepseek-balance.json"),
        serde_json::to_string_pretty(&legacy).unwrap(),
    )
    .unwrap();
    let f = fixture(|req, _| {
        if req.path == "/balance" {
            answer(200, balance_body(15.0))
        } else {
            answer(404, "{}")
        }
    });
    let row = fetch_row(&registry_for(&f, env_key(&dir, KEY)), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert!(dir.join("deepseek-balance-v2.json").exists());
    let migrated: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("deepseek-balance-v2.json")).unwrap(),
    )
    .unwrap();
    let entry = migrated.as_object().unwrap().values().next().unwrap();
    assert_eq!(entry["version"], json!(2));
    assert_eq!(entry["lastPaid"], json!(15));
    assert!(entry["dailySpend"].as_object().is_some());
    let original: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("deepseek-balance.json")).unwrap())
            .unwrap();
    assert_eq!(original, legacy);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn deepseek_scoped_refresh_reports_only_the_requested_identity() {
    let dir = temp_dir("scope");
    let f = fixture(|req, _| {
        if req.path == "/balance" {
            answer(200, balance_body(80.0))
        } else {
            answer(404, "{}")
        }
    });
    let registry = registry_for(&f, env_key(&dir, KEY));
    let row = fetch_row(&registry, json!({})).await;
    let key = row["accountKey"].as_str().unwrap().to_string();
    let hit = fetch_rows(
        &registry,
        json!({"limitRefreshScope":{"provider":"deepseek","accountKey":key}}),
    )
    .await;
    assert_eq!(hit.len(), 1);
    let miss = fetch_rows(&registry, json!({"limitRefreshScope":{"provider":"deepseek","accountKey":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}})).await;
    assert_eq!(miss.len(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn deepseek_runtime_dispatch_and_ported_provider_registry_regression() {
    let registry = registry_from_env(HashMap::new());
    for id in [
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
        "devin",
        "factory",
    ] {
        assert!(registry(id).is_some(), "{id}");
    }
    for id in ["claude", "codex", "typesafe"] {
        assert!(registry(id).is_none(), "{id}");
    }
    let dir = temp_dir("runtime");
    let f = fixture(|req, _| {
        if req.path == "/balance" {
            answer(200, balance_body(80.0))
        } else {
            answer(404, "{}")
        }
    });
    let deepseek = registry_for(&f, env_key(&dir, KEY));
    let combined: LimitsFetcherRegistry = Arc::new(move |id| deepseek(id));
    let config = config_from_agent(true, "deepseek,claude", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(combined));
    handle.refresh(json!({}), "startup-once").await;
    let rows = handle.current_snapshot()["providers"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        rows.iter()
            .find(|r| r["provider"] == json!("deepseek"))
            .unwrap()["status"],
        json!("ok")
    );
    assert_eq!(
        rows.iter()
            .find(|r| r["provider"] == json!("claude"))
            .unwrap()["status"],
        json!("notConfigured")
    );
    handle.stop();
    let _ = std::fs::remove_dir_all(dir);
}
