use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{grok_registry_with_timeouts, production_registry};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone)]
struct Recorded {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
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
        body,
    }
}

fn respond(stream: &mut std::net::TcpStream, status: u16, extra: &str, body: &[u8]) {
    let reason = match status {
        200 => "OK",
        307 => "Temporary Redirect",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let text = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/grpc-web+proto\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.write_all(body);
}

fn start_fixture(
    route: impl Fn(&Recorded) -> (u16, String, Vec<u8>) + Send + Sync + 'static,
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

fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80
        }
        out.push(byte);
        if value == 0 {
            return out;
        }
    }
}

fn proto_key(field: u64, wire: u64) -> Vec<u8> {
    varint((field << 3) | wire)
}
fn proto_varint_field(field: u64, value: u64) -> Vec<u8> {
    [proto_key(field, 0), varint(value)].concat()
}
fn proto_fixed32_float_field(field: u64, value: f32) -> Vec<u8> {
    [proto_key(field, 5), value.to_le_bytes().to_vec()].concat()
}
fn proto_bytes_field(field: u64, payload: &[u8]) -> Vec<u8> {
    [
        proto_key(field, 2),
        varint(payload.len() as u64),
        payload.to_vec(),
    ]
    .concat()
}
fn proto_timestamp(seconds: u64) -> Vec<u8> {
    proto_varint_field(1, seconds)
}
fn grpc_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0, 0, 0, 0, 0];
    out[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}
fn grpc_trailer(fields: &[(&str, &str)]) -> Vec<u8> {
    let payload = fields
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect::<String>();
    let mut out = vec![0x80, 0, 0, 0, 0];
    out[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload.as_bytes());
    out
}
fn billing_payload(percent: f32, start: u64, end: u64) -> Vec<u8> {
    let cycle = [
        proto_fixed32_float_field(1, percent),
        proto_bytes_field(4, &proto_timestamp(start)),
        proto_bytes_field(5, &proto_timestamp(end)),
    ]
    .concat();
    proto_bytes_field(1, &cycle)
}
fn success_body() -> Vec<u8> {
    grpc_frame(&billing_payload(42.5, 1_797_408_000, 1_800_000_000))
}

fn dispatch(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "grok".into(),
        config,
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5_000.0,
    }
}

async fn rows_cancel(
    reg: &LimitsFetcherRegistry,
    config: Value,
    cancel: CancellationToken,
) -> (Vec<Value>, Arc<Mutex<Vec<f64>>>) {
    let retries = Arc::new(Mutex::new(Vec::new()));
    let seen = retries.clone();
    let ProbeOutcome::Rows(rows) = reg("grok").unwrap()(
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

async fn rows(reg: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    rows_cancel(reg, config, CancellationToken::default())
        .await
        .0
}

fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grok-rust-{label}-{}-{}",
        std::process::id(),
        wall_unique()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
fn wall_unique() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}
fn write_auth(home: &std::path::Path, token: &str, email: &str) {
    let grok = home.join(".grok");
    std::fs::create_dir_all(&grok).unwrap();
    std::fs::write(
        grok.join("auth.json"),
        json!({
            "https://auth.x.ai::client": {"key": token, "email": email}
        })
        .to_string(),
    )
    .unwrap();
}
fn registry(env: HashMap<String, String>, fixture: &Fixture) -> LimitsFetcherRegistry {
    grok_registry_with_timeouts(env, format!("{}/grpc", fixture.base), 2_000, 2_000)
}
fn web_env(token: &str) -> HashMap<String, String> {
    HashMap::from([
        ("GROK_BEARER_TOKEN".into(), token.into()),
        (
            "HOME".into(),
            temp_dir("home").to_string_lossy().to_string(),
        ),
    ])
}

#[tokio::test]
async fn missing_or_empty_credentials_never_touch_network() {
    let fixture = start_fixture(|_| (200, String::new(), success_body()));
    for env in [
        HashMap::from([(
            "HOME".into(),
            temp_dir("missing").to_string_lossy().to_string(),
        )]),
        HashMap::from([
            (
                "HOME".into(),
                temp_dir("empty").to_string_lossy().to_string(),
            ),
            ("GROK_BEARER_TOKEN".into(), "  \"\"  ".into()),
        ]),
    ] {
        let out = rows(&registry(env, &fixture), json!({})).await;
        assert_eq!(out[0]["status"], json!("notConfigured"));
        assert!(out[0]["windows"].as_array().unwrap().is_empty());
    }
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn web_success_normalizes_protobuf_and_records_request_shape() {
    let fixture = start_fixture(|_| (200, String::new(), success_body()));
    let reg = registry(web_env(" fixture-token "), &fixture);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["provider"], json!("grok"));
    assert_eq!(out[0]["source"], json!("web"));
    assert_eq!(
        out[0]["sourceDetail"],
        json!(""),
        "raw credits-config detail is outside the wire sourceDetail enum"
    );
    assert_eq!(out[0]["accountLabel"], json!("SuperGrok"));
    assert!(
        out[0]["accountKey"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    let window = &out[0]["windows"][0];
    assert_eq!(window["kind"], json!("billing"));
    assert_eq!(window["label"], json!("Monthly"));
    assert_eq!(window["productId"], json!("grok"));
    assert!((window["usedPercent"].as_f64().unwrap() - 42.5).abs() < 0.001);
    assert_eq!(window["resetsAt"], json!("2027-01-15T08:00:00.000Z"));
    assert_eq!(window["windowMinutes"], json!(43200));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/grpc");
    assert_eq!(request.body, vec![0u8; 5]);
    assert_eq!(request.headers["authorization"], "Bearer fixture-token");
    assert_eq!(request.headers["x-xai-token-auth"], "xai-grok-cli");
    assert_eq!(
        request.headers["content-type"],
        "application/grpc-web+proto"
    );
    assert_eq!(request.headers["user-agent"], "Grok Build");
    assert_eq!(request.headers["origin"], "https://grok.com");
    assert_eq!(request.headers["referer"], "https://grok.com/?_s=usage");
    assert_eq!(request.headers["x-grpc-web"], "1");
    assert_eq!(request.headers["x-user-agent"], "connect-es/2.1.1");
}

fn base64url(data: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte))
            << (8 * (3 - chunk.len()));
        let count = if chunk.len() == 3 { 4 } else { chunk.len() + 1 };
        for index in 0..count {
            out.push(CHARS[((n >> (18 - index * 6)) & 63) as usize] as char);
        }
    }
    out
}
fn oidc_token(sub: &str, iat: u64) -> String {
    let header = base64url(br#"{"alg":"RS256"}"#);
    let payload =
        base64url(format!(r#"{{"iss":"https://auth.x.ai","sub":"{sub}","iat":{iat}}}"#).as_bytes());
    format!("{header}.{payload}.signature")
}

#[tokio::test]
async fn credential_priority_and_oidc_identity_rotation_match_js() {
    let fixture = start_fixture(|_| (200, String::new(), success_body()));
    let home = temp_dir("priority");
    write_auth(&home, "file-token", "file@example.test");
    let env = HashMap::from([
        ("HOME".into(), home.to_string_lossy().to_string()),
        ("GROK_BEARER_TOKEN".into(), "env-token".into()),
    ]);
    let reg = registry(env, &fixture);
    let out = rows(&reg, json!({"grokBearerToken":" settings-token "})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0].headers["authorization"],
        "Bearer settings-token"
    );

    let first = oidc_token("user-a", 1);
    let rotated = oidc_token("user-a", 2);
    let other = oidc_token("user-b", 1);
    let mut keys = Vec::new();
    for token in [first, rotated, other] {
        let fixture = start_fixture(|_| (200, String::new(), success_body()));
        let reg = registry(web_env(&token), &fixture);
        keys.push(
            rows(&reg, json!({})).await[0]["accountKey"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    assert_eq!(keys[0], keys[1]);
    assert_ne!(keys[0], keys[2]);
}

#[tokio::test]
async fn grpc_auth_and_http_error_mapping_are_js_shaped() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "unavailable"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(move |_| (status, "retry-after: 2\r\n".into(), Vec::new()));
        let (out, retries) = rows_cancel(
            &registry(web_env("token"), &fixture),
            json!({}),
            CancellationToken::default(),
        )
        .await;
        assert_eq!(out[0]["status"], json!(expected));
        if status == 429 {
            assert_eq!(retries.lock().unwrap().as_slice(), &[2000.0]);
        }
    }
    let fixture = start_fixture(|_| (200, String::new(), b"bad".to_vec()));
    assert_eq!(
        rows(&registry(web_env("token"), &fixture), json!({})).await[0]["status"],
        json!("unavailable")
    );

    let fixture = start_fixture(|_| {
        (
            200,
            String::new(),
            grpc_trailer(&[
                ("grpc-status", "7"),
                (
                    "grpc-message",
                    "The%20OAuth2%20access%20token%20could%20not%20be%20validated.%20[WKE=unauthenticated:bad-credentials]",
                ),
            ]),
        )
    });
    assert_eq!(
        rows(&registry(web_env("token"), &fixture), json!({})).await[0]["status"],
        json!("unauthorized")
    );
}

#[tokio::test]
async fn cancellation_timeout_and_redirect_follow_are_bounded() {
    let fixture = start_fixture(|_| (200, String::new(), success_body()));
    let cancel = CancellationToken::default();
    cancel.cancel();
    let out = rows_cancel(&registry(web_env("token"), &fixture), json!({}), cancel)
        .await
        .0;
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert!(fixture.requests.lock().unwrap().is_empty());

    let hanging = start_fixture(|_| {
        thread::sleep(Duration::from_millis(400));
        (200, String::new(), success_body())
    });
    let reg = grok_registry_with_timeouts(
        web_env("token"),
        format!("{}/grpc", hanging.base),
        40,
        2_000,
    );
    let started = std::time::Instant::now();
    assert_eq!(
        rows(&reg, json!({})).await[0]["status"],
        json!("unavailable")
    );
    assert!(started.elapsed() < Duration::from_millis(300));

    let redirect = start_fixture(|request| {
        if request.path == "/grpc" {
            (307, "location: /final\r\n".into(), Vec::new())
        } else {
            (200, String::new(), success_body())
        }
    });
    let reg = registry(web_env("token"), &redirect);
    assert_eq!(rows(&reg, json!({})).await[0]["status"], json!("ok"));
    let paths: Vec<String> = redirect
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.path.clone())
        .collect();
    assert_eq!(paths, vec!["/grpc", "/final"]);
}

#[tokio::test]
async fn auth_json_rpc_lane_precedes_web_and_cli_failure_falls_back() {
    let home = temp_dir("rpc-home");
    write_auth(&home, "file-token", "user@example.test");
    let script = home.join("fake-grok");
    std::fs::write(&script, r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *initialize*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{}}' ;;
    *x.ai/billing*) printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"billingCycle":{"billingPeriodStart":"2026-06-01T00:00:00Z","billingPeriodEnd":"2026-07-01T00:00:00Z"},"monthlyLimit":{"val":10000},"usage":{"totalUsed":{"val":6700}}}}'; exit 0 ;;
  esac
done
"#).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).unwrap();
    }
    let fixture = start_fixture(|_| (200, String::new(), success_body()));
    let env = HashMap::from([
        ("HOME".into(), home.to_string_lossy().to_string()),
        ("GROK_CLI_PATH".into(), script.to_string_lossy().to_string()),
    ]);
    let out = rows(&registry(env.clone(), &fixture), json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("rpc"));
    assert_eq!(out[0]["sourceDetail"], json!("cli"));
    assert_eq!(out[0]["accountEmail"], json!("user@example.test"));
    assert_eq!(out[0]["windows"][0]["usedPercent"], json!(67));
    assert_eq!(out[0]["windows"][0]["label"], json!("Monthly"));
    assert_eq!(out[0]["windows"][0]["windowMinutes"], json!(43200));
    assert!(
        fixture.requests.lock().unwrap().is_empty(),
        "successful RPC must not use web fallback"
    );

    let hinted_home = temp_dir("rpc-path-home");
    write_auth(&hinted_home, "file-token", "path@example.test");
    let hinted_bin = hinted_home.join(".grok/bin");
    std::fs::create_dir_all(&hinted_bin).unwrap();
    std::fs::copy(&script, hinted_bin.join("grok")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(hinted_bin.join("grok"))
            .unwrap()
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(hinted_bin.join("grok"), permissions).unwrap();
    }
    let hinted_env = HashMap::from([
        ("HOME".into(), hinted_home.to_string_lossy().to_string()),
        ("PATH".into(), "/definitely/missing".into()),
    ]);
    let hinted_out = rows(&registry(hinted_env, &fixture), json!({})).await;
    assert_eq!(
        hinted_out[0]["source"],
        json!("rpc"),
        "PATH hints must resolve ~/.grok/bin/grok through the child PATH"
    );

    let missing_env = HashMap::from([
        ("HOME".into(), home.to_string_lossy().to_string()),
        (
            "GROK_CLI_PATH".into(),
            home.join("missing-cli").to_string_lossy().to_string(),
        ),
    ]);
    let out = rows(&registry(missing_env, &fixture), json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    assert_eq!(out[0]["source"], json!("web"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn http_proxy_transport_is_create_outbound_fetch_shaped_and_secrets_do_not_leak() {
    let proxy = start_fixture(|_| (200, String::new(), success_body()));
    let mut env = web_env("proxy-secret-token");
    env.insert("HTTP_PROXY".into(), proxy.base.clone());
    let reg = grok_registry_with_timeouts(env, "http://grok.invalid/grpc".into(), 2_000, 2_000);
    let out = rows(&reg, json!({})).await;
    assert_eq!(out[0]["status"], json!("ok"));
    let rendered = serde_json::to_string(&out).unwrap();
    assert!(!rendered.contains("proxy-secret-token"));
    let requests = proxy.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].path.starts_with("http://grok.invalid/grpc"),
        "proxy request must use absolute URI: {}",
        requests[0].path
    );
}

#[test]
fn production_registry_dispatches_grok_and_unported_stay_missing() {
    let registry = production_registry();
    assert!(registry("grok").is_some());
    assert!(registry("opencode").is_some());
    for provider in [
        "claude",
        "codex",
        "typesafe",
        "zai",
        "alibaba",
        "minimax",
        "mimo",
        "antigravity",
    ] {
        assert!(
            registry(provider).is_none(),
            "{provider} must stay missing-fetcher"
        );
    }
}
