use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{claude_registry_with_endpoints, registry_from_env};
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
                let mut header_end = None;
                while header_end.is_none() {
                    let count = stream.read(&mut buffer).unwrap_or(0);
                    if count == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buffer[..count]);
                    header_end = bytes
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .map(|p| p + 4);
                }
                let Some(end) = header_end else {
                    return;
                };
                let head = String::from_utf8_lossy(&bytes[..end]).to_string();
                let mut lines = head.split("\r\n");
                let first = lines.next().unwrap_or_default();
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let mut headers = HashMap::new();
                let mut content_length = 0usize;
                for line in lines {
                    if let Some((name, value)) = line.split_once(':') {
                        let name = name.trim().to_ascii_lowercase();
                        if name == "content-length" {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                        headers.insert(name, value.trim().to_string());
                    }
                }
                while bytes.len() < end + content_length {
                    let count = stream.read(&mut buffer).unwrap_or(0);
                    if count == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let body =
                    String::from_utf8_lossy(&bytes[end..bytes.len().min(end + content_length)])
                        .into_owned();
                let request = RecordedRequest {
                    method,
                    path,
                    headers,
                    body,
                };
                seen.lock().unwrap().push(request.clone());
                let (status, body) = route(&request);
                let reason = match status {
                    200 => "OK",
                    400 => "Bad Request",
                    401 => "Unauthorized",
                    429 => "Too Many Requests",
                    500 => "Server Error",
                    _ => "Error",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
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
        "claude-rust-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn env_for(root: &std::path::Path) -> HashMap<String, String> {
    HashMap::from([
        (
            String::from("HOME"),
            root.join("home").to_string_lossy().into_owned(),
        ),
        (
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            root.join("shared").to_string_lossy().into_owned(),
        ),
        (String::from("PATH"), String::from("/definitely/missing")),
    ])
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
    rows_with_scope(registry, provider, config, json!({})).await
}

async fn rows_with_scope(
    registry: &LimitsFetcherRegistry,
    provider: &str,
    config: Value,
    scope: Value,
) -> Vec<Value> {
    let mut request = dispatch_request(provider, config);
    request.scope = scope;
    let ProbeOutcome::Rows(rows) = registry(provider).unwrap()(request, context()).await else {
        panic!("rows expected")
    };
    rows
}

fn registry(env: HashMap<String, String>, fixture: &Fixture) -> LimitsFetcherRegistry {
    claude_registry_with_endpoints(
        env,
        format!("{}/api/oauth/usage", fixture.base),
        format!("{}/api/oauth/profile", fixture.base),
        format!("{}/v1/oauth/token", fixture.base),
    )
}

fn usage_body() -> String {
    json!({
        "eligible": true,
        "five_hour": {"utilization": 25, "resets_at": "2999-01-02T00:00:00.000Z"},
        "seven_day": {"utilization": 70, "resets_at": "2999-01-08T00:00:00.000Z"},
        "spend": {"enabled": true, "used": {"amount_minor": 1250, "currency": "usd"}, "limit": {"amount_minor": 5000, "currency": "usd"}},
        "cedar_ember": {"grants":[{"id":"g1","label":"launch","resets_left":2,"resets_total":2,"ends_at":"2999-01-03T00:00:00.000Z"}]}
    }).to_string()
}

fn profile_body() -> String {
    json!({"account":{"uuid":"acct-1","email":"User@example.com","display_name":"User"},"organization":{"uuid":"org-1","name":"Org"}}).to_string()
}

#[tokio::test]
async fn no_credentials_is_not_configured_and_never_uses_network() {
    let fixture = start_fixture(|_| (500, String::from("{}")));
    let root = temp_dir("none");
    let registry = registry(env_for(&root), &fixture);
    let rows = rows(&registry, "claude", json!({})).await;
    assert_eq!(rows[0]["status"], "notConfigured");
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn env_token_usage_profile_headers_query_identity_balance_and_grants_match_contract() {
    let fixture = start_fixture(|request| {
        if request.path.starts_with("/api/oauth/usage") {
            (200, usage_body())
        } else if request.path == "/api/oauth/profile" {
            (200, profile_body())
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("env");
    let mut env = env_for(&root);
    env.insert(
        String::from("CLAUDE_CODE_OAUTH_TOKEN"),
        String::from("claude-secret"),
    );
    let registry = registry(env, &fixture);
    let rows = rows(&registry, "claude", json!({})).await;
    assert_eq!(rows[0]["status"], "ok");
    assert_eq!(rows[0]["source"], "oauth");
    assert_eq!(rows[0]["accountEmail"], "user@example.com");
    assert_eq!(rows[0]["windows"].as_array().unwrap().len(), 3);
    assert_eq!(rows[0]["windows"][0]["usedPercent"], 25.0);
    assert_eq!(rows[0]["windows"][2]["metric"], "spend");
    assert_eq!(rows[0]["windows"][2]["used"], 12.5);
    assert_eq!(rows[0]["windows"][2]["limit"], 50.0);
    assert_eq!(rows[0]["resetCredits"]["availableCount"], 2.0);
    assert_eq!(rows[0]["resetCredits"]["grants"][0]["label"], "launch");
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/api/oauth/usage?cedar_ember=1");
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        "Bearer claude-secret"
    );
    assert_eq!(
        requests[0].headers.get("user-agent").unwrap(),
        "claude-cli/2.1.280 (external, cli)"
    );
    assert_eq!(
        requests[0].headers.get("anthropic-beta").unwrap(),
        "oauth-2025-04-20"
    );
    assert_eq!(requests[1].path, "/api/oauth/profile");
    assert_eq!(
        requests[1].headers.get("user-agent").unwrap(),
        format!(
            "token-monitor/{} (+https://github.com/Javis603/token-monitor)",
            token_monitor_agent::hostmeta::app_version()
        )
        .as_str()
    );
}

#[tokio::test]
async fn expired_file_token_refreshes_posts_form_retries_usage_and_atomically_writes_back() {
    let attempts = Arc::new(Mutex::new(0usize));
    let attempts_route = attempts.clone();
    let fixture = start_fixture(move |request| {
        if request.path == "/v1/oauth/token" {
            (
                200,
                String::from(
                    r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":30}"#,
                ),
            )
        } else if request.path.starts_with("/api/oauth/usage") {
            let mut count = attempts_route.lock().unwrap();
            *count += 1;
            if *count == 1 {
                (401, String::from("{}"))
            } else {
                (200, usage_body())
            }
        } else if request.path == "/api/oauth/profile" {
            (200, profile_body())
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("refresh");
    let credentials_dir = root.join("home/.claude");
    std::fs::create_dir_all(&credentials_dir).unwrap();
    let file = credentials_dir.join(".credentials.json");
    std::fs::write(&file, json!({"claudeAiOauth":{"accessToken":"old-access","refreshToken":"old refresh~*+é","expiresAt":1,"subscriptionType":"pro"}}).to_string()).unwrap();
    let registry = registry(env_for(&root), &fixture);
    let rows = rows(&registry, "claude", json!({})).await;
    assert_eq!(rows[0]["status"], "ok");
    assert_eq!(rows[0]["accountLabel"], "Pro");
    let requests = fixture.requests.lock().unwrap();
    let token = requests
        .iter()
        .find(|request| request.path == "/v1/oauth/token")
        .unwrap();
    assert_eq!(token.method, "POST");
    assert_eq!(
        token.headers.get("content-type").unwrap(),
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        token.body,
        "grant_type=refresh_token&refresh_token=old+refresh%7E*%2B%C3%A9&client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e"
    );
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(written["claudeAiOauth"]["accessToken"], "new-access");
    assert_eq!(written["claudeAiOauth"]["refreshToken"], "new-refresh");
    assert!(written["claudeAiOauth"]["expiresAt"].as_f64().unwrap() >= 60_000.0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[tokio::test]
async fn usage_http_statuses_follow_fetchjson_mapping_and_skip_refresh() {
    for (http_status, expected) in [
        (400u16, "unavailable"),
        (403, "unavailable"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(move |request| {
            if request.path.starts_with("/api/oauth/usage") {
                (http_status, String::from("{}"))
            } else {
                (500, String::from("{}"))
            }
        });
        let root = temp_dir(&format!("status-{http_status}"));
        let mut env = env_for(&root);
        env.insert(
            String::from("CLAUDE_CODE_OAUTH_TOKEN"),
            String::from("status-token"),
        );
        let registry = registry(env, &fixture);
        let rows = rows(&registry, "claude", json!({})).await;
        assert_eq!(rows[0]["status"], expected, "HTTP {http_status}");
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            1,
            "HTTP {http_status} must stop before profile"
        );
        assert!(requests[0].path.starts_with("/api/oauth/usage"));
    }
}

#[tokio::test]
async fn empty_usage_window_is_real_but_null_window_is_omitted() {
    let body = json!({
        "five_hour": {},
        "seven_day": null
    })
    .to_string();
    let fixture = start_fixture(move |request| {
        if request.path.starts_with("/api/oauth/usage") {
            (200, body.clone())
        } else if request.path == "/api/oauth/profile" {
            (200, profile_body())
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("empty-window");
    let mut env = env_for(&root);
    env.insert(
        String::from("CLAUDE_CODE_OAUTH_TOKEN"),
        String::from("window-token"),
    );
    let registry = registry(env, &fixture);
    let rows = rows(&registry, "claude", json!({})).await;
    assert_eq!(rows[0]["status"], "ok");
    let windows = rows[0]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["kind"], "session");
    assert_eq!(windows[0]["usedPercent"], Value::Null);
}

#[tokio::test]
async fn ineligible_usage_stays_an_empty_success_row_without_fabricating_windows() {
    let fixture = start_fixture(|request| {
        if request.path.starts_with("/api/oauth/usage") {
            (
                200,
                String::from(r#"{"eligible":false,"ineligible_reason":"surface"}"#),
            )
        } else if request.path == "/api/oauth/profile" {
            (200, profile_body())
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("ineligible");
    let mut env = env_for(&root);
    env.insert(
        String::from("CLAUDE_CODE_OAUTH_TOKEN"),
        String::from("claude-secret"),
    );
    let registry = registry(env, &fixture);
    let rows = rows(&registry, "claude", json!({})).await;
    assert_eq!(rows[0]["status"], "ok");
    assert_eq!(rows[0]["windows"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn production_registry_dispatches_claude_and_previous_local_account_can_retire() {
    let fixture = start_fixture(|_| (500, String::from("{}")));
    let root = temp_dir("production");
    let env = env_for(&root);
    assert!(registry_from_env(env)("claude").is_some());
    let registry = registry(env_for(&root), &fixture);
    let rows = rows(
        &registry,
        "claude",
        json!({"previousLimits":{"providers":[
            {"provider":"claude","accountKey":"old-key","status":"ok","windows":[]},
            {"provider":"claude","accountKey":"web-key","source":"web","status":"ok","windows":[]},
            {"provider":"codex","accountKey":"other","status":"ok","windows":[]}
        ]}}),
    )
    .await;
    assert!(rows.iter().any(|row| row["status"] == "notConfigured"));
    assert!(
        rows.iter()
            .any(|row| row["accountKey"] == "old-key" && row["removed"] == true)
    );
    assert!(
        rows.iter()
            .any(|row| row["accountKey"] == "web-key" && row["removed"] == true)
    );
}

#[tokio::test]
async fn identity_cache_avoids_repeated_profile_and_scope_filters_exactly() {
    let fixture = start_fixture(|request| {
        if request.path.starts_with("/api/oauth/usage") {
            (200, usage_body())
        } else if request.path == "/api/oauth/profile" {
            (200, profile_body())
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("cache-scope");
    let mut env = env_for(&root);
    env.insert(
        String::from("CLAUDE_CODE_OAUTH_TOKEN"),
        String::from("cache-token"),
    );
    let registry = registry(env, &fixture);
    let first = rows(&registry, "claude", json!({})).await;
    let second = rows(&registry, "claude", json!({})).await;
    assert_eq!(first[0]["accountKey"], second[0]["accountKey"]);
    let profile_count = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.path == "/api/oauth/profile")
        .count();
    assert_eq!(profile_count, 1);

    let scoped = rows_with_scope(
        &registry,
        "claude",
        json!({}),
        json!({"provider":"claude","accountEmail":"USER@example.com"}),
    )
    .await;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["status"], "ok");
    let missing = rows_with_scope(
        &registry,
        "claude",
        json!({}),
        json!({"provider":"claude","accountEmail":"other@example.com"}),
    )
    .await;
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0]["removed"], true);
    assert_eq!(missing[0]["accountEmail"], "other@example.com");
    let managed_only = rows_with_scope(
        &registry,
        "claude",
        json!({}),
        json!({"provider":"claude","managedAccountId":"managed-1"}),
    )
    .await;
    assert!(managed_only.is_empty());
}

#[tokio::test]
async fn profile_unauthorized_refreshes_once_and_does_not_refetch_usage() {
    let profile_attempts = Arc::new(Mutex::new(0usize));
    let profile_route = profile_attempts.clone();
    let fixture = start_fixture(move |request| {
        if request.path.starts_with("/api/oauth/usage") {
            (200, usage_body())
        } else if request.path == "/api/oauth/profile" {
            let mut count = profile_route.lock().unwrap();
            *count += 1;
            if *count == 1 {
                (401, String::from("{}"))
            } else {
                (200, profile_body())
            }
        } else if request.path == "/v1/oauth/token" {
            (
                200,
                String::from(
                    r#"{"access_token":"profile-renewed","refresh_token":"rotated","expires_in":3600}"#,
                ),
            )
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("profile-refresh");
    let credentials_dir = root.join("home/.claude");
    std::fs::create_dir_all(&credentials_dir).unwrap();
    std::fs::write(
        credentials_dir.join(".credentials.json"),
        json!({"claudeAiOauth":{"accessToken":"old-access","refreshToken":"old-refresh","expiresAt":9999999999999i64}}).to_string(),
    )
    .unwrap();
    let registry = registry(env_for(&root), &fixture);
    let rows = rows(&registry, "claude", json!({})).await;
    assert_eq!(rows[0]["status"], "ok");
    let paths: Vec<String> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| {
            request
                .path
                .split('?')
                .next()
                .unwrap_or(&request.path)
                .to_string()
        })
        .collect();
    assert_eq!(
        paths,
        vec![
            "/api/oauth/usage",
            "/api/oauth/profile",
            "/v1/oauth/token",
            "/api/oauth/profile"
        ]
    );
}

#[tokio::test]
async fn fable_credits_and_reset_grant_dates_follow_wire_normalization() {
    let body = json!({
        "five_hour":{"utilization":0.99,"resets_at":"2999-01-02T03:04:05.800650+00:00"},
        "seven_day":{"utilization":12,"resets_at":null},
        "extra_usage":{"is_enabled":true,"monthly_limit":2000,"used_credits":235,"utilization":11.75,"currency":"usd","decimal_places":2},
        "limits":[{"kind":"weekly_scoped","group":"weekly","percent":1,"resets_at":"2999-01-03T00:00:00Z","scope":{"model":{"display_name":"Fable"}}}],
        "cedar_ember":{"grants":[{"id":"g","label":"promo","resets_left":1,"resets_total":1,"ends_at":"2999-01-04T00:00:00.000000+00:00"}]}
    }).to_string();
    let fixture = start_fixture(move |request| {
        if request.path.starts_with("/api/oauth/usage") {
            (200, body.clone())
        } else if request.path == "/api/oauth/profile" {
            (200, profile_body())
        } else {
            (500, String::from("{}"))
        }
    });
    let root = temp_dir("wire-normalize");
    let mut env = env_for(&root);
    env.insert(
        String::from("CLAUDE_CODE_OAUTH_TOKEN"),
        String::from("wire-token"),
    );
    let registry = registry(env, &fixture);
    let rows = rows(&registry, "claude", json!({})).await;
    assert_eq!(rows[0]["status"], "ok");
    let windows = rows[0]["windows"].as_array().unwrap();
    assert_eq!(windows[0]["usedPercent"], 0.99);
    assert_eq!(windows[0]["resetsAt"], "2999-01-02T03:04:05.800Z");
    assert_eq!(windows[1]["resetsAt"], Value::Null);
    let fable = windows
        .iter()
        .find(|window| window["label"] == "Fable")
        .unwrap();
    assert_eq!(fable["kind"], "weekly");
    let credits = windows
        .iter()
        .find(|window| window["metric"] == "spend")
        .unwrap();
    assert_eq!(credits["used"], 2.35);
    assert_eq!(credits["limit"], 20.0);
    assert_eq!(credits["usedPercent"], 11.75);
    assert_eq!(
        rows[0]["resetCredits"]["nextExpiresAt"],
        "2999-01-04T00:00:00.000Z"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cli_fallback_uses_printed_usage_with_restricted_args_after_auth_and_version() {
    let fixture = start_fixture(|_| (503, String::from("{}")));
    let root = temp_dir("cli-print");
    let cli = root.join("claude-fake");
    let log = root.join("argv.log");
    std::fs::write(
        &cli,
        format!(r#"#!/bin/sh
printf '%s\n' "$@" >> '{}'
if [ "$1" = "auth" ]; then
  printf '{{"loggedIn":true}}\n'
elif printf '%s' " $* " | grep -q -- ' --version '; then
  printf '2.1.309 (Claude Code)\n'
else
  printf 'Current session\n12%% used\nResets 6pm\nCurrent week (all models)\n34%% left\nResets Jun 19 at 6pm\nAccount: owner@example.com\nOrganization: Example Team\nPlan: Max 20x\n'
fi
"#, log.to_string_lossy()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut env = env_for(&root);
    env.insert(String::from("PATH"), String::from("/usr/bin:/bin"));
    env.insert(
        String::from("CLAUDE_CODE_OAUTH_TOKEN"),
        String::from("expired-env-token"),
    );
    env.insert(
        String::from("TOKEN_MONITOR_CLAUDE_COMMAND"),
        cli.to_string_lossy().into_owned(),
    );
    let registry = registry(env, &fixture);
    let rows = rows(&registry, "claude", json!({})).await;
    assert_eq!(
        rows[0]["status"],
        "ok",
        "{}",
        serde_json::to_string_pretty(&rows).unwrap()
    );
    assert_eq!(rows[0]["source"], "cli");
    assert_eq!(rows[0]["windows"][0]["usedPercent"], 12.0);
    assert_eq!(rows[0]["windows"][1]["remainingPercent"], 34.0);
    assert_eq!(rows[0]["accountLabel"], "Ultra");
    let argv = std::fs::read_to_string(&log).unwrap();
    assert!(argv.contains("auth\nstatus\n--json\n"), "{argv}");
    assert!(argv.contains("--strict-mcp-config\n--version\n"), "{argv}");
    assert!(
        argv.contains("--strict-mcp-config\n--tools\n\n--no-session-persistence\n-p\n--\n/usage\n"),
        "{argv}"
    );
}
