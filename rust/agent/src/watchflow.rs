use std::collections::{HashMap, HashSet};

use crate::watchpolicy::clients_for_watch_path;
use crate::watchsetup::WatchSetup;

fn canonical(path: &str) -> String {
    crate::sources::normalize_absolute_lexical(path)
}

/// Attribute one stable filesystem event to usage-owning clients. The ignore
/// decision is per-client even though the physical watcher is shared.
pub fn usage_clients_for_path(
    setup: &WatchSetup,
    file_path: &str,
    unlinked_exporter: Option<&str>,
) -> Vec<String> {
    clients_for_watch_path(
        file_path,
        &setup.attribution_roots,
        |client, path| setup.ignore_for_client(client, path),
        setup.policy.copilot_exporter.as_ref(),
        unlinked_exporter,
    )
}

pub fn is_cursor_desktop_state_write(file_path: &str) -> bool {
    std::path::Path::new(file_path)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "state.vscdb" || name == "state.vscdb-wal")
}

fn parent_dir(path: &str) -> &str {
    std::path::Path::new(path)
        .parent()
        .and_then(|parent| parent.to_str())
        .unwrap_or("")
}

/// Attribute one stable filesystem event to self-sync source owners. This is
/// the original source-root contract; callers decide which owners their sync
/// runtime actually supports. Antigravity summary catalog files are excluded
/// because they refresh labels, not the RPC usage cache.
pub fn source_sync_clients_for_path(
    setup: &WatchSetup,
    file_path: &str,
    unlinked_exporter: Option<&str>,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Vec<String> {
    let clients = clients_for_watch_path(
        file_path,
        setup.self_sync_roots(),
        |client, path| setup.ignore_for_client(client, path),
        setup.policy.copilot_exporter.as_ref(),
        unlinked_exporter,
    );
    if !clients.iter().any(|client| client == "antigravity") {
        return clients;
    }
    let resolved = canonical(file_path);
    let summary_files = crate::sources::antigravity_summary_candidates(home, env, platform)
        .into_iter()
        .flat_map(|file| [file.clone(), format!("{file}-wal")])
        .collect::<HashSet<_>>();
    let cursor_roots = setup
        .self_sync_roots()
        .iter()
        .find(|(client, _)| client == "cursor")
        .map(|(_, roots)| roots.clone())
        .unwrap_or_default()
        .into_iter()
        .map(|root| canonical(&root))
        .collect::<HashSet<_>>();
    clients
        .into_iter()
        .filter(|client| {
            if client == "antigravity" && summary_files.contains(&resolved) {
                return false;
            }
            if client == "cursor"
                && (!is_cursor_desktop_state_write(&resolved)
                    || !cursor_roots.contains(parent_dir(&resolved)))
            {
                return false;
            }
            true
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watchsetup::{WATCH_POLLING_ENTRY_LIMIT, WatchSetupOutcome, plan_watch_setup};

    fn setup_for(clients: &str, home: &std::path::Path) -> WatchSetup {
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let outcome = plan_watch_setup(
            clients,
            &env,
            &home.to_string_lossy(),
            if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            },
            true,
            false,
            WATCH_POLLING_ENTRY_LIMIT,
        )
        .unwrap();
        let WatchSetupOutcome::Ready(setup) = outcome else {
            panic!("expected ready watch setup");
        };
        *setup
    }

    #[test]
    fn usage_event_attributes_to_source_owner() {
        let base = std::env::temp_dir().join(format!("tm-watchflow-{}", std::process::id()));
        let home = base.join("home");
        let projects = home.join(".claude/projects");
        std::fs::create_dir_all(&projects).unwrap();
        let setup = setup_for("claude", &home);
        let transcript = projects
            .join("session.jsonl")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            usage_clients_for_path(&setup, &transcript, None),
            vec![String::from("claude")]
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn antigravity_summary_files_do_not_request_cache_sync() {
        let base = std::env::temp_dir().join(format!("tm-watchflow-ag-{}", std::process::id()));
        let home = base.join("home");
        let root = home.join(".gemini/antigravity");
        std::fs::create_dir_all(&root).unwrap();
        let setup = setup_for("antigravity", &home);
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let summary = root
            .join("conversation_summaries.db")
            .to_string_lossy()
            .into_owned();
        assert!(
            !source_sync_clients_for_path(
                &setup,
                &summary,
                None,
                &env,
                &home.to_string_lossy(),
                platform
            )
            .contains(&String::from("antigravity"))
        );
        let state = root.join("brain/state.db").to_string_lossy().into_owned();
        let attributed = source_sync_clients_for_path(
            &setup,
            &state,
            None,
            &env,
            &home.to_string_lossy(),
            platform,
        );
        assert!(
            attributed.contains(&String::from("antigravity")),
            "attributed={attributed:?} roots={:?} ignored={} state={state}",
            setup.self_sync_roots(),
            setup.ignore_for_client("antigravity", &state),
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn cursor_desktop_state_write_is_source_sync_signal() {
        assert!(is_cursor_desktop_state_write("/x/state.vscdb"));
        assert!(is_cursor_desktop_state_write("/x/state.vscdb-wal"));
        assert!(!is_cursor_desktop_state_write("/x/state.vscdb-shm"));

        let base = std::env::temp_dir().join(format!("tm-watchflow-cursor-{}", std::process::id()));
        let home = base.join("home");
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let root =
            crate::sources::cursor_desktop_watch_roots(&home.to_string_lossy(), platform, &env)
                .into_iter()
                .next()
                .unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let setup = setup_for("cursor", &home);
        let state = std::path::Path::new(&root)
            .join("state.vscdb")
            .to_string_lossy()
            .into_owned();
        assert!(
            source_sync_clients_for_path(
                &setup,
                &state,
                None,
                &env,
                &home.to_string_lossy(),
                platform,
            )
            .contains(&String::from("cursor"))
        );
        let shm = std::path::Path::new(&root)
            .join("state.vscdb-shm")
            .to_string_lossy()
            .into_owned();
        assert!(
            !source_sync_clients_for_path(
                &setup,
                &shm,
                None,
                &env,
                &home.to_string_lossy(),
                platform,
            )
            .contains(&String::from("cursor"))
        );
        let _ = std::fs::remove_dir_all(base);
    }
}
