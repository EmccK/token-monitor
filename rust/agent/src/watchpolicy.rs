use crate::sources::{
    antigravity_cli_data_dir, antigravity_data_roots, antigravity_summary_candidates,
    client_source_roots, client_watch_candidates, copilot_exporter_watch,
    cursor_desktop_watch_roots, reasonix_native_watch_roots, senpi_watch_targets, tokscale_home,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct CopilotExporterMatcher {
    canonical_file: String,
    canonical_parent: String,
    observed_alias: Arc<Mutex<Option<String>>>,
}

impl CopilotExporterMatcher {
    fn new(canonical_file: String, canonical_parent: String) -> Self {
        Self {
            canonical_file,
            canonical_parent,
            observed_alias: Arc::new(Mutex::new(None)),
        }
    }

    pub fn canonical_file(&self) -> &str {
        &self.canonical_file
    }

    pub fn matches(&self, resolved: &str) -> bool {
        copilot_exporter_matches(
            &self.canonical_file,
            &self.canonical_parent,
            &self.observed_alias,
            resolved,
        )
    }

    pub fn remember_existing_alias(&self) {
        let Ok(stat) = std::fs::symlink_metadata(&self.canonical_file) else {
            return;
        };
        if !stat.file_type().is_symlink() {
            if let Ok(real) = std::fs::canonicalize(&self.canonical_file)
                && let Some(name) = real.file_name()
            {
                let alias = Path::new(&self.canonical_parent)
                    .join(name)
                    .to_string_lossy()
                    .into_owned();
                self.matches(&alias);
            }
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.canonical_parent) else {
            return;
        };
        for entry in entries.flatten() {
            let alias = Path::new(&self.canonical_parent)
                .join(entry.file_name())
                .to_string_lossy()
                .into_owned();
            if self.matches(&alias) {
                break;
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Policy {
    ClaudeSourceFiles,
    ClaudeDesktopTranscripts,
    CodexArchives,
    GeminiSourceFiles,
    KiloDb,
    TaskFiles,
    ClineCliJson,
    DshSessionLogs,
    GrokSessionFiles,
    GrokUnifiedLog,
    KiroSessions,
    KiroCliDb,
    SenpiTargets(Vec<crate::sources::SenpiWatchTarget>),
    Hermes,
    OpenClaw,
    CopilotExporter(CopilotExporterMatcher),
    CopilotData,
    CopilotWorkspaceStorage,
    CopilotEmptyWindowSessions,
    CursorDesktopState,
    AntigravityHome,
    AntigravitySummary(String),
    ReasonixNative,
    PrimeSessions,
    PrimeArtifacts,
    CommandCode,
    OpenCode,
    MimoDb,
    JunieEvents,
    OpenCodeReviewJsonl,
    GooseDb,
    CherryStudioDb,
    CatpawDb,
    UnslothDb,
    DevinCliDb,
    ZcodeDb,
    ZedDb,
    CodeBuddyLogs,
    KeepEverything,
}

#[derive(Debug, Clone)]
pub struct WatchPolicyEntry {
    pub client: String,
    pub root: String,
    pub prefix: String,
    policy: Policy,
}

impl WatchPolicyEntry {
    pub(crate) fn copilot_exporter(&self) -> Option<&CopilotExporterMatcher> {
        match &self.policy {
            Policy::CopilotExporter(matcher) => Some(matcher),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WatchPolicy {
    pub entries: Vec<WatchPolicyEntry>,
    pub copilot_exporter: Option<CopilotExporterMatcher>,
}

const POLICY_KINDS: &[(&str, Policy)] = &[
    ("claude-source-files", Policy::ClaudeSourceFiles),
    (
        "claude-desktop-transcripts",
        Policy::ClaudeDesktopTranscripts,
    ),
    ("codex-archives", Policy::CodexArchives),
    ("gemini-source-files", Policy::GeminiSourceFiles),
    ("kilo-db", Policy::KiloDb),
    ("task-files", Policy::TaskFiles),
    ("cline-cli-json", Policy::ClineCliJson),
    ("dsh-session-logs", Policy::DshSessionLogs),
    ("grok-session-files", Policy::GrokSessionFiles),
    ("grok-unified-log", Policy::GrokUnifiedLog),
    ("kiro-sessions", Policy::KiroSessions),
    ("kiro-cli-db", Policy::KiroCliDb),
    ("hermes", Policy::Hermes),
    ("openclaw", Policy::OpenClaw),
    ("copilot-data", Policy::CopilotData),
    ("copilot-workspace-storage", Policy::CopilotWorkspaceStorage),
    (
        "copilot-empty-window-sessions",
        Policy::CopilotEmptyWindowSessions,
    ),
    ("cursor-desktop-state", Policy::CursorDesktopState),
    ("antigravity-home", Policy::AntigravityHome),
    ("reasonix-native", Policy::ReasonixNative),
    ("prime-sessions", Policy::PrimeSessions),
    ("prime-artifacts", Policy::PrimeArtifacts),
    ("commandcode", Policy::CommandCode),
    ("opencode", Policy::OpenCode),
    ("mimo-db", Policy::MimoDb),
    ("junie-events", Policy::JunieEvents),
    ("opencode-review-jsonl", Policy::OpenCodeReviewJsonl),
    ("goose-db", Policy::GooseDb),
    ("cherrystudio-db", Policy::CherryStudioDb),
    ("catpaw-db", Policy::CatpawDb),
    ("unsloth-db", Policy::UnslothDb),
    ("devin-cli-db", Policy::DevinCliDb),
    ("zcode-db", Policy::ZcodeDb),
    ("zed-db", Policy::ZedDb),
    ("codebuddy-logs", Policy::CodeBuddyLogs),
    ("keep-everything", Policy::KeepEverything),
];

fn unit_policy_kind(policy: &Policy) -> Option<&'static str> {
    POLICY_KINDS.iter().find_map(|(kind, candidate)| {
        if std::mem::discriminant(policy) == std::mem::discriminant(candidate) {
            Some(*kind)
        } else {
            None
        }
    })
}

fn unit_policy(kind: &str) -> Option<Policy> {
    POLICY_KINDS
        .iter()
        .find_map(|(name, policy)| (*name == kind).then(|| policy.clone()))
}

/// External watcher-worker representation of one policy entry. This is an
/// explicit wire contract rather than serde on the internal type: the Copilot
/// matcher contains process-local alias state, which must be rebuilt in the
/// worker rather than copied.
pub fn watch_policy_entry_to_wire(entry: &WatchPolicyEntry) -> serde_json::Value {
    let policy = match &entry.policy {
        Policy::SenpiTargets(targets) => serde_json::json!({
            "kind": "senpi-targets",
            "targets": targets.iter().map(|target| serde_json::json!({
                "path": target.path,
                "recursive": target.recursive,
                "projectChildren": target.project_children,
            })).collect::<Vec<_>>(),
        }),
        Policy::CopilotExporter(matcher) => serde_json::json!({
            "kind": "copilot-exporter",
            "canonicalFile": matcher.canonical_file,
            "canonicalParent": matcher.canonical_parent,
        }),
        Policy::AntigravitySummary(name) => serde_json::json!({
            "kind": "antigravity-summary",
            "name": name,
        }),
        unit => serde_json::json!({
            "kind": unit_policy_kind(unit).expect("unit watch policy kind missing from wire table"),
        }),
    };
    serde_json::json!({
        "client": entry.client,
        "root": entry.root,
        "prefix": entry.prefix,
        "policy": policy,
    })
}

pub fn watch_policy_entry_from_wire(value: &serde_json::Value) -> Result<WatchPolicyEntry, String> {
    let object = value
        .as_object()
        .ok_or("watch policy entry is not an object")?;
    let text = |key: &str| -> Result<String, String> {
        object
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("watch policy entry missing {key}"))
    };
    let policy_value = object
        .get("policy")
        .ok_or("watch policy entry missing policy")?;
    let kind = policy_value
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .ok_or("watch policy entry policy missing kind")?;
    let policy = match kind {
        "senpi-targets" => {
            let targets = policy_value
                .get("targets")
                .and_then(serde_json::Value::as_array)
                .ok_or("senpi targets are not an array")?
                .iter()
                .map(|target| {
                    Ok(crate::sources::SenpiWatchTarget {
                        path: target
                            .get("path")
                            .and_then(serde_json::Value::as_str)
                            .ok_or("senpi target missing path")?
                            .to_string(),
                        recursive: target
                            .get("recursive")
                            .and_then(serde_json::Value::as_bool)
                            .ok_or("senpi target missing recursive")?,
                        project_children: target
                            .get("projectChildren")
                            .and_then(serde_json::Value::as_bool)
                            .ok_or("senpi target missing projectChildren")?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            Policy::SenpiTargets(targets)
        }
        "copilot-exporter" => Policy::CopilotExporter(CopilotExporterMatcher::new(
            policy_value
                .get("canonicalFile")
                .and_then(serde_json::Value::as_str)
                .ok_or("copilot exporter missing canonicalFile")?
                .to_string(),
            policy_value
                .get("canonicalParent")
                .and_then(serde_json::Value::as_str)
                .ok_or("copilot exporter missing canonicalParent")?
                .to_string(),
        )),
        "antigravity-summary" => Policy::AntigravitySummary(
            policy_value
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or("antigravity summary missing name")?
                .to_string(),
        ),
        unit => unit_policy(unit).ok_or_else(|| format!("unknown watch policy kind {unit}"))?,
    };
    Ok(WatchPolicyEntry {
        client: text("client")?,
        root: text("root")?,
        prefix: text("prefix")?,
        policy,
    })
}

pub fn watch_policy_entries_to_wire(entries: &[WatchPolicyEntry]) -> Vec<serde_json::Value> {
    entries.iter().map(watch_policy_entry_to_wire).collect()
}

pub fn watch_policy_entries_from_wire(
    values: &[serde_json::Value],
) -> Result<Vec<WatchPolicyEntry>, String> {
    values.iter().map(watch_policy_entry_from_wire).collect()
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

fn source_name(kind: &Policy, name: &str) -> bool {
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
        Policy::JunieEvents => name == "events.jsonl",
        Policy::OpenCodeReviewJsonl => name.ends_with(".jsonl"),
        Policy::ClaudeDesktopTranscripts
        | Policy::CodexArchives
        | Policy::KiloDb
        | Policy::GrokUnifiedLog
        | Policy::KiroSessions
        | Policy::KiroCliDb
        | Policy::SenpiTargets(_)
        | Policy::Hermes
        | Policy::OpenClaw
        | Policy::CopilotExporter(_)
        | Policy::CopilotData
        | Policy::CopilotWorkspaceStorage
        | Policy::CopilotEmptyWindowSessions
        | Policy::CursorDesktopState
        | Policy::AntigravityHome
        | Policy::AntigravitySummary(_)
        | Policy::ReasonixNative
        | Policy::PrimeSessions
        | Policy::PrimeArtifacts
        | Policy::CommandCode
        | Policy::OpenCode
        | Policy::MimoDb
        | Policy::GooseDb
        | Policy::CherryStudioDb
        | Policy::CatpawDb
        | Policy::UnslothDb
        | Policy::DevinCliDb
        | Policy::ZcodeDb
        | Policy::ZedDb
        | Policy::CodeBuddyLogs
        | Policy::KeepEverything => false,
    }
}

fn recursive_file_ignore(source: bool, resolved: &str) -> bool {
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

fn recursive_source_files(kind: &Policy, parts: &[String], resolved: &str) -> bool {
    let source = parts
        .last()
        .map(|name| source_name(kind, name))
        .unwrap_or(false);
    recursive_file_ignore(source, resolved)
}

fn direct_child_ignore(parts: &[String], source: bool) -> bool {
    parts.len() > 1 || !source
}

fn direct_kilo_db(parts: &[String]) -> bool {
    let name = parts.first().map(String::as_str).unwrap_or("");
    direct_child_ignore(
        parts,
        name == "kilo.db" || name == "kilo.db-wal" || name == "kilo.db-shm",
    )
}

fn db_sidecar_name(name: &str, base: &str) -> bool {
    name == base || name == format!("{base}-wal") || name == format!("{base}-shm")
}

fn openclaw_db_name(name: &str) -> bool {
    db_sidecar_name(name, "openclaw-agent.sqlite")
}

fn copilot_db_name(name: &str) -> bool {
    db_sidecar_name(name, "data.db") || db_sidecar_name(name, "session-store.db")
}

fn codex_home_transcript_dir(name: &str) -> bool {
    name == "sessions" || name == "archived_sessions"
}

fn kiro_source_name(name: &str, parts: &[String]) -> bool {
    if parts.first().is_some_and(|part| part == "cli") {
        return name.ends_with(".json") || name.ends_with(".jsonl");
    }
    parts.len() > 1
        && parts[parts.len() - 2].starts_with("sess_")
        && (name == "session.json" || name == "messages.jsonl")
}

fn kiro_ignores(parts: &[String], resolved: &str) -> bool {
    if parts.len() == 1 && parts[0] == "cli" {
        return false;
    }
    if parts[0] != "cli"
        && parts.iter().enumerate().any(|(index, part)| {
            part == "snapshots" && index > 0 && parts[index - 1].starts_with("sess_")
        })
    {
        return true;
    }
    let source = parts
        .last()
        .is_some_and(|name| kiro_source_name(name, parts));
    recursive_file_ignore(source, resolved)
}

fn senpi_project_child_shape(target: &str, file: &str) -> bool {
    let prefix = format!("{target}{}", std::path::MAIN_SEPARATOR);
    if !file.starts_with(&prefix) {
        return false;
    }
    let relative = &file[prefix.len()..];
    let parts = relative
        .split(std::path::MAIN_SEPARATOR)
        .collect::<Vec<_>>();
    parts.len() == 1
        || (parts.get(1) == Some(&"senpi-task")
            && (parts.len() == 2 || parts.get(2) == Some(&"children")))
}

fn senpi_ignores(targets: &[crate::sources::SenpiWatchTarget], file: &str) -> bool {
    let separator = std::path::MAIN_SEPARATOR;
    !targets.iter().any(|target| {
        let target_path = canonical_root(&target.path);
        file == target_path
            || target_path.starts_with(&format!("{file}{separator}"))
            || (target.recursive && file.starts_with(&format!("{target_path}{separator}")))
            || (target.project_children && senpi_project_child_shape(&target_path, file))
    })
}

fn hermes_ignores(parts: &[String]) -> bool {
    let name = parts.last().map(String::as_str).unwrap_or("");
    if ["state.db", "state.db-wal", "state.db-shm"].contains(&name) {
        return false;
    }
    !(parts[0] == "logs"
        && (parts.len() == 1 || (parts.len() == 2 && parts[1].starts_with("agent.log"))))
}

fn openclaw_ignores(parts: &[String]) -> bool {
    if parts.len() == 1 {
        return false;
    }
    if parts[1] == "sessions" || parts[1] == "session-sqlite-import-archive" {
        return false;
    }
    if parts[1] != "agent" {
        return true;
    }
    if parts.len() == 2 {
        return false;
    }
    if parts.len() == 3 {
        return parts[2] != "codex-home" && parts[2] != "cli-auth" && !openclaw_db_name(&parts[2]);
    }
    if parts[2] == "codex-home" {
        return !codex_home_transcript_dir(&parts[3]);
    }
    if parts[2] != "cli-auth" {
        return true;
    }
    if parts[3] != "codex" {
        return true;
    }
    if parts.len() <= 5 {
        return false;
    }
    !codex_home_transcript_dir(&parts[5])
}

fn copilot_data_ignores(parts: &[String]) -> bool {
    if parts[0] == "otel" {
        return false;
    }
    if parts[0] == "session-state" {
        return parts.len() > 2 && !(parts.len() == 3 && parts[2] == "events.jsonl");
    }
    if parts.len() == 1 {
        return !copilot_db_name(&parts[0]);
    }
    true
}

fn copilot_workspace_ignores(parts: &[String]) -> bool {
    if parts.len() == 1 {
        return false;
    }
    if parts[1] == "chatSessions" {
        return false;
    }
    if parts.len() == 2 && parts[1] == "workspace.json" {
        return false;
    }
    true
}

fn antigravity_home_ignores(parts: &[String]) -> bool {
    if parts.len() == 1 {
        return !["annotations", "brain", "conversations"].contains(&parts[0].as_str())
            && parts[0] != "agyhub_summaries_proto.pb";
    }
    if !["annotations", "brain", "conversations"].contains(&parts[0].as_str()) {
        return true;
    }
    if parts[0] == "brain" {
        return parts.len() > 2;
    }
    false
}

fn prune_dependency_trees(parts: &[String]) -> bool {
    parts.iter().any(|part| {
        [
            ".git",
            ".hg",
            ".svn",
            "node_modules",
            ".venv",
            "venv",
            "__pycache__",
            ".tox",
        ]
        .contains(&part.as_str())
    })
}

fn strip_db_sidecar(name: &str) -> &str {
    name.strip_suffix("-wal")
        .or_else(|| name.strip_suffix("-shm"))
        .unwrap_or(name)
}

fn channel_db_name(name: &str, base: &str) -> bool {
    let name = strip_db_sidecar(name);
    let Some(core) = name.strip_suffix(".db") else {
        return false;
    };
    if core == base {
        return true;
    }
    let Some(channel) = core.strip_prefix(&format!("{base}-")) else {
        return false;
    };
    !channel.is_empty()
        && channel
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
}

fn catpaw_db_name(name: &str) -> bool {
    let name = strip_db_sidecar(name);
    let Some(scope) = name
        .strip_prefix("catpaw-memory-")
        .and_then(|rest| rest.strip_suffix(".db"))
    else {
        return false;
    };
    scope != "anon"
        && !scope.is_empty()
        && scope
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn reasonix_native_sidecar(path: &str) -> bool {
    let name = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    name.ends_with(".jsonl.meta")
        || name.ends_with(".jsonl.telemetry.json")
        || name.ends_with(".events.jsonl")
}

fn reasonix_ignores(resolved: &str) -> bool {
    if reasonix_native_sidecar(resolved) {
        return false;
    }
    if std::fs::metadata(resolved)
        .map(|stat| stat.is_dir())
        .unwrap_or(false)
    {
        return false;
    }
    true
}

fn prime_transcript_name(name: &str) -> bool {
    name.ends_with(".jsonl") && name != "rlm-subagents.jsonl"
}

fn prime_artifacts_ignore(parts: &[String], resolved: &str) -> bool {
    if prune_dependency_trees(parts) {
        return true;
    }
    if parts.len() == 1 {
        return match std::fs::metadata(resolved) {
            Ok(stat) => !stat.is_dir(),
            Err(_) => false,
        };
    }
    if !parts[1].starts_with("sub-") {
        return true;
    }
    if parts.len() == 2 {
        return false;
    }
    parts.len() != 3 || !prime_transcript_name(&parts[2])
}

fn commandcode_ignores(resolved: &str) -> bool {
    let name = Path::new(resolved)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if name.ends_with(".jsonl") && !name.ends_with(".checkpoints.jsonl") {
        return false;
    }
    if std::fs::metadata(resolved)
        .map(|stat| stat.is_dir())
        .unwrap_or(false)
    {
        return false;
    }
    true
}

fn opencode_ignores(parts: &[String]) -> bool {
    if parts.len() == 1 {
        return parts[0] != "storage" && !channel_db_name(&parts[0], "opencode");
    }
    if parts[0] != "storage" {
        return true;
    }
    if parts.len() == 2 {
        return parts[1] != "message";
    }
    if parts[1] != "message" {
        return true;
    }
    if parts.len() == 3 {
        return false;
    }
    if parts.len() == 4 {
        return !parts[3].ends_with(".json");
    }
    true
}

#[cfg(unix)]
fn same_dev_inode(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_dev_inode(_a: &std::fs::Metadata, _b: &std::fs::Metadata) -> bool {
    false
}

fn hardlink_count(metadata: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink()
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0
    }
}

fn copilot_exporter_matches(
    canonical_file: &str,
    canonical_parent: &str,
    observed_alias: &Mutex<Option<String>>,
    resolved: &str,
) -> bool {
    if resolved == canonical_file {
        return true;
    }
    if Path::new(resolved)
        .parent()
        .map(|dir| dir.to_string_lossy().into_owned())
        != Some(canonical_parent.to_string())
    {
        return false;
    }
    let configured = std::fs::symlink_metadata(canonical_file).ok();
    let observed = observed_alias.lock().ok().and_then(|alias| alias.clone());
    if configured.is_none() && Some(resolved.to_string()) != observed {
        return false;
    }
    let reported = std::fs::symlink_metadata(resolved).ok();
    if let (Some(configured), Some(reported)) = (configured.as_ref(), reported.as_ref()) {
        let same_object = same_dev_inode(configured, reported)
            && (hardlink_count(reported) == 1
                || std::fs::canonicalize(canonical_file).ok()
                    == std::fs::canonicalize(resolved).ok());
        if same_object {
            if let Ok(mut alias) = observed_alias.lock() {
                *alias = Some(resolved.to_string());
            }
            return true;
        }
    }
    configured.is_none() && reported.is_none() && Some(resolved.to_string()) == observed
}

fn ancestor_by_dirname(path: &str, count: usize) -> String {
    let mut current = Path::new(path).to_path_buf();
    for _ in 0..count {
        current = current.parent().map(Path::to_path_buf).unwrap_or(current);
    }
    current.to_string_lossy().into_owned()
}

fn desktop_transcript_missing_ignores(
    marker: Option<usize>,
    parts_len: usize,
    resolved: &str,
) -> bool {
    if marker.is_none() || parts_len <= marker.unwrap() + 2 {
        return false;
    }
    !resolved.ends_with(".jsonl")
}

fn claude_desktop_transcript_ignores(parts: &[String], resolved: &str) -> bool {
    let marker = parts.iter().position(|part| part == ".claude");
    let discovery_len = marker.unwrap_or(parts.len());
    if prune_dependency_trees(&parts[..discovery_len]) {
        return true;
    }
    if let Some(marker) = marker
        && parts.len() > marker + 1
        && !["projects", "transcripts"].contains(&parts[marker + 1].as_str())
    {
        return true;
    }

    let root = ancestor_by_dirname(resolved, parts.len());
    let mut current = root;
    for (index, part) in parts.iter().enumerate() {
        current = Path::new(&current)
            .join(part)
            .to_string_lossy()
            .into_owned();
        let mut stat = match std::fs::symlink_metadata(&current) {
            Ok(stat) => stat,
            Err(_) => return desktop_transcript_missing_ignores(marker, parts.len(), resolved),
        };
        let lane_root = marker.is_some_and(|marker| index == marker + 1);
        let transcript_file =
            marker.is_some_and(|marker| index == parts.len() - 1 && index > marker + 1);
        if stat.file_type().is_symlink() {
            if !lane_root && !transcript_file {
                return true;
            }
            match std::fs::metadata(&current) {
                Ok(target) => stat = target,
                Err(error) => {
                    let missing = matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    );
                    return !missing || (!lane_root && !resolved.ends_with(".jsonl"));
                }
            }
            if if lane_root {
                !stat.is_dir()
            } else {
                !stat.is_file()
            } {
                return true;
            }
        }
        if index < parts.len() - 1 || !transcript_file {
            if !stat.is_dir() {
                return true;
            }
        } else if !stat.is_dir() && (!stat.is_file() || !resolved.ends_with(".jsonl")) {
            return true;
        }
    }
    false
}

fn policy_ignores(policy: &Policy, parts: &[String], resolved: &str) -> bool {
    match policy {
        Policy::CodexArchives => Path::new(resolved)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".jsonl.zst")),
        Policy::ClaudeDesktopTranscripts => claude_desktop_transcript_ignores(parts, resolved),
        Policy::KiloDb => direct_kilo_db(parts),
        Policy::GrokUnifiedLog => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, name == "unified.jsonl")
        }
        Policy::KiroSessions => kiro_ignores(parts, resolved),
        Policy::KiroCliDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, db_sidecar_name(name, "data.sqlite3"))
        }
        Policy::SenpiTargets(targets) => senpi_ignores(targets, resolved),
        Policy::Hermes => hermes_ignores(parts),
        Policy::OpenClaw => openclaw_ignores(parts),
        Policy::CopilotExporter(exporter) => !exporter.matches(resolved),
        Policy::CopilotData => copilot_data_ignores(parts),
        Policy::CopilotWorkspaceStorage => copilot_workspace_ignores(parts),
        Policy::CopilotEmptyWindowSessions => parts.len() != 1 || !parts[0].ends_with(".jsonl"),
        Policy::CursorDesktopState => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, name == "state.vscdb" || name == "state.vscdb-wal")
        }
        Policy::AntigravityHome => antigravity_home_ignores(parts),
        Policy::AntigravitySummary(name) => {
            let child = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, child == name || child == format!("{name}-wal"))
        }
        Policy::ReasonixNative => reasonix_ignores(resolved),
        Policy::PrimeSessions => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, prime_transcript_name(name))
        }
        Policy::PrimeArtifacts => prime_artifacts_ignore(parts, resolved),
        Policy::CommandCode => commandcode_ignores(resolved),
        Policy::OpenCode => opencode_ignores(parts),
        Policy::MimoDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, channel_db_name(name, "mimocode"))
        }
        Policy::GooseDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, db_sidecar_name(name, "sessions.db"))
        }
        Policy::CherryStudioDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, db_sidecar_name(name, "cherrystudio.sqlite"))
        }
        Policy::CatpawDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, catpaw_db_name(name))
        }
        Policy::UnslothDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, db_sidecar_name(name, "studio.db"))
        }
        Policy::DevinCliDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, db_sidecar_name(name, "sessions.db"))
        }
        Policy::ZcodeDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, db_sidecar_name(name, "db.sqlite"))
        }
        Policy::ZedDb => {
            let name = parts.first().map(String::as_str).unwrap_or("");
            direct_child_ignore(parts, db_sidecar_name(name, "threads.db"))
        }
        Policy::CodeBuddyLogs => !["CodeBuddyIDE", "VSCode"].contains(&parts[0].as_str()),
        Policy::KeepEverything => false,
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
    for dir in &dirs {
        seen.insert(dir.clone());
    }
    let mut canonical_seen = HashSet::new();
    for root in dirs {
        let root = canonical_root(&root);
        if canonical_seen.insert(root.clone()) {
            entries.push(WatchPolicyEntry {
                client: client.into(),
                prefix: descendant_prefix(&root),
                root,
                policy: policy.clone(),
            });
        }
    }
}

/// Build the original watch policy table. Entry construction owns the shared
/// Copilot exporter matcher so discovery and event attribution use the same
/// observed inode alias state.
pub fn build_watch_policy(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<WatchPolicy, String> {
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
    let copilot_exporter = if candidates.contains_key("copilot") {
        copilot_exporter_watch(env, home).map(|exporter| {
            (
                exporter.dir,
                CopilotExporterMatcher::new(exporter.canonical_file, exporter.canonical_parent),
            )
        })
    } else {
        None
    };
    if let Some((dir, matcher)) = &copilot_exporter {
        bound(
            &mut entries,
            &mut claimed,
            "copilot",
            vec![dir.clone()],
            Policy::CopilotExporter(matcher.clone()),
        );
    }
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
    bound(
        &mut entries,
        &mut claimed,
        "kiro",
        source_dirs("kiro", &["kiro-sessions"]),
        Policy::KiroSessions,
    );
    if clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .any(|client| client == "senpi")
    {
        let ts_home = tokscale_home(env, home, platform)?;
        let targets = senpi_watch_targets(&ts_home, env);
        bound(
            &mut entries,
            &mut claimed,
            "senpi",
            candidates.get("senpi").cloned().unwrap_or_default(),
            Policy::SenpiTargets(targets),
        );
    }
    if let Some(dirs) = candidates.get("hermes") {
        bound(
            &mut entries,
            &mut claimed,
            "hermes",
            dirs.clone(),
            Policy::Hermes,
        );
    }
    bound(
        &mut entries,
        &mut claimed,
        "claude",
        source_dirs("claude", &["claude-desktop-transcripts"])
            .into_iter()
            .filter(|dir| {
                std::fs::metadata(dir)
                    .map(|stat| stat.is_dir())
                    .unwrap_or(false)
            })
            .collect(),
        Policy::ClaudeDesktopTranscripts,
    );
    if let Some(dirs) = candidates.get("openclaw") {
        bound(
            &mut entries,
            &mut claimed,
            "openclaw",
            dirs.clone(),
            Policy::OpenClaw,
        );
    }
    bound(
        &mut entries,
        &mut claimed,
        "copilot",
        source_dirs("copilot", &["copilot-data", "copilot-session-store"]),
        Policy::CopilotData,
    );
    bound(
        &mut entries,
        &mut claimed,
        "copilot",
        source_dirs("copilot", &["vscode-workspace-storage"]),
        Policy::CopilotWorkspaceStorage,
    );
    bound(
        &mut entries,
        &mut claimed,
        "copilot",
        source_dirs("copilot", &["vscode-empty-window-sessions"]),
        Policy::CopilotEmptyWindowSessions,
    );
    if clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .any(|client| client == "cursor")
    {
        bound(
            &mut entries,
            &mut claimed,
            "cursor",
            cursor_desktop_watch_roots(home, platform, env),
            Policy::CursorDesktopState,
        );
    }
    if clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .any(|client| client == "antigravity")
    {
        bound(
            &mut entries,
            &mut claimed,
            "antigravity",
            antigravity_data_roots(home),
            Policy::AntigravityHome,
        );
        for file in antigravity_summary_candidates(home, env, platform) {
            let dir = Path::new(&file)
                .parent()
                .map(|dir| dir.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = Path::new(&file)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            bound(
                &mut entries,
                &mut claimed,
                "antigravity",
                vec![dir],
                Policy::AntigravitySummary(name),
            );
        }
    }
    if clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .any(|client| client == "reasonix")
    {
        let dirs = reasonix_native_watch_roots(home, env, platform)?
            .into_iter()
            .filter(|dir| {
                std::fs::metadata(dir)
                    .map(|stat| stat.is_dir())
                    .unwrap_or(false)
            })
            .collect();
        bound(
            &mut entries,
            &mut claimed,
            "reasonix",
            dirs,
            Policy::ReasonixNative,
        );
    }
    if candidates.contains_key("prime-agent") {
        bound(
            &mut entries,
            &mut claimed,
            "prime-agent",
            source_dirs("prime-agent", &["prime-agent-sessions"]),
            Policy::PrimeSessions,
        );
        bound(
            &mut entries,
            &mut claimed,
            "prime-agent",
            source_dirs("prime-agent", &["prime-agent-artifacts"]),
            Policy::PrimeArtifacts,
        );
    }
    if let Some(dirs) = candidates.get("commandcode") {
        bound(
            &mut entries,
            &mut claimed,
            "commandcode",
            dirs.clone(),
            Policy::CommandCode,
        );
    }
    if let Some(dirs) = candidates.get("opencode") {
        bound(
            &mut entries,
            &mut claimed,
            "opencode",
            dirs.clone(),
            Policy::OpenCode,
        );
    }
    if let Some(dirs) = candidates.get("mimo") {
        bound(
            &mut entries,
            &mut claimed,
            "mimo",
            dirs.clone(),
            Policy::MimoDb,
        );
    }
    bound(
        &mut entries,
        &mut claimed,
        "junie",
        source_dirs("junie", &["junie-sessions"]),
        Policy::JunieEvents,
    );
    bound(
        &mut entries,
        &mut claimed,
        "opencodereview",
        source_dirs("opencodereview", &["opencodereview-sessions"]),
        Policy::OpenCodeReviewJsonl,
    );
    if let Some(dirs) = candidates.get("goose") {
        bound(
            &mut entries,
            &mut claimed,
            "goose",
            dirs.clone(),
            Policy::GooseDb,
        );
    }
    let with_basename = |client: &str, basename: &str| {
        candidates
            .get(client)
            .into_iter()
            .flatten()
            .filter(|dir| {
                Path::new(dir)
                    .file_name()
                    .is_some_and(|name| name == basename)
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    bound(
        &mut entries,
        &mut claimed,
        "cherrystudio",
        with_basename("cherrystudio", "Data"),
        Policy::CherryStudioDb,
    );
    if let Some(dirs) = candidates.get("catpaw") {
        bound(
            &mut entries,
            &mut claimed,
            "catpaw",
            dirs.clone(),
            Policy::CatpawDb,
        );
    }
    if let Some(dirs) = candidates.get("unsloth") {
        bound(
            &mut entries,
            &mut claimed,
            "unsloth",
            dirs.clone(),
            Policy::UnslothDb,
        );
    }
    bound(
        &mut entries,
        &mut claimed,
        "devin",
        with_basename("devin", "cli"),
        Policy::DevinCliDb,
    );
    bound(
        &mut entries,
        &mut claimed,
        "grok",
        with_basename("grok", "logs"),
        Policy::GrokUnifiedLog,
    );
    bound(
        &mut entries,
        &mut claimed,
        "zcode",
        with_basename("zcode", "db"),
        Policy::ZcodeDb,
    );
    bound(
        &mut entries,
        &mut claimed,
        "kiro",
        with_basename("kiro", "kiro-cli"),
        Policy::KiroCliDb,
    );
    bound(
        &mut entries,
        &mut claimed,
        "zed",
        with_basename("zed", "threads"),
        Policy::ZedDb,
    );
    bound(
        &mut entries,
        &mut claimed,
        "codebuddy",
        with_basename("codebuddy", "Logs"),
        Policy::CodeBuddyLogs,
    );

    // The current headless input surface has no structured custom scan paths.
    // With that input fixed, every recursive fallback root is a built-in root
    // and receives the keep-everything contract. Copilot's built-in roots are
    // already bounded above; self-synced cache roots stay excluded, while ACP
    // and parse-local Antigravity CLI stores are explicit exceptions.
    const CLIENT_ORDER: &[&str] = &[
        "claude",
        "codex",
        "hermes",
        "jcode",
        "prime-agent",
        "junie",
        "opencodereview",
        "goose",
        "mistral",
        "opencode",
        "openclaw",
        "amp",
        "droid",
        "cursor",
        "antigravity",
        "gemini",
        "kimi",
        "qwen",
        "grok",
        "copilot",
        "pi",
        "omp",
        "senpi",
        "zed",
        "kilo",
        "commandcode",
        "mimo",
        "muse",
        "zcode",
        "codebuddy",
        "workbuddy",
        "proma",
        "catpaw",
        "qoder",
        "qodercn",
        "mcode",
        "reasonix",
        "dsh",
        "kiro",
        "cline",
        "cherrystudio",
        "lmstudio",
        "unsloth",
        "devin",
        "fx",
    ];
    let acp_dirs = roots
        .get("antigravity")
        .into_iter()
        .flatten()
        .filter(|root| root.id == "t3-antigravity-acp")
        .map(|root| root.dir.clone())
        .collect::<HashSet<_>>();
    let mut recursive_roots = Vec::new();
    for client in CLIENT_ORDER {
        let Some(dirs) = candidates.get(*client) else {
            continue;
        };
        for dir in dirs {
            if *client == "copilot" {
                continue;
            }
            if matches!(*client, "cursor" | "antigravity")
                && !(*client == "antigravity" && acp_dirs.contains(dir))
            {
                continue;
            }
            if claimed
                .get(*client)
                .is_some_and(|claimed_dirs| claimed_dirs.contains(dir))
            {
                continue;
            }
            recursive_roots.push(canonical_root(dir));
        }
    }
    let antigravity_enabled = clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .any(|client| client == "antigravity");
    let cli_dir = antigravity_cli_data_dir(home, env);
    if antigravity_enabled
        && std::fs::metadata(&cli_dir)
            .map(|stat| stat.is_dir())
            .unwrap_or(false)
    {
        recursive_roots.push(canonical_root(&cli_dir));
    }
    let mut recursive_seen = HashSet::new();
    for root in recursive_roots {
        if recursive_seen.insert(root.clone()) {
            entries.push(WatchPolicyEntry {
                client: String::new(),
                prefix: descendant_prefix(&root),
                root,
                policy: Policy::KeepEverything,
            });
        }
    }
    Ok(WatchPolicy {
        entries,
        copilot_exporter: copilot_exporter.map(|(_, matcher)| matcher),
    })
}

/// Compatibility wrapper for callers that only need the ignore entries.
pub fn watch_policy_entries(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<Vec<WatchPolicyEntry>, String> {
    Ok(build_watch_policy(clients_csv, env, home, platform)?.entries)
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
        if !policy_ignores(&entry.policy, &parts, &resolved) {
            return false;
        }
    }
    contained
}

/// Attribute one watch event to clients by exact root/prefix ownership. The
/// ignore callback is per-client because overlapping roots use union semantics
/// for watching but each client keeps its own source contract for collection.
pub fn clients_for_watch_path<F>(
    file_path: &str,
    roots_by_client: &[(String, Vec<String>)],
    mut ignore_for_client: F,
    copilot_exporter: Option<&CopilotExporterMatcher>,
    unlinked_exporter: Option<&str>,
) -> Vec<String>
where
    F: FnMut(&str, &str) -> bool,
{
    if file_path.is_empty() {
        return Vec::new();
    }
    let resolved = canonical_root(file_path);
    let mut matched = Vec::new();
    for (client, roots) in roots_by_client {
        if client == "copilot"
            && unlinked_exporter.is_some()
            && unlinked_exporter == copilot_exporter.map(CopilotExporterMatcher::canonical_file)
            && roots
                .iter()
                .any(|root| root == unlinked_exporter.unwrap_or_default())
        {
            matched.push(client.clone());
            continue;
        }
        if ignore_for_client(client, &resolved) {
            continue;
        }
        if roots.iter().any(|root| {
            let resolved_root = canonical_root(root);
            resolved == resolved_root
                || resolved.starts_with(&descendant_prefix(&resolved_root))
                || (client == "copilot"
                    && copilot_exporter.is_some_and(|exporter| {
                        resolved_root == exporter.canonical_file() && exporter.matches(&resolved)
                    }))
        }) {
            matched.push(client.clone());
        }
    }
    matched
}

const SELF_WATCHED_SQLITE_SIDECAR_CLIENTS: &[&str] = &[
    "antigravity",
    "catpaw",
    "cherrystudio",
    "copilot",
    "cursor",
    "devin",
    "goose",
    "hermes",
    "kilo",
    "kiro",
    "mimo",
    "mcode",
    "opencode",
    "openclaw",
    "unsloth",
    "zcode",
    "zed",
];

fn sqlite_shm_sidecar_name(name: &str) -> bool {
    let Some(base) = name.strip_suffix("-shm") else {
        return false;
    };
    [".db", ".sqlite", ".sqlite3", ".vscdb"]
        .iter()
        .any(|extension| {
            base.strip_suffix(extension)
                .is_some_and(|prefix| !prefix.is_empty())
        })
}

pub fn is_self_watch_sqlite_sidecar_event(
    file_path: &str,
    roots_by_client: &[(String, Vec<String>)],
) -> bool {
    let Some(name) = Path::new(file_path)
        .file_name()
        .and_then(|name| name.to_str())
    else {
        return false;
    };
    if !sqlite_shm_sidecar_name(name) {
        return false;
    }
    let resolved = canonical_root(file_path);
    SELF_WATCHED_SQLITE_SIDECAR_CLIENTS.iter().any(|client| {
        roots_by_client
            .iter()
            .filter(|(owner, _)| owner == client)
            .flat_map(|(_, roots)| roots)
            .any(|root| {
                let root = canonical_root(root);
                resolved.starts_with(&descendant_prefix(&root))
            })
    })
}

pub fn chokidar_polling_env(env: &HashMap<String, String>) -> Option<bool> {
    env.get("CHOKIDAR_USEPOLLING").map(|raw| {
        let lower = raw.to_lowercase();
        if lower == "false" || lower == "0" {
            false
        } else if lower == "true" || lower == "1" {
            true
        } else {
            !lower.is_empty()
        }
    })
}

pub fn watch_polling_env_override(env: &HashMap<String, String>) -> Option<bool> {
    let raw = env
        .get("TOKEN_MONITOR_WATCH_POLLING")
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    if raw.is_empty() {
        None
    } else {
        Some(!matches!(raw.as_str(), "0" | "false" | "no" | "off"))
    }
}

pub fn watch_polling_forbidden(env: &HashMap<String, String>) -> bool {
    if let Some(chokidar_override) = chokidar_polling_env(env) {
        return !chokidar_override;
    }
    watch_polling_env_override(env) == Some(false)
}

pub fn resolve_watch_use_polling(preferred: bool, env: &HashMap<String, String>) -> bool {
    chokidar_polling_env(env)
        .or_else(|| watch_polling_env_override(env))
        .unwrap_or(preferred)
}

/// Count the same tree shape chokidar would poll, following directory symlinks
/// and stopping as soon as the configured limit is exceeded.
pub fn watch_entries_exceed<F>(dirs: &[String], ignored: F, limit: usize) -> bool
where
    F: Fn(&str) -> bool,
{
    let mut count = 0usize;
    let mut pending = dirs
        .iter()
        .map(|dir| canonical_root(dir))
        .collect::<Vec<_>>();
    let mut visited = HashSet::new();
    while let Some(dir) = pending.pop() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path().to_string_lossy().into_owned();
            if ignored(&path) {
                continue;
            }
            count += 1;
            if count > limit {
                return true;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let descend = file_type.is_dir()
                || (file_type.is_symlink()
                    && std::fs::metadata(&path)
                        .map(|stat| stat.is_dir())
                        .unwrap_or(false));
            if descend {
                pending.push(path);
            }
        }
    }
    false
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

    fn entry(root: &Path, policy: Policy) -> WatchPolicyEntry {
        let root = root.to_string_lossy().into_owned();
        WatchPolicyEntry {
            client: "test".into(),
            prefix: descendant_prefix(&root),
            root,
            policy,
        }
    }

    #[test]
    fn complex_provider_shapes_match_watch_contract() {
        let temp = std::env::temp_dir().join(format!("tm-watch-complex-{}", std::process::id()));
        let root = temp.join("root");
        std::fs::create_dir_all(root.join("sess_a")).unwrap();
        std::fs::write(root.join("sess_a/session.json"), "").unwrap();
        std::fs::write(root.join("sess_a/noise.txt"), "").unwrap();

        let kiro = vec![entry(&root, Policy::KiroSessions)];
        assert!(!watch_path_ignored(
            &kiro,
            &root.join("sess_a/session.json").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &kiro,
            &root.join("sess_a/noise.txt").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &kiro,
            &root.join("sess_a/snapshots/x").to_string_lossy()
        ));

        let hermes = vec![entry(&root, Policy::Hermes)];
        assert!(!watch_path_ignored(
            &hermes,
            &root.join("state.db-wal").to_string_lossy()
        ));
        assert!(!watch_path_ignored(
            &hermes,
            &root.join("logs/agent.log.1").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &hermes,
            &root.join("logs/deep/x").to_string_lossy()
        ));

        let openclaw = vec![entry(&root, Policy::OpenClaw)];
        assert!(!watch_path_ignored(
            &openclaw,
            &root
                .join("a1/agent/openclaw-agent.sqlite-wal")
                .to_string_lossy()
        ));
        assert!(!watch_path_ignored(
            &openclaw,
            &root
                .join("a1/agent/codex-home/sessions/x")
                .to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &openclaw,
            &root.join("a1/agent/codex-home/noise/x").to_string_lossy()
        ));

        let copilot = vec![entry(&root, Policy::CopilotData)];
        assert!(!watch_path_ignored(
            &copilot,
            &root.join("session-store.db-wal").to_string_lossy()
        ));
        assert!(!watch_path_ignored(
            &copilot,
            &root.join("session-state/s1/events.jsonl").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &copilot,
            &root.join("session-state/s1/other.txt").to_string_lossy()
        ));

        let cursor = vec![entry(&root, Policy::CursorDesktopState)];
        assert!(!watch_path_ignored(
            &cursor,
            &root.join("state.vscdb-wal").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &cursor,
            &root.join("deep/state.vscdb").to_string_lossy()
        ));

        let antigravity = vec![entry(&root, Policy::AntigravityHome)];
        assert!(!watch_path_ignored(
            &antigravity,
            &root.join("conversations/deep/x").to_string_lossy()
        ));
        assert!(!watch_path_ignored(
            &antigravity,
            &root.join("brain/session1").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &antigravity,
            &root.join("brain/session1/file").to_string_lossy()
        ));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn remaining_provider_lane_predicates_match_contract() {
        assert!(channel_db_name("opencode.db", "opencode"));
        assert!(channel_db_name("opencode-main.db-wal", "opencode"));
        assert!(channel_db_name("mimocode-team.db-shm", "mimocode"));
        assert!(!channel_db_name("opencode-.db", "opencode"));
        assert!(!channel_db_name("opencode-main.db.bak", "opencode"));
        assert!(catpaw_db_name("catpaw-memory-work.db"));
        assert!(catpaw_db_name("catpaw-memory-work.db-wal"));
        assert!(!catpaw_db_name("catpaw-memory-anon.db"));

        let parts = |value: &str| value.split('/').map(str::to_string).collect::<Vec<_>>();
        assert!(!opencode_ignores(&parts("opencode-main.db")));
        assert!(!opencode_ignores(&parts("storage/message/s1/a.json")));
        assert!(opencode_ignores(&parts("storage/message/s1/deep/a.json")));
        assert!(opencode_ignores(&parts("noise.txt")));

        assert!(prime_transcript_name("a.jsonl"));
        assert!(!prime_transcript_name("rlm-subagents.jsonl"));
        assert!(prune_dependency_trees(&parts("node_modules/pkg/x")));
    }

    #[test]
    fn senpi_project_children_shape_is_bounded() {
        let root = Path::new("/tmp/senpi-root");
        let target = crate::sources::SenpiWatchTarget {
            path: String::from("/tmp/senpi-root/projects"),
            recursive: false,
            project_children: true,
        };
        let entries = vec![entry(root, Policy::SenpiTargets(vec![target]))];
        assert!(!watch_path_ignored(&entries, "/tmp/senpi-root/projects/p"));
        assert!(!watch_path_ignored(
            &entries,
            "/tmp/senpi-root/projects/p/senpi-task/children/x"
        ));
        assert!(watch_path_ignored(
            &entries,
            "/tmp/senpi-root/projects/p/other/x"
        ));
    }

    #[test]
    fn unlinked_exporter_identity_attributes_without_parent_alias_state() {
        let canonical = "/tmp/copilot-export/otel.jsonl";
        let matcher = CopilotExporterMatcher::new(
            String::from(canonical),
            String::from("/tmp/copilot-export"),
        );
        let roots = vec![(String::from("copilot"), vec![String::from(canonical)])];
        let attributed = clients_for_watch_path(
            "/tmp/copilot-export/alias.jsonl",
            &roots,
            |_, _| false,
            Some(&matcher),
            Some(canonical),
        );
        assert_eq!(attributed, vec![String::from("copilot")]);
        assert!(
            clients_for_watch_path(
                "/tmp/copilot-export/alias.jsonl",
                &roots,
                |_, _| false,
                Some(&matcher),
                None,
            )
            .is_empty()
        );
    }

    #[test]
    fn copilot_exporter_parent_is_bounded_to_exact_file() {
        let temp = std::env::temp_dir().join(format!("tm-watch-exporter-{}", std::process::id()));
        let home = temp.join("home");
        let export = home.join("export");
        std::fs::create_dir_all(export.join("nested")).unwrap();
        let file = export.join("otel.jsonl");
        std::fs::write(&file, "").unwrap();
        let env = HashMap::from([(
            String::from("COPILOT_OTEL_FILE_EXPORTER_PATH"),
            file.to_string_lossy().into_owned(),
        )]);
        let home_text = home.to_string_lossy().into_owned();
        let entries = watch_policy_entries("copilot", &env, &home_text, "darwin").unwrap();
        assert!(!watch_path_ignored(&entries, &file.to_string_lossy()));
        assert!(watch_path_ignored(
            &entries,
            &export.join("noise.txt").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &entries,
            &export.join("nested/otel.jsonl").to_string_lossy()
        ));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn copilot_exporter_inside_otel_is_not_external() {
        let temp =
            std::env::temp_dir().join(format!("tm-watch-exporter-otel-{}", std::process::id()));
        let home = temp.join("home");
        let file = home.join(".copilot/otel/inner.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "").unwrap();
        let env = HashMap::from([(
            String::from("COPILOT_OTEL_FILE_EXPORTER_PATH"),
            file.to_string_lossy().into_owned(),
        )]);
        let home_text = home.to_string_lossy().into_owned();
        let entries = watch_policy_entries("copilot", &env, &home_text, "darwin").unwrap();
        let parent = home.join(".copilot/otel").to_string_lossy().into_owned();
        assert!(!entries.iter().any(|entry| entry.root == parent));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn claude_desktop_transcript_lane_prunes_noise_but_keeps_links_and_missing_jsonl() {
        let temp = std::env::temp_dir().join(format!("tm-watch-desktop-{}", std::process::id()));
        let home = temp.join("home");
        let root = home.join("Library/Application Support/Claude/local-agent-mode-sessions");
        let projects = root.join("session/.claude/projects");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::write(projects.join("a.jsonl"), "").unwrap();
        std::fs::write(projects.join("noise.txt"), "").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&projects, root.join("session/.claude/transcripts"))
                .unwrap();
            std::os::unix::fs::symlink(projects.join("a.jsonl"), projects.join("link.jsonl"))
                .unwrap();
        }
        let home_text = home.to_string_lossy().into_owned();
        let entries =
            watch_policy_entries("claude", &HashMap::new(), &home_text, "darwin").unwrap();
        assert!(!watch_path_ignored(
            &entries,
            &projects.join("a.jsonl").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &entries,
            &projects.join("noise.txt").to_string_lossy()
        ));
        assert!(!watch_path_ignored(
            &entries,
            &projects.join("missing.jsonl").to_string_lossy()
        ));
        assert!(watch_path_ignored(
            &entries,
            &projects.join("missing.txt").to_string_lossy()
        ));
        #[cfg(unix)]
        {
            assert!(!watch_path_ignored(
                &entries,
                &projects.join("link.jsonl").to_string_lossy()
            ));
            assert!(!watch_path_ignored(
                &entries,
                &root.join("session/.claude/transcripts").to_string_lossy()
            ));
        }
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn clients_for_watch_path_uses_prefix_exact_and_per_client_ignore() {
        let roots = vec![
            (
                String::from("claude"),
                vec![String::from("/tmp/watch/claude")],
            ),
            (
                String::from("codex"),
                vec![String::from("/tmp/watch/codex")],
            ),
        ];
        let clients = clients_for_watch_path(
            "/tmp/watch/claude/session.jsonl",
            &roots,
            |client, _| client == "claude",
            None,
            None,
        );
        assert!(clients.is_empty());
        let clients = clients_for_watch_path(
            "/tmp/watch/claude/session.jsonl",
            &roots,
            |_, _| false,
            None,
            None,
        );
        assert_eq!(clients, vec![String::from("claude")]);
        assert!(
            clients_for_watch_path("/tmp/watch/other", &roots, |_, _| false, None, None).is_empty()
        );
    }

    #[test]
    fn self_watch_sqlite_sidecar_requires_suffix_and_owned_root() {
        let roots = vec![(String::from("zcode"), vec![String::from("/tmp/zcode")])];
        assert!(is_self_watch_sqlite_sidecar_event(
            "/tmp/zcode/db.sqlite-shm",
            &roots
        ));
        assert!(is_self_watch_sqlite_sidecar_event(
            "/tmp/zcode/state.vscdb-shm",
            &roots
        ));
        assert!(!is_self_watch_sqlite_sidecar_event(
            "/tmp/zcode/db.sqlite-wal",
            &roots
        ));
        assert!(!is_self_watch_sqlite_sidecar_event(
            "/tmp/other/db.sqlite-shm",
            &roots
        ));
    }

    #[test]
    fn watch_policy_wire_round_trips_unit_and_stateful_variants() {
        let entries = vec![
            WatchPolicyEntry {
                client: String::from("claude"),
                root: String::from("/tmp/claude"),
                prefix: String::from("/tmp/claude/"),
                policy: Policy::ClaudeSourceFiles,
            },
            WatchPolicyEntry {
                client: String::from("antigravity"),
                root: String::from("/tmp/ag"),
                prefix: String::from("/tmp/ag/"),
                policy: Policy::AntigravitySummary(String::from("summary.json")),
            },
            WatchPolicyEntry {
                client: String::from("senpi"),
                root: String::from("/tmp/senpi"),
                prefix: String::from("/tmp/senpi/"),
                policy: Policy::SenpiTargets(vec![crate::sources::SenpiWatchTarget {
                    path: String::from("/tmp/senpi/project"),
                    recursive: true,
                    project_children: false,
                }]),
            },
            WatchPolicyEntry {
                client: String::from("copilot"),
                root: String::from("/tmp/copilot"),
                prefix: String::from("/tmp/copilot/"),
                policy: Policy::CopilotExporter(CopilotExporterMatcher::new(
                    String::from("/tmp/copilot/otel/session.jsonl"),
                    String::from("/tmp/copilot/otel"),
                )),
            },
        ];
        let wire = watch_policy_entries_to_wire(&entries);
        let decoded = watch_policy_entries_from_wire(&wire).unwrap();
        assert_eq!(watch_policy_entries_to_wire(&decoded), wire);
    }

    #[test]
    fn polling_env_resolution_matches_tri_state_contract() {
        let mut env = HashMap::new();
        assert_eq!(watch_polling_env_override(&env), None);
        assert!(!resolve_watch_use_polling(false, &env));
        env.insert(
            String::from("TOKEN_MONITOR_WATCH_POLLING"),
            String::from("0"),
        );
        assert_eq!(watch_polling_env_override(&env), Some(false));
        assert!(watch_polling_forbidden(&env));
        assert!(!resolve_watch_use_polling(true, &env));
        env.insert(String::from("CHOKIDAR_USEPOLLING"), String::from("1"));
        assert!(!watch_polling_forbidden(&env));
        assert!(resolve_watch_use_polling(false, &env));
        env.insert(String::from("CHOKIDAR_USEPOLLING"), String::from("0"));
        assert!(watch_polling_forbidden(&env));
        assert!(!resolve_watch_use_polling(true, &env));
    }

    #[test]
    fn watch_entries_exceed_counts_entries_and_follows_directory_links() {
        let temp = std::env::temp_dir().join(format!("tm-watch-count-{}", std::process::id()));
        let tree = temp.join("tree");
        std::fs::create_dir_all(tree.join("a/b")).unwrap();
        std::fs::create_dir_all(tree.join("target")).unwrap();
        std::fs::write(tree.join("a/file"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(tree.join("target"), tree.join("link")).unwrap();
        let root = tree.to_string_lossy().into_owned();
        assert!(watch_entries_exceed(
            std::slice::from_ref(&root),
            |_| false,
            0
        ));
        assert!(!watch_entries_exceed(&[root], |_| false, 20));
        assert!(!watch_entries_exceed(
            &[tree.join("missing").to_string_lossy().into_owned()],
            |_| false,
            0
        ));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn recursive_fallback_roots_keep_deep_files() {
        let temp = std::env::temp_dir().join(format!("tm-watch-fallback-{}", std::process::id()));
        let home = temp.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let entries = watch_policy_entries("zcode", &HashMap::new(), &home_text, "darwin").unwrap();
        let recursive = home.join(".zcode/projects").to_string_lossy().into_owned();
        assert!(entries.iter().any(|entry| entry.root == recursive));
        assert!(!watch_path_ignored(
            &entries,
            &home
                .join(".zcode/projects/noise/deep.txt")
                .to_string_lossy()
        ));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn antigravity_cli_store_is_recursive_fallback_but_sync_cache_is_not() {
        let temp =
            std::env::temp_dir().join(format!("tm-watch-ag-fallback-{}", std::process::id()));
        let home = temp.join("home");
        let cli = home.join(".gemini/antigravity-cli/conversations");
        std::fs::create_dir_all(&cli).unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let entries =
            watch_policy_entries("antigravity", &HashMap::new(), &home_text, "darwin").unwrap();
        let cli_text = cli.to_string_lossy().into_owned();
        assert!(entries.iter().any(|entry| entry.root == cli_text));
        assert!(!watch_path_ignored(
            &entries,
            &cli.join("nested/noise.bin").to_string_lossy()
        ));
        let cache = home
            .join(".config/tokscale/antigravity-cache")
            .to_string_lossy()
            .into_owned();
        assert!(!entries.iter().any(|entry| entry.root == cache));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn bounded_duplicate_roots_across_bindings_are_preserved() {
        let temp = std::env::temp_dir().join(format!("tm-watch-ag-dup-{}", std::process::id()));
        let home = temp.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let entries =
            watch_policy_entries("antigravity", &HashMap::new(), &home_text, "darwin").unwrap();
        let antigravity = home
            .join(".gemini/antigravity")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.root == antigravity)
                .count(),
            2
        );
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn dsh_versioned_transcript_names_are_sources() {
        assert!(is_dsh_session_log_name("session.jsonl"));
        assert!(is_dsh_session_log_name("session.v3.jsonl.zstd"));
        assert!(!is_dsh_session_log_name("session.vx.jsonl"));
    }
}
