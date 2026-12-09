use std::path::Path;

use serde_json::Value;

use crate::cursorsnapshot::CursorSnapshotRead;
use crate::scan::{
    can_use_window_scan, full_tick_windows, run_graph_scan_cancellable,
    run_serial_scan_cancellable, run_window_scan_cancellable,
};
use crate::tokscale::TokscaleCommand;

pub struct CursorCacheReadOutput {
    pub read: CursorSnapshotRead,
    pub graph_error: Option<String>,
}

pub struct CursorCacheReadInput<'a> {
    pub command: &'a TokscaleCommand,
    pub data_dir: &'a Path,
    pub day: &'a str,
    pub all_time_since: &'a str,
    pub time_zone: &'a str,
    pub timeout_ms: u64,
    pub all_time_timeout_ms: u64,
    pub history_timeout_ms: u64,
    pub workspaces: bool,
    pub history_enabled: bool,
    pub cancel: Option<&'a crate::cancellation::CancellationToken>,
}

fn decorated_report(report: &Value, input: &CursorCacheReadInput<'_>) -> Value {
    let mut report = report.clone();
    crate::sessionmeta::apply_tokscale_session_metadata(
        &mut report,
        input.workspaces,
        input.data_dir,
    );
    report
}

/// Read one complete offline Cursor cache view. This function deliberately
/// does not own concurrency: the usage-source lane wraps it in the Cursor
/// lifecycle and publishes it only if the scan context is still current.
pub async fn read_cursor_cache_snapshot(
    input: &CursorCacheReadInput<'_>,
) -> Result<CursorCacheReadOutput, String> {
    // collector.js fullTickWindows 全局限定为 (nativeRangesEnabled=true,
    // dailySessionSyncEnabled=false)——headless 下 dailySessionSync 系 widget-only。
    let windows = full_tick_windows(input.day, input.all_time_since, true, false);
    let reports = if can_use_window_scan(input.all_time_since) {
        match run_window_scan_cancellable(
            input.command,
            "cursor",
            &windows,
            input.time_zone,
            input.all_time_timeout_ms,
            input.workspaces,
            input.cancel,
        )
        .await?
        {
            Some(reports) => reports,
            None => {
                run_serial_scan_cancellable(
                    input.command,
                    "cursor",
                    input.all_time_since,
                    input.time_zone,
                    input.timeout_ms,
                    input.all_time_timeout_ms,
                    input.workspaces,
                    input.cancel,
                )
                .await?
            }
        }
    } else {
        run_serial_scan_cancellable(
            input.command,
            "cursor",
            input.all_time_since,
            input.time_zone,
            input.timeout_ms,
            input.all_time_timeout_ms,
            input.workspaces,
            input.cancel,
        )
        .await?
    };
    let windows_json = reports.get("windows").cloned().unwrap_or(Value::Null);
    let report =
        |name: &str| decorated_report(windows_json.get(name).unwrap_or(&Value::Null), input);
    let mut days = serde_json::Map::new();
    for window in windows.iter().skip(3) {
        let report = windows_json.get(&window.name).unwrap_or(&Value::Null);
        if report.get("entries").and_then(Value::as_array).is_some() {
            days.insert(window.name.clone(), decorated_report(report, input));
        }
    }
    let mut graph = Value::Null;
    let mut graph_failed = false;
    let mut graph_error = None;
    if input.history_enabled {
        match run_graph_scan_cancellable(
            input.command,
            "cursor",
            input.time_zone,
            input.history_timeout_ms,
            input.cancel,
        )
        .await
        {
            Ok(value) => graph = value,
            Err(error) => {
                graph_failed = true;
                graph_error = Some(error);
            }
        }
    }
    Ok(CursorCacheReadOutput {
        read: CursorSnapshotRead {
            today: report("today"),
            month: report("month"),
            all_time: report("allTime"),
            graph,
            days: (!days.is_empty()).then_some(Value::Object(days)),
            graph_failed,
        },
        graph_error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_complete_offline_window_and_best_effort_graph() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("tm-cursor-cache-read-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let bin = root.join("tokscale-fake");
        std::fs::write(
            &bin,
            r#"#!/bin/sh
case "$*" in
  *graph*) printf '%s' '{"contributions":[]}' ; exit 0 ;;
  *--window*)
    case "$*" in *--offline*) ;; *) echo missing offline >&2; exit 9 ;; esac
    printf '%s' '{"schemaVersion":1,"windows":{"today":{"entries":[]},"month":{"entries":[]},"allTime":{"entries":[]},"d2026-11-27":{"entries":[{"totalTokens":7}]}}}'
    ;;
  *) echo unexpected args >&2; exit 8 ;;
esac
"#,
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&bin).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&bin, permissions).unwrap();
        let command = TokscaleCommand {
            bin,
            prefix_args: vec![],
            env: vec![],
            identity: String::from("cursor-cache-read-test"),
        };
        let input = CursorCacheReadInput {
            command: &command,
            data_dir: &root,
            day: "2026-11-28",
            all_time_since: "2024-01-01",
            time_zone: "UTC",
            timeout_ms: 5_000,
            all_time_timeout_ms: 5_000,
            history_timeout_ms: 5_000,
            workspaces: false,
            history_enabled: true,
            cancel: None,
        };
        let read = read_cursor_cache_snapshot(&input).await.unwrap().read;
        assert!(read.today["entries"].is_array());
        assert!(read.month["entries"].is_array());
        assert!(read.all_time["entries"].is_array());
        assert!(read.graph["contributions"].is_array());
        assert!(!read.graph_failed);
        assert_eq!(
            read.days
                .as_ref()
                .and_then(|days| days.get("d2026-11-27"))
                .and_then(|day| day.get("entries"))
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
