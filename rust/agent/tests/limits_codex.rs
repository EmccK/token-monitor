use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{codex_registry, production_registry};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
}

struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

fn start_fixture(
    route: impl Fn(&RecordedRequest) -> (u16, String) + Send + Sync + 'static,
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
                let head = String::from_utf8_lossy(&bytes).to_string();
                let mut lines = head.split("\r\n");
                let first = lines.next().unwrap_or_default();
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if let Some((name, value)) = line.split_once(':') {
                        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
                    }
                }
                let request = RecordedRequest {
                    method,
                    path,
                    headers,
                };
                seen.lock().unwrap().push(request.clone());
                let (status, body) = route(&request);
                let reason = match status {
                    200 => "OK",
                    307 => "Temporary Redirect",
                    401 => "Unauthorized",
                    429 => "Too Many Requests",
                    500 => "Server Error",
                    _ => "Error",
                };
                let redirect = if status == 307 {
                    "location: /api/codex/usage-final\r\n"
                } else {
                    ""
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\n{redirect}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    Fixture { base, requests }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "codex-rust-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn b64url(text: &str) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in text.as_bytes().chunks(3) {
        let a = u32::from(chunk[0]);
        let b = u32::from(*chunk.get(1).unwrap_or(&0));
        let c = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (a << 16) | (b << 8) | c;
        out.push(alphabet[((n >> 18) & 63) as usize] as char);
        out.push(alphabet[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(alphabet[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(alphabet[(n & 63) as usize] as char);
        }
    }
    out
}

fn write_auth(home: &std::path::Path) {
    let payload = b64url(
        r#"{"email":"User@example.com","chatgpt_plan_type":"pro","chatgpt_account_id":"ws-1","https://api.openai.com/auth":{"chatgpt_account_is_fedramp":true}}"#,
    );
    let jwt = format!("{}.{}.sig", b64url(r#"{"alg":"none"}"#), payload);
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("auth.json"),
        json!({
            "tokens": {"access_token":"codex-secret-access","id_token":jwt,"account_id":"ws-1"}
        })
        .to_string(),
    )
    .unwrap();
}

fn codex_env(root: &std::path::Path, base: Option<&str>) -> HashMap<String, String> {
    let home = root.join("home");
    let codex_home = home.join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    if let Some(base) = base {
        std::fs::write(
            codex_home.join("config.toml"),
            format!("chatgpt_base_url = \"{base}\"\n"),
        )
        .unwrap();
    }
    let missing = root.join("missing-codex").to_string_lossy().to_string();
    HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (String::from("TOKEN_MONITOR_CODEX_COMMAND"), missing),
        (String::from("PATH"), String::from("/definitely/missing")),
    ])
}

fn usage_body() -> String {
    json!({
        "account": {"email":"user@example.com","planType":"pro"},
        "rateLimitsByLimitId": {"codex": {
            "limitId":"codex",
            "primary": {"usedPercent":25,"resetsAt":"2999-01-02T00:00:00.000Z","windowDurationMins":300},
            "secondary": {"usedPercent":70,"resetsAt":"2999-01-08T00:00:00.000Z","windowDurationMins":10080}
        }},
        "rateLimits": {"primary":{"usedPercent":25,"resetsAt":"2999-01-02T00:00:00.000Z","windowDurationMins":300},"secondary":{"usedPercent":70,"resetsAt":"2999-01-08T00:00:00.000Z","windowDurationMins":10080}}
    }).to_string()
}

fn dispatch_request(provider: &str, config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: provider.into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 10_000.0,
    }
}

fn context() -> ProbeContext {
    ProbeContext {
        report_retry_after: Arc::new(|_| {}),
        cancel: CancellationToken::default(),
    }
}

async fn rows(registry: &LimitsFetcherRegistry, provider: &str, config: Value) -> Vec<Value> {
    let ProbeOutcome::Rows(rows) =
        registry(provider).unwrap()(dispatch_request(provider, config), context()).await
    else {
        panic!("rows expected")
    };
    rows
}

#[tokio::test]
async fn oauth_success_uses_backend_paths_headers_identity_windows_and_reset_credits() {
    let fixture = start_fixture(|request| {
        if request.path == "/api/codex/usage" {
            (200, usage_body())
        } else if request.path == "/api/codex/rate-limit-reset-credits" {
            (
                200,
                String::from(
                    r#"{"available_count":2,"credits":[{"status":"available","expires_at":"2999-01-03T00:00:00.000Z"}]}"#,
                ),
            )
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("oauth");
    write_auth(&root.join("home/.codex"));
    let mut env = codex_env(&root, Some(&fixture.base));
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("oauth"));
    assert_eq!(out[0]["accountEmail"], json!("user@example.com"));
    assert_eq!(out[0]["accountLabel"], json!("Pro 200"));
    assert!(
        out[0]["accountKey"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(out[0]["windows"][0]["kind"], json!("session"));
    assert_eq!(out[0]["windows"][0]["usedPercent"], json!(25));
    assert_eq!(out[0]["windows"][1]["kind"], json!("weekly"));
    assert_eq!(out[0]["resetCredits"]["availableCount"], json!(2));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/api/codex/usage");
    assert_eq!(
        requests[0].headers["authorization"],
        "Bearer codex-secret-access"
    );
    assert_eq!(requests[0].headers["chatgpt-account-id"], "ws-1");
    assert_eq!(requests[0].headers["x-openai-fedramp"], "true");
    assert_eq!(requests[1].path, "/api/codex/rate-limit-reset-credits");
    assert_eq!(requests[1].headers["openai-beta"], "codex-1");
    assert_eq!(requests[1].headers["originator"], "Codex Desktop");
    let rendered = serde_json::to_string(&out).unwrap();
    assert!(!rendered.contains("codex-secret-access"));
}

fn write_fake_rpc(root: &std::path::Path) -> std::path::PathBuf {
    let script = root.join("codex");
    let log = root.join("rpc.log");
    let rate = r#"{"jsonrpc":"2.0","id":2,"result":{"rateLimitsByLimitId":{"codex":{"limitId":"codex","primary":{"used_percent":40,"resets_at":"2999-01-02T00:00:00.000Z","window_duration_mins":300}}}}}"#;
    let account = r#"{"jsonrpc":"2.0","id":3,"result":{"account":{"email":"rpc@example.com","planType":"pro"}}}"#;
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{}'
  case "$line" in
    *initialize*) printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{}}}}' ;;
    *rateLimits/read*) printf '%s\n' '{}' ;;
    *account/read*) printf '%s\n' '{}' ;;
  esac
done
"#,
            log.display(),
            rate,
            account
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).unwrap();
    }
    script
}

#[tokio::test]
async fn missing_oauth_auth_falls_back_to_app_server_json_rpc() {
    let root = temp_dir("rpc");
    let script = write_fake_rpc(&root);
    let mut env = codex_env(&root, None);
    env.insert(
        String::from("TOKEN_MONITOR_CODEX_COMMAND"),
        script.to_string_lossy().into_owned(),
    );
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("rpc"));
    assert_eq!(out[0]["sourceDetail"], json!("cli"));
    assert_eq!(out[0]["accountEmail"], json!("rpc@example.com"));
    assert_eq!(out[0]["windows"][0]["usedPercent"], json!(40));
    let log = std::fs::read_to_string(root.join("rpc.log")).unwrap();
    assert!(log.contains(r#""method":"initialize""#));
    assert!(log.contains(r#""name":"token-monitor""#));
    assert!(log.contains(r#""method":"initialized""#));
    assert!(log.contains(r#""method":"account/rateLimits/read""#));
    assert!(log.contains(r#""method":"account/read""#));
    assert!(log.contains(r#""refreshToken":false"#));
}

#[tokio::test]
async fn no_credentials_and_no_cli_is_not_configured_without_network() {
    let fixture = start_fixture(|_| (200, usage_body()));
    let root = temp_dir("none");
    let env = codex_env(&root, Some(&fixture.base));
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("notConfigured"));
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn oauth_429_does_not_fall_back_to_rpc() {
    let fixture = start_fixture(|_| (429, String::from("{}")));
    let root = temp_dir("limited");
    write_auth(&root.join("home/.codex"));
    let env = codex_env(&root, Some(&fixture.base));
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("sourceRateLimited"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn production_registry_dispatches_codex_and_scope_mismatch_drops_live_row() {
    let fixture = start_fixture(|request| {
        if request.path == "/api/codex/usage" {
            (200, usage_body())
        } else {
            (200, String::from(r#"{"available_count":0}"#))
        }
    });
    let root = temp_dir("production");
    write_auth(&root.join("home/.codex"));
    let env = codex_env(&root, Some(&fixture.base));
    assert!(production_registry()("codex").is_some());
    let registry = codex_registry(env);
    let out = rows(&registry, "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    let scoped = rows(&registry, "codex", json!({"limitRefreshScope":{"provider":"codex","accountKey":"sha256:not-the-live-account"}})).await;
    assert!(scoped.is_empty());
}

fn wham_usage_body() -> String {
    json!({
        "planType": "pro",
        "rateLimit": {
            "primaryWindow": {"used_percent": 11, "reset_at": "2999-01-02T00:00:00.000Z", "limit_window_seconds": 18000},
            "secondaryWindow": {"used_percent": 82, "reset_at": "2999-01-08T00:00:00.000Z", "limit_window_seconds": 604800}
        },
        "additionalRateLimits": [{
            "meteredFeature": "reviews",
            "limitName": "Reviews",
            "rateLimit": {
                "primaryWindow": {"used_percent": 33, "reset_at": "2999-01-03T00:00:00.000Z", "limit_window_seconds": 86400}
            }
        }]
    }).to_string()
}

#[tokio::test]
async fn wham_payload_normalizes_canonical_and_additional_rate_limit_windows() {
    let fixture = start_fixture(|request| {
        if request.path == "/api/codex/usage" {
            (200, wham_usage_body())
        } else {
            (200, String::from(r#"{"available_count":0}"#))
        }
    });
    let root = temp_dir("wham");
    write_auth(&root.join("home/.codex"));
    let env = codex_env(&root, Some(&fixture.base));
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["accountLabel"], json!("Pro 200"));
    let kinds = out[0]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|window| window["kind"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(kinds, vec!["session", "weekly", "daily"]);
    let session = out[0]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|window| window["kind"] == "session")
        .unwrap();
    assert_eq!(session["usedPercent"], json!(11));
    assert_eq!(session["windowMinutes"], json!(300));
    assert_eq!(session["limitId"], json!("codex"));
    let additional = out[0]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|window| window["additional"] == true)
        .unwrap();
    assert_eq!(additional["label"], json!("Reviews"));
    assert_eq!(additional["limitId"], json!("reviews"));
    assert_eq!(additional["usedPercent"], json!(33));
    assert_eq!(additional["windowMinutes"], json!(1440));
}

#[tokio::test]
async fn oauth_500_falls_back_to_rpc_but_still_enriches_reset_credits_with_oauth() {
    let fixture = start_fixture(|request| {
        if request.path == "/api/codex/usage" {
            (500, String::from("{}"))
        } else if request.path == "/api/codex/rate-limit-reset-credits" {
            (200, String::from(r#"{"available_count":4,"credits":[]}"#))
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("fallback");
    write_auth(&root.join("home/.codex"));
    let script = write_fake_rpc(&root);
    let mut env = codex_env(&root, Some(&fixture.base));
    env.insert(
        String::from("TOKEN_MONITOR_CODEX_COMMAND"),
        script.to_string_lossy().into_owned(),
    );
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("rpc"));
    assert_eq!(out[0]["resetCredits"]["availableCount"], json!(4));
    let paths = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        vec!["/api/codex/usage", "/api/codex/rate-limit-reset-credits"]
    );
}

#[tokio::test]
async fn oauth_401_uses_rpc_then_retries_oauth_once_before_accepting_rpc() {
    let usage_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let route_count = usage_count.clone();
    let fixture = start_fixture(move |request| {
        if request.path == "/api/codex/usage" {
            let count = route_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if count == 0 {
                (401, String::from("{}"))
            } else {
                (200, usage_body())
            }
        } else if request.path == "/api/codex/rate-limit-reset-credits" {
            (200, String::from(r#"{"available_count":1,"credits":[]}"#))
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("oauth-retry");
    write_auth(&root.join("home/.codex"));
    let script = write_fake_rpc(&root);
    let mut env = codex_env(&root, Some(&fixture.base));
    env.insert(
        String::from("TOKEN_MONITOR_CODEX_COMMAND"),
        script.to_string_lossy().into_owned(),
    );
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("oauth"));
    assert_eq!(usage_count.load(std::sync::atomic::Ordering::SeqCst), 2);
    let paths = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        vec![
            "/api/codex/usage",
            "/api/codex/usage",
            "/api/codex/rate-limit-reset-credits"
        ]
    );
}

#[tokio::test]
async fn relative_cli_spawn_enoent_maps_to_not_configured() {
    let root = temp_dir("enoent");
    let mut env = codex_env(&root, None);
    env.insert(
        String::from("TOKEN_MONITOR_CODEX_COMMAND"),
        String::from("codex-definitely-missing"),
    );
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("notConfigured"));
}

#[tokio::test]
async fn global_fetch_follows_redirects_without_using_proxy_env() {
    let fixture = start_fixture(|request| {
        if request.path == "/api/codex/usage" {
            (307, String::new())
        } else if request.path == "/api/codex/usage-final" {
            (200, usage_body())
        } else {
            (200, String::from(r#"{"available_count":0}"#))
        }
    });
    let root = temp_dir("redirect");
    write_auth(&root.join("home/.codex"));
    let mut env = codex_env(&root, Some(&fixture.base));
    env.insert(
        String::from("HTTPS_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    let out = rows(&codex_registry(env), "codex", json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    let paths = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        vec![
            "/api/codex/usage",
            "/api/codex/usage-final",
            "/api/codex/rate-limit-reset-credits"
        ]
    );
}

#[tokio::test]
async fn pre_cancelled_probe_is_unavailable_without_network() {
    let fixture = start_fixture(|_| (200, usage_body()));
    let root = temp_dir("cancelled");
    write_auth(&root.join("home/.codex"));
    let env = codex_env(&root, Some(&fixture.base));
    let registry = codex_registry(env);
    let cancel = CancellationToken::default();
    cancel.cancel();
    let context = ProbeContext {
        report_retry_after: Arc::new(|_| {}),
        cancel,
    };
    let ProbeOutcome::Rows(out) =
        registry("codex").unwrap()(dispatch_request("codex", json!({})), context).await
    else {
        panic!("rows expected")
    };
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert!(fixture.requests.lock().unwrap().is_empty());
}
