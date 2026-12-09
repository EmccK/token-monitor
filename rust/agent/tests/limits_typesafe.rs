use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{
    production_registry, typesafe_registry, typesafe_registry_with_timeout,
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

fn write_response(stream: &mut std::net::TcpStream, status: u16, body: &str, extra: &str) {
    let reason = match status {
        200 => "OK",
        307 => "Temporary Redirect",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn start_fixture(
    route: impl Fn(&RecordedRequest) -> (u16, String, String) + Send + Sync + 'static,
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
                let (status, body, extra) = route(&request);
                write_response(&mut stream, status, &body, &extra);
            });
        }
    });
    Fixture { base, requests }
}

fn action_id() -> &'static str {
    "0123456789abcdef0123456789abcdef0123456789"
}

fn chunk_body() -> String {
    format!(
        "const x=42/1000000000;foo(\"{}\",x,\"getBillingOverviewResult\");[\"INPUT_TOKEN_COST_USD\",0,42/1000000000,\"OUTPUT_TOKEN_COST_USD\",0,0]",
        action_id()
    )
}

fn billing_page() -> String {
    String::from(
        "<html><head><script src=\"/chunk.js\"></script></head><body>billing</body></html>",
    )
}

fn billing_action_body() -> String {
    let expires = "2999-01-02T00:00:00.000Z";
    format!(
        "0:{{\"ok\":true,\"data\":{{\"billing\":{{\"balance\":12.5,\"plan\":\"pro_plan\",\"credits\":[{{\"remaining\":3.25,\"expiresAt\":\"{expires}\"}}]}}}}}}"
    )
}

fn local_day_key(delta_days: i64) -> String {
    let now = jiff::Timestamp::now().to_zoned(jiff::tz::TimeZone::system());
    let date = if delta_days < 0 {
        now.date()
            .checked_sub(jiff::Span::new().days(-delta_days))
            .unwrap()
    } else {
        now.date()
            .checked_add(jiff::Span::new().days(delta_days))
            .unwrap()
    };
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

fn usage_body() -> String {
    let today = local_day_key(0);
    let week = local_day_key(-2);
    format!(
        "{{\"buckets\":[{{\"day\":\"{today}T12:00:00.000\",\"inputTokens\":1000,\"outputTokens\":500,\"requests\":2}},{{\"day\":\"{week}T12:00:00.000\",\"inputTokens\":2000,\"outputTokens\":1000,\"requests\":3}}]}}"
    )
}

fn successful_fixture() -> Fixture {
    start_fixture(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/settings/billing") => (200, billing_page(), String::new()),
            ("GET", "/chunk.js") => (200, chunk_body(), String::new()),
            ("POST", "/settings/billing") => (200, billing_action_body(), String::new()),
            ("GET", "/api/usage?granularity=hour") => (200, usage_body(), String::new()),
            _ => (500, String::from("{}"), String::new()),
        },
    )
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    typesafe_registry(env, fixture.base.clone())
}

fn credentials() -> HashMap<String, String> {
    HashMap::from([(
        String::from("TOKEN_MONITOR_TYPESAFE_COOKIE"),
        String::from("Cookie: session=abc; other=def"),
    )])
}

fn request() -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("typesafe"),
        config: json!({}),
        scope: json!({}),
        reason: String::from("test"),
        deadline_ms: 5_000.0,
    }
}

fn context(cancel: CancellationToken) -> ProbeContext {
    ProbeContext {
        report_retry_after: Arc::new(|_| {}),
        cancel,
    }
}

async fn fetch_row(registry: &LimitsFetcherRegistry) -> Value {
    let outcome =
        registry("typesafe").unwrap()(request(), context(CancellationToken::default())).await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("typesafe must return rows")
    };
    rows.into_iter().next().unwrap()
}

#[tokio::test]
async fn typesafe_success_matches_js_request_sequence_row_and_secret_hygiene() {
    let fixture = successful_fixture();
    let registry = registry_for(&fixture, credentials());
    let row = fetch_row(&registry).await;
    assert_eq!(row["provider"], json!("typesafe"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!("Pro"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(row["balance"]["amount"], json!(12.5));
    assert_eq!(row["balance"]["currency"], json!("USD"));
    assert_eq!(row["balance"]["tranches"][0]["amount"], json!(3.25));
    assert_eq!(row["usageSummary"]["todayTokens"], json!(1500));
    assert_eq!(row["usageSummary"]["weekTokens"], json!(4500));
    assert_eq!(row["usageSummary"]["requests"], json!(5));
    let window = &row["windows"][0];
    assert_eq!(window["kind"], json!("billing"));
    assert_eq!(window["metric"], json!("credits"));
    assert_eq!(window["label"], json!("Balance"));
    assert_eq!(window["remaining"], json!(12.5));
    assert_eq!(window["resetsAt"], json!("2999-01-02T00:00:00.000Z"));
    assert_eq!(window["boundaryKind"], json!("expiry"));
    assert_eq!(window["productId"], json!("typesafe"));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/settings/billing");
    assert_eq!(
        requests[0].headers.get("accept").map(String::as_str),
        Some("text/html")
    );
    assert_eq!(requests[1].path, "/chunk.js");
    assert_eq!(requests[2].method, "POST");
    assert_eq!(requests[2].path, "/settings/billing");
    assert_eq!(requests[2].body, "[]");
    assert_eq!(
        requests[2].headers.get("next-action").map(String::as_str),
        Some(action_id())
    );
    assert_eq!(
        requests[2].headers.get("accept").map(String::as_str),
        Some("text/x-component")
    );
    assert_eq!(requests[3].path, "/api/usage?granularity=hour");
    for request in requests.iter() {
        assert_eq!(
            request.headers.get("cookie").map(String::as_str),
            Some("session=abc; other=def")
        );
        assert!(
            request
                .headers
                .get("user-agent")
                .unwrap()
                .contains("Chrome/143")
        );
        assert_eq!(
            request
                .headers
                .get("sec-ch-ua-platform")
                .map(String::as_str),
            Some("\"macOS\"")
        );
    }
    let wire = row.to_string();
    assert!(!wire.contains("session=abc"));
    assert!(!wire.contains("other=def"));
}

#[tokio::test]
async fn typesafe_missing_and_malformed_credentials_never_network() {
    for env in [
        HashMap::new(),
        HashMap::from([(
            String::from("TOKEN_MONITOR_TYPESAFE_COOKIE"),
            String::from("   "),
        )]),
        HashMap::from([(
            String::from("TYPESAFE_COOKIE"),
            String::from("bad name=value"),
        )]),
        HashMap::from([(
            String::from("TYPESAFE_COOKIE"),
            String::from("line\nsession=abc"),
        )]),
    ] {
        let fixture = successful_fixture();
        let row = fetch_row(&registry_for(&fixture, env)).await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert!(fixture.requests.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn typesafe_status_redirect_login_html_and_malformed_payloads_match_js() {
    for (status, expected) in [
        (307, "unauthorized"),
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let retry = if status == 429 {
            String::from("retry-after: 0.7\r\n")
        } else {
            String::new()
        };
        let fixture = start_fixture(move |_| (status, String::from("{}"), retry.clone()));
        let registry = registry_for(&fixture, credentials());
        let reports = Arc::new(Mutex::new(Vec::new()));
        let retry_reports = reports.clone();
        let outcome = registry("typesafe").unwrap()(
            request(),
            ProbeContext {
                report_retry_after: Arc::new(move |value| {
                    retry_reports.lock().unwrap().push(value)
                }),
                cancel: CancellationToken::default(),
            },
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("typesafe must return rows")
        };
        assert_eq!(rows[0]["status"], json!(expected));
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[700.0]);
        } else {
            assert!(reports.lock().unwrap().is_empty());
        }
    }

    let login = start_fixture(|_| {
        (
            200,
            String::from("<html>Please sign in</html>"),
            String::new(),
        )
    });
    let row = fetch_row(&registry_for(&login, credentials())).await;
    assert_eq!(row["status"], json!("unauthorized"));

    let no_action = start_fixture(|request| match request.path.as_str() {
        "/settings/billing" if request.method == "GET" => (200, billing_page(), String::new()),
        "/chunk.js" => (200, String::from("no action here"), String::new()),
        _ => (500, String::new(), String::new()),
    });
    let row = fetch_row(&registry_for(&no_action, credentials())).await;
    assert_eq!(row["status"], json!("unavailable"));

    let bad_usage = start_fixture(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/settings/billing") => (200, billing_page(), String::new()),
            ("GET", "/chunk.js") => (200, chunk_body(), String::new()),
            ("POST", "/settings/billing") => (200, billing_action_body(), String::new()),
            ("GET", "/api/usage?granularity=hour") => (
                200,
                String::from(
                    "{\"buckets\":[{\"day\":\"bad\",\"inputTokens\":1,\"outputTokens\":1,\"requests\":1}]}",
                ),
                String::new(),
            ),
            _ => (500, String::new(), String::new()),
        }
    });
    let row = fetch_row(&registry_for(&bad_usage, credentials())).await;
    assert_eq!(row["status"], json!("unavailable"));
}

#[tokio::test]
async fn typesafe_cache_action_404_rediscovery_and_per_cookie_cache_key_match_js() {
    let posts = Arc::new(Mutex::new(0usize));
    let post_count = posts.clone();
    let fixture =
        start_fixture(
            move |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/settings/billing") => (200, billing_page(), String::new()),
                ("GET", "/chunk.js") => (200, chunk_body(), String::new()),
                ("POST", "/settings/billing") => {
                    let mut count = post_count.lock().unwrap();
                    *count += 1;
                    if *count == 1 {
                        (
                            404,
                            String::new(),
                            String::from("x-nextjs-action-not-found: 1\r\n"),
                        )
                    } else {
                        (200, billing_action_body(), String::new())
                    }
                }
                ("GET", "/api/usage?granularity=hour") => (200, usage_body(), String::new()),
                _ => (500, String::new(), String::new()),
            },
        );
    let registry = registry_for(&fixture, credentials());
    let first = fetch_row(&registry).await;
    assert_eq!(first["status"], json!("ok"));
    let first_len = fixture.requests.lock().unwrap().len();
    let second = fetch_row(&registry).await;
    assert_eq!(second["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests.len() - first_len,
        2,
        "cached action skips HTML/chunk rediscovery"
    );
    assert_eq!(requests[first_len].method, "POST");
    assert_eq!(requests[first_len + 1].path, "/api/usage?granularity=hour");
}

#[tokio::test]
async fn typesafe_explicit_truthy_shadows_env_and_cancellation_deadline_are_bounded() {
    let fixture = successful_fixture();
    let registry = registry_for(&fixture, credentials());
    let mut req = request();
    req.config = json!({"typesafeCookie":"explicit=only"});
    let outcome = registry("typesafe").unwrap()(req, context(CancellationToken::default())).await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0]
            .headers
            .get("cookie")
            .map(String::as_str),
        Some("explicit=only")
    );

    let cancel = CancellationToken::default();
    cancel.cancel();
    let fixture = successful_fixture();
    let outcome =
        registry_for(&fixture, credentials())("typesafe").unwrap()(request(), context(cancel))
            .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert!(fixture.requests.lock().unwrap().is_empty());

    let hanging = start_fixture(|_| (200, String::new(), String::new()));
    let registry = typesafe_registry_with_timeout(credentials(), hanging.base.clone(), 1);
    let outcome =
        registry("typesafe").unwrap()(request(), context(CancellationToken::default())).await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn production_registry_dispatches_typesafe_without_reordering_existing_tail() {
    let registry = production_registry();
    assert!(registry("typesafe").is_some());
    assert!(registry("minimax").is_some());
    assert!(registry("claude").is_none());
    assert!(registry("codex").is_none());
    assert!(registry("antigravity").is_none());
}
