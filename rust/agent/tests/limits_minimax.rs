use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    MinimaxEndpoints, minimax_registry, minimax_registry_with_timeout, production_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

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

fn read_request(stream: &mut std::net::TcpStream) -> RecordedRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let head_end = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default().to_string();
    let path = first.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    while bytes.len() < head_end + content_length {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let body =
        String::from_utf8_lossy(&bytes[head_end..bytes.len().min(head_end + content_length)])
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
    headers: &[(&str, &str)],
    body: &str,
) {
    let reason = match status {
        200 => "OK",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        500 => "Server Error",
        _ => "Error",
    };
    let extra = headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect::<String>();
    let text = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(text.as_bytes());
}

fn start_fixture(
    route: impl Fn(&RecordedRequest) -> (u16, Vec<(&'static str, String)>, String)
    + Send
    + Sync
    + 'static,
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
                let req = read_request(&mut stream);
                seen.lock().unwrap().push(req.clone());
                let (status, headers, body) = route(&req);
                let owned = headers
                    .iter()
                    .map(|(k, v)| (*k, v.as_str()))
                    .collect::<Vec<_>>();
                write_response(&mut stream, status, &owned, &body);
            });
        }
    });
    Fixture { base, requests }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}

fn temp_home(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "minimax-rust-{tag}-{}-{}",
        std::process::id(),
        now_ms() as u128
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn endpoints(base: &str) -> MinimaxEndpoints {
    MinimaxEndpoints {
        api_en: format!("{base}/api-en"),
        api_cn: format!("{base}/api-cn"),
        agent_en: format!("{base}/agent-en"),
        agent_cn: format!("{base}/agent-cn"),
        platform_en: format!("{base}/platform-en"),
        platform_cn: format!("{base}/platform-cn"),
    }
}

fn env(home: &Path) -> HashMap<String, String> {
    HashMap::from([
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("PATH".into(), String::from("/usr/bin:/bin")),
    ])
}

fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "minimax".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5000.0,
    }
}

async fn rows(
    registry: &LimitsFetcherRegistry,
    config: Value,
) -> (Vec<Value>, Arc<Mutex<Vec<f64>>>) {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let r = reports.clone();
    let out = (registry("minimax").unwrap())(
        dispatch(config),
        ProbeContext {
            report_retry_after: Arc::new(move |v| r.lock().unwrap().push(v)),
            cancel: CancellationToken::default(),
        },
    )
    .await;
    match out {
        ProbeOutcome::Rows(rows) => (rows, reports),
        ProbeOutcome::Error { .. } => panic!("provider error outcome"),
    }
}

fn js_hash(parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    format!("sha256:{:x}", digest.finalize())
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let a = chunk[0] as u32;
        let b = *chunk.get(1).unwrap_or(&0) as u32;
        let c = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (a << 16) | (b << 8) | c;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        }
    }
    out
}

fn record_key(data_dir: &Path, region: &str) -> String {
    let auth = data_dir.join("auth").to_string_lossy().into_owned();
    let digest = Sha256::digest(format!("{auth}\0mcode-public").as_bytes());
    format!(
        "com.minimax.mcode.oauth.prod.{region}\0{}",
        base64url(&digest)
    )
}

fn write_mcode_store(
    home: &Path,
    region: &str,
    access_token: &str,
    expires_ms: f64,
    generation: i64,
    status: &str,
) -> PathBuf {
    let data_dir = home.join(".minimax");
    let directory = data_dir.join("auth/prod").join(region).join("mcode-public");
    std::fs::create_dir_all(&directory).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let key = record_key(&data_dir, region);
    let mut records = Map::new();
    records.insert(
        key,
        json!({
            "schemaVersion":1,
            "clientId":"mcode-public",
            "audience":"agent-backend",
            "tokenType":"Bearer",
            "accessToken":access_token,
            "refreshToken":"refresh-secret",
            "scopes":["agent.default"],
            "expiresAtMs":expires_ms,
            "generation":generation,
            "loginEpoch":"login-1"
        }),
    );
    let mut auth = Map::new();
    auth.insert("schemaVersion".into(), json!(1));
    auth.insert("records".into(), Value::Object(records));
    let auth_path = directory.join("auth.json");
    std::fs::write(
        &auth_path,
        serde_json::to_string(&Value::Object(auth)).unwrap(),
    )
    .unwrap();
    std::fs::write(
        directory.join("auth-state.json"),
        serde_json::to_string(&json!({
            "schemaVersion":2,
            "storeKind":"file",
            "clientId":"mcode-public",
            "audience":"agent-backend",
            "scopes":["agent.default"],
            "buildEnv":"prod",
            "region":region,
            "generation":generation,
            "status":status
        }))
        .unwrap(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&auth_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(
            directory.join("auth-state.json"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    data_dir
}

fn token_plan_body() -> String {
    r#"{"base_resp":{"status_code":0},"data":{"model_remains":[{"model_name":"general","current_interval_remaining_percent":75,"current_interval_status":1,"end_time":4102444800000,"current_weekly_remaining_percent":"50","current_weekly_status":1,"weekly_end_time":4102444800000}]}}"#.into()
}

fn api_success_route(req: &RecordedRequest) -> (u16, Vec<(&'static str, String)>, String) {
    if req.path.ends_with("/v1/token_plan/remains") {
        (200, vec![], token_plan_body())
    } else {
        (404, vec![], r#"{"base_resp":{"status_code":404}}"#.into())
    }
}

fn oauth_success_route(req: &RecordedRequest) -> (u16, Vec<(&'static str, String)>, String) {
    match req.path.as_str() {
        "/agent-en/matrix/api/v1/user/get_user_extra_info" => (
            200,
            vec![],
            r#"{"base_resp":{"status_code":0},"workspaces":[{"workspace_type":0,"workspace_id":"workspace-1","token_plan_tier":"7","has_token_plan":true,"op_group_id":"group-1"}]}"#.into(),
        ),
        "/agent-en/matrix/api/v1/commerce/get_membership_info" => (
            200,
            vec![],
            r#"{"base_resp":{"status_code":0},"op_credit_summary":{"total_remaining_amount":"1,234.5"},"op_group_id":"group-1"}"#.into(),
        ),
        "/platform-en/backend/account/token_plan/remains_percent" => (
            200,
            vec![],
            r#"{"base_resp":{"status_code":0},"data":{"model_remains":[{"model_name":"general","current_interval_used_percent":"40","current_interval_total_percent":"100","current_interval_status":1,"end_time":4102444800000,"current_weekly_used_percent":20,"current_weekly_total_percent":100,"current_weekly_status":1,"weekly_end_time":4102444800000}]}}"#.into(),
        ),
        "/platform-en/v1/api/openplatform/charge/combo/cycle_audio_resource_package?biz_line=2&cycle_type=3&resource_package_type=7&business=Agent&device_platform=desktop" => (
            200,
            vec![],
            r#"{"base_resp":{"status_code":0},"current_subscribe":{"curr_subscribe_combo_id":"7","current_subscribe_title":"Pro"},"current_combo_card":{"combo_id":"7","title":"Pro"}}"#.into(),
        ),
        _ => (404, vec![], r#"{"base_resp":{"status_code":404}}"#.into()),
    }
}

#[tokio::test]
async fn no_credentials_is_not_configured_and_never_networks() {
    let home = temp_home("empty");
    let fixture = start_fixture(|_| (500, vec![], String::new()));
    let (out, _) = rows(
        &minimax_registry(env(&home), endpoints(&fixture.base)),
        json!({}),
    )
    .await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["provider"], json!("minimax"));
    assert_eq!(out[0]["source"], json!("api"));
    assert_eq!(out[0]["status"], json!("notConfigured"));
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn env_key_success_normalizes_and_hides_secret() {
    let home = temp_home("api-success");
    let fixture = start_fixture(api_success_route);
    let mut env = env(&home);
    env.insert(
        "MINIMAX_CODING_API_KEY".into(),
        String::from(" \"secret-key\" "),
    );
    let (out, _) = rows(&minimax_registry(env, endpoints(&fixture.base)), json!({})).await;
    assert_eq!(
        out.len(),
        1,
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    let row = &out[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["region"], json!("en"));
    assert_eq!(row["accountLabel"], json!("Token Plan"));
    assert_eq!(
        row["accountKey"],
        json!(js_hash(&["minimax", "secret-key"]))
    );
    assert_eq!(row["windows"][0]["usedPercent"], json!(25));
    assert_eq!(row["windows"][0]["remainingPercent"], json!(75));
    assert_eq!(row["windows"][0]["windowMinutes"], json!(300));
    assert_eq!(row["windows"][1]["usedPercent"], json!(50));
    let wire = serde_json::to_string(&out).unwrap();
    assert!(!wire.contains("secret-key"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/api-en/v1/token_plan/remains");
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        "Bearer secret-key"
    );
    assert_eq!(
        requests[0].headers.get("accept").unwrap(),
        "application/json"
    );
}

#[tokio::test]
async fn explicit_key_wins_over_env_and_blank_explicit_falls_back_to_env() {
    let home = temp_home("credential-precedence");
    let fixture = start_fixture(api_success_route);
    let mut env = env(&home);
    env.insert("MINIMAX_CODING_API_KEY".into(), String::from("env-key"));
    let registry = minimax_registry(env, endpoints(&fixture.base));
    let (explicit, _) = rows(&registry, json!({"minimaxApiKey":"explicit-key"})).await;
    assert_eq!(
        explicit[0]["accountKey"],
        json!(js_hash(&["minimax", "explicit-key"]))
    );
    assert_eq!(
        fixture.requests.lock().unwrap()[0]
            .headers
            .get("authorization")
            .unwrap(),
        "Bearer explicit-key"
    );
    fixture.requests.lock().unwrap().clear();
    let (fallback, _) = rows(&registry, json!({"minimaxApiKey":"   "})).await;
    assert_eq!(
        fallback[0]["accountKey"],
        json!(js_hash(&["minimax", "env-key"]))
    );
    assert_eq!(
        fixture.requests.lock().unwrap()[0]
            .headers
            .get("authorization")
            .unwrap(),
        "Bearer env-key"
    );
}

#[tokio::test]
async fn auto_region_auth_fallback_and_memory_reorder_next_probe() {
    let home = temp_home("region-memory");
    let fixture = start_fixture(|req| {
        if req.path.starts_with("/api-en/") {
            (
                200,
                vec![],
                r#"{"base_resp":{"status_code":1004,"status_msg":"login fail"}}"#.into(),
            )
        } else if req.path.starts_with("/api-cn/") {
            (200, vec![], token_plan_body())
        } else {
            (404, vec![], String::new())
        }
    });
    let mut env = env(&home);
    env.insert("MINIMAX_CODING_API_KEY".into(), String::from("key"));
    let registry = minimax_registry(env, endpoints(&fixture.base));
    let (first, _) = rows(&registry, json!({})).await;
    assert_eq!(first[0]["status"], json!("ok"));
    assert_eq!(first[0]["region"], json!("cn"));
    let first_paths: Vec<String> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|req| req.path.clone())
        .collect();
    assert_eq!(
        first_paths,
        vec![
            String::from("/api-en/v1/token_plan/remains"),
            String::from("/api-en/v1/api/openplatform/coding_plan/remains"),
            String::from("/api-cn/v1/token_plan/remains")
        ]
    );
    fixture.requests.lock().unwrap().clear();
    let (second, _) = rows(&registry, json!({})).await;
    assert_eq!(second[0]["region"], json!("cn"));
    let second_paths: Vec<String> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|req| req.path.clone())
        .collect();
    assert_eq!(
        second_paths,
        vec![String::from("/api-cn/v1/token_plan/remains")]
    );
}

#[tokio::test]
async fn pinned_region_does_not_cross_regions() {
    let home = temp_home("pinned");
    let fixture = start_fixture(|req| {
        if req.path.starts_with("/api-cn/") {
            (401, vec![], String::new())
        } else {
            (200, vec![], token_plan_body())
        }
    });
    let mut env = env(&home);
    env.insert("MINIMAX_CODING_API_KEY".into(), String::from("key"));
    env.insert("MINIMAX_API_REGION".into(), String::from("cn"));
    let (out, _) = rows(&minimax_registry(env, endpoints(&fixture.base)), json!({})).await;
    assert_eq!(out[0]["status"], json!("unauthorized"));
    let paths: Vec<String> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|req| req.path.clone())
        .collect();
    assert!(
        paths.iter().all(|path| path.starts_with("/api-cn/")),
        "{paths:?}"
    );
}

#[tokio::test]
async fn http_business_and_body_failures_map_statuses_and_retry_after() {
    for (status, body, expected) in [
        (401, "", "unauthorized"),
        (403, "", "unauthorized"),
        (429, "", "sourceRateLimited"),
        (500, "", "unavailable"),
        (200, "not json", "unavailable"),
    ] {
        let home = temp_home(&format!("failure-{status}"));
        let fixture =
            start_fixture(move |_| (status, vec![("retry-after", "2".into())], body.to_string()));
        let mut env = env(&home);
        env.insert("MINIMAX_CODING_API_KEY".into(), String::from("top-secret"));
        let (out, reports) =
            rows(&minimax_registry(env, endpoints(&fixture.base)), json!({})).await;
        assert!(
            out.iter()
                .any(|row| row["source"] == json!("api") && row["status"] == json!(expected)),
            "{status}: {}",
            serde_json::to_string(&out).unwrap()
        );
        assert!(!serde_json::to_string(&out).unwrap().contains("top-secret"));
        if status == 429 {
            assert!(
                reports
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|v| *v >= 1900.0 && *v <= 2100.0)
            );
        }
    }
}

#[tokio::test]
async fn redirects_are_followed_and_proxy_environment_is_ignored() {
    let home = temp_home("redirect");
    let fixture = start_fixture(|req| {
        if req.path == "/api-en/v1/token_plan/remains" {
            (
                302,
                vec![("location", "/api-en/final".into())],
                String::new(),
            )
        } else if req.path == "/api-en/final" {
            (200, vec![], token_plan_body())
        } else {
            (404, vec![], String::new())
        }
    });
    let mut env = env(&home);
    env.insert("MINIMAX_CODING_API_KEY".into(), String::from("key"));
    env.insert("HTTPS_PROXY".into(), String::from("http://127.0.0.1:9"));
    env.insert("https_proxy".into(), String::from("http://127.0.0.1:9"));
    let (out, _) = rows(&minimax_registry(env, endpoints(&fixture.base)), json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    let paths: Vec<String> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|req| req.path.clone())
        .collect();
    assert_eq!(
        paths,
        vec!["/api-en/v1/token_plan/remains", "/api-en/final"]
    );
}

#[tokio::test]
async fn cancellation_before_start_makes_api_unavailable_without_network_or_secret_leak() {
    let home = temp_home("cancel");
    let fixture = start_fixture(api_success_route);
    let mut env = env(&home);
    env.insert("MINIMAX_CODING_API_KEY".into(), String::from("secret"));
    let cancel = CancellationToken::default();
    cancel.cancel();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let out = (minimax_registry(env, endpoints(&fixture.base))("minimax").unwrap())(
        dispatch(json!({})),
        ProbeContext {
            report_retry_after: Arc::new(move |v| reports.lock().unwrap().push(v)),
            cancel,
        },
    )
    .await;
    let ProbeOutcome::Rows(rows) = out else {
        panic!("rows")
    };
    assert!(
        rows.iter()
            .any(|row| row["source"] == json!("api") && row["status"] == json!("unavailable"))
    );
    assert!(!serde_json::to_string(&rows).unwrap().contains("secret"));
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn oauth_success_normalizes_plan_and_caches_plan_name() {
    let home = temp_home("oauth-success");
    write_mcode_store(
        &home,
        "en",
        "access-secret",
        now_ms() + 3_600_000.0,
        1,
        "authenticated",
    );
    let fixture = start_fixture(oauth_success_route);
    let registry = minimax_registry(env(&home), endpoints(&fixture.base));
    let (out, _) = rows(&registry, json!({})).await;
    assert_eq!(
        out.len(),
        1,
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    let row = &out[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("oauth"));
    assert_eq!(row["region"], json!("en"));
    assert_eq!(row["accountLabel"], json!("MiniMax Code"));
    assert_eq!(row["planLabel"], json!("Pro"));
    assert_eq!(
        row["accountKey"],
        json!(js_hash(&["minimax", "code:en:group-1"]))
    );
    assert_eq!(row["windows"][0]["remaining"], json!(1234.5));
    assert_eq!(row["windows"][1]["usedPercent"], json!(40));
    assert_eq!(row["windows"][2]["usedPercent"], json!(20));
    let wire = serde_json::to_string(&out).unwrap();
    assert!(!wire.contains("access-secret") && !wire.contains("refresh-secret"));
    {
        let requests = fixture.requests.lock().unwrap();
        let extra = requests
            .iter()
            .find(|req| req.path == "/agent-en/matrix/api/v1/user/get_user_extra_info")
            .unwrap();
        assert_eq!(extra.method, "POST");
        assert_eq!(extra.body, "{}");
        assert_eq!(
            extra.headers.get("authorization").unwrap(),
            "Bearer access-secret"
        );
        assert_eq!(extra.headers.get("accept").unwrap(), "application/json");
        let membership = requests
            .iter()
            .find(|req| req.path == "/agent-en/matrix/api/v1/commerce/get_membership_info")
            .unwrap();
        assert_eq!(membership.body, r#"{"workspace_id":"workspace-1"}"#);
        let plan = requests
            .iter()
            .find(|req| req.path == "/platform-en/backend/account/token_plan/remains_percent")
            .unwrap();
        assert_eq!(plan.headers.get("x-group-id").unwrap(), "group-1");
        assert_eq!(
            requests
                .iter()
                .filter(|req| req
                    .path
                    .starts_with("/platform-en/v1/api/openplatform/charge/"))
                .count(),
            1
        );
    }
    fixture.requests.lock().unwrap().clear();
    let (second, _) = rows(&registry, json!({})).await;
    assert_eq!(second[0]["planLabel"], json!("Pro"));
    assert_eq!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|req| req
                .path
                .starts_with("/platform-en/v1/api/openplatform/charge/"))
            .count(),
        0
    );
}

#[tokio::test]
async fn usable_regional_oauth_logins_fan_out_as_separate_accounts() {
    let home = temp_home("oauth-multi");
    write_mcode_store(
        &home,
        "en",
        "en-access",
        now_ms() + 3_600_000.0,
        1,
        "authenticated",
    );
    write_mcode_store(
        &home,
        "cn",
        "cn-access",
        now_ms() + 3_600_000.0,
        1,
        "authenticated",
    );
    let fixture = start_fixture(|req| {
        let region = if req.path.starts_with("/agent-cn/") || req.path.starts_with("/platform-cn/")
        {
            "cn"
        } else {
            "en"
        };
        let group = if region == "cn" {
            "group-cn"
        } else {
            "group-en"
        };
        if req
            .path
            .ends_with("/matrix/api/v1/user/get_user_extra_info")
        {
            (
                200,
                vec![],
                serde_json::to_string(&json!({
                    "base_resp":{"status_code":0},
                    "workspaces":[{"workspace_type":0,"workspace_id":"w","has_token_plan":false,"op_group_id":group}]
                }))
                .unwrap(),
            )
        } else if req
            .path
            .ends_with("/matrix/api/v1/commerce/get_membership_info")
        {
            (
                200,
                vec![],
                serde_json::to_string(&json!({
                    "base_resp":{"status_code":0},
                    "plan_name":"Free",
                    "op_group_id":group,
                    "op_credit_summary":{"total_remaining_amount":"10"}
                }))
                .unwrap(),
            )
        } else {
            (404, vec![], String::new())
        }
    });
    let (out, _) = rows(
        &minimax_registry(env(&home), endpoints(&fixture.base)),
        json!({}),
    )
    .await;
    assert_eq!(
        out.len(),
        2,
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    assert!(
        out.iter().any(|row| row["region"] == json!("en")
            && row["accountKey"] == json!(js_hash(&["minimax", "code:en:group-en"]))),
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    assert!(
        out.iter().any(|row| row["region"] == json!("cn")
            && row["accountKey"] == json!(js_hash(&["minimax", "code:cn:group-cn"]))),
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    let requests = fixture.requests.lock().unwrap();
    assert!(requests.iter().any(|req| {
        req.path.starts_with("/agent-en/")
            && req
                .headers
                .get("authorization")
                .is_some_and(|v| v == "Bearer en-access")
    }));
    assert!(requests.iter().any(|req| {
        req.path.starts_with("/agent-cn/")
            && req
                .headers
                .get("authorization")
                .is_some_and(|v| v == "Bearer cn-access")
    }));
}

#[tokio::test]
async fn scoped_oauth_refresh_returns_only_the_requested_account() {
    let home = temp_home("oauth-scope");
    write_mcode_store(
        &home,
        "en",
        "en-access",
        now_ms() + 3_600_000.0,
        1,
        "authenticated",
    );
    write_mcode_store(
        &home,
        "cn",
        "cn-access",
        now_ms() + 3_600_000.0,
        1,
        "authenticated",
    );
    let fixture = start_fixture(|req| {
        let cn = req.path.starts_with("/agent-cn/") || req.path.starts_with("/platform-cn/");
        let group = if cn { "group-cn" } else { "group-en" };
        if req
            .path
            .ends_with("/matrix/api/v1/user/get_user_extra_info")
        {
            (200, vec![], serde_json::to_string(&json!({
                "base_resp":{"status_code":0},
                "workspaces":[{"workspace_type":0,"workspace_id":"w","has_token_plan":false,"op_group_id":group}]
            })).unwrap())
        } else if req
            .path
            .ends_with("/matrix/api/v1/commerce/get_membership_info")
        {
            (
                200,
                vec![],
                serde_json::to_string(&json!({
                    "base_resp":{"status_code":0},
                    "plan_name":"Free",
                    "op_group_id":group,
                    "op_credit_summary":{"total_remaining_amount":"10"}
                }))
                .unwrap(),
            )
        } else {
            (404, vec![], String::new())
        }
    });
    let key = js_hash(&["minimax", "code:en:group-en"]);
    let (out, _) = rows(
        &minimax_registry(env(&home), endpoints(&fixture.base)),
        json!({"limitRefreshScope":{"provider":"minimax","accountKey":key}}),
    )
    .await;
    assert_eq!(
        out.len(),
        1,
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    assert_eq!(out[0]["accountKey"], json!(key));
    assert_eq!(out[0]["region"], json!("en"));
    assert_eq!(out[0]["status"], json!("ok"));
}

#[cfg(unix)]
#[tokio::test]
async fn group_readable_oauth_store_is_rejected_before_networking() {
    let home = temp_home("oauth-permissions");
    write_mcode_store(
        &home,
        "en",
        "secret-access",
        now_ms() + 3_600_000.0,
        1,
        "authenticated",
    );
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        home.join(".minimax/auth/prod/en/mcode-public/auth.json"),
        std::fs::Permissions::from_mode(0o640),
    )
    .unwrap();
    let fixture = start_fixture(|_| (500, vec![], String::new()));
    let (out, _) = rows(
        &minimax_registry(env(&home), endpoints(&fixture.base)),
        json!({}),
    )
    .await;
    assert!(
        out.iter()
            .any(|row| row["source"] == json!("oauth") && row["status"] == json!("unavailable"))
    );
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn malformed_oauth_store_is_unavailable_and_never_networks() {
    let home = temp_home("oauth-malformed");
    let directory = home.join(".minimax/auth/prod/en/mcode-public");
    std::fs::create_dir_all(&directory).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(directory.join("auth.json"), "not json").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            directory.join("auth.json"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    let fixture = start_fixture(|_| (500, vec![], String::new()));
    let (out, _) = rows(
        &minimax_registry(env(&home), endpoints(&fixture.base)),
        json!({}),
    )
    .await;
    assert!(
        out.iter()
            .any(|row| row["source"] == json!("oauth") && row["status"] == json!("unavailable"))
    );
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[cfg(unix)]
fn write_refresh_cli(bin: &Path, capture: &Path) {
    let script = format!(
        r#"#!/bin/sh
printf '%s|%s|%s|%s\n' "$*" "$MAVIS_REGION" "$MINIMAX_DATA_DIR" "$MAVIS_BUILD_ENV" > "{}"
python3 - "$MINIMAX_DATA_DIR" <<'PY'
import json, pathlib, sys, time
base = pathlib.Path(sys.argv[1])
auth_path = base / "auth" / "prod" / "en" / "mcode-public" / "auth.json"
state_path = base / "auth" / "prod" / "en" / "mcode-public" / "auth-state.json"
auth = json.loads(auth_path.read_text())
record = next(iter(auth["records"].values()))
record["accessToken"] = "renewed-access"
record["expiresAtMs"] = time.time() * 1000 + 3600000
record["generation"] = 2
auth_path.write_text(json.dumps(auth))
state = json.loads(state_path.read_text())
state["generation"] = 2
state["status"] = "authenticated"
state_path.write_text(json.dumps(state))
PY
"#,
        capture.to_string_lossy()
    );
    std::fs::write(bin.join("mcode"), script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(bin.join("mcode"), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn expired_oauth_uses_cli_refresh_with_contract_env_and_then_networks() {
    let home = temp_home("oauth-refresh");
    write_mcode_store(
        &home,
        "en",
        "expired-access",
        now_ms() - 1000.0,
        1,
        "expired",
    );
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let capture = home.join("cli-env.txt");
    write_refresh_cli(&bin, &capture);
    let fixture = start_fixture(oauth_success_route);
    let mut env = env(&home);
    env.insert(
        "PATH".into(),
        format!("{}:/usr/bin:/bin", bin.to_string_lossy()),
    );
    let (out, _) = rows(&minimax_registry(env, endpoints(&fixture.base)), json!({})).await;
    assert_eq!(
        out[0]["status"],
        json!("ok"),
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    let observed = std::fs::read_to_string(capture).unwrap();
    assert!(
        observed.starts_with("provider list --json|en|"),
        "{observed}"
    );
    assert!(observed.contains("|prod"), "{observed}");
    assert!(observed.contains(".minimax"), "{observed}");
    let requests = fixture.requests.lock().unwrap();
    assert!(requests.iter().any(|req| {
        req.headers
            .get("authorization")
            .is_some_and(|v| v == "Bearer renewed-access")
    }));
    assert!(
        !serde_json::to_string(&out)
            .unwrap()
            .contains("renewed-access")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn oauth_auth_rejection_recovers_once_through_cli_refresh() {
    let home = temp_home("oauth-reactive-refresh");
    write_mcode_store(
        &home,
        "en",
        "old-access",
        now_ms() + 3_600_000.0,
        1,
        "authenticated",
    );
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let capture = home.join("cli-env.txt");
    write_refresh_cli(&bin, &capture);
    let extra_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let route_hits = extra_hits.clone();
    let fixture = start_fixture(move |req| {
        if req.path == "/agent-en/matrix/api/v1/user/get_user_extra_info"
            && route_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
        {
            return (401, vec![], String::new());
        }
        oauth_success_route(req)
    });
    let mut env = env(&home);
    env.insert(
        "PATH".into(),
        format!("{}:/usr/bin:/bin", bin.to_string_lossy()),
    );
    let (out, _) = rows(&minimax_registry(env, endpoints(&fixture.base)), json!({})).await;
    assert_eq!(
        out[0]["status"],
        json!("ok"),
        "{}",
        serde_json::to_string_pretty(&out).unwrap()
    );
    assert_eq!(extra_hits.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(capture.exists());
    let authorizations: Vec<String> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|req| req.path == "/agent-en/matrix/api/v1/user/get_user_extra_info")
        .map(|req| {
            req.headers
                .get("authorization")
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(
        authorizations,
        vec!["Bearer old-access", "Bearer renewed-access"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_does_not_kill_started_official_cli_rotation() {
    let home = temp_home("oauth-cancel-rotation");
    write_mcode_store(
        &home,
        "en",
        "expired-access",
        now_ms() - 1000.0,
        1,
        "expired",
    );
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let pid_file = home.join("cli.pid");
    let marker = home.join("rotation-done");
    let script = format!(
        r#"#!/bin/sh
echo $$ > '{}'
python3 - "$MINIMAX_DATA_DIR" '{}' <<'PY'
import json, pathlib, sys, time
base = pathlib.Path(sys.argv[1])
time.sleep(0.25)
auth_path = base / "auth" / "prod" / "en" / "mcode-public" / "auth.json"
state_path = base / "auth" / "prod" / "en" / "mcode-public" / "auth-state.json"
auth = json.loads(auth_path.read_text())
record = next(iter(auth["records"].values()))
record["accessToken"] = "renewed-access"
record["expiresAtMs"] = time.time() * 1000 + 3600000
record["generation"] = 2
auth_path.write_text(json.dumps(auth))
state = json.loads(state_path.read_text())
state["generation"] = 2
state["status"] = "authenticated"
state_path.write_text(json.dumps(state))
pathlib.Path(sys.argv[2]).write_text("done")
PY
"#,
        pid_file.to_string_lossy(),
        marker.to_string_lossy()
    );
    std::fs::write(bin.join("mcode"), script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(bin.join("mcode"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let fixture = start_fixture(|_| (500, vec![], String::new()));
    let mut env = env(&home);
    env.insert(
        "PATH".into(),
        format!("{}:/usr/bin:/bin", bin.to_string_lossy()),
    );
    let registry = minimax_registry(env, endpoints(&fixture.base));
    let cancel = CancellationToken::default();
    let probe_cancel = cancel.clone();
    let probe = tokio::spawn(async move {
        let reports = Arc::new(Mutex::new(Vec::new()));
        (registry("minimax").unwrap())(
            dispatch(json!({})),
            ProbeContext {
                report_retry_after: Arc::new(move |v| reports.lock().unwrap().push(v)),
                cancel: probe_cancel,
            },
        )
        .await
    });
    for _ in 0..100 {
        if pid_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(pid_file.exists());
    cancel.cancel();
    let out = tokio::time::timeout(Duration::from_secs(3), probe)
        .await
        .unwrap()
        .unwrap();
    let ProbeOutcome::Rows(rows) = out else {
        panic!("rows")
    };
    assert!(rows.iter().all(|row| row["status"] != json!("ok")));
    assert!(
        marker.exists(),
        "cancelled collection killed the official rotation"
    );
    let auth =
        std::fs::read_to_string(home.join(".minimax/auth/prod/en/mcode-public/auth.json")).unwrap();
    assert!(auth.contains("renewed-access"));
}

#[tokio::test]
async fn http_deadline_is_transport_unavailable() {
    let home = temp_home("deadline");
    let fixture = start_fixture(|_req| {
        thread::sleep(Duration::from_millis(400));
        (200, vec![], token_plan_body())
    });
    let mut env = env(&home);
    env.insert("MINIMAX_CODING_API_KEY".into(), String::from("key"));
    let (out, _) = rows(
        &minimax_registry_with_timeout(env, endpoints(&fixture.base), 80),
        json!({}),
    )
    .await;
    assert!(
        out.iter()
            .any(|row| row["source"] == json!("api") && row["status"] == json!("unavailable"))
    );
}

#[test]
fn production_registry_dispatches_minimax_and_remaining_candidates_stay_missing() {
    let registry = production_registry();
    assert!(registry("minimax").is_some());
    for provider in ["typesafe", "claude", "codex", "antigravity"] {
        assert!(registry(provider).is_none(), "{provider}");
    }
}
