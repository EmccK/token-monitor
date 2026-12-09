use serde_json::Value;

use crate::cursorlifecycle::CursorLifecycle;
use crate::syncprocess::ProcessFailure;
use crate::tokscale::TokscaleCommand;

pub const CURSOR_BACKGROUND_SYNC_TIMEOUT_MS: u64 = 150_000;
pub const CURSOR_EXPLICIT_SYNC_TIMEOUT_MS: u64 = 1_830_000;
// Preserve the 64K UTF-16-code-unit classification window in worst-case UTF-8.
const STDERR_MAX_BYTES: usize = 192 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct CursorSyncResult {
    pub synced: bool,
    pub rows: f64,
    pub error: Option<String>,
    pub not_authenticated: bool,
}

fn sync_failure(message: String, stage: &'static str, exit_code: Option<i32>) -> ProcessFailure {
    ProcessFailure {
        code: "sync-failed",
        stage,
        detail: crate::syncprocess::classify_detail("cursor", &message),
        exit_code,
        child_pid: 0,
        started_at_ms: 0,
    }
}

fn number_value(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        Some(Value::Bool(flag)) => Some(if *flag { 1.0 } else { 0.0 }),
        Some(Value::Null) => Some(0.0),
        _ => None,
    }
}

pub fn parse_cursor_sync_result(stdout: &[u8]) -> Result<CursorSyncResult, ProcessFailure> {
    let text = String::from_utf8_lossy(stdout);
    let result = serde_json::from_str::<Value>(&text).map_err(|error| {
        sync_failure(
            format!("tokscale cursor sync returned invalid JSON: {error}"),
            "unknown",
            None,
        )
    })?;
    let Some(object) = result.as_object() else {
        return Err(sync_failure(
            String::from("tokscale cursor sync returned an invalid result"),
            "unknown",
            None,
        ));
    };
    let Some(synced) = object.get("synced").and_then(Value::as_bool) else {
        return Err(sync_failure(
            String::from("tokscale cursor sync returned an invalid result"),
            "unknown",
            None,
        ));
    };
    let error = object
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|error| !error.is_empty())
        .map(str::to_string);
    let not_authenticated = !synced
        && error
            .as_deref()
            .is_some_and(|error| error.to_ascii_lowercase().contains("not authenticated"));
    if !synced && !not_authenticated {
        return Err(sync_failure(
            error
                .clone()
                .unwrap_or_else(|| String::from("Cursor sync failed")),
            "unknown",
            None,
        ));
    }
    let rows = number_value(object.get("rows"))
        .filter(|rows| rows.is_finite())
        .unwrap_or(0.0)
        .max(0.0);
    Ok(CursorSyncResult {
        synced,
        rows,
        error,
        not_authenticated,
    })
}

/// Run `tokscale cursor sync --json` inside the process-local FIFO lifecycle.
/// Credential discovery/account identity are separate auth concerns; this lane
/// only executes the sync against tokscale's stored Cursor credentials.
pub async fn run_cursor_sync(
    command: &TokscaleCommand,
    lifecycle: &CursorLifecycle,
    timeout_ms: u64,
) -> Result<CursorSyncResult, ProcessFailure> {
    run_cursor_sync_cancellable(command, lifecycle, timeout_ms, None).await
}

pub async fn run_cursor_sync_cancellable(
    command: &TokscaleCommand,
    lifecycle: &CursorLifecycle,
    timeout_ms: u64,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<CursorSyncResult, ProcessFailure> {
    lifecycle
        .with(|| async {
            let args = [
                String::from("cursor"),
                String::from("sync"),
                String::from("--json"),
            ];
            let capture = crate::syncprocess::run_tokscale_process_capture_cancellable(
                command,
                "cursor",
                &args,
                timeout_ms,
                STDERR_MAX_BYTES,
                cancel,
                false,
            )
            .await?;
            parse_cursor_sync_result(&capture.stdout)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_successful_sync_result() {
        let result = parse_cursor_sync_result(br#"{"synced":true,"rows":3}"#).unwrap();
        assert!(result.synced);
        assert_eq!(result.rows, 3.0);
        assert!(!result.not_authenticated);
    }

    #[test]
    fn not_authenticated_is_a_successful_sync_invocation() {
        let result = parse_cursor_sync_result(
            br#"{"synced":false,"rows":0,"error":"Cursor is not authenticated"}"#,
        )
        .unwrap();
        assert!(!result.synced);
        assert!(result.not_authenticated);
        assert_eq!(result.error.as_deref(), Some("Cursor is not authenticated"));
    }

    #[test]
    fn other_unsynced_result_is_failure() {
        let failure =
            parse_cursor_sync_result(br#"{"synced":false,"error":"rpc failed"}"#).unwrap_err();
        assert_eq!(failure.stage, "unknown");
    }

    #[test]
    fn invalid_shape_is_failure() {
        assert!(parse_cursor_sync_result(br#"{"synced":"yes"}"#).is_err());
        assert!(parse_cursor_sync_result(b"not json").is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_cursor_sync_inside_lifecycle() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!(
            "token-monitor-cursor-sync-fake-{}",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "#!/bin/sh\nprintf '%s' '{\"synced\":true,\"rows\":2}'\n",
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        let command = TokscaleCommand {
            bin: path.clone(),
            prefix_args: vec![],
            env: vec![],
            identity: String::from("cursor-sync-test"),
        };
        let result = run_cursor_sync(
            &command,
            &CursorLifecycle::default(),
            CURSOR_BACKGROUND_SYNC_TIMEOUT_MS,
        )
        .await
        .unwrap();
        assert!(result.synced);
        assert_eq!(result.rows, 2.0);
        let _ = std::fs::remove_file(path);
    }
}
