use crate::sources::{client_source_roots, client_watch_candidates};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    ClaudeSourceFiles,
    CodexArchives,
    GeminiSourceFiles,
    KiloDb,
    TaskFiles,
    ClineCliJson,
    DshSessionLogs,
    GrokSessionFiles,
}

#[derive(Debug, Clone)]
pub struct WatchPolicyEntry {
    pub client: String,
    pub root: String,
    pub prefix: String,
    policy: Policy,
}

fn descendant_prefix(root: &str) -> String {
    if root.ends_with(std::path::MAIN_SEPARATOR) {
        root.to_string()
    } else {
        format!("{root}{}", std::path::MAIN_SEPARATOR)
    }
}

fn canonical_root(dir: &str) -> String {
    crate::sources::normalize_absolute_lexical(dir)
}

fn is_dsh_session_log_name(name: &str) -> bool {
    if name == "session.jsonl" || name == "session.jsonl.zstd" {
        return true;
    }
    let Some(rest) = name.strip_prefix("session.v") else {
        return false;
    };
    let digits = rest.chars().take_while(|ch| ch.is_ascii_digit()).count();
    digits > 0 && rest[digits..].starts_with(".jsonl") && {
        let suffix = &rest[digits..];
        suffix == ".jsonl" || suffix == ".jsonl.zstd"
    }
}

fn source_name(kind: Policy, name: &str) -> bool {
    match kind {
        Policy::ClaudeSourceFiles => name.ends_with(".jsonl") || name.ends_with(".meta.json"),
        Policy::GeminiSourceFiles => name.ends_with(".json") || name.ends_with(".jsonl"),
        Policy::TaskFiles => name == "ui_messages.json" || name == "api_conversation_history.json",
        Policy::ClineCliJson => name.ends_with(".json"),
        Policy::DshSessionLogs => is_dsh_session_log_name(name),
        Policy::GrokSessionFiles => [
            "updates.jsonl",
            "summary.json",
            "signals.json",
            "events.jsonl",
        ]
        .contains(&name),
        Policy::CodexArchives | Policy::KiloDb => false,
    }
}

fn recursive_source_files(kind: Policy, parts: &[String], resolved: &str) -> bool {
    let source = parts
        .last()
        .map(|name| source_name(kind, name))
        .unwrap_or(false);
    let Ok(stat) = std::fs::symlink_metadata(resolved) else {
        return !source;
    };
    if stat.file_type().is_symlink() {
        return !source
            || !std::fs::metadata(resolved)
                .map(|target| target.is_file())
                .unwrap_or(false);
    }
    !stat.is_dir() && !source
}

fn direct_kilo_db(parts: &[String]) -> bool {
    if parts.len() > 1 {
        return true;
    }
    let name = parts.first().map(String::as_str).unwrap_or("");
    !(name == "kilo.db" || name == "kilo.db-wal" || name == "kilo.db-shm")
}

fn policy_ignores(policy: Policy, parts: &[String], resolved: &str) -> bool {
    match policy {
        Policy::CodexArchives => Path::new(resolved)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".jsonl.zst")),
        Policy::KiloDb => direct_kilo_db(parts),
        _ => recursive_source_files(policy, parts, resolved),
    }
}

fn bound(
    entries: &mut Vec<WatchPolicyEntry>,
    claimed: &mut HashMap<String, HashSet<String>>,
    client: &str,
    dirs: Vec<String>,
    policy: Policy,
) {
    let seen = claimed.entry(client.into()).or_default();
    for root in dirs {
        let root = canonical_root(&root);
        if seen.insert(root.clone()) {
            entries.push(WatchPolicyEntry {
                client: client.into(),
                prefix: descendant_prefix(&root),
                root,
                policy,
            });
        }
    }
}

/// First slice of the original watch policy table: generic matcher machinery
/// plus providers whose rules are simple file-shape predicates. More complex
/// provider lane policies are intentionally not collapsed into these entries.
pub fn watch_policy_entries(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<Vec<WatchPolicyEntry>, String> {
    let candidates = client_watch_candidates(clients_csv, env, home, platform)?;
    let roots = client_source_roots(clients_csv, env, home, platform)?;
    let mut entries = Vec::new();
    let mut claimed = HashMap::new();
    let source_dirs = |client: &str, ids: &[&str]| {
        roots
            .get(client)
            .into_iter()
            .flatten()
            .filter(|root| ids.contains(&root.id.as_str()))
            .map(|root| root.dir.clone())
            .collect::<Vec<_>>()
    };
    bound(
        &mut entries,
        &mut claimed,
        "claude",
        source_dirs("claude", &["claude-projects", "claude-transcripts"]),
        Policy::ClaudeSourceFiles,
    );
    bound(
        &mut entries,
        &mut claimed,
        "codex",
        source_dirs("codex", &["codex-sessions"]),
        Policy::CodexArchives,
    );
    if let Some(dirs) = candidates.get("gemini") {
        bound(
            &mut entries,
            &mut claimed,
            "gemini",
            dirs.clone(),
            Policy::GeminiSourceFiles,
        );
    }
    bound(
        &mut entries,
        &mut claimed,
        "kilo",
        source_dirs("kilo", &["kilo-db"]),
        Policy::KiloDb,
    );
    bound(
        &mut entries,
        &mut claimed,
        "kilo",
        source_dirs("kilo", &["kilocode-tasks"]),
        Policy::TaskFiles,
    );
    bound(
        &mut entries,
        &mut claimed,
        "cline",
        source_dirs("cline", &["cline-tasks"]),
        Policy::TaskFiles,
    );
    bound(
        &mut entries,
        &mut claimed,
        "cline",
        source_dirs("cline", &["cline-cli-sessions"]),
        Policy::ClineCliJson,
    );
    if let Some(dirs) = candidates.get("dsh") {
        bound(
            &mut entries,
            &mut claimed,
            "dsh",
            dirs.clone(),
            Policy::DshSessionLogs,
        );
    }
    bound(
        &mut entries,
        &mut claimed,
        "grok",
        source_dirs("grok", &["grok-sessions"]),
        Policy::GrokSessionFiles,
    );
    Ok(entries)
}

/// Return true when every containing source policy votes to prune this path.
/// A root itself and paths outside every source root are never ignored.
pub fn watch_path_ignored(entries: &[WatchPolicyEntry], target: &str) -> bool {
    let resolved = canonical_root(target);
    let mut contained = false;
    for entry in entries {
        if resolved == entry.root {
            return false;
        }
        if !resolved.starts_with(&entry.prefix) {
            continue;
        }
        contained = true;
        let relative = &resolved[entry.prefix.len()..];
        let parts = relative
            .split(std::path::MAIN_SEPARATOR)
            .map(str::to_string)
            .collect::<Vec<_>>();
        if !policy_ignores(entry.policy, &parts, &resolved) {
            return false;
        }
    }
    contained
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recursive_sources_keep_directories_and_source_files() {
        let temp = std::env::temp_dir().join(format!("tm-watch-policy-{}", std::process::id()));
        let root = temp.join("claude");
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/a.jsonl"), "").unwrap();
        std::fs::write(root.join("nested/noise.txt"), "").unwrap();
        let root_text = root.to_string_lossy().into_owned();
        let entries = vec![WatchPolicyEntry {
            client: "claude".into(),
            prefix: descendant_prefix(&root_text),
            root: root_text.clone(),
            policy: Policy::ClaudeSourceFiles,
        }];
        assert!(!watch_path_ignored(&entries, &root_text));
        assert!(!watch_path_ignored(
            &entries,
            &root.join("nested").to_string_lossy()
        ));
        assert!(!watch_path_ignored(
            &entries,
            &root.join("nested/a.jsonl").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &entries,
            &root.join("nested/noise.txt").to_string_lossy()
        ));
        assert!(!watch_path_ignored(
            &entries,
            &temp.join("outside").to_string_lossy()
        ));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn dsh_versioned_transcript_names_are_sources() {
        assert!(is_dsh_session_log_name("session.jsonl"));
        assert!(is_dsh_session_log_name("session.v3.jsonl.zstd"));
        assert!(!is_dsh_session_log_name("session.vx.jsonl"));
    }
}
