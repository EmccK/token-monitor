use serde_json::{Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::tokscale::{TokscaleCommand, run_json_detailed};

pub const TOKSCALE_SESSION_GROUP_BY: &str = "client,session,model";
pub const TOKSCALE_WORKSPACE_GROUP_BY: &str = "client,workspace,session,model";

#[derive(Debug, Clone, PartialEq)]
pub struct ScanWindow {
    pub name: String,
    pub since: String,
    pub until: String,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn object(entries: &[(&str, Value)]) -> Value {
    let mut out = Map::new();
    for (key, value) in entries {
        out.insert((*key).to_string(), value.clone());
    }
    Value::Object(out)
}

pub fn tokscale_client_filter(clients: &str) -> Result<String, String> {
    let value = collectorcore_rs::port::tokscale_client_filter(Value::String(clients.to_string()))?;
    Ok(value.as_str().unwrap_or_default().to_string())
}

pub fn local_today_key(ms: i64) -> Result<String, String> {
    let value = collectorclock_rs::port::local_today_key(Value::from(ms))?;
    Ok(value.as_str().unwrap_or_default().to_string())
}

pub fn collection_calendar_key(ms: i64) -> Result<String, String> {
    let value = collectorclock_rs::port::collection_calendar_key(Value::from(ms))?;
    Ok(value.as_str().unwrap_or_default().to_string())
}

pub fn compute_period_windows(ms: i64) -> Result<Value, String> {
    collectorclock_rs::port::compute_period_windows(Value::from(ms))
}

fn valid_window_day(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Ok(year) = value[0..4].parse::<i32>() else {
        return false;
    };
    let Ok(month) = value[5..7].parse::<i8>() else {
        return false;
    };
    let Ok(day) = value[8..10].parse::<i8>() else {
        return false;
    };
    jiff::civil::Date::new(year as i16, month, day).is_ok()
}

pub fn full_tick_windows(
    today_key: &str,
    all_time_since: &str,
    include_days: bool,
    include_month: bool,
) -> Vec<ScanWindow> {
    let mut windows = vec![
        ScanWindow {
            name: "today".into(),
            since: today_key.into(),
            until: today_key.into(),
        },
        ScanWindow {
            name: "month".into(),
            since: format!("{}-01", &today_key[..7.min(today_key.len())]),
            until: today_key.into(),
        },
        ScanWindow {
            name: "allTime".into(),
            since: all_time_since.into(),
            until: String::new(),
        },
    ];
    if include_days {
        let mut date = jiff::civil::Date::strptime("%Y-%m-%d", today_key).ok();
        for _ in 0..(29 + usize::from(include_month)) {
            if let Some(day) = date {
                date = day.checked_sub(jiff::Span::new().days(1)).ok();
                if let Some(key_date) = date {
                    let key = key_date.to_string();
                    windows.push(ScanWindow {
                        name: format!("d{key}"),
                        since: key.clone(),
                        until: key,
                    });
                }
            }
        }
    }
    windows
}

pub fn scan_args(
    filter: &str,
    flags: &[String],
    leading_flags: &[String],
    time_zone: &str,
    workspaces: bool,
    offline: bool,
) -> Vec<String> {
    let mut args = Vec::new();
    if offline {
        args.push("--offline".into());
    }
    args.extend([
        "--bucket-timezone".into(),
        time_zone.into(),
        "--json".into(),
    ]);
    args.extend(leading_flags.iter().cloned());
    args.extend([
        "--client".into(),
        filter.into(),
        "--group-by".into(),
        if workspaces {
            TOKSCALE_WORKSPACE_GROUP_BY.into()
        } else {
            TOKSCALE_SESSION_GROUP_BY.into()
        },
    ]);
    args.extend(flags.iter().cloned());
    args
}

fn window_support_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, bool>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, bool>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn workspace_support_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, bool>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, bool>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn cached(
    cache: &std::sync::Mutex<std::collections::HashMap<String, bool>>,
    identity: &str,
) -> Option<bool> {
    cache.lock().ok()?.get(identity).copied()
}

fn remember(
    cache: &std::sync::Mutex<std::collections::HashMap<String, bool>>,
    identity: &str,
    supported: bool,
) {
    if let Ok(mut cache) = cache.lock() {
        cache.insert(identity.to_string(), supported);
    }
}

fn is_unknown_group_by(stderr: &str) -> bool {
    stderr
        .to_ascii_lowercase()
        .contains("invalid group-by value")
}

fn is_unknown_window(stderr: &str) -> bool {
    stderr
        .to_ascii_lowercase()
        .contains("unexpected argument '--window'")
}

pub async fn run_scan(
    command: &TokscaleCommand,
    clients: &str,
    flags: &[String],
    leading_flags: &[String],
    time_zone: &str,
    timeout_ms: u64,
    workspaces: bool,
) -> Result<Value, String> {
    let filter = tokscale_client_filter(clients)?;
    if filter.is_empty() {
        return Ok(object(&[("entries", Value::Array(vec![]))]));
    }
    let workspace_supported = cached(workspace_support_cache(), &command.identity) != Some(false);
    let grouping = workspaces && workspace_supported;
    let args = scan_args(&filter, flags, leading_flags, time_zone, grouping, false);
    match run_json_detailed(command, &args, timeout_ms).await {
        Ok(json) => Ok(json),
        Err(error) if grouping && is_unknown_group_by(&error.stderr) => {
            remember(workspace_support_cache(), &command.identity, false);
            let args = scan_args(&filter, flags, leading_flags, time_zone, false, false);
            run_json_detailed(command, &args, timeout_ms)
                .await
                .map_err(|error| error.message)
        }
        Err(error) => Err(error.message),
    }
}

pub async fn run_window_scan(
    command: &TokscaleCommand,
    clients: &str,
    windows: &[ScanWindow],
    time_zone: &str,
    timeout_ms: u64,
    workspaces: bool,
) -> Result<Option<Value>, String> {
    if cached(window_support_cache(), &command.identity) == Some(false) {
        return Ok(None);
    }
    let mut leading = Vec::new();
    for window in windows {
        leading.push("--window".into());
        leading.push(format!("{}:{}:{}", window.name, window.since, window.until));
    }
    match run_scan(
        command,
        clients,
        &[],
        &leading,
        time_zone,
        timeout_ms,
        workspaces,
    )
    .await
    {
        Ok(json) => {
            if json.get("schemaVersion").and_then(Value::as_i64) != Some(1)
                || json.get("windows").is_none()
            {
                return Err(String::from(
                    "tokscale --window output has an unsupported shape",
                ));
            }
            Ok(Some(json))
        }
        Err(error) if is_unknown_window(&error) => {
            remember(window_support_cache(), &command.identity, false);
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub async fn run_serial_scan(
    command: &TokscaleCommand,
    clients: &str,
    all_time_since: &str,
    time_zone: &str,
    timeout_ms: u64,
    workspaces: bool,
) -> Result<Value, String> {
    let mut windows_json = Map::new();
    for (name, flags) in [
        ("today", vec![String::from("--today")]),
        ("month", vec![String::from("--month")]),
        (
            "allTime",
            vec![String::from("--since"), all_time_since.to_string()],
        ),
    ] {
        let report = run_scan(
            command,
            clients,
            &flags,
            &[],
            time_zone,
            timeout_ms,
            workspaces,
        )
        .await?;
        windows_json.insert(name.to_string(), report);
    }
    Ok(object(&[
        ("schemaVersion", Value::from(1)),
        ("windows", Value::Object(windows_json)),
    ]))
}

pub fn extract_usage_bundle(scan_json: Value, partitions: bool) -> Result<Value, String> {
    usage_rs::port::extract_usage_bundle_from_tokscale(Some(vec![
        scan_json,
        object(&[("partitions", Value::Bool(partitions))]),
    ]))
}

pub fn collection_clock_ms() -> i64 {
    now_ms()
}

pub fn system_time_zone() -> String {
    jiff::tz::TimeZone::system()
        .iana_name()
        .unwrap_or("")
        .to_string()
}

pub fn can_use_window_scan(all_time_since: &str) -> bool {
    valid_window_day(all_time_since)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_args_match_tokscale_order() {
        let args = scan_args(
            "claude",
            &["--today".into()],
            &["--window".into(), "today:2026-01-01:2026-01-01".into()],
            "Asia/Shanghai",
            true,
            false,
        );
        assert_eq!(
            args,
            [
                "--bucket-timezone",
                "Asia/Shanghai",
                "--json",
                "--window",
                "today:2026-01-01:2026-01-01",
                "--client",
                "claude",
                "--group-by",
                TOKSCALE_WORKSPACE_GROUP_BY,
                "--today"
            ]
        );
    }

    #[test]
    fn full_windows_include_29_or_30_past_days() {
        let windows = full_tick_windows("2026-11-27", "2024-01-01", true, false);
        assert_eq!(windows.len(), 32);
        assert_eq!(windows[3].name, "d2026-11-26");
        assert_eq!(windows[31].name, "d2026-10-29");
    }

    #[test]
    fn validates_window_boundary_days() {
        assert!(can_use_window_scan("2024-01-01"));
        assert!(!can_use_window_scan("2026-02-30"));
    }

    #[cfg(unix)]
    fn fake_tokscale(script: &str, identity: &str) -> TokscaleCommand {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!(
            "token-monitor-agent-test-{}-{}",
            identity,
            std::process::id()
        ));
        std::fs::write(&path, script).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        TokscaleCommand {
            bin: path,
            prefix_args: vec![],
            env: vec![],
            identity: identity.into(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn falls_back_when_workspace_grouping_is_rejected() {
        let command = fake_tokscale(
            r#"#!/bin/sh
case "$*" in *client,workspace,session,model*) echo 'error: invalid group-by value' >&2; exit 2;; esac
printf '{"entries":[]}'
"#,
            "workspace-fallback-test",
        );
        let json = run_scan(
            &command,
            "claude",
            &[String::from("--today")],
            &[],
            "UTC",
            1000,
            true,
        )
        .await
        .unwrap();
        assert_eq!(json, serde_json::json!({"entries": []}));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reports_window_mode_unsupported_and_serial_scan_still_works() {
        let command = fake_tokscale(
            r#"#!/bin/sh
case "$*" in *--window*) echo "error: unexpected argument '--window'" >&2; exit 2;; esac
printf '{"entries":[]}'
"#,
            "window-fallback-test",
        );
        let windows = vec![ScanWindow {
            name: "today".into(),
            since: "2026-01-01".into(),
            until: "2026-01-01".into(),
        }];
        let report = run_window_scan(&command, "claude", &windows, "UTC", 1000, true)
            .await
            .unwrap();
        assert!(report.is_none());
        let serial = run_serial_scan(&command, "claude", "2024-01-01", "UTC", 1000, true)
            .await
            .unwrap();
        assert_eq!(serial["schemaVersion"], serde_json::json!(1));
        assert!(serial["windows"]["today"]["entries"].is_array());
        assert!(serial["windows"]["month"]["entries"].is_array());
        assert!(serial["windows"]["allTime"]["entries"].is_array());
    }
}
