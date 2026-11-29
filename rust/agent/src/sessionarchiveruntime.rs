use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;

use crate::config::AgentConfig;
use crate::cursorusageevents::{CursorUsageEventIndex, cursor_cache_dir};
use crate::sessionarchive::{
    SessionArchiveApplyOptions, SessionArchiveUpdateOptions, apply_session_usage_archive,
    session_usage_archive_date, update_session_usage_archive,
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
/// collector summary is capture input first; `nativeRangeDays` is then removed
/// from the published projection, with the sync payload builder retaining the
/// same wire-level strip as a second boundary.
#[derive(Clone)]
pub struct SessionUsageArchiveRuntime {
    state: Arc<Mutex<ArchiveRuntimeState>>,
    enabled: bool,
    dry_run: bool,
    projects_enabled: bool,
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

fn without_native_range_days(mut summary: Value) -> Value {
    if let Value::Object(object) = &mut summary {
        object.remove("nativeRangeDays");
    }
    summary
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
            home_dir: home_dir.to_string(),
            database_path: session_usage_archive_database_path(data_dir),
            legacy_path: session_usage_archive_path(data_dir),
            cursor_events,
        }
    }

    pub fn transform_summary(&self, summary: Value, fallback_now_ms: i64) -> Result<Value, String> {
        #[cfg(test)]
        crate::testprobe::record("transform-summary");
        if !self.enabled {
            let mut visible = without_native_range_days(summary);
            if let Value::Object(object) = &mut visible {
                object.remove("sessionUsageArchiveFullScan");
            }
            return if self.projects_enabled {
                usage_rs::port::apply_project_rollups(Some(vec![visible]))
            } else {
                Ok(visible)
            };
        }

        let archive_date = session_usage_archive_date(Some(&summary), fallback_now_ms);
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
        let projection = without_native_range_days(summary);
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
        if let Value::Object(object) = &mut visible {
            object.remove("sessionUsageArchiveFullScan");
        }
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
        assert!(visible.get("nativeRangeDays").is_none());
        assert_eq!(
            archive.archive_for_test().unwrap()["sessions"]["claude:s"]["days"]["2026-01-09"]["session"]
                ["totalTokens"],
            json!(40),
            "nativeRangeDays remains capture input even though it leaves the projection"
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
        assert!(first.get("nativeRangeDays").is_none());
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
