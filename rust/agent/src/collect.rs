use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::config::AgentConfig;
use crate::cursorsnapshot::CursorSnapshot;
use crate::scan::{
    can_use_window_scan, collection_clock_ms, compute_period_windows, extract_usage_bundle,
    full_tick_windows, local_today_key, run_graph_scan, run_scan, run_serial_scan, run_window_scan,
    system_time_zone,
};
use crate::seed::seed_agent_clients;
use crate::tokscale::tokscale_command;

// `nativeRangesEnabled` is hard-coded on the JS headless agent. Daily paging
// uses the collector capability gate rather than a new CLI/env surface; see
// rust/DECISIONS.md ADR-014 for why the Rust port keeps it enabled.
const NATIVE_RANGES_ENABLED: bool = true;
// `dailySessionSyncEnabled` is a widget-only setting: electron/main.js:940 is
// its only producer and headless agent.js never sets it, so the option is
// `undefined !== true` on every headless tick.
const DAILY_SESSION_SYNC_ENABLED: bool = false;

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

fn merge_usage_bundles(native: &Value, remote: &Value) -> Result<Value, String> {
    let period = usage_rs::port::merge_periods(Some(vec![
        prop(native, "period").cloned().unwrap_or(Value::Null),
        prop(remote, "period").cloned().unwrap_or(Value::Null),
    ]))?;
    let mut by_client = prop(native, "byClient")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(remote_clients) = prop(remote, "byClient").and_then(Value::as_object) {
        for (client, remote_period) in remote_clients {
            if let Some(existing) = by_client.get(client).cloned() {
                by_client.insert(
                    client.clone(),
                    usage_rs::port::merge_periods(Some(vec![existing, remote_period.clone()]))?,
                );
            } else {
                by_client.insert(client.clone(), remote_period.clone());
            }
        }
    }
    Ok(serde_json::json!({
        "period": period,
        "byClient": Value::Object(by_client),
    }))
}

fn bundle_from_report_with_cursor(
    report: &Value,
    data_dir: &Path,
    resolve_projects: bool,
    cursor_report: Option<&Value>,
) -> Result<Value, String> {
    let native = bundle_from_report(report, data_dir, resolve_projects)?;
    let Some(cursor_report) = cursor_report else {
        return Ok(native);
    };
    let remote = bundle_from_report(cursor_report, data_dir, resolve_projects)?;
    merge_usage_bundles(&native, &remote)
}

fn without_cursor(clients: &str) -> Result<String, String> {
    Ok(crate::watchdelta::normalize_clients(clients)?
        .into_iter()
        .filter(|client| client != "cursor")
        .collect::<Vec<_>>()
        .join(","))
}

fn snapshot_period<'a>(snapshot: Option<&'a CursorSnapshot>, period: &str) -> Option<&'a Value> {
    let snapshot = snapshot?;
    match period {
        "today" => Some(&snapshot.today),
        "month" => Some(&snapshot.month),
        "allTime" => Some(&snapshot.all_time),
        _ => None,
    }
}

fn normalized_period_from_bundle(bundle: &Value) -> Result<Value, String> {
    usage_rs::port::normalize_period(Some(vec![
        prop(bundle, "period").cloned().unwrap_or(Value::Null),
    ]))
}

#[derive(Debug, Clone)]
pub struct UsageAnchor {
    pub date_key: String,
    pub calendar_key: String,
    pub today: Value,
    pub month: Value,
    pub all_time: Value,
    pub t3_titles: Value,
    pub catalog_title_sources: Value,
    pub catalog_projects: Value,
    pub session_identity_version: u64,
    pub today_partitions: Value,
    pub cursor_snapshot_key: Option<String>,
    pub native_past_ranges: Option<Value>,
    pub daily_session_past_days: Option<serde_json::Map<String, Value>>,
    pub pricing_revision: String,
    pub source_revision: String,
    pub captured_at_ms: i64,
    /// Frozen WSL contribution between full ticks (JS `wslAnchor`/`wslStatusAnchor`).
    /// Never present on non-win32 hosts, where the whole lane is a no-op.
    pub wsl_bundle: Option<Value>,
    pub wsl_status: Option<Value>,
}

#[derive(Clone)]
struct NativePeriods {
    today: Value,
    month: Value,
    all_time: Value,
    today_partitions: Value,
    scan_title_fallbacks: HashMap<String, String>,
    native_days: serde_json::Map<String, Value>,
    native_days_complete: bool,
    scan_title_clears: HashSet<String>,
    used_targeted_clients: Vec<String>,
}

struct ScanJob<'a> {
    command: &'a crate::tokscale::TokscaleCommand,
    clients: &'a str,
    scan_clients: &'a str,
    cursor_snapshot: Option<&'a CursorSnapshot>,
    time_zone: &'a str,
    timeout_ms: u64,
    workspaces: bool,
    data_dir: &'a Path,
}

fn empty_catalog_projects() -> Value {
    crate::sessionpropagation::empty_catalog_projects()
}

fn normalized_catalog_projects(value: Option<&Value>) -> Value {
    crate::sessionpropagation::normalized_catalog_projects(value)
}

fn collect_pi_scan_title_clears(report: &Value, clears: &mut HashSet<String>) {
    let Some(sessions) = report.get("sessions").and_then(Value::as_array) else {
        return;
    };
    for session in sessions {
        if session.get("client").and_then(Value::as_str) != Some("pi") {
            continue;
        }
        let Some(session_id) = session.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if !session_id.is_empty() && session.get("title").and_then(Value::as_str) == Some("") {
            clears.insert(format!("pi:{session_id}"));
        }
    }
}

fn ledger_or_empty(value: &Value) -> Value {
    value
        .as_object()
        .cloned()
        .map(Value::Object)
        .unwrap_or_else(|| serde_json::json!({}))
}

fn catalog_project_value<'a>(catalog: &'a Value, period: &str, key: &str) -> Option<&'a Value> {
    catalog
        .get(period)
        .and_then(Value::as_object)
        .and_then(|entries| entries.get(key))
}

fn harvest_catalog_project_labels(catalog: &mut Value, periods: &[(&str, &Value)]) {
    let Some(catalog_object) = catalog.as_object_mut() else {
        return;
    };
    for period in ["today", "month", "allTime"] {
        let keys = catalog_object
            .get(period)
            .and_then(Value::as_object)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|(key, project_id)| {
                        project_id.as_str().map(|id| (key.clone(), id.to_string()))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if keys.is_empty() {
            continue;
        }
        let Some(period_value) = periods
            .iter()
            .find(|(name, _)| *name == period)
            .map(|(_, value)| value)
        else {
            continue;
        };
        let Some(sessions) = period_value.get("sessions").and_then(Value::as_object) else {
            continue;
        };
        for (key, project_id) in keys {
            let Some(label) = sessions
                .get(&key)
                .and_then(|session| session.get("projectLabel"))
                .and_then(Value::as_str)
                .filter(|label| !label.is_empty())
            else {
                continue;
            };
            if let Some(labels) = catalog_object
                .entry(String::from("labels"))
                .or_insert_with(|| serde_json::json!({}))
                .as_object_mut()
            {
                labels.insert(project_id, Value::String(String::from(label)));
            }
        }
    }
}

fn apply_catalog_projects_to_anchor(
    anchor: &mut UsageAnchor,
    catalog_projects: &Value,
    current_periods: &[(&str, &Value)],
) {
    let Some(today_sessions) = current_periods
        .iter()
        .find(|(name, _)| *name == "today")
        .and_then(|(_, period)| period.get("sessions"))
        .and_then(Value::as_object)
    else {
        return;
    };
    let keys = today_sessions.keys().cloned().collect::<Vec<_>>();
    for key in keys {
        let today_project_id = today_sessions
            .get(&key)
            .and_then(|session| session.get("projectId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        for period_name in ["today", "month", "allTime"] {
            let anchor_period = match period_name {
                "today" => &mut anchor.today,
                "month" => &mut anchor.month,
                _ => &mut anchor.all_time,
            };
            let Some(target) = anchor_period
                .get_mut("sessions")
                .and_then(Value::as_object_mut)
                .and_then(|sessions| sessions.get_mut(&key))
            else {
                continue;
            };
            let target_project_id = target
                .get("projectId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let old_source = catalog_project_value(&anchor.catalog_projects, period_name, &key);
            let owned = json_truthy(old_source)
                && target_project_id == old_source.and_then(Value::as_str).unwrap_or("");
            if !target_project_id.is_empty() && !owned {
                continue;
            }
            let current_session = current_periods
                .iter()
                .find(|(name, _)| *name == period_name)
                .and_then(|(_, period)| period.get("sessions"))
                .and_then(Value::as_object)
                .and_then(|sessions| sessions.get(&key));
            let Some(target_object) = target.as_object_mut() else {
                continue;
            };
            if !today_project_id.is_empty() {
                if let Some(project_id) =
                    current_session.and_then(|session| session.get("projectId"))
                {
                    target_object.insert(String::from("projectId"), project_id.clone());
                } else {
                    target_object.shift_remove("projectId");
                }
                if let Some(label) = current_session.and_then(|session| session.get("projectLabel"))
                {
                    target_object.insert(String::from("projectLabel"), label.clone());
                } else {
                    target_object.shift_remove("projectLabel");
                }
            } else if !json_truthy(catalog_project_value(catalog_projects, period_name, &key)) {
                target_object.shift_remove("projectId");
                target_object.shift_remove("projectLabel");
            }
        }
    }
}

fn scan_title_fallbacks_from_period(period: &Value) -> HashMap<String, String> {
    period
        .get("sessions")
        .and_then(Value::as_object)
        .map(|sessions| {
            sessions
                .iter()
                .filter_map(|(key, session)| {
                    session
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|title| !title.is_empty())
                        .map(|title| (key.clone(), title.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn scan_title_fallbacks_from_partitions(partitions: &Value) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(periods) = partitions.as_object() {
        for period in periods.values() {
            for (key, title) in scan_title_fallbacks_from_period(period) {
                out.entry(key).or_insert(title);
            }
        }
    }
    out
}

async fn scan_full_periods(
    job: &ScanJob<'_>,
    windows: &[crate::scan::ScanWindow],
    all_time_since: &str,
    all_time_timeout_ms: u64,
) -> Result<NativePeriods, String> {
    let empty_window_reports = |windows: &[crate::scan::ScanWindow]| {
        let reports = windows
            .iter()
            .map(|window| (window.name.clone(), serde_json::json!({ "entries": [] })))
            .collect::<serde_json::Map<_, _>>();
        serde_json::json!({ "schemaVersion": 1, "windows": reports })
    };
    let reports = if job.scan_clients.is_empty() {
        empty_window_reports(windows)
    } else if can_use_window_scan(all_time_since) {
        match run_window_scan(
            job.command,
            job.scan_clients,
            windows,
            job.time_zone,
            all_time_timeout_ms,
            job.workspaces,
        )
        .await?
        {
            Some(reports) => reports,
            None => {
                run_serial_scan(
                    job.command,
                    job.scan_clients,
                    all_time_since,
                    job.time_zone,
                    job.timeout_ms,
                    all_time_timeout_ms,
                    job.workspaces,
                )
                .await?
            }
        }
    } else {
        run_serial_scan(
            job.command,
            job.scan_clients,
            all_time_since,
            job.time_zone,
            job.timeout_ms,
            all_time_timeout_ms,
            job.workspaces,
        )
        .await?
    };
    let windows_json = prop(&reports, "windows").cloned().unwrap_or(Value::Null);
    let mut scan_title_clears = HashSet::new();
    collect_pi_scan_title_clears(
        windows_json.get("today").unwrap_or(&Value::Null),
        &mut scan_title_clears,
    );
    let today_bundle = bundle_from_report_with_cursor(
        prop(&windows_json, "today").unwrap_or(&Value::Null),
        job.data_dir,
        job.workspaces,
        snapshot_period(job.cursor_snapshot, "today"),
    )?;
    let today = normalized_period_from_bundle(&today_bundle)?;
    let month = normalized_period_from_bundle(&bundle_from_report_with_cursor(
        prop(&windows_json, "month").unwrap_or(&Value::Null),
        job.data_dir,
        job.workspaces,
        snapshot_period(job.cursor_snapshot, "month"),
    )?)?;
    let all_time = normalized_period_from_bundle(&bundle_from_report_with_cursor(
        prop(&windows_json, "allTime").unwrap_or(&Value::Null),
        job.data_dir,
        job.workspaces,
        snapshot_period(job.cursor_snapshot, "allTime"),
    )?)?;
    let today_partitions = crate::watchdelta::complete_today_partitions(
        prop(&today_bundle, "byClient").unwrap_or(&Value::Null),
        job.clients,
    )?;
    let mut native_days = serde_json::Map::new();
    let mut native_days_complete = windows.len() > 3;
    let scan_today_key = windows
        .first()
        .map(|window| window.since.as_str())
        .unwrap_or_default();
    let fallback_start = crate::scan::day_key_add_days(scan_today_key, -29).unwrap_or_default();
    for window in windows.iter().skip(3) {
        let key = window.since.clone();
        let report = windows_json.get(&window.name).unwrap_or(&Value::Null);
        let cursor_day = job.cursor_snapshot.and_then(|snapshot| {
            snapshot
                .days
                .as_ref()
                .and_then(|days| days.get(&window.name))
        });
        if report.get("entries").and_then(Value::as_array).is_none()
            || (job.cursor_snapshot.is_some() && cursor_day.is_none())
        {
            if key >= fallback_start {
                native_days_complete = false;
            }
            continue;
        }
        let bundle =
            bundle_from_report_with_cursor(report, job.data_dir, job.workspaces, cursor_day)?;
        native_days.insert(key, normalized_period_from_bundle(&bundle)?);
    }
    let scan_title_fallbacks = scan_title_fallbacks_from_period(&today);
    Ok(NativePeriods {
        today,
        month,
        all_time,
        today_partitions,
        scan_title_fallbacks,
        native_days,
        native_days_complete,
        scan_title_clears,
        used_targeted_clients: Vec::new(),
    })
}

fn finite_number(value: Option<&Value>) -> bool {
    value
        .and_then(jssemantics::as_number)
        .is_some_and(|number| number.is_finite())
}

fn daily_session_periods_from_past_days(
    past: &serde_json::Map<String, Value>,
    today_key: &str,
    all_time_since: &str,
    all_time: &Value,
    today: &Value,
    metadata: &mut crate::sessionpropagation::PropagationMetadata,
) -> Result<Option<Value>, String> {
    let day_keys = crate::scan::native_range_past_days(today_key, true)?;
    let Some(oldest) = day_keys.last() else {
        return Ok(None);
    };
    if all_time_since > oldest.as_str() {
        return Ok(None);
    }
    let mut days = serde_json::Map::new();
    for key in &day_keys {
        let Some(period) = past.get(key).filter(|period| period.is_object()) else {
            return Ok(None);
        };
        let valid_sessions = period
            .get("sessions")
            .is_some_and(|sessions| sessions.is_object());
        if !valid_sessions || !finite_number(period.get("totalTokens")) {
            return Ok(None);
        }
        days.insert(key.clone(), period.clone());
    }
    crate::sessionpropagation::revoke_t3_session_links(&mut days, metadata);
    let mut identity_metadata = metadata.clone();
    identity_metadata.projects_from_today = true;
    identity_metadata.scan_title_clears.clear();
    crate::sessionpropagation::propagate_identity(all_time, &mut days, &mut identity_metadata);
    days.insert(today_key.to_string(), today.clone());
    Ok(Some(Value::Object(days)))
}

fn normalized_target_clients(
    clients: &str,
    target_clients: &[String],
) -> Result<Vec<String>, String> {
    let tracked = crate::watchdelta::normalize_clients(clients)?
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
    let mut seen = std::collections::HashSet::new();
    let mut targets = Vec::new();
    for client in crate::watchdelta::normalize_clients(&target_clients.join(","))? {
        if tracked.contains(&client) && seen.insert(client.clone()) {
            targets.push(client);
        }
    }
    Ok(targets)
}

async fn scan_watch_periods(
    job: &ScanJob<'_>,
    target_clients: &[String],
    anchor: &UsageAnchor,
) -> Result<NativePeriods, String> {
    let target_requested = !target_clients.is_empty();
    let cursor_selected = job.cursor_snapshot.is_some()
        && (!target_requested || target_clients.iter().any(|client| client == "cursor"));
    let scan_clients = if target_requested {
        target_clients.join(",")
    } else {
        job.scan_clients.to_string()
    };
    let scan_clients = if job.cursor_snapshot.is_some() {
        without_cursor(&scan_clients)?
    } else {
        scan_clients
    };
    let today_report = run_scan(
        job.command,
        &scan_clients,
        &[String::from("--today")],
        &[],
        job.time_zone,
        job.timeout_ms,
        job.workspaces,
    )
    .await?;
    let mut scan_title_clears = HashSet::new();
    collect_pi_scan_title_clears(&today_report, &mut scan_title_clears);
    let today_bundle = bundle_from_report_with_cursor(
        &today_report,
        job.data_dir,
        job.workspaces,
        if cursor_selected {
            snapshot_period(job.cursor_snapshot, "today")
        } else {
            None
        },
    )?;
    let mut fresh_partitions = prop(&today_bundle, "byClient")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let target_set = target_clients
        .iter()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let missing_targets = if target_clients.len() > 1 {
        target_clients
            .iter()
            .filter(|client| !fresh_partitions.contains_key(*client))
            .cloned()
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let all_targets_missing =
        !missing_targets.is_empty() && missing_targets.len() == target_clients.len();
    let empty_anchor_partitions = serde_json::Map::new();
    let anchor_partitions = if target_requested {
        anchor
            .today_partitions
            .as_object()
            .ok_or_else(|| String::from("watch anchor partitions are not an object"))?
    } else {
        // Restarted collectors deliberately restore no partitions. An
        // all-client warm tick rebuilds the complete set from its fresh scan.
        &empty_anchor_partitions
    };
    let mut unsafe_targeted = fresh_partitions
        .get(crate::watchdelta::UNATTRIBUTED_USAGE_CLIENT)
        .is_some_and(crate::watchdelta::period_has_usage)
        || fresh_partitions.keys().any(|client| {
            client != crate::watchdelta::UNATTRIBUTED_USAGE_CLIENT && !target_set.contains(client)
        })
        || all_targets_missing
        || missing_targets.iter().any(|client| {
            anchor_partitions
                .get(client)
                .is_some_and(crate::watchdelta::period_has_usage)
        });
    if !unsafe_targeted && !missing_targets.is_empty() {
        let missing_report = run_scan(
            job.command,
            &missing_targets.join(","),
            &[String::from("--today")],
            &[],
            job.time_zone,
            job.timeout_ms,
            job.workspaces,
        )
        .await?;
        collect_pi_scan_title_clears(&missing_report, &mut scan_title_clears);
        let missing_bundle = bundle_from_report(&missing_report, job.data_dir, job.workspaces)?;
        unsafe_targeted =
            crate::watchdelta::period_has_usage(&normalized_period_from_bundle(&missing_bundle)?);
    }
    let mut use_targeted_partitions = target_requested;
    if target_requested && unsafe_targeted {
        let full_report = run_scan(
            job.command,
            job.clients,
            &[String::from("--today")],
            &[],
            job.time_zone,
            job.timeout_ms,
            job.workspaces,
        )
        .await?;
        collect_pi_scan_title_clears(&full_report, &mut scan_title_clears);
        let full_bundle = bundle_from_report(&full_report, job.data_dir, job.workspaces)?;
        fresh_partitions = prop(&full_bundle, "byClient")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        use_targeted_partitions = false;
    } else if target_requested {
        fresh_partitions.remove(crate::watchdelta::UNATTRIBUTED_USAGE_CLIENT);
    }
    let fresh = Value::Object(fresh_partitions);
    let today_partitions = if use_targeted_partitions {
        crate::watchdelta::replace_today_partitions(
            &anchor.today_partitions,
            &fresh,
            target_clients,
        )?
    } else {
        crate::watchdelta::complete_today_partitions(&fresh, job.clients)?
    };
    let today = crate::watchdelta::merge_today_partitions(&today_partitions)?;
    let month = crate::watchdelta::apply_period_delta(&anchor.month, &today, &anchor.today)?;
    let all_time = crate::watchdelta::apply_period_delta(&anchor.all_time, &today, &anchor.today)?;
    let mut derived = serde_json::Map::new();
    derived.insert(String::from("month"), month);
    derived.insert(String::from("allTime"), all_time);
    let mut propagation_metadata = crate::sessionpropagation::PropagationMetadata {
        scan_title_clears: scan_title_clears.clone(),
        ..crate::sessionpropagation::PropagationMetadata::default()
    };
    crate::sessionpropagation::propagate_today_projects(
        &today,
        &mut derived,
        &mut propagation_metadata,
    );
    let month = derived.remove("month").unwrap_or(Value::Null);
    let all_time = derived.remove("allTime").unwrap_or(Value::Null);
    let scan_title_fallbacks = scan_title_fallbacks_from_partitions(&fresh);
    Ok(NativePeriods {
        today,
        month,
        all_time,
        today_partitions,
        scan_title_fallbacks,
        native_days: serde_json::Map::new(),
        native_days_complete: false,
        scan_title_clears,
        used_targeted_clients: if use_targeted_partitions {
            target_clients.to_vec()
        } else {
            Vec::new()
        },
    })
}

enum CollectionMode<'a> {
    Full {
        force_history: bool,
    },
    Watch {
        target_clients: &'a [String],
        force_history: bool,
    },
}

pub struct CollectionRun {
    pub summary: Value,
    pub used_full_scan: bool,
}

pub const PRICING_CHANGED_DURING_SCAN: &str = "pricing changed during scan";
pub const SOURCES_CHANGED_DURING_SCAN: &str = "scan sources changed during scan";
/// `historyFromArchiveGraph`: normalizeHistory never reads a `complete` option;
/// the reference marks the summary after normalizing instead.
fn normalize_graph_history_with_complete(
    parsed: Value,
    today_key: &str,
    complete: bool,
) -> Result<Value, String> {
    let history = history_rs::port::normalize_history(
        parsed,
        serde_json::json!({"capDays": 370, "todayKey": today_key}),
    )?;
    if !complete && let Some(summary) = history.get("summary").and_then(Value::as_object).cloned() {
        let mut summary = summary;
        summary.insert(String::from("activeDaysComplete"), Value::Bool(false));
        let mut out = history.as_object().cloned().unwrap_or_default();
        out.insert(String::from("summary"), Value::Object(summary));
        return Ok(Value::Object(out));
    }
    Ok(history)
}

fn history_has_days(history: &Value) -> bool {
    history
        .get("daily")
        .and_then(Value::as_array)
        .is_some_and(|days| !days.is_empty())
        || history
            .get("monthly")
            .and_then(Value::as_array)
            .is_some_and(|months| !months.is_empty())
}

fn normalize_merged_graphs(graphs: &[Value], today_key: &str) -> Result<Value, String> {
    normalize_merged_graphs_with_complete(graphs, today_key, true)
}

fn normalize_merged_graphs_with_complete(
    graphs: &[Value],
    today_key: &str,
    complete: bool,
) -> Result<Value, String> {
    if graphs.len() == 1 {
        return normalize_graph_history_with_complete(
            history_rs::port::parse_graph_result(graphs[0].clone())?,
            today_key,
            complete,
        );
    }
    let parsed = graphs
        .iter()
        .cloned()
        .map(history_rs::port::parse_graph_result)
        .collect::<Result<Vec<_>, _>>()?;
    let daily_inputs = parsed
        .iter()
        .map(|graph| {
            serde_json::json!({
                "daily": graph.get("contributions").cloned().unwrap_or(Value::Array(vec![]))
            })
        })
        .collect::<Vec<_>>();
    let contributions = history_rs::port::merge_daily_maps(Value::Array(daily_inputs))?;
    let mut input = serde_json::json!({ "contributions": contributions });
    if let Some(time_metrics) = parsed
        .first()
        .and_then(|graph| graph.get("timeMetrics"))
        .filter(|value| !value.is_null())
    {
        input["timeMetrics"] = time_metrics.clone();
    }
    normalize_graph_history_with_complete(input, today_key, complete)
}

fn anchor_config_fingerprint(
    clients: &str,
    all_time_since: &str,
    projects_enabled: bool,
    pricing_revision: &str,
    source_revision: &str,
) -> Result<String, String> {
    let normalized = crate::watchdelta::normalize_clients(clients)?.join(",");
    Ok(format!(
        "{normalized}|{all_time_since}|projects:{}{source_revision}|pricing:{pricing_revision}",
        if projects_enabled { "on" } else { "off" }
    ))
}

fn pricing_revision(env: &HashMap<String, String>) -> Result<String, String> {
    crate::pricing::pricing_fingerprint(
        env.clone().into_iter().collect(),
        crate::pricing::host_platform(),
        crate::pricing::host_arch(),
    )
}

fn anchor_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("collector-anchor.json")
}

fn persist_usage_anchor(
    data_dir: &Path,
    anchor: &UsageAnchor,
    clients: &str,
    all_time_since: &str,
    projects_enabled: bool,
    pricing_revision: &str,
) -> Result<(), String> {
    let mut record = serde_json::json!({
        "dateKey": anchor.date_key,
        "calendarKey": anchor.calendar_key,
        "cursorAutoModelVersion": 1,
        "today": anchor.today,
        "month": anchor.month,
        "allTime": anchor.all_time,
        "t3Titles": anchor.t3_titles,
        "todayT3Titles": anchor.t3_titles,
        "catalogTitleSources": anchor.catalog_title_sources,
        "catalogProjects": anchor.catalog_projects,
        "sessionIdentityVersion": anchor.session_identity_version,
        "configFingerprint": anchor_config_fingerprint(clients, all_time_since, projects_enabled, pricing_revision, &anchor.source_revision)?,
        "fullScanAt": crate::runtime::iso_from_ms(anchor.captured_at_ms),
    });
    if let Some(key) = &anchor.cursor_snapshot_key {
        record["cursorSnapshotKey"] = Value::String(key.clone());
    }
    if let Some(ranges) = &anchor.native_past_ranges {
        record["nativePastRanges"] = ranges.clone();
    }
    if let Some(days) = &anchor.daily_session_past_days {
        record["dailySessionPastDays"] = Value::Object(days.clone());
    }
    if let Some(bundle) = &anchor.wsl_bundle {
        record["wslBundle"] = bundle.clone();
    }
    if let Some(status) = &anchor.wsl_status {
        record["wslStatus"] = status.clone();
    }
    std::fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
    std::fs::write(
        anchor_path(data_dir),
        serde_json::to_string(&record).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}

fn apply_title_ledger_to_anchor(
    anchor: &mut UsageAnchor,
    new_titles: &Value,
    current_periods: &[(&str, &Value)],
) {
    let old_titles = anchor.t3_titles.clone();
    let mut keys = std::collections::HashSet::new();
    if let Some(entries) = old_titles.as_object() {
        keys.extend(entries.keys().cloned());
    }
    if let Some(entries) = new_titles.as_object() {
        keys.extend(entries.keys().cloned());
    }
    for key in keys {
        let new_title = new_titles.get(&key).and_then(Value::as_str);
        let old_title = old_titles.get(&key).and_then(Value::as_str);
        for (period_name, current_period) in current_periods {
            let anchor_period = match *period_name {
                "today" => &mut anchor.today,
                "month" => &mut anchor.month,
                _ => &mut anchor.all_time,
            };
            let Some(row) = anchor_period
                .get_mut("sessions")
                .and_then(Value::as_object_mut)
                .and_then(|sessions| sessions.get_mut(&key))
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            if let Some(title) = new_title {
                row.insert(String::from("title"), Value::String(title.to_string()));
                continue;
            }
            let was_confirmed_removal = new_titles.get(&key).is_some_and(Value::is_null);
            if !was_confirmed_removal
                || old_title.is_none_or(|old| row.get("title").and_then(Value::as_str) != Some(old))
            {
                continue;
            }
            let fallback = current_period
                .get("sessions")
                .and_then(Value::as_object)
                .and_then(|sessions| sessions.get(&key))
                .and_then(|session| session.get("title"))
                .and_then(Value::as_str)
                .filter(|title| Some(*title) != old_title)
                .map(str::to_string);
            if let Some(title) = fallback {
                row.insert(String::from("title"), Value::String(title));
            } else {
                row.shift_remove("title");
            }
        }
    }
}

fn json_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(value)) => value.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

fn catalog_projects_rejects_anchor(saved: &Value) -> bool {
    let Some(catalog) = saved.get("catalogProjects") else {
        return false;
    };
    let key_count = match catalog {
        Value::Object(entries) => entries.len(),
        Value::Array(entries) => entries.len(),
        Value::String(text) => text.len(),
        _ => 0,
    };
    key_count > 0 && !json_truthy(catalog.get("today"))
}

fn trusted_usage_anchor_with_revision(
    data_dir: &Path,
    clients: &str,
    all_time_since: &str,
    projects_enabled: bool,
    pricing_revision: &str,
    source_revision: &str,
    now_ms: i64,
) -> Option<UsageAnchor> {
    let text = std::fs::read_to_string(anchor_path(data_dir)).ok()?;
    let saved: Value = serde_json::from_str(&text).ok()?;
    let date_key = saved.get("dateKey")?.as_str()?;
    if date_key != local_today_key(now_ms).ok()? {
        return None;
    }
    let calendar_key = saved.get("calendarKey")?.as_str()?;
    if calendar_key != crate::scan::collection_calendar_key(now_ms).ok()? {
        return None;
    }
    if !json_truthy(saved.get("today"))
        || !json_truthy(saved.get("month"))
        || !json_truthy(saved.get("allTime"))
        || catalog_projects_rejects_anchor(&saved)
    {
        return None;
    }
    if crate::watchdelta::normalize_clients(clients)
        .ok()?
        .iter()
        .any(|client| client == "cursor")
        && saved.get("cursorAutoModelVersion").and_then(Value::as_i64) != Some(1)
    {
        return None;
    }
    if saved.get("configFingerprint").and_then(Value::as_str)
        != Some(
            anchor_config_fingerprint(
                clients,
                all_time_since,
                projects_enabled,
                pricing_revision,
                source_revision,
            )
            .ok()?
            .as_str(),
        )
    {
        return None;
    }
    let captured_at_ms = saved
        .get("fullScanAt")
        .and_then(Value::as_str)
        .and_then(jssemantics::parse_lenient_date_ms)
        .filter(|captured| *captured <= now_ms)
        .unwrap_or(0);
    Some(UsageAnchor {
        date_key: date_key.to_string(),
        calendar_key: calendar_key.to_string(),
        today: saved.get("today").cloned()?,
        month: saved.get("month").cloned()?,
        all_time: saved.get("allTime").cloned()?,
        t3_titles: saved
            .get("todayT3Titles")
            .or_else(|| saved.get("t3Titles"))
            .cloned()
            .unwrap_or(Value::Null),
        catalog_title_sources: saved
            .get("catalogTitleSources")
            .cloned()
            .unwrap_or(Value::Null),
        catalog_projects: normalized_catalog_projects(saved.get("catalogProjects")),
        session_identity_version: saved
            .get("sessionIdentityVersion")
            .and_then(Value::as_u64)
            .filter(|version| *version > 0)
            .unwrap_or(1),
        // Per-client partitions are deliberately rebuilt by the first anchored
        // all-client tick after restart; they may have changed while the agent
        // was down. `null` is therefore the correct restored in-memory shape.
        today_partitions: Value::Null,
        cursor_snapshot_key: saved
            .get("cursorSnapshotKey")
            .and_then(Value::as_str)
            .map(str::to_string),
        native_past_ranges: saved
            .get("nativePastRanges")
            .filter(|ranges| ranges.is_object())
            .cloned(),
        daily_session_past_days: if DAILY_SESSION_SYNC_ENABLED {
            saved
                .get("dailySessionPastDays")
                .and_then(Value::as_object)
                .cloned()
        } else {
            None
        },
        pricing_revision: pricing_revision.to_string(),
        source_revision: source_revision.to_string(),
        captured_at_ms,
        wsl_bundle: saved.get("wslBundle").cloned(),
        wsl_status: saved.get("wslStatus").cloned(),
    })
}

pub fn trusted_usage_anchor(
    data_dir: &Path,
    clients: &str,
    all_time_since: &str,
    projects_enabled: bool,
    env: &HashMap<String, String>,
    now_ms: i64,
) -> Option<UsageAnchor> {
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .cloned()
        .unwrap_or_default();
    let source_revision = crate::sources::scan_source_fingerprint(
        clients,
        env,
        &home,
        crate::pricing::host_platform(),
    )
    .ok()?;
    trusted_usage_anchor_with_revision(
        data_dir,
        clients,
        all_time_since,
        projects_enabled,
        &pricing_revision(env).ok()?,
        &source_revision,
        now_ms,
    )
}

#[derive(Clone, Debug)]
pub struct DailyLiveCaptureContext {
    pub today_key: String,
    pub time_zone: String,
    pub write_enabled: bool,
    pub pricing_revision: String,
}

pub struct CollectionState {
    pub last_activity_days: Value,
    pub self_sync_throttle: crate::selfsync::SelfSyncThrottle,
    pub usage_anchor: Option<UsageAnchor>,
    pub cursor_integration: std::sync::Arc<crate::cursorintegration::CursorIntegrationState>,
    pub history_execution: crate::runtime::HistoryExecutionState,
    pub last_include_history: bool,
    pub last_history_scan_succeeded: bool,
    pub last_rollover_history_detected: bool,
    pub session_archive: Option<crate::sessionarchiveruntime::SessionUsageArchiveRuntime>,
    pub daily_history_live_days: Value,
    pub last_daily_live_capture: Option<DailyLiveCaptureContext>,
    pub session_title_cache: crate::sessiontitles::SessionTitleCache,
}

impl Default for CollectionState {
    fn default() -> Self {
        Self {
            last_activity_days: serde_json::json!({}),
            self_sync_throttle: crate::selfsync::SelfSyncThrottle::default(),
            usage_anchor: None,
            cursor_integration: std::sync::Arc::new(
                crate::cursorintegration::CursorIntegrationState::default(),
            ),
            history_execution: crate::runtime::HistoryExecutionState::default(),
            last_include_history: false,
            last_history_scan_succeeded: false,
            last_rollover_history_detected: false,
            session_archive: None,
            daily_history_live_days: serde_json::json!({}),
            last_daily_live_capture: None,
            session_title_cache: crate::sessiontitles::SessionTitleCache::default(),
        }
    }
}

fn clear_input_invalidated_anchor(state: &mut CollectionState) {
    state.usage_anchor = None;
    state.cursor_integration.clear_trusted_snapshot_key();
    state.daily_history_live_days = serde_json::json!({});
}

pub(crate) fn runtime_input_revisions(
    clients: &str,
    env: &HashMap<String, String>,
    home: &str,
) -> Result<(String, String), String> {
    Ok((
        pricing_revision(env)?,
        crate::sources::scan_source_fingerprint(
            clients,
            env,
            home,
            crate::pricing::host_platform(),
        )?,
    ))
}

pub(crate) fn initialize_runtime_input_revisions(
    state: &mut CollectionState,
    clients: &str,
    env: &HashMap<String, String>,
    home: &str,
) -> Result<(), String> {
    let (pricing, source) = runtime_input_revisions(clients, env, home)?;
    state
        .history_execution
        .initialize_revisions(pricing, source);
    Ok(())
}

async fn collect_usage_once(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    mode: CollectionMode<'_>,
    state: &mut CollectionState,
    cursor_snapshot: Option<&CursorSnapshot>,
) -> Result<CollectionRun, String> {
    let platform = crate::pricing::host_platform();
    let arch = crate::pricing::host_arch();
    let process_env: Vec<(String, String)> = env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let command = tokscale_command(platform, arch, process_env)
        .ok_or_else(|| String::from("tokscale binary or shim was not found"))?;
    collect_usage_once_with_command(
        config,
        env,
        data_dir,
        hostname,
        mode,
        state,
        cursor_snapshot,
        &command,
        collection_clock_ms(),
        None,
    )
    .await
}

fn zoned_for_zone(ms: i64, zone: &str) -> Result<jiff::Zoned, String> {
    let timezone = jiff::tz::TimeZone::get(zone)
        .map_err(|error| format!("invalid time zone {zone}: {error}"))?;
    Ok(jiff::Timestamp::from_millisecond(ms)
        .map_err(|_| String::from("Invalid time value"))?
        .to_zoned(timezone))
}

fn local_today_key_in_zone(ms: i64, zone: &str) -> Result<String, String> {
    let date = zoned_for_zone(ms, zone)?.date();
    Ok(format!(
        "{}-{:02}-{:02}",
        date.year(),
        date.month(),
        date.day()
    ))
}

fn collection_calendar_key_in_zone(ms: i64, zone: &str) -> Result<String, String> {
    let zoned = zoned_for_zone(ms, zone)?;
    let offset = -f64::from(zoned.offset().seconds()) / 60.0;
    Ok(format!(
        "{}|{}",
        zone,
        jssemantics::number_to_string(offset)
    ))
}

fn compute_period_windows_in_zone(ms: i64, zone: &str) -> Result<Value, String> {
    let zoned = zoned_for_zone(ms, zone)?;
    let date = zoned.date();
    let timezone = zoned.time_zone();
    let tomorrow = date
        .checked_add(jiff::Span::new().days(1))
        .map_err(|error| format!("Invalid time value: {error}"))?;
    let (next_month_year, next_month) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    let day_end = tomorrow
        .at(0, 0, 0, 0)
        .to_zoned(timezone.clone())
        .map_err(|error| format!("Invalid time value: {error}"))?
        .timestamp()
        .as_millisecond();
    let month_end = jiff::civil::date(next_month_year, next_month, 1)
        .at(0, 0, 0, 0)
        .to_zoned(timezone.clone())
        .map_err(|error| format!("Invalid time value: {error}"))?
        .timestamp()
        .as_millisecond();
    Ok(serde_json::json!({
        "timeZone": zone,
        "today": {
            "key": local_today_key_in_zone(ms, zone)?,
            "endsAt": crate::runtime::iso_from_ms(day_end),
        },
        "month": {
            "key": format!("{}-{:02}", date.year(), date.month()),
            "endsAt": crate::runtime::iso_from_ms(month_end),
        }
    }))
}

/// JS keeps `windowsPeriods` by reference and the WSL merge copies only the
/// rows it combines, so every in-place edit made to a merged row afterwards
/// (identities, T3 links, ...) also lands in the anchor unless that row has a
/// WSL counterpart. Rust captures a clone before the merge; this hands each
/// such row's finished state back to it. Rows added or removed after the
/// capture stay out, as they do in JS where the merged `sessions` map is new.
fn share_host_row_updates(captured: &Value, finished: &Value, wsl_period: &Value) -> Value {
    let mut anchor = captured.clone();
    let (Some(rows), Some(done)) = (
        anchor.get_mut("sessions").and_then(Value::as_object_mut),
        finished.get("sessions").and_then(Value::as_object),
    ) else {
        return anchor;
    };
    let wsl_rows = wsl_period.get("sessions").and_then(Value::as_object);
    for (key, row) in rows.iter_mut() {
        if wsl_rows.is_some_and(|rows| rows.contains_key(key)) {
            continue;
        }
        if let Some(finished_row) = done.get(key) {
            *row = finished_row.clone();
        }
    }
    anchor
}

#[allow(clippy::too_many_arguments)]
async fn collect_usage_once_with_command(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    mode: CollectionMode<'_>,
    state: &mut CollectionState,
    cursor_snapshot: Option<&CursorSnapshot>,
    command: &crate::tokscale::TokscaleCommand,
    collected_ms: i64,
    time_zone_override: Option<&str>,
) -> Result<CollectionRun, String> {
    state.last_include_history = false;
    state.last_rollover_history_detected = false;
    state.last_history_scan_succeeded = true;
    let force_history = match mode {
        CollectionMode::Full { force_history } => force_history,
        CollectionMode::Watch { force_history, .. } => force_history,
    };
    let requested_full_scan = matches!(mode, CollectionMode::Full { .. });
    let mut committed_anchor = None;
    let mut committed_anchor_partitions = None;
    let clients = seed_agent_clients(&config.clients, data_dir, !config.dry_run)?;
    if clients.is_empty() {
        return Err(String::from("no tracked clients configured"));
    }
    let platform = crate::pricing::host_platform();
    let arch = crate::pricing::host_arch();
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .cloned()
        .unwrap_or_default();
    let (tick_pricing_revision, tick_source_revision) =
        runtime_input_revisions(&clients, env, &home)?;
    let anchor_keys = state
        .usage_anchor
        .as_ref()
        .map(|anchor| (anchor.date_key.clone(), anchor.calendar_key.clone()));
    let (clock_today_key, clock_calendar_key) = if let Some(zone) = time_zone_override {
        (
            local_today_key_in_zone(collected_ms, zone)?,
            collection_calendar_key_in_zone(collected_ms, zone)?,
        )
    } else {
        (
            local_today_key(collected_ms)?,
            crate::scan::collection_calendar_key(collected_ms)?,
        )
    };
    let history_plan = state.history_execution.plan_for_keys(
        collected_ms,
        config.history_interval_ms,
        config.history_enabled,
        force_history,
        anchor_keys.as_ref().map(|(date_key, _)| date_key.as_str()),
        anchor_keys
            .as_ref()
            .map(|(_, calendar_key)| calendar_key.as_str()),
        &tick_pricing_revision,
        &tick_source_revision,
        &clock_today_key,
        &clock_calendar_key,
    )?;
    if history_plan.inputs_invalidated {
        clear_input_invalidated_anchor(state);
    }
    state.last_rollover_history_detected =
        config.history_enabled && history_plan.local_day_rolled_over;
    state.last_include_history = history_plan.include_history;
    let include_history = history_plan.include_history;
    state.last_history_scan_succeeded = !include_history;
    crate::selfsync::maybe_sync_antigravity(
        command,
        &clients,
        &home,
        env,
        platform,
        &state.self_sync_throttle,
        config.dry_run,
    )
    .await?;
    let today_key = history_plan.today_key.clone();
    let calendar_key = history_plan.calendar_key.clone();
    let period_windows = if let Some(zone) = time_zone_override {
        compute_period_windows_in_zone(collected_ms, zone)?
    } else {
        compute_period_windows(collected_ms)?
    };
    let windows = full_tick_windows(
        &today_key,
        &config.all_time_since,
        NATIVE_RANGES_ENABLED,
        DAILY_SESSION_SYNC_ENABLED,
    );
    let time_zone = prop(&period_windows, "timeZone")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(system_time_zone);
    let timeout_ms = config.command_timeout_ms.max(1.0) as u64;
    let cursor_lane = cursor_snapshot.is_some()
        && crate::watchdelta::normalize_clients(&clients)?
            .iter()
            .any(|client| client == "cursor");
    let scan_clients = if cursor_lane {
        without_cursor(&clients)?
    } else {
        clients.clone()
    };
    let active_cursor_snapshot = if cursor_lane { cursor_snapshot } else { None };
    let scan_job = ScanJob {
        command,
        clients: &clients,
        scan_clients: &scan_clients,
        cursor_snapshot: active_cursor_snapshot,
        time_zone: &time_zone,
        timeout_ms,
        workspaces: config.projects_enabled,
        data_dir,
    };
    let watch_anchor = if requested_full_scan {
        None
    } else {
        state
            .usage_anchor
            .clone()
            .filter(|anchor| anchor.date_key == today_key && anchor.calendar_key == calendar_key)
    };
    let full_scan = requested_full_scan || watch_anchor.is_none();
    let periods = if full_scan {
        scan_full_periods(
            &scan_job,
            &windows,
            &config.all_time_since,
            config.all_time_timeout_ms.max(1.0) as u64,
        )
        .await?
    } else {
        let CollectionMode::Watch { target_clients, .. } = mode else {
            unreachable!()
        };
        let requested_targets = normalized_target_clients(&clients, target_clients)?;
        let anchor = watch_anchor.as_ref().expect("checked above");
        let target_clients = if crate::watchdelta::can_target_today_partitions(
            &anchor.today_partitions,
            &requested_targets,
        ) {
            requested_targets
        } else {
            Vec::new()
        };
        scan_watch_periods(&scan_job, &target_clients, anchor).await?
    };
    let NativePeriods {
        mut today,
        mut month,
        mut all_time,
        mut today_partitions,
        scan_title_fallbacks,
        native_days,
        native_days_complete,
        scan_title_clears,
        used_targeted_clients,
    } = periods;
    let title_fallback_anchor = watch_anchor.as_ref().or(state.usage_anchor.as_ref());
    let mut title_state = crate::sessiontitles::SessionTitleState::from_anchor(
        title_fallback_anchor.map(|anchor| &anchor.t3_titles),
        title_fallback_anchor.map(|anchor| &anchor.catalog_title_sources),
    );
    let initial_catalog_projects = title_fallback_anchor
        .map(|anchor| normalized_catalog_projects(Some(&anchor.catalog_projects)))
        .unwrap_or_else(empty_catalog_projects);
    title_state.seed_catalog_projects(&initial_catalog_projects);
    if let Some(anchor) = title_fallback_anchor {
        title_state.seed_catalog_project_fallbacks(&[
            ("today", &anchor.today),
            ("month", &anchor.month),
            ("allTime", &anchor.all_time),
        ]);
    }
    if !used_targeted_clients.is_empty() {
        let target_set = used_targeted_clients
            .iter()
            .cloned()
            .collect::<HashSet<_>>();
        let mut owned_keys = Vec::new();
        if let Some(sessions) = today.get("sessions").and_then(Value::as_object) {
            for (key, session) in sessions {
                let client = session.get("client").and_then(Value::as_str).unwrap_or("");
                let project = session.get("projectId").and_then(Value::as_str);
                let anchored = initial_catalog_projects
                    .get("today")
                    .and_then(Value::as_object)
                    .and_then(|entries| entries.get(key))
                    .and_then(Value::as_str);
                if !client.is_empty()
                    && !target_set.contains(client)
                    && project
                        .is_some_and(|project| !project.is_empty() && Some(project) == anchored)
                {
                    owned_keys.push((String::from("today"), key.clone()));
                }
            }
        }
        title_state.seed_catalog_project_owned_keys(owned_keys);
    }
    if !full_scan && let Some(anchor) = watch_anchor.as_ref() {
        let mut turn_seed_periods = anchor
            .today_partitions
            .as_object()
            .map(|partitions| partitions.values().collect::<Vec<_>>())
            .unwrap_or_default();
        turn_seed_periods.extend([&anchor.today, &anchor.month, &anchor.all_time]);
        state
            .session_title_cache
            .seed_claude_turn_fallbacks(&turn_seed_periods);
        state
            .session_title_cache
            .seed_codex_transcript_fallbacks(&turn_seed_periods);
    }
    title_state.seed_scan_title_fallbacks(scan_title_fallbacks);
    let mut title_periods = serde_json::Map::new();
    title_periods.insert(String::from("today"), today.clone());
    if full_scan {
        title_periods.insert(String::from("month"), month.clone());
        title_periods.insert(String::from("allTime"), all_time.clone());
    }
    crate::sessiontitles::apply_session_title_metadata_with_cache_projects_and_now(
        &mut title_periods,
        Path::new(&home),
        env,
        &mut title_state,
        full_scan,
        &mut state.session_title_cache,
        crate::sessiontitles::CatalogProjectContext {
            resolve_projects: config.projects_enabled,
            data_dir,
            windows_file_urls: crate::pricing::host_platform() == "win32",
        },
        collected_ms,
    );
    // WSL contribution. JS decorates the host periods during the scan phase
    // before merging (collector.js:1615 vs 1692), so the windows-only clones the
    // anchor keeps are captured here, after title/catalog decoration.
    // WSL contribution (collector.js:1689-1782): full scans re-collect per
    // running distro home; watch ticks reuse the snapshot frozen in the anchor.
    // The merge is unconditional — an empty bundle is the identity — so
    // non-win32 hosts flow through unchanged. The anchor keeps the windows-only
    // periods while the merged periods feed every downstream consumer.
    let wsl_anchor = if full_scan || !config.wsl_scan_enabled || clients.is_empty() {
        None
    } else {
        watch_anchor
            .as_ref()
            .or(state.usage_anchor.as_ref())
            .and_then(|anchor| anchor.wsl_bundle.clone())
    };
    let (wsl_bundle, wsl_detected) = if let Some(frozen) = wsl_anchor.clone() {
        (frozen, Vec::new())
    } else if full_scan && config.wsl_scan_enabled {
        let deps = crate::wslusage::WslDeps::production();
        let scan_options = crate::wslusage::WslCollectOptions {
            clients: scan_clients.as_str(),
            tracked_clients: clients.as_str(),
            all_time_since: config.all_time_since.as_str(),
            command_timeout_ms: config.command_timeout_ms.max(1.0) as u64,
            all_time_timeout_ms: config.all_time_timeout_ms.max(1.0) as u64,
        };
        let command = scan_job.command;
        let time_zone = scan_job.time_zone;
        let workspaces = scan_job.workspaces;
        let run = move |args: Vec<String>,
                        scan_clients: &str,
                        timeout_ms: u64|
              -> crate::wslusage::BoxedScan<'_> {
            let scan_clients = scan_clients.to_string();
            Box::pin(async move {
                crate::scan::run_scan_cancellable(
                    command,
                    &scan_clients,
                    &args,
                    &[],
                    time_zone,
                    timeout_ms,
                    workspaces,
                    None,
                )
                .await
            })
        };
        let outcome = crate::wslusage::collect_wsl_usage(
            &deps,
            &scan_options,
            &run,
            |periods, home| {
                // collector.js:1706/1722: each distro's rows get the same
                // title/project/turn metadata as host rows, read from that
                // distro's own home.
                crate::sessiontitles::decorate_scoped_home_periods(
                    periods,
                    Path::new(home),
                    config.projects_enabled,
                    data_dir,
                    collected_ms,
                );
            },
            None,
        )
        .await;
        (Value::Object(outcome.bundle), outcome.detected)
    } else {
        (crate::wslusage::empty_wsl_bundle_value(), Vec::new())
    };
    // collector.js:1608-1630: decoration write-back precedes the final
    // normalize — the rebuild pass re-keys sessions in merge order. Today is
    // always normalized (freshly decorated even on watch ticks); broader
    // periods only on full scans, where delta merges already normalize what
    // Today touched.
    if let Some(value) = title_periods.remove("today") {
        today = value;
    }
    if let Some(value) = title_periods.remove("month") {
        month = value;
    }
    if let Some(value) = title_periods.remove("allTime") {
        all_time = value;
    }
    today = usage_rs::port::normalize_period(Some(vec![today]))?;
    if full_scan && !clients.is_empty() {
        month = usage_rs::port::normalize_period(Some(vec![month]))?;
        all_time = usage_rs::port::normalize_period(Some(vec![all_time]))?;
    }
    // collector.js:1692: the anchor keeps the windows-only periods captured
    // after decoration/normalize and before the WSL merge, so exact native
    // watch deltas stay native even on win32.
    let windows_only = (today.clone(), month.clone(), all_time.clone());
    for (target, name) in [
        (&mut today, "today"),
        (&mut month, "month"),
        (&mut all_time, "allTime"),
    ] {
        if let Some(contribution) = wsl_bundle.get(name) {
            *target = usage_rs::port::merge_normalized_periods(Some(vec![
                target.clone(),
                contribution.clone(),
            ]))?;
        }
    }
    // wslStatus (collector.js:1763-1782): null off win32 or without clients;
    // frozen on watch ticks; otherwise probed fresh.
    let wsl_status: Option<Value> = if platform != "win32" || clients.is_empty() {
        None
    } else if !config.wsl_scan_enabled {
        Some(serde_json::json!({"state": "disabled", "detected": [], "withData": []}))
    } else if !full_scan {
        watch_anchor
            .as_ref()
            .or(state.usage_anchor.as_ref())
            .and_then(|anchor| anchor.wsl_status.clone())
            .or(Some(
                serde_json::json!({"state": "disabled", "detected": [], "withData": []}),
            ))
    } else {
        let deps = crate::wslusage::WslDeps::production();
        let probe = crate::wslusage::probe_wsl_state(&deps);
        Some(if probe != "ok" {
            serde_json::json!({"state": probe, "detected": [], "withData": []})
        } else {
            let with_data: Vec<Value> = wsl_bundle
                .get("allTime")
                .and_then(|period| period.get("clients"))
                .and_then(Value::as_object)
                .map(|clients| clients.keys().cloned().map(Value::String).collect())
                .unwrap_or_default();
            let state = if with_data.is_empty() {
                "no-data"
            } else {
                "active"
            };
            serde_json::json!({
                "state": state,
                "detected": wsl_detected.iter().cloned().map(Value::String).collect::<Vec<_>>(),
                "withData": with_data,
            })
        })
    };
    // collector.js:3009 stores the exact bundle the tick merged with — an
    // empty one clears any previously frozen contribution.
    let wsl_commit_bundle: Option<Value> = Some(wsl_bundle.clone());

    const SESSION_IDENTITY_VERSION: u64 = 3;
    let upgrade_identities = !full_scan
        && watch_anchor
            .as_ref()
            .is_some_and(|anchor| anchor.session_identity_version != SESSION_IDENTITY_VERSION);
    let mut identity_periods = serde_json::Map::new();
    identity_periods.insert(String::from("today"), today.clone());
    if full_scan || upgrade_identities {
        identity_periods.insert(String::from("month"), month.clone());
        identity_periods.insert(String::from("allTime"), all_time.clone());
    }
    crate::t3parents::apply_codex_session_identities(&mut identity_periods, Path::new(&home), env);
    if let Some(value) = identity_periods.remove("today") {
        today = value;
    }
    if let Some(value) = identity_periods.remove("month") {
        month = value;
    }
    if let Some(value) = identity_periods.remove("allTime") {
        all_time = value;
    }
    let mut propagation_metadata = title_state.propagation_metadata();
    propagation_metadata.scan_title_clears = scan_title_clears;
    if !full_scan {
        let mut derived_periods = serde_json::Map::new();
        derived_periods.insert(String::from("month"), month);
        derived_periods.insert(String::from("allTime"), all_time);
        crate::sessionpropagation::propagate_today_projects(
            &today,
            &mut derived_periods,
            &mut propagation_metadata,
        );
        month = derived_periods.remove("month").unwrap_or(Value::Null);
        all_time = derived_periods.remove("allTime").unwrap_or(Value::Null);
    }
    let mut t3_parent_state = crate::t3parents::T3ParentState::default();
    for (key, metadata) in &title_state.metadata_cache {
        if metadata.get("t3ThreadRevoked") == Some(&Value::Bool(true)) {
            t3_parent_state.revoked_t3_thread_keys.insert(key.clone());
        }
    }
    let session_identity_complete = {
        let mut relation_periods = serde_json::Map::new();
        relation_periods.insert(String::from("today"), today.clone());
        relation_periods.insert(String::from("month"), month.clone());
        relation_periods.insert(String::from("allTime"), all_time.clone());
        let targets = if full_scan {
            None
        } else {
            let mut targets = std::collections::HashSet::new();
            if upgrade_identities {
                for period in ["month", "allTime"] {
                    if let Some(sessions) = relation_periods
                        .get(period)
                        .and_then(|period| period.get("sessions"))
                        .and_then(Value::as_object)
                    {
                        for key in sessions.keys() {
                            targets.insert((period.to_string(), key.clone()));
                        }
                    }
                }
            }
            if let Some(today_sessions) = relation_periods
                .get("today")
                .and_then(|period| period.get("sessions"))
                .and_then(Value::as_object)
            {
                for key in today_sessions.keys() {
                    for period in ["today", "month", "allTime"] {
                        if relation_periods
                            .get(period)
                            .and_then(|period| period.get("sessions"))
                            .and_then(Value::as_object)
                            .is_some_and(|sessions| sessions.contains_key(key))
                        {
                            targets.insert((period.to_string(), key.clone()));
                        }
                    }
                }
            }
            Some(targets)
        };
        let complete = crate::t3parents::apply_t3_session_parents(
            &mut relation_periods,
            Path::new(&home),
            env,
            &mut t3_parent_state,
            targets.as_ref(),
        );
        if let Some(value) = relation_periods.remove("today") {
            today = value;
        }
        if let Some(value) = relation_periods.remove("month") {
            month = value;
        }
        if let Some(value) = relation_periods.remove("allTime") {
            all_time = value;
        }
        complete
    };
    let session_identity_version = if session_identity_complete {
        SESSION_IDENTITY_VERSION
    } else {
        watch_anchor
            .as_ref()
            .map(|anchor| anchor.session_identity_version)
            .unwrap_or(1)
    };
    // A verified conflict can revoke a retained edge even when another store is
    // temporarily unreadable. Propagate only that verified revocation; native
    // parent lineage in the fresh row remains authoritative.
    if let Some(today_sessions) = today.get("sessions").and_then(Value::as_object).cloned() {
        for (key, current_today) in today_sessions {
            let revoked = t3_parent_state.revoked_t3_thread_keys.contains(&key);
            if revoked {
                for period_name in ["today", "month", "allTime"] {
                    let period = match period_name {
                        "today" => &mut today,
                        "month" => &mut month,
                        _ => &mut all_time,
                    };
                    if let Some(row) = period
                        .get_mut("sessions")
                        .and_then(Value::as_object_mut)
                        .and_then(|sessions| sessions.get_mut(&key))
                        .and_then(Value::as_object_mut)
                        .filter(|row| {
                            row.contains_key("t3ThreadId") || row.contains_key("t3ParentLink")
                        })
                    {
                        crate::t3identity::revoke_t3_session_links(row);
                    }
                }
                if let Some(partitions) = today_partitions.as_object_mut() {
                    for partition in partitions.values_mut() {
                        if let Some(row) = partition
                            .get_mut("sessions")
                            .and_then(Value::as_object_mut)
                            .and_then(|sessions| sessions.get_mut(&key))
                            .and_then(Value::as_object_mut)
                            .filter(|row| {
                                row.contains_key("t3ThreadId") || row.contains_key("t3ParentLink")
                            })
                        {
                            crate::t3identity::revoke_t3_session_links(row);
                        }
                    }
                }
            }
            let current_object = current_today.as_object().cloned().unwrap_or_default();
            let native_parent = current_object
                .get("parentSessionId")
                .and_then(Value::as_str)
                .filter(|_| !current_object.contains_key("t3ParentLink"))
                .map(str::to_string);
            if let Some(native_parent) = native_parent {
                for (saved, current) in [
                    (
                        watch_anchor.as_ref().map(|anchor| anchor.month.clone()),
                        &mut month,
                    ),
                    (
                        watch_anchor.as_ref().map(|anchor| anchor.all_time.clone()),
                        &mut all_time,
                    ),
                ] {
                    let Some(saved) = saved else { continue };
                    let saved_had_t3 = saved
                        .get("sessions")
                        .and_then(Value::as_object)
                        .and_then(|sessions| sessions.get(&key))
                        .is_some_and(|row| row.get("t3ParentLink") == Some(&Value::Bool(true)));
                    if !saved_had_t3 {
                        continue;
                    }
                    if let Some(row) = current
                        .get_mut("sessions")
                        .and_then(Value::as_object_mut)
                        .and_then(|sessions| sessions.get_mut(&key))
                        .and_then(Value::as_object_mut)
                        .filter(|row| !row.contains_key("parentSessionId"))
                    {
                        row.insert(
                            String::from("parentSessionId"),
                            Value::String(native_parent.clone()),
                        );
                        if let Some(parent_client) = current_object.get("parentClient") {
                            row.insert(String::from("parentClient"), parent_client.clone());
                        }
                    }
                }
            }
            if !revoked
                && let Some(client) = current_object.get("client").and_then(Value::as_str)
                && let Some(partition_row) = today_partitions
                    .get_mut(client)
                    .and_then(|partition| partition.get_mut("sessions"))
                    .and_then(Value::as_object_mut)
                    .and_then(|sessions| sessions.get_mut(&key))
            {
                crate::t3parents::refresh_t3_session_links(
                    partition_row,
                    Some(&current_today),
                    false,
                );
            }
            let changed = watch_anchor.as_ref().is_some_and(|anchor| {
                let saved_today = anchor
                    .today
                    .get("sessions")
                    .and_then(Value::as_object)
                    .and_then(|sessions| sessions.get(&key));
                let today_changed = saved_today.is_some_and(|saved| {
                    crate::t3parents::t3_session_links_changed(saved, &current_today)
                        && (saved.get("t3ThreadId") != current_today.get("t3ThreadId")
                            || current_today.get("parentSessionId").is_some()
                            || t3_parent_state.complete_t3_parent_rows.contains(&key))
                });
                let broader_changed = [(&anchor.month, &month), (&anchor.all_time, &all_time)]
                    .iter()
                    .any(|(saved_period, current_period)| {
                        let saved = saved_period
                            .get("sessions")
                            .and_then(Value::as_object)
                            .and_then(|sessions| sessions.get(&key));
                        let current = current_period
                            .get("sessions")
                            .and_then(Value::as_object)
                            .and_then(|sessions| sessions.get(&key));
                        saved.is_some()
                            && current.is_some()
                            && crate::t3parents::t3_session_links_changed(
                                saved.expect("checked"),
                                current.expect("checked"),
                            )
                    });
                today_changed || broader_changed
            });
            if changed
                && current_object
                    .get("client")
                    .and_then(Value::as_str)
                    .is_some_and(crate::t3identity::supports_t3_session_client)
            {
                t3_parent_state.changed_t3_thread_keys.insert(key.clone());
            }
        }
    }
    if let Some(partitions) = today_partitions.as_object().cloned() {
        let mut partition_periods = serde_json::Map::new();
        for (client, period) in partitions {
            partition_periods.insert(client, period);
        }
        let mut partition_metadata = propagation_metadata.clone();
        partition_metadata.projects_from_today = true;
        partition_metadata.scan_title_clears.clear();
        crate::sessionpropagation::propagate_today_projects(
            &today,
            &mut partition_periods,
            &mut partition_metadata,
        );
        today_partitions = Value::Object(partition_periods);
    }
    let mut native_past_ranges = if full_scan {
        if native_days_complete && !native_days.is_empty() {
            Some(
                crate::nativerange::native_past_ranges_from_days_with_identity(
                    &Value::Object(native_days.clone()),
                    &today_key,
                    1,
                    &all_time,
                    &mut propagation_metadata,
                )?,
            )
        } else {
            None
        }
    } else {
        state
            .usage_anchor
            .as_ref()
            .and_then(|anchor| anchor.native_past_ranges.as_ref())
            .and_then(|ranges| crate::scan::matching_native_past_ranges(ranges, &today_key, 1))
    };
    let upgrade_range_links = !full_scan
        && session_identity_complete
        && watch_anchor
            .as_ref()
            .is_some_and(|anchor| anchor.session_identity_version != SESSION_IDENTITY_VERSION);
    let refresh_range_links = !t3_parent_state.changed_t3_thread_keys.is_empty()
        || !t3_parent_state.revoked_t3_thread_keys.is_empty();
    if !full_scan
        && (upgrade_range_links || refresh_range_links)
        && let Some(ranges) = native_past_ranges.clone()
        && let Some(range_periods) = ranges.get("periods").and_then(Value::as_object)
    {
        let mut updated_ranges = ranges.clone();
        let mut updated_periods = serde_json::Map::new();
        for (range_name, period) in range_periods {
            let mut period_value = period.clone();
            if upgrade_range_links {
                crate::t3parents::copy_session_links(&all_time, &mut period_value, true);
            }
            let session_keys = period_value
                .get("sessions")
                .and_then(Value::as_object)
                .map(|sessions| sessions.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            for key in session_keys {
                if t3_parent_state.revoked_t3_thread_keys.contains(&key) {
                    let resolved = all_time
                        .get("sessions")
                        .and_then(Value::as_object)
                        .and_then(|sessions| sessions.get(&key))
                        .cloned();
                    if let Some(row) = period_value
                        .get_mut("sessions")
                        .and_then(Value::as_object_mut)
                        .and_then(|sessions| sessions.get_mut(&key))
                    {
                        crate::t3parents::refresh_t3_session_links(row, resolved.as_ref(), true);
                    }
                } else if t3_parent_state.changed_t3_thread_keys.contains(&key) {
                    let Some(resolved) = all_time
                        .get("sessions")
                        .and_then(Value::as_object)
                        .and_then(|sessions| sessions.get(&key))
                        .cloned()
                    else {
                        continue;
                    };
                    let Some(existing) = period_value
                        .get("sessions")
                        .and_then(Value::as_object)
                        .and_then(|sessions| sessions.get(&key))
                        .cloned()
                    else {
                        continue;
                    };
                    let ranged = crate::t3parents::range_t3_parent(
                        &resolved,
                        &existing,
                        &period_value,
                        &all_time,
                    );
                    if let Some(row) = period_value
                        .get_mut("sessions")
                        .and_then(Value::as_object_mut)
                        .and_then(|sessions| sessions.get_mut(&key))
                    {
                        crate::t3parents::refresh_t3_session_links(row, Some(&ranged), false);
                    }
                }
            }
            updated_periods.insert(range_name.clone(), period_value);
        }
        if let Some(object) = updated_ranges.as_object_mut() {
            object.insert(String::from("periods"), Value::Object(updated_periods));
        }
        native_past_ranges = Some(updated_ranges);
    }
    if full_scan {
        let cursor_snapshot_key =
            active_cursor_snapshot.and_then(crate::cursorsnapshot::snapshot_usage_key);
        let (t3_titles, catalog_title_sources) = title_state.ledger_values();
        committed_anchor = Some(UsageAnchor {
            date_key: today_key.clone(),
            calendar_key,
            today: share_host_row_updates(&windows_only.0, &today, &wsl_bundle["today"]),
            month: share_host_row_updates(&windows_only.1, &month, &wsl_bundle["month"]),
            all_time: share_host_row_updates(&windows_only.2, &all_time, &wsl_bundle["allTime"]),
            t3_titles,
            catalog_title_sources,
            catalog_projects: propagation_metadata.catalog_projects.clone(),
            session_identity_version,
            today_partitions,
            cursor_snapshot_key,
            native_past_ranges: native_past_ranges.clone(),
            daily_session_past_days: if DAILY_SESSION_SYNC_ENABLED
                && native_days_complete
                && !native_days.is_empty()
            {
                Some(native_days.clone())
            } else {
                None
            },
            pricing_revision: tick_pricing_revision.clone(),
            source_revision: tick_source_revision.clone(),
            captured_at_ms: collected_ms,
            wsl_bundle: wsl_commit_bundle.clone(),
            wsl_status: wsl_status.clone(),
        });
    } else {
        committed_anchor_partitions = Some(today_partitions);
    }
    // Codex Dots local usage is a durable ledger contribution without a rollout
    // file: merge it after the anchor capture so the exact native watch delta
    // boundary stays clean, but before every consumer of the merged periods
    // (history, native ranges, client status/health) — collector.js:1789.
    // agent.js never sets codexLocalUsageEnabled/codexDotsVisible, so both
    // default to enabled whenever codex is tracked.
    let mut codex_local_session_keys: Vec<Value> = Vec::new();
    let mut codex_dots_usage = false;
    let mut codex_local_graph = Value::Null;
    let mut codex_local_view_read = false;
    if clients
        .split(',')
        .map(str::trim)
        .any(|client| client == "codex")
    {
        codex_local_view_read = true;
        let view = crate::codexlocalusage::read_local_usage_view(
            data_dir,
            command,
            collected_ms,
            &config.all_time_since,
            Some(&all_time),
            &tick_pricing_revision,
            // refreshModelPricing: `options.commandTimeoutMs || 1500` — the
            // collector forwards pricingTimeoutMs, which nothing in the
            // headless agent sets, so the effective deadline is 1500ms.
            1_500,
            config.projects_enabled,
            &|cwd: &str| Value::Object(crate::sessionmeta::project_identity(cwd, data_dir)),
        )
        .await;
        if let Some(keys) = view.get("sessionKeys").and_then(Value::as_array) {
            codex_local_session_keys = keys.clone();
        }
        if !codex_local_session_keys.is_empty() {
            today = usage_rs::port::merge_normalized_periods(Some(vec![
                today.clone(),
                view.get("today").cloned().unwrap_or(Value::Null),
            ]))?;
            month = usage_rs::port::merge_normalized_periods(Some(vec![
                month.clone(),
                view.get("month").cloned().unwrap_or(Value::Null),
            ]))?;
            all_time = usage_rs::port::merge_normalized_periods(Some(vec![
                all_time.clone(),
                view.get("allTime").cloned().unwrap_or(Value::Null),
            ]))?;
        }
        codex_dots_usage = !codex_local_session_keys.is_empty()
            && crate::watchdelta::period_has_usage(
                &view.get("allTime").cloned().unwrap_or(Value::Null),
            );
        codex_local_graph = view.get("graph").cloned().unwrap_or(Value::Null);
    }
    let history = if config.history_enabled && include_history {
        if active_cursor_snapshot
            .is_some_and(|snapshot| snapshot.revision == 0 || snapshot.graph_failed)
        {
            None
        } else {
            let graph_clients = if active_cursor_snapshot.is_some() {
                scan_clients.as_str()
            } else {
                clients.as_str()
            };
            let native_graph = if graph_clients.is_empty() {
                None
            } else {
                match run_graph_scan(command, graph_clients, &time_zone, 60_000).await {
                    Ok(graph) => Some(graph),
                    Err(error) => {
                        eprintln!("tokscale graph failed: {error}");
                        None
                    }
                }
            };
            let native_failed = !graph_clients.is_empty() && native_graph.is_none();
            let mut graphs = native_graph.into_iter().collect::<Vec<_>>();
            // The cursor graph joins only a successful native scan: a failed
            // scan must not dress a Cursor-only partial up as device history.
            if !native_failed
                && let Some(snapshot) = active_cursor_snapshot
                && !snapshot.graph.is_null()
            {
                graphs.push(snapshot.graph.clone());
            }
            let archive_enabled = config.session_usage_archive_enabled;
            if archive_enabled {
                let capture = crate::dailyhistoryarchive::CaptureOptions {
                    today_key: Some(today_key.clone()),
                    time_zone: Some(time_zone.clone()),
                    pricing_revision: Some(tick_pricing_revision.clone()),
                    reprice: false,
                    live_days: Some(state.daily_history_live_days.clone()),
                };
                let retain_options = crate::dailyhistoryarchive::RetainOptions {
                    path: crate::dailyhistoryarchive::ArchivePath::derived(data_dir),
                    capture,
                    write_enabled: crate::dailyhistoryarchive::WriteEnabled::Bool(!config.dry_run),
                    read_json: None,
                    write_json_atomic: None,
                };
                match crate::dailyhistoryarchive::retain_daily_history(
                    &Value::Array(graphs.clone()),
                    &retain_options,
                ) {
                    Ok((archive_graph, _archive)) => {
                        // The graph capture does not update the in-memory live
                        // overlay; only the post-transform live capture does.
                        match normalize_graph_history_with_complete(
                            history_rs::port::parse_graph_result(archive_graph)?,
                            &today_key,
                            !native_failed,
                        ) {
                            Ok(normalized) => {
                                state.last_history_scan_succeeded = !native_failed;
                                if history_has_days(&normalized) {
                                    Some(normalized)
                                } else {
                                    None
                                }
                            }
                            Err(error) => return Err(error),
                        }
                    }
                    Err(error) => {
                        eprintln!("daily history archive failed: {error}");
                        state.last_history_scan_succeeded = false;
                        // liveHistory exists only when the native scan itself
                        // succeeded; a failed scan has no rows to fall back to.
                        if native_failed || graphs.is_empty() {
                            None
                        } else {
                            let normalized =
                                normalize_merged_graphs_with_complete(&graphs, &today_key, false)?;
                            if history_has_days(&normalized) {
                                Some(normalized)
                            } else {
                                None
                            }
                        }
                    }
                }
            } else if native_failed || graphs.is_empty() {
                None
            } else {
                let normalized = normalize_merged_graphs(&graphs, &today_key)?;
                state.last_history_scan_succeeded = true;
                if history_has_days(&normalized) {
                    Some(normalized)
                } else {
                    None
                }
            }
        }
    } else {
        None
    };
    // The request ledger is this source's archive: its graph joins the
    // normalized history after archive retention, never inside it, so a native
    // rollout taking precedence cannot resurrect the contribution
    // (collector.js withLocalHistory).
    let history = if config.history_enabled && include_history && !codex_local_graph.is_null() {
        let local = history_rs::port::normalize_history(
            history_rs::port::parse_graph_result(codex_local_graph.clone())?,
            serde_json::json!({"capDays": 370, "todayKey": today_key}),
        )?;
        let mut inputs = Vec::new();
        if let Some(base) = history {
            inputs.push(base);
        }
        inputs.push(local);
        let merged = history_rs::port::merge_histories(
            Value::Array(inputs),
            serde_json::json!({"capDays": 370, "todayKey": today_key}),
        )?;
        if history_has_days(&merged) {
            Some(merged)
        } else {
            None
        }
    } else {
        history
    };
    let mut source_checks = crate::sources::client_source_checks(&clients, env, &home, platform)?;
    // A marker inside a running WSL distro counts as an existing source even
    // though the client has no host directory (clientSourceObservations.js:72).
    if let Some(detected) = wsl_status
        .as_ref()
        .and_then(|status| status.get("detected"))
        .and_then(Value::as_array)
    {
        for client in detected.iter().filter_map(Value::as_str) {
            if let Some(entries) = source_checks.get_mut(client).and_then(Value::as_array_mut) {
                let entry = entries
                    .iter_mut()
                    .find(|entry| entry.get("id").and_then(Value::as_str) == Some("wsl-home"));
                match entry {
                    Some(existing) => existing["exists"] = Value::Bool(true),
                    None => entries.push(serde_json::json!({"id": "wsl-home", "exists": true})),
                }
            }
        }
    }
    let client_status = collectorstatus_rs::port::derive_client_status(
        serde_json::json!(clients),
        all_time.clone(),
        serde_json::json!({"sourceChecks": source_checks.clone()}),
    )?;
    if crate::sources::scan_source_fingerprint(&clients, env, &home, platform)?
        != tick_source_revision
    {
        return Err(String::from(SOURCES_CHANGED_DURING_SCAN));
    }
    if pricing_revision(env)? != tick_pricing_revision {
        return Err(String::from(PRICING_CHANGED_DURING_SCAN));
    }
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
    let native_range_snapshot = if let Some(past_ranges) = &native_past_ranges {
        crate::nativerange::compose_native_ranges(
            past_ranges,
            &today,
            &config.all_time_since,
            wsl_bundle.get("allTime").unwrap_or(&Value::Null),
            codex_dots_usage,
            &mut propagation_metadata,
        )?
    } else {
        None
    };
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
    // Key insertion order mirrors the JS collector summary literal exactly:
    // clientStatus, wslStatus, periodWindows, historyAvailable, then the
    // periods; history and clientHealth join only after the native-range
    // keys, because the JS collector assigns them after the object literal.
    summary.insert("clientStatus".into(), client_status);
    summary.insert(
        "wslStatus".into(),
        wsl_status.clone().unwrap_or(Value::Null),
    );
    summary.insert("periodWindows".into(), period_windows);
    summary.insert(
        "historyAvailable".into(),
        Value::Bool(config.history_enabled),
    );
    summary.insert("sessionUsageArchiveFullScan".into(), Value::Bool(full_scan));
    summary.insert("today".into(), today.clone());
    summary.insert("month".into(), month.clone());
    summary.insert("allTime".into(), all_time.clone());
    if let Some(snapshot) = native_range_snapshot
        .as_ref()
        .and_then(|value| value.as_object().cloned())
    {
        for (key, value) in snapshot {
            summary.insert(key, value);
        }
    }
    if native_range_snapshot.is_some() && full_scan && native_days_complete {
        let days = native_days
            .iter()
            .map(|(key, period)| {
                let mut day = object();
                day.insert(
                    String::from("sessions"),
                    period.get("sessions").cloned().unwrap_or(Value::Null),
                );
                (key.clone(), Value::Object(day))
            })
            .collect::<Map<_, _>>();
        summary.insert(String::from("nativeRangeDays"), Value::Object(days));
    }
    if DAILY_SESSION_SYNC_ENABLED && native_range_snapshot.is_some() {
        let past = if full_scan && native_days_complete && !native_days.is_empty() {
            Some(native_days.clone())
        } else {
            watch_anchor
                .as_ref()
                .and_then(|anchor| anchor.daily_session_past_days.clone())
        };
        if let Some(past) = past
            && let Some(daily_periods) = daily_session_periods_from_past_days(
                &past,
                &today_key,
                &config.all_time_since,
                &all_time,
                &today,
                &mut propagation_metadata,
            )?
        {
            summary.insert(String::from("dailySessionPeriods"), daily_periods);
        }
    }
    // The request ledger is this source's archive. A second per-session archive
    // would resurrect its contribution after a native rollout takes precedence.
    if codex_local_view_read {
        summary.insert(
            String::from("codexLocalSessionKeys"),
            Value::Array(codex_local_session_keys.clone()),
        );
    }
    let claude_tracked = clients.split(',').any(|client| client.trim() == "claude");
    let codex_tracked = clients.split(',').any(|client| client.trim() == "codex");
    if claude_tracked || codex_tracked {
        // JS `refreshSessionActivity` (collector.js:2000): the providers chain
        // in registry order — claude first, then codex reads and projects on
        // the claude-projected summary. `materializeActivity` and the scan-stamp
        // restoration run once, after both.
        let before_activity = Value::Object(summary.clone());
        let activity_now = crate::sessionactivity::current_time_ms();
        let batch = std::cell::RefCell::new(crate::processstarts::ProcessStartBatch::default());
        let mut working = before_activity.clone();
        if claude_tracked {
            let claude_options = crate::claudeactivity::ClaudeActivityOptions {
                platform: crate::processstarts::host_platform(),
                scoped_home: false,
                linux_proc_root: "/proc",
                linux_machine_id_file: "/etc/machine-id",
                batch: &batch,
                injected_starts: None,
            };
            let index = crate::sessionactivity::index_summary(&working);
            let activity = crate::claudeactivity::read_claude_summary_activity(
                &working,
                &index,
                Path::new(&home),
                env,
                activity_now,
                &claude_options,
                state.session_title_cache.claude_mut(),
            );
            if let Some(projected) = crate::claudeactivity::project_claude_session_activity(
                &working,
                &activity,
                activity_now,
            ) {
                working = projected;
            }
        }
        if codex_tracked {
            let activity = crate::sessionactivity::read_codex_session_activity(
                &working,
                Path::new(&home),
                env,
                &mut state.session_title_cache,
                activity_now,
                &crate::sessionactivity::ActivityOptions {
                    batch: Some(&batch),
                    ..Default::default()
                },
            );
            if let Some(projected) = crate::sessionactivity::project_codex_session_activity(
                &working,
                &activity,
                activity_now,
            ) {
                working = projected;
            }
        }
        // JS refreshSessionActivity tail: pre-token native rows also need T3
        // delegation links. They are created after the scans, so the scan-time
        // parent enrichment never saw them; this pass decorates the clones with
        // the accounting periods as read-only evidence and commits only when a
        // parent field actually changed.
        if let Some(native) = working.get("nativeSessions").and_then(Value::as_object) {
            let mut relation_periods = serde_json::Map::new();
            let mut evidence_periods = serde_json::Map::new();
            let mut originals: HashMap<(String, String), Value> = HashMap::new();
            for (name, rows) in native {
                if let Some(sessions) = rows.as_object() {
                    for (key, row) in sessions {
                        originals.insert((name.clone(), key.clone()), row.clone());
                    }
                }
                let mut period = serde_json::Map::new();
                period.insert(
                    String::from("sessions"),
                    Value::Object(rows.as_object().cloned().unwrap_or_default()),
                );
                relation_periods.insert(name.clone(), Value::Object(period));
                if let Some(accounting) = working.get(name) {
                    evidence_periods.insert(name.clone(), accounting.clone());
                }
            }
            let mut state = crate::t3parents::T3ParentState::default();
            crate::t3parents::apply_t3_session_parents_with_evidence(
                &mut relation_periods,
                Some(&evidence_periods),
                Path::new(&home),
                env,
                &mut state,
                None,
            );
            let parent_fields = [
                "parentSessionId",
                "parentClient",
                "t3ParentLink",
                "t3ThreadId",
            ];
            let changed = relation_periods.iter().any(|(name, period)| {
                period
                    .get("sessions")
                    .and_then(Value::as_object)
                    .is_some_and(|sessions| {
                        sessions.iter().any(|(key, row)| {
                            originals
                                .get(&(name.clone(), key.clone()))
                                .is_some_and(|original| {
                                    parent_fields
                                        .iter()
                                        .any(|field| row.get(field) != original.get(field))
                                })
                        })
                    })
            });
            if changed {
                let mut rewritten = serde_json::Map::new();
                for (name, period) in &relation_periods {
                    if let Some(sessions) = period.get("sessions").and_then(Value::as_object) {
                        rewritten.insert(name.clone(), Value::Object(sessions.clone()));
                    }
                }
                if let Some(object) = working.as_object_mut() {
                    object.insert(String::from("nativeSessions"), Value::Object(rewritten));
                }
            }
        }
        let mut refreshed = crate::sessionactivity::materialize_activity(&working);
        // Activity is observed after the scans; it must not re-date their
        // accounting snapshot (collector.js restores the original stamp).
        if let Some(updated_at) = before_activity.get("updatedAt").cloned()
            && let Some(object) = refreshed.as_object_mut()
        {
            object.insert(String::from("updatedAt"), updated_at);
        }
        summary = refreshed.as_object().cloned().unwrap_or(summary);
    }
    if summary.contains_key("nativeSessions") {
        crate::t3parents::enrich_native_sessions_with_t3_parents(
            &mut summary,
            Path::new(&home),
            env,
            &mut t3_parent_state,
        );
    }
    if config.history_enabled && config.session_usage_archive_enabled {
        state.last_daily_live_capture = Some(DailyLiveCaptureContext {
            today_key: today_key.clone(),
            time_zone: time_zone.clone(),
            write_enabled: full_scan || include_history,
            pricing_revision: tick_pricing_revision.clone(),
        });
    } else {
        state.last_daily_live_capture = None;
    }
    harvest_catalog_project_labels(
        &mut propagation_metadata.catalog_projects,
        &[("today", &today), ("month", &month), ("allTime", &all_time)],
    );
    // collector.js assigns history (1955-1983) and clientHealth (1998) after
    // the summary literal, so they land after every native-range key.
    if let Some(history) = history {
        summary.insert("history".into(), history);
    } else if !config.history_enabled {
        summary.insert("history".into(), Value::Null);
    }
    summary.insert("clientHealth".into(), client_health);
    let finalized = Value::Object(summary);
    if let Some(mut anchor) = committed_anchor {
        anchor.catalog_projects = propagation_metadata.catalog_projects.clone();
        // agent.js anchorPersistenceEnabled: !once && !dryRun — collector.js
        // persistAnchor returns early when persistence is disabled.
        if !config.once
            && !config.dry_run
            && let Err(error) = persist_usage_anchor(
                data_dir,
                &anchor,
                &clients,
                &config.all_time_since,
                config.projects_enabled,
                &tick_pricing_revision,
            )
        {
            eprintln!("collector anchor write failed: {error}");
        }
        state
            .cursor_integration
            .set_trusted_snapshot_key(anchor.cursor_snapshot_key.clone());
        state.usage_anchor = Some(anchor);
    } else if let Some(today_partitions) = committed_anchor_partitions
        && let Some(anchor) = state.usage_anchor.as_mut()
    {
        let mut identity_state_changed = false;
        let identities_upgraded = anchor.session_identity_version != session_identity_version;
        if identities_upgraded {
            for (period_name, current) in
                [("today", &today), ("month", &month), ("allTime", &all_time)]
            {
                let anchor_period = match period_name {
                    "today" => &mut anchor.today,
                    "month" => &mut anchor.month,
                    _ => &mut anchor.all_time,
                };
                crate::t3parents::copy_session_links(current, anchor_period, false);
            }
            if let Some(ranges) = &native_past_ranges {
                anchor.native_past_ranges = Some(ranges.clone());
            }
            anchor.session_identity_version = session_identity_version;
            identity_state_changed = true;
        }
        if !t3_parent_state.revoked_t3_thread_keys.is_empty()
            || !t3_parent_state.changed_t3_thread_keys.is_empty()
        {
            if let Some(days) = anchor.daily_session_past_days.as_mut() {
                for period in days.values_mut() {
                    for key in &t3_parent_state.revoked_t3_thread_keys {
                        if let Some(row) = period
                            .get_mut("sessions")
                            .and_then(Value::as_object_mut)
                            .and_then(|sessions| sessions.get_mut(key))
                            .and_then(Value::as_object_mut)
                        {
                            crate::t3identity::revoke_t3_session_links(row);
                        }
                    }
                }
            }
            for period_name in ["today", "month", "allTime"] {
                let current = match period_name {
                    "today" => &today,
                    "month" => &month,
                    _ => &all_time,
                };
                let anchor_period = match period_name {
                    "today" => &mut anchor.today,
                    "month" => &mut anchor.month,
                    _ => &mut anchor.all_time,
                };
                for key in &t3_parent_state.revoked_t3_thread_keys {
                    let resolved = current
                        .get("sessions")
                        .and_then(Value::as_object)
                        .and_then(|sessions| sessions.get(key));
                    if let Some(row) = anchor_period
                        .get_mut("sessions")
                        .and_then(Value::as_object_mut)
                        .and_then(|sessions| sessions.get_mut(key))
                    {
                        crate::t3parents::refresh_t3_session_links(row, resolved, true);
                    }
                }
                for key in &t3_parent_state.changed_t3_thread_keys {
                    let resolved = current
                        .get("sessions")
                        .and_then(Value::as_object)
                        .and_then(|sessions| sessions.get(key));
                    if let Some(row) = anchor_period
                        .get_mut("sessions")
                        .and_then(Value::as_object_mut)
                        .and_then(|sessions| sessions.get_mut(key))
                    {
                        crate::t3parents::refresh_t3_session_links(row, resolved, false);
                    }
                }
            }
            if let Some(ranges) = &native_past_ranges {
                anchor.native_past_ranges = Some(ranges.clone());
            }
            identity_state_changed = true;
        }
        let (t3_titles, catalog_title_sources) = title_state.ledger_values();
        let catalog_projects = propagation_metadata.catalog_projects.clone();
        let titles_changed = ledger_or_empty(&anchor.t3_titles) != ledger_or_empty(&t3_titles);
        let sources_changed = ledger_or_empty(&anchor.catalog_title_sources)
            != ledger_or_empty(&catalog_title_sources);
        let projects_changed = anchor.catalog_projects != catalog_projects;
        apply_title_ledger_to_anchor(
            anchor,
            &t3_titles,
            &[("today", &today), ("month", &month), ("allTime", &all_time)],
        );
        if projects_changed {
            apply_catalog_projects_to_anchor(
                anchor,
                &catalog_projects,
                &[("today", &today), ("month", &month), ("allTime", &all_time)],
            );
        }
        anchor.t3_titles = t3_titles;
        anchor.catalog_title_sources = catalog_title_sources;
        anchor.catalog_projects = catalog_projects;
        anchor.today_partitions = today_partitions;
        if (titles_changed || sources_changed || projects_changed || identity_state_changed)
            && let Err(error) = persist_usage_anchor(
                data_dir,
                anchor,
                &clients,
                &config.all_time_since,
                config.projects_enabled,
                &tick_pricing_revision,
            )
        {
            eprintln!("collector anchor write failed: {error}");
        }
    }
    Ok(CollectionRun {
        summary: finalized,
        used_full_scan: full_scan,
    })
}

/// Post-transform live capture. The visible period is intentional here: session
/// archive replay runs before this boundary, so the live row mirrors exactly
/// the usage the agent is about to deliver.
pub fn capture_transformed_daily_live(
    config: &AgentConfig,
    data_dir: &Path,
    state: &mut CollectionState,
    visible_summary: &Value,
) {
    #[cfg(test)]
    crate::testprobe::record("capture-transformed-daily-live");
    let Some(context) = state.last_daily_live_capture.clone() else {
        return;
    };
    let Some(today) = visible_summary.get("today") else {
        return;
    };
    let capture = crate::dailyhistoryarchive::CaptureOptions {
        today_key: Some(context.today_key),
        time_zone: Some(context.time_zone.clone()),
        pricing_revision: Some(context.pricing_revision),
        reprice: false,
        live_days: Some(state.daily_history_live_days.clone()),
    };
    let options = crate::dailyhistoryarchive::RetainOptions {
        path: crate::dailyhistoryarchive::ArchivePath::derived(data_dir),
        capture,
        write_enabled: crate::dailyhistoryarchive::WriteEnabled::Bool(
            !config.dry_run && context.write_enabled,
        ),
        read_json: None,
        write_json_atomic: None,
    };
    match crate::dailyhistoryarchive::retain_live_daily_history(today, &options) {
        Ok(archive) => {
            // `(retainedLive.calendars?.[tz] || retainedLive).liveDays || {}`:
            // a present calendar scope wins even when it carries no liveDays key.
            let scoped = archive
                .get("calendars")
                .and_then(|calendars| calendars.get(&context.time_zone));
            state.daily_history_live_days = scoped
                .unwrap_or(&archive)
                .get("liveDays")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
        }
        Err(error) => eprintln!("daily history live capture failed: {error}"),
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
    force_history: bool,
    state: &mut CollectionState,
) -> Result<Value, String> {
    collect_raw_usage_once_with_cursor(config, env, data_dir, hostname, force_history, state, None)
        .await
}

pub async fn collect_raw_usage_once_with_cursor(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    force_history: bool,
    state: &mut CollectionState,
    cursor_snapshot: Option<&CursorSnapshot>,
) -> Result<Value, String> {
    Ok(collect_raw_usage_run_with_cursor(
        config,
        env,
        data_dir,
        hostname,
        force_history,
        state,
        cursor_snapshot,
    )
    .await?
    .summary)
}

pub(crate) async fn collect_raw_usage_run_with_cursor(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    force_history: bool,
    state: &mut CollectionState,
    cursor_snapshot: Option<&CursorSnapshot>,
) -> Result<CollectionRun, String> {
    collect_usage_once(
        config,
        env,
        data_dir,
        hostname,
        CollectionMode::Full { force_history },
        state,
        cursor_snapshot,
    )
    .await
}

pub async fn collect_watch_usage_once(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    target_clients: &[String],
    state: &mut CollectionState,
) -> Result<Value, String> {
    collect_watch_usage_once_with_cursor(
        config,
        env,
        data_dir,
        hostname,
        target_clients,
        state,
        None,
    )
    .await
}

pub async fn collect_watch_usage_once_with_cursor(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    target_clients: &[String],
    state: &mut CollectionState,
    cursor_snapshot: Option<&CursorSnapshot>,
) -> Result<Value, String> {
    collect_watch_usage_once_with_cursor_and_history(
        config,
        env,
        data_dir,
        hostname,
        target_clients,
        false,
        state,
        cursor_snapshot,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn collect_watch_usage_once_with_cursor_and_history(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    target_clients: &[String],
    force_history: bool,
    state: &mut CollectionState,
    cursor_snapshot: Option<&CursorSnapshot>,
) -> Result<Value, String> {
    Ok(collect_watch_usage_run_with_cursor_and_history(
        config,
        env,
        data_dir,
        hostname,
        target_clients,
        force_history,
        state,
        cursor_snapshot,
    )
    .await?
    .summary)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn collect_watch_usage_run_with_cursor_and_history(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    target_clients: &[String],
    force_history: bool,
    state: &mut CollectionState,
    cursor_snapshot: Option<&CursorSnapshot>,
) -> Result<CollectionRun, String> {
    collect_usage_once(
        config,
        env,
        data_dir,
        hostname,
        CollectionMode::Watch {
            target_clients,
            force_history,
        },
        state,
        cursor_snapshot,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::path::PathBuf;

    #[cfg(unix)]
    fn fake_tokscale(script: &str, identity: &str) -> crate::tokscale::TokscaleCommand {
        let path = std::env::temp_dir().join(format!(
            "token-monitor-agent-collect-{}-{}",
            identity,
            std::process::id()
        ));
        std::fs::write(&path, script).unwrap();
        // 按 shebang 选择解释器：脚本不再直接 exec，解释器二进制本身是系统
        // 常驻文件，无首次执行扫描开销。env 形式的 shebang 依赖默认 PATH
        // （/usr/bin:/bin），python3/sh 均在其中。
        let shebang = script.lines().next().unwrap_or("");
        let interpreter = if shebang.contains("python3") {
            std::path::PathBuf::from("/usr/bin/python3")
        } else {
            std::path::PathBuf::from("/bin/sh")
        };
        // 见 scan.rs fake_tokscale 注释：经解释器执行规避 macOS 新建可执行
        // 文件的首次 exec 扫描开销，否则超时预算在并行负载下被打穿。
        // collect 测试的 fake 脚本均为 python3（shebang #!/usr/bin/env python3）。
        crate::tokscale::TokscaleCommand {
            bin: interpreter.clone(),
            prefix_args: vec![path.to_string_lossy().into_owned()],
            env: vec![],
            identity: identity.into(),
        }
    }

    #[cfg(unix)]
    fn ingest_recorder(
        requests: usize,
        device_id: &str,
    ) -> (String, std::thread::JoinHandle<Vec<(String, String)>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let device = device_id.to_string();
        let server = std::thread::spawn(move || {
            let mut requests_captured = Vec::new();
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.windows(4).any(|tail| tail == b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    head.push(byte[0]);
                }
                let head_text = String::from_utf8_lossy(&head);
                let mut request_line = head_text.lines().next().unwrap_or("").split_whitespace();
                let method = request_line.next().unwrap_or("");
                let path = request_line.next().unwrap_or("").to_string();
                let length = head_text
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; length];
                stream.read_exact(&mut body).unwrap();
                let body = String::from_utf8_lossy(&body).into_owned();
                let response = if method == "GET" && path == "/api/sync/content" {
                    String::from(
                        "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":true}}",
                    )
                } else if method == "PUT" && path.starts_with("/api/sync/titles/") {
                    String::from("{\"ok\":true,\"enabled\":true,\"generation\":7}")
                } else {
                    format!("{{\"ok\":true,\"deviceId\":\"{device}\"}}")
                };
                requests_captured.push((path, body));
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response}",
                    response.len()
                )
                .unwrap();
            }
            requests_captured
        });
        (format!("http://{address}"), server)
    }

    #[cfg(unix)]
    fn usage_period(entries: Value) -> Result<Value, String> {
        let bundle =
            crate::scan::extract_usage_bundle(serde_json::json!({"entries": entries}), true)?;
        usage_rs::port::normalize_period(Some(vec![
            prop(&bundle, "period").cloned().unwrap_or(Value::Null),
        ]))
    }

    #[cfg(unix)]
    fn usage_partitions(entries: Value) -> Result<Value, String> {
        let bundle =
            crate::scan::extract_usage_bundle(serde_json::json!({"entries": entries}), true)?;
        crate::watchdelta::complete_today_partitions(
            prop(&bundle, "byClient").unwrap_or(&Value::Null),
            "claude,codex",
        )
    }

    #[test]
    fn pi_scan_title_clears_require_an_explicit_empty_string() {
        let mut clears = HashSet::new();
        collect_pi_scan_title_clears(
            &serde_json::json!({"sessions": [
                {"client":"pi","sessionId":"clear","title":""},
                {"client":"pi","sessionId":"missing"},
                {"client":"pi","sessionId":"null","title":null},
                {"client":"pi","sessionId":"","title":""},
                {"client":"claude","sessionId":"not-pi","title":""}
            ]}),
            &mut clears,
        );
        assert_eq!(clears, HashSet::from([String::from("pi:clear")]));
    }

    #[cfg(unix)]
    #[cfg(unix)]
    #[tokio::test]
    async fn full_scan_merges_codex_local_usage_ledger() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-codexlu-merge-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
if 'pricing' in args:
    print(_dumps({'pricing': {'inputCostPerToken': 0.001, 'outputCostPerToken': 0.004}}))
elif '--help' in args or '-h' in args:
    print('Usage: tokscale [options]\n--client <clients> [possible values: codex]')
elif '--window' in args:
    windows = {}
    for index, arg in enumerate(sys.argv):
        if arg == '--window' and index + 1 < len(sys.argv):
            name = sys.argv[index + 1].split(':', 1)[0]
            windows[name] = {'entries': []}
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [], 'sessions': []}))
"#;
        let command = fake_tokscale(script, "codexlu-merge-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("codex"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "codexlu-merge-test");
        // Seed the durable ledger the same way the observer would.
        let mut store = crate::codexlocalusage::LocalUsageStore::new(
            crate::codexlocalusage::database_path(&data_dir),
        );
        let observed = crate::runtime::iso_from_ms(collected_ms);
        assert!(store.observe(
            "acct",
            "thread-ledger",
            &serde_json::json!({"title": "Ledger session", "turnEnded": true, "contextTokens": 10, "contextWindow": 100}),
            &serde_json::json!({"inputTokens": 100, "cachedInputTokens": 0, "outputTokens": 40, "reasoningOutputTokens": 15, "totalTokens": 140}),
            &serde_json::json!({"inputTokens": 100, "cachedInputTokens": 0, "outputTokens": 40, "reasoningOutputTokens": 15, "totalTokens": 140}),
            "turn-1",
            "gpt-5",
            "/repo",
            false,
            &observed,
        ));
        store.close();
        // The production pricing deadline is 1500ms; a python fixture under
        // full-suite load cannot reliably start inside it, so seed the cache
        // entry the way a successful earlier lookup would have. The revision
        // is the same deterministic fingerprint the tick computes.
        let revision = crate::pricing::pricing_fingerprint(
            env.clone().into_iter().collect(),
            crate::pricing::host_platform(),
            crate::pricing::host_arch(),
        )
        .unwrap();
        crate::codexlocalusage::seed_pricing_cache_for_test(
            &revision,
            "gpt-5",
            serde_json::json!({"inputCostPerToken": 0.001, "outputCostPerToken": 0.004}),
            crate::runtime::now_ms() + 300_000,
        );
        let mut state = CollectionState::default();
        let run = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "codexlu-merge-host",
            CollectionMode::Full {
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            None,
        )
        .await
        .unwrap();
        let sessions = run.summary["allTime"]["sessions"].as_object().unwrap();
        let row = &sessions["codex:thread-ledger"];
        assert_eq!(row["usageSource"], serde_json::json!("codex-dots-local"));
        assert_eq!(row["inputTokens"], serde_json::json!(100));
        assert!(
            (row["costUsd"].as_f64().unwrap() - 0.26).abs() < 1e-9,
            "ledger cost must use the tokscale pricing lookup: {}",
            row["costUsd"]
        );
        assert_eq!(
            run.summary["codexLocalSessionKeys"],
            serde_json::json!(["codex:thread-ledger"])
        );
        for period in ["today", "month"] {
            assert!(
                run.summary[period]["sessions"]
                    .as_object()
                    .unwrap()
                    .contains_key("codex:thread-ledger"),
                "{period} must merge the durable ledger contribution"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn pi_empty_scan_title_clears_only_pi_rows_across_watch_periods() {
        let command = fake_tokscale(
            r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
entries = [
    {'client': 'pi', 'sessionId': 'clear', 'totalTokens': 10, 'costUsd': 0, 'model': 'm', 'date': '2026-11-28'},
    {'client': 'pi', 'sessionId': 'keep', 'totalTokens': 10, 'costUsd': 0, 'model': 'm', 'date': '2026-11-28'},
    {'client': 'claude', 'sessionId': 'c', 'totalTokens': 10, 'costUsd': 0, 'model': 'm', 'date': '2026-11-28'}
]
sessions = [
    {'client': 'pi', 'sessionId': 'clear', 'title': ''},
    {'client': 'pi', 'sessionId': 'keep'},
    {'client': 'claude', 'sessionId': 'c', 'title': ''}
]
print(_dumps({'entries': entries, 'sessions': sessions}))
"#,
            "pi-title-clear-test",
        );
        let data_dir = std::env::temp_dir().join(format!(
            "token-monitor-agent-pi-clear-data-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&data_dir).unwrap();
        let baseline_entries = serde_json::json!([
            {"client":"pi","sessionId":"clear","totalTokens":5,"costUsd":0,"model":"m","date":"2026-11-28","sessionTitle":"Pi title"},
            {"client":"pi","sessionId":"keep","totalTokens":5,"costUsd":0,"model":"m","date":"2026-11-28","sessionTitle":"Keep title"},
            {"client":"claude","sessionId":"c","totalTokens":5,"costUsd":0,"model":"m","date":"2026-11-28","sessionTitle":"Claude title"}
        ]);
        let month_entries = serde_json::json!([
            {"client":"pi","sessionId":"clear","totalTokens":15,"costUsd":0,"model":"m","date":"2026-11-28","sessionTitle":"Pi title"},
            {"client":"pi","sessionId":"keep","totalTokens":15,"costUsd":0,"model":"m","date":"2026-11-28","sessionTitle":"Keep title"},
            {"client":"claude","sessionId":"c","totalTokens":15,"costUsd":0,"model":"m","date":"2026-11-28","sessionTitle":"Claude title"}
        ]);
        let bundle = crate::scan::extract_usage_bundle(
            serde_json::json!({"entries": baseline_entries.clone()}),
            true,
        )
        .unwrap();
        let anchor = UsageAnchor {
            date_key: String::from("2026-11-28"),
            calendar_key: String::from("unused-in-helper"),
            today: usage_period(baseline_entries).unwrap(),
            month: usage_period(month_entries.clone()).unwrap(),
            all_time: usage_period(month_entries).unwrap(),
            t3_titles: Value::Null,
            catalog_title_sources: Value::Null,
            catalog_projects: empty_catalog_projects(),
            session_identity_version: 1,
            today_partitions: crate::watchdelta::complete_today_partitions(
                prop(&bundle, "byClient").unwrap_or(&Value::Null),
                "pi,claude",
            )
            .unwrap(),
            cursor_snapshot_key: None,
            native_past_ranges: None,
            daily_session_past_days: None,
            pricing_revision: String::from("test-pricing"),
            source_revision: String::from("test-source"),
            captured_at_ms: 0,
            wsl_bundle: None,
            wsl_status: None,
        };
        let job = ScanJob {
            command: &command,
            clients: "pi,claude",
            scan_clients: "pi,claude",
            cursor_snapshot: None,
            time_zone: "UTC",
            timeout_ms: 5_000,
            workspaces: false,
            data_dir: &data_dir,
        };
        let periods = scan_watch_periods(&job, &[], &anchor).await.unwrap();
        assert_eq!(
            periods.scan_title_clears,
            HashSet::from([String::from("pi:clear")])
        );
        for period in [&periods.month, &periods.all_time] {
            let sessions = period.get("sessions").and_then(Value::as_object).unwrap();
            assert!(sessions["pi:clear"].get("title").is_none());
            assert_eq!(sessions["pi:keep"]["title"], "Keep title");
            assert_eq!(sessions["claude:c"]["title"], "Claude title");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collect_watch_pipeline_applies_pi_scan_title_clears() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-pi-pipeline-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
entries = [
    {'client': 'pi', 'sessionId': 'clear', 'totalTokens': 10, 'costUsd': 0, 'model': 'm', 'date': today},
    {'client': 'pi', 'sessionId': 'keep', 'totalTokens': 10, 'costUsd': 0, 'model': 'm', 'date': today}
]
sessions = [
    {'client': 'pi', 'sessionId': 'clear', 'title': ''},
    {'client': 'pi', 'sessionId': 'keep'}
]
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: pi]')
else:
    print(_dumps({'entries': entries, 'sessions': sessions}))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "pi-pipeline-title-clear-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("pi"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "pi-pipeline-test");
        let baseline_entries = serde_json::json!([
            {"client":"pi","sessionId":"clear","totalTokens":5,"costUsd":0,"model":"m","date":today_key,"sessionTitle":"Pi title"},
            {"client":"pi","sessionId":"keep","totalTokens":5,"costUsd":0,"model":"m","date":today_key,"sessionTitle":"Keep title"}
        ]);
        let month_entries = serde_json::json!([
            {"client":"pi","sessionId":"clear","totalTokens":15,"costUsd":0,"model":"m","date":today_key,"sessionTitle":"Pi title"},
            {"client":"pi","sessionId":"keep","totalTokens":15,"costUsd":0,"model":"m","date":today_key,"sessionTitle":"Keep title"}
        ]);
        let bundle = crate::scan::extract_usage_bundle(
            serde_json::json!({"entries": baseline_entries.clone()}),
            true,
        )
        .unwrap();
        let mut state = CollectionState {
            usage_anchor: Some(UsageAnchor {
                date_key: today_key.clone(),
                calendar_key: crate::scan::collection_calendar_key(collected_ms).unwrap(),
                today: usage_period(baseline_entries).unwrap(),
                month: usage_period(month_entries.clone()).unwrap(),
                all_time: usage_period(month_entries).unwrap(),
                t3_titles: Value::Null,
                catalog_title_sources: Value::Null,
                catalog_projects: empty_catalog_projects(),
                session_identity_version: 1,
                today_partitions: crate::watchdelta::complete_today_partitions(
                    prop(&bundle, "byClient").unwrap_or(&Value::Null),
                    "pi",
                )
                .unwrap(),
                cursor_snapshot_key: None,
                native_past_ranges: None,
                daily_session_past_days: None,
                pricing_revision: String::from("test-pricing"),
                source_revision: String::from("test-source"),
                captured_at_ms: collected_ms,
                wsl_bundle: None,
                wsl_status: None,
            }),
            ..CollectionState::default()
        };
        let run = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "pi-pipeline-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            None,
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            let sessions = run.summary[period]["sessions"].as_object().unwrap();
            if period == "today" {
                assert_eq!(sessions["pi:clear"]["title"].as_str().unwrap_or(""), "");
                assert_eq!(sessions["pi:keep"]["title"].as_str().unwrap_or(""), "");
            } else {
                assert_eq!(sessions["pi:clear"]["title"].as_str().unwrap_or(""), "");
                assert_eq!(sessions["pi:keep"]["title"], "Keep title");
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn host_row_updates_reach_the_anchor_but_wsl_shared_rows_stay_windows_only() {
        let captured = serde_json::json!({
            "totalTokens": 30,
            "sessions": {
                "codex:host": {"totalTokens": 10},
                "codex:both": {"totalTokens": 20}
            }
        });
        let finished = serde_json::json!({
            "totalTokens": 70,
            "sessions": {
                "codex:host": {"totalTokens": 10, "nativeSessionId": "n"},
                "codex:both": {"totalTokens": 50, "nativeSessionId": "m"},
                "codex:wsl-only": {"totalTokens": 20}
            }
        });
        let wsl = serde_json::json!({"sessions": {
            "codex:both": {"totalTokens": 30},
            "codex:wsl-only": {"totalTokens": 20}
        }});
        let anchor = share_host_row_updates(&captured, &finished, &wsl);
        assert_eq!(anchor["totalTokens"], 30, "period totals stay windows-only");
        assert_eq!(anchor["sessions"]["codex:host"]["nativeSessionId"], "n");
        assert_eq!(
            anchor["sessions"]["codex:both"],
            serde_json::json!({"totalTokens": 20}),
            "a row WSL also contributed to must not carry WSL usage into the anchor"
        );
        assert!(
            anchor["sessions"].get("codex:wsl-only").is_none(),
            "rows that only exist after the merge stay out"
        );
    }

    /// The anchor a full scan commits must already carry every identity field
    /// the tick published: a watch tick rebuilds month/allTime from it, and a
    /// field missing there makes every idle row look changed (observed against
    /// a live hub: 14 idle codex rows lost `nativeSessionId` on the first
    /// delta). Drives the real Full -> Watch hand-off through `CollectionState`.
    #[cfg(unix)]
    #[tokio::test]
    async fn full_scan_anchor_keeps_identity_for_the_next_watch_tick() {
        let root = std::env::temp_dir().join(format!(
            "tm-watch-identity-{}-{}",
            std::process::id(),
            collection_clock_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let native_id = "123e4567-e89b-42d3-a456-426614174000";
        let idle_id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174000";
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
idle = {
    'client': 'codex', 'sessionId': '__IDLE__', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'scan-model', 'date': '2026-01-02'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: codex]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            name = args[index + 1].split(':', 1)[0]
            windows[name] = {'entries': [] if name == 'today' else [dict(idle)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
elif '--today' in args:
    print(_dumps({'entries': []}))
else:
    print(_dumps({'entries': [dict(idle)]}))
"#
        .replace("__IDLE__", idle_id);
        let command = fake_tokscale(&script, "watch-identity-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("codex"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "watch-identity-test");
        let transcript = home.join(format!(".codex/sessions/2026/01/02/{idle_id}.jsonl"));
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        std::fs::write(
            &transcript,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{native_id}\",\"cwd\":\"/p\"}}}}\n"
            ),
        )
        .unwrap();
        let mut state = CollectionState::default();
        let full = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "watch-identity-host",
            CollectionMode::Full {
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            None,
        )
        .await
        .unwrap();
        let key = format!("codex:{idle_id}");
        assert_eq!(
            full.summary["month"]["sessions"][&key]["nativeSessionId"], native_id,
            "full tick"
        );
        let watch = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "watch-identity-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            None,
        )
        .await
        .unwrap();
        for period in ["month", "allTime"] {
            assert_eq!(
                watch.summary[period]["sessions"][&key], full.summary[period]["sessions"][&key],
                "{period}: an idle row must come out of a watch tick exactly as the full tick published it"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_pipeline_moves_catalog_owned_project_and_persists_frozen_anchor() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-project-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        let workspace = root.join("new-project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
workspace = '__WORKSPACE__'
entry = {
    'client': 'claude', 'sessionId': 's', 'workspaceKey': 'w',
    'totalTokens': 10, 'costUsd': 0, 'model': 'm', 'date': today
}
native_entry = {
    'client': 'claude', 'sessionId': 'native', 'workspaceKey': 'w',
    'totalTokens': 10, 'costUsd': 0, 'model': 'm', 'date': today
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: claude]')
else:
    print(_dumps({
        'entries': [entry, native_entry],
        'workspaces': [{'workspaceKey': 'w', 'path': workspace, 'label': 'new-project'}]
    }))
"#
        .replace("__TODAY__", &today_key)
        .replace("__WORKSPACE__", &workspace.to_string_lossy());
        let command = fake_tokscale(&script, "catalog-project-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("claude"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "catalog-project-watch-test");
        let new_identity =
            crate::sessionmeta::project_identity(&workspace.to_string_lossy(), &data_dir);
        let new_project_id = new_identity["projectId"].as_str().unwrap().to_string();
        let key = "claude:s";
        let baseline_entries = serde_json::json!([
            {"client":"claude","sessionId":"s","totalTokens":5,"costUsd":0,"model":"m","date":today_key,"projectId":"project-old","projectLabel":"Old project"},
            {"client":"claude","sessionId":"native","totalTokens":5,"costUsd":0,"model":"m","date":today_key,"projectId":"native-old","projectLabel":"Native old"}
        ]);
        let month_entries = serde_json::json!([
            {"client":"claude","sessionId":"s","totalTokens":15,"costUsd":0,"model":"m","date":today_key,"projectId":"project-old","projectLabel":"Old project"},
            {"client":"claude","sessionId":"native","totalTokens":15,"costUsd":0,"model":"m","date":today_key,"projectId":"native-old","projectLabel":"Native old"}
        ]);
        let bundle = crate::scan::extract_usage_bundle(
            serde_json::json!({"entries": baseline_entries.clone()}),
            true,
        )
        .unwrap();
        let mut state = CollectionState {
            usage_anchor: Some(UsageAnchor {
                date_key: today_key.clone(),
                calendar_key: crate::scan::collection_calendar_key(collected_ms).unwrap(),
                today: usage_period(baseline_entries).unwrap(),
                month: usage_period(month_entries.clone()).unwrap(),
                all_time: usage_period(month_entries).unwrap(),
                t3_titles: Value::Null,
                catalog_title_sources: Value::Null,
                catalog_projects: serde_json::json!({
                    "today":{key:new_project_id},
                    "month":{key:"project-old"},
                    "allTime":{key:"project-old"},
                    "labels":{"project-old":"Old project"}
                }),
                session_identity_version: 1,
                today_partitions: crate::watchdelta::complete_today_partitions(
                    prop(&bundle, "byClient").unwrap_or(&Value::Null),
                    "claude",
                )
                .unwrap(),
                cursor_snapshot_key: None,
                native_past_ranges: None,
                daily_session_past_days: None,
                pricing_revision: String::from("test-pricing"),
                source_revision: String::from("test-source"),
                captured_at_ms: collected_ms,
                wsl_bundle: None,
                wsl_status: None,
            }),
            ..CollectionState::default()
        };
        let run = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "catalog-project-watch-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            None,
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            let session = &run.summary[period]["sessions"][key];
            assert_eq!(session["projectId"], new_project_id);
            assert_eq!(session["projectLabel"], "new-project");
        }
        let native_key = "claude:native";
        assert_eq!(
            run.summary["today"]["sessions"][native_key]["projectId"],
            new_project_id
        );
        for period in ["month", "allTime"] {
            let session = &run.summary[period]["sessions"][native_key];
            assert_eq!(session["projectId"], "native-old");
            assert_eq!(session["projectLabel"], "Native old");
        }
        assert_eq!(run.summary["month"]["totalTokens"], 40);
        let anchor = state.usage_anchor.as_ref().unwrap();
        assert_eq!(anchor.catalog_projects["month"][key], new_project_id);
        assert_eq!(anchor.catalog_projects["allTime"][key], new_project_id);
        assert_eq!(
            anchor.catalog_projects["labels"][new_project_id.as_str()],
            "new-project"
        );
        assert_eq!(anchor.month["sessions"][key]["projectId"], new_project_id);
        assert_eq!(anchor.month["totalTokens"], 30);
        assert_eq!(
            anchor.month["sessions"][native_key]["projectId"],
            "native-old"
        );
        let saved_anchor: Value = serde_json::from_str(
            &std::fs::read_to_string(data_dir.join("collector-anchor.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            saved_anchor["catalogProjects"]["month"][key],
            new_project_id
        );
        assert_eq!(
            saved_anchor["month"]["sessions"][key]["projectId"],
            new_project_id
        );
        assert_eq!(saved_anchor["month"]["totalTokens"], 30);
        assert_eq!(
            saved_anchor["month"]["sessions"][native_key]["projectId"],
            "native-old"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn targeted_watch_scan_replaces_partition_and_applies_exact_delta() {
        let command = fake_tokscale(
            r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
clients = ''
for index, arg in enumerate(sys.argv):
    if arg == '--client' and index + 1 < len(sys.argv):
        clients = sys.argv[index + 1]
def row(client, tokens, session):
    row = {
        'client': client,
        'sessionId': session,
        'totalTokens': tokens,
        'costUsd': 0,
        'model': 'm',
        'date': '2026-11-28'
    }
    if client == 'claude':
        row.update({
            'sessionTitle': 'Fresh title',
            'contextWindow': 200000,
            'contextTokens': 123,
            'turnEnded': False,
            'lastUsedAt': '2026-11-28T02:00:00.000Z'
        })
    return row
entries = []
if clients == 'claude':
    entries = [row('claude', 15, 'c')]
elif clients == 'codex':
    entries = [row('codex', 20, 'x')]
elif clients == 'claude,codex':
    entries = [row('claude', 15, 'c'), row('codex', 20, 'x')]
print(_dumps({'entries': entries}))
"#,
            "targeted-delta-test",
        );
        let data_dir = std::env::temp_dir().join(format!(
            "token-monitor-agent-collect-data-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&data_dir).unwrap();
        let baseline_entries = serde_json::json!([
            {"client":"claude","sessionId":"c","totalTokens":10,"costUsd":0,"model":"m","date":"2026-11-28","sessionTitle":"Stale title","contextWindow":1000,"contextTokens":1,"turnEnded":true,"lastUsedAt":"2026-11-28T01:00:00.000Z"},
            {"client":"codex","sessionId":"x","totalTokens":20,"costUsd":0,"model":"m","date":"2026-11-28"}
        ]);
        let month_entries = serde_json::json!([
            {"client":"claude","sessionId":"c","totalTokens":40,"costUsd":0,"model":"m","date":"2026-11-28","sessionTitle":"Stale title","contextWindow":1000,"contextTokens":1,"turnEnded":true,"lastUsedAt":"2026-11-28T01:00:00.000Z"},
            {"client":"codex","sessionId":"x","totalTokens":60,"costUsd":0,"model":"m","date":"2026-11-28"}
        ]);
        let anchor = UsageAnchor {
            date_key: String::from("2026-11-28"),
            calendar_key: String::from("unused-in-helper"),
            today: usage_period(baseline_entries.clone()).unwrap(),
            month: usage_period(month_entries.clone()).unwrap(),
            all_time: usage_period(month_entries).unwrap(),
            t3_titles: Value::Null,
            catalog_title_sources: Value::Null,
            catalog_projects: empty_catalog_projects(),
            session_identity_version: 1,
            today_partitions: usage_partitions(baseline_entries).unwrap(),
            cursor_snapshot_key: None,
            native_past_ranges: None,
            daily_session_past_days: None,
            pricing_revision: String::from("test-pricing"),
            source_revision: String::from("test-source"),
            captured_at_ms: 0,
            wsl_bundle: None,
            wsl_status: None,
        };
        let job = ScanJob {
            command: &command,
            clients: "claude,codex",
            scan_clients: "claude,codex",
            cursor_snapshot: None,
            time_zone: "UTC",
            timeout_ms: 5_000,
            workspaces: false,
            data_dir: &data_dir,
        };
        let NativePeriods {
            today,
            month,
            all_time,
            today_partitions: partitions,
            ..
        } = scan_watch_periods(&job, &[String::from("claude")], &anchor)
            .await
            .unwrap();
        assert_eq!(today["totalTokens"], 35);
        assert_eq!(today["clients"]["claude"], 15);
        assert_eq!(today["clients"]["codex"], 20);
        assert_eq!(month["totalTokens"], 105);
        assert_eq!(month["clients"]["claude"], 45);
        assert_eq!(month["clients"]["codex"], 60);
        assert_eq!(all_time["totalTokens"], 105);
        assert_eq!(partitions["claude"]["totalTokens"], 15);
        assert_eq!(partitions["codex"]["totalTokens"], 20);
        let propagated = &month["sessions"]["claude:c"];
        assert_eq!(propagated["title"], "Fresh title");
        assert_eq!(all_time["sessions"]["claude:c"]["title"], "Fresh title");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cross_attributed_target_scan_falls_back_to_full_today() {
        let command = fake_tokscale(
            r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
clients = ''
for index, arg in enumerate(sys.argv):
    if arg == '--client' and index + 1 < len(sys.argv):
        clients = sys.argv[index + 1]
def row(client, tokens, session):
    return {
        'client': client,
        'sessionId': session,
        'totalTokens': tokens,
        'costUsd': 0,
        'model': 'm',
        'date': '2026-11-28'
    }
if clients == 'claude':
    entries = [row('codex', 999, 'cross')]
elif clients == 'claude,codex':
    entries = [row('claude', 15, 'c'), row('codex', 20, 'x')]
else:
    entries = []
print(_dumps({'entries': entries}))
"#,
            "cross-attribution-test",
        );
        let data_dir = std::env::temp_dir().join(format!(
            "token-monitor-agent-cross-data-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&data_dir).unwrap();
        let baseline_entries = serde_json::json!([
            {"client":"claude","sessionId":"c","totalTokens":10,"costUsd":0,"model":"m","date":"2026-11-28"},
            {"client":"codex","sessionId":"x","totalTokens":20,"costUsd":0,"model":"m","date":"2026-11-28"}
        ]);
        let anchor = UsageAnchor {
            date_key: String::from("2026-11-28"),
            calendar_key: String::from("unused-in-helper"),
            today: usage_period(baseline_entries.clone()).unwrap(),
            month: usage_period(baseline_entries.clone()).unwrap(),
            all_time: usage_period(baseline_entries.clone()).unwrap(),
            t3_titles: Value::Null,
            catalog_title_sources: Value::Null,
            catalog_projects: empty_catalog_projects(),
            session_identity_version: 1,
            today_partitions: usage_partitions(baseline_entries).unwrap(),
            cursor_snapshot_key: None,
            native_past_ranges: None,
            daily_session_past_days: None,
            pricing_revision: String::from("test-pricing"),
            source_revision: String::from("test-source"),
            captured_at_ms: 0,
            wsl_bundle: None,
            wsl_status: None,
        };
        let job = ScanJob {
            command: &command,
            clients: "claude,codex",
            scan_clients: "claude,codex",
            cursor_snapshot: None,
            time_zone: "UTC",
            timeout_ms: 5_000,
            workspaces: false,
            data_dir: &data_dir,
        };
        let NativePeriods {
            today,
            today_partitions: partitions,
            ..
        } = scan_watch_periods(&job, &[String::from("claude")], &anchor)
            .await
            .unwrap();
        assert_eq!(today["totalTokens"], 35);
        assert_eq!(today["clients"]["claude"], 15);
        assert_eq!(today["clients"]["codex"], 20);
        assert_eq!(partitions["claude"]["totalTokens"], 15);
        assert_eq!(partitions["codex"]["totalTokens"], 20);
        assert!(
            partitions
                .get(crate::watchdelta::UNATTRIBUTED_USAGE_CLIENT)
                .is_none()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn restarted_all_client_watch_scan_rebuilds_missing_anchor_partitions() {
        let command = fake_tokscale(
            r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
entries = [
    {'client': 'claude', 'sessionId': 'c', 'totalTokens': 15, 'costUsd': 0, 'model': 'm', 'date': '2026-11-28'},
    {'client': 'codex', 'sessionId': 'x', 'totalTokens': 20, 'costUsd': 0, 'model': 'm', 'date': '2026-11-28'}
]
print(_dumps({'entries': entries}))
"#,
            "restarted-all-client-watch-test",
        );
        let data_dir = std::env::temp_dir().join(format!(
            "token-monitor-agent-restarted-watch-data-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&data_dir).unwrap();
        let baseline_entries = serde_json::json!([
            {"client":"claude","sessionId":"c","totalTokens":10,"costUsd":0,"model":"m","date":"2026-11-28"},
            {"client":"codex","sessionId":"x","totalTokens":20,"costUsd":0,"model":"m","date":"2026-11-28"}
        ]);
        let anchor = UsageAnchor {
            date_key: String::from("2026-11-28"),
            calendar_key: String::from("unused-in-helper"),
            today: usage_period(baseline_entries.clone()).unwrap(),
            month: usage_period(baseline_entries.clone()).unwrap(),
            all_time: usage_period(baseline_entries).unwrap(),
            t3_titles: Value::Null,
            catalog_title_sources: Value::Null,
            catalog_projects: empty_catalog_projects(),
            session_identity_version: 1,
            today_partitions: Value::Null,
            cursor_snapshot_key: None,
            native_past_ranges: None,
            daily_session_past_days: None,
            pricing_revision: String::from("test-pricing"),
            source_revision: String::from("test-source"),
            captured_at_ms: 0,
            wsl_bundle: None,
            wsl_status: None,
        };
        let job = ScanJob {
            command: &command,
            clients: "claude,codex",
            scan_clients: "claude,codex",
            cursor_snapshot: None,
            time_zone: "UTC",
            timeout_ms: 5_000,
            workspaces: false,
            data_dir: &data_dir,
        };
        let NativePeriods {
            today,
            today_partitions: partitions,
            ..
        } = scan_watch_periods(&job, &[], &anchor).await.unwrap();
        assert_eq!(today["totalTokens"], 35);
        assert_eq!(partitions["claude"]["totalTokens"], 15);
        assert_eq!(partitions["codex"]["totalTokens"], 20);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn full_scan_excludes_cursor_and_merges_snapshot_periods() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-cursor-merge-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let args_file = root.join("args");
        let command = fake_tokscale(
            &format!(
                r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
clients = ''
for index, arg in enumerate(sys.argv):
    if arg == '--client' and index + 1 < len(sys.argv):
        clients = sys.argv[index + 1]
open('{}', 'w').write(clients)
def row(client, tokens, session):
    return {{'client': client, 'sessionId': session, 'totalTokens': tokens, 'costUsd': 0, 'model': 'm', 'date': '2026-11-28'}}
entries = [row('claude', 10, 'c')] if clients == 'claude' else []
report = {{'entries': entries}}
print(_dumps({{'schemaVersion': 1, 'windows': {{'today': report, 'month': report, 'allTime': report}}}}))
"#,
                args_file.display()
            ),
            "cursor-merge-test",
        );
        let mut snapshot = CursorSnapshot::empty(crate::cursorsnapshot::CursorSnapshotContext {
            day: String::from("2026-11-28"),
            pricing: String::from("default"),
            calendar: String::from("UTC|gregory"),
        });
        snapshot.revision = 1;
        for report in [
            &mut snapshot.today,
            &mut snapshot.month,
            &mut snapshot.all_time,
        ] {
            *report = serde_json::json!({"entries": [{
                "client":"cursor",
                "sessionId":"cursor-session",
                "totalTokens":7,
                "costUsd":0,
                "model":"cursor-auto",
                "date":"2026-11-28"
            }]});
        }
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let job = ScanJob {
            command: &command,
            clients: "claude,cursor",
            scan_clients: "claude",
            cursor_snapshot: Some(&snapshot),
            time_zone: "UTC",
            timeout_ms: 5_000,
            workspaces: false,
            data_dir: &data_dir,
        };
        let windows = crate::scan::full_tick_windows("2026-11-28", "2024-01-01", false, false);
        let NativePeriods {
            today,
            month,
            all_time,
            today_partitions: partitions,
            ..
        } = scan_full_periods(&job, &windows, "2024-01-01", 5_000)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&args_file).unwrap(), "claude");
        for period in [today, month, all_time] {
            assert_eq!(period["totalTokens"], 17);
            assert_eq!(period["clients"]["claude"], 10);
            assert_eq!(period["clients"]["cursor"], 7);
        }
        assert_eq!(partitions["cursor"]["totalTokens"], 7);
        let _ = std::fs::remove_dir_all(root);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn full_scan_collects_native_day_windows() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-native-days-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let command = fake_tokscale(
            r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
windows = {}
for index, arg in enumerate(sys.argv):
    if arg == '--window' and index + 1 < len(sys.argv):
        name = sys.argv[index + 1].split(':', 1)[0]
        windows[name] = {'entries': [{'client': 'claude', 'sessionId': 's', 'totalTokens': 1, 'costUsd': 0, 'model': 'm', 'date': '2026-11-28'}]}
print(_dumps({'schemaVersion': 1, 'windows': windows}))
"#,
            "native-days-test",
        );
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let job = ScanJob {
            command: &command,
            clients: "claude",
            scan_clients: "claude",
            cursor_snapshot: None,
            time_zone: "UTC",
            timeout_ms: 5_000,
            workspaces: false,
            data_dir: &data_dir,
        };
        let windows = crate::scan::full_tick_windows("2026-11-28", "2024-01-01", true, false);
        let periods = scan_full_periods(&job, &windows, "2024-01-01", 5_000)
            .await
            .unwrap();
        assert!(periods.native_days_complete);
        assert_eq!(periods.native_days.len(), 29);
        assert!(periods.native_days.contains_key("2026-11-27"));
        let mut metadata = crate::sessionpropagation::PropagationMetadata::default();
        let ranges = crate::nativerange::native_past_ranges_from_days_with_identity(
            &Value::Object(periods.native_days),
            "2026-11-28",
            1,
            &periods.all_time,
            &mut metadata,
        )
        .unwrap();
        assert!(crate::scan::matching_native_past_ranges(&ranges, "2026-11-28", 1).is_some());
        let snapshot = crate::nativerange::compose_native_ranges(
            &ranges,
            &periods.today,
            "2024-01-01",
            &Value::Null,
            false,
            &mut crate::sessionpropagation::PropagationMetadata::default(),
        )
        .unwrap()
        .unwrap();
        assert!(snapshot.get("nativeRanges").is_some());
        assert_eq!(
            snapshot["nativeRangeWindows"]["last30"]["end"],
            "2026-11-28"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn missing_native_boundary_or_recent_day_matches_publication_gate() {
        for (omit_day, expect_ranges) in [
            ("2026-10-29", true),  // extra Month-boundary day: optional for legacy ranges
            ("2026-11-13", false), // one of the required recent 29 days
        ] {
            let root = std::env::temp_dir().join(format!(
                "token-monitor-agent-missing-day-{omit_day}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
omit = 'd__OMIT__'
windows = {}
for index, arg in enumerate(sys.argv):
    if arg == '--window' and index + 1 < len(sys.argv):
        name = sys.argv[index + 1].split(':', 1)[0]
        if name != omit:
            windows[name] = {'entries': [{'client': 'claude', 'sessionId': 's', 'totalTokens': 1, 'costUsd': 0, 'model': 'm', 'date': '2026-11-28'}]}
print(_dumps({'schemaVersion': 1, 'windows': windows}))
"#
            .replace("__OMIT__", omit_day);
            let command = fake_tokscale(&script, &format!("missing-day-{omit_day}"));
            let data_dir = root.join("data");
            std::fs::create_dir_all(&data_dir).unwrap();
            let job = ScanJob {
                command: &command,
                clients: "claude",
                scan_clients: "claude",
                cursor_snapshot: None,
                time_zone: "UTC",
                timeout_ms: 5_000,
                workspaces: false,
                data_dir: &data_dir,
            };
            let windows = crate::scan::full_tick_windows("2026-11-28", "2024-01-01", true, true);
            let periods = scan_full_periods(&job, &windows, "2024-01-01", 5_000)
                .await
                .unwrap();
            assert_eq!(periods.native_days.len(), 29);
            assert!(!periods.native_days.contains_key(omit_day));
            assert_eq!(periods.native_days_complete, expect_ranges);
            if expect_ranges {
                let mut metadata = crate::sessionpropagation::PropagationMetadata::default();
                let ranges = crate::nativerange::native_past_ranges_from_days_with_identity(
                    &Value::Object(periods.native_days.clone()),
                    "2026-11-28",
                    1,
                    &periods.all_time,
                    &mut metadata,
                )
                .unwrap();
                assert!(
                    crate::scan::matching_native_past_ranges(&ranges, "2026-11-28", 1).is_some()
                );
            }
            assert!(
                daily_session_periods_from_past_days(
                    &periods.native_days,
                    "2026-11-28",
                    "2024-01-01",
                    &periods.all_time,
                    &periods.today,
                    &mut crate::sessionpropagation::PropagationMetadata::default(),
                )
                .unwrap()
                .is_none(),
                "any missing daily input must suppress daily publication"
            );
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn cursor_restart_key_requires_current_pricing_revision() {
        let root =
            std::env::temp_dir().join(format!("tm-cursor-anchor-pricing-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let now = crate::runtime::now_ms();
        let fingerprint =
            anchor_config_fingerprint("cursor", "2024-01-01", true, "pricing-v1", "").unwrap();
        std::fs::write(
            root.join("collector-anchor.json"),
            serde_json::to_string(&serde_json::json!({
                "dateKey": local_today_key(now).unwrap(),
                "calendarKey": crate::scan::collection_calendar_key(now).unwrap(),
                "cursorAutoModelVersion": 1,
                "configFingerprint": fingerprint,
                "today": {},
                "month": {},
                "allTime": {},
                "cursorSnapshotKey": "cursor-key"
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            trusted_usage_anchor_with_revision(
                &root,
                "cursor",
                "2024-01-01",
                true,
                "pricing-v1",
                "",
                now,
            )
            .and_then(|anchor| anchor.cursor_snapshot_key),
            Some(String::from("cursor-key"))
        );
        assert_eq!(
            trusted_usage_anchor_with_revision(
                &root,
                "cursor",
                "2024-01-01",
                true,
                "pricing-v2",
                "",
                now,
            )
            .and_then(|anchor| anchor.cursor_snapshot_key),
            None
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn write_trusted_anchor_fixture(
        root: &Path,
        fingerprint: &str,
        date_key: &str,
        calendar_key: &str,
        overrides: Value,
    ) {
        let mut saved = serde_json::json!({
            "dateKey": date_key,
            "calendarKey": calendar_key,
            "cursorAutoModelVersion": 1,
            "configFingerprint": fingerprint,
            "today": {"entries": [{"client":"cursor","totalTokens":7}]},
            "month": {"entries": [{"client":"cursor","totalTokens":8}]},
            "allTime": {"entries": [{"client":"cursor","totalTokens":9}]},
            "todayPartitions": {"cursor": {"totalTokens": 7}},
            "t3Titles": {"claude:native": "Remembered"},
            "todayT3Titles": {"claude:native": "Remembered"},
            "catalogTitleSources": {"claude:native": "t3"},
            "cursorSnapshotKey": "cursor-key",
            "nativePastRanges": {"cursor": {"days": {}}},
            "fullScanAt": "2000-01-01T00:00:00.000Z"
        });
        if let (Some(saved_object), Some(overrides_object)) =
            (saved.as_object_mut(), overrides.as_object())
        {
            for (key, value) in overrides_object {
                saved_object.insert(key.clone(), value.clone());
            }
        }
        std::fs::write(
            root.join("collector-anchor.json"),
            serde_json::to_string(&saved).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn trusted_usage_anchor_loads_periods_and_invalid_capture_only_forces_full_scan() {
        let root = std::env::temp_dir().join(format!("tm-warm-anchor-load-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let now = crate::runtime::now_ms();
        let date_key = local_today_key(now).unwrap();
        let calendar_key = crate::scan::collection_calendar_key(now).unwrap();
        let fingerprint =
            anchor_config_fingerprint("cursor", "2024-01-01", true, "pricing-v1", "").unwrap();
        write_trusted_anchor_fixture(
            &root,
            &fingerprint,
            &date_key,
            &calendar_key,
            serde_json::json!({}),
        );

        let anchor = trusted_usage_anchor_with_revision(
            &root,
            "cursor",
            "2024-01-01",
            true,
            "pricing-v1",
            "",
            now,
        )
        .unwrap();
        assert_eq!(anchor.today["entries"][0]["totalTokens"], 7);
        assert_eq!(anchor.month["entries"][0]["totalTokens"], 8);
        assert_eq!(anchor.all_time["entries"][0]["totalTokens"], 9);
        assert!(anchor.today_partitions.is_null());
        assert!(anchor.captured_at_ms > 0);
        assert_eq!(anchor.cursor_snapshot_key.as_deref(), Some("cursor-key"));
        assert!(anchor.native_past_ranges.is_some());
        assert_eq!(anchor.t3_titles["claude:native"], "Remembered");
        assert_eq!(anchor.catalog_title_sources["claude:native"], "t3");

        write_trusted_anchor_fixture(
            &root,
            &fingerprint,
            &date_key,
            &calendar_key,
            serde_json::json!({"fullScanAt": "not a date"}),
        );
        let anchor = trusted_usage_anchor_with_revision(
            &root,
            "cursor",
            "2024-01-01",
            true,
            "pricing-v1",
            "",
            now,
        )
        .unwrap();
        assert_eq!(anchor.captured_at_ms, 0);
        assert_eq!(anchor.today["entries"][0]["totalTokens"], 7);
        assert!(anchor.today_partitions.is_null());

        write_trusted_anchor_fixture(
            &root,
            &fingerprint,
            &date_key,
            &calendar_key,
            serde_json::json!({"fullScanAt": "2999-01-01T00:00:00.000Z"}),
        );
        let anchor = trusted_usage_anchor_with_revision(
            &root,
            "cursor",
            "2024-01-01",
            true,
            "pricing-v1",
            "",
            now,
        )
        .unwrap();
        assert_eq!(anchor.captured_at_ms, 0);
        assert_eq!(anchor.month["entries"][0]["totalTokens"], 8);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn trusted_usage_anchor_rejects_input_date_calendar_and_shape_mismatches() {
        let root =
            std::env::temp_dir().join(format!("tm-warm-anchor-reject-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let now = crate::runtime::now_ms();
        let date_key = local_today_key(now).unwrap();
        let calendar_key = crate::scan::collection_calendar_key(now).unwrap();
        let fingerprint =
            anchor_config_fingerprint("cursor", "2024-01-01", true, "pricing-v1", "").unwrap();
        let load = |pricing: &str| {
            trusted_usage_anchor_with_revision(
                &root,
                "cursor",
                "2024-01-01",
                true,
                pricing,
                "",
                now,
            )
        };

        write_trusted_anchor_fixture(
            &root,
            &fingerprint,
            &date_key,
            &calendar_key,
            serde_json::json!({}),
        );
        assert!(load("pricing-v1").is_some());
        assert!(load("pricing-v2").is_none());

        let yesterday = crate::scan::day_key_add_days(&date_key, -1).unwrap();
        write_trusted_anchor_fixture(
            &root,
            &fingerprint,
            &yesterday,
            &calendar_key,
            serde_json::json!({}),
        );
        assert!(load("pricing-v1").is_none());

        write_trusted_anchor_fixture(
            &root,
            &fingerprint,
            &date_key,
            "wrong-calendar",
            serde_json::json!({}),
        );
        assert!(load("pricing-v1").is_none());

        for overrides in [
            serde_json::json!({"today": null}),
            serde_json::json!({"catalogProjects": {"month": {}}}),
            serde_json::json!({"cursorAutoModelVersion": 2}),
        ] {
            write_trusted_anchor_fixture(&root, &fingerprint, &date_key, &calendar_key, overrides);
            assert!(load("pricing-v1").is_none());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn catalog_projects_anchor_round_trips_and_missing_shape_normalizes() {
        let root = std::env::temp_dir().join(format!(
            "tm-catalog-projects-roundtrip-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let now = crate::runtime::now_ms();
        let catalog_projects = serde_json::json!({
            "today": {"antigravity:s":"project-a"},
            "month": {"antigravity:s":"project-a"},
            "allTime": {},
            "labels": {"project-a":"Project A"}
        });
        let anchor = UsageAnchor {
            date_key: local_today_key(now).unwrap(),
            calendar_key: crate::scan::collection_calendar_key(now).unwrap(),
            today: serde_json::json!({"sessions":{}}),
            month: serde_json::json!({"sessions":{}}),
            all_time: serde_json::json!({"sessions":{}}),
            t3_titles: Value::Null,
            catalog_title_sources: Value::Null,
            catalog_projects: catalog_projects.clone(),
            session_identity_version: 1,
            today_partitions: Value::Null,
            cursor_snapshot_key: None,
            native_past_ranges: None,
            daily_session_past_days: None,
            pricing_revision: String::from("pricing-v1"),
            source_revision: String::from("source-v1"),
            captured_at_ms: now,
            wsl_bundle: None,
            wsl_status: None,
        };
        persist_usage_anchor(
            &root,
            &anchor,
            "antigravity",
            "2024-01-01",
            true,
            "pricing-v1",
        )
        .unwrap();
        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("collector-anchor.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["catalogProjects"], catalog_projects);
        let loaded = trusted_usage_anchor_with_revision(
            &root,
            "antigravity",
            "2024-01-01",
            true,
            "pricing-v1",
            "source-v1",
            now,
        )
        .unwrap();
        assert_eq!(loaded.catalog_projects, catalog_projects);

        let mut without_catalog = saved.as_object().cloned().unwrap();
        without_catalog.remove("catalogProjects");
        std::fs::write(
            root.join("collector-anchor.json"),
            serde_json::to_string(&Value::Object(without_catalog)).unwrap(),
        )
        .unwrap();
        let loaded = trusted_usage_anchor_with_revision(
            &root,
            "antigravity",
            "2024-01-01",
            true,
            "pricing-v1",
            "source-v1",
            now,
        )
        .unwrap();
        assert_eq!(loaded.catalog_projects, empty_catalog_projects());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn watch_anchor_catalog_projects_update_only_owned_rows() {
        let move_key = "antigravity:move";
        let drop_key = "antigravity:drop";
        let keep_key = "antigravity:keep";
        let session = |project_id: Option<&str>| {
            if let Some(project_id) = project_id {
                serde_json::json!({"projectId": project_id, "projectLabel": project_id})
            } else {
                serde_json::json!({})
            }
        };
        let mut anchor = UsageAnchor {
            date_key: String::from("2026-11-28"),
            calendar_key: String::from("UTC|gregory"),
            today: serde_json::json!({"sessions": {
                move_key: {}, drop_key: {}, keep_key: {}
            }}),
            month: serde_json::json!({"sessions": {
                move_key: session(Some("p1")),
                drop_key: session(Some("p1")),
                keep_key: {"projectId":"native","projectLabel":"Native"}
            }}),
            all_time: serde_json::json!({"sessions": {}}),
            t3_titles: Value::Null,
            catalog_title_sources: Value::Null,
            catalog_projects: serde_json::json!({
                "today":{},
                "month":{move_key:"p1",drop_key:"p1",keep_key:"p1"},
                "allTime":{},
                "labels":{}
            }),
            session_identity_version: 1,
            today_partitions: Value::Null,
            cursor_snapshot_key: None,
            native_past_ranges: None,
            daily_session_past_days: None,
            pricing_revision: String::from("pricing"),
            source_revision: String::from("source"),
            captured_at_ms: 0,
            wsl_bundle: None,
            wsl_status: None,
        };
        let current_today = serde_json::json!({"sessions": {
            move_key: session(Some("p2")),
            drop_key: session(None),
            keep_key: session(Some("p2"))
        }});
        let current_month = serde_json::json!({"sessions": {
            move_key: session(Some("p2")),
            drop_key: session(None),
            keep_key: session(Some("p2"))
        }});
        let current_all_time = serde_json::json!({"sessions": {}});
        let new_catalog = serde_json::json!({
            "today":{},
            "month":{move_key:"p2"},
            "allTime":{},
            "labels":{"p2":"p2"}
        });
        apply_catalog_projects_to_anchor(
            &mut anchor,
            &new_catalog,
            &[
                ("today", &current_today),
                ("month", &current_month),
                ("allTime", &current_all_time),
            ],
        );
        let sessions = anchor.month["sessions"].as_object().unwrap();
        assert_eq!(sessions[move_key]["projectId"], "p2");
        assert_eq!(sessions[move_key]["projectLabel"], "p2");
        assert!(sessions[drop_key].get("projectId").is_none());
        assert!(sessions[drop_key].get("projectLabel").is_none());
        assert_eq!(sessions[keep_key]["projectId"], "native");
        assert_eq!(sessions[keep_key]["projectLabel"], "Native");
    }

    #[test]
    fn input_invalidation_clears_anchor_and_shared_trusted_key() {
        let mut state = CollectionState::default();
        state
            .cursor_integration
            .set_trusted_snapshot_key(Some(String::from("cursor-key")));
        state.usage_anchor = Some(UsageAnchor {
            date_key: String::from("2026-11-28"),
            calendar_key: String::from("UTC|gregory"),
            today: serde_json::json!({}),
            month: serde_json::json!({}),
            all_time: serde_json::json!({}),
            t3_titles: Value::Null,
            catalog_title_sources: Value::Null,
            catalog_projects: empty_catalog_projects(),
            session_identity_version: 1,
            today_partitions: Value::Null,
            cursor_snapshot_key: Some(String::from("cursor-key")),
            native_past_ranges: None,
            daily_session_past_days: None,
            pricing_revision: String::from("pricing"),
            source_revision: String::from("source"),
            captured_at_ms: 1,
            wsl_bundle: None,
            wsl_status: None,
        });
        clear_input_invalidated_anchor(&mut state);
        assert!(state.usage_anchor.is_none());
        assert_eq!(state.cursor_integration.trusted_snapshot_key(), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_watch_anchor_rolls_over_into_full_scan_with_history() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-rollover-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let yesterday_key = crate::scan::day_key_add_days(&today_key, -1).unwrap();
        let calendar_key = crate::scan::collection_calendar_key(collected_ms).unwrap();
        let log_file = root.join("tokscale-log.jsonl");
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
with open('__LOG__', 'a') as handle:
    handle.write(_dumps({'args': args}) + '\n')
row = {
    'client': 'claude',
    'sessionId': 'rollover-session',
    'totalTokens': 10,
    'inputTokens': 6,
    'outputTokens': 4,
    'costUsd': 0,
    'messageCount': 1,
    'model': 'claude-test-model',
    'date': today,
    'lastUsedAt': today + 'T01:00:00.000Z'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: claude]')
elif 'graph' in args:
    print(_dumps({'contributions': [{
        'date': today,
        'clients': [{
            'client': 'claude',
            'model': 'claude-test-model',
            'tokens': {'input': 6, 'output': 4},
            'cost': 0,
            'messages': 1
        }]
    }]}))
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            name = args[index + 1].split(':', 1)[0]
            window_row = dict(row)
            if name.startswith('d') and len(name) == 11:
                day = name[1:]
                window_row['date'] = day
                window_row['lastUsedAt'] = day + 'T01:00:00.000Z'
            windows[name] = {'entries': [window_row]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [row]}))
"#
        .replace("__TODAY__", &today_key)
        .replace("__LOG__", &log_file.display().to_string());
        let command = fake_tokscale(&script, "rollover-history-test");
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("claude"),
            String::from("--projects"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "rollover-test");
        let empty = usage_period(serde_json::json!([])).unwrap();
        let mut state = CollectionState {
            usage_anchor: Some(UsageAnchor {
                date_key: yesterday_key,
                calendar_key,
                today: empty.clone(),
                month: empty.clone(),
                all_time: empty,
                t3_titles: Value::Null,
                catalog_title_sources: Value::Null,
                catalog_projects: empty_catalog_projects(),
                session_identity_version: 1,
                today_partitions: usage_partitions(serde_json::json!([])).unwrap(),
                cursor_snapshot_key: None,
                native_past_ranges: None,
                daily_session_past_days: None,
                pricing_revision: String::from("anchor-pricing"),
                source_revision: String::from("anchor-source"),
                captured_at_ms: collected_ms - 86_400_000,
                wsl_bundle: None,
                wsl_status: None,
            }),
            ..CollectionState::default()
        };
        let target_clients = vec![String::from("claude")];
        let run = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "rollover-test-host",
            CollectionMode::Watch {
                target_clients: &target_clients,
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            None,
        )
        .await
        .unwrap();
        assert!(run.used_full_scan);
        assert_eq!(
            run.summary["sessionUsageArchiveFullScan"],
            Value::Bool(true)
        );
        let native_days = run.summary["nativeRangeDays"]
            .as_object()
            .unwrap_or_else(|| panic!("full scan must retain archive day input: {}", run.summary));
        assert_eq!(native_days.len(), 29);
        for day in native_days.values() {
            assert_eq!(
                day.as_object().unwrap().keys().collect::<Vec<_>>(),
                ["sessions"]
            );
        }
        assert_eq!(
            native_days.keys().next().map(String::as_str),
            Some(
                crate::scan::day_key_add_days(&today_key, -1)
                    .unwrap()
                    .as_str()
            )
        );
        assert_eq!(
            native_days.keys().next_back().map(String::as_str),
            Some(
                crate::scan::day_key_add_days(&today_key, -29)
                    .unwrap()
                    .as_str()
            )
        );
        // dailySessionSyncEnabled is widget-only: headless never publishes
        // dailySessionPeriods nor persists daily rows in the anchor.
        assert!(run.summary.get("dailySessionPeriods").is_none());
        assert!(
            state
                .usage_anchor
                .as_ref()
                .and_then(|anchor| anchor.daily_session_past_days.as_ref())
                .is_none()
        );
        assert!(state.last_rollover_history_detected);
        assert!(state.last_include_history);
        assert!(state.last_history_scan_succeeded);
        assert_eq!(
            state
                .usage_anchor
                .as_ref()
                .map(|anchor| anchor.date_key.as_str()),
            Some(today_key.as_str())
        );
        assert!(
            run.summary
                .get("history")
                .and_then(|history| history.get("daily"))
                .and_then(Value::as_array)
                .is_some_and(|days| !days.is_empty()),
            "rollover tick must publish normalized graph history: {}",
            run.summary
        );
        let invocations = std::fs::read_to_string(&log_file).unwrap();
        assert!(
            invocations.contains("graph"),
            "fake tokscale log: {invocations}"
        );
        assert!(
            invocations.contains("--window"),
            "fake tokscale log: {invocations}"
        );

        let watch = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "rollover-test-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms + 1_000,
            None,
        )
        .await
        .unwrap();
        assert!(!watch.used_full_scan);
        assert_eq!(
            watch.summary["sessionUsageArchiveFullScan"],
            Value::Bool(false)
        );
        assert!(watch.summary.get("nativeRangeDays").is_none());
        assert!(watch.summary.get("dailySessionPeriods").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_refreshes_t3_parent_links_and_persists_identity_version() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-t3-parent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        crate::t3relations::tests::fixture(&home);
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
rows = [
    {'client': 'codex', 'sessionId': 'parent-native', 'totalTokens': 30, 'costUsd': 0, 'model': 'm', 'date': today},
    {'client': 'claude', 'sessionId': 'child-native', 'totalTokens': 20, 'costUsd': 0, 'model': 'm', 'date': today},
]
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options]\n--client <clients> [possible values: codex, claude]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            name = args[index + 1].split(':', 1)[0]
            windows[name] = {'entries': rows}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': rows}))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "t3-parent-link-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("codex,claude"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "t3-parent-test");
        let mut state = CollectionState::default();
        let initial = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "t3-parent-host",
            CollectionMode::Full {
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            None,
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            let child = &initial.summary[period]["sessions"]["claude:child-native"];
            assert_eq!(child["t3ThreadId"], "child");
            assert_eq!(child["parentSessionId"], "parent-native");
            assert_eq!(child["parentClient"], "codex");
            assert_eq!(child["t3ParentLink"], true);
        }
        assert_eq!(
            state
                .usage_anchor
                .as_ref()
                .unwrap()
                .session_identity_version,
            3
        );
        let saved_anchor: Value = serde_json::from_str(
            &std::fs::read_to_string(data_dir.join("collector-anchor.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved_anchor["sessionIdentityVersion"], 3);

        // Simulate a pre-identity anchor. The next watch tick must upgrade the
        // retained month/allTime rows in place without rescanning their usage.
        {
            let anchor = state.usage_anchor.as_mut().unwrap();
            anchor.session_identity_version = 1;
            for period in [&mut anchor.today, &mut anchor.month, &mut anchor.all_time] {
                if let Some(row) = period
                    .get_mut("sessions")
                    .and_then(Value::as_object_mut)
                    .and_then(|sessions| sessions.get_mut("claude:child-native"))
                    .and_then(Value::as_object_mut)
                {
                    row.shift_remove("t3ThreadId");
                    row.shift_remove("parentSessionId");
                    row.shift_remove("parentClient");
                    row.shift_remove("t3ParentLink");
                }
            }
        }
        let upgraded = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "t3-parent-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms + 500,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            upgraded.summary["month"]["sessions"]["claude:child-native"]["parentSessionId"],
            "parent-native"
        );
        assert_eq!(
            state
                .usage_anchor
                .as_ref()
                .unwrap()
                .session_identity_version,
            3
        );
        assert_eq!(
            state.usage_anchor.as_ref().unwrap().month["sessions"]["claude:child-native"]["parentSessionId"],
            "parent-native"
        );

        let db = rusqlite::Connection::open(home.join(".t3/userdata/statev2.sqlite")).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-11-25' WHERE thread_id = 'parent'",
            [],
        )
        .unwrap();
        drop(db);
        let watch = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "t3-parent-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms + 1_000,
            None,
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            let child = &watch.summary[period]["sessions"]["claude:child-native"];
            assert_eq!(child["t3ThreadId"], "child", "{period}");
            assert!(child.get("parentSessionId").is_none(), "{period}");
            assert!(child.get("parentClient").is_none(), "{period}");
            assert!(child.get("t3ParentLink").is_none(), "{period}");
            assert_eq!(child["totalTokens"], 20, "{period}");
        }
        let anchor = state.usage_anchor.as_ref().unwrap();
        let retained = &anchor.month["sessions"]["claude:child-native"];
        assert!(retained.get("parentSessionId").is_none());
        assert_eq!(anchor.session_identity_version, 3);
        let partition = &anchor.today_partitions["claude"]["sessions"]["claude:child-native"];
        assert!(partition.get("parentSessionId").is_none());
        let saved_anchor: Value = serde_json::from_str(
            &std::fs::read_to_string(data_dir.join("collector-anchor.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved_anchor["sessionIdentityVersion"], 3);
        assert!(
            saved_anchor["month"]["sessions"]["claude:child-native"]
                .get("parentSessionId")
                .is_none()
        );
        let ranged = &saved_anchor["nativePastRanges"]["periods"]["yesterday"]["sessions"]["claude:child-native"];
        assert_eq!(ranged["t3ThreadId"], "child");
        assert!(ranged.get("parentSessionId").is_none());
        assert_eq!(ranged["totalTokens"], 20);
        let pricing = pricing_revision(&env).unwrap();
        let source = crate::sources::scan_source_fingerprint(
            "codex,claude",
            &env,
            &home.to_string_lossy(),
            crate::pricing::host_platform(),
        )
        .unwrap();
        let restored = trusted_usage_anchor_with_revision(
            &data_dir,
            "codex,claude",
            &config.all_time_since,
            config.projects_enabled,
            &pricing,
            &source,
            collected_ms,
        )
        .unwrap();
        assert_eq!(restored.session_identity_version, 3);
        assert!(
            restored.month["sessions"]["claude:child-native"]
                .get("parentSessionId")
                .is_none()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_propagates_t3_title_renames_misses_and_invalidation() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-t3-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'claude',
    'sessionId': 'native',
    'totalTokens': 10,
    'inputTokens': 6,
    'outputTokens': 4,
    'cacheReadTokens': 0,
    'cacheCreationTokens': 0,
    'costUsd': 0,
    'messageCount': 1,
    'model': 'claude-test-model',
    'sessionTitle': 'Scan label',
    'firstUserMessage': 'private scan prompt',
    'customTitle': 'private custom title',
    'date': today,
    'lastUsedAt': today + 'T01:00:00.000Z'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: claude]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            name = args[index + 1].split(':', 1)[0]
            windows[name] = {'entries': [dict(row)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [row]}))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "t3-watch-metadata-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("claude"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "t3-watch-test");
        let mut state = CollectionState::default();
        let t3_dir = home.join(".t3/userdata");
        std::fs::create_dir_all(&t3_dir).unwrap();
        let t3_file = t3_dir.join("statev2.sqlite");
        let db = rusqlite::Connection::open(&t3_file).unwrap();
        db.execute_batch("CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, title TEXT, deleted_at TEXT, updated_at TEXT);CREATE TABLE orchestration_v2_projection_provider_threads (thread_id TEXT, driver TEXT, provider TEXT, payload_json TEXT);").unwrap();
        drop(db);

        let initial = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "t3-watch-host",
            CollectionMode::Full {
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            Some("UTC"),
        )
        .await
        .unwrap();
        assert_eq!(
            initial.summary["today"]["sessions"]["claude:native"]["title"],
            "Scan label"
        );

        let db = rusqlite::Connection::open(&t3_file).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_threads VALUES ('app','Late T3 title',NULL,'2026-01-01')", []).unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('app','claudeAgent',NULL,?)",
            [String::from("{\"nativeThreadRef\":{\"driver\":\"claudeAgent\",\"nativeId\":\"native\"}}")],
        ).unwrap();
        drop(db);
        let watch = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "t3-watch-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms + 1_000,
            Some("UTC"),
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                watch.summary[period]["sessions"]["claude:native"]["title"],
                "Late T3 title"
            );
            assert_eq!(
                watch.summary[period]["totalTokens"],
                initial.summary[period]["totalTokens"]
            );
        }
        assert_eq!(
            state.usage_anchor.as_ref().unwrap().t3_titles["claude:native"],
            Value::String(String::from("Late T3 title"))
        );
        let saved_anchor_text =
            std::fs::read_to_string(data_dir.join("collector-anchor.json")).unwrap();
        assert!(!saved_anchor_text.contains("private scan prompt"));
        assert!(!saved_anchor_text.contains("private custom title"));
        let saved_anchor: Value = serde_json::from_str(&saved_anchor_text).unwrap();
        assert_eq!(saved_anchor["t3Titles"]["claude:native"], "Late T3 title");
        assert!(saved_anchor["catalogProjects"].get("today").is_some());
        // dailySessionSyncEnabled is widget-only: no daily rows exist in
        // headless, so there is nothing for the t3 identity to propagate into.
        assert!(watch.summary.get("dailySessionPeriods").is_none());

        let hidden = t3_dir.join("statev2.sqlite.hidden");
        std::fs::rename(&t3_file, &hidden).unwrap();
        let missed = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "t3-watch-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms + 2_000,
            Some("UTC"),
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                missed.summary[period]["sessions"]["claude:native"]["title"],
                "Late T3 title"
            );
        }
        assert!(missed.summary.get("dailySessionPeriods").is_none());

        std::fs::rename(&hidden, &t3_file).unwrap();
        let db = rusqlite::Connection::open(&t3_file).unwrap();
        db.execute("UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-01-02' WHERE thread_id = 'app'", []).unwrap();
        drop(db);
        let invalidated = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "t3-watch-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms + 3_000,
            Some("UTC"),
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                invalidated.summary[period]["sessions"]["claude:native"]["title"],
                "Scan label"
            );
            assert_eq!(
                invalidated.summary[period]["totalTokens"],
                initial.summary[period]["totalTokens"]
            );
        }
        assert!(invalidated.summary.get("dailySessionPeriods").is_none());
        assert_eq!(
            invalidated.summary["today"]["sessions"]["claude:native"].get("t3Title"),
            None
        );
        assert_eq!(
            state.usage_anchor.as_ref().unwrap().t3_titles["claude:native"],
            Value::Null
        );

        for summary in [&initial.summary, &watch.summary, &invalidated.summary] {
            let serialized = jssemantics::stringify(summary);
            assert!(!serialized.contains("private scan prompt"));
            assert!(!serialized.contains("private custom title"));
        }
        let device_id = initial.summary["deviceId"].as_str().unwrap().to_string();
        let (hub, server) = ingest_recorder(5, &device_id);
        let title_sync = crate::titlesync::AgentTitleSync::new(&data_dir);
        let mut uploader = crate::upload::SyncUploader::default();
        for summary in [&initial.summary, &watch.summary, &invalidated.summary] {
            let title_options = title_sync.negotiate(&hub, &device_id, None, true).await;
            assert_eq!(
                title_options,
                crate::titlenegotiator::TitleSyncOptions::enabled(7)
            );
            uploader
                .post_usage_with_titles(&hub, "", summary, title_options)
                .await
                .unwrap();
        }
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 5);
        assert_eq!(requests[0].0, "/api/sync/content");
        assert_eq!(requests[1].0, format!("/api/sync/titles/{device_id}"));
        assert_eq!(requests[1].1, "{\"enabled\":true}");
        assert!(requests[2..].iter().all(|(path, _)| path == "/api/ingest"));
        let titles: Vec<String> = requests[2..]
            .iter()
            .map(|(_, body)| {
                let payload: Value = serde_json::from_str(body).unwrap();
                assert_eq!(payload["sessionTitleSyncGeneration"], 7);
                assert_eq!(
                    payload["today"]["sessions"]["claude:native"]["totalTokens"],
                    10
                );
                assert_eq!(
                    payload["today"]["sessions"]["claude:native"]["inputTokens"],
                    6
                );
                assert_eq!(
                    payload["today"]["sessions"]["claude:native"]["outputTokens"],
                    4
                );
                assert_eq!(payload["today"]["sessions"]["claude:native"]["costUsd"], 0);
                assert_eq!(
                    payload["today"]["sessions"]["claude:native"]["messageCount"],
                    1
                );
                assert_eq!(
                    payload["today"]["sessions"]["claude:native"]["contextTokens"],
                    0
                );
                assert_eq!(
                    payload["today"]["sessions"]["claude:native"]["contextWindow"],
                    0
                );
                assert!(
                    payload["today"]["sessions"]["claude:native"]
                        .get("turnEnded")
                        .is_none()
                );
                assert!(!body.contains("private scan prompt"));
                assert!(!body.contains("private custom title"));
                assert!(!body.contains("nativeSessions"));
                payload["today"]["sessions"]["claude:native"]["title"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(titles, ["Scan label", "Late T3 title", "Scan label"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_antigravity_native_t3_fallback_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-antigravity-title-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'antigravity', 'sessionId': 'native', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'antigravity-test-model',
    'sessionTitle': 'Scan label', 'date': today, 'lastUsedAt': today + 'T01:00:00.000Z'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: antigravity]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [row]}))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "antigravity-title-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("antigravity"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "antigravity-title-watch-test");
        let mut state = CollectionState::default();
        let t3_file = crate::t3relations::tests::fixture(&home);
        let native_db = home.join(".gemini/antigravity/conversation_summaries.db");
        std::fs::create_dir_all(native_db.parent().unwrap()).unwrap();
        let db = rusqlite::Connection::open(&native_db).unwrap();
        db.execute_batch("CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY,title TEXT,preview TEXT,workspace_uris TEXT,parent_conversation_id TEXT,agent_name TEXT)").unwrap();
        db.execute(
            "INSERT INTO conversation_summaries VALUES ('native','Native catalog',NULL,NULL,NULL,NULL)",
            [],
        )
        .unwrap();
        drop(db);

        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "antigravity-title-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        assert_eq!(
            initial.summary["today"]["sessions"]["antigravity:native"]["title"],
            "Native catalog"
        );

        let db = rusqlite::Connection::open(&t3_file).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_threads SET title = 'T3 title' WHERE thread_id = 'parent'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('ap','parent','antigravity',?)",
            [String::from("{\"nativeThreadRef\":{\"nativeId\":\"native\",\"driver\":\"antigravity\",\"strength\":\"strong\"}}")],
        )
        .unwrap();
        drop(db);
        let titled = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                titled.summary[period]["sessions"]["antigravity:native"]["title"],
                "T3 title"
            );
            assert_eq!(
                titled.summary[period]["totalTokens"],
                initial.summary[period]["totalTokens"]
            );
        }
        let anchor = state.usage_anchor.as_ref().unwrap();
        assert_eq!(
            anchor.catalog_title_sources["antigravity:native"]["native"],
            native_db.to_string_lossy().as_ref()
        );
        assert_eq!(
            anchor.catalog_title_sources["antigravity:native"]["t3"],
            t3_file.to_string_lossy().as_ref()
        );
        let saved_anchor: Value = serde_json::from_str(
            &std::fs::read_to_string(data_dir.join("collector-anchor.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            saved_anchor["catalogTitleSources"]["antigravity:native"]["t3"],
            t3_file.to_string_lossy().as_ref()
        );

        let db = rusqlite::Connection::open(&t3_file).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_threads SET title = 'New thread' WHERE thread_id = 'parent'",
            [],
        )
        .unwrap();
        drop(db);
        let fallback = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 2_000
        );
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                fallback.summary[period]["sessions"]["antigravity:native"]["title"],
                "Native catalog"
            );
            assert_eq!(
                fallback.summary[period]["totalTokens"],
                initial.summary[period]["totalTokens"]
            );
            assert_eq!(
                fallback.summary[period]["sessions"]["antigravity:native"]["costUsd"],
                initial.summary[period]["sessions"]["antigravity:native"]["costUsd"]
            );
        }

        let db = rusqlite::Connection::open(&native_db).unwrap();
        db.execute(
            "UPDATE conversation_summaries SET title = '', preview = NULL, agent_name = NULL WHERE conversation_id = 'native'",
            [],
        )
        .unwrap();
        drop(db);
        let cleared = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 3_000
        );
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                cleared.summary[period]["sessions"]["antigravity:native"]["title"],
                "Scan label"
            );
            assert_eq!(
                cleared.summary[period]["totalTokens"],
                initial.summary[period]["totalTokens"]
            );
        }
        assert_eq!(
            state.usage_anchor.as_ref().unwrap().t3_titles["antigravity:native"],
            Value::Null
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_droid_index_metadata_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-droid-index-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        let override_home = root.join("relocated");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(override_home.join(".factory/cache")).unwrap();
        std::fs::write(
            override_home.join(".factory/cache/session-discovery-index.json"),
            r#"{"entries":{"s1":{"id":"s1","title":"Wrong override title"}}}"#,
        )
        .unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'droid', 'sessionId': 's1', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'droid-test-model',
    'sessionTitle': 'Scan label', 'date': today
}
scan_session = {
    'client': 'droid', 'sessionId': 's1',
    'firstActiveMs': 1500, 'lastActiveMs': 5000, 'title': 'Scan label'
}
payload = {'entries': [dict(row)], 'sessions': [dict(scan_session)]}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: droid]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)], 'sessions': [dict(scan_session)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps(payload))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "droid-index-watch-test");
        let env = HashMap::from([
            (String::from("HOME"), home.to_string_lossy().into_owned()),
            (
                String::from("FACTORY_HOME_OVERRIDE"),
                override_home.to_string_lossy().into_owned(),
            ),
            (
                String::from("TOKSCALE_EXTRA_DIRS"),
                String::from("droid:/elsewhere"),
            ),
        ]);
        let argv = vec![
            String::from("--clients"),
            String::from("droid"),
            String::from("--projects"),
            String::from("1"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "droid-index-watch-test");
        let index_dir = home.join(".factory/cache");
        std::fs::create_dir_all(&index_dir).unwrap();
        let index_path = index_dir.join("session-discovery-index.json");
        let write_index = |title: &str| {
            std::fs::write(
                &index_path,
                format!(
                    r#"{{"entries":{{"s1":{{"id":"s1","title":"{}","cwd":"/workspace/private-droid","createdTimeMs":1000,"modifiedTimeMs":4000}}}}}}"#,
                    title
                ),
            )
            .unwrap();
        };
        write_index("Droid index title");
        let mut state = CollectionState::default();

        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "droid-index-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        let expected_project =
            crate::sessionmeta::project_identity("/workspace/private-droid", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"]["droid:s1"];
            assert_eq!(
                row["title"], "Droid index title",
                "{period}: index title wins over the scan label"
            );
            assert_eq!(row["projectId"], expected_project["projectId"]);
            assert_eq!(row["projectLabel"], "private-droid");
            assert_eq!(
                row["startedAt"], "1970-01-01T00:00:01.000Z",
                "{period}: earliest scan/index start wins"
            );
            assert_eq!(
                row["lastUsedAt"], "1970-01-01T00:00:05.000Z",
                "{period}: latest scan/index activity wins"
            );
            assert_eq!(row["totalTokens"], 10);
            assert_eq!(row["costUsd"], 0.5);
            assert!(
                row.get("turnEnded").is_none(),
                "{period}: index evidence never synthesizes turn state"
            );
            assert!(row.get("nativeSessions").is_none());
        }
        let serialized = serde_json::to_string(&initial.summary).unwrap();
        assert!(!serialized.contains("/workspace/private-droid"));
        assert!(!serialized.contains("Wrong override title"));

        write_index("Renamed droid index");
        let renamed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &renamed.summary[period]["sessions"]["droid:s1"];
            let before = &initial.summary[period]["sessions"]["droid:s1"];
            assert_eq!(
                row["title"], "Renamed droid index",
                "{period}: watch propagation carries the updated index identity"
            );
            assert_eq!(row["projectId"], before["projectId"]);
            assert_eq!(row["startedAt"], before["startedAt"]);
            assert_eq!(row["lastUsedAt"], before["lastUsedAt"]);
            assert_eq!(
                row["totalTokens"], before["totalTokens"],
                "{period}: index metadata does not alter token accounting"
            );
            assert_eq!(
                row["costUsd"], before["costUsd"],
                "{period}: index metadata does not alter cost accounting"
            );
            assert!(row.get("turnEnded").is_none());
        }

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_devin_sessions_db_metadata_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-devin-db-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'devin-cli', 'sessionId': 's1', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'swe-2-max',
    'sessionTitle': 'Scan label', 'date': today
}
scan_session = {
    'client': 'devin-cli', 'sessionId': 's1',
    'firstActiveMs': 1500, 'lastActiveMs': 5000, 'title': 'Scan label'
}
payload = {'entries': [dict(row)], 'sessions': [dict(scan_session)]}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: devin-cli,devin-desktop]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)], 'sessions': [dict(scan_session)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps(payload))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "devin-db-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("devin"),
            String::from("--projects"),
            String::from("1"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "devin-db-watch-test");
        let db_path = home.join(".local/share/devin/cli/sessions.db");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        {
            let db = rusqlite::Connection::open(&db_path).unwrap();
            db.execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, title TEXT, working_directory TEXT, created_at INTEGER, last_activity_at INTEGER)",
            )
            .unwrap();
            db.execute(
                "INSERT INTO sessions VALUES ('s1', 'Devin db title', '/workspace/private-devin', 1, 4)",
                [],
            )
            .unwrap();
        }
        let write_title = |title: &str| {
            {
                let db = rusqlite::Connection::open(&db_path).unwrap();
                db.execute("UPDATE sessions SET title = ? WHERE id = 's1'", [title])
                    .unwrap();
            }
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&db_path)
                .unwrap();
            file.set_modified(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(2_000_000),
            )
            .unwrap();
        };
        let mut state = CollectionState::default();

        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "devin-db-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        let expected_project =
            crate::sessionmeta::project_identity("/workspace/private-devin", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"]["devin:s1"];
            assert_eq!(
                row["title"], "Devin db title",
                "{period}: database title wins over the scan label"
            );
            assert_eq!(row["projectId"], expected_project["projectId"]);
            assert_eq!(row["projectLabel"], "private-devin");
            assert_eq!(
                row["startedAt"], "1970-01-01T00:00:01.000Z",
                "{period}: earliest scan/database start wins"
            );
            assert_eq!(
                row["lastUsedAt"], "1970-01-01T00:00:05.000Z",
                "{period}: latest scan/database activity wins"
            );
            assert_eq!(row["totalTokens"], 10);
            assert_eq!(row["costUsd"], 0.5);
            assert!(
                row.get("turnEnded").is_none(),
                "{period}: sessions.db never synthesizes turn state"
            );
            assert!(row.get("nativeSessions").is_none());
        }
        let serialized = serde_json::to_string(&initial.summary).unwrap();
        assert!(!serialized.contains("/workspace/private-devin"));

        write_title("Renamed devin db title");
        let renamed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &renamed.summary[period]["sessions"]["devin:s1"];
            let before = &initial.summary[period]["sessions"]["devin:s1"];
            assert_eq!(
                row["title"], "Renamed devin db title",
                "{period}: fingerprint invalidation reaches watch propagation"
            );
            assert_eq!(row["projectId"], before["projectId"]);
            assert_eq!(row["startedAt"], before["startedAt"]);
            assert_eq!(row["lastUsedAt"], before["lastUsedAt"]);
            assert_eq!(
                row["totalTokens"], before["totalTokens"],
                "{period}: metadata does not alter token accounting"
            );
            assert_eq!(
                row["costUsd"], before["costUsd"],
                "{period}: metadata does not alter cost accounting"
            );
            assert!(row.get("turnEnded").is_none());
        }

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_zcode_db_metadata_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-zcode-db-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
def usage_row(session_id, tokens, cost):
    return {
        'client': 'zcode', 'sessionId': session_id, 'totalTokens': tokens,
        'inputTokens': tokens - 2, 'outputTokens': 2, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
        'costUsd': cost, 'messageCount': 1, 'model': 'glm-test', 'date': today
    }
rows = [usage_row('zparent', 10, 0.5), usage_row('zchild', 6, 0.25)]
payload = {'entries': [dict(row) for row in rows]}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: zcode]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row) for row in rows]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps(payload))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "zcode-db-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("zcode"),
            String::from("--projects"),
            String::from("1"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "zcode-db-watch-test");
        let db_path = home.join(".zcode/cli/db/db.sqlite");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        {
            let db = rusqlite::Connection::open(&db_path).unwrap();
            db.execute_batch(
                "CREATE TABLE session (
                    id text primary key, project_id text, slug text, directory text,
                    title text, version text, time_created integer, time_updated integer,
                    task_type text, parent_id text
                )",
            )
            .unwrap();
            db.execute(
                "INSERT INTO session VALUES ('zparent', 'p', 's', '/workspace/private-zcode', 'ZCode parent title', '1', 100, 200, 'interactive', NULL)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO session VALUES ('zchild', 'p', 's', '/workspace/private-zcode-child', 'ZCode child title', '1', 100, 200, 'interactive', NULL)",
                [],
            )
            .unwrap();
        }
        let touch_db = |seconds: u64| {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&db_path)
                .unwrap();
            file.set_modified(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds),
            )
            .unwrap();
        };
        touch_db(1_000_000);
        let write_metadata =
            |parent_title: &str, child_task_type: &str, child_parent: Option<&str>| {
                {
                    let db = rusqlite::Connection::open(&db_path).unwrap();
                    db.execute(
                        "UPDATE session SET title = ? WHERE id = 'zparent'",
                        [parent_title],
                    )
                    .unwrap();
                    db.execute(
                        "UPDATE session SET task_type = ?, parent_id = ? WHERE id = 'zchild'",
                        (child_task_type, child_parent),
                    )
                    .unwrap();
                }
                touch_db(2_000_000);
            };
        let mut state = CollectionState::default();

        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "zcode-db-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        for period in ["today", "month", "allTime"] {
            let parent = &initial.summary[period]["sessions"]["zcode:zparent"];
            let child = &initial.summary[period]["sessions"]["zcode:zchild"];
            assert_eq!(parent["title"], "ZCode parent title", "{period}");
            assert_eq!(child["title"], "ZCode child title", "{period}");
            assert!(
                child.get("parentSessionId").is_none(),
                "{period}: interactive rows have no parent evidence"
            );
            for row in [parent, child] {
                assert!(
                    row.get("startedAt")
                        .is_none_or(|value| value.as_str() == Some("")),
                    "{period}"
                );
                assert!(
                    row.get("lastUsedAt")
                        .is_none_or(|value| value.as_str() == Some("")),
                    "{period}"
                );
                assert!(
                    row.get("projectId")
                        .is_none_or(|value| value.as_str() == Some("")),
                    "{period}"
                );
                assert_eq!(row.get("turnEnded"), None, "{period}");
                assert_eq!(row.get("nativeSessions"), None, "{period}");
            }
            assert_eq!(parent["totalTokens"], 10, "{period}");
            assert_eq!(parent["costUsd"], 0.5, "{period}");
            assert_eq!(child["totalTokens"], 6, "{period}");
            assert_eq!(child["costUsd"], 0.25, "{period}");
        }
        let serialized = serde_json::to_string(&initial.summary).unwrap();
        assert!(!serialized.contains("/workspace/private-zcode"));
        assert!(!serialized.contains(".zcode/cli/db/db.sqlite"));

        write_metadata("Renamed zcode parent", "workflow_child", Some("zparent"));
        let renamed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            let parent = &renamed.summary[period]["sessions"]["zcode:zparent"];
            let child = &renamed.summary[period]["sessions"]["zcode:zchild"];
            let before_parent = &initial.summary[period]["sessions"]["zcode:zparent"];
            let before_child = &initial.summary[period]["sessions"]["zcode:zchild"];
            assert_eq!(parent["title"], "Renamed zcode parent", "{period}");
            assert_eq!(child["title"], "ZCode child title", "{period}");
            assert_eq!(
                child["parentSessionId"], "zparent",
                "{period}: parent evidence propagates across collection periods"
            );
            assert_eq!(
                parent["totalTokens"], before_parent["totalTokens"],
                "{period}"
            );
            assert_eq!(parent["costUsd"], before_parent["costUsd"], "{period}");
            assert_eq!(
                child["totalTokens"], before_child["totalTokens"],
                "{period}"
            );
            assert_eq!(child["costUsd"], before_child["costUsd"], "{period}");
            assert_eq!(parent.get("turnEnded"), None, "{period}");
            assert_eq!(child.get("turnEnded"), None, "{period}");
            assert!(
                parent
                    .get("startedAt")
                    .is_none_or(|value| value.as_str() == Some("")),
                "{period}"
            );
            assert!(
                child
                    .get("startedAt")
                    .is_none_or(|value| value.as_str() == Some("")),
                "{period}"
            );
            for row in [parent, child] {
                assert!(
                    row.get("lastUsedAt")
                        .is_none_or(|value| value.as_str() == Some("")),
                    "{period}"
                );
                assert!(
                    row.get("projectId")
                        .is_none_or(|value| value.as_str() == Some("")),
                    "{period}"
                );
            }
        }

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_grok_summary_metadata_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-grok-summary-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'grok', 'sessionId': 'gs', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'scan-model', 'date': today,
    'turnEnded': False, 'contextWindow': 1000, 'contextTokens': 12,
    'lastUsedAt': '2026-01-01T00:00:00.000Z'
}
payload = {'entries': [dict(row)]}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: grok]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps(payload))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "grok-summary-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("grok"),
            String::from("--projects"),
            String::from("1"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "grok-summary-watch-test");
        let summary_path = home.join(".grok/sessions/%2Fworkspace%2Fprivate-grok/gs/summary.json");
        std::fs::create_dir_all(summary_path.parent().unwrap()).unwrap();
        let write_summary = |title: &str, model: &str, cwd: &str, last_active: &str| {
            std::fs::write(
                &summary_path,
                serde_json::json!({
                    "info": {"id":"gs", "cwd":cwd},
                    "created_at":"2027-09-28T12:35:29.829384700Z",
                    "updated_at":"2027-09-28T12:56:30.856000000Z",
                    "last_active_at":last_active,
                    "generated_title":title,
                    "current_model_id":model
                })
                .to_string(),
            )
            .unwrap();
        };
        write_summary(
            " Initial   Grok title ",
            " Grok-Code-Fast-1 ",
            "/workspace/private-grok",
            "2027-09-28T12:51:40.045452400Z",
        );
        let mut state = CollectionState::default();
        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "grok-summary-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        let initial_project =
            crate::sessionmeta::project_identity("/workspace/private-grok", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"]["grok:gs"];
            assert_eq!(row["title"], "Initial Grok title", "{period}");
            assert_eq!(row["startedAt"], "2027-09-28T12:35:29.829Z", "{period}");
            assert_eq!(row["lastUsedAt"], "2027-09-28T12:51:40.045Z", "{period}");
            assert_eq!(row["latestModel"], "grok-code-fast-1", "{period}");
            assert_eq!(row["projectId"], initial_project["projectId"], "{period}");
            assert_eq!(
                row["projectLabel"], initial_project["projectLabel"],
                "{period}"
            );
            assert_eq!(row["totalTokens"], 10, "{period}");
            assert_eq!(row["costUsd"], 0.5, "{period}");
        }
        let serialized = serde_json::to_string(&initial.summary).unwrap();
        assert!(!serialized.contains("/workspace/private-grok"));
        assert!(!serialized.contains(".grok/sessions"));
        assert!(!serialized.contains("summary.json"));

        write_summary(
            "Renamed Grok title",
            " Other-Model ",
            "/workspace/other-private-grok",
            "2027-09-29T01:02:03.123456789Z",
        );
        let renamed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        let renamed_project =
            crate::sessionmeta::project_identity("/workspace/other-private-grok", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &renamed.summary[period]["sessions"]["grok:gs"];
            let before = &initial.summary[period]["sessions"]["grok:gs"];
            assert_eq!(row["title"], "Renamed Grok title", "{period}");
            assert_eq!(row["startedAt"], "2027-09-28T12:35:29.829Z", "{period}");
            assert_eq!(row["lastUsedAt"], "2027-09-29T01:02:03.123Z", "{period}");
            assert_eq!(row["latestModel"], "other-model", "{period}");
            assert_eq!(row["projectId"], renamed_project["projectId"], "{period}");
            assert_eq!(
                row["projectLabel"], renamed_project["projectLabel"],
                "{period}"
            );
            assert_eq!(row["totalTokens"], before["totalTokens"], "{period}");
            assert_eq!(row["costUsd"], before["costUsd"], "{period}");
            assert_eq!(row["turnEnded"], before["turnEnded"], "{period}");
            assert_eq!(row["contextWindow"], before["contextWindow"], "{period}");
            assert_eq!(row["contextTokens"], before["contextTokens"], "{period}");
            assert_eq!(
                row.get("nativeSessions"),
                before.get("nativeSessions"),
                "{period}"
            );
        }
        let serialized = serde_json::to_string(&renamed.summary).unwrap();
        assert!(!serialized.contains("/workspace/other-private-grok"));
        assert!(!serialized.contains(".grok/sessions"));
        assert!(!serialized.contains("summary.json"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_kimi_state_metadata_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-kimi-state-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script=r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args=sys.argv[1:]
row={'client':'kimi','sessionId':'session_k','totalTokens':10,'inputTokens':6,'outputTokens':4,'cacheReadTokens':0,'cacheCreationTokens':0,'costUsd':0.5,'messageCount':1,'model':'scan-model','date':'__TODAY__'}
if '--help' in args or '-h' in args: print('Usage: tokscale [options] [command]\n--client <clients> [possible values: kimi]')
elif '--window' in args:
 w={};i=0
 while i<len(args):
  if args[i]=='--window' and i+1<len(args): w[args[i+1].split(':',1)[0]]={'entries':[dict(row)]};i+=2
  else:i+=1
 print(_dumps({'schemaVersion':1,'windows':w}))
else: print(_dumps({'entries':[dict(row)]}))
"#.replace("__TODAY__",&today_key);
        let command = fake_tokscale(&script, "kimi-state-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let config = crate::config::config_from(
            &[
                String::from("--clients"),
                String::from("kimi"),
                String::from("--projects"),
                String::from("1"),
                String::from("--history"),
                String::from("0"),
            ],
            &env,
            "kimi-state-watch-test",
        );
        let state_path = home.join(".kimi-code/sessions/wd/session_k/state.json");
        std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        let write_state = |title: &str, cwd: &str, updated: &str| {
            std::fs::write(&state_path,serde_json::json!({
            "version":2,"cwd":cwd,"createdAt":"2027-09-28T12:35:29.829Z","updatedAt":updated,"title":title,"titleKind":"generated"
        }).to_string()).unwrap()
        };
        write_state(
            " Initial   Kimi title ",
            "/workspace/private-kimi",
            "2027-09-28T12:51:40.045Z",
        );
        let mut state = CollectionState::default();
        macro_rules! collect_once {
            ($mode:expr,$at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "kimi-state-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false
            },
            collected_ms
        );
        let first_project =
            crate::sessionmeta::project_identity("/workspace/private-kimi", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"]["kimi:session_k"];
            assert_eq!(row["title"], "Initial Kimi title", "{period}");
            assert_eq!(row["startedAt"], "2027-09-28T12:35:29.829Z", "{period}");
            assert_eq!(row["lastUsedAt"], "2027-09-28T12:51:40.045Z", "{period}");
            assert_eq!(row["projectId"], first_project["projectId"], "{period}");
            assert_eq!(row["totalTokens"], 10, "{period}");
            assert_eq!(row["costUsd"], 0.5, "{period}");
        }
        assert!(
            !serde_json::to_string(&initial.summary)
                .unwrap()
                .contains("/workspace/private-kimi")
        );
        write_state(
            "Renamed Kimi title",
            "/workspace/other-private-kimi",
            "2027-09-29T01:02:03.123Z",
        );
        let renamed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false
            },
            collected_ms + 1000
        );
        let second_project =
            crate::sessionmeta::project_identity("/workspace/other-private-kimi", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &renamed.summary[period]["sessions"]["kimi:session_k"];
            let before = &initial.summary[period]["sessions"]["kimi:session_k"];
            assert_eq!(row["title"], "Renamed Kimi title", "{period}");
            assert_eq!(row["lastUsedAt"], "2027-09-29T01:02:03.123Z", "{period}");
            assert_eq!(row["projectId"], second_project["projectId"], "{period}");
            assert_eq!(row["totalTokens"], before["totalTokens"], "{period}");
            assert_eq!(row["costUsd"], before["costUsd"], "{period}");
            assert_eq!(row["turnEnded"], before["turnEnded"], "{period}");
            assert_eq!(row["contextWindow"], before["contextWindow"], "{period}");
            assert_eq!(row["contextTokens"], before["contextTokens"], "{period}");
            assert_eq!(
                row.get("nativeSessions"),
                before.get("nativeSessions"),
                "{period}"
            );
        }
        let serialized = serde_json::to_string(&renamed.summary).unwrap();
        assert!(!serialized.contains("/workspace/other-private-kimi"));
        assert!(!serialized.contains("state.json"));
        assert!(!serialized.contains(".kimi-code"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_dsh_transcript_metadata_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-dsh-transcript-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args=sys.argv[1:]
row={'client':'dsh','sessionId':'session_d','totalTokens':10,'inputTokens':6,'outputTokens':4,'cacheReadTokens':0,'cacheCreationTokens':0,'costUsd':0.5,'messageCount':1,'model':'scan-model','date':'__TODAY__'}
if '--help' in args or '-h' in args: print('Usage: tokscale [options] [command]\n--client <clients> [possible values: dsh]')
elif '--window' in args:
 w={};i=0
 while i<len(args):
  if args[i]=='--window' and i+1<len(args): w[args[i+1].split(':',1)[0]]={'entries':[dict(row)]};i+=2
  else:i+=1
 print(_dumps({'schemaVersion':1,'windows':w}))
else: print(_dumps({'entries':[dict(row)]}))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "dsh-transcript-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let config = crate::config::config_from(
            &[
                String::from("--clients"),
                String::from("dsh"),
                String::from("--projects"),
                String::from("1"),
                String::from("--history"),
                String::from("0"),
            ],
            &env,
            "dsh-transcript-watch-test",
        );
        let transcript = home.join(".dsh/sessions/project/session_d/session.jsonl.zstd");
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let encode = |text: &str| zstd::stream::encode_all(text.as_bytes(), 1).unwrap();
        let header = serde_json::json!({
            "type":"session",
            "id":"session_d",
            "createdAt":1750000000000_i64,
            "cwd":"/workspace/private-dsh"
        })
        .to_string()
            + "\n";
        let initial_title = serde_json::json!({
            "type":"session/title",
            "data":{"title":"  Initial   DSH title  "}
        })
        .to_string()
            + "\n";
        let private_noise = concat!(
            "{\"type\":\"message\",\"data\":{\"content\":\"private prompt\"}}\n",
            "{\"type\":\"tool\",\"data\":{\"output\":\"private tool output\"}}\n"
        );
        let mut initial_bytes = encode(&header);
        initial_bytes.extend_from_slice(&encode(&(initial_title + private_noise)));
        std::fs::write(&transcript, &initial_bytes).unwrap();
        let file_iso = |path: &PathBuf| {
            let metadata = std::fs::metadata(path).unwrap();
            let duration = metadata
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            // Node's `stat.mtime`: fractional milliseconds through `Math.round`.
            let ms = duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6;
            crate::archivehelpers::iso_string((ms + 0.5).floor() as i64)
        };
        let initial_mtime_iso = file_iso(&transcript);
        let mut state = CollectionState::default();
        macro_rules! collect_once {
            ($mode:expr,$at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "dsh-transcript-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false
            },
            collected_ms
        );
        let expected_project =
            crate::sessionmeta::project_identity("/workspace/private-dsh", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"]["dsh:session_d"];
            assert_eq!(row["title"], "Initial DSH title", "{period}");
            assert_eq!(
                row["startedAt"],
                crate::archivehelpers::iso_string(1750000000000),
                "{period}"
            );
            assert_eq!(row["lastUsedAt"], initial_mtime_iso, "{period}");
            assert_eq!(row["projectId"], expected_project["projectId"], "{period}");
            assert_eq!(row["projectLabel"], "private-dsh", "{period}");
            assert_eq!(row["totalTokens"], 10, "{period}");
            assert_eq!(row["costUsd"], 0.5, "{period}");
        }

        let renamed_title = serde_json::json!({
            "type":"session/title",
            "data":{"title":"  Renamed   DSH title  "}
        })
        .to_string()
            + "\n";
        let mut output = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        output.write_all(&encode(&renamed_title)).unwrap();
        output.sync_all().unwrap();
        drop(output);
        let renamed_mtime_iso = file_iso(&transcript);
        let renamed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false
            },
            collected_ms + 1000
        );
        for period in ["today", "month", "allTime"] {
            let row = &renamed.summary[period]["sessions"]["dsh:session_d"];
            let before = &initial.summary[period]["sessions"]["dsh:session_d"];
            assert_eq!(row["title"], "Renamed DSH title", "{period}");
            assert_eq!(row["lastUsedAt"], renamed_mtime_iso, "{period}");
            assert_eq!(row["startedAt"], before["startedAt"], "{period}");
            assert_eq!(row["projectId"], before["projectId"], "{period}");
            assert_eq!(row["totalTokens"], before["totalTokens"], "{period}");
            assert_eq!(row["costUsd"], before["costUsd"], "{period}");
            assert_eq!(row.get("turnEnded"), before.get("turnEnded"), "{period}");
            assert_eq!(
                row.get("contextTokens"),
                before.get("contextTokens"),
                "{period}"
            );
            assert_eq!(
                row.get("contextWindow"),
                before.get("contextWindow"),
                "{period}"
            );
            assert_eq!(
                row.get("nativeSessions"),
                before.get("nativeSessions"),
                "{period}"
            );
        }
        let upload = crate::upload::build_upload_payload(&renamed.summary).unwrap();
        let serialized = format!(
            "{}{}{}",
            serde_json::to_string(&renamed.summary).unwrap(),
            serde_json::to_string(&upload).unwrap(),
            serde_json::to_string(&state.usage_anchor.as_ref().map(|anchor| {
                serde_json::json!({
                    "today": anchor.today,
                    "month": anchor.month,
                    "allTime": anchor.all_time,
                    "catalogProjects": anchor.catalog_projects,
                })
            }))
            .unwrap()
        );
        assert!(!serialized.contains("/workspace/private-dsh"));
        assert!(!serialized.contains(".dsh/sessions"));
        assert!(!serialized.contains("session.jsonl.zstd"));
        assert!(!serialized.contains("private prompt"));
        assert!(!serialized.contains("private tool output"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_opencode_db_metadata_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-opencode-db-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script=r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args=sys.argv[1:]
row={'client':'opencode','sessionId':'session_o','totalTokens':10,'inputTokens':6,'outputTokens':4,'cacheReadTokens':0,'cacheCreationTokens':0,'costUsd':0.5,'messageCount':1,'model':'scan-model','date':'__TODAY__'}
if '--help' in args or '-h' in args: print('Usage: tokscale [options] [command]\n--client <clients> [possible values: opencode]')
elif '--window' in args:
 w={};i=0
 while i<len(args):
  if args[i]=='--window' and i+1<len(args): w[args[i+1].split(':',1)[0]]={'entries':[dict(row)]};i+=2
  else:i+=1
 print(_dumps({'schemaVersion':1,'windows':w}))
else: print(_dumps({'entries':[dict(row)]}))
"#.replace("__TODAY__",&today_key);
        let command = fake_tokscale(&script, "opencode-db-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let config = crate::config::config_from(
            &[
                String::from("--clients"),
                String::from("opencode"),
                String::from("--projects"),
                String::from("1"),
                String::from("--history"),
                String::from("0"),
            ],
            &env,
            "opencode-db-watch-test",
        );
        let db_path = home.join(".local/share/opencode/opencode.db");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let write_db = |title: &str, directory: &str, message_ms: i64| {
            let _ = std::fs::remove_file(&db_path);
            let db = rusqlite::Connection::open(&db_path).unwrap();
            db.execute_batch(
                "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, title TEXT, directory TEXT, time_created INTEGER, time_updated INTEGER);\
                 CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);",
            )
            .unwrap();
            db.execute(
                "INSERT INTO session_v2 VALUES (?,?,?,?,?)",
                rusqlite::params![
                    "session_o",
                    title,
                    directory,
                    1_822_134_929_829i64,
                    1_822_179_999_999i64
                ],
            )
            .unwrap();
            let data = format!(
                "{{\"time\":{{\"created\":{message_ms}}},\"text\":\"private opencode prompt\",\"toolOutput\":\"private tool output\"}}"
            );
            db.execute(
                "INSERT INTO session_message VALUES (?,?,?,?,?,?,?)",
                rusqlite::params!["m", "session_o", "user", 0, message_ms, message_ms, data],
            )
            .unwrap();
            db.execute(
                "INSERT INTO session_message VALUES (?,?,?,?,?,?,?)",
                rusqlite::params![
                    "setting",
                    "session_o",
                    "agent-switched",
                    1,
                    message_ms + 100_000,
                    message_ms + 100_000,
                    format!("{{\"time\":{{\"created\":{}}}}}", message_ms + 100_000)
                ],
            )
            .unwrap();
            drop(db);
        };
        write_db(
            "  Initial   OpenCode title  ",
            "/workspace/private-opencode",
            1_822_135_900_045,
        );
        let mut state = CollectionState::default();
        macro_rules! collect_once {
            ($mode:expr,$at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "opencode-db-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false
            },
            collected_ms
        );
        let first_project =
            crate::sessionmeta::project_identity("/workspace/private-opencode", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"]["opencode:session_o"];
            assert_eq!(row["title"], "Initial OpenCode title", "{period}");
            assert_eq!(row["startedAt"], "2027-09-28T12:35:29.829Z", "{period}");
            assert_eq!(row["lastUsedAt"], "2027-09-28T12:51:40.045Z", "{period}");
            assert_eq!(row["projectId"], first_project["projectId"], "{period}");
            assert_eq!(row["totalTokens"], 10, "{period}");
            assert_eq!(row["costUsd"], 0.5, "{period}");
        }
        write_db(
            "Renamed OpenCode title",
            "/workspace/other-private-opencode",
            1_822_179_723_123,
        );
        let renamed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false
            },
            collected_ms + 1000
        );
        let second_project =
            crate::sessionmeta::project_identity("/workspace/other-private-opencode", &data_dir);
        for period in ["today", "month", "allTime"] {
            let row = &renamed.summary[period]["sessions"]["opencode:session_o"];
            let before = &initial.summary[period]["sessions"]["opencode:session_o"];
            assert_eq!(row["title"], "Renamed OpenCode title", "{period}");
            assert_eq!(row["startedAt"], "2027-09-28T12:35:29.829Z", "{period}");
            assert_eq!(row["lastUsedAt"], "2027-09-29T01:02:03.123Z", "{period}");
            assert_eq!(row["projectId"], second_project["projectId"], "{period}");
            assert_eq!(
                row["projectLabel"], second_project["projectLabel"],
                "{period}"
            );
            assert_eq!(row["totalTokens"], before["totalTokens"], "{period}");
            assert_eq!(row["costUsd"], before["costUsd"], "{period}");
            assert_eq!(row["turnEnded"], before["turnEnded"], "{period}");
            assert_eq!(row["contextWindow"], before["contextWindow"], "{period}");
            assert_eq!(row["contextTokens"], before["contextTokens"], "{period}");
            assert_eq!(
                row.get("nativeSessions"),
                before.get("nativeSessions"),
                "{period}"
            );
        }
        let serialized = serde_json::to_string(&renamed.summary).unwrap();
        assert!(!serialized.contains("/workspace/other-private-opencode"));
        assert!(!serialized.contains("opencode.db"));
        assert!(!serialized.contains("private opencode prompt"));
        assert!(!serialized.contains("private tool output"));
        let upload = crate::upload::build_upload_payload(&renamed.summary).unwrap();
        let upload_serialized = serde_json::to_string(&upload).unwrap();
        assert!(!upload_serialized.contains("/workspace/other-private-opencode"));
        assert!(!upload_serialized.contains("opencode.db"));
        assert!(!upload_serialized.contains("private opencode prompt"));
        assert!(!upload_serialized.contains("private tool output"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_cursor_plain_title_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-cursor-title-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'cursor', 'sessionId': 's1', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'cursor-test-model',
    'sessionTitle': 'Scan label', 'date': today, 'lastUsedAt': today + 'T01:00:00.000Z'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: cursor]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [row]}))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "cursor-title-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("cursor"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "cursor-title-watch-test");
        let mut state = CollectionState::default();
        let storage = if crate::pricing::host_platform() == "darwin" {
            home.join("Library/Application Support/Cursor/User/globalStorage")
        } else {
            home.join(".config/Cursor/User/globalStorage")
        };
        std::fs::create_dir_all(&storage).unwrap();
        let db_path = storage.join("state.vscdb");
        let write_store = |name: &str, turn_state: Option<String>| {
            let _ = std::fs::remove_file(&db_path);
            let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
            let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));
            let db = rusqlite::Connection::open(&db_path).unwrap();
            db.execute_batch(
                "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, value TEXT);\
                 CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT);\
                 CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value BLOB);",
            )
            .unwrap();
            db.execute(
                "INSERT INTO composerHeaders VALUES ('s1', ?)",
                [format!("{{\"name\":\"{name}\"}}")],
            )
            .unwrap();
            if let Some(state) = turn_state {
                db.execute(
                    "INSERT INTO cursorDiskKV VALUES ('composerData:s1', ?)",
                    [state.into_bytes()],
                )
                .unwrap();
            }
            db.close().unwrap();
        };
        write_store(
            "Composer title",
            Some(format!(
                "{{\"composerId\":\"s1\",\"status\":\"generating\",\"lastUpdatedAt\":{collected_ms}}}"
            )),
        );

        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "cursor-title-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"]["cursor:s1"];
            assert_eq!(
                row["title"], "Composer title",
                "{period}: the modern table title overrides the scan label"
            );
            assert_eq!(row["totalTokens"], 10);
            assert_eq!(row["costUsd"], 0.5);
            assert_eq!(
                row["turnEnded"], false,
                "{period}: an open Cursor turn is copied"
            );
        }
        let saved_anchor: Value = serde_json::from_str(
            &std::fs::read_to_string(data_dir.join("collector-anchor.json")).unwrap(),
        )
        .unwrap();
        assert!(
            saved_anchor["t3Titles"].get("cursor:s1").is_none(),
            "a plain cursor title never enters the catalog-title ledger"
        );

        write_store(
            "Renamed title",
            Some(format!(
                "{{\"composerId\":\"s1\",\"status\":\"generating\",\"lastUpdatedAt\":{}}}",
                collected_ms + 1_000
            )),
        );
        let renamed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &renamed.summary[period]["sessions"]["cursor:s1"];
            assert_eq!(
                row["title"], "Renamed title",
                "{period}: a positive re-resolution reaches every period on a watch tick"
            );
            assert_eq!(row["totalTokens"], initial.summary[period]["totalTokens"]);
            assert_eq!(
                row["costUsd"],
                initial.summary[period]["sessions"]["cursor:s1"]["costUsd"]
            );
        }

        write_store(
            "Renamed title",
            Some(String::from(
                "{\"composerId\":\"s1\",\"status\":\"completed\"}",
            )),
        );
        let completed = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 2_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &completed.summary[period]["sessions"]["cursor:s1"];
            assert_eq!(
                row["turnEnded"], true,
                "{period}: a terminal Cursor turn crosses collection boundaries"
            );
            assert_eq!(row["totalTokens"], 10);
            assert_eq!(row["costUsd"], 0.5);
        }

        write_store(
            "Renamed title",
            Some(String::from(
                "{\"composerId\":\"s1\",\"status\":\"unknown\"}",
            )),
        );
        let cleared = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 3_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &cleared.summary[period]["sessions"]["cursor:s1"];
            assert!(
                row.get("turnEnded").is_none(),
                "{period}: a definitive unknown state clears the retained boundary"
            );
            assert_eq!(row["totalTokens"], 10);
            assert_eq!(row["costUsd"], 0.5);
        }

        let _ = std::fs::remove_file(&db_path);
        let retained = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 4_000
        );
        for period in ["today", "month", "allTime"] {
            // Plain titles are positive-only, per-tick evidence: with the store
            // gone the resolver states nothing, the fresh scan row's own title
            // surfaces again in today, and propagation carries it wider. Nothing
            // is pinned, cached or cleared by the resolver itself.
            assert_eq!(
                retained.summary[period]["sessions"]["cursor:s1"]["title"], "Scan label",
                "{period}: a missing store is no evidence; the scan-native title reappears"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_claude_transcript_turn_state_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-claude-turn-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'claude', 'sessionId': 's1', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'claude-test-model',
    'sessionTitle': 'Scan label', 'date': today, 'lastUsedAt': '__LAST_USED__'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: claude]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [row]}))
"#
        .replace("__TODAY__", &today_key)
        .replace("__LAST_USED__", &crate::runtime::iso_from_ms(collected_ms));
        let command = fake_tokscale(&script, "claude-turn-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("claude"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "claude-turn-watch-test");
        let mut state = CollectionState::default();
        let transcript = home.join(".claude/projects/project/s1.jsonl");
        let write_transcript = |bytes: &str| {
            std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
            std::fs::write(&transcript, bytes).unwrap();
        };
        write_transcript(&format!(
            "{{\"timestamp\":\"{}\",\"type\":\"assistant\",\"effort\":\"high\",\"message\":{{\"id\":\"m1\",\"model\":\"claude-opus-5\",\"stop_reason\":\"tool_use\",\"usage\":{{\"input_tokens\":40,\"cache_creation_input_tokens\":5,\"cache_read_input_tokens\":3,\"cache_creation\":{{\"ephemeral_5m_input_tokens\":5}}}}}}}}\n",
            crate::runtime::iso_from_ms(collected_ms)
        ));

        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "claude-turn-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        macro_rules! assert_usage_unchanged {
            ($summary:expr) => {
                for period in ["today", "month", "allTime"] {
                    let row = &$summary[period]["sessions"]["claude:s1"];
                    assert_eq!(row["totalTokens"], 10, "{period}: token usage is unchanged");
                    assert_eq!(row["costUsd"], 0.5, "{period}: cost usage is unchanged");
                }
            };
        }

        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                initial.summary[period]["sessions"]["claude:s1"]["turnEnded"], false,
                "{period}: tool_use is an open turn across collection boundaries"
            );
        }
        assert_usage_unchanged!(initial.summary);
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"]["claude:s1"];
            assert_eq!(
                row["latestModel"], "claude-opus-5",
                "{period}: latest model propagates"
            );
            assert_eq!(
                row["reasoningEffort"], "high",
                "{period}: effort propagates"
            );
            assert_eq!(
                row["contextTokens"], 48,
                "{period}: context occupancy propagates"
            );
            assert_eq!(
                row["contextWindow"], 1_000_000,
                "{period}: context window propagates"
            );
            assert_eq!(
                row["promptCache"],
                serde_json::json!({
                    "observedAt": crate::runtime::iso_from_ms(collected_ms),
                    "ttlSeconds": 300
                }),
                "{period}: prompt-cache evidence propagates"
            );
        }

        let _ = std::fs::remove_file(&transcript);
        let missing = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                missing.summary[period]["sessions"]["claude:s1"]["turnEnded"], false,
                "{period}: a missing transcript supplies no evidence and retains the boundary"
            );
        }
        assert_usage_unchanged!(missing.summary);
        for period in ["today", "month", "allTime"] {
            let row = &missing.summary[period]["sessions"]["claude:s1"];
            assert_eq!(
                row["latestModel"], "claude-opus-5",
                "{period}: missing transcript retains model evidence"
            );
            assert_eq!(
                row["reasoningEffort"], "high",
                "{period}: missing transcript retains effort evidence"
            );
            assert_eq!(
                row["contextTokens"], 48,
                "{period}: missing transcript retains context evidence"
            );
            assert_eq!(row["contextWindow"], 1_000_000);
            assert_eq!(
                row["promptCache"]["ttlSeconds"], 300,
                "{period}: missing transcript retains cache evidence"
            );
        }

        let mut restarted_state = CollectionState {
            usage_anchor: state.usage_anchor.clone(),
            ..CollectionState::default()
        };
        let cold_missing = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "claude-turn-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut restarted_state,
            None,
            &command,
            collected_ms + 1_500,
            Some("UTC"),
        )
        .await
        .unwrap();
        assert_eq!(
            cold_missing.summary["today"]["sessions"]["claude:s1"]["turnEnded"], false,
            "an anchor row seeds the missing-transcript fallback when the process cache is cold"
        );
        let cold_row = &cold_missing.summary["today"]["sessions"]["claude:s1"];
        assert_eq!(cold_row["latestModel"], "claude-opus-5");
        assert_eq!(cold_row["reasoningEffort"], "high");
        assert_eq!(cold_row["contextTokens"], 48);
        assert_eq!(cold_row["contextWindow"], 1_000_000);
        assert_eq!(cold_row["promptCache"]["ttlSeconds"], 300);

        write_transcript("{\"type\":\"assistant\",\"message\":{\"stop_reason\":\"end_turn\"}}\n");
        let ended = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 2_000
        );
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                ended.summary[period]["sessions"]["claude:s1"]["turnEnded"], true,
                "{period}: end_turn reaches wider periods on a watch tick"
            );
        }
        assert_usage_unchanged!(ended.summary);

        let _ = std::fs::remove_file(&transcript);
        let mut restarted_after_end = CollectionState {
            usage_anchor: state.usage_anchor.clone(),
            ..CollectionState::default()
        };
        let cold_ended = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "claude-turn-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut restarted_after_end,
            None,
            &command,
            collected_ms + 2_500,
            Some("UTC"),
        )
        .await
        .unwrap();
        assert_eq!(
            cold_ended.summary["today"]["sessions"]["claude:s1"]["turnEnded"], true,
            "watch-updated partitions seed the cold missing-transcript fallback ahead of the frozen full-scan anchor"
        );

        write_transcript("{\"type\":\"ai-title\",\"aiTitle\":\"Safe transcript title\"}\n");
        let unknown = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 3_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &unknown.summary[period]["sessions"]["claude:s1"];
            assert!(
                row.get("turnEnded").is_none(),
                "{period}: a readable transcript without stop_reason is authoritative empty evidence"
            );
            assert_eq!(row["title"], "Safe transcript title");
        }
        assert_usage_unchanged!(unknown.summary);

        let _ = std::fs::remove_file(&transcript);
        let cleared_missing = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 4_000
        );
        for period in ["today", "month", "allTime"] {
            assert!(
                cleared_missing.summary[period]["sessions"]["claude:s1"]
                    .get("turnEnded")
                    .is_none(),
                "{period}: authoritative empty evidence is not resurrected from the anchor"
            );
        }
        assert_usage_unchanged!(cleared_missing.summary);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_applies_codex_transcript_metadata_without_usage_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-codex-metadata-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let session_id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174000";
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'codex', 'sessionId': '__SESSION_ID__', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'scan-model',
    'sessionTitle': 'Scan label', 'date': today, 'lastUsedAt': '__SCAN_LAST_USED__'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: codex]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [row]}))
"#
        .replace("__TODAY__", &today_key)
        .replace("__SESSION_ID__", session_id)
        .replace(
            "__SCAN_LAST_USED__",
            &crate::runtime::iso_from_ms(collected_ms - 1_000),
        );
        let command = fake_tokscale(&script, "codex-metadata-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("codex"),
            String::from("--projects"),
            String::from("1"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "codex-metadata-watch-test");
        let mut state = CollectionState::default();
        let transcript = home.join(format!(".codex/sessions/2026/01/02/{session_id}.jsonl"));
        let write_transcript = |bytes: &str| {
            std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
            std::fs::write(&transcript, bytes).unwrap();
        };
        let initial_activity = crate::runtime::iso_from_ms(collected_ms);
        let initial_transcript = concat!(
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/workspace/codex-watch-project\"}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"watch-input\",\"arguments\":\"private input request\"}}\n",
            "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5.1-codex\",\"effort\":\"high\",\"instructions\":\"private instructions\"}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":60},\"model_context_window\":100}},\"timestamp\":\"__ACTIVITY__\"}\n"
        ).replace("__ACTIVITY__", &initial_activity);
        write_transcript(&initial_transcript);

        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "codex-metadata-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        macro_rules! assert_usage_unchanged {
            ($summary:expr) => {
                for period in ["today", "month", "allTime"] {
                    let row = &$summary[period]["sessions"][format!("codex:{session_id}")];
                    assert_eq!(row["totalTokens"], 10, "{period}: token usage is unchanged");
                    assert_eq!(row["costUsd"], 0.5, "{period}: cost usage is unchanged");
                }
            };
        }

        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        assert_usage_unchanged!(initial.summary);
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"][format!("codex:{session_id}")];
            assert_eq!(
                row["turnEnded"], false,
                "{period}: task_started is an open turn"
            );
            assert_eq!(
                row["waitingForInput"], true,
                "{period}: unresolved input request propagates"
            );
            assert_eq!(
                row["latestModel"], "gpt-5.1-codex",
                "{period}: model propagates"
            );
            assert_eq!(
                row["reasoningEffort"], "high",
                "{period}: effort propagates"
            );
            assert_eq!(row["contextTokens"], 60, "{period}: context propagates");
            assert_eq!(row["contextWindow"], 100);
            assert_eq!(
                row["promptCache"],
                serde_json::Value::Null,
                "{period}: Codex cache is authoritative null"
            );
            assert_eq!(
                row["lastUsedAt"], initial_activity,
                "{period}: transcript tail supplies file activity"
            );
            assert!(
                row["startedAt"]
                    .as_str()
                    .is_some_and(|value| !value.is_empty())
            );
            assert_eq!(row["projectLabel"], "codex-watch-project", "{period}");
        }
        let wire = serde_json::to_string(&initial.summary).unwrap();
        assert!(!wire.contains("private instructions"));
        assert!(!wire.contains("private input request"));
        assert!(!wire.contains("watch-input"));
        assert!(!wire.contains("/workspace/codex-watch-project"));

        std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap()
            .write_all(
                format!("{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_complete\"}},\"timestamp\":\"{}\"}}\n", crate::runtime::iso_from_ms(collected_ms + 1_000)).as_bytes(),
            )
            .unwrap();
        let ended = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &ended.summary[period]["sessions"][format!("codex:{session_id}")];
            assert_eq!(
                row["turnEnded"], true,
                "{period}: task_complete reaches wider periods on a watch tick"
            );
            assert_eq!(
                row["waitingForInput"], false,
                "{period}: the turn boundary explicitly clears waiting input"
            );
            assert_eq!(
                row["lastUsedAt"],
                crate::runtime::iso_from_ms(collected_ms + 1_000),
                "{period}: file timestamps propagate on a watch tick"
            );
            assert_eq!(row["projectLabel"], "codex-watch-project", "{period}");
        }
        assert_usage_unchanged!(ended.summary);

        let _ = std::fs::remove_file(&transcript);
        let missing = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 2_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &missing.summary[period]["sessions"][format!("codex:{session_id}")];
            assert_eq!(
                row["turnEnded"], true,
                "{period}: missing transcript retains evidence"
            );
            assert_eq!(row["latestModel"], "gpt-5.1-codex");
            assert_eq!(
                row["waitingForInput"], false,
                "{period}: missing transcript retains waiting evidence"
            );
            assert_eq!(row["reasoningEffort"], "high");
            assert_eq!(row["contextTokens"], 60);
            assert_eq!(row["promptCache"], serde_json::Value::Null);
        }
        assert_usage_unchanged!(missing.summary);

        let mut restarted_state = CollectionState {
            usage_anchor: state.usage_anchor.clone(),
            ..CollectionState::default()
        };
        let cold_missing = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "codex-metadata-host",
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            &mut restarted_state,
            None,
            &command,
            collected_ms + 2_500,
            Some("UTC"),
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            let cold_row = &cold_missing.summary[period]["sessions"][format!("codex:{session_id}")];
            assert_eq!(
                cold_row["turnEnded"], true,
                "{period}: anchor rows seed the cold missing-transcript fallback"
            );
            assert_eq!(cold_row["latestModel"], "gpt-5.1-codex");
            assert_eq!(
                cold_row["waitingForInput"], false,
                "{period}: anchor rows seed waiting evidence"
            );
            assert_eq!(cold_row["reasoningEffort"], "high");
            assert_eq!(cold_row["promptCache"], serde_json::Value::Null);
            assert_eq!(cold_row["contextTokens"], 60);
        }

        write_transcript(
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"text\":\"unrelated output\"}}\n",
        );
        let empty = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 3_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &empty.summary[period]["sessions"][format!("codex:{session_id}")];
            assert!(
                row.get("turnEnded").is_none(),
                "{period}: a readable transcript without boundary evidence is authoritative empty"
            );
        }
        assert_usage_unchanged!(empty.summary);

        let _ = std::fs::remove_file(&transcript);
        let cleared_missing = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 4_000
        );
        for period in ["today", "month", "allTime"] {
            assert!(
                cleared_missing.summary[period]["sessions"][format!("codex:{session_id}")]
                    .get("turnEnded")
                    .is_none(),
                "{period}: authoritative empty evidence is not resurrected from the anchor"
            );
        }
        assert_usage_unchanged!(cleared_missing.summary);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_propagates_antigravity_catalog_parent_and_anchor_round_trips_it() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-antigravity-parent-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'antigravity', 'sessionId': 'native-child', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'antigravity-test-model',
    'sessionTitle': 'Scan label', 'date': today, 'lastUsedAt': today + 'T01:00:00.000Z'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: antigravity]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            name = args[index + 1].split(':', 1)[0]
            window_row = dict(row)
            if name.startswith('d') and len(name) == 11:
                day = name[1:]
                window_row['date'] = day
                window_row['lastUsedAt'] = day + 'T01:00:00.000Z'
            windows[name] = {'entries': [window_row]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [row]}))
"#
        .replace("__TODAY__", &today_key);
        let command = fake_tokscale(&script, "antigravity-parent-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("antigravity"),
            String::from("--projects"),
            String::from("0"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "antigravity-parent-watch-test");
        let native_db = home.join(".gemini/antigravity/conversation_summaries.db");
        std::fs::create_dir_all(native_db.parent().unwrap()).unwrap();
        let db = rusqlite::Connection::open(&native_db).unwrap();
        db.execute_batch("CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY,title TEXT,preview TEXT,workspace_uris TEXT,parent_conversation_id TEXT,agent_name TEXT)").unwrap();
        db.execute(
            "INSERT INTO conversation_summaries VALUES ('native-child','Native catalog',NULL,NULL,NULL,NULL)",
            [],
        )
        .unwrap();
        drop(db);
        let key = "antigravity:native-child";
        let mut state = CollectionState::default();

        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "antigravity-parent-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    None,
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        for period in ["today", "month", "allTime"] {
            assert!(
                initial.summary[period]["sessions"][key]
                    .get("parentSessionId")
                    .is_none()
            );
        }

        let db = rusqlite::Connection::open(&native_db).unwrap();
        db.execute(
            "UPDATE conversation_summaries SET parent_conversation_id = 'catalog-parent' WHERE conversation_id = 'native-child'",
            [],
        )
        .unwrap();
        drop(db);
        let watched = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &watched.summary[period]["sessions"][key];
            assert_eq!(row["parentSessionId"], "catalog-parent", "{period}");
            assert!(row.get("parentClient").is_none(), "{period}");
            assert!(row.get("t3ParentLink").is_none(), "{period}");
            assert_eq!(row["title"], "Native catalog", "{period}");
            assert_eq!(row["totalTokens"], 10, "{period}");
            assert_eq!(row["costUsd"], 0.5, "{period}");
            assert_eq!(
                watched.summary[period]["totalTokens"], initial.summary[period]["totalTokens"],
                "{period}"
            );
        }
        assert_eq!(
            state.usage_anchor.as_ref().unwrap().today_partitions["antigravity"]["sessions"][key]["parentSessionId"],
            "catalog-parent"
        );

        let full = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms + 2_000
        );
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                full.summary[period]["sessions"][key]["parentSessionId"], "catalog-parent",
                "{period}"
            );
        }
        let pricing = pricing_revision(&env).unwrap();
        let source = crate::sources::scan_source_fingerprint(
            "antigravity",
            &env,
            &home.to_string_lossy(),
            crate::pricing::host_platform(),
        )
        .unwrap();
        let restored = trusted_usage_anchor_with_revision(
            &data_dir,
            "antigravity",
            &config.all_time_since,
            config.projects_enabled,
            &pricing,
            &source,
            collected_ms + 2_000,
        )
        .unwrap();
        for period in [&restored.today, &restored.month, &restored.all_time] {
            assert_eq!(period["sessions"][key]["parentSessionId"], "catalog-parent");
        }
        assert_eq!(
            state.usage_anchor.as_ref().unwrap().today_partitions["antigravity"]["sessions"][key]["parentSessionId"],
            "catalog-parent"
        );
        let past_ranges = state
            .usage_anchor
            .as_ref()
            .and_then(|anchor| anchor.native_past_ranges.as_ref())
            .expect("the day-window scan must retain native past ranges");
        for range in ["yesterday", "last7", "last30"] {
            assert_eq!(
                past_ranges["periods"][range]["sessions"][key]["parentSessionId"], "catalog-parent",
                "{range}"
            );
        }
        assert!(restored.today_partitions.is_null());
        let saved_anchor: Value = serde_json::from_str(
            &std::fs::read_to_string(data_dir.join("collector-anchor.json")).unwrap(),
        )
        .unwrap();
        let serialized = saved_anchor.to_string();
        for private in [
            "workspaceUris",
            "workspace_uris",
            "firstUserMessage",
            "prompt",
            "customTitle",
        ] {
            assert!(!serialized.contains(private), "{private}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    fn utc_noon_ms(year: i16, month: i8, day: i8) -> i64 {
        jiff::civil::date(year, month, day)
            .at(12, 0, 0, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    #[cfg(unix)]
    fn day_key_back(date: &str, days: i64) -> String {
        jiff::civil::Date::strptime("%Y-%m-%d", date)
            .unwrap()
            .checked_add(jiff::Span::new().days(-days))
            .unwrap()
            .to_string()
    }

    #[cfg(unix)]
    fn graph_contribution(date: &str, tokens: i64) -> Value {
        serde_json::json!({
            "date": date,
            "activeTimeMs": 0,
            "clients": [{
                "client": "claude",
                "modelId": "opus",
                "tokens": {"input": tokens, "output": 0, "cacheRead": 0, "cacheWrite": 0, "reasoning": 0},
                "cost": 0,
                "messages": 1
            }]
        })
    }

    #[cfg(unix)]
    fn usage_entry(date: &str, tokens: i64) -> Value {
        serde_json::json!({
            "client": "claude",
            "sessionId": "daily-history-session",
            "totalTokens": tokens,
            "inputTokens": tokens,
            "outputTokens": 0,
            "costUsd": 0,
            "messageCount": 1,
            "model": "opus",
            "date": date,
            "lastUsedAt": format!("{date}T01:00:00.000Z")
        })
    }

    #[cfg(unix)]
    fn write_daily_scan_scenario(
        path: &Path,
        contributions: Value,
        entries: Value,
        graph_error: bool,
    ) {
        std::fs::write(
            path,
            serde_json::to_string(&serde_json::json!({
                "contributions": contributions,
                "entries": entries,
                "graphError": graph_error
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[cfg(unix)]
    fn daily_fake_tokscale(
        scenario_path: &Path,
        identity: &str,
    ) -> crate::tokscale::TokscaleCommand {
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
scenario_file = '__SCENARIO__'
def _loads(text):
    pos = [0]
    def skip():
        while pos[0] < len(text) and text[pos[0]] in ' \t\n\r': pos[0] += 1
    def parse():
        skip()
        ch = text[pos[0]]
        if ch == chr(123):
            pos[0] += 1; out = {}
            skip()
            if text[pos[0]] == chr(125): pos[0] += 1; return out
            while True:
                key = parse(); skip()
                pos[0] += 1
                out[key] = parse(); skip()
                if text[pos[0]] == chr(125): pos[0] += 1; return out
                pos[0] += 1
        if ch == '[':
            pos[0] += 1; out = []
            skip()
            if text[pos[0]] == ']': pos[0] += 1; return out
            while True:
                out.append(parse()); skip()
                if text[pos[0]] == ']': pos[0] += 1; return out
                pos[0] += 1
        if ch == '"':
            pos[0] += 1; buf = ''
            while text[pos[0]] != '"':
                if text[pos[0]] == '\\':
                    pos[0] += 1
                    esc = text[pos[0]]
                    buf += {'n': '\n', 't': '\t', 'r': '\r'}.get(esc, esc)
                    pos[0] += 1
                else:
                    buf += text[pos[0]]; pos[0] += 1
            pos[0] += 1; return buf
        start = pos[0]
        while pos[0] < len(text) and text[pos[0]] not in ',]} \t\n\r': pos[0] += 1
        token = text[start:pos[0]]
        if token == 'true': return True
        if token == 'false': return False
        if token == 'null': return None
        return float(token) if '.' in token or 'e' in token else int(token)
    return parse()
with open(scenario_file) as handle:
    scenario = _loads(handle.read())
args = sys.argv[1:]
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: claude]')
elif 'graph' in args:
    if scenario.get('graphError'):
        print('forced graph failure', file=sys.stderr)
        sys.exit(7)
    print(_dumps({'contributions': scenario.get('contributions', [])}))
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            name = args[index + 1].split(':', 1)[0]
            windows[name] = {'entries': scenario.get('entries', [])}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': scenario.get('entries', [])}))
"#
        .replace("__SCENARIO__", &scenario_path.display().to_string());
        fake_tokscale(&script, identity)
    }

    #[cfg(unix)]
    struct DailyCollectionFixture {
        root: PathBuf,
        data_dir: PathBuf,
        env: HashMap<String, String>,
        config: crate::config::AgentConfig,
        command: crate::tokscale::TokscaleCommand,
        scenario_path: PathBuf,
    }

    #[cfg(unix)]
    fn daily_collection_fixture(identity: &str, dry_run: bool) -> DailyCollectionFixture {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-daily-{identity}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let scenario_path = root.join("scenario.json");
        let command = daily_fake_tokscale(&scenario_path, identity);
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let mut argv = vec![
            String::from("--clients"),
            String::from("claude"),
            String::from("--projects"),
            String::from("0"),
        ];
        if dry_run {
            argv.push(String::from("--dry-run"));
        }
        let config = crate::config::config_from(&argv, &env, identity);
        DailyCollectionFixture {
            root,
            data_dir,
            env,
            config,
            command,
            scenario_path,
        }
    }

    #[cfg(unix)]
    async fn collect_daily_fixture(
        fixture: &DailyCollectionFixture,
        state: &mut CollectionState,
        collected_ms: i64,
    ) -> CollectionRun {
        collect_usage_once_with_command(
            &fixture.config,
            &fixture.env,
            &fixture.data_dir,
            "daily-history-test-host",
            CollectionMode::Full {
                force_history: true,
            },
            state,
            None,
            &fixture.command,
            collected_ms,
            Some("UTC"),
        )
        .await
        .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collector_daily_archive_writes_once_until_the_graph_changes() {
        let fixture = daily_collection_fixture("write-suppression", false);
        let collected_ms = utc_noon_ms(2026, 6, 7);
        write_daily_scan_scenario(
            &fixture.scenario_path,
            serde_json::json!([graph_contribution("2026-06-06", 100)]),
            serde_json::json!([]),
            false,
        );
        let archive_path = fixture.data_dir.join("daily-history-calendars.json");
        let before = crate::dailyhistoryarchive::archive_write_count(&archive_path);
        let mut state = CollectionState::default();

        collect_daily_fixture(&fixture, &mut state, collected_ms).await;
        let after_first = crate::dailyhistoryarchive::archive_write_count(&archive_path);
        assert_eq!(after_first, before + 1);

        collect_daily_fixture(&fixture, &mut state, collected_ms + 1_000).await;
        assert_eq!(
            crate::dailyhistoryarchive::archive_write_count(&archive_path),
            after_first,
            "an unchanged graph capture must be suppressed at the collector boundary"
        );

        write_daily_scan_scenario(
            &fixture.scenario_path,
            serde_json::json!([graph_contribution("2026-06-06", 120)]),
            serde_json::json!([]),
            false,
        );
        collect_daily_fixture(&fixture, &mut state, collected_ms + 2_000).await;
        assert_eq!(
            crate::dailyhistoryarchive::archive_write_count(&archive_path),
            after_first + 1,
            "a changed graph must produce exactly one additional archive write"
        );
        let _ = std::fs::remove_dir_all(&fixture.root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collector_daily_history_caps_output_but_retains_full_archive_totals() {
        let fixture = daily_collection_fixture("cap-output", false);
        let collected_ms = utc_noon_ms(2026, 6, 7);
        let contributions = (0..376)
            .map(|index| graph_contribution(&day_key_back("2026-06-07", 375 - index), 1))
            .collect::<Vec<_>>();
        write_daily_scan_scenario(
            &fixture.scenario_path,
            Value::Array(contributions),
            serde_json::json!([]),
            false,
        );
        let mut state = CollectionState::default();
        let run = collect_daily_fixture(&fixture, &mut state, collected_ms).await;
        let history = &run.summary["history"];
        assert_eq!(history["daily"].as_array().unwrap().len(), 370);
        assert_eq!(history["summary"]["totalTokens"], serde_json::json!(376));
        let monthly_tokens: i64 = history["monthly"]
            .as_array()
            .unwrap()
            .iter()
            .map(|month| month["tokens"].as_i64().unwrap())
            .sum();
        assert_eq!(monthly_tokens, 376);
        let stored: Value = serde_json::from_str(
            &std::fs::read_to_string(fixture.data_dir.join("daily-history-calendars.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            stored["calendars"]["UTC"]["days"]
                .as_object()
                .unwrap()
                .len(),
            376
        );
        let _ = std::fs::remove_dir_all(&fixture.root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collector_graph_failure_uses_archive_rows_and_recovers_complete_flag() {
        let fixture = daily_collection_fixture("graph-failure", false);
        let collected_ms = utc_noon_ms(2026, 6, 7);
        let contributions = serde_json::json!([graph_contribution("2026-06-06", 100)]);
        write_daily_scan_scenario(
            &fixture.scenario_path,
            contributions.clone(),
            serde_json::json!([]),
            false,
        );
        let archive_path = fixture.data_dir.join("daily-history-calendars.json");
        let mut state = CollectionState::default();
        let first = collect_daily_fixture(&fixture, &mut state, collected_ms).await;
        assert_eq!(
            first.summary["history"]["summary"]["activeDaysComplete"],
            true
        );
        let writes_after_first = crate::dailyhistoryarchive::archive_write_count(&archive_path);
        assert_eq!(writes_after_first, 1);

        write_daily_scan_scenario(
            &fixture.scenario_path,
            contributions.clone(),
            serde_json::json!([]),
            true,
        );
        let failed = collect_daily_fixture(&fixture, &mut state, collected_ms + 1_000).await;
        assert_eq!(
            failed.summary["history"]["daily"][0]["tokens"],
            serde_json::json!(100)
        );
        assert_eq!(
            failed.summary["history"]["summary"]["activeDaysComplete"],
            false
        );
        assert_eq!(
            crate::dailyhistoryarchive::archive_write_count(&archive_path),
            writes_after_first,
            "a failed graph scan must not rewrite or erase the durable archive"
        );

        write_daily_scan_scenario(
            &fixture.scenario_path,
            contributions,
            serde_json::json!([]),
            false,
        );
        let recovered = collect_daily_fixture(&fixture, &mut state, collected_ms + 2_000).await;
        assert_eq!(
            recovered.summary["history"]["summary"]["activeDaysComplete"],
            true
        );
        assert_eq!(
            crate::dailyhistoryarchive::archive_write_count(&archive_path),
            writes_after_first,
            "rediscovering unchanged archive contents stays write-suppressed"
        );
        let _ = std::fs::remove_dir_all(&fixture.root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collector_live_rollover_keeps_the_monotonic_maximum_end_to_end() {
        let fixture = daily_collection_fixture("rollover-maximum", false);
        let collected_ms = utc_noon_ms(2026, 8, 5);
        let live_period = serde_json::json!({
            "totalTokens": 645_957_554,
            "costUsd": 62.42,
            "clients": {"claude": 645_957_554},
            "clientCosts": {"claude": 62.42},
            "models": {"opus": 645_957_554},
            "modelCosts": {"opus": 62.42},
            "clientModels": {"claude": {"opus": 645_957_554}},
            "clientModelCosts": {"claude": {"opus": 62.42}}
        });
        let seeded = crate::dailyhistoryarchive::capture_live_daily_history(
            &serde_json::json!({}),
            &live_period,
            &crate::dailyhistoryarchive::CaptureOptions {
                today_key: Some(String::from("2026-08-05")),
                time_zone: Some(String::from("UTC")),
                pricing_revision: Some(String::from("test-pricing")),
                reprice: false,
                live_days: None,
            },
        );
        let archive_path = fixture.data_dir.join("daily-history-calendars.json");
        crate::dailyhistoryarchive::write_daily_history_archive(&archive_path, &seeded).unwrap();
        write_daily_scan_scenario(
            &fixture.scenario_path,
            serde_json::json!([graph_contribution("2026-08-05", 507_800_000)]),
            serde_json::json!([usage_entry("2026-08-05", 507_800_000)]),
            false,
        );
        let mut state = CollectionState::default();
        let run = collect_daily_fixture(&fixture, &mut state, collected_ms).await;
        assert_eq!(
            run.summary["history"]["daily"][0]["tokens"],
            serde_json::json!(645_957_554),
            "the archive-visible graph must prefer the larger pre-rollover live snapshot"
        );

        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let home = fixture.env.get("HOME").cloned().unwrap_or_default();
        let archive = crate::sessionarchiveruntime::SessionUsageArchiveRuntime::new(
            &fixture.config,
            &fixture.data_dir,
            &fixture.env,
            &home,
            platform,
            None,
        );
        let transformed = archive
            .transform_summary(run.summary, collected_ms)
            .unwrap();
        capture_transformed_daily_live(
            &fixture.config,
            &fixture.data_dir,
            &mut state,
            &transformed,
        );
        let stored: Value =
            serde_json::from_str(&std::fs::read_to_string(&archive_path).unwrap()).unwrap();
        let live_tokens = stored["calendars"]["UTC"]["liveDays"]["2026-08-05"]["observations"]
            .as_object()
            .unwrap()
            .values()
            .map(|row| row["tokens"].as_f64().unwrap())
            .fold(0.0, |total, tokens| total + tokens);
        assert_eq!(live_tokens, 645_957_554.0);
        let _ = std::fs::remove_dir_all(&fixture.root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collector_dry_run_leaves_no_daily_history_archive_side_effect() {
        let fixture = daily_collection_fixture("dry-run", true);
        let collected_ms = utc_noon_ms(2026, 6, 7);
        write_daily_scan_scenario(
            &fixture.scenario_path,
            serde_json::json!([graph_contribution("2026-06-06", 100)]),
            serde_json::json!([usage_entry("2026-06-07", 10)]),
            false,
        );
        let mut state = CollectionState::default();
        let run = collect_daily_fixture(&fixture, &mut state, collected_ms).await;
        assert!(run.summary.get("history").is_some());
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let home = fixture.env.get("HOME").cloned().unwrap_or_default();
        let archive = crate::sessionarchiveruntime::SessionUsageArchiveRuntime::new(
            &fixture.config,
            &fixture.data_dir,
            &fixture.env,
            &home,
            platform,
            None,
        );
        let transformed = archive
            .transform_summary(run.summary, collected_ms)
            .unwrap();
        capture_transformed_daily_live(
            &fixture.config,
            &fixture.data_dir,
            &mut state,
            &transformed,
        );
        assert!(
            !fixture
                .data_dir
                .join("daily-history-calendars.json")
                .exists()
        );
        assert!(!fixture.data_dir.join("daily-history-archive.json").exists());
        let _ = std::fs::remove_dir_all(&fixture.root);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn watch_applies_catpaw_context_without_usage_or_private_data_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-catpaw-context-watch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let db_path = home.join("Library/Application Support/catpaw-moon/catpaw-memory-private.db");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let db_key =
            crate::catpawcontext::catpaw_db_key_for_path(&db_path.to_string_lossy()).unwrap();
        let conversation_id = "conv:with:colons";
        let session_id = format!("catpaw:{db_key}:{conversation_id}");
        let row_key = format!("catpaw:{session_id}");
        let last_used = crate::runtime::iso_from_ms(collected_ms);
        let started = crate::runtime::iso_from_ms(collected_ms - 60_000);
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
row = {
    'client': 'catpaw', 'sessionId': '__SESSION_ID__', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'scan-model',
    'date': '__TODAY__', 'startedAt': '__STARTED__', 'lastUsedAt': '__LAST_USED__'
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: catpaw]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [dict(row)]}))
"#
        .replace("__SESSION_ID__", &session_id)
        .replace("__TODAY__", &today_key)
        .replace("__STARTED__", &started)
        .replace("__LAST_USED__", &last_used);
        let command = fake_tokscale(&script, "catpaw-context-watch-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let config = crate::config::config_from(
            &[
                String::from("--clients"),
                String::from("catpaw"),
                String::from("--projects"),
                String::from("1"),
                String::from("--history"),
                String::from("0"),
            ],
            &env,
            "catpaw-context-watch-test",
        );

        let write_db = |prompt: i64, read: i64, write: i64, window: i64, seq: i64| {
            let recreate = !db_path.exists();
            let db = rusqlite::Connection::open(&db_path).unwrap();
            if recreate {
                db.execute_batch("CREATE TABLE ui_sdk_messages (conversation_id TEXT, seq INTEGER, role TEXT, payload)").unwrap();
                db.execute(
                    "INSERT INTO ui_sdk_messages VALUES (?, ?, 'user', ?)",
                    rusqlite::params![
                        conversation_id,
                        seq - 1,
                        "{\"text\":\"private user prompt\"}"
                    ],
                )
                .unwrap();
            }
            let payload = serde_json::json!({
                "title":"private payload title",
                "text":"private assistant content",
                "extra":{"contextInfo":{"contextWindowTokens":window,"usage":{
                    "promptTokens":prompt,"cacheReadTokens":read,"cacheWriteTokens":write,
                    "completionTokens":999,"totalTokens":999
                }}}
            })
            .to_string();
            db.execute(
                "INSERT INTO ui_sdk_messages VALUES (?, ?, 'assistant', ?)",
                rusqlite::params![conversation_id, seq, payload],
            )
            .unwrap();
        };
        write_db(100, 20, 2, 200, 1);

        let mut state = CollectionState::default();
        macro_rules! collect_once {
            ($mode:expr, $at:expr) => {
                collect_usage_once_with_command(
                    &config,
                    &env,
                    &data_dir,
                    "catpaw-context-host",
                    $mode,
                    &mut state,
                    None,
                    &command,
                    $at,
                    Some("UTC"),
                )
                .await
                .unwrap()
            };
        }
        let initial = collect_once!(
            CollectionMode::Full {
                force_history: false,
            },
            collected_ms
        );
        for period in ["today", "month", "allTime"] {
            let row = &initial.summary[period]["sessions"][&row_key];
            assert_eq!(row["contextTokens"], 122, "{period}");
            assert_eq!(row["contextWindow"], 200, "{period}");
            assert_eq!(row["totalTokens"], 10, "{period}");
            assert_eq!(row["inputTokens"], 6, "{period}");
            assert_eq!(row["outputTokens"], 4, "{period}");
            assert_eq!(row["costUsd"], 0.5, "{period}");
            assert_eq!(row["messageCount"], 1, "{period}");
            assert_eq!(row["startedAt"], started, "{period}");
            assert_eq!(row["lastUsedAt"], last_used, "{period}");
            assert_ne!(row["title"], "private payload title", "{period}");
            assert!(row.get("turnEnded").is_none(), "{period}");
            assert!(row.get("latestModel").is_none(), "{period}");
            assert!(row.get("parentSessionId").is_none(), "{period}");
            assert!(row.get("nativeSessions").is_none(), "{period}");
        }

        write_db(140, 30, 4, 300, 2);
        let watched = collect_once!(
            CollectionMode::Watch {
                target_clients: &[],
                force_history: false,
            },
            collected_ms + 1_000
        );
        for period in ["today", "month", "allTime"] {
            let row = &watched.summary[period]["sessions"][&row_key];
            let before = &initial.summary[period]["sessions"][&row_key];
            assert_eq!(
                row["contextTokens"], 174,
                "{period}: watch propagates fresh context"
            );
            assert_eq!(row["contextWindow"], 300, "{period}");
            assert_eq!(row["totalTokens"], before["totalTokens"], "{period}");
            assert_eq!(row["inputTokens"], before["inputTokens"], "{period}");
            assert_eq!(row["outputTokens"], before["outputTokens"], "{period}");
            assert_eq!(
                row["cacheReadTokens"], before["cacheReadTokens"],
                "{period}"
            );
            assert_eq!(
                row["cacheWriteTokens"], before["cacheWriteTokens"],
                "{period}"
            );
            assert_eq!(row["costUsd"], before["costUsd"], "{period}");
            assert_eq!(row.get("turnEnded"), before.get("turnEnded"), "{period}");
            assert_eq!(
                row.get("nativeSessions"),
                before.get("nativeSessions"),
                "{period}"
            );
            assert_eq!(
                row.get("latestModel"),
                before.get("latestModel"),
                "{period}"
            );
        }

        let upload = crate::upload::build_upload_payload(&watched.summary).unwrap();
        let serialized = format!(
            "{}{}{}",
            serde_json::to_string(&watched.summary).unwrap(),
            serde_json::to_string(&upload).unwrap(),
            serde_json::to_string(&state.usage_anchor.as_ref().map(|anchor| {
                serde_json::json!({
                    "today": anchor.today,
                    "month": anchor.month,
                    "allTime": anchor.all_time,
                    "catalogProjects": anchor.catalog_projects,
                })
            }))
            .unwrap()
        );
        for private in [
            db_path.to_string_lossy().as_ref(),
            "Library/Application Support/catpaw-moon",
            "catpaw-memory-private.db",
            "private user prompt",
            "private assistant content",
            "private payload title",
        ] {
            assert!(!serialized.contains(private), "{private}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collector_discovers_native_question_before_tokens_and_keeps_anchor_clean() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-codex-activity-collect-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let native_id = "223e4567-e89b-42d3-a456-426614174000";
        // The activity scan reads the wall clock, so the fixture lives in the
        // current real local date folder rather than a fixed calendar day.
        let zoned = jiff::Timestamp::from_millisecond(collected_ms)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::system());
        let date = zoned.date();
        let session_id = format!(
            "rollout-{:04}-{:02}-{:02}T12-00-00-{native_id}",
            date.year(),
            date.month(),
            date.day()
        );
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: codex]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': []}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': []}))
"#;
        let command = fake_tokscale(script, "codex-activity-collect-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("codex"),
            String::from("--projects"),
            String::from("1"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "codex-activity-collect-test");
        let transcript = home.join(format!(
            ".codex/sessions/{:04}/{:02}/{:02}/{session_id}.jsonl",
            date.year(),
            date.month(),
            date.day()
        ));
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        std::fs::write(
            &transcript,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"223e4567-e89b-42d3-a456-426614174000\",\"cwd\":\"/private/activity-project\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
                "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"activity-input\",\"arguments\":\"private activity input request\"}}\n"
            ),
        )
        .unwrap();
        let mut state = CollectionState::default();
        let initial = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "codex-activity-host",
            CollectionMode::Full {
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            Some("UTC"),
        )
        .await
        .unwrap();
        let key = format!("codex:{session_id}");
        for period in ["today", "month", "allTime"] {
            assert_eq!(
                initial.summary[period]["totalTokens"],
                serde_json::Value::from(0),
                "{period}: a pre-token question never invents usage"
            );
            assert_eq!(
                initial.summary[period]["sessions"]
                    .as_object()
                    .unwrap()
                    .len(),
                0,
                "{period}: no accounting rows exist before the first token"
            );
        }
        let native = &initial.summary["nativeSessions"]["today"][&key];
        assert_eq!(native["waitingForInput"], serde_json::Value::Bool(true));
        assert_eq!(native["native"], serde_json::Value::Bool(true));
        assert_eq!(native["totalTokens"], serde_json::Value::from(0));
        assert_eq!(
            native["tokenDataUnavailable"],
            serde_json::Value::Bool(true)
        );
        assert!(
            initial.summary["nativeSessions"]["month"]
                .as_object()
                .unwrap()
                .contains_key(&key),
            "the resumed question projects onto every accounting period it precedes"
        );
        // The scan anchor is captured before activity enrichment: it never
        // carries native rows or their live overlays.
        let anchor = state.usage_anchor.as_ref().expect("full scan anchors");
        for windows in [&anchor.today, &anchor.month, &anchor.all_time] {
            let serialized = serde_json::to_string(windows).unwrap();
            assert!(
                !serialized.contains(&session_id),
                "anchor stays native-free"
            );
            assert!(!serialized.contains("nativeSessions"));
        }
        // The upload strips the local-only native view entirely.
        let upload = crate::upload::build_upload_payload(&initial.summary).unwrap();
        let upload_text = serde_json::to_string(&upload).unwrap();
        assert!(!upload_text.contains("nativeSessions"));
        assert!(!upload_text.contains(&session_id));
        // Neither the question text nor the project path leaves the process in
        // any summary, upload or anchor surface.
        let serialized = format!(
            "{}{}{}",
            serde_json::to_string(&initial.summary).unwrap(),
            upload_text,
            serde_json::to_string(&serde_json::json!({
                "today": anchor.today,
                "month": anchor.month,
                "allTime": anchor.all_time,
            }))
            .unwrap()
        );
        for private in [
            "private activity input request",
            "/private/activity-project",
            transcript.to_string_lossy().as_ref(),
        ] {
            assert!(!serialized.contains(private), "{private}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collector_applies_compressed_codex_metadata_without_usage_or_privacy_changes() {
        let root = std::env::temp_dir().join(format!(
            "token-monitor-agent-codex-compressed-collect-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let collected_ms = collection_clock_ms();
        let today_key = local_today_key(collected_ms).unwrap();
        let native_id = "123e4567-e89b-42d3-a456-426614174000";
        let session_id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174000";
        let script = r#"#!/usr/bin/env python3
import sys
def _dumps(obj):
    if obj is None: return 'null'
    if obj is True: return 'true'
    if obj is False: return 'false'
    if isinstance(obj, (int, float)): return repr(obj)
    if isinstance(obj, str): return '"' + obj.replace('\\', '\\\\').replace('"', '\\"') + '"'
    if isinstance(obj, (list, tuple)): return '[' + ','.join(_dumps(x) for x in obj) + ']'
    return chr(123) + ','.join(_dumps(str(k)) + ':' + _dumps(v) for k, v in obj.items()) + chr(125)
args = sys.argv[1:]
today = '__TODAY__'
row = {
    'client': 'codex', 'sessionId': '__SESSION_ID__', 'totalTokens': 10,
    'inputTokens': 6, 'outputTokens': 4, 'cacheReadTokens': 0, 'cacheCreationTokens': 0,
    'costUsd': 0.5, 'messageCount': 1, 'model': 'scan-model',
    'sessionTitle': 'Scan label', 'date': today
}
if '--help' in args or '-h' in args:
    print('Usage: tokscale [options] [command]\n--client <clients> [possible values: codex]')
elif '--window' in args:
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            windows[args[index + 1].split(':', 1)[0]] = {'entries': [dict(row)]}
            index += 2
        else:
            index += 1
    print(_dumps({'schemaVersion': 1, 'windows': windows}))
else:
    print(_dumps({'entries': [row]}))
"#
        .replace("__TODAY__", &today_key)
        .replace("__SESSION_ID__", session_id);
        let command = fake_tokscale(&script, "codex-compressed-collect-test");
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let argv = vec![
            String::from("--clients"),
            String::from("codex"),
            String::from("--projects"),
            String::from("1"),
            String::from("--history"),
            String::from("0"),
        ];
        let config = crate::config::config_from(&argv, &env, "codex-compressed-collect-test");
        let transcript = home.join(format!(".codex/sessions/2026/01/02/{session_id}.jsonl.zst"));
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let compressed_activity = crate::runtime::iso_from_ms(collected_ms);
        let plain = concat!(
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"123e4567-e89b-42d3-a456-426614174000\",\"cwd\":\"/private/project\"}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"compressed-input\",\"arguments\":\"private compressed input request\"}}\n",
            "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5.1-codex\",\"effort\":\"high\",\"instructions\":\"private instructions\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call_output\",\"output\":\"private tool output\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"text\":\"private user prompt\"}]}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"text\":\"private assistant content\"}]}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":60},\"model_context_window\":100}},\"timestamp\":\"__ACTIVITY__\"}\n"
        ).replace("__ACTIVITY__", &compressed_activity);
        std::fs::write(
            &transcript,
            zstd::stream::encode_all(plain.as_bytes(), 1).unwrap(),
        )
        .unwrap();

        let mut state = CollectionState::default();
        let result = collect_usage_once_with_command(
            &config,
            &env,
            &data_dir,
            "codex-compressed-host",
            CollectionMode::Full {
                force_history: false,
            },
            &mut state,
            None,
            &command,
            collected_ms,
            Some("UTC"),
        )
        .await
        .unwrap();
        for period in ["today", "month", "allTime"] {
            let row = &result.summary[period]["sessions"][format!("codex:{session_id}")];
            assert_eq!(row["nativeSessionId"], native_id, "{period}");
            assert_eq!(row["latestModel"], "gpt-5.1-codex", "{period}");
            assert_eq!(row["reasoningEffort"], "high", "{period}");
            assert_eq!(row["turnEnded"], false, "{period}");
            assert_eq!(row["waitingForInput"], true, "{period}");
            assert_eq!(row["contextTokens"], 60, "{period}");
            assert_eq!(row["contextWindow"], 100, "{period}");
            assert_eq!(row["promptCache"], Value::Null, "{period}");
            assert_eq!(row["lastUsedAt"], compressed_activity, "{period}");
            assert!(
                row["startedAt"]
                    .as_str()
                    .is_some_and(|value| !value.is_empty())
            );
            assert_eq!(row["projectLabel"], "project", "{period}");
            assert_eq!(row["totalTokens"], 10, "{period}: token usage is unchanged");
            assert_eq!(row["costUsd"], 0.5, "{period}: cost usage is unchanged");
        }
        let upload = crate::upload::build_upload_payload(&result.summary).unwrap();
        let serialized = format!(
            "{}{}{}",
            serde_json::to_string(&result.summary).unwrap(),
            serde_json::to_string(&upload).unwrap(),
            serde_json::to_string(&state.usage_anchor.as_ref().map(|anchor| {
                serde_json::json!({
                    "today": anchor.today,
                    "month": anchor.month,
                    "allTime": anchor.all_time,
                    "catalogProjects": anchor.catalog_projects,
                })
            }))
            .unwrap()
        );
        for private in [
            "private instructions",
            "private compressed input request",
            "compressed-input",
            "private tool output",
            "private user prompt",
            "private assistant content",
            "/private/project",
            transcript.to_string_lossy().as_ref(),
        ] {
            assert!(!serialized.contains(private), "{private}");
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
