use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use token_monitor_agent::cancellation::CancellationToken;
use token_monitor_agent::limitsdriver::{LimitsFetcherRegistry, ProbeContext};
use token_monitor_agent::limitsproviders::{kiro_registry_with_timeout, registry_from_env};
use token_monitor_agent::limitsruntime::{DispatchRequest, ProbeOutcome};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn dispatch() -> DispatchRequest {
    DispatchRequest {
        dispatch_id: 1,
        provider: "kiro".into(),
        config: json!({}),
        scope: json!({}),
        reason: "test".into(),
        deadline_ms: 5000.0,
    }
}

async fn rows(reg: &LimitsFetcherRegistry) -> Vec<Value> {
    rows_cancel(reg, CancellationToken::default()).await
}

async fn rows_cancel(reg: &LimitsFetcherRegistry, cancel: CancellationToken) -> Vec<Value> {
    let ProbeOutcome::Rows(rows) = reg("kiro").unwrap()(
        dispatch(),
        ProbeContext {
            report_retry_after: Arc::new(|_| {}),
            cancel,
        },
    )
    .await
    else {
        panic!("rows")
    };
    rows
}

#[cfg(unix)]
fn fake_cli(script_body: &str) -> (std::path::PathBuf, HashMap<String, String>) {
    use std::os::unix::fs::PermissionsExt;
    let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tm-kiro-test-{}-{id}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("calls.log");
    let script = format!(
        "#!/bin/sh\nprintf '%s\n' \"$*\" >> '{}'\n{}\n",
        log.to_string_lossy(),
        script_body
    );
    let file = dir.join("kiro-cli");
    std::fs::write(&file, script).unwrap();
    let mut permissions = std::fs::metadata(&file).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&file, permissions).unwrap();
    let env = HashMap::from([
        ("PATH".into(), dir.to_string_lossy().to_string()),
        (
            "HOME".into(),
            dir.join("missing-home").to_string_lossy().to_string(),
        ),
    ]);
    (log, env)
}

fn shell_lines(lines: &[&str]) -> String {
    let quoted = lines
        .iter()
        .map(|line| format!("'{}'", line.replace('\'', "'\''")))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "printf '%s\n' {quoted}
"
    )
}

fn legacy_output() -> &'static str {
    "█████░░░░░ 42%\n(21 of 50 covered)\nresets on 12/31\nPlan: kiro pro trial\nBonus credits: 3/10 expires in 7 days\nOverages: enabled\nCredits used: 2.5\nEst. cost: $1.25 USD\n"
}

#[cfg(unix)]
#[tokio::test]
async fn cli_success_normalizes_plan_bonus_overage_and_process_shape() {
    let script = format!(
        "{}exit 0\n",
        shell_lines(&legacy_output().lines().collect::<Vec<_>>())
    );
    let (log, env) = fake_cli(&script);
    let out = rows(&kiro_registry_with_timeout(env, 2_000)).await;
    assert_eq!(out.len(), 1);
    let row = &out[0];
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["source"], json!("cli"));
    assert_eq!(row["accountLabel"], json!("Pro Trial"));
    assert!(row["accountKey"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(row["windows"][0]["productId"], json!("kiro"));
    assert_eq!(row["windows"][0]["kind"], json!("billing"));
    assert_eq!(row["windows"][0]["label"], json!("Credits"));
    assert_eq!(row["windows"][0]["usedPercent"], json!(42));
    assert_eq!(row["windows"][0]["used"], json!(21));
    assert_eq!(row["windows"][0]["limit"], json!(50));
    assert!(
        row["windows"][0]["resetsAt"]
            .as_str()
            .unwrap()
            .ends_with("Z")
    );
    assert_eq!(row["windows"][0]["boundaryKind"], json!("reset"));
    assert_eq!(row["windows"][1]["label"], json!("Bonus"));
    assert_eq!(row["windows"][1]["used"], json!(3));
    assert_eq!(row["windows"][1]["limit"], json!(10));
    assert_eq!(row["windows"][1]["boundaryKind"], json!("expiry"));
    assert_eq!(row["windows"][2]["label"], json!("Overage"));
    assert_eq!(row["windows"][2]["used"], json!(2.5));
    assert_eq!(row["windows"][2]["remaining"], json!(1.25));
    assert_eq!(row["windows"][2]["showMeter"], json!(false));
    assert!(
        !serde_json::to_string(row)
            .unwrap()
            .contains("TOKEN_MONITOR")
    );
    let calls = std::fs::read_to_string(log).unwrap();
    assert_eq!(calls, "chat --no-interactive --agent-engine=v2 /usage\n");
}

#[cfg(unix)]
#[tokio::test]
async fn v2_summary_falls_back_to_legacy_engine_and_unsupported_engine_retries() {
    let script = r#"case "$*" in
*--agent-engine=v2*--legacy-ui*) printf '%s\n' '█████ 20%' '(10 of 50 covered)'
exit 0 ;;
*--agent-engine=v2*) printf '%s\n' 'Plan: Kiro Pro | 3 usage breakdown' 'Managed by admin'
exit 0 ;;
*) printf '%s\n' '█████ 20%' '(10 of 50 covered)'
exit 0 ;;
esac
"#;
    let (log, env) = fake_cli(script);
    let out = rows(&kiro_registry_with_timeout(env, 2_000)).await;
    assert_eq!(out[0]["status"], json!("ok"));
    let calls = std::fs::read_to_string(log).unwrap();
    assert_eq!(
        calls,
        "chat --no-interactive --agent-engine=v2 /usage\nchat --no-interactive --agent-engine=v1 --legacy-ui /usage\n"
    );

    let script = r#"case "$*" in
*--agent-engine=v2*) echo "error: unexpected argument --agent-engine=v2" >&2; exit 2 ;;
*) printf '%s\n' '█████ 20%' '(10 of 50 covered)'
exit 0 ;;
esac
"#;
    let (log, env) = fake_cli(script);
    let out = rows(&kiro_registry_with_timeout(env, 2_000)).await;
    assert_eq!(out[0]["status"], json!("ok"));
    let calls = std::fs::read_to_string(log).unwrap();
    assert_eq!(
        calls,
        "chat --no-interactive --agent-engine=v2 /usage\nchat --no-interactive /usage\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn login_marker_malformed_output_timeout_and_cancellation_map_to_statuses() {
    let script = "echo 'not logged in' >&2\nexit 1\n";
    let (_log, env) = fake_cli(script);
    let out = rows(&kiro_registry_with_timeout(env, 2_000)).await;
    assert_eq!(out[0]["status"], json!("notConfigured"));

    let script = "echo 'unexpected output'\nexit 0\n";
    let (_log, env) = fake_cli(script);
    let out = rows(&kiro_registry_with_timeout(env, 2_000)).await;
    assert_eq!(out[0]["status"], json!("unavailable"));

    let script = "/bin/sleep 5\n";
    let (_log, env) = fake_cli(script);
    let started = std::time::Instant::now();
    let out = rows(&kiro_registry_with_timeout(env, 60)).await;
    assert_eq!(out[0]["status"], json!("unavailable"));
    assert!(started.elapsed() < std::time::Duration::from_secs(2));

    let script = format!(
        "{}exit 0\n",
        shell_lines(&legacy_output().lines().collect::<Vec<_>>())
    );
    let (_log, env) = fake_cli(&script);
    let cancel = CancellationToken::default();
    cancel.cancel();
    let out = rows_cancel(&kiro_registry_with_timeout(env, 2_000), cancel).await;
    assert_eq!(out[0]["status"], json!("unavailable"));
}

#[tokio::test]
async fn no_binary_stays_not_configured_and_production_registry_dispatch_is_bounded() {
    let env = HashMap::from([
        ("PATH".into(), "/definitely/missing".into()),
        ("HOME".into(), "/definitely/missing-home".into()),
    ]);
    let out = rows(&kiro_registry_with_timeout(env, 2_000)).await;
    assert_eq!(out[0]["status"], json!("notConfigured"));
    assert!(out[0]["windows"].as_array().unwrap().is_empty());

    let reg = registry_from_env(HashMap::new());
    assert!(reg("kiro").is_some());
    assert!(reg("muse").is_some());
    assert!(reg("factory").is_some());
    assert!(reg("typesafe").is_none());
    assert!(reg("thirdparty").is_none());
    assert!(reg("claude").is_none());
}
