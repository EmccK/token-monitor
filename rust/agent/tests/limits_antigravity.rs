use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{antigravity_registry, production_registry};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct Fixture {
    port: u16,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

fn read_request(stream: &mut std::net::TcpStream) -> RecordedRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 2048];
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
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if head_end + 4 > bytes.len() {
        return RecordedRequest {
            method,
            path,
            headers,
            body: String::new(),
        };
    }
    let mut body = bytes[head_end + 4..].to_vec();
    while body.len() < content_length {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..count]);
    }
    RecordedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body[..content_length.min(body.len())]).to_string(),
    }
}

fn write_response(stream: &mut std::net::TcpStream, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn start_fixture(
    route: impl Fn(&RecordedRequest) -> (u16, String) + Send + Sync + 'static,
) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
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
                let (status, body) = route(&request);
                write_response(&mut stream, status, &body);
            });
        }
    });
    Fixture { port, requests }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "antigravity-rust-{tag}-{}-{id}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn write_executable(path: &std::path::Path, body: &str) {
    std::fs::write(path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }
}

fn fake_process_env(tag: &str, _port: u16, process_lines: &str) -> HashMap<String, String> {
    let root = temp_dir(tag);
    let bin = root.join("bin");
    let home = root.join("home");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    write_executable(
        &bin.join("ps"),
        &format!("#!/bin/sh\ncat <<'EOF'\n{process_lines}\nEOF\n"),
    );
    write_executable(
        &bin.join("lsof"),
        "#!/bin/sh\nprintf 'COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\\nlanguage 4242 user 15u IPv4 0xabc 0t0 TCP 127.0.0.1:9 (LISTEN)\\n'\n",
    );
    HashMap::from([
        (
            String::from("PATH"),
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        ),
        (String::from("HOME"), home.to_string_lossy().into_owned()),
    ])
}

fn app_process_line(csrf: &str, extension_port: u16) -> String {
    format!(
        "4242 /Applications/Antigravity.app/Contents/MacOS/language_server --app_data_dir antigravity --csrf_token {csrf} --extension_server_port {extension_port} --extension_server_csrf_token {csrf}"
    )
}

fn request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("antigravity"),
        config,
        scope: json!({}),
        reason: String::from("test"),
        deadline_ms: 10_000.0,
    }
}

fn context(cancel: CancellationToken) -> ProbeContext {
    ProbeContext {
        report_retry_after: Arc::new(|_| {}),
        cancel,
    }
}

async fn fetch_rows(registry: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    let outcome =
        registry("antigravity").unwrap()(request(config), context(CancellationToken::default()))
            .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("antigravity must return rows")
    };
    rows
}

fn quota_body() -> String {
    String::from(
        r#"{"response":{"groups":[{"displayName":"Gemini","buckets":[{"window":"session","remainingFraction":0.25,"resetTime":"2999-01-02T00:00:00.000Z","description":"resets soon"},{"window":"weekly","remaining":{"case":"remainingFraction","value":0.75},"resetTime":3299999999000}]},{"displayName":"Claude & GPT","buckets":[{"window":"5-hour","remainingFraction":0.5,"resetTime":"2999-01-03T00:00:00.000Z"}]}]}}"#,
    )
}

fn status_body() -> String {
    String::from(
        r#"{"userStatus":{"email":"User@example.com","userTier":{"name":"Google AI Pro"}}}"#,
    )
}

fn successful_fixture() -> Fixture {
    start_fixture(|request| {
        let method = request.path.rsplit('/').next().unwrap_or_default();
        match method {
            "GetUnleashData" => (200, String::from("{}")),
            "RetrieveUserQuotaSummary" => (200, quota_body()),
            "GetUserStatus" => (200, status_body()),
            _ => (400, String::from(r#"{"message":"unknown method"}"#)),
        }
    })
}

#[tokio::test]
async fn antigravity_success_matches_rpc_request_sequence_and_wire_row() {
    let fixture = successful_fixture();
    let env = fake_process_env(
        "success",
        fixture.port,
        &app_process_line("fixture-csrf", fixture.port),
    );
    let registry = antigravity_registry(env);
    let rows = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["provider"], json!("antigravity"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("rpc"));
    assert_eq!(row["sourceDetail"], json!("app"));
    assert_eq!(row["accountEmail"], json!("user@example.com"));
    assert_eq!(row["accountLabel"], json!("Pro"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert!(
        row.get("rpcSourceKey").is_none(),
        "internal RPC credential routing must stay out of the wire row"
    );
    let labels = row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|window| window["label"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        vec!["Gemini 5-hour", "Gemini weekly", "Claude/GPT 5-hour"]
    );
    assert_eq!(row["windows"][0]["usedPercent"], json!(75));
    assert_eq!(row["windows"][0]["windowMinutes"], json!(300));
    assert_eq!(
        row["windows"][0]["resetsAt"],
        json!("2999-01-02T00:00:00.000Z")
    );
    assert_eq!(row["windows"][0]["resetDescription"], json!("resets soon"));
    assert_eq!(row["windows"][1]["usedPercent"], json!(25));
    assert_eq!(row["windows"][1]["windowMinutes"], json!(10080));
    assert_eq!(row["windows"][2]["usedPercent"], json!(50));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(
        requests[0].path,
        "/exa.language_server_pb.LanguageServerService/GetUnleashData"
    );
    assert_eq!(
        requests[1].path,
        "/exa.language_server_pb.LanguageServerService/RetrieveUserQuotaSummary"
    );
    assert_eq!(
        requests[2].path,
        "/exa.language_server_pb.LanguageServerService/GetUserStatus"
    );
    for request in requests.iter() {
        assert_eq!(
            request
                .headers
                .get("connect-protocol-version")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            request
                .headers
                .get("x-codeium-csrf-token")
                .map(String::as_str),
            Some("fixture-csrf")
        );
        assert!(
            request
                .headers
                .get("user-agent")
                .unwrap()
                .starts_with("token-monitor/")
        );
        assert_eq!(
            request.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
    }
    let quota: Value = serde_json::from_str(&requests[1].body).unwrap();
    assert_eq!(quota, json!({"forceRefresh":true}));
    let identity: Value = serde_json::from_str(&requests[2].body).unwrap();
    assert_eq!(identity["metadata"]["ideName"], json!("antigravity"));
    let unleash: Value = serde_json::from_str(&requests[0].body).unwrap();
    assert_eq!(
        unleash["context"]["properties"]["installationId"],
        json!("token-monitor")
    );
}

#[tokio::test]
async fn antigravity_missing_process_is_not_configured_without_network() {
    let env = fake_process_env("missing", 9, "");
    let registry = antigravity_registry(env);
    let rows = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["provider"], json!("antigravity"));
    assert_eq!(rows[0]["source"], json!("rpc"));
    assert_eq!(rows[0]["status"], json!("notConfigured"));
    assert_eq!(rows[0]["windows"], json!([]));
}

#[tokio::test]
async fn antigravity_tokenless_app_process_is_unavailable_misconfiguration() {
    let line = "4242 /Applications/Antigravity.app/Contents/Resources/app/extensions/antigravity/bin/language_server_macos_arm --app_data_dir antigravity";
    let env = fake_process_env("tokenless", 9, line);
    let registry = antigravity_registry(env);
    let rows = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn antigravity_csrf_error_body_is_unauthorized_even_without_auth_http_status() {
    let fixture = start_fixture(|request| {
        let method = request.path.rsplit('/').next().unwrap_or_default();
        match method {
            "GetUnleashData" => (200, String::from("{}")),
            "RetrieveUserQuotaSummary" => {
                (400, String::from(r#"{"message":"missing CSRF token"}"#))
            }
            _ => (400, String::from(r#"{"message":"unknown method"}"#)),
        }
    });
    let env = fake_process_env(
        "unauthorized",
        fixture.port,
        &app_process_line("bad-csrf", fixture.port),
    );
    let registry = antigravity_registry(env);
    let rows = fetch_rows(&registry, json!({})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("unauthorized"));
    assert_eq!(rows[0]["source"], json!("rpc"));
}

#[tokio::test]
async fn antigravity_email_replacement_retires_bound_anonymous_rpc_row() {
    let phase = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let route_phase = phase.clone();
    let fixture = start_fixture(move |request| {
        let method = request.path.rsplit('/').next().unwrap_or_default();
        match method {
            "GetUnleashData" => (200, String::from("{}")),
            "RetrieveUserQuotaSummary" => (200, quota_body()),
            "GetUserStatus" if route_phase.load(std::sync::atomic::Ordering::SeqCst) == 0 => (
                200,
                String::from(r#"{"userStatus":{"userTier":{"name":"Google AI Pro"}}}"#),
            ),
            "GetUserStatus" => (200, status_body()),
            _ => (400, String::from(r#"{"message":"unknown method"}"#)),
        }
    });
    let env = fake_process_env(
        "replacement",
        fixture.port,
        &app_process_line("same-csrf", fixture.port),
    );
    let registry = antigravity_registry(env);
    let first = fetch_rows(&registry, json!({})).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["status"], json!("ok"));
    assert_eq!(first[0]["accountEmail"], json!(""));
    phase.store(1, std::sync::atomic::Ordering::SeqCst);

    let second = fetch_rows(
        &registry,
        json!({"previousLimits":{"providers":[first[0].clone()]}}),
    )
    .await;
    assert_eq!(second.len(), 2);
    assert_eq!(second[0]["status"], json!("ok"));
    assert_eq!(second[0]["accountEmail"], json!("user@example.com"));
    assert_eq!(second[1]["provider"], json!("antigravity"));
    assert_eq!(second[1]["removed"], json!(true));
    assert_eq!(second[1]["accountKey"], first[0]["accountKey"]);
    assert_eq!(
        second[1]["replacementAccount"]["accountKey"],
        second[0]["accountKey"]
    );
}

#[tokio::test]
async fn antigravity_scope_disables_local_rpc_lane() {
    let fixture = successful_fixture();
    let env = fake_process_env(
        "scope",
        fixture.port,
        &app_process_line("fixture-csrf", fixture.port),
    );
    let registry = antigravity_registry(env);
    let rows = fetch_rows(
        &registry,
        json!({"limitRefreshScope":{"provider":"antigravity","accountKey":"sha256:scoped"}}),
    )
    .await;
    assert_eq!(rows, Vec::<Value>::new());
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[test]
fn antigravity_is_registered_in_production_registry() {
    assert!(production_registry()("antigravity").is_some());
}
