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
    commandcode_registry, mistral_registry, notion_registry, opendesign_registry,
    openrouter_registry, qoder_registry, qoder_registry_with_timeout, registry_from_env,
    stepfun_registry, trae_registry, zaiteam_registry, zed_registry,
};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

const USAGE_PATH: &str = "/api/v2/me/usages/big_model_credits";
const SHARED_PATH: &str = "/api/v1/me/organization-shared-usages/big_model_credits";
const PLAN_PATH: &str = "/api/v1/me/userplan";
const COOKIE: &str = "qoderuid=u123; a=b";
const COOKIE_KEY: &str = "sha256:227277025cdbfcc702c2f2139b33662b7dfbaffd42895aebb02f42deee5a6cc3";
const USER_KEY: &str = "sha256:acce8e869c7cdd130f109581f9c5e957675f905d754f33abd0cfc955658b9f69";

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
        404 => "Not Found",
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

fn usage_body() -> String {
    String::from(
        r#"{"data":{"userId":"u123","totalQuota":{"quotaSummary":{"usedValue":"250","limitValue":"1000","remainingValue":"750","usagePercentage":25,"unit":"credits"}},"nextResetAt":1790000000}}"#,
    )
}

fn zero_usage_body() -> String {
    String::from(
        r#"{"data":{"userId":"u123","totalQuota":{"quotaSummary":{"usedValue":0,"limitValue":0,"remainingValue":0}}}}"#,
    )
}

fn shared_body() -> String {
    String::from(
        r#"{"data":{"user_id":"u123","sharedQuota":{"quotaSummary":{"usedValue":"100","limitValue":"500","remainingValue":"400","unit":"credits"}}}}"#,
    )
}

fn plan_body() -> String {
    String::from(
        r#"{"data":{"plan_tier":"PRO_TRIAL","nextRefreshDate":"2026-11-01T00:00:00.000Z"}}"#,
    )
}

fn qoder_fixture(usage_status: u16, shared_status: u16, plan_status: u16) -> Fixture {
    start_fixture(move |path| {
        let (status, body) = match path {
            USAGE_PATH => (usage_status, usage_body()),
            SHARED_PATH => (shared_status, shared_body()),
            PLAN_PATH => (plan_status, plan_body()),
            _ => (404, String::from("{}")),
        };
        (status, body, None)
    })
}

fn env_cookie() -> HashMap<String, String> {
    HashMap::from([(String::from("QODER_COOKIE"), String::from(COOKIE))])
}

fn registry_for(fixture: &Fixture, env: HashMap<String, String>) -> LimitsFetcherRegistry {
    qoder_registry(env, fixture.base.clone(), fixture.base.clone())
}

fn dispatch_request(config: Value) -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: String::from("qoder"),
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

async fn fetch_rows(registry: &LimitsFetcherRegistry, config: Value) -> Vec<Value> {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let outcome = registry("qoder").unwrap()(
        dispatch_request(config),
        probe_context(CancellationToken::default(), reports),
    )
    .await;
    let ProbeOutcome::Rows(rows) = outcome else {
        panic!("provider must return rows")
    };
    rows
}

async fn fetch_row(registry: &LimitsFetcherRegistry, config: Value) -> Value {
    fetch_rows(registry, config)
        .await
        .into_iter()
        .next()
        .unwrap()
}

#[tokio::test]
async fn qoder_success_matches_js_normalize_serial_requests_headers_identity_and_no_secret_leak() {
    let fixture = qoder_fixture(200, 200, 200);
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["provider"], json!("qoder"));
    assert_eq!(row["source"], json!("web"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountKey"], json!(USER_KEY));
    assert_eq!(row["accountKeyPortable"], json!(true));
    assert_eq!(row["accountKeyAliases"], json!([COOKIE_KEY]));
    assert_eq!(row["accountLabel"], json!("Pro Trial"));
    assert_eq!(row["planLabel"], json!(""));
    assert_eq!(row["region"], json!("global"));
    let windows = row["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["label"], json!("Credits"));
    assert_eq!(windows[0]["used"], json!(250));
    assert_eq!(windows[0]["limit"], json!(1000));
    assert_eq!(windows[0]["remaining"], json!(750));
    assert_eq!(windows[0]["usedPercent"], json!(25));
    assert_eq!(windows[0]["resetsAt"], json!("2026-09-21T14:13:20.000Z"));
    assert_eq!(windows[0]["productId"], json!("qoder"));
    assert_eq!(windows[1]["label"], json!("Team credits"));
    assert_eq!(windows[1]["used"], json!(100));
    assert_eq!(windows[1]["limit"], json!(500));
    assert_eq!(windows[1]["usedPercent"], json!(20));
    assert_eq!(windows[1]["resetsAt"], json!("2026-11-01T00:00:00.000Z"));
    assert_eq!(windows[1]["productId"], json!("qoder"));

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.path.as_str())
            .collect::<Vec<_>>(),
        vec![USAGE_PATH, SHARED_PATH, PLAN_PATH]
    );
    let usage = &requests[0];
    assert_eq!(
        usage.headers.get("cookie").map(String::as_str),
        Some(COOKIE)
    );
    assert_eq!(
        usage.headers.get("accept").map(String::as_str),
        Some("application/json, text/plain, */*")
    );
    assert_eq!(
        usage.headers.get("accept-language").map(String::as_str),
        Some("en-US,en;q=0.9")
    );
    assert_eq!(
        usage.headers.get("origin").map(String::as_str),
        Some(fixture.base.as_str())
    );
    assert_eq!(
        usage.headers.get("referer").map(String::as_str),
        Some(format!("{}/account/usage", fixture.base).as_str())
    );
    assert_eq!(
        usage.headers.get("x-requested-with").map(String::as_str),
        Some("XMLHttpRequest")
    );
    assert_eq!(
        usage.headers.get("bx-v").map(String::as_str),
        Some("2.5.35")
    );
    assert!(usage.headers.get("user-agent").is_some_and(|value| {
        value.starts_with("Mozilla/5.0") && value.contains("Chrome/143.0.0.0")
    }));
    let wire = row.to_string();
    for secret in [COOKIE, "a=b", "qoderuid=u123"] {
        assert!(!wire.contains(secret), "secret leaked: {secret}");
    }
}

#[tokio::test]
async fn qoder_usage_http_error_mapping_and_retry_after_match_js() {
    for (status, expected) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (429, "sourceRateLimited"),
        (500, "unavailable"),
    ] {
        let fixture = start_fixture(move |path| {
            let retry = (path == USAGE_PATH && status == 429).then(|| String::from("0.7"));
            (
                if path == USAGE_PATH { status } else { 200 },
                if path == USAGE_PATH {
                    String::from("{}")
                } else {
                    usage_body()
                },
                retry,
            )
        });
        let registry = registry_for(&fixture, env_cookie());
        let fetcher = registry("qoder").unwrap();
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
        assert!(rows[0]["windows"].as_array().unwrap().is_empty());
        assert_eq!(fixture.requests.lock().unwrap().len(), 1);
        if status == 429 {
            assert_eq!(reports.lock().unwrap().as_slice(), &[700.0]);
        } else {
            assert!(reports.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn qoder_shared_soft_fail_partial_success_and_hard_failures_match_js() {
    let fixture = qoder_fixture(200, 401, 200);
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 1);
    assert_eq!(row["invalidateCachedWindowLabels"], json!([]));

    for (status, expected, windows) in [
        (403, "ok", 1),
        (404, "ok", 1),
        (429, "sourceRateLimited", 0),
        (500, "unavailable", 0),
    ] {
        let fixture = qoder_fixture(200, status, 200);
        let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
        assert_eq!(row["status"], json!(expected), "shared HTTP {status}");
        assert_eq!(row["windows"].as_array().unwrap().len(), windows);
    }

    let fixture = start_fixture(|path| {
        (
            200,
            match path {
                USAGE_PATH => zero_usage_body(),
                SHARED_PATH => shared_body(),
                PLAN_PATH => plan_body(),
                _ => String::from("{}"),
            },
            None,
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["windows"].as_array().unwrap().len(), 1);
    assert_eq!(row["windows"][0]["label"], json!("Team credits"));

    let fixture = start_fixture(|path| {
        (
            if path == SHARED_PATH { 401 } else { 200 },
            match path {
                USAGE_PATH => zero_usage_body(),
                SHARED_PATH => shared_body(),
                PLAN_PATH => plan_body(),
                _ => String::from("{}"),
            },
            None,
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
}

#[tokio::test]
async fn qoder_plan_failure_is_optional_and_invalid_payloads_fail_soft() {
    for plan_status in [401, 403, 429, 500] {
        let fixture = qoder_fixture(200, 200, plan_status);
        let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
        assert_eq!(row["status"], json!("ok"), "plan HTTP {plan_status}");
        assert_eq!(row["accountLabel"], json!(""));
        assert_eq!(row["windows"][1]["resetsAt"], json!(null));
    }

    let fixture = start_fixture(|path| {
        (
            200,
            match path {
                USAGE_PATH => String::from("not-json"),
                SHARED_PATH => shared_body(),
                PLAN_PATH => plan_body(),
                _ => String::from("{}"),
            },
            None,
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);

    let fixture = start_fixture(|path| {
        (
            200,
            match path {
                USAGE_PATH => String::from(r#"{"data":{}}"#),
                SHARED_PATH => shared_body(),
                PLAN_PATH => plan_body(),
                _ => String::from("{}"),
            },
            None,
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 3);

    let fixture = start_fixture(|path| {
        (
            200,
            match path {
                USAGE_PATH => usage_body(),
                SHARED_PATH => String::from(r#"{"data":{}}"#),
                PLAN_PATH => plan_body(),
                _ => String::from("{}"),
            },
            None,
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));
}

#[tokio::test]
async fn qoder_nullish_camel_snake_fallback_and_zero_truthiness_match_js() {
    let usage = String::from(
        r#"{"data":{"userId":"u123","totalQuota":{"quotaSummary":{"usedValue":0,"used_value":999,"limitValue":null,"limit_value":"100","remainingValue":null,"remaining_value":"100","usagePercentage":null}},"nextResetAt":1790000000}}"#,
    );
    let missing_shared_usage = usage.clone();
    let fixture = start_fixture(move |path| {
        (
            200,
            match path {
                USAGE_PATH => missing_shared_usage.clone(),
                SHARED_PATH => String::from(r#"{"data":{"sharedQuota":null}}"#),
                PLAN_PATH => plan_body(),
                _ => String::from("{}"),
            },
            None,
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["status"], json!("unavailable"));

    let valid_usage = usage.clone();
    let fixture = start_fixture(move |path| {
        (
            200,
            match path {
                USAGE_PATH => valid_usage.clone(),
                SHARED_PATH => shared_body(),
                PLAN_PATH => plan_body(),
                _ => String::from("{}"),
            },
            None,
        )
    });
    let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let personal = &row["windows"][0];
    assert_eq!(personal["used"], json!(0));
    assert_eq!(personal["limit"], json!(100));
    assert_eq!(personal["remaining"], json!(100));
    assert_eq!(personal["usedPercent"], json!(0));
}

#[tokio::test]
async fn qoder_unknown_plan_regex_boundaries_and_unicode_whitespace_match_js() {
    for (tier, expected) in [
        ("x-pro  plus-y", "X Pro+ Y"),
        ("__x pro plus y__", "X Pro+ Y"),
        ("pro  plusplus", "Pro Plusplus"),
        ("apro plus", "Apro Plus"),
        ("ORGANIZATION_PLAN_TIER_PROPLUS", "Pro+"),
    ] {
        let body = format!(
            r#"{{"data":{{"plan_tier":"{tier}","nextRefreshDate":"2026-11-01T00:00:00.000Z"}}}}"#
        );
        let fixture = start_fixture(move |path| {
            (
                200,
                match path {
                    USAGE_PATH => usage_body(),
                    SHARED_PATH => shared_body(),
                    PLAN_PATH => body.clone(),
                    _ => String::from("{}"),
                },
                None,
            )
        });
        let row = fetch_row(&registry_for(&fixture, env_cookie()), json!({})).await;
        assert_eq!(row["accountLabel"], json!(expected), "{tier}");
    }
}

#[tokio::test]
async fn qoder_missing_shadowed_priority_cleaning_and_invalid_credentials_never_leak() {
    let fixture = qoder_fixture(200, 200, 200);
    for (env, config) in [
        (HashMap::new(), json!({})),
        (HashMap::new(), json!({"qoderCookie": 42})),
        (
            HashMap::from([(
                String::from("TOKEN_MONITOR_QODER_COOKIE"),
                String::from("   "),
            )]),
            json!({}),
        ),
    ] {
        let before = fixture.requests.lock().unwrap().len();
        let row = fetch_row(&registry_for(&fixture, env), config).await;
        assert_eq!(row["status"], json!("notConfigured"));
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
    }

    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(
        &registry_for(&fixture, HashMap::new()),
        json!({"qoderCookie":"qoderuid=u123; a=\u{100}"}),
    )
    .await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before);

    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(
        &registry_for(&fixture, HashMap::new()),
        json!({"qoderCookie":"\u{feff}qoderuid=u123; a=bytes\u{feff}"}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    assert!(fixture.requests.lock().unwrap().len() > before);

    let env = HashMap::from([
        (
            String::from("QODER_COOKIE"),
            String::from("qoderuid=u123; a=b"),
        ),
        (
            String::from("TOKEN_MONITOR_QODER_COOKIE"),
            String::from("qoderuid=wrong"),
        ),
    ]);
    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(&registry_for(&fixture, env.clone()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let observed = {
        let requests = fixture.requests.lock().unwrap();
        requests
            .iter()
            .skip(before)
            .find(|request| request.path == USAGE_PATH)
            .unwrap()
            .headers
            .get("cookie")
            .cloned()
    };
    assert_eq!(observed.as_deref(), Some(COOKIE));

    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(
        &registry_for(&fixture, env),
        json!({"qoderCookie":"  \"\u{feff}qoderuid=u123; a=b\u{feff}\"  "}),
    )
    .await;
    assert_eq!(row["status"], json!("ok"));
    let observed = {
        let requests = fixture.requests.lock().unwrap();
        requests
            .iter()
            .skip(before)
            .find(|request| request.path == USAGE_PATH)
            .unwrap()
            .headers
            .get("cookie")
            .cloned()
    };
    assert_eq!(observed.as_deref(), Some(COOKIE));

    let before = fixture.requests.lock().unwrap().len();
    let row = fetch_row(
        &registry_for(&fixture, HashMap::new()),
        json!({"qoderCookie":"qoderuid=u123; a=b\nInjected: yes"}),
    )
    .await;
    assert_eq!(row["status"], json!("unavailable"));
    assert_eq!(fixture.requests.lock().unwrap().len(), before);

    let before = fixture.requests.lock().unwrap().len();
    let env = HashMap::from([(
        String::from("TOKEN_MONITOR_QODER_COOKIE"),
        String::from(COOKIE),
    )]);
    let row = fetch_row(&registry_for(&fixture, env), json!({"qoderCookie":"   "})).await;
    assert_eq!(row["status"], json!("ok"));
    assert!(fixture.requests.lock().unwrap().len() > before);
}

#[tokio::test]
async fn qoder_site_selection_and_truthiness_shadowing_match_js() {
    let global = qoder_fixture(200, 200, 200);
    let cn = qoder_fixture(200, 200, 200);
    let registry = qoder_registry(env_cookie(), global.base.clone(), cn.base.clone());
    let row = fetch_row(&registry, json!({"qoderSite":" CN "})).await;
    assert_eq!(row["region"], json!("cn"));
    assert!(cn.requests.lock().unwrap().len() >= 3);
    assert!(global.requests.lock().unwrap().is_empty());

    let global_before = global.requests.lock().unwrap().len();
    let cn_before = cn.requests.lock().unwrap().len();
    let env = HashMap::from([
        (String::from("QODER_COOKIE"), String::from(COOKIE)),
        (String::from("QODER_SITE"), String::from("cn")),
        (
            String::from("TOKEN_MONITOR_QODER_SITE"),
            String::from("global"),
        ),
    ]);
    let row = fetch_row(
        &qoder_registry(env, global.base.clone(), cn.base.clone()),
        json!({"qoderSite":"anything-truthy"}),
    )
    .await;
    assert_eq!(row["region"], json!("global"));
    assert!(global.requests.lock().unwrap().len() > global_before);
    assert_eq!(cn.requests.lock().unwrap().len(), cn_before);

    let env = HashMap::from([
        (String::from("QODER_COOKIE"), String::from(COOKIE)),
        (
            String::from("TOKEN_MONITOR_QODER_SITE"),
            String::from("china"),
        ),
    ]);
    let row = fetch_row(
        &qoder_registry(env, global.base.clone(), cn.base.clone()),
        json!({"qoderSite":""}),
    )
    .await;
    assert_eq!(row["region"], json!("cn"));
}

#[tokio::test]
async fn qoder_each_request_has_an_independent_deadline_and_slow_plan_is_swallowed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            thread::spawn(move || {
                let request = read_head(&mut stream);
                if request.path == PLAN_PATH {
                    thread::sleep(Duration::from_millis(300));
                    write_response(&mut stream, 200, &plan_body(), None);
                } else {
                    let body = if request.path == USAGE_PATH {
                        usage_body()
                    } else {
                        shared_body()
                    };
                    write_response(&mut stream, 200, &body, None);
                }
            });
        }
    });
    let registry = qoder_registry_with_timeout(env_cookie(), base.clone(), base, 80);
    let started = Instant::now();
    let row = fetch_row(&registry, json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["accountLabel"], json!(""));
    assert_eq!(row["windows"].as_array().unwrap().len(), 2);
    assert!(started.elapsed() < Duration::from_millis(250));
}

#[tokio::test]
async fn qoder_cancellation_and_provider_deadline_interrupt_in_flight_requests() {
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
        let registry = qoder_registry_with_timeout(
            env_cookie(),
            base.clone(),
            base,
            if use_cancel { 3_000 } else { 80 },
        );
        let fetcher = registry("qoder").unwrap();
        let cancel = CancellationToken::default();
        let started = Instant::now();
        let task = tokio::spawn(fetcher(
            dispatch_request(json!({})),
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
async fn qoder_default_fetch_transport_ignores_proxy_env_and_follows_redirects() {
    // reqwest needs a Location header to follow; use a tiny custom server here.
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
                let (status, body, extra) = match request.path.as_str() {
                    USAGE_PATH => (302, String::from(""), String::from("location: /final\r\n")),
                    "/final" => (200, usage_body(), String::new()),
                    SHARED_PATH => (200, shared_body(), String::new()),
                    PLAN_PATH => (200, plan_body(), String::new()),
                    _ => (404, String::from("{}"), String::new()),
                };
                let reason = if status == 302 { "Found" } else { "OK" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    let mut env = env_cookie();
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        env.insert(String::from(name), String::from("http://127.0.0.1:9"));
    }
    let row = fetch_row(&qoder_registry(env, base.clone(), base.clone()), json!({})).await;
    assert_eq!(row["status"], json!("ok"));
    let final_request = {
        let requests = requests.lock().unwrap();
        requests
            .iter()
            .find(|request| request.path == "/final")
            .cloned()
    };
    assert!(final_request.is_some());
    let final_request = final_request.unwrap();
    assert_eq!(
        final_request.headers.get("referer").map(String::as_str),
        Some(format!("{base}/account/usage").as_str())
    );
    assert_eq!(
        final_request.headers.get("cookie").map(String::as_str),
        Some(COOKIE)
    );
}

#[tokio::test]
async fn qoder_shared_401_retains_absent_team_windows_through_runtime_cache() {
    let shared_calls = Arc::new(Mutex::new(0usize));
    let counted = shared_calls.clone();
    let fixture = start_fixture(move |path| {
        let status = if path == SHARED_PATH {
            let mut count = counted.lock().unwrap();
            *count += 1;
            if *count == 1 { 200 } else { 401 }
        } else {
            200
        };
        let body = match path {
            USAGE_PATH => usage_body(),
            SHARED_PATH => shared_body(),
            PLAN_PATH => plan_body(),
            _ => String::from("{}"),
        };
        (status, body, None)
    });
    let registry = registry_for(&fixture, env_cookie());
    let config = config_from_agent(true, "qoder", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    let first = handle.current_snapshot()["providers"][0].clone();
    assert_eq!(first["status"], json!("ok"));
    assert_eq!(first["windows"].as_array().unwrap().len(), 2);

    handle.refresh(json!({}), "settings-change").await;
    let second = handle.current_snapshot()["providers"][0].clone();
    assert_eq!(second["status"], json!("unavailable"));
    assert_eq!(second["updatedAt"], first["updatedAt"]);
    assert_eq!(
        second["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|window| window["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["Team credits", "Credits"]
    );
    assert!(second.get("invalidateCachedWindowLabels").is_none());
    handle.stop();
}

#[tokio::test]
async fn qoder_retry_after_enters_runtime_backoff() {
    let fixture = start_fixture(|path| {
        (
            if path == USAGE_PATH { 429 } else { 200 },
            String::from("{}"),
            (path == USAGE_PATH).then(|| String::from("0.3")),
        )
    });
    let registry = registry_for(&fixture, env_cookie());
    let config = config_from_agent(true, "qoder", "fixed", 300_000.0).unwrap();
    let handle = spawn_limits_runtime(config, Some(registry));
    handle.refresh(json!({}), "startup-once").await;
    assert_eq!(
        handle.current_snapshot()["providers"][0]["status"],
        json!("sourceRateLimited")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.path == USAGE_PATH)
                .count()
                >= 2
            {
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
async fn qoder_account_scope_alias_filtering_and_keyless_failures_match_slot_wrapper() {
    let fixture = qoder_fixture(200, 200, 200);
    let registry = registry_for(&fixture, env_cookie());
    let rows = fetch_rows(
        &registry,
        json!({"limitRefreshScope":{"provider":"qoder","accountKey":COOKIE_KEY}}),
    )
    .await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["accountKey"], json!(USER_KEY));

    let rows = fetch_rows(
        &registry,
        json!({"limitRefreshScope":{"provider":"qoder","accountKey":"sha256:unknown"}}),
    )
    .await;
    assert!(rows.is_empty());

    let failing = qoder_fixture(500, 200, 200);
    let registry = registry_for(&failing, env_cookie());
    let rows = fetch_rows(
        &registry,
        json!({"limitRefreshScope":{"provider":"qoder","accountKey":"sha256:unknown"}}),
    )
    .await;
    assert!(rows.is_empty());
    let rows = fetch_rows(
        &registry,
        json!({
            "limitRefreshScope":{"provider":"qoder","accountKey":"sha256:unknown"},
            "previousLimits":{"providers":[{"provider":"qoder","accountKey":"sha256:unknown"}]}
        }),
    )
    .await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn qoder_dispatch_registry_regression_and_unported_ids_stay_not_configured() {
    let fixture = qoder_fixture(200, 200, 200);
    let registry = registry_for(&fixture, env_cookie());
    assert!(registry("qoder").is_some());
    assert!(registry("copilot").is_none());

    let production = registry_from_env(HashMap::new());
    for provider in [
        "openrouter",
        "opendesign",
        "zaiteam",
        "zed",
        "notion",
        "trae",
        "commandcode",
        "stepfun",
        "mistral",
        "qoder",
        "workbuddy",
        "kimi",
        "muse",
        "deepseek",
        "copilot",
        "factory",
    ] {
        assert!(production(provider).is_some(), "{provider}");
    }
    for provider in ["typesafe", "thirdparty"] {
        assert!(production(provider).is_none(), "{provider}");
    }

    let empty = HashMap::new();
    assert!(
        openrouter_registry(empty.clone(), String::new(), String::new())("openrouter").is_some()
    );
    assert!(opendesign_registry(empty.clone(), String::new())("opendesign").is_some());
    assert!(zaiteam_registry(empty.clone(), String::new())("zaiteam").is_some());
    assert!(zed_registry(empty.clone(), String::new(), String::new())("zed").is_some());
    assert!(notion_registry(empty.clone(), String::new(), String::new())("notion").is_some());
    assert!(trae_registry(empty.clone(), String::new())("trae").is_some());
    assert!(
        commandcode_registry(empty.clone(), String::new(), String::new())("commandcode").is_some()
    );
    assert!(
        stepfun_registry(empty.clone(), String::new(), String::new(), String::new())("stepfun")
            .is_some()
    );
    assert!(mistral_registry(empty, String::new(), String::new())("mistral").is_some());
}
