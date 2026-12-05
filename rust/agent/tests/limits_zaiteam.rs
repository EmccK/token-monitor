use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{
    LimitsFetcherRegistry, ProbeContext, config_from_agent, spawn_limits_runtime,
};
use token_monitor_agent::limitsproviders::{
    opendesign_registry, openrouter_registry, zaiteam_registry, zaiteam_registry_with_timeout,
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
    let path = lines
        .next()
        .unwrap_or_default()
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

fn quota_body() -> String {
    String::from(
        r#"{"code":200,"data":{"level":"max","limits":[{"type":"TIME_LIMIT","unit":5,"number":1,"usage":4000,"currentValue":2,"remaining":3998,"percentage":1},{"type":"TOKENS_LIMIT","unit":3,"number":5,"usage":1000,"currentValue":120,"remaining":850,"percentage":12.5,"nextResetTime":"2026-07-07T18:00:00Z"},{"type":"TOKENS_LIMIT","unit":6,"number":1,"usage":2000,"currentValue":250,"remaining":1500,"percentage":25,"nextResetTime":1786668792998}]},"success":true}"#,
    )
}

fn zaiteam_fixture(status: u16, body: String, retry_after: Option<String>) -> Fixture {
    start_fixture(move |_| (status, body.clone(), retry_after.clone()))
}

fn env_credentials() -> HashMap<String, String> {
    HashMap::from([
        (String::from("ZAI_TEAM_API_KEY"), String::from("team-key")),
        (
            String::from("ZAI_TEAM_ORGANIZATION_ID"),
            String::from("org-xxx"),
        ),
        (
            String::from("ZAI_TEAM_PROJECT_ID"),
            String::from("proj_xxx"),
        ),
    ])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    zaiteam_registry(
        env,
        format!("{}/api/monitor/usage/quota/limit?type=2", fixture.base),
    )
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("zaiteam"),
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

async fn fetch_row(registry: &LimitsFetcherRegistry, config: Value) -> Value {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("zaiteam").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows.into_iter().next().unwrap()
}

fn combined3(
    openrouter: LimitsFetcherRegistry,
    opendesign: LimitsFetcherRegistry,
    zaiteam: LimitsFetcherRegistry,
) -> LimitsFetcherRegistry {
    Arc::new(move |provider| {
        openrouter(provider)
            .or_else(|| opendesign(provider))
            .or_else(|| zaiteam(provider))
    })
}

#[tokio::test]
async fn zaiteam_success_matches_js_windows_identity_headers_and_no_secret_leak() {
    let fixture = zaiteam_fixture(200, quota_body(), None);
    let registry = registry_for(&fixture, env_credentials());
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["region"], json!("bigmodel-cn"));
    assert_eq!(
        row["accountKey"],
        json!("sha256:89d8362a1222fd191316aee64be55bfbb9516c81c0d4edd3bfe34bc19a6be7e4")
    );
    assert_eq!(row["accountLabel"], json!("Max"));
    assert_eq!(row["balance"], json!(null));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0]["kind"], json!("session"));
    assert_eq!(windows[0]["label"], json!("5-hour"));
    assert_eq!(windows[0]["usedPercent"], json!(15));
    assert_eq!(windows[0]["remainingPercent"], json!(85));
    assert_eq!(windows[0]["windowMinutes"], json!(300));
    assert_eq!(windows[0]["resetsAt"], json!("2026-07-07T18:00:00.000Z"));
    assert_eq!(windows[0]["productId"], json!("zaiteam"));
    assert_eq!(windows[1]["kind"], json!("weekly"));
    assert_eq!(windows[1]["usedPercent"], json!(25));
    assert_eq!(windows[1]["resetsAt"], json!("2026-08-14T00:53:12.998Z"));
    assert_eq!(windows[2]["kind"], json!("billing"));
    assert_eq!(windows[2]["label"], json!("MCP"));
    assert_eq!(windows[2]["remaining"], json!(3998));
    assert_eq!(windows[2]["usedPercent"], json!(0.05));
    assert_eq!(windows[2]["resetDescription"], json!("Monthly"));
    assert_eq!(windows[2]["windowMinutes"], json!(null));
    assert!(windows.iter().all(|window| window["metric"].is_null()));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/api/monitor/usage/quota/limit?type=2");
    assert_eq!(
        requests[0].headers.get("authorization").map(String::as_str),
        Some("Bearer team-key")
    );
    assert_eq!(
        requests[0]
            .headers
            .get("bigmodel-organization")
            .map(String::as_str),
        Some("org-xxx")
    );
    assert_eq!(
        requests[0]
            .headers
            .get("bigmodel-project")
            .map(String::as_str),
        Some("proj_xxx")
    );
    assert_eq!(
        requests[0].headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    let wire = row.to_string();
    for secret in ["team-key", "org-xxx", "proj_xxx"] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
}

#[tokio::test]
async fn zaiteam_http_and_body_error_mapping_and_retry_after_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = zaiteam_fixture(
            status,
            String::from("{}"),
            (status == 429).then(|| String::from("0.7")),
        );
        let registry = registry_for(&fixture, env_credentials());
        let fetcher = registry("zaiteam").unwrap();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let outcome = fetcher(
            dispatch_request(json!({})),
            probe_context(CancellationToken::default(), reports.clone()),
        )
        .await;
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!(expected), "HTTP {status}");
        assert_eq!(fixture.requests.lock().unwrap().len(), 1);
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[700.0]);
        } else {
            assert!(reports.lock().unwrap().is_empty());
        }
    }
    for (code, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (500, "unavailable"),
    ] {
        let body = format!(r#"{{"code":{code},"msg":"gateway refusal"}}"#);
        let fixture = zaiteam_fixture(200, body, None);
        let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
        assert_eq!(row["status"], json!(expected), "body code {code}");
    }
}

#[tokio::test]
async fn zaiteam_retry_after_enters_runtime_backoff() {
    let fixture = zaiteam_fixture(429, String::from("{}"), Some(String::from("0.3")));
    let registry = registry_for(&fixture, env_credentials());
    let config = config_from_agent(true, "zaiteam", "fixed", 300_000.0).unwrap();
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
async fn zaiteam_global_fetch_transport_ignores_proxy_env_and_follows_redirects() {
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
                if request.path == "/final" {
                    write_response(&mut stream, 200, &quota_body(), None);
                } else {
                    let body = "";
                    let response = format!(
                        "HTTP/1.1 302 Found\r\nlocation: /final\r\ncontent-length: 0\r\nconnection: close\r\n\r\n{body}"
                    );
                    let _ = stream.write_all(response.as_bytes());
                }
            });
        }
    });
    let mut env = env_credentials();
    env.insert(
        String::from("HTTP_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    env.insert(
        String::from("HTTPS_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    env.insert(
        String::from("ALL_PROXY"),
        String::from("http://127.0.0.1:9"),
    );
    let registry = zaiteam_registry(env, format!("{base}/api/monitor/usage/quota/limit?type=2"));
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let paths = requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        vec![
            String::from("/api/monitor/usage/quota/limit?type=2"),
            String::from("/final"),
        ]
    );
}

#[tokio::test]
async fn zaiteam_missing_or_invalid_credentials_never_touch_network() {
    let fixture = zaiteam_fixture(200, quota_body(), None);
    let cases: Vec<(HashMap<String, String>, Value)> = vec![
        (HashMap::new(), json!({})),
        (
            HashMap::from([
                (
                    String::from("ZAI_TEAM_ORGANIZATION_ID"),
                    String::from("org"),
                ),
                (String::from("ZAI_TEAM_PROJECT_ID"), String::from("proj")),
            ]),
            json!({"zaiTeamApiKey":"   "}),
        ),
        (
            HashMap::from([(String::from("ZAI_TEAM_API_KEY"), String::from("team-key"))]),
            json!({}),
        ),
        (
            HashMap::from([
                (String::from("ZAI_TEAM_API_KEY"), String::from("team-key")),
                (
                    String::from("ZAI_TEAM_ORGANIZATION_ID"),
                    String::from("org"),
                ),
            ]),
            json!({}),
        ),
        (env_credentials(), json!({"zaiTeamOrganizationId": 42})),
        (
            HashMap::from([
                (
                    String::from("ZAI_TEAM_ORGANIZATION_ID"),
                    String::from("org"),
                ),
                (String::from("ZAI_TEAM_PROJECT_ID"), String::from("proj")),
            ]),
            json!({"zaiTeamApiKey":"\""}),
        ),
    ];
    for (env, config) in cases {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(&registry_for(&fixture, env), config).await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }
}

#[tokio::test]
async fn zaiteam_credential_priority_cleaning_and_truthy_explicit_block_match_js() {
    let fixture = zaiteam_fixture(200, quota_body(), None);
    let env = HashMap::from([
        (
            String::from("ZAI_TEAM_API_KEY"),
            String::from(" 'env-key' "),
        ),
        (
            String::from("BIGMODEL_TEAM_API_KEY"),
            String::from("bigmodel-key"),
        ),
        (
            String::from("ZAI_TEAM_ORGANIZATION_ID"),
            String::from("\"org-env\""),
        ),
        (
            String::from("ZAI_TEAM_PROJECT_ID"),
            String::from("proj-env"),
        ),
    ]);
    let row = fetch_row(
        &registry_for(&fixture, env),
        json!({
            "zaiTeamApiKey": "  \"explicit-key\"  ",
            "zaiTeamProjectId": " proj-explicit "
        }),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests[0].headers.get("authorization").map(String::as_str),
        Some("Bearer explicit-key")
    );
    assert_eq!(
        requests[0]
            .headers
            .get("bigmodel-organization")
            .map(String::as_str),
        Some("org-env")
    );
    assert_eq!(
        requests[0]
            .headers
            .get("bigmodel-project")
            .map(String::as_str),
        Some("proj-explicit")
    );
}

#[tokio::test]
async fn zaiteam_cancellation_and_provider_deadline_interrupt_in_flight_requests() {
    for use_cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                thread::spawn(move || {
                    let _request = read_head(&mut stream);
                    thread::sleep(Duration::from_secs(3));
                    write_response(&mut stream, 200, "{}", None);
                });
            }
        });
        let registry = zaiteam_registry_with_timeout(
            env_credentials(),
            format!("{base}/api/monitor/usage/quota/limit?type=2"),
            80,
        );
        let fetcher = registry("zaiteam").unwrap();
        let cancel = CancellationToken::default();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let started = Instant::now();
        let task = tokio::spawn(fetcher(
            dispatch_request(json!({})),
            probe_context(cancel.clone(), reports),
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        if use_cancel {
            cancel.cancel();
        }
        let outcome = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        let ProbeOutcome::Rows(rows) = outcome else {
            panic!("rows")
        };
        assert_eq!(rows[0]["status"], json!("unavailable"));
    }
}

#[tokio::test]
async fn openrouter_opendesign_zaiteam_and_unported_provider_dispatch_by_id() {
    let zai = zaiteam_fixture(200, quota_body(), None);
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
    let opendesign = start_fixture(|path| {
        if path.ends_with("/current") {
            (
                200,
                String::from(
                    r#"{"workspaceId":"workspace-a","workspaceName":"Design Studio","personalMembershipTier":"pro"}"#,
                ),
                None,
            )
        } else {
            (
                200,
                String::from(
                    r#"{"workspaceId":"workspace-a","eligible":true,"tier":"pro","windows":[{"durationSeconds":18000,"usedCredits":0,"limitCredits":20}]}"#,
                ),
                None,
            )
        }
    });
    let zai_registry = registry_for(&zai, env_credentials());
    let openrouter_registry = openrouter_registry(
        HashMap::from([(
            String::from("OPENROUTER_API_KEY"),
            String::from("sk-openrouter-secret"),
        )]),
        format!("{}/api/v1/key", openrouter.base),
        format!("{}/api/v1/credits", openrouter.base),
    );
    let opendesign_registry = opendesign_registry(
        HashMap::from([(
            String::from("OPENDESIGN_COOKIE"),
            String::from("session=opendesign-secret"),
        )]),
        format!("{}/api/v1/workspaces/", opendesign.base),
    );
    let registry = combined3(openrouter_registry, opendesign_registry, zai_registry);
    let config = config_from_agent(
        true,
        "openrouter,opendesign,zaiteam,claude",
        "fixed",
        300_000.0,
    )
    .unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    let rows = handle.current_snapshot()["providers"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rows.len(), 4);
    for provider in ["openrouter", "opendesign", "zaiteam"] {
        assert_eq!(
            rows.iter()
                .find(|row| row["provider"] == json!(provider))
                .unwrap()["status"],
            json!("ok"),
            "{provider}"
        );
    }
    assert_eq!(
        rows.iter()
            .find(|row| row["provider"] == json!("claude"))
            .unwrap()["status"],
        json!("notConfigured")
    );
    let wire = handle.current_snapshot().to_string();
    for secret in [
        "team-key",
        "org-xxx",
        "proj_xxx",
        "sk-openrouter-secret",
        "opendesign-secret",
    ] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
    handle.stop();
}

#[tokio::test]
async fn zaiteam_parser_preserves_credit_limits_numeric_strings_and_no_window_state() {
    let body = String::from(
        r#"{"code":200,"data":{"plan_type":"coding_pro","limits":[{"type":"CREDIT_LIMIT","unit":"3","number":"5","usage":"2000","currentValue":"620","remaining":"1379","percentage":"31"},{"type":"CREDIT_LIMIT","unit":"6","number":"1","usage":"10000","currentValue":"1248","remaining":"8751","percentage":"12"}]}}"#,
    );
    let fixture = zaiteam_fixture(200, body, None);
    let row = fetch_row(&registry_for(&fixture, env_credentials()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!("Coding Pro"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["kind"], json!("session"));
    assert_eq!(windows[0]["usedPercent"], json!(31.05));
    assert_eq!(windows[1]["kind"], json!("weekly"));
    assert_eq!(windows[1]["usedPercent"], json!(12.49));

    let empty = zaiteam_fixture(
        200,
        String::from(r#"{"code":500,"msg":"no plan","data":{"limits":[]}}"#),
        None,
    );
    let row = fetch_row(&registry_for(&empty, env_credentials()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 0);
    assert_eq!(
        row["accountKey"],
        json!("sha256:89d8362a1222fd191316aee64be55bfbb9516c81c0d4edd3bfe34bc19a6be7e4")
    );
}
