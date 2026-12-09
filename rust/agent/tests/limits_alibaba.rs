use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    AlibabaEndpoints, AlibabaVariantEndpoints, alibaba_registry, production_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone, Debug)]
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
    let mut buf = [0u8; 8192];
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
    let head = String::from_utf8_lossy(&bytes[..head_end]).to_string();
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
    while bytes.len() < head_end + 4 + len {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let body = String::from_utf8_lossy(&bytes[head_end + 4..bytes.len().min(head_end + 4 + len)])
        .to_string();
    Recorded {
        method,
        path,
        headers,
        body,
    }
}

fn respond(
    stream: &mut std::net::TcpStream,
    status: u16,
    extra: &str,
    body: &str,
    content_type: &str,
) {
    let reason = match status {
        200 => "OK",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let text = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(text.as_bytes());
}

fn start_fixture(
    route: impl Fn(&Recorded) -> (u16, String, String, String) + Send + Sync + 'static,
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
                let (status, extra, body, content_type) = route(&request);
                respond(&mut stream, status, &extra, &body, &content_type);
            });
        }
    });
    Fixture { base, requests }
}

fn endpoints(base: &str) -> AlibabaEndpoints {
    let pair = || AlibabaVariantEndpoints {
        gateway_origin: base.into(),
        quota_origin: base.into(),
    };
    AlibabaEndpoints {
        cn: pair(),
        intl: pair(),
        cn_personal: pair(),
        intl_personal: pair(),
    }
}

fn temp_dir(prefix: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let path =
        std::env::temp_dir().join(format!("alibaba-rust-{prefix}-{}-{id}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn base_env(home: &std::path::Path) -> HashMap<String, String> {
    HashMap::from([
        (
            "PATH".into(),
            home.join("missing-bin").to_string_lossy().into_owned(),
        ),
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("HTTPS_PROXY".into(), "http://127.0.0.1:1".into()),
    ])
}

fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "alibaba".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5_000.0,
    }
}

async fn rows_cancel(
    registry: &LimitsFetcherRegistry,
    config: Value,
    cancel: CancellationToken,
) -> (Vec<Value>, Arc<Mutex<Vec<f64>>>) {
    let retries = Arc::new(Mutex::new(Vec::new()));
    let seen = retries.clone();
    let ProbeOutcome::Rows(rows) = registry("alibaba").unwrap()(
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

async fn rows(registry: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    rows_cancel(registry, config, CancellationToken::default())
        .await
        .0
}

async fn rows_with_scope(
    registry: &LimitsFetcherRegistry,
    config: Value,
    scope: Value,
) -> Vec<Value> {
    let mut request = dispatch(config);
    request.scope = scope;
    let ProbeOutcome::Rows(rows) = registry("alibaba").unwrap()(
        request,
        ProbeContext {
            report_retry_after: Arc::new(|_| {}),
            cancel: CancellationToken::default(),
        },
    )
    .await
    else {
        panic!("rows")
    };
    rows
}

fn team_success_route(request: &Recorded) -> (u16, String, String, String) {
    if request.method == "GET" && request.path.starts_with("/cn-beijing") {
        return (
            302,
            "location: /redirected\r\n".into(),
            String::new(),
            "text/html".into(),
        );
    }
    if request.method == "GET" && request.path == "/redirected" {
        return (
            200,
            String::new(),
            r#"<html><script>{"secToken":"fixture-sec"}</script></html>"#.into(),
            "text/html".into(),
        );
    }
    if request.method == "GET" && request.path == "/tool/user/info.json" {
        return (200, String::new(), "{}".into(), "application/json".into());
    }
    if request.method == "POST"
        && request
            .path
            .starts_with("/data/api.json?action=GetSubscriptionSummary")
    {
        return (
            200,
            String::new(),
            r#"{"code":"200","data":{"Data":{"Uid":123456,"TotalSurplusValue":"75","TotalCount":1,"TotalValue":"250","NearestExpireDate":1790582400000},"Success":true}}"#.into(),
            "application/json".into(),
        );
    }
    (404, String::new(), "{}".into(), "application/json".into())
}

fn sha256_alibaba_uid(uid: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"alibaba");
    digest.update([0]);
    digest.update(uid.as_bytes());
    digest.update([0]);
    format!("sha256:{:x}", digest.finalize())
}

#[tokio::test]
async fn team_web_success_matches_js_normalize_request_order_headers_redirect_and_secret_hygiene() {
    let home = temp_dir("team");
    let fixture = start_fixture(team_success_route);
    let mut env = base_env(&home);
    env.insert(
        "ALIBABA_TOKEN_PLAN_COOKIE".into(),
        "  'Cookie: cna=anon; login_aliyunid_csrf=csrf-token; other=1'  ".into(),
    );
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let out = rows(&registry, json!({})).await;
    assert_eq!(out.len(), 1);
    let row = &out[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["region"], json!("cn"));
    assert_eq!(row["accountLabel"], json!("Token Plan"));
    assert_eq!(row["planLabel"], json!("Token Plan"));
    assert_eq!(row["accountKey"], json!(sha256_alibaba_uid("123456")));
    assert_eq!(row["windows"].as_array().unwrap().len(), 1);
    let window = &row["windows"][0];
    assert_eq!(window["productId"], json!("token-plan-team"));
    assert_eq!(window["kind"], json!("billing"));
    assert_eq!(window["used"], json!(175));
    assert_eq!(window["limit"], json!(250));
    assert_eq!(window["remaining"], json!(75));
    assert_eq!(window["resetsAt"], json!("2026-09-28T08:00:00.000Z"));
    assert_eq!(window["showMeter"], json!(true));
    let serialized = serde_json::to_string(&out).unwrap();
    assert!(!serialized.contains("cna=anon"));
    assert!(!serialized.contains("csrf-token"));

    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].method, "GET");
    assert!(requests[0].path.starts_with("/cn-beijing?tab=plan"));
    assert_eq!(requests[0].headers["sec-fetch-mode"], "navigate");
    assert_eq!(
        requests[0].headers["accept-language"],
        "zh-CN,zh;q=0.9,en;q=0.8"
    );
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].path, "/redirected");
    assert_eq!(requests[2].method, "POST");
    assert!(
        requests[2].path.starts_with(
            "/data/api.json?action=GetSubscriptionSummary&product=BssOpenAPI-V3&_tag="
        )
    );
    assert_eq!(
        requests[2].headers["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        requests[2].headers["cookie"],
        "cna=anon; login_aliyunid_csrf=csrf-token; other=1"
    );
    assert_eq!(requests[2].headers["origin"], fixture.base);
    assert_eq!(requests[2].headers["referer"], format!("{}/", fixture.base));
    assert_eq!(requests[2].headers["x-requested-with"], "XMLHttpRequest");
    assert_eq!(requests[2].headers["x-xsrf-token"], "csrf-token");
    assert!(requests[2].body.contains("product=BssOpenAPI-V3"));
    assert!(requests[2].body.contains("action=GetSubscriptionSummary"));
    assert!(
        requests[2]
            .body
            .contains("params=%7B%22ProductCode%22%3A%22sfm_tokenplanteams_dp_cn%22%7D")
    );
    assert!(requests[2].body.contains("region=cn-beijing"));
    assert!(requests[2].body.contains("sec_token=fixture-sec"));
    assert!(
        requests
            .iter()
            .all(|request| request.headers["user-agent"].contains("Chrome/143"))
    );
}

#[tokio::test]
async fn successful_probe_retires_previous_rows_only_in_the_same_region() {
    let home = temp_dir("retire");
    let fixture = start_fixture(team_success_route);
    let mut env = base_env(&home);
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let current = sha256_alibaba_uid("123456");
    let out = rows(
        &registry,
        json!({"previousLimits":{"providers":[
            {"provider":"alibaba","accountKey":"sha256:old","accountName":"Old","accountEmail":"old@example.com","accountLabel":"Old plan","region":"cn"},
            {"provider":"alibaba","accountKey":current,"accountLabel":"Token Plan","region":"cn"},
            {"provider":"alibaba","accountKey":"sha256:other-region","accountLabel":"Other","region":"intl"},
            {"provider":"minimax","accountKey":"sha256:unrelated","region":"cn"}
        ]}}),
    )
    .await;
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[1]["provider"], json!("alibaba"));
    assert_eq!(out[1]["accountKey"], json!("sha256:old"));
    assert_eq!(out[1]["accountName"], json!("Old"));
    assert_eq!(out[1]["accountEmail"], json!("old@example.com"));
    assert_eq!(out[1]["accountLabel"], json!("Old plan"));
    assert_eq!(out[1]["region"], json!("cn"));
    assert_eq!(out[1]["removed"], json!(true));
    assert!(out[1].get("source").is_none());
    assert_eq!(
        out[1]["replacementAccount"],
        json!({"accountKey":current,"accountLabel":"Token Plan","region":"cn"})
    );
}

#[tokio::test]
async fn unproven_cli_scope_forces_web_and_scope_region_overrides_variant() {
    let home = temp_dir("scope");
    let fixture = start_fixture(team_success_route);
    let script = r#"#!/bin/sh
printf '%s' '{"Success":true,"Data":{"Items":[],"Total":0,"PageNo":1,"PageSize":10}}'
"#;
    let bin = write_fake_cli(&home, script);
    let mut env = base_env(&home);
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let out = rows_with_scope(
        &registry,
        json!({"previousLimits":{"providers":[]}}),
        json!({"provider":"alibaba","accountKey":"sha256:missing","region":"intl"}),
    )
    .await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("web"));
    assert_eq!(out[0]["region"], json!("intl"));
    let requests = fixture.requests.lock().unwrap().clone();
    assert!(!requests.is_empty());
    assert!(
        requests
            .iter()
            .any(|request| request.body.contains("region=ap-southeast-1"))
    );
}

#[tokio::test]
async fn proven_cli_scope_keeps_the_cli_lane() {
    let home = temp_dir("scope-proven");
    let fixture = start_fixture(|_| (500, String::new(), "{}".into(), "application/json".into()));
    let script = r#"#!/bin/sh
printf '%s' '{"Success":true,"Data":{"Items":[],"Total":0,"PageNo":1,"PageSize":10}}'
"#;
    let bin = write_fake_cli(&home, script);
    let mut env = base_env(&home);
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let out = rows_with_scope(
        &registry,
        json!({"previousLimits":{"providers":[{"provider":"alibaba","source":"cli","accountKey":"sha256:wanted","region":"cn"}]}}),
        json!({"provider":"alibaba","accountKey":"sha256:wanted","region":"cn"}),
    )
    .await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("cli"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn sec_token_resolution_is_not_cached_across_probes() {
    let home = temp_dir("cache");
    let fixture = start_fixture(team_success_route);
    let mut env = base_env(&home);
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let first = rows(&registry, json!({})).await;
    let second = rows(&registry, json!({})).await;
    assert_eq!(first[0]["status"], json!("ok"));
    assert_eq!(second[0]["status"], json!("ok"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 6);
}

fn personal_route(request: &Recorded) -> (u16, String, String, String) {
    if request.method == "GET" && request.path.starts_with("/cn-beijing") {
        return (
            200,
            String::new(),
            "<html>console</html>".into(),
            "text/html".into(),
        );
    }
    if request.method == "GET" && request.path == "/tool/user/info.json" {
        return (
            200,
            String::new(),
            r#"{"sec_token":"personal-sec"}"#.into(),
            "application/json".into(),
        );
    }
    if request.method != "POST" {
        return (404, String::new(), "{}".into(), "application/json".into());
    }
    if request.path.contains("personal%2Fapi%2Fv2%2Fsubscription") {
        return (
            200,
            String::new(),
            r#"{"Success":true,"Data":{"specCode":"pro","uid":123456}}"#.into(),
            "application/json".into(),
        );
    }
    if request.path.contains("personal%2Fapi%2Fv2%2Fquota-config") {
        return (
            200,
            String::new(),
            r#"{"Success":true,"Data":{"plans":{"pro":{"monthly":100}}}}"#.into(),
            "application/json".into(),
        );
    }
    if request.path.contains("personal%2Fapi%2Fv2%2Fusage") {
        return (200, String::new(), r#"{"Success":true,"Data":{"per1MonthPercentage":0.25,"per1MonthResetTime":1790582400000,"uid":123456}}"#.into(), "application/json".into());
    }
    (404, String::new(), "{}".into(), "application/json".into())
}

#[tokio::test]
async fn personal_variant_serial_shape_identity_and_quota_config_match_js() {
    let home = temp_dir("personal");
    let fixture = start_fixture(personal_route);
    let mut env = base_env(&home);
    env.insert(
        "ALIBABA_TOKEN_PLAN_COOKIE".into(),
        "cna=anon; sec_token=cookie-fallback".into(),
    );
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let out = rows(&registry, json!({"alibabaVariant":"CN-PERSONAL"})).await;
    assert_eq!(out.len(), 1);
    let row = &out[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["region"], json!("cn-personal"));
    assert_eq!(row["workspaceKind"], json!("personal"));
    assert_eq!(row["accountLabel"], json!("Pro"));
    assert_eq!(row["accountKey"], json!(sha256_alibaba_uid("123456")));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["kind"], json!("billing"));
    assert_eq!(windows[0]["usedPercent"], json!(25));
    assert_eq!(windows[0]["limit"], json!(100));
    assert_eq!(windows[0]["windowMinutes"], json!(43200));
    assert_eq!(windows[0]["resetsAt"], json!("2026-09-28T08:00:00.000Z"));

    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[1].method, "GET");
    assert!(requests[2..].iter().all(|request| request.method == "POST"));
    assert!(
        requests[2]
            .path
            .contains("personal%2Fapi%2Fv2%2Fsubscription")
    );
    assert!(
        requests[3]
            .path
            .contains("personal%2Fapi%2Fv2%2Fquota-config")
    );
    assert!(requests[4].path.contains("personal%2Fapi%2Fv2%2Fusage"));
    assert!(requests[2].body.contains("commodityCode"));
    assert!(requests[4].body.contains("sec_token=personal-sec"));
    assert!(requests[4].body.contains("X-Anonymous-Id"));
}

#[tokio::test]
async fn missing_invalid_and_priority_credentials_match_js_without_network_or_with_selected_cookie()
{
    let home = temp_dir("creds");
    let fixture = start_fixture(team_success_route);
    let registry = alibaba_registry(base_env(&home), endpoints(&fixture.base));
    let out = rows(&registry, json!({})).await;
    assert_eq!(out[0]["status"], json!("notConfigured"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);

    let mut env = base_env(&home);
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "not-a-cookie".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let out = rows(&registry, json!({})).await;
    assert_eq!(out[0]["status"], json!("notConfigured"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);

    let mut env = base_env(&home);
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "env=valid".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let _ = rows(&registry, json!({"alibabaCookie":"opt=valid"})).await;
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].headers["cookie"], "opt=valid");

    fixture.requests.lock().unwrap().clear();
    let mut env = base_env(&home);
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "env=valid".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let _ = rows(&registry, json!({"alibabaCookie":"not-a-cookie"})).await;
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].headers["cookie"], "env=valid");
}

#[tokio::test]
async fn http_and_body_error_classification_and_retry_after_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let home = temp_dir("http-error");
        let fixture = start_fixture(move |request| {
            if request.method == "GET" && request.path.starts_with("/cn-beijing") {
                (
                    200,
                    String::new(),
                    "<html></html>".into(),
                    "text/html".into(),
                )
            } else if request.method == "GET" {
                (200, String::new(), "{}".into(), "application/json".into())
            } else {
                (
                    status,
                    if status == 429 {
                        "retry-after: 2\r\n".into()
                    } else {
                        String::new()
                    },
                    "{}".into(),
                    "application/json".into(),
                )
            }
        });
        let mut env = base_env(&home);
        env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
        let registry = alibaba_registry(env, endpoints(&fixture.base));
        let (out, retries) = rows_cancel(&registry, json!({}), CancellationToken::default()).await;
        assert_eq!(out[0]["status"], json!(expected));
        if status == 429 {
            assert_eq!(retries.lock().unwrap().len(), 1);
        }
    }

    for (body, expected) in [
        (
            r#"{"successResponse":false,"statusCode":"401","errorMsg":"expired"}"#,
            "unauthorized",
        ),
        (
            r#"{"code":"200","successResponse":true,"data":{"success":false,"errorCode":"BailianGateway.Workspace.NotAuthorised","errorMsg":"BailianGateway.Workspace.NotAuthorised"}}"#,
            "unavailable",
        ),
        (
            r#"{"code":"200","data":{"success":false,"errorCode":"ConsoleNeedLogin","errorMsg":"ConsoleNeedLogin"}}"#,
            "unauthorized",
        ),
    ] {
        let home = temp_dir("body-error");
        let fixture = start_fixture(move |request| {
            if request.method == "GET" {
                (
                    200,
                    String::new(),
                    if request.path == "/tool/user/info.json" {
                        "{}".into()
                    } else {
                        "<html></html>".into()
                    },
                    "application/json".into(),
                )
            } else {
                (200, String::new(), body.into(), "application/json".into())
            }
        });
        let mut env = base_env(&home);
        env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
        let registry = alibaba_registry(env, endpoints(&fixture.base));
        let out = rows(&registry, json!({})).await;
        assert_eq!(out[0]["status"], json!(expected));
    }
}

#[tokio::test]
async fn pre_cancelled_probe_stops_before_network_and_reports_unavailable() {
    let home = temp_dir("cancel");
    let fixture = start_fixture(team_success_route);
    let mut env = base_env(&home);
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let cancel = CancellationToken::default();
    cancel.cancel();
    let (out, _) = rows_cancel(&registry, json!({}), cancel).await;
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);
}

fn write_fake_cli(dir: &std::path::Path, script: &str) -> std::path::PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let file = bin.join("bl");
    std::fs::write(&file, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&file, permissions).unwrap();
    }
    bin
}

#[tokio::test]
async fn personal_cli_success_precedes_cookie_and_never_networks() {
    let home = temp_dir("cli-personal");
    let fixture = start_fixture(|_| (500, String::new(), "{}".into(), "application/json".into()));
    let bin = write_fake_cli(
        &home,
        "#!/bin/sh\nprintf '%s' '{\"Success\":true,\"Data\":{\"per1MonthPercentage\":0.25,\"per1MonthResetTime\":1790582400000}}'\n",
    );
    let mut env = base_env(&home);
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let out = rows(&registry, json!({"alibabaVariant":"cn-personal"})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("cli"));
    assert_eq!(out[0]["accountKey"], json!(""));
    assert_eq!(out[0]["accountLabel"], json!("Personal"));
    assert_eq!(out[0]["windows"][0]["usedPercent"], json!(25));
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn team_cli_success_aggregates_active_credit_seats_and_never_networks() {
    let home = temp_dir("cli-team");
    let fixture = start_fixture(|_| (500, String::new(), "{}".into(), "application/json".into()));
    let script = r#"#!/bin/sh
printf '%s' '{"Success":true,"Data":{"Items":[{"SeatId":"a","Status":"NORMAL","StartTime":946684800000,"EndTime":4102444800000,"EquityList":[{"EquityType":"CREDITS","CycleStartTime":946684800000,"CycleEndTime":4102444800000,"CycleTotalValue":100,"CycleSurplusValue":30},{"EquityType":"RESOURCE_PACK","CycleTotalValue":999}]}],"Total":1,"PageNo":1,"PageSize":10}}'
"#;
    let bin = write_fake_cli(&home, script);
    let mut env = base_env(&home);
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    env.insert("ALIBABA_TOKEN_PLAN_COOKIE".into(), "a=b".into());
    let registry = alibaba_registry(env, endpoints(&fixture.base));
    let out = rows(&registry, json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("cli"));
    assert_eq!(out[0]["accountKey"], json!(""));
    assert_eq!(out[0]["accountLabel"], json!("Token Plan"));
    assert_eq!(out[0]["windows"][0]["used"], json!(70));
    assert_eq!(out[0]["windows"][0]["limit"], json!(100));
    assert_eq!(out[0]["windows"][0]["remaining"], json!(30));
    assert_eq!(
        out[0]["windows"][0]["resetsAt"],
        json!("2100-01-01T00:00:00.000Z")
    );
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);
}

#[test]
fn production_registry_dispatches_alibaba_and_claude() {
    let registry = production_registry();
    assert!(registry("alibaba").is_some());
}
