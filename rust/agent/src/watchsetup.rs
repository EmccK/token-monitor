use std::collections::{HashMap, HashSet};

use crate::watchpolicy::{WatchPolicy, watch_entries_exceed, watch_path_ignored};

pub const WATCH_POLLING_ENTRY_LIMIT: usize = 20_000;
pub const WATCH_POLLING_LIMIT_CODE: &str = "watch-polling-limit";
pub const WATCH_POLLING_UNAVAILABLE_CODE: &str = "watch-polling-unavailable";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRefusal {
    pub code: &'static str,
    pub message: String,
}

pub struct WatchSetup {
    pub dirs: Vec<String>,
    pub watch_roots: Vec<(String, Vec<String>)>,
    pub policy: WatchPolicy,
    pub attribution_roots: Vec<(String, Vec<String>)>,
    self_sync_roots: Vec<(String, Vec<String>)>,
    client_entries: HashMap<String, Vec<crate::watchpolicy::WatchPolicyEntry>>,
    pub use_polling: bool,
}

impl WatchSetup {
    pub fn self_sync_roots(&self) -> &[(String, Vec<String>)] {
        &self.self_sync_roots
    }

    /// Per-client attribution ignore. The shared watcher uses union pruning,
    /// but an event retained for one client must not trigger another client
    /// whose own source contract rejects that path.
    pub fn ignore_for_client(&self, client: &str, path: &str) -> bool {
        let Some(entries) = self.client_entries.get(client) else {
            return false;
        };
        watch_path_ignored(entries, path)
    }
}

pub enum WatchSetupOutcome {
    Ready(Box<WatchSetup>),
    Refused(WatchRefusal),
}

fn ordered_roots(
    clients_csv: &str,
    roots: HashMap<String, Vec<String>>,
) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut ordered = Vec::new();
    for client in crate::watchdelta::normalize_clients(clients_csv)? {
        if let Some(dirs) = roots.get(&client) {
            ordered.push((client, dirs.clone()));
        }
    }
    Ok(ordered)
}

fn flattened_dirs(roots: &[(String, Vec<String>)]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut dirs = Vec::new();
    for (_, client_dirs) in roots {
        for dir in client_dirs {
            if seen.insert(dir.clone()) {
                dirs.push(dir.clone());
            }
        }
    }
    dirs
}

pub fn plan_watch_setup(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
    preferred_polling: bool,
    require_polling: bool,
    polling_entry_limit: usize,
) -> Result<WatchSetupOutcome, String> {
    let use_polling = crate::watchpolicy::resolve_watch_use_polling(preferred_polling, env);
    if require_polling && !use_polling {
        return Ok(WatchSetupOutcome::Refused(WatchRefusal {
            code: WATCH_POLLING_UNAVAILABLE_CODE,
            message: String::from("polling required but forbidden by the environment"),
        }));
    }
    let watch_roots = crate::sources::watch_client_roots(clients_csv, env, home, platform)?;
    let watch_roots = ordered_roots(clients_csv, watch_roots)?;
    let dirs = flattened_dirs(&watch_roots);
    let policy = crate::watchpolicy::build_watch_policy(clients_csv, env, home, platform)?;
    if use_polling
        && watch_entries_exceed(
            &dirs,
            |path| watch_path_ignored(&policy.entries, path),
            polling_entry_limit,
        )
    {
        return Ok(WatchSetupOutcome::Refused(WatchRefusal {
            code: WATCH_POLLING_LIMIT_CODE,
            message: format!("over {polling_entry_limit} paths to poll"),
        }));
    }
    if let Some(exporter) = &policy.copilot_exporter {
        exporter.remember_existing_alias();
    }
    let attribution = crate::sources::watch_attribution_roots(clients_csv, env, home, platform)?;
    let attribution_roots = ordered_roots(clients_csv, attribution)?;
    let self_sync = crate::sources::self_sync_source_roots(clients_csv, env, home, platform);
    let self_sync_roots = ordered_roots(clients_csv, self_sync)?;
    let mut client_entries = HashMap::new();
    for entry in &policy.entries {
        client_entries
            .entry(entry.client.clone())
            .or_insert_with(Vec::new)
            .push(entry.clone());
    }
    Ok(WatchSetupOutcome::Ready(Box::new(WatchSetup {
        dirs,
        watch_roots,
        policy,
        attribution_roots,
        self_sync_roots,
        client_entries,
        use_polling,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_polling_forbidden_by_environment_is_refused() {
        let env = HashMap::from([(String::from("CHOKIDAR_USEPOLLING"), String::from("0"))]);
        let outcome = plan_watch_setup(
            "claude",
            &env,
            "/definitely/missing/home",
            "linux",
            false,
            true,
            WATCH_POLLING_ENTRY_LIMIT,
        )
        .unwrap();
        let WatchSetupOutcome::Refused(refusal) = outcome else {
            panic!("expected refusal");
        };
        assert_eq!(refusal.code, WATCH_POLLING_UNAVAILABLE_CODE);
    }

    #[test]
    fn polling_entry_limit_is_refused_before_starting() {
        let base = std::env::temp_dir().join(format!("tm-watch-limit-{}", std::process::id()));
        let home = base.join("home");
        let projects = home.join(".claude/projects");
        std::fs::create_dir_all(projects.join("a")).unwrap();
        std::fs::create_dir_all(projects.join("b")).unwrap();
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let outcome = plan_watch_setup(
            "claude",
            &env,
            &home.to_string_lossy(),
            "linux",
            true,
            false,
            1,
        )
        .unwrap();
        let WatchSetupOutcome::Refused(refusal) = outcome else {
            panic!("expected refusal");
        };
        assert_eq!(refusal.code, WATCH_POLLING_LIMIT_CODE);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn ready_setup_dedupes_dirs_and_preserves_client_order() {
        let base = std::env::temp_dir().join(format!("tm-watch-setup-{}", std::process::id()));
        let home = base.join("home");
        std::fs::create_dir_all(home.join(".claude/projects")).unwrap();
        std::fs::create_dir_all(home.join(".codex/sessions")).unwrap();
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let outcome = plan_watch_setup(
            "codex,claude",
            &env,
            &home.to_string_lossy(),
            "linux",
            true,
            false,
            WATCH_POLLING_ENTRY_LIMIT,
        )
        .unwrap();
        let WatchSetupOutcome::Ready(setup) = outcome else {
            panic!("expected ready setup");
        };
        assert!(setup.dirs[0].contains(".codex"));
        assert!(setup.dirs[1].contains(".claude"));
        assert_eq!(
            setup.dirs.len(),
            setup.dirs.iter().collect::<HashSet<_>>().len()
        );
        assert_eq!(setup.attribution_roots[0].0, "codex");
        assert_eq!(setup.attribution_roots[1].0, "claude");
        let _ = std::fs::remove_dir_all(base);
    }
}
