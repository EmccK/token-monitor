use serde_json::{Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::tokscale::{TokscaleCommand, run_json_detailed_cancellable, run_output_cancellable};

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

pub fn day_key_add_days(key: &str, delta: i64) -> Result<String, String> {
    let date = jiff::civil::Date::strptime("%Y-%m-%d", key)
        .map_err(|error| format!("invalid day key {key}: {error}"))?;
    let span = jiff::Span::new().days(delta);
    let shifted = date
        .checked_add(span)
        .map_err(|error| format!("day key arithmetic failed for {key}: {error}"))?;
    Ok(shifted.to_string())
}

pub fn native_range_start(
    name: &str,
    today_key: &str,
    week_starts_on: i64,
) -> Result<String, String> {
    match name {
        "yesterday" => day_key_add_days(today_key, -1),
        "last7" => day_key_add_days(today_key, -6),
        "last30" => day_key_add_days(today_key, -29),
        "week" => {
            let date = jiff::civil::Date::strptime("%Y-%m-%d", today_key)
                .map_err(|error| format!("invalid day key {today_key}: {error}"))?;
            let weekday = i64::from(match date.weekday() {
                jiff::civil::Weekday::Sunday => 0,
                jiff::civil::Weekday::Monday => 1,
                jiff::civil::Weekday::Tuesday => 2,
                jiff::civil::Weekday::Wednesday => 3,
                jiff::civil::Weekday::Thursday => 4,
                jiff::civil::Weekday::Friday => 5,
                jiff::civil::Weekday::Saturday => 6,
            });
            day_key_add_days(today_key, -((weekday - week_starts_on + 7) % 7))
        }
        _ => Err(format!("unknown native range {name}")),
    }
}

pub fn native_past_ranges_from_days(
    native_days: &serde_json::Value,
    today_key: &str,
    week_starts_on: i64,
) -> Result<serde_json::Value, String> {
    let mut starts = serde_json::Map::new();
    let mut periods = serde_json::Map::new();
    for name in ["yesterday", "week", "last7", "last30"] {
        let start = native_range_start(name, today_key, week_starts_on)?;
        starts.insert(name.to_string(), serde_json::Value::String(start.clone()));
        let days = native_days
            .as_object()
            .map(|days| {
                days.iter()
                    .filter(|(key, _)| key.as_str() >= start.as_str())
                    .map(|(_, period)| period.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        periods.insert(name.to_string(), usage_rs::port::merge_periods(Some(days))?);
    }
    Ok(serde_json::json!({
        "todayKey": today_key,
        "weekStartsOn": week_starts_on,
        "starts": starts,
        "periods": periods,
    }))
}

pub fn matching_native_past_ranges(
    saved: &serde_json::Value,
    today_key: &str,
    week_starts_on: i64,
) -> Option<serde_json::Value> {
    if saved.get("todayKey").and_then(serde_json::Value::as_str) != Some(today_key)
        || saved
            .get("weekStartsOn")
            .and_then(serde_json::Value::as_i64)
            != Some(week_starts_on)
    {
        return None;
    }
    for name in ["yesterday", "week", "last7", "last30"] {
        let period = saved.get("periods").and_then(|periods| periods.get(name));
        if !period.is_some_and(serde_json::Value::is_object) {
            return None;
        }
        let expected = native_range_start(name, today_key, week_starts_on).ok()?;
        if saved
            .get("starts")
            .and_then(|starts| starts.get(name))
            .and_then(serde_json::Value::as_str)
            != Some(expected.as_str())
        {
            return None;
        }
    }
    Some(saved.clone())
}

pub fn native_range_past_days(today_key: &str, include_month: bool) -> Result<Vec<String>, String> {
    let count = 29 + i64::from(include_month);
    (1..=count)
        .map(|days| day_key_add_days(today_key, -days))
        .collect()
}

pub fn native_day_window(key: &str) -> String {
    format!("d{key}")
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
        for key in native_range_past_days(today_key, include_month)
            .expect("native range day arithmetic failed")
        {
            windows.push(ScanWindow {
                name: native_day_window(&key),
                since: key.clone(),
                until: key,
            });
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

fn capability_cache()
-> &'static std::sync::Mutex<std::collections::HashMap<String, Option<Vec<String>>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<Vec<String>>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn cached_capabilities(identity: &str) -> Option<Option<Vec<String>>> {
    capability_cache().lock().ok()?.get(identity).cloned()
}

fn remember_capabilities(identity: &str, supported: Option<Vec<String>>) {
    if let Ok(mut cache) = capability_cache().lock() {
        cache.insert(identity.to_string(), supported);
    }
}

fn is_unknown_client(error: &crate::tokscale::TokscaleFailure) -> bool {
    error.exit_code == Some(2)
        && error.stderr.to_ascii_lowercase().contains("--client")
        && !is_unknown_window(&error.stderr)
}

fn filter_supported_clients(requested: &str, supported: &[String]) -> Result<String, String> {
    let supported = Value::Array(
        supported
            .iter()
            .map(|client| Value::String(client.clone()))
            .collect(),
    );
    let filtered = tokscalecapabilities_rs::port::filter_supported_clients(
        Value::String(requested.to_string()),
        supported,
    )?;
    Ok(filtered.as_str().unwrap_or_default().to_string())
}

fn empty_scan_result(leading_flags: &[String]) -> Value {
    if leading_flags.iter().any(|flag| flag == "--window") {
        let mut windows = Map::new();
        let mut index = 0;
        while index + 1 < leading_flags.len() {
            if leading_flags[index] == "--window" {
                let name = leading_flags[index + 1]
                    .split(':')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                if !name.is_empty() {
                    windows.insert(name, object(&[("entries", Value::Array(vec![]))]));
                }
                index += 2;
            } else {
                index += 1;
            }
        }
        return object(&[
            ("schemaVersion", Value::from(1)),
            ("windows", Value::Object(windows)),
        ]);
    }
    object(&[("entries", Value::Array(vec![]))])
}

fn string_array(value: Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

async fn probe_help_clients(
    command: &TokscaleCommand,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<Vec<String>, String> {
    let args = [String::from("--help")];
    let output = run_output_cancellable(command, &args, 10_000, cancel)
        .await
        .map_err(|error| error.message)?;
    if !output.status.success() {
        return Err(format!(
            "--help exited with code {}: {}",
            output.status.code().unwrap_or(-1),
            if output.stderr.trim().is_empty() {
                output.stdout.trim()
            } else {
                output.stderr.trim()
            }
        ));
    }
    let parsed = tokscalecapabilities_rs::port::parse_supported_clients(Value::String(format!(
        "{}
{}",
        output.stdout, output.stderr
    )))?;
    Ok(string_array(parsed))
}

async fn fork_only_clients_accepted(
    command: &TokscaleCommand,
    clients: &[String],
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<bool, String> {
    if clients.is_empty() {
        return Ok(false);
    }
    let home = std::env::temp_dir().join(format!(
        "tm-tokscale-probe-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(&home).map_err(|error| error.to_string())?;
    let args = vec![
        String::from("--json"),
        String::from("--client"),
        clients.join(","),
        String::from("--today"),
        String::from("--home"),
        home.display().to_string(),
        String::from("--no-spinner"),
    ];
    let result = run_json_detailed_cancellable(command, &args, 10_000, cancel).await;
    let _ = std::fs::remove_dir_all(&home);
    match result {
        Ok(_) => Ok(true),
        Err(error) if is_unknown_client(&error) => Ok(false),
        Err(error) => Err(error.message),
    }
}

async fn probe_capabilities(
    command: &TokscaleCommand,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<Vec<String>, String> {
    let mut supported = probe_help_clients(command, cancel).await?;
    let fork_only = string_array(clientcatalog_rs::port::fork_only_client_ids()?);
    if fork_only_clients_accepted(command, &fork_only, cancel).await? {
        supported.extend(fork_only);
    } else {
        let catpaw = vec![String::from("catpaw")];
        let others: Vec<String> = fork_only
            .iter()
            .filter(|client| client.as_str() != "catpaw")
            .cloned()
            .collect();
        for group in [others, catpaw] {
            if fork_only_clients_accepted(command, &group, cancel).await? {
                supported.extend(group);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    Ok(supported
        .into_iter()
        .filter(|client| seen.insert(client.clone()))
        .collect())
}

async fn capabilities_or_probe(
    command: &TokscaleCommand,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Option<Vec<String>> {
    let _ = cancel;
    if let Some(cached) = cached_capabilities(&command.identity) {
        return cached;
    }
    // The probe is deliberately not bound to the caller's cancellation: an
    // aborting collector must not poison the process-wide capability cache
    // (collector.js `waitForSharedCapabilityProbe` — the caller stops waiting
    // but the shared probe runs to completion).
    match probe_capabilities(command, None).await {
        Ok(supported) => {
            remember_capabilities(&command.identity, Some(supported.clone()));
            Some(supported)
        }
        Err(error) => {
            remember_capabilities(&command.identity, None);
            // JS warns once per identity; the original tokscale error still
            // surfaces to the caller either way.
            static WARNED: std::sync::OnceLock<
                std::sync::Mutex<std::collections::HashSet<String>>,
            > = std::sync::OnceLock::new();
            let warned =
                WARNED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
            if let Ok(mut seen) = warned.lock()
                && seen.insert(command.identity.clone())
            {
                eprintln!(
                    "[collector] tokscale capability probe failed for {}; the original tokscale error will surface instead: {}",
                    command.identity, error
                );
            }
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_scan_attempt(
    command: &TokscaleCommand,
    filter: &str,
    flags: &[String],
    leading_flags: &[String],
    time_zone: &str,
    timeout_ms: u64,
    workspaces: bool,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<Value, crate::tokscale::TokscaleFailure> {
    let workspace_supported = cached(workspace_support_cache(), &command.identity) != Some(false);
    let grouping = workspaces && workspace_supported;
    let args = scan_args(filter, flags, leading_flags, time_zone, grouping, true);
    match run_json_detailed_cancellable(command, &args, timeout_ms, cancel).await {
        Ok(json) => Ok(json),
        Err(error) if grouping && is_unknown_group_by(&error.stderr) => {
            remember(workspace_support_cache(), &command.identity, false);
            let args = scan_args(filter, flags, leading_flags, time_zone, false, true);
            run_json_detailed_cancellable(command, &args, timeout_ms, cancel).await
        }
        Err(error) => Err(error),
    }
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
    run_scan_cancellable(
        command,
        clients,
        flags,
        leading_flags,
        time_zone,
        timeout_ms,
        workspaces,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_scan_cancellable(
    command: &TokscaleCommand,
    clients: &str,
    flags: &[String],
    leading_flags: &[String],
    time_zone: &str,
    timeout_ms: u64,
    workspaces: bool,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<Value, String> {
    let requested = tokscale_client_filter(clients)?;
    if requested.is_empty() {
        return Ok(empty_scan_result(leading_flags));
    }
    let filter = match cached_capabilities(&command.identity) {
        Some(Some(supported)) => filter_supported_clients(&requested, &supported)?,
        _ => requested.clone(),
    };
    if filter.is_empty() {
        return Ok(empty_scan_result(leading_flags));
    }
    match run_scan_attempt(
        command,
        &filter,
        flags,
        leading_flags,
        time_zone,
        timeout_ms,
        workspaces,
        cancel,
    )
    .await
    {
        Ok(json) => Ok(json),
        Err(error) if is_unknown_client(&error) => {
            let Some(supported) = capabilities_or_probe(command, cancel).await else {
                return Err(error.message);
            };
            let filtered = filter_supported_clients(&requested, &supported)?;
            if filtered == requested {
                return Err(error.message);
            }
            if filtered.is_empty() {
                return Ok(empty_scan_result(leading_flags));
            }
            run_scan_attempt(
                command,
                &filtered,
                flags,
                leading_flags,
                time_zone,
                timeout_ms,
                workspaces,
                cancel,
            )
            .await
            .map_err(|error| error.message)
        }
        Err(error) => Err(error.message),
    }
}

async fn run_graph_attempt(
    command: &TokscaleCommand,
    filter: &str,
    time_zone: &str,
    timeout_ms: u64,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<Value, crate::tokscale::TokscaleFailure> {
    let args = vec![
        String::from("--offline"),
        String::from("graph"),
        String::from("--bucket-timezone"),
        time_zone.to_string(),
        String::from("--client"),
        filter.to_string(),
        String::from("--no-spinner"),
    ];
    run_json_detailed_cancellable(command, &args, timeout_ms, cancel).await
}

pub async fn run_graph_scan(
    command: &TokscaleCommand,
    clients: &str,
    time_zone: &str,
    timeout_ms: u64,
) -> Result<Value, String> {
    run_graph_scan_cancellable(command, clients, time_zone, timeout_ms, None).await
}

pub async fn run_graph_scan_cancellable(
    command: &TokscaleCommand,
    clients: &str,
    time_zone: &str,
    timeout_ms: u64,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<Value, String> {
    let requested = tokscale_client_filter(clients)?;
    if requested.is_empty() {
        return Ok(object(&[("contributions", Value::Array(vec![]))]));
    }
    let filter = match cached_capabilities(&command.identity) {
        Some(Some(supported)) => filter_supported_clients(&requested, &supported)?,
        _ => requested.clone(),
    };
    if filter.is_empty() {
        return Ok(object(&[("contributions", Value::Array(vec![]))]));
    }
    match run_graph_attempt(command, &filter, time_zone, timeout_ms, cancel).await {
        Ok(json) => Ok(json),
        Err(error) if is_unknown_client(&error) => {
            let Some(supported) = capabilities_or_probe(command, cancel).await else {
                return Err(error.message);
            };
            let filtered = filter_supported_clients(&requested, &supported)?;
            if filtered == requested {
                return Err(error.message);
            }
            if filtered.is_empty() {
                return Ok(object(&[("contributions", Value::Array(vec![]))]));
            }
            run_graph_attempt(command, &filtered, time_zone, timeout_ms, cancel)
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
    run_window_scan_cancellable(
        command, clients, windows, time_zone, timeout_ms, workspaces, None,
    )
    .await
}

pub async fn run_window_scan_cancellable(
    command: &TokscaleCommand,
    clients: &str,
    windows: &[ScanWindow],
    time_zone: &str,
    timeout_ms: u64,
    workspaces: bool,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<Option<Value>, String> {
    if cached(window_support_cache(), &command.identity) == Some(false) {
        return Ok(None);
    }
    let mut leading = Vec::new();
    for window in windows {
        leading.push("--window".into());
        leading.push(format!("{}:{}:{}", window.name, window.since, window.until));
    }
    match run_scan_cancellable(
        command,
        clients,
        &[],
        &leading,
        time_zone,
        timeout_ms,
        workspaces,
        cancel,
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
            for window in windows.iter().take(3) {
                if !json
                    .get("windows")
                    .and_then(|reports| reports.get(&window.name))
                    .and_then(|report| report.get("entries"))
                    .is_some_and(Value::is_array)
                {
                    return Err(format!(
                        "tokscale --window output is missing the {} window",
                        window.name
                    ));
                }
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
    all_time_timeout_ms: u64,
    workspaces: bool,
) -> Result<Value, String> {
    run_serial_scan_cancellable(
        command,
        clients,
        all_time_since,
        time_zone,
        timeout_ms,
        all_time_timeout_ms,
        workspaces,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_serial_scan_cancellable(
    command: &TokscaleCommand,
    clients: &str,
    all_time_since: &str,
    time_zone: &str,
    timeout_ms: u64,
    all_time_timeout_ms: u64,
    workspaces: bool,
    cancel: Option<&crate::cancellation::CancellationToken>,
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
        let report = run_scan_cancellable(
            command,
            clients,
            &flags,
            &[],
            time_zone,
            if name == "allTime" {
                all_time_timeout_ms
            } else {
                timeout_ms
            },
            workspaces,
            cancel,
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
        let offline_args = scan_args("claude", &[], &[], "UTC", false, true);
        assert_eq!(offline_args[0], "--offline");
    }

    #[test]
    fn full_windows_include_29_or_30_past_days() {
        let windows = full_tick_windows("2026-11-27", "2024-01-01", true, false);
        assert_eq!(windows.len(), 32);
        assert_eq!(windows[3].name, "d2026-11-26");
        assert_eq!(windows[31].name, "d2026-10-29");
    }

    #[test]
    fn native_range_starts_match_calendar_contract() {
        assert_eq!(
            native_range_start("yesterday", "2026-11-27", 1).unwrap(),
            "2026-11-26"
        );
        assert_eq!(
            native_range_start("last7", "2026-11-27", 1).unwrap(),
            "2026-11-21"
        );
        assert_eq!(
            native_range_start("last30", "2026-11-27", 1).unwrap(),
            "2026-10-29"
        );
        assert_eq!(
            native_range_start("week", "2026-11-27", 1).unwrap(),
            "2026-11-23"
        );
        assert_eq!(
            native_range_start("week", "2026-11-23", 1).unwrap(),
            "2026-11-23"
        );
        assert_eq!(
            native_range_start("week", "2026-11-22", 1).unwrap(),
            "2026-11-16"
        );
        assert!(native_range_start("unknown", "2026-11-27", 1).is_err());
    }

    #[test]
    fn matching_native_past_ranges_requires_same_day_and_complete_starts() {
        let saved = serde_json::json!({
            "todayKey": "2026-11-27",
            "weekStartsOn": 1,
            "starts": {
                "yesterday": "2026-11-26",
                "week": "2026-11-23",
                "last7": "2026-11-21",
                "last30": "2026-10-29"
            },
            "periods": {
                "yesterday": {},
                "week": {},
                "last7": {},
                "last30": {}
            }
        });
        assert!(matching_native_past_ranges(&saved, "2026-11-27", 1).is_some());
        assert!(matching_native_past_ranges(&saved, "2026-11-28", 1).is_none());
        assert!(matching_native_past_ranges(&saved, "2026-11-27", 0).is_none());
        let mut missing = saved.clone();
        missing["periods"].as_object_mut().unwrap().remove("last30");
        assert!(matching_native_past_ranges(&missing, "2026-11-27", 1).is_none());
    }

    #[test]
    fn native_past_ranges_merge_days_from_their_range_start() {
        let day =
            |tokens| serde_json::json!({"entries": [], "totalTokens": tokens, "sessions": {}});
        let days = serde_json::json!({
            "d2026-11-26": day(10),
            "d2026-11-25": day(20),
            "d2026-11-20": day(40)
        });
        let ranges = native_past_ranges_from_days(&days, "2026-11-27", 1).unwrap();
        assert_eq!(ranges["starts"]["week"], "2026-11-23");
        assert!(matching_native_past_ranges(&ranges, "2026-11-27", 1).is_some());
    }

    #[test]
    fn validates_window_boundary_days() {
        assert!(can_use_window_scan("2024-01-01"));
        assert!(!can_use_window_scan("2026-02-30"));
    }

    #[cfg(unix)]
    fn fake_tokscale(script: &str, identity: &str) -> TokscaleCommand {
        use std::path::PathBuf;
        let path = std::env::temp_dir().join(format!(
            "token-monitor-agent-test-{}-{}",
            identity,
            std::process::id()
        ));
        std::fs::write(&path, script).unwrap();
        // macOS 对新建可执行文件的首次 exec 有数百毫秒至数秒级扫描开销（实测
        // 串行 730ms、并行 p50 2082ms），scan 测试的 1000ms 预算因此被吃掉。
        // 经 /bin/sh 解释执行则脚本只是数据文件，同一负载下 p50 9ms。
        TokscaleCommand {
            bin: PathBuf::from("/bin/sh"),
            prefix_args: vec![path.to_string_lossy().into_owned()],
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
    async fn retries_unknown_clients_with_supported_filter() {
        let command = fake_tokscale(
            r#"#!/bin/sh
case "$*" in
  *--help*)
    printf '%s
' 'Usage: tokscale [OPTIONS]' '' 'Options:' '  -c, --client <CLIENTS>  [possible values: claude, codex]' '  --json'
    exit 0
    ;;
esac
case "$*" in
  *catpaw*|*qodercn*) echo 'error: unexpected value for --client' >&2; exit 2;;
esac
printf '{"entries":[]}'
"#,
            "capability-retry-test",
        );
        let json = run_scan(
            &command,
            "claude,qodercn",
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
    async fn failed_capability_probe_is_cached_per_binary() {
        let count_file = std::env::temp_dir().join(format!(
            "token-monitor-agent-probe-count-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&count_file);
        let command = fake_tokscale(
            format!(
                r#"#!/bin/sh
case "$*" in
  *--help*)
    echo probe >> '{}'
    echo 'help unavailable' >&2
    exit 1
    ;;
esac
echo 'error: unexpected value for --client' >&2
exit 2
"#,
                count_file.display()
            )
            .as_str(),
            "capability-failure-cache-test",
        );
        for _ in 0..2 {
            assert!(
                run_scan(
                    &command,
                    "qodercn",
                    &[String::from("--today")],
                    &[],
                    "UTC",
                    1000,
                    true,
                )
                .await
                .is_err()
            );
        }
        let probes = std::fs::read_to_string(&count_file).unwrap_or_default();
        assert_eq!(probes.lines().count(), 1);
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
        let serial = run_serial_scan(&command, "claude", "2024-01-01", "UTC", 1000, 1000, true)
            .await
            .unwrap();
        assert_eq!(serial["schemaVersion"], serde_json::json!(1));
        assert!(serial["windows"]["today"]["entries"].is_array());
        assert!(serial["windows"]["month"]["entries"].is_array());
        assert!(serial["windows"]["allTime"]["entries"].is_array());
    }
}
