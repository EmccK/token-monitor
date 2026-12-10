use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value};

const TITLE_MAX_CODE_POINTS: usize = 96;
const CANONICAL_TITLE_MAX_CODE_POINTS: usize = 160;
const T3_DEFAULT_TITLES: [&str; 2] = ["new thread", "start a new conversation"];
const DESKTOP_TITLE_SOURCE: &str = "claude-desktop";
const T3_TITLE_SOURCE: &str = "t3";

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct AntigravityCatalogTitleSource {
    pub native: Option<String>,
    pub t3: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SessionTitleState {
    pub metadata_cache: HashMap<String, Value>,
    pub invalidated_title_keys: HashSet<String>,
    pub t3_titles: HashMap<String, Option<String>>,
    pub catalog_title_sources: HashMap<String, String>,
    pub antigravity_catalog_title_sources: HashMap<String, AntigravityCatalogTitleSource>,
    pub catalog_projects: Value,
    catalog_project_fallback_labels: HashMap<(String, String), String>,
    catalog_project_owned_keys: HashSet<(String, String)>,
    scan_title_fallbacks: HashMap<String, String>,
}

impl Default for SessionTitleState {
    fn default() -> Self {
        Self {
            metadata_cache: HashMap::new(),
            invalidated_title_keys: HashSet::new(),
            t3_titles: HashMap::new(),
            catalog_title_sources: HashMap::new(),
            antigravity_catalog_title_sources: HashMap::new(),
            catalog_projects: crate::sessionpropagation::empty_catalog_projects(),
            catalog_project_fallback_labels: HashMap::new(),
            catalog_project_owned_keys: HashSet::new(),
            scan_title_fallbacks: HashMap::new(),
        }
    }
}

#[derive(Default, Debug, Clone)]
struct TitleAnswer {
    title: Option<String>,
    preserve_title: bool,
    native_fallback: Option<String>,
    catalog_title: Option<String>,
    catalog_title_null: bool,
    catalog_source: Option<String>,
    antigravity_catalog_source: Option<AntigravityCatalogTitleSource>,
    invalidated_catalog: Option<String>,
    t3_thread_revoked: bool,
    catalog_only: bool,
    project: Option<(String, String)>,
    catalog_project_resolved: bool,
    parent_session_id: Option<String>,
    turn_ended: Option<bool>,
    waiting_for_input: Option<bool>,
    turn_last_used_at: Option<String>,
    turn_state_authoritative: bool,
    started_at: Option<String>,
    last_used_at: Option<String>,
    latest_model: Option<Value>,
    reasoning_effort: Option<Value>,
    prompt_cache: Option<Value>,
    context: Option<(f64, f64)>,
    session_kind: Option<&'static str>,
}

#[derive(Clone, Debug, Default)]
struct AntigravitySummaryRow {
    title: Option<String>,
    preview: Option<String>,
    workspace_uris: Option<String>,
    parent_conversation_id: Option<String>,
    agent_name: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct AntigravityTitleStoreCache {
    stamp: String,
    summaries: HashMap<String, Option<AntigravitySummaryRow>>,
    validated_ids: HashSet<String>,
    misses: HashSet<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AntigravityTitleCache {
    stores: HashMap<PathBuf, AntigravityTitleStoreCache>,
}

#[derive(Clone, Debug, PartialEq)]
struct CursorTurnEvidence {
    ended: bool,
    last_used_at: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct CursorTitleStoreCache {
    stamp: String,
    titles: HashMap<String, String>,
    misses: HashSet<String>,
    legacy_titles: Option<HashMap<String, String>>,
    turn_ends: HashMap<String, Option<CursorTurnEvidence>>,
    turn_retries: HashSet<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CursorTitleCache {
    stores: HashMap<PathBuf, CursorTitleStoreCache>,
}

#[derive(Clone, Debug, Default)]
struct ClaudePromptCacheState {
    // `None` is JavaScript `undefined`: no observation has ever been read.
    // `Some(Null)` is an explicit cold/unknown observation and must survive as evidence.
    observation: Option<Value>,
    previous_message: Option<Value>,
}

#[derive(Clone, Debug, Default)]
struct ClaudeTranscriptIndex {
    custom_title: String,
    ai_title: String,
    stop_reason: String,
    user_since_stop: bool,
    latest_model: Option<Value>,
    // Absent means no configuration evidence; `Some(Null)` is the explicit unknown/clear state.
    reasoning_effort: Option<Value>,
    prompt_cache_state: ClaudePromptCacheState,
    context_observed: bool,
    context_tokens: f64,
    context_window: f64,
    trailing: Vec<u8>,
    dropping_long_line: bool,
    long_line_head: Vec<u8>,
    long_line_tail: Vec<u8>,
}

#[derive(Clone, Debug)]
struct ClaudeTranscriptCacheEntry {
    identity: String,
    size: u64,
    modified: Option<std::time::SystemTime>,
    index: ClaudeTranscriptIndex,
}

#[derive(Clone, Debug, Default)]
pub struct ClaudeTitleCache {
    transcripts: HashMap<PathBuf, ClaudeTranscriptCacheEntry>,
    evidence_by_session: HashMap<String, ClaudeTranscriptEvidence>,
    project_paths: HashMap<PathBuf, CodexFileMetadataCacheEntry>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ClaudeTranscriptEvidence {
    pub(crate) last_used_at: String,
    pub(crate) title: String,
    project: Option<(String, String)>,
    turn_ended: Option<bool>,
    latest_model: Option<Value>,
    reasoning_effort: Option<Value>,
    prompt_cache: Option<Value>,
    context_observed: bool,
    context_tokens: f64,
    context_window: f64,
}

#[derive(Clone, Debug, Default)]
struct CodexTranscriptIndex {
    // Absent means the bounded transcript scan supplied no configuration evidence.
    // `Some(Null)` is an authoritative unknown/clear reading.
    latest_model: Option<Value>,
    reasoning_effort: Option<Value>,
    turn_ended: Option<bool>,
    pending_input_calls: HashSet<String>,
    context_observed: bool,
    context_tokens: f64,
    context_window: f64,
    trailing: Vec<u8>,
    dropping_line: bool,
}

#[derive(Clone, Debug)]
struct CodexTranscriptCacheEntry {
    identity: String,
    size: u64,
    modified: Option<std::time::SystemTime>,
    index: CodexTranscriptIndex,
}

#[derive(Clone, Debug)]
struct CodexFileMetadataCacheEntry {
    fingerprint: String,
    value: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CodexTranscriptEvidence {
    pub(crate) latest_model: Option<Value>,
    pub(crate) reasoning_effort: Option<Value>,
    pub(crate) turn_ended: Option<bool>,
    pub(crate) waiting_for_input: Option<bool>,
    pub(crate) prompt_cache_observed: bool,
    pub(crate) context_observed: bool,
    pub(crate) context_tokens: f64,
    pub(crate) context_window: f64,
}

#[derive(Clone, Debug, Default)]
pub struct CodexTitleCache {
    transcripts: HashMap<PathBuf, CodexTranscriptCacheEntry>,
    evidence_by_session: HashMap<String, CodexTranscriptEvidence>,
    timestamps: HashMap<PathBuf, CodexFileMetadataCacheEntry>,
    project_paths: HashMap<PathBuf, CodexFileMetadataCacheEntry>,
}

#[derive(Clone, Debug, Default)]
struct BuddyTranscriptEvidence {
    title: String,
    turn_ended: Option<bool>,
    project: Option<(String, String)>,
    last_used_at: String,
    observed: bool,
}

#[derive(Clone, Debug)]
struct BuddyTranscriptCacheEntry {
    identity: String,
    size: u64,
    modified: Option<std::time::SystemTime>,
    project_path: String,
    evidence: BuddyTranscriptEvidence,
}

#[derive(Clone, Debug, Default)]
pub struct BuddyTitleCache {
    transcripts: HashMap<PathBuf, BuddyTranscriptCacheEntry>,
    evidence_by_session: HashMap<String, BuddyTranscriptEvidence>,
}

#[derive(Clone, Debug)]
struct DevinDbRowsCacheEntry {
    fingerprint: String,
    rows: HashMap<String, DevinSessionRow>,
}

#[derive(Clone, Debug, Default)]
struct DevinTitleCache {
    stores: HashMap<PathBuf, DevinDbRowsCacheEntry>,
}

#[derive(Clone, Debug, Default)]
struct ZcodeDbCacheEntry {
    stamp: String,
    rows: HashMap<String, ZcodeSessionRow>,
    misses: HashSet<String>,
    supported: Option<bool>,
}

#[derive(Clone, Debug, Default)]
struct ZcodeTitleCache {
    stores: HashMap<PathBuf, ZcodeDbCacheEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct SessionTitleCache {
    claude: ClaudeTitleCache,
    codex: CodexTitleCache,
    antigravity: AntigravityTitleCache,
    cursor: CursorTitleCache,
    buddy: BuddyTitleCache,
    devin: DevinTitleCache,
    zcode: ZcodeTitleCache,
    dsh: crate::dshsession::DshSessionCache,
    catpaw: crate::catpawcontext::CatPawContextCache,
}

impl SessionTitleCache {
    pub(crate) fn claude_mut(&mut self) -> &mut ClaudeTitleCache {
        &mut self.claude
    }
}

impl SessionTitleCache {
    pub(crate) fn scan_codex_activity_state(
        &mut self,
        path: &Path,
    ) -> Option<CodexTranscriptEvidence> {
        scan_codex_transcript_evidence(path, &mut self.codex)
    }

    pub fn seed_claude_turn_fallbacks(&mut self, periods: &[&Value]) {
        for period in periods {
            let Some(sessions) = period.get("sessions").and_then(Value::as_object) else {
                continue;
            };
            for session in sessions.values() {
                if session.get("client").and_then(Value::as_str) != Some("claude") {
                    continue;
                }
                let Some(session_id) = session.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                if self.claude.evidence_by_session.contains_key(session_id) {
                    continue;
                }
                let mut evidence = ClaudeTranscriptEvidence::default();
                if let Some(ended) = session.get("turnEnded").and_then(Value::as_bool) {
                    evidence.turn_ended = Some(ended);
                }
                if let Some(model) = session
                    .get("latestModel")
                    .and_then(Value::as_str)
                    .filter(|model| !model.is_empty())
                {
                    evidence.latest_model = Some(Value::String(model.to_string()));
                }
                if let Some(effort) = session.get("reasoningEffort")
                    && (effort.is_null() || effort.is_string())
                {
                    evidence.reasoning_effort = Some(effort.clone());
                }
                if let Some(cache) = session.get("promptCache")
                    && (cache.is_null() || cache.is_object())
                {
                    evidence.prompt_cache = Some(cache.clone());
                }
                let tokens = session
                    .get("contextTokens")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let window = session
                    .get("contextWindow")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if tokens > 0.0 && window > 0.0 {
                    evidence.context_observed = true;
                    evidence.context_tokens = tokens;
                    evidence.context_window = window;
                }
                let seeded = evidence.turn_ended.is_some()
                    || evidence.latest_model.is_some()
                    || evidence.reasoning_effort.is_some()
                    || evidence.prompt_cache.is_some()
                    || evidence.context_observed;
                if seeded {
                    self.claude
                        .evidence_by_session
                        .insert(session_id.to_string(), evidence);
                }
            }
        }
    }

    pub fn seed_codex_transcript_fallbacks(&mut self, periods: &[&Value]) {
        for period in periods {
            let Some(sessions) = period.get("sessions").and_then(Value::as_object) else {
                continue;
            };
            for session in sessions.values() {
                if session.get("client").and_then(Value::as_str) != Some("codex") {
                    continue;
                }
                let Some(session_id) = session.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                if self.codex.evidence_by_session.contains_key(session_id) {
                    continue;
                }
                let mut evidence = CodexTranscriptEvidence::default();
                if let Some(ended) = session.get("turnEnded").and_then(Value::as_bool) {
                    evidence.turn_ended = Some(ended);
                }
                if let Some(waiting) = session.get("waitingForInput").and_then(Value::as_bool) {
                    evidence.waiting_for_input = Some(waiting);
                }
                if let Some(model) = session.get("latestModel")
                    && (model.is_null() || model.is_string())
                {
                    evidence.latest_model = Some(model.clone());
                }
                if let Some(effort) = session.get("reasoningEffort")
                    && (effort.is_null() || effort.is_string())
                {
                    evidence.reasoning_effort = Some(effort.clone());
                }
                let tokens = session
                    .get("contextTokens")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let window = session
                    .get("contextWindow")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if tokens > 0.0 && window > 0.0 {
                    evidence.context_observed = true;
                    evidence.context_tokens = tokens;
                    evidence.context_window = window;
                }
                evidence.prompt_cache_observed =
                    session.get("promptCache").is_some_and(Value::is_null);
                let seeded = evidence.turn_ended.is_some()
                    || evidence.waiting_for_input.is_some()
                    || evidence.latest_model.is_some()
                    || evidence.reasoning_effort.is_some()
                    || evidence.context_observed
                    || evidence.prompt_cache_observed;
                if seeded {
                    self.codex
                        .evidence_by_session
                        .insert(session_id.to_string(), evidence);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct CatalogProjectContext<'a> {
    pub resolve_projects: bool,
    pub data_dir: &'a Path,
    pub windows_file_urls: bool,
}

#[derive(Clone, Debug, Default)]
struct NativeTitleResolution {
    present: bool,
    title: Option<String>,
    title_evidence: bool,
    source: Option<String>,
    project: Option<(String, String)>,
    project_resolved: bool,
    parent_session_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RetainedCatalogTitle {
    Missing,
    Null,
    Value(String),
}

fn clean_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_title(value: &str, max: usize, ellipsis: bool) -> String {
    let chars = value.chars().collect::<Vec<_>>();
    if chars.len() <= max {
        return value.to_string();
    }
    let keep = if ellipsis { max.saturating_sub(1) } else { max };
    let mut out = chars.into_iter().take(keep).collect::<String>();
    if ellipsis {
        out.push('…');
    }
    out
}

fn clean_catalog_title(value: Option<&Value>) -> String {
    let Some(value) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let text = clean_text(value);
    if text.chars().count() <= TITLE_MAX_CODE_POINTS {
        text
    } else {
        truncate_title(&text, TITLE_MAX_CODE_POINTS, true)
    }
}

fn canonical_title(value: &str) -> String {
    truncate_title(&clean_text(value), CANONICAL_TITLE_MAX_CODE_POINTS, false)
}

fn session_refs(periods: &Map<String, Value>) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for period in periods.values() {
        let Some(sessions) = period.get("sessions").and_then(Value::as_object) else {
            continue;
        };
        for session in sessions.values() {
            let client = session.get("client").and_then(Value::as_str).unwrap_or("");
            let session_id = session
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !client.is_empty()
                && !session_id.is_empty()
                && seen.insert((client.to_string(), session_id.to_string()))
            {
                out.push((client.to_string(), session_id.to_string()));
            }
        }
    }
    out
}

fn expand_home_path(value: &str, home: &Path) -> PathBuf {
    if value == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        return home.join(rest);
    }
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn t3_home_dir(home: &Path, env: &HashMap<String, String>) -> PathBuf {
    let configured = env
        .get("T3CODE_HOME")
        .map(|value| value.trim())
        .unwrap_or("");
    if configured.is_empty() {
        home.join(".t3")
    } else {
        expand_home_path(configured, home)
    }
}

pub(crate) fn discover_t3_db_paths(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let root = t3_home_dir(home, env);
    let mut out = Vec::new();
    for dir in [
        root.join("userdata"),
        root.join("dev").join("userdata"),
        root.join("dev"),
    ] {
        for name in ["statev2.sqlite", "state.sqlite"] {
            let path = dir.join(name);
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

pub(crate) fn open_readonly(path: &Path) -> Option<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(std::time::Duration::from_millis(250))
        .ok()?;
    db.execute_batch("PRAGMA query_only = ON").ok()?;
    Some(db)
}

fn table_names(db: &Connection) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Ok(mut statement) = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        && let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(0))
    {
        for row in rows.flatten() {
            out.insert(row);
        }
    }
    out
}

pub(crate) fn table_columns(db: &Connection, table: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let sql = format!("PRAGMA table_info({table})");
    if let Ok(mut statement) = db.prepare(&sql)
        && let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(1))
    {
        for row in rows.flatten() {
            out.insert(row);
        }
    }
    out
}

#[derive(Default)]
struct T3TitleRead {
    by_native_id: HashMap<String, String>,
    unavailable_native_ids: HashSet<String>,
    v2_seen_native_ids: HashSet<String>,
}

fn read_t3_title_store(path: &Path, driver: &str, wanted: &[String], out: &mut T3TitleRead) {
    if !path.is_file() {
        return;
    }
    let Some(db) = open_readonly(path) else {
        return;
    };
    let tables = table_names(&db);
    let json_ids = serde_json::to_string(wanted).unwrap_or_else(|_| String::from("[]"));
    let mut v2_seen = HashSet::new();
    let mut legacy_titles = HashMap::new();

    let v2_threads = "orchestration_v2_projection_threads";
    let v2_providers = "orchestration_v2_projection_provider_threads";
    if tables.contains(v2_threads) && tables.contains(v2_providers) {
        let columns = table_columns(&db, v2_threads);
        let provider_columns = table_columns(&db, v2_providers);
        if columns.contains("title")
            && provider_columns.contains("payload_json")
            && (provider_columns.contains("driver") || provider_columns.contains("provider"))
        {
            let driver_expression = if provider_columns.contains("driver") {
                if provider_columns.contains("provider") {
                    "COALESCE(r.driver, r.provider)"
                } else {
                    "r.driver"
                }
            } else {
                "r.provider"
            };
            let deleted_expression = if columns.contains("deleted_at") {
                "(t.deleted_at IS NOT NULL)"
            } else {
                "0"
            };
            let order = if columns.contains("updated_at") {
                " ORDER BY t.updated_at DESC, t.thread_id"
            } else {
                ""
            };
            let sql = format!(
                "SELECT (CASE WHEN json_valid(r.payload_json) THEN json_extract(r.payload_json, '$.nativeThreadRef.nativeId') END) AS cursorThreadId, t.title AS title, {deleted_expression} AS deleted \
                 FROM {v2_threads} t JOIN {v2_providers} r ON r.thread_id = t.thread_id \
                 WHERE {driver_expression} = ?1 AND (CASE WHEN json_valid(r.payload_json) THEN json_extract(r.payload_json, '$.nativeThreadRef.nativeId') END) IN (SELECT value FROM json_each(?2)){order}"
            );
            if let Ok(mut statement) = db.prepare(&sql)
                && let Ok(rows) = statement.query_map(rusqlite::params![driver, json_ids], |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)
                            .unwrap_or_default()
                            .unwrap_or_default(),
                        row.get::<_, Option<String>>(1)
                            .unwrap_or_default()
                            .unwrap_or_default(),
                        row.get::<_, i64>(2).unwrap_or(0) != 0,
                    ))
                })
            {
                for row in rows.flatten() {
                    let native_id = clean_text(&row.0);
                    if native_id.is_empty()
                        || v2_seen.contains(&native_id)
                        || out.v2_seen_native_ids.contains(&native_id)
                    {
                        continue;
                    }
                    v2_seen.insert(native_id.clone());
                    out.v2_seen_native_ids.insert(native_id.clone());
                    let title = clean_catalog_title(Some(&Value::String(row.1)));
                    if row.2
                        || title.is_empty()
                        || T3_DEFAULT_TITLES.contains(&title.to_lowercase().as_str())
                    {
                        out.unavailable_native_ids.insert(native_id);
                    } else {
                        out.by_native_id.entry(native_id).or_insert(title);
                    }
                }
            }
        }
    }

    if tables.contains("projection_threads") && tables.contains("provider_session_runtime") {
        let columns = table_columns(&db, "projection_threads");
        let runtime_columns = table_columns(&db, "provider_session_runtime");
        if columns.contains("title")
            && runtime_columns.contains("resume_cursor_json")
            && (driver == "codex" || runtime_columns.contains("provider_name"))
        {
            let thread_expression = if driver == "claudeAgent" {
                "(CASE WHEN json_valid(r.resume_cursor_json) THEN json_extract(r.resume_cursor_json, '$.resume') END)"
            } else {
                "(json_extract(r.resume_cursor_json, '$.threadId'))"
            };
            let mut where_parts = vec![String::from("1 = 1")];
            if columns.contains("deleted_at") {
                where_parts.push(String::from("t.deleted_at IS NULL"));
            }
            let params: Vec<rusqlite::types::Value> = if runtime_columns.contains("provider_name") {
                where_parts.push(String::from("r.provider_name = ?1"));
                vec![
                    rusqlite::types::Value::Text(driver.to_string()),
                    rusqlite::types::Value::Text(json_ids.clone()),
                ]
            } else {
                vec![rusqlite::types::Value::Text(json_ids.clone())]
            };
            let json_position = if runtime_columns.contains("provider_name") {
                "?2"
            } else {
                "?1"
            };
            let sql = format!(
                "SELECT {thread_expression} AS cursorThreadId, t.title AS title, 0 AS deleted \
                 FROM projection_threads t JOIN provider_session_runtime r ON r.thread_id = t.thread_id \
                 WHERE {} AND {thread_expression} IN (SELECT value FROM json_each({json_position}))",
                where_parts.join(" AND ")
            );
            if let Ok(mut statement) = db.prepare(&sql)
                && let Ok(rows) = statement.query_map(rusqlite::params_from_iter(params), |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)
                            .unwrap_or_default()
                            .unwrap_or_default(),
                        row.get::<_, Option<String>>(1)
                            .unwrap_or_default()
                            .unwrap_or_default(),
                    ))
                })
            {
                for row in rows.flatten() {
                    let native_id = clean_text(&row.0);
                    let title = clean_catalog_title(Some(&Value::String(row.1)));
                    if !native_id.is_empty()
                        && !title.is_empty()
                        && !T3_DEFAULT_TITLES.contains(&title.to_lowercase().as_str())
                    {
                        legacy_titles.entry(native_id).or_insert(title);
                    }
                }
            }
        }
    }

    for (native_id, title) in legacy_titles {
        if !out.v2_seen_native_ids.contains(&native_id) {
            out.by_native_id.entry(native_id).or_insert(title);
        }
    }
}

pub(crate) fn thread_id_candidates(session_id: &str) -> Vec<String> {
    let mut out = vec![session_id.to_string()];
    let bytes = session_id.as_bytes();
    for start in 0..bytes.len() {
        if start + 36 > bytes.len() {
            break;
        }
        let Ok(candidate) = std::str::from_utf8(&bytes[start..start + 36]) else {
            continue;
        };
        let parts: Vec<&str> = candidate.split('-').collect();
        if parts.len() == 5
            && parts[0].len() == 8
            && parts[1].len() == 4
            && parts[2].len() == 4
            && parts[3].len() == 4
            && parts[4].len() == 12
            && candidate
                .chars()
                .all(|character| character.is_ascii_hexdigit() || character == '-')
            && !out.iter().any(|existing| existing == candidate)
        {
            out.push(candidate.to_string());
        }
    }
    out
}

pub(crate) fn read_t3_session_meta(
    session_ids: &[String],
    driver: &str,
    home: &Path,
    env: &HashMap<String, String>,
) -> (HashMap<String, String>, HashSet<String>) {
    let mut candidates_by_session = HashMap::new();
    let mut candidate_ids = Vec::new();
    for session_id in session_ids {
        let candidates = if driver == "codex" {
            thread_id_candidates(session_id)
        } else {
            vec![session_id.clone()]
        };
        for candidate in &candidates {
            if !candidate_ids.contains(candidate) {
                candidate_ids.push(candidate.clone());
            }
        }
        candidates_by_session.insert(session_id.clone(), candidates);
    }
    let existing = discover_t3_db_paths(home, env)
        .into_iter()
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    if candidate_ids.is_empty() || existing.is_empty() {
        return (HashMap::new(), HashSet::new());
    }
    let mut read = T3TitleRead::default();
    for path in existing {
        read_t3_title_store(&path, driver, &candidate_ids, &mut read);
    }
    let mut titles = HashMap::new();
    let mut invalidated = HashSet::new();
    for (session_id, candidates) in candidates_by_session {
        if let Some(title) = candidates
            .iter()
            .find_map(|candidate| read.by_native_id.get(candidate))
        {
            titles.insert(session_id.clone(), title.clone());
        } else if candidates
            .iter()
            .any(|candidate| read.unavailable_native_ids.contains(candidate))
        {
            invalidated.insert(session_id);
        }
    }
    (titles, invalidated)
}

fn safe_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id != "."
        && session_id != ".."
        && !session_id.contains(['/', '\\'])
        && !session_id.contains('\0')
}

fn find_session_files(
    root: &Path,
    session_ids: &HashSet<String>,
    found: &mut HashMap<String, PathBuf>,
) {
    if found.len() == session_ids.len() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            find_session_files(&path, session_ids, found);
        } else if path.is_file()
            && let Some(name) = path.file_name().and_then(|name| name.to_str())
            && let Some(id) = name.strip_suffix(".jsonl")
            && session_ids.contains(id)
            && safe_session_id(id)
        {
            found.insert(id.to_string(), path);
        }
        if found.len() == session_ids.len() {
            return;
        }
    }
}

const CLAUDE_TITLE_READ_CHUNK_BYTES: usize = 256 * 1024;
const CLAUDE_MAX_METADATA_LINE_BYTES: usize = 64 * 1024;
const CLAUDE_LONG_LINE_HEAD_BYTES: usize = 64 * 1024;
const CLAUDE_LONG_LINE_TAIL_BYTES: usize = 8 * 1024;

fn json_key_value_start(text: &[u8], key: &str, from: usize) -> Option<(usize, usize)> {
    let needle = format!("\"{key}\"").into_bytes();
    let mut search_from = from;
    while search_from < text.len() {
        let key_start = text
            .get(search_from..)?
            .windows(needle.len())
            .position(|window| window == needle)
            .map(|offset| search_from + offset)?;
        let mut index = key_start + needle.len();
        while index < text.len() && text[index].is_ascii_whitespace() {
            index += 1;
        }
        if text.get(index) != Some(&b':') {
            search_from = key_start + 1;
            continue;
        }
        index += 1;
        while index < text.len() && text[index].is_ascii_whitespace() {
            index += 1;
        }
        return Some((key_start, index));
    }
    None
}

fn json_string_value_at(text: &[u8], start: usize) -> Option<&[u8]> {
    if text.get(start) != Some(&b'"') {
        return None;
    }
    let end = text
        .get(start + 1..)?
        .iter()
        .position(|byte| *byte == b'"')
        .map(|offset| start + 1 + offset)?;
    Some(&text[start + 1..end])
}

fn json_key_value_at_start(text: &[u8], key: &str) -> Option<usize> {
    let needle = format!("\"{key}\"").into_bytes();
    if !text.starts_with(&needle) {
        return None;
    }
    let mut index = needle.len();
    while index < text.len() && text[index].is_ascii_whitespace() {
        index += 1;
    }
    if text.get(index) != Some(&b':') {
        return None;
    }
    index += 1;
    while index < text.len() && text[index].is_ascii_whitespace() {
        index += 1;
    }
    Some(index)
}

fn json_string_prefix_at(text: &[u8], start: usize) -> Option<&[u8]> {
    if text.get(start) != Some(&b'"') {
        return None;
    }
    let rest = text.get(start + 1..)?;
    let end = rest
        .iter()
        .position(|byte| *byte == b'"')
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

fn json_string_values<'a>(text: &'a [u8], key: &str) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some((_, value_start)) = json_key_value_start(text, key, from) {
        if let Some(value) = json_string_value_at(text, value_start) {
            out.push(value);
            from = value_start + 1;
        } else {
            from = value_start.max(1);
        }
    }
    out
}

fn json_key_has_string(text: &[u8], key: &str, expected: &str) -> bool {
    json_string_values(text, key).contains(&expected.as_bytes())
}

fn json_key_has_true(text: &[u8], key: &str) -> bool {
    let mut from = 0;
    while let Some((_, value_start)) = json_key_value_start(text, key, from) {
        if text.get(value_start..value_start + 4) == Some(b"true") {
            return true;
        }
        from = value_start.max(1);
    }
    false
}

fn claude_oversized_record_kind(head: &[u8], tail: &[u8]) -> &'static str {
    if let Some(role) = json_string_values(head, "role").first() {
        if *role == b"user" {
            return "user";
        }
        if *role == b"assistant" {
            return "assistant";
        }
    }
    if json_key_has_string(head, "type", "assistant")
        || json_key_has_string(tail, "type", "assistant")
    {
        return "assistant";
    }
    if json_key_has_string(head, "type", "user") || json_key_has_string(tail, "type", "user") {
        return "user";
    }
    ""
}

fn claude_normalize_reasoning_effort(value: Option<&Value>) -> Value {
    let Some(text) = value.and_then(Value::as_str) else {
        return Value::Null;
    };
    let effort = text.trim();
    let valid = !effort.is_empty()
        && effort.len() <= 32
        && effort
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        && effort.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
        && !effort.eq_ignore_ascii_case("unknown");
    if valid {
        Value::String(effort.to_string())
    } else {
        Value::Null
    }
}

fn claude_model_delimited(value: &str, prefix: &str) -> bool {
    let Some(rest) = value.strip_prefix(prefix) else {
        return false;
    };
    rest.is_empty() || matches!(rest.as_bytes()[0], b'-' | b'@' | b':' | b'[')
}

fn claude_optional_one_model(value: &str, base: &str) -> bool {
    claude_model_delimited(value, base)
        || claude_model_delimited(value, &format!("{base}.1"))
        || claude_model_delimited(value, &format!("{base}-1"))
}

fn claude_context_window(model: &str) -> f64 {
    let value = model.to_lowercase();
    if value.is_empty() {
        return 0.0;
    }
    if value.contains("[1m]") {
        return 1_000_000.0;
    }
    let native = claude_model_delimited(&value, "claude-opus-5")
        || claude_model_delimited(&value, "claude-opus-4-7")
        || claude_model_delimited(&value, "claude-opus-4-8")
        || claude_model_delimited(&value, "claude-sonnet-5")
        || claude_optional_one_model(&value, "claude-fable-5")
        || claude_optional_one_model(&value, "claude-mythos-5")
        || claude_model_delimited(&value, "claude-mythos-preview");
    let provider_sonnet = ["", "global.", "us.", "eu.", "apac.", "au.", "jp."]
        .iter()
        .any(|prefix| {
            claude_model_delimited(&value, &format!("{prefix}anthropic.claude-sonnet-5"))
        });
    if native || provider_sonnet {
        1_000_000.0
    } else {
        200_000.0
    }
}

fn claude_reported_token_count(value: Option<&Value>) -> Option<f64> {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64()?,
        Some(Value::String(text)) => {
            if text.trim().is_empty() {
                return None;
            }
            jssemantics::string_to_number(text)
        }
        _ => return None,
    };
    (number.is_finite() && number.fract() == 0.0 && number >= 0.0).then_some(number)
}

fn claude_current_context_usage(usage: &Value) -> Option<&Value> {
    if !usage.is_object() {
        return None;
    }
    if let Some(iterations) = usage.get("iterations").and_then(Value::as_array) {
        for iteration in iterations.iter().rev() {
            if matches!(
                iteration.get("type").and_then(Value::as_str),
                Some("message") | Some("fallback_message")
            ) {
                return Some(iteration);
            }
        }
    }
    Some(usage)
}

fn claude_clear_context_usage(index: &mut ClaudeTranscriptIndex) {
    index.context_observed = true;
    index.context_tokens = 0.0;
    index.context_window = 0.0;
}

fn claude_apply_context_usage(index: &mut ClaudeTranscriptIndex, model: &str, usage: &Value) {
    let Some(measurement) = claude_current_context_usage(usage) else {
        return;
    };
    let Some(input_tokens) = claude_reported_token_count(measurement.get("input_tokens")) else {
        return;
    };
    let optional_count = |key: &str| {
        if !measurement
            .as_object()
            .is_some_and(|object| object.contains_key(key))
        {
            return Some(0.0);
        }
        claude_reported_token_count(measurement.get(key))
    };
    let Some(cache_creation_tokens) = optional_count("cache_creation_input_tokens") else {
        return;
    };
    let Some(cache_read_tokens) = optional_count("cache_read_input_tokens") else {
        return;
    };
    let total = input_tokens + cache_creation_tokens + cache_read_tokens;
    if total == 0.0 {
        return;
    }
    index.context_observed = true;
    index.context_tokens = total;
    index.context_window = claude_context_window(model);
}

fn claude_prompt_cache_count(value: Option<&Value>) -> Option<f64> {
    let number = value.and_then(jssemantics::as_number)?;
    (number.is_finite()
        && number.fract() == 0.0
        && (0.0..=9_007_199_254_740_991.0).contains(&number))
    .then_some(number)
}

fn claude_apply_prompt_cache_entry(state: &mut ClaudePromptCacheState, entry: &Value) {
    if !entry.is_object() {
        return;
    }
    let timestamp_value = entry.get("timestamp").unwrap_or(&Value::Null);
    if !jssemantics::truthy(timestamp_value) {
        return;
    }
    let timestamp_text = jssemantics::string_convert(timestamp_value);
    let Some(at) = jssemantics::parse_lenient_date_ms(&timestamp_text) else {
        return;
    };
    if at <= 0 {
        return;
    }
    if entry.get("isSidechain") == Some(&Value::Bool(true)) {
        return;
    }
    if entry.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
        || entry.get("isCompactSummary") == Some(&Value::Bool(true))
    {
        state.observation = Some(Value::Null);
        state.previous_message = None;
        return;
    }
    if entry.get("type").and_then(Value::as_str) != Some("assistant") {
        return;
    }
    let Some(message) = entry.get("message") else {
        return;
    };
    let usage = message.get("usage").unwrap_or(&Value::Null);
    if !jssemantics::truthy(usage) || entry.get("isApiErrorMessage") == Some(&Value::Bool(true)) {
        return;
    }
    let message_id = message.get("id").cloned().unwrap_or(Value::Null);
    if jssemantics::truthy(&message_id) && Some(&message_id) == state.previous_message.as_ref() {
        return;
    }
    state.previous_message = if jssemantics::truthy(&message_id) {
        Some(message_id)
    } else {
        None
    };
    let measurement = usage
        .get("iterations")
        .and_then(Value::as_array)
        .and_then(|iterations| {
            iterations.iter().rfind(|iteration| {
                matches!(
                    iteration.get("type").and_then(Value::as_str),
                    Some("message") | Some("fallback_message")
                )
            })
        })
        .unwrap_or(usage);
    let read = claude_prompt_cache_count(measurement.get("cache_read_input_tokens"));
    let write = claude_prompt_cache_count(measurement.get("cache_creation_input_tokens"));
    let (Some(read), Some(write)) = (read, write) else {
        state.observation = Some(Value::Null);
        return;
    };
    if read + write == 0.0 {
        state.observation = Some(Value::Null);
        return;
    }
    let tiers = measurement.get("cache_creation").unwrap_or(&Value::Null);
    let short = claude_prompt_cache_count(tiers.get("ephemeral_5m_input_tokens")).unwrap_or(0.0);
    let long = claude_prompt_cache_count(tiers.get("ephemeral_1h_input_tokens")).unwrap_or(0.0);
    let ttl_seconds = if short > 0.0 {
        300
    } else if long > 0.0 {
        3600
    } else {
        0
    };
    state.observation = if ttl_seconds == 0 {
        Some(Value::Null)
    } else {
        Some(serde_json::json!({
            "observedAt": crate::runtime::iso_from_ms(at),
            "ttlSeconds": ttl_seconds as u64,
        }))
    };
}

fn claude_apply_latest_model(index: &mut ClaudeTranscriptIndex, entry: &Value) {
    if entry.get("isSidechain") == Some(&Value::Bool(true))
        || entry.get("isApiErrorMessage") == Some(&Value::Bool(true))
    {
        return;
    }
    let Some(model) = entry
        .get("message")
        .and_then(|message| message.get("model"))
        .and_then(Value::as_str)
    else {
        return;
    };
    if !model.trim().is_empty() && model != "<synthetic>" {
        index.latest_model = Some(Value::String(model.to_string()));
    }
}

fn claude_apply_reasoning_effort(index: &mut ClaudeTranscriptIndex, entry: &Value) {
    if entry.get("isSidechain") == Some(&Value::Bool(true))
        || entry.get("isApiErrorMessage") == Some(&Value::Bool(true))
    {
        return;
    }
    let per_turn = entry.get("perTurnEffort");
    let per_turn_configured = per_turn.is_some_and(|value| !value.is_null());
    let has_configuration = entry
        .as_object()
        .is_some_and(|object| object.contains_key("effort"))
        || per_turn_configured;
    let stop_reason = entry
        .get("message")
        .and_then(|message| message.get("stop_reason"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !has_configuration && stop_reason.is_empty() {
        return;
    }
    let selected = if per_turn_configured {
        per_turn
    } else {
        entry.get("effort")
    };
    index.reasoning_effort = Some(claude_normalize_reasoning_effort(selected));
}

fn claude_apply_latest_model_and_effort_from_parts(
    index: &mut ClaudeTranscriptIndex,
    prefix: Option<&Value>,
    metadata: Option<&Value>,
    response_model: Option<String>,
) {
    let mut merged = Map::new();
    if let Some(object) = prefix.and_then(Value::as_object) {
        for (key, value) in object {
            merged.insert(key.clone(), value.clone());
        }
    }
    if let Some(object) = metadata.and_then(Value::as_object) {
        for (key, value) in object {
            merged.insert(key.clone(), value.clone());
        }
    }
    let mut model_message = Map::new();
    if let Some(model) = response_model {
        model_message.insert(String::from("model"), Value::String(model));
    }
    let mut model_entry = merged.clone();
    model_entry.insert(String::from("message"), Value::Object(model_message));
    claude_apply_latest_model(index, &Value::Object(model_entry));
    claude_apply_reasoning_effort(index, &Value::Object(merged));
}

fn claude_is_user_prompt(value: &Value) -> bool {
    if value.get("isMeta") == Some(&Value::Bool(true))
        || value.get("isCompactSummary") == Some(&Value::Bool(true))
    {
        return false;
    }
    let Some(content) = value
        .get("message")
        .and_then(|message| message.get("content"))
    else {
        return false;
    };
    if let Some(text) = content.as_str() {
        return !text.trim().is_empty();
    }
    let Some(blocks) = content.as_array() else {
        return false;
    };
    let mut asked = false;
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("tool_result") => return false,
            Some("text") | Some("image") => asked = true,
            _ => {}
        }
    }
    asked
}

fn apply_claude_metadata_line(index: &mut ClaudeTranscriptIndex, line: &[u8]) {
    if line.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(line);
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    claude_apply_prompt_cache_entry(&mut index.prompt_cache_state, &value);
    match value.get("type").and_then(Value::as_str) {
        Some("custom-title") => {
            let title = clean_catalog_title(value.get("customTitle"));
            if !title.is_empty() {
                index.custom_title = title;
            }
        }
        Some("ai-title") => {
            let title = clean_catalog_title(value.get("aiTitle"));
            if !title.is_empty() {
                index.ai_title = title;
            }
        }
        _ => {}
    }
    if value.get("type").and_then(Value::as_str) == Some("assistant") {
        claude_apply_latest_model(index, &value);
        claude_apply_reasoning_effort(index, &value);
        if let Some(reason) = value
            .get("message")
            .and_then(|message| message.get("stop_reason"))
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
        {
            index.stop_reason = reason.to_string();
            index.user_since_stop = false;
        }
        if let Some(usage) = value
            .get("message")
            .and_then(|message| message.get("usage"))
        {
            let model = value
                .get("message")
                .and_then(|message| message.get("model"))
                .and_then(Value::as_str)
                .unwrap_or("");
            claude_apply_context_usage(index, model, usage);
        }
    } else if value.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
        || value.get("isCompactSummary") == Some(&Value::Bool(true))
    {
        claude_clear_context_usage(index);
    } else if claude_is_user_prompt(&value) {
        index.user_since_stop = true;
        if value.get("isSidechain") != Some(&Value::Bool(true)) {
            index.reasoning_effort = Some(Value::Null);
        }
    }
}

fn keep_claude_long_line_tail(index: &mut ClaudeTranscriptIndex, remainder: &[u8]) {
    if remainder.is_empty() {
        return;
    }
    let mut combined = std::mem::take(&mut index.long_line_tail);
    combined.extend_from_slice(remainder);
    index.long_line_tail = if combined.len() > CLAUDE_LONG_LINE_TAIL_BYTES {
        combined[combined.len() - CLAUDE_LONG_LINE_TAIL_BYTES..].to_vec()
    } else {
        combined
    };
}

fn claude_json_key_positions(bytes: &[u8], keys: &[&str]) -> Vec<usize> {
    let mut out = Vec::new();
    for key in keys {
        let mut from = 0;
        while let Some((position, _)) = json_key_value_start(bytes, key, from) {
            out.push(position);
            from = position + 1;
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn claude_assistant_metadata_from_tail(tail: &[u8]) -> Option<Value> {
    for position in claude_json_key_positions(tail, &["model", "stop_reason", "usage"]) {
        let suffix = String::from_utf8_lossy(&tail[position..]);
        let candidate = format!("{{\"message\":{{{suffix}");
        if let Ok(value) = serde_json::from_str::<Value>(&candidate) {
            return Some(value);
        }
    }
    for position in claude_json_key_positions(
        tail,
        &[
            "effort",
            "perTurnEffort",
            "isSidechain",
            "isApiErrorMessage",
            "uuid",
            "timestamp",
            "sessionId",
        ],
    ) {
        let suffix = String::from_utf8_lossy(&tail[position..]);
        let candidate = format!("{{{suffix}");
        if let Ok(value) = serde_json::from_str::<Value>(&candidate) {
            return Some(value);
        }
    }
    None
}

fn claude_trim_trailing_comma(text: &str) -> &str {
    let trimmed = text.trim_end();
    trimmed.strip_suffix(',').unwrap_or(trimmed)
}

fn claude_root_prefix_metadata(head: &[u8]) -> Option<Value> {
    let message_at = head
        .windows(b"\"message\"".len())
        .position(|window| window == b"\"message\"")?;
    let prefix_text = String::from_utf8_lossy(&head[..message_at]);
    let prefix = claude_trim_trailing_comma(&prefix_text);
    serde_json::from_str::<Value>(&format!("{prefix}}}")).ok()
}

fn claude_response_model(head: &[u8], tail: &[u8], metadata: Option<&Value>) -> Option<String> {
    if let Some(model) = metadata
        .and_then(|value| value.get("message"))
        .and_then(|message| message.get("model"))
        .and_then(Value::as_str)
    {
        return Some(model.to_string());
    }
    let content_at = head
        .windows(b"\"content\"".len())
        .position(|window| window == b"\"content\"");
    if let Some(content_at) = content_at {
        let prefix_text = String::from_utf8_lossy(&head[..content_at]);
        let prefix = claude_trim_trailing_comma(&prefix_text);
        if let Ok(value) = serde_json::from_str::<Value>(&format!("{prefix}}}}}"))
            && let Some(model) = value
                .get("message")
                .and_then(|message| message.get("model"))
                .and_then(Value::as_str)
        {
            return Some(model.to_string());
        }
    }
    let usage_at = tail
        .windows(b"\"usage\"".len())
        .rposition(|window| window == b"\"usage\"");
    let content_at = content_at.map(|position| position as isize).unwrap_or(-1);
    let head_model_at = head
        .windows(b"\"model\"".len())
        .position(|window| window == b"\"model\"")
        .map(|position| position as isize)
        .unwrap_or(-1);
    if head_model_at >= 0
        && (content_at < 0 || head_model_at < content_at)
        && let Some(model) = json_string_values(&head[head_model_at as usize..], "model").first()
    {
        return Some(String::from_utf8_lossy(model).into_owned());
    }
    usage_at.and_then(|usage_at| {
        json_string_values(&tail[..usage_at], "model")
            .last()
            .map(|model| String::from_utf8_lossy(model).into_owned())
    })
}

fn claude_closed_usage_object(text: &[u8]) -> Option<&[u8]> {
    let mut from = 0;
    let mut start = None;
    while let Some((key_start, value_start)) = json_key_value_start(text, "usage", from) {
        if text.get(value_start) == Some(&b'{') {
            start = Some(value_start);
            break;
        }
        from = key_start + 1;
    }
    let start = start?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for position in start..text.len() {
        let byte = text[position];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&text[start..=position]);
                }
            }
            _ => {}
        }
    }
    None
}

fn claude_context_usage_from_fragments(head: &[u8], tail: &[u8]) -> Option<(String, Value)> {
    let usage_at = tail
        .windows(b"\"usage\"".len())
        .rposition(|window| window == b"\"usage\"")?;
    let usage_text = &tail[usage_at..];
    let closed = claude_closed_usage_object(usage_text)?;
    let usage = serde_json::from_str::<Value>(&String::from_utf8_lossy(closed)).ok()?;
    let content_at = head
        .windows(b"\"content\"".len())
        .position(|window| window == b"\"content\"")
        .map(|position| position as isize)
        .unwrap_or(-1);
    let head_model_at = head
        .windows(b"\"model\"".len())
        .position(|window| window == b"\"model\"")
        .map(|position| position as isize)
        .unwrap_or(-1);
    let model = if head_model_at >= 0 && (content_at < 0 || head_model_at < content_at) {
        json_string_values(&head[head_model_at as usize..], "model")
            .first()
            .map(|value| String::from_utf8_lossy(value).into_owned())
    } else {
        json_string_values(&tail[..usage_at], "model")
            .last()
            .map(|value| String::from_utf8_lossy(value).into_owned())
    }
    .unwrap_or_default();
    Some((model, usage))
}

fn claude_fragment_flags(head: &[u8], tail: &[u8], key: &str) -> bool {
    let mut flags = Vec::with_capacity(head.len() + tail.len() + 1);
    flags.extend_from_slice(head);
    flags.push(b'\n');
    flags.extend_from_slice(tail);
    json_key_has_true(&flags, key)
}

fn claude_first_fragment_string(head: &[u8], tail: &[u8], key: &str) -> Option<String> {
    if let Some(value) = json_string_values(tail, key).first() {
        return Some(String::from_utf8_lossy(value).into_owned());
    }
    json_string_values(head, key)
        .first()
        .map(|value| String::from_utf8_lossy(value).into_owned())
}

fn apply_claude_long_line_fragments(index: &mut ClaudeTranscriptIndex, line_terminated: bool) {
    let head = std::mem::take(&mut index.long_line_head);
    let tail = std::mem::take(&mut index.long_line_tail);
    match claude_oversized_record_kind(&head, &tail) {
        "assistant" => {
            let metadata = if line_terminated {
                claude_assistant_metadata_from_tail(&tail)
            } else {
                None
            };
            if line_terminated {
                let prefix = claude_root_prefix_metadata(&head);
                let response_model = claude_response_model(&head, &tail, metadata.as_ref());
                claude_apply_latest_model_and_effort_from_parts(
                    index,
                    prefix.as_ref(),
                    metadata.as_ref(),
                    response_model,
                );
            }
            if let Some((model, usage)) = claude_context_usage_from_fragments(&head, &tail) {
                claude_apply_context_usage(index, &model, &usage);
                let timestamp = claude_first_fragment_string(&head, &tail, "timestamp")
                    .map(Value::String)
                    .unwrap_or(Value::Null);
                let id = json_string_values(&head, "id")
                    .first()
                    .map(|value| String::from_utf8_lossy(value).into_owned())
                    .map(Value::String)
                    .unwrap_or(Value::Null);
                let entry = serde_json::json!({
                    "timestamp": timestamp,
                    "type": "assistant",
                    "isSidechain": claude_fragment_flags(&head, &tail, "isSidechain"),
                    "isApiErrorMessage": claude_fragment_flags(&head, &tail, "isApiErrorMessage"),
                    "message": { "id": id, "usage": usage },
                });
                claude_apply_prompt_cache_entry(&mut index.prompt_cache_state, &entry);
            }
            if let Some(reason) = json_string_values(&tail, "stop_reason").last()
                && !reason.is_empty()
            {
                index.stop_reason = String::from_utf8_lossy(reason).into_owned();
                index.user_since_stop = false;
            }
        }
        "user" => {
            let flags_meta = claude_fragment_flags(&head, &tail, "isMeta");
            let flags_compact = claude_fragment_flags(&head, &tail, "isCompactSummary");
            if !flags_meta {
                if flags_compact {
                    claude_clear_context_usage(index);
                    index.prompt_cache_state.observation = Some(Value::Null);
                    index.prompt_cache_state.previous_message = None;
                } else {
                    let needle = b"\"content\"";
                    if let Some(content_at) = head
                        .windows(needle.len())
                        .position(|window| window == needle)
                    {
                        let after = &head[content_at..];
                        let prompted = if let Some(value_start) =
                            json_key_value_at_start(after, "content")
                            && let Some(value) = json_string_prefix_at(after, value_start)
                        {
                            !String::from_utf8_lossy(value).trim().is_empty()
                        } else {
                            let window = &after[..after.len().min(400)];
                            !json_key_has_string(window, "type", "tool_result")
                                && (json_key_has_string(window, "type", "text")
                                    || json_key_has_string(window, "type", "image"))
                        };
                        if prompted {
                            index.user_since_stop = true;
                            if line_terminated
                                && !claude_fragment_flags(&head, &tail, "isSidechain")
                            {
                                index.reasoning_effort = Some(Value::Null);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    index.long_line_head = head;
    index.long_line_tail = tail;
}

fn consume_claude_metadata_bytes(index: &mut ClaudeTranscriptIndex, chunk: &[u8]) {
    let bytes = if index.trailing.is_empty() {
        chunk.to_vec()
    } else {
        let mut combined = std::mem::take(&mut index.trailing);
        combined.extend_from_slice(chunk);
        combined
    };
    let mut line_start = 0;
    for position in 0..bytes.len() {
        if bytes[position] != b'\n' {
            continue;
        }
        if index.dropping_long_line {
            keep_claude_long_line_tail(index, &bytes[line_start..position]);
            apply_claude_long_line_fragments(index, true);
            index.dropping_long_line = false;
        } else {
            let mut line_end = position;
            if line_end > line_start && bytes[line_end - 1] == b'\r' {
                line_end -= 1;
            }
            apply_claude_metadata_line(index, &bytes[line_start..line_end]);
        }
        line_start = position + 1;
    }

    let remainder = &bytes[line_start..];
    if index.dropping_long_line {
        keep_claude_long_line_tail(index, remainder);
    } else if remainder.len() > CLAUDE_MAX_METADATA_LINE_BYTES {
        index.long_line_head = remainder[..CLAUDE_LONG_LINE_HEAD_BYTES].to_vec();
        index.long_line_tail = remainder[remainder.len() - CLAUDE_LONG_LINE_TAIL_BYTES..].to_vec();
        index.trailing.clear();
        index.dropping_long_line = true;
    } else {
        index.trailing = remainder.to_vec();
    }
}

fn scan_claude_range(
    file: &mut std::fs::File,
    start: u64,
    length: u64,
    index: &mut ClaudeTranscriptIndex,
) -> Result<(), std::io::Error> {
    use std::io::{Read, Seek, SeekFrom};

    file.seek(SeekFrom::Start(start))?;
    let mut remaining = length;
    let mut buffer = vec![0u8; CLAUDE_TITLE_READ_CHUNK_BYTES];
    while remaining > 0 {
        let wanted = remaining.min(CLAUDE_TITLE_READ_CHUNK_BYTES as u64) as usize;
        let read = file.read(&mut buffer[..wanted])?;
        if read == 0 {
            break;
        }
        consume_claude_metadata_bytes(index, &buffer[..read]);
        remaining -= read as u64;
    }
    if index.dropping_long_line {
        let head = index.long_line_head.clone();
        let tail = index.long_line_tail.clone();
        apply_claude_long_line_fragments(index, false);
        index.long_line_head = head;
        index.long_line_tail = tail;
    } else if !index.trailing.is_empty() {
        let trailing = index.trailing.clone();
        apply_claude_metadata_line(index, &trailing);
    }
    Ok(())
}

#[cfg(unix)]
fn claude_stat_identity(metadata: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("{}:{}", metadata.dev(), metadata.ino())
}

#[cfg(not(unix))]
fn claude_stat_identity(_metadata: &std::fs::Metadata) -> String {
    String::new()
}

fn claude_evidence(index: &ClaudeTranscriptIndex) -> ClaudeTranscriptEvidence {
    let title = if index.custom_title.is_empty() {
        index.ai_title.clone()
    } else {
        index.custom_title.clone()
    };
    let turn_ended = if index.stop_reason.is_empty() {
        None
    } else {
        Some(index.stop_reason != "tool_use" && !index.user_since_stop)
    };
    ClaudeTranscriptEvidence {
        // Filled by the caller from the file tail scan: the evidence index
        // itself is line-content state, while the activity timestamp is a
        // property of the file as a whole.
        last_used_at: String::new(),
        title,
        project: None,
        turn_ended,
        latest_model: index.latest_model.clone(),
        reasoning_effort: index.reasoning_effort.clone(),
        prompt_cache: index.prompt_cache_state.observation.clone(),
        context_observed: index.context_observed,
        context_tokens: index.context_tokens,
        context_window: index.context_window,
    }
}

pub(crate) fn scan_claude_transcript_evidence(
    path: &Path,
    cache: &mut ClaudeTitleCache,
) -> ClaudeTranscriptEvidence {
    let cached_evidence = || {
        cache
            .transcripts
            .get(path)
            .map(|cached| claude_evidence(&cached.index))
    };
    let Ok(stat) = std::fs::metadata(path) else {
        return cached_evidence().unwrap_or_default();
    };
    let identity = claude_stat_identity(&stat);
    let modified = stat.modified().ok();
    if let Some(cached) = cache.transcripts.get(path)
        && cached.identity == identity
        && cached.size == stat.len()
        && cached.modified == modified
    {
        return claude_evidence(&cached.index);
    }

    let append_only = cache
        .transcripts
        .get(path)
        .is_some_and(|cached| cached.identity == identity && stat.len() > cached.size);
    let mut index = if append_only {
        cache
            .transcripts
            .get(path)
            .map(|cached| cached.index.clone())
            .unwrap_or_default()
    } else {
        ClaudeTranscriptIndex::default()
    };
    let start = if append_only {
        cache
            .transcripts
            .get(path)
            .map(|cached| cached.size)
            .unwrap_or(0)
    } else {
        0
    };
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return cached_evidence().unwrap_or_default(),
    };
    #[cfg(test)]
    crate::testprobe::record("claude-transcript-opened");
    if scan_claude_range(
        &mut file,
        start,
        stat.len().saturating_sub(start),
        &mut index,
    )
    .is_err()
    {
        return cached_evidence().unwrap_or_default();
    }
    let evidence = claude_evidence(&index);
    cache.transcripts.insert(
        path.to_path_buf(),
        ClaudeTranscriptCacheEntry {
            identity,
            size: stat.len(),
            modified,
            index,
        },
    );
    evidence
}

#[cfg(test)]
fn scan_claude_transcript_title(path: &Path) -> String {
    scan_claude_transcript_evidence(path, &mut ClaudeTitleCache::default()).title
}

/// JS `lastJsonlTimestamp` (sessionMetadata.js): the last 64 KiB of the
/// transcript are scanned backwards line by line; the first line parsing as
/// JSON with a valid timestamp/updatedAt/updated_at/createdAt/created_at
/// field wins, and a file with no parseable timestamp falls back to its mtime.
fn claude_last_jsonl_timestamp(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(stat) = std::fs::metadata(path) else {
        return String::new();
    };
    let mut value = String::new();
    if let Ok(mut file) = std::fs::File::open(path) {
        let start = stat.len().saturating_sub(64 * 1024);
        if file.seek(SeekFrom::Start(start)).is_ok() {
            let mut bytes = Vec::new();
            if file.read_to_end(&mut bytes).is_ok() {
                let text = String::from_utf8_lossy(&bytes);
                for line in text.split('\n').rev() {
                    value = jsonl_activity_timestamp_from_json_line(line);
                    if !value.is_empty() {
                        break;
                    }
                }
            }
        }
    }
    if value.is_empty() {
        value = stat.modified().map(system_time_iso).unwrap_or_default();
    }
    value
}

/// JS `projectPathFromJsonl` (sessionMetadata.js): the first 256 KiB of the
/// transcript name the working directory, cached by size and mtime. This is
/// what attributes a session whose workspace tokscale could not decode, e.g.
/// because the directory no longer exists.
fn claude_project_path_from_jsonl(path: &Path, cache: &mut ClaudeTitleCache) -> String {
    let Ok(stat) = std::fs::metadata(path) else {
        return String::new();
    };
    let fingerprint = codex_file_fingerprint(&stat);
    if let Some(cached) = cache.project_paths.get(path)
        && cached.fingerprint == fingerprint
    {
        return cached.value.clone();
    }
    let head = read_codex_metadata_range(
        path,
        CODEX_FILE_PROJECT_HEAD_BYTES,
        false,
        "claude-project-head-bytes",
    );
    let value = jsonl_project_path_from_head(&head);
    cache.project_paths.insert(
        path.to_path_buf(),
        CodexFileMetadataCacheEntry {
            fingerprint,
            value: value.clone(),
        },
    );
    value
}

fn claude_transcript_evidence_by_session(
    home: &Path,
    env: &HashMap<String, String>,
    session_ids: &[String],
    cache: &mut ClaudeTitleCache,
    project_context: CatalogProjectContext<'_>,
    attributed: &HashSet<String>,
) -> HashMap<String, ClaudeTranscriptEvidence> {
    let wanted = session_ids
        .iter()
        .filter(|id| safe_session_id(id))
        .cloned()
        .collect::<HashSet<_>>();
    let mut files = HashMap::new();
    let config = claude_config_dir(home, env);
    find_session_files(&config.join("projects"), &wanted, &mut files);
    let missing = wanted
        .iter()
        .filter(|id| !files.contains_key(*id))
        .cloned()
        .collect::<HashSet<_>>();
    if !missing.is_empty() {
        find_session_files(&config.join("transcripts"), &missing, &mut files);
    }
    let mut out = HashMap::new();
    for (id, path) in files {
        let mut evidence = scan_claude_transcript_evidence(&path, cache);
        evidence.last_used_at = claude_last_jsonl_timestamp(&path);
        evidence.project = if project_context.resolve_projects && !attributed.contains(&id) {
            path_project_identity(
                &claude_project_path_from_jsonl(&path, cache),
                project_context.data_dir,
            )
        } else {
            None
        };
        cache
            .evidence_by_session
            .insert(id.clone(), evidence.clone());
        out.insert(id, evidence);
    }
    out
}

const CODEX_APPEND_READ_CHUNK_BYTES: usize = 256 * 1024;
const CODEX_CONTEXT_READ_BYTES: u64 = 1024 * 1024;
const CODEX_TURN_READ_MAX_BYTES: u64 = 8 * 1024 * 1024;
const CODEX_MAX_METADATA_LINE_BYTES: usize = 64 * 1024;
const CODEX_MAX_PENDING_INPUT_CALLS: usize = 32;

fn json_type_value_is(text: &[u8], expected: &str) -> bool {
    let mut from = 0;
    while let Some((_, value_start)) = json_key_value_start(text, "type", from) {
        if json_string_value_at(text, value_start) == Some(expected.as_bytes()) {
            return true;
        }
        from = value_start.max(1);
    }
    false
}

fn codex_ascii_ws(bytes: &[u8], mut position: usize) -> usize {
    while position < bytes.len() && bytes[position].is_ascii_whitespace() {
        position += 1;
    }
    position
}

fn codex_key_at(bytes: &[u8], mut position: usize, key: &str) -> Option<usize> {
    position = codex_ascii_ws(bytes, position);
    let needle = format!("\"{key}\"").into_bytes();
    if bytes.get(position..position + needle.len()) != Some(needle.as_slice()) {
        return None;
    }
    position = codex_ascii_ws(bytes, position + needle.len());
    if bytes.get(position) != Some(&b':') {
        return None;
    }
    Some(codex_ascii_ws(bytes, position + 1))
}

fn codex_json_string_end(bytes: &[u8], mut position: usize) -> Option<usize> {
    if bytes.get(position) != Some(&b'"') {
        return None;
    }
    position += 1;
    while position < bytes.len() {
        match bytes[position] {
            b'\\' => {
                position += 1;
                if position >= bytes.len() {
                    return None;
                }
            }
            b'"' => return Some(position + 1),
            _ => {}
        }
        position += 1;
    }
    None
}

fn codex_json_number_end(bytes: &[u8], mut position: usize) -> Option<usize> {
    if bytes.get(position) == Some(&b'0') {
        return Some(position + 1);
    }
    if !bytes
        .get(position)
        .is_some_and(|byte| (b'1'..=b'9').contains(byte))
    {
        return None;
    }
    position += 1;
    while position < bytes.len() && bytes[position].is_ascii_digit() {
        position += 1;
    }
    Some(position)
}

// The invalidation test deliberately recognizes only the envelope shapes Codex
// writes at the root: type-first, timestamp-first, or an ordinal page. Nested
// tool/function-call objects with the same keys do not match.
fn codex_root_turn_context_prefix(bytes: &[u8]) -> bool {
    let mut position = codex_ascii_ws(bytes, 0);
    if bytes.get(position) != Some(&b'{') {
        return false;
    }
    position += 1;
    if let Some(value_at) = codex_key_at(bytes, position, "timestamp")
        && let Some(end) = codex_json_string_end(bytes, value_at)
    {
        position = codex_ascii_ws(bytes, end);
        if bytes.get(position) != Some(&b',') {
            return false;
        }
        position += 1;
    }
    if let Some(value_at) = codex_key_at(bytes, position, "ordinal")
        && let Some(end) = codex_json_number_end(bytes, value_at)
    {
        position = codex_ascii_ws(bytes, end);
        if bytes.get(position) != Some(&b',') {
            return false;
        }
        position += 1;
    }
    let Some(value_at) = codex_key_at(bytes, position, "type") else {
        return false;
    };
    if bytes.get(value_at..value_at + b"\"turn_context\"".len())
        != Some(b"\"turn_context\"".as_slice())
    {
        return false;
    }
    position = codex_ascii_ws(bytes, value_at + b"\"turn_context\"".len());
    matches!(bytes.get(position), Some(b',') | Some(b'}'))
}

fn codex_positive_integer(value: Option<&Value>) -> Option<f64> {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64()?,
        Some(Value::String(text)) if !text.trim().is_empty() => jssemantics::string_to_number(text),
        _ => return None,
    };
    (number.is_finite() && number > 0.0).then_some((number + 0.5).floor())
}

fn codex_nullish(value: Option<&Value>) -> bool {
    value.is_none_or(Value::is_null)
}

fn codex_context_from_info(info: &Value) -> Option<(f64, f64)> {
    let last_snake = info.get("last_token_usage");
    let usage = if jssemantics::truthy(last_snake.unwrap_or(&Value::Null)) {
        last_snake
    } else {
        info.get("lastTokenUsage")
    };
    let context_tokens = if usage.is_some_and(Value::is_object) {
        let snake = usage.and_then(|usage| usage.get("total_tokens"));
        let camel = usage.and_then(|usage| usage.get("totalTokens"));
        codex_positive_integer(if codex_nullish(snake) { camel } else { snake })
    } else {
        None
    };
    let window = [
        info.get("model_context_window"),
        info.get("modelContextWindow"),
        info.get("context_window"),
        info.get("contextWindow"),
    ]
    .into_iter()
    .find(|value| !codex_nullish(*value))
    .flatten();
    let context_window = codex_positive_integer(window);
    Some((context_tokens?, context_window?))
}

fn codex_normalize_reasoning_effort(value: Option<&Value>) -> Value {
    usage_rs::sessionlive_port::normalize_reasoning_effort(value.cloned().unwrap_or(Value::Null))
        .expect("reasoning effort normalization is total")
}

fn codex_payload(entry: &Value) -> &Value {
    match entry.get("payload") {
        Some(value) if value.is_object() || value.is_array() => value,
        _ => entry,
    }
}

fn apply_codex_metadata_line(
    index: &mut CodexTranscriptIndex,
    line: &[u8],
    position: u64,
    context_start: u64,
) {
    let prefix = &line[..line.len().min(512)];
    if json_type_value_is(prefix, "turn_context") && position >= context_start {
        index.reasoning_effort = Some(Value::Null);
    }
    if position >= context_start && codex_root_turn_context_prefix(prefix) {
        index.latest_model = Some(Value::Null);
    }
    if line.is_empty() || line.len() > CODEX_MAX_METADATA_LINE_BYTES {
        return;
    }
    let text = String::from_utf8_lossy(line);
    let Ok(entry) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    if !entry.is_object() {
        return;
    }
    let payload = codex_payload(&entry);
    if entry.get("type").and_then(Value::as_str) == Some("turn_context")
        && position >= context_start
    {
        index.latest_model = Some(
            payload
                .get("model")
                .and_then(Value::as_str)
                .map(|model| Value::String(model.to_string()))
                .unwrap_or(Value::Null),
        );
        let configured = if payload
            .as_object()
            .is_some_and(|object| object.contains_key("effort"))
        {
            payload.get("effort")
        } else {
            payload.get("reasoning_effort")
        };
        index.reasoning_effort = Some(codex_normalize_reasoning_effort(configured));
    }
    if payload.get("type").and_then(Value::as_str) == Some("token_count")
        && payload.get("info").is_some_and(jssemantics::truthy)
        && position >= context_start
        && let Some((tokens, window)) =
            codex_context_from_info(payload.get("info").unwrap_or(&Value::Null))
    {
        index.context_observed = true;
        index.context_tokens = tokens;
        index.context_window = window;
    }
    let payload_type = payload.get("type").and_then(Value::as_str);
    match payload_type {
        Some("task_complete") | Some("turn_aborted") => {
            index.turn_ended = Some(true);
            index.pending_input_calls.clear();
        }
        Some("task_started") => {
            index.reasoning_effort = Some(Value::Null);
            index.turn_ended = Some(false);
            index.pending_input_calls.clear();
        }
        _ => {}
    }
    let call_id = payload
        .get("call_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && jssemantics::utf16_len(id) <= 256)
        .unwrap_or("");
    if !call_id.is_empty()
        && payload_type == Some("function_call")
        && payload.get("name").and_then(Value::as_str) == Some("request_user_input")
    {
        if index.pending_input_calls.len() < CODEX_MAX_PENDING_INPUT_CALLS {
            index.pending_input_calls.insert(call_id.to_string());
        }
    } else if !call_id.is_empty() && payload_type == Some("function_call_output") {
        index.pending_input_calls.remove(call_id);
    }
}

fn consume_codex_metadata_bytes(
    index: &mut CodexTranscriptIndex,
    chunk: &[u8],
    start: u64,
    context_start: u64,
) {
    let prefix_len = index.trailing.len() as u64;
    let bytes = if index.trailing.is_empty() {
        chunk.to_vec()
    } else {
        let mut combined = std::mem::take(&mut index.trailing);
        combined.extend_from_slice(chunk);
        combined
    };
    let base = start.saturating_sub(prefix_len);
    let mut line_start = 0usize;
    for position in 0..bytes.len() {
        if bytes[position] != b'\n' {
            continue;
        }
        if !index.dropping_line {
            apply_codex_metadata_line(
                index,
                &bytes[line_start..position],
                base + line_start as u64,
                context_start,
            );
        }
        index.dropping_line = false;
        line_start = position + 1;
    }
    let remainder = &bytes[line_start..];
    if index.dropping_line || remainder.len() > CODEX_MAX_METADATA_LINE_BYTES {
        if !index.dropping_line {
            apply_codex_metadata_line(index, remainder, base + line_start as u64, context_start);
        }
        index.trailing.clear();
        index.dropping_line = true;
    } else {
        index.trailing = remainder.to_vec();
    }
}

fn read_exact_at(
    file: &mut std::fs::File,
    start: u64,
    length: usize,
) -> Result<Vec<u8>, std::io::Error> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0u8; length];
    file.read_exact(&mut bytes)?;
    #[cfg(test)]
    crate::testprobe::record_bytes("codex-transcript-bytes", length as u64);
    Ok(bytes)
}

fn codex_boundary_type_in_text(bytes: &[u8]) -> bool {
    json_type_value_is(bytes, "task_complete")
        || json_type_value_is(bytes, "task_started")
        || json_type_value_is(bytes, "turn_aborted")
}

fn scan_codex_plain_transcript(
    file: &mut std::fs::File,
    stat_len: u64,
    cached: Option<&CodexTranscriptCacheEntry>,
    index: &mut CodexTranscriptIndex,
) -> Result<(), std::io::Error> {
    let append_only = cached.is_some_and(|cached| stat_len > cached.size);
    if append_only {
        let mut position = cached.map(|cached| cached.size).unwrap_or(0);
        while position < stat_len {
            let length = ((stat_len - position).min(CODEX_APPEND_READ_CHUNK_BYTES as u64)) as usize;
            let bytes = read_exact_at(file, position, length)?;
            consume_codex_metadata_bytes(index, &bytes, position, 0);
            position += length as u64;
        }
    } else {
        let mut start = stat_len;
        let mut chunks: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut boundary_found = false;
        while start > 0 && stat_len - start < CODEX_TURN_READ_MAX_BYTES {
            let width = if chunks.is_empty() {
                CODEX_CONTEXT_READ_BYTES
            } else {
                CODEX_APPEND_READ_CHUNK_BYTES as u64
            };
            let length = width.min(start) as usize;
            start -= length as u64;
            let bytes = read_exact_at(file, start, length)?;
            chunks.insert(0, (start, bytes));
            let mut boundary_text = chunks[0].1.clone();
            if let Some((_, next)) = chunks.get(1) {
                boundary_text.extend_from_slice(&next[..next.len().min(128)]);
            }
            boundary_found = codex_boundary_type_in_text(&boundary_text) || boundary_found;
            if stat_len - start >= CODEX_CONTEXT_READ_BYTES && boundary_found {
                break;
            }
        }
        index.dropping_line = start > 0;
        let context_start = stat_len.saturating_sub(CODEX_CONTEXT_READ_BYTES);
        for (position, bytes) in chunks {
            consume_codex_metadata_bytes(index, &bytes, position, context_start);
        }
    }
    if !index.dropping_line && !index.trailing.is_empty() {
        let trailing = index.trailing.clone();
        let position = stat_len.saturating_sub(trailing.len() as u64);
        let context_start = if append_only {
            0
        } else {
            stat_len.saturating_sub(CODEX_CONTEXT_READ_BYTES)
        };
        apply_codex_metadata_line(index, &trailing, position, context_start);
    }
    Ok(())
}

fn scan_codex_compressed_transcript(bytes: &[u8], index: &mut CodexTranscriptIndex) {
    let length = bytes.len() as u64;
    let start = length.saturating_sub(CODEX_TURN_READ_MAX_BYTES);
    let context_start = length.saturating_sub(CODEX_CONTEXT_READ_BYTES);
    index.dropping_line = start > 0;
    let mut position = start;
    while position < length {
        let end = (position + CODEX_APPEND_READ_CHUNK_BYTES as u64).min(length);
        consume_codex_metadata_bytes(
            index,
            &bytes[position as usize..end as usize],
            position,
            context_start,
        );
        position = end;
    }
    if !index.dropping_line && !index.trailing.is_empty() {
        let trailing = index.trailing.clone();
        let trailing_position = length.saturating_sub(trailing.len() as u64);
        apply_codex_metadata_line(index, &trailing, trailing_position, context_start);
    }
}

const CODEX_FILE_TIMESTAMP_TAIL_BYTES: usize = 64 * 1024;
const CODEX_FILE_PROJECT_HEAD_BYTES: usize = 256 * 1024;

fn codex_system_time_ms(time: std::time::SystemTime) -> f64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6
        }
        Err(error) => {
            let duration = error.duration();
            -(duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6)
        }
    }
}

fn codex_file_fingerprint(metadata: &std::fs::Metadata) -> String {
    let mtime_ms = metadata.modified().map(codex_system_time_ms).unwrap_or(0.0);
    format!(
        "{}:{}",
        metadata.len(),
        jssemantics::number_to_string(mtime_ms)
    )
}

fn read_codex_metadata_range(path: &Path, cap: usize, tail: bool, probe: &'static str) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return Vec::new(),
    };
    let Ok(size) = file.metadata().map(|metadata| metadata.len()) else {
        return Vec::new();
    };
    let length = size.min(cap as u64);
    let start = if tail { size - length } else { 0 };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = vec![0u8; length as usize];
    let read = match file.read(&mut bytes) {
        Ok(read) => read,
        Err(_) => return Vec::new(),
    };
    bytes.truncate(read);
    #[cfg(not(test))]
    let _ = probe;
    #[cfg(test)]
    crate::testprobe::record_bytes(probe, read as u64);
    bytes
}

fn codex_file_tail_bytes(path: &Path) -> Vec<u8> {
    if crate::codextranscript::is_compressed_codex_transcript(path) {
        let Ok(decoded) = crate::codextranscript::read_compressed_codex_transcript(path) else {
            return Vec::new();
        };
        let start = decoded
            .len()
            .saturating_sub(CODEX_FILE_TIMESTAMP_TAIL_BYTES);
        let bytes = decoded[start..].to_vec();
        #[cfg(test)]
        crate::testprobe::record_bytes("codex-file-tail-bytes", bytes.len() as u64);
        return bytes;
    }
    read_codex_metadata_range(
        path,
        CODEX_FILE_TIMESTAMP_TAIL_BYTES,
        true,
        "codex-file-tail-bytes",
    )
}

fn codex_file_head_bytes(path: &Path) -> Vec<u8> {
    if crate::codextranscript::is_compressed_codex_transcript(path) {
        let Ok(decoded) = crate::codextranscript::read_compressed_codex_transcript(path) else {
            return Vec::new();
        };
        let end = decoded.len().min(CODEX_FILE_PROJECT_HEAD_BYTES);
        let bytes = decoded[..end].to_vec();
        #[cfg(test)]
        crate::testprobe::record_bytes("codex-project-head-bytes", bytes.len() as u64);
        return bytes;
    }
    read_codex_metadata_range(
        path,
        CODEX_FILE_PROJECT_HEAD_BYTES,
        false,
        "codex-project-head-bytes",
    )
}

fn codex_last_jsonl_timestamp(path: &Path, cache: &mut CodexTitleCache) -> String {
    let compressed = crate::codextranscript::is_compressed_codex_transcript(path);
    let Ok(stat) = std::fs::metadata(path) else {
        return String::new();
    };
    let fingerprint = codex_file_fingerprint(&stat);
    if let Some(cached) = cache.timestamps.get(path)
        && cached.fingerprint == fingerprint
    {
        return cached.value.clone();
    }
    let tail = codex_file_tail_bytes(path);
    // The JS compressed branch fail-closes on any empty tail, including a valid
    // frame whose decoded output is empty; this case is retried rather than cached.
    if compressed && tail.is_empty() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&tail);
    let mut value = String::new();
    for line in text.split('\n').rev() {
        value = jsonl_activity_timestamp_from_json_line(line);
        if !value.is_empty() {
            break;
        }
    }
    if value.is_empty() {
        value = stat.modified().map(system_time_iso).unwrap_or_default();
    }
    cache.timestamps.insert(
        path.to_path_buf(),
        CodexFileMetadataCacheEntry {
            fingerprint,
            value: value.clone(),
        },
    );
    value
}

fn codex_project_path_from_jsonl(path: &Path, cache: &mut CodexTitleCache) -> String {
    let Ok(stat) = std::fs::metadata(path) else {
        return String::new();
    };
    let fingerprint = codex_file_fingerprint(&stat);
    if let Some(cached) = cache.project_paths.get(path)
        && cached.fingerprint == fingerprint
    {
        return cached.value.clone();
    }
    let head = codex_file_head_bytes(path);
    let value = jsonl_project_path_from_head(&head);
    cache.project_paths.insert(
        path.to_path_buf(),
        CodexFileMetadataCacheEntry {
            fingerprint,
            value: value.clone(),
        },
    );
    value
}

#[derive(Clone, Debug, Default)]
struct CodexFileMetadata {
    started_at: String,
    last_used_at: String,
    project: Option<(String, String)>,
}

fn codex_file_metadata(
    session_id: &str,
    path: &Path,
    cache: &mut CodexTitleCache,
    resolve_project: bool,
    data_dir: &Path,
) -> CodexFileMetadata {
    let started_at = timestamp_from_session_id(session_id);
    let file_last_used_at = codex_last_jsonl_timestamp(path, cache);
    let last_used_at = if file_last_used_at.is_empty() {
        started_at.clone()
    } else {
        file_last_used_at
    };
    let project = if resolve_project {
        path_project_identity(&codex_project_path_from_jsonl(path, cache), data_dir)
    } else {
        None
    };
    CodexFileMetadata {
        started_at,
        last_used_at,
        project,
    }
}

fn codex_evidence(index: &CodexTranscriptIndex) -> CodexTranscriptEvidence {
    CodexTranscriptEvidence {
        latest_model: index.latest_model.clone(),
        reasoning_effort: index.reasoning_effort.clone(),
        turn_ended: index.turn_ended,
        waiting_for_input: Some(
            index.turn_ended != Some(true) && !index.pending_input_calls.is_empty(),
        ),
        prompt_cache_observed: true,
        context_observed: index.context_observed,
        context_tokens: index.context_tokens,
        context_window: index.context_window,
    }
}

pub(crate) fn scan_codex_transcript_evidence(
    path: &Path,
    cache: &mut CodexTitleCache,
) -> Option<CodexTranscriptEvidence> {
    let compressed = crate::codextranscript::is_compressed_codex_transcript(path);
    let Ok(stat) = std::fs::metadata(path) else {
        return None;
    };
    let identity = claude_stat_identity(&stat);
    let modified = stat.modified().ok();
    if let Some(cached) = cache.transcripts.get(path)
        && cached.identity == identity
        && cached.size == stat.len()
        && cached.modified == modified
    {
        return Some(codex_evidence(&cached.index));
    }
    let append_only = !compressed
        && cache
            .transcripts
            .get(path)
            .is_some_and(|cached| cached.identity == identity && stat.len() > cached.size);
    let cached_index = if append_only {
        cache
            .transcripts
            .get(path)
            .map(|cached| cached.index.clone())
    } else {
        None
    };
    let mut index = cached_index.unwrap_or_default();
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return None,
    };
    #[cfg(test)]
    crate::testprobe::record("codex-transcript-opened");
    if compressed {
        let Ok(bytes) = crate::codextranscript::read_compressed_codex_transcript(path) else {
            return None;
        };
        scan_codex_compressed_transcript(&bytes, &mut index);
    } else {
        let cached_entry = if append_only {
            cache.transcripts.get(path)
        } else {
            None
        };
        if scan_codex_plain_transcript(&mut file, stat.len(), cached_entry, &mut index).is_err() {
            return None;
        }
    }
    let evidence = codex_evidence(&index);
    if cache.transcripts.len() >= 512
        && !cache.transcripts.contains_key(path)
        && let Some(oldest) = cache.transcripts.keys().next().cloned()
    {
        cache.transcripts.remove(&oldest);
    }
    cache.transcripts.insert(
        path.to_path_buf(),
        CodexTranscriptCacheEntry {
            identity,
            size: stat.len(),
            modified,
            index,
        },
    );
    Some(evidence)
}

pub(crate) fn codex_files_for_session_ids(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
) -> HashMap<String, PathBuf> {
    let wanted = session_ids
        .iter()
        .filter(|id| crate::codexidentity::is_safe_session_id(id))
        .cloned()
        .collect::<HashSet<_>>();
    let mut files = HashMap::new();
    let mut missing = wanted;
    for root in codex_homes(home, env) {
        if missing.is_empty() {
            break;
        }
        for id in missing.clone() {
            if let Some(file) = crate::codexidentity::codex_session_file(&root, &id) {
                files.insert(id.clone(), file);
                missing.remove(&id);
            }
        }
        for (id, file) in crate::codexidentity::find_session_files(&root, &missing) {
            files.insert(id.clone(), file);
            missing.remove(&id);
        }
    }
    files
}

fn codex_file_metadata_is_recent(metadata: &CodexFileMetadata, metadata_now_ms: i64) -> bool {
    jssemantics::parse_lenient_date_ms(&metadata.last_used_at)
        .is_some_and(|last| last >= metadata_now_ms - 30 * 60 * 1000)
}

fn claude_config_dir(home: &Path, env: &HashMap<String, String>) -> PathBuf {
    let configured = env
        .get("CLAUDE_CONFIG_DIR")
        .map(|value| value.trim())
        .unwrap_or("");
    if configured.is_empty() {
        home.join(".claude")
    } else {
        PathBuf::from(configured)
    }
}

fn claude_desktop_titles(
    home: &Path,
    env: &HashMap<String, String>,
    session_ids: &[String],
) -> (HashMap<String, String>, bool) {
    let wanted = session_ids.iter().cloned().collect::<HashSet<_>>();
    let mut titles = HashMap::new();
    let mut saw_store = false;
    let mut complete = true;
    let mut roots = Vec::new();
    for relative in [
        "Library/Application Support/Claude",
        "AppData/Roaming/Claude",
        ".config/Claude",
    ] {
        roots.push(home.join(relative).join("claude-code-sessions"));
    }
    let local_app_data = env
        .get("LOCALAPPDATA")
        .or_else(|| env.get("LocalAppData"))
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"));
    let msix_data = local_app_data.join("Claude-Data");
    match std::fs::read_dir(&msix_data) {
        Ok(publishers) => {
            for publisher in publishers.flatten() {
                if publisher
                    .file_name()
                    .to_string_lossy()
                    .starts_with("claude_")
                {
                    roots.push(publisher.path().join("claude-code-sessions"));
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => complete = false,
    }
    for root in roots {
        let Ok(accounts) = std::fs::read_dir(&root) else {
            continue;
        };
        saw_store = true;
        for account in accounts.flatten() {
            let Ok(organizations) = std::fs::read_dir(account.path()) else {
                complete = false;
                continue;
            };
            for organization in organizations.flatten() {
                let Ok(files) = std::fs::read_dir(organization.path()) else {
                    complete = false;
                    continue;
                };
                for file in files.flatten() {
                    let path = file.path();
                    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                        continue;
                    };
                    if !name.starts_with("local_") || !name.ends_with(".json") {
                        continue;
                    }
                    let text = match std::fs::read_to_string(&path) {
                        Ok(text) => text,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(_) => {
                            complete = false;
                            continue;
                        }
                    };
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        complete = false;
                        continue;
                    };
                    let id = value
                        .get("cliSessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if wanted.contains(id) {
                        let title = clean_catalog_title(value.get("title"));
                        if !title.is_empty() {
                            titles.insert(id.to_string(), title);
                        }
                    }
                }
            }
        }
    }
    (titles, saw_store && complete)
}

fn finish_claude_answer(
    mut answer: TitleAnswer,
    transcript: Option<&ClaudeTranscriptEvidence>,
) -> TitleAnswer {
    if let Some(transcript) = transcript {
        answer.turn_ended = transcript.turn_ended;
        answer.turn_state_authoritative = true;
        answer.latest_model = transcript.latest_model.clone();
        answer.reasoning_effort = transcript.reasoning_effort.clone();
        answer.prompt_cache = transcript.prompt_cache.clone();
        if transcript.context_observed {
            answer.context = Some((transcript.context_tokens, transcript.context_window));
        }
        if !transcript.last_used_at.is_empty() {
            answer.last_used_at = Some(transcript.last_used_at.clone());
        }
        answer.project = transcript.project.clone();
    }
    answer
}

const BUDDY_READ_CHUNK_BYTES: usize = 256 * 1024;
const BUDDY_MAX_LINE_BYTES: usize = 64 * 1024;
const BUDDY_HEAD_PROJECT_BYTES: usize = 256 * 1024;
const BUDDY_TAIL_TIMESTAMP_BYTES: usize = 64 * 1024;

// Buddy title, turn, project-head and tail timestamp evidence all come from
// this one pass. Raw prompt/content bytes stay in this transient state only.
#[derive(Clone, Debug, Default)]
struct BuddyScanState {
    custom_title: String,
    ai_title: String,
    status: String,
    user_since_stop: bool,
    trailing: Vec<u8>,
    dropping_long_line: bool,
    head: Vec<u8>,
    tail: Vec<u8>,
}

fn js_string_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(value) if jssemantics::truthy(value) => jssemantics::string_convert(value),
        _ => String::new(),
    }
}

fn clean_buddy_whitespace(value: &str) -> String {
    value
        .split(jssemantics::is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_buddy_title(value: Option<&Value>) -> String {
    let text = clean_buddy_whitespace(&js_string_or_empty(value));
    if text.chars().count() <= TITLE_MAX_CODE_POINTS {
        text
    } else {
        truncate_title(&text, TITLE_MAX_CODE_POINTS, true)
    }
}

fn buddy_content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => {
            let mut text = String::new();
            for part in parts {
                if let Some(part_text) = part.as_str() {
                    text.push_str(part_text);
                } else if part.get("type").and_then(Value::as_str) == Some("input_text")
                    && let Some(part_text) = part.get("text").and_then(Value::as_str)
                {
                    text.push_str(part_text);
                }
            }
            text
        }
        _ => String::new(),
    }
}

fn buddy_user_prompt_text(entry: &Value) -> String {
    let text = buddy_content_text(entry.get("content"));
    let extracted = text
        .find("<user_query>")
        .and_then(|start| {
            let body_start = start + "<user_query>".len();
            text.get(body_start..)?
                .find("</user_query>")
                .map(|end| &text[body_start..body_start + end])
        })
        .unwrap_or(&text);
    clean_buddy_whitespace(extracted)
}

fn buddy_synthetic_prompt_text(text: &str) -> bool {
    let trimmed = jssemantics::js_trim(text);
    if trimmed.is_empty() {
        return true;
    }
    let Some(tag) = trimmed.strip_prefix('<') else {
        return false;
    };
    let tag = tag.strip_prefix('/').unwrap_or(tag);
    for name in [
        "command-name",
        "command-message",
        "command-args",
        "local-command-stdout",
        "local-command-caveat",
        "bash-input",
        "bash-stdout",
        "bash-stderr",
        "system-reminder",
        "task-notification",
        "teammate-message",
        "conversation_history_summary",
        "cb_summary",
    ] {
        if tag.starts_with(name)
            && tag
                .as_bytes()
                .get(name.len())
                .is_none_or(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
        {
            return true;
        }
    }
    false
}

fn buddy_user_prompt_record(entry: &Value) -> bool {
    if entry.get("type").and_then(Value::as_str) != Some("message")
        || entry.get("role").and_then(Value::as_str) != Some("user")
    {
        return false;
    }
    if let Some(provider_data) = entry.get("providerData").filter(|value| value.is_object()) {
        for flag in [
            "skipRun",
            "isMeta",
            "isCompactInternal",
            "isSummary",
            "isCompacted",
            "isSubAgent",
        ] {
            if provider_data.get(flag) == Some(&Value::Bool(true)) {
                return false;
            }
        }
    }
    !buddy_synthetic_prompt_text(&buddy_user_prompt_text(entry))
}

fn buddy_assistant_status(entry: &Value) -> &'static str {
    if entry.get("type").and_then(Value::as_str) != Some("message")
        || entry.get("role").and_then(Value::as_str) != Some("assistant")
    {
        return "";
    }
    match entry.get("status").and_then(Value::as_str) {
        Some("completed") => "completed",
        Some("incomplete") => "incomplete",
        _ => "",
    }
}

fn apply_buddy_metadata_line(state: &mut BuddyScanState, line: &[u8]) {
    if line.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(line);
    let Ok(entry) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let record_type = entry.get("type").and_then(Value::as_str);
    if record_type == Some("custom-title") || record_type == Some("ai-title") {
        let raw = match entry.get("customTitle") {
            Some(value) if !value.is_null() => Some(value),
            _ => entry.get("aiTitle"),
        };
        let title = clean_buddy_title(raw);
        if title.is_empty() {
            return;
        }
        if record_type == Some("custom-title") {
            state.custom_title = title;
        } else {
            state.ai_title = title;
        }
        return;
    }
    let status = buddy_assistant_status(&entry);
    if !status.is_empty() {
        state.status = status.to_string();
        state.user_since_stop = false;
        return;
    }
    if buddy_user_prompt_record(&entry) {
        state.user_since_stop = true;
    }
}

fn consume_buddy_metadata_bytes(state: &mut BuddyScanState, chunk: &[u8]) {
    if state.head.len() < BUDDY_HEAD_PROJECT_BYTES {
        let needed = BUDDY_HEAD_PROJECT_BYTES - state.head.len();
        state
            .head
            .extend_from_slice(&chunk[..chunk.len().min(needed)]);
    }
    if chunk.len() >= BUDDY_TAIL_TIMESTAMP_BYTES {
        state.tail.clear();
        state
            .tail
            .extend_from_slice(&chunk[chunk.len() - BUDDY_TAIL_TIMESTAMP_BYTES..]);
    } else {
        state.tail.extend_from_slice(chunk);
        if state.tail.len() > BUDDY_TAIL_TIMESTAMP_BYTES {
            let excess = state.tail.len() - BUDDY_TAIL_TIMESTAMP_BYTES;
            state.tail.drain(..excess);
        }
    }

    let bytes = if state.trailing.is_empty() {
        chunk.to_vec()
    } else {
        let mut combined = std::mem::take(&mut state.trailing);
        combined.extend_from_slice(chunk);
        combined
    };
    let mut line_start = 0;
    for position in 0..bytes.len() {
        if bytes[position] != b'\n' {
            continue;
        }
        if !state.dropping_long_line {
            let mut line_end = position;
            if line_end > line_start && bytes[line_end - 1] == b'\r' {
                line_end -= 1;
            }
            let line = &bytes[line_start..line_end];
            if line.len() <= BUDDY_MAX_LINE_BYTES {
                apply_buddy_metadata_line(state, line);
            }
        }
        state.dropping_long_line = false;
        line_start = position + 1;
    }

    let remainder = &bytes[line_start..];
    if remainder.len() > BUDDY_MAX_LINE_BYTES {
        state.dropping_long_line = true;
        state.trailing.clear();
    } else {
        state.trailing = remainder.to_vec();
    }
}

fn scan_buddy_range(
    file: &mut std::fs::File,
    size: u64,
    state: &mut BuddyScanState,
) -> Result<(), std::io::Error> {
    use std::io::Read;

    let mut remaining = size;
    let mut buffer = vec![0u8; BUDDY_READ_CHUNK_BYTES];
    while remaining > 0 {
        let wanted = remaining.min(BUDDY_READ_CHUNK_BYTES as u64) as usize;
        let read = file.read(&mut buffer[..wanted])?;
        if read == 0 {
            break;
        }
        consume_buddy_metadata_bytes(state, &buffer[..read]);
        remaining -= read as u64;
    }
    if !state.dropping_long_line && !state.trailing.is_empty() {
        let trailing = state.trailing.clone();
        apply_buddy_metadata_line(state, &trailing);
    }
    Ok(())
}

fn jsonl_project_path_from_head(head: &[u8]) -> String {
    let text = String::from_utf8_lossy(head);
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if jssemantics::js_trim(line).is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if obj
            .get("payload")
            .is_some_and(|value| jssemantics::truthy(value) && value.is_array())
        {
            continue;
        }
        let payload = match obj.get("payload") {
            Some(value) if jssemantics::truthy(value) && value.is_object() => value,
            _ => &obj,
        };
        let mut selected = None;
        for field in [
            "cwd",
            "project_path",
            "projectPath",
            "workingDirectory",
            "working_directory",
        ] {
            if let Some(value) = payload
                .get(field)
                .filter(|value| jssemantics::truthy(value))
            {
                selected = Some(value);
                break;
            }
        }
        if let Some(path) = selected
            .and_then(Value::as_str)
            .map(jssemantics::js_trim)
            .filter(|path| !path.is_empty())
        {
            return path.to_string();
        }
    }
    String::new()
}

fn jsonl_activity_timestamp_from_json_line(line: &str) -> String {
    let Ok(obj) = serde_json::from_str::<Value>(line) else {
        return String::new();
    };
    let mut selected = None;
    for field in [
        "timestamp",
        "updatedAt",
        "updated_at",
        "createdAt",
        "created_at",
    ] {
        if let Some(value) = obj.get(field).filter(|value| jssemantics::truthy(value)) {
            selected = Some(value);
            break;
        }
    }
    selected
        .and_then(jssemantics::date_constructor_ms)
        .map(crate::runtime::iso_from_ms)
        .unwrap_or_default()
}

fn buddy_tail_timestamp(tail: &[u8]) -> String {
    let text = String::from_utf8_lossy(tail);
    let lines = text
        .split('\n')
        .map(|line| jssemantics::js_trim(line.strip_suffix('\r').unwrap_or(line)))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    for line in lines.iter().rev() {
        let timestamp = jsonl_activity_timestamp_from_json_line(line);
        if !timestamp.is_empty() {
            return timestamp;
        }
    }
    String::new()
}

fn system_time_iso(time: std::time::SystemTime) -> String {
    crate::runtime::iso_from_file_time(time)
}

fn buddy_project_identity(path: &str, data_dir: &Path) -> Option<(String, String)> {
    if path.is_empty() {
        return None;
    }
    let identity = crate::sessionmeta::project_identity(path, data_dir);
    let project_id = identity.get("projectId").and_then(Value::as_str)?;
    let project_label = identity
        .get("projectLabel")
        .and_then(Value::as_str)
        .unwrap_or("");
    Some((project_id.to_string(), project_label.to_string()))
}

fn buddy_cached_evidence(
    cached: &BuddyTranscriptCacheEntry,
    data_dir: &Path,
    resolve_project: bool,
) -> BuddyTranscriptEvidence {
    let mut evidence = cached.evidence.clone();
    if resolve_project {
        evidence.project = buddy_project_identity(&cached.project_path, data_dir);
    }
    evidence
}

// Unlike the append-resume Claude/Codex indexes, any Buddy transcript change
// invalidates the whole reading. The file cache is deliberately unbounded, as
// in the JS reader; the raw project path stays in memory only so worktree
// resolution can be re-evaluated without another transcript read.
#[cfg(test)]
fn scan_buddy_transcript_evidence(
    path: &Path,
    cache: &mut BuddyTitleCache,
    data_dir: &Path,
) -> BuddyTranscriptEvidence {
    scan_buddy_transcript_evidence_with_project(path, cache, data_dir, true)
}

fn scan_buddy_transcript_evidence_with_project(
    path: &Path,
    cache: &mut BuddyTitleCache,
    data_dir: &Path,
    resolve_project: bool,
) -> BuddyTranscriptEvidence {
    let cached_evidence = || {
        cache
            .transcripts
            .get(path)
            .map(|cached| buddy_cached_evidence(cached, data_dir, resolve_project))
    };
    let Ok(stat) = std::fs::metadata(path) else {
        return cached_evidence().unwrap_or_default();
    };
    let identity = claude_stat_identity(&stat);
    let modified = stat.modified().ok();
    if let Some(cached) = cache.transcripts.get(path)
        && cached.identity == identity
        && cached.size == stat.len()
        && cached.modified == modified
    {
        return buddy_cached_evidence(cached, data_dir, resolve_project);
    }

    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return cached_evidence().unwrap_or_default(),
    };
    #[cfg(test)]
    crate::testprobe::record_bytes("buddy-transcript-bytes", stat.len());
    let mut state = BuddyScanState::default();
    if scan_buddy_range(&mut file, stat.len(), &mut state).is_err() {
        return cached_evidence().unwrap_or_default();
    }

    let title = if state.custom_title.is_empty() {
        state.ai_title.clone()
    } else {
        state.custom_title.clone()
    };
    let turn_ended = if state.status.is_empty() {
        None
    } else if state.user_since_stop {
        Some(false)
    } else {
        Some(state.status == "completed")
    };
    let project_path = jsonl_project_path_from_head(&state.head);
    let mut last_used_at = buddy_tail_timestamp(&state.tail);
    if last_used_at.is_empty() {
        last_used_at = modified.map(system_time_iso).unwrap_or_default();
    }
    let evidence = BuddyTranscriptEvidence {
        title,
        turn_ended,
        project: None,
        last_used_at,
        observed: true,
    };
    cache.transcripts.insert(
        path.to_path_buf(),
        BuddyTranscriptCacheEntry {
            identity,
            size: stat.len(),
            modified,
            project_path: project_path.clone(),
            evidence: evidence.clone(),
        },
    );
    BuddyTranscriptEvidence {
        project: resolve_project
            .then(|| buddy_project_identity(&project_path, data_dir))
            .flatten(),
        ..evidence
    }
}

fn buddy_projects_roots(client: &str, home: &Path) -> Vec<PathBuf> {
    if client == "workbuddy" {
        vec![
            home.join(".workbuddy").join("projects"),
            home.join(".workbuddy-ai").join("projects"),
        ]
    } else {
        vec![home.join(".codebuddy").join("projects")]
    }
}

fn find_buddy_session_files_in_root(
    root: &Path,
    wanted: &HashSet<String>,
    found: &mut HashMap<String, PathBuf>,
) {
    if found.len() == wanted.len() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if found.len() == wanted.len() {
            return;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            find_buddy_session_files_in_root(&path, wanted, found);
        } else if file_type.is_file()
            && let Some(name) = path.file_name().and_then(|name| name.to_str())
            && let Some(session_id) = name.strip_suffix(".jsonl")
            && wanted.contains(session_id)
        {
            found.insert(session_id.to_string(), path);
        }
    }
}

fn find_buddy_session_files(roots: &[PathBuf], session_ids: &[String]) -> HashMap<String, PathBuf> {
    let wanted = session_ids
        .iter()
        .filter(|id| safe_session_id(id))
        .cloned()
        .collect::<HashSet<_>>();
    let mut files = HashMap::new();
    for root in roots {
        let mut root_files = HashMap::new();
        find_buddy_session_files_in_root(root, &wanted, &mut root_files);
        for (session_id, path) in root_files {
            files.entry(session_id).or_insert(path);
        }
    }
    files
}

fn digits_at(text: &str, start: usize, count: usize) -> Option<&str> {
    let part = text.get(start..start + count)?;
    part.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then_some(part)
}

fn find_iso_timestamp_in_session_id(raw: &str) -> Option<&str> {
    let bytes = raw.as_bytes();
    for start in 0..bytes.len().saturating_sub(19) {
        if digits_at(raw, start, 4).is_none()
            || bytes.get(start + 4) != Some(&b'-')
            || digits_at(raw, start + 5, 2).is_none()
            || bytes.get(start + 7) != Some(&b'-')
            || digits_at(raw, start + 8, 2).is_none()
            || bytes.get(start + 10) != Some(&b'T')
            || digits_at(raw, start + 11, 2).is_none()
            || bytes.get(start + 13) != Some(&b':')
            || digits_at(raw, start + 14, 2).is_none()
            || bytes.get(start + 16) != Some(&b':')
            || digits_at(raw, start + 17, 2).is_none()
        {
            continue;
        }
        let mut end = start + 19;
        if bytes.get(end) == Some(&b'.') {
            let fraction_start = end + 1;
            let mut fraction_end = fraction_start;
            while bytes.get(fraction_end).is_some_and(u8::is_ascii_digit) {
                fraction_end += 1;
            }
            if fraction_end == fraction_start {
                continue;
            }
            end = fraction_end;
        }
        if bytes.get(end) == Some(&b'Z') {
            return raw.get(start..end + 1);
        }
    }
    None
}

fn find_local_timestamp_in_session_id(raw: &str) -> Option<i64> {
    let bytes = raw.as_bytes();
    for start in 0..bytes.len().saturating_sub(15) {
        let Some(year) = digits_at(raw, start, 4).and_then(|value| value.parse::<i16>().ok())
        else {
            continue;
        };
        if bytes.get(start + 4) != Some(&b'-')
            || bytes.get(start + 7) != Some(&b'-')
            || bytes.get(start + 10) != Some(&b'T')
        {
            continue;
        }
        let Some(month) = digits_at(raw, start + 5, 2).and_then(|value| value.parse::<i8>().ok())
        else {
            continue;
        };
        let Some(day) = digits_at(raw, start + 8, 2).and_then(|value| value.parse::<i8>().ok())
        else {
            continue;
        };
        let Some(hour) = digits_at(raw, start + 11, 2).and_then(|value| value.parse::<i8>().ok())
        else {
            continue;
        };
        if !matches!(bytes.get(start + 13), Some(b':') | Some(b'-')) {
            continue;
        }
        let Some(minute) = digits_at(raw, start + 14, 2).and_then(|value| value.parse::<i8>().ok())
        else {
            continue;
        };
        let mut second = 0;
        if matches!(bytes.get(start + 16), Some(b':') | Some(b'-'))
            && let Some(value) =
                digits_at(raw, start + 17, 2).and_then(|value| value.parse::<i8>().ok())
        {
            second = value;
        }
        if let Ok(datetime) = jiff::civil::DateTime::new(year, month, day, hour, minute, second, 0)
            && let Ok(zoned) = datetime.to_zoned(jiff::tz::TimeZone::system())
        {
            return Some(zoned.timestamp().as_millisecond());
        }
    }
    None
}

fn timestamp_from_session_id(session_id: &str) -> String {
    if let Some(iso) = find_iso_timestamp_in_session_id(session_id)
        && let Some(ms) = jssemantics::parse_iso_ms(iso)
    {
        return crate::runtime::iso_from_ms(ms);
    }
    find_local_timestamp_in_session_id(session_id)
        .map(crate::runtime::iso_from_ms)
        .unwrap_or_default()
}

fn sessions_with_project(periods: &Map<String, Value>, client: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for period in periods.values() {
        let Some(sessions) = period.get("sessions").and_then(Value::as_object) else {
            continue;
        };
        for session in sessions.values() {
            if session.get("client").and_then(Value::as_str) == Some(client)
                && session.get("projectId").is_some_and(jssemantics::truthy)
                && let Some(session_id) = session.get("sessionId").and_then(Value::as_str)
            {
                out.insert(session_id.to_string());
            }
        }
    }
    out
}

fn resolve_buddy_titles(
    client: &str,
    session_ids: &[String],
    home: &Path,
    cache: &mut BuddyTitleCache,
    periods: &Map<String, Value>,
    project_context: CatalogProjectContext<'_>,
    metadata_now_ms: i64,
) -> HashMap<String, TitleAnswer> {
    let files = find_buddy_session_files(&buddy_projects_roots(client, home), session_ids);
    let attributed = sessions_with_project(periods, client);
    let mut scans = HashMap::new();
    for (session_id, path) in &files {
        let evidence = scan_buddy_transcript_evidence_with_project(
            path,
            cache,
            project_context.data_dir,
            project_context.resolve_projects && !attributed.contains(session_id),
        );
        if evidence.observed {
            cache.evidence_by_session.insert(
                format!("{client}:{session_id}"),
                BuddyTranscriptEvidence {
                    project: None,
                    last_used_at: String::new(),
                    ..evidence.clone()
                },
            );
            scans.insert(session_id.clone(), evidence);
        }
    }

    let mut out = HashMap::new();
    for session_id in session_ids {
        let started_at = timestamp_from_session_id(session_id);
        let scan = scans.get(session_id);
        let retained = cache
            .evidence_by_session
            .get(&format!("{client}:{session_id}"));
        let evidence = scan.or(retained);
        let mut answer = TitleAnswer::default();
        if let Some(evidence) = evidence {
            if !evidence.title.is_empty() {
                answer.title = Some(evidence.title.clone());
            }
            answer.turn_ended = evidence.turn_ended;
        }
        if let Some(scan_evidence) = scan {
            answer.turn_state_authoritative = true;
            if project_context.resolve_projects
                && !attributed.contains(session_id)
                && let Some(project) = &scan_evidence.project
            {
                answer.project = Some(project.clone());
            }
            let last_used_at = if scan_evidence.last_used_at.is_empty() {
                started_at.clone()
            } else {
                scan_evidence.last_used_at.clone()
            };
            if !last_used_at.is_empty() {
                answer.last_used_at = Some(last_used_at);
            }
        } else if !started_at.is_empty() {
            // A missing transcript supplies only the generic id timestamp. The
            // retained process reading above may fill an absent row boundary,
            // but is not authoritative over scan-native evidence.
            answer.last_used_at = Some(started_at.clone());
        }
        if !started_at.is_empty() {
            answer.started_at = Some(started_at);
        }
        if answer.title.is_some()
            || answer.turn_state_authoritative
            || answer.turn_ended.is_some()
            || answer.project.is_some()
            || answer.started_at.is_some()
            || answer.last_used_at.is_some()
        {
            out.insert(session_id.clone(), answer);
        }
    }
    if client == "workbuddy" {
        // collector's workbuddy resolver: occupancy comes from workbuddy.db, only
        // for sessions recent enough to be resumed, and is merged into whatever
        // the transcript answered (or stands alone when it answered nothing).
        let live_ids = session_ids
            .iter()
            .filter(|id| {
                let meta_time = out.get(*id).and_then(|answer| {
                    answer
                        .last_used_at
                        .as_deref()
                        .filter(|text| !text.is_empty())
                        .or(answer.started_at.as_deref())
                });
                crate::workbuddycontext::session_is_live(id, meta_time, periods, metadata_now_ms)
            })
            .cloned()
            .collect::<Vec<_>>();
        if !live_ids.is_empty() {
            for (id, context) in
                crate::workbuddycontext::read_workbuddy_session_contexts(&live_ids, home)
            {
                out.entry(id).or_default().context = Some(context);
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
struct DroidIndexMetadata {
    title: Option<String>,
    project: Option<(String, String)>,
    started_at: Option<String>,
    last_used_at: Option<String>,
}

impl DroidIndexMetadata {
    fn has_evidence(&self) -> bool {
        self.title.is_some()
            || self.project.is_some()
            || self.started_at.is_some()
            || self.last_used_at.is_some()
    }

    fn merge_missing(&mut self, incoming: DroidIndexMetadata) {
        if self.title.is_none() {
            self.title = incoming.title;
        }
        if self.project.is_none() {
            self.project = incoming.project;
        }
        if self.started_at.is_none() {
            self.started_at = incoming.started_at;
        }
        if self.last_used_at.is_none() {
            self.last_used_at = incoming.last_used_at;
        }
    }
}

fn droid_session_index_paths(home: &Path) -> [PathBuf; 2] {
    [
        home.join(".factory")
            .join("cache")
            .join("session-discovery-index.json"),
        home.join(".factory").join("sessions-index.json"),
    ]
}

fn read_droid_session_index(index_path: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(index_path) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    match parsed.get("entries") {
        Some(Value::Array(entries)) => entries.clone(),
        Some(Value::Object(entries)) => entries.values().cloned().collect(),
        _ => Vec::new(),
    }
}

fn droid_iso_from_epoch(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let ms = jssemantics::to_number(value);
    if !ms.is_finite() || ms <= 0.0 || ms > 8_640_000_000_000_000.0 {
        return String::new();
    }
    crate::archivehelpers::iso_string(ms.trunc() as i64)
}

fn path_project_identity(path: &str, data_dir: &Path) -> Option<(String, String)> {
    let identity = crate::sessionmeta::project_identity(path, data_dir);
    let project_id = identity.get("projectId").and_then(Value::as_str)?;
    let project_label = identity
        .get("projectLabel")
        .and_then(Value::as_str)
        .unwrap_or("");
    Some((project_id.to_string(), project_label.to_string()))
}

fn droid_metadata_from_entry(
    entry: &Value,
    resolve_projects: bool,
    data_dir: &Path,
) -> DroidIndexMetadata {
    let Some(object) = entry.as_object() else {
        return DroidIndexMetadata::default();
    };
    let started_at = droid_iso_from_epoch(object.get("createdTimeMs"));
    let modified = match object.get("modifiedTimeMs") {
        None | Some(Value::Null) => object.get("mtime"),
        value => value,
    };
    let mut last_used_at = droid_iso_from_epoch(modified);
    if last_used_at.is_empty() {
        last_used_at = started_at.clone();
    }
    let title = object
        .get("title")
        .and_then(Value::as_str)
        .map(jssemantics::js_trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string);
    let cwd = object
        .get("cwd")
        .and_then(Value::as_str)
        .map(jssemantics::js_trim)
        .unwrap_or("");
    let project = if resolve_projects && !cwd.is_empty() {
        path_project_identity(cwd, data_dir)
    } else {
        None
    };
    DroidIndexMetadata {
        title,
        project,
        started_at: (!started_at.is_empty()).then_some(started_at),
        last_used_at: (!last_used_at.is_empty()).then_some(last_used_at),
    }
}

fn resolve_droid_session_index_metadata(
    session_ids: &[String],
    home: &Path,
    resolve_projects: bool,
    data_dir: &Path,
) -> HashMap<String, DroidIndexMetadata> {
    let wanted = session_ids.iter().cloned().collect::<HashSet<_>>();
    let mut out = HashMap::<String, DroidIndexMetadata>::new();
    if wanted.is_empty() {
        return out;
    }
    for index_path in droid_session_index_paths(home) {
        for entry in read_droid_session_index(&index_path) {
            let object = entry.as_object();
            let current_id = object
                .and_then(|entry| entry.get("id"))
                .and_then(Value::as_str)
                .map(jssemantics::js_trim)
                .unwrap_or("");
            let legacy_id = object
                .and_then(|entry| entry.get("sessionId"))
                .and_then(Value::as_str)
                .map(jssemantics::js_trim)
                .unwrap_or("");
            let session_id = if current_id.is_empty() {
                legacy_id
            } else {
                current_id
            };
            if session_id.is_empty() || !wanted.contains(session_id) {
                continue;
            }
            let metadata = droid_metadata_from_entry(&entry, resolve_projects, data_dir);
            match out.entry(session_id.to_string()) {
                std::collections::hash_map::Entry::Occupied(mut existing) => {
                    existing.get_mut().merge_missing(metadata);
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    if metadata.has_evidence() {
                        slot.insert(metadata);
                    }
                }
            }
        }
    }
    out
}

fn resolve_droid_index_titles(
    session_ids: &[String],
    home: &Path,
    project_context: CatalogProjectContext<'_>,
) -> HashMap<String, TitleAnswer> {
    resolve_droid_session_index_metadata(
        session_ids,
        home,
        project_context.resolve_projects,
        project_context.data_dir,
    )
    .into_iter()
    .map(|(session_id, metadata)| {
        (
            session_id,
            TitleAnswer {
                title: metadata.title,
                preserve_title: true,
                project: metadata.project,
                started_at: metadata.started_at,
                last_used_at: metadata.last_used_at,
                ..TitleAnswer::default()
            },
        )
    })
    .collect()
}

#[derive(Clone, Debug)]
enum DevinSqlScalar {
    Null,
    Number(f64),
    Text(String),
    Blob(Vec<u8>),
}

#[derive(Clone, Debug)]
struct DevinSessionRow {
    id: DevinSqlScalar,
    title: DevinSqlScalar,
    working_directory: DevinSqlScalar,
    created_at: DevinSqlScalar,
    last_activity_at: DevinSqlScalar,
}

fn devin_scalar(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<DevinSqlScalar> {
    Ok(match row.get_ref(index)? {
        ValueRef::Null => DevinSqlScalar::Null,
        // node:sqlite exposes integers as JavaScript numbers. Convert here so
        // values outside the safe-integer range round exactly like the JS read.
        ValueRef::Integer(value) => DevinSqlScalar::Number(value as f64),
        ValueRef::Real(value) => DevinSqlScalar::Number(value),
        ValueRef::Text(bytes) => DevinSqlScalar::Text(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => DevinSqlScalar::Blob(bytes.to_vec()),
    })
}

fn devin_row(row: &rusqlite::Row<'_>, wide: bool) -> rusqlite::Result<DevinSessionRow> {
    Ok(DevinSessionRow {
        id: devin_scalar(row, 0)?,
        title: if wide {
            devin_scalar(row, 1)?
        } else {
            DevinSqlScalar::Null
        },
        working_directory: if wide {
            devin_scalar(row, 2)?
        } else {
            DevinSqlScalar::Null
        },
        created_at: devin_scalar(row, if wide { 3 } else { 1 })?,
        last_activity_at: devin_scalar(row, if wide { 4 } else { 2 })?,
    })
}

const DEVIN_SESSIONS_WIDE_SQL: &str =
    "SELECT id, title, working_directory, created_at, last_activity_at FROM sessions";
const DEVIN_SESSIONS_NARROW_SQL: &str = "SELECT id, created_at, last_activity_at FROM sessions";

fn devin_query_rows(
    db: &Connection,
    sql: &str,
    wide: bool,
) -> Result<HashMap<String, DevinSessionRow>, String> {
    let mut statement = db.prepare(sql).map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| devin_row(row, wide))
        .map_err(|error| error.to_string())?;
    let mut out = HashMap::new();
    for row in rows {
        let row = row.map_err(|error| error.to_string())?;
        let id = devin_trimmed_scalar_string(&row.id);
        if !id.is_empty() {
            out.insert(id, row);
        }
    }
    Ok(out)
}

fn devin_missing_column(error: &str) -> bool {
    error.to_ascii_lowercase().contains("no such column")
}

fn devin_rows_from_wide_result(
    wide: Result<HashMap<String, DevinSessionRow>, String>,
    narrow: impl FnOnce() -> Result<HashMap<String, DevinSessionRow>, String>,
) -> Option<HashMap<String, DevinSessionRow>> {
    match wide {
        Ok(rows) => Some(rows),
        Err(error) if devin_missing_column(&error) => narrow().ok(),
        Err(_) => None,
    }
}

fn read_devin_rows(db_path: &Path) -> Option<HashMap<String, DevinSessionRow>> {
    let db = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    // The CLI writes this database live under WAL. As in the JS adapter, a
    // pragma failure itself is not evidence of failure and is ignored.
    let _ = db.execute_batch("PRAGMA busy_timeout = 250");
    devin_rows_from_wide_result(devin_query_rows(&db, DEVIN_SESSIONS_WIDE_SQL, true), || {
        devin_query_rows(&db, DEVIN_SESSIONS_NARROW_SQL, false)
    })
}

fn devin_scalar_truthy(value: &DevinSqlScalar) -> bool {
    match value {
        DevinSqlScalar::Null => false,
        DevinSqlScalar::Number(number) => *number != 0.0 && !number.is_nan(),
        DevinSqlScalar::Text(text) => !text.is_empty(),
        // A Uint8Array is an object and therefore truthy even when empty.
        DevinSqlScalar::Blob(_) => true,
    }
}

fn devin_scalar_string(value: &DevinSqlScalar) -> String {
    match value {
        DevinSqlScalar::Null => String::from("null"),
        DevinSqlScalar::Number(number) => jssemantics::number_to_string(*number),
        DevinSqlScalar::Text(text) => text.clone(),
        DevinSqlScalar::Blob(bytes) => bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(","),
    }
}

fn devin_scalar_string_or_empty(value: &DevinSqlScalar) -> String {
    if devin_scalar_truthy(value) {
        devin_scalar_string(value)
    } else {
        String::new()
    }
}

fn devin_trimmed_scalar_string(value: &DevinSqlScalar) -> String {
    jssemantics::js_trim(&devin_scalar_string_or_empty(value)).to_string()
}

fn devin_scalar_number(value: &DevinSqlScalar) -> f64 {
    match value {
        DevinSqlScalar::Null => 0.0,
        DevinSqlScalar::Number(number) => *number,
        DevinSqlScalar::Text(text) => jssemantics::string_to_number(text),
        DevinSqlScalar::Blob(bytes) => match bytes.len() {
            0 => 0.0,
            1 => f64::from(bytes[0]),
            _ => f64::NAN,
        },
    }
}

fn devin_iso_from_unix_seconds(value: &DevinSqlScalar) -> String {
    let ms = devin_scalar_number(value) * 1000.0;
    // isoFromDate receives `new Date(ms || '')`: exactly zero and NaN take the
    // empty-string branch, while nonzero sub-millisecond values are still valid
    // dates and are truncated toward zero by TimeClip.
    if ms == 0.0 || !ms.is_finite() || ms.abs() > 8_640_000_000_000_000.0 {
        return String::new();
    }
    crate::archivehelpers::iso_string(ms.trunc() as i64)
}

fn sqlite_mtime_ms_text(time: std::io::Result<std::time::SystemTime>) -> String {
    let Ok(time) = time else {
        return String::from("0");
    };
    let ms = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6
        }
        Err(error) => {
            let duration = error.duration();
            -(duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6)
        }
    };
    jssemantics::number_to_string(ms)
}

fn devin_file_stamp(path: &Path) -> String {
    let Ok(metadata) = std::fs::metadata(path) else {
        return String::from("missing");
    };
    format!(
        "{}:{}",
        metadata.len(),
        sqlite_mtime_ms_text(metadata.modified())
    )
}

fn devin_db_fingerprint(db_path: &Path) -> String {
    let main = devin_file_stamp(db_path);
    if main == "missing" {
        return String::new();
    }
    let wal_path = PathBuf::from(format!("{}-wal", db_path.to_string_lossy()));
    format!("{}|{}", main, devin_file_stamp(&wal_path))
}

fn devin_rows_for_db_with_reader<'a>(
    db_path: &'a Path,
    cache: &mut DevinTitleCache,
    mut read_rows: impl FnMut(&'a Path) -> Option<HashMap<String, DevinSessionRow>>,
) -> HashMap<String, DevinSessionRow> {
    let fingerprint = devin_db_fingerprint(db_path);
    if fingerprint.is_empty() {
        return HashMap::new();
    }
    if let Some(cached) = cache.stores.get(db_path)
        && cached.fingerprint == fingerprint
    {
        return cached.rows.clone();
    }
    let Some(rows) = read_rows(db_path) else {
        return HashMap::new();
    };
    cache.stores.insert(
        db_path.to_path_buf(),
        DevinDbRowsCacheEntry {
            fingerprint,
            rows: rows.clone(),
        },
    );
    rows
}

fn devin_rows_for_db(
    db_path: &Path,
    cache: &mut DevinTitleCache,
) -> HashMap<String, DevinSessionRow> {
    devin_rows_for_db_with_reader(db_path, cache, read_devin_rows)
}

fn devin_env_json(env: &HashMap<String, String>) -> Value {
    Value::Object(
        env.iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect::<Map<_, _>>(),
    )
}

fn devin_cli_db_paths(
    home: &Path,
    env: &HashMap<String, String>,
    platform: &str,
    use_env_roots: bool,
) -> Vec<PathBuf> {
    let env_value = if use_env_roots {
        devin_env_json(env)
    } else {
        Value::Object(Map::new())
    };
    let options = serde_json::json!({
        "env": env_value,
        "homeDir": home.to_string_lossy(),
        "platform": platform,
    });
    devinpaths_rs::port::devin_cli_db_paths(options)
        .ok()
        .and_then(|paths| {
            paths.as_array().map(|paths| {
                paths
                    .iter()
                    .filter_map(Value::as_str)
                    .map(PathBuf::from)
                    .collect::<Vec<_>>()
            })
        })
        .unwrap_or_default()
}

fn devin_project(
    value: &DevinSqlScalar,
    resolve_projects: bool,
    data_dir: &Path,
) -> Option<(String, String)> {
    if !resolve_projects {
        return None;
    }
    // The JS resolver passes the database value directly to projectIdentity;
    // unlike Droid there is no string type check or trim at this boundary.
    let path = devin_scalar_string_or_empty(value);
    path_project_identity(&path, data_dir)
}

fn devin_answer_from_row(
    row: &DevinSessionRow,
    project_context: CatalogProjectContext<'_>,
) -> Option<TitleAnswer> {
    let started_at = devin_iso_from_unix_seconds(&row.created_at);
    let last_used_at = devin_iso_from_unix_seconds(&row.last_activity_at);
    let title = devin_trimmed_scalar_string(&row.title);
    let project = devin_project(
        &row.working_directory,
        project_context.resolve_projects,
        project_context.data_dir,
    );
    if started_at.is_empty() && last_used_at.is_empty() && title.is_empty() && project.is_none() {
        return None;
    }
    Some(TitleAnswer {
        title: (!title.is_empty()).then_some(title),
        preserve_title: true,
        project,
        started_at: (!started_at.is_empty()).then_some(started_at),
        last_used_at: (!last_used_at.is_empty()).then_some(last_used_at),
        ..TitleAnswer::default()
    })
}

fn resolve_devin_session_metadata_for_paths(
    session_ids: &[String],
    db_paths: &[PathBuf],
    cache: &mut DevinTitleCache,
    project_context: CatalogProjectContext<'_>,
) -> HashMap<String, TitleAnswer> {
    let mut out = HashMap::new();
    if session_ids.is_empty() {
        return out;
    }
    for db_path in db_paths {
        let rows = devin_rows_for_db(db_path, cache);
        if rows.is_empty() {
            continue;
        }
        for session_id in session_ids {
            if out.contains_key(session_id) {
                continue;
            }
            let Some(row) = rows.get(session_id) else {
                continue;
            };
            if let Some(answer) = devin_answer_from_row(row, project_context) {
                out.insert(session_id.clone(), answer);
            }
        }
    }
    out
}

fn resolve_devin_titles_with_env_roots(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    cache: &mut DevinTitleCache,
    project_context: CatalogProjectContext<'_>,
    use_env_roots: bool,
) -> HashMap<String, TitleAnswer> {
    let paths = devin_cli_db_paths(home, env, crate::pricing::host_platform(), use_env_roots);
    resolve_devin_session_metadata_for_paths(session_ids, &paths, cache, project_context)
}

#[cfg(test)]
fn resolve_devin_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    cache: &mut DevinTitleCache,
    project_context: CatalogProjectContext<'_>,
) -> HashMap<String, TitleAnswer> {
    resolve_devin_titles_with_env_roots(session_ids, home, env, cache, project_context, true)
}

// ECMAScript `\s` and trim whitespace: the Unicode space separators plus the
// ASCII/Latin-1 line terminators and FEFF. Rust's Unicode White_Space property
// additionally contains U+0085, which JavaScript explicitly does not treat as whitespace.
fn is_ecma_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000d}'
            | '\u{0020}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

fn trim_ecma_whitespace(value: &str) -> &str {
    value.trim_matches(is_ecma_whitespace)
}

fn collapse_ecma_whitespace(value: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for character in value.chars() {
        if is_ecma_whitespace(character) {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(character);
            in_run = false;
        }
    }
    out
}

fn zcode_clean_title(value: &str) -> String {
    let collapsed = collapse_ecma_whitespace(value);
    truncate_title(
        trim_ecma_whitespace(&collapsed),
        TITLE_MAX_CODE_POINTS,
        true,
    )
}

#[derive(Clone, Debug, PartialEq)]
enum ZcodeSqlScalar {
    Null,
    Number(f64),
    Text(String),
    Blob(Vec<u8>),
    IntegerOutOfRange,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ZcodeSessionRow {
    title: String,
    parent_session_id: String,
}

#[derive(Clone, Debug)]
struct ZcodeSessionRowsRead {
    supported: bool,
    rows: HashMap<String, ZcodeSessionRow>,
    misses: HashSet<String>,
}

fn zcode_scalar(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<ZcodeSqlScalar> {
    Ok(match row.get_ref(index)? {
        ValueRef::Null => ZcodeSqlScalar::Null,
        // node:sqlite converts integers to JavaScript numbers only while they
        // are safe integers; at ±2^53 the row read itself throws instead.
        ValueRef::Integer(value) if value.unsigned_abs() > 9_007_199_254_740_991 => {
            ZcodeSqlScalar::IntegerOutOfRange
        }
        ValueRef::Integer(value) => ZcodeSqlScalar::Number(value as f64),
        ValueRef::Real(value) => ZcodeSqlScalar::Number(value),
        ValueRef::Text(bytes) => ZcodeSqlScalar::Text(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => ZcodeSqlScalar::Blob(bytes.to_vec()),
    })
}

fn zcode_scalar_truthy(value: &ZcodeSqlScalar) -> bool {
    match value {
        ZcodeSqlScalar::Null | ZcodeSqlScalar::IntegerOutOfRange => false,
        ZcodeSqlScalar::Number(number) => *number != 0.0 && !number.is_nan(),
        ZcodeSqlScalar::Text(text) => !text.is_empty(),
        // A Uint8Array is an object and therefore truthy even when empty.
        ZcodeSqlScalar::Blob(_) => true,
    }
}

fn zcode_scalar_string(value: &ZcodeSqlScalar) -> String {
    match value {
        ZcodeSqlScalar::Null => String::from("null"),
        ZcodeSqlScalar::Number(number) => jssemantics::number_to_string(*number),
        ZcodeSqlScalar::Text(text) => text.clone(),
        ZcodeSqlScalar::Blob(bytes) => bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(","),
        ZcodeSqlScalar::IntegerOutOfRange => String::new(),
    }
}

fn zcode_scalar_string_or_empty(value: &ZcodeSqlScalar) -> String {
    if zcode_scalar_truthy(value) {
        zcode_scalar_string(value)
    } else {
        String::new()
    }
}

fn zcode_trimmed_scalar_string(value: &ZcodeSqlScalar) -> String {
    trim_ecma_whitespace(&zcode_scalar_string_or_empty(value)).to_string()
}

fn zcode_database_path(home: &Path) -> PathBuf {
    home.join(".zcode").join("cli").join("db").join("db.sqlite")
}

fn zcode_file_stamp(path: &Path) -> String {
    let Ok(metadata) = std::fs::metadata(path) else {
        return String::new();
    };
    format!(
        "{}:{}",
        metadata.len(),
        sqlite_mtime_ms_text(metadata.modified())
    )
}

fn zcode_database_stamp(db_path: &Path) -> String {
    let main = zcode_file_stamp(db_path);
    if main.is_empty() {
        return String::new();
    }
    let wal_path = PathBuf::from(format!("{}-wal", db_path.to_string_lossy()));
    format!("{}|{}", main, zcode_file_stamp(&wal_path))
}

fn zcode_session_columns(db: &Connection) -> Option<HashSet<String>> {
    let mut statement = db.prepare("PRAGMA table_info(session)").ok()?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .ok()?;
    let mut out = HashSet::new();
    for row in rows {
        out.insert(row.ok()?);
    }
    Some(out)
}

fn read_zcode_session_rows(db_path: &Path, wanted_ids: &[String]) -> Option<ZcodeSessionRowsRead> {
    let db = open_readonly(db_path)?;
    let columns = zcode_session_columns(&db)?;
    if !columns.contains("id") || !columns.contains("title") {
        return Some(ZcodeSessionRowsRead {
            supported: false,
            rows: HashMap::new(),
            misses: HashSet::new(),
        });
    }
    let select_parent = columns.contains("parent_id") && columns.contains("task_type");
    let sql = if select_parent {
        "SELECT title, task_type, parent_id FROM session WHERE id = ?"
    } else {
        "SELECT title FROM session WHERE id = ?"
    };
    let mut statement = db.prepare(sql).ok()?;
    let mut rows = HashMap::new();
    let mut misses = HashSet::new();
    for id in wanted_ids {
        let row = statement.query_row([id.as_str()], |row| {
            let title = zcode_scalar(row, 0)?;
            let task_type = if select_parent {
                zcode_scalar(row, 1)?
            } else {
                ZcodeSqlScalar::Null
            };
            let parent_id = if select_parent {
                zcode_scalar(row, 2)?
            } else {
                ZcodeSqlScalar::Null
            };
            Ok((title, task_type, parent_id))
        });
        let (title, task_type, parent_id) = match row {
            Ok(row) => row,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                misses.insert(id.clone());
                continue;
            }
            Err(_) => return None,
        };
        if matches!(title, ZcodeSqlScalar::IntegerOutOfRange)
            || matches!(task_type, ZcodeSqlScalar::IntegerOutOfRange)
            || matches!(parent_id, ZcodeSqlScalar::IntegerOutOfRange)
        {
            return None;
        }
        let title = match &title {
            ZcodeSqlScalar::Text(text) => zcode_clean_title(text),
            _ => String::new(),
        };
        let parent_session_id = if select_parent
            && matches!(
                zcode_scalar_string_or_empty(&task_type).as_str(),
                "subagent_child" | "workflow_child"
            ) {
            let parent = zcode_trimmed_scalar_string(&parent_id);
            if !parent.is_empty() && parent != *id {
                parent
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        rows.insert(
            id.clone(),
            ZcodeSessionRow {
                title,
                parent_session_id,
            },
        );
    }
    Some(ZcodeSessionRowsRead {
        supported: true,
        rows,
        misses,
    })
}

fn resolve_zcode_titles_with_reader(
    session_ids: &[String],
    home: &Path,
    cache: &mut ZcodeTitleCache,
    mut read_rows: impl FnMut(&Path, &[String]) -> Option<ZcodeSessionRowsRead>,
) -> HashMap<String, TitleAnswer> {
    let mut answers = HashMap::new();
    let mut seen = HashSet::new();
    let session_ids = session_ids
        .iter()
        .filter(|id| seen.insert((*id).clone()))
        .cloned()
        .collect::<Vec<_>>();
    if session_ids.is_empty() {
        return answers;
    }
    let db_path = zcode_database_path(home);
    let stamp = zcode_database_stamp(&db_path);
    if stamp.is_empty() {
        return answers;
    }
    let mut cached = cache
        .stores
        .get(&db_path)
        .filter(|entry| entry.stamp == stamp)
        .cloned()
        .unwrap_or_else(|| ZcodeDbCacheEntry {
            stamp: stamp.clone(),
            rows: HashMap::new(),
            misses: HashSet::new(),
            supported: None,
        });
    if cached.supported != Some(false) {
        let wanted = session_ids
            .iter()
            .filter(|id| !cached.rows.contains_key(*id) && !cached.misses.contains(*id))
            .cloned()
            .collect::<Vec<_>>();
        if !wanted.is_empty()
            && let Some(read) = read_rows(&db_path, &wanted)
        {
            cached.supported = Some(read.supported);
            for (id, row) in read.rows {
                cached.rows.insert(id, row);
            }
            for id in read.misses {
                cached.misses.insert(id);
            }
        }
    }
    cache.stores.insert(db_path, cached.clone());
    for session_id in session_ids {
        let Some(row) = cached.rows.get(&session_id) else {
            continue;
        };
        let has_title = !row.title.is_empty();
        let has_parent = !row.parent_session_id.is_empty();
        if !has_title && !has_parent {
            continue;
        }
        answers.insert(
            session_id,
            TitleAnswer {
                title: has_title.then(|| row.title.clone()),
                preserve_title: true,
                parent_session_id: has_parent.then(|| row.parent_session_id.clone()),
                ..TitleAnswer::default()
            },
        );
    }
    answers
}

fn resolve_zcode_titles(
    session_ids: &[String],
    home: &Path,
    cache: &mut ZcodeTitleCache,
) -> HashMap<String, TitleAnswer> {
    resolve_zcode_titles_with_reader(session_ids, home, cache, read_zcode_session_rows)
}

#[derive(Clone, Copy)]
struct OpencodeShape {
    session_table: &'static str,
    message_table: &'static str,
    role: &'static str,
    content_in_row: bool,
}

fn opencode_shapes(db: &Connection) -> Vec<OpencodeShape> {
    let mut shapes = Vec::new();
    if table_columns(db, "session_v2").contains("id") {
        shapes.push(OpencodeShape {
            session_table: "session_v2",
            message_table: "session_message",
            role: "type",
            content_in_row: true,
        });
    }
    if table_columns(db, "session").contains("id") {
        shapes.push(OpencodeShape {
            session_table: "session",
            message_table: "message",
            role: "json_extract(data,'$.role')",
            content_in_row: false,
        });
    }
    shapes
}

#[derive(Clone, Debug, PartialEq)]
enum OpencodeSqlScalar {
    Null,
    Number(f64),
    Text(String),
    Blob(Vec<u8>),
}

fn opencode_scalar(row: &rusqlite::Row<'_>, index: usize) -> Result<OpencodeSqlScalar, String> {
    let value = row.get_ref(index).map_err(|error| error.to_string())?;
    match value {
        ValueRef::Null => Ok(OpencodeSqlScalar::Null),
        // node:sqlite materializes integers as JS numbers only while they are
        // safe integers; outside that range the row read itself is transient.
        ValueRef::Integer(value) if value.unsigned_abs() > 9_007_199_254_740_991 => Err(
            String::from("sqlite integer outside the JS safe-integer range"),
        ),
        ValueRef::Integer(value) => Ok(OpencodeSqlScalar::Number(value as f64)),
        ValueRef::Real(value) => Ok(OpencodeSqlScalar::Number(value)),
        ValueRef::Text(bytes) => Ok(OpencodeSqlScalar::Text(
            String::from_utf8_lossy(bytes).into_owned(),
        )),
        ValueRef::Blob(bytes) => Ok(OpencodeSqlScalar::Blob(bytes.to_vec())),
    }
}

fn opencode_scalar_truthy(value: &OpencodeSqlScalar) -> bool {
    match value {
        OpencodeSqlScalar::Null => false,
        OpencodeSqlScalar::Number(number) => *number != 0.0 && !number.is_nan(),
        OpencodeSqlScalar::Text(text) => !text.is_empty(),
        // node:sqlite exposes a blob as Uint8Array, which is truthy even when empty.
        OpencodeSqlScalar::Blob(_) => true,
    }
}

fn opencode_scalar_string(value: &OpencodeSqlScalar) -> String {
    match value {
        OpencodeSqlScalar::Null => String::from("null"),
        OpencodeSqlScalar::Number(number) => jssemantics::number_to_string(*number),
        OpencodeSqlScalar::Text(text) => text.clone(),
        OpencodeSqlScalar::Blob(bytes) => bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(","),
    }
}

fn opencode_scalar_string_or_empty(value: &OpencodeSqlScalar) -> String {
    if opencode_scalar_truthy(value) {
        opencode_scalar_string(value)
    } else {
        String::new()
    }
}

fn opencode_scalar_number(value: &OpencodeSqlScalar) -> f64 {
    match value {
        OpencodeSqlScalar::Null => 0.0,
        OpencodeSqlScalar::Number(number) => *number,
        OpencodeSqlScalar::Text(text) => jssemantics::string_to_number(text),
        OpencodeSqlScalar::Blob(bytes) => match bytes.len() {
            0 => 0.0,
            1 => f64::from(bytes[0]),
            _ => f64::NAN,
        },
    }
}

fn opencode_iso_from_ms(value: &OpencodeSqlScalar) -> String {
    let ms = opencode_scalar_number(value);
    if !ms.is_finite() || ms <= 0.0 || ms > 8_640_000_000_000_000.0 {
        return String::new();
    }
    crate::archivehelpers::iso_string(ms.trunc() as i64)
}

fn opencode_resolve_data_dir(home: &Path, env: &HashMap<String, String>) -> PathBuf {
    if let Some(xdg) = env.get("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(xdg).join("opencode");
    }
    let base = env
        .get("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| env.get("USERPROFILE").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| home.to_path_buf());
    base.join(".local").join("share").join("opencode")
}

fn is_opencode_db_filename(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".db") else {
        return false;
    };
    if stem == "opencode" {
        return true;
    }
    let Some(channel) = stem.strip_prefix("opencode-") else {
        return false;
    };
    !channel.is_empty()
        && channel
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-')
}

fn discover_opencode_db_paths(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let override_path = env
        .get("OPENCODE_DB")
        .map(|value| trim_ecma_whitespace(value))
        .unwrap_or("");
    if !override_path.is_empty()
        && std::fs::metadata(override_path)
            .map(|metadata| metadata.is_file())
            .unwrap_or(false)
    {
        return vec![PathBuf::from(override_path)];
    }
    let data_dir = opencode_resolve_data_dir(home, env);
    let Ok(entries) = std::fs::read_dir(&data_dir) else {
        return Vec::new();
    };
    let mut names = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| is_opencode_db_filename(name))
        .collect::<Vec<_>>();
    names.sort();
    names.into_iter().map(|name| data_dir.join(name)).collect()
}

fn discover_opencode_db_paths_with_scope(
    home: &Path,
    env: &HashMap<String, String>,
    use_env_roots: bool,
) -> Vec<PathBuf> {
    if use_env_roots {
        return discover_opencode_db_paths(home, env);
    }
    let mut scoped = env.clone();
    let home_text = home.to_string_lossy().into_owned();
    scoped.insert(String::from("OPENCODE_DB"), String::new());
    scoped.insert(
        String::from("XDG_DATA_HOME"),
        home.join(".local")
            .join("share")
            .to_string_lossy()
            .into_owned(),
    );
    scoped.insert(String::from("HOME"), home_text.clone());
    scoped.insert(String::from("USERPROFILE"), home_text);
    discover_opencode_db_paths(home, &scoped)
}

fn open_opencode_db(path: &Path) -> Option<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.execute_batch("PRAGMA busy_timeout = 250").ok()?;
    Some(db)
}

fn read_opencode_message_activity(
    db: &Connection,
    shape: &OpencodeShape,
    ids: &[String],
) -> Result<HashMap<String, OpencodeSqlScalar>, String> {
    let mut out = HashMap::new();
    let columns = table_columns(db, shape.message_table);
    if !columns.contains("session_id")
        || !columns.contains("data")
        || (shape.content_in_row && !columns.contains("type"))
    {
        return Ok(out);
    }
    let json_created =
        "CASE WHEN json_valid(data) THEN CAST(json_extract(data,'$.time.created') AS INTEGER) END";
    let fallback = if columns.contains("time_created") {
        "time_created"
    } else {
        "NULL"
    };
    let created_ms = format!("CAST(COALESCE({json_created}, {fallback}) AS INTEGER)");
    let activity_filter = if shape.content_in_row {
        "AND type NOT IN ('model-switched', 'agent-switched', 'location-switched')"
    } else {
        ""
    };
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT session_id AS sessionId, MAX({created_ms}) AS lastMessageMs \
         FROM {} WHERE session_id IN ({placeholders}) {activity_filter} GROUP BY session_id",
        shape.message_table
    );
    let mut statement = db.prepare(&sql).map_err(|error| error.to_string())?;
    let params = ids
        .iter()
        .map(|id| rusqlite::types::Value::Text(id.clone()))
        .collect::<Vec<_>>();
    let mut rows = statement
        .query(rusqlite::params_from_iter(params))
        .map_err(|error| error.to_string())?;
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let session_id = opencode_scalar(row, 0)?;
        let last_message = opencode_scalar(row, 1)?;
        out.insert(opencode_scalar_string(&session_id), last_message);
    }
    Ok(out)
}

/// JS `readMessageActivity` (second query): each session's newest conversation
/// boundary decides whether its turn has ended. v2's durable `seq`, not the
/// clock, orders conversation; only a pause to run tools leaves a turn open.
fn read_opencode_turn_ended(
    db: &Connection,
    shape: &OpencodeShape,
    ids: &[String],
) -> Result<HashMap<String, bool>, String> {
    let mut out = HashMap::new();
    let columns = table_columns(db, shape.message_table);
    if !columns.contains("session_id")
        || !columns.contains("data")
        || (shape.content_in_row && !columns.contains("type"))
    {
        return Ok(out);
    }
    let json_created =
        "CASE WHEN json_valid(data) THEN CAST(json_extract(data,'$.time.created') AS INTEGER) END";
    let fallback = if columns.contains("time_created") {
        "time_created"
    } else {
        "NULL"
    };
    let created_ms = format!("CAST(COALESCE({json_created}, {fallback}) AS INTEGER)");
    let order_id = if columns.contains("id") {
        "id"
    } else {
        "rowid"
    };
    let order = if shape.content_in_row && columns.contains("seq") {
        String::from("seq DESC")
    } else {
        format!("{created_ms} DESC, {order_id} DESC")
    };
    let boundary_filter = if shape.content_in_row {
        "AND (type IN ('user', 'assistant', 'idle') OR (type = 'compaction' AND json_extract(data,'$.status') = 'running'))"
    } else {
        ""
    };
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT sessionId, role, finish FROM ( \
           SELECT session_id AS sessionId, \
                  {role} AS role, \
                  json_extract(data,'$.finish') AS finish, \
                  ROW_NUMBER() OVER (PARTITION BY session_id ORDER BY {order}) AS rank \
           FROM {table} \
           WHERE session_id IN ({placeholders}) \
             AND json_valid(data) \
             {boundary_filter} \
         ) WHERE rank = 1",
        role = shape.role,
        table = shape.message_table,
    );
    let mut statement = db.prepare(&sql).map_err(|error| error.to_string())?;
    let params = ids
        .iter()
        .map(|id| rusqlite::types::Value::Text(id.clone()))
        .collect::<Vec<_>>();
    let mut rows = statement
        .query(rusqlite::params_from_iter(params))
        .map_err(|error| error.to_string())?;
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let session_id = opencode_scalar_string(&opencode_scalar(row, 0)?);
        let role = opencode_scalar_string_or_empty(&opencode_scalar(row, 1)?);
        let finish = opencode_scalar_string_or_empty(&opencode_scalar(row, 2)?);
        match role.as_str() {
            "assistant" => {
                // A missing finish is an active v2 assistant; older stores may
                // never have recorded the field, so their state stays unknown.
                if finish.is_empty() {
                    if shape.content_in_row {
                        out.insert(session_id, false);
                    }
                    continue;
                }
                out.insert(session_id, finish != "tool-calls");
            }
            "user" => {
                out.insert(session_id, false);
            }
            "compaction" if shape.content_in_row => {
                out.insert(session_id, false);
            }
            "idle" => {
                out.insert(session_id, true);
            }
            _ => {}
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, Default)]
struct OpencodeSessionMeta {
    started_at: String,
    last_used_at: String,
    title: String,
    project_path: Option<String>,
    turn_ended: Option<bool>,
}

fn read_opencode_session_rows(
    db: &Connection,
    shape: &OpencodeShape,
    ids: &[String],
    activity: &HashMap<String, OpencodeSqlScalar>,
    turn_ended: &HashMap<String, bool>,
) -> Result<Vec<(String, OpencodeSessionMeta)>, String> {
    let columns = table_columns(db, shape.session_table);
    let title = if columns.contains("title") {
        "COALESCE(title,'')"
    } else {
        "''"
    };
    let directory = if columns.contains("directory") {
        "COALESCE(directory,'')"
    } else {
        "''"
    };
    let created = if columns.contains("time_created") {
        "time_created"
    } else {
        "NULL"
    };
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT id, {title} AS title, {directory} AS directory, {created} AS created \
         FROM {} WHERE id IN ({placeholders})",
        shape.session_table
    );
    let mut statement = db.prepare(&sql).map_err(|error| error.to_string())?;
    let params = ids
        .iter()
        .map(|id| rusqlite::types::Value::Text(id.clone()))
        .collect::<Vec<_>>();
    let mut rows = statement
        .query(rusqlite::params_from_iter(params))
        .map_err(|error| error.to_string())?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let id = opencode_scalar(row, 0)?;
        let title_value = opencode_scalar(row, 1)?;
        let directory_value = opencode_scalar(row, 2)?;
        let created_value = opencode_scalar(row, 3)?;
        let id = opencode_scalar_string(&id);
        let started_at = opencode_iso_from_ms(&created_value);
        let message_last = activity
            .get(&id)
            .map(opencode_iso_from_ms)
            .unwrap_or_default();
        let last_used_at = if message_last.is_empty() {
            started_at.clone()
        } else {
            message_last
        };
        let title =
            trim_ecma_whitespace(&opencode_scalar_string_or_empty(&title_value)).to_string();
        let project_path = opencode_scalar_truthy(&directory_value)
            .then(|| opencode_scalar_string(&directory_value));
        let turn_ended_state = turn_ended.get(&id).copied();
        out.push((
            id,
            OpencodeSessionMeta {
                started_at,
                last_used_at,
                title,
                project_path,
                turn_ended: turn_ended_state,
            },
        ));
    }
    Ok(out)
}

fn read_opencode_session_meta(
    session_ids: &[String],
    db_paths: &[PathBuf],
) -> HashMap<String, OpencodeSessionMeta> {
    let mut out = HashMap::new();
    if session_ids.is_empty() {
        return out;
    }
    for db_path in db_paths {
        let Some(db) = open_opencode_db(db_path) else {
            continue;
        };
        for shape in opencode_shapes(&db) {
            let missing = session_ids
                .iter()
                .filter(|id| !out.contains_key(*id))
                .cloned()
                .collect::<Vec<_>>();
            if missing.is_empty() {
                break;
            }
            let rows = (|| {
                let activity = read_opencode_message_activity(&db, &shape, &missing)?;
                let turn_ended = read_opencode_turn_ended(&db, &shape, &missing)?;
                read_opencode_session_rows(&db, &shape, &missing, &activity, &turn_ended)
            })();
            let Ok(rows) = rows else {
                // The JS adapter's db-wide catch abandons the remaining shapes in
                // this database, but never blocks the next candidate database.
                break;
            };
            for (id, meta) in rows {
                out.entry(id).or_insert(meta);
            }
        }
    }
    out
}

fn resolve_opencode_titles_for_paths(
    session_ids: &[String],
    db_paths: &[PathBuf],
    project_context: CatalogProjectContext<'_>,
) -> HashMap<String, TitleAnswer> {
    let mut out = HashMap::new();
    for (session_id, meta) in read_opencode_session_meta(session_ids, db_paths) {
        let project = if project_context.resolve_projects {
            meta.project_path
                .as_deref()
                .and_then(|path| path_project_identity(path, project_context.data_dir))
        } else {
            None
        };
        let has_answer = !meta.started_at.is_empty()
            || !meta.last_used_at.is_empty()
            || !meta.title.is_empty()
            || project.is_some();
        if !has_answer {
            continue;
        }
        out.insert(
            session_id,
            TitleAnswer {
                title: (!meta.title.is_empty()).then_some(meta.title),
                preserve_title: true,
                project,
                started_at: (!meta.started_at.is_empty()).then_some(meta.started_at),
                last_used_at: (!meta.last_used_at.is_empty()).then_some(meta.last_used_at),
                // Forwarded in both directions: `false` is evidence of an active
                // turn and clears a `true` from an earlier tick.
                turn_ended: meta.turn_ended,
                turn_state_authoritative: true,
                ..TitleAnswer::default()
            },
        );
    }
    out
}

fn resolve_opencode_titles_with_env_roots(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    project_context: CatalogProjectContext<'_>,
    use_env_roots: bool,
) -> HashMap<String, TitleAnswer> {
    let paths = discover_opencode_db_paths_with_scope(home, env, use_env_roots);
    resolve_opencode_titles_for_paths(session_ids, &paths, project_context)
}

fn grok_sessions_root(home: &Path, env: &HashMap<String, String>) -> PathBuf {
    let explicit = env
        .get("GROK_HOME")
        .map(|value| trim_ecma_whitespace(value))
        .unwrap_or("");
    if explicit.is_empty() {
        home.join(".grok").join("sessions")
    } else {
        PathBuf::from(explicit).join("sessions")
    }
}

fn absolute_lexical(path: &Path) -> PathBuf {
    let input = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in input.components() {
        match component {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                out.push(component.as_os_str());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn grok_sessions_root_from_scan_path(scan_path: &str) -> PathBuf {
    let resolved = absolute_lexical(Path::new(scan_path));
    if resolved.join("sessions").exists() {
        return resolved.join("sessions");
    }
    for ancestor in resolved.ancestors() {
        if ancestor
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("sessions"))
        {
            return ancestor.to_path_buf();
        }
    }
    resolved.join("sessions")
}

fn canonical_grok_root(root: &Path) -> PathBuf {
    let resolved = absolute_lexical(root);
    std::fs::canonicalize(&resolved).unwrap_or(resolved)
}

fn collect_grok_summary_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(workspaces) = std::fs::read_dir(root) else {
        return out;
    };
    for workspace in workspaces.flatten() {
        if !workspace
            .file_type()
            .is_ok_and(|file_type| file_type.is_dir())
        {
            continue;
        }
        let workspace_path = workspace.path();
        let Ok(sessions) = std::fs::read_dir(&workspace_path) else {
            continue;
        };
        for session in sessions.flatten() {
            if !session
                .file_type()
                .is_ok_and(|file_type| file_type.is_dir())
            {
                continue;
            }
            let session_id = session.file_name().to_string_lossy().into_owned();
            out.push((
                session_id,
                workspace_path
                    .join(session.file_name())
                    .join("summary.json"),
            ));
        }
    }
    out
}

fn read_grok_summary(path: &Path) -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| value.as_object().cloned())
}

fn iso_days_time_local_ms(days: i64, time_ms: i64) -> Option<i64> {
    let total_days = days + time_ms.div_euclid(86_400_000);
    let remainder = time_ms.rem_euclid(86_400_000);
    let (year, month, day) = crate::archivehelpers::civil_from_days(total_days);
    if !(-9999..=9999).contains(&year) {
        return None;
    }
    let hour = remainder / 3_600_000;
    let minute = remainder % 3_600_000 / 60_000;
    let second = remainder % 60_000 / 1_000;
    let millisecond = remainder % 1_000;
    let datetime = jiff::civil::DateTime::new(
        year as i16,
        month as i8,
        day as i8,
        hour as i8,
        minute as i8,
        second as i8,
        millisecond as i32,
    )
    .ok()?;
    let zoned = datetime.to_zoned(jiff::tz::TimeZone::system()).ok()?;
    Some(zoned.timestamp().as_millisecond())
}

fn grok_digits(text: &str, position: usize, count: usize) -> Option<i64> {
    let part = text.get(position..position + count)?;
    if !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

fn grok_iso_year(text: &str) -> Option<(i64, usize)> {
    let bytes = text.as_bytes();
    if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        let year = grok_digits(text, 1, 6)?;
        return Some((if bytes[0] == b'-' { -year } else { year }, 7));
    }
    Some((grok_digits(text, 0, 4)?, 4))
}

fn parse_grok_iso_date_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let (year, mut index) = grok_iso_year(text)?;
    let mut month = 1;
    let mut day = 1;
    if index < bytes.len() {
        if bytes.get(index) != Some(&b'-') {
            return None;
        }
        month = grok_digits(text, index + 1, 2)?;
        index += 3;
        if index < bytes.len() {
            if bytes.get(index) != Some(&b'-') {
                return None;
            }
            day = grok_digits(text, index + 1, 2)?;
            index += 3;
        }
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = crate::archivehelpers::days_from_civil(year, month, day);
    if index == bytes.len() {
        return Some(days * 86_400_000);
    }
    if !matches!(bytes.get(index), Some(b'T') | Some(b't') | Some(b' ')) {
        return None;
    }
    index += 1;
    let hour = grok_digits(text, index, 2)?;
    index += 2;
    if bytes.get(index) != Some(&b':') {
        return None;
    }
    let minute = grok_digits(text, index + 1, 2)?;
    index += 3;
    if minute > 59 {
        return None;
    }
    let mut second = 0;
    let mut millisecond = 0;
    if bytes.get(index) == Some(&b':') {
        second = grok_digits(text, index + 1, 2)?;
        index += 3;
        if second > 59 {
            return None;
        }
        if bytes.get(index) == Some(&b'.') {
            let start = index + 1;
            let mut end = start;
            while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                end += 1;
            }
            if end == start {
                return None;
            }
            let digits = &text[start..end];
            let mut scaled = digits[..digits.len().min(3)].to_string();
            while scaled.len() < 3 {
                scaled.push('0');
            }
            millisecond = scaled.parse::<i64>().ok()?;
            index = end;
        }
    }
    if hour > 24 || (hour == 24 && (minute != 0 || second != 0 || millisecond != 0)) {
        return None;
    }
    let time_ms = (hour * 3_600 + minute * 60 + second) * 1_000 + millisecond;
    match bytes.get(index) {
        None => iso_days_time_local_ms(days, time_ms),
        Some(b'Z') | Some(b'z') if index + 1 == bytes.len() => Some(days * 86_400_000 + time_ms),
        Some(sign @ (b'+' | b'-')) => {
            let offset_hour = grok_digits(text, index + 1, 2)?;
            let after_hour = index + 3;
            let (offset_minute, end) = if bytes.get(after_hour) == Some(&b':') {
                (grok_digits(text, after_hour + 1, 2)?, after_hour + 3)
            } else {
                (grok_digits(text, after_hour, 2)?, after_hour + 2)
            };
            if end != bytes.len() || offset_hour > 23 || offset_minute > 59 {
                return None;
            }
            let offset = (offset_hour * 60 + offset_minute) * 60_000;
            let signed = if *sign == b'+' { -offset } else { offset };
            Some(days * 86_400_000 + time_ms + signed)
        }
        _ => None,
    }
}

fn looks_like_grok_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        return bytes.len() > 7
            && text[1..7].bytes().all(|byte| byte.is_ascii_digit())
            && bytes.get(7) == Some(&b'-');
    }
    bytes.len() > 4
        && text[..4].bytes().all(|byte| byte.is_ascii_digit())
        && bytes.get(4) == Some(&b'-')
}

fn grok_date_parse_ms(text: &str) -> Option<i64> {
    let trimmed = trim_ecma_whitespace(text);
    if looks_like_grok_iso_date(trimmed)
        && (text == trimmed
            || trimmed
                .chars()
                .any(|character| matches!(character, 'T' | 't')))
    {
        let ms = parse_grok_iso_date_ms(text)?;
        return (ms.abs() <= 8_640_000_000_000_000).then_some(ms);
    }
    let ms = jssemantics::parse_lenient_date_ms(text)?;
    (ms.abs() <= 8_640_000_000_000_000).then_some(ms)
}

fn grok_timestamp(value: Option<&Value>) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    if trim_ecma_whitespace(text).is_empty() {
        return String::new();
    }
    grok_date_parse_ms(text)
        .map(crate::archivehelpers::iso_string)
        .unwrap_or_default()
}

fn grok_last_used_at(summary: &Map<String, Value>) -> String {
    let last_active = grok_timestamp(summary.get("last_active_at"));
    if !last_active.is_empty() {
        return last_active;
    }
    let updated = grok_timestamp(summary.get("updated_at"));
    if !updated.is_empty() {
        return updated;
    }
    grok_timestamp(summary.get("created_at"))
}

fn grok_inherited_extra_roots(env: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for entry in env
        .get("TOKSCALE_EXTRA_DIRS")
        .map(String::as_str)
        .unwrap_or("")
        .split(',')
    {
        let Some((client, path)) = entry.split_once(':') else {
            continue;
        };
        let path = trim_ecma_whitespace(path);
        if trim_ecma_whitespace(client) == "grok" && !path.is_empty() {
            roots.push(grok_sessions_root_from_scan_path(path));
        }
    }
    roots
}

fn grok_project(
    summary: &Map<String, Value>,
    resolve_projects: bool,
    data_dir: &Path,
) -> Option<(String, String)> {
    if !resolve_projects {
        return None;
    }
    let source = summary
        .get("source_workspace_dir")
        .and_then(Value::as_str)
        .map(trim_ecma_whitespace)
        .unwrap_or("");
    let path = if !source.is_empty() {
        source.to_string()
    } else {
        summary
            .get("info")
            .and_then(Value::as_object)
            .and_then(|info| info.get("cwd"))
            .filter(|value| jssemantics::truthy(value))
            .map(jssemantics::string_convert)
            .unwrap_or_default()
    };
    if path.is_empty() {
        return None;
    }
    path_project_identity(&path, data_dir)
}

fn resolve_grok_titles_with_env_roots(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    project_context: CatalogProjectContext<'_>,
    use_env_roots: bool,
) -> HashMap<String, TitleAnswer> {
    let mut answers = HashMap::new();
    let wanted = session_ids.iter().cloned().collect::<HashSet<_>>();
    if wanted.is_empty() {
        return answers;
    }
    let empty_env = HashMap::new();
    let effective_env = if use_env_roots { env } else { &empty_env };
    let mut roots = vec![grok_sessions_root(home, effective_env)];
    if use_env_roots {
        roots.extend(grok_inherited_extra_roots(effective_env));
    }
    let mut candidates_by_id = HashMap::<String, Vec<PathBuf>>::new();
    let mut visited = HashSet::new();
    for root in roots {
        let canonical = canonical_grok_root(&root);
        if !visited.insert(canonical.clone()) {
            continue;
        }
        for (session_id, summary_path) in collect_grok_summary_files(&canonical) {
            if !wanted.contains(&session_id) {
                continue;
            }
            let regular = std::fs::symlink_metadata(&summary_path)
                .map(|metadata| metadata.file_type().is_file())
                .unwrap_or(false);
            if regular {
                candidates_by_id
                    .entry(session_id)
                    .or_default()
                    .push(summary_path);
            }
        }
    }
    for (session_id, candidates) in candidates_by_id {
        if candidates.len() != 1 {
            continue;
        }
        let Some(summary) = read_grok_summary(&candidates[0]) else {
            continue;
        };
        let claimed = summary
            .get("info")
            .and_then(Value::as_object)
            .and_then(|info| info.get("id"))
            .and_then(Value::as_str)
            .map(trim_ecma_whitespace)
            .unwrap_or("");
        if !claimed.is_empty() && claimed != session_id {
            continue;
        }
        let started_at = grok_timestamp(summary.get("created_at"));
        let last_used_at = grok_last_used_at(&summary);
        let title = summary
            .get("generated_title")
            .and_then(Value::as_str)
            .map(zcode_clean_title)
            .unwrap_or_default();
        let latest_model = summary
            .get("current_model_id")
            .and_then(Value::as_str)
            .map(trim_ecma_whitespace)
            .filter(|model| !model.is_empty())
            .map(str::to_string);
        let project = grok_project(
            &summary,
            project_context.resolve_projects,
            project_context.data_dir,
        );
        if started_at.is_empty()
            && last_used_at.is_empty()
            && title.is_empty()
            && latest_model.is_none()
            && project.is_none()
        {
            continue;
        }
        answers.insert(
            session_id,
            TitleAnswer {
                title: (!title.is_empty()).then_some(title),
                preserve_title: true,
                project,
                started_at: (!started_at.is_empty()).then_some(started_at),
                last_used_at: (!last_used_at.is_empty()).then_some(last_used_at),
                latest_model: latest_model.map(Value::String),
                ..TitleAnswer::default()
            },
        );
    }
    answers
}

#[cfg(test)]
fn resolve_grok_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    project_context: CatalogProjectContext<'_>,
) -> HashMap<String, TitleAnswer> {
    resolve_grok_titles_with_env_roots(session_ids, home, env, project_context, true)
}

fn kimi_trimmed_string(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(trim_ecma_whitespace)
        .unwrap_or("")
        .to_string()
}

fn kimi_code_sessions_root(home: &Path, env: &HashMap<String, String>, use_env: bool) -> PathBuf {
    let configured = if use_env {
        env.get("KIMI_CODE_HOME").map(String::as_str).unwrap_or("")
    } else {
        ""
    };
    if trim_ecma_whitespace(configured).is_empty() {
        home.join(".kimi-code").join("sessions")
    } else {
        PathBuf::from(configured).join("sessions")
    }
}

fn kimi_work_runtime_suffix() -> PathBuf {
    ["daimon", "runtime", "kimi-code", "home", "sessions"]
        .iter()
        .collect()
}

fn kimi_work_share_suffix() -> PathBuf {
    ["kimi-desktop", "daimon-share"]
        .iter()
        .collect::<PathBuf>()
        .join(kimi_work_runtime_suffix())
}

fn kimi_work_share_root(app_data: &Path) -> PathBuf {
    let config_path = app_data.join("kimi-desktop/daimon-storage.json");
    let share_dir = std::fs::read_to_string(config_path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| {
            value
                .get("shareDir")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    if trim_ecma_whitespace(&share_dir).is_empty() {
        app_data.join(kimi_work_share_suffix())
    } else {
        PathBuf::from(share_dir).join(kimi_work_runtime_suffix())
    }
}

fn kimi_work_sessions_roots(
    home: &Path,
    platform: &str,
    env: &HashMap<String, String>,
    use_env: bool,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if platform == "darwin" {
        roots.push(
            home.join("Library/Application Support")
                .join(kimi_work_share_suffix()),
        );
    } else if platform == "win32" {
        roots.push(home.join("AppData/Roaming").join(kimi_work_share_suffix()));
        if use_env && let Some(app_data) = env.get("APPDATA").filter(|value| !value.is_empty()) {
            roots.push(kimi_work_share_root(Path::new(app_data)));
        }
    }
    let mut unique = Vec::new();
    for root in roots {
        if !unique.contains(&root) {
            unique.push(root);
        }
    }
    unique
}

fn read_kimi_state(path: &Path) -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| value.as_object().cloned())
}

fn find_kimi_state_files(roots: &[PathBuf], wanted: &HashSet<String>) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    for root in roots {
        if found.len() >= wanted.len() {
            break;
        }
        let Ok(workspaces) = std::fs::read_dir(root) else {
            continue;
        };
        'workspace: for workspace in workspaces.flatten() {
            if !workspace.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let workspace_path = workspace.path();
            let Ok(sessions) = std::fs::read_dir(&workspace_path) else {
                continue;
            };
            for session in sessions.flatten() {
                let session_id = session.file_name().to_string_lossy().into_owned();
                if !session.file_type().is_ok_and(|kind| kind.is_dir())
                    || !wanted.contains(&session_id)
                    || found.contains_key(&session_id)
                {
                    continue;
                }
                let state_path = workspace_path.join(session.file_name()).join("state.json");
                if std::fs::metadata(&state_path).is_ok_and(|meta| meta.is_file()) {
                    found.insert(session_id, state_path);
                }
                if found.len() >= wanted.len() {
                    break 'workspace;
                }
            }
        }
    }
    found
}

fn kimi_timestamp(value: Option<&Value>) -> String {
    let ms = match value {
        Some(Value::Number(number)) => {
            let ms = number.as_f64().unwrap_or(f64::NAN);
            if !ms.is_finite() || ms <= 0.0 || ms.abs() > 8_640_000_000_000_000.0 {
                return String::new();
            }
            ms as i64
        }
        Some(Value::String(text)) => match grok_date_parse_ms(text) {
            Some(ms) => ms,
            None => return String::new(),
        },
        _ => return String::new(),
    };
    crate::archivehelpers::iso_string(ms)
}

fn kimi_state_metadata(state: &Map<String, Value>) -> (String, String, String, String) {
    let project_path = [
        state.get("cwd"),
        state.get("workDir"),
        state.get("custom").and_then(|custom| custom.get("cwd")),
        state
            .get("custom")
            .and_then(|custom| custom.get("workspacePath")),
    ]
    .iter()
    .map(|value| kimi_trimmed_string(*value))
    .find(|value| !value.is_empty())
    .unwrap_or_default();
    let mut kind = kimi_trimmed_string(state.get("titleKind"));
    if kind.is_empty() && state.get("isCustomTitle") == Some(&Value::Bool(true)) {
        kind = String::from("custom");
    }
    let title = if matches!(kind.as_str(), "generated" | "custom") {
        state
            .get("title")
            .and_then(Value::as_str)
            .map(zcode_clean_title)
            .unwrap_or_default()
    } else {
        String::new()
    };
    (
        project_path,
        title,
        kimi_timestamp(state.get("createdAt")),
        kimi_timestamp(state.get("updatedAt")),
    )
}

fn resolve_kimi_titles_with_env_roots(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    project_context: CatalogProjectContext<'_>,
    use_env_roots: bool,
    platform: &str,
) -> HashMap<String, TitleAnswer> {
    let wanted = session_ids.iter().cloned().collect::<HashSet<_>>();
    let mut answers = HashMap::new();
    if wanted.is_empty() {
        return answers;
    }
    let mut roots = if use_env_roots {
        kimi_work_sessions_roots(home, platform, env, true)
    } else {
        Vec::new()
    };
    roots.push(kimi_code_sessions_root(home, env, use_env_roots));
    for (session_id, state_path) in find_kimi_state_files(&roots, &wanted) {
        let Some(state) = read_kimi_state(&state_path) else {
            continue;
        };
        let (project_path, title, started_at, last_used_at) = kimi_state_metadata(&state);
        let project = if project_context.resolve_projects && !project_path.is_empty() {
            path_project_identity(&project_path, project_context.data_dir)
        } else {
            None
        };
        if project.is_none() && title.is_empty() && started_at.is_empty() && last_used_at.is_empty()
        {
            continue;
        }
        answers.insert(
            session_id,
            TitleAnswer {
                title: (!title.is_empty()).then_some(title),
                preserve_title: true,
                project,
                started_at: (!started_at.is_empty()).then_some(started_at),
                last_used_at: (!last_used_at.is_empty()).then_some(last_used_at),
                ..TitleAnswer::default()
            },
        );
    }
    answers
}

fn resolve_dsh_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    dsh_cache: &mut crate::dshsession::DshSessionCache,
    project_context: CatalogProjectContext<'_>,
    metadata_now_ms: i64,
    use_env_roots: bool,
) -> HashMap<String, TitleAnswer> {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        _ => "linux",
    };
    let metadata = crate::dshsession::resolve_dsh_session_metadata(
        session_ids,
        home,
        env,
        dsh_cache,
        use_env_roots,
        platform,
    );
    let mut answers = HashMap::new();
    for (session_id, metadata) in metadata {
        let project = if project_context.resolve_projects {
            metadata
                .project_path
                .as_deref()
                .and_then(|path| path_project_identity(path, project_context.data_dir))
        } else {
            None
        };
        // JS reads the context pair only while the session is recent; an older
        // one states nothing, which must leave the row's last reading alone.
        let live = should_read_claude_context(
            jssemantics::parse_lenient_date_ms(if metadata.last_used_at.is_empty() {
                &metadata.started_at
            } else {
                &metadata.last_used_at
            }),
            metadata_now_ms,
        );
        let context = live.then_some((metadata.context_tokens, metadata.context_window));
        let turn_ended = metadata.turn_ended;
        let title = (!metadata.title.is_empty()).then_some(metadata.title);
        let started_at = (!metadata.started_at.is_empty()).then_some(metadata.started_at);
        let last_used_at = (!metadata.last_used_at.is_empty()).then_some(metadata.last_used_at);
        if project.is_none() && title.is_none() && started_at.is_none() && last_used_at.is_none() {
            continue;
        }
        answers.insert(
            session_id,
            TitleAnswer {
                title,
                preserve_title: true,
                project,
                started_at,
                last_used_at,
                // The turn boundary is reported for every session the resolver
                // answers, so an absent one clears an earlier reading.
                turn_ended,
                turn_state_authoritative: true,
                context,
                ..TitleAnswer::default()
            },
        );
    }
    answers
}

fn resolve_claude_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    state: &SessionTitleState,
    claude_cache: &mut ClaudeTitleCache,
    project_context: CatalogProjectContext<'_>,
    attributed: &HashSet<String>,
) -> HashMap<String, TitleAnswer> {
    let transcripts = claude_transcript_evidence_by_session(
        home,
        env,
        session_ids,
        claude_cache,
        project_context,
        attributed,
    );
    let (desktop_titles, desktop_complete) = claude_desktop_titles(home, env, session_ids);
    let (t3_titles, t3_invalidated) = read_t3_session_meta(session_ids, "claudeAgent", home, env);
    let mut out = HashMap::new();
    for session_id in session_ids {
        let key = format!("claude:{session_id}");
        let transcript_scan = transcripts.get(session_id);
        let prior_title = state.t3_titles.get(&key).cloned().flatten();
        let prior_source = state
            .catalog_title_sources
            .get(&key)
            .cloned()
            .unwrap_or_else(|| T3_TITLE_SOURCE.into());
        let transcript_title = transcript_scan
            .map(|scan| scan.title.clone())
            .filter(|title| !title.is_empty());
        let mut native = transcript_title.clone();
        let mut catalog_title = None;
        let mut catalog_source: Option<String> = None;
        if native.is_none() {
            if let Some(title) = desktop_titles.get(session_id) {
                native = Some(title.clone());
                catalog_title = Some(title.clone());
                catalog_source = Some(DESKTOP_TITLE_SOURCE.to_string());
            } else if !desktop_complete && prior_source == DESKTOP_TITLE_SOURCE {
                native = prior_title.clone();
                catalog_title = prior_title.clone();
                catalog_source = Some(DESKTOP_TITLE_SOURCE.to_string());
            } else if desktop_complete
                && prior_source == DESKTOP_TITLE_SOURCE
                && prior_title.is_some()
            {
                out.insert(
                    session_id.clone(),
                    finish_claude_answer(
                        TitleAnswer {
                            native_fallback: transcript_title
                                .clone()
                                .or_else(|| state.scan_title_fallbacks.get(&key).cloned()),
                            invalidated_catalog: prior_title.clone(),
                            ..TitleAnswer::default()
                        },
                        transcript_scan,
                    ),
                );
                continue;
            }
        }
        if let Some(title) = t3_titles.get(session_id) {
            out.insert(
                session_id.clone(),
                finish_claude_answer(
                    TitleAnswer {
                        title: Some(title.clone()),
                        native_fallback: native
                            .or_else(|| state.scan_title_fallbacks.get(&key).cloned()),
                        catalog_title: Some(title.clone()),
                        catalog_source: Some(T3_TITLE_SOURCE.to_string()),
                        ..TitleAnswer::default()
                    },
                    transcript_scan,
                ),
            );
        } else if (t3_invalidated.contains(session_id) && prior_source != DESKTOP_TITLE_SOURCE)
            || (prior_title.is_some()
                && prior_source == T3_TITLE_SOURCE
                && state.t3_titles.get(&key) == Some(&None))
        {
            out.insert(
                session_id.clone(),
                finish_claude_answer(
                    TitleAnswer {
                        native_fallback: native
                            .or_else(|| state.scan_title_fallbacks.get(&key).cloned()),
                        invalidated_catalog: prior_title.clone(),
                        ..TitleAnswer::default()
                    },
                    transcript_scan,
                ),
            );
        } else if prior_source == T3_TITLE_SOURCE && prior_title.is_some() {
            let title = prior_title.clone().unwrap();
            out.insert(
                session_id.clone(),
                finish_claude_answer(
                    TitleAnswer {
                        title: Some(title.clone()),
                        native_fallback: native
                            .or_else(|| state.scan_title_fallbacks.get(&key).cloned()),
                        catalog_title: Some(title),
                        catalog_source: Some(T3_TITLE_SOURCE.to_string()),
                        ..TitleAnswer::default()
                    },
                    transcript_scan,
                ),
            );
        } else if let Some(title) = native {
            out.insert(
                session_id.clone(),
                finish_claude_answer(
                    TitleAnswer {
                        title: Some(title.clone()),
                        native_fallback: Some(title.clone()),
                        catalog_title,
                        catalog_source,
                        ..TitleAnswer::default()
                    },
                    transcript_scan,
                ),
            );
        } else if transcript_scan.is_some() {
            out.insert(
                session_id.clone(),
                finish_claude_answer(TitleAnswer::default(), transcript_scan),
            );
        }
    }
    for session_id in session_ids {
        if transcripts.contains_key(session_id) {
            continue;
        }
        let Some(retained) = claude_cache.evidence_by_session.get(session_id).cloned() else {
            continue;
        };
        let has_retained_evidence = retained.turn_ended.is_some()
            || retained.latest_model.is_some()
            || retained.reasoning_effort.is_some()
            || retained.prompt_cache.is_some()
            || retained.context_observed;
        if !has_retained_evidence {
            continue;
        }
        // A missing transcript states nothing. The last transcript reading is
        // therefore only a fill for an absent row boundary, never an override of
        // scan-native evidence; a T3 title answer contributes no evidence of its own.
        let answer = out.entry(session_id.clone()).or_default();
        if let Some(ended) = retained.turn_ended {
            answer.turn_ended = Some(ended);
        }
        if answer.latest_model.is_none() {
            answer.latest_model = retained.latest_model;
        }
        if answer.reasoning_effort.is_none() {
            answer.reasoning_effort = retained.reasoning_effort;
        }
        if answer.prompt_cache.is_none() {
            answer.prompt_cache = retained.prompt_cache;
        }
        if answer.context.is_none() && retained.context_observed {
            answer.context = Some((retained.context_tokens, retained.context_window));
        }
    }
    out
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

fn clean_codex_title(value: &str) -> String {
    let mut text = String::new();
    let mut rest = value;
    loop {
        let Some(start) = find_ascii_case_insensitive(rest, "[@") else {
            text.push_str(rest);
            break;
        };
        text.push_str(&rest[..start]);
        let after_start = &rest[start..];
        if let Some(end) = find_ascii_case_insensitive(after_start, "](file://")
            && let Some(close) = after_start[end + 2..].find(')')
        {
            text.push(' ');
            rest = &after_start[end + 2 + close + 1..];
            continue;
        }
        text.push_str(after_start);
        break;
    }
    const LODI_SUFFIX: &str = "use the available lody mcp tools when relevant";
    if let Some(index) = find_ascii_case_insensitive(&text, LODI_SUFFIX)
        && index > 0
        && text[..index]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        text = text[..index]
            .trim_end_matches(char::is_whitespace)
            .to_string();
    }
    let cleaned = clean_text(&text);
    if cleaned.chars().count() <= TITLE_MAX_CODE_POINTS {
        cleaned
    } else {
        truncate_title(&cleaned, TITLE_MAX_CODE_POINTS, true)
    }
}

fn versioned_db_files(dir: &Path) -> Vec<PathBuf> {
    let mut entries = Vec::new();
    if let Ok(files) = std::fs::read_dir(dir) {
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().to_string();
            if let Some(version) = name
                .strip_prefix("state_")
                .and_then(|rest| rest.strip_suffix(".sqlite"))
                .and_then(|digits| digits.parse::<u64>().ok())
            {
                entries.push((version, file.path()));
            }
        }
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    entries.into_iter().map(|(_, path)| path).collect()
}

fn codex_home(home: &Path, env: &HashMap<String, String>) -> PathBuf {
    let configured = env
        .get("CODEX_HOME")
        .map(|value| value.trim())
        .unwrap_or("");
    if configured.is_empty() {
        home.join(".codex")
    } else {
        PathBuf::from(configured)
    }
}

fn codex_homes(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut homes = vec![codex_home(home, env)];
    if let Some(extra) = env.get("TOKSCALE_EXTRA_DIRS") {
        for entry in extra.split(',') {
            let Some((client, dir)) = entry.split_once(':') else {
                continue;
            };
            if client.trim() == "codex" && !dir.trim().is_empty() {
                let path = expand_home_path(dir.trim(), home);
                if !homes.contains(&path) {
                    homes.push(path);
                }
            }
        }
    }
    homes
}

pub(crate) fn codex_db_paths(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in codex_homes(home, env) {
        for path in versioned_db_files(&root)
            .into_iter()
            .chain(versioned_db_files(&root.join("sqlite")))
        {
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

#[derive(Default, Clone)]
pub(crate) struct CodexCatalogRow {
    pub(crate) title: String,
    pub(crate) generated: bool,
    pub(crate) latest_model: Option<Value>,
    pub(crate) reasoning_effort: Option<Value>,
    pub(crate) session_kind: Option<&'static str>,
}

/// JS `isBackgroundReview`: a thread the user did not open is a guardian
/// review, named either by `thread_source` or by the serialized `source`.
fn is_codex_background_review(thread_source: &str, source: &str) -> bool {
    let thread_source = clean_text(thread_source).to_lowercase();
    if thread_source == "user" {
        return false;
    }
    if thread_source == "guardian_review" {
        return true;
    }
    static GUARDIAN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    GUARDIAN
        .get_or_init(|| {
            regex::Regex::new(r#"(?i)"other"\s*:\s*"guardian""#).expect("guardian source pattern")
        })
        .is_match(source)
}

pub(crate) fn read_codex_catalog(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
) -> HashMap<String, CodexCatalogRow> {
    let mut candidates = HashMap::new();
    let mut all_candidates = Vec::new();
    for id in session_ids {
        let list = thread_id_candidates(id);
        for candidate in &list {
            if !all_candidates.contains(candidate) {
                all_candidates.push(candidate.clone());
            }
        }
        candidates.insert(id.clone(), list);
    }
    let mut by_thread = HashMap::<String, CodexCatalogRow>::new();
    for path in codex_db_paths(home, env) {
        if !path.is_file() {
            continue;
        }
        let Some(db) = open_readonly(&path) else {
            continue;
        };
        let columns = table_columns(&db, "threads");
        if !columns.contains("id") {
            continue;
        }
        let select = |name: &str| {
            if columns.contains(name) {
                format!("COALESCE({name}, '') AS {name}")
            } else {
                format!("'' AS {name}")
            }
        };
        for chunk in all_candidates.chunks(400) {
            let chunk = chunk
                .iter()
                .filter(|id| !by_thread.contains_key(*id))
                .collect::<Vec<_>>();
            if chunk.is_empty() {
                continue;
            }
            let sql = format!(
                "SELECT id, {}, {}, {}, {}, {}, {} FROM threads WHERE id IN ({})",
                select("name"),
                select("title"),
                select("thread_source"),
                select("source"),
                select("model"),
                select("reasoning_effort"),
                chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",")
            );
            let Ok(mut statement) = db.prepare(&sql) else {
                continue;
            };
            let params = chunk.iter().map(|value| value.as_str()).collect::<Vec<_>>();
            let Ok(rows) = statement.query_map(rusqlite::params_from_iter(params), |row| {
                Ok((
                    row.get::<_, String>(0).unwrap_or_default(),
                    row.get::<_, String>(1).unwrap_or_default(),
                    row.get::<_, String>(2).unwrap_or_default(),
                    row.get::<_, String>(3).unwrap_or_default(),
                    row.get::<_, String>(4).unwrap_or_default(),
                    row.get::<_, String>(5).unwrap_or_default(),
                    row.get::<_, String>(6).unwrap_or_default(),
                ))
            }) else {
                continue;
            };
            for row in rows.flatten() {
                if by_thread.contains_key(&row.0) {
                    continue;
                }
                if is_codex_background_review(&row.3, &row.4) {
                    // A review thread carries no title or model of its own; the
                    // row only classifies the session (JS `sessionKind`).
                    by_thread.insert(
                        row.0,
                        CodexCatalogRow {
                            title: String::new(),
                            generated: false,
                            latest_model: None,
                            reasoning_effort: None,
                            session_kind: Some("background-review"),
                        },
                    );
                    continue;
                }
                let name = clean_codex_title(&row.1);
                let fallback = clean_codex_title(&row.2);
                let title = if name.is_empty() {
                    fallback
                } else {
                    name.clone()
                };
                let latest_model = usage_rs::port::normalize_latest_model(Some(vec![
                    Value::String(row.5.clone()),
                    Value::String(String::from("codex")),
                ]))
                .expect("latest model normalization is total");
                let reasoning_effort = usage_rs::sessionlive_port::normalize_reasoning_effort(
                    Value::String(row.6.clone()),
                )
                .expect("reasoning effort normalization is total");
                if !title.is_empty() || !latest_model.is_null() || !reasoning_effort.is_null() {
                    by_thread.insert(
                        row.0,
                        CodexCatalogRow {
                            title,
                            generated: !name.is_empty(),
                            latest_model: (!latest_model.is_null()).then_some(latest_model),
                            reasoning_effort: (!reasoning_effort.is_null())
                                .then_some(reasoning_effort),
                            session_kind: None,
                        },
                    );
                }
            }
        }
    }
    let mut out = HashMap::new();
    for (session_id, ids) in candidates {
        if let Some(row) = ids.iter().find_map(|id| by_thread.get(id)) {
            out.insert(session_id, row.clone());
        }
    }
    out
}

fn resolve_codex_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    cache: &mut CodexTitleCache,
    periods: &Map<String, Value>,
    metadata_now_ms: i64,
    project_context: CatalogProjectContext<'_>,
) -> HashMap<String, TitleAnswer> {
    let catalog = read_codex_catalog(session_ids, home, env);
    let files = codex_files_for_session_ids(session_ids, home, env);
    let attributed = sessions_with_project(periods, "codex");
    let mut file_metadata = HashMap::new();
    for session_id in session_ids {
        let Some(path) = files.get(session_id) else {
            continue;
        };
        let resolve_project = project_context.resolve_projects && !attributed.contains(session_id);
        file_metadata.insert(
            session_id.clone(),
            codex_file_metadata(
                session_id,
                path,
                cache,
                resolve_project,
                project_context.data_dir,
            ),
        );
    }
    let mut scans = HashMap::<String, CodexTranscriptEvidence>::new();
    for session_id in session_ids {
        let Some(path) = files.get(session_id) else {
            continue;
        };
        let Some(metadata) = file_metadata.get(session_id) else {
            continue;
        };
        if !codex_file_metadata_is_recent(metadata, metadata_now_ms) {
            continue;
        }
        if let Some(evidence) = scan_codex_transcript_evidence(path, cache) {
            cache
                .evidence_by_session
                .insert(session_id.clone(), evidence.clone());
            scans.insert(session_id.clone(), evidence);
        }
    }
    let t3_ids = session_ids
        .iter()
        .filter(|id| !catalog.get(*id).is_some_and(|row| row.generated))
        .cloned()
        .collect::<Vec<_>>();
    let (t3_titles, _) = read_t3_session_meta(&t3_ids, "codex", home, env);
    let mut out = HashMap::new();
    for session_id in session_ids {
        let catalog_row = catalog.get(session_id);
        let catalog_title = catalog_row
            .map(|row| row.title.clone())
            .filter(|title| !title.is_empty());
        let mut answer = TitleAnswer::default();
        if let Some(row) = catalog_row
            && row.generated
        {
            answer.title = Some(row.title.clone());
            answer.native_fallback = Some(row.title.clone());
        } else if let Some(title) = t3_titles.get(session_id) {
            answer.title = Some(title.clone());
            answer.native_fallback = catalog_title;
        } else if let Some(title) = catalog_title {
            answer.title = Some(title.clone());
            answer.native_fallback = Some(title);
        }

        let path = files.get(session_id);
        let file_meta = file_metadata.get(session_id);
        let recent = file_meta
            .map(|metadata| codex_file_metadata_is_recent(metadata, metadata_now_ms))
            .unwrap_or(false);
        let scan = scans.get(session_id);
        let retained = cache.evidence_by_session.get(session_id);
        let use_retained = path.is_none() || (recent && scan.is_none());
        // Transcript evidence wins even when it is authoritative null. When the
        // transcript cannot currently be read, retained transcript evidence wins
        // over the persistent catalog setting for the same reason.
        let transcript_or_retained = |field: fn(&CodexTranscriptEvidence) -> &Option<Value>| {
            scan.and_then(|evidence| field(evidence).as_ref())
                .or_else(|| {
                    if use_retained {
                        retained.and_then(|evidence| field(evidence).as_ref())
                    } else {
                        None
                    }
                })
                .cloned()
        };
        answer.session_kind = catalog_row.and_then(|row| row.session_kind);
        answer.latest_model = transcript_or_retained(|evidence| &evidence.latest_model)
            .or_else(|| catalog_row.and_then(|row| row.latest_model.clone()));
        answer.reasoning_effort = transcript_or_retained(|evidence| &evidence.reasoning_effort)
            .or_else(|| catalog_row.and_then(|row| row.reasoning_effort.clone()));
        answer.turn_ended = scan.and_then(|evidence| evidence.turn_ended).or_else(|| {
            if use_retained {
                retained.and_then(|evidence| evidence.turn_ended)
            } else {
                None
            }
        });
        answer.waiting_for_input = scan
            .and_then(|evidence| evidence.waiting_for_input)
            .or_else(|| {
                if use_retained {
                    retained.and_then(|evidence| evidence.waiting_for_input)
                } else {
                    None
                }
            });
        let context = scan
            .filter(|evidence| evidence.context_observed)
            .map(|evidence| (evidence.context_tokens, evidence.context_window))
            .or_else(|| {
                if use_retained {
                    retained
                        .filter(|evidence| evidence.context_observed)
                        .map(|evidence| (evidence.context_tokens, evidence.context_window))
                } else {
                    None
                }
            });
        answer.context = context;
        answer.prompt_cache = if path.is_some()
            || (use_retained && retained.is_some_and(|evidence| evidence.prompt_cache_observed))
        {
            Some(Value::Null)
        } else {
            None
        };
        if let Some(metadata) = file_meta {
            if !metadata.started_at.is_empty() {
                answer.started_at = Some(metadata.started_at.clone());
            }
            if !metadata.last_used_at.is_empty() {
                answer.last_used_at = Some(metadata.last_used_at.clone());
            }
            if let Some(project) = &metadata.project {
                answer.project = Some(project.clone());
            }
        }
        answer.turn_state_authoritative = path.is_some() && (scan.is_some() || !recent);
        if answer.turn_state_authoritative {
            answer.turn_last_used_at = file_meta
                .map(|metadata| metadata.last_used_at.clone())
                .filter(|last_used_at| !last_used_at.is_empty());
        }
        if answer.title.is_some()
            || answer.latest_model.is_some()
            || answer.reasoning_effort.is_some()
            || answer.prompt_cache.is_some()
            || answer.context.is_some()
            || answer.turn_state_authoritative
            || answer.turn_ended.is_some()
            || answer.waiting_for_input.is_some()
            || answer.project.is_some()
            || answer.started_at.is_some()
            || answer.last_used_at.is_some()
            || answer.session_kind.is_some()
        {
            out.insert(session_id.clone(), answer);
        }
    }
    out
}

fn clean_antigravity_summary_title(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let text = clean_text(value);
    truncate_title(&text, TITLE_MAX_CODE_POINTS, false)
}

fn summary_row_title(row: &AntigravitySummaryRow) -> String {
    let title = clean_antigravity_summary_title(row.title.as_deref());
    if !title.is_empty() {
        return title;
    }
    let preview = clean_antigravity_summary_title(row.preview.as_deref());
    if !preview.is_empty() {
        return preview;
    }
    clean_antigravity_summary_title(row.agent_name.as_deref())
}

fn summary_row_parent(row: &AntigravitySummaryRow, session_id: &str) -> Option<String> {
    row.parent_conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|parent| !parent.is_empty() && *parent != session_id)
        .map(str::to_string)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        if index + 2 >= bytes.len() {
            return None;
        }
        let high = hex_value(bytes[index + 1])?;
        let low = hex_value(bytes[index + 2])?;
        out.push((high << 4) | low);
        index += 3;
    }
    String::from_utf8(out).ok()
}

fn has_encoded_byte(input: &str, wanted: u8) -> bool {
    let bytes = input.as_bytes();
    let mut index = 0;
    while index + 2 < bytes.len() {
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            && ((high << 4) | low) == wanted
        {
            return true;
        }
        index += 1;
    }
    false
}

fn clean_url_input(value: &str) -> String {
    value
        .trim_matches(|character| (character as u32) <= 0x20)
        .chars()
        .filter(|character| !matches!(character, '\t' | '\n' | '\r'))
        .collect()
}

fn remove_last_url_path_segment(output: &mut String) {
    if output == "/" {
        return;
    }
    let Some(index) = output.rfind('/') else {
        output.clear();
        return;
    };
    output.truncate(index);
}

fn remove_dot_segments(path: &str) -> String {
    let mut input = path.to_string();
    let mut output = String::new();
    while !input.is_empty() {
        if input.starts_with("/../") {
            input.replace_range(..4, "/");
            remove_last_url_path_segment(&mut output);
        } else if input == "/.." {
            input = String::from("/");
            remove_last_url_path_segment(&mut output);
        } else if input.starts_with("/./") {
            input.replace_range(..3, "/");
        } else if input == "/." {
            input = String::from("/");
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            let segment_len = if let Some(stripped) = input.strip_prefix('/') {
                stripped
                    .find('/')
                    .map(|index| index + 1)
                    .unwrap_or(input.len())
            } else {
                input.find('/').unwrap_or(input.len())
            };
            output.push_str(&input[..segment_len]);
            input.drain(..segment_len);
        }
    }
    output
}

fn file_url_path(value: &str, windows: bool) -> Option<String> {
    let input = clean_url_input(value);
    let scheme_end = input.find(':')?;
    let scheme = &input[..scheme_end];
    let mut scheme_bytes = scheme.bytes();
    if !scheme_bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic())
        || !scheme_bytes
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        || !scheme.eq_ignore_ascii_case("file")
    {
        return None;
    }
    let rest = input[scheme_end + 1..].replace('\\', "/");
    let (host_raw, mut path) = if let Some(after_slashes) = rest.strip_prefix("//") {
        let authority_end = after_slashes
            .find(['/', '?', '#'])
            .unwrap_or(after_slashes.len());
        (
            String::from(&after_slashes[..authority_end]),
            String::from(&after_slashes[authority_end..]),
        )
    } else {
        (String::new(), rest)
    };
    if let Some(end) = path.find(['?', '#']) {
        path.truncate(end);
    }
    if path.is_empty() {
        path = String::from("/");
    } else if !path.starts_with('/') {
        path = format!("/{path}");
    }
    let mut normalized = remove_dot_segments(&path).into_bytes();
    if normalized.len() >= 3
        && normalized[0] == b'/'
        && normalized[1].is_ascii_alphabetic()
        && normalized[2] == b'|'
    {
        normalized[2] = b':';
    }
    let normalized = String::from_utf8(normalized).ok()?;
    if has_encoded_byte(&normalized, b'/') || (windows && has_encoded_byte(&normalized, b'\\')) {
        return None;
    }
    let path = percent_decode_utf8(&normalized)?;
    let mut host = percent_decode_utf8(&host_raw)?.to_lowercase();
    if host == "localhost" {
        host.clear();
    }
    if !host.is_empty() {
        return windows.then(|| format!("\\\\{}{}", host, path.replace('/', "\\")));
    }
    if !windows {
        return Some(path);
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        Some(path[1..].replace('/', "\\"))
    } else {
        None
    }
}

fn project_from_workspace_uris(
    workspace_uris: Option<&str>,
    resolve_projects: bool,
    data_dir: &Path,
    windows: bool,
) -> Option<(String, String)> {
    if !resolve_projects {
        return None;
    }
    let parsed: Value = serde_json::from_str(workspace_uris?).ok()?;
    let uris = parsed.as_array()?;
    if uris.is_empty() {
        return None;
    }
    for uri in uris {
        let Some(uri) = uri.as_str().filter(|uri| !uri.trim().is_empty()) else {
            continue;
        };
        let Some(local_path) = file_url_path(uri, windows) else {
            continue;
        };
        let identity = crate::sessionmeta::project_identity(&local_path, data_dir);
        let project_id = identity.get("projectId").and_then(Value::as_str)?;
        let project_label = identity
            .get("projectLabel")
            .and_then(Value::as_str)
            .unwrap_or("");
        return Some((project_id.to_string(), project_label.to_string()));
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StoreStamp {
    Valid(String),
    Missing,
    Error,
}

fn file_stamp(path: &Path) -> StoreStamp {
    match std::fs::metadata(path) {
        Ok(metadata) => {
            let nanos = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            StoreStamp::Valid(format!("{}:{nanos}", metadata.len()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoreStamp::Missing,
        Err(_) => StoreStamp::Error,
    }
}

fn database_stamp(path: &Path) -> StoreStamp {
    let main_stamp = file_stamp(path);
    let StoreStamp::Valid(main) = main_stamp else {
        return main_stamp;
    };
    let wal_path = PathBuf::from(format!("{}-wal", path.to_string_lossy()));
    let wal = match file_stamp(&wal_path) {
        StoreStamp::Valid(stamp) => stamp,
        StoreStamp::Missing => String::new(),
        StoreStamp::Error => String::from("error"),
    };
    StoreStamp::Valid(format!("{main}|{wal}"))
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn cursor_file_stamp(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    let nanos = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    Some(format!("{}:{nanos}", metadata.len()))
}

fn cursor_database_stamp(path: &Path) -> Option<String> {
    let main = cursor_file_stamp(path)?;
    let wal_path = PathBuf::from(format!("{}-wal", path.to_string_lossy()));
    let wal = cursor_file_stamp(&wal_path).unwrap_or_default();
    Some(format!("{main}|{wal}"))
}

fn cursor_desktop_state_candidates(
    home: &Path,
    env: &HashMap<String, String>,
    platform: &str,
) -> Vec<PathBuf> {
    let suffix = ["Cursor", "User", "globalStorage", "state.vscdb"];
    let join_parts = |base: &Path| {
        let mut path = base.to_path_buf();
        for part in suffix {
            path.push(part);
        }
        path
    };
    if platform == "darwin" {
        return vec![join_parts(
            &home.join("Library").join("Application Support"),
        )];
    }
    if platform == "win32" {
        let mut out = Vec::new();
        if let Some(appdata) = env
            .get("APPDATA")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
        {
            out.push(join_parts(Path::new(appdata)));
        }
        out.push(join_parts(&home.join("AppData").join("Roaming")));
        let mut seen = HashSet::new();
        return out
            .into_iter()
            .filter(|path| seen.insert(path.clone()))
            .collect();
    }
    vec![join_parts(&home.join(".config"))]
}

fn collapse_js_whitespace(value: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for character in value.chars() {
        if jssemantics::is_js_whitespace(character) {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(character);
            in_run = false;
        }
    }
    out
}

fn cursor_clean_title(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let collapsed = collapse_js_whitespace(value);
    jssemantics::js_trim(&collapsed)
        .chars()
        .take(TITLE_MAX_CODE_POINTS)
        .collect()
}

fn sqlite_json_input(row: &rusqlite::Row<'_>, index: usize) -> Option<(String, bool)> {
    match row.get_ref(index).ok()? {
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            let truthy = !bytes.is_empty();
            Some((text, truthy))
        }
        ValueRef::Blob(bytes) => {
            // node:sqlite hands JS a Uint8Array; JSON.parse coerces it through
            // ToString, which is the comma-joined decimal bytes, not UTF-8.
            let text = bytes
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(",");
            Some((text, true))
        }
        ValueRef::Integer(value) => Some((value.to_string(), value != 0)),
        ValueRef::Real(value) => Some((value.to_string(), value != 0.0 && !value.is_nan())),
        ValueRef::Null => None,
    }
}

#[derive(Default)]
struct CursorHeader {
    title: String,
    last_updated_at: Option<f64>,
}

fn parse_cursor_header(input: Option<(String, bool)>) -> CursorHeader {
    let Some((text, _)) = input else {
        return CursorHeader::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return CursorHeader::default();
    };
    CursorHeader {
        title: cursor_clean_title(value.get("name").and_then(Value::as_str)),
        last_updated_at: value
            .get("lastUpdatedAt")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0),
    }
}

const RUNNING_WINDOW_MS: f64 = 10.0 * 60.0 * 1000.0;
const JS_DATE_RANGE_MS: f64 = 8_640_000_000_000_000.0;

fn valid_js_date_ms(value: f64) -> bool {
    value.is_finite() && value.abs() <= JS_DATE_RANGE_MS
}

fn iso_from_js_ms(ms: i64) -> String {
    crate::runtime::iso_from_ms(ms)
}

fn cursor_timestamp_ms(value: Option<&Value>) -> Option<f64> {
    let text = jssemantics::string_convert(value?);
    jssemantics::parse_lenient_date_ms(&text).map(|ms| ms as f64)
}

fn cursor_has_recent_usage(periods: &Map<String, Value>, id: &str, now_ms: f64) -> bool {
    ["today", "month", "allTime"].iter().any(|name| {
        let Some(timestamp) = periods
            .get(*name)
            .and_then(|period| period.get("sessions"))
            .and_then(Value::as_object)
            .and_then(|sessions| sessions.get(&format!("cursor:{id}")))
            .and_then(|session| session.get("lastUsedAt"))
            .and_then(|value| cursor_timestamp_ms(Some(value)))
        else {
            return false;
        };
        timestamp >= now_ms - RUNNING_WINDOW_MS && timestamp <= now_ms
    })
}

fn sqlite_number(row: &rusqlite::Row<'_>, index: usize) -> Option<f64> {
    match row.get_ref(index).ok()? {
        ValueRef::Integer(value) => Some(value as f64),
        ValueRef::Real(value) => Some(value),
        _ => None,
    }
}

fn read_cursor_turn_ends(
    db: &Connection,
    wanted_ids: &HashSet<String>,
    now_ms: f64,
) -> Result<HashMap<String, Option<CursorTurnEvidence>>, rusqlite::Error> {
    let mut result = HashMap::new();
    // composerData also carries conversation text and encrypted checkpoints.
    // SQLite extracts only the scalar evidence fields; the value itself never
    // enters Rust memory or the metadata cache.
    let mut statement = db.prepare(
        "SELECT json_extract(value, '$.composerId') AS composerId, json_extract(value, '$.status') AS status, json_extract(value, '$.unfinishedRunAt') AS unfinishedRunAt, json_extract(value, '$.lastUpdatedAt') AS lastUpdatedAt FROM cursorDiskKV WHERE key = ? AND json_valid(value)",
    )?;
    for id in wanted_ids {
        let row = statement.query_row([format!("composerData:{id}")], |row| {
            Ok((
                sqlite_text(row, 0),
                sqlite_text(row, 1),
                sqlite_number(row, 2),
                sqlite_number(row, 3),
            ))
        });
        let (composer_id, status, unfinished_run_at, last_updated_at) = match row {
            Ok(values) => values,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                result.insert(id.clone(), None);
                continue;
            }
            Err(error) => return Err(error),
        };
        result.insert(id.clone(), None);
        if composer_id.as_deref() != Some(id.as_str()) {
            continue;
        }
        let unfinished =
            unfinished_run_at.is_some_and(|value| value > 0.0 && valid_js_date_ms(value));
        if status.as_deref() == Some("completed")
            || (status.as_deref() == Some("aborted") && !unfinished)
        {
            result.insert(
                id.clone(),
                Some(CursorTurnEvidence {
                    ended: true,
                    last_used_at: None,
                }),
            );
        } else if status.as_deref() == Some("generating")
            || (status.as_deref() == Some("aborted") && unfinished)
        {
            let active_at = if unfinished {
                unfinished_run_at
            } else {
                last_updated_at
            };
            let last_used_at = active_at
                .filter(|value| *value > 0.0 && *value <= now_ms && valid_js_date_ms(*value))
                .map(|value| iso_from_js_ms(value as i64));
            result.insert(
                id.clone(),
                Some(CursorTurnEvidence {
                    ended: false,
                    last_used_at,
                }),
            );
        }
    }
    Ok(result)
}

fn scalar_string_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::Bool(false)) => String::new(),
        Some(Value::String(text)) if text.is_empty() => String::new(),
        Some(Value::Number(number)) if number.as_f64().unwrap_or(0.0) == 0.0 => String::new(),
        Some(value) => jssemantics::string_convert(value),
    }
}

fn read_cursor_legacy_titles(db: &Connection) -> Option<HashMap<String, String>> {
    let mut statement = db
        .prepare("SELECT value FROM ItemTable WHERE key = ?")
        .ok()?;
    let input = match statement.query_row(["composer.composerHeaders"], |row| {
        Ok(sqlite_json_input(row, 0))
    }) {
        Ok(Some((text, truthy))) if truthy => text,
        Ok(_) => String::from("null"),
        Err(rusqlite::Error::QueryReturnedNoRows) => String::from("null"),
        Err(_) => return None,
    };
    let parsed: Value = serde_json::from_str(&input).ok()?;
    let mut titles = HashMap::new();
    if let Some(headers) = parsed.get("allComposers").and_then(Value::as_array) {
        for header in headers {
            let id =
                jssemantics::js_trim(&scalar_string_or_empty(header.get("composerId"))).to_string();
            let title = cursor_clean_title(header.get("name").and_then(Value::as_str));
            if !id.is_empty() && !title.is_empty() {
                titles.insert(id, title);
            }
        }
    }
    Some(titles)
}

#[derive(Default)]
struct CursorTitleRead {
    titles: HashMap<String, String>,
    retries: HashMap<String, String>,
    misses: HashSet<String>,
    turn_ends: HashMap<String, Option<CursorTurnEvidence>>,
    turn_read_failed: bool,
}

fn read_cursor_titles(
    db_path: &Path,
    wanted: &[String],
    cached_legacy: Option<&HashMap<String, String>>,
    periods: &Map<String, Value>,
    now_ms: f64,
) -> Option<(CursorTitleRead, Option<HashMap<String, String>>)> {
    let db = open_readonly(db_path)?;
    let has_header_table = {
        let mut statement = db
            .prepare(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'composerHeaders'",
            )
            .ok()?;
        statement.exists([]).ok()?
    };
    let mut read = CursorTitleRead::default();
    let mut eligible = HashSet::new();
    let mut failed = HashSet::new();
    let mut turn_ids: HashSet<String> = wanted.iter().cloned().collect();
    if !has_header_table {
        eligible.extend(wanted.iter().cloned());
    } else {
        match db.prepare("SELECT value FROM composerHeaders WHERE composerId = ?") {
            Ok(mut statement) => {
                for id in wanted {
                    match statement.query_row([id.as_str()], |row| Ok(sqlite_json_input(row, 0))) {
                        Ok(input) => {
                            let header = parse_cursor_header(input);
                            if !cursor_has_recent_usage(periods, id, now_ms)
                                && header.last_updated_at.is_some_and(|updated| {
                                    updated < now_ms - RUNNING_WINDOW_MS || updated > now_ms
                                })
                            {
                                turn_ids.remove(id);
                            }
                            if header.title.is_empty() {
                                eligible.insert(id.clone());
                            } else {
                                read.titles.insert(id.clone(), header.title);
                            }
                        }
                        Err(rusqlite::Error::QueryReturnedNoRows) => {
                            eligible.insert(id.clone());
                        }
                        Err(_) => {
                            failed.insert(id.clone());
                        }
                    }
                }
            }
            Err(_) => {
                failed.extend(wanted.iter().cloned());
            }
        }
    }

    let mut legacy_titles = cached_legacy.cloned();
    if !eligible.is_empty() || !failed.is_empty() {
        if legacy_titles.is_none() {
            legacy_titles = read_cursor_legacy_titles(&db);
        }
        if let Some(legacy) = &legacy_titles {
            for id in eligible {
                if let Some(title) = legacy.get(&id) {
                    read.titles.insert(id, title.clone());
                } else {
                    read.misses.insert(id);
                }
            }
            for id in failed {
                if let Some(title) = legacy.get(&id) {
                    read.retries.insert(id, title.clone());
                }
            }
        }
    }

    let disk_table = (|| -> Result<bool, rusqlite::Error> {
        let mut statement = db.prepare(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'cursorDiskKV'",
        )?;
        statement.exists([])
    })();
    match disk_table {
        Ok(true) => match read_cursor_turn_ends(&db, &turn_ids, now_ms) {
            Ok(turn_ends) => read.turn_ends = turn_ends,
            Err(_) => read.turn_read_failed = true,
        },
        Ok(false) => {
            for id in turn_ids {
                read.turn_ends.insert(id, None);
            }
        }
        Err(_) => read.turn_read_failed = true,
    }
    Some((read, legacy_titles))
}

fn resolve_cursor_titles_for_candidates_with_turns(
    session_ids: &[String],
    candidates: &[PathBuf],
    cache: &mut CursorTitleCache,
    periods: &Map<String, Value>,
    now_ms: f64,
    metadata_cache: &HashMap<String, Value>,
) -> HashMap<String, TitleAnswer> {
    let mut answers = HashMap::new();
    if session_ids.is_empty() {
        return answers;
    }
    let mut retry_titles = HashMap::new();
    let mut unknown_turns = HashSet::new();
    for db_path in candidates {
        let Some(stamp) = cursor_database_stamp(db_path) else {
            continue;
        };
        let existing = cache.stores.get(db_path).cloned().unwrap_or_default();
        let mut cached = if existing.stamp == stamp {
            existing
        } else {
            let turn_retries = existing.turn_ends.keys().cloned().collect();
            CursorTitleStoreCache {
                stamp,
                titles: HashMap::new(),
                misses: HashSet::new(),
                legacy_titles: None,
                turn_ends: existing.turn_ends,
                turn_retries,
            }
        };
        let wanted = session_ids
            .iter()
            .filter(|id| {
                cached.turn_retries.contains(*id)
                    || (!cached.turn_ends.contains_key(*id)
                        && cursor_has_recent_usage(periods, id, now_ms))
                    || (!cached.titles.contains_key(*id) && !cached.misses.contains(*id))
            })
            .cloned()
            .collect::<Vec<_>>();
        if !wanted.is_empty()
            && let Some((read, legacy_titles)) = read_cursor_titles(
                db_path,
                &wanted,
                cached.legacy_titles.as_ref(),
                periods,
                now_ms,
            )
        {
            for (id, title) in read.titles {
                cached.titles.insert(id, title);
            }
            for id in read.misses {
                cached.misses.insert(id);
            }
            if let Some(legacy_titles) = legacy_titles {
                cached.legacy_titles = Some(legacy_titles);
            }
            for (id, title) in read.retries {
                retry_titles.insert(id, title);
            }
            if !read.turn_read_failed {
                for id in &wanted {
                    cached.turn_ends.remove(id);
                }
            }
            for (id, state) in read.turn_ends {
                cached.turn_ends.insert(id, state);
            }
            for id in &wanted {
                if read.turn_read_failed {
                    cached.turn_retries.insert(id.clone());
                } else {
                    cached.turn_retries.remove(id);
                }
            }
        }

        let complete_periods = ["today", "month", "allTime"]
            .iter()
            .all(|name| periods.contains_key(*name));
        if complete_periods {
            let present = |id: &str| {
                ["today", "month", "allTime"].iter().any(|name| {
                    periods
                        .get(*name)
                        .and_then(|period| period.get("sessions"))
                        .and_then(Value::as_object)
                        .is_some_and(|sessions| sessions.contains_key(&format!("cursor:{id}")))
                })
            };
            let gone = cached
                .turn_ends
                .keys()
                .filter(|id| !present(id))
                .cloned()
                .collect::<Vec<_>>();
            for id in gone {
                cached.turn_ends.remove(&id);
            }
            let gone_retries = cached
                .turn_retries
                .iter()
                .filter(|id| !present(id))
                .cloned()
                .collect::<Vec<_>>();
            for id in gone_retries {
                cached.turn_retries.remove(&id);
            }
        }
        cache.stores.insert(db_path.clone(), cached.clone());

        for session_id in session_ids {
            let title = cached
                .titles
                .get(session_id)
                .or_else(|| retry_titles.get(session_id));
            if let Some(title) = title
                && answers
                    .get(session_id)
                    .and_then(|answer: &TitleAnswer| answer.title.as_ref())
                    .is_none()
            {
                let answer = answers
                    .entry(session_id.clone())
                    .or_insert_with(|| TitleAnswer {
                        turn_state_authoritative: true,
                        ..TitleAnswer::default()
                    });
                answer.title = Some(title.clone());
            }
            match cached.turn_ends.get(session_id) {
                Some(Some(state)) => {
                    if answers
                        .get(session_id)
                        .and_then(|answer: &TitleAnswer| answer.turn_ended)
                        .is_none()
                    {
                        let answer =
                            answers
                                .entry(session_id.clone())
                                .or_insert_with(|| TitleAnswer {
                                    turn_state_authoritative: true,
                                    ..TitleAnswer::default()
                                });
                        answer.turn_ended = Some(state.ended);
                        answer.turn_last_used_at = state.last_used_at.clone();
                    }
                }
                Some(None) => {
                    unknown_turns.insert(session_id.clone());
                }
                None => {}
            }
        }
    }
    for session_id in unknown_turns {
        if answers.contains_key(&session_id) {
            continue;
        }
        let had_boolean_boundary = metadata_cache
            .get(&format!("cursor:{session_id}"))
            .and_then(|metadata| metadata.get("turnEnded"))
            .and_then(Value::as_bool)
            .is_some();
        if had_boolean_boundary {
            answers.insert(
                session_id,
                TitleAnswer {
                    turn_state_authoritative: true,
                    ..TitleAnswer::default()
                },
            );
        }
    }
    answers
}

#[cfg(test)]
fn resolve_cursor_titles_for_candidates(
    session_ids: &[String],
    candidates: &[PathBuf],
    cache: &mut CursorTitleCache,
) -> HashMap<String, TitleAnswer> {
    resolve_cursor_titles_for_candidates_with_turns(
        session_ids,
        candidates,
        cache,
        &Map::new(),
        crate::runtime::now_ms() as f64,
        &HashMap::new(),
    )
}

fn resolve_cursor_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    cache: &mut CursorTitleCache,
    periods: &Map<String, Value>,
    now_ms: f64,
    metadata_cache: &HashMap<String, Value>,
) -> HashMap<String, TitleAnswer> {
    let candidates = cursor_desktop_state_candidates(home, env, crate::pricing::host_platform());
    resolve_cursor_titles_for_candidates_with_turns(
        session_ids,
        &candidates,
        cache,
        periods,
        now_ms,
        metadata_cache,
    )
}

fn push_candidate(candidates: &mut Vec<PathBuf>, path: PathBuf) {
    if !candidates.iter().any(|existing| existing == &path) {
        candidates.push(path);
    }
}

fn metadata_t3_home(home: &Path, env: &HashMap<String, String>, use_env_root: bool) -> PathBuf {
    if use_env_root {
        t3_home_dir(home, env)
    } else {
        home.join(".t3")
    }
}

fn discover_metadata_acp_paths(
    home: &Path,
    env: &HashMap<String, String>,
    use_env_root: bool,
) -> Vec<PathBuf> {
    let profiles = metadata_t3_home(home, env, use_env_root)
        .join("userdata")
        .join("providers")
        .join("antigravity");
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&profiles) {
        for entry in entries.flatten() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for name in names {
        let dir = profiles
            .join(name)
            .join("antigravity-acp")
            .join("conversations");
        let text = path_key(&dir);
        if text.contains(',') || text.contains('\n') || text.contains('\r') || !dir.is_dir() {
            continue;
        }
        let Ok(canonical) = std::fs::canonicalize(&dir) else {
            continue;
        };
        if seen.insert(canonical) {
            out.push(dir);
        }
    }
    out
}

fn antigravity_metadata_summary_candidates(
    home: &Path,
    env: &HashMap<String, String>,
    use_env_root: bool,
    acp_paths: Option<&[PathBuf]>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if use_env_root {
        for key in ["ANTIGRAVITY_HOME", "ANTIGRAVITY_DATA_DIR"] {
            let explicit = env.get(key).map(|value| value.trim()).unwrap_or("");
            if !explicit.is_empty() {
                push_candidate(
                    &mut candidates,
                    PathBuf::from(explicit).join("conversation_summaries.db"),
                );
            }
        }
    }
    for name in ["antigravity", "antigravity-ide", "antigravity-backup"] {
        push_candidate(
            &mut candidates,
            home.join(".gemini")
                .join(name)
                .join("conversation_summaries.db"),
        );
    }
    let gemini_home = if use_env_root {
        env.get("GEMINI_CLI_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".gemini"))
    } else {
        home.join(".gemini")
    };
    push_candidate(
        &mut candidates,
        gemini_home
            .join("antigravity-cli")
            .join("conversation_summaries.db"),
    );
    let owned;
    let acp_dirs = if let Some(paths) = acp_paths {
        paths
    } else {
        owned = discover_metadata_acp_paths(home, env, use_env_root);
        &owned
    };
    for dir in acp_dirs {
        if let Some(parent) = dir.parent() {
            push_candidate(&mut candidates, parent.join("conversation_summaries.db"));
        }
    }
    candidates
}

fn sqlite_text(row: &rusqlite::Row<'_>, index: usize) -> Option<String> {
    match row.get_ref(index).ok()? {
        ValueRef::Text(bytes) => String::from_utf8(bytes.to_vec()).ok(),
        _ => None,
    }
}

struct AntigravitySummaryRead {
    summaries: HashMap<String, AntigravitySummaryRow>,
    misses: HashSet<String>,
}

fn summary_table_columns(db: &Connection) -> Option<HashSet<String>> {
    let mut statement = db
        .prepare("PRAGMA table_info(conversation_summaries)")
        .ok()?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .ok()?;
    let mut columns = HashSet::new();
    for row in rows {
        columns.insert(row.ok()?);
    }
    Some(columns)
}

fn read_antigravity_summaries(db_path: &Path, wanted: &[String]) -> Option<AntigravitySummaryRead> {
    let db = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = db.busy_timeout(std::time::Duration::from_millis(250));
    let has_table = {
        let mut statement = db
            .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'conversation_summaries'")
            .ok()?;
        statement.exists([]).ok()?
    };
    if !has_table {
        return None;
    }
    let columns = summary_table_columns(&db)?;
    let has_parent = columns.contains("parent_conversation_id");
    let has_agent = columns.contains("agent_name");
    let mut selected = vec!["title", "preview", "workspace_uris"];
    if has_parent {
        selected.push("parent_conversation_id");
    }
    if has_agent {
        selected.push("agent_name");
    }
    let sql = format!(
        "SELECT {} FROM conversation_summaries WHERE conversation_id = ?",
        selected.join(", ")
    );
    let mut statement = db.prepare(&sql).ok()?;
    let parent_index = has_parent.then_some(3);
    let agent_index = if has_agent {
        Some(if has_parent { 4 } else { 3 })
    } else {
        None
    };
    let mut summaries = HashMap::new();
    let mut misses = HashSet::new();
    for id in wanted {
        match statement.query_row([id.as_str()], |row| {
            Ok(AntigravitySummaryRow {
                title: sqlite_text(row, 0),
                preview: sqlite_text(row, 1),
                workspace_uris: sqlite_text(row, 2),
                parent_conversation_id: parent_index.and_then(|index| sqlite_text(row, index)),
                agent_name: agent_index.and_then(|index| sqlite_text(row, index)),
            })
        }) {
            Ok(row) => {
                summaries.insert(id.clone(), row);
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                misses.insert(id.clone());
            }
            Err(_) => {}
        }
    }
    Some(AntigravitySummaryRead { summaries, misses })
}

fn catalog_source_parts(value: &Value) -> (Option<String>, Option<String>) {
    if let Some(source) = value.as_str() {
        return (Some(source.to_string()), None);
    }
    let Some(source) = value.as_object() else {
        return (None, None);
    };
    (
        source
            .get("native")
            .and_then(Value::as_str)
            .map(str::to_string),
        source.get("t3").and_then(Value::as_str).map(str::to_string),
    )
}

fn previous_antigravity_sources(
    state: &SessionTitleState,
    key: &str,
) -> (Option<String>, Option<String>) {
    if let Some(source) = state
        .metadata_cache
        .get(key)
        .and_then(|metadata| metadata.get("catalogTitleSource"))
    {
        return catalog_source_parts(source);
    }
    if let Some(source) = state.antigravity_catalog_title_sources.get(key) {
        return (source.native.clone(), source.t3.clone());
    }
    if let Some(source) = state.catalog_title_sources.get(key) {
        return (Some(source.clone()), None);
    }
    (None, None)
}

fn retained_catalog_title(state: &SessionTitleState, key: &str) -> RetainedCatalogTitle {
    if let Some(metadata) = state.metadata_cache.get(key)
        && let Some(value) = metadata.get("catalogTitle")
    {
        return match value {
            Value::Null => RetainedCatalogTitle::Null,
            Value::String(title) => RetainedCatalogTitle::Value(title.clone()),
            _ => RetainedCatalogTitle::Missing,
        };
    }
    match state.t3_titles.get(key) {
        Some(Some(title)) => RetainedCatalogTitle::Value(title.clone()),
        Some(None) => RetainedCatalogTitle::Null,
        None => RetainedCatalogTitle::Missing,
    }
}

fn retained_value(retained: &RetainedCatalogTitle) -> Option<String> {
    match retained {
        RetainedCatalogTitle::Value(title) if !title.is_empty() => Some(title.clone()),
        _ => None,
    }
}

fn resolve_native_antigravity_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    state: &SessionTitleState,
    cache: &mut AntigravityTitleCache,
    project_context: CatalogProjectContext<'_>,
) -> HashMap<String, NativeTitleResolution> {
    let candidates = antigravity_metadata_summary_candidates(home, env, true, None);
    let mut unresolved = HashSet::new();
    let mut unresolved_native_sources = HashSet::new();
    let mut priorities = HashMap::<String, i32>::new();
    let mut outcomes = HashMap::<String, NativeTitleResolution>::new();

    for db_path in &candidates {
        let db_key = path_key(db_path);
        let stamp = database_stamp(db_path);
        let valid = matches!(stamp, StoreStamp::Valid(_));
        let stamp_text = match &stamp {
            StoreStamp::Valid(text) => text.clone(),
            _ => String::new(),
        };
        let existing = cache.stores.get(db_path).cloned();
        if !valid {
            for session_id in session_ids {
                let key = format!("antigravity:{session_id}");
                let previously_selected =
                    previous_antigravity_sources(state, &key).0.as_ref() == Some(&db_key);
                if previously_selected {
                    unresolved_native_sources.insert(session_id.clone());
                }
                if existing.is_some() || stamp == StoreStamp::Error || previously_selected {
                    unresolved.insert(session_id.clone());
                }
            }
            if existing.is_none() {
                continue;
            }
        }
        let mut cached = existing.unwrap_or_default();
        if valid && cached.stamp != stamp_text {
            cached = AntigravityTitleStoreCache {
                stamp: stamp_text,
                summaries: cached.summaries,
                validated_ids: HashSet::new(),
                misses: HashSet::new(),
            };
        }

        let mut wanted = Vec::new();
        for session_id in session_ids {
            if !cached.validated_ids.contains(session_id)
                && !cached.misses.contains(session_id)
                && !wanted.contains(session_id)
            {
                wanted.push(session_id.clone());
            }
        }
        if valid
            && !wanted.is_empty()
            && let Some(read) = read_antigravity_summaries(db_path, &wanted)
        {
            for (id, row) in read.summaries {
                cached.summaries.insert(id.clone(), Some(row));
                cached.validated_ids.insert(id);
            }
            for id in read.misses {
                if cached.summaries.contains_key(&id) {
                    cached.summaries.insert(id.clone(), None);
                }
                cached.misses.insert(id);
            }
        }
        cache.stores.insert(db_path.clone(), cached.clone());

        for session_id in &wanted {
            if valid
                && !cached.validated_ids.contains(session_id)
                && !cached.misses.contains(session_id)
            {
                unresolved.insert(session_id.clone());
                let key = format!("antigravity:{session_id}");
                if previous_antigravity_sources(state, &key).0.as_ref() == Some(&db_key) {
                    unresolved_native_sources.insert(session_id.clone());
                }
            }
        }

        for session_id in session_ids {
            if cached.misses.contains(session_id) {
                continue;
            }
            let Some(row_state) = cached.summaries.get(session_id) else {
                continue;
            };
            let Some(row) = row_state else {
                continue;
            };
            let title = summary_row_title(row);
            let key = format!("antigravity:{session_id}");
            let selected_source = previous_antigravity_sources(state, &key).0;
            let validated = valid && cached.validated_ids.contains(session_id);
            let priority = i32::from(validated) * 2
                + i32::from(!title.is_empty()) * 4
                + i32::from(!validated && selected_source.as_ref() == Some(&db_key));
            if priorities
                .get(session_id)
                .is_some_and(|previous| *previous >= priority)
            {
                continue;
            }
            priorities.insert(session_id.clone(), priority);
            outcomes.insert(
                session_id.clone(),
                NativeTitleResolution {
                    present: true,
                    title: if title.is_empty() { None } else { Some(title) },
                    title_evidence: true,
                    source: Some(db_key.clone()),
                    project: project_from_workspace_uris(
                        row.workspace_uris.as_deref(),
                        project_context.resolve_projects,
                        project_context.data_dir,
                        project_context.windows_file_urls,
                    ),
                    project_resolved: true,
                    parent_session_id: summary_row_parent(row, session_id),
                },
            );
        }
    }

    let mut final_outcomes = HashMap::new();
    for session_id in session_ids {
        let key = format!("antigravity:{session_id}");
        let (previous_native_source, previous_t3_store) = previous_antigravity_sources(state, &key);
        let retained = retained_catalog_title(state, &key);
        let mut outcome = outcomes.remove(session_id).unwrap_or_default();
        if outcome.present
            && outcome.title.is_none()
            && unresolved.contains(session_id)
            && previous_t3_store.is_none()
            && let Some(title) = retained_value(&retained)
        {
            outcome.title = Some(title);
            outcome.source = None;
            outcome.project = None;
            outcome.project_resolved = false;
        }
        if !outcome.present {
            let confirmed_missing = !unresolved.contains(session_id)
                && candidates.iter().any(|db_path| {
                    cache
                        .stores
                        .get(db_path)
                        .is_some_and(|cached| cached.misses.contains(session_id))
                });
            let known_summary = candidates.iter().any(|db_path| {
                cache
                    .stores
                    .get(db_path)
                    .is_some_and(|cached| cached.summaries.contains_key(session_id))
            });
            let has_anchored_project = state
                .catalog_projects
                .get("today")
                .and_then(Value::as_object)
                .and_then(|entries| entries.get(&key))
                .and_then(Value::as_str)
                .is_some_and(|project| !project.is_empty());
            if confirmed_missing
                && (!matches!(retained, RetainedCatalogTitle::Missing)
                    || has_anchored_project
                    || known_summary)
            {
                outcome = NativeTitleResolution {
                    present: true,
                    title: None,
                    title_evidence: true,
                    source: None,
                    project: None,
                    project_resolved: true,
                    parent_session_id: None,
                };
                for db_path in &candidates {
                    if let Some(cached) = cache.stores.get_mut(db_path)
                        && cached.misses.contains(session_id)
                    {
                        cached.summaries.insert(session_id.clone(), None);
                    }
                }
            } else if previous_t3_store.is_none()
                && let Some(title) = retained_value(&retained)
            {
                outcome = NativeTitleResolution {
                    present: true,
                    title: Some(title),
                    title_evidence: true,
                    source: None,
                    project: None,
                    project_resolved: false,
                    parent_session_id: None,
                };
            } else if matches!(retained, RetainedCatalogTitle::Null) {
                outcome = NativeTitleResolution {
                    present: true,
                    title: None,
                    title_evidence: true,
                    source: None,
                    project: None,
                    project_resolved: false,
                    parent_session_id: None,
                };
            } else if has_anchored_project {
                outcome = NativeTitleResolution {
                    present: true,
                    title: None,
                    title_evidence: false,
                    source: None,
                    project: None,
                    project_resolved: false,
                    parent_session_id: None,
                };
            }
        }
        if outcome.present
            && let Some(previous) = previous_native_source
            && unresolved_native_sources.contains(session_id)
            && outcome.project.is_none()
            && outcome.source.as_ref() != Some(&previous)
        {
            outcome.project_resolved = false;
            outcome.source = Some(previous);
        }
        if outcome.present {
            final_outcomes.insert(session_id.clone(), outcome);
        }
    }
    final_outcomes
}

fn resolve_antigravity_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    state: &SessionTitleState,
    cache: &mut AntigravityTitleCache,
    project_context: CatalogProjectContext<'_>,
) -> HashMap<String, TitleAnswer> {
    let mut out = HashMap::new();
    if session_ids.is_empty() {
        return out;
    }
    let native =
        resolve_native_antigravity_titles(session_ids, home, env, state, cache, project_context);
    let result = crate::t3relations::read_t3_session_relation_result_with_options(
        session_ids,
        home,
        env,
        None,
        true,
    );
    for session_id in session_ids {
        let key = format!("antigravity:{session_id}");
        let (previous_native_store, previous_t3_store) = previous_antigravity_sources(state, &key);
        let retained = retained_catalog_title(state, &key);
        let retained_text = retained_value(&retained);
        let previous_t3_title = if previous_t3_store.is_some() {
            retained_text.clone()
        } else {
            None
        };
        let fact = result.facts.get(&key);
        let ambiguous = result.ambiguous.contains(&key);
        let fact_store = fact
            .and_then(|fact| fact.title_store.as_ref())
            .map(|store| store.to_string_lossy().into_owned());
        let prior_store_incomplete = previous_t3_store
            .as_ref()
            .is_none_or(|store| !result.completed_stores.contains(&PathBuf::from(store)));
        let retain_prior = previous_t3_title.is_some()
            && !ambiguous
            && (result.status == "retryable"
                || (fact_store != previous_t3_store && prior_store_incomplete));
        let t3_title = fact.and_then(|fact| fact.title.clone()).or_else(|| {
            if retain_prior {
                previous_t3_title.clone()
            } else {
                None
            }
        });
        let revoked = ambiguous
            || (result.ownership_complete
                && fact.is_none()
                && previous_t3_store
                    .as_ref()
                    .is_none_or(|store| result.completed_stores.contains(&PathBuf::from(store))));
        let native_outcome = native.get(session_id);
        let native_project = native_outcome.and_then(|outcome| outcome.project.clone());
        let native_project_resolved =
            native_outcome.is_some_and(|outcome| outcome.project_resolved);
        let native_parent = native_outcome.and_then(|outcome| outcome.parent_session_id.clone());
        let scan_fallback = state.scan_title_fallbacks.get(&key).cloned();
        if let Some(title) = t3_title {
            let t3_store = if fact.and_then(|fact| fact.title.as_ref()).is_some() {
                fact_store
            } else {
                previous_t3_store
            };
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    title: Some(title.clone()),
                    native_fallback: scan_fallback,
                    catalog_title: Some(title),
                    antigravity_catalog_source: Some(AntigravityCatalogTitleSource {
                        native: native_outcome
                            .and_then(|outcome| outcome.source.clone())
                            .or(previous_native_store),
                        t3: t3_store,
                    }),
                    t3_thread_revoked: revoked,
                    catalog_only: true,
                    project: native_project,
                    catalog_project_resolved: native_project_resolved,
                    parent_session_id: native_parent.clone(),
                    ..TitleAnswer::default()
                },
            );
            continue;
        }

        let native_title = native_outcome
            .filter(|outcome| outcome.title_evidence)
            .and_then(|outcome| outcome.title.clone());
        if previous_t3_title.is_some() && native_title.is_none() {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    native_fallback: scan_fallback,
                    catalog_title_null: true,
                    catalog_source: native_outcome.and_then(|outcome| outcome.source.clone()),
                    invalidated_catalog: previous_t3_title,
                    t3_thread_revoked: revoked,
                    catalog_only: true,
                    project: native_project.clone(),
                    catalog_project_resolved: native_project_resolved,
                    parent_session_id: native_parent.clone(),
                    ..TitleAnswer::default()
                },
            );
            continue;
        }

        if let Some(native_outcome) = native_outcome.filter(|outcome| outcome.title_evidence) {
            if let Some(title) = native_outcome.title.clone() {
                out.insert(
                    session_id.clone(),
                    TitleAnswer {
                        title: Some(title.clone()),
                        native_fallback: scan_fallback,
                        catalog_title: Some(title),
                        catalog_source: native_outcome.source.clone(),
                        t3_thread_revoked: revoked,
                        catalog_only: true,
                        project: native_project.clone(),
                        catalog_project_resolved: native_project_resolved,
                        parent_session_id: native_parent.clone(),
                        ..TitleAnswer::default()
                    },
                );
            } else {
                out.insert(
                    session_id.clone(),
                    TitleAnswer {
                        native_fallback: scan_fallback,
                        catalog_title_null: true,
                        catalog_source: native_outcome.source.clone(),
                        invalidated_catalog: retained_text,
                        t3_thread_revoked: revoked,
                        catalog_only: true,
                        project: native_project.clone(),
                        catalog_project_resolved: native_project_resolved,
                        parent_session_id: native_parent.clone(),
                        ..TitleAnswer::default()
                    },
                );
            }
        } else if revoked {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    t3_thread_revoked: true,
                    catalog_only: true,
                    project: native_project.clone(),
                    catalog_project_resolved: native_project_resolved,
                    parent_session_id: native_parent.clone(),
                    ..TitleAnswer::default()
                },
            );
        } else if native_outcome.is_some_and(|outcome| outcome.present) {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    catalog_only: true,
                    project: native_project,
                    catalog_project_resolved: native_project_resolved,
                    parent_session_id: native_parent.clone(),
                    ..TitleAnswer::default()
                },
            );
        }
    }
    out
}

impl SessionTitleState {
    pub fn seed_catalog_projects(&mut self, value: &Value) {
        self.catalog_projects = crate::sessionpropagation::normalized_catalog_projects(Some(value));
    }

    pub fn seed_catalog_project_fallbacks(&mut self, periods: &[(&str, &Value)]) {
        for (period_name, period) in periods {
            let Some(sessions) = period.get("sessions").and_then(Value::as_object) else {
                continue;
            };
            for (key, session) in sessions {
                let Some(label) = session
                    .get("projectLabel")
                    .and_then(Value::as_str)
                    .filter(|label| !label.is_empty())
                else {
                    continue;
                };
                self.catalog_project_fallback_labels.insert(
                    (String::from(*period_name), key.clone()),
                    String::from(label),
                );
            }
        }
    }

    pub fn seed_catalog_project_owned_keys(
        &mut self,
        keys: impl IntoIterator<Item = (String, String)>,
    ) {
        self.catalog_project_owned_keys.extend(keys);
    }

    pub fn from_anchor(t3_titles: Option<&Value>, catalog_title_sources: Option<&Value>) -> Self {
        let mut state = Self::default();
        if let Some(object) = t3_titles.and_then(Value::as_object) {
            for (key, value) in object {
                state
                    .t3_titles
                    .insert(key.clone(), value.as_str().map(str::to_string));
            }
        }
        if let Some(object) = catalog_title_sources.and_then(Value::as_object) {
            for (key, value) in object {
                if let Some(source) = value.as_str() {
                    state
                        .catalog_title_sources
                        .insert(key.clone(), source.to_string());
                } else if let Some(source) = value.as_object() {
                    state.antigravity_catalog_title_sources.insert(
                        key.clone(),
                        AntigravityCatalogTitleSource {
                            native: source
                                .get("native")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            t3: source.get("t3").and_then(Value::as_str).map(str::to_string),
                        },
                    );
                }
            }
        }
        state
    }

    pub fn ledger_values(&self) -> (Value, Value) {
        let mut titles = Map::new();
        for (key, value) in &self.t3_titles {
            titles.insert(
                key.clone(),
                value
                    .as_ref()
                    .map_or(Value::Null, |title| Value::String(title.clone())),
            );
        }
        let mut sources = Map::new();
        for (key, value) in &self.catalog_title_sources {
            sources.insert(key.clone(), Value::String(value.clone()));
        }
        for (key, value) in &self.antigravity_catalog_title_sources {
            let mut source = Map::new();
            if let Some(native) = &value.native {
                source.insert(String::from("native"), Value::String(native.clone()));
            }
            if let Some(t3) = &value.t3 {
                source.insert(String::from("t3"), Value::String(t3.clone()));
            }
            sources.insert(key.clone(), Value::Object(source));
        }
        (Value::Object(titles), Value::Object(sources))
    }

    pub fn propagation_metadata(&self) -> crate::sessionpropagation::PropagationMetadata {
        crate::sessionpropagation::PropagationMetadata {
            catalog_projects: self.catalog_projects.clone(),
            metadata_cache: self.metadata_cache.clone(),
            projects_from_today: false,
            scan_title_clears: HashSet::new(),
            invalidated_title_keys: self.invalidated_title_keys.clone(),
            t3_titles: self
                .t3_titles
                .iter()
                .filter_map(|(key, value)| value.as_ref().map(|title| (key.clone(), title.clone())))
                .collect(),
        }
    }

    pub fn seed_scan_title_fallbacks(&mut self, fallbacks: HashMap<String, String>) {
        for (key, title) in fallbacks {
            self.scan_title_fallbacks.entry(key).or_insert(title);
        }
    }

    fn capture_fallbacks(&mut self, periods: &Map<String, Value>) {
        for period in periods.values() {
            let Some(sessions) = period.get("sessions").and_then(Value::as_object) else {
                continue;
            };
            for (key, session) in sessions {
                if self.scan_title_fallbacks.contains_key(key) {
                    continue;
                }
                if let Some(title) = session
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|title| !title.is_empty())
                {
                    self.scan_title_fallbacks
                        .insert(key.clone(), title.to_string());
                }
            }
        }
    }
}

fn json_scalar_number(value: f64) -> Value {
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

fn normalized_transcript_latest_model(model: &Value, client: &str) -> Value {
    usage_rs::port::normalize_latest_model(Some(vec![
        model.clone(),
        Value::String(String::from(client)),
    ]))
    .expect("latest model normalization is total")
}

fn normalized_claude_reasoning_effort(value: &Value) -> Value {
    usage_rs::sessionlive_port::normalize_reasoning_effort(value.clone())
        .expect("reasoning effort normalization is total")
}

fn normalized_claude_prompt_cache(value: &Value) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    let Some(object) = value.as_object() else {
        return Value::Null;
    };
    let observed_at = object
        .get("observedAt")
        .and_then(Value::as_str)
        .filter(|text| jssemantics::parse_iso_ms(text).is_some());
    let ttl = object
        .get("ttlSeconds")
        .and_then(Value::as_f64)
        .filter(|ttl| matches!(*ttl, 300.0 | 1800.0 | 3600.0));
    let (Some(observed_at), Some(ttl)) = (observed_at, ttl) else {
        return Value::Null;
    };
    serde_json::json!({
        "observedAt": observed_at,
        "ttlSeconds": ttl as u64,
    })
}

fn claude_row_last_used_ms(row: &Map<String, Value>) -> Option<i64> {
    let text = row.get("lastUsedAt").and_then(Value::as_str)?;
    jssemantics::parse_lenient_date_ms(text)
}

fn should_read_claude_context(last_used_ms: Option<i64>, now_ms: i64) -> bool {
    let Some(last) = last_used_ms else {
        return false;
    };
    last >= now_ms - 30 * 60 * 1000
}

fn insert_transcript_evidence_into_row(
    row: &mut Map<String, Value>,
    answer: &TitleAnswer,
    metadata_now_ms: i64,
    client: &str,
) {
    if let Some(kind) = answer.session_kind {
        row.insert(String::from("sessionKind"), Value::String(kind.to_string()));
    }
    if let Some(model) = &answer.latest_model {
        row.insert(
            String::from("latestModel"),
            normalized_transcript_latest_model(model, client),
        );
    }
    if let Some(effort) = &answer.reasoning_effort {
        row.insert(
            String::from("reasoningEffort"),
            normalized_claude_reasoning_effort(effort),
        );
    }
    if let Some(cache) = &answer.prompt_cache {
        row.insert(
            String::from("promptCache"),
            normalized_claude_prompt_cache(cache),
        );
    }
    if client == "codex"
        && let Some(waiting) = answer.waiting_for_input
    {
        row.insert(String::from("waitingForInput"), Value::Bool(waiting));
    }
    if let Some((tokens, window)) = answer.context
        && (client == "catpaw"
            || should_read_claude_context(
                answer
                    .last_used_at
                    .as_deref()
                    .and_then(jssemantics::parse_lenient_date_ms)
                    .or_else(|| claude_row_last_used_ms(row)),
                metadata_now_ms,
            ))
    {
        let valid = tokens > 0.0 && window > 0.0;
        row.insert(
            String::from("contextTokens"),
            json_scalar_number(if valid { tokens } else { 0.0 }),
        );
        row.insert(
            String::from("contextWindow"),
            json_scalar_number(if valid { window } else { 0.0 }),
        );
    }
}

fn insert_turn_metadata(meta: &mut Map<String, Value>, answer: &TitleAnswer) {
    if let Some(model) = &answer.latest_model {
        meta.insert(String::from("latestModel"), model.clone());
    }
    if let Some(effort) = &answer.reasoning_effort {
        meta.insert(String::from("reasoningEffort"), effort.clone());
    }
    if let Some(cache) = &answer.prompt_cache {
        meta.insert(String::from("promptCache"), cache.clone());
    }
    if let Some((tokens, window)) = answer.context {
        meta.insert(String::from("contextTokens"), json_scalar_number(tokens));
        meta.insert(String::from("contextWindow"), json_scalar_number(window));
    }
    if let Some(waiting) = answer.waiting_for_input {
        meta.insert(String::from("waitingForInput"), Value::Bool(waiting));
    }
    if !answer.turn_state_authoritative {
        return;
    }
    if let Some(title) = &answer.title {
        meta.insert(String::from("title"), Value::String(title.clone()));
    }
    if let Some(ended) = answer.turn_ended {
        meta.insert(String::from("turnEnded"), Value::Bool(ended));
    }
    if let Some(last_used_at) = &answer.turn_last_used_at {
        meta.insert(
            String::from("lastUsedAt"),
            Value::String(last_used_at.clone()),
        );
    }
}

fn insert_catalog_metadata(meta: &mut Map<String, Value>, answer: &TitleAnswer) {
    if let Some(parent) = &answer.parent_session_id {
        meta.insert(
            String::from("parentSessionId"),
            Value::String(parent.clone()),
        );
    }
    if let Some((project_id, project_label)) = &answer.project {
        meta.insert(String::from("projectId"), Value::String(project_id.clone()));
        if !project_label.is_empty() {
            meta.insert(
                String::from("projectLabel"),
                Value::String(project_label.clone()),
            );
        }
    }
    if answer.catalog_project_resolved {
        meta.insert(String::from("catalogProjectResolved"), Value::Bool(true));
    }
}

fn catalog_project_entries_mut<'a>(
    catalog_projects: &'a mut Value,
    period_name: &str,
) -> &'a mut Map<String, Value> {
    catalog_projects
        .get_mut(period_name)
        .and_then(Value::as_object_mut)
        .expect("catalog project period entries are normalized")
}

fn apply_catalog_project_to_row(
    period_name: &str,
    key: &str,
    row: &mut Map<String, Value>,
    answer: &TitleAnswer,
    state: &mut SessionTitleState,
) {
    let has_project = row
        .get("projectId")
        .and_then(Value::as_str)
        .is_some_and(|project| !project.is_empty());
    let owned = state
        .catalog_project_owned_keys
        .contains(&(period_name.to_string(), key.to_string()));
    if let Some((project_id, project_label)) = &answer.project
        && (!has_project || owned)
    {
        row.insert(String::from("projectId"), Value::String(project_id.clone()));
        if !project_label.is_empty() {
            row.insert(
                String::from("projectLabel"),
                Value::String(project_label.clone()),
            );
        } else {
            row.shift_remove("projectLabel");
        }
        state
            .catalog_project_owned_keys
            .insert((period_name.to_string(), key.to_string()));
        catalog_project_entries_mut(&mut state.catalog_projects, period_name)
            .insert(key.to_string(), Value::String(project_id.clone()));
        return;
    }
    if owned && answer.catalog_project_resolved {
        row.shift_remove("projectId");
        row.shift_remove("projectLabel");
        catalog_project_entries_mut(&mut state.catalog_projects, period_name).remove(key);
        return;
    }
    let anchored_project = state
        .catalog_projects
        .get(period_name)
        .and_then(Value::as_object)
        .and_then(|entries| entries.get(key))
        .and_then(Value::as_str)
        .map(str::to_string);
    if !has_project
        && !answer.catalog_project_resolved
        && let Some(project_id) = anchored_project
    {
        row.insert(String::from("projectId"), Value::String(project_id.clone()));
        let label = state
            .catalog_projects
            .get("labels")
            .and_then(Value::as_object)
            .and_then(|labels| labels.get(&project_id))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                state
                    .catalog_project_fallback_labels
                    .get(&(period_name.to_string(), key.to_string()))
                    .cloned()
            });
        if let Some(label) = label {
            row.insert(String::from("projectLabel"), Value::String(label));
        } else {
            row.shift_remove("projectLabel");
        }
        state
            .catalog_project_owned_keys
            .insert((period_name.to_string(), key.to_string()));
    } else if !owned {
        catalog_project_entries_mut(&mut state.catalog_projects, period_name).remove(key);
    }
}

pub fn apply_session_title_metadata(
    periods: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut SessionTitleState,
    capture_scan_fallbacks: bool,
) {
    let mut cache = SessionTitleCache::default();
    apply_session_title_metadata_with_cache_and_projects(
        periods,
        home,
        env,
        state,
        capture_scan_fallbacks,
        &mut cache,
        CatalogProjectContext {
            resolve_projects: true,
            data_dir: home,
            windows_file_urls: crate::pricing::host_platform() == "win32",
        },
    );
}

pub fn apply_session_title_metadata_with_cache(
    periods: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut SessionTitleState,
    capture_scan_fallbacks: bool,
    title_cache: &mut SessionTitleCache,
) {
    apply_session_title_metadata_with_cache_and_projects(
        periods,
        home,
        env,
        state,
        capture_scan_fallbacks,
        title_cache,
        CatalogProjectContext {
            resolve_projects: true,
            data_dir: home,
            windows_file_urls: crate::pricing::host_platform() == "win32",
        },
    );
}

pub fn apply_session_title_metadata_with_cache_and_projects(
    periods: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut SessionTitleState,
    capture_scan_fallbacks: bool,
    title_cache: &mut SessionTitleCache,
    project_context: CatalogProjectContext<'_>,
) {
    apply_session_title_metadata_with_cache_projects_and_now(
        periods,
        home,
        env,
        state,
        capture_scan_fallbacks,
        title_cache,
        project_context,
        crate::runtime::now_ms(),
    );
}

#[allow(clippy::too_many_arguments)]
pub fn apply_session_title_metadata_with_cache_projects_and_now(
    periods: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut SessionTitleState,
    capture_scan_fallbacks: bool,
    title_cache: &mut SessionTitleCache,
    project_context: CatalogProjectContext<'_>,
    metadata_now_ms: i64,
) {
    apply_session_title_metadata_scoped(
        periods,
        home,
        env,
        state,
        capture_scan_fallbacks,
        title_cache,
        project_context,
        metadata_now_ms,
        false,
    );
}

/// JS `applySessionMetadata(periods, home, { scopedHome: true, resolveProjects })`
/// for a WSL distro home: the host's env roots must not redirect any lookup away
/// from the distro, so every resolver reads only the defaults under `home`.
/// Project paths there are Linux paths, never Windows file URIs, and the T3
/// parent links resolve against the same home afterwards.
pub fn decorate_scoped_home_periods(
    periods: &mut Map<String, Value>,
    home: &Path,
    resolve_projects: bool,
    data_dir: &Path,
    metadata_now_ms: i64,
) {
    let no_env = HashMap::new();
    apply_session_title_metadata_scoped(
        periods,
        home,
        &no_env,
        &mut SessionTitleState::default(),
        false,
        &mut SessionTitleCache::default(),
        CatalogProjectContext {
            resolve_projects,
            data_dir,
            windows_file_urls: false,
        },
        metadata_now_ms,
        true,
    );
    crate::t3parents::apply_t3_session_parents(
        periods,
        home,
        &no_env,
        &mut crate::t3parents::T3ParentState::default(),
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn apply_session_title_metadata_scoped(
    periods: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut SessionTitleState,
    capture_scan_fallbacks: bool,
    title_cache: &mut SessionTitleCache,
    project_context: CatalogProjectContext<'_>,
    metadata_now_ms: i64,
    scoped_home: bool,
) {
    let no_env = HashMap::new();
    let env = if scoped_home { &no_env } else { env };
    let use_env_roots = !scoped_home;
    let host_platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        _ => "linux",
    };
    if capture_scan_fallbacks {
        state.capture_fallbacks(periods);
    }
    let refs = session_refs(periods);
    let claude_ids = refs
        .iter()
        .filter(|(client, _)| client == "claude")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let codex_ids = refs
        .iter()
        .filter(|(client, _)| client == "codex")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let codebuddy_ids = refs
        .iter()
        .filter(|(client, _)| client == "codebuddy")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let workbuddy_ids = refs
        .iter()
        .filter(|(client, _)| client == "workbuddy")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let droid_ids = refs
        .iter()
        .filter(|(client, _)| client == "droid")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let devin_ids = refs
        .iter()
        .filter(|(client, _)| client == "devin")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let zcode_ids = refs
        .iter()
        .filter(|(client, _)| client == "zcode")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let opencode_ids = refs
        .iter()
        .filter(|(client, _)| client == "opencode")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let grok_ids = refs
        .iter()
        .filter(|(client, _)| client == "grok")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let kimi_ids = refs
        .iter()
        .filter(|(client, _)| client == "kimi")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let dsh_ids = refs
        .iter()
        .filter(|(client, _)| client == "dsh")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let catpaw_ids = refs
        .iter()
        .filter(|(client, _)| client == "catpaw")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let antigravity_ids = refs
        .iter()
        .filter(|(client, _)| client == "antigravity")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let mut answers = HashMap::<String, TitleAnswer>::new();
    let claude_attributed = sessions_with_project(periods, "claude");
    for (key, answer) in resolve_claude_titles(
        &claude_ids,
        home,
        env,
        state,
        &mut title_cache.claude,
        project_context,
        &claude_attributed,
    ) {
        answers.insert(format!("claude:{key}"), answer);
    }
    for (key, answer) in resolve_codex_titles(
        &codex_ids,
        home,
        env,
        &mut title_cache.codex,
        periods,
        metadata_now_ms,
        project_context,
    ) {
        answers.insert(format!("codex:{key}"), answer);
    }
    for (key, answer) in resolve_buddy_titles(
        "codebuddy",
        &codebuddy_ids,
        home,
        &mut title_cache.buddy,
        periods,
        project_context,
        metadata_now_ms,
    ) {
        answers.insert(format!("codebuddy:{key}"), answer);
    }
    for (key, answer) in resolve_buddy_titles(
        "workbuddy",
        &workbuddy_ids,
        home,
        &mut title_cache.buddy,
        periods,
        project_context,
        metadata_now_ms,
    ) {
        answers.insert(format!("workbuddy:{key}"), answer);
    }
    for (key, answer) in resolve_droid_index_titles(&droid_ids, home, project_context) {
        answers.insert(format!("droid:{key}"), answer);
    }
    for (key, answer) in resolve_devin_titles_with_env_roots(
        &devin_ids,
        home,
        env,
        &mut title_cache.devin,
        project_context,
        use_env_roots,
    ) {
        answers.insert(format!("devin:{key}"), answer);
    }
    for (key, answer) in resolve_zcode_titles(&zcode_ids, home, &mut title_cache.zcode) {
        answers.insert(format!("zcode:{key}"), answer);
    }
    for (key, answer) in resolve_opencode_titles_with_env_roots(
        &opencode_ids,
        home,
        env,
        project_context,
        use_env_roots,
    ) {
        answers.insert(format!("opencode:{key}"), answer);
    }
    for (key, answer) in
        resolve_grok_titles_with_env_roots(&grok_ids, home, env, project_context, use_env_roots)
    {
        answers.insert(format!("grok:{key}"), answer);
    }
    for (key, answer) in resolve_kimi_titles_with_env_roots(
        &kimi_ids,
        home,
        env,
        project_context,
        use_env_roots,
        host_platform,
    ) {
        answers.insert(format!("kimi:{key}"), answer);
    }
    for (key, answer) in resolve_dsh_titles(
        &dsh_ids,
        home,
        env,
        &mut title_cache.dsh,
        project_context,
        metadata_now_ms,
        use_env_roots,
    ) {
        answers.insert(format!("dsh:{key}"), answer);
    }
    for (session_id, context) in crate::catpawcontext::resolve_catpaw_session_contexts(
        &catpaw_ids,
        home,
        env,
        crate::pricing::host_platform(),
        periods,
        metadata_now_ms,
        &mut title_cache.catpaw,
    ) {
        answers.insert(
            format!("catpaw:{session_id}"),
            TitleAnswer {
                context: Some((context.context_tokens, context.context_window)),
                ..TitleAnswer::default()
            },
        );
    }
    for (key, answer) in resolve_antigravity_titles(
        &antigravity_ids,
        home,
        env,
        state,
        &mut title_cache.antigravity,
        project_context,
    ) {
        answers.insert(format!("antigravity:{key}"), answer);
    }
    let cursor_ids = refs
        .iter()
        .filter(|(client, _)| client == "cursor")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    for (key, answer) in resolve_cursor_titles(
        &cursor_ids,
        home,
        env,
        &mut title_cache.cursor,
        periods,
        metadata_now_ms as f64,
        &state.metadata_cache,
    ) {
        answers.insert(format!("cursor:{key}"), answer);
    }

    for (key, answer) in &answers {
        if answer.catalog_title_null || answer.invalidated_catalog.is_some() {
            state.invalidated_title_keys.insert(key.clone());
            state.t3_titles.insert(key.clone(), None);
            let mut meta = Map::new();
            meta.insert(String::from("catalogOnly"), Value::Bool(true));
            meta.insert(String::from("catalogTitle"), Value::Null);
            if let Some(old) = &answer.invalidated_catalog {
                meta.insert(String::from("invalidatedTitle"), Value::String(old.clone()));
            }
            if let Some(source) = &answer.catalog_source {
                state
                    .catalog_title_sources
                    .insert(key.clone(), source.clone());
                state.antigravity_catalog_title_sources.remove(key);
                meta.insert(
                    String::from("catalogTitleSource"),
                    Value::String(source.clone()),
                );
            }
            if answer.t3_thread_revoked {
                meta.insert(String::from("t3ThreadRevoked"), Value::Bool(true));
            }
            insert_catalog_metadata(&mut meta, answer);
            insert_turn_metadata(&mut meta, answer);
            state
                .metadata_cache
                .insert(key.clone(), Value::Object(meta));
        } else if let Some(catalog) = &answer.catalog_title {
            state.invalidated_title_keys.remove(key);
            state.t3_titles.insert(key.clone(), Some(catalog.clone()));
            if let Some(source) = &answer.catalog_source {
                state
                    .catalog_title_sources
                    .insert(key.clone(), source.clone());
                state.antigravity_catalog_title_sources.remove(key);
            }
            if let Some(source) = &answer.antigravity_catalog_source {
                state
                    .antigravity_catalog_title_sources
                    .insert(key.clone(), source.clone());
                state.catalog_title_sources.remove(key);
            }
            let mut meta = Map::new();
            meta.insert(String::from("title"), Value::String(catalog.clone()));
            meta.insert(String::from("catalogTitle"), Value::String(catalog.clone()));
            meta.insert(String::from("catalogOnly"), Value::Bool(true));
            if let Some(source) = &answer.catalog_source {
                meta.insert(
                    String::from("catalogTitleSource"),
                    Value::String(source.clone()),
                );
                if source == T3_TITLE_SOURCE {
                    meta.insert(String::from("t3Title"), Value::String(catalog.clone()));
                }
            }
            if let Some(source) = &answer.antigravity_catalog_source {
                let mut provenance = Map::new();
                if let Some(native) = &source.native {
                    provenance.insert(String::from("native"), Value::String(native.clone()));
                }
                if let Some(t3) = &source.t3 {
                    provenance.insert(String::from("t3"), Value::String(t3.clone()));
                }
                meta.insert(
                    String::from("catalogTitleSource"),
                    Value::Object(provenance),
                );
                meta.insert(String::from("t3Title"), Value::String(catalog.clone()));
            }
            if let Some(native) = &answer.native_fallback {
                meta.insert(String::from("titleFallback"), Value::String(native.clone()));
            }
            if answer.t3_thread_revoked {
                meta.insert(String::from("t3ThreadRevoked"), Value::Bool(true));
            }
            insert_catalog_metadata(&mut meta, answer);
            insert_turn_metadata(&mut meta, answer);
            state
                .metadata_cache
                .insert(key.clone(), Value::Object(meta));
        } else if answer.t3_thread_revoked {
            let mut meta = Map::new();
            if answer.catalog_only {
                meta.insert(String::from("catalogOnly"), Value::Bool(true));
            }
            meta.insert(String::from("t3ThreadRevoked"), Value::Bool(true));
            insert_catalog_metadata(&mut meta, answer);
            insert_turn_metadata(&mut meta, answer);
            state
                .metadata_cache
                .insert(key.clone(), Value::Object(meta));
        } else if answer.catalog_only {
            let mut meta = Map::new();
            meta.insert(String::from("catalogOnly"), Value::Bool(true));
            insert_catalog_metadata(&mut meta, answer);
            insert_turn_metadata(&mut meta, answer);
            state
                .metadata_cache
                .insert(key.clone(), Value::Object(meta));
        } else if answer.turn_state_authoritative
            || answer.latest_model.is_some()
            || answer.reasoning_effort.is_some()
            || answer.prompt_cache.is_some()
            || answer.context.is_some()
            || answer.turn_ended.is_some()
        {
            let mut meta = Map::new();
            insert_catalog_metadata(&mut meta, answer);
            insert_turn_metadata(&mut meta, answer);
            if let Some(started_at) = &answer.started_at {
                meta.insert(String::from("startedAt"), Value::String(started_at.clone()));
            }
            if let Some(last_used_at) = &answer.last_used_at {
                meta.insert(
                    String::from("lastUsedAt"),
                    Value::String(last_used_at.clone()),
                );
            }
            state
                .metadata_cache
                .insert(key.clone(), Value::Object(meta));
        }
    }

    for (period_name, period) in periods.iter_mut() {
        let Some(sessions) = period.get_mut("sessions").and_then(Value::as_object_mut) else {
            continue;
        };
        for (key, session) in sessions.iter_mut() {
            let Some(row) = session.as_object_mut() else {
                continue;
            };
            let Some(answer) = answers.get(key) else {
                continue;
            };
            if let Some(parent) = &answer.parent_session_id
                && Some(parent.as_str()) != row.get("sessionId").and_then(Value::as_str)
                && !crate::t3identity::truthy_json(row.get("parentSessionId"))
            {
                row.insert(
                    String::from("parentSessionId"),
                    Value::String(parent.clone()),
                );
            }
            if let Some(started_at) = &answer.started_at {
                let meta_ms = jssemantics::parse_lenient_date_ms(started_at);
                let current_ms = row
                    .get("startedAt")
                    .and_then(Value::as_str)
                    .and_then(jssemantics::parse_lenient_date_ms);
                if row
                    .get("startedAt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
                    || (meta_ms.is_some() && current_ms.is_some_and(|old| meta_ms < Some(old)))
                {
                    row.insert(String::from("startedAt"), Value::String(started_at.clone()));
                }
            }
            if let Some(last_used_at) = &answer.last_used_at {
                let meta_ms = jssemantics::parse_lenient_date_ms(last_used_at);
                let current_ms = row
                    .get("lastUsedAt")
                    .and_then(Value::as_str)
                    .and_then(jssemantics::parse_lenient_date_ms);
                if row
                    .get("lastUsedAt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
                    || (meta_ms.is_some() && current_ms.is_some_and(|old| meta_ms > Some(old)))
                {
                    row.insert(
                        String::from("lastUsedAt"),
                        Value::String(last_used_at.clone()),
                    );
                }
            }
            apply_catalog_project_to_row(period_name, key, row, answer, state);
            if answer.t3_thread_revoked {
                crate::t3identity::revoke_t3_session_links(row);
            }
            if answer.turn_state_authoritative {
                if let Some(last_used_at) = &answer.turn_last_used_at {
                    let meta_ms = cursor_timestamp_ms(Some(&Value::String(last_used_at.clone())));
                    let current = row.get("lastUsedAt");
                    let current_ms = current.and_then(|value| cursor_timestamp_ms(Some(value)));
                    let renews = !crate::t3identity::truthy_json(current)
                        || (meta_ms.is_some() && current_ms.is_some_and(|old| meta_ms > Some(old)));
                    if renews {
                        row.insert(
                            String::from("lastUsedAt"),
                            Value::String(last_used_at.clone()),
                        );
                    }
                }
                if let Some(ended) = answer.turn_ended {
                    row.insert(String::from("turnEnded"), Value::Bool(ended));
                } else {
                    row.shift_remove("turnEnded");
                }
            } else if let Some(ended) = answer.turn_ended {
                row.entry(String::from("turnEnded"))
                    .or_insert(Value::Bool(ended));
            }
            let client = key
                .split_once(':')
                .map(|(client, _)| client)
                .unwrap_or_default();
            insert_transcript_evidence_into_row(row, answer, metadata_now_ms, client);
            if answer.catalog_title_null || answer.invalidated_catalog.is_some() {
                if let Some(native) = answer
                    .native_fallback
                    .as_ref()
                    .or_else(|| state.scan_title_fallbacks.get(key))
                    .filter(|title| !title.is_empty())
                {
                    row.insert(
                        String::from("title"),
                        Value::String(canonical_title(native)),
                    );
                } else {
                    row.shift_remove("title");
                }
                continue;
            }
            if let Some(title) = &answer.title {
                let title = if answer.preserve_title {
                    title.clone()
                } else {
                    canonical_title(title)
                };
                row.insert(String::from("title"), Value::String(title));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("tm-sessiontitles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn codex_thread_candidates_expand_rollout_ids() {
        let id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174000-extra";
        assert!(
            thread_id_candidates(id)
                .contains(&String::from("123e4567-e89b-42d3-a456-426614174000"))
        );
    }

    #[test]
    fn claude_transcript_prefers_custom_title_and_never_returns_prompt_text() {
        let root = temp_root("transcript");
        let file = root.join("s.jsonl");
        std::fs::write(
            &file,
            concat!(
                "{\"type\":\"user\",\"message\":{\"content\":\"private prompt\"}}\n",
                "{\"type\":\"ai-title\",\"aiTitle\":\" ai   title \"}\n",
                "{\"type\":\"custom-title\",\"customTitle\":\" custom   title \"}\n"
            ),
        )
        .unwrap();
        assert_eq!(scan_claude_transcript_title(&file), "custom title");
    }

    fn write_claude_transcript(root: &Path, session_id: &str, bytes: &[u8]) -> PathBuf {
        let project = root.join(".claude/projects/project");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join(format!("{session_id}.jsonl"));
        std::fs::write(&file, bytes).unwrap();
        file
    }

    fn append_file(file: &Path, bytes: &[u8]) {
        use std::io::Write;
        let mut output = std::fs::OpenOptions::new().append(true).open(file).unwrap();
        output.write_all(bytes).unwrap();
    }

    fn apply_claude_row(
        root: &Path,
        state: &mut SessionTitleState,
        session_id: &str,
        mut row: Value,
    ) -> Value {
        let env = HashMap::new();
        let mut periods = Map::new();
        row["client"] = Value::String(String::from("claude"));
        row["sessionId"] = Value::String(String::from(session_id));
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {format!("claude:{session_id}"): row}}),
        );
        apply_session_title_metadata(&mut periods, root, &env, state, true);
        periods["today"]["sessions"][format!("claude:{session_id}")].clone()
    }

    #[test]
    fn claude_session_project_comes_from_the_transcript_cwd_when_the_scan_has_none() {
        let root = temp_root("claude-project-from-cwd");
        write_claude_transcript(
            &root,
            "gone-dir",
            br#"{"type":"last-prompt","sessionId":"gone-dir"}
{"type":"user","cwd":"/definitely/missing/MacNativeGames","sessionId":"gone-dir"}
"#,
        );
        let mut state = SessionTitleState::default();
        let row = apply_claude_row(&root, &mut state, "gone-dir", serde_json::json!({}));
        let expected =
            crate::sessionmeta::project_identity("/definitely/missing/MacNativeGames", &root);
        assert_eq!(row["projectLabel"], "MacNativeGames");
        assert_eq!(row["projectId"], expected["projectId"]);
    }

    #[test]
    fn claude_scan_attributed_session_keeps_its_project_and_skips_the_head_read() {
        let root = temp_root("claude-project-attributed");
        write_claude_transcript(
            &root,
            "scanned",
            br#"{"type":"user","cwd":"/definitely/missing/FromTranscript","sessionId":"scanned"}
"#,
        );
        crate::testprobe::clear();
        let mut state = SessionTitleState::default();
        let row = apply_claude_row(
            &root,
            &mut state,
            "scanned",
            serde_json::json!({"projectId":"scan-project","projectLabel":"Scan"}),
        );
        assert_eq!(row["projectId"], "scan-project");
        assert_eq!(row["projectLabel"], "Scan");
        assert_eq!(
            crate::testprobe::byte_count("claude-project-head-bytes"),
            0,
            "a scan-attributed session never reads the transcript head"
        );
    }

    #[test]
    fn claude_session_project_is_not_resolved_when_projects_are_disabled() {
        let root = temp_root("claude-project-disabled");
        write_claude_transcript(
            &root,
            "off",
            br#"{"type":"user","cwd":"/definitely/missing/Hidden","sessionId":"off"}
"#,
        );
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {"claude:off": {"client": "claude", "sessionId": "off"}}}),
        );
        let mut cache = SessionTitleCache::default();
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            &root,
            &HashMap::new(),
            &mut SessionTitleState::default(),
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
        );
        let row = &periods["today"]["sessions"]["claude:off"];
        assert!(row.get("projectId").is_none() && row.get("projectLabel").is_none());
    }

    /// Scenarios and expectations come from running the real JS
    /// `readSessionMeta` over the same `threads` table: `thread_source` decides
    /// first (`user` beats everything), then the serialized `source`; a review
    /// thread is classified and carries no title, model or effort.
    #[test]
    fn codex_background_review_threads_are_classified_like_the_js_catalog() {
        #[allow(clippy::type_complexity)]
        let threads: &[(&str, &str, &str, &str, &str, &str, &str)] = &[
            (
                "t-guardian-source",
                "",
                "",
                "guardian_review",
                "",
                "gpt-5",
                "high",
            ),
            ("t-guardian-upper", "", "", "GUARDIAN_REVIEW", "", "", ""),
            (
                "t-guardian-spaced",
                "",
                "",
                "  guardian_review  ",
                "",
                "",
                "",
            ),
            (
                "t-user-wins",
                "N",
                "T",
                "user",
                "{\"other\":\"guardian\"}",
                "gpt-5",
                "high",
            ),
            (
                "t-user-upper-wins",
                "N",
                "T",
                "USER",
                "{\"other\":\"guardian\"}",
                "",
                "",
            ),
            (
                "t-json-other",
                "",
                "",
                "",
                "{\"other\":\"guardian\"}",
                "gpt-5",
                "high",
            ),
            (
                "t-json-spaced",
                "",
                "",
                "",
                "{ \"other\" :  \"guardian\" }",
                "",
                "",
            ),
            (
                "t-json-tabbed",
                "",
                "",
                "",
                "{\"other\"\t:\n\"guardian\"}",
                "",
                "",
            ),
            (
                "t-json-upper",
                "",
                "",
                "",
                "{\"OTHER\":\"GUARDIAN\"}",
                "",
                "",
            ),
            (
                "t-json-inner-space",
                "",
                "Plain",
                "",
                "{\"ot her\":\"guard ian\"}",
                "",
                "",
            ),
            (
                "t-json-substring",
                "",
                "Plain",
                "",
                "{\"other\":\"guardian-extra\"}",
                "",
                "",
            ),
            (
                "t-normal",
                "Named",
                "T",
                "cli",
                "{\"subagent\":\"x\"}",
                "gpt-5",
                "high",
            ),
            ("t-empty", "", "", "", "", "", ""),
        ];
        #[allow(clippy::type_complexity)]
        let expected: &[(
            &str,
            Option<(Option<&str>, Option<&str>, Option<&str>, Option<&str>)>,
        )] = &[
            (
                "t-guardian-source",
                Some((Some("background-review"), None, None, None)),
            ),
            (
                "t-guardian-upper",
                Some((Some("background-review"), None, None, None)),
            ),
            (
                "t-guardian-spaced",
                Some((Some("background-review"), None, None, None)),
            ),
            (
                "t-user-wins",
                Some((None, Some("N"), Some("gpt-5"), Some("high"))),
            ),
            ("t-user-upper-wins", Some((None, Some("N"), None, None))),
            (
                "t-json-other",
                Some((Some("background-review"), None, None, None)),
            ),
            (
                "t-json-spaced",
                Some((Some("background-review"), None, None, None)),
            ),
            (
                "t-json-tabbed",
                Some((Some("background-review"), None, None, None)),
            ),
            (
                "t-json-upper",
                Some((Some("background-review"), None, None, None)),
            ),
            (
                "t-json-inner-space",
                Some((None, Some("Plain"), None, None)),
            ),
            ("t-json-substring", Some((None, Some("Plain"), None, None))),
            (
                "t-normal",
                Some((None, Some("Named"), Some("gpt-5"), Some("high"))),
            ),
            ("t-empty", None),
        ];
        let root = temp_root("codex-background-review");
        let db_path = root.join(".codex").join("state_5.sqlite");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE threads (id, name, title, thread_source, source, model, reasoning_effort)",
        )
        .unwrap();
        for thread in threads {
            db.execute(
                "INSERT INTO threads VALUES (?,?,?,?,?,?,?)",
                rusqlite::params![
                    thread.0, thread.1, thread.2, thread.3, thread.4, thread.5, thread.6
                ],
            )
            .unwrap();
        }
        drop(db);
        let ids = threads
            .iter()
            .map(|thread| thread.0.to_string())
            .collect::<Vec<_>>();
        let catalog = read_codex_catalog(&ids, &root, &HashMap::new());
        for (id, want) in expected {
            let got = catalog.get(*id).map(|row| {
                (
                    row.session_kind,
                    (!row.title.is_empty()).then_some(row.title.as_str()),
                    row.latest_model.as_ref().and_then(Value::as_str),
                    row.reasoning_effort.as_ref().and_then(Value::as_str),
                )
            });
            assert_eq!(&got, want, "{id}");
        }
    }

    #[test]
    fn claude_transcript_turn_end_states_and_prompt_reopen() {
        let root = temp_root("claude-turn-branches");
        let file = write_claude_transcript(
            &root,
            "s",
            br#"{"type":"assistant","message":{"stop_reason":"end_turn"}}
"#,
        );
        let mut cache = ClaudeTitleCache::default();
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            Some(true)
        );

        append_file(
            &file,
            br#"{"type":"assistant","message":{"content":[{"type":"text","text":"streaming"}]}}
{"type":"assistant","message":{"stop_reason":null}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"private tool output"}]}}
{"type":"user","isMeta":true,"message":{"content":"private meta prompt"}}
{"type":"system","subtype":"compact_boundary","message":{"content":"private compact prompt"}}
"#,
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            Some(true),
            "missing/null stop reasons, tool results, meta records and compaction do not reopen the turn"
        );

        append_file(
            &file,
            br#"{"type":"user","message":{"content":" genuine next prompt "}}
"#,
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            Some(false),
            "a genuine user prompt reopens the previously ended turn"
        );
        append_file(
            &file,
            br#"{"type":"assistant","message":{"stop_reason":"tool_use"}}
{"type":"assistant","message":{"stop_reason":"stop_sequence"}}
"#,
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            Some(true),
            "tool_use is mid-turn while a later non-tool stop reason ends it"
        );
    }

    #[test]
    fn claude_turn_state_false_clears_true_and_authoritative_absence_clears_rows() {
        let root = temp_root("claude-turn-application");
        let file = write_claude_transcript(
            &root,
            "s",
            br#"{"type":"assistant","message":{"stop_reason":"end_turn"}}
"#,
        );
        let mut state = SessionTitleState::default();
        let row = apply_claude_row(
            &root,
            &mut state,
            "s",
            serde_json::json!({"totalTokens":1,"turnEnded":false}),
        );
        assert_eq!(row["turnEnded"], true);

        append_file(
            &file,
            br#"{"type":"assistant","message":{"stop_reason":"tool_use"}}
"#,
        );
        let row = apply_claude_row(
            &root,
            &mut state,
            "s",
            serde_json::json!({"totalTokens":1,"turnEnded":true}),
        );
        assert_eq!(
            row["turnEnded"], false,
            "transcript evidence outranks and clears a scan-native true"
        );

        std::fs::write(
            &file,
            br#"{"type":"ai-title","aiTitle":"Safe title"}
"#,
        )
        .unwrap();
        let row = apply_claude_row(
            &root,
            &mut state,
            "s",
            serde_json::json!({"totalTokens":1,"turnEnded":false}),
        );
        assert!(
            row.get("turnEnded").is_none(),
            "a readable transcript without boundary evidence is authoritative empty evidence"
        );
        assert_eq!(row["title"], "Safe title");

        let _ = std::fs::remove_file(&file);
        let row = apply_claude_row(
            &root,
            &mut state,
            "s",
            serde_json::json!({"totalTokens":1,"turnEnded":true}),
        );
        assert_eq!(
            row["turnEnded"], true,
            "a missing transcript is no evidence and leaves the row untouched"
        );
    }

    #[test]
    fn claude_t3_title_without_transcript_does_not_touch_turn_evidence() {
        let root = temp_root("claude-t3-turn");
        let db = write_t3_v2_store(&root);
        insert_t3_v2(&db, "app", "s", "T3 title", "claudeAgent");
        drop(db);
        let mut state = SessionTitleState::default();
        let row = apply_claude_row(
            &root,
            &mut state,
            "s",
            serde_json::json!({"totalTokens":1,"turnEnded":true}),
        );
        assert_eq!(row["title"], "T3 title");
        assert_eq!(
            row["turnEnded"], true,
            "a T3 title-only answer is not turn-state evidence"
        );

        write_claude_transcript(
            &root,
            "s",
            br#"{"type":"assistant","message":{"stop_reason":"tool_use"}}
"#,
        );
        let row = apply_claude_row(
            &root,
            &mut state,
            "s",
            serde_json::json!({"totalTokens":1,"turnEnded":true}),
        );
        assert_eq!(row["title"], "T3 title");
        assert_eq!(
            row["turnEnded"], false,
            "when the transcript reappears its normal turn evidence applies beside the T3 title"
        );
    }

    #[test]
    fn claude_oversized_record_fragments_complete_across_incremental_append() {
        let root = temp_root("claude-oversized-incremental");
        let padding = "x".repeat(70 * 1024);
        let prefix = format!(
            "{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":\"private assistant text\",\"padding\":\"{padding}"
        );
        let file = write_claude_transcript(&root, "s", prefix.as_bytes());
        let mut cache = ClaudeTitleCache::default();
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            None,
            "an unterminated oversized assistant fragment has no boundary evidence yet"
        );
        append_file(&file, b"\",\"stop_reason\":\"end_turn\"}}\n");
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            Some(true),
            "the retained bounded tail is completed by the appended bytes"
        );
    }

    #[test]
    fn claude_oversized_user_prompt_reopens_but_tool_result_does_not() {
        let root = temp_root("claude-oversized-user");
        let padding = "x".repeat(66 * 1024);
        let genuine = format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"private oversized prompt\"}}],\"padding\":\"{padding}\"}}}}"
        );
        let tool_result = format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"content\":\"private oversized tool result\"}}],\"padding\":\"{padding}\"}}}}"
        );
        let file = write_claude_transcript(
            &root,
            "s",
            format!(
                "{{\"type\":\"assistant\",\"message\":{{\"stop_reason\":\"end_turn\"}}}}\n{genuine}\n{{\"type\":\"assistant\",\"message\":{{\"stop_reason\":\"end_turn\"}}}}\n{tool_result}\n"
            )
            .as_bytes(),
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut ClaudeTitleCache::default()).turn_ended,
            Some(true),
            "oversized text/image content reopens a turn while oversized tool_result content does not"
        );

        let mut string_prompt = String::from(
            "{\"type\":\"assistant\",\"message\":{\"stop_reason\":\"end_turn\"}}\n{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"",
        );
        string_prompt.push_str(&"z".repeat(70 * 1024));
        string_prompt.push_str("\"}}\n");
        let string_file = write_claude_transcript(&root, "string", string_prompt.as_bytes());
        assert_eq!(
            scan_claude_transcript_evidence(&string_file, &mut ClaudeTitleCache::default())
                .turn_ended,
            Some(false),
            "an oversized string prompt is recognized from its bounded head even before the closing quote"
        );
    }

    #[test]
    fn claude_latest_model_and_reasoning_effort_follow_record_ownership() {
        let root = temp_root("claude-model-effort");
        let file = write_claude_transcript(
            &root,
            "s",
            br#"{"type":"assistant","effort":"high","message":{"model":"older","stop_reason":"end_turn"}}
"#,
        );
        let mut cache = ClaudeTitleCache::default();
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some("older")
        );
        assert_eq!(
            evidence.reasoning_effort,
            Some(Value::String(String::from("high")))
        );

        append_file(
            &file,
            br#"{"type":"assistant","isSidechain":true,"effort":"low","message":{"model":"child","stop_reason":"end_turn"}}
{"type":"assistant","isApiErrorMessage":true,"perTurnEffort":"low","message":{"model":"<synthetic>","stop_reason":"end_turn"}}
{"type":"assistant","effort":"xhigh","perTurnEffort":"low","message":{"model":"","stop_reason":"end_turn"}}
"#,
        );
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some("older"),
            "sidechain, synthetic and empty model records do not replace main evidence"
        );
        assert_eq!(
            evidence.reasoning_effort,
            Some(Value::String(String::from("low"))),
            "a non-empty per-turn effort overrides the session effort"
        );

        append_file(
            &file,
            br#"{"type":"user","message":{"content":"next prompt"}}
"#,
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).reasoning_effort,
            Some(Value::Null),
            "a genuine non-sidechain prompt clears effort"
        );
        append_file(
            &file,
            br#"{"type":"assistant","effort":"high","message":{"model":"newer","stop_reason":"end_turn"}}
{"type":"assistant","message":{"content":[],"stop_reason":"end_turn"}}
"#,
        );
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some("newer")
        );
        assert_eq!(
            evidence.reasoning_effort,
            Some(Value::Null),
            "a completed response without configuration is authoritative unknown rather than stale effort"
        );

        let mut state = SessionTitleState::default();
        let row = apply_claude_row(
            &root,
            &mut state,
            "s",
            serde_json::json!({"totalTokens":1,"latestModel":"scan-model","reasoningEffort":"high"}),
        );
        assert_eq!(row["latestModel"], "newer");
        assert_eq!(row["reasoningEffort"], Value::Null);
    }

    #[test]
    fn claude_context_usage_uses_final_message_iteration_and_compaction_clears() {
        let root = temp_root("claude-context-usage");
        let file = write_claude_transcript(
            &root,
            "s",
            br#"{"type":"assistant","message":{"model":"claude-opus-5","usage":{"input_tokens":999,"cache_creation_input_tokens":"broken","cache_read_input_tokens":100}}}
"#,
        );
        let mut cache = ClaudeTitleCache::default();
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert!(
            !evidence.context_observed,
            "malformed cache counters invalidate the measurement"
        );

        append_file(
            &file,
            br#"{"type":"assistant","message":{"model":"claude-opus-5","usage":{"input_tokens":999,"cache_creation_input_tokens":100,"cache_read_input_tokens":100,"iterations":[{"type":"advisor_message","input_tokens":50},{"type":"message","input_tokens":20},{"type":"fallback_message","input_tokens":30}]}}}
"#,
        );
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert!(evidence.context_observed);
        assert_eq!(evidence.context_tokens, 30.0);
        assert_eq!(evidence.context_window, 1_000_000.0);

        let now = crate::runtime::now_ms();
        let mut state = SessionTitleState::default();
        let fresh = serde_json::json!({
            "totalTokens": 1,
            "lastUsedAt": crate::runtime::iso_from_ms(now),
            "contextTokens": 7,
            "contextWindow": 100
        });
        let row = apply_claude_row(&root, &mut state, "s", fresh.clone());
        assert_eq!(row["contextTokens"], 30);
        assert_eq!(row["contextWindow"], 1_000_000);

        append_file(
            &file,
            br#"{"type":"assistant","message":{"model":"claude-opus-5","usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
{"type":"assistant","message":{"model":"claude-opus-5","usage":{"input_tokens":40,"cache_creation_input_tokens":1.5}}}
"#,
        );
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert_eq!(
            evidence.context_tokens, 30.0,
            "zero totals and malformed counters keep the last reading"
        );
        let row = apply_claude_row(&root, &mut state, "s", fresh.clone());
        assert_eq!(row["contextTokens"], 30);
        assert_eq!(row["contextWindow"], 1_000_000);

        append_file(
            &file,
            br#"{"type":"system","subtype":"compact_boundary"}
"#,
        );
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert!(evidence.context_observed);
        assert_eq!(
            (evidence.context_tokens, evidence.context_window),
            (0.0, 0.0)
        );
        let row = apply_claude_row(&root, &mut state, "s", fresh.clone());
        assert_eq!(row["contextTokens"], 0);
        assert_eq!(row["contextWindow"], 0);

        // The age gate reads the transcript-derived meta timestamp, not the
        // row's: a historical session is one whose transcript activity itself
        // is old. Give the stale session its own transcript whose lines carry
        // timestamps outside the 30 minute window.
        let stale_iso = crate::runtime::iso_from_ms(now - 31 * 60 * 1000);
        write_claude_transcript(
            &root,
            "stale-s",
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"{}\",\"message\":{{\"model\":\"claude-opus-5\",\"usage\":{{\"input_tokens\":40,\"cache_creation_input_tokens\":30}}}}}}\n",
                stale_iso
            )
            .as_bytes(),
        );
        let stale = serde_json::json!({
            "totalTokens": 1,
            "lastUsedAt": crate::runtime::iso_from_ms(now - 31 * 60 * 1000),
            "contextTokens": 7,
            "contextWindow": 100
        });
        let row = apply_claude_row(&root, &mut state, "stale-s", stale);
        assert_eq!(
            row["contextTokens"], 7,
            "the live-context age gate leaves historical rows untouched"
        );
        assert_eq!(row["contextWindow"], 100);
    }

    #[test]
    fn claude_prompt_cache_observation_tracks_duplicates_tiers_and_compaction() {
        let root = temp_root("claude-prompt-cache");
        let at = "2026-09-30T09:00:00.000Z";
        let later = "2026-09-30T09:10:00.000Z";
        let file = write_claude_transcript(
            &root,
            "s",
            format!(
                "{{\"timestamp\":\"{at}\",\"type\":\"assistant\",\"message\":{{\"id\":\"msg\",\"usage\":{{\"cache_read_input_tokens\":1000,\"cache_creation_input_tokens\":20,\"cache_creation\":{{\"ephemeral_1h_input_tokens\":20,\"ephemeral_5m_input_tokens\":0}}}}}}}}\n"
            ).as_bytes(),
        );
        let mut cache = ClaudeTitleCache::default();
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert_eq!(
            evidence.prompt_cache,
            Some(serde_json::json!({"observedAt": at, "ttlSeconds": 3600}))
        );

        append_file(
            &file,
            format!(
                "{{\"timestamp\":\"{later}\",\"type\":\"assistant\",\"message\":{{\"id\":\"msg\",\"usage\":{{\"cache_read_input_tokens\":1000,\"cache_creation_input_tokens\":20,\"cache_creation\":{{\"ephemeral_5m_input_tokens\":20}}}}}}}}\n{{\"timestamp\":\"{later}\",\"type\":\"assistant\",\"isSidechain\":true,\"message\":{{\"id\":\"sub\",\"usage\":{{\"cache_read_input_tokens\":1,\"cache_creation_input_tokens\":1,\"cache_creation\":{{\"ephemeral_5m_input_tokens\":1}}}}}}}}\n"
            ).as_bytes(),
        );
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert_eq!(
            evidence.prompt_cache,
            Some(serde_json::json!({"observedAt": at, "ttlSeconds": 3600})),
            "the persisted duplicate of one streamed response and sidechains do not replace the observation"
        );

        append_file(
            &file,
            format!(
                "{{\"timestamp\":\"{later}\",\"type\":\"assistant\",\"message\":{{\"id\":\"next\",\"usage\":{{\"cache_read_input_tokens\":1000,\"cache_creation_input_tokens\":1,\"cache_creation\":{{\"ephemeral_5m_input_tokens\":1,\"ephemeral_1h_input_tokens\":1}}}}}}}}\n"
            ).as_bytes(),
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).prompt_cache,
            Some(serde_json::json!({"observedAt": later, "ttlSeconds": 300})),
            "mixed cache tiers use the shorter lifetime"
        );
        append_file(
            &file,
            format!(
                "{{\"timestamp\":\"{later}\",\"type\":\"assistant\",\"message\":{{\"id\":\"broken\",\"usage\":{{\"cache_read_input_tokens\":\"broken\",\"cache_creation_input_tokens\":1,\"cache_creation\":{{\"ephemeral_5m_input_tokens\":1}}}}}}}}\n"
            ).as_bytes(),
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).prompt_cache,
            Some(Value::Null),
            "malformed cache counters are authoritative cold evidence"
        );
        append_file(
            &file,
            format!("{{\"timestamp\":\"{later}\",\"subtype\":\"compact_boundary\"}}\n").as_bytes(),
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).prompt_cache,
            Some(Value::Null),
            "compaction clears the warm observation without making evidence absent"
        );
    }

    #[test]
    fn claude_oversized_usage_waits_for_closure_and_metadata_waits_for_newline() {
        let root = temp_root("claude-oversized-metadata");
        let padding = "x".repeat(150_000);
        let full = format!(
            "{{\"type\":\"assistant\",\"timestamp\":\"2026-09-30T09:00:00.000Z\",\"effort\":\"low\",\"message\":{{\"id\":\"m1\",\"model\":\"claude-opus-5\",\"content\":[{{\"type\":\"text\",\"text\":\"private {padding}\"}}],\"stop_reason\":\"end_turn\",\"usage\":{{\"input_tokens\":20,\"cache_read_input_tokens\":7,\"cache_creation_input_tokens\":5,\"cache_creation\":{{\"ephemeral_5m_input_tokens\":5,\"ephemeral_1h_input_tokens\":0}}}}}}}}\n"
        );
        let usage_at = full.find("\"usage\"").unwrap();
        let split = usage_at + 30;
        let file = write_claude_transcript(&root, "s", &full.as_bytes()[..split]);
        let mut cache = ClaudeTitleCache::default();
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert!(
            !evidence.context_observed,
            "an unclosed usage object cannot publish partial counts"
        );
        assert_eq!(evidence.prompt_cache, None);

        append_file(&file, &full.as_bytes()[split..full.len() - 1]);
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert_eq!(
            evidence.context_tokens, 32.0,
            "closing the usage object publishes its scalar counts"
        );
        assert_eq!(evidence.context_window, 1_000_000.0);
        assert_eq!(
            evidence.prompt_cache,
            Some(serde_json::json!({"observedAt":"2026-09-30T09:00:00.000Z","ttlSeconds":300}))
        );
        assert_eq!(
            evidence.reasoning_effort, None,
            "oversized effort still waits for the line terminator"
        );
        assert_eq!(evidence.latest_model, None);

        append_file(&file, b"\n");
        let evidence = scan_claude_transcript_evidence(&file, &mut cache);
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some("claude-opus-5")
        );
        assert_eq!(
            evidence.reasoning_effort,
            Some(Value::String(String::from("low")))
        );
        let serialized = format!("{evidence:?}");
        assert!(
            !serialized.contains("private"),
            "fragments remain transient classification input"
        );
    }

    #[test]
    fn claude_context_window_matches_native_provider_bridge_and_override_spellings() {
        for (model, expected) in [
            ("claude-sonnet-4-5-20250929", 200_000.0),
            ("claude-opus-5", 1_000_000.0),
            ("us.anthropic.claude-sonnet-5-20250929", 1_000_000.0),
            ("gateway/anthropic.claude-sonnet-5", 200_000.0),
            ("deepseek-v4.1-flash", 200_000.0),
            ("deepseek-v4.1-flash[1m]", 1_000_000.0),
            ("", 0.0),
        ] {
            assert_eq!(claude_context_window(model), expected, "{model}");
        }
    }

    #[test]
    fn claude_oversized_model_uses_head_order_or_tail_suffix_and_root_effort() {
        let root = temp_root("claude-oversized-model-order");
        let padding = "x".repeat(150_000);
        let content = format!(
            "[{{\"type\":\"text\",\"text\":\"{padding}\"}},{{\"type\":\"tool_use\",\"input\":{{\"model\":\"nested-tool-model\"}}}}]"
        );
        let model_first = format!(
            "{{\"type\":\"assistant\",\"message\":{{\"model\":\"head-model\",\"content\":{content},\"stop_reason\":\"end_turn\",\"usage\":{{\"input_tokens\":20}}}}}}\n"
        );
        let first = write_claude_transcript(&root, "head", model_first.as_bytes());
        let evidence = scan_claude_transcript_evidence(&first, &mut ClaudeTitleCache::default());
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some("head-model")
        );
        assert_eq!(evidence.context_window, 200_000.0);

        let model_after_content = format!(
            "{{\"type\":\"assistant\",\"effort\":\"high\",\"message\":{{\"content\":{content},\"model\":\"claude-opus-5\",\"stop_reason\":\"end_turn\",\"usage\":{{\"input_tokens\":20}}}}}}\n"
        );
        let tail = write_claude_transcript(&root, "tail", model_after_content.as_bytes());
        let evidence = scan_claude_transcript_evidence(&tail, &mut ClaudeTitleCache::default());
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some("claude-opus-5")
        );
        assert_eq!(evidence.context_window, 1_000_000.0);
        assert_eq!(
            evidence.reasoning_effort,
            Some(Value::String(String::from("high")))
        );

        let suffix = format!(
            "{{\"type\":\"assistant\",\"message\":{{\"content\":{content},\"model\":\"claude-opus-5\",\"stop_reason\":\"end_turn\",\"usage\":{{\"input_tokens\":20}}}},\"effort\":\"max\",\"isSidechain\":true}}\n"
        );
        let suffix_file = write_claude_transcript(&root, "suffix", suffix.as_bytes());
        let evidence =
            scan_claude_transcript_evidence(&suffix_file, &mut ClaudeTitleCache::default());
        assert_eq!(
            evidence.latest_model, None,
            "root ownership flags parsed from the bounded suffix still exclude sidechains"
        );
        assert_eq!(evidence.reasoning_effort, None);
    }

    #[test]
    fn claude_oversized_nested_suffix_cannot_close_outer_response() {
        let root = temp_root("claude-oversized-nested-suffix");
        let padding = "x".repeat(150_000);
        let prefix = format!(
            "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"input\":{{\"padding\":\"{padding}\",\"nested\":{{\"stop_reason\":\"end_turn\"}}}}"
        );
        let file = write_claude_transcript(
            &root,
            "s",
            br#"{"type":"assistant","effort":"high","message":{"stop_reason":"end_turn"}}
"#,
        );
        append_file(&file, prefix.as_bytes());
        let mut cache = ClaudeTitleCache::default();
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).reasoning_effort,
            Some(Value::String(String::from("high"))),
            "a nested fake suffix is not proof that the outer response finished"
        );
        append_file(&file, b"}}],\"stop_reason\":\"end_turn\"}}\n");
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).reasoning_effort,
            Some(Value::Null),
            "the real completed response without configuration clears effort"
        );
    }

    #[test]
    fn claude_absent_metadata_keys_leave_existing_row_values_untouched() {
        let root = temp_root("claude-absent-metadata-tristate");
        write_claude_transcript(
            &root,
            "s",
            br#"{"type":"ai-title","aiTitle":"Safe title"}
"#,
        );
        let mut state = SessionTitleState::default();
        let row = apply_claude_row(
            &root,
            &mut state,
            "s",
            serde_json::json!({
                "totalTokens": 1,
                "latestModel": "scan-model",
                "reasoningEffort": "medium",
                "promptCache": {"observedAt":"2026-09-30T09:00:00.000Z","ttlSeconds":300},
                "contextTokens": 7,
                "contextWindow": 100
            }),
        );
        assert_eq!(row["latestModel"], "scan-model");
        assert_eq!(row["reasoningEffort"], "medium");
        assert_eq!(row["promptCache"]["ttlSeconds"], 300);
        assert_eq!(row["contextTokens"], 7);
        assert_eq!(row["contextWindow"], 100);
    }

    #[cfg(unix)]
    #[test]
    fn claude_incremental_index_does_not_reopen_an_unchanged_transcript() {
        let root = temp_root("claude-incremental-cache");
        let file = write_claude_transcript(
            &root,
            "s",
            br#"{"type":"assistant","message":{"stop_reason":"end_turn"}}
"#,
        );
        let mut cache = ClaudeTitleCache::default();
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            Some(true)
        );

        crate::testprobe::clear();
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            Some(true)
        );
        assert!(
            crate::testprobe::snapshot().is_empty(),
            "same identity, size and modification time reuse the shared index without reopening"
        );

        append_file(
            &file,
            br#"{"type":"user","message":{"content":"next"}}
"#,
        );
        assert_eq!(
            scan_claude_transcript_evidence(&file, &mut cache).turn_ended,
            Some(false)
        );
        assert_eq!(
            crate::testprobe::snapshot(),
            vec!["claude-transcript-opened"],
            "an append resumes the retained index instead of discarding it"
        );
    }

    #[test]
    fn claude_retained_turn_cache_survives_missing_transcript_until_empty_evidence() {
        let root = temp_root("claude-turn-cache-missing");
        let db = write_t3_v2_store(&root);
        insert_t3_v2(&db, "app", "s", "T3 title", "claudeAgent");
        drop(db);
        let file = write_claude_transcript(
            &root,
            "s",
            br#"{"type":"assistant","message":{"stop_reason":"tool_use"}}
"#,
        );
        let env = HashMap::new();
        let mut cache = SessionTitleCache::default();
        let mut apply_with_cache = |state: &mut SessionTitleState, row: Value| {
            let mut periods = Map::new();
            periods.insert(
                String::from("today"),
                serde_json::json!({"sessions": {"claude:s": row}}),
            );
            apply_session_title_metadata_with_cache(
                &mut periods,
                &root,
                &env,
                state,
                true,
                &mut cache,
            );
            periods["today"]["sessions"]["claude:s"].clone()
        };
        let row = serde_json::json!({"client":"claude","sessionId":"s","totalTokens":1});
        let mut first_state = SessionTitleState::default();
        let first = apply_with_cache(&mut first_state, row.clone());
        assert_eq!(first["turnEnded"], false);
        assert_eq!(first["title"], "T3 title");

        let _ = std::fs::remove_file(&file);
        let mut missing_state = SessionTitleState::default();
        let missing = apply_with_cache(&mut missing_state, row.clone());
        assert_eq!(missing["title"], "T3 title");
        assert_eq!(
            missing["turnEnded"], false,
            "the missing transcript states nothing, so the last transcript reading is replayed across collections"
        );
        let scan_native = apply_with_cache(
            &mut SessionTitleState::default(),
            serde_json::json!({"client":"claude","sessionId":"s","totalTokens":1,"turnEnded":true}),
        );
        assert_eq!(
            scan_native["turnEnded"], true,
            "retained transcript evidence fills an absent boundary but never overrides scan-native evidence"
        );

        std::fs::write(
            &file,
            br#"{"type":"ai-title","aiTitle":"Native safe title"}
"#,
        )
        .unwrap();
        let mut empty_state = SessionTitleState::default();
        let empty = apply_with_cache(&mut empty_state, row.clone());
        assert!(
            empty.get("turnEnded").is_none(),
            "a readable transcript without a stop reason retires the retained reading"
        );

        let _ = std::fs::remove_file(&file);
        let mut cleared_state = SessionTitleState::default();
        let cleared = apply_with_cache(&mut cleared_state, row);
        assert!(
            cleared.get("turnEnded").is_none(),
            "authoritative empty evidence must not come back after the transcript disappears"
        );
    }

    #[test]
    fn claude_turn_evidence_never_leaks_prompt_or_tool_text() {
        let root = temp_root("claude-turn-privacy");
        write_claude_transcript(
            &root,
            "s",
            br#"{"type":"user","message":{"content":"private user prompt text"}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"private tool result text"}]}}
{"type":"assistant","message":{"content":[{"type":"text","text":"private assistant text"}],"stop_reason":"end_turn"}}
{"type":"ai-title","aiTitle":"Safe title"}
"#,
        );
        let mut state = SessionTitleState::default();
        let row = apply_claude_row(&root, &mut state, "s", serde_json::json!({"totalTokens":1}));
        assert_eq!(row["title"], "Safe title");
        assert_eq!(row["turnEnded"], true);
        let serialized = format!(
            "{}{}",
            serde_json::to_string(&row).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        for private in [
            "private user prompt text",
            "private tool result text",
            "private assistant text",
        ] {
            assert!(
                !serialized.contains(private),
                "{private} leaked into metadata"
            );
        }
    }

    #[test]
    fn t3_v2_title_wins_and_tombstone_invalidates() {
        let root = temp_root("t3");
        let dir = root.join(".t3/userdata");
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("statev2.sqlite");
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch("CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, title TEXT, deleted_at TEXT, updated_at TEXT);CREATE TABLE orchestration_v2_projection_provider_threads (thread_id TEXT, driver TEXT, provider TEXT, payload_json TEXT);").unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_threads VALUES ('app','Title',NULL,'2026-01-01')", []).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_provider_threads VALUES ('app','claudeAgent',NULL,'{\"nativeThreadRef\":{\"driver\":\"claudeAgent\",\"nativeId\":\"native\"}}')", []).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_threads VALUES ('gone','Gone','x','2026-01-01')", []).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_provider_threads VALUES ('gone','claudeAgent',NULL,'{\"nativeThreadRef\":{\"driver\":\"claudeAgent\",\"nativeId\":\"dead\"}}')", []).unwrap();
        drop(db);
        let env = HashMap::new();
        let (titles, invalid) = read_t3_session_meta(
            &[String::from("native"), String::from("dead")],
            "claudeAgent",
            &root,
            &env,
        );
        assert_eq!(titles.get("native"), Some(&String::from("Title")));
        assert!(invalid.contains("dead"));
    }

    fn write_t3_v2_store(root: &Path) -> Connection {
        let dir = root.join(".t3/userdata");
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("statev2.sqlite");
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch("CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, title TEXT, deleted_at TEXT, updated_at TEXT);CREATE TABLE orchestration_v2_projection_provider_threads (thread_id TEXT, driver TEXT, provider TEXT, payload_json TEXT);CREATE TABLE projection_threads (thread_id TEXT PRIMARY KEY, title TEXT, deleted_at TEXT);CREATE TABLE provider_session_runtime (thread_id TEXT PRIMARY KEY, provider_name TEXT, resume_cursor_json TEXT);").unwrap();
        db
    }

    fn insert_t3_v2(db: &Connection, app: &str, native: &str, title: &str, driver: &str) {
        db.execute("INSERT OR REPLACE INTO orchestration_v2_projection_threads VALUES (?, ?, NULL, '2026-01-01')", rusqlite::params![app, title]).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO orchestration_v2_projection_provider_threads VALUES (?, ?, ?, ?)",
            rusqlite::params![app, driver, Option::<String>::None, format!("{{\"nativeThreadRef\":{{\"driver\":\"{driver}\",\"nativeId\":\"{native}\"}}}}")],
        ).unwrap();
    }

    fn claude_period(session_id: &str, title: Option<&str>) -> Value {
        let mut session =
            serde_json::json!({"client":"claude","sessionId":session_id,"totalTokens":1});
        if let Some(title) = title {
            session["title"] = Value::String(title.to_string());
        }
        serde_json::json!({"sessions": {format!("claude:{session_id}"): session}})
    }

    #[test]
    fn claude_t3_overrides_native_and_tombstone_restores_transcript() {
        let root = temp_root("claude-priority");
        let db = write_t3_v2_store(&root);
        insert_t3_v2(&db, "app", "native", "T3 title", "claudeAgent");
        drop(db);
        let project = root.join(".claude/projects/project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("native.jsonl"),
            "{\"type\":\"custom-title\",\"customTitle\":\"Native custom\"}\n",
        )
        .unwrap();
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            claude_period("native", Some("scan label")),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        assert_eq!(
            periods["today"]["sessions"]["claude:native"]["title"],
            "T3 title"
        );
        assert_eq!(
            state.t3_titles.get("claude:native"),
            Some(&Some(String::from("T3 title")))
        );

        let db = Connection::open(root.join(".t3/userdata/statev2.sqlite")).unwrap();
        db.execute("UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-01-02' WHERE thread_id = 'app'", []).unwrap();
        drop(db);
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            claude_period("native", Some("T3 title")),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        assert_eq!(
            periods["today"]["sessions"]["claude:native"]["title"],
            "Native custom"
        );
        assert_eq!(state.t3_titles.get("claude:native"), Some(&None));
        assert!(state.invalidated_title_keys.contains("claude:native"));
    }

    #[test]
    fn claude_read_miss_retains_anchor_title_but_confirmed_removal_does_not_revive() {
        let root = temp_root("claude-miss");
        let env = HashMap::new();
        let mut titles = Map::new();
        titles.insert(
            String::from("claude:native"),
            Value::String(String::from("Remembered")),
        );
        let mut state = SessionTitleState::from_anchor(Some(&Value::Object(titles)), None);
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            claude_period("native", Some("Remembered")),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        assert_eq!(
            periods["today"]["sessions"]["claude:native"]["title"],
            "Remembered"
        );
    }

    #[test]
    fn codex_generated_title_beats_t3_but_prompt_derived_title_yields() {
        let root = temp_root("codex-priority");
        let generated = "11111111-1111-4111-8111-111111111111";
        let prompt = "22222222-2222-4222-8222-222222222222";
        let codex_db = root.join(".codex/state_5.sqlite");
        std::fs::create_dir_all(codex_db.parent().unwrap()).unwrap();
        let db = Connection::open(&codex_db).unwrap();
        db.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY, name TEXT, title TEXT, thread_source TEXT, source TEXT)").unwrap();
        db.execute(
            "INSERT INTO threads VALUES (?, 'Codex generated', 'private prompt', '', '')",
            [generated],
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES (?, '', 'private prompt title', '', '')",
            [prompt],
        )
        .unwrap();
        drop(db);
        let t3 = write_t3_v2_store(&root);
        insert_t3_v2(&t3, "generated-t3", generated, "T3 should lose", "codex");
        insert_t3_v2(&t3, "prompt-t3", prompt, "T3 should win", "codex");
        drop(t3);
        let env = HashMap::new();
        let generated_rollout = format!("rollout-2026-01-01T00-00-00-{generated}");
        let prompt_rollout = format!("rollout-2026-01-01T00-00-00-{prompt}");
        let mut periods = Map::new();
        periods.insert(String::from("today"), serde_json::json!({"sessions": {
            format!("codex:{generated_rollout}"): {"client":"codex","sessionId":generated_rollout,"totalTokens":1},
            format!("codex:{prompt_rollout}"): {"client":"codex","sessionId":prompt_rollout,"totalTokens":1}
        }}));
        let mut state = SessionTitleState::default();
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        assert_eq!(
            periods["today"]["sessions"][format!("codex:{generated_rollout}")]["title"],
            "Codex generated"
        );
        assert_eq!(
            periods["today"]["sessions"][format!("codex:{prompt_rollout}")]["title"],
            "T3 should win"
        );
        let wire = serde_json::to_string(&periods).unwrap();
        assert!(!wire.contains("private prompt title"));
    }

    fn write_codex_transcript(root: &Path, session_id: &str, bytes: &[u8]) -> PathBuf {
        let dir = root.join(".codex/sessions/2026/01/02");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{session_id}.jsonl"));
        std::fs::write(&file, bytes).unwrap();
        file
    }

    fn codex_fixture_id() -> String {
        String::from("rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174000")
    }

    fn codex_line(type_name: &str, payload: &str) -> String {
        format!(
            "{{\"type\":\"{type_name}\",\"payload\":{payload},\"timestamp\":\"2026-01-02T03:04:06.000Z\"}}\n"
        )
    }

    fn apply_codex_row_with_cache(
        root: &Path,
        state: &mut SessionTitleState,
        cache: &mut SessionTitleCache,
        session_id: &str,
        mut row: Value,
    ) -> Value {
        let env = HashMap::new();
        row["client"] = Value::String(String::from("codex"));
        row["sessionId"] = Value::String(String::from(session_id));
        let key = format!("codex:{session_id}");
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {key: row}}),
        );
        apply_session_title_metadata_with_cache(&mut periods, root, &env, state, true, cache);
        periods["today"]["sessions"][format!("codex:{session_id}")].clone()
    }

    #[test]
    fn codex_file_metadata_plain_project_timestamps_scan_priority_and_privacy() {
        let root = temp_root("codex-file-metadata-plain");
        let session_id = codex_fixture_id();
        let project_path = "/workspace/private-project";
        write_codex_transcript(
            &root,
            &session_id,
            format!(
                "not json\n{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"123e4567-e89b-42d3-a456-426614174000\",\"cwd\":\"{project_path}\",\"instructions\":\"private instructions\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"content\":\"private prompt\"}},\"timestamp\":\"2026-01-02T03:04:06.500Z\"}}\n{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_complete\"}},\"timestamp\":\"2026-01-02T03:04:08Z\"}}\n"
            )
            .as_bytes(),
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let row = apply_codex_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            &session_id,
            serde_json::json!({"totalTokens":7,"cost":0.25}),
        );
        let expected = crate::sessionmeta::project_identity(project_path, &root);
        assert_eq!(row["projectId"], expected["projectId"]);
        assert_eq!(row["projectLabel"], "private-project");
        assert_eq!(row["lastUsedAt"], "2026-01-02T03:04:08.000Z");
        assert!(
            row["startedAt"]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "rollout-id fallback supplies the start boundary"
        );
        assert_eq!(row["totalTokens"], 7);
        assert_eq!(row["cost"], 0.25);
        let serialized = format!(
            "{}{}",
            serde_json::to_string(&row).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        for private in [project_path, "private instructions", "private prompt"] {
            assert!(!serialized.contains(private), "{private}");
        }

        let scan_root = temp_root("codex-file-scan-priority");
        let scan_session_id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174005";
        write_codex_transcript(
            &scan_root,
            scan_session_id,
            br#"{"type":"session_meta","payload":{"cwd":"/workspace/file-project"}}
{"type":"event_msg","payload":{"type":"task_complete"},"timestamp":"2026-01-02T03:04:08Z"}
"#,
        );
        let mut scan_state = SessionTitleState::default();
        let mut scan_cache = SessionTitleCache::default();
        crate::testprobe::clear();
        let row = apply_codex_row_with_cache(
            &scan_root,
            &mut scan_state,
            &mut scan_cache,
            scan_session_id,
            serde_json::json!({"totalTokens":7,"projectId":"scan-project","projectLabel":"Scan","lastUsedAt":"2027-01-01T00:00:00.000Z"}),
        );
        assert_eq!(
            row["projectId"], "scan-project",
            "scan-native project identity wins over transcript cwd"
        );
        assert_eq!(
            row["lastUsedAt"], "2027-01-01T00:00:00.000Z",
            "older transcript tail timestamps do not regress newer scan activity"
        );
        assert_eq!(
            crate::testprobe::byte_count("codex-project-head-bytes"),
            0,
            "scan-attributed sessions skip the project head read"
        );
        assert!(
            crate::testprobe::byte_count("codex-file-tail-bytes") > 0,
            "timestamps are still read when project attribution is skipped"
        );
    }

    #[test]
    fn codex_file_metadata_projects_disabled_still_reads_timestamps() {
        let root = temp_root("codex-file-metadata-projects-off");
        let session_id = codex_fixture_id();
        write_codex_transcript(
            &root,
            &session_id,
            br#"{"type":"session_meta","payload":{"cwd":"/workspace/disabled-project"}}
{"type":"event_msg","payload":{"type":"task_complete"},"timestamp":"2026-01-02T03:04:08Z"}
"#,
        );
        let now = jssemantics::parse_lenient_date_ms("2026-01-02T03:04:08.000Z").unwrap();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                format!("codex:{session_id}"): {"client":"codex","sessionId":session_id,"totalTokens":1}
            }}),
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        apply_session_title_metadata_with_cache_projects_and_now(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
            now,
        );
        let row = &periods["today"]["sessions"][format!("codex:{session_id}")];
        assert_eq!(row["lastUsedAt"], "2026-01-02T03:04:08.000Z");
        assert!(row.get("projectId").is_none());
        assert!(row.get("projectLabel").is_none());
    }

    #[test]
    fn codex_transcript_metadata_tracks_model_effort_context_and_turn_events() {
        let root = temp_root("codex-metadata");
        let id = codex_fixture_id();
        let file = write_codex_transcript(
            &root,
            &id,
            format!(
                "{}{}{}{}",
                codex_line("event_msg", "{\"type\":\"task_started\"}"),
                codex_line(
                    "turn_context",
                    "{\"model\":\" GPT-5-Codex \",\"effort\":\" Low \"}"
                ),
                codex_line(
                    "event_msg",
                    "{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":11},\"model_context_window\":100}}"
                ),
                codex_line("event_msg", "{\"type\":\"task_complete\"}")
            )
            .as_bytes(),
        );
        let mut cache = CodexTitleCache::default();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some(" GPT-5-Codex ")
        );
        assert_eq!(
            evidence.reasoning_effort.as_ref().and_then(Value::as_str),
            Some("Low")
        );
        assert!(evidence.context_observed);
        assert_eq!(evidence.context_tokens, 11.0);
        assert_eq!(evidence.context_window, 100.0);
        assert_eq!(evidence.turn_ended, Some(true));

        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(codex_line("event_msg", "{\"type\":\"task_started\"}").as_bytes())
            .unwrap();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(evidence.turn_ended, Some(false));
        assert_eq!(evidence.reasoning_effort, Some(Value::Null));

        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(codex_line("event_msg", "{\"type\":\"turn_aborted\"}").as_bytes())
            .unwrap();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(evidence.turn_ended, Some(true));
    }

    #[test]
    fn codex_waiting_for_input_tracks_js_request_answer_and_turn_boundaries() {
        let root = temp_root("codex-waiting-transitions");
        let id = codex_fixture_id();
        let question = |call_id: &str| {
            codex_line(
                "response_item",
                &format!(
                    "{{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"{call_id}\",\"arguments\":\"{{\\\"prompt\\\":\\\"private input request\\\"}}\"}}"
                ),
            )
        };
        let output = |call_id: &str, output_field: &str| {
            codex_line(
                "response_item",
                &format!(
                    "{{\"type\":\"function_call_output\",\"call_id\":\"{call_id}\"{output_field}}}"
                ),
            )
        };
        let file = write_codex_transcript(
            &root,
            &id,
            format!(
                "{}{}",
                codex_line("event_msg", "{\"type\":\"task_started\"}"),
                question("call-1")
            )
            .as_bytes(),
        );
        let mut cache = CodexTitleCache::default();
        let waiting = |cache: &mut CodexTitleCache, file: &Path| {
            scan_codex_transcript_evidence(file, cache)
                .unwrap()
                .waiting_for_input
        };
        assert_eq!(waiting(&mut cache, &file), Some(true));
        let append = |bytes: String| {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap()
                .write_all(bytes.as_bytes())
                .unwrap();
        };
        append(output("unrelated", ",\"output\":\"done\""));
        assert_eq!(waiting(&mut cache, &file), Some(true));
        append(output("call-1", ""));
        assert_eq!(
            waiting(&mut cache, &file),
            Some(false),
            "any function_call_output with the matching call_id is an answer"
        );
        append(output("call-1", ",\"output\":null"));
        assert_eq!(waiting(&mut cache, &file), Some(false));
        append(question("call-2"));
        assert_eq!(waiting(&mut cache, &file), Some(true));
        append(codex_line("event_msg", "{\"type\":\"turn_aborted\"}"));
        assert_eq!(waiting(&mut cache, &file), Some(false));
        append(codex_line("event_msg", "{\"type\":\"task_started\"}"));
        append(question("call-3"));
        assert_eq!(waiting(&mut cache, &file), Some(true));
        append(codex_line("event_msg", "{\"type\":\"task_complete\"}"));
        assert_eq!(waiting(&mut cache, &file), Some(false));
        append(codex_line("event_msg", "{\"type\":\"task_started\"}"));
        append(question("truncate-reset"));
        assert_eq!(waiting(&mut cache, &file), Some(true));
        std::fs::write(&file, b"").unwrap();
        assert_eq!(
            waiting(&mut cache, &file),
            Some(false),
            "truncation resets the incremental pending-call set"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_waiting_for_input_matches_js_payload_and_call_id_shapes() {
        let root = temp_root("codex-waiting-shapes");
        let id = codex_fixture_id();
        let file = root.join(format!("shape-{id}.jsonl"));
        let scan = |bytes: String| {
            std::fs::write(&file, bytes).unwrap();
            let mut cache = CodexTitleCache::default();
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .waiting_for_input
        };
        let enveloped = codex_line(
            "response_item",
            "{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"call\"}",
        );
        assert_eq!(scan(enveloped), Some(true));
        assert_eq!(
            scan(String::from(
                "{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"bare\"}\n"
            )),
            Some(true),
            "bare records use the root object as payload"
        );
        for (label, line) in [
            (
                "custom_tool_call",
                String::from(
                    "{\"type\":\"custom_tool_call\",\"name\":\"request_user_input\",\"call_id\":\"custom\"}\n",
                ),
            ),
            (
                "deeply nested",
                String::from(
                    "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"content\":[{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"nested\"}]}}\n",
                ),
            ),
            (
                "payload without type",
                String::from(
                    "{\"type\":\"response_item\",\"payload\":{\"name\":\"request_user_input\",\"call_id\":\"missing-type\"}}\n",
                ),
            ),
            (
                "array payload",
                String::from(
                    "{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"array\",\"payload\":[]}\n",
                ),
            ),
            (
                "camel callId",
                String::from(
                    "{\"type\":\"function_call\",\"name\":\"request_user_input\",\"callId\":\"camel\"}\n",
                ),
            ),
        ] {
            assert_eq!(scan(line), Some(false), "{label}");
        }
        assert_eq!(
            scan(String::from(
                "{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"null-payload\",\"payload\":null}\n"
            )),
            Some(true),
            "null payload falls back to the root record"
        );
        let id256 = "x".repeat(256);
        let id257 = "x".repeat(257);
        assert_eq!(
            scan(format!(
                "{{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"{id256}\"}}\n"
            )),
            Some(true)
        );
        assert_eq!(
            scan(format!(
                "{{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"{id257}\"}}\n"
            )),
            Some(false)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_waiting_for_input_bounds_pending_calls_and_ignores_oversized_records() {
        let root = temp_root("codex-waiting-bounds");
        let id = codex_fixture_id();
        let mut transcript = codex_line("event_msg", "{\"type\":\"task_started\"}");
        for index in 0..33 {
            transcript.push_str(&codex_line(
                "response_item",
                &format!(
                    "{{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"call-{index}\"}}"
                ),
            ));
        }
        for index in 0..32 {
            transcript.push_str(&codex_line(
                "response_item",
                &format!(
                    "{{\"type\":\"function_call_output\",\"call_id\":\"call-{index}\",\"output\":null}}"
                ),
            ));
        }
        let file = write_codex_transcript(&root, &id, transcript.as_bytes());
        let mut cache = CodexTitleCache::default();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .waiting_for_input,
            Some(false),
            "the 33rd pending call is outside the JS cap and cannot remain after the first 32 resolve"
        );

        let padding = "x".repeat(70_000);
        let oversized_question = format!(
            "{{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"oversized-question\",\"arguments\":\"{padding}\"}}\n"
        );
        assert!(oversized_question.len() > CODEX_MAX_METADATA_LINE_BYTES);
        std::fs::write(&file, &oversized_question).unwrap();
        let mut fresh = CodexTitleCache::default();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut fresh)
                .unwrap()
                .waiting_for_input,
            Some(false),
            "an oversized question is not evidence"
        );
        let mut transcript = codex_line(
            "response_item",
            "{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"pending\"}",
        );
        transcript.push_str(&format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"pending\",\"output\":\"{padding}\"}}}}\n"
        ));
        std::fs::write(&file, transcript).unwrap();
        let mut fresh = CodexTitleCache::default();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut fresh)
                .unwrap()
                .waiting_for_input,
            Some(true),
            "an oversized answer line is skipped whole, so it does not clear the pending call"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_effort_normalization_legacy_fallback_and_nested_rejection() {
        let root = temp_root("codex-effort-normalization");
        let id = codex_fixture_id();
        let file = write_codex_transcript(
            &root,
            &id,
            codex_line("turn_context", "{\"model\":\"outer\",\"effort\":\"high\"}").as_bytes(),
        );
        let mut cache = CodexTitleCache::default();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .reasoning_effort
                .as_ref()
                .and_then(Value::as_str),
            Some("high")
        );
        let append = |bytes: String| {
            std::thread::sleep(std::time::Duration::from_millis(2));
            std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap()
                .write_all(bytes.as_bytes())
                .unwrap();
        };
        append(codex_line(
            "response_item",
            "{\"type\":\"function_call\",\"arguments\":{\"type\":\"turn_context\",\"model\":\"nested-tool-data\"}}",
        ));
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some("outer"),
            "nested tool data cannot replace the root configuration"
        );
        for invalid in [
            "null",
            "\"\"",
            "\" \"",
            "{}",
            "[]",
            "7",
            "\"unknown\"",
            "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
        ] {
            append(codex_line("turn_context", "{\"effort\":\"high\"}"));
            append(codex_line(
                "turn_context",
                &format!("{{\"effort\":{invalid}}}"),
            ));
            assert_eq!(
                scan_codex_transcript_evidence(&file, &mut cache)
                    .unwrap()
                    .reasoning_effort,
                Some(Value::Null),
                "{invalid}"
            );
        }
        append(codex_line(
            "turn_context",
            "{\"reasoning_effort\":\"xhigh\"}",
        ));
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .reasoning_effort
                .as_ref()
                .and_then(Value::as_str),
            Some("xhigh")
        );
        append(codex_line(
            "turn_context",
            "{\"effort\":null,\"reasoning_effort\":\"high\"}",
        ));
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .reasoning_effort,
            Some(Value::Null),
            "an explicit primary clear is authoritative"
        );
    }

    #[test]
    fn codex_partial_records_and_oversized_configuration_cannot_retain_effort() {
        let root = temp_root("codex-partial-effort");
        let id = codex_fixture_id();
        let file = write_codex_transcript(
            &root,
            &id,
            format!(
                "{}{}",
                codex_line("turn_context", "{\"effort\":\"high\"}"),
                codex_line("event_msg", "{\"type\":\"task_started\"}")
            )
            .as_bytes(),
        );
        let mut cache = CodexTitleCache::default();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .reasoning_effort,
            Some(Value::Null)
        );
        let full = codex_line("turn_context", "{\"effort\":\"low\"}");
        let full_without_newline = full.trim_end().to_string();
        let split = full_without_newline.len() - 2;
        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(&full_without_newline.as_bytes()[..split])
            .unwrap();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .reasoning_effort,
            Some(Value::Null),
            "an incomplete JSON record is not configuration"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(&full_without_newline.as_bytes()[split..])
            .unwrap();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .reasoning_effort
                .as_ref()
                .and_then(Value::as_str),
            Some("low"),
            "complete final JSON without a newline is valid"
        );

        let padding = "x".repeat(70_000);
        let oversized = codex_line(
            "turn_context",
            &format!("{{\"effort\":\"high\",\"padding\":\"{padding}\"}}"),
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(oversized.as_bytes())
            .unwrap();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .reasoning_effort,
            Some(Value::Null),
            "a bounded-out configuration cannot retain the previous setting"
        );
    }

    #[test]
    fn codex_truncation_and_replacement_reset_incremental_state() {
        let root = temp_root("codex-reset");
        let id = codex_fixture_id();
        let file = write_codex_transcript(
            &root,
            &id,
            format!(
                "{}{}",
                codex_line("turn_context", "{\"model\":\"older\",\"effort\":\"high\"}"),
                codex_line("event_msg", "{\"type\":\"task_complete\"}")
            )
            .as_bytes(),
        );
        let mut cache = CodexTitleCache::default();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(evidence.turn_ended, Some(true));
        std::fs::write(
            &file,
            codex_line("event_msg", "{\"type\":\"task_started\"}"),
        )
        .unwrap();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(evidence.turn_ended, Some(false));
        assert_eq!(evidence.reasoning_effort, Some(Value::Null));
        assert_eq!(
            evidence.latest_model, None,
            "shrink resets older transcript state"
        );

        let replacement = root.join("replacement.jsonl");
        std::fs::write(
            &replacement,
            codex_line(
                "turn_context",
                "{\"model\":\"replacement\",\"effort\":\"low\"}",
            ),
        )
        .unwrap();
        std::fs::rename(&replacement, &file).unwrap();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(
            evidence.latest_model.as_ref().and_then(Value::as_str),
            Some("replacement")
        );
        assert_eq!(
            evidence.reasoning_effort.as_ref().and_then(Value::as_str),
            Some("low")
        );
    }

    #[test]
    fn codex_context_aliases_and_invalid_measurements_preserve_last_valid_pair() {
        let root = temp_root("codex-context-validity");
        let id = codex_fixture_id();
        let file = write_codex_transcript(
            &root,
            &id,
            codex_line(
                "event_msg",
                "{\"type\":\"token_count\",\"info\":{\"lastTokenUsage\":{\"totalTokens\":\"11\"},\"modelContextWindow\":\"100\"}}"
            )
            .as_bytes(),
        );
        let mut cache = CodexTitleCache::default();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert!(evidence.context_observed);
        assert_eq!(
            (evidence.context_tokens, evidence.context_window),
            (11.0, 100.0)
        );
        for info in [
            "{\"last_token_usage\":{\"total_tokens\":0},\"model_context_window\":100}",
            "{\"last_token_usage\":{\"total_tokens\":12},\"model_context_window\":0}",
            "{\"last_token_usage\":{},\"model_context_window\":100}",
        ] {
            std::thread::sleep(std::time::Duration::from_millis(2));
            std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap()
                .write_all(
                    codex_line(
                        "event_msg",
                        &format!("{{\"type\":\"token_count\",\"info\":{info}}}"),
                    )
                    .as_bytes(),
                )
                .unwrap();
            let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
            assert_eq!(
                (evidence.context_tokens, evidence.context_window),
                (11.0, 100.0),
                "invalid measurement must not erase the last valid pair: {info}"
            );
        }
    }

    #[test]
    fn reasoning_effort_normalization_remains_client_gated() {
        let normalized = usage_rs::port::normalize_period(Some(vec![serde_json::json!({"sessions": {
            "codex:s": {"client":"codex","sessionId":"s","totalTokens":1,"reasoningEffort":" High "},
            "gemini:g": {"client":"gemini","sessionId":"g","totalTokens":1,"reasoningEffort":"high"}
        }})]))
        .unwrap();
        assert_eq!(normalized["sessions"]["codex:s"]["reasoningEffort"], "High");
        assert!(
            normalized["sessions"]["gemini:g"]
                .get("reasoningEffort")
                .is_none()
        );
    }

    #[test]
    fn codex_completed_turn_context_retention_matches_ten_minute_boundary() {
        let at = "2026-01-02T03:04:06.000Z";
        let at_ms = jssemantics::parse_lenient_date_ms(at).unwrap() as f64;
        let session = serde_json::json!({
            "client": "codex",
            "lastUsedAt": at,
            "turnEnded": true,
            "contextTokens": 60,
            "contextWindow": 100,
            "promptCache": Value::Null
        });
        let before = usage_rs::sessionlive_port::session_context_for_row(
            session.clone(),
            Some(Value::from(at_ms + 600_000.0)),
        )
        .unwrap();
        assert_eq!(before["percentUsed"], 60);
        let at_boundary = usage_rs::sessionlive_port::session_context_for_row(
            session.clone(),
            Some(Value::from(at_ms + 600_001.0)),
        )
        .unwrap();
        assert_eq!(at_boundary, serde_json::json!({"$undefined": true}));
        assert_eq!(
            usage_rs::sessionlive_port::session_prompt_cache_for_row(
                session,
                Some(Value::from(at_ms + 600_000.0)),
            )
            .unwrap(),
            Value::Null
        );
    }

    #[test]
    fn codex_transcript_read_gate_is_exactly_thirty_minutes() {
        crate::testprobe::clear();
        let root = temp_root("codex-read-gate");
        let id = codex_fixture_id();
        write_codex_transcript(
            &root,
            &id,
            codex_line("turn_context", "{\"model\":\"gpt-5\",\"effort\":\"high\"}").as_bytes(),
        );
        let last_used = "2026-01-02T03:04:06.000Z";
        let last_ms = jssemantics::parse_lenient_date_ms(last_used).unwrap();
        let make_periods = || {
            let mut periods = Map::new();
            periods.insert(String::from("today"), serde_json::json!({"sessions": {
                format!("codex:{id}"): {"client":"codex","sessionId":id,"totalTokens":1,"lastUsedAt":last_used}
            }}));
            periods
        };
        let env = HashMap::new();
        let mut cache = SessionTitleCache::default();
        let mut state = SessionTitleState::default();
        let apply_at = |periods: &mut Map<String, Value>,
                        cache: &mut SessionTitleCache,
                        state: &mut SessionTitleState,
                        now: i64| {
            apply_session_title_metadata_with_cache_projects_and_now(
                periods,
                &root,
                &env,
                state,
                true,
                cache,
                CatalogProjectContext {
                    resolve_projects: false,
                    data_dir: &root,
                    windows_file_urls: false,
                },
                now,
            );
        };
        let mut periods = make_periods();
        apply_at(&mut periods, &mut cache, &mut state, last_ms + 1_800_000);
        assert_eq!(
            periods["today"]["sessions"][format!("codex:{id}")]["latestModel"],
            "gpt-5"
        );
        let reads = crate::testprobe::byte_count("codex-transcript-bytes");
        assert!(reads > 0);

        crate::testprobe::clear();
        let mut periods = make_periods();
        apply_at(&mut periods, &mut cache, &mut state, last_ms + 1_800_001);
        assert_eq!(crate::testprobe::byte_count("codex-transcript-bytes"), 0);
        assert!(!crate::testprobe::snapshot().contains(&"codex-transcript-opened"));
    }

    #[test]
    fn codex_waiting_for_input_row_lifecycle_retention_and_recency_gate() {
        crate::testprobe::clear();
        let root = temp_root("codex-waiting-row-lifecycle");
        let id = codex_fixture_id();
        let question = codex_line(
            "response_item",
            "{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"lifecycle\"}",
        );
        let file = write_codex_transcript(
            &root,
            &id,
            format!(
                "{}{}",
                codex_line("event_msg", "{\"type\":\"task_started\"}"),
                question
            )
            .as_bytes(),
        );
        let last_used = "2026-01-02T03:04:06.000Z";
        let last_ms = jssemantics::parse_lenient_date_ms(last_used).unwrap();
        let mut periods = Map::new();
        periods.insert(String::from("today"), serde_json::json!({"sessions": {
            format!("codex:{id}"): {"client":"codex","sessionId":id,"totalTokens":1,"costUsd":0.25,"lastUsedAt":last_used}
        }}));
        let env = HashMap::new();
        let mut cache = SessionTitleCache::default();
        let mut state = SessionTitleState::default();
        let apply_at = |periods: &mut Map<String, Value>,
                        cache: &mut SessionTitleCache,
                        state: &mut SessionTitleState,
                        now: i64| {
            apply_session_title_metadata_with_cache_projects_and_now(
                periods,
                &root,
                &env,
                state,
                true,
                cache,
                CatalogProjectContext {
                    resolve_projects: false,
                    data_dir: &root,
                    windows_file_urls: false,
                },
                now,
            );
        };
        let key = format!("codex:{id}");
        apply_at(&mut periods, &mut cache, &mut state, last_ms + 1_800_000);
        let row = &periods["today"]["sessions"][&key];
        assert_eq!(row["waitingForInput"], true);
        assert_eq!(row["totalTokens"], 1);
        assert_eq!(row["costUsd"], 0.25);

        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(
                codex_line(
                    "response_item",
                    "{\"type\":\"function_call_output\",\"call_id\":\"lifecycle\",\"output\":null}",
                )
                .as_bytes(),
            )
            .unwrap();
        apply_at(&mut periods, &mut cache, &mut state, last_ms + 1_800_000);
        assert_eq!(
            periods["today"]["sessions"][&key]["waitingForInput"], false,
            "a successful false reading explicitly overrides the previous true"
        );

        std::fs::remove_file(&file).unwrap();
        apply_at(&mut periods, &mut cache, &mut state, last_ms + 1_800_000);
        assert_eq!(
            periods["today"]["sessions"][&key]["waitingForInput"], false,
            "missing transcripts retain the last successful boolean across ticks"
        );

        write_codex_transcript(
            &root,
            &id,
            codex_line(
                "response_item",
                "{\"type\":\"message\",\"text\":\"unrelated\"}",
            )
            .as_bytes(),
        );
        periods["today"]["sessions"][&key]["waitingForInput"] = Value::Bool(true);
        crate::testprobe::clear();
        apply_at(&mut periods, &mut cache, &mut state, last_ms + 1_800_001);
        assert_eq!(
            periods["today"]["sessions"][&key]["waitingForInput"], true,
            "outside the recency gate an absent reading never clears the row"
        );
        assert!(!crate::testprobe::snapshot().contains(&"codex-transcript-opened"));
        assert_eq!(periods["today"]["sessions"][&key]["totalTokens"], 1);
        assert_eq!(periods["today"]["sessions"][&key]["costUsd"], 0.25);
        let serialized = serde_json::to_string(&periods).unwrap()
            + &serde_json::to_string(&state.metadata_cache).unwrap();
        assert!(!serialized.contains("unrelated"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_latest_model_oversized_envelopes_and_token_count_cannot_restore() {
        for envelope in ["type-first", "timestamp-first", "paginated"] {
            let root = temp_root(&format!("codex-oversized-{envelope}"));
            let id = codex_fixture_id();
            let file = write_codex_transcript(
                &root,
                &id,
                codex_line("turn_context", "{\"model\":\"older\",\"effort\":\"high\"}").as_bytes(),
            );
            let mut cache = CodexTitleCache::default();
            assert_eq!(
                scan_codex_transcript_evidence(&file, &mut cache)
                    .unwrap()
                    .latest_model
                    .as_ref()
                    .and_then(Value::as_str),
                Some("older")
            );
            let padding = "x".repeat(70_000);
            let nested = format!(
                "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"turn_context\",\"model\":\"nested\",\"instructions\":\"{padding}\"}}}}\n"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
            std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap()
                .write_all(nested.as_bytes())
                .unwrap();
            let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
            assert_eq!(
                evidence.latest_model.as_ref().and_then(Value::as_str),
                Some("older"),
                "nested oversized tool metadata is not configuration"
            );
            let configuration = match envelope {
                "type-first" => format!(
                    "{{\"type\":\"turn_context\",\"payload\":{{\"model\":\"newer\",\"instructions\":\"{padding}\"}},\"timestamp\":\"2026-01-02T03:04:07.000Z\"}}\n"
                ),
                "timestamp-first" => format!(
                    "{{\"timestamp\":\"2026-01-02T03:04:07.000Z\",\"type\":\"turn_context\",\"payload\":{{\"model\":\"newer\",\"instructions\":\"{padding}\"}}}}\n"
                ),
                _ => format!(
                    "{{\"timestamp\":\"2026-01-02T03:04:07.000Z\",\"ordinal\":42,\"type\":\"turn_context\",\"payload\":{{\"model\":\"newer\",\"instructions\":\"{padding}\"}}}}\n"
                ),
            };
            assert!(configuration.len() > CODEX_MAX_METADATA_LINE_BYTES);
            std::thread::sleep(std::time::Duration::from_millis(2));
            std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap()
                .write_all(configuration.as_bytes())
                .unwrap();
            let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
            assert_eq!(evidence.latest_model, Some(Value::Null), "{envelope}");
            std::thread::sleep(std::time::Duration::from_millis(2));
            std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap()
                .write_all(
                    codex_line(
                        "event_msg",
                        "{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":10},\"model_context_window\":100}}"
                    )
                    .as_bytes(),
                )
                .unwrap();
            let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
            assert_eq!(evidence.latest_model, Some(Value::Null), "{envelope}");
            std::thread::sleep(std::time::Duration::from_millis(2));
            std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap()
                .write_all(codex_line("turn_context", "{\"model\":\"newest\"}").as_bytes())
                .unwrap();
            let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
            assert_eq!(
                evidence.latest_model.as_ref().and_then(Value::as_str),
                Some("newest")
            );
        }
    }

    #[test]
    fn codex_incremental_index_uses_bounded_cold_reads_and_only_appended_bytes() {
        crate::testprobe::clear();
        let root = temp_root("codex-incremental");
        let id = codex_fixture_id();
        let mut transcript =
            codex_line("turn_context", "{\"model\":\"older\",\"effort\":\"high\"}");
        transcript.push_str(&"\n".repeat(1_200_000));
        transcript.push_str(&codex_line("event_msg", "{\"type\":\"task_complete\"}"));
        let file = write_codex_transcript(&root, &id, transcript.as_bytes());
        let mut cache = CodexTitleCache::default();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(evidence.reasoning_effort, None);
        assert_eq!(evidence.turn_ended, Some(true));
        assert_eq!(
            crate::testprobe::byte_count("codex-transcript-bytes"),
            1024 * 1024
        );

        crate::testprobe::clear();
        let unchanged = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(unchanged.turn_ended, Some(true));
        assert_eq!(crate::testprobe::byte_count("codex-transcript-bytes"), 0);
        assert!(!crate::testprobe::snapshot().contains(&"codex-transcript-opened"));

        std::thread::sleep(std::time::Duration::from_millis(2));
        let append = codex_line("event_msg", "{\"type\":\"task_started\"}");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(append.as_bytes())
            .unwrap();
        crate::testprobe::clear();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(evidence.turn_ended, Some(false));
        assert_eq!(evidence.reasoning_effort, Some(Value::Null));
        assert_eq!(
            crate::testprobe::byte_count("codex-transcript-bytes"),
            append.len() as u64
        );
    }

    #[test]
    fn codex_catalog_transcript_null_and_missing_retention_follow_evidence_lifetime() {
        let root = temp_root("codex-evidence-lifecycle");
        let thread = "123e4567-e89b-42d3-a456-426614174000";
        let id = codex_fixture_id();
        let codex_db = root.join(".codex/state_5.sqlite");
        std::fs::create_dir_all(codex_db.parent().unwrap()).unwrap();
        let db = Connection::open(&codex_db).unwrap();
        db.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY, name TEXT, title TEXT, thread_source TEXT, source TEXT, model TEXT, reasoning_effort TEXT)").unwrap();
        db.execute(
            "INSERT INTO threads VALUES (?, 'Catalog title', 'private prompt', 'user', '', ' GPT-5-Codex ', ' High ')",
            [thread],
        )
        .unwrap();
        drop(db);
        let now = jssemantics::parse_lenient_date_ms("2026-01-02T03:04:06.000Z").unwrap();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                format!("codex:{id}"): {"client":"codex","sessionId":id,"totalTokens":1,"lastUsedAt":"2026-01-02T03:04:06.000Z"}
            }}),
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let apply = |periods: &mut Map<String, Value>,
                     cache: &mut SessionTitleCache,
                     state: &mut SessionTitleState| {
            apply_session_title_metadata_with_cache_projects_and_now(
                periods,
                &root,
                &env,
                state,
                true,
                cache,
                CatalogProjectContext {
                    resolve_projects: false,
                    data_dir: &root,
                    windows_file_urls: false,
                },
                now,
            );
        };
        apply(&mut periods, &mut cache, &mut state);
        let row = &periods["today"]["sessions"][format!("codex:{id}")];
        assert_eq!(row["latestModel"], "gpt-5-codex");
        assert_eq!(row["reasoningEffort"], "High");
        assert_eq!(row["title"], "Catalog title");

        write_codex_transcript(
            &root,
            &id,
            format!(
                "{}{}",
                codex_line("event_msg", "{\"type\":\"task_started\"}"),
                codex_line("turn_context", "{\"model\":\"gpt-5.1-codex\",\"effort\":\"xhigh\",\"instructions\":\"private instructions\"}")
            )
            .as_bytes(),
        );
        apply(&mut periods, &mut cache, &mut state);
        let row = &periods["today"]["sessions"][format!("codex:{id}")];
        assert_eq!(row["latestModel"], "gpt-5.1-codex");
        assert_eq!(row["reasoningEffort"], "xhigh");
        assert_eq!(row["turnEnded"], false);
        assert_eq!(row["promptCache"], Value::Null);
        let wire = serde_json::to_string(&periods).unwrap();
        assert!(!wire.contains("private instructions"));

        let clearing = root
            .join(".codex/sessions/2026/01/02")
            .join(format!("{id}.jsonl"));
        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&clearing)
            .unwrap()
            .write_all(codex_line("turn_context", "{\"effort\":null}").as_bytes())
            .unwrap();
        apply(&mut periods, &mut cache, &mut state);
        let row = &periods["today"]["sessions"][format!("codex:{id}")];
        assert_eq!(row["latestModel"], Value::Null);
        assert_eq!(row["reasoningEffort"], Value::Null);

        std::fs::remove_file(&clearing).unwrap();
        apply(&mut periods, &mut cache, &mut state);
        let row = &periods["today"]["sessions"][format!("codex:{id}")];
        assert_eq!(
            row["latestModel"],
            Value::Null,
            "retained authoritative null blocks catalog resurrection"
        );
        assert_eq!(row["reasoningEffort"], Value::Null);
        assert_eq!(row["turnEnded"], false);
        assert_eq!(row["promptCache"], Value::Null);
    }

    #[test]
    fn codex_prompt_cache_null_clears_legacy_estimates_outside_read_window() {
        let root = temp_root("codex-cache-clear");
        let id = codex_fixture_id();
        write_codex_transcript(
            &root,
            &id,
            codex_line(
                "event_msg",
                "{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":10},\"model_context_window\":100}}"
            )
            .as_bytes(),
        );
        let last_used = "2026-01-02T03:04:06.000Z";
        let last_ms = jssemantics::parse_lenient_date_ms(last_used).unwrap();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                format!("codex:{id}"): {
                    "client":"codex","sessionId":id,"totalTokens":1,"cacheReadTokens":900,
                    "lastUsedAt":last_used,
                    "promptCache":{"observedAt":last_used,"ttlSeconds":1800}
                }
            }}),
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        apply_session_title_metadata_with_cache_projects_and_now(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
            last_ms + 3_600_000,
        );
        let row = &periods["today"]["sessions"][format!("codex:{id}")];
        assert_eq!(row["promptCache"], Value::Null);
        assert_eq!(row["cacheReadTokens"], 900);
        assert!(!crate::testprobe::snapshot().contains(&"codex-transcript-opened"));
    }

    #[test]
    fn codex_waiting_for_input_anchor_seed_survives_missing_transcript_without_other_evidence() {
        let root = temp_root("codex-waiting-anchor-seed");
        let id = codex_fixture_id();
        let now = jssemantics::parse_lenient_date_ms("2026-01-02T03:04:06.000Z").unwrap();
        let anchor = serde_json::json!({"sessions": {
            format!("codex:{id}"): {"client":"codex","sessionId":id,"waitingForInput":true}
        }});
        let mut cache = SessionTitleCache::default();
        cache.seed_codex_transcript_fallbacks(&[&anchor]);
        let mut periods = Map::new();
        periods.insert(String::from("today"), serde_json::json!({"sessions": {
            format!("codex:{id}"): {"client":"codex","sessionId":id,"totalTokens":1,"lastUsedAt":"2026-01-02T03:04:06.000Z"}
        }}));
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        apply_session_title_metadata_with_cache_projects_and_now(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
            now,
        );
        assert_eq!(
            periods["today"]["sessions"][format!("codex:{id}")]["waitingForInput"],
            true
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_missing_transcript_does_not_invent_prompt_cache_null_from_unrelated_evidence() {
        let root = temp_root("codex-promptcache-absent");
        let id = codex_fixture_id();
        let now = jssemantics::parse_lenient_date_ms("2026-01-02T03:04:06.000Z").unwrap();
        let anchor = serde_json::json!({"sessions": {
            format!("codex:{id}"): {"client":"codex","sessionId":id,"latestModel":"gpt-5"}
        }});
        let mut cache = SessionTitleCache::default();
        cache.seed_codex_transcript_fallbacks(&[&anchor]);
        let mut periods = Map::new();
        periods.insert(String::from("today"), serde_json::json!({"sessions": {
            format!("codex:{id}"): {"client":"codex","sessionId":id,"totalTokens":1,"lastUsedAt":"2026-01-02T03:04:06.000Z"}
        }}));
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        apply_session_title_metadata_with_cache_projects_and_now(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
            now,
        );
        let row = &periods["today"]["sessions"][format!("codex:{id}")];
        assert_eq!(row["latestModel"], "gpt-5");
        assert!(
            row.get("promptCache").is_none(),
            "unrelated retained evidence is not proof that a transcript ever supplied null"
        );
    }

    #[test]
    fn codex_compressed_transcript_is_fail_closed_without_identity_or_metadata_leak() {
        let root = temp_root("codex-compressed");
        let id = codex_fixture_id();
        let plain_dir = root.join(".codex/sessions/2026/01/02");
        std::fs::create_dir_all(&plain_dir).unwrap();
        std::fs::write(
            plain_dir.join(format!("{id}.jsonl.zst")),
            b"not a zstd frame and not transcript text",
        )
        .unwrap();
        let now = jssemantics::parse_lenient_date_ms("2026-01-02T03:04:06.000Z").unwrap();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                format!("codex:{id}"): {"client":"codex","sessionId":id,"totalTokens":1}
            }}),
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        apply_session_title_metadata_with_cache_projects_and_now(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
            now,
        );
        let row = &periods["today"]["sessions"][format!("codex:{id}")];
        assert_eq!(row["promptCache"], Value::Null);
        assert!(row.get("latestModel").is_none());
        assert!(row.get("turnEnded").is_none());
        assert!(
            row["startedAt"]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "the rollout id still supplies the start boundary when decode fails"
        );
        assert_eq!(
            row["lastUsedAt"], row["startedAt"],
            "corrupt compressed input falls back only to the rollout timestamp, never mtime"
        );
        assert!(row.get("projectId").is_none());
        assert_eq!(
            crate::codexidentity::resolve_session_identities(&[id], &root, &env).len(),
            0
        );
    }

    fn zstd_frame(bytes: &[u8]) -> Vec<u8> {
        zstd::stream::encode_all(bytes, 1).unwrap()
    }

    fn write_codex_compressed_transcript(root: &Path, session_id: &str, bytes: &[u8]) -> PathBuf {
        let dir = root.join(".codex/sessions/2026/01/02");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{session_id}.jsonl.zst"));
        std::fs::write(&file, bytes).unwrap();
        file
    }

    #[test]
    fn codex_file_metadata_key_precedence_shadowing_and_head_tail_budgets() {
        assert_eq!(
            jsonl_project_path_from_head(
                br#"{"payload":{"cwd":"","project_path":"/workspace/fallback"}}
"#
            ),
            "/workspace/fallback",
            "empty strings are falsy and fall through the key chain"
        );
        assert_eq!(
            jsonl_project_path_from_head(
                br#"{"payload":{"cwd":1,"project_path":"/workspace/shadowed"}}
"#
            ),
            "",
            "a truthy non-string key shadows later valid keys on the same line"
        );
        assert_eq!(
            jsonl_project_path_from_head(
                br#"not json
{"payload":["array"],"cwd":"/workspace/array-payload"}
{"payload":{"working_directory":"/workspace/working"}}
"#
            ),
            "/workspace/working",
            "malformed lines and array payloads are skipped"
        );
        assert_eq!(
            jsonl_activity_timestamp_from_json_line(
                r#"{"timestamp":1,"updatedAt":"2026-01-02T03:04:08Z"}"#
            ),
            "1970-01-01T00:00:00.001Z",
            "a truthy numeric timestamp shadows lower-precedence keys and uses Date semantics"
        );
        assert_eq!(
            jsonl_activity_timestamp_from_json_line(
                r#"{"timestamp":{},"updatedAt":"2026-01-02T03:04:08Z"}"#
            ),
            "",
            "a truthy invalid timestamp object shadows lower-precedence keys"
        );
        assert_eq!(
            jsonl_activity_timestamp_from_json_line(
                r#"{"timestamp":"","updatedAt":"2026-01-02T03:04:08Z"}"#
            ),
            "2026-01-02T03:04:08.000Z",
            "empty strings are falsy and fall through to updatedAt"
        );
        assert_eq!(
            jsonl_activity_timestamp_from_json_line(
                r#"{"payload":{"timestamp":"2026-01-02T03:04:08Z"}}"#
            ),
            "",
            "payload.timestamp is not file-activity evidence in the JS contract"
        );

        let root = temp_root("codex-file-budgets");
        let filler_line = format!("{{\"type\":\"noise\",\"pad\":\"{}\"}}\n", "n".repeat(1024));
        let mut capped = String::new();
        while capped.len() <= CODEX_FILE_PROJECT_HEAD_BYTES {
            capped.push_str(&filler_line);
        }
        capped.push_str(
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/workspace/after-cap\"}}\n",
        );
        let capped_file = write_codex_transcript(&root, &codex_fixture_id(), capped.as_bytes());
        assert_eq!(
            jsonl_project_path_from_head(&codex_file_head_bytes(&capped_file)),
            "",
            "cwd first seen after the 256 KiB head cap is not project evidence"
        );

        let tail_id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174001";
        let filler = filler_line.repeat((CODEX_FILE_TIMESTAMP_TAIL_BYTES / filler_line.len()) + 2);
        let tail_file = write_codex_transcript(
            &root,
            tail_id,
            format!("{{\"timestamp\":\"2020-01-01T00:00:00Z\"}}\n{filler}").as_bytes(),
        );
        let mut cache = CodexTitleCache::default();
        let mtime = std::fs::metadata(&tail_file).unwrap().modified().unwrap();
        assert_eq!(
            codex_last_jsonl_timestamp(&tail_file, &mut cache),
            system_time_iso(mtime),
            "a timestamp outside the 64 KiB tail falls back to file mtime"
        );
        crate::testprobe::clear();
        assert_eq!(
            codex_last_jsonl_timestamp(&tail_file, &mut cache),
            system_time_iso(mtime)
        );
        assert_eq!(
            crate::testprobe::byte_count("codex-file-tail-bytes"),
            0,
            "unchanged size:mtime uses the timestamp cache"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
        append_file(
            &tail_file,
            br#"{"timestamp":"2021-02-03T04:05:06Z"}
"#,
        );
        assert_eq!(
            codex_last_jsonl_timestamp(&tail_file, &mut cache),
            "2021-02-03T04:05:06.000Z",
            "size:mtime invalidation rereads the tail"
        );
    }

    #[test]
    fn codex_file_metadata_project_cache_invalidates_on_size_or_mtime_change() {
        let root = temp_root("codex-project-cache");
        let session_id = codex_fixture_id();
        let file = write_codex_transcript(
            &root,
            &session_id,
            br#"{"type":"session_meta","payload":{"cwd":"/workspace/first-project"}}
"#,
        );
        let mut cache = CodexTitleCache::default();
        assert_eq!(
            codex_project_path_from_jsonl(&file, &mut cache),
            "/workspace/first-project"
        );
        crate::testprobe::clear();
        assert_eq!(
            codex_project_path_from_jsonl(&file, &mut cache),
            "/workspace/first-project"
        );
        assert_eq!(
            crate::testprobe::byte_count("codex-project-head-bytes"),
            0,
            "unchanged size:mtime uses the project cache"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::write(
            &file,
            br#"{"type":"session_meta","payload":{"cwd":"/workspace/second-project","pad":"x"}}
"#,
        )
        .unwrap();
        assert_eq!(
            codex_project_path_from_jsonl(&file, &mut cache),
            "/workspace/second-project",
            "size:mtime invalidation rereads the head"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::write(
            &file,
            br#"{"type":"session_meta","payload":{"cwd":"/workspace/thirds-project","pad":"x"}}
"#,
        )
        .unwrap();
        assert_eq!(
            codex_project_path_from_jsonl(&file, &mut cache),
            "/workspace/thirds-project",
            "an mtime-only change invalidates the same-length cache entry"
        );
    }

    #[test]
    fn codex_file_metadata_compressed_multiframe_and_empty_fallback_rules() {
        let root = temp_root("codex-file-compressed");
        let session_id = codex_fixture_id();
        let first = zstd_frame(
            br#"{"type":"session_meta","payload":{"cwd":"/workspace/compressed-project"}}
"#,
        );
        let end = zstd_frame(
            br#"{"type":"event_msg","payload":{"type":"task_complete"},"timestamp":"2026-01-02T03:04:08Z"}
"#,
        );
        let mut compressed = first;
        compressed.extend_from_slice(&end);
        let file = write_codex_compressed_transcript(&root, &session_id, &compressed);
        let mut cache = CodexTitleCache::default();
        let metadata = codex_file_metadata(&session_id, &file, &mut cache, true, &root);
        let expected = crate::sessionmeta::project_identity("/workspace/compressed-project", &root);
        assert_eq!(
            metadata.project.as_ref().map(|project| project.0.as_str()),
            expected["projectId"].as_str()
        );
        assert_eq!(
            metadata.project.as_ref().map(|project| project.1.as_str()),
            Some("compressed-project")
        );
        assert_eq!(metadata.last_used_at, "2026-01-02T03:04:08.000Z");

        let no_timestamp_id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174002";
        let no_timestamp = write_codex_compressed_transcript(
            &root,
            no_timestamp_id,
            &zstd_frame(
                b"{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/workspace/no-time\"}}\n",
            ),
        );
        let metadata = codex_file_metadata(no_timestamp_id, &no_timestamp, &mut cache, true, &root);
        let mtime = std::fs::metadata(&no_timestamp)
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            metadata.last_used_at,
            system_time_iso(mtime),
            "a valid compressed transcript without timestamps uses mtime"
        );

        let corrupt_id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174003";
        let corrupt = write_codex_compressed_transcript(&root, corrupt_id, b"torn zstd bytes");
        let metadata = codex_file_metadata(corrupt_id, &corrupt, &mut cache, true, &root);
        assert_eq!(
            metadata.last_used_at, metadata.started_at,
            "corrupt compressed input fails closed to the rollout-id fallback"
        );
        assert!(metadata.project.is_none());

        let empty_id = "rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-426614174004";
        let empty = write_codex_compressed_transcript(&root, empty_id, &zstd_frame(b""));
        let metadata = codex_file_metadata(empty_id, &empty, &mut cache, true, &root);
        assert_eq!(
            metadata.last_used_at, metadata.started_at,
            "strict JS semantics treat a valid empty decoded tail as unreadable rather than using mtime"
        );
        assert!(!metadata.started_at.is_empty());
    }

    fn write_codex_archived_transcript(
        root: &Path,
        session_id: &str,
        bytes: &[u8],
        compressed: bool,
    ) -> PathBuf {
        let dir = root.join(".codex/archived_sessions/2026/01/02");
        std::fs::create_dir_all(&dir).unwrap();
        let extension = if compressed { "jsonl.zst" } else { "jsonl" };
        let file = dir.join(format!("{session_id}.{extension}"));
        std::fs::write(&file, bytes).unwrap();
        file
    }

    #[test]
    fn codex_file_metadata_reads_plain_and_compressed_live_and_archived_rollouts() {
        let root = temp_root("codex-file-live-archive");
        let cases = [
            ("plain-live", false, false, "2026-01-02T03:04:10Z"),
            ("compressed-live", true, false, "2026-01-02T03:04:11Z"),
            ("plain-archived", false, true, "2026-01-02T03:04:12Z"),
            ("compressed-archived", true, true, "2026-01-02T03:04:13Z"),
        ];
        let mut sessions = Map::new();
        let mut ids = Vec::new();
        for (index, (label, compressed, archived, timestamp)) in cases.iter().enumerate() {
            let session_id =
                format!("rollout-2026-01-02T03-04-05-123e4567-e89b-42d3-a456-4266141741{index:02}");
            let plain = format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"/workspace/{label}-project\"}}}}\n{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_complete\"}},\"timestamp\":\"{timestamp}\"}}\n"
            );
            let bytes = if *compressed {
                zstd_frame(plain.as_bytes())
            } else {
                plain.into_bytes()
            };
            if *archived {
                write_codex_archived_transcript(&root, &session_id, &bytes, *compressed);
            } else if *compressed {
                write_codex_compressed_transcript(&root, &session_id, &bytes);
            } else {
                write_codex_transcript(&root, &session_id, &bytes);
            }
            sessions.insert(
                format!("codex:{session_id}"),
                serde_json::json!({"client":"codex","sessionId":session_id,"totalTokens":1}),
            );
            ids.push((session_id, label, timestamp));
        }
        let mut period = Map::new();
        period.insert(String::from("sessions"), Value::Object(sessions));
        let mut periods = Map::new();
        periods.insert(String::from("today"), Value::Object(period));
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        for (session_id, label, timestamp) in ids {
            let row = &periods["today"]["sessions"][format!("codex:{session_id}")];
            let expected_last = jssemantics::parse_lenient_date_ms(timestamp)
                .map(crate::runtime::iso_from_ms)
                .unwrap();
            assert_eq!(row["lastUsedAt"], expected_last, "{label}");
            assert_eq!(row["projectLabel"], format!("{label}-project"), "{label}");
            assert_eq!(row["totalTokens"], 1, "{label}: usage is unchanged");
        }
        let serialized = serde_json::to_string(&periods).unwrap();
        for (label, _, _, _) in cases {
            assert!(!serialized.contains(&format!("/workspace/{label}-project")));
        }
    }

    #[test]
    fn codex_compressed_transcript_recovers_metadata_across_frames_without_text_leak() {
        let root = temp_root("codex-compressed-positive");
        let id = codex_fixture_id();
        let native = "123e4567-e89b-42d3-a456-426614174000";
        let header = format!(
            "{}\n",
            serde_json::json!({"type":"session_meta","payload":{"id":native,"cwd":"/private/project"}})
        );
        let first = zstd_frame(header.as_bytes());
        let middle = zstd_frame(concat!(
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
            "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5.1-codex\",\"effort\":\"high\",\"instructions\":\"private instructions\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call_output\",\"output\":\"private tool output\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"text\":\"private user prompt\"}]}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"text\":\"private assistant content\"}]}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":60},\"model_context_window\":100}}}\n"
        ).as_bytes());
        let end =
            zstd_frame(b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n");
        let mut compressed = first.clone();
        compressed.extend_from_slice(&middle);
        compressed.extend_from_slice(&end);
        let file = write_codex_compressed_transcript(&root, &id, &compressed);
        let mut cache = SessionTitleCache::default();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache.codex).unwrap();
        assert_eq!(
            evidence.latest_model,
            Some(Value::String(String::from("gpt-5.1-codex")))
        );
        assert_eq!(
            evidence.reasoning_effort,
            Some(Value::String(String::from("high")))
        );
        assert_eq!(evidence.turn_ended, Some(true));
        assert!(evidence.context_observed);
        assert_eq!(
            (evidence.context_tokens, evidence.context_window),
            (60.0, 100.0)
        );

        crate::testprobe::clear();
        assert!(scan_codex_transcript_evidence(&file, &mut cache.codex).is_some());
        assert!(
            !crate::testprobe::snapshot().contains(&"codex-transcript-opened"),
            "unchanged compressed metadata uses the existing stat cache"
        );

        let now = jssemantics::parse_lenient_date_ms("2026-01-02T03:04:06.000Z").unwrap();
        let mut periods = Map::new();
        periods.insert(String::from("today"), serde_json::json!({"sessions": {
            format!("codex:{id}"): {"client":"codex","sessionId":id,"totalTokens":7,"costUsd":0.25,"lastUsedAt":"2026-01-02T03:04:06.000Z"}
        }}));
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        apply_session_title_metadata_with_cache_projects_and_now(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
            now,
        );
        let row = &periods["today"]["sessions"][format!("codex:{id}")];
        assert_eq!(row["latestModel"], "gpt-5.1-codex");
        assert_eq!(row["reasoningEffort"], "high");
        assert_eq!(row["turnEnded"], true);
        assert_eq!(row["contextTokens"], 60);
        assert_eq!(row["contextWindow"], 100);
        assert_eq!(row["promptCache"], Value::Null);
        assert_eq!(row["totalTokens"], 7);
        assert_eq!(row["costUsd"], 0.25);
        let serialized = serde_json::to_string(&periods).unwrap()
            + &serde_json::to_string(&state.metadata_cache).unwrap();
        assert!(!serialized.contains("private instructions"));
        assert!(!serialized.contains("private tool output"));
        assert!(!serialized.contains("private user prompt"));
        assert!(!serialized.contains("private assistant content"));
        assert!(!serialized.contains("/private/project"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_waiting_for_input_compressed_frames_and_fail_closed() {
        let root = temp_root("codex-waiting-compressed");
        let id = codex_fixture_id();
        let question = zstd_frame(
            b"{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"compressed\"}}\n",
        );
        let mut open =
            zstd_frame(b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n");
        open.extend_from_slice(&question);
        let file = write_codex_compressed_transcript(&root, &id, &open);
        let mut cache = CodexTitleCache::default();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .waiting_for_input,
            Some(true)
        );

        let mut resolved = open.clone();
        resolved.extend_from_slice(&zstd_frame(
            b"{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call_output\",\"call_id\":\"compressed\",\"output\":null}}\n",
        ));
        std::fs::write(&file, resolved).unwrap();
        let mut cache = CodexTitleCache::default();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .waiting_for_input,
            Some(false)
        );

        std::fs::write(&file, zstd_frame(b"")).unwrap();
        let mut cache = CodexTitleCache::default();
        assert_eq!(
            scan_codex_transcript_evidence(&file, &mut cache)
                .unwrap()
                .waiting_for_input,
            Some(false),
            "a valid empty compressed frame is a successful empty scan, not invented input"
        );
        std::fs::write(&file, b"torn zstd bytes").unwrap();
        let mut cache = CodexTitleCache::default();
        assert!(
            scan_codex_transcript_evidence(&file, &mut cache).is_none(),
            "corrupt compressed input fails closed with no partial waiting evidence"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_compressed_cache_invalidates_on_replacement_and_delete() {
        let root = temp_root("codex-compressed-cache");
        let id = codex_fixture_id();
        let open = zstd_frame(concat!(
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
            "{\"type\":\"turn_context\",\"payload\":{\"model\":\"older\",\"effort\":\"high\"}}\n"
        ).as_bytes());
        let file = write_codex_compressed_transcript(&root, &id, &open);
        let mut cache = CodexTitleCache::default();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(evidence.turn_ended, Some(false));
        assert_eq!(
            evidence.latest_model,
            Some(Value::String(String::from("older")))
        );

        let replacement = root.join("replacement.zst");
        let replaced = zstd_frame(
            concat!(
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"newer\",\"effort\":\"low\"}}\n"
            )
            .as_bytes(),
        );
        std::fs::write(&replacement, replaced).unwrap();
        std::fs::rename(&replacement, &file).unwrap();
        let evidence = scan_codex_transcript_evidence(&file, &mut cache).unwrap();
        assert_eq!(evidence.turn_ended, Some(true));
        assert_eq!(
            evidence.latest_model,
            Some(Value::String(String::from("newer")))
        );
        assert_eq!(
            evidence.reasoning_effort,
            Some(Value::String(String::from("low")))
        );

        std::fs::remove_file(&file).unwrap();
        assert!(scan_codex_transcript_evidence(&file, &mut cache).is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_compressed_corrupt_transcript_supplies_no_partial_metadata() {
        let root = temp_root("codex-compressed-corrupt");
        let id = codex_fixture_id();
        let good = zstd_frame(b"{\"type\":\"turn_context\",\"payload\":{\"model\":\"partial\",\"effort\":\"high\"}}\n");
        let mut torn = good.clone();
        torn.extend_from_slice(&good[..good.len() - 1]);
        let file = write_codex_compressed_transcript(&root, &id, &torn);
        let mut cache = CodexTitleCache::default();
        assert!(scan_codex_transcript_evidence(&file, &mut cache).is_none());
        let mut trailing = good.clone();
        trailing.extend_from_slice(b"corrupt tail");
        std::fs::write(&file, trailing).unwrap();
        assert!(scan_codex_transcript_evidence(&file, &mut cache).is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn t3_v2_unusable_rows_shadow_legacy_and_missing_store_is_not_removal() {
        let root = temp_root("t3-shadow");
        let db = write_t3_v2_store(&root);
        insert_t3_v2(&db, "placeholder", "native", "New thread", "claudeAgent");
        db.execute(
            "INSERT INTO projection_threads VALUES ('legacy','Stale legacy',NULL)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO provider_session_runtime VALUES ('legacy','claudeAgent',?)",
            [String::from(
                "{\"threadId\":\"legacy\",\"resume\":\"native\"}",
            )],
        )
        .unwrap();
        db.execute(
            "INSERT INTO projection_threads VALUES ('legacy-positive','Legacy title',NULL)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO provider_session_runtime VALUES ('legacy-positive','claudeAgent',?)",
            [String::from(
                "{\"threadId\":\"legacy-positive\",\"resume\":\"legacy-native\"}",
            )],
        )
        .unwrap();
        drop(db);
        let env = HashMap::new();
        let (titles, invalid) = read_t3_session_meta(
            &[String::from("native"), String::from("legacy-native")],
            "claudeAgent",
            &root,
            &env,
        );
        assert_eq!(
            titles.get("legacy-native"),
            Some(&String::from("Legacy title"))
        );
        assert!(!titles.contains_key("native"));
        assert!(invalid.contains("native"));
        let (missing_titles, missing_invalid) = read_t3_session_meta(
            &[String::from("native")],
            "claudeAgent",
            &root.join("absent"),
            &env,
        );
        assert!(missing_titles.is_empty());
        assert!(missing_invalid.is_empty());
    }

    #[test]
    fn claude_desktop_title_is_fallback_and_confirmed_removal_invalidates_it() {
        let root = temp_root("claude-desktop");
        let dir = root.join("Library/Application Support/Claude/claude-code-sessions/account/org");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("local_one.json");
        std::fs::write(
            &file,
            "{\"cliSessionId\":\"native\",\"title\":\"Desktop title\"}",
        )
        .unwrap();
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            claude_period("native", Some("scan label")),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        assert_eq!(
            periods["today"]["sessions"]["claude:native"]["title"],
            "Desktop title"
        );
        assert_eq!(
            state.catalog_title_sources.get("claude:native"),
            Some(&String::from(DESKTOP_TITLE_SOURCE))
        );

        std::fs::remove_file(&file).unwrap();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            claude_period("native", Some("Desktop title")),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        assert_eq!(
            periods["today"]["sessions"]["claude:native"]["title"],
            "scan label"
        );
        assert_eq!(state.t3_titles.get("claude:native"), Some(&None));
    }
    fn antigravity_period(session_id: &str, title: Option<&str>) -> Value {
        let mut session =
            serde_json::json!({"client":"antigravity","sessionId":session_id,"totalTokens":1});
        if let Some(title) = title {
            session["title"] = Value::String(title.to_string());
        }
        serde_json::json!({"sessions": {format!("antigravity:{session_id}"): session}})
    }

    fn insert_antigravity_provider(file: &Path, native: &str, title: &str) {
        let db = Connection::open(file).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_threads SET title = ? WHERE thread_id = 'parent'",
            [title],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO orchestration_v2_projection_provider_threads VALUES ('ap','parent','antigravity',?)",
            [serde_json::json!({"nativeThreadRef":{"nativeId":native,"driver":"antigravity","strength":"strong"}}).to_string()],
        )
        .unwrap();
    }

    #[test]
    fn antigravity_t3_title_is_applied_and_placeholder_invalidates_it() {
        let root = temp_root("antigravity-t3-title");
        let file = crate::t3relations::tests::fixture(&root);
        insert_antigravity_provider(&file, "anti-native", "T3 ACP title");
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_period("anti-native", None),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        assert_eq!(
            periods["today"]["sessions"]["antigravity:anti-native"]["title"],
            "T3 ACP title"
        );
        assert_eq!(
            state.t3_titles.get("antigravity:anti-native"),
            Some(&Some(String::from("T3 ACP title")))
        );
        assert_eq!(
            state
                .antigravity_catalog_title_sources
                .get("antigravity:anti-native")
                .and_then(|source| source.t3.as_ref()),
            Some(&file.to_string_lossy().into_owned())
        );
        let (_, sources) = state.ledger_values();
        assert_eq!(
            sources["antigravity:anti-native"]["t3"],
            Value::String(file.to_string_lossy().into_owned())
        );

        let db = Connection::open(&file).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_threads SET title = 'New thread' WHERE thread_id = 'parent'",
            [],
        )
        .unwrap();
        drop(db);
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_period("anti-native", Some("T3 ACP title")),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, false);
        assert!(
            periods["today"]["sessions"]["antigravity:anti-native"]
                .get("title")
                .is_none(),
            "without a native catalog resolver the placeholder must not masquerade as a title"
        );
        assert_eq!(state.t3_titles.get("antigravity:anti-native"), Some(&None));
        assert!(
            state
                .invalidated_title_keys
                .contains("antigravity:anti-native")
        );
    }

    #[test]
    fn antigravity_complete_ownership_absence_revokes_t3_and_missing_store_retains_title() {
        let root = temp_root("antigravity-t3-revoke");
        let file = crate::t3relations::tests::fixture(&root);
        let env = HashMap::new();
        let key = "antigravity:anti-native";
        let mut state = SessionTitleState::default();
        state
            .t3_titles
            .insert(String::from(key), Some(String::from("Remembered")));
        state.antigravity_catalog_title_sources.insert(
            String::from(key),
            AntigravityCatalogTitleSource {
                native: None,
                t3: Some(file.to_string_lossy().into_owned()),
            },
        );
        let mut session = serde_json::json!({
            "client":"antigravity","sessionId":"anti-native","totalTokens":1,
            "title":"Remembered","t3ThreadId":"parent","parentSessionId":"x","t3ParentLink":true
        });
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {key: session}}),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, false);
        let row = &periods["today"]["sessions"][key];
        assert!(row.get("title").is_none());
        assert!(row.get("t3ThreadId").is_none());
        assert!(row.get("parentSessionId").is_none());
        assert!(row.get("t3ParentLink").is_none());
        assert_eq!(
            state.metadata_cache[key].get("t3ThreadRevoked"),
            Some(&Value::Bool(true))
        );

        session =
            serde_json::json!({"client":"antigravity","sessionId":"anti-native","totalTokens":1});
        let missing = temp_root("antigravity-t3-missing");
        let mut retained_state = SessionTitleState::default();
        retained_state
            .t3_titles
            .insert(String::from(key), Some(String::from("Remembered")));
        retained_state.antigravity_catalog_title_sources.insert(
            String::from(key),
            AntigravityCatalogTitleSource {
                native: None,
                t3: Some(file.to_string_lossy().into_owned()),
            },
        );
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {key: session}}),
        );
        apply_session_title_metadata(&mut periods, &missing, &env, &mut retained_state, true);
        assert_eq!(
            periods["today"]["sessions"][key]["title"], "Remembered",
            "an unreadable/missing prior store is inconclusive rather than negative evidence"
        );
    }

    type SummaryTestRow<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);

    fn write_summary_db(
        path: &Path,
        rows: &[SummaryTestRow<'_>],
        include_parent: bool,
        include_agent: bool,
    ) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::remove_file(path);
        let db = Connection::open(path).unwrap();
        let mut columns = vec![
            "conversation_id TEXT PRIMARY KEY",
            "title TEXT",
            "preview TEXT",
            "workspace_uris TEXT",
        ];
        if include_parent {
            columns.push("parent_conversation_id TEXT");
        }
        if include_agent {
            columns.push("agent_name TEXT");
        }
        db.execute_batch(&format!(
            "CREATE TABLE conversation_summaries ({})",
            columns.join(",")
        ))
        .unwrap();
        for (id, title, preview, agent) in rows {
            let mut names = vec!["conversation_id", "title", "preview", "workspace_uris"];
            let as_text = |value: Option<&str>| {
                value.map_or(rusqlite::types::Value::Null, |value| {
                    rusqlite::types::Value::Text(value.to_string())
                })
            };
            let mut values: Vec<rusqlite::types::Value> = vec![
                rusqlite::types::Value::Text((*id).to_string()),
                as_text(*title),
                as_text(*preview),
                rusqlite::types::Value::Null,
            ];
            if include_agent {
                names.push("agent_name");
                values.push(as_text(*agent));
            }
            let marks = names.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            db.execute(
                &format!(
                    "INSERT INTO conversation_summaries ({}) VALUES ({marks})",
                    names.join(",")
                ),
                rusqlite::params_from_iter(values),
            )
            .unwrap();
        }
    }

    fn native_db(root: &Path, store: &str) -> PathBuf {
        root.join(".gemini")
            .join(store)
            .join("conversation_summaries.db")
    }

    fn antigravity_scan_period(id: &str, title: Option<&str>) -> Value {
        let mut row = serde_json::json!({
            "client":"antigravity","sessionId":id,"totalTokens":7,"costUsd":0.25
        });
        if let Some(title) = title {
            row["title"] = Value::from(title);
        }
        serde_json::json!({"sessions": {format!("antigravity:{id}"): row}})
    }

    fn set_summary_workspace(path: &Path, id: &str, workspace_uris: Option<&str>) {
        let db = Connection::open(path).unwrap();
        db.execute(
            "UPDATE conversation_summaries SET workspace_uris = ? WHERE conversation_id = ?",
            rusqlite::params![workspace_uris, id],
        )
        .unwrap();
    }

    fn set_summary_parent(path: &Path, id: &str, parent: rusqlite::types::Value) {
        let db = Connection::open(path).unwrap();
        db.execute(
            "UPDATE conversation_summaries SET parent_conversation_id = ? WHERE conversation_id = ?",
            rusqlite::params![parent, id],
        )
        .unwrap();
    }

    #[test]
    fn antigravity_file_url_and_workspace_projection_match_the_url_boundary() {
        assert_eq!(
            file_url_path("file:///tmp/project%20name", false),
            Some(String::from("/tmp/project name"))
        );
        assert_eq!(
            file_url_path("FILE:/../tmp/./project", false),
            Some(String::from("/tmp/project"))
        );
        assert_eq!(file_url_path("/tmp/plain", false), None);
        assert_eq!(file_url_path("file://server/share/x", false), None);
        assert_eq!(file_url_path("file:///tmp/%zz", false), None);
        assert_eq!(file_url_path("file:///tmp/a%2fb", false), None);
        assert_eq!(
            file_url_path("file:///c:/project", true),
            Some(String::from("c:\\project"))
        );
        assert_eq!(
            file_url_path("file://server/share/x", true),
            Some(String::from("\\\\server\\share\\x"))
        );
        assert_eq!(file_url_path("file:///tmp/project", true), None);

        let root = temp_root("workspace-parse");
        let first = project_from_workspace_uris(
            Some(r#"["not json","file:///workspace/project%20name"]"#),
            true,
            &root,
            false,
        );
        let expected = crate::sessionmeta::project_identity("/workspace/project name", &root);
        assert_eq!(
            first,
            Some((
                expected["projectId"].as_str().unwrap().to_string(),
                expected["projectLabel"].as_str().unwrap().to_string()
            ))
        );
        assert!(project_from_workspace_uris(Some("[]"), true, &root, false).is_none());
        assert!(project_from_workspace_uris(Some("not json"), true, &root, false).is_none());
        assert!(
            project_from_workspace_uris(
                Some(r#"["file:///workspace/project%20name"]"#),
                false,
                &root,
                false,
            )
            .is_none()
        );
    }

    #[test]
    fn antigravity_workspace_project_is_independent_from_title_and_does_not_copy_private_fields() {
        let root = temp_root("antigravity-project-positive");
        let workspace = root.join("workspace-alpha");
        std::fs::create_dir_all(&workspace).unwrap();
        let db_path = native_db(&root, "antigravity");
        write_summary_db(&db_path, &[("anti", None, None, None)], true, true);
        let uri = format!("file://{}", workspace.to_string_lossy());
        set_summary_workspace(
            &db_path,
            "anti",
            Some(&serde_json::json!([uri]).to_string()),
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("anti", Some("scan label")),
        );
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: true,
                data_dir: &root,
                windows_file_urls: false,
            },
        );
        let key = "antigravity:anti";
        let row = &periods["today"]["sessions"][key];
        let expected = crate::sessionmeta::project_identity(&workspace.to_string_lossy(), &root);
        assert_eq!(row["projectId"], expected["projectId"]);
        assert_eq!(row["projectLabel"], expected["projectLabel"]);
        assert_eq!(
            row["title"], "scan label",
            "empty catalog title evidence restores the scan fallback"
        );
        assert_eq!(row["totalTokens"], 7);
        assert_eq!(row["costUsd"], 0.25);
        let metadata = &state.metadata_cache[key];
        assert_eq!(metadata["projectId"], expected["projectId"]);
        assert_eq!(metadata["catalogProjectResolved"], true);
        assert_eq!(metadata["catalogTitle"], Value::Null);
        assert!(metadata.get("workspaceUris").is_none());
        assert!(metadata.get("workspace_uris").is_none());
        assert!(metadata.get("firstUserMessage").is_none());
        assert_eq!(
            state.catalog_projects["today"][key], expected["projectId"],
            "the per-period ledger records only the derived project id"
        );
    }

    #[test]
    fn antigravity_title_positive_and_project_absent_are_independent() {
        let root = temp_root("antigravity-title-without-project");
        let db_path = native_db(&root, "antigravity");
        write_summary_db(
            &db_path,
            &[("anti", Some("Native title"), None, None)],
            true,
            true,
        );
        set_summary_workspace(&db_path, "anti", Some("malformed"));
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut periods = Map::new();
        periods.insert(String::from("today"), antigravity_scan_period("anti", None));
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        let key = "antigravity:anti";
        let row = &periods["today"]["sessions"][key];
        assert_eq!(row["title"], "Native title");
        assert!(row.get("projectId").is_none());
        assert_eq!(
            state.metadata_cache[key]["catalogProjectResolved"],
            Value::Bool(true)
        );
        assert!(state.metadata_cache[key].get("projectId").is_none());
    }

    #[test]
    fn antigravity_missing_store_restores_anchor_project_and_definitive_miss_clears_it() {
        let root = temp_root("antigravity-project-retention");
        let key = "antigravity:anti";
        let project = crate::sessionmeta::project_identity("/tmp/anchored-project", &root);
        let project_id = project["projectId"].as_str().unwrap();
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        state.seed_catalog_projects(&serde_json::json!({
            "today": {key: project_id},
            "month": {},
            "allTime": {},
            "labels": {project_id: "anchored-project"}
        }));
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(String::from("today"), antigravity_scan_period("anti", None));
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: true,
                data_dir: &root,
                windows_file_urls: false,
            },
        );
        let row = &periods["today"]["sessions"][key];
        assert_eq!(row["projectId"], project_id);
        assert_eq!(row["projectLabel"], "anchored-project");
        assert!(
            state.metadata_cache[key]
                .get("catalogProjectResolved")
                .is_none()
        );

        let db_path = native_db(&root, "antigravity");
        write_summary_db(&db_path, &[], true, true);
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {key: row.clone()}}),
        );
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: true,
                data_dir: &root,
                windows_file_urls: false,
            },
        );
        let row = &periods["today"]["sessions"][key];
        assert!(row.get("projectId").is_none());
        assert_eq!(
            state.metadata_cache[key]["catalogProjectResolved"],
            Value::Bool(true)
        );
        assert!(state.catalog_projects["today"].get(key).is_none());
    }

    #[test]
    fn antigravity_cached_workspace_reprojects_when_projects_are_enabled_later() {
        let root = temp_root("antigravity-project-reproject");
        let workspace = root.join("reprojected");
        std::fs::create_dir_all(&workspace).unwrap();
        let db_path = native_db(&root, "antigravity");
        write_summary_db(&db_path, &[("anti", None, None, None)], true, true);
        let uri = format!("file://{}", workspace.to_string_lossy());
        set_summary_workspace(
            &db_path,
            "anti",
            Some(&serde_json::json!([uri]).to_string()),
        );
        let env = HashMap::new();
        let key = "antigravity:anti";
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(String::from("today"), antigravity_scan_period("anti", None));
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
        );
        assert!(periods["today"]["sessions"][key].get("projectId").is_none());
        std::fs::remove_file(&db_path).unwrap();
        let mut periods = Map::new();
        periods.insert(String::from("today"), antigravity_scan_period("anti", None));
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: true,
                data_dir: &root,
                windows_file_urls: false,
            },
        );
        let expected = crate::sessionmeta::project_identity(&workspace.to_string_lossy(), &root);
        assert_eq!(
            periods["today"]["sessions"][key]["projectId"],
            expected["projectId"]
        );
    }

    #[test]
    fn antigravity_scan_project_identity_stays_authoritative_over_catalog_projection() {
        let root = temp_root("antigravity-scan-project-authoritative");
        let workspace = root.join("catalog-project");
        std::fs::create_dir_all(&workspace).unwrap();
        let db_path = native_db(&root, "antigravity");
        write_summary_db(&db_path, &[("anti", None, None, None)], true, true);
        let uri = format!("file://{}", workspace.to_string_lossy());
        set_summary_workspace(
            &db_path,
            "anti",
            Some(&serde_json::json!([uri]).to_string()),
        );
        let key = "antigravity:anti";
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        state.seed_catalog_projects(&serde_json::json!({
            "today": {key: "stale-catalog-project"},
            "month": {},
            "allTime": {},
            "labels": {}
        }));
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {key: {
                "client":"antigravity","sessionId":"anti","totalTokens":7,
                "projectId":"scan-project","projectLabel":"scan"
            }}}),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        assert_eq!(
            periods["today"]["sessions"][key]["projectId"],
            "scan-project"
        );
        assert!(
            state.catalog_projects["today"].get(key).is_none(),
            "fresh scan identity is not catalog-owned and removes the stale source"
        );
    }

    #[test]
    fn antigravity_t3_wins_then_placeholder_recovers_native_with_mixed_provenance() {
        let root = temp_root("antigravity-native-t3-mix");
        let native_path = native_db(&root, "antigravity");
        write_summary_db(
            &native_path,
            &[(
                "anti-native",
                Some("  Native   catalog title  "),
                None,
                None,
            )],
            true,
            true,
        );
        let t3_file = crate::t3relations::tests::fixture(&root);
        insert_antigravity_provider(&t3_file, "anti-native", "T3 ACP title");
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("anti-native", None),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        let row = &periods["today"]["sessions"]["antigravity:anti-native"];
        assert_eq!(row["title"], "T3 ACP title");
        assert_eq!(row["totalTokens"], 7);
        assert_eq!(row["costUsd"], 0.25);
        let source = state
            .antigravity_catalog_title_sources
            .get("antigravity:anti-native")
            .unwrap();
        assert_eq!(
            source.native.as_deref(),
            Some(native_path.to_string_lossy().as_ref())
        );
        assert_eq!(
            source.t3.as_deref(),
            Some(t3_file.to_string_lossy().as_ref())
        );
        let (titles, sources) = state.ledger_values();
        assert_eq!(titles["antigravity:anti-native"], "T3 ACP title");
        assert_eq!(
            sources["antigravity:anti-native"]["native"],
            native_path.to_string_lossy().as_ref()
        );
        assert_eq!(
            sources["antigravity:anti-native"]["t3"],
            t3_file.to_string_lossy().as_ref()
        );
        let round_tripped = SessionTitleState::from_anchor(Some(&titles), Some(&sources));
        assert_eq!(
            round_tripped
                .antigravity_catalog_title_sources
                .get("antigravity:anti-native"),
            state
                .antigravity_catalog_title_sources
                .get("antigravity:anti-native")
        );

        let db = Connection::open(&t3_file).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_threads SET title = 'New thread' WHERE thread_id = 'parent'",
            [],
        )
        .unwrap();
        drop(db);
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        let row = &periods["today"]["sessions"]["antigravity:anti-native"];
        assert_eq!(row["title"], "Native catalog title");
        assert_eq!(row["totalTokens"], 7);
        assert_eq!(row["costUsd"], 0.25);
        assert_eq!(
            state.catalog_title_sources.get("antigravity:anti-native"),
            Some(&native_path.to_string_lossy().into_owned())
        );
        assert!(
            !state
                .antigravity_catalog_title_sources
                .contains_key("antigravity:anti-native"),
            "a native-only positive result replaces the prior mixed provenance shape"
        );
        assert_eq!(
            state.t3_titles.get("antigravity:anti-native"),
            Some(&Some(String::from("Native catalog title")))
        );
        assert!(
            !state
                .invalidated_title_keys
                .contains("antigravity:anti-native")
        );
    }

    #[test]
    fn antigravity_native_schema_fallbacks_and_title_cleaning_match_js() {
        let root = temp_root("antigravity-native-schema");
        let path = native_db(&root, "antigravity");
        let long_preview = format!("  preview   {}  ", "x".repeat(120));
        write_summary_db(
            &path,
            &[("legacy", Some("   "), Some(&long_preview), None)],
            false,
            false,
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("legacy", None),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        let title = periods["today"]["sessions"]["antigravity:legacy"]["title"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(title.chars().count(), 96);
        assert!(title.starts_with("preview x"));
        assert!(
            !title.ends_with('…'),
            "native summaries truncate without an ellipsis"
        );

        write_summary_db(
            &path,
            &[("agent", None, Some("   "), Some("  Agent   fallback  "))],
            true,
            true,
        );
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("agent", None),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"]["antigravity:agent"]["title"],
            "Agent fallback"
        );
    }

    #[test]
    fn antigravity_empty_row_is_clearing_evidence_and_restores_scan_title() {
        let root = temp_root("antigravity-native-empty-row");
        let path = native_db(&root, "antigravity");
        write_summary_db(
            &path,
            &[("anti-native", Some("Catalog title"), None, None)],
            true,
            true,
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("anti-native", Some("Native scan")),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"]["antigravity:anti-native"]["title"],
            "Catalog title"
        );

        write_summary_db(
            &path,
            &[("anti-native", Some("  "), Some(""), None)],
            true,
            true,
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"]["antigravity:anti-native"]["title"],
            "Native scan"
        );
        assert_eq!(state.t3_titles.get("antigravity:anti-native"), Some(&None));
        assert!(
            state
                .invalidated_title_keys
                .contains("antigravity:anti-native")
        );
        assert_eq!(
            state.metadata_cache["antigravity:anti-native"]["invalidatedTitle"],
            "Catalog title"
        );

        let root = temp_root("antigravity-native-equal-scan");
        let path = native_db(&root, "antigravity");
        write_summary_db(
            &path,
            &[("anti-native", Some("Shared title"), None, None)],
            true,
            true,
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("anti-native", Some("Shared title")),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        write_summary_db(&path, &[("anti-native", None, None, None)], true, true);
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"]["antigravity:anti-native"]["title"], "Shared title",
            "a same-text fresh scan title remains native evidence rather than catalog residue"
        );
    }

    #[test]
    fn antigravity_missing_or_unreadable_store_retains_then_confirmed_miss_clears() {
        let root = temp_root("antigravity-native-store-retention");
        let path = native_db(&root, "antigravity");
        write_summary_db(
            &path,
            &[("anti-native", Some("Native title"), None, None)],
            true,
            true,
        );
        let env = HashMap::new();
        let key = "antigravity:anti-native";
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("anti-native", None),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert_eq!(periods["today"]["sessions"][key]["title"], "Native title");

        let hidden = path.with_file_name("conversation_summaries.db.hidden");
        std::fs::rename(&path, &hidden).unwrap();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert_eq!(periods["today"]["sessions"][key]["title"], "Native title");

        let (titles, sources) = state.ledger_values();
        let mut cold_state = SessionTitleState::from_anchor(Some(&titles), Some(&sources));
        let mut cold_cache = SessionTitleCache::default();
        let mut cold_periods = Map::new();
        cold_periods.insert(
            String::from("today"),
            antigravity_scan_period("anti-native", None),
        );
        apply_session_title_metadata_with_cache(
            &mut cold_periods,
            &root,
            &env,
            &mut cold_state,
            true,
            &mut cold_cache,
        );
        assert_eq!(
            cold_periods["today"]["sessions"][key]["title"], "Native title",
            "cold-cache retention uses the prior native store provenance as inconclusive evidence"
        );

        std::fs::rename(&hidden, &path).unwrap();
        std::fs::write(&path, b"not sqlite").unwrap();
        apply_session_title_metadata_with_cache(
            &mut cold_periods,
            &root,
            &env,
            &mut cold_state,
            false,
            &mut cold_cache,
        );
        assert_eq!(
            cold_periods["today"]["sessions"][key]["title"], "Native title",
            "an unreadable store is incomplete evidence, not a definitive miss"
        );

        write_summary_db(&path, &[], true, true);
        apply_session_title_metadata_with_cache(
            &mut cold_periods,
            &root,
            &env,
            &mut cold_state,
            false,
            &mut cold_cache,
        );
        assert!(
            cold_periods["today"]["sessions"][key]
                .get("title")
                .is_none()
        );
        assert_eq!(cold_state.t3_titles.get(key), Some(&None));
    }

    #[test]
    fn antigravity_parent_link_filters_self_blank_and_malformed_values() {
        let root = temp_root("antigravity-parent-values");
        let path = native_db(&root, "antigravity");
        write_summary_db(
            &path,
            &[
                ("parent-1", Some("Parent"), None, None),
                ("child-1", None, None, Some("  child agent  ")),
                ("self-parent", Some("Self"), None, None),
                ("blank-parent", Some("Blank"), None, None),
                ("malformed-parent", Some("Malformed"), None, None),
            ],
            true,
            true,
        );
        for (id, parent) in [
            (
                "child-1",
                rusqlite::types::Value::Text(String::from(" parent-1 ")),
            ),
            (
                "self-parent",
                rusqlite::types::Value::Text(String::from("self-parent")),
            ),
            (
                "blank-parent",
                rusqlite::types::Value::Text(String::from("  ")),
            ),
            ("malformed-parent", rusqlite::types::Value::Blob(vec![7])),
        ] {
            set_summary_parent(&path, id, parent);
        }
        let row = |id: &str| serde_json::json!({"client":"antigravity","sessionId":id,"totalTokens":7,"costUsd":0.25});
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                "antigravity:parent-1": row("parent-1"),
                "antigravity:child-1": row("child-1"),
                "antigravity:self-parent": row("self-parent"),
                "antigravity:blank-parent": row("blank-parent"),
                "antigravity:malformed-parent": row("malformed-parent")
            }}),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);

        let sessions = &periods["today"]["sessions"];
        assert_eq!(
            sessions["antigravity:child-1"]["parentSessionId"],
            "parent-1"
        );
        assert_eq!(sessions["antigravity:child-1"]["title"], "child agent");
        assert_eq!(sessions["antigravity:child-1"]["totalTokens"], 7);
        assert_eq!(sessions["antigravity:child-1"]["costUsd"], 0.25);
        assert!(
            sessions["antigravity:child-1"]
                .get("t3ParentLink")
                .is_none()
        );
        assert!(sessions["antigravity:child-1"].get("t3ThreadId").is_none());
        for key in [
            "antigravity:parent-1",
            "antigravity:self-parent",
            "antigravity:blank-parent",
            "antigravity:malformed-parent",
        ] {
            assert!(sessions[key].get("parentSessionId").is_none(), "{key}");
        }
        let metadata = &state.metadata_cache["antigravity:child-1"];
        assert_eq!(metadata["parentSessionId"], "parent-1");
        for private in [
            "workspaceUris",
            "workspace_uris",
            "firstUserMessage",
            "prompt",
            "customTitle",
        ] {
            assert!(metadata.get(private).is_none(), "{private}");
        }
    }

    #[test]
    fn antigravity_legacy_schema_without_parent_column_leaves_parent_absent() {
        let root = temp_root("antigravity-parent-legacy-schema");
        let path = native_db(&root, "antigravity");
        write_summary_db(
            &path,
            &[("legacy-child", Some("Legacy child"), None, None)],
            false,
            false,
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("legacy-child", None),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        let row = &periods["today"]["sessions"]["antigravity:legacy-child"];
        assert_eq!(row["title"], "Legacy child");
        assert!(row.get("parentSessionId").is_none());
        assert!(
            state.metadata_cache["antigravity:legacy-child"]
                .get("parentSessionId")
                .is_none()
        );
    }

    #[test]
    fn antigravity_scan_parent_stays_authoritative_and_catalog_parent_has_no_t3_marker() {
        let root = temp_root("antigravity-parent-scan-priority");
        let path = native_db(&root, "antigravity");
        write_summary_db(
            &path,
            &[
                ("scan-child", Some("Scan child"), None, None),
                ("empty-child", Some("Empty child"), None, None),
                ("open-child", Some("Open child"), None, None),
                ("t3-child", Some("T3 child"), None, None),
            ],
            true,
            true,
        );
        for id in ["scan-child", "empty-child", "open-child", "t3-child"] {
            set_summary_parent(
                &path,
                id,
                rusqlite::types::Value::Text(String::from("catalog-parent")),
            );
        }
        let row = |id: &str, extra: Value| {
            let mut row =
                serde_json::json!({"client":"antigravity","sessionId":id,"totalTokens":7});
            row.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            row
        };
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                "antigravity:scan-child": row("scan-child", serde_json::json!({"parentSessionId":"scan-parent"})),
                "antigravity:empty-child": row("empty-child", serde_json::json!({"parentSessionId":""})),
                "antigravity:open-child": row("open-child", serde_json::json!({})),
                "antigravity:t3-child": row("t3-child", serde_json::json!({"parentSessionId":"t3-parent","t3ParentLink":true}))
            }}),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        let sessions = &periods["today"]["sessions"];
        assert_eq!(
            sessions["antigravity:scan-child"]["parentSessionId"],
            "scan-parent"
        );
        assert_eq!(
            sessions["antigravity:empty-child"]["parentSessionId"],
            "catalog-parent"
        );
        assert_eq!(
            sessions["antigravity:open-child"]["parentSessionId"],
            "catalog-parent"
        );
        assert!(
            sessions["antigravity:open-child"]
                .get("t3ParentLink")
                .is_none()
        );
        assert!(
            sessions["antigravity:open-child"]
                .get("parentClient")
                .is_none()
        );
        assert_eq!(
            sessions["antigravity:t3-child"]["parentSessionId"],
            "t3-parent"
        );
        assert_eq!(sessions["antigravity:t3-child"]["t3ParentLink"], true);
    }

    #[test]
    fn antigravity_parent_follows_cross_store_selection_and_warm_missing_retention() {
        let root = temp_root("antigravity-parent-cross-store");
        let primary = native_db(&root, "antigravity");
        let secondary = native_db(&root, "antigravity-ide");
        write_summary_db(
            &primary,
            &[("anti-cross", Some("  "), None, None)],
            true,
            true,
        );
        set_summary_parent(
            &primary,
            "anti-cross",
            rusqlite::types::Value::Text(String::from("primary-parent")),
        );
        write_summary_db(
            &secondary,
            &[("anti-cross", Some("Secondary title"), None, None)],
            true,
            true,
        );
        set_summary_parent(
            &secondary,
            "anti-cross",
            rusqlite::types::Value::Text(String::from("secondary-parent")),
        );
        let env = HashMap::new();
        let key = "antigravity:anti-cross";
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let fresh_periods = || {
            let mut periods = Map::new();
            periods.insert(
                String::from("today"),
                antigravity_scan_period("anti-cross", None),
            );
            periods
        };
        let mut periods = fresh_periods();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"][key]["parentSessionId"],
            "secondary-parent"
        );
        assert_eq!(
            state.catalog_title_sources.get(key),
            Some(&secondary.to_string_lossy().into_owned())
        );

        let hidden = secondary.with_file_name("conversation_summaries.db.hidden");
        std::fs::rename(&secondary, &hidden).unwrap();
        let mut periods = fresh_periods();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"][key]["parentSessionId"], "secondary-parent",
            "an unreadable selected store remains inconclusive and its warm row still supplies the parent"
        );
    }

    #[test]
    fn antigravity_incomplete_parent_read_is_retried_without_losing_the_warm_row() {
        let root = temp_root("antigravity-parent-incomplete-read");
        let path = native_db(&root, "antigravity");
        write_summary_db(
            &path,
            &[("anti-busy", Some("Busy child"), None, None)],
            true,
            true,
        );
        set_summary_parent(
            &path,
            "anti-busy",
            rusqlite::types::Value::Text(String::from("cached-parent")),
        );
        let env = HashMap::new();
        let key = "antigravity:anti-busy";
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let fresh_periods = || {
            let mut periods = Map::new();
            periods.insert(
                String::from("today"),
                antigravity_scan_period("anti-busy", None),
            );
            periods
        };
        let mut periods = fresh_periods();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"][key]["parentSessionId"],
            "cached-parent"
        );

        let backup = path.with_file_name("conversation_summaries.db.backup");
        std::fs::copy(&path, &backup).unwrap();
        std::fs::write(&path, b"not a sqlite database").unwrap();
        let mut periods = fresh_periods();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"][key]["parentSessionId"], "cached-parent",
            "an unreadable store is incomplete evidence and must not poison the cached row"
        );
        assert!(
            !cache
                .antigravity
                .stores
                .get(&path)
                .is_some_and(|cached| cached.validated_ids.contains("anti-busy")),
            "the incomplete read is neither a hit nor a cached miss"
        );
        std::fs::copy(&backup, &path).unwrap();

        let db = Connection::open(&path).unwrap();
        db.execute(
            "UPDATE conversation_summaries SET parent_conversation_id = 'new-parent' WHERE conversation_id = 'anti-busy'",
            [],
        )
        .unwrap();
        drop(db);
        let mut periods = fresh_periods();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"][key]["parentSessionId"], "new-parent",
            "the next complete read retries instead of keeping a parentless failure"
        );
    }

    #[test]
    fn antigravity_definitive_miss_stops_supplying_a_cached_parent() {
        let root = temp_root("antigravity-parent-definitive-miss");
        let path = native_db(&root, "antigravity");
        write_summary_db(
            &path,
            &[("anti-miss", Some("Catalog title"), None, None)],
            true,
            true,
        );
        set_summary_parent(
            &path,
            "anti-miss",
            rusqlite::types::Value::Text(String::from("cached-parent")),
        );
        let env = HashMap::new();
        let key = "antigravity:anti-miss";
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let fresh_periods = || {
            let mut periods = Map::new();
            periods.insert(
                String::from("today"),
                antigravity_scan_period("anti-miss", None),
            );
            periods
        };
        let mut periods = fresh_periods();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"][key]["parentSessionId"],
            "cached-parent"
        );

        write_summary_db(&path, &[], true, true);
        let mut periods = fresh_periods();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert!(
            periods["today"]["sessions"][key]
                .get("parentSessionId")
                .is_none()
        );
        assert!(state.metadata_cache[key].get("parentSessionId").is_none());
    }

    #[test]
    fn antigravity_catalog_parent_blocks_t3_parent_but_not_t3_ownership() {
        let root = temp_root("antigravity-parent-t3-boundary");
        let native_path = native_db(&root, "antigravity");
        write_summary_db(
            &native_path,
            &[
                ("anti-catalog", Some("Catalog child"), None, None),
                ("anti-plain", Some("Plain child"), None, None),
            ],
            true,
            true,
        );
        set_summary_parent(
            &native_path,
            "anti-catalog",
            rusqlite::types::Value::Text(String::from("catalog-parent")),
        );
        let t3_file = crate::t3relations::tests::fixture(&root);
        let db = Connection::open(&t3_file).unwrap();
        for (provider_id, native_id) in [("ap-catalog", "anti-catalog"), ("ap-plain", "anti-plain")]
        {
            db.execute(
                "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?,'child','antigravity',?)",
                rusqlite::params![
                    provider_id,
                    serde_json::json!({"nativeThreadRef":{"nativeId":native_id,"driver":"antigravity","strength":"strong"}}).to_string()
                ],
            )
            .unwrap();
        }
        drop(db);
        let env = HashMap::new();
        let usage_row = |client: &str, id: &str| serde_json::json!({"client":client,"sessionId":id,"totalTokens":1});
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                "codex:parent-native": usage_row("codex", "parent-native"),
                "antigravity:anti-catalog": usage_row("antigravity", "anti-catalog"),
                "antigravity:anti-plain": usage_row("antigravity", "anti-plain")
            }}),
        );
        let mut title_state = SessionTitleState::default();
        apply_session_title_metadata(&mut periods, &root, &env, &mut title_state, true);
        assert_eq!(
            periods["today"]["sessions"]["antigravity:anti-catalog"]["parentSessionId"],
            "catalog-parent"
        );

        let mut parent_state = crate::t3parents::T3ParentState::default();
        assert!(crate::t3parents::apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut parent_state,
            None,
        ));
        let catalog = &periods["today"]["sessions"]["antigravity:anti-catalog"];
        assert_eq!(catalog["t3ThreadId"], "child");
        assert_eq!(catalog["parentSessionId"], "catalog-parent");
        assert!(catalog.get("parentClient").is_none());
        assert!(catalog.get("t3ParentLink").is_none());
        let plain = &periods["today"]["sessions"]["antigravity:anti-plain"];
        assert_eq!(plain["t3ThreadId"], "child");
        assert_eq!(plain["parentSessionId"], "parent-native");
        assert_eq!(plain["parentClient"], "codex");
        assert_eq!(plain["t3ParentLink"], true);
    }

    #[test]
    fn antigravity_cross_store_priority_and_provenance_are_retained() {
        let root = temp_root("antigravity-native-cross-store");
        let primary = native_db(&root, "antigravity");
        let secondary = native_db(&root, "antigravity-ide");
        write_summary_db(
            &primary,
            &[("anti-native", Some("  "), None, None)],
            true,
            true,
        );
        write_summary_db(
            &secondary,
            &[("anti-native", Some("Secondary title"), None, None)],
            true,
            true,
        );
        let env = HashMap::new();
        let key = "antigravity:anti-native";
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("anti-native", None),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"][key]["title"],
            "Secondary title"
        );
        assert_eq!(
            state.catalog_title_sources.get(key),
            Some(&secondary.to_string_lossy().into_owned())
        );

        let hidden = secondary.with_file_name("conversation_summaries.db.hidden");
        std::fs::rename(&secondary, &hidden).unwrap();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"][key]["title"], "Secondary title",
            "the empty validated first store does not clear a stale selected later store"
        );

        let (titles, sources) = state.ledger_values();
        let mut cold_state = SessionTitleState::from_anchor(Some(&titles), Some(&sources));
        let mut cold_cache = SessionTitleCache::default();
        let mut cold_periods = Map::new();
        cold_periods.insert(
            String::from("today"),
            antigravity_scan_period("anti-native", None),
        );
        apply_session_title_metadata_with_cache(
            &mut cold_periods,
            &root,
            &env,
            &mut cold_state,
            true,
            &mut cold_cache,
        );
        assert_eq!(
            cold_periods["today"]["sessions"][key]["title"],
            "Secondary title"
        );
        assert_eq!(
            cold_state.catalog_title_sources.get(key),
            Some(&secondary.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn antigravity_missing_table_is_not_confused_with_definitive_row_miss() {
        let root = temp_root("antigravity-native-miss-kinds");
        let path = native_db(&root, "antigravity");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE unrelated (id TEXT)")
            .unwrap();
        drop(db);
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            antigravity_scan_period("anti-native", None),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert!(
            !cache
                .antigravity
                .stores
                .get(&path)
                .is_some_and(|cached| cached.misses.contains("anti-native")),
            "an absent conversation_summaries table is unavailable schema evidence"
        );

        write_summary_db(&path, &[], true, true);
        let mut cache = SessionTitleCache::default();
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            false,
            &mut cache,
        );
        assert!(
            cache
                .antigravity
                .stores
                .get(&path)
                .is_some_and(|cached| cached.misses.contains("anti-native")),
            "a successful query with no row is the definitive miss"
        );
    }

    #[test]
    fn antigravity_candidate_order_env_trim_and_scoped_home_match_js() {
        let root = temp_root("antigravity-native-candidates");
        let explicit = root.join("explicit home");
        let data = root.join("explicit data");
        let cli = root.join("cli home");
        let env = HashMap::from([
            (
                String::from("ANTIGRAVITY_HOME"),
                format!("  {}  ", explicit.display()),
            ),
            (
                String::from("ANTIGRAVITY_DATA_DIR"),
                format!(" {} ", data.display()),
            ),
            (
                String::from("GEMINI_CLI_HOME"),
                cli.to_string_lossy().into_owned(),
            ),
        ]);
        let candidates = antigravity_metadata_summary_candidates(&root, &env, true, Some(&[]));
        let expected = [
            explicit.join("conversation_summaries.db"),
            data.join("conversation_summaries.db"),
            native_db(&root, "antigravity"),
            native_db(&root, "antigravity-ide"),
            native_db(&root, "antigravity-backup"),
            cli.join("antigravity-cli")
                .join("conversation_summaries.db"),
        ];
        assert_eq!(candidates, expected);

        let scoped = antigravity_metadata_summary_candidates(&root, &env, false, Some(&[]));
        assert!(!scoped.contains(&explicit.join("conversation_summaries.db")));
        assert!(!scoped.contains(&data.join("conversation_summaries.db")));
        assert_eq!(
            scoped.last(),
            Some(
                &root
                    .join(".gemini")
                    .join("antigravity-cli")
                    .join("conversation_summaries.db")
            )
        );
    }

    // ---- Cursor state.vscdb plain-title evidence ----

    fn cursor_host_db(root: &Path) -> PathBuf {
        cursor_desktop_state_candidates(root, &HashMap::new(), crate::pricing::host_platform())
            .into_iter()
            .next()
            .unwrap()
    }

    fn write_cursor_db(
        path: &Path,
        modern_rows: Option<&[(&str, &str)]>,
        legacy_json: Option<&str>,
    ) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
        let db = Connection::open(path).unwrap();
        db.execute_batch("CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT);")
            .unwrap();
        if let Some(rows) = modern_rows {
            db.execute_batch(
                "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, value TEXT);",
            )
            .unwrap();
            for (id, value) in rows {
                db.execute(
                    "INSERT INTO composerHeaders VALUES (?, ?)",
                    rusqlite::params![id, value],
                )
                .unwrap();
            }
        }
        if let Some(json) = legacy_json {
            db.execute(
                "INSERT INTO ItemTable VALUES ('composer.composerHeaders', ?)",
                rusqlite::params![json],
            )
            .unwrap();
        }
        db.close().unwrap();
    }

    fn cursor_scan_period(id: &str, title: Option<&str>) -> Value {
        let mut row = serde_json::json!({
            "client":"cursor","sessionId":id,"totalTokens":7,"costUsd":0.25
        });
        if let Some(title) = title {
            row["title"] = Value::from(title);
        }
        serde_json::json!({"sessions": {format!("cursor:{id}"): row}})
    }

    #[test]
    fn cursor_modern_title_overrides_scan_title_and_preserves_usage_rows() {
        let root = temp_root("cursor-modern");
        let path = cursor_host_db(&root);
        write_cursor_db(
            &path,
            Some(&[(
                "s1",
                r#"{"name":"  Modern   title ","lastUpdatedAt":1,"text":"private conversation text","checkpoints":"encrypted-checkpoint"}"#,
            )]),
            Some(r#"{"allComposers":[{"composerId":"s1","name":"Legacy name"}]}"#),
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                "cursor:s1": {
                    "client":"cursor","sessionId":"s1","totalTokens":7,"costUsd":0.25,
                    "title":"Scan title"
                },
                "cursor:s2": {
                    "client":"cursor","sessionId":"s2","totalTokens":3,"costUsd":0.1,
                    "title":"Scan-only title"
                }
            }}),
        );
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
        let sessions = &periods["today"]["sessions"];
        assert_eq!(
            sessions["cursor:s1"]["title"], "Modern title",
            "the modern table wins over the scan title, the legacy index and whitespace noise"
        );
        assert_eq!(sessions["cursor:s1"]["totalTokens"], 7);
        assert_eq!(sessions["cursor:s1"]["costUsd"], 0.25);
        assert_eq!(
            sessions["cursor:s2"]["title"], "Scan-only title",
            "a session without catalog evidence keeps the scan title"
        );
        let serialized = serde_json::to_string(&sessions["cursor:s1"]).unwrap();
        for private in [
            "private conversation text",
            "encrypted-checkpoint",
            "lastUpdatedAt",
        ] {
            assert!(
                !serialized.contains(private),
                "{private} must never reach the row"
            );
        }
        let metadata = serde_json::to_string(&state.metadata_cache).unwrap();
        assert!(!metadata.contains("private conversation text"));
        assert!(!metadata.contains("encrypted-checkpoint"));
    }

    #[test]
    fn cursor_legacy_index_answers_when_the_modern_table_is_absent() {
        let root = temp_root("cursor-legacy-only");
        let path = root.join("state.vscdb");
        write_cursor_db(
            &path,
            None,
            Some(r#"{"allComposers":[{"composerId":"l1","name":"Legacy title"}]}"#),
        );
        let mut cache = CursorTitleCache::default();
        let answers = resolve_cursor_titles_for_candidates(
            &[String::from("l1")],
            std::slice::from_ref(&path),
            &mut cache,
        );
        assert_eq!(answers["l1"].title.as_deref(), Some("Legacy title"));
        assert!(
            cache.stores[&path]
                .titles
                .get("l1")
                .is_some_and(|title| title == "Legacy title"),
            "a legacy answer for a table-less database is a definitive answer and caches"
        );
    }

    #[test]
    fn cursor_unanswered_modern_rows_fall_through_to_the_legacy_index() {
        let root = temp_root("cursor-unanswered");
        let path = root.join("state.vscdb");
        write_cursor_db(
            &path,
            Some(&[
                ("m1", "{malformed"),
                ("m2", r#"{"name":"   "}"#),
                ("m4", r#"{"name":"Modern four"}"#),
                ("m5", r#"{"name":42}"#),
            ]),
            Some(concat!(
                r#"{"allComposers":["#,
                r#"{"composerId":"m1","name":"Legacy one"},"#,
                r#"{"composerId":"m2","name":"Legacy two"},"#,
                r#"{"composerId":"m3","name":"Legacy three"},"#,
                r#"{"composerId":"m4","name":"Legacy four"},"#,
                r#"{"composerId":"m5","name":"Legacy five"}"#,
                r#"]}"#
            )),
        );
        let mut cache = CursorTitleCache::default();
        let ids = ["m1", "m2", "m3", "m4", "m5"]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>();
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert_eq!(
            answers["m1"].title.as_deref(),
            Some("Legacy one"),
            "malformed row"
        );
        assert_eq!(
            answers["m2"].title.as_deref(),
            Some("Legacy two"),
            "empty-name row"
        );
        assert_eq!(
            answers["m3"].title.as_deref(),
            Some("Legacy three"),
            "missing row"
        );
        assert_eq!(
            answers["m4"].title.as_deref(),
            Some("Modern four"),
            "modern wins"
        );
        assert_eq!(
            answers["m5"].title.as_deref(),
            Some("Legacy five"),
            "non-string name"
        );
        let cached = &cache.stores[&path];
        for id in ["m1", "m2", "m3", "m4", "m5"] {
            assert!(
                cached.titles.contains_key(id),
                "{id}: an unanswered modern row is a definitive non-answer, so the legacy title caches"
            );
        }
    }

    #[test]
    fn cursor_definitive_miss_is_cached_until_the_fingerprint_changes() {
        let root = temp_root("cursor-miss");
        let path = root.join("state.vscdb");
        write_cursor_db(&path, Some(&[]), Some(r#"{"allComposers":[]}"#));
        let mut cache = CursorTitleCache::default();
        let ids = vec![String::from("x1")];
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert!(answers.is_empty());
        assert!(
            cache.stores[&path].misses.contains("x1"),
            "both stores answered nothing: the miss is definitive for this fingerprint"
        );
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert!(answers.is_empty(), "the cached miss is stable across ticks");

        let db = Connection::open(&path).unwrap();
        db.execute(
            "INSERT INTO composerHeaders VALUES ('x1', ?)",
            rusqlite::params![format!(
                "{{\"name\":\"Landed\",\"pad\":\"{}\"}}",
                "p".repeat(4096)
            )],
        )
        .unwrap();
        db.close().unwrap();
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert_eq!(
            answers["x1"].title.as_deref(),
            Some("Landed"),
            "a changed fingerprint discards the cached miss and re-reads the store"
        );
        assert!(!cache.stores[&path].misses.contains("x1"));
    }

    #[test]
    fn cursor_modern_read_failure_is_retry_only_and_never_cached() {
        let root = temp_root("cursor-retry");
        let path = root.join("state.vscdb");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let db = Connection::open(&path).unwrap();
        db.execute_batch(concat!(
            "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY);",
            "CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT);"
        ))
        .unwrap();
        db.execute(
            "INSERT INTO ItemTable VALUES ('composer.composerHeaders', ?)",
            rusqlite::params![r#"{"allComposers":[{"composerId":"r1","name":"Legacy retry"}]}"#],
        )
        .unwrap();
        db.close().unwrap();

        let mut cache = CursorTitleCache::default();
        let ids = vec![String::from("r1")];
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert_eq!(
            answers["r1"].title.as_deref(),
            Some("Legacy retry"),
            "the table exists but the query cannot prepare: legacy answers for display"
        );
        assert!(
            cache.stores[&path].titles.is_empty() && cache.stores[&path].misses.is_empty(),
            "a read failure is retry-only: nothing is pinned into the fingerprint cache"
        );
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert_eq!(
            answers["r1"].title.as_deref(),
            Some("Legacy retry"),
            "the retry-only title is re-read every tick rather than pinned"
        );

        write_cursor_db(
            &path,
            Some(&[("r1", r#"{"name":"Modern fixed"}"#)]),
            Some(r#"{"allComposers":[{"composerId":"r1","name":"Legacy retry"}]}"#),
        );
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert_eq!(
            answers["r1"].title.as_deref(),
            Some("Modern fixed"),
            "once the modern read succeeds its answer replaces the retry-only one"
        );
        assert_eq!(
            cache.stores[&path].titles.get("r1").map(String::as_str),
            Some("Modern fixed")
        );
    }

    #[test]
    fn cursor_legacy_read_failure_is_transient_not_definitive() {
        let root = temp_root("cursor-legacy-transient");
        let path = root.join("state.vscdb");
        write_cursor_db(&path, Some(&[]), Some("{malformed legacy"));
        let mut cache = CursorTitleCache::default();
        let ids = vec![String::from("t1")];
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert!(answers.is_empty());
        assert!(
            !cache.stores[&path].misses.contains("t1"),
            "a malformed legacy index is a failed read: no definitive miss is cached"
        );
        write_cursor_db(
            &path,
            Some(&[]),
            Some(r#"{"allComposers":[{"composerId":"t1","name":"Recovered"}]}"#),
        );
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert_eq!(answers["t1"].title.as_deref(), Some("Recovered"));
    }

    #[test]
    fn cursor_stores_answer_independently_in_candidate_order() {
        let root = temp_root("cursor-stores");
        let store_a = root.join("a/state.vscdb");
        let store_b = root.join("b/state.vscdb");
        write_cursor_db(&store_a, Some(&[]), Some(r#"{"allComposers":[]}"#));
        write_cursor_db(&store_b, Some(&[("s1", r#"{"name":"Store B"}"#)]), None);
        let mut cache = CursorTitleCache::default();
        let ids = vec![String::from("s1")];
        let answers = resolve_cursor_titles_for_candidates(
            &ids,
            &[store_a.clone(), store_b.clone()],
            &mut cache,
        );
        assert_eq!(
            answers["s1"].title.as_deref(),
            Some("Store B"),
            "a definitive miss in one store cannot hide another store's answer"
        );
        assert!(cache.stores[&store_a].misses.contains("s1"));

        write_cursor_db(&store_a, Some(&[("s1", r#"{"name":"Store A"}"#)]), None);
        let answers = resolve_cursor_titles_for_candidates(
            &ids,
            &[store_a.clone(), store_b.clone()],
            &mut cache,
        );
        assert_eq!(
            answers["s1"].title.as_deref(),
            Some("Store A"),
            "candidate order picks the first positive answer"
        );

        let missing = root.join("missing/state.vscdb");
        let answers =
            resolve_cursor_titles_for_candidates(&ids, &[missing, store_b.clone()], &mut cache);
        assert_eq!(
            answers["s1"].title.as_deref(),
            Some("Store B"),
            "an absent store is skipped entirely without masking the next candidate"
        );
    }

    #[test]
    fn cursor_empty_database_without_either_table_is_transient() {
        let root = temp_root("cursor-empty-db");
        let path = root.join("state.vscdb");
        std::fs::create_dir_all(&root).unwrap();
        // A valid SQLite database that has neither composerHeaders nor even
        // ItemTable: the legacy prepare fails, so nothing is definitive.
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE unrelated (key TEXT);")
            .unwrap();
        db.close().unwrap();
        let mut cache = CursorTitleCache::default();
        let ids = vec![String::from("e1")];
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&path), &mut cache);
        assert!(answers.is_empty());
        assert!(
            !cache.stores[&path].misses.contains("e1"),
            "without ItemTable the legacy index cannot even be read: the miss is not definitive"
        );
    }

    #[test]
    fn cursor_missing_or_unreadable_store_caches_nothing() {
        let root = temp_root("cursor-unreadable");
        let missing = root.join("missing/state.vscdb");
        let mut cache = CursorTitleCache::default();
        let ids = vec![String::from("u1")];
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&missing), &mut cache);
        assert!(answers.is_empty());
        assert!(
            !cache.stores.contains_key(&missing),
            "a store without a database stamp is skipped before any cache write"
        );

        let corrupt = root.join("corrupt/state.vscdb");
        std::fs::create_dir_all(corrupt.parent().unwrap()).unwrap();
        std::fs::write(&corrupt, b"not a sqlite database").unwrap();
        let answers =
            resolve_cursor_titles_for_candidates(&ids, std::slice::from_ref(&corrupt), &mut cache);
        assert!(answers.is_empty());
        let cached = &cache.stores[&corrupt];
        assert!(
            cached.titles.is_empty() && cached.misses.is_empty(),
            "an unreadable database is transient evidence: neither titles nor misses are pinned"
        );
    }

    #[test]
    fn cursor_clean_title_matches_js_whitespace_and_code_point_boundaries() {
        assert_eq!(cursor_clean_title(Some("  a \t\n\r b  ")), "a b");
        assert_eq!(cursor_clean_title(Some("\u{feff}x\u{feff}")), "x");
        assert_eq!(
            cursor_clean_title(Some("\u{a0}\u{2028}y\u{2029}\u{a0}")),
            "y"
        );
        assert_eq!(
            cursor_clean_title(Some("a\u{200b}b")),
            "a\u{200b}b",
            "zero-width space is not JS whitespace"
        );
        assert_eq!(cursor_clean_title(None), "");
        assert_eq!(cursor_clean_title(Some("   ")), "");
        let long = "a".repeat(100);
        let cleaned = cursor_clean_title(Some(&long));
        assert_eq!(cleaned.chars().count(), 96);
        assert!(
            !cleaned.ends_with('…'),
            "cursor titles truncate without an ellipsis"
        );
        let astral = format!("{}😀😀", "x".repeat(95));
        let cleaned = cursor_clean_title(Some(&astral));
        assert_eq!(
            cleaned.chars().count(),
            96,
            "astral characters count as one code point"
        );
        assert_eq!(cleaned.chars().filter(|c| *c == '😀').count(), 1);
    }

    #[test]
    fn cursor_desktop_candidates_match_js_platform_layout() {
        let home = Path::new("/home/user");
        assert_eq!(
            cursor_desktop_state_candidates(home, &HashMap::new(), "darwin"),
            vec![home.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb")]
        );
        assert_eq!(
            cursor_desktop_state_candidates(home, &HashMap::new(), "linux"),
            vec![home.join(".config/Cursor/User/globalStorage/state.vscdb")]
        );
        let env = HashMap::from([(String::from("APPDATA"), String::from("  X:\\Roaming  "))]);
        let candidates = cursor_desktop_state_candidates(home, &env, "win32");
        assert_eq!(
            candidates,
            vec![
                Path::new("X:\\Roaming").join("Cursor/User/globalStorage/state.vscdb"),
                home.join("AppData/Roaming/Cursor/User/globalStorage/state.vscdb"),
            ],
            "a nonblank APPDATA is trimmed and ordered first"
        );
        let roaming = home.join("AppData/Roaming").to_string_lossy().into_owned();
        let env = HashMap::from([(String::from("APPDATA"), roaming)]);
        assert_eq!(
            cursor_desktop_state_candidates(home, &env, "win32").len(),
            1,
            "duplicate candidates collapse"
        );
        let env = HashMap::from([(String::from("APPDATA"), String::from("   "))]);
        assert_eq!(
            cursor_desktop_state_candidates(home, &env, "win32").len(),
            1,
            "a blank APPDATA is ignored"
        );
    }

    #[test]
    fn cursor_title_propagates_to_wider_periods_and_stays_out_of_the_catalog_ledger() {
        let root = temp_root("cursor-propagate");
        let path = cursor_host_db(&root);
        write_cursor_db(&path, Some(&[("s1", r#"{"name":"Watch title"}"#)]), None);
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(String::from("today"), cursor_scan_period("s1", None));
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        let today = periods.shift_remove("today").unwrap();
        assert_eq!(today["sessions"]["cursor:s1"]["title"], "Watch title");
        let (titles, sources) = state.ledger_values();
        assert!(
            titles.as_object().is_none_or(|entries| entries.is_empty()),
            "a plain cursor title is re-resolved evidence, not catalog-ledger provenance"
        );
        assert!(sources.as_object().is_none_or(|entries| entries.is_empty()));

        let mut derived = Map::new();
        derived.insert(
            String::from("month"),
            serde_json::json!({"sessions": {"cursor:s1": {
                "client":"cursor","sessionId":"s1","totalTokens":7,"costUsd":0.25,
                "title":"Stale anchor title"
            }}}),
        );
        derived.insert(
            String::from("allTime"),
            serde_json::json!({"sessions": {"cursor:s1": {
                "client":"cursor","sessionId":"s1","totalTokens":7,"costUsd":0.25
            }}}),
        );
        let mut propagation = state.propagation_metadata();
        crate::sessionpropagation::propagate_today_projects(&today, &mut derived, &mut propagation);
        assert_eq!(
            derived["month"]["sessions"]["cursor:s1"]["title"], "Watch title",
            "the freshly resolved title replaces the anchored stale one"
        );
        assert_eq!(
            derived["allTime"]["sessions"]["cursor:s1"]["title"], "Watch title",
            "the title propagates into rows that never carried one"
        );
        assert_eq!(derived["month"]["sessions"]["cursor:s1"]["totalTokens"], 7);
        assert_eq!(derived["allTime"]["sessions"]["cursor:s1"]["costUsd"], 0.25);
    }

    fn write_cursor_turn_db(path: &Path, headers: &[(&str, &str)], turns: &[(&str, &[u8])]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL;\
             CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT);\
             CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, value TEXT);\
             CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value BLOB);",
        )
        .unwrap();
        for (id, value) in headers {
            db.execute(
                "INSERT INTO composerHeaders VALUES (?, ?)",
                rusqlite::params![id, value],
            )
            .unwrap();
        }
        for (id, value) in turns {
            db.execute(
                "INSERT INTO cursorDiskKV VALUES (?, ?)",
                rusqlite::params![format!("composerData:{id}"), value],
            )
            .unwrap();
        }
        db.close().unwrap();
    }

    fn put_cursor_turn(path: &Path, id: &str, value: &[u8]) {
        let db = Connection::open(path).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO cursorDiskKV VALUES (?, ?)",
            rusqlite::params![format!("composerData:{id}"), value],
        )
        .unwrap();
        db.close().unwrap();
    }

    fn replace_cursor_disk_table(path: &Path, with_value: bool) {
        let db = Connection::open(path).unwrap();
        db.execute_batch("DROP TABLE cursorDiskKV;").unwrap();
        if with_value {
            db.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value BLOB);")
                .unwrap();
        } else {
            db.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY);")
                .unwrap();
        }
        db.close().unwrap();
    }

    fn cursor_now_period(id: &str, now_ms: i64) -> Map<String, Value> {
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {format!("cursor:{id}"): {
                "client":"cursor","sessionId":id,"totalTokens":7,"costUsd":0.25,
                "lastUsedAt": crate::runtime::iso_from_ms(now_ms)
            }}}),
        );
        periods
    }

    fn apply_cursor_metadata_at(
        periods: &mut Map<String, Value>,
        home: &Path,
        state: &mut SessionTitleState,
        cache: &mut SessionTitleCache,
        now_ms: i64,
    ) {
        let env = HashMap::new();
        apply_session_title_metadata_with_cache_projects_and_now(
            periods,
            home,
            &env,
            state,
            true,
            cache,
            CatalogProjectContext {
                resolve_projects: true,
                data_dir: home,
                windows_file_urls: crate::pricing::host_platform() == "win32",
            },
            now_ms,
        );
    }

    fn cursor_activity(row: &Value, now_ms: i64) -> String {
        usage_rs::sessionlive_port::session_activity_state(row.clone(), Some(Value::from(now_ms)))
            .unwrap()
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn cursor_turn_statuses_drive_running_state_and_never_copy_private_payload_text() {
        let root = temp_root("cursor-turn-status");
        let path = cursor_host_db(&root);
        let now_ms = crate::runtime::now_ms();
        write_cursor_turn_db(&path, &[("s1", r#"{"name":"Turn"}"#)], &[]);
        let mut cache = SessionTitleCache::default();
        let mut state = SessionTitleState::default();
        let old = crate::runtime::iso_from_ms(now_ms - 3_600_000);
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {"cursor:s1": {
                "client":"cursor","sessionId":"s1","totalTokens":123,"costUsd":0.45,
                "lastUsedAt": old,
                "models":{"model":{"totalTokens":123}}
            }}}),
        );
        let mut update = |payload: String, state: &mut SessionTitleState| {
            put_cursor_turn(&path, "s1", payload.as_bytes());
            apply_cursor_metadata_at(&mut periods, &root, state, &mut cache, now_ms);
            let row = periods["today"]["sessions"]["cursor:s1"].clone();
            assert_eq!(row["totalTokens"], 123);
            assert_eq!(row["costUsd"], 0.45);
            assert_eq!(row["models"]["model"]["totalTokens"], 123);
            row
        };
        let private = "private prompt text and encrypted checkpoint bytes";
        let row = update(
            format!(
                r#"{{"composerId":"s1","status":"aborted","unfinishedRunAt":{},"text":"{private}","checkpoints":"encrypted"}}"#,
                now_ms - 1000
            ),
            &mut state,
        );
        assert_eq!(row["turnEnded"], false);
        assert_eq!(cursor_activity(&row, now_ms), "running");
        let row = update(
            String::from(r#"{"composerId":"s1","status":"completed"}"#),
            &mut state,
        );
        assert_eq!(row["turnEnded"], true);
        assert_eq!(cursor_activity(&row, now_ms), "ended");
        let row = update(
            format!(r#"{{"composerId":"s1","status":"generating","lastUpdatedAt":{now_ms}}}"#),
            &mut state,
        );
        assert_eq!(
            row["turnEnded"], false,
            "an open turn clears the earlier completion"
        );
        assert_eq!(cursor_activity(&row, now_ms), "running");
        let row = update(
            String::from(r#"{"composerId":"s1","status":"aborted"}"#),
            &mut state,
        );
        assert_eq!(
            row["turnEnded"], true,
            "aborted without an unfinished marker is terminal"
        );
        assert_eq!(cursor_activity(&row, now_ms), "ended");
        let row = update(
            format!(r#"{{"composerId":"s1","status":"aborted","unfinishedRunAt":{now_ms}}}"#),
            &mut state,
        );
        assert_eq!(row["turnEnded"], false);
        assert_eq!(cursor_activity(&row, now_ms), "running");
        assert_eq!(cursor_activity(&row, now_ms + 11 * 60_000), "idle");
        let row_text = serde_json::to_string(&row).unwrap();
        let metadata_text = serde_json::to_string(&state.metadata_cache).unwrap();
        for needle in [private, "encrypted", "checkpoints"] {
            assert!(!row_text.contains(needle));
            assert!(!metadata_text.contains(needle));
        }
    }

    #[test]
    fn cursor_mismatched_missing_invalid_and_unknown_turn_identities_are_cacheable_nulls() {
        let root = temp_root("cursor-turn-identity");
        let path = root.join("state.vscdb");
        write_cursor_turn_db(
            &path,
            &[],
            &[
                (
                    "mismatch",
                    br#"{"composerId":"other","status":"completed"}"#,
                ),
                ("missing", br#"{"status":"generating"}"#),
                (
                    "unknown",
                    br#"{"composerId":"unknown","status":"future-state"}"#,
                ),
                ("none", br#"{"composerId":"none","status":"none"}"#),
                (
                    "valid",
                    br#"{"composerId":"valid","status":"completed","text":"private text"}"#,
                ),
                ("malformed", b"{broken"),
            ],
        );
        let ids = [
            "mismatch",
            "missing",
            "unknown",
            "none",
            "valid",
            "malformed",
            "absent",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        let mut cache = CursorTitleCache::default();
        let answers = resolve_cursor_titles_for_candidates_with_turns(
            &ids,
            std::slice::from_ref(&path),
            &mut cache,
            &Map::new(),
            crate::runtime::now_ms() as f64,
            &HashMap::new(),
        );
        assert_eq!(answers.len(), 1);
        assert_eq!(answers["valid"].turn_ended, Some(true));
        let cached = &cache.stores[&path];
        for id in [
            "mismatch",
            "missing",
            "unknown",
            "none",
            "malformed",
            "absent",
        ] {
            assert!(
                matches!(cached.turn_ends.get(id), Some(None)),
                "{id} is a definitive null answer"
            );
        }
        let serialized = format!("{:?}", cached.turn_ends);
        assert!(!serialized.contains("private text"));
    }

    #[test]
    fn cursor_unknown_reads_clear_boundaries_and_turn_read_failures_keep_retrying() {
        for named in [false, true] {
            let root = temp_root(if named {
                "cursor-clear-named"
            } else {
                "cursor-clear-plain"
            });
            let path = cursor_host_db(&root);
            let headers = if named {
                vec![("s1", r#"{"name":"Boundary"}"#)]
            } else {
                Vec::new()
            };
            write_cursor_turn_db(
                &path,
                &headers,
                &[("s1", br#"{"composerId":"s1","status":"completed"}"#)],
            );
            let now_ms = crate::runtime::now_ms();
            let mut cache = SessionTitleCache::default();
            let mut state = SessionTitleState::default();
            let mut periods = cursor_now_period("s1", now_ms);
            apply_cursor_metadata_at(&mut periods, &root, &mut state, &mut cache, now_ms);
            assert_eq!(periods["today"]["sessions"]["cursor:s1"]["turnEnded"], true);

            // A schema-incompatible table makes the shared turn query fail:
            // that is transient evidence, so the old boundary survives and retries.
            replace_cursor_disk_table(&path, false);
            apply_cursor_metadata_at(&mut periods, &root, &mut state, &mut cache, now_ms);
            assert_eq!(periods["today"]["sessions"]["cursor:s1"]["turnEnded"], true);
            assert!(cache.cursor.stores[&path].turn_retries.contains("s1"));
            apply_cursor_metadata_at(&mut periods, &root, &mut state, &mut cache, now_ms);
            assert_eq!(periods["today"]["sessions"]["cursor:s1"]["turnEnded"], true);
            assert!(cache.cursor.stores[&path].turn_retries.contains("s1"));

            replace_cursor_disk_table(&path, true);
            put_cursor_turn(
                &path,
                "s1",
                br#"{"composerId":"s1","status":"future-state"}"#.as_slice(),
            );
            apply_cursor_metadata_at(&mut periods, &root, &mut state, &mut cache, now_ms);
            assert!(
                periods["today"]["sessions"]["cursor:s1"]
                    .get("turnEnded")
                    .is_none()
            );
            assert!(state.metadata_cache["cursor:s1"].get("turnEnded").is_none());
            assert!(matches!(
                cache.cursor.stores[&path].turn_ends.get("s1"),
                Some(None)
            ));
            assert!(!cache.cursor.stores[&path].turn_retries.contains("s1"));
            if named {
                assert_eq!(
                    periods["today"]["sessions"]["cursor:s1"]["title"],
                    "Boundary"
                );
            }
        }
    }

    #[test]
    fn cursor_turn_cache_revalidates_across_fingerprints_retries_and_prunes_only_complete_periods()
    {
        let root = temp_root("cursor-turn-cache");
        let path = root.join("state.vscdb");
        write_cursor_turn_db(
            &path,
            &[
                ("s1", r#"{"name":"Known"}"#),
                ("other", r#"{"name":"Other"}"#),
            ],
            &[("s1", br#"{"composerId":"s1","status":"completed"}"#)],
        );
        let ids = vec![String::from("s1")];
        let mut cache = CursorTitleCache::default();
        let read = |cache: &mut CursorTitleCache, ids: &[String], periods: &Map<String, Value>| {
            resolve_cursor_titles_for_candidates_with_turns(
                ids,
                std::slice::from_ref(&path),
                cache,
                periods,
                crate::runtime::now_ms() as f64,
                &HashMap::new(),
            )
        };
        assert_eq!(
            read(&mut cache, &ids, &Map::new())["s1"].turn_ended,
            Some(true)
        );

        // A fingerprint change retains the scalar map but marks every id for
        // revalidation; the new unknown row therefore replaces the old answer.
        put_cursor_turn(
            &path,
            "s1",
            br#"{"composerId":"s1","status":"unknown"}"#.as_slice(),
        );
        let answers = read(&mut cache, &ids, &Map::new());
        assert!(
            answers
                .get("s1")
                .is_none_or(|answer| answer.turn_ended.is_none())
        );
        assert!(matches!(
            cache.stores[&path].turn_ends.get("s1"),
            Some(None)
        ));

        // A retry id is part of the wanted union even when its title is cached
        // and the fingerprint did not move again.
        put_cursor_turn(
            &path,
            "s1",
            br#"{"composerId":"s1","status":"completed"}"#.as_slice(),
        );
        read(&mut cache, &ids, &Map::new());
        let stamp = cache.stores[&path].stamp.clone();
        let cached = cache.stores.get_mut(&path).unwrap();
        cached.turn_ends.clear();
        cached.turn_retries.insert(String::from("s1"));
        assert_eq!(cached.stamp, stamp);
        assert_eq!(
            read(&mut cache, &ids, &Map::new())["s1"].turn_ended,
            Some(true)
        );

        // Only a complete period set proves that a disappeared session is gone.
        let mut periods = cursor_now_period("other", crate::runtime::now_ms());
        periods.insert(String::from("month"), serde_json::json!({"sessions":{}}));
        periods.insert(String::from("allTime"), serde_json::json!({"sessions":{}}));
        {
            let cached = cache.stores.get_mut(&path).unwrap();
            cached.turn_ends.insert(
                String::from("gone"),
                Some(CursorTurnEvidence {
                    ended: true,
                    last_used_at: None,
                }),
            );
            cached.turn_retries.insert(String::from("gone"));
        }
        let other_ids = vec![String::from("other")];
        read(&mut cache, &other_ids, &periods);
        assert!(!cache.stores[&path].turn_ends.contains_key("gone"));
        assert!(!cache.stores[&path].turn_retries.contains("gone"));
    }

    #[test]
    fn cursor_old_headers_gate_payloads_until_recent_usage_or_a_header_refresh_admits_them() {
        let root = temp_root("cursor-turn-gating");
        let path = root.join("state.vscdb");
        let now_ms = crate::runtime::now_ms();
        write_cursor_turn_db(
            &path,
            &[
                (
                    "old",
                    &format!(
                        r#"{{"name":"old","lastUpdatedAt":{}}}"#,
                        now_ms - 86_400_000
                    ),
                ),
                (
                    "recent",
                    &format!(r#"{{"name":"recent","lastUpdatedAt":{now_ms}}}"#),
                ),
            ],
            &[
                (
                    "old",
                    format!(
                        r#"{{"composerId":"old","status":"aborted","unfinishedRunAt":{now_ms}}}"#
                    )
                    .as_bytes(),
                ),
                (
                    "recent",
                    format!(
                        r#"{{"composerId":"recent","status":"aborted","unfinishedRunAt":{now_ms}}}"#
                    )
                    .as_bytes(),
                ),
            ],
        );
        let ids = vec![String::from("old"), String::from("recent")];
        let mut cache = CursorTitleCache::default();
        let answers = resolve_cursor_titles_for_candidates_with_turns(
            &ids,
            std::slice::from_ref(&path),
            &mut cache,
            &Map::new(),
            now_ms as f64,
            &HashMap::new(),
        );
        assert!(
            answers["old"].turn_ended.is_none(),
            "an old quiet header skips composerData"
        );
        assert!(!cache.stores[&path].turn_ends.contains_key("old"));
        assert_eq!(answers["recent"].turn_ended, Some(false));

        let periods = cursor_now_period("old", now_ms);
        let answers = resolve_cursor_titles_for_candidates_with_turns(
            &[String::from("old")],
            std::slice::from_ref(&path),
            &mut cache,
            &periods,
            now_ms as f64,
            &HashMap::new(),
        );
        assert_eq!(
            answers["old"].turn_ended,
            Some(false),
            "recent usage admits the payload without a WAL change"
        );

        put_cursor_turn(
            &path,
            "old",
            br#"{"composerId":"old","status":"completed"}"#.as_slice(),
        );
        let answers = resolve_cursor_titles_for_candidates_with_turns(
            &[String::from("old")],
            std::slice::from_ref(&path),
            &mut cache,
            &periods,
            now_ms as f64,
            &HashMap::new(),
        );
        assert_eq!(answers["old"].turn_ended, Some(true));
    }

    #[test]
    fn cursor_future_editor_clocks_do_not_renew_activity() {
        for payload in [
            String::from(r#"{"composerId":"s1","status":"aborted","unfinishedRunAt":FUTURE}"#),
            String::from(r#"{"composerId":"s1","status":"generating","lastUpdatedAt":FUTURE}"#),
        ] {
            let root = temp_root("cursor-turn-future");
            let path = cursor_host_db(&root);
            let now_ms = crate::runtime::now_ms();
            let future = now_ms + 3_600_000;
            write_cursor_turn_db(
                &path,
                &[],
                &[(
                    "s1",
                    payload.replace("FUTURE", &future.to_string()).as_bytes(),
                )],
            );
            let mut cache = SessionTitleCache::default();
            let mut state = SessionTitleState::default();
            let mut periods = cursor_now_period("s1", now_ms);
            let original = periods["today"]["sessions"]["cursor:s1"]["lastUsedAt"].clone();
            apply_cursor_metadata_at(&mut periods, &root, &mut state, &mut cache, now_ms);
            let row = &periods["today"]["sessions"]["cursor:s1"];
            assert_eq!(row["lastUsedAt"], original);
            assert_eq!(row["turnEnded"], false);
            assert_eq!(cursor_activity(row, now_ms), "running");

            put_cursor_turn(
                &path,
                "other",
                br#"{"composerId":"other","status":"generating"}"#.as_slice(),
            );
            let later = now_ms + 11 * 60_000;
            apply_cursor_metadata_at(&mut periods, &root, &mut state, &mut cache, later);
            let row = &periods["today"]["sessions"]["cursor:s1"];
            assert_eq!(
                row["lastUsedAt"], original,
                "an unrelated WAL retry must not renew the future marker"
            );
            assert_eq!(cursor_activity(row, later), "idle");
        }
    }

    #[test]
    fn cursor_stores_answer_title_and_turn_state_independently() {
        let root = temp_root("cursor-turn-stores");
        let store_a = root.join("a/state.vscdb");
        let store_b = root.join("b/state.vscdb");
        write_cursor_turn_db(&store_a, &[("s1", r#"{"name":"Store A title"}"#)], &[]);
        write_cursor_turn_db(
            &store_b,
            &[],
            &[("s1", br#"{"composerId":"s1","status":"completed"}"#)],
        );
        let ids = vec![String::from("s1")];
        let mut cache = CursorTitleCache::default();
        let answers = resolve_cursor_titles_for_candidates_with_turns(
            &ids,
            &[store_a.clone(), store_b.clone()],
            &mut cache,
            &Map::new(),
            crate::runtime::now_ms() as f64,
            &HashMap::new(),
        );
        assert_eq!(answers["s1"].title.as_deref(), Some("Store A title"));
        assert_eq!(answers["s1"].turn_ended, Some(true));
        assert!(matches!(
            cache.stores[&store_a].turn_ends.get("s1"),
            Some(None)
        ));

        write_cursor_turn_db(
            &store_a,
            &[("s1", r#"{"name":"Store A title"}"#)],
            &[("s1", br#"{"composerId":"s1","status":"generating"}"#)],
        );
        write_cursor_turn_db(
            &store_b,
            &[],
            &[("s1", br#"{"composerId":"s1","status":"completed"}"#)],
        );
        let answers = resolve_cursor_titles_for_candidates_with_turns(
            &ids,
            &[store_a, store_b],
            &mut cache,
            &Map::new(),
            crate::runtime::now_ms() as f64,
            &HashMap::new(),
        );
        assert_eq!(
            answers["s1"].turn_ended,
            Some(false),
            "candidate order keeps the first valid boundary"
        );
    }

    fn write_buddy_transcript(
        root: &Path,
        client: &str,
        session_id: &str,
        bytes: &[u8],
    ) -> PathBuf {
        let base = if client == "workbuddy" {
            ".workbuddy"
        } else {
            ".codebuddy"
        };
        let dir = root.join(base).join("projects").join("project");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{session_id}.jsonl"));
        std::fs::write(&file, bytes).unwrap();
        file
    }

    fn apply_buddy_row_with_cache(
        root: &Path,
        state: &mut SessionTitleState,
        cache: &mut SessionTitleCache,
        client: &str,
        session_id: &str,
        mut row: Value,
    ) -> Value {
        let env = HashMap::new();
        row["client"] = Value::String(String::from(client));
        row["sessionId"] = Value::String(String::from(session_id));
        let key = format!("{client}:{session_id}");
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {key: row}}),
        );
        apply_session_title_metadata_with_cache(&mut periods, root, &env, state, true, cache);
        periods["today"]["sessions"][format!("{client}:{session_id}")].clone()
    }

    #[test]
    fn buddy_title_priority_cleanup_truncation_and_turn_classification() {
        let root = temp_root("buddy-title-turn");
        let file = write_buddy_transcript(
            &root,
            "codebuddy",
            "s",
            br#"{"type":"ai-title","aiTitle":"  first\n   generated  "}
{"type":"custom-title","customTitle":"custom winner"}
{"type":"ai-title","aiTitle":"newer generated"}
{"type":"message","role":"assistant","status":"completed"}
"#,
        );
        let mut cache = BuddyTitleCache::default();
        let evidence = scan_buddy_transcript_evidence(&file, &mut cache, &root);
        assert_eq!(evidence.title, "custom winner");
        assert_eq!(evidence.turn_ended, Some(true));

        append_file(
            &file,
            br#"{"type":"custom-title","customTitle":"   "}
{"type":"function_call","role":"assistant","status":"incomplete"}
{"type":"message","role":"user","providerData":{"skipRun":true},"content":"private skipped prompt"}
{"type":"message","role":"user","content":"<system-reminder>private harness text</system-reminder>"}
{"type":"message","role":"user","content":"   "}
"#,
        );
        let evidence = scan_buddy_transcript_evidence(&file, &mut cache, &root);
        assert_eq!(
            evidence.title, "custom winner",
            "empty title records do not erase prior titles"
        );
        assert_eq!(
            evidence.turn_ended,
            Some(true),
            "function_call status and synthetic user records are not turn evidence"
        );

        append_file(
            &file,
            br#"{"type":"message","role":"user","content":"<b>ordinary markup is a prompt</b>"}
"#,
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&file, &mut cache, &root).turn_ended,
            Some(false)
        );
        append_file(
            &file,
            br#"{"type":"message","role":"assistant","status":"incomplete"}
"#,
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&file, &mut cache, &root).turn_ended,
            Some(false)
        );
        append_file(
            &file,
            br#"{"type":"message","role":"assistant","status":"completed"}
"#,
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&file, &mut cache, &root).turn_ended,
            Some(true)
        );
        append_file(&file, br#"{"type":"message","role":"user","content":"<system-reminder data-role=\"user-context\">private context</system-reminder><user_query> genuine wrapped prompt </user_query>"}
"#);
        assert_eq!(
            scan_buddy_transcript_evidence(&file, &mut cache, &root).turn_ended,
            Some(false)
        );
        append_file(
            &file,
            br#"{"type":"message","role":"assistant","status":"completed"}
"#,
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&file, &mut cache, &root).turn_ended,
            Some(true)
        );
        append_file(&file, br#"{"type":"message","role":"user","content":[{"type":"output_text","text":"not user input"}]}
"#);
        assert_eq!(
            scan_buddy_transcript_evidence(&file, &mut cache, &root).turn_ended,
            Some(true),
            "non-input content stays synthetic"
        );
        append_file(&file, br#"{"type":"message","role":"user","content":["first part",{"type":"input_text","text":" second part"}]}
"#);
        assert_eq!(
            scan_buddy_transcript_evidence(&file, &mut cache, &root).turn_ended,
            Some(false),
            "string and input_text array parts concatenate into a genuine prompt"
        );

        let ai_only = write_buddy_transcript(
            &root,
            "codebuddy",
            "ai-only",
            br#"{"type":"ai-title","aiTitle":"old"}
{"type":"ai-title","aiTitle":""}
{"type":"ai-title","aiTitle":"newest"}
"#,
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&ai_only, &mut cache, &root).title,
            "newest"
        );

        let long = format!(" \u{feff}{}\n x ", "a".repeat(97));
        let cleaned = clean_buddy_title(Some(&Value::String(long)));
        assert_eq!(cleaned.chars().count(), 96);
        assert!(cleaned.ends_with('…'));
        assert!(!cleaned.contains('\u{feff}'));
    }

    #[test]
    fn buddy_record_boundaries_chunking_crlf_and_final_partial_records() {
        let root = temp_root("buddy-boundaries");
        let file = write_buddy_transcript(
            &root,
            "codebuddy",
            "s",
            br#"{"type":"ai-title","aiTitle":"CRLF title"}
{"type":"message","role":"assistant","status":"completed"}"#,
        );
        let mut cache = BuddyTitleCache::default();
        let evidence = scan_buddy_transcript_evidence(&file, &mut cache, &root);
        assert_eq!(evidence.title, "CRLF title");
        assert_eq!(
            evidence.turn_ended,
            Some(true),
            "a final complete record needs no trailing newline"
        );

        append_file(
            &file,
            b"\n{\"type\":\"message\",\"role\":\"user\",\"content\":\"torn reopen\"",
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&file, &mut cache, &root).turn_ended,
            Some(true),
            "partial trailing bytes are ignored without losing prior evidence"
        );

        let prefix =
            "{\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\",\"pad\":\"";
        let suffix = "\"}";
        let exact = format!(
            "{prefix}{}{suffix}",
            "x".repeat(BUDDY_MAX_LINE_BYTES - prefix.len() - suffix.len())
        );
        assert_eq!(exact.len(), BUDDY_MAX_LINE_BYTES);
        let oversized_prompt = format!(
            "{{\"type\":\"message\",\"role\":\"user\",\"content\":\"{}\"}}",
            "p".repeat(BUDDY_MAX_LINE_BYTES)
        );
        assert!(oversized_prompt.len() > BUDDY_MAX_LINE_BYTES);
        let bounded = write_buddy_transcript(
            &root,
            "codebuddy",
            "bounded",
            format!("{exact}\n{oversized_prompt}\n").as_bytes(),
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&bounded, &mut cache, &root).turn_ended,
            Some(true),
            "an exactly 64 KiB record parses while an oversized prompt is dropped whole"
        );
        append_file(
            &bounded,
            br#"{"type":"message","role":"user","content":"small genuine prompt"}
"#,
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&bounded, &mut cache, &root).turn_ended,
            Some(false),
            "records after the oversized record still parse"
        );

        let filler_line = format!("{{\"type\":\"noise\",\"pad\":\"{}\"}}\n", "n".repeat(1024));
        let mut crossed = String::new();
        while crossed.len() <= BUDDY_READ_CHUNK_BYTES {
            crossed.push_str(&filler_line);
        }
        crossed
            .push_str("{\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\"}\n");
        let cross_file = write_buddy_transcript(&root, "codebuddy", "crossed", crossed.as_bytes());
        assert_eq!(
            scan_buddy_transcript_evidence(&cross_file, &mut cache, &root).turn_ended,
            Some(true),
            "evidence after the first 256 KiB read chunk is part of the same scan"
        );
    }

    #[test]
    fn buddy_cache_skips_unchanged_and_rereads_changed_or_replaced_files_in_full() {
        let root = temp_root("buddy-cache");
        let file = write_buddy_transcript(
            &root,
            "codebuddy",
            "s",
            br#"{"type":"ai-title","aiTitle":"aaaa"}
"#,
        );
        let mut cache = BuddyTitleCache::default();
        scan_buddy_transcript_evidence(&file, &mut cache, &root);
        crate::testprobe::clear();
        scan_buddy_transcript_evidence(&file, &mut cache, &root);
        assert_eq!(
            crate::testprobe::byte_count("buddy-transcript-bytes"),
            0,
            "unchanged identity+size+mtime is a cache hit"
        );

        append_file(
            &file,
            br#"{"type":"message","role":"assistant","status":"completed"}
"#,
        );
        scan_buddy_transcript_evidence(&file, &mut cache, &root);
        assert_eq!(
            crate::testprobe::byte_count("buddy-transcript-bytes"),
            std::fs::metadata(&file).unwrap().len(),
            "any change rereads the whole file rather than resuming an append offset"
        );

        let replacement = root.join("replacement.jsonl");
        std::fs::write(
            &replacement,
            br#"{"type":"ai-title","aiTitle":"bbbb"}
{"type":"message","role":"assistant","status":"completed"}
"#,
        )
        .unwrap();
        assert_eq!(
            std::fs::metadata(&replacement).unwrap().len(),
            std::fs::metadata(&file).unwrap().len()
        );
        crate::testprobe::clear();
        std::fs::remove_file(&file).unwrap();
        std::fs::rename(&replacement, &file).unwrap();
        let evidence = scan_buddy_transcript_evidence(&file, &mut cache, &root);
        assert_eq!(evidence.title, "bbbb");
        assert_eq!(
            crate::testprobe::byte_count("buddy-transcript-bytes"),
            std::fs::metadata(&file).unwrap().len(),
            "same-size replacement with a new file identity is not mistaken for the old file"
        );
        crate::testprobe::clear();
    }

    #[test]
    fn buddy_rows_apply_turn_three_states_and_missing_or_unreadable_retention() {
        let root = temp_root("buddy-application");
        let file = write_buddy_transcript(
            &root,
            "codebuddy",
            "missing",
            br#"{"type":"message","role":"assistant","status":"completed"}
"#,
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            "missing",
            serde_json::json!({"totalTokens":1,"turnEnded":false}),
        );
        assert_eq!(
            row["turnEnded"], true,
            "transcript true overrides scan-native false"
        );

        append_file(
            &file,
            br#"{"type":"message","role":"user","content":"private reopen prompt"}
"#,
        );
        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            "missing",
            serde_json::json!({"totalTokens":1,"turnEnded":true}),
        );
        assert_eq!(row["turnEnded"], false, "false must override an older true");

        std::fs::write(
            &file,
            br#"{"type":"ai-title","aiTitle":"No status"}
"#,
        )
        .unwrap();
        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            "missing",
            serde_json::json!({"totalTokens":1,"turnEnded":false}),
        );
        assert!(
            row.get("turnEnded").is_none(),
            "a readable transcript with no status is authoritative empty evidence"
        );
        assert_eq!(row["title"], "No status");

        std::fs::write(
            &file,
            br#"{"type":"message","role":"assistant","status":"completed"}
"#,
        )
        .unwrap();
        let _ = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            "missing",
            serde_json::json!({"totalTokens":1}),
        );
        std::fs::remove_file(&file).unwrap();
        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            "missing",
            serde_json::json!({"totalTokens":1}),
        );
        assert_eq!(
            row["turnEnded"], true,
            "a missing transcript retains the process cache reading"
        );
        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            "missing",
            serde_json::json!({"totalTokens":1,"turnEnded":false}),
        );
        assert_eq!(
            row["turnEnded"], false,
            "retained missing-file evidence fills but does not override scan-native evidence"
        );
        let mut cold_cache = SessionTitleCache::default();
        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cold_cache,
            "codebuddy",
            "missing",
            serde_json::json!({"totalTokens":1,"turnEnded":true}),
        );
        assert_eq!(
            row["turnEnded"], true,
            "a cold process has no missing-transcript evidence"
        );
    }

    #[cfg(unix)]
    #[test]
    fn buddy_unreadable_transcript_retains_process_cache() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("buddy-unreadable");
        let file = write_buddy_transcript(
            &root,
            "codebuddy",
            "s",
            br#"{"type":"message","role":"assistant","status":"completed"}
"#,
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let _ = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            "s",
            serde_json::json!({"totalTokens":1}),
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o0)).unwrap();
        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            "s",
            serde_json::json!({"totalTokens":1}),
        );
        let mut cold_cache = SessionTitleCache::default();
        let cold = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cold_cache,
            "codebuddy",
            "s",
            serde_json::json!({"totalTokens":1,"turnEnded":false}),
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(row["turnEnded"], true);
        assert_eq!(
            cold["turnEnded"], false,
            "a cold process has no unreadable-transcript evidence"
        );
    }

    #[test]
    fn buddy_roots_order_and_client_namespaces_are_isolated() {
        let root = temp_root("buddy-roots");
        write_buddy_transcript(
            &root,
            "codebuddy",
            "same",
            br#"{"type":"ai-title","aiTitle":"CodeBuddy"}
"#,
        );
        write_buddy_transcript(
            &root,
            "workbuddy",
            "same",
            br#"{"type":"ai-title","aiTitle":"WorkBuddy first"}
"#,
        );
        let second_dir = root.join(".workbuddy-ai/projects/project");
        std::fs::create_dir_all(&second_dir).unwrap();
        std::fs::write(
            second_dir.join("same.jsonl"),
            br#"{"type":"ai-title","aiTitle":"WorkBuddy second"}
"#,
        )
        .unwrap();

        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {
                "codebuddy:same": {"client":"codebuddy","sessionId":"same","totalTokens":1},
                "workbuddy:same": {"client":"workbuddy","sessionId":"same","totalTokens":1}
            }}),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        assert_eq!(
            periods["today"]["sessions"]["codebuddy:same"]["title"],
            "CodeBuddy"
        );
        assert_eq!(
            periods["today"]["sessions"]["workbuddy:same"]["title"], "WorkBuddy first",
            "WorkBuddy roots keep first-hit order and equal ids remain client-namespaced"
        );
    }

    #[test]
    fn buddy_project_timestamps_scan_priority_head_cap_and_privacy() {
        let root = temp_root("buddy-project-time");
        let session_id = "2026-01-02T03:04:05Z-cli";
        let project_path = "/workspace/private-project";
        let _file = write_buddy_transcript(
            &root,
            "codebuddy",
            session_id,
            format!(
                "{{\"type\":\"ai-title\",\"aiTitle\":\"Project title\"}}\n{{\"type\":\"message\",\"role\":\"user\",\"cwd\":\"{project_path}\",\"content\":\"private buddy prompt\",\"timestamp\":\"2026-01-02T03:04:06Z\"}}\n{{\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\",\"timestamp\":\"2026-01-02T03:04:08Z\"}}\n"
            ).as_bytes(),
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            session_id,
            serde_json::json!({"totalTokens":7,"cost":0.25}),
        );
        let expected = crate::sessionmeta::project_identity(project_path, &root);
        assert_eq!(row["projectId"], expected["projectId"]);
        assert_eq!(row["projectLabel"], "private-project");
        assert_eq!(row["startedAt"], "2026-01-02T03:04:05.000Z");
        assert_eq!(row["lastUsedAt"], "2026-01-02T03:04:08.000Z");
        assert_eq!(row["totalTokens"], 7);
        let serialized = format!(
            "{}{}",
            serde_json::to_string(&row).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        assert!(!serialized.contains("private buddy prompt"));
        assert!(
            !serialized.contains(project_path),
            "raw transcript cwd stays out of rows and metadata cache"
        );

        let row = apply_buddy_row_with_cache(
            &root,
            &mut state,
            &mut cache,
            "codebuddy",
            session_id,
            serde_json::json!({"totalTokens":7,"projectId":"scan-project","projectLabel":"Scan","lastUsedAt":"2027-01-01T00:00:00.000Z"}),
        );
        assert_eq!(
            row["projectId"], "scan-project",
            "scan-native project identity wins over transcript cwd"
        );
        assert_eq!(
            row["lastUsedAt"], "2027-01-01T00:00:00.000Z",
            "older transcript tail timestamps do not regress newer scan activity"
        );

        let filler_line = format!("{{\"type\":\"noise\",\"pad\":\"{}\"}}\n", "n".repeat(1024));
        let mut capped = String::from(
            "{\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\"}\n",
        );
        while capped.len() <= BUDDY_HEAD_PROJECT_BYTES {
            capped.push_str(&filler_line);
        }
        capped.push_str("{\"type\":\"noise\",\"cwd\":\"/workspace/after-cap\"}\n");
        let capped_file = write_buddy_transcript(&root, "codebuddy", "capped", capped.as_bytes());
        let evidence = scan_buddy_transcript_evidence(&capped_file, &mut cache.buddy, &root);
        assert!(
            evidence.project.is_none(),
            "cwd first seen after the 256 KiB head cap is not project evidence"
        );

        let tail_id = "tail";
        let filler = filler_line.repeat((BUDDY_TAIL_TIMESTAMP_BYTES / filler_line.len()) + 2);
        let tail_file = write_buddy_transcript(
            &root,
            "codebuddy",
            tail_id,
            format!("{{\"timestamp\":\"2020-01-01T00:00:00Z\"}}\n{filler}").as_bytes(),
        );
        let evidence = scan_buddy_transcript_evidence(&tail_file, &mut cache.buddy, &root);
        let mtime = std::fs::metadata(&tail_file).unwrap().modified().unwrap();
        assert_eq!(
            evidence.last_used_at,
            system_time_iso(mtime),
            "a timestamp outside the 64 KiB tail falls back to file mtime"
        );
        append_file(
            &tail_file,
            br#"{"timestamp":"2021-02-03T04:05:06Z"}
"#,
        );
        assert_eq!(
            scan_buddy_transcript_evidence(&tail_file, &mut cache.buddy, &root).last_used_at,
            "2021-02-03T04:05:06.000Z"
        );
    }

    #[test]
    fn buddy_watch_propagation_copies_identity_without_usage_changes() {
        let root = temp_root("buddy-propagation");
        write_buddy_transcript(
            &root,
            "codebuddy",
            "s",
            br#"{"type":"ai-title","aiTitle":"Propagated"}
{"type":"message","role":"assistant","status":"completed"}
"#,
        );
        let env = HashMap::new();
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {"codebuddy:s": {"client":"codebuddy","sessionId":"s","totalTokens":11,"cost":0.5}}}),
        );
        apply_session_title_metadata_with_cache(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
        );
        let today = periods["today"].clone();
        let mut derived = Map::new();
        derived.insert(
            String::from("month"),
            serde_json::json!({"sessions": {"codebuddy:s": {"client":"codebuddy","sessionId":"s","totalTokens":101,"cost":2.5,"turnEnded":false}}}),
        );
        let mut propagation = state.propagation_metadata();
        crate::sessionpropagation::propagate_today_projects(&today, &mut derived, &mut propagation);
        let row = &derived["month"]["sessions"]["codebuddy:s"];
        assert_eq!(row["title"], "Propagated");
        assert_eq!(row["turnEnded"], true);
        assert_eq!(row["totalTokens"], 101);
        assert_eq!(
            row["cost"], 2.5,
            "propagation carries identity evidence without changing usage accounting"
        );
    }

    fn write_droid_indexes(root: &Path, current: Option<&str>, legacy: Option<&str>) {
        if let Some(payload) = current {
            let dir = root.join(".factory/cache");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("session-discovery-index.json"), payload).unwrap();
        }
        if let Some(payload) = legacy {
            let dir = root.join(".factory");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("sessions-index.json"), payload).unwrap();
        }
    }

    fn apply_droid_rows_with_projects(
        root: &Path,
        state: &mut SessionTitleState,
        cache: &mut SessionTitleCache,
        rows: Value,
        resolve_projects: bool,
    ) -> Value {
        let env = HashMap::from([
            (
                String::from("FACTORY_HOME_OVERRIDE"),
                root.join("relocated").to_string_lossy().into_owned(),
            ),
            (
                String::from("TOKSCALE_EXTRA_DIRS"),
                String::from("droid:/elsewhere"),
            ),
        ]);
        let mut periods = Map::new();
        periods.insert(String::from("today"), rows);
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            root,
            &env,
            state,
            true,
            cache,
            CatalogProjectContext {
                resolve_projects,
                data_dir: root,
                windows_file_urls: false,
            },
        );
        periods.shift_remove("today").unwrap()
    }

    #[test]
    fn droid_index_current_legacy_shapes_and_first_hit_merge() {
        let root = temp_root("droid-index-merge");
        write_droid_indexes(
            &root,
            Some(
                r#"{
                "version": 6,
                "entries": {
                    "shared": {"id":"shared","title":"  current   spaced  ","cwd":"/workspace/droid-current","createdTimeMs":1789187684564.6,"modifiedTimeMs":"1789187723900.258"},
                    "dup-first": {"id":"duplicate","title":"first"},
                    "dup-second": {"id":"duplicate","title":"second","cwd":"/workspace/dup-second","createdTimeMs":1000,"modifiedTimeMs":2000},
                    "bare": {"id":"bare","createdTimeMs":1000},
                    "spaced-key": {"id":"  spaced  ","title":"spaced"},
                    "legacy-fallback-key": {"id":"   ","sessionId":"  legacy-fallback  ","title":"fallback"},
                    "unrequested": {"id":"unrequested","title":"hidden"}
                }
            }"#,
            ),
            Some(
                r#"{
                "version": 2,
                "entries": [
                    {"sessionId":"shared","title":"legacy","cwd":"/workspace/legacy-shared","mtime":3000},
                    {"sessionId":"duplicate","title":"legacy duplicate","cwd":"/workspace/legacy-dup","mtime":3000},
                    {"sessionId":"legacy","title":"old","cwd":"/workspace/legacy-only","mtime":1000}
                ]
            }"#,
            ),
        );
        let ids = [
            "shared",
            "duplicate",
            "bare",
            "legacy",
            "spaced",
            "legacy-fallback",
            "unknown",
        ]
        .map(String::from);
        let resolved = resolve_droid_session_index_metadata(&ids, &root, true, &root);

        let shared = &resolved["shared"];
        assert_eq!(shared.title.as_deref(), Some("current   spaced"));
        assert_eq!(
            shared.started_at.as_deref(),
            Some("2026-09-12T04:34:44.564Z")
        );
        assert_eq!(
            shared.last_used_at.as_deref(),
            Some("2026-09-12T04:35:23.900Z")
        );
        let shared_project =
            crate::sessionmeta::project_identity("/workspace/droid-current", &root);
        assert_eq!(
            shared.project.as_ref().map(|(id, _)| id.as_str()),
            shared_project["projectId"].as_str()
        );
        assert_eq!(
            shared.project.as_ref().map(|(_, label)| label.as_str()),
            Some("droid-current")
        );

        let duplicate = &resolved["duplicate"];
        assert_eq!(duplicate.title.as_deref(), Some("first"));
        assert_eq!(
            duplicate.started_at.as_deref(),
            Some("1970-01-01T00:00:01.000Z")
        );
        assert_eq!(
            duplicate.last_used_at.as_deref(),
            Some("1970-01-01T00:00:02.000Z")
        );
        assert_eq!(
            duplicate.project.as_ref().map(|(_, label)| label.as_str()),
            Some("dup-second"),
            "a later duplicate may fill fields the first hit did not supply, but never replaces them"
        );

        let bare = &resolved["bare"];
        assert_eq!(bare.started_at.as_deref(), Some("1970-01-01T00:00:01.000Z"));
        assert_eq!(
            bare.last_used_at.as_deref(),
            Some("1970-01-01T00:00:01.000Z")
        );

        let legacy = &resolved["legacy"];
        assert_eq!(legacy.title.as_deref(), Some("old"));
        assert_eq!(
            legacy.started_at, None,
            "legacy mtime is never synthesized into startedAt"
        );
        assert_eq!(
            legacy.last_used_at.as_deref(),
            Some("1970-01-01T00:00:01.000Z")
        );
        assert_eq!(resolved["spaced"].title.as_deref(), Some("spaced"));
        assert_eq!(
            resolved["legacy-fallback"].title.as_deref(),
            Some("fallback"),
            "a blank current id falls back to the legacy sessionId after trimming"
        );
        assert!(!resolved.contains_key("unknown"));

        let partial = temp_root("droid-index-partial-source");
        write_droid_indexes(
            &partial,
            Some("{not json"),
            Some(r#"{"entries":[{"sessionId":"legacy","title":"still read","mtime":1000}]}"#),
        );
        let resolved = resolve_droid_session_index_metadata(
            &[String::from("legacy")],
            &partial,
            true,
            &partial,
        );
        assert_eq!(
            resolved["legacy"].title.as_deref(),
            Some("still read"),
            "an unreadable current index does not suppress independent legacy evidence"
        );
    }

    #[test]
    fn droid_index_epoch_conversion_edges_follow_js_number_and_date_rules() {
        let root = temp_root("droid-index-times");
        write_droid_indexes(
            &root,
            Some(
                r#"{"entries":{
                "fraction":{"id":"fraction","createdTimeMs":1000.9,"modifiedTimeMs":" 2000.9 "},
                "bool":{"id":"bool","createdTimeMs":true,"modifiedTimeMs":true},
                "null-modified":{"id":"null-modified","createdTimeMs":1000,"modifiedTimeMs":null,"mtime":2000},
                "zero-modified":{"id":"zero-modified","createdTimeMs":1000,"modifiedTimeMs":0,"mtime":2000},
                "null-created":{"id":"null-created","createdTimeMs":null,"modifiedTimeMs":null,"mtime":2000},
                "zero":{"id":"zero","createdTimeMs":0,"mtime":0},
                "negative":{"id":"negative","createdTimeMs":-1,"mtime":-1000},
                "nan":{"id":"nan","createdTimeMs":"NaN","modifiedTimeMs":"not numeric"},
                "infinite":{"id":"infinite","createdTimeMs":"Infinity","modifiedTimeMs":"-Infinity"},
                "out-of-range":{"id":"out-of-range","title":"still usable","createdTimeMs":1e20,"modifiedTimeMs":8640000000000001},
                "max":{"id":"max","createdTimeMs":8640000000000000}
            }}"#,
            ),
            None,
        );
        let ids = [
            "fraction",
            "bool",
            "null-modified",
            "zero-modified",
            "null-created",
            "zero",
            "negative",
            "nan",
            "infinite",
            "out-of-range",
            "max",
        ]
        .map(String::from);
        let resolved = resolve_droid_session_index_metadata(&ids, &root, true, &root);

        assert_eq!(
            resolved["fraction"].started_at.as_deref(),
            Some("1970-01-01T00:00:01.000Z")
        );
        assert_eq!(
            resolved["fraction"].last_used_at.as_deref(),
            Some("1970-01-01T00:00:02.000Z")
        );
        assert_eq!(
            resolved["bool"].started_at.as_deref(),
            Some("1970-01-01T00:00:00.001Z")
        );
        assert_eq!(
            resolved["null-modified"].last_used_at.as_deref(),
            Some("1970-01-01T00:00:02.000Z")
        );
        assert_eq!(
            resolved["zero-modified"].last_used_at.as_deref(),
            Some("1970-01-01T00:00:01.000Z"),
            "0 is not nullish for ??, fails Date conversion, and then falls back only to startedAt"
        );
        assert_eq!(resolved["null-created"].started_at, None);
        assert_eq!(
            resolved["null-created"].last_used_at.as_deref(),
            Some("1970-01-01T00:00:02.000Z")
        );
        for id in ["zero", "negative", "nan", "infinite"] {
            assert!(
                !resolved.contains_key(id),
                "{id} supplies no evidence at all"
            );
        }
        assert_eq!(
            resolved["out-of-range"].title.as_deref(),
            Some("still usable")
        );
        assert_eq!(resolved["out-of-range"].started_at, None);
        assert_eq!(resolved["out-of-range"].last_used_at, None);
        assert_eq!(
            resolved["max"].started_at.as_deref(),
            Some("+275760-09-13T00:00:00.000Z"),
            "the inclusive JavaScript Date maximum remains evidence"
        );
    }

    #[test]
    fn droid_missing_malformed_or_entries_less_index_preserves_existing_rows() {
        for (name, current, legacy) in [
            ("missing", None, None),
            (
                "malformed",
                Some("{not json"),
                Some(r#"{"entries":"nope"}"#),
            ),
            (
                "entries-less",
                Some(r#"{"version":6}"#),
                Some(r#"{"version":2}"#),
            ),
        ] {
            let root = temp_root(&format!("droid-no-evidence-{name}"));
            write_droid_indexes(&root, current, legacy);
            let mut state = SessionTitleState::default();
            let mut cache = SessionTitleCache::default();
            let today = apply_droid_rows_with_projects(
                &root,
                &mut state,
                &mut cache,
                serde_json::json!({"sessions":{"droid:s":{
                    "client":"droid","sessionId":"s","title":"Existing","projectId":"existing-project",
                    "projectLabel":"Existing","startedAt":"2026-01-01T00:00:00.000Z",
                    "lastUsedAt":"2026-01-02T00:00:00.000Z","turnEnded":true,"totalTokens":7
                }}}),
                true,
            );
            let row = &today["sessions"]["droid:s"];
            assert_eq!(
                row["title"], "Existing",
                "{name}: missing evidence is not an authoritative clear"
            );
            assert_eq!(row["projectId"], "existing-project");
            assert_eq!(row["startedAt"], "2026-01-01T00:00:00.000Z");
            assert_eq!(row["lastUsedAt"], "2026-01-02T00:00:00.000Z");
            assert_eq!(row["turnEnded"], true);
            assert!(!state.metadata_cache.contains_key("droid:s"));
        }
    }

    #[test]
    fn droid_index_application_reconciles_scan_times_project_and_preserves_privacy() {
        let root = temp_root("droid-apply");
        write_droid_indexes(
            &root,
            Some(
                r#"{"entries":{
                "s":{"id":"s","title":"  index   title  ","cwd":"/workspace/private-droid","createdTimeMs":1000,"modifiedTimeMs":4000},
                "p":{"id":"p","title":"  index   title  ","cwd":"/workspace/private-droid","createdTimeMs":1000,"modifiedTimeMs":4000}
            }}"#,
            ),
            None,
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_droid_rows_with_projects(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{
                "droid:s":{"client":"droid","sessionId":"s","totalTokens":7,"costUsd":0.5,"turnEnded":true,
                    "projectId":"scan-project","projectLabel":"Scan",
                    "startedAt":"1970-01-01T00:00:00.500Z","lastUsedAt":"1970-01-01T00:00:05.000Z"},
                "droid:p":{"client":"droid","sessionId":"p","totalTokens":3,"costUsd":0.25,
                    "startedAt":"1970-01-01T00:00:02.000Z","lastUsedAt":"1970-01-01T00:00:03.000Z"}
            }}),
            true,
        );
        let scan_row = &today["sessions"]["droid:s"];
        assert_eq!(scan_row["title"], "index   title");
        assert_eq!(
            scan_row["projectId"], "scan-project",
            "scan-native attribution wins"
        );
        assert_eq!(
            scan_row["startedAt"], "1970-01-01T00:00:00.500Z",
            "earliest startedAt wins"
        );
        assert_eq!(
            scan_row["lastUsedAt"], "1970-01-01T00:00:05.000Z",
            "latest lastUsedAt wins"
        );
        assert_eq!(
            scan_row["turnEnded"], true,
            "index evidence never clears turn state"
        );
        assert_eq!(scan_row["totalTokens"], 7);
        assert_eq!(scan_row["costUsd"], 0.5);

        let projected = &today["sessions"]["droid:p"];
        let expected = crate::sessionmeta::project_identity("/workspace/private-droid", &root);
        assert_eq!(projected["projectId"], expected["projectId"]);
        assert_eq!(projected["projectLabel"], "private-droid");
        assert_eq!(projected["startedAt"], "1970-01-01T00:00:01.000Z");
        assert_eq!(projected["lastUsedAt"], "1970-01-01T00:00:04.000Z");
        assert!(
            projected.get("turnEnded").is_none(),
            "no false turn boundary is synthesized"
        );
        let serialized = format!(
            "{}{}",
            serde_json::to_string(&today).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        assert!(!serialized.contains("/workspace/private-droid"));
        assert!(!serialized.contains("relocated-title"));
    }

    #[test]
    fn droid_empty_nonstring_and_long_titles_follow_exact_index_contract() {
        let root = temp_root("droid-title-contract");
        let long_title = format!("{}   end", "x".repeat(160));
        let index = serde_json::json!({"entries":{
            "empty":{"id":"empty","title":"   ","modifiedTimeMs":1000},
            "nonstring":{"id":"nonstring","title":42,"modifiedTimeMs":1000},
            "long":{"id":"long","title":format!("  {long_title}  "),"modifiedTimeMs":1000}
        }})
        .to_string();
        write_droid_indexes(&root, Some(&index), None);
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_droid_rows_with_projects(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{
                "droid:empty":{"client":"droid","sessionId":"empty","title":"Existing","projectId":"existing-project","turnEnded":true},
                "droid:nonstring":{"client":"droid","sessionId":"nonstring","title":"Existing","projectId":"existing-project"},
                "droid:long":{"client":"droid","sessionId":"long","totalTokens":1}
            }}),
            true,
        );
        for key in ["droid:empty", "droid:nonstring"] {
            let row = &today["sessions"][key];
            assert_eq!(
                row["title"], "Existing",
                "{key}: unusable index titles are absent, not authoritative clears"
            );
            assert_eq!(
                row["projectId"], "existing-project",
                "{key}: absent project evidence does not clear attribution"
            );
            assert_eq!(row["lastUsedAt"], "1970-01-01T00:00:01.000Z");
        }
        assert_eq!(today["sessions"]["droid:empty"]["turnEnded"], true);
        assert_eq!(
            today["sessions"]["droid:long"]["title"],
            Value::String(long_title),
            "application keeps the trimmed index title exact: no whitespace collapse or code-point cap"
        );
    }

    #[test]
    fn droid_project_resolution_disabled_or_empty_cwd_supplies_no_project_evidence() {
        let root = temp_root("droid-projects-off");
        write_droid_indexes(
            &root,
            Some(
                r#"{"entries":{
                "off":{"id":"off","cwd":"/workspace/disabled","modifiedTimeMs":1000},
                "empty":{"id":"empty","cwd":"   ","modifiedTimeMs":1000}
            }}"#,
            ),
            None,
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_droid_rows_with_projects(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{
                "droid:off":{"client":"droid","sessionId":"off","totalTokens":1},
                "droid:empty":{"client":"droid","sessionId":"empty","totalTokens":1}
            }}),
            false,
        );
        assert!(today["sessions"]["droid:off"].get("projectId").is_none());
        assert!(today["sessions"]["droid:empty"].get("projectId").is_none());
        assert_eq!(
            today["sessions"]["droid:off"]["lastUsedAt"],
            "1970-01-01T00:00:01.000Z"
        );

        let resolved =
            resolve_droid_session_index_metadata(&[String::from("empty")], &root, true, &root);
        assert_eq!(resolved["empty"].project, None);
        assert!(resolved["empty"].last_used_at.is_some());
    }

    #[test]
    fn droid_watch_propagation_copies_index_identity_without_usage_changes() {
        let root = temp_root("droid-propagation");
        write_droid_indexes(
            &root,
            Some(
                r#"{"entries":{"s":{"id":"s","title":"Droid propagated","cwd":"/workspace/droid-prop","createdTimeMs":1000,"modifiedTimeMs":4000}}}"#,
            ),
            None,
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_droid_rows_with_projects(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{"droid:s":{"client":"droid","sessionId":"s","totalTokens":11,"costUsd":0.5}}}),
            true,
        );
        let mut derived = Map::new();
        derived.insert(
            String::from("month"),
            serde_json::json!({"sessions":{
                "droid:s":{"client":"droid","sessionId":"s","totalTokens":101,"costUsd":2.5}
            }}),
        );
        let mut propagation = state.propagation_metadata();
        crate::sessionpropagation::propagate_today_projects(&today, &mut derived, &mut propagation);
        let row = &derived["month"]["sessions"]["droid:s"];
        assert_eq!(row["title"], "Droid propagated");
        assert_eq!(row["projectLabel"], "droid-prop");
        assert_eq!(row["startedAt"], "1970-01-01T00:00:01.000Z");
        assert_eq!(row["lastUsedAt"], "1970-01-01T00:00:04.000Z");
        assert!(row.get("turnEnded").is_none());
        assert_eq!(row["totalTokens"], 101);
        assert_eq!(row["costUsd"], 2.5);

        let scan_native = serde_json::json!({"sessions":{"droid:s":{
            "client":"droid","sessionId":"s","projectId":"scan-project","projectLabel":"Scan"
        }}});
        let mut scan_derived = Map::new();
        scan_derived.insert(
            String::from("month"),
            serde_json::json!({"sessions":{"droid:s":{
                "client":"droid","sessionId":"s","projectId":"scan-native-month","projectLabel":"Month scan"
            }}}),
        );
        let mut propagation = state.propagation_metadata();
        crate::sessionpropagation::propagate_today_projects(
            &scan_native,
            &mut scan_derived,
            &mut propagation,
        );
        assert_eq!(
            scan_derived["month"]["sessions"]["droid:s"]["projectId"], "scan-native-month",
            "propagation keeps the existing scan-native priority contract"
        );
    }

    fn sqlite_test_value(value: &Value) -> rusqlite::types::Value {
        match value {
            Value::Null => rusqlite::types::Value::Null,
            Value::Bool(value) => rusqlite::types::Value::Integer(i64::from(*value)),
            Value::Number(number) => {
                if let Some(value) = number.as_i64() {
                    rusqlite::types::Value::Integer(value)
                } else {
                    rusqlite::types::Value::Real(number.as_f64().unwrap_or(f64::NAN))
                }
            }
            Value::String(text) => rusqlite::types::Value::Text(text.clone()),
            Value::Array(items) => rusqlite::types::Value::Blob(
                items
                    .iter()
                    .filter_map(|item| item.as_u64().map(|byte| byte as u8))
                    .collect(),
            ),
            Value::Object(_) => rusqlite::types::Value::Text(jssemantics::string_convert(value)),
        }
    }

    fn write_devin_db(path: &Path, wide: bool, rows: &[Vec<Value>]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let db = Connection::open(path).unwrap();
        let schema = if wide {
            "CREATE TABLE sessions (id, title, working_directory, created_at, last_activity_at)"
        } else {
            "CREATE TABLE sessions (id, created_at, last_activity_at)"
        };
        db.execute_batch(schema).unwrap();
        for row in rows {
            let placeholders = row.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!("INSERT INTO sessions VALUES ({placeholders})");
            let bound = row.iter().map(sqlite_test_value).collect::<Vec<_>>();
            db.execute(&sql, rusqlite::params_from_iter(bound)).unwrap();
        }
    }

    fn devin_home_db(root: &Path) -> PathBuf {
        root.join(".local/share/devin/cli/sessions.db")
    }

    fn write_devin_home_db(root: &Path, wide: bool, rows: &[Vec<Value>]) -> PathBuf {
        let path = devin_home_db(root);
        write_devin_db(&path, wide, rows);
        path
    }

    fn devin_project_context(root: &Path, resolve_projects: bool) -> CatalogProjectContext<'_> {
        CatalogProjectContext {
            resolve_projects,
            data_dir: root,
            windows_file_urls: false,
        }
    }

    fn resolve_devin_home(
        root: &Path,
        cache: &mut DevinTitleCache,
        ids: &[&str],
        resolve_projects: bool,
    ) -> HashMap<String, TitleAnswer> {
        let env = HashMap::new();
        resolve_devin_titles(
            &ids.iter().map(|id| String::from(*id)).collect::<Vec<_>>(),
            root,
            &env,
            cache,
            devin_project_context(root, resolve_projects),
        )
    }

    fn apply_devin_rows_with_projects(
        root: &Path,
        state: &mut SessionTitleState,
        cache: &mut SessionTitleCache,
        today: Value,
        resolve_projects: bool,
    ) -> Value {
        let env = HashMap::new();
        let mut periods = Map::new();
        periods.insert(String::from("today"), today);
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            root,
            &env,
            state,
            true,
            cache,
            devin_project_context(root, resolve_projects),
        );
        periods.shift_remove("today").unwrap()
    }

    #[test]
    fn devin_wide_rows_and_narrow_schema_fallback_follow_js_contract() {
        let root = temp_root("devin-wide");
        write_devin_home_db(
            &root,
            true,
            &[
                vec![
                    Value::from("titled"),
                    Value::from("  alpha   beta  "),
                    Value::from("/workspace/devin-private"),
                    Value::from(1),
                    Value::from(4),
                ],
                vec![
                    Value::from("nulltitle"),
                    Value::Null,
                    Value::Null,
                    Value::from(2),
                    Value::from(3),
                ],
                vec![
                    Value::from("texttime"),
                    Value::Null,
                    Value::Null,
                    Value::from("1.5"),
                    Value::from("2.5"),
                ],
                vec![
                    Value::from("no-evidence"),
                    Value::from(0),
                    Value::Null,
                    Value::Null,
                    Value::from(0),
                ],
            ],
        );
        let mut cache = DevinTitleCache::default();
        let resolved = resolve_devin_home(
            &root,
            &mut cache,
            &["titled", "nulltitle", "texttime", "no-evidence"],
            true,
        );
        let titled = &resolved["titled"];
        assert_eq!(titled.title.as_deref(), Some("alpha   beta"));
        assert_eq!(
            titled.started_at.as_deref(),
            Some("1970-01-01T00:00:01.000Z")
        );
        assert_eq!(
            titled.last_used_at.as_deref(),
            Some("1970-01-01T00:00:04.000Z")
        );
        let expected = crate::sessionmeta::project_identity("/workspace/devin-private", &root);
        assert_eq!(
            titled.project.as_ref().map(|project| project.0.as_str()),
            expected["projectId"].as_str()
        );
        assert_eq!(
            titled.project.as_ref().map(|project| project.1.as_str()),
            Some("devin-private")
        );
        let untitled = &resolved["nulltitle"];
        assert_eq!(
            untitled.title, None,
            "probe: null takes the || '' branch; it never becomes the string 'null'"
        );
        assert_eq!(
            untitled.started_at.as_deref(),
            Some("1970-01-01T00:00:02.000Z")
        );
        assert_eq!(
            resolved["texttime"].started_at.as_deref(),
            Some("1970-01-01T00:00:01.500Z"),
            "SQLite text timestamps use the same JavaScript Number conversion"
        );
        assert_eq!(
            resolved["texttime"].last_used_at.as_deref(),
            Some("1970-01-01T00:00:02.500Z")
        );
        assert!(!resolved.contains_key("no-evidence"));

        let narrow_root = temp_root("devin-narrow");
        write_devin_home_db(
            &narrow_root,
            false,
            &[vec![Value::from("old"), Value::from(5), Value::from(6)]],
        );
        let mut narrow_cache = DevinTitleCache::default();
        let narrow = resolve_devin_home(&narrow_root, &mut narrow_cache, &["old"], true);
        let row = &narrow["old"];
        assert_eq!(row.started_at.as_deref(), Some("1970-01-01T00:00:05.000Z"));
        assert_eq!(
            row.last_used_at.as_deref(),
            Some("1970-01-01T00:00:06.000Z")
        );
        assert_eq!(row.title, None);
        assert_eq!(row.project, None);
    }

    #[test]
    fn devin_only_missing_column_errors_downgrade_to_the_narrow_query() {
        let mut narrow_calls = 0;
        let missing =
            devin_rows_from_wide_result(Err(String::from("no such column: title")), || {
                narrow_calls += 1;
                Ok(HashMap::new())
            });
        assert!(missing.is_some());
        assert_eq!(narrow_calls, 1);

        let mut busy_narrow_calls = 0;
        let busy = devin_rows_from_wide_result(Err(String::from("database is locked")), || {
            busy_narrow_calls += 1;
            Ok(HashMap::new())
        });
        assert!(busy.is_none(), "SQLITE_BUSY must stay a failed read");
        assert_eq!(
            busy_narrow_calls, 0,
            "non-missing-column failures never probe the narrow query"
        );
    }

    #[test]
    fn devin_busy_read_is_not_cached_and_retries_the_unchanged_fingerprint() {
        let root = temp_root("devin-busy");
        let path = write_devin_home_db(
            &root,
            true,
            &[vec![
                Value::from("s"),
                Value::from("Recovered"),
                Value::Null,
                Value::from(1),
                Value::from(2),
            ]],
        );
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let mut cache = DevinTitleCache::default();
        assert!(resolve_devin_home(&root, &mut cache, &["s"], true).is_empty());
        assert!(
            cache.stores.is_empty(),
            "a failed read must not cache even an empty row set"
        );
        writer.execute_batch("ROLLBACK").unwrap();
        drop(writer);
        let resolved = resolve_devin_home(&root, &mut cache, &["s"], true);
        assert_eq!(resolved["s"].title.as_deref(), Some("Recovered"));
    }

    #[test]
    fn devin_successful_empty_reads_cache_and_fingerprint_includes_main_and_wal() {
        let root = temp_root("devin-cache");
        let path = write_devin_home_db(&root, true, &[]);
        let reads = std::rc::Rc::new(std::cell::Cell::new(0));
        let read_count = reads.clone();
        let mut reader = move |_| {
            read_count.set(read_count.get() + 1);
            Some(HashMap::new())
        };
        let mut cache = DevinTitleCache::default();
        assert!(devin_rows_for_db_with_reader(&path, &mut cache, &mut reader).is_empty());
        assert!(devin_rows_for_db_with_reader(&path, &mut cache, &mut reader).is_empty());
        assert_eq!(reads.get(), 1, "successful empty reads are cacheable");

        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"x")
            .unwrap();
        let _ = devin_rows_for_db_with_reader(&path, &mut cache, &mut reader);
        assert_eq!(
            reads.get(),
            2,
            "main size/mtime changes invalidate the cache"
        );
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(2_000),
        )
        .unwrap();
        let _ = devin_rows_for_db_with_reader(&path, &mut cache, &mut reader);
        assert_eq!(
            reads.get(),
            3,
            "mtime-only main changes invalidate the cache"
        );

        let wal = PathBuf::from(format!("{}-wal", path.to_string_lossy()));
        std::fs::write(&wal, b"w").unwrap();
        let _ = devin_rows_for_db_with_reader(&path, &mut cache, &mut reader);
        assert_eq!(
            reads.get(),
            4,
            "a wal sibling appearing invalidates the cache"
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&wal)
            .unwrap()
            .write_all(b"x")
            .unwrap();
        let _ = devin_rows_for_db_with_reader(&path, &mut cache, &mut reader);
        assert_eq!(
            reads.get(),
            5,
            "wal size/mtime changes invalidate the cache"
        );

        std::fs::remove_file(&path).unwrap();
        assert!(devin_rows_for_db_with_reader(&path, &mut cache, &mut reader).is_empty());
        assert_eq!(
            reads.get(),
            5,
            "a missing main file is no evidence and is never opened"
        );
    }

    #[test]
    fn devin_multidb_first_hit_wins_and_duplicate_ids_use_last_write() {
        let root = temp_root("devin-multidb");
        write_devin_home_db(
            &root,
            true,
            &[
                vec![
                    Value::from("dup"),
                    Value::from("first"),
                    Value::Null,
                    Value::from(1),
                    Value::from(2),
                ],
                vec![
                    Value::from("dup"),
                    Value::from("second"),
                    Value::Null,
                    Value::from(3),
                    Value::from(4),
                ],
                vec![
                    Value::from("only-first"),
                    Value::from("first only"),
                    Value::Null,
                    Value::from(5),
                    Value::from(6),
                ],
            ],
        );
        write_devin_db(
            &root.join("AppData/Roaming/devin/cli/sessions.db"),
            true,
            &[
                vec![
                    Value::from("dup"),
                    Value::from("fallback"),
                    Value::Null,
                    Value::from(7),
                    Value::from(8),
                ],
                vec![
                    Value::from("only-second"),
                    Value::from("second only"),
                    Value::Null,
                    Value::from(9),
                    Value::from(10),
                ],
            ],
        );
        let env = HashMap::new();
        let paths = devin_cli_db_paths(&root, &env, "linux", true);
        let mut cache = DevinTitleCache::default();
        let ids = ["dup", "only-first", "only-second"].map(String::from);
        let resolved = resolve_devin_session_metadata_for_paths(
            &ids,
            &paths,
            &mut cache,
            devin_project_context(&root, true),
        );
        assert_eq!(resolved["dup"].title.as_deref(), Some("second"));
        assert_eq!(
            resolved["dup"].started_at.as_deref(),
            Some("1970-01-01T00:00:03.000Z")
        );
        assert_eq!(resolved["only-first"].title.as_deref(), Some("first only"));
        assert_eq!(
            resolved["only-second"].title.as_deref(),
            Some("second only")
        );
    }

    #[test]
    fn devin_unix_second_conversion_matches_js_number_and_date_edges() {
        let cases = [
            (DevinSqlScalar::Number(1.0), "1970-01-01T00:00:01.000Z"),
            (
                DevinSqlScalar::Text(String::from("1")),
                "1970-01-01T00:00:01.000Z",
            ),
            (
                DevinSqlScalar::Text(String::from(" 1.5 ")),
                "1970-01-01T00:00:01.500Z",
            ),
            (DevinSqlScalar::Number(-1.0), "1969-12-31T23:59:59.000Z"),
            (DevinSqlScalar::Number(-0.0015), "1969-12-31T23:59:59.999Z"),
            (DevinSqlScalar::Number(0.000001), "1970-01-01T00:00:00.000Z"),
            (
                DevinSqlScalar::Number(8_640_000_000_000.0),
                "+275760-09-13T00:00:00.000Z",
            ),
            (DevinSqlScalar::Blob(vec![50]), "1970-01-01T00:00:50.000Z"),
        ];
        for (value, expected) in cases {
            assert_eq!(devin_iso_from_unix_seconds(&value), expected);
        }
        for value in [
            DevinSqlScalar::Null,
            DevinSqlScalar::Number(0.0),
            DevinSqlScalar::Text(String::from("0")),
            DevinSqlScalar::Text(String::from("NaN")),
            DevinSqlScalar::Text(String::from("not numeric")),
            DevinSqlScalar::Number(8_640_000_000_001.0),
            DevinSqlScalar::Number(-8_640_000_000_001.0),
            DevinSqlScalar::Blob(vec![49, 50]),
        ] {
            assert_eq!(devin_iso_from_unix_seconds(&value), "");
        }
    }

    #[test]
    fn devin_empty_and_long_titles_are_field_absence_not_clears_or_truncation() {
        let root = temp_root("devin-title-exact");
        let long_title = format!("{}   end", "x".repeat(160));
        write_devin_home_db(
            &root,
            true,
            &[
                vec![
                    Value::from("empty"),
                    Value::from("   "),
                    Value::Null,
                    Value::from(1),
                    Value::from(2),
                ],
                vec![
                    Value::from("long"),
                    Value::from(format!("  {long_title}  ")),
                    Value::Null,
                    Value::from(1),
                    Value::from(2),
                ],
            ],
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_devin_rows_with_projects(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{
                "devin:empty":{"client":"devin","sessionId":"empty","title":"Existing","totalTokens":1},
                "devin:long":{"client":"devin","sessionId":"long","totalTokens":1}
            }}),
            true,
        );
        assert_eq!(today["sessions"]["devin:empty"]["title"], "Existing");
        assert_eq!(
            today["sessions"]["devin:long"]["title"],
            Value::String(long_title),
            "Devin titles keep trim-only semantics: no whitespace collapse or code-point cap"
        );
    }

    #[test]
    fn devin_project_identity_uses_the_raw_js_scalar_conversion() {
        assert_eq!(devin_trimmed_scalar_string(&DevinSqlScalar::Null), "");
        assert_eq!(
            devin_trimmed_scalar_string(&DevinSqlScalar::Number(0.0)),
            ""
        );
        assert_eq!(
            devin_trimmed_scalar_string(&DevinSqlScalar::Blob(vec![50])),
            "50"
        );

        let root = temp_root("devin-project-scalars");
        write_devin_home_db(
            &root,
            true,
            &[
                vec![
                    Value::from("numeric"),
                    Value::Null,
                    Value::from(5),
                    Value::from(1),
                    Value::from(2),
                ],
                vec![
                    Value::from("empty"),
                    Value::Null,
                    Value::from("  "),
                    Value::from(1),
                    Value::from(2),
                ],
                vec![
                    Value::from("null"),
                    Value::Null,
                    Value::Null,
                    Value::from(1),
                    Value::from(2),
                ],
            ],
        );
        let mut cache = DevinTitleCache::default();
        let resolved = resolve_devin_home(&root, &mut cache, &["numeric", "empty", "null"], true);
        assert_eq!(
            resolved["numeric"]
                .project
                .as_ref()
                .map(|project| project.1.as_str()),
            Some("5")
        );
        assert_eq!(resolved["empty"].project, None);
        assert_eq!(resolved["null"].project, None);

        let mut disabled_cache = DevinTitleCache::default();
        let disabled = resolve_devin_home(&root, &mut disabled_cache, &["numeric"], false);
        assert_eq!(disabled["numeric"].project, None);
    }

    #[test]
    fn devin_scoped_home_uses_an_empty_environment_for_database_paths() {
        let root = temp_root("devin-scoped-env");
        let env = HashMap::from([(
            String::from("XDG_DATA_HOME"),
            String::from("/redirected/xdg"),
        )]);
        let host = devin_cli_db_paths(&root, &env, "linux", true);
        assert_eq!(
            host[0],
            PathBuf::from("/redirected/xdg/devin/cli/sessions.db")
        );
        let scoped = devin_cli_db_paths(&root, &env, "linux", false);
        assert_eq!(scoped[0], root.join(".local/share/devin/cli/sessions.db"));

        write_devin_home_db(
            &root,
            true,
            &[vec![
                Value::from("s"),
                Value::from("Scoped"),
                Value::Null,
                Value::from(1),
                Value::from(2),
            ]],
        );
        let mut cache = DevinTitleCache::default();
        let resolved = resolve_devin_titles_with_env_roots(
            &[String::from("s")],
            &root,
            &env,
            &mut cache,
            devin_project_context(&root, true),
            false,
        );
        assert_eq!(resolved["s"].title.as_deref(), Some("Scoped"));
    }

    #[test]
    fn devin_scan_reconcile_project_priority_privacy_and_turn_boundary_are_stable() {
        let root = temp_root("devin-apply");
        write_devin_home_db(
            &root,
            true,
            &[
                vec![
                    Value::from("scan"),
                    Value::from("Db title"),
                    Value::from("/workspace/private-devin"),
                    Value::from(2),
                    Value::from(4),
                ],
                vec![
                    Value::from("plain"),
                    Value::from("Db title"),
                    Value::from("/workspace/private-devin"),
                    Value::from(2),
                    Value::from(4),
                ],
            ],
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_devin_rows_with_projects(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{
                "devin:scan":{"client":"devin","sessionId":"scan","totalTokens":7,"costUsd":0.5,"turnEnded":true,
                    "projectId":"scan-project","projectLabel":"Scan","startedAt":"1970-01-01T00:00:01.000Z","lastUsedAt":"1970-01-01T00:00:05.000Z","nativeSessions":[{"state":"running"}]},
                "devin:plain":{"client":"devin","sessionId":"plain","totalTokens":3,"costUsd":0.25,
                    "startedAt":"1970-01-01T00:00:03.000Z","lastUsedAt":"1970-01-01T00:00:03.000Z"}
            }}),
            true,
        );
        let scan = &today["sessions"]["devin:scan"];
        assert_eq!(scan["title"], "Db title");
        assert_eq!(
            scan["projectId"], "scan-project",
            "scan-native attribution wins"
        );
        assert_eq!(
            scan["startedAt"], "1970-01-01T00:00:01.000Z",
            "earlier scan start never regresses"
        );
        assert_eq!(
            scan["lastUsedAt"], "1970-01-01T00:00:05.000Z",
            "later scan activity never regresses"
        );
        assert_eq!(scan["turnEnded"], true);
        assert_eq!(scan["totalTokens"], 7);
        assert_eq!(scan["costUsd"], 0.5);
        assert!(scan.get("nativeSessions").is_some());

        let plain = &today["sessions"]["devin:plain"];
        assert_eq!(plain["projectLabel"], "private-devin");
        assert_eq!(plain["startedAt"], "1970-01-01T00:00:02.000Z");
        assert_eq!(plain["lastUsedAt"], "1970-01-01T00:00:04.000Z");
        assert!(
            plain.get("turnEnded").is_none(),
            "Devin must not synthesize turn evidence"
        );
        let serialized = format!(
            "{}{}",
            serde_json::to_string(&today).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        assert!(!serialized.contains("/workspace/private-devin"));
    }

    #[test]
    fn devin_no_answer_or_absent_fields_do_not_clear_existing_row_evidence() {
        for (name, write_valid_db) in [("missing", false), ("malformed", false), ("partial", true)]
        {
            let root = temp_root(&format!("devin-preserve-{name}"));
            if name == "malformed" {
                let path = devin_home_db(&root);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"not sqlite").unwrap();
            } else if write_valid_db {
                write_devin_home_db(
                    &root,
                    true,
                    &[vec![
                        Value::from("s"),
                        Value::Null,
                        Value::Null,
                        Value::from(2),
                        Value::Null,
                    ]],
                );
            }
            let mut state = SessionTitleState::default();
            let mut cache = SessionTitleCache::default();
            let today = apply_devin_rows_with_projects(
                &root,
                &mut state,
                &mut cache,
                serde_json::json!({"sessions":{"devin:s":{
                    "client":"devin","sessionId":"s","title":"Existing","projectId":"existing-project","projectLabel":"Existing",
                    "startedAt":"2026-01-01T00:00:00.000Z","lastUsedAt":"2026-01-02T00:00:00.000Z","turnEnded":true,"totalTokens":7,"costUsd":0.5
                }}}),
                true,
            );
            let row = &today["sessions"]["devin:s"];
            assert_eq!(
                row["title"], "Existing",
                "{name}: absent title evidence is not a clear"
            );
            assert_eq!(row["projectId"], "existing-project");
            assert_eq!(row["turnEnded"], true);
            assert_eq!(row["totalTokens"], 7);
            assert_eq!(row["costUsd"], 0.5);
            if name == "partial" {
                assert_eq!(
                    row["startedAt"], "1970-01-01T00:00:02.000Z",
                    "a present field can reconcile backward"
                );
                assert_eq!(
                    row["lastUsedAt"], "2026-01-02T00:00:00.000Z",
                    "an absent field never clears or regresses activity"
                );
            } else {
                assert_eq!(row["startedAt"], "2026-01-01T00:00:00.000Z");
                assert_eq!(row["lastUsedAt"], "2026-01-02T00:00:00.000Z");
            }
        }
    }

    #[test]
    fn devin_watch_propagation_copies_metadata_without_usage_changes() {
        let root = temp_root("devin-propagation");
        write_devin_home_db(
            &root,
            true,
            &[vec![
                Value::from("s"),
                Value::from("Devin propagated"),
                Value::from("/workspace/devin-prop"),
                Value::from(1),
                Value::from(4),
            ]],
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_devin_rows_with_projects(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{"devin:s":{"client":"devin","sessionId":"s","totalTokens":11,"costUsd":0.5}}}),
            true,
        );
        let mut derived = Map::new();
        derived.insert(
            String::from("month"),
            serde_json::json!({"sessions":{"devin:s":{"client":"devin","sessionId":"s","totalTokens":101,"costUsd":2.5}}}),
        );
        let mut propagation = state.propagation_metadata();
        crate::sessionpropagation::propagate_today_projects(&today, &mut derived, &mut propagation);
        let row = &derived["month"]["sessions"]["devin:s"];
        assert_eq!(row["title"], "Devin propagated");
        assert_eq!(row["projectLabel"], "devin-prop");
        assert_eq!(row["startedAt"], "1970-01-01T00:00:01.000Z");
        assert_eq!(row["lastUsedAt"], "1970-01-01T00:00:04.000Z");
        assert!(row.get("turnEnded").is_none());
        assert_eq!(row["totalTokens"], 101);
        assert_eq!(row["costUsd"], 2.5);
        assert!(row.get("nativeSessions").is_none());
    }

    fn zcode_home_db(root: &Path) -> PathBuf {
        root.join(".zcode/cli/db/db.sqlite")
    }

    fn write_zcode_db(path: &Path, schema: &str, rows: &[Vec<Value>]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let db = Connection::open(path).unwrap();
        db.execute_batch(schema).unwrap();
        for row in rows {
            let placeholders = row.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!("INSERT INTO session VALUES ({placeholders})");
            let bound = row.iter().map(sqlite_test_value).collect::<Vec<_>>();
            db.execute(&sql, rusqlite::params_from_iter(bound)).unwrap();
        }
    }

    fn write_zcode_home_db(root: &Path, schema: &str, rows: &[Vec<Value>]) -> PathBuf {
        let path = zcode_home_db(root);
        write_zcode_db(&path, schema, rows);
        path
    }

    fn zcode_ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| String::from(*id)).collect()
    }

    fn zcode_project_context(root: &Path) -> CatalogProjectContext<'_> {
        CatalogProjectContext {
            resolve_projects: true,
            data_dir: root,
            windows_file_urls: false,
        }
    }

    fn apply_zcode_rows_with_env(
        root: &Path,
        env: &HashMap<String, String>,
        state: &mut SessionTitleState,
        cache: &mut SessionTitleCache,
        today: Value,
    ) -> Value {
        let mut periods = Map::new();
        periods.insert(String::from("today"), today);
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            root,
            env,
            state,
            true,
            cache,
            zcode_project_context(root),
        );
        periods.shift_remove("today").unwrap()
    }

    fn apply_zcode_rows(
        root: &Path,
        state: &mut SessionTitleState,
        cache: &mut SessionTitleCache,
        today: Value,
    ) -> Value {
        let env = HashMap::new();
        apply_zcode_rows_with_env(root, &env, state, cache, today)
    }

    const ZCODE_SIMPLE_SCHEMA: &str = "CREATE TABLE session (id, title, task_type, parent_id)";
    const ZCODE_FULL_SCHEMA: &str = "CREATE TABLE session (
        id text primary key, project_id text, slug text, directory text,
        title text, version text, time_created integer, time_updated integer,
        task_type text, parent_id text
    )";

    fn zcode_full_row(id: &str, title: Value, task_type: Value, parent_id: Value) -> Vec<Value> {
        vec![
            Value::from(id),
            Value::from("project"),
            Value::from("slug"),
            Value::from("/workspace/private-zcode"),
            title,
            Value::from("1"),
            Value::from(1),
            Value::from(2),
            task_type,
            parent_id,
        ]
    }

    #[test]
    fn zcode_clean_title_matches_js_whitespace_and_code_point_contract() {
        assert_eq!(
            zcode_clean_title("  帮我  分析\t这个项目  "),
            "帮我 分析 这个项目"
        );
        assert_eq!(zcode_clean_title("\u{feff}x\u{feff}"), "x");
        assert_eq!(zcode_clean_title("\u{a0}\u{2028}y\u{2029}\u{a0}"), "y");
        assert_eq!(
            zcode_clean_title("\u{0085}x\u{0085}"),
            "\u{0085}x\u{0085}",
            "probe: U+0085 is not JavaScript whitespace even though Rust considers it whitespace"
        );
        assert_eq!(zcode_clean_title("\u{001c}x\u{001f}"), "\u{001c}x\u{001f}");
        assert_eq!(
            zcode_clean_title("a\u{200b}b"),
            "a\u{200b}b",
            "zero-width space is not JavaScript whitespace"
        );
        assert_eq!(zcode_clean_title("   "), "");
        assert_eq!(zcode_clean_title(&"x".repeat(95)).chars().count(), 95);
        assert_eq!(zcode_clean_title(&"x".repeat(96)).chars().count(), 96);
        let truncated = zcode_clean_title(&"x".repeat(97));
        assert_eq!(truncated.chars().count(), 96);
        assert!(truncated.ends_with('…'));
        assert_eq!(truncated.chars().filter(|c| *c == 'x').count(), 95);
        let emoji = zcode_clean_title(&"😀".repeat(97));
        assert_eq!(emoji.chars().count(), 96);
        assert_eq!(emoji.chars().filter(|c| *c == '😀').count(), 95);
        assert!(emoji.ends_with('…'));
    }

    #[test]
    fn zcode_database_path_stays_with_collector_home_under_env_redirects() {
        let root = temp_root("zcode-home-scope");
        let host_home = root.join("host-home");
        let custom_base = root.join("custom-base");
        for (base, title, parent) in [
            (root.clone(), "Scanned session", "scanned-parent"),
            (host_home.clone(), "Host session", "host-parent"),
            (
                custom_base.clone(),
                "Redirected session",
                "redirected-parent",
            ),
        ] {
            write_zcode_home_db(
                &base,
                ZCODE_SIMPLE_SCHEMA,
                &[vec![
                    Value::from("sess_shared"),
                    Value::from(title),
                    Value::from("subagent_child"),
                    Value::from(parent),
                ]],
            );
        }
        assert_eq!(
            zcode_database_path(&root),
            root.join(".zcode/cli/db/db.sqlite")
        );
        let env = HashMap::from([
            (
                String::from("HOME"),
                host_home.to_string_lossy().into_owned(),
            ),
            (
                String::from("ZCODE_DATA_BASE_DIR"),
                custom_base.to_string_lossy().into_owned(),
            ),
        ]);
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_zcode_rows_with_env(
            &root,
            &env,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{"zcode:sess_shared":{
                "client":"zcode","sessionId":"sess_shared","totalTokens":1
            }}}),
        );
        let row = &today["sessions"]["zcode:sess_shared"];
        assert_eq!(row["title"], "Scanned session");
        assert_eq!(row["parentSessionId"], "scanned-parent");
    }

    #[test]
    fn zcode_schema_variants_control_parentage_and_support() {
        let full = temp_root("zcode-schema-full");
        let full_path = write_zcode_home_db(
            &full,
            ZCODE_FULL_SCHEMA,
            &[zcode_full_row(
                "s",
                Value::from(" Full   Title "),
                Value::from("subagent_child"),
                Value::from("parent"),
            )],
        );
        let read = read_zcode_session_rows(&full_path, &zcode_ids(&["s"])).unwrap();
        assert!(read.supported);
        assert_eq!(read.rows["s"].title, "Full Title");
        assert_eq!(read.rows["s"].parent_session_id, "parent");

        for (name, schema) in [
            (
                "title-only",
                "CREATE TABLE session (id text primary key, title text)",
            ),
            (
                "parent-without-task",
                "CREATE TABLE session (id text primary key, title text, parent_id text)",
            ),
            (
                "task-without-parent",
                "CREATE TABLE session (id text primary key, title text, task_type text)",
            ),
        ] {
            let root = temp_root(&format!("zcode-schema-{name}"));
            let rows = if schema.contains("parent_id") {
                vec![vec![
                    Value::from("s"),
                    Value::from(" Title "),
                    Value::from("parent"),
                ]]
            } else if schema.contains("task_type") {
                vec![vec![
                    Value::from("s"),
                    Value::from(" Title "),
                    Value::from("subagent_child"),
                ]]
            } else {
                vec![vec![Value::from("s"), Value::from(" Title ")]]
            };
            let path = write_zcode_home_db(&root, schema, &rows);
            let read = read_zcode_session_rows(&path, &zcode_ids(&["s"])).unwrap();
            assert!(read.supported, "{name}");
            assert_eq!(read.rows["s"].title, "Title", "{name}");
            assert_eq!(
                read.rows["s"].parent_session_id, "",
                "{name}: missing parent columns are no parent evidence, not a failure"
            );
        }

        for (name, schema) in [
            (
                "missing-title",
                "CREATE TABLE session (id text primary key, name text)",
            ),
            (
                "missing-id",
                "CREATE TABLE session (name text primary key, title text)",
            ),
        ] {
            let root = temp_root(&format!("zcode-schema-{name}"));
            let path = write_zcode_home_db(&root, schema, &[]);
            let read = read_zcode_session_rows(&path, &zcode_ids(&["s"])).unwrap();
            assert!(!read.supported, "{name}");
            assert!(read.rows.is_empty(), "{name}");
            assert!(read.misses.is_empty(), "{name}");
        }
    }

    #[test]
    fn zcode_sqlite_scalar_conversion_matches_node_sqlite_probe() {
        let root = temp_root("zcode-scalars");
        let rows = [
            (
                "stringtitle",
                serde_json::json!("  a  b  "),
                serde_json::json!("interactive"),
                Value::Null,
            ),
            (
                "nulltitle",
                Value::Null,
                serde_json::json!("interactive"),
                Value::Null,
            ),
            (
                "numtitle",
                serde_json::json!(42),
                serde_json::json!("interactive"),
                Value::Null,
            ),
            (
                "zerotitle",
                serde_json::json!(0),
                serde_json::json!("interactive"),
                Value::Null,
            ),
            (
                "realtitle",
                serde_json::json!(1.5),
                serde_json::json!("interactive"),
                Value::Null,
            ),
            (
                "blobtitle",
                serde_json::json!([65, 66]),
                serde_json::json!("interactive"),
                Value::Null,
            ),
            (
                "emptyblobtitle",
                serde_json::json!([]),
                serde_json::json!("interactive"),
                Value::Null,
            ),
            (
                "tasknum",
                serde_json::json!("title"),
                serde_json::json!(1),
                serde_json::json!("parent"),
            ),
            (
                "taskzero",
                serde_json::json!("title"),
                serde_json::json!(0),
                serde_json::json!("parent"),
            ),
            (
                "taskblob",
                serde_json::json!("title"),
                serde_json::json!([115, 117, 98]),
                serde_json::json!("parent"),
            ),
            (
                "tasknull",
                serde_json::json!("title"),
                Value::Null,
                serde_json::json!("parent"),
            ),
            (
                "parentnum",
                serde_json::json!("title"),
                serde_json::json!("subagent_child"),
                serde_json::json!(42),
            ),
            (
                "parentzero",
                serde_json::json!("title"),
                serde_json::json!("subagent_child"),
                serde_json::json!(0),
            ),
            (
                "parentreal",
                serde_json::json!("title"),
                serde_json::json!("workflow_child"),
                serde_json::json!(1.5),
            ),
            (
                "parentblob",
                serde_json::json!("title"),
                serde_json::json!("subagent_child"),
                serde_json::json!([112, 97]),
            ),
            (
                "parentemptyblob",
                serde_json::json!("title"),
                serde_json::json!("subagent_child"),
                serde_json::json!([]),
            ),
            (
                "parentnull",
                serde_json::json!("title"),
                serde_json::json!("subagent_child"),
                Value::Null,
            ),
            (
                "parentemptytext",
                serde_json::json!("title"),
                serde_json::json!("subagent_child"),
                serde_json::json!(""),
            ),
            (
                "parentwhitespace",
                serde_json::json!("title"),
                serde_json::json!("subagent_child"),
                serde_json::json!("\u{feff} parent \u{a0}"),
            ),
            (
                "selffork",
                serde_json::json!("title"),
                serde_json::json!("fork"),
                serde_json::json!("selffork"),
            ),
            (
                "selfchild",
                serde_json::json!("title"),
                serde_json::json!("subagent_child"),
                serde_json::json!("selfchild"),
            ),
        ];
        let rows = rows
            .into_iter()
            .map(|(id, title, task_type, parent)| vec![Value::from(id), title, task_type, parent])
            .collect::<Vec<_>>();
        let path = write_zcode_home_db(&root, ZCODE_SIMPLE_SCHEMA, &rows);
        let ids = rows
            .iter()
            .filter_map(|row| row[0].as_str())
            .chain(["missing"])
            .collect::<Vec<_>>();
        let read = read_zcode_session_rows(&path, &zcode_ids(&ids)).unwrap();
        assert!(read.supported);
        assert_eq!(read.rows["stringtitle"].title, "a b");
        for id in [
            "nulltitle",
            "numtitle",
            "zerotitle",
            "realtitle",
            "blobtitle",
            "emptyblobtitle",
        ] {
            assert!(
                read.rows.contains_key(id),
                "{id}: even unusable title values are definite rows"
            );
            assert_eq!(read.rows[id].title, "", "{id}: cleanTitle is string-only");
        }
        for id in ["tasknum", "taskzero", "taskblob", "tasknull"] {
            assert_eq!(read.rows[id].parent_session_id, "", "{id}");
        }
        assert_eq!(read.rows["parentnum"].parent_session_id, "42");
        assert_eq!(read.rows["parentzero"].parent_session_id, "");
        assert_eq!(read.rows["parentreal"].parent_session_id, "1.5");
        assert_eq!(read.rows["parentblob"].parent_session_id, "112,97");
        assert_eq!(read.rows["parentemptyblob"].parent_session_id, "");
        assert_eq!(read.rows["parentnull"].parent_session_id, "");
        assert_eq!(read.rows["parentemptytext"].parent_session_id, "");
        assert_eq!(read.rows["parentwhitespace"].parent_session_id, "parent");
        assert_eq!(read.rows["selffork"].parent_session_id, "");
        assert_eq!(read.rows["selfchild"].parent_session_id, "");
        assert!(read.misses.contains("missing"));
    }

    #[test]
    fn zcode_out_of_range_integer_is_a_transient_row_read_failure() {
        let root = temp_root("zcode-int-range");
        let path = write_zcode_home_db(
            &root,
            ZCODE_SIMPLE_SCHEMA,
            &[
                vec![
                    Value::from("safe"),
                    Value::from("title"),
                    Value::from("subagent_child"),
                    Value::from(9_007_199_254_740_991i64),
                ],
                vec![
                    Value::from("bad"),
                    Value::from("bad title"),
                    Value::from("subagent_child"),
                    Value::from(9_007_199_254_740_992i64),
                ],
            ],
        );
        let safe = read_zcode_session_rows(&path, &zcode_ids(&["safe"])).unwrap();
        assert_eq!(
            safe.rows["safe"].parent_session_id, "9007199254740991",
            "the largest safe integer still follows node:sqlite conversion"
        );
        assert!(
            read_zcode_session_rows(&path, &zcode_ids(&["bad"])).is_none(),
            "at ±2^53 node:sqlite throws while materializing the row, so the whole batch is transient"
        );
        assert!(
            read_zcode_session_rows(&path, &zcode_ids(&["safe", "bad"])).is_none(),
            "one conversion failure discards the whole read rather than caching partial rows"
        );
    }

    #[test]
    fn zcode_parentage_folds_only_subagent_and_workflow_children() {
        let root = temp_root("zcode-parent-types");
        let rows = [
            ("sub", "subagent_child", "parent"),
            ("workflow", "workflow_child", "parent"),
            ("fork", "fork", "parent"),
            ("side", "selection_side_chat", "parent"),
            ("unknown", "unknown_type", "parent"),
            ("spaced", " subagent_child ", "parent"),
            ("emptytask", "", "parent"),
            ("emptyparent", "subagent_child", ""),
            ("whitespaceparent", "subagent_child", "   "),
            ("self", "subagent_child", "self"),
        ]
        .into_iter()
        .map(|(id, task_type, parent)| {
            vec![
                Value::from(id),
                Value::from("title"),
                Value::from(task_type),
                Value::from(parent),
            ]
        })
        .collect::<Vec<_>>();
        let path = write_zcode_home_db(&root, ZCODE_SIMPLE_SCHEMA, &rows);
        let ids = rows
            .iter()
            .filter_map(|row| row[0].as_str())
            .collect::<Vec<_>>();
        let read = read_zcode_session_rows(&path, &zcode_ids(&ids)).unwrap();
        assert_eq!(read.rows["sub"].parent_session_id, "parent");
        assert_eq!(read.rows["workflow"].parent_session_id, "parent");
        for id in [
            "fork",
            "side",
            "unknown",
            "spaced",
            "emptytask",
            "emptyparent",
            "whitespaceparent",
            "self",
        ] {
            assert_eq!(read.rows[id].parent_session_id, "", "{id}");
        }
    }

    #[test]
    fn zcode_cache_definite_rows_misses_and_fingerprint_invalidation_match_js() {
        let root = temp_root("zcode-cache");
        let path = zcode_home_db(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"db").unwrap();
        let ids = zcode_ids(&["hit", "empty", "miss"]);
        let calls = std::cell::RefCell::new(Vec::new());
        let mut cache = ZcodeTitleCache::default();
        let answers = resolve_zcode_titles_with_reader(&ids, &root, &mut cache, |_, wanted| {
            calls.borrow_mut().push(wanted.to_vec());
            Some(ZcodeSessionRowsRead {
                supported: true,
                rows: HashMap::from([
                    (
                        String::from("hit"),
                        ZcodeSessionRow {
                            title: String::from("First"),
                            parent_session_id: String::new(),
                        },
                    ),
                    (String::from("empty"), ZcodeSessionRow::default()),
                ]),
                misses: HashSet::from([String::from("miss")]),
            })
        });
        assert_eq!(answers["hit"].title.as_deref(), Some("First"));
        assert!(!answers.contains_key("empty"));
        assert!(!answers.contains_key("miss"));
        assert_eq!(calls.borrow().as_slice(), std::slice::from_ref(&ids));

        let cached = resolve_zcode_titles_with_reader(&ids, &root, &mut cache, |_, _| {
            panic!("definite rows and misses must not be queried again within one fingerprint")
        });
        assert_eq!(cached["hit"].title.as_deref(), Some("First"));
        assert!(!cached.contains_key("empty"));
        assert!(!cached.contains_key("miss"));
        assert_eq!(calls.borrow().len(), 1);
        let entry = cache.stores[&path].clone();
        assert_eq!(entry.supported, Some(true));
        assert!(entry.rows.contains_key("empty"));
        assert!(entry.misses.contains("miss"));

        std::fs::write(&path, b"db++").unwrap();
        let renamed = resolve_zcode_titles_with_reader(&ids, &root, &mut cache, |_, wanted| {
            calls.borrow_mut().push(wanted.to_vec());
            Some(ZcodeSessionRowsRead {
                supported: true,
                rows: HashMap::from([(
                    String::from("hit"),
                    ZcodeSessionRow {
                        title: String::from("Renamed"),
                        parent_session_id: String::new(),
                    },
                )]),
                misses: HashSet::from([String::from("miss")]),
            })
        });
        assert_eq!(renamed["hit"].title.as_deref(), Some("Renamed"));
        let calls = calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[1], ids,
            "a fingerprint change re-evaluates rows, misses and support instead of freezing prior answers"
        );
    }

    #[test]
    fn zcode_unsupported_schema_is_definite_within_one_fingerprint() {
        let root = temp_root("zcode-unsupported-cache");
        let path = zcode_home_db(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"db").unwrap();
        let ids = zcode_ids(&["s"]);
        let calls = std::cell::RefCell::new(0usize);
        let mut cache = ZcodeTitleCache::default();
        let answers = resolve_zcode_titles_with_reader(&ids, &root, &mut cache, |_, _| {
            *calls.borrow_mut() += 1;
            Some(ZcodeSessionRowsRead {
                supported: false,
                rows: HashMap::new(),
                misses: HashSet::new(),
            })
        });
        assert!(answers.is_empty());
        assert_eq!(cache.stores[&path].supported, Some(false));
        let second = resolve_zcode_titles_with_reader(&ids, &root, &mut cache, |_, _| {
            panic!("supported:false is definite within one fingerprint")
        });
        assert!(second.is_empty());
        assert_eq!(*calls.borrow(), 1);
    }

    #[test]
    fn zcode_transient_failure_marks_nothing_and_retries_within_one_fingerprint() {
        let root = temp_root("zcode-transient-cache");
        let path = zcode_home_db(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"db").unwrap();
        let ids = zcode_ids(&["s"]);
        let calls = std::cell::RefCell::new(0usize);
        let mut cache = ZcodeTitleCache::default();
        let first = resolve_zcode_titles_with_reader(&ids, &root, &mut cache, |_, _| {
            *calls.borrow_mut() += 1;
            None
        });
        assert!(first.is_empty());
        let entry = cache.stores[&path].clone();
        assert_eq!(entry.supported, None);
        assert!(entry.rows.is_empty());
        assert!(entry.misses.is_empty());

        let second = resolve_zcode_titles_with_reader(&ids, &root, &mut cache, |_, _| {
            *calls.borrow_mut() += 1;
            Some(ZcodeSessionRowsRead {
                supported: true,
                rows: HashMap::from([(
                    String::from("s"),
                    ZcodeSessionRow {
                        title: String::from("Recovered"),
                        parent_session_id: String::new(),
                    },
                )]),
                misses: HashSet::new(),
            })
        });
        assert_eq!(second["s"].title.as_deref(), Some("Recovered"));
        assert_eq!(*calls.borrow(), 2);
    }

    #[test]
    fn zcode_wal_fingerprint_refresh_observes_rename() {
        let root = temp_root("zcode-wal-rename");
        let path = zcode_home_db(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let writer = Connection::open(&path).unwrap();
        writer
            .query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
            .unwrap();
        writer
            .execute_batch("CREATE TABLE session (id text primary key, title text, task_type text, parent_id text)")
            .unwrap();
        writer
            .execute(
                "INSERT INTO session VALUES ('s', 'before', 'interactive', NULL)",
                [],
            )
            .unwrap();
        let ids = zcode_ids(&["s"]);
        let mut cache = ZcodeTitleCache::default();
        let first = resolve_zcode_titles(&ids, &root, &mut cache);
        assert_eq!(first["s"].title.as_deref(), Some("before"));
        let first_stamp = zcode_database_stamp(&path);

        writer
            .execute(
                "UPDATE session SET title = 'after rename' WHERE id = 's'",
                [],
            )
            .unwrap();
        let wal_path = PathBuf::from(format!("{}-wal", path.to_string_lossy()));
        assert!(
            wal_path.exists(),
            "the live writer keeps ZCode's WAL sibling present"
        );
        let second_stamp = zcode_database_stamp(&path);
        assert_ne!(
            first_stamp, second_stamp,
            "the WAL sibling participates in the fingerprint"
        );
        let second = resolve_zcode_titles(&ids, &root, &mut cache);
        assert_eq!(second["s"].title.as_deref(), Some("after rename"));
        drop(writer);
    }

    #[test]
    fn zcode_missing_malformed_and_answerless_rows_do_not_clear_existing_evidence() {
        for name in ["missing", "malformed", "empty", "conversion-failure"] {
            let root = temp_root(&format!("zcode-preserve-{name}"));
            if name == "malformed" {
                let path = zcode_home_db(&root);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"not sqlite").unwrap();
            } else if name == "empty" {
                write_zcode_home_db(
                    &root,
                    ZCODE_SIMPLE_SCHEMA,
                    &[vec![
                        Value::from("s"),
                        Value::from(""),
                        Value::from("subagent_child"),
                        Value::from(""),
                    ]],
                );
            } else if name == "conversion-failure" {
                write_zcode_home_db(
                    &root,
                    ZCODE_SIMPLE_SCHEMA,
                    &[vec![
                        Value::from("s"),
                        Value::from("Unreadable this tick"),
                        Value::from("subagent_child"),
                        Value::from(9_007_199_254_740_992i64),
                    ]],
                );
            }
            let mut state = SessionTitleState::default();
            let mut cache = SessionTitleCache::default();
            let today = apply_zcode_rows(
                &root,
                &mut state,
                &mut cache,
                serde_json::json!({"sessions":{"zcode:s":{
                    "client":"zcode","sessionId":"s","title":"Existing","parentSessionId":"existing-parent",
                    "projectId":"scan-project","turnEnded":true,"totalTokens":7,"costUsd":0.5
                }}}),
            );
            let row = &today["sessions"]["zcode:s"];
            assert_eq!(row["title"], "Existing", "{name}");
            assert_eq!(row["parentSessionId"], "existing-parent", "{name}");
            assert_eq!(row["projectId"], "scan-project", "{name}");
            assert_eq!(row["turnEnded"], true, "{name}");
            assert_eq!(row["totalTokens"], 7, "{name}");
            assert_eq!(row["costUsd"], 0.5, "{name}");
            assert!(row.get("startedAt").is_none(), "{name}");
            assert!(row.get("lastUsedAt").is_none(), "{name}");
        }
    }

    #[test]
    fn zcode_application_parent_priority_absent_fields_and_privacy_are_stable() {
        let root = temp_root("zcode-apply");
        write_zcode_home_db(
            &root,
            ZCODE_FULL_SCHEMA,
            &[
                zcode_full_row(
                    "dbparent",
                    Value::from(" Parent   Title "),
                    Value::from("interactive"),
                    Value::Null,
                ),
                zcode_full_row(
                    "child",
                    Value::from("Child title"),
                    Value::from("subagent_child"),
                    Value::from("dbparent"),
                ),
                zcode_full_row(
                    "scanparent",
                    Value::from("Scan parent title"),
                    Value::from("workflow_child"),
                    Value::from("dbparent"),
                ),
                zcode_full_row(
                    "empty",
                    Value::from(""),
                    Value::from("subagent_child"),
                    Value::from(""),
                ),
                zcode_full_row(
                    "titleonly",
                    Value::from("Title only"),
                    Value::from("interactive"),
                    Value::Null,
                ),
                zcode_full_row(
                    "neltitle",
                    Value::from("\u{0085}NEL\u{0085}\u{0085}title\u{0085}"),
                    Value::from("interactive"),
                    Value::Null,
                ),
            ],
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_zcode_rows(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{
                "zcode:dbparent":{"client":"zcode","sessionId":"dbparent","totalTokens":3,"costUsd":0.1,"turnEnded":true,"projectId":"scan-project","nativeSessions":[{"state":"running"}]},
                "zcode:child":{"client":"zcode","sessionId":"child","totalTokens":5,"costUsd":0.2},
                "zcode:scanparent":{"client":"zcode","sessionId":"scanparent","parentSessionId":"scan-owner","totalTokens":7,"costUsd":0.3},
                "zcode:empty":{"client":"zcode","sessionId":"empty","title":"Existing","parentSessionId":"existing-parent","totalTokens":1},
                "zcode:titleonly":{"client":"zcode","sessionId":"titleonly","parentSessionId":"existing-parent","totalTokens":2},
                "zcode:neltitle":{"client":"zcode","sessionId":"neltitle","totalTokens":1}
            }}),
        );
        let sessions = &today["sessions"];
        assert_eq!(sessions["zcode:dbparent"]["title"], "Parent Title");
        assert!(sessions["zcode:dbparent"].get("parentSessionId").is_none());
        assert_eq!(sessions["zcode:child"]["parentSessionId"], "dbparent");
        assert_eq!(
            sessions["zcode:scanparent"]["parentSessionId"], "scan-owner",
            "scan/native parent evidence keeps priority over ZCode"
        );
        assert_eq!(sessions["zcode:scanparent"]["title"], "Scan parent title");
        assert_eq!(sessions["zcode:empty"]["title"], "Existing");
        assert_eq!(
            sessions["zcode:empty"]["parentSessionId"],
            "existing-parent"
        );
        assert_eq!(sessions["zcode:titleonly"]["title"], "Title only");
        assert_eq!(
            sessions["zcode:titleonly"]["parentSessionId"], "existing-parent",
            "an absent parent field is not an authoritative clear"
        );
        assert_eq!(
            sessions["zcode:neltitle"]["title"], "\u{0085}NEL\u{0085}\u{0085}title\u{0085}",
            "preserve_title keeps ZCode's final cleanTitle shape instead of re-collapsing non-JS whitespace"
        );
        let parent = &sessions["zcode:dbparent"];
        assert_eq!(parent["projectId"], "scan-project");
        assert_eq!(parent["turnEnded"], true);
        assert_eq!(parent["totalTokens"], 3);
        assert_eq!(parent["costUsd"], 0.1);
        assert!(parent.get("nativeSessions").is_some());
        for key in sessions.as_object().unwrap().keys() {
            assert!(sessions[key].get("startedAt").is_none(), "{key}");
            assert!(sessions[key].get("lastUsedAt").is_none(), "{key}");
        }
        let serialized = format!(
            "{}{}",
            serde_json::to_string(&today).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        assert!(!serialized.contains("/workspace/private-zcode"));
        assert!(!serialized.contains(".zcode/cli/db/db.sqlite"));
    }

    #[test]
    fn zcode_propagation_copies_title_parent_without_usage_or_turn_changes() {
        let root = temp_root("zcode-propagation");
        write_zcode_home_db(
            &root,
            ZCODE_SIMPLE_SCHEMA,
            &[
                vec![
                    Value::from("parent"),
                    Value::from("Parent title"),
                    Value::from("interactive"),
                    Value::Null,
                ],
                vec![
                    Value::from("child"),
                    Value::from("Child title"),
                    Value::from("workflow_child"),
                    Value::from("parent"),
                ],
            ],
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_zcode_rows(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{
                "zcode:parent":{"client":"zcode","sessionId":"parent","totalTokens":11,"costUsd":0.5},
                "zcode:child":{"client":"zcode","sessionId":"child","totalTokens":7,"costUsd":0.25}
            }}),
        );
        let mut derived = Map::new();
        derived.insert(
            String::from("month"),
            serde_json::json!({"sessions":{
                "zcode:parent":{"client":"zcode","sessionId":"parent","totalTokens":101,"costUsd":2.5},
                "zcode:child":{"client":"zcode","sessionId":"child","totalTokens":77,"costUsd":1.25}
            }}),
        );
        let mut propagation = state.propagation_metadata();
        crate::sessionpropagation::propagate_today_projects(&today, &mut derived, &mut propagation);
        let parent = &derived["month"]["sessions"]["zcode:parent"];
        let child = &derived["month"]["sessions"]["zcode:child"];
        assert_eq!(parent["title"], "Parent title");
        assert_eq!(child["title"], "Child title");
        assert_eq!(child["parentSessionId"], "parent");
        assert_eq!(parent["totalTokens"], 101);
        assert_eq!(parent["costUsd"], 2.5);
        assert_eq!(child["totalTokens"], 77);
        assert_eq!(child["costUsd"], 1.25);
        assert!(parent.get("turnEnded").is_none());
        assert!(child.get("turnEnded").is_none());
        assert!(parent.get("startedAt").is_none());
        assert!(child.get("startedAt").is_none());
        assert!(parent.get("projectId").is_none());
        assert!(child.get("projectId").is_none());
    }

    fn write_opencode_db(
        path: &Path,
        current: bool,
        sessions: &[Vec<Value>],
        messages: &[Vec<Value>],
    ) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let db = Connection::open(path).unwrap();
        if current {
            db.execute_batch(
                "CREATE TABLE session_v2 (id, title, directory, time_created, time_updated);\
                 CREATE TABLE session_message (id, session_id, type, seq, time_created, time_updated, data);",
            )
            .unwrap();
        } else {
            db.execute_batch(
                "CREATE TABLE session (id, title, directory, time_created, time_updated);\
                 CREATE TABLE message (id, session_id, time_created, time_updated, data);",
            )
            .unwrap();
        }
        let table = if current { "session_v2" } else { "session" };
        for row in sessions {
            let placeholders = row.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let bound = row.iter().map(sqlite_test_value).collect::<Vec<_>>();
            db.execute(
                &format!("INSERT INTO {table} VALUES ({placeholders})"),
                rusqlite::params_from_iter(bound),
            )
            .unwrap();
        }
        let table = if current {
            "session_message"
        } else {
            "message"
        };
        for row in messages {
            let placeholders = row.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let bound = row.iter().map(sqlite_test_value).collect::<Vec<_>>();
            db.execute(
                &format!("INSERT INTO {table} VALUES ({placeholders})"),
                rusqlite::params_from_iter(bound),
            )
            .unwrap();
        }
        drop(db);
    }

    fn opencode_ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| String::from(*id)).collect()
    }

    fn opencode_project_context(root: &Path, resolve_projects: bool) -> CatalogProjectContext<'_> {
        CatalogProjectContext {
            resolve_projects,
            data_dir: root,
            windows_file_urls: false,
        }
    }

    fn opencode_message_json(ms: i64) -> Value {
        Value::String(format!(
            "{{\"time\":{{\"created\":{ms}}},\"text\":\"private message\"}}"
        ))
    }

    #[test]
    fn opencode_discovery_override_filter_sort_data_dir_and_scoped_isolation() {
        let root = temp_root("opencode-discovery");
        let data = root.join(".local/share/opencode");
        std::fs::create_dir_all(&data).unwrap();
        for name in [
            "opencode.db",
            "opencode-stable.db",
            "opencode-beta.db",
            "opencode.db-wal",
            "opencode.db-shm",
            "opencode.db-journal",
            "opencode-.db",
            "opencode-space space.db",
            "notes.txt",
        ] {
            std::fs::write(data.join(name), "").unwrap();
        }
        let env = HashMap::from([(String::from("HOME"), root.to_string_lossy().into_owned())]);
        let names = discover_opencode_db_paths(&root, &env)
            .into_iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            ["opencode-beta.db", "opencode-stable.db", "opencode.db"]
        );

        let custom = root.join("custom.sqlite");
        std::fs::write(&custom, "").unwrap();
        let override_env = HashMap::from([
            (
                String::from("OPENCODE_DB"),
                format!("  {}  ", custom.display()),
            ),
            (String::from("HOME"), root.to_string_lossy().into_owned()),
        ]);
        assert_eq!(discover_opencode_db_paths(&root, &override_env), [custom]);
        let whitespace_override = HashMap::from([
            (String::from("OPENCODE_DB"), String::from("   ")),
            (String::from("HOME"), root.to_string_lossy().into_owned()),
        ]);
        assert_eq!(
            discover_opencode_db_paths(&root, &whitespace_override).len(),
            3
        );

        let xdg = root.join("xdg");
        std::fs::create_dir_all(xdg.join("opencode")).unwrap();
        std::fs::write(xdg.join("opencode/opencode-xdg.db"), "").unwrap();
        let xdg_env = HashMap::from([
            (
                String::from("HOME"),
                root.join("wrong-home").to_string_lossy().into_owned(),
            ),
            (
                String::from("XDG_DATA_HOME"),
                xdg.to_string_lossy().into_owned(),
            ),
        ]);
        assert_eq!(
            discover_opencode_db_paths(&root, &xdg_env),
            [xdg.join("opencode/opencode-xdg.db")]
        );

        let scoped_home = root.join("wsl-home");
        let scoped_data = scoped_home.join(".local/share/opencode");
        std::fs::create_dir_all(&scoped_data).unwrap();
        std::fs::write(scoped_data.join("opencode-scoped.db"), "").unwrap();
        let scoped = discover_opencode_db_paths_with_scope(&scoped_home, &override_env, false);
        assert_eq!(scoped, [scoped_data.join("opencode-scoped.db")]);
    }

    #[test]
    fn opencode_shapes_multidb_first_hit_and_unreadable_candidates_follow_js() {
        let root = temp_root("opencode-shapes");
        let malformed = root.join("malformed.db");
        std::fs::write(&malformed, b"not a sqlite database").unwrap();
        let current = root.join("current.db");
        write_opencode_db(
            &current,
            true,
            &[vec![
                Value::from("s"),
                Value::from("Current"),
                Value::from("/repo/current"),
                Value::from(1000),
                Value::from(999_999),
            ]],
            &[vec![
                Value::from("m"),
                Value::from("s"),
                Value::from("user"),
                Value::from(0),
                Value::from(1000),
                Value::from(1000),
                opencode_message_json(4000),
            ]],
        );
        let db = Connection::open(&current).unwrap();
        db.execute_batch(
            "CREATE TABLE session (id, title, directory, time_created, time_updated);\
             CREATE TABLE message (id, session_id, time_created, time_updated, data);\
             INSERT INTO session VALUES ('s','Legacy','/repo/legacy',1000,999999);\
             INSERT INTO message VALUES ('lm','s',1000,1000,'{\"time\":{\"created\":5000}}');",
        )
        .unwrap();
        drop(db);
        let second = root.join("second.db");
        write_opencode_db(
            &second,
            true,
            &[
                vec![
                    Value::from("s"),
                    Value::from("Second"),
                    Value::from("/repo/second"),
                    Value::from(1000),
                    Value::from(1000),
                ],
                vec![
                    Value::from("only-second"),
                    Value::from("Only second"),
                    Value::from("/repo/only-second"),
                    Value::from(2000),
                    Value::from(2000),
                ],
            ],
            &[],
        );
        let empty_schema = root.join("empty-schema.db");
        write_opencode_db(&empty_schema, true, &[], &[]);
        let paths = vec![
            root.join("missing.db"),
            malformed,
            empty_schema,
            current,
            second,
        ];
        let meta =
            read_opencode_session_meta(&opencode_ids(&["s", "only-second", "missing"]), &paths);
        assert_eq!(meta["s"].title, "Current");
        assert_eq!(meta["s"].last_used_at, "1970-01-01T00:00:04.000Z");
        assert_eq!(meta["only-second"].title, "Only second");
        assert!(!meta.contains_key("missing"));

        let legacy = root.join("legacy.db");
        write_opencode_db(
            &legacy,
            false,
            &[vec![
                Value::from("legacy"),
                Value::from("Legacy shape"),
                Value::from("/repo/legacy-shape"),
                Value::from(1000),
                Value::from(999_999),
            ]],
            &[vec![
                Value::from("m"),
                Value::from("legacy"),
                Value::from(1000),
                Value::from(1000),
                opencode_message_json(3000),
            ]],
        );
        let meta = read_opencode_session_meta(&opencode_ids(&["legacy"]), &[legacy]);
        assert_eq!(meta["legacy"].title, "Legacy shape");
        assert_eq!(meta["legacy"].last_used_at, "1970-01-01T00:00:03.000Z");
    }

    /// Every scenario and expected value below comes from running the real JS
    /// `readSessionMeta` over the same databases: the newest conversation
    /// boundary decides the turn, v2 orders by durable `seq`, a completed
    /// compaction is no boundary, and a legacy store never guesses.
    #[test]
    fn opencode_turn_boundary_follows_the_js_adapter_for_v2_and_legacy_stores() {
        let v2_sessions: [&str; 11] = [
            "v2-assistant-stop",
            "v2-assistant-tools",
            "v2-assistant-nofinish",
            "v2-assistant-length",
            "v2-user-last",
            "v2-idle-after-tools",
            "v2-compaction-running",
            "v2-compaction-done",
            "v2-setting-ignored",
            "v2-seq-beats-clock",
            "v2-no-messages",
        ];
        let v2_messages: &[(&str, &str, i64, i64, &str)] = &[
            (
                "v2-assistant-stop",
                "user",
                0,
                2001,
                r#"{"time":{"created":2001}}"#,
            ),
            (
                "v2-assistant-stop",
                "assistant",
                1,
                2002,
                r#"{"time":{"created":2002},"finish":"stop"}"#,
            ),
            (
                "v2-assistant-tools",
                "user",
                0,
                2003,
                r#"{"time":{"created":2003}}"#,
            ),
            (
                "v2-assistant-tools",
                "assistant",
                1,
                2004,
                r#"{"time":{"created":2004},"finish":"tool-calls"}"#,
            ),
            (
                "v2-assistant-nofinish",
                "user",
                0,
                2005,
                r#"{"time":{"created":2005}}"#,
            ),
            (
                "v2-assistant-nofinish",
                "assistant",
                1,
                2006,
                r#"{"time":{"created":2006}}"#,
            ),
            (
                "v2-assistant-length",
                "assistant",
                0,
                2007,
                r#"{"time":{"created":2007},"finish":"length"}"#,
            ),
            (
                "v2-user-last",
                "assistant",
                0,
                2008,
                r#"{"time":{"created":2008},"finish":"stop"}"#,
            ),
            (
                "v2-user-last",
                "user",
                1,
                2009,
                r#"{"time":{"created":2009}}"#,
            ),
            (
                "v2-idle-after-tools",
                "assistant",
                0,
                2010,
                r#"{"time":{"created":2010},"finish":"tool-calls"}"#,
            ),
            (
                "v2-idle-after-tools",
                "idle",
                1,
                2011,
                r#"{"time":{"created":2011}}"#,
            ),
            (
                "v2-compaction-running",
                "assistant",
                0,
                2012,
                r#"{"time":{"created":2012},"finish":"stop"}"#,
            ),
            (
                "v2-compaction-running",
                "compaction",
                1,
                2013,
                r#"{"time":{"created":2013},"status":"running"}"#,
            ),
            (
                "v2-compaction-done",
                "assistant",
                0,
                2014,
                r#"{"time":{"created":2014},"finish":"stop"}"#,
            ),
            (
                "v2-compaction-done",
                "compaction",
                1,
                2015,
                r#"{"time":{"created":2015},"status":"completed"}"#,
            ),
            (
                "v2-setting-ignored",
                "assistant",
                0,
                2016,
                r#"{"time":{"created":2016},"finish":"stop"}"#,
            ),
            (
                "v2-setting-ignored",
                "model-switched",
                1,
                2017,
                r#"{"time":{"created":2017}}"#,
            ),
            (
                "v2-seq-beats-clock",
                "assistant",
                5,
                2018,
                r#"{"time":{"created":2018},"finish":"stop"}"#,
            ),
            (
                "v2-seq-beats-clock",
                "user",
                2,
                2019,
                r#"{"time":{"created":2019}}"#,
            ),
        ];
        let v1_sessions: [&str; 6] = [
            "v1-assistant-stop",
            "v1-assistant-tools",
            "v1-assistant-nofinish",
            "v1-user-last",
            "v1-unknown-role",
            "v1-compaction-role",
        ];
        let v1_messages: &[(&str, i64, &str)] = &[
            (
                "v1-assistant-stop",
                1,
                r#"{"time":{"created":1},"role":"user"}"#,
            ),
            (
                "v1-assistant-stop",
                2,
                r#"{"time":{"created":2},"role":"assistant","finish":"stop"}"#,
            ),
            (
                "v1-assistant-tools",
                1,
                r#"{"time":{"created":1},"role":"user"}"#,
            ),
            (
                "v1-assistant-tools",
                2,
                r#"{"time":{"created":2},"role":"assistant","finish":"tool-calls"}"#,
            ),
            (
                "v1-assistant-nofinish",
                1,
                r#"{"time":{"created":1},"role":"user"}"#,
            ),
            (
                "v1-assistant-nofinish",
                2,
                r#"{"time":{"created":2},"role":"assistant"}"#,
            ),
            (
                "v1-user-last",
                1,
                r#"{"time":{"created":1},"role":"assistant","finish":"stop"}"#,
            ),
            ("v1-user-last", 2, r#"{"time":{"created":2},"role":"user"}"#),
            (
                "v1-unknown-role",
                1,
                r#"{"time":{"created":1},"role":"assistant","finish":"stop"}"#,
            ),
            (
                "v1-unknown-role",
                2,
                r#"{"time":{"created":2},"role":"system"}"#,
            ),
            (
                "v1-compaction-role",
                1,
                r#"{"time":{"created":1},"role":"assistant","finish":"stop"}"#,
            ),
            (
                "v1-compaction-role",
                2,
                r#"{"time":{"created":2},"role":"compaction"}"#,
            ),
        ];
        let v2_expected: &[(&str, Option<bool>)] = &[
            ("v2-assistant-stop", Some(true)),
            ("v2-assistant-tools", Some(false)),
            ("v2-assistant-nofinish", Some(false)),
            ("v2-assistant-length", Some(true)),
            ("v2-user-last", Some(false)),
            ("v2-idle-after-tools", Some(true)),
            ("v2-compaction-running", Some(false)),
            ("v2-compaction-done", Some(true)),
            ("v2-setting-ignored", Some(true)),
            ("v2-seq-beats-clock", Some(true)),
            ("v2-no-messages", None),
        ];
        let v1_expected: &[(&str, Option<bool>)] = &[
            ("v1-assistant-stop", Some(true)),
            ("v1-assistant-tools", Some(false)),
            ("v1-assistant-nofinish", None),
            ("v1-user-last", Some(false)),
            ("v1-unknown-role", None),
            ("v1-compaction-role", None),
        ];

        let root = temp_root("opencode-turn-boundary");
        let session_row = |id: &str| {
            vec![
                Value::from(id),
                Value::from("t"),
                Value::from(""),
                Value::from(1000),
                Value::from(1000),
            ]
        };
        let v2_file = root.join("v2.db");
        write_opencode_db(
            &v2_file,
            true,
            &v2_sessions
                .iter()
                .map(|id| session_row(id))
                .collect::<Vec<_>>(),
            &v2_messages
                .iter()
                .enumerate()
                .map(|(index, (session, kind, seq, created, data))| {
                    vec![
                        Value::from(format!("m{index}")),
                        Value::from(*session),
                        Value::from(*kind),
                        Value::from(*seq),
                        Value::from(*created),
                        Value::from(*created),
                        Value::from(*data),
                    ]
                })
                .collect::<Vec<_>>(),
        );
        let v1_file = root.join("v1.db");
        write_opencode_db(
            &v1_file,
            false,
            &v1_sessions
                .iter()
                .map(|id| session_row(id))
                .collect::<Vec<_>>(),
            &v1_messages
                .iter()
                .enumerate()
                .map(|(index, (session, created, data))| {
                    vec![
                        Value::from(format!("m{index}")),
                        Value::from(*session),
                        Value::from(*created),
                        Value::from(*created),
                        Value::from(*data),
                    ]
                })
                .collect::<Vec<_>>(),
        );
        for (file, sessions, expected) in [
            (&v2_file, &v2_sessions[..], v2_expected),
            (&v1_file, &v1_sessions[..], v1_expected),
        ] {
            let meta =
                read_opencode_session_meta(&opencode_ids(sessions), std::slice::from_ref(file));
            for (session, want) in expected {
                assert_eq!(
                    meta[*session].turn_ended,
                    *want,
                    "{session} in {}",
                    file.display()
                );
            }
        }
    }

    #[test]
    fn opencode_message_activity_json_fallback_settings_exclusion_and_no_messages() {
        let root = temp_root("opencode-activity");
        let file = root.join("opencode.db");
        write_opencode_db(
            &file,
            true,
            &[
                vec![
                    Value::from("s"),
                    Value::from("Activity"),
                    Value::from(""),
                    Value::from(1000),
                    Value::from(999_999),
                ],
                vec![
                    Value::from("empty"),
                    Value::from("Empty"),
                    Value::from(""),
                    Value::from(2000),
                    Value::from(999_999),
                ],
            ],
            &[
                vec![
                    Value::from("json"),
                    Value::from("s"),
                    Value::from("user"),
                    Value::from(0),
                    Value::from(1000),
                    Value::from(1000),
                    opencode_message_json(3000),
                ],
                vec![
                    Value::from("column"),
                    Value::from("s"),
                    Value::from("assistant"),
                    Value::from(1),
                    Value::from(4000),
                    Value::from(4000),
                    Value::from("not json"),
                ],
                vec![
                    Value::from("setting"),
                    Value::from("s"),
                    Value::from("model-switched"),
                    Value::from(2),
                    Value::from(9000),
                    Value::from(9000),
                    opencode_message_json(9000),
                ],
                vec![
                    Value::from("agent-setting"),
                    Value::from("s"),
                    Value::from("agent-switched"),
                    Value::from(3),
                    Value::from(9500),
                    Value::from(9500),
                    opencode_message_json(9500),
                ],
                vec![
                    Value::from("location-setting"),
                    Value::from("s"),
                    Value::from("location-switched"),
                    Value::from(4),
                    Value::from(9900),
                    Value::from(9900),
                    opencode_message_json(9900),
                ],
            ],
        );
        let meta =
            read_opencode_session_meta(&opencode_ids(&["s", "empty"]), std::slice::from_ref(&file));
        assert_eq!(meta["s"].last_used_at, "1970-01-01T00:00:04.000Z");
        assert_eq!(meta["empty"].last_used_at, "1970-01-01T00:00:02.000Z");

        let db = Connection::open(&file).unwrap();
        db.execute("ALTER TABLE session_message DROP COLUMN type", [])
            .unwrap();
        drop(db);
        let meta = read_opencode_session_meta(&opencode_ids(&["s"]), &[file]);
        assert_eq!(meta["s"].last_used_at, "1970-01-01T00:00:01.000Z");
    }

    #[test]
    fn opencode_title_is_trim_only_and_sqlite_scalars_follow_node_conversion() {
        let root = temp_root("opencode-title-scalars");
        let file = root.join("opencode.db");
        let rows = [
            ("text", Value::from("\u{feff}  keep   inner\tspaces \u{a0}")),
            ("empty", Value::from("   ")),
            ("null", Value::Null),
            ("number", Value::from(42)),
            ("zero", Value::from(0)),
            ("real", Value::from(1.5)),
            ("blob", Value::Array(vec![Value::from(65), Value::from(66)])),
            ("long", Value::from("x".repeat(120))),
        ];
        let sessions = rows
            .iter()
            .map(|(id, title)| {
                vec![
                    Value::from(*id),
                    title.clone(),
                    Value::from(""),
                    Value::from(1000),
                    Value::from(1000),
                ]
            })
            .collect::<Vec<_>>();
        write_opencode_db(&file, true, &sessions, &[]);
        let meta = read_opencode_session_meta(
            &opencode_ids(&[
                "text", "empty", "null", "number", "zero", "real", "blob", "long",
            ]),
            &[file],
        );
        assert_eq!(meta["text"].title, "keep   inner\tspaces");
        assert_eq!(meta["empty"].title, "");
        assert_eq!(meta["null"].title, "");
        assert_eq!(meta["number"].title, "42");
        assert_eq!(meta["zero"].title, "");
        assert_eq!(meta["real"].title, "1.5");
        assert_eq!(meta["blob"].title, "65,66");
        assert_eq!(meta["long"].title.len(), 120);

        let out_of_range = root.join("out-of-range.db");
        write_opencode_db(
            &out_of_range,
            true,
            &[vec![
                Value::from("bad"),
                Value::from(9_007_199_254_740_992i64),
                Value::from(""),
                Value::from(1000),
                Value::from(1000),
            ]],
            &[],
        );
        assert!(read_opencode_session_meta(&opencode_ids(&["bad"]), &[out_of_range]).is_empty());
    }

    #[test]
    fn opencode_project_resolution_worktree_disabled_and_scan_priority() {
        let root = temp_root("opencode-project");
        let repo = root.join("repo");
        let git_dir = repo.join(".git/worktrees/wt");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(git_dir.join("commondir"), "../..").unwrap();
        let worktree = root.join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}", git_dir.display()),
        )
        .unwrap();
        let file = root.join("opencode.db");
        write_opencode_db(
            &file,
            true,
            &[vec![
                Value::from("s"),
                Value::from("Project"),
                Value::from(worktree.to_string_lossy().into_owned()),
                Value::from(1000),
                Value::from(1000),
            ]],
            &[],
        );
        let ids = opencode_ids(&["s"]);
        let enabled = resolve_opencode_titles_for_paths(
            &ids,
            std::slice::from_ref(&file),
            opencode_project_context(&root, true),
        );
        let expected = crate::sessionmeta::project_identity(repo.to_str().unwrap(), &root);
        assert_eq!(
            enabled["s"].project.as_ref().map(|(id, _)| id.as_str()),
            expected["projectId"].as_str()
        );
        assert_eq!(
            enabled["s"]
                .project
                .as_ref()
                .map(|(_, label)| label.as_str()),
            Some("repo")
        );
        let disabled = resolve_opencode_titles_for_paths(
            &ids,
            std::slice::from_ref(&file),
            opencode_project_context(&root, false),
        );
        assert!(disabled["s"].project.is_none());

        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions":{"opencode:s":{
                "client":"opencode","sessionId":"s","totalTokens":1,
                "projectId":"scan-native","projectLabel":"Scan","title":"Scan title"
            }}}),
        );
        let mut state = SessionTitleState::default();
        let env = HashMap::from([(
            String::from("OPENCODE_DB"),
            file.to_string_lossy().into_owned(),
        )]);
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut SessionTitleCache::default(),
            opencode_project_context(&root, true),
        );
        let row = &periods["today"]["sessions"]["opencode:s"];
        assert_eq!(row["projectId"], "scan-native");
        assert_eq!(row["projectLabel"], "Scan");
        assert_eq!(row["title"], "Project");
    }

    #[test]
    fn opencode_answer_absence_preserves_fields_and_scan_reconcile_uses_early_late() {
        let root = temp_root("opencode-answer-absence");
        let blank = root.join("blank.db");
        write_opencode_db(
            &blank,
            true,
            &[vec![
                Value::from("s"),
                Value::from(""),
                Value::from(""),
                Value::Null,
                Value::from(999_999),
            ]],
            &[],
        );
        let evidence = root.join("evidence.db");
        write_opencode_db(
            &evidence,
            true,
            &[vec![
                Value::from("s"),
                Value::from("Later db must not win"),
                Value::from(""),
                Value::from(1000),
                Value::from(1000),
            ]],
            &[],
        );
        let resolved = resolve_opencode_titles_for_paths(
            &opencode_ids(&["s"]),
            &[blank, evidence],
            opencode_project_context(&root, true),
        );
        assert!(
            !resolved.contains_key("s"),
            "the first row hit blocks later databases even when it supplies no answer"
        );

        let file = root.join("timestamps.db");
        write_opencode_db(
            &file,
            true,
            &[vec![
                Value::from("s"),
                Value::from(""),
                Value::from(""),
                Value::from(2000),
                Value::from(999_999),
            ]],
            &[vec![
                Value::from("m"),
                Value::from("s"),
                Value::from("user"),
                Value::from(0),
                Value::from(3000),
                Value::from(3000),
                opencode_message_json(3000),
            ]],
        );
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions":{"opencode:s":{
                "client":"opencode","sessionId":"s","totalTokens":1,"title":"Existing title",
                "startedAt":"1970-01-01T00:00:01.000Z","lastUsedAt":"1970-01-01T00:00:02.500Z",
                "turnEnded":true,"contextTokens":7,"contextWindow":8
            }}}),
        );
        let mut state = SessionTitleState::default();
        let env = HashMap::from([(
            String::from("OPENCODE_DB"),
            file.to_string_lossy().into_owned(),
        )]);
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut SessionTitleCache::default(),
            opencode_project_context(&root, true),
        );
        let row = &periods["today"]["sessions"]["opencode:s"];
        assert_eq!(
            row["title"], "Existing title",
            "an absent title is not a clear"
        );
        assert_eq!(row["startedAt"], "1970-01-01T00:00:01.000Z");
        assert_eq!(row["lastUsedAt"], "1970-01-01T00:00:03.000Z");
        // The newest boundary message is a user prompt, so the turn is open and
        // replaces the row's stale `true` (JS `readSessionMeta` answers false).
        assert_eq!(row["turnEnded"], false);
        assert_eq!(row["contextTokens"], 7);
        assert_eq!(row["contextWindow"], 8);
    }

    fn write_grok_summary(
        home: &Path,
        workspace: &str,
        session_id: &str,
        summary: Value,
    ) -> PathBuf {
        let dir = home.join(".grok/sessions").join(workspace).join(session_id);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("summary.json");
        std::fs::write(&path, serde_json::to_string(&summary).unwrap()).unwrap();
        path
    }

    fn grok_test_ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| String::from(*id)).collect()
    }

    fn grok_test_project_context(root: &Path, resolve_projects: bool) -> CatalogProjectContext<'_> {
        CatalogProjectContext {
            resolve_projects,
            data_dir: root,
            windows_file_urls: false,
        }
    }

    fn apply_grok_rows_with_env(
        root: &Path,
        env: &HashMap<String, String>,
        state: &mut SessionTitleState,
        today: Value,
    ) -> Value {
        let mut periods = Map::new();
        periods.insert(String::from("today"), today);
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            root,
            env,
            state,
            true,
            &mut SessionTitleCache::default(),
            grok_test_project_context(root, true),
        );
        periods.shift_remove("today").unwrap()
    }

    #[test]
    fn grok_roots_env_scoped_extra_and_scan_path_shapes_follow_js() {
        let root = temp_root("grok-roots");
        write_grok_summary(
            &root,
            "%2Fwork",
            "default",
            serde_json::json!({
                "info":{"id":"default","cwd":"/work"},"generated_title":"Default root"
            }),
        );
        let ids = grok_test_ids(&["default"]);
        let env = HashMap::new();
        assert_eq!(
            resolve_grok_titles(&ids, &root, &env, grok_test_project_context(&root, true))["default"]
                .title
                .as_deref(),
            Some("Default root")
        );

        let custom = temp_root("grok-custom-home");
        write_grok_summary(
            &custom,
            "%2Fwork",
            "custom",
            serde_json::json!({
                "info":{"id":"custom","cwd":"/work"},"generated_title":"GROK_HOME"
            }),
        );
        let env = HashMap::from([(
            String::from("GROK_HOME"),
            custom.join(".grok").to_string_lossy().into_owned(),
        )]);
        let resolved = resolve_grok_titles(
            &grok_test_ids(&["default", "custom"]),
            &root,
            &env,
            grok_test_project_context(&root, true),
        );
        assert!(!resolved.contains_key("default"));
        assert_eq!(resolved["custom"].title.as_deref(), Some("GROK_HOME"));

        let extra = temp_root("grok-extra-home");
        write_grok_summary(
            &extra,
            "%2Fwork",
            "extra",
            serde_json::json!({
                "info":{"id":"extra","cwd":"/work"},"generated_title":"Extra root"
            }),
        );
        let grok_home = extra.join(".grok");
        let nested = grok_home.join("sessions/%2Fwork/extra");
        for scan_path in [grok_home.clone(), grok_home.join("sessions"), nested] {
            let env = HashMap::from([(
                String::from("TOKSCALE_EXTRA_DIRS"),
                format!("claude:/irrelevant,grok:{}", scan_path.display()),
            )]);
            let resolved = resolve_grok_titles(
                &grok_test_ids(&["extra"]),
                &root,
                &env,
                grok_test_project_context(&root, true),
            );
            assert_eq!(resolved["extra"].title.as_deref(), Some("Extra root"));
        }

        let decoy = temp_root("grok-scoped-decoy");
        write_grok_summary(
            &decoy,
            "%2Fhost",
            "host",
            serde_json::json!({
                "info":{"id":"host","cwd":"/host"},"generated_title":"Host"
            }),
        );
        let scoped_env = HashMap::from([
            (
                String::from("GROK_HOME"),
                decoy.join(".grok").to_string_lossy().into_owned(),
            ),
            (
                String::from("TOKSCALE_EXTRA_DIRS"),
                format!("grok:{}", decoy.join(".grok").display()),
            ),
        ]);
        let scoped = resolve_grok_titles_with_env_roots(
            &grok_test_ids(&["default", "host"]),
            &root,
            &scoped_env,
            grok_test_project_context(&root, true),
            false,
        );
        assert_eq!(scoped["default"].title.as_deref(), Some("Default root"));
        assert!(!scoped.contains_key("host"));
    }

    #[test]
    fn grok_scan_path_below_sessions_prefers_its_own_sessions_directory() {
        let root = temp_root("grok-below-sessions");
        let host = root.join("sessions/alt-host");
        write_grok_summary(
            &host,
            "%2Fwork",
            "nested-home",
            serde_json::json!({
                "info":{"id":"nested-home","cwd":"/work"},"generated_title":"Nested home"
            }),
        );
        let env = HashMap::from([(
            String::from("TOKSCALE_EXTRA_DIRS"),
            format!("grok:{}", host.join(".grok").display()),
        )]);
        let resolved = resolve_grok_titles(
            &grok_test_ids(&["nested-home"]),
            &root,
            &env,
            grok_test_project_context(&root, true),
        );
        assert_eq!(
            resolved["nested-home"].title.as_deref(),
            Some("Nested home")
        );
    }

    #[test]
    fn grok_summary_enumeration_ambiguity_and_id_matching_follow_persisted_candidates() {
        let root = temp_root("grok-enumeration");
        write_grok_summary(
            &root,
            "%2Fwork-a",
            "ambiguous",
            serde_json::json!({
                "info":{"id":"ambiguous"},"generated_title":"First"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork-b",
            "ambiguous",
            serde_json::json!({
                "info":{"id":"ambiguous"},"generated_title":"Second"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork-a",
            "single",
            serde_json::json!({
                "info":{"id":"single"},"generated_title":"Only summary"
            }),
        );
        std::fs::create_dir_all(root.join(".grok/sessions/%2Fwork-b/single")).unwrap();
        write_grok_summary(
            &root,
            "%2Fwork",
            "mismatch",
            serde_json::json!({
                "info":{"id":"other"},"generated_title":"Wrong place"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork",
            "blank-id",
            serde_json::json!({
                "info":{"id":"  "},"generated_title":"Blank accepted"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork",
            "missing-id",
            serde_json::json!({
                "info":{},"generated_title":"Missing accepted"
            }),
        );
        let malformed_dir = root.join(".grok/sessions/%2Fwork/malformed");
        std::fs::create_dir_all(&malformed_dir).unwrap();
        std::fs::write(malformed_dir.join("summary.json"), "{ not json").unwrap();
        let nonobject = root.join(".grok/sessions/%2Fwork/nonobject");
        std::fs::create_dir_all(&nonobject).unwrap();
        std::fs::write(nonobject.join("summary.json"), "[]").unwrap();
        let summary_dir = root.join(".grok/sessions/%2Fwork/not-regular/summary.json");
        std::fs::create_dir_all(&summary_dir).unwrap();
        let linked_session = root.join(".grok/sessions/%2Fwork/linked-summary");
        std::fs::create_dir_all(&linked_session).unwrap();
        let link_target = root.join("target-summary.json");
        std::fs::write(&link_target, "{}").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&link_target, linked_session.join("summary.json")).unwrap();
        let resolved = resolve_grok_titles(
            &grok_test_ids(&[
                "ambiguous",
                "single",
                "mismatch",
                "blank-id",
                "missing-id",
                "malformed",
                "nonobject",
                "not-regular",
                "linked-summary",
            ]),
            &root,
            &HashMap::new(),
            grok_test_project_context(&root, true),
        );
        assert!(!resolved.contains_key("ambiguous"));
        assert_eq!(resolved["single"].title.as_deref(), Some("Only summary"));
        assert!(!resolved.contains_key("mismatch"));
        assert_eq!(
            resolved["blank-id"].title.as_deref(),
            Some("Blank accepted")
        );
        assert_eq!(
            resolved["missing-id"].title.as_deref(),
            Some("Missing accepted")
        );
        assert!(!resolved.contains_key("malformed"));
        assert!(!resolved.contains_key("nonobject"));
        assert!(!resolved.contains_key("not-regular"));
        assert!(!resolved.contains_key("linked-summary"));
    }

    #[test]
    fn grok_title_is_string_only_ecma_whitespace_and_code_point_capped() {
        let root = temp_root("grok-title-clean");
        write_grok_summary(
            &root,
            "%2Fwork",
            "clean",
            serde_json::json!({
                "info":{"id":"clean"},"generated_title":"\u{feff}  帮我\t collapse\u{2028}标题  \u{a0}"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork",
            "nel",
            serde_json::json!({
                "info":{"id":"nel"},"generated_title":"\u{0085}NEL\u{0085}title\u{0085}"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork",
            "nonstring",
            serde_json::json!({
                "info":{"id":"nonstring"},"generated_title":42,"created_at":"2026-09-28T12:35:29Z"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork",
            "long",
            serde_json::json!({
                "info":{"id":"long"},"generated_title":"😀".repeat(97)
            }),
        );
        let resolved = resolve_grok_titles(
            &grok_test_ids(&["clean", "nel", "nonstring", "long"]),
            &root,
            &HashMap::new(),
            grok_test_project_context(&root, true),
        );
        assert_eq!(
            resolved["clean"].title.as_deref(),
            Some("帮我 collapse 标题")
        );
        assert_eq!(
            resolved["nel"].title.as_deref(),
            Some("\u{0085}NEL\u{0085}title\u{0085}")
        );
        assert_eq!(resolved["nonstring"].title, None);
        let long = resolved["long"].title.as_deref().unwrap();
        assert_eq!(long.chars().count(), 96);
        assert_eq!(
            long.chars().filter(|character| *character == '😀').count(),
            95
        );
        assert!(long.ends_with('…'));
    }

    #[test]
    fn grok_timestamps_truncate_nanoseconds_validate_and_fallback_in_order() {
        assert_eq!(
            grok_timestamp(Some(&Value::String(String::from(
                "2026-08-19T07:53:22.948065400Z"
            )))),
            "2026-08-19T07:53:22.948Z"
        );
        assert_eq!(
            grok_timestamp(Some(&Value::String(String::from(
                "2026-08-19T07:53:22.9491Z"
            )))),
            "2026-08-19T07:53:22.949Z"
        );
        for (input, expected) in [
            ("2026-02-30T07:53:22Z", "2026-03-02T07:53:22.000Z"),
            ("2026-08-19T24:00:00Z", "2026-08-20T00:00:00.000Z"),
            ("2026-08-19t07:53:22z", "2026-08-19T07:53:22.000Z"),
            ("2026-08-19T07:53:22+02:30", "2026-08-19T05:23:22.000Z"),
            ("2026-08-19T07:53:22+0230", "2026-08-19T05:23:22.000Z"),
            ("+010000-01-01T00:00:00.000Z", "+010000-01-01T00:00:00.000Z"),
        ] {
            assert_eq!(
                grok_timestamp(Some(&Value::String(String::from(input)))),
                expected,
                "{input}"
            );
        }
        for invalid in [
            "not a date",
            "2026-13-01T07:53:22Z",
            "2026-08-19T25:53:22Z",
            "2026-08-19T07:53:60Z",
            " 2026-08-19T07:53:22Z ",
        ] {
            assert_eq!(
                grok_timestamp(Some(&Value::String(String::from(invalid)))),
                "",
                "{invalid}"
            );
        }

        let root = temp_root("grok-times");
        write_grok_summary(
            &root,
            "%2Fwork",
            "ordered",
            serde_json::json!({
                "info":{"id":"ordered"},
                "created_at":"2026-08-19T07:53:22.948065400Z",
                "updated_at":"2026-08-27T09:00:00.000000000Z",
                "last_active_at":"2026-08-19T07:54:23.084040300Z"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork",
            "updated",
            serde_json::json!({
                "info":{"id":"updated"},"created_at":"2026-08-19T07:53:22Z",
                "updated_at":"2026-08-19T08:00:00Z","last_active_at":"not a date"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fwork",
            "created",
            serde_json::json!({
                "info":{"id":"created"},"created_at":"2026-08-19T07:53:22Z",
                "updated_at":"not a date","last_active_at":42
            }),
        );
        let resolved = resolve_grok_titles(
            &grok_test_ids(&["ordered", "updated", "created"]),
            &root,
            &HashMap::new(),
            grok_test_project_context(&root, true),
        );
        assert_eq!(
            resolved["ordered"].started_at.as_deref(),
            Some("2026-08-19T07:53:22.948Z")
        );
        assert_eq!(
            resolved["ordered"].last_used_at.as_deref(),
            Some("2026-08-19T07:54:23.084Z")
        );
        assert_eq!(
            resolved["updated"].last_used_at.as_deref(),
            Some("2026-08-19T08:00:00.000Z")
        );
        assert_eq!(
            resolved["created"].last_used_at.as_deref(),
            Some("2026-08-19T07:53:22.000Z")
        );
    }

    #[test]
    fn grok_project_source_priority_worktree_fallback_and_projects_switch() {
        let root = temp_root("grok-projects");
        write_grok_summary(
            &root,
            "%2Fwt",
            "source",
            serde_json::json!({
                "info":{"id":"source","cwd":"/fallback/cwd"},
                "source_workspace_dir":"  /workspace/source-repo  ",
                "created_at":"2026-09-28T12:35:29Z"
            }),
        );
        let repo = root.join("repo");
        let worktree = root.join("wt");
        let git_dir = repo.join(".git/worktrees/wt");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(git_dir.join("commondir"), "../..").unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: ../repo/.git/worktrees/wt").unwrap();
        write_grok_summary(
            &root,
            "%2Fwt2",
            "worktree",
            serde_json::json!({
                "info":{"id":"worktree","cwd":worktree.to_string_lossy()},
                "source_workspace_dir":"  ",
                "created_at":"2026-09-28T12:35:29Z"
            }),
        );
        let ids = grok_test_ids(&["source", "worktree"]);
        let resolved = resolve_grok_titles(
            &ids,
            &root,
            &HashMap::new(),
            grok_test_project_context(&root, true),
        );
        let source_identity = crate::sessionmeta::project_identity("/workspace/source-repo", &root);
        assert_eq!(
            resolved["source"]
                .project
                .as_ref()
                .map(|project| project.1.as_str()),
            source_identity["projectLabel"].as_str()
        );
        assert_eq!(
            resolved["worktree"]
                .project
                .as_ref()
                .map(|project| project.1.as_str()),
            Some("repo")
        );
        let disabled = resolve_grok_titles(
            &ids,
            &root,
            &HashMap::new(),
            grok_test_project_context(&root, false),
        );
        assert!(disabled.values().all(|answer| answer.project.is_none()));
    }

    #[test]
    fn grok_application_scan_priority_latest_model_reconcile_absent_fields_and_privacy() {
        let root = temp_root("grok-apply");
        write_grok_summary(
            &root,
            "%2Fprivate",
            "s",
            serde_json::json!({
                "info":{"id":"s","cwd":"/workspace/private-grok"},
                "source_workspace_dir":"/workspace/private-source",
                "created_at":"2026-09-28T12:35:29.829384700Z",
                "last_active_at":"2026-09-28T12:51:40.045452400Z",
                "generated_title":" Grok   Title ",
                "current_model_id":" Grok-Code-Fast-1 "
            }),
        );
        write_grok_summary(
            &root,
            "%2Fprivate",
            "titleonly",
            serde_json::json!({
                "info":{"id":"titleonly"},"generated_title":"Title only"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fprivate",
            "empty",
            serde_json::json!({"info":{"id":"empty"}}),
        );
        write_grok_summary(
            &root,
            "%2Fprivate",
            "longmodel",
            serde_json::json!({
                "info":{"id":"longmodel"},"current_model_id":"x".repeat(257)
            }),
        );
        write_grok_summary(
            &root,
            "%2Fprivate",
            "nonstringmodel",
            serde_json::json!({
                "info":{"id":"nonstringmodel"},"current_model_id":42,
                "created_at":"2026-09-28T12:35:29Z"
            }),
        );
        write_grok_summary(
            &root,
            "%2Fprivate",
            "blankmodel",
            serde_json::json!({
                "info":{"id":"blankmodel"},"current_model_id":"   ",
                "created_at":"2026-09-28T12:35:29Z"
            }),
        );
        let mut state = SessionTitleState::default();
        let today = apply_grok_rows_with_env(
            &root,
            &HashMap::new(),
            &mut state,
            serde_json::json!({"sessions":{
                "grok:s":{"client":"grok","sessionId":"s","title":"Scan title","projectId":"scan-project",
                    "startedAt":"2026-09-28T12:40:00.000Z","lastUsedAt":"2026-09-28T12:50:00.000Z",
                    "totalTokens":7,"costUsd":0.5,"turnEnded":true,"contextTokens":12,"contextWindow":100,
                    "nativeSessions":[{"state":"running"}]},
                "grok:titleonly":{"client":"grok","sessionId":"titleonly","title":"Existing",
                    "projectId":"existing-project","startedAt":"2026-01-01T00:00:00.000Z",
                    "lastUsedAt":"2026-01-02T00:00:00.000Z","latestModel":"existing-model","totalTokens":1},
                "grok:empty":{"client":"grok","sessionId":"empty","title":"Existing","projectId":"existing-project","totalTokens":1},
                "grok:longmodel":{"client":"grok","sessionId":"longmodel","totalTokens":1},
                "grok:nonstringmodel":{"client":"grok","sessionId":"nonstringmodel","latestModel":"existing-nonstring","totalTokens":1},
                "grok:blankmodel":{"client":"grok","sessionId":"blankmodel","latestModel":"existing-blank","totalTokens":1}
            }}),
        );
        let sessions = &today["sessions"];
        let row = &sessions["grok:s"];
        assert_eq!(row["title"], "Grok Title");
        assert_eq!(row["latestModel"], "grok-code-fast-1");
        assert_eq!(
            row["projectId"], "scan-project",
            "scan-native project keeps priority"
        );
        assert_eq!(row["startedAt"], "2026-09-28T12:35:29.829Z");
        assert_eq!(row["lastUsedAt"], "2026-09-28T12:51:40.045Z");
        assert_eq!(row["totalTokens"], 7);
        assert_eq!(row["costUsd"], 0.5);
        assert_eq!(row["turnEnded"], true);
        assert_eq!(row["contextTokens"], 12);
        assert_eq!(row["contextWindow"], 100);
        assert!(row.get("nativeSessions").is_some());

        let titleonly = &sessions["grok:titleonly"];
        assert_eq!(titleonly["title"], "Title only");
        assert_eq!(titleonly["projectId"], "existing-project");
        assert_eq!(titleonly["startedAt"], "2026-01-01T00:00:00.000Z");
        assert_eq!(titleonly["lastUsedAt"], "2026-01-02T00:00:00.000Z");
        assert_eq!(titleonly["latestModel"], "existing-model");
        let empty = &sessions["grok:empty"];
        assert_eq!(empty["title"], "Existing");
        assert_eq!(empty["projectId"], "existing-project");
        assert_eq!(sessions["grok:longmodel"]["latestModel"], Value::Null);
        assert_eq!(
            sessions["grok:nonstringmodel"]["latestModel"],
            "existing-nonstring"
        );
        assert_eq!(sessions["grok:blankmodel"]["latestModel"], "existing-blank");

        let serialized = format!(
            "{}{}",
            serde_json::to_string(&today).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        for private in [
            "/workspace/private-grok",
            "/workspace/private-source",
            ".grok/sessions",
            "summary.json",
        ] {
            assert!(
                !serialized.contains(private),
                "serialized metadata contains {private}"
            );
        }
    }

    fn write_kimi_state(home: &Path, workspace: &str, session: &str, state: Value) {
        let dir = home
            .join(".kimi-code/sessions")
            .join(workspace)
            .join(session);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(&state).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn kimi_roots_discovery_metadata_and_scoped_isolation_follow_js() {
        let root = temp_root("kimi-meta");
        write_kimi_state(
            &root,
            "wd",
            "legacy",
            serde_json::json!({
                "workDir":"/projects/legacy","createdAt":"2000-01-01T00:00:00.000Z",
                "updatedAt":"2000-01-01T01:00:00.000Z","title":"renamed\nby hand","isCustomTitle":true
            }),
        );
        write_kimi_state(
            &root,
            "wd",
            "v2",
            serde_json::json!({
                "cwd":"/projects/v2","workDir":"/projects/old","createdAt":946711251201.0,
                "updatedAt":946711269024.0,"titleKind":"generated","title":"  Generated   Title  "
            }),
        );
        write_kimi_state(
            &root,
            "wd",
            "replaceable",
            serde_json::json!({
                "cwd":"/projects/x","titleKind":"replaceable","title":"prompt text","createdAt":1
            }),
        );
        write_kimi_state(
            &root,
            "wd",
            "badtime",
            serde_json::json!({
                "cwd":"/projects/x","createdAt":1e16,"updatedAt":0,"titleKind":"generated","title":"still resolved"
            }),
        );
        let env = HashMap::new();
        let ids = grok_test_ids(&["legacy", "v2", "replaceable", "badtime"]);
        let answers = resolve_kimi_titles_with_env_roots(
            &ids,
            &root,
            &env,
            grok_test_project_context(&root, true),
            true,
            "linux",
        );
        assert_eq!(answers["legacy"].title.as_deref(), Some("renamed by hand"));
        assert_eq!(
            answers["legacy"].started_at.as_deref(),
            Some("2000-01-01T00:00:00.000Z")
        );
        assert_eq!(
            answers["legacy"].last_used_at.as_deref(),
            Some("2000-01-01T01:00:00.000Z")
        );
        assert_eq!(answers["v2"].title.as_deref(), Some("Generated Title"));
        assert_eq!(
            answers["v2"].started_at.as_deref(),
            Some("2000-01-01T07:20:51.201Z")
        );
        assert_eq!(
            answers["v2"].last_used_at.as_deref(),
            Some("2000-01-01T07:21:09.024Z")
        );
        assert_eq!(answers["replaceable"].title, None);
        assert_eq!(answers["badtime"].title.as_deref(), Some("still resolved"));
        assert_eq!(answers["badtime"].started_at, None);
        assert_eq!(answers["badtime"].last_used_at, None);

        let custom = temp_root("kimi-custom-root");
        write_kimi_state(
            &custom,
            "wd",
            "customroot",
            serde_json::json!({"workDir":"/p","titleKind":"custom","title":"Custom root"}),
        );
        let env = HashMap::from([(
            String::from("KIMI_CODE_HOME"),
            custom.join(".kimi-code").to_string_lossy().into_owned(),
        )]);
        let host = resolve_kimi_titles_with_env_roots(
            &grok_test_ids(&["customroot", "legacy"]),
            &root,
            &env,
            grok_test_project_context(&root, true),
            true,
            "linux",
        );
        assert!(host.contains_key("customroot") && !host.contains_key("legacy"));
        let scoped = resolve_kimi_titles_with_env_roots(
            &grok_test_ids(&["customroot", "legacy"]),
            &root,
            &env,
            grok_test_project_context(&root, true),
            false,
            "linux",
        );
        assert!(scoped.contains_key("legacy") && !scoped.contains_key("customroot"));

        let share = temp_root("kimi-share");
        std::fs::create_dir_all(share.join("kimi-desktop")).unwrap();
        std::fs::write(
            share.join("kimi-desktop/daimon-storage.json"),
            serde_json::json!({"shareDir":share.join("relocated").to_string_lossy()}).to_string(),
        )
        .unwrap();
        let roots = kimi_work_sessions_roots(
            &root,
            "win32",
            &HashMap::from([(
                String::from("APPDATA"),
                share.to_string_lossy().into_owned(),
            )]),
            true,
        );
        assert_eq!(
            roots[1],
            share.join("relocated/daimon/runtime/kimi-code/home/sessions")
        );
        assert!(kimi_work_sessions_roots(&root, "linux", &HashMap::new(), true).is_empty());
        assert_eq!(
            kimi_work_sessions_roots(&root, "darwin", &HashMap::new(), true).len(),
            1
        );
    }

    #[test]
    fn kimi_application_reconcile_absent_fields_scan_priority_and_privacy() {
        let root = temp_root("kimi-apply");
        write_kimi_state(
            &root,
            "wd",
            "s",
            serde_json::json!({
                "cwd":"/workspace/private-kimi","createdAt":1793339729829.0,"updatedAt":1793339700000.0,
                "titleKind":"custom","title":" Kimi   Title "
            }),
        );
        write_kimi_state(
            &root,
            "wd",
            "empty",
            serde_json::json!({"titleKind":"replaceable","title":"prompt"}),
        );
        let mut state = SessionTitleState::default();
        let today = apply_grok_rows_with_env(
            &root,
            &HashMap::new(),
            &mut state,
            serde_json::json!({"sessions":{
                "kimi:s":{"client":"kimi","sessionId":"s","title":"Scan","projectId":"scan-project","startedAt":"2026-10-01T00:00:00.000Z","lastUsedAt":"2027-01-01T00:00:00.000Z","totalTokens":3,"costUsd":0.1,"turnEnded":true,"contextTokens":2,"contextWindow":9,"nativeSessions":[{"state":"running"}]},
                "kimi:empty":{"client":"kimi","sessionId":"empty","title":"Existing","projectId":"existing","totalTokens":1}
            }}),
        );
        let row = &today["sessions"]["kimi:s"];
        assert_eq!(row["title"], "Kimi Title");
        assert_eq!(row["projectId"], "scan-project");
        assert_eq!(row["startedAt"], "2026-10-01T00:00:00.000Z");
        assert_eq!(row["lastUsedAt"], "2027-01-01T00:00:00.000Z");
        assert_eq!(row["totalTokens"], 3);
        assert_eq!(row["turnEnded"], true);
        assert_eq!(row["contextTokens"], 2);
        assert!(row.get("nativeSessions").is_some());
        assert_eq!(today["sessions"]["kimi:empty"]["title"], "Existing");
        assert_eq!(today["sessions"]["kimi:empty"]["projectId"], "existing");
        let serialized = format!(
            "{}{}",
            serde_json::to_string(&today).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        assert!(!serialized.contains("/workspace/private-kimi"));
        assert!(!serialized.contains("state.json"));
        assert!(!serialized.contains(".kimi-code"));
    }

    fn write_dsh_transcript(
        home: &Path,
        session_id: &str,
        bytes: &[u8],
        versioned: bool,
    ) -> PathBuf {
        let dir = home.join(".dsh/sessions/project").join(session_id);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(if versioned {
            "session.v3.jsonl"
        } else {
            "session.jsonl"
        });
        std::fs::write(&file, bytes).unwrap();
        file
    }

    fn dsh_transcript_bytes(
        session_id: &str,
        created_at: i64,
        cwd: Option<&str>,
        events: &[serde_json::Value],
    ) -> Vec<u8> {
        let mut header =
            serde_json::json!({"type":"session","id":session_id,"createdAt":created_at});
        if let Some(cwd) = cwd {
            header["cwd"] = Value::from(cwd);
        }
        let mut text = header.to_string() + "\n";
        for event in events {
            text.push_str(&event.to_string());
            text.push('\n');
        }
        text.into_bytes()
    }

    fn apply_dsh_rows(
        root: &Path,
        state: &mut SessionTitleState,
        title_cache: &mut SessionTitleCache,
        today: Value,
        resolve_projects: bool,
    ) -> Value {
        let mut periods = Map::new();
        periods.insert(String::from("today"), today);
        apply_session_title_metadata_with_cache_and_projects(
            &mut periods,
            root,
            &HashMap::new(),
            state,
            true,
            title_cache,
            CatalogProjectContext {
                resolve_projects,
                data_dir: root,
                windows_file_urls: false,
            },
        );
        periods.shift_remove("today").unwrap()
    }

    /// Scenarios and expected values come from running the real JS
    /// `applySessionMetadata` on the same transcripts (turn boundary and
    /// context folds of `foldDshSessionState`).
    #[test]
    fn dsh_turn_boundary_and_context_folds_match_js() {
        let title = serde_json::json!({"type":"session/title","data":{"title":"T"}});
        let start = serde_json::json!({"type":"turn/start"});
        let end = serde_json::json!({"type":"turn/end"});
        let request_context = |window: Value| serde_json::json!({"type":"request/context","data":{"contextWindow":window}});
        let usage = |input: Value, output: Value| serde_json::json!({"type":"x","data":{"chunk":{"type":"usage","usage":{"inputTokens":input,"outputTokens":output}}}});
        let stale = serde_json::json!({"turnEnded":true,"contextTokens":2,"contextWindow":9});
        type Case<'a> = (&'a str, Vec<Value>, Value, Option<bool>, (f64, f64));
        let cases: Vec<Case> = vec![
            (
                "no boundary clears a stale true",
                vec![title.clone()],
                stale.clone(),
                None,
                (0.0, 0.0),
            ),
            (
                "start then end",
                vec![start.clone(), end.clone()],
                serde_json::json!({}),
                Some(true),
                (0.0, 0.0),
            ),
            (
                "end then start reopens",
                vec![end.clone(), start.clone()],
                serde_json::json!({"turnEnded":true}),
                Some(false),
                (0.0, 0.0),
            ),
            (
                "only start",
                vec![start.clone()],
                serde_json::json!({}),
                Some(false),
                (0.0, 0.0),
            ),
            (
                "usage folds to the pair",
                vec![
                    request_context(serde_json::json!(1000)),
                    usage(serde_json::json!(100), serde_json::json!(50)),
                ],
                stale.clone(),
                None,
                (150.0, 1000.0),
            ),
            (
                "zero usage keeps the reading",
                vec![
                    request_context(serde_json::json!(1000)),
                    usage(serde_json::json!(100), serde_json::json!(50)),
                    usage(serde_json::json!(0), serde_json::json!(0)),
                ],
                serde_json::json!({}),
                None,
                (150.0, 1000.0),
            ),
            (
                "request context clears occupancy",
                vec![
                    request_context(serde_json::json!(1000)),
                    usage(serde_json::json!(100), serde_json::json!(50)),
                    request_context(serde_json::json!(2000)),
                ],
                stale.clone(),
                None,
                (0.0, 0.0),
            ),
            (
                "no context events zeroes a stale pair",
                vec![title.clone()],
                stale.clone(),
                None,
                (0.0, 0.0),
            ),
            (
                "string and fractional counts round per term",
                vec![
                    request_context(serde_json::json!("1000")),
                    usage(serde_json::json!("7"), serde_json::json!(3.6)),
                ],
                serde_json::json!({}),
                None,
                (11.0, 1000.0),
            ),
        ];
        for (label, events, row, turn_ended, (tokens, window)) in cases {
            let root = temp_root(&format!("dsh-fold-{}", label.replace(' ', "-")));
            write_dsh_transcript(
                &root,
                "s",
                &dsh_transcript_bytes("s", 1750000000000, None, &events),
                false,
            );
            let mut sessions = serde_json::json!({"client":"dsh","sessionId":"s","totalTokens":3});
            for (key, value) in row.as_object().unwrap() {
                sessions[key] = value.clone();
            }
            let today = apply_dsh_rows(
                &root,
                &mut SessionTitleState::default(),
                &mut SessionTitleCache::default(),
                serde_json::json!({"sessions":{"dsh:s":sessions}}),
                true,
            );
            let out = &today["sessions"]["dsh:s"];
            assert_eq!(
                out.get("turnEnded").and_then(Value::as_bool),
                turn_ended,
                "{label}: turnEnded"
            );
            assert_eq!(
                out["contextTokens"].as_f64(),
                Some(tokens),
                "{label}: contextTokens"
            );
            assert_eq!(
                out["contextWindow"].as_f64(),
                Some(window),
                "{label}: contextWindow"
            );
        }
    }

    /// Fixture and expectations come from running the real JS
    /// `applySessionMetadata` with a decoy `CLAUDE_CONFIG_DIR`/`OPENCODE_DB`:
    /// a scoped (WSL) home reads only its own defaults, a host home follows the
    /// env roots.
    #[test]
    fn scoped_home_ignores_env_roots_while_host_home_follows_them() {
        let root = temp_root("scoped-home");
        let home = root.join("home");
        let decoy = root.join("decoy");
        let sid = "aaaaaaaa-0000-4000-8000-000000000001";
        let claude_transcript = |cwd: &str, title: &str| {
            format!(
                "{}\n{}\n{}\n",
                serde_json::json!({"type":"user","cwd":cwd,"sessionId":sid}),
                serde_json::json!({"type":"custom-title","customTitle":title}),
                serde_json::json!({"type":"assistant","message":{"stop_reason":"end_turn"},"timestamp":"2026-01-01T00:00:00.000Z"}),
            )
        };
        for (dir, cwd, title) in [
            (
                home.join(".claude/projects/p"),
                "/home-side/ProjHome",
                "Home title",
            ),
            (
                decoy.join("projects/p"),
                "/decoy-side/ProjDecoy",
                "Decoy title",
            ),
        ] {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join(format!("{sid}.jsonl")),
                claude_transcript(cwd, title),
            )
            .unwrap();
        }
        let opencode_db = |path: &Path, title: &str, directory: &str| {
            write_opencode_db(
                path,
                true,
                &[vec![
                    Value::from("oc1"),
                    Value::from(title),
                    Value::from(directory),
                    Value::from(1000),
                    Value::from(1000),
                ]],
                &[vec![
                    Value::from("m1"),
                    Value::from("oc1"),
                    Value::from("assistant"),
                    Value::from(0),
                    Value::from(2000),
                    Value::from(2000),
                    Value::from(r#"{"time":{"created":2000},"finish":"stop"}"#),
                ]],
            );
        };
        opencode_db(
            &home.join(".local/share/opencode/opencode.db"),
            "OC home",
            "/home-side/OcHome",
        );
        let decoy_db = decoy.join("oc/opencode.db");
        opencode_db(&decoy_db, "OC decoy", "/decoy-side/OcDecoy");
        write_dsh_transcript(
            &home,
            "s2",
            &dsh_transcript_bytes(
                "s2",
                1750000000000,
                Some("/home-side/DshProj"),
                &[
                    serde_json::json!({"type":"turn/start"}),
                    serde_json::json!({"type":"turn/end"}),
                ],
            ),
            false,
        );
        let env = HashMap::from([
            (
                String::from("CLAUDE_CONFIG_DIR"),
                decoy.to_string_lossy().into_owned(),
            ),
            (
                String::from("OPENCODE_DB"),
                decoy_db.to_string_lossy().into_owned(),
            ),
        ]);
        let rows = || {
            serde_json::json!({"today":{"sessions":{
                format!("claude:{sid}"): {"client":"claude","sessionId":sid,"totalTokens":1},
                "opencode:oc1": {"client":"opencode","sessionId":"oc1","totalTokens":1},
                "dsh:s2": {"client":"dsh","sessionId":"s2","totalTokens":1}
            }}})
        };
        let summarize = |periods: &Map<String, Value>| {
            let sessions = &periods["today"]["sessions"];
            let pick = |key: &str| {
                (
                    sessions[key]["title"].as_str().map(str::to_string),
                    sessions[key]["projectLabel"].as_str().map(str::to_string),
                    sessions[key]["turnEnded"].as_bool(),
                )
            };
            [
                pick(&format!("claude:{sid}")),
                pick("opencode:oc1"),
                pick("dsh:s2"),
            ]
        };
        let some = |value: &str| Some(value.to_string());
        let context = CatalogProjectContext {
            resolve_projects: true,
            data_dir: &root,
            windows_file_urls: false,
        };
        let now = crate::scan::collection_clock_ms();
        let run = |scoped_home: bool| {
            let mut periods = rows().as_object().unwrap().clone();
            apply_session_title_metadata_scoped(
                &mut periods,
                &home,
                &env,
                &mut SessionTitleState::default(),
                false,
                &mut SessionTitleCache::default(),
                context,
                now,
                scoped_home,
            );
            summarize(&periods)
        };
        let scoped = [
            (some("Home title"), some("ProjHome"), Some(true)),
            (some("OC home"), some("OcHome"), Some(true)),
            (None, some("DshProj"), Some(true)),
        ];
        let host = [
            (some("Decoy title"), some("ProjDecoy"), Some(true)),
            (some("OC decoy"), some("OcDecoy"), Some(true)),
            (None, some("DshProj"), Some(true)),
        ];
        assert_eq!(run(true), scoped, "scoped home");
        assert_eq!(run(false), host, "host home");

        // The public entry point is the scoped one: it never consults an env.
        let mut periods = rows().as_object().unwrap().clone();
        decorate_scoped_home_periods(&mut periods, &home, true, &root, now);
        assert_eq!(summarize(&periods), scoped, "decorate_scoped_home_periods");
    }

    /// Expectations come from the real JS `applySessionMetadata` on the same
    /// `workbuddy.db`: occupancy is read from the database only for sessions
    /// used inside the last half hour, a valid row replaces the row's reading,
    /// and anything else leaves the existing reading alone.
    #[test]
    fn workbuddy_context_is_read_for_live_sessions_and_never_clears_a_reading() {
        let root = temp_root("workbuddy-context");
        let db_path = root.join(".workbuddy-ai/workbuddy.db");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE session_usage (session_id TEXT, used, size);
             INSERT INTO session_usage VALUES ('hit', 5000, 10000);
             INSERT INTO session_usage VALUES ('invalid', 0, 10000);",
        )
        .unwrap();
        drop(db);
        let now = crate::scan::collection_clock_ms();
        let recent = crate::runtime::iso_from_ms(now - 5 * 60 * 1000);
        let stale = crate::runtime::iso_from_ms(now - 90 * 60 * 1000);
        let run = |id: &str, last_used_at: &str, prior: Option<(i64, i64)>| {
            let mut row = serde_json::json!({
                "client":"workbuddy","sessionId":id,"totalTokens":1,"lastUsedAt":last_used_at
            });
            if let Some((tokens, window)) = prior {
                row["contextTokens"] = tokens.into();
                row["contextWindow"] = window.into();
            }
            let mut periods =
                serde_json::json!({"today":{"sessions":{format!("workbuddy:{id}"): row}}})
                    .as_object()
                    .unwrap()
                    .clone();
            apply_session_title_metadata_with_cache_projects_and_now(
                &mut periods,
                &root,
                &HashMap::new(),
                &mut SessionTitleState::default(),
                false,
                &mut SessionTitleCache::default(),
                opencode_project_context(&root, false),
                now,
            );
            let row = &periods["today"]["sessions"][format!("workbuddy:{id}")];
            (
                row.get("contextTokens").and_then(Value::as_i64),
                row.get("contextWindow").and_then(Value::as_i64),
            )
        };
        assert_eq!(
            run("hit", &recent, None),
            (Some(5000), Some(10000)),
            "live, row"
        );
        assert_eq!(
            run("hit", &recent, Some((1, 2))),
            (Some(5000), Some(10000)),
            "live, row replaces"
        );
        assert_eq!(
            run("none", &recent, Some((7, 8))),
            (Some(7), Some(8)),
            "live, no row keeps"
        );
        assert_eq!(
            run("invalid", &recent, Some((7, 8))),
            (Some(7), Some(8)),
            "live, invalid row keeps"
        );
        assert_eq!(
            run("hit", &stale, Some((7, 8))),
            (Some(7), Some(8)),
            "stale keeps"
        );
        assert_eq!(run("hit", &stale, None), (None, None), "stale, no reading");
    }

    /// A session idle for hours is not read for context (its row keeps what it
    /// had) but still reports its turn boundary, so a finished session stops
    /// reading as running. Expected values come from the real JS resolver.
    #[test]
    fn dsh_idle_session_keeps_context_but_reports_the_turn_boundary() {
        let events = vec![
            serde_json::json!({"type":"request/context","data":{"contextWindow":1000}}),
            serde_json::json!({"type":"x","data":{"chunk":{"type":"usage","usage":{"inputTokens":100,"outputTokens":50}}}}),
            serde_json::json!({"type":"turn/end"}),
        ];
        for (prior, expected) in [
            (
                serde_json::json!({"contextTokens":2,"contextWindow":9}),
                Some((2.0, 9.0)),
            ),
            (serde_json::json!({}), None),
        ] {
            let root = temp_root(&format!("dsh-idle-{}", expected.is_some()));
            let file = write_dsh_transcript(
                &root,
                "s",
                &dsh_transcript_bytes("s", 1750000000000, None, &events),
                false,
            );
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(
                    std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600),
                )
                .unwrap();
            let mut row = serde_json::json!({"client":"dsh","sessionId":"s","totalTokens":3});
            for (key, value) in prior.as_object().unwrap() {
                row[key] = value.clone();
            }
            let today = apply_dsh_rows(
                &root,
                &mut SessionTitleState::default(),
                &mut SessionTitleCache::default(),
                serde_json::json!({"sessions":{"dsh:s":row}}),
                true,
            );
            let out = &today["sessions"]["dsh:s"];
            assert_eq!(out["turnEnded"], true);
            assert_eq!(
                (out["contextTokens"].as_f64(), out["contextWindow"].as_f64()),
                match expected {
                    Some((tokens, window)) => (Some(tokens), Some(window)),
                    None => (None, None),
                }
            );
        }
    }

    #[test]
    fn dsh_application_exact_title_scan_priority_absent_fields_usage_and_privacy() {
        let root = temp_root("dsh-apply");
        let exact_title = "  DSH   exact	title  ";
        write_dsh_transcript(
            &root,
            "s",
            &dsh_transcript_bytes(
                "s",
                1750000000000,
                Some("/workspace/private-dsh"),
                &[
                    serde_json::json!({"type":"session/title","data":{"title":exact_title}}),
                    serde_json::json!({"type":"message","data":{"content":"private prompt"}}),
                ],
            ),
            false,
        );
        write_dsh_transcript(
            &root,
            "notitle",
            &dsh_transcript_bytes("notitle", 1750000000000, None, &[]),
            false,
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let today = apply_dsh_rows(
            &root,
            &mut state,
            &mut cache,
            serde_json::json!({"sessions":{
                "dsh:s":{"client":"dsh","sessionId":"s","title":"Scan","projectId":"scan-native","projectLabel":"Scan","startedAt":"2020-01-01T00:00:00.000Z","lastUsedAt":"2030-01-01T00:00:00.000Z","totalTokens":3,"costUsd":0.1,"turnEnded":true,"contextTokens":2,"contextWindow":9,"nativeSessions":[{"state":"running"}]},
                "dsh:notitle":{"client":"dsh","sessionId":"notitle","title":"Existing","projectId":"existing","totalTokens":1}
            }}),
            true,
        );
        let row = &today["sessions"]["dsh:s"];
        assert_eq!(row["title"], exact_title);
        assert_eq!(row["projectId"], "scan-native");
        assert_eq!(row["projectLabel"], "Scan");
        assert_eq!(row["startedAt"], "2020-01-01T00:00:00.000Z");
        assert_eq!(row["lastUsedAt"], "2030-01-01T00:00:00.000Z");
        assert_eq!(row["totalTokens"], 3);
        assert_eq!(row["costUsd"], 0.1);
        // The transcript records no turn boundary and the session is live, so
        // the resolver answers without `turnEnded` (deleting the row's) and
        // states an empty context pair (zeroing the row's). Verified against
        // the JS `applySessionMetadata` on the same transcript.
        assert!(row.get("turnEnded").is_none());
        assert_eq!(row["contextTokens"], 0);
        assert_eq!(row["contextWindow"], 0);
        assert!(row.get("nativeSessions").is_some());
        assert!(row.get("latestModel").is_none());
        assert_eq!(today["sessions"]["dsh:notitle"]["title"], "Existing");
        assert_eq!(today["sessions"]["dsh:notitle"]["projectId"], "existing");
        let serialized = format!(
            "{}{}",
            serde_json::to_string(&today).unwrap(),
            serde_json::to_string(&state.metadata_cache).unwrap()
        );
        assert!(!serialized.contains("/workspace/private-dsh"));
        assert!(!serialized.contains(".dsh/sessions"));
        assert!(!serialized.contains("session.jsonl"));
        assert!(!serialized.contains("private prompt"));
    }

    #[test]
    fn dsh_project_worktree_identity_and_projects_switch() {
        let root = temp_root("dsh-project");
        let repo = root.join("repo");
        let git_dir = repo.join(".git/worktrees/wt");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(git_dir.join("commondir"), "../..").unwrap();
        let worktree = root.join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}", git_dir.display()),
        )
        .unwrap();
        write_dsh_transcript(
            &root,
            "s",
            &dsh_transcript_bytes("s", 1750000000000, Some(&worktree.to_string_lossy()), &[]),
            false,
        );
        let ids = vec![String::from("s")];
        let mut cache = SessionTitleCache::default();
        let enabled = resolve_dsh_titles(
            &ids,
            &root,
            &HashMap::new(),
            &mut cache.dsh,
            CatalogProjectContext {
                resolve_projects: true,
                data_dir: &root,
                windows_file_urls: false,
            },
            0,
            true,
        );
        let expected = crate::sessionmeta::project_identity(repo.to_str().unwrap(), &root);
        assert_eq!(
            enabled["s"].project.as_ref().map(|(id, _)| id.as_str()),
            expected["projectId"].as_str()
        );
        assert_eq!(
            enabled["s"]
                .project
                .as_ref()
                .map(|(_, label)| label.as_str()),
            Some("repo")
        );
        let disabled = resolve_dsh_titles(
            &ids,
            &root,
            &HashMap::new(),
            &mut cache.dsh,
            CatalogProjectContext {
                resolve_projects: false,
                data_dir: &root,
                windows_file_urls: false,
            },
            0,
            true,
        );
        assert!(disabled["s"].project.is_none());
    }

    #[test]
    fn dsh_persistent_cache_applies_latest_title_after_append_and_missing_answer_preserves_row() {
        let root = temp_root("dsh-cache-apply");
        let file = write_dsh_transcript(
            &root,
            "s",
            &dsh_transcript_bytes(
                "s",
                1750000000000,
                None,
                &[serde_json::json!({"type":"session/title","data":{"title":"Initial"}})],
            ),
            false,
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let make_rows = || {
            serde_json::json!({"sessions":{
                "dsh:s":{"client":"dsh","sessionId":"s","totalTokens":7},
                "dsh:missing":{"client":"dsh","sessionId":"missing","title":"Keep me","projectId":"keep"}
            }})
        };
        let first = apply_dsh_rows(&root, &mut state, &mut cache, make_rows(), true);
        assert_eq!(first["sessions"]["dsh:s"]["title"], "Initial");
        assert_eq!(first["sessions"]["dsh:missing"]["title"], "Keep me");
        assert_eq!(first["sessions"]["dsh:missing"]["projectId"], "keep");
        append_file(
            &file,
            (serde_json::json!({"type":"session/title","data":{"title":"  Renamed   exact  "}})
                .to_string()
                + "\n")
                .as_bytes(),
        );
        let second = apply_dsh_rows(&root, &mut state, &mut cache, make_rows(), true);
        assert_eq!(second["sessions"]["dsh:s"]["title"], "  Renamed   exact  ");
        assert_eq!(second["sessions"]["dsh:s"]["totalTokens"], 7);
        assert!(second["sessions"]["dsh:s"].get("turnEnded").is_none());
        // A live session with no context events states an empty pair (JS
        // writes zeros rather than leaving the keys absent).
        assert_eq!(second["sessions"]["dsh:s"]["contextTokens"], 0);
        assert_eq!(second["sessions"]["dsh:s"]["contextWindow"], 0);
    }

    fn write_catpaw_context_db(path: &Path, payloads: &[&str]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE ui_sdk_messages (conversation_id TEXT, seq INTEGER, role TEXT, payload)",
        )
        .unwrap();
        for (index, payload) in payloads.iter().enumerate() {
            db.execute(
                "INSERT INTO ui_sdk_messages VALUES ('conv', ?, 'assistant', ?)",
                rusqlite::params![index as i64 + 1, payload],
            )
            .unwrap();
        }
    }

    fn catpaw_fixture(root: &Path, payloads: &[&str]) -> (PathBuf, String) {
        let db_path = root.join("Library/Application Support/catpaw-moon/catpaw-memory-work.db");
        write_catpaw_context_db(&db_path, payloads);
        let key = crate::catpawcontext::catpaw_db_key_for_path(&db_path.to_string_lossy()).unwrap();
        (db_path, format!("catpaw:{key}:conv"))
    }

    fn apply_catpaw_row_at(root: &Path, row: Value, now_ms: i64) -> (Value, SessionTitleState) {
        let session_id = row["sessionId"].as_str().unwrap().to_string();
        let key = format!("catpaw:{session_id}");
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {key.clone(): row}}),
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let env = HashMap::new();
        apply_session_title_metadata_with_cache_projects_and_now(
            &mut periods,
            root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: true,
                data_dir: root,
                windows_file_urls: false,
            },
            now_ms,
        );
        (periods["today"]["sessions"][key].clone(), state)
    }

    #[test]
    fn catpaw_context_application_writes_only_occupancy_and_preserves_private_data() {
        let root = temp_root("catpaw-apply");
        let valid = serde_json::json!({
            "title":"payload title must not be used",
            "text":"private assistant content",
            "extra":{"contextInfo":{"contextWindowTokens":200,"usage":{
                "promptTokens":100.5,"cacheReadTokens":20.5,"cacheWriteTokens":2,
                "completionTokens":999,"totalTokens":999
            }}}
        })
        .to_string();
        let (_db_path, session_id) = catpaw_fixture(&root, &[&valid]);
        let now = 1_800_000_000_000_i64;
        let row = serde_json::json!({
            "client":"catpaw","sessionId":session_id,"title":"Scan title",
            "projectId":"scan-project","projectLabel":"Scan",
            "startedAt":"2026-01-01T00:00:00.000Z","lastUsedAt":crate::archivehelpers::iso_string(now),
            "totalTokens":10,"costUsd":0.5
        });
        let (row, state) = apply_catpaw_row_at(&root, row, now);
        assert_eq!(row["contextTokens"], 124);
        assert_eq!(row["contextWindow"], 200);
        assert_eq!(row["title"], "Scan title");
        assert_eq!(row["projectId"], "scan-project");
        assert_eq!(row["startedAt"], "2026-01-01T00:00:00.000Z");
        assert_eq!(row["lastUsedAt"], crate::archivehelpers::iso_string(now));
        assert_eq!(row["totalTokens"], 10);
        assert_eq!(row["costUsd"], 0.5);
        for absent in [
            "turnEnded",
            "latestModel",
            "parentSessionId",
            "nativeSessions",
            "sessionKind",
        ] {
            assert!(row.get(absent).is_none(), "{absent}");
        }
        let metadata = serde_json::to_string(&state.metadata_cache).unwrap();
        assert!(metadata.contains("contextTokens"));
        assert!(!metadata.contains("private assistant content"));
        assert!(!metadata.contains("payload title must not be used"));
        assert!(!metadata.contains("catpaw-memory-work.db"));
        assert!(!metadata.contains("Library/Application Support"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn catpaw_no_answer_does_not_clear_or_invent_fields_and_started_at_can_gate_live() {
        let root = temp_root("catpaw-no-answer");
        let (_db_path, session_id) = catpaw_fixture(&root, &["{broken"]);
        let now = 1_800_000_000_000_i64;
        let row = serde_json::json!({
            "client":"catpaw","sessionId":session_id,"title":"Keep",
            "projectId":"keep-project","startedAt":crate::archivehelpers::iso_string(now),
            "lastUsedAt":"","totalTokens":7,"costUsd":0.25,
            "contextTokens":55,"contextWindow":100
        });
        let (row, state) = apply_catpaw_row_at(&root, row, now);
        assert_eq!(
            row["contextTokens"], 55,
            "a missing answer is not a zero reading"
        );
        assert_eq!(row["contextWindow"], 100);
        assert_eq!(row["title"], "Keep");
        assert_eq!(row["projectId"], "keep-project");
        assert_eq!(row["totalTokens"], 7);
        assert!(row.get("turnEnded").is_none());
        assert!(row.get("latestModel").is_none());
        assert!(
            !serde_json::to_string(&state.metadata_cache)
                .unwrap()
                .contains("conv")
        );

        let valid = serde_json::json!({"extra":{"contextInfo":{"contextWindowTokens":90,"usage":{"promptTokens":4}}}}).to_string();
        let root = temp_root("catpaw-started-live");
        let (_db_path, session_id) = catpaw_fixture(&root, &[&valid]);
        let row = serde_json::json!({
            "client":"catpaw","sessionId":session_id,
            "startedAt":crate::archivehelpers::iso_string(now),
            "lastUsedAt":"","totalTokens":7
        });
        let (row, _) = apply_catpaw_row_at(&root, row, now);
        assert_eq!(
            row["contextTokens"], 4,
            "startedAt is the JS live-gate fallback"
        );
        assert_eq!(row["contextWindow"], 90);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn catpaw_live_answer_is_not_regated_row_by_row() {
        let root = temp_root("catpaw-any-period-live");
        let valid = serde_json::json!({"extra":{"contextInfo":{"contextWindowTokens":120,"usage":{"promptTokens":9}}}}).to_string();
        let (_db_path, session_id) = catpaw_fixture(&root, &[&valid]);
        let now = 1_800_000_000_000_i64;
        let key = format!("catpaw:{session_id}");
        let stale = crate::archivehelpers::iso_string(now - 3_600_000);
        let live = crate::archivehelpers::iso_string(now);
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions":{key.clone():{
                "client":"catpaw","sessionId":session_id,"lastUsedAt":stale
            }}}),
        );
        periods.insert(
            String::from("month"),
            serde_json::json!({"sessions":{key.clone():{
                "client":"catpaw","sessionId":session_id,"lastUsedAt":live
            }}}),
        );
        let mut state = SessionTitleState::default();
        let mut cache = SessionTitleCache::default();
        let env = HashMap::new();
        apply_session_title_metadata_with_cache_projects_and_now(
            &mut periods,
            &root,
            &env,
            &mut state,
            true,
            &mut cache,
            CatalogProjectContext {
                resolve_projects: true,
                data_dir: &root,
                windows_file_urls: false,
            },
            now,
        );
        for period in ["today", "month"] {
            assert_eq!(
                periods[period]["sessions"][&key]["contextTokens"], 9,
                "{period}: the resolver-level any-period live decision is not row-regated"
            );
            assert_eq!(periods[period]["sessions"][&key]["contextWindow"], 120);
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
