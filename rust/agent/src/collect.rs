use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;

use crate::config::AgentConfig;
use crate::scan::{
    can_use_window_scan, collection_clock_ms, compute_period_windows, extract_usage_bundle,
    full_tick_windows, local_today_key, run_graph_scan, run_serial_scan, run_window_scan,
    system_time_zone,
};
use crate::seed::seed_agent_clients;
use crate::tokscale::tokscale_command;

fn object() -> Map<String, Value> {
    Map::new()
}

fn prop<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| object.get(key))
}

fn bundle_from_report(
    report: &Value,
    data_dir: &Path,
    resolve_projects: bool,
) -> Result<Value, String> {
    let mut report = report.clone();
    crate::sessionmeta::apply_tokscale_session_metadata(&mut report, resolve_projects, data_dir);
    extract_usage_bundle(report, true)
}

fn period_from_bundle(bundle: &Value) -> Value {
    prop(bundle, "period").cloned().unwrap_or(Value::Null)
}

fn period_from_report(
    report: &Value,
    data_dir: &Path,
    resolve_projects: bool,
) -> Result<Value, String> {
    Ok(period_from_bundle(&bundle_from_report(
        report,
        data_dir,
        resolve_projects,
    )?))
}

#[derive(Debug, Clone)]
pub struct UsageAnchor {
    pub date_key: String,
    pub calendar_key: String,
    pub today: Value,
    pub month: Value,
    pub all_time: Value,
    pub today_partitions: Value,
}

pub struct CollectionState {
    pub last_activity_days: Value,
    pub self_sync_throttle: crate::selfsync::SelfSyncThrottle,
    pub usage_anchor: Option<UsageAnchor>,
}

impl Default for CollectionState {
    fn default() -> Self {
        Self {
            last_activity_days: serde_json::json!({}),
            self_sync_throttle: crate::selfsync::SelfSyncThrottle::default(),
            usage_anchor: None,
        }
    }
}

/// First raw-usage vertical slice. This deliberately does not claim collector
/// parity: Cursor lifecycle, WSL, session archive and watch runtime are still
/// shell work ahead.
pub async fn collect_raw_usage_once(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    include_history: bool,
    state: &mut CollectionState,
) -> Result<Value, String> {
    let clients = seed_agent_clients(&config.clients, data_dir, !config.dry_run)?;
    if clients.is_empty() {
        return Err(String::from("no tracked clients configured"));
    }
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let process_env: Vec<(String, String)> = env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let command = tokscale_command(platform, arch, process_env)
        .ok_or_else(|| String::from("tokscale binary or shim was not found"))?;
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .cloned()
        .unwrap_or_default();
    crate::selfsync::maybe_sync_antigravity(
        &command,
        &clients,
        &home,
        env,
        platform,
        &mut state.self_sync_throttle,
        config.dry_run,
    )
    .await?;
    let collected_ms = collection_clock_ms();
    let today_key = local_today_key(collected_ms)?;
    let period_windows = compute_period_windows(collected_ms)?;
    let windows = full_tick_windows(&today_key, &config.all_time_since, false, false);
    let time_zone = prop(&period_windows, "timeZone")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(system_time_zone);
    let timeout_ms = config.command_timeout_ms.max(1.0) as u64;
    let reports = if can_use_window_scan(&config.all_time_since) {
        match run_window_scan(
            &command,
            &clients,
            &windows,
            &time_zone,
            config.all_time_timeout_ms.max(1.0) as u64,
            config.projects_enabled,
        )
        .await?
        {
            Some(reports) => reports,
            None => {
                run_serial_scan(
                    &command,
                    &clients,
                    &config.all_time_since,
                    &time_zone,
                    timeout_ms,
                    config.all_time_timeout_ms.max(1.0) as u64,
                    config.projects_enabled,
                )
                .await?
            }
        }
    } else {
        run_serial_scan(
            &command,
            &clients,
            &config.all_time_since,
            &time_zone,
            timeout_ms,
            config.all_time_timeout_ms.max(1.0) as u64,
            config.projects_enabled,
        )
        .await?
    };
    let windows_json = prop(&reports, "windows").cloned().unwrap_or(Value::Null);
    let today_bundle = bundle_from_report(
        prop(&windows_json, "today").unwrap_or(&Value::Null),
        data_dir,
        config.projects_enabled,
    )?;
    let today = period_from_bundle(&today_bundle);
    let month = period_from_report(
        prop(&windows_json, "month").unwrap_or(&Value::Null),
        data_dir,
        config.projects_enabled,
    )?;
    let all_time = period_from_report(
        prop(&windows_json, "allTime").unwrap_or(&Value::Null),
        data_dir,
        config.projects_enabled,
    )?;
    let today_partitions = crate::watchdelta::complete_today_partitions(
        prop(&today_bundle, "byClient").unwrap_or(&Value::Null),
        &clients,
    )?;
    state.usage_anchor = Some(UsageAnchor {
        date_key: today_key.clone(),
        calendar_key: crate::scan::collection_calendar_key(collected_ms)?,
        today: today.clone(),
        month: month.clone(),
        all_time: all_time.clone(),
        today_partitions,
    });
    let history = if config.history_enabled && include_history {
        match run_graph_scan(&command, &clients, &time_zone, 60_000).await {
            Ok(graph) => {
                let parsed = history_rs::port::parse_graph_result(graph)?;
                let normalized = history_rs::port::normalize_history(
                    parsed,
                    serde_json::json!({"capDays": 370, "todayKey": today_key}),
                )?;
                let has_days = normalized
                    .get("daily")
                    .and_then(Value::as_array)
                    .is_some_and(|days| !days.is_empty())
                    || normalized
                        .get("monthly")
                        .and_then(Value::as_array)
                        .is_some_and(|months| !months.is_empty());
                if has_days { Some(normalized) } else { None }
            }
            Err(error) => {
                eprintln!("tokscale graph failed: {error}");
                None
            }
        }
    } else {
        None
    };
    let source_checks = crate::sources::client_source_checks(&clients, env, &home, platform)?;
    let client_status = collectorstatus_rs::port::derive_client_status(
        serde_json::json!(clients),
        all_time.clone(),
        serde_json::json!({"sourceChecks": source_checks.clone()}),
    )?;
    let history_for_activity = history.clone().unwrap_or(Value::Null);
    state.last_activity_days = collectoractivity_rs::port::merge_client_activity_days(
        state.last_activity_days.clone(),
        history_for_activity,
        today.clone(),
        serde_json::json!(today_key),
    )?;
    let observed_at = crate::runtime::iso_from_ms(collected_ms);
    let client_health = crate::clienthealth::derive_client_health(
        &clients,
        &all_time,
        &source_checks,
        &state.last_activity_days,
        &state.self_sync_throttle.statuses_json(),
        &observed_at,
    )?;
    let mut summary = object();
    summary.insert("deviceId".into(), Value::String(config.device_id.clone()));
    summary.insert("hostname".into(), Value::String(hostname.to_string()));
    summary.insert(
        "platform".into(),
        Value::String(format!("{platform}-{arch}")),
    );
    summary.insert(
        "deviceKind".into(),
        Value::String(crate::hostmeta::host_device_kind(platform).into()),
    );
    let (os_name, os_version) = crate::hostmeta::host_os_info(platform);
    if !os_name.is_empty() {
        summary.insert("osName".into(), Value::String(os_name));
    }
    if !os_version.is_empty() {
        summary.insert("osVersion".into(), Value::String(os_version));
    }
    summary.insert(
        "updatedAt".into(),
        Value::String(crate::runtime::iso_from_ms(collected_ms)),
    );
    summary.insert(
        "agentVersion".into(),
        Value::String(crate::hostmeta::app_version().into()),
    );
    summary.insert(
        "agentRuntime".into(),
        Value::String("headless-agent".into()),
    );
    summary.insert(
        "projectsEnabled".into(),
        Value::Bool(config.projects_enabled),
    );
    summary.insert(
        "trackedClients".into(),
        Value::Array(
            clients
                .split(',')
                .filter(|client| !client.is_empty())
                .map(|client| Value::String(client.into()))
                .collect(),
        ),
    );
    summary.insert("periodWindows".into(), period_windows);
    summary.insert(
        "historyAvailable".into(),
        Value::Bool(config.history_enabled),
    );
    if let Some(history) = history {
        summary.insert("history".into(), history);
    } else if !config.history_enabled {
        summary.insert("history".into(), Value::Null);
    }
    summary.insert("wslStatus".into(), Value::Null);
    summary.insert("clientStatus".into(), client_status);
    summary.insert("clientHealth".into(), client_health);
    summary.insert("today".into(), today);
    summary.insert("month".into(), month);
    summary.insert("allTime".into(), all_time);
    finalize_summary(Value::Object(summary), config.projects_enabled)
}

fn finalize_summary(summary: Value, projects_enabled: bool) -> Result<Value, String> {
    if projects_enabled {
        usage_rs::port::apply_project_rollups(Some(vec![summary]))
    } else {
        Ok(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_enabled_summary_gets_project_rollup() {
        let summary = serde_json::json!({
            "month": {"sessions": {"claude:s": {
                "client": "claude", "sessionId": "s", "projectId": "p", "projectLabel": "Repo", "totalTokens": 3
            }}}
        });
        let finalized = finalize_summary(summary, true).unwrap();
        assert_eq!(finalized["month"]["projects"]["repo"]["tokens"], 3);
        let unchanged = finalize_summary(finalized.clone(), false).unwrap();
        assert_eq!(unchanged, finalized);
    }
}
