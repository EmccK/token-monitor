use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;

use crate::config::AgentConfig;
use crate::cursorusageevents::{CursorUsageEventIndex, cursor_cache_dir};
use crate::sessionarchive::{
    SessionArchiveApplyOptions, SessionArchiveUpdateOptions, SessionDayArchiveApplyOptions,
    apply_session_day_archive, apply_session_usage_archive, session_usage_archive_date,
    update_session_usage_archive,
};
use crate::sessionarchivestore::{
    SessionUsageArchiveStore, SessionUsageArchiveStoreOptions, read_session_usage_archive_snapshot,
    session_usage_archive_database_path, session_usage_archive_path,
};

struct ArchiveRuntimeState {
    archive: Option<Value>,
    store: Option<SessionUsageArchiveStore>,
}

/// The headless agent's `transformUsage` half of the archive store. The
/// collector summary is capture input first; `nativeRangeDays` stays on the
/// published projection exactly like the JS agent path (only `syncPayload`
/// strips it, at the wire boundary — see upload.rs).
#[derive(Clone)]
pub struct SessionUsageArchiveRuntime {
    state: Arc<Mutex<ArchiveRuntimeState>>,
    enabled: bool,
    dry_run: bool,
    projects_enabled: bool,
    clients: String,
    home_dir: String,
    database_path: PathBuf,
    legacy_path: PathBuf,
    cursor_events: Arc<Mutex<CursorUsageEventIndex>>,
}

fn lock_state(
    state: &Arc<Mutex<ArchiveRuntimeState>>,
) -> Result<MutexGuard<'_, ArchiveRuntimeState>, String> {
    state
        .lock()
        .map_err(|_| String::from("session archive runtime lock poisoned"))
}

fn costs_match(left: f64, right: f64) -> bool {
    (left - right).abs() <= 0.0000005
}

fn total_tokens(period: &Value) -> f64 {
    crate::archivehelpers::number_value(period.get("totalTokens"))
}

fn total_cost(period: &Value) -> f64 {
    crate::archivehelpers::number_value(period.get("costUsd"))
}

fn session_totals(row: &Value) -> (f64, f64) {
    (
        crate::archivehelpers::number_value(row.get("totalTokens")),
        crate::archivehelpers::number_value(row.get("costUsd")),
    )
}

/// `dailySessionsCoverSummary()` from the shared JS transform. Daily paging is
/// published only when its exact per-session token/cost coverage reconstructs
/// Today, Month and every advertised native range after archive restoration.
fn daily_sessions_cover_summary(days: &Value, summary: &Value) -> bool {
    let Some(days_object) = days.as_object() else {
        return false;
    };
    let today = summary
        .get("periodWindows")
        .and_then(|windows| windows.get("today"))
        .and_then(|window| window.get("key"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut windows = Vec::new();
    if let Some(native_windows) = summary.get("nativeRangeWindows").and_then(Value::as_object) {
        for (name, window) in native_windows {
            windows.push((
                name.clone(),
                window
                    .get("start")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                window
                    .get("end")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ));
        }
    }
    windows.push((String::from("today"), today.to_string(), today.to_string()));
    let month_start = if today.len() >= 7 {
        format!("{}-01", &today[..7])
    } else {
        String::new()
    };
    windows.push((String::from("month"), month_start, today.to_string()));

    for (name, start, end) in windows {
        let expected = if name == "today" || name == "month" {
            summary.get(&name)
        } else {
            summary
                .get("nativeRanges")
                .and_then(|ranges| ranges.get(&name))
        };
        let Some(expected) = expected.filter(|period| period.is_object()) else {
            return false;
        };
        if end.is_empty() {
            return false;
        }
        let mut tokens = 0.0f64;
        let mut cost = 0.0f64;
        let mut totals: std::collections::HashMap<String, (f64, f64)> =
            std::collections::HashMap::new();
        for (day, period) in days_object {
            if day.as_str() < start.as_str() || day.as_str() > end.as_str() {
                continue;
            }
            if !period.is_object() {
                return false;
            }
            tokens += total_tokens(period);
            cost += total_cost(period);
            if let Some(sessions) = period.get("sessions").and_then(Value::as_object) {
                for (key, row) in sessions {
                    let (row_tokens, row_cost) = session_totals(row);
                    let total = totals.entry(key.clone()).or_insert((0.0, 0.0));
                    total.0 += row_tokens;
                    total.1 += row_cost;
                }
            }
        }
        let expected_sessions = expected
            .get("sessions")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if tokens != total_tokens(expected)
            || !costs_match(cost, total_cost(expected))
            || totals.len() != expected_sessions.len()
        {
            return false;
        }
        for (key, row) in expected_sessions {
            let Some((row_tokens, row_cost)) = totals.get(&key).copied() else {
                return false;
            };
            let (expected_tokens, expected_cost) = session_totals(&row);
            if row_tokens != expected_tokens || !costs_match(row_cost, expected_cost) {
                return false;
            }
        }
    }
    true
}

fn project_rollup_for_period(period: &Value, projects_enabled: bool) -> Result<Value, String> {
    if !projects_enabled {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    usage_rs::port::project_rollup_from_sessions(Some(vec![
        period.get("sessions").cloned().unwrap_or(Value::Null),
    ]))
}

#[allow(clippy::too_many_arguments)]
fn project_daily_session_periods(
    visible: &mut Value,
    source_summary: &Value,
    archive: Option<&Value>,
    archive_date: i64,
    active_clients: &str,
    home_dir: &str,
    projects_enabled: bool,
) -> Result<(), String> {
    let Some(days) = source_summary
        .get("dailySessionPeriods")
        .filter(|days| jssemantics::truthy(days))
        .cloned()
    else {
        return Ok(());
    };
    let mut windows = serde_json::Map::new();
    if let Value::Object(days_object) = &days {
        for day in days_object.keys() {
            windows.insert(day.clone(), serde_json::json!({"start": day, "end": day}));
        }
    }
    let restore_input = serde_json::json!({
        "nativeRanges": days,
        "nativeRangeWindows": Value::Object(windows),
    });
    let restored = if let Some(archive) = archive {
        apply_session_day_archive(
            &restore_input,
            archive,
            &SessionDayArchiveApplyOptions {
                canonical: true,
                now_ms: Some(archive_date),
                active_clients: Some(active_clients),
                home_dir: Some(home_dir),
            },
        )?
        .get("nativeRanges")
        .cloned()
        .unwrap_or(Value::Null)
    } else {
        days
    };
    if !daily_sessions_cover_summary(&restored, visible) {
        if let Value::Object(object) = visible {
            object.shift_remove("dailySessionPeriods");
        }
        return Ok(());
    }
    let mut projected = serde_json::Map::new();
    if let Value::Object(restored_days) = &restored {
        for (day, period) in restored_days {
            let mut next = period.as_object().cloned().unwrap_or_default();
            next.insert(
                String::from("projects"),
                project_rollup_for_period(period, projects_enabled)?,
            );
            projected.insert(day.clone(), Value::Object(next));
        }
    }
    if let Value::Object(object) = visible {
        object.insert(
            String::from("dailySessionPeriods"),
            Value::Object(projected),
        );
    }
    Ok(())
}

impl SessionUsageArchiveRuntime {
    pub fn new(
        config: &AgentConfig,
        data_dir: &Path,
        env: &std::collections::HashMap<String, String>,
        home_dir: &str,
        platform: &str,
        cursor_source: Option<&crate::cursorusagesource::CursorUsageSource>,
    ) -> Self {
        let cursor_source = cursor_source.cloned();
        let cursor_events = Arc::new(Mutex::new(CursorUsageEventIndex::new(
            cursor_cache_dir(env, home_dir, platform),
            move || {
                cursor_source
                    .as_ref()
                    .is_some_and(|source| source.lifecycle_busy())
            },
        )));
        let store = if config.dry_run {
            None
        } else {
            let reader_index = Arc::clone(&cursor_events);
            let reader = Box::new(move || {
                let mut index = reader_index.lock().ok()?;
                index.read().cloned()
            }) as crate::sessionarchivestore::CursorUsageEventsReader;
            Some(SessionUsageArchiveStore::new(
                data_dir,
                SessionUsageArchiveStoreOptions {
                    home_dir: Some(home_dir.to_string()),
                    cursor_usage_events: Some(reader),
                    on_error: None,
                },
            ))
        };
        Self {
            state: Arc::new(Mutex::new(ArchiveRuntimeState {
                archive: None,
                store,
            })),
            enabled: config.session_usage_archive_enabled,
            dry_run: config.dry_run,
            projects_enabled: config.projects_enabled,
            clients: config.clients.clone(),
            home_dir: home_dir.to_string(),
            database_path: session_usage_archive_database_path(data_dir),
            legacy_path: session_usage_archive_path(data_dir),
            cursor_events,
        }
    }

    pub fn transform_summary(&self, summary: Value, fallback_now_ms: i64) -> Result<Value, String> {
        #[cfg(test)]
        crate::testprobe::record("transform-summary");
        let archive_date = session_usage_archive_date(Some(&summary), fallback_now_ms);
        if !self.enabled {
            let source_summary = summary.clone();
            let mut visible = summary;
            if let Value::Object(object) = &mut visible {
                object.shift_remove("sessionUsageArchiveFullScan");
            }
            project_daily_session_periods(
                &mut visible,
                &source_summary,
                None,
                archive_date,
                &self.clients,
                &self.home_dir,
                self.projects_enabled,
            )?;
            return if self.projects_enabled {
                usage_rs::port::apply_project_rollups(Some(vec![visible]))
            } else {
                Ok(visible)
            };
        }

        let mut state = lock_state(&self.state)?;
        let archive = if self.dry_run {
            let mut archive = match state.archive.clone() {
                Some(archive) => archive,
                None => read_session_usage_archive_snapshot(
                    &self.database_path,
                    &self.legacy_path,
                    false,
                )?,
            };
            {
                let cursor_events = Arc::clone(&self.cursor_events);
                let mut cursor_bridge = || {
                    let mut index = cursor_events.lock().ok()?;
                    index.read().cloned()
                };
                let mut options = SessionArchiveUpdateOptions {
                    canonical_summary: false,
                    home_dir: Some(self.home_dir.as_str()),
                    cursor_usage_events: Some(&mut cursor_bridge),
                };
                update_session_usage_archive(
                    &mut archive,
                    Some(&summary),
                    archive_date,
                    &mut options,
                )?;
            };
            state.archive = Some(archive.clone());
            archive
        } else {
            let Some(store) = state.store.as_mut() else {
                return Err(String::from("session archive store is unavailable"));
            };
            let result = store.capture(&summary, archive_date);
            if let Some(error) = result.error {
                eprintln!("[session-archive] update failed: {error}");
                return Err(error);
            }
            state.archive = Some(result.archive.clone());
            result.archive
        };
        let source_summary = summary.clone();
        let projection = summary;
        let mut visible = apply_session_usage_archive(
            &projection,
            &archive,
            &SessionArchiveApplyOptions {
                canonical: !self.dry_run,
                canonical_summary: false,
                now_ms: Some(archive_date),
                home_dir: Some(self.home_dir.as_str()),
            },
        )?;
        visible = apply_session_day_archive(
            &visible,
            &archive,
            &SessionDayArchiveApplyOptions {
                canonical: true,
                now_ms: Some(archive_date),
                active_clients: Some(&self.clients),
                home_dir: Some(&self.home_dir),
            },
        )?;
        if let Value::Object(object) = &mut visible {
            object.shift_remove("sessionUsageArchiveFullScan");
        }
        project_daily_session_periods(
            &mut visible,
            &source_summary,
            Some(&archive),
            archive_date,
            &self.clients,
            &self.home_dir,
            self.projects_enabled,
        )?;
        if self.projects_enabled {
            usage_rs::port::apply_project_rollups(Some(vec![visible]))
        } else {
            Ok(visible)
        }
    }

    pub fn close(&self) -> Result<(), String> {
        let mut state = lock_state(&self.state)?;
        if let Some(store) = state.store.as_mut() {
            store.close()?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn archive_for_test(&self) -> Option<Value> {
        self.state.lock().ok()?.archive.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_root(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "tm-session-archive-runtime-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn config(argv: &[&str], env: &HashMap<String, String>) -> AgentConfig {
        crate::config::config_from(
            &argv
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>(),
            env,
            "runtime-test",
        )
    }

    fn session(total: i64) -> Value {
        json!({
            "client": "claude",
            "sessionId": "s",
            "projectId": "p",
            "projectLabel": "Repo",
            "totalTokens": total,
            "costUsd": 0,
            "models": {"claude-test": total}
        })
    }

    fn period(total: i64) -> Value {
        if total == 0 {
            json!({"sessions": {}})
        } else {
            json!({"sessions": {"claude:s": session(total)}})
        }
    }

    fn summary(full_scan: bool, total: i64, updated_at: &str) -> Value {
        json!({
            "deviceId": "runtime-test",
            "updatedAt": updated_at,
            "sessionUsageArchiveFullScan": full_scan,
            "today": period(total),
            "month": period(total),
            "allTime": period(total)
        })
    }

    fn runtime(
        config: &AgentConfig,
        root: &Path,
        env: &HashMap<String, String>,
    ) -> SessionUsageArchiveRuntime {
        SessionUsageArchiveRuntime::new(
            config,
            root,
            env,
            root.join("home").to_string_lossy().as_ref(),
            if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            },
            None,
        )
    }

    #[test]
    fn dry_run_transform_is_memory_only_and_projects_after_archive() {
        let root = temp_root("dry");
        let env = HashMap::from([(
            String::from("HOME"),
            root.join("home").to_string_lossy().into_owned(),
        )]);
        let config = config(
            &["--dry-run", "--clients", "claude", "--projects", "1"],
            &env,
        );
        let archive = runtime(&config, &root, &env);
        let mut input = summary(true, 100, "2026-01-10T12:00:00.000Z");
        input["nativeRangeDays"] = json!({
            "2026-01-09": {"sessions": {"claude:s": session(40)}}
        });
        let visible = archive.transform_summary(input, 1).unwrap();

        assert!(visible.get("sessionUsageArchiveFullScan").is_none());
        assert_eq!(
            visible["nativeRangeDays"]["2026-01-09"]["sessions"]["claude:s"]["totalTokens"],
            json!(40),
            "nativeRangeDays stays on the projection like the JS agent path; only syncPayload strips it"
        );
        assert_eq!(
            archive.archive_for_test().unwrap()["sessions"]["claude:s"]["days"]["2026-01-09"]["session"]
                ["totalTokens"],
            json!(40),
            "nativeRangeDays is capture input as well as projection output"
        );
        assert_eq!(visible["month"]["projects"]["repo"]["tokens"], json!(100));
        assert_eq!(
            archive.archive_for_test().unwrap()["sessions"]["claude:s"]["periods"]["allTime"]["totalTokens"],
            json!(100)
        );
        assert!(!session_usage_archive_database_path(&root).exists());
        assert!(!session_usage_archive_path(&root).exists());
        archive.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn non_dry_capture_persists_and_feeds_apply_before_project_rollups() {
        let root = temp_root("persistent");
        let env = HashMap::from([(
            String::from("HOME"),
            root.join("home").to_string_lossy().into_owned(),
        )]);
        let config = config(&["--clients", "claude", "--projects", "1"], &env);
        let archive = runtime(&config, &root, &env);
        let mut first_input = summary(true, 100, "2026-01-10T12:00:00.000Z");
        first_input["nativeRangeDays"] = json!({
            "2026-01-09": {"sessions": {"claude:s": session(40)}}
        });
        let first = archive.transform_summary(first_input, 1).unwrap();
        assert_eq!(first["month"]["projects"]["repo"]["tokens"], json!(100));
        assert_eq!(
            first["nativeRangeDays"]["2026-01-09"]["sessions"]["claude:s"]["totalTokens"],
            json!(40)
        );
        assert!(session_usage_archive_database_path(&root).exists());
        let persisted = crate::sessionarchivestore::read_session_usage_archive_snapshot(
            &session_usage_archive_database_path(&root),
            &session_usage_archive_path(&root),
            true,
        )
        .unwrap();
        assert_eq!(
            persisted["sessions"]["claude:s"]["days"]["2026-01-09"]["session"]["totalTokens"],
            json!(40)
        );

        let second = archive
            .transform_summary(summary(false, 0, "2026-01-10T13:00:00.000Z"), 1)
            .unwrap();
        assert!(second.get("sessionUsageArchiveFullScan").is_none());
        assert_eq!(
            second["allTime"]["sessions"]["claude:s"]["totalTokens"],
            json!(100),
            "archived rows must be applied before project rollups: {second}"
        );
        assert_eq!(second["allTime"]["projects"]["repo"]["tokens"], json!(100));
        archive.close().unwrap();

        let reopened = runtime(&config, &root, &env);
        let third = reopened
            .transform_summary(summary(false, 0, "2026-01-10T14:00:00.000Z"), 1)
            .unwrap();
        assert_eq!(
            third["allTime"]["sessions"]["claude:s"]["totalTokens"],
            json!(100)
        );
        reopened.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    fn daily_projection_input(empty_past_sessions: bool, past_total: i64) -> Value {
        let mut input = summary(true, 100, "2026-01-10T12:00:00.000Z");
        input["today"] = period(60);
        input["today"]["totalTokens"] = json!(60);
        input["month"]["totalTokens"] = json!(100);
        input["allTime"]["totalTokens"] = json!(100);
        input["periodWindows"] = json!({
            "today": {"key": "2026-01-10", "endsAt": "2026-01-11T00:00:00.000Z"},
            "month": {"key": "2026-01", "endsAt": "2026-02-01T00:00:00.000Z"},
            "timeZone": "UTC"
        });
        input["nativeRanges"] = json!({
            "yesterday": {"totalTokens": 0, "costUsd": 0, "sessions": {}}
        });
        input["nativeRangeWindows"] = json!({
            "yesterday": {"start": "2026-01-09", "end": "2026-01-09"}
        });
        input["nativeRangeDays"] = json!({
            "2026-01-09": {"sessions": {"claude:s": session(40)}}
        });
        input["dailySessionPeriods"] = json!({
            "2026-01-09": {
                "totalTokens": past_total,
                "costUsd": 0,
                "sessions": if empty_past_sessions { json!({}) } else { json!({"claude:s": session(40)}) }
            },
            "2026-01-10": {
                "totalTokens": 60,
                "costUsd": 0,
                "sessions": {"claude:s": session(60)}
            }
        });
        input
    }

    #[test]
    fn full_scan_projects_archived_native_ranges_and_daily_periods_in_key_order() {
        let root = temp_root("daily-projection");
        let env = HashMap::from([(
            String::from("HOME"),
            root.join("home").to_string_lossy().into_owned(),
        )]);
        let config = config(&["--clients", "claude", "--projects", "1"], &env);
        let archive = runtime(&config, &root, &env);
        let visible = archive
            .transform_summary(daily_projection_input(false, 40), 1)
            .unwrap();

        assert_eq!(
            visible["nativeRanges"]["yesterday"]["sessions"]["claude:s"]["totalTokens"],
            json!(40)
        );
        assert_eq!(
            visible["nativeRanges"]["yesterday"]["sessions"]["claude:s"]["archived"],
            json!(true)
        );
        let daily = visible["dailySessionPeriods"]
            .as_object()
            .unwrap_or_else(|| panic!("daily periods must survive exact coverage: {visible}"));
        assert_eq!(
            daily.keys().cloned().collect::<Vec<_>>(),
            vec![String::from("2026-01-09"), String::from("2026-01-10")]
        );
        assert_eq!(
            daily["2026-01-09"]["sessions"]["claude:s"]["totalTokens"],
            json!(40)
        );
        assert_eq!(daily["2026-01-09"]["projects"]["repo"]["tokens"], json!(40));
        assert_eq!(daily["2026-01-10"]["projects"]["repo"]["tokens"], json!(60));
        assert_eq!(
            visible["nativeRangeDays"]["2026-01-09"]["sessions"]["claude:s"]["totalTokens"],
            json!(40),
            "nativeRangeDays stays on the projection like the JS agent path"
        );
        assert!(visible.get("sessionUsageArchiveFullScan").is_none());
        archive.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mismatched_daily_periods_are_removed_instead_of_published() {
        let root = temp_root("daily-mismatch");
        let env = HashMap::from([(
            String::from("HOME"),
            root.join("home").to_string_lossy().into_owned(),
        )]);
        let config = config(&["--clients", "claude", "--projects", "1"], &env);
        let archive = runtime(&config, &root, &env);
        let visible = archive
            .transform_summary(daily_projection_input(true, 41), 1)
            .unwrap();
        assert!(
            visible.get("dailySessionPeriods").is_none(),
            "coverage mismatches must not reach fixed-range upload: {visible}"
        );
        archive.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn malformed_daily_period_or_sessions_is_removed_by_the_coverage_gate() {
        for mutate in [
            Box::new(|input: &mut Value| {
                input["dailySessionPeriods"]["2026-01-09"] = Value::Null;
            }) as Box<dyn Fn(&mut Value)>,
            Box::new(|input: &mut Value| {
                input["dailySessionPeriods"]["2026-01-09"]["sessions"] = json!("malformed");
            }),
        ] {
            let root = temp_root("daily-malformed");
            let env = HashMap::from([(
                String::from("HOME"),
                root.join("home").to_string_lossy().into_owned(),
            )]);
            let config = config(&["--clients", "claude", "--projects", "1"], &env);
            let archive = runtime(&config, &root, &env);
            let mut input = daily_projection_input(false, 40);
            mutate(&mut input);
            let visible = archive.transform_summary(input, 1).unwrap();
            assert!(
                visible.get("dailySessionPeriods").is_none(),
                "malformed daily input must stay on the ordinary usage fallback: {visible}"
            );
            archive.close().unwrap();
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn disabled_archive_still_strips_the_private_marker_without_opening_sqlite() {
        let root = temp_root("disabled");
        let env = HashMap::from([(
            String::from("HOME"),
            root.join("home").to_string_lossy().into_owned(),
        )]);
        let config = config(
            &[
                "--clients",
                "claude",
                "--projects",
                "1",
                "--sessionArchive",
                "0",
            ],
            &env,
        );
        let archive = runtime(&config, &root, &env);
        let visible = archive
            .transform_summary(summary(true, 100, "2026-01-10T12:00:00.000Z"), 1)
            .unwrap();
        assert!(visible.get("sessionUsageArchiveFullScan").is_none());
        assert_eq!(visible["month"]["projects"]["repo"]["tokens"], json!(100));
        assert!(!session_usage_archive_database_path(&root).exists());
        archive.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}
