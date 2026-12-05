use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::json;
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{ProbeContext, config_from_agent, spawn_limits_runtime};
use token_monitor_agent::limitsproviders::openrouter_registry;
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

#[derive(Clone, Debug)]
struct RecordedRequest {
    path: String,
    headers: HashMap<String, String>,
}

struct Fixture {
    base: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

fn read_head(stream: &mut std::net::TcpStream) -> RecordedRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 1024];
    while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let path = request_line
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
    let extra = retry_after
        .map(|value| format!("retry-after: {value}\r\n"))
        .unwrap_or_default();
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn start_fixture(
    status: u16,
    key_body: &'static str,
    credits_body: &'static str,
    retry_after: Option<&'static str>,
) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let seen = seen.clone();
            thread::spawn(move || {
                let request = read_head(&mut stream);
                seen.lock().unwrap().push(request.clone());
                let body = if request.path.ends_with("/key") {
                    key_body
                } else {
                    credits_body
                };
                write_response(&mut stream, status, body, retry_after);
            });
        }
    });
    Fixture { base, requests }
}

fn registry_for(
    fixture: &Fixture,
    env: HashMap<String, String>,
) -> token_monitor_agent::limitsdriver::LimitsFetcherRegistry {
    openrouter_registry(
        env,
        format!("{}/api/v1/key", fixture.base),
        format!("{}/api/v1/credits", fixture.base),
    )
}

fn env_with_key(key: &str) -> HashMap<String, String> {
    HashMap::from([(String::from("OPENROUTER_API_KEY"), String::from(key))])
}

fn dispatch_request() -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("openrouter"),
        config: json!({}),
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

#[tokio::test]
async fn openrouter_success_is_dispatched_by_id_and_matches_js_row_contract() {
    let key_body = r#"{"data":{"usage":12,"usage_daily":1.25,"usage_weekly":4.5,"usage_monthly":9.75,"limit":30,"limit_remaining":20.25,"limit_reset":"monthly","is_management_key":true,"is_free_tier":false}}"#;
    let credits_body = r#"{"data":{"total_credits":100,"total_usage":40}}"#;
    let fixture = start_fixture(200, key_body, credits_body, None);
    let registry = registry_for(&fixture, env_with_key("sk-fixture-secret"));
    let config = config_from_agent(true, "openrouter,claude", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    let snapshot = handle.current_snapshot();
    let rows = snapshot["providers"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let openrouter = rows
        .iter()
        .find(|row| row["provider"] == json!("openrouter"))
        .unwrap();
    let claude = rows
        .iter()
        .find(|row| row["provider"] == json!("claude"))
        .unwrap();
    assert_eq!(claude["status"], json!("notConfigured"));
    assert_eq!(openrouter["status"], json!("ok"));
    assert_eq!(openrouter["source"], json!("api"));
    assert_eq!(openrouter["planLabel"], json!("Management"));
    assert_eq!(
        openrouter["accountKey"],
        json!("sha256:d8db4f3a6d673c0c8a9aca321e099022134601a4b0f72cd82105fee650ad4792")
    );
    assert_eq!(openrouter["accountLabel"], json!(""));
    assert_eq!(openrouter["accountName"], json!(""));
    let windows = openrouter["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["kind"], json!("billing"));
    assert_eq!(windows[0]["label"], json!("Monthly limit"));
    assert_eq!(windows[0]["used"], json!(9.75));
    assert_eq!(windows[0]["limit"], json!(30));
    assert_eq!(windows[0]["remaining"], json!(20.25));
    assert_eq!(windows[0]["usedPercent"], json!(32.5));
    assert_eq!(windows[0]["productId"], json!("openrouter"));
    assert_eq!(windows[1]["metric"], json!("credits"));
    assert_eq!(windows[1]["used"], json!(40));
    assert_eq!(windows[1]["limit"], json!(100));
    assert_eq!(windows[1]["remaining"], json!(60));
    assert_eq!(openrouter["balance"]["amount"], json!(60));
    assert_eq!(openrouter["balance"]["currency"], json!("USD"));
    assert_eq!(openrouter["balance"]["todaySpend"], json!(1.25));
    assert_eq!(openrouter["balance"]["weekSpend"], json!(4.5));
    assert_eq!(openrouter["balance"]["monthSpend"], json!(9.75));
    assert_eq!(openrouter["balance"]["allTimeSpend"], json!(12));
    let wire = snapshot.to_string();
    assert!(!wire.contains("sk-fixture-secret"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().any(|request| request.path == "/api/v1/key"));
    assert!(
        requests
            .iter()
            .any(|request| request.path == "/api/v1/credits")
    );
    for request in requests.iter() {
        assert_eq!(
            request.headers.get("authorization").map(String::as_str),
            Some("Bearer sk-fixture-secret")
        );
        assert_eq!(
            request.headers.get("accept").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            request.headers.get("http-referer").map(String::as_str),
            Some("https://github.com/Javis603/token-monitor")
        );
        assert_eq!(
            request
                .headers
                .get("x-openrouter-title")
                .map(String::as_str),
            Some("Token Monitor")
        );
    }
    drop(requests);
    handle.stop();
}

#[tokio::test]
async fn openrouter_http_status_mapping_and_retry_after_reporting_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(status, "{}", "{}", (status == 429).then_some("0.7"));
        let registry = registry_for(&fixture, env_with_key("sk-fixture-secret"));
        let fetcher = registry("openrouter").unwrap();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = fetcher(
            dispatch_request(),
            probe_context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("provider must convert HTTP failures into rows")
        };
        assert_eq!(rows[0]["status"], json!(expected), "HTTP {status}");
        let reports = reports.lock().unwrap();
        if status == 429 {
            assert_eq!(reports.as_slice(), &[700.0, 700.0]);
        } else {
            assert!(reports.is_empty());
        }
    }
}

#[tokio::test]
async fn retry_after_enters_runtime_backoff_and_dispatches_a_bounded_retry() {
    let fixture = start_fixture(429, "{}", "{}", Some("0.3"));
    let registry = registry_for(&fixture, env_with_key("sk-fixture-secret"));
    let config = config_from_agent(true, "openrouter", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture.requests.lock().unwrap().len() >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Retry-After did not produce a retry");
    handle.stop();
}

#[tokio::test]
async fn missing_or_empty_credentials_stay_not_configured_without_network() {
    let fixture = start_fixture(200, "{}", "{}", None);
    for key in ["", "   \t  "] {
        let registry = registry_for(&fixture, env_with_key(key));
        let fetcher = registry("openrouter").unwrap();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = fetcher(
            dispatch_request(),
            probe_context(CancellationToken::default(), reports),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("notConfigured row expected")
        };
        assert_eq!(rows[0]["status"], json!("notConfigured"));
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
    }
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancellation_token_interrupts_an_in_flight_http_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let accepted = Arc::new(Mutex::new(0usize));
    let disconnected = Arc::new(Mutex::new(0usize));
    {
        let accepted = accepted.clone();
        let disconnected = disconnected.clone();
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let accepted = accepted.clone();
                let disconnected = disconnected.clone();
                thread::spawn(move || {
                    let _request = read_head(&mut stream);
                    *accepted.lock().unwrap() += 1;
                    let mut byte = [0u8; 1];
                    loop {
                        match stream.read(&mut byte) {
                            Ok(0) | Err(_) => {
                                *disconnected.lock().unwrap() += 1;
                                break;
                            }
                            Ok(_) => {}
                        }
                    }
                });
            }
        });
    }
    let registry = openrouter_registry(
        env_with_key("sk-fixture-secret"),
        format!("{base}/api/v1/key"),
        format!("{base}/api/v1/credits"),
    );
    let fetcher = registry("openrouter").unwrap();
    let cancel = CancellationToken::default();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let probe = tokio::spawn(fetcher(
        dispatch_request(),
        probe_context(cancel.clone(), reports),
    ));
    tokio::time::timeout(Duration::from_secs(1), async {
        while *accepted.lock().unwrap() < 1 {
            tokio::time::sleep(Duration::from_millis(10)).await
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(1), probe)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while *disconnected.lock().unwrap() < 1 {
            tokio::time::sleep(Duration::from_millis(10)).await
        }
    })
    .await
    .expect("cancelled HTTP connection did not close");
}
