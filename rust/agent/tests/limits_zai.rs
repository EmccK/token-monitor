use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{
    LimitsFetcherRegistry, ProbeContext, config_from_agent, spawn_limits_runtime,
    spawn_limits_runtime_with_env,
};
use token_monitor_agent::limitsproviders::{
    ZaiEndpoints, headless_account_slot_jobs, production_registry, zai_registry,
    zai_registry_with_timeout,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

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

fn read_request(stream: &mut std::net::TcpStream) -> RecordedRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 4096];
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
    let mut request_parts = lines.next().unwrap_or_default().split_whitespace();
    let method = request_parts.next().unwrap_or_default().to_string();
    let path = request_parts.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    while bytes.len() < head_end + 4 + content_length {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    let body = String::from_utf8_lossy(
        &bytes[head_end + 4..bytes.len().min(head_end + 4 + content_length)],
    )
    .to_string();
    RecordedRequest {
        method,
        path,
        headers,
        body,
    }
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
    let mut extra = retry_after
        .map(|value| format!("retry-after: {value}\r\n"))
        .unwrap_or_default();
    if status == 302 {
        extra.push_str("location: /redirected\r\n");
    }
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
                let request = read_request(&mut stream);
                seen.lock().unwrap().push(request.clone());
                let (status, body, retry_after) = route(&request.path);
                write_response(&mut stream, status, &body, retry_after.as_deref());
            });
        }
    });
    Fixture { base, requests }
}

fn endpoints(fixture: &Fixture) -> ZaiEndpoints {
    ZaiEndpoints {
        global_base: fixture.base.clone(),
        bigmodel_base: fixture.base.clone(),
        zcode_balance_url: format!("{}/zcode-balance", fixture.base),
    }
}

fn temp_dir() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!("zai-rust-test-{}-{id}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn env_with_key(home: &std::path::Path, key: &str) -> HashMap<String, String> {
    HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            home.join("shared").to_string_lossy().into_owned(),
        ),
        (String::from("ZAI_API_KEY"), String::from(key)),
    ])
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("zai"),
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

async fn fetch_rows(
    registry: &LimitsFetcherRegistry,
    config: Value,
) -> (Vec<Value>, Arc<Mutex<Vec<f64>>>) {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("zai").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports.clone()),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    (rows, reports)
}

fn rows_key_for_test(secret: &str) -> String {
    let mut digest = Sha256::new();
    digest.update("zai".as_bytes());
    digest.update([0]);
    digest.update(secret.as_bytes());
    digest.update([0]);
    format!("sha256:{:x}", digest.finalize())
}

fn quota_body() -> &'static str {
    r#"{"code":200,"data":{"limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"usage":1000,"currentValue":120,"remaining":850,"percentage":12.5,"nextResetTime":"2026-07-07T18:00:00Z"},{"type":"TOKENS_LIMIT","unit":6,"number":1,"usage":2000,"currentValue":250,"remaining":1500,"percentage":25,"nextResetTime":1786668792998},{"type":"TIME_LIMIT","unit":5,"number":1,"usage":4000,"currentValue":2,"remaining":3998,"percentage":1}],"planName":"glm_coding"},"success":true}"#
}

fn success_route(path: &str) -> (u16, String, Option<String>) {
    if path == "/api/monitor/usage/quota/limit" {
        (200, quota_body().into(), None)
    } else if path == "/api/biz/account/query-customer-account-report" {
        (
            200,
            r#"{"code":200,"data":{"availableBalance":"12.50","totalSpendAmount":"100"}}"#.into(),
            None,
        )
    } else if path == "/api/biz/subscription/list" {
        (200, r#"{"code":200,"data":[{"product_name":"GLM Coding","status":"VALID","inCurrentPeriod":true,"next_renew_time":"2026-08-01T00:00:00Z"}]}"#.into(), None)
    } else {
        (404, "{}".into(), None)
    }
}

#[tokio::test]
async fn zai_success_matches_js_identity_windows_headers_and_secret_hygiene() {
    let home = temp_dir();
    let fixture = start_fixture(success_route);
    let registry = zai_registry(env_with_key(&home, "  'zai-secret'  "), endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["sourceDetail"], json!(""));
    assert_eq!(row["region"], json!("global"));
    assert_eq!(row["accountLabel"], json!("GLM Coding"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 4);
    assert_eq!(windows[0]["kind"], json!("session"));
    assert_eq!(windows[0]["usedPercent"], json!(15));
    assert_eq!(windows[0]["windowMinutes"], json!(300));
    assert_eq!(windows[0]["resetsAt"], json!("2026-07-07T18:00:00.000Z"));
    assert_eq!(windows[1]["kind"], json!("weekly"));
    assert_eq!(windows[1]["usedPercent"], json!(25));
    assert_eq!(windows[1]["resetsAt"], json!("2026-08-14T00:53:12.998Z"));
    assert_eq!(windows[2]["kind"], json!("billing"));
    assert_eq!(windows[2]["label"], json!("MCP"));
    assert_eq!(windows[2]["resetDescription"], json!("Monthly"));
    assert_eq!(windows[2]["resetsAt"], json!("2026-08-01T00:00:00.000Z"));
    assert_eq!(windows[3]["metric"], json!("credits"));
    assert_eq!(windows[3]["remaining"], json!(12.5));
    assert_eq!(windows[3]["currency"], json!("USD"));
    assert!(
        windows
            .iter()
            .all(|window| window["productId"] == json!("zai"))
    );
    assert_eq!(row["balance"]["amount"], json!(12.5));
    assert_eq!(row["balance"]["todaySpend"], json!(0));
    assert_eq!(row["balance"]["monthSinceTracking"], json!(true));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|request| request.method == "GET"));
    assert!(requests.iter().all(|request| request.body.is_empty()));
    assert!(
        requests
            .iter()
            .all(|request| request.headers.get("authorization")
                == Some(&String::from("Bearer zai-secret")))
    );
    assert!(requests.iter().all(|request| request.headers.get("accept") == Some(&String::from("application/json"))));
    let wire = serde_json::to_string(&rows).unwrap();
    assert!(!wire.contains("zai-secret"));
}

#[tokio::test]
async fn zai_without_credentials_publishes_no_rows_and_never_networks() {
    let home = temp_dir();
    let fixture = start_fixture(success_route);
    let env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            home.join("shared").to_string_lossy().into_owned(),
        ),
    ]);
    let registry = zai_registry(env, endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert!(rows.is_empty());
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn zai_env_key_priority_cleaning_region_and_request_shape() {
    let home = temp_dir();
    let fixture = start_fixture(success_route);
    let mut env = env_with_key(&home, "zai-primary");
    env.insert(String::from("GLM_API_KEY"), String::from("glm-secondary"));
    env.insert(String::from("ZAI_API_REGION"), String::from("cn"));
    let registry = zai_registry(env, endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["region"], json!("bigmodel-cn"));
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["windows"][3]["currency"], json!("CNY"));
    let requests = fixture.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .all(|request| request.headers.get("authorization")
                == Some(&String::from("Bearer zai-primary")))
    );
}

fn write_zcode_start_install(home: &std::path::Path) {
    let zcode = home.join(".zcode/v2");
    std::fs::create_dir_all(&zcode).unwrap();
    std::fs::write(
        zcode.join("setting.json"),
        json!({
            "providerFamilyDomain":"zai",
            "providerFamilyConnectionSelections":{"zai":{"kind":"start-plan"}},
            "modelProviderFamilySelectedKeys":{"zai":"coding-plan:builtin:zai-start-plan"}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(zcode.join("config.json"), json!({
        "provider":{"builtin:zai-start-plan":{"enabled":true,"options":{"apiKey":"mirror-jwt","baseURL":"https://zcode.z.ai/api/v1/zcode-plan/anthropic"}}}
    }).to_string()).unwrap();
    std::fs::write(zcode.join("telemetry-state.json"), r#"{"deviceMid":"dm"}"#).unwrap();
}

#[tokio::test]
async fn zai_zcode_start_discovery_queries_billing_as_app_owned_oauth_lane() {
    let home = temp_dir();
    write_zcode_start_install(&home);
    let fixture = start_fixture(|path| {
        if path == "/zcode-balance" {
            (200, r#"{"code":0,"data":{"plans":[{"plan_id":"zcode-v3-x","name":"ZCode Start Plan","status":"active","entitlements":[{"entitlement_id":"e1","period":"daily"}]}],"balances":[{"entitlement_id":"e1","plan_id":"zcode-v3-x","show_name":"GLM-5.3","total_units":100,"used_units":10,"remaining_units":90,"period_end":"1786668792"}]}}"#.into(), None)
        } else {
            (404, "{}".into(), None)
        }
    });
    let env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            home.join("shared").to_string_lossy().into_owned(),
        ),
    ]);
    let registry = zai_registry(env, endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["source"], json!("oauth"));
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    assert_eq!(rows[0]["accountLabel"], json!("ZCode Start Plan"));
    assert_eq!(rows[0]["windows"][0]["kind"], json!("daily"));
    assert_eq!(rows[0]["windows"][0]["usedPercent"], json!(10));
    assert_eq!(rows[0]["windows"][0]["windowMinutes"], json!(1440));
    assert_eq!(
        rows[0]["windows"][0]["resetsAt"],
        json!("2026-08-14T00:53:12.000Z")
    );
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/zcode-balance");
    assert_eq!(
        requests[0].headers.get("authorization"),
        Some(&String::from("Bearer mirror-jwt"))
    );
    assert_eq!(
        requests[0].headers.get("x-device-mid"),
        Some(&String::from("dm"))
    );
    assert!(!serde_json::to_string(&rows).unwrap().contains("mirror-jwt"));
}

#[tokio::test]
async fn zai_http_and_business_errors_are_classified_and_retry_after_is_reported() {
    for (status, body, expected) in [
        (401, "{}", "unauthorized"),
        (403, "{}", "unauthorized"),
        (429, "{}", "sourceRateLimited"),
        (500, "{}", "unavailable"),
        (200, r#"{"code":401,"msg":"token expired"}"#, "unauthorized"),
    ] {
        let home = temp_dir();
        let fixture = start_fixture(move |_| (status, body.to_string(), Some(String::from("2"))));
        let registry = zai_registry(env_with_key(&home, "zai-secret"), endpoints(&fixture));
        let (rows, reports) = fetch_rows(&registry, json!({})).await;
        assert_eq!(rows[0]["status"], json!(expected), "status {status}");
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
        if status == 429 {
            assert!(reports.lock().unwrap().iter().any(|value| *value >= 1900.0));
        }
    }
}

#[tokio::test]
async fn zai_cancelled_probe_does_not_network_and_reports_unavailable() {
    let home = temp_dir();
    let fixture = start_fixture(success_route);
    let registry = zai_registry(env_with_key(&home, "zai-secret"), endpoints(&fixture));
    let reports = Arc::new(Mutex::new(Vec::new()));
    let cancel = CancellationToken::default();
    cancel.cancel();
    let outcome =
        registry("zai").unwrap()(dispatch_request(json!({})), probe_context(cancel, reports)).await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert!(rows.is_empty());
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn zai_fetch_deadline_degrades_to_unavailable() {
    let home = temp_dir();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            thread::spawn(move || {
                let _request = read_request(&mut stream);
                thread::sleep(Duration::from_millis(150));
                write_response(&mut stream, 200, "{}", None);
            });
        }
    });
    let endpoints = ZaiEndpoints {
        global_base: base.clone(),
        bigmodel_base: base.clone(),
        zcode_balance_url: format!("{base}/zcode"),
    };
    let registry = zai_registry_with_timeout(env_with_key(&home, "zai-secret"), endpoints, 30);
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn zai_spend_store_records_positive_deltas_only() {
    let home = temp_dir();
    let totals = Arc::new(Mutex::new(vec!["100", "150", "120"]));
    let fixture_totals = totals.clone();
    let fixture = start_fixture(move |path| {
        if path == "/api/biz/account/query-customer-account-report" {
            let total = fixture_totals.lock().unwrap().remove(0);
            (
                200,
                format!(
                    r#"{{"code":200,"data":{{"availableBalance":"5.00","totalSpendAmount":"{total}"}}}}"#
                ),
                None,
            )
        } else if path == "/api/monitor/usage/quota/limit" {
            (200, r#"{"code":200,"data":{"limits":[]}}"#.into(), None)
        } else {
            (404, "{}".into(), None)
        }
    });
    let registry = zai_registry(env_with_key(&home, "zai-secret"), endpoints(&fixture));
    let (first, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(first[0]["balance"]["todaySpend"], json!(0));
    let (second, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(second[0]["balance"]["todaySpend"], json!(50));
    let (refunded, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(refunded[0]["balance"]["todaySpend"], json!(50));
    let store = std::fs::read_to_string(home.join("shared/zai-balance.json")).unwrap();
    assert!(store.contains("dailySpend"));
    assert!(!store.contains("zai-secret"));
}

fn base64url_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let a = u32::from(chunk[0]);
        let b = u32::from(*chunk.get(1).unwrap_or(&0));
        let c = u32::from(*chunk.get(2).unwrap_or(&0));
        let value = (a << 16) | (b << 8) | c;
        out.push(TABLE[(value >> 18) as usize & 63] as char);
        out.push(TABLE[(value >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(value >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[value as usize & 63] as char);
        }
    }
    out
}

fn zcode_encrypted(secret: &str, plain: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    let unbound = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &digest).unwrap();
    let key = ring::aead::LessSafeKey::new(unbound);
    let nonce = [7u8; 12];
    let mut sealed = plain.as_bytes().to_vec();
    let tag = key
        .seal_in_place_separate_tag(
            ring::aead::Nonce::assume_unique_for_key(nonce),
            ring::aead::Aad::empty(),
            &mut sealed,
        )
        .unwrap();
    format!(
        "enc:v1:{}.{}.{}",
        base64url_encode(&nonce),
        base64url_encode(tag.as_ref()),
        base64url_encode(&sealed)
    )
}

#[tokio::test]
async fn zai_zcode_live_encrypted_billing_jwt_outranks_plaintext_mirror() {
    let home = temp_dir();
    write_zcode_start_install(&home);
    let secret = "fixture-zcode-secret";
    std::fs::write(
        home.join(".zcode/v2/credentials.json"),
        json!({"zcodejwttoken": zcode_encrypted(secret, "live-jwt")}).to_string(),
    )
    .unwrap();
    let fixture = start_fixture(|path| {
        if path == "/zcode-balance" {
            (
                200,
                r#"{"code":0,"data":{"plans":[],"balances":[]}}"#.into(),
                None,
            )
        } else {
            (404, "{}".into(), None)
        }
    });
    let env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            home.join("shared").to_string_lossy().into_owned(),
        ),
        (
            String::from("ZCODE_CREDENTIAL_SECRET"),
            String::from(secret),
        ),
    ]);
    let registry = zai_registry(env, endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert_eq!(rows[0]["source"], json!("oauth"));
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].headers.get("authorization"),
        Some(&String::from("Bearer live-jwt"))
    );
    assert!(!serde_json::to_string(&rows).unwrap().contains("live-jwt"));
}

fn write_zcode_coding_install(home: &std::path::Path) {
    let zcode = home.join(".zcode/v2");
    std::fs::create_dir_all(&zcode).unwrap();
    std::fs::write(
        zcode.join("setting.json"),
        json!({
            "providerFamilyDomain":"zai",
            "providerFamilyConnectionSelections":{"zai":{"kind":"individual-coding-plan"}},
            "modelProviderFamilySelectedKeys":{"zai":"coding-plan:builtin:zai-coding-plan"}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(zcode.join("config.json"), json!({
        "provider":{"builtin:zai-coding-plan":{"enabled":true,"options":{"apiKey":"coding-mirror","baseURL":"https://api.z.ai/api/anthropic"}}}
    }).to_string()).unwrap();
    std::fs::write(zcode.join("telemetry-state.json"), r#"{"deviceMid":"dm"}"#).unwrap();
}

#[tokio::test]
async fn zai_coding_discovery_queries_console_quota_and_start_billing() {
    let home = temp_dir();
    write_zcode_coding_install(&home);
    let fixture = start_fixture(|path| {
        if path == "/api/monitor/usage/quota/limit" {
            (200, r#"{"code":200,"data":{"planName":"GLM Coding Pro","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":10}]}}"#.into(), None)
        } else if path == "/api/biz/subscription/list" {
            (200, r#"{"code":200,"data":[]}"#.into(), None)
        } else if path == "/zcode-balance" {
            (
                200,
                r#"{"code":0,"data":{"plans":[],"balances":[]}}"#.into(),
                None,
            )
        } else {
            (404, "{}".into(), None)
        }
    });
    let env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            home.join("shared").to_string_lossy().into_owned(),
        ),
    ]);
    let registry = zai_registry(env, endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["source"], json!("oauth"));
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    assert_eq!(rows[0]["accountLabel"], json!("GLM Coding Pro"));
    assert_eq!(rows[0]["windows"][0]["kind"], json!("session"));
    let requests = fixture.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .any(|request| request.path == "/api/monitor/usage/quota/limit")
    );
    assert!(
        requests
            .iter()
            .any(|request| request.path == "/api/biz/subscription/list")
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path == "/zcode-balance"),
        "no billing credential exists in this fixture"
    );
    assert!(
        requests
            .iter()
            .all(|request| request.headers.get("authorization")
                == Some(&String::from("Bearer coding-mirror")))
    );
}

#[tokio::test]
async fn zai_global_fetch_transport_follows_redirect_and_ignores_proxy_env() {
    let home = temp_dir();
    let fixture = start_fixture(|path| {
        if path == "/redirected" {
            (200, r#"{"code":200,"data":{"limits":[]}}"#.into(), None)
        } else if path == "/api/monitor/usage/quota/limit" {
            (302, String::new(), None)
        } else if path == "/api/biz/account/query-customer-account-report" {
            (
                200,
                r#"{"code":200,"data":{"availableBalance":"1","totalSpendAmount":"1"}}"#.into(),
                None,
            )
        } else {
            (404, "{}".into(), None)
        }
    });
    let proxy = start_fixture(|_| (500, "{}".into(), None));
    let mut env = env_with_key(&home, "zai-secret");
    env.insert(String::from("HTTP_PROXY"), proxy.base.clone());
    env.insert(String::from("HTTPS_PROXY"), proxy.base.clone());
    let registry = zai_registry(env, endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(proxy.requests.lock().unwrap().len(), 0);
    assert!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path == "/redirected")
    );
}

#[tokio::test]
async fn zai_production_registry_dispatches_zai_and_other_providers_are_dispatched() {
    let registry = production_registry();
    assert!(registry("zai").is_some());
    assert!(registry("claude").is_some());
}

#[tokio::test]
async fn zai_runtime_publishes_row_and_never_leaks_secret() {
    let home = temp_dir();
    let fixture = start_fixture(success_route);
    let registry = zai_registry(env_with_key(&home, "zai-secret"), endpoints(&fixture));
    let config = config_from_agent(true, "zai,claude", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    let snapshot = handle.current_snapshot();
    let rows = snapshot["providers"].as_array().unwrap();
    let zai = rows
        .iter()
        .find(|row| row["provider"] == json!("zai"))
        .unwrap();
    let claude = rows
        .iter()
        .find(|row| row["provider"] == json!("claude"))
        .unwrap();
    assert_eq!(zai["status"], json!("ok"));
    assert_eq!(claude["status"], json!("notConfigured"));
    let wire = snapshot.to_string();
    assert!(!wire.contains("zai-secret"));
    handle.stop();
}

#[tokio::test]
async fn zai_complete_pass_retires_previous_rows_and_scoped_pass_does_not() {
    let home = temp_dir();
    let fixture = start_fixture(success_route);
    let registry = zai_registry(env_with_key(&home, "zai-secret"), endpoints(&fixture));
    let key = rows_key_for_test("zai-secret");
    let previous = json!({"previousLimits":{"providers":[
        {"provider":"zai","accountKey":key,"status":"ok","windows":[{"kind":"session"}]},
        {"provider":"zai","accountKey":"sha256:gone","status":"ok","windows":[{"kind":"session"}]}
    ]}});
    let (rows, _) = fetch_rows(&registry, previous).await;
    assert!(
        rows.iter()
            .any(|row| row["accountKey"] == json!(key) && row.get("removed") != Some(&json!(true)))
    );
    assert!(
        rows.iter()
            .any(|row| row["accountKey"] == json!("sha256:gone") && row["removed"] == json!(true))
    );

    let scoped = json!({"limitRefreshScope":{"provider":"zai","accountKey":key},"previousLimits":{"providers":[
        {"provider":"zai","accountKey":key,"status":"ok","windows":[{"kind":"session"}]},
        {"provider":"zai","accountKey":"sha256:gone","status":"ok","windows":[{"kind":"session"}]}
    ]}});
    let (scoped_rows, _) = fetch_rows(&registry, scoped).await;
    assert!(
        !scoped_rows
            .iter()
            .any(|row| row.get("removed") == Some(&json!(true)))
    );
}

#[tokio::test]
async fn zai_distinct_environment_and_discovery_answer_as_serial_account_lanes() {
    let home = temp_dir();
    write_zcode_coding_install(&home);
    let fixture = start_fixture(|path| {
        if path == "/api/monitor/usage/quota/limit" {
            (200, r#"{"code":200,"data":{"planName":"GLM Coding Pro","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":10}]}}"#.into(), None)
        } else if path == "/api/biz/subscription/list" {
            (200, r#"{"code":200,"data":[]}"#.into(), None)
        } else if path == "/api/biz/account/query-customer-account-report" {
            (
                200,
                r#"{"code":200,"data":{"availableBalance":"2","totalSpendAmount":"2"}}"#.into(),
                None,
            )
        } else {
            (404, "{}".into(), None)
        }
    });
    let registry = zai_registry(env_with_key(&home, "console-key"), endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    assert_eq!(rows[0]["source"], json!("oauth"));
    assert_eq!(rows[0]["windows"].as_array().unwrap().len(), 1);
    assert_eq!(
        rows[0]["accountKey"],
        json!(rows_key_for_test("coding-mirror"))
    );
    assert_eq!(rows[1]["sourceDetail"], json!(""));
    assert_eq!(rows[1]["source"], json!("api"));
    assert_eq!(rows[1]["windows"].as_array().unwrap().len(), 2);
    assert_eq!(
        rows[1]["accountKey"],
        json!(rows_key_for_test("console-key"))
    );
    assert!(rows.iter().all(|row| row["status"] == json!("ok")));
    let requests = fixture.requests.lock().unwrap();
    let mirror_quota = requests
        .iter()
        .filter(|request| {
            request.path == "/api/monitor/usage/quota/limit"
                && request.headers.get("authorization")
                    == Some(&String::from("Bearer coding-mirror"))
        })
        .count();
    let console_quota = requests
        .iter()
        .filter(|request| {
            request.path == "/api/monitor/usage/quota/limit"
                && request.headers.get("authorization") == Some(&String::from("Bearer console-key"))
        })
        .count();
    assert_eq!(
        mirror_quota, 1,
        "accountSlotSaved keeps the ZCode plan lane out of the environment row"
    );
    assert_eq!(console_quota, 1);
}

#[tokio::test]
async fn zai_matching_environment_credential_combines_into_one_app_row() {
    let home = temp_dir();
    write_zcode_coding_install(&home);
    let fixture = start_fixture(|path| {
        if path == "/api/monitor/usage/quota/limit" {
            (200, r#"{"code":200,"data":{"planName":"GLM Coding Pro","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":10}]}}"#.into(), None)
        } else if path == "/api/biz/subscription/list" {
            (200, r#"{"code":200,"data":[]}"#.into(), None)
        } else if path == "/api/biz/account/query-customer-account-report" {
            (
                200,
                r#"{"code":200,"data":{"availableBalance":"2","totalSpendAmount":"2"}}"#.into(),
                None,
            )
        } else {
            (404, "{}".into(), None)
        }
    });
    let registry = zai_registry(env_with_key(&home, "coding-mirror"), endpoints(&fixture));
    let (rows, _) = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sourceDetail"], json!("app"));
    assert_eq!(rows[0]["source"], json!("api"));
    assert_eq!(rows[0]["windows"].as_array().unwrap().len(), 2);
    assert_eq!(
        rows[0]["accountKey"],
        json!(rows_key_for_test("coding-mirror"))
    );
    assert_eq!(rows[0]["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap();
    let quota = requests
        .iter()
        .filter(|request| request.path == "/api/monitor/usage/quota/limit")
        .count();
    assert_eq!(
        quota, 1,
        "the duplicate environment owner reuses the combined successful answer"
    );
}

#[tokio::test]
async fn zai_discovery_credential_failure_preserves_previous_app_rows() {
    let home = temp_dir();
    write_zcode_coding_install(&home);
    let secret = "fixture-zcode-secret";
    std::fs::write(
        home.join(".zcode/v2/credentials.json"),
        json!({"oauth:zai:user_info": zcode_encrypted(secret, r#"{"user_id":"user-1"}"#)})
            .to_string(),
    )
    .unwrap();
    let fixture = start_fixture(success_route);
    let mut env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            home.join("shared").to_string_lossy().into_owned(),
        ),
        (
            String::from("ZCODE_CREDENTIAL_SECRET"),
            String::from(secret),
        ),
    ]);
    env.insert(String::from("ZAI_API_KEY"), String::new());
    let registry = zai_registry(env, endpoints(&fixture));
    let previous = json!({"previousLimits":{"providers":[
        {"provider":"zai","accountKey":"sha256:app-held","sourceDetail":"app","status":"ok","windows":[{"kind":"daily"}]},
        {"provider":"zai","accountKey":"sha256:manual-held","status":"ok","windows":[{"kind":"session"}]}
    ]}});
    let (rows, _) = fetch_rows(&registry, previous).await;
    assert!(
        !rows
            .iter()
            .any(|row| row["accountKey"] == json!("sha256:app-held"))
    );
    assert!(rows.iter().any(
        |row| row["accountKey"] == json!("sha256:manual-held") && row["removed"] == json!(true)
    ));
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);
}

#[test]
fn zai_account_slot_job_count_matches_discovery_overlap() {
    let home = temp_dir();
    write_zcode_coding_install(&home);
    let distinct = env_with_key(&home, "console-key");
    assert_eq!(
        headless_account_slot_jobs("zai", &json!({}), &distinct),
        2,
        "distinct environment key and ZCode discovery are two serial lanes"
    );
    let combined = env_with_key(&home, "coding-mirror");
    assert_eq!(
        headless_account_slot_jobs("zai", &json!({}), &combined),
        2,
        "JS slotAccounts counts both serial lanes even when credentials match"
    );
    let bare = env_with_key(&home, "");
    assert_eq!(headless_account_slot_jobs("zai", &json!({}), &bare), 1);
    assert_eq!(
        headless_account_slot_jobs("claude", &json!({}), &distinct),
        1,
        "providers without discovery always run one headless job"
    );
}

#[tokio::test]
async fn zai_runtime_publishes_multi_account_providers_key_when_lanes_overlap_free() {
    let home = temp_dir();
    write_zcode_coding_install(&home);
    let fixture = start_fixture(success_route);
    let env = env_with_key(&home, "console-key");
    let registry = zai_registry(env.clone(), endpoints(&fixture));
    let config = config_from_agent(true, "zai", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime_with_env(config, Some(registry), None, env);
    handle.refresh(json!({}), "startup-once").await;
    let snapshot = handle.current_snapshot();
    assert_eq!(
        snapshot["multiAccountProviders"],
        json!(["zai"]),
        "distinct environment + discovery lanes publish the multi-account key"
    );
    let keys: Vec<&String> = snapshot.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        vec![
            "multiAccountProviders",
            "updatedAt",
            "refreshMs",
            "providers"
        ],
        "wire key order matches JS normalizeLimitsSummary"
    );
    handle.stop();
}

#[tokio::test]
async fn zai_runtime_omits_multi_account_key_for_single_lane() {
    let home = temp_dir();
    write_zcode_coding_install(&home);
    let fixture = start_fixture(success_route);
    let env = env_with_key(&home, "coding-mirror");
    let registry = zai_registry(env.clone(), endpoints(&fixture));
    let config = config_from_agent(true, "zai", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime_with_env(config, Some(registry), None, env);
    handle.refresh(json!({}), "startup-once").await;
    assert!(
        handle
            .current_snapshot()
            .get("multiAccountProviders")
            .is_none(),
        "combined single lane keeps the wire key absent"
    );
    handle.stop();
}
