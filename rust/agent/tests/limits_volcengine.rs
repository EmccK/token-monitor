use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    VolcengineEndpoints, registry_from_env, volcengine_registry_with_timeout,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone)]
struct Recorded {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

fn read_request(stream: &mut std::net::TcpStream) -> Recorded {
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
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..head_end]);
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = bytes[head_end + 4.min(bytes.len().saturating_sub(head_end))..].to_vec();
    while body.len() < len {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
    }
    body.truncate(len);
    Recorded {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    }
}

fn respond(stream: &mut std::net::TcpStream, status: u16, extra: &str, body: &str) {
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let text = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(text.as_bytes());
}

fn start_fixture(
    route: impl Fn(&Recorded) -> (u16, String, String) + Send + Sync + 'static,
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
                let (status, extra, body) = route(&request);
                respond(&mut stream, status, &extra, &body);
            });
        }
    });
    Fixture { base, requests }
}

fn endpoints(fixture: &Fixture) -> VolcengineEndpoints {
    VolcengineEndpoints {
        coding_plan_url: format!(
            "{}/?Action=GetCodingPlanUsage&Version=2024-01-01",
            fixture.base
        ),
        agent_plan_url: format!("{}/?Action=GetAFPUsage&Version=2024-01-01", fixture.base),
        ark_chat_completions_url: format!("{}/api/coding/v3/chat/completions", fixture.base),
    }
}

fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "volcengine".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5_000.0,
    }
}

async fn rows(reg: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    rows_cancel(reg, config, CancellationToken::default())
        .await
        .0
}

async fn rows_cancel(
    reg: &LimitsFetcherRegistry,
    config: Value,
    cancel: CancellationToken,
) -> (Vec<Value>, Arc<Mutex<Vec<f64>>>) {
    let retries = Arc::new(Mutex::new(Vec::new()));
    let seen = retries.clone();
    let ProbeOutcome::Rows(rows) = reg("volcengine").unwrap()(
        dispatch(config),
        ProbeContext {
            report_retry_after: Arc::new(move |ms| seen.lock().unwrap().push(ms)),
            cancel,
        },
    )
    .await
    else {
        panic!("rows")
    };
    (rows, retries)
}

fn signed_env() -> HashMap<String, String> {
    HashMap::from([
        (
            "VOLCENGINE_ACCESS_KEY_ID".into(),
            "AKLTfixture-access".into(),
        ),
        (
            "VOLCENGINE_SECRET_ACCESS_KEY".into(),
            "fixture-secret".into(),
        ),
        ("VOLCENGINE_REGION".into(), "cn-test".into()),
    ])
}

fn coding_body() -> String {
    r#"{"Result":{"PlanTier":"PLAN_TIER_pro_ai","UpdateTimestamp":1700000000,"QuotaUsage":[{"Level":"session","Percent":25,"ResetTimestamp":1700001800},{"Level":"weekly","Percent":"80"},{"Level":"monthly","Percent":10}]}}"#.into()
}

fn agent_body() -> String {
    r#"{"Result":{"PlanType":"pro","AFPFiveHour":{"Quota":100,"Used":20,"ResetTime":1700001800},"AFPDaily":{"Quota":200,"Used":50},"AFPWeekly":{"Quota":0},"AFPMonthly":{"Quota":1000,"Used":250}}}"#.into()
}

#[tokio::test]
async fn signed_credentials_probe_coding_and_agent_with_signed_post_shape() {
    let fixture = start_fixture(|request| {
        if request.path.contains("GetCodingPlanUsage") {
            (200, String::new(), coding_body())
        } else {
            (200, String::new(), agent_body())
        }
    });
    let reg = volcengine_registry_with_timeout(signed_env(), endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["accountLabel"], json!("Pro AI"));
    assert_eq!(out[0]["region"], json!("cn-test"));
    assert_eq!(out[0]["windows"][0]["productId"], json!("coding-plan"));
    assert_eq!(out[0]["windows"][0]["kind"], json!("session"));
    assert_eq!(out[0]["windows"][0]["usedPercent"], json!(25));
    assert_eq!(out[0]["windows"][1]["kind"], json!("weekly"));
    assert_eq!(out[1]["accountLabel"], json!("Agent Plan Pro"));
    assert_eq!(out[1]["windows"][0]["used"], json!(20));
    assert_eq!(out[1]["windows"][1]["kind"], json!("daily"));
    assert!(
        out.iter()
            .all(|row| row["accountKey"].as_str().unwrap().starts_with("sha256:"))
    );
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|r| r.method == "POST" && r.body.is_empty())
    );
    assert!(
        requests
            .iter()
            .all(|r| r.path.contains("Action=") && r.path.contains("Version=2024-01-01"))
    );
    for request in requests {
        assert_eq!(
            request.headers["content-type"],
            "application/x-www-form-urlencoded; charset=utf-8"
        );
        assert_eq!(
            request.headers["x-content-sha256"],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(request.headers["x-date"].ends_with('Z'));
        assert!(
            request.headers["authorization"]
                .starts_with("HMAC-SHA256 Credential=AKLTfixture-access/")
        );
        assert!(request.headers["authorization"].contains("cn-test/ark/request"));
        assert!(
            request.headers["authorization"]
                .contains("SignedHeaders=content-type;host;x-content-sha256;x-date")
        );
    }
    assert!(
        !serde_json::to_string(&out)
            .unwrap()
            .contains("fixture-secret")
    );
}

#[tokio::test]
async fn http_errors_and_agent_inheritance_rules_match_js_contract() {
    let fixture = start_fixture(|request| {
        if request.path.contains("GetCodingPlanUsage") {
            (401, String::new(), "{}".into())
        } else {
            (404, String::new(), "{}".into())
        }
    });
    let reg = volcengine_registry_with_timeout(signed_env(), endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["status"], json!("unauthorized"));
    assert_eq!(out[0]["source"], json!("api"));
    assert_eq!(out[0]["accountKey"], json!(""));

    let mut env = signed_env();
    env.insert(
        "VOLCENGINE_AGENT_ACCESS_KEY_ID".into(),
        "not-a-signed-key".into(),
    );
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert!(
        out.iter()
            .any(|row| row["accountLabel"] == json!("Agent Plan")
                && row["status"] == json!("unauthorized"))
    );
}

#[tokio::test]
async fn ark_key_success_shape_model_body_and_retry_after_reporting() {
    let fixture = start_fixture(|request| {
        assert!(request.path.starts_with("/api/coding/v3/chat/completions"));
        (429, "retry-after: 2\r\nx-ratelimit-limit-requests: 100\r\nx-ratelimit-remaining-requests: 25\r\nx-ratelimit-reset-requests: 30s\r\n".into(), "{}".into())
    });
    let env = HashMap::from([("ARK_API_KEY".into(), "ark-secret".into())]);
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let (out, retries) = rows_cancel(&reg, json!({}), CancellationToken::default()).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["accountLabel"], json!("Ark API"));
    assert_eq!(out[0]["windows"][0]["productId"], json!("ark"));
    assert_eq!(out[0]["windows"][0]["used"], json!(75));
    assert_eq!(out[0]["windows"][0]["limit"], json!(100));
    assert_eq!(out[0]["windows"][0]["remaining"], json!(25));
    assert_eq!(retries.lock().unwrap().len(), 1);
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].headers["authorization"], "Bearer ark-secret");
    let body: Value = serde_json::from_str(&requests[0].body).unwrap();
    assert_eq!(
        body,
        json!({"model":"doubao-seed-2.0-code","max_tokens":1,"messages":[{"role":"user","content":"hi"}]})
    );
    assert!(!serde_json::to_string(&out).unwrap().contains("ark-secret"));
}

#[tokio::test]
async fn bad_credentials_and_missing_binary_do_not_use_network() {
    let fixture = start_fixture(|_| (500, String::new(), "{}".into()));
    let env = HashMap::from([
        ("PATH".into(), "/definitely/missing".into()),
        ("HOME".into(), "/definitely/missing-home".into()),
    ]);
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out[0]["status"], json!("notConfigured"));
    assert!(fixture.requests.lock().unwrap().is_empty());

    let env = HashMap::from([(
        "VOLCENGINE_ACCESS_KEY_ID".into(),
        "not-a-volcengine-key".into(),
    )]);
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
}

#[cfg(unix)]
fn fake_arkcli(script: &str) -> (std::path::PathBuf, HashMap<String, String>) {
    use std::os::unix::fs::PermissionsExt;
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tm-volcengine-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("calls.log");
    let file = dir.join("arkcli");
    std::fs::write(
        &file,
        format!(
            "#!/bin/sh\nprintf '%s\n' \"$*\" >> '{}'\n{}\n",
            log.to_string_lossy(),
            script
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&file).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&file, permissions).unwrap();
    (
        log,
        HashMap::from([
            ("PATH".into(), dir.to_string_lossy().to_string()),
            (
                "HOME".into(),
                dir.join("home").to_string_lossy().to_string(),
            ),
        ]),
    )
}

#[cfg(unix)]
#[tokio::test]
async fn arkcli_success_normalizes_personal_plan_and_process_shape() {
    let script = r#"case "$*" in
"auth status --format json") printf '%s' '{"logged_in":true,"auth_method":"sso","active_profile":{"name":"work"}}' ;;
"plans get --format json --profile work") printf '%s' '{"plans":[{"key":"coding-plan","scope":"personal","status":"Effective"}]}' ;;
"usage plan --product coding-plan --format json --profile work") printf '%s' '{"viewer":{"account_id":"acct","user_id":"user","region":"cn-beijing"},"items":[{"product":"coding-plan","subscribed":true,"tier":"Pro","periods":[{"label":"5h","percent":40,"reset_at":"2026-01-01T00:00:00Z"},{"label":"monthly","total":100,"used":30}]}]}' ;;
*) exit 1 ;;
esac
exit 0
"#;
    let (log, env) = fake_arkcli(script);
    let fixture = start_fixture(|_| (500, String::new(), "{}".into()));
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["source"], json!("cli"));
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["accountLabel"], json!("Coding Plan"));
    assert_eq!(out[0]["planLabel"], json!("Pro"));
    assert_eq!(out[0]["windows"][0]["usedPercent"], json!(40));
    assert_eq!(out[0]["windows"][1]["used"], json!(30));
    assert!(fixture.requests.lock().unwrap().is_empty());
    let calls = std::fs::read_to_string(log).unwrap();
    assert!(calls.contains("auth status --format json\n"));
    assert!(calls.contains("plans get --format json --profile work\n"));
    assert!(calls.contains("usage plan --product coding-plan --format json --profile work\n"));
}

#[cfg(unix)]
#[tokio::test]
async fn arkcli_malformed_timeout_and_cancel_map_to_unavailable() {
    let (_log, env) = fake_arkcli("echo bad\nexit 0\n");
    let fixture = start_fixture(|_| (500, String::new(), "{}".into()));
    let out = rows(
        &volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000),
        json!({}),
    )
    .await;
    assert_eq!(out[0]["status"], json!("unavailable"));

    let (_log, env) = fake_arkcli("/bin/sleep 5\n");
    let cancel = CancellationToken::default();
    cancel.cancel();
    let (out, _) = rows_cancel(
        &volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000),
        json!({}),
        cancel,
    )
    .await;
    assert_eq!(out[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn signed_failure_falls_back_to_ark_after_both_openapi_lanes_settle() {
    let fixture = start_fixture(|request| {
        if request.path.contains("Action=") {
            (500, String::new(), "{}".into())
        } else {
            (
                200,
                "x-ratelimit-limit-requests: 10\r\nx-ratelimit-remaining-requests: 8\r\n".into(),
                "{}".into(),
            )
        }
    });
    let mut env = signed_env();
    env.insert("ARK_API_KEY".into(), "ark-fallback".into());
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["accountLabel"], json!("Ark API"));
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[1]["accountLabel"], json!("Agent Plan"));
    assert_eq!(out[1]["status"], json!("unavailable"));
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[2]
            .path
            .starts_with("/api/coding/v3/chat/completions")
    );
}

#[tokio::test]
async fn ark_ambiguous_zero_remaining_confirmation_and_no_cache_match_js() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let fixture = start_fixture(move |_| {
        let n = count.fetch_add(1, Ordering::Relaxed);
        let status = if n == 1 { 429 } else { 200 };
        (status, "x-ratelimit-limit-requests: 1000\r\nx-ratelimit-remaining-requests: 0\r\nx-ratelimit-reset-requests: 2h\r\n".into(), "{}".into())
    });
    let mut env = HashMap::from([("ARK_API_KEY".into(), "ark-secret".into())]);
    env.insert("HTTP_PROXY".into(), "http://127.0.0.1:1".into());
    env.insert("HTTPS_PROXY".into(), "http://127.0.0.1:1".into());
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["windows"][0]["remaining"], json!(0));
    assert_eq!(out[0]["windows"][0]["used"], json!(1000));
    assert_eq!(fixture.requests.lock().unwrap().len(), 2);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert!(out[0]["windows"].as_array().unwrap().is_empty());
    assert_eq!(fixture.requests.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn explicit_credential_priority_cleaning_malformed_body_and_precancelled_http() {
    let fixture = start_fixture(|request| {
        if request.path.contains("GetCodingPlanUsage") {
            (200, String::new(), coding_body())
        } else {
            (404, String::new(), "{}".into())
        }
    });
    let mut env = signed_env();
    env.insert("VOLCENGINE_ACCESS_KEY_ID".into(), "AKLT-env".into());
    env.insert("VOLCENGINE_SECRET_ACCESS_KEY".into(), "env-secret".into());
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(
        &reg,
        json!({
            "volcengineAccessKeyId":"  'AKLT-explicit'  ",
            "volcengineSecretAccessKey":"  \"explicit-secret\"  "
        }),
    )
    .await;
    assert_eq!(out[0]["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .all(|r| r.headers["authorization"].contains("Credential=AKLT-explicit/"))
    );
    let text = serde_json::to_string(&out).unwrap();
    assert!(!text.contains("explicit-secret") && !text.contains("env-secret"));

    let cancel = CancellationToken::default();
    cancel.cancel();
    let before = fixture.requests.lock().unwrap().len();
    let (out, _) = rows_cancel(
        &reg,
        json!({
            "volcengineAccessKeyId":"AKLT-explicit",
            "volcengineSecretAccessKey":"explicit-secret"
        }),
        cancel,
    )
    .await;
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before);

    let bad = start_fixture(|_| (200, String::new(), "not-json".into()));
    let reg = volcengine_registry_with_timeout(signed_env(), endpoints(&bad), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn ark_redirect_is_followed_without_proxy_in_global_fetch_contract() {
    let fixture = start_fixture(|request| {
        if request.path.starts_with("/api/coding/v3/chat/completions") {
            (301, "location: /final-chat\r\n".into(), String::new())
        } else {
            (
                200,
                "x-ratelimit-limit-requests: 10\r\nx-ratelimit-remaining-requests: 9\r\n".into(),
                "{}".into(),
            )
        }
    });
    let mut env = HashMap::from([("ARK_API_KEY".into(), "ark-secret".into())]);
    env.insert("HTTP_PROXY".into(), "http://127.0.0.1:1".into());
    env.insert("HTTPS_PROXY".into(), "http://127.0.0.1:1".into());
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["windows"][0]["used"], json!(1));
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].path, "/final-chat");
}

#[tokio::test]
async fn signed_http_deadline_interrupts_hung_openapi_requests() {
    let fixture = start_fixture(|_| {
        thread::sleep(Duration::from_millis(500));
        (200, String::new(), coding_body())
    });
    let reg = volcengine_registry_with_timeout(signed_env(), endpoints(&fixture), 30);
    let started = std::time::Instant::now();
    let out = rows(&reg, json!({})).await;
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert!(started.elapsed() < Duration::from_millis(450));
}

#[cfg(unix)]
fn volcengine_test_hash(parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    format!("sha256:{:x}", digest.finalize())
}

#[cfg(unix)]
#[tokio::test]
async fn arkcli_removal_rows_and_account_scoped_selection_follow_previous_identity() {
    let script = r#"case "$*" in
"auth status --format json") printf '%s' '{"logged_in":true,"auth_method":"sso"}' ;;
"plans get --format json") printf '%s' '{"plans":[{"key":"coding-plan","scope":"personal","status":"Effective"}]}' ;;
"usage plan --product coding-plan --format json") printf '%s' '{"viewer":{"account_id":"acct","user_id":"user","region":"cn-beijing"},"items":[{"product":"coding-plan","subscribed":false,"periods":[]}]}' ;;
*) exit 1 ;;
esac
exit 0
"#;
    let (_log, env) = fake_arkcli(script);
    let fixture = start_fixture(|_| (500, String::new(), "{}".into()));
    let key = volcengine_test_hash(&[
        "volcengine",
        "arkcli",
        "acct",
        "user",
        "cn-beijing",
        "coding-plan",
    ]);
    let config = json!({"previousLimits":{"providers":[{"provider":"volcengine","source":"cli","accountKey":key}]}});
    let reg = volcengine_registry_with_timeout(env, endpoints(&fixture), 2_000);
    let out = rows(&reg, config.clone()).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["removed"], json!(true));
    assert_eq!(out[0]["accountKey"], json!(key));

    let mut scoped = config.clone();
    scoped["limitRefreshScope"] = json!({"provider":"volcengine","accountKey":key});
    let out = rows(&reg, scoped).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["removed"], json!(true));

    let mut scoped = config;
    scoped["limitRefreshScope"] = json!({"provider":"volcengine","accountKey":"sha256:other"});
    let out = rows(&reg, scoped).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["source"], json!("cli"));
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert_eq!(out[0]["accountKey"], json!(""));
}

#[tokio::test]
async fn production_registry_dispatches_volcengine_and_keeps_unported_negative() {
    let reg = registry_from_env(HashMap::new());
    for id in limitproviders_rs::port::catalog_ids() {
        assert!(reg(id).is_some(), "{id} must have a production fetcher");
    }
    assert!(reg("definitely-unknown-provider").is_none());
}
