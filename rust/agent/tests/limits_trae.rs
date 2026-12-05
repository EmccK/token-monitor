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
    commandcode_registry, notion_registry, opendesign_registry, openrouter_registry,
    stepfun_registry, trae_registry, trae_registry_with_timeout, zaiteam_registry, zed_registry,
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
    let mut buffer = [0u8; 1024];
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
    let mut request_line = lines.next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_string();
    let path = request_line.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            if name == "content-length" {
                content_length = value.parse().unwrap_or(0);
            }
            headers.insert(name, value);
        }
    }
    let mut body = bytes[head_end + 4..].to_vec();
    while body.len() < content_length {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..count]);
    }
    body.truncate(content_length);
    RecordedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    }
}

fn write_response(
    stream: &mut std::net::TcpStream,
    status: u16,
    body: &str,
    retry_after: Option<&str>,
) {
    let retry = retry_after
        .map(|value| format!("retry-after: {value}\r\n"))
        .unwrap_or_default();
    let response = format!(
        "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}connection: close\r\n\r\n{}",
        status,
        body.len(),
        retry,
        body
    );
    let _ = stream.write_all(response.as_bytes());
}

fn start_fixture(
    route: impl Fn(&RecordedRequest) -> (u16, String, Option<String>) + Send + Sync + 'static,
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
                let (status, body, retry) = route(&request);
                write_response(&mut stream, status, &body, retry.as_deref());
            });
        }
    });
    Fixture { base, requests }
}

fn ide_body() -> String {
    json!({
        "user_entitlement_pack_list": [
            {"entitlement_base_info":{"quota":{"credits_limit":1000}},"usage":{"credits_amount":250}},
            {"entitlement_base_info":{"quota":{"credits_limit":"500"}},"usage":{"credits_amount":"100"}},
            {"entitlement_base_info":{"quota":{"credits_limit":0}},"usage":{"credits_amount":0}}
        ]
    })
    .to_string()
}

fn web_usage_body(total: f64, used: f64) -> String {
    json!({"is_credits_billing":true,"usage_summary":{"total_amount":total,"consumed_amount":used}})
        .to_string()
}

fn trae_fixture(token_body: String, usage_body: String) -> Fixture {
    start_fixture(move |request| {
        if request.path == "/cloudide/api/v3/common/GetUserToken" {
            (200, token_body.clone(), None)
        } else if request.path == "/trae/api/v2/pay/user_current_entitlement_list" {
            (200, usage_body.clone(), None)
        } else {
            (200, ide_body(), None)
        }
    })
}

fn trae_env() -> HashMap<String, String> {
    HashMap::from([(
        String::from("TOKEN_MONITOR_TRAE_COOKIE"),
        String::from("fixture-secret-trae-cookie"),
    )])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    trae_registry(env, fixture.base.clone())
}

fn dispatch_request(provider: &str, config: Value) -> DispatchRequest {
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

async fn fetch_row(registry: &LimitsFetcherRegistry, provider: &str, config: Value) -> Value {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry(provider).unwrap()(
        dispatch_request(provider, config),
        probe_context(CancellationToken::default(), reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows.into_iter().next().unwrap()
}

#[tokio::test]
async fn trae_cookie_success_matches_js_exchange_usage_headers_and_no_secret_leak() {
    let fixture = trae_fixture(
        json!({"Result":{"Token":"fixture-secret-exchanged-jwt"}}).to_string(),
        web_usage_body(15800.0, 2455.51),
    );
    let row = fetch_row(
        &registry_for(&fixture, trae_env()),
        "trae",
        json!({"traeAccessToken":"legacy-secret","traeDeviceId":"device-secret"}),
    )
    .await;
    assert_eq!(row["provider"], json!("trae"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["sourceDetail"], json!("managed"));
    assert_eq!(row["region"], json!("cn"));
    assert_eq!(
        row["accountKey"],
        json!("sha256:4b2ad8b6bbd7291450941b394fca7a5b29a74f3d48d76a42b235c70d8d0b72e2")
    );
    let window = &row["windows"].as_array().unwrap()[0];
    assert_eq!(window["kind"], json!("billing"));
    assert_eq!(window["metric"], json!("credits"));
    assert_eq!(window["currency"], json!("CREDITS"));
    assert_eq!(window["used"], json!(2455.51));
    assert_eq!(window["limit"], json!(15800));
    assert_eq!(window["remaining"], json!(13344.49));
    assert_eq!(window["resetsAt"], json!(null));
    assert_eq!(window["showMeter"], json!(true));
    assert_eq!(window["productId"], json!("trae"));
    assert_eq!(row["balance"]["amount"], json!(13344.49));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/cloudide/api/v3/common/GetUserToken");
    assert_eq!(requests[0].body, "{}");
    assert!(!requests[0].headers.contains_key("authorization"));
    assert_eq!(
        requests[1].path,
        "/trae/api/v2/pay/user_current_entitlement_list"
    );
    assert_eq!(
        requests[1].body,
        r#"{"require_usage":true,"full_data":true}"#
    );
    assert_eq!(
        requests[1].headers.get("authorization").map(String::as_str),
        Some("Cloud-IDE-JWT fixture-secret-exchanged-jwt")
    );
    for request in requests.iter() {
        assert_eq!(
            request.headers.get("cookie").map(String::as_str),
            Some("fixture-secret-trae-cookie")
        );
        assert_eq!(
            request.headers.get("origin").map(String::as_str),
            Some("https://www.trae.cn")
        );
        assert_eq!(
            request.headers.get("referer").map(String::as_str),
            Some("https://www.trae.cn/")
        );
        assert!(!request.headers.contains_key("x-device-id"));
    }
    let wire = row.to_string();
    for secret in [
        "fixture-secret-trae-cookie",
        "fixture-secret-exchanged-jwt",
        "legacy-secret",
        "device-secret",
    ] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
}

#[tokio::test]
async fn trae_legacy_ide_success_matches_js_pack_aggregation_headers_and_identity() {
    let fixture = trae_fixture(String::from("{}"), String::from("{}"));
    let registry = trae_registry(
        HashMap::from([
            (
                String::from("TOKEN_MONITOR_TRAE_ACCESS_TOKEN"),
                String::from("Cloud-IDE-JWT ide-secret"),
            ),
            (
                String::from("TRAE_DEVICE_ID"),
                String::from("device-secret"),
            ),
        ]),
        fixture.base.clone(),
    );
    let row = fetch_row(&registry, "trae", json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("api"));
    assert_eq!(row["sourceDetail"], json!("ide"));
    let window = &row["windows"][0];
    assert_eq!(window["used"], json!(350));
    assert_eq!(window["limit"], json!(1500));
    assert_eq!(window["remaining"], json!(1150));
    assert_eq!(window["resetsAt"], json!(null));
    assert_eq!(row["balance"]["amount"], json!(1150));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/trae/api/v2/pay/ide_user_ent_usage");
    assert_eq!(requests[0].body, "{}");
    assert_eq!(
        requests[0].headers.get("authorization").map(String::as_str),
        Some("Cloud-IDE-JWT ide-secret")
    );
    assert_eq!(
        requests[0].headers.get("x-device-id").map(String::as_str),
        Some("device-secret")
    );
    assert_eq!(
        requests[0].headers.get("x-user-region").map(String::as_str),
        Some("CN")
    );
    assert!(!requests[0].headers.contains_key("cookie"));
    let wire = row.to_string();
    assert!(!wire.contains("ide-secret"));
    assert!(!wire.contains("device-secret"));
}

#[tokio::test]
async fn trae_web_and_ide_error_mapping_retry_after_and_no_legacy_fallback_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        for fail_token in [true, false] {
            let fixture = start_fixture(move |request| {
                let failing = if fail_token {
                    request.path == "/cloudide/api/v3/common/GetUserToken"
                } else {
                    request.path == "/trae/api/v2/pay/user_current_entitlement_list"
                };
                if failing {
                    (status, String::from("{}"), None)
                } else if request.path == "/cloudide/api/v3/common/GetUserToken" {
                    (200, json!({"Result":{"Token":"jwt"}}).to_string(), None)
                } else {
                    (200, web_usage_body(100.0, 10.0), None)
                }
            });
            let registry = trae_registry(
                HashMap::from([
                    (String::from("TRAE_COOKIE"), String::from("web-secret")),
                    (
                        String::from("TRAE_ACCESS_TOKEN"),
                        String::from("legacy-secret"),
                    ),
                ]),
                fixture.base.clone(),
            );
            let fetcher = registry("trae").unwrap();
            let reports = Arc::new(Mutex::new(Vec::new()));
            let outcome = fetcher(
                dispatch_request("trae", json!({})),
                probe_context(CancellationToken::default(), reports.clone()),
            )
            .await;
            let ProbeOutcome::Rows(rows) = outcome else {
                panic!("rows")
            };
            assert_eq!(rows[0]["status"], json!(expected));
            assert!(rows[0]["windows"].as_array().unwrap().is_empty());
            assert_eq!(rows[0]["accountKey"], json!(""));
            assert!(
                !fixture
                    .requests
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|request| request.path == "/trae/api/v2/pay/ide_user_ent_usage")
            );
        }
    }

    let fixture = start_fixture(|request| {
        if request.path == "/cloudide/api/v3/common/GetUserToken" {
            (429, String::from("{}"), Some(String::from("0.3")))
        } else {
            (200, web_usage_body(100.0, 10.0), None)
        }
    });
    let registry = registry_for(
        &fixture,
        HashMap::from([(String::from("TRAE_COOKIE"), String::from("cookie"))]),
    );
    let fetcher = registry("trae").unwrap();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = fetcher(
        dispatch_request("trae", json!({})),
        probe_context(CancellationToken::default(), reports.clone()),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("rows")
    };
    assert_eq!(rows[0]["status"], json!("sourceRateLimited"));
    assert_eq!(reports.lock().unwrap().as_slice(), &[300.0]);
}

#[tokio::test]
async fn trae_body_level_auth_malformed_exchange_and_summary_fail_closed() {
    for (token_body, usage_body, expected) in [
        (json!({"code":1001}).to_string(), String::new(), "unauthorized"),
        (json!({"Result":{}}).to_string(), String::new(), "unavailable"),
        (json!({"Result":{"Token":"bad\r\ntoken"}}).to_string(), String::new(), "unavailable"),
        (json!({"Result":{"Token":"jwt"}}).to_string(), json!({"code":1001}).to_string(), "unauthorized"),
        (json!({"Result":{"Token":"jwt"}}).to_string(), json!({"user_entitlement_pack_list":[]}).to_string(), "unavailable"),
        (json!({"Result":{"Token":"jwt"}}).to_string(), json!({"is_credits_billing":true,"usage_summary":{"total_amount":100,"consumed_amount":"20"}}).to_string(), "unavailable"),
    ] {
        let fixture = trae_fixture(token_body, usage_body);
        let row = fetch_row(&registry_for(&fixture, HashMap::from([(String::from("TRAE_COOKIE"), String::from("cookie"))])), "trae", json!({})).await;
        assert_eq!(row["status"], json!(expected));
        assert!(row["windows"].as_array().unwrap().is_empty());
    }
}

#[tokio::test]
async fn trae_missing_invalid_priority_unicode_trim_and_shadowing_match_js() {
    let fixture = trae_fixture(
        json!({"Result":{"Token":"jwt"}}).to_string(),
        web_usage_body(100.0, 10.0),
    );
    let empty_registry = registry_for(&fixture, HashMap::new());
    let row = fetch_row(&empty_registry, "trae", json!({})).await;
    assert_eq!(row["status"], json!("notConfigured"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 0);

    // Absent, null, empty and invalid explicit settings all clean to absent and fall back to env.
    let registry = registry_for(
        &fixture,
        HashMap::from([(String::from("TRAE_COOKIE"), String::from("env-secret"))]),
    );
    for config in [
        json!({}),
        json!({"traeCookie":null}),
        json!({"traeCookie":""}),
        json!({"traeCookie":"bad\r\ninjected"}),
        json!({"traeCookie":"'"}),
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(&registry, "trae", config).await;
        assert_eq!(row["status"], json!("ok"));
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), before + 2);
        assert_eq!(
            requests[before].headers.get("cookie").map(String::as_str),
            Some("env-secret")
        );
        drop(requests);
    }

    // A nonempty copied prefix is selected before normalization and therefore can shadow env.
    let registry = registry_for(
        &fixture,
        HashMap::from([(String::from("TRAE_ACCESS_TOKEN"), String::from("env-token"))]),
    );
    let row = fetch_row(&registry, "trae", json!({"traeAccessToken":"\u{feff}\"Authorization: Cloud-IDE-JWT explicit-secret\"\u{feff}"})).await;
    assert_eq!(row["status"], json!("ok"));
    {
        let requests = fixture.requests.lock().unwrap();
        let ide = requests
            .iter()
            .find(|request| request.path.ends_with("ide_user_ent_usage"))
            .unwrap();
        assert_eq!(
            ide.headers.get("authorization").map(String::as_str),
            Some("Cloud-IDE-JWT explicit-secret")
        );
    }

    // firstSetting selects a nonempty pre-normalization value; if the scheme strip
    // then leaves nothing, that selected value still shadows lower-priority env lanes.
    for (key, value, env_name) in [
        ("traeAccessToken", "Authorization:", "TRAE_ACCESS_TOKEN"),
        ("traeCookie", "Cookie:", "TRAE_COOKIE"),
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let registry = registry_for(
            &fixture,
            HashMap::from([(String::from(env_name), String::from("env-secret"))]),
        );
        let row = fetch_row(
            &registry,
            "trae",
            Value::Object(serde_json::Map::from_iter([(
                String::from(key),
                Value::String(String::from(value)),
            )])),
        )
        .await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }

    let before = fixture.requests.lock().unwrap().len();
    let registry = registry_for(&fixture, HashMap::new());
    let row = fetch_row(
        &registry,
        "trae",
        json!({"traeAccessToken":"token\ninjected"}),
    )
    .await;
    assert_eq!(row["status"], json!("notConfigured"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before);
}

#[tokio::test]
async fn trae_zero_and_overdrawn_web_credit_shapes_match_js() {
    for (total, used) in [(0.0, 0.0), (0.0, 5.0), (100.0, 125.0)] {
        let fixture = trae_fixture(
            json!({"Result":{"Token":"jwt"}}).to_string(),
            web_usage_body(total, used),
        );
        let row = fetch_row(
            &registry_for(
                &fixture,
                HashMap::from([(String::from("TRAE_COOKIE"), String::from("cookie"))]),
            ),
            "trae",
            json!({}),
        )
        .await;
        assert_eq!(row["status"], json!("ok"));
        assert_eq!(row["balance"]["amount"], json!(0));
        assert_eq!(row["windows"][0]["used"].as_f64(), Some(used));
        assert_eq!(row["windows"][0]["showMeter"], json!(total > 0.0));
        assert_eq!(row["windows"][0]["resetsAt"], json!(null));
    }
}

#[tokio::test]
async fn trae_cancellation_and_per_request_deadline_interrupt_network_or_body_read() {
    for use_cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                thread::spawn(move || {
                    let _request = read_request(&mut stream);
                    thread::sleep(Duration::from_secs(3));
                    write_response(&mut stream, 200, "{}", None);
                });
            }
        });
        let registry = trae_registry_with_timeout(
            HashMap::from([(String::from("TRAE_COOKIE"), String::from("cookie"))]),
            base,
            if use_cancel { 3_000 } else { 80 },
        );
        let cancel = CancellationToken::default();
        let started = Instant::now();
        let task = tokio::spawn(registry("trae").unwrap()(
            dispatch_request("trae", json!({})),
            probe_context(cancel.clone(), Arc::new(Mutex::new(Vec::new()))),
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
async fn trae_direct_transport_ignores_proxy_env_and_rejects_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let seen = seen.clone();
            thread::spawn(move || {
                let request = read_request(&mut stream);
                seen.lock().unwrap().push(request.clone());
                let body = web_usage_body(100.0, 10.0);
                let response = if request.path == "/final" {
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    String::from(
                        "HTTP/1.1 302 Found\r\nlocation: /final\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                };
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    let mut env = trae_env();
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        env.insert(String::from(name), String::from("http://127.0.0.1:9"));
    }
    let row = fetch_row(&trae_registry(env, base), "trae", json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(
        !requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path == "/final")
    );
}

#[tokio::test]
async fn trae_retry_after_enters_runtime_backoff() {
    let fixture = start_fixture(|request| {
        if request.path == "/cloudide/api/v3/common/GetUserToken" {
            (429, String::from("{}"), Some(String::from("0.3")))
        } else {
            (200, web_usage_body(100.0, 10.0), None)
        }
    });
    let registry = registry_for(&fixture, trae_env());
    let config = config_from_agent(true, "trae", "fixed", 300_000.0).unwrap();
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

fn simple_fixture(path_body: Vec<(&'static str, &'static str)>) -> Fixture {
    start_fixture(move |request| {
        for (prefix, body) in &path_body {
            if request.path.starts_with(prefix) {
                return (200, String::from(*body), None);
            }
        }
        (200, String::from("{}"), None)
    })
}

fn combined8(registries: [LimitsFetcherRegistry; 8]) -> LimitsFetcherRegistry {
    Arc::new(move |provider| registries.iter().find_map(|registry| registry(provider)))
}

#[tokio::test]
async fn eight_ported_providers_dispatch_by_id_and_unported_stays_not_configured() {
    let openrouter = simple_fixture(vec![
        (
            "/api/v1/key",
            r#"{"data":{"usage":2,"limit":10,"limit_remaining":8,"limit_reset":"monthly","is_free_tier":false}}"#,
        ),
        (
            "/api/v1/credits",
            r#"{"data":{"total_credits":20,"total_usage":5}}"#,
        ),
    ]);
    let opendesign = simple_fixture(vec![
        (
            "/api/v1/workspaces/current",
            r#"{"workspaceId":"workspace-a","workspaceName":"Design Studio","personalMembershipTier":"pro"}"#,
        ),
        (
            "/api/v1/workspaces/workspace-a/billing/coding-plan-usage",
            r#"{"workspaceId":"workspace-a","eligible":true,"tier":"pro","windows":[{"durationSeconds":18000,"usedCredits":0,"limitCredits":20}]}"#,
        ),
    ]);
    let zaiteam = simple_fixture(vec![(
        "/api/monitor/usage/quota/limit",
        r#"{"code":200,"data":{"level":"max","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"usage":1000,"currentValue":120,"remaining":850,"percentage":12.5}]},"success":true}"#,
    )]);
    let zed = simple_fixture(vec![
        (
            "/api/billing/usage",
            r#"{"plan":"token_based_zed_student","current_usage":{"token_spend_in_cents":250,"token_spend":{"spend_in_cents":250,"limit_in_cents":1000},"edit_predictions":{"used":500,"limit":2000,"remaining":1500}}}"#,
        ),
        (
            "/api/billing/subscription",
            r#"{"subscription":{"name":"Zed Student","period":{"end_at":"2026-10-01T00:00:00.000Z"}}}"#,
        ),
    ]);
    let notion = simple_fixture(vec![
        (
            "/api/v3/getSpaces",
            include_str!("../../../tests/fixtures/notionSpaces.json"),
        ),
        (
            "/api/v3/getCreditRateLimitStatus",
            include_str!("../../../tests/fixtures/notionAllowance.json"),
        ),
    ]);
    let trae = trae_fixture(
        json!({"Result":{"Token":"jwt"}}).to_string(),
        web_usage_body(100.0, 10.0),
    );
    let commandcode = simple_fixture(vec![(
        "/internal/billing/credits",
        r#"{"credits":{"monthlyCredits":8,"purchasedCredits":0}}"#,
    )]);
    let stepfun = simple_fixture(vec![
        (
            "/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit",
            r#"{"status":1,"five_hour_usage_left_rate":0.5,"five_hour_usage_reset_time":1780000000,"weekly_usage_left_rate":0.5,"weekly_usage_reset_time":1781000000}"#,
        ),
        (
            "/api/step.openapi.devcenter.Dashboard/GetStepPlanStatus",
            r#"{"status":1,"subscription":{"name":"Pro"}}"#,
        ),
    ]);

    let registry = combined8([
        openrouter_registry(
            HashMap::from([(
                String::from("OPENROUTER_API_KEY"),
                String::from("sk-openrouter-secret"),
            )]),
            format!("{}/api/v1/key", openrouter.base),
            format!("{}/api/v1/credits", openrouter.base),
        ),
        opendesign_registry(
            HashMap::from([(
                String::from("OPENDESIGN_COOKIE"),
                String::from("session=opendesign-secret"),
            )]),
            format!("{}/api/v1/workspaces/", opendesign.base),
        ),
        zaiteam_registry(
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
            ]),
            format!("{}/api/monitor/usage/quota/limit?type=2", zaiteam.base),
        ),
        zed_registry(
            HashMap::from([(
                String::from("ZED_COOKIE"),
                String::from("zed.session=zed-secret"),
            )]),
            format!("{}/api/billing/usage", zed.base),
            format!("{}/api/billing/subscription", zed.base),
        ),
        notion_registry(
            HashMap::from([
                (
                    String::from("TOKEN_MONITOR_NOTION_COOKIE"),
                    String::from("notion-secret"),
                ),
                (
                    String::from("TOKEN_MONITOR_NOTION_WORKSPACE_ID"),
                    String::from("F190126B044543EC94DDF069AD1AA064"),
                ),
            ]),
            format!("{}/api/v3/getSpaces", notion.base),
            format!("{}/api/v3/getCreditRateLimitStatus", notion.base),
        ),
        trae_registry(
            HashMap::from([(String::from("TRAE_COOKIE"), String::from("trae-secret"))]),
            trae.base.clone(),
        ),
        commandcode_registry(
            HashMap::from([(
                String::from("COMMANDCODE_COOKIE"),
                String::from("commandcode_prod_.session_token=commandcode-secret"),
            )]),
            format!("{}/internal/billing/credits", commandcode.base),
            format!("{}/internal/billing/subscriptions", commandcode.base),
        ),
        stepfun_registry(
            HashMap::from([(
                String::from("STEPFUN_TOKEN"),
                String::from("stepfun-secret"),
            )]),
            format!(
                "{}/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit",
                stepfun.base
            ),
            format!(
                "{}/api/step.openapi.devcenter.Dashboard/GetStepPlanStatus",
                stepfun.base
            ),
            format!(
                "{}/passport/proto.api.passport.v1.PassportService/RefreshToken",
                stepfun.base
            ),
        ),
    ]);
    let config = config_from_agent(
        true,
        "openrouter,opendesign,zaiteam,zed,notion,trae,commandcode,stepfun,claude",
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
    assert_eq!(rows.len(), 9);
    for provider in [
        "openrouter",
        "opendesign",
        "zaiteam",
        "zed",
        "notion",
        "trae",
        "commandcode",
        "stepfun",
    ] {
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
        "sk-openrouter-secret",
        "opendesign-secret",
        "team-key",
        "org-xxx",
        "proj_xxx",
        "zed-secret",
        "notion-secret",
        "trae-secret",
        "commandcode-secret",
        "stepfun-secret",
        "jwt",
    ] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
    handle.stop();
}

#[tokio::test]
async fn trae_ide_pack_shapes_fail_closed_like_js() {
    for (body, expected_status, expected_limit) in [
        (
            json!({"user_entitlement_pack_list":[
                {"entitlement_base_info":{"quota":{"credits_limit":2000}},"usage":{}},
                {"entitlement_base_info":{"quota":{"credits_limit":500,"enable_solo_lite":true}},"usage":{"credits_amount":500}},
                {"entitlement_base_info":{"quota":{"enable_solo_agent":true}},"usage":{}}
            ]}),
            "ok",
            2500.0,
        ),
        (
            json!({"user_entitlement_pack_list":[
                {"entitlement_base_info":{"quota":{"credits_limit":100}},"usage":{"credits_amount":10}},
                {"entitlement_base_info":{"quota":{"enable_solo_lite":true}},"usage":{"credits_amount":5}}
            ]}),
            "unavailable",
            0.0,
        ),
        (
            json!({"user_entitlement_pack_list":[{"entitlement_base_info":{"quota":{"credits_limit":100}},"usage":{"credits_amount":125}}]}),
            "ok",
            100.0,
        ),
        (
            json!({"userEntitlementPackList":[{"entitlementBaseInfo":{"quota":{"creditsLimit":"100"}},"usage":{"creditsAmount":"20"}}]}),
            "ok",
            100.0,
        ),
    ] {
        let fixture = start_fixture(move |_request| (200, body.to_string(), None));
        let registry = trae_registry(
            HashMap::from([(String::from("TRAE_ACCESS_TOKEN"), String::from("token"))]),
            fixture.base.clone(),
        );
        let row = fetch_row(&registry, "trae", json!({})).await;
        assert_eq!(row["status"], json!(expected_status));
        if expected_status == "ok" {
            assert_eq!(row["windows"][0]["limit"].as_f64(), Some(expected_limit));
        } else {
            assert!(row["windows"].as_array().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn trae_deadline_interrupts_response_body_read() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            thread::spawn(move || {
                let _request = read_request(&mut stream);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 1000\r\n\r\n{\"Result\":",
                );
                thread::sleep(Duration::from_secs(3));
            });
        }
    });
    let registry = trae_registry_with_timeout(
        HashMap::from([(String::from("TRAE_COOKIE"), String::from("cookie"))]),
        base,
        80,
    );
    let started = Instant::now();
    let row = fetch_row(&registry, "trae", json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn trae_cookie_refresh_exchanges_current_cookie_every_time() {
    let fixture = start_fixture(|request| {
        if request.path == "/cloudide/api/v3/common/GetUserToken" {
            let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
            (
                200,
                json!({"Result":{"Token":format!("jwt-{cookie}")}}).to_string(),
                None,
            )
        } else {
            (200, web_usage_body(100.0, 10.0), None)
        }
    });
    let registry = registry_for(&fixture, HashMap::new());
    for cookie in ["sessionid=a", "sessionid=b", "sessionid=b"] {
        let row = fetch_row(&registry, "trae", json!({"traeCookie":cookie})).await;
        assert_eq!(row["status"], json!("ok"));
    }
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    for index in [0, 2, 4] {
        let cookie = requests[index].headers.get("cookie").unwrap();
        assert!(!requests[index].headers.contains_key("authorization"));
        assert_eq!(
            requests[index + 1]
                .headers
                .get("authorization")
                .map(String::as_str),
            Some(format!("Cloud-IDE-JWT jwt-{cookie}").as_str())
        );
    }
}
