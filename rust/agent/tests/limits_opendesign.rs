use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::json;
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{
    LimitsFetcherRegistry, ProbeContext, config_from_agent, spawn_limits_runtime,
};
use token_monitor_agent::limitsproviders::{
    opendesign_registry, opendesign_registry_with_timeout, openrouter_registry,
};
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
                let request = read_head(&mut stream);
                seen.lock().unwrap().push(request.clone());
                let (status, body, retry_after) = route(&request.path);
                write_response(&mut stream, status, &body, retry_after.as_deref());
            });
        }
    });
    Fixture { base, requests }
}

fn workspace_body() -> String {
    String::from(
        r#"{"workspaceId":"workspace-a","workspaceName":"Design Studio","personalMembershipTier":"pro"}"#,
    )
}

fn usage_body() -> String {
    String::from(
        r#"{"workspaceId":"workspace-a","eligible":true,"tier":"pro","windows":[{"durationSeconds":604800,"usedCredits":"25","limitCredits":"100","resetsAt":"2026-11-09T00:00:00Z"},{"durationSeconds":42,"usedCredits":"invalid","limitCredits":"invalid"},{"durationSeconds":18000,"usedCredits":0,"limitCredits":20}]}"#,
    )
}

fn opendesign_fixture(
    first_status: u16,
    second_status: u16,
    retry_after: Option<String>,
) -> Fixture {
    let workspace = workspace_body();
    let usage = usage_body();
    start_fixture(move |path| {
        if path.ends_with("/current") {
            (first_status, workspace.clone(), retry_after.clone())
        } else {
            (second_status, usage.clone(), retry_after.clone())
        }
    })
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    opendesign_registry(env, format!("{}/api/v1/workspaces/", fixture.base))
}

fn env_with_cookie(cookie: &str) -> HashMap<String, String> {
    HashMap::from([(String::from("OPENDESIGN_COOKIE"), String::from(cookie))])
}

fn dispatch_request(provider: &str, config: serde_json::Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from(provider),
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

fn rows(outcome: ProbeOutcome) -> Vec<serde_json::Value> {
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must convert HTTP failures into rows")
    };
    rows
}

fn combined(first: LimitsFetcherRegistry, second: LimitsFetcherRegistry) -> LimitsFetcherRegistry {
    Arc::new(move |provider| first(provider).or_else(|| second(provider)))
}

#[tokio::test]
async fn opendesign_success_is_dispatched_with_openrouter_and_missing_provider_by_id() {
    let opendesign = opendesign_fixture(200, 200, None);
    let openrouter = start_fixture(|path| {
        if path.ends_with("/key") {
            (
                200,
                String::from(
                    r#"{"data":{"usage":2,"limit":10,"limit_remaining":8,"limit_reset":"monthly","is_free_tier":false}}"#,
                ),
                None,
            )
        } else {
            (
                200,
                String::from(r#"{"data":{"total_credits":20,"total_usage":5}}"#),
                None,
            )
        }
    });
    let opendesign_registry = registry_for(&opendesign, env_with_cookie("session=test-session"));
    let openrouter_registry = openrouter_registry(
        HashMap::from([(
            String::from("OPENROUTER_API_KEY"),
            String::from("sk-openrouter-secret"),
        )]),
        format!("{}/api/v1/key", openrouter.base),
        format!("{}/api/v1/credits", openrouter.base),
    );
    let registry = combined(openrouter_registry, opendesign_registry);
    let config =
        config_from_agent(true, "openrouter,opendesign,claude", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    let snapshot = handle.current_snapshot();
    let rows = snapshot["providers"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let openrouter_row = rows
        .iter()
        .find(|row| row["provider"] == json!("openrouter"))
        .unwrap();
    let opendesign_row = rows
        .iter()
        .find(|row| row["provider"] == json!("opendesign"))
        .unwrap();
    let claude_row = rows
        .iter()
        .find(|row| row["provider"] == json!("claude"))
        .unwrap();
    assert_eq!(openrouter_row["status"], json!("ok"));
    assert_eq!(claude_row["status"], json!("notConfigured"));

    assert_eq!(opendesign_row["status"], json!("ok"));
    assert_eq!(opendesign_row["source"], json!("web"));
    assert_eq!(
        opendesign_row["accountKey"],
        json!("sha256:11073c1084d06fcdff74d692cbeaa9258c78726d7aa8df2931be00ce91c5cbb8")
    );
    assert_eq!(opendesign_row["accountName"], json!("Design Studio"));
    assert_eq!(opendesign_row["planLabel"], json!("Pro"));
    assert_eq!(opendesign_row["balance"], json!(null));
    assert_eq!(opendesign_row["balanceUsd"], json!(null));
    assert!(opendesign_row.get("balance").is_some());
    assert!(opendesign_row.get("todaySpend").is_none());
    let windows = opendesign_row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["kind"], json!("session"));
    assert_eq!(windows[0]["label"], json!("Session"));
    assert_eq!(windows[0]["used"], json!(0));
    assert_eq!(windows[0]["limit"], json!(20));
    assert_eq!(windows[0]["remaining"], json!(20));
    assert_eq!(windows[0]["usedPercent"], json!(0));
    assert_eq!(windows[0]["windowMinutes"], json!(300));
    assert_eq!(windows[0]["resetsAt"], json!(null));
    assert_eq!(windows[0]["productId"], json!("opendesign"));
    assert_eq!(windows[1]["kind"], json!("weekly"));
    assert_eq!(windows[1]["used"], json!(25));
    assert_eq!(windows[1]["limit"], json!(100));
    assert_eq!(windows[1]["remaining"], json!(75));
    assert_eq!(windows[1]["usedPercent"], json!(25));
    assert_eq!(windows[1]["windowMinutes"], json!(10080));
    assert_eq!(windows[1]["resetsAt"], json!("2026-11-09T00:00:00.000Z"));
    assert_eq!(windows[1]["productId"], json!("opendesign"));
    assert!(windows.iter().all(|window| window.get("metric").is_none()));

    let wire = snapshot.to_string();
    assert!(!wire.contains("session=test-session"));
    assert!(!wire.contains("sk-openrouter-secret"));

    let requests = opendesign.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.path.as_str())
            .collect::<Vec<_>>(),
        vec![
            "/api/v1/workspaces/current",
            "/api/v1/workspaces/workspace-a/billing/coding-plan-usage"
        ]
    );
    assert_eq!(
        requests[0].headers.get("cookie").map(String::as_str),
        Some("session=test-session")
    );
    assert_eq!(
        requests[1].headers.get("cookie").map(String::as_str),
        Some("session=test-session")
    );
    assert_eq!(
        requests[0].headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert!(!requests[0].headers.contains_key("x-vela-workspace-id"));
    assert_eq!(
        requests[1]
            .headers
            .get("x-vela-workspace-id")
            .map(String::as_str),
        Some("workspace-a")
    );
    drop(requests);
    handle.stop();
}

#[tokio::test]
async fn opendesign_http_status_mapping_identity_retention_and_retry_after_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unavailable"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
        (302, "unavailable"),
    ] {
        for failing_endpoint in [1, 2] {
            let fixture = opendesign_fixture(
                if failing_endpoint == 1 { status } else { 200 },
                if failing_endpoint == 2 { status } else { 200 },
                (status == 429).then(|| String::from("0.7")),
            );
            let registry = registry_for(&fixture, env_with_cookie("session=test-session"));
            let fetcher = registry("opendesign").unwrap();
            let reports = Arc::new(Mutex::new(Vec::new()));
            let outcome = fetcher(
                dispatch_request("opendesign", json!({})),
                probe_context(CancellationToken::default(), reports.clone()),
            )
            .await;
            let rows = rows(outcome);
            assert_eq!(
                rows[0]["status"],
                json!(expected),
                "HTTP {status} endpoint {failing_endpoint}"
            );
            assert_eq!(fixture.requests.lock().unwrap().len(), failing_endpoint);
            if failing_endpoint == 1 {
                assert_eq!(rows[0]["accountKey"], json!(""));
            } else {
                assert_eq!(
                    rows[0]["accountKey"],
                    json!(
                        "sha256:11073c1084d06fcdff74d692cbeaa9258c78726d7aa8df2931be00ce91c5cbb8"
                    )
                );
                assert_eq!(rows[0]["accountName"], json!("Design Studio"));
            }
            assert!(!rows[0].to_string().contains("session=test-session"));
            let reports = reports.lock().unwrap();
            if status == 429 {
                assert_eq!(reports.as_slice(), &[700.0]);
            } else {
                assert!(reports.is_empty());
            }
        }
    }
}

#[tokio::test]
async fn opendesign_retry_after_enters_runtime_backoff() {
    let fixture = opendesign_fixture(429, 200, Some(String::from("0.3")));
    let registry = registry_for(&fixture, env_with_cookie("session=test-session"));
    let config = config_from_agent(true, "opendesign", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture.requests.lock().unwrap().len() >= 2 {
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
async fn opendesign_missing_invalid_and_shadowed_credentials_do_not_network() {
    let fixture = opendesign_fixture(200, 200, None);
    for (env, config, expected) in [
        (HashMap::new(), json!({}), "notConfigured"),
        (env_with_cookie(""), json!({}), "notConfigured"),
        (env_with_cookie("   \t  "), json!({}), "unavailable"),
        (env_with_cookie("bare-token"), json!({}), "unavailable"),
        (env_with_cookie("a=x\r\nb=y"), json!({}), "unavailable"),
        (
            env_with_cookie("session=valid"),
            json!({"opendesignCookie":"bare-token"}),
            "unavailable",
        ),
    ] {
        let registry = registry_for(&fixture, env);
        let fetcher = registry("opendesign").unwrap();
        let outcome = fetcher(
            dispatch_request("opendesign", config),
            probe_context(
                CancellationToken::default(),
                Arc::new(Mutex::new(Vec::new())),
            ),
        )
        .await;
        let rows = rows(outcome);
        assert_eq!(rows[0]["status"], json!(expected));
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
    }
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn opendesign_cookie_priority_prefix_cleanup_and_repeated_names_match_js() {
    let fixture = opendesign_fixture(200, 200, None);
    let env = HashMap::from([
        (
            String::from("TOKEN_MONITOR_OPENDESIGN_COOKIE"),
            String::from("Cookie: session=monitor"),
        ),
        (
            String::from("OPENDESIGN_COOKIE"),
            String::from("session=generic"),
        ),
    ]);
    let registry = registry_for(&fixture, env);
    let fetcher = registry("opendesign").unwrap();
    let outcome = fetcher(
        dispatch_request("opendesign", json!({})),
        probe_context(
            CancellationToken::default(),
            Arc::new(Mutex::new(Vec::new())),
        ),
    )
    .await;
    assert_eq!(rows(outcome)[0]["status"], json!("ok"));
    assert_eq!(
        fixture.requests.lock().unwrap()[0]
            .headers
            .get("cookie")
            .map(String::as_str),
        Some("session=monitor")
    );

    let repeated = "session=workspace-path; session=parent-path; other=value";
    let registry = registry_for(&fixture, HashMap::new());
    let fetcher = registry("opendesign").unwrap();
    let outcome = fetcher(
        dispatch_request("opendesign", json!({"opendesignCookie": repeated})),
        probe_context(
            CancellationToken::default(),
            Arc::new(Mutex::new(Vec::new())),
        ),
    )
    .await;
    assert_eq!(rows(outcome)[0]["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests[2].headers.get("cookie").map(String::as_str),
        Some(repeated)
    );
    assert_eq!(
        requests[3].headers.get("cookie").map(String::as_str),
        Some(repeated)
    );
}

#[tokio::test]
async fn opendesign_cancellation_and_inner_deadline_interrupt_in_flight_requests() {
    for mode in ["cancel", "deadline"] {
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
        let registry = if mode == "cancel" {
            opendesign_registry(
                env_with_cookie("session=test-session"),
                format!("{base}/api/v1/workspaces/"),
            )
        } else {
            opendesign_registry_with_timeout(
                env_with_cookie("session=test-session"),
                format!("{base}/api/v1/workspaces/"),
                40,
            )
        };
        let fetcher = registry("opendesign").unwrap();
        let cancel = CancellationToken::default();
        let probe = tokio::spawn(fetcher(
            dispatch_request("opendesign", json!({})),
            probe_context(cancel.clone(), Arc::new(Mutex::new(Vec::new()))),
        ));
        tokio::time::timeout(Duration::from_secs(1), async {
            while *accepted.lock().unwrap() < 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if mode == "cancel" {
            cancel.cancel();
        }
        let outcome = tokio::time::timeout(Duration::from_secs(1), probe)
            .await
            .unwrap()
            .unwrap();
        let rows = rows(outcome);
        assert_eq!(rows[0]["status"], json!("unavailable"));
        assert!(!rows[0].to_string().contains("session=test-session"));
        tokio::time::timeout(Duration::from_secs(1), async {
            while *disconnected.lock().unwrap() < 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("interrupted HTTP connection did not close");
    }
}

#[tokio::test]
async fn opendesign_headless_transport_ignores_proxy_env_like_js_global_fetch() {
    let fixture = opendesign_fixture(200, 200, None);
    let mut env = env_with_cookie("session=test-session");
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    env.insert(
        String::from("http_proxy"),
        String::from("http://127.0.0.1:1"),
    );
    env.insert(
        String::from("ALL_PROXY"),
        String::from("http://127.0.0.1:1"),
    );
    let registry = registry_for(&fixture, env);
    let fetcher = registry("opendesign").unwrap();
    let outcome = fetcher(
        dispatch_request("opendesign", json!({})),
        probe_context(
            CancellationToken::default(),
            Arc::new(Mutex::new(Vec::new())),
        ),
    )
    .await;
    assert_eq!(rows(outcome)[0]["status"], json!("ok"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn opendesign_invalid_usage_is_unavailable_but_keeps_discovered_identity() {
    let workspace = workspace_body();
    let bad_usage = String::from(r#"{"workspaceId":"workspace-b","eligible":true,"windows":[]}"#);
    let fixture = start_fixture(move |path| {
        if path.ends_with("/current") {
            (200, workspace.clone(), None)
        } else {
            (200, bad_usage.clone(), None)
        }
    });
    let registry = registry_for(&fixture, env_with_cookie("session=test-session"));
    let fetcher = registry("opendesign").unwrap();
    let outcome = fetcher(
        dispatch_request("opendesign", json!({})),
        probe_context(
            CancellationToken::default(),
            Arc::new(Mutex::new(Vec::new())),
        ),
    )
    .await;
    let rows = rows(outcome);
    assert_eq!(rows[0]["status"], json!("unavailable"));
    assert_eq!(
        rows[0]["accountKey"],
        json!("sha256:11073c1084d06fcdff74d692cbeaa9258c78726d7aa8df2931be00ce91c5cbb8")
    );
    assert_eq!(rows[0]["accountName"], json!("Design Studio"));
    assert!(rows[0]["windows"].as_array().unwrap().is_empty());
}
