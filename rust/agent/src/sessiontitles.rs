use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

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

#[derive(Default, Debug, Clone)]
pub struct SessionTitleState {
    pub metadata_cache: HashMap<String, Value>,
    pub invalidated_title_keys: HashSet<String>,
    pub t3_titles: HashMap<String, Option<String>>,
    pub catalog_title_sources: HashMap<String, String>,
    pub antigravity_catalog_title_sources: HashMap<String, AntigravityCatalogTitleSource>,
    scan_title_fallbacks: HashMap<String, String>,
}

#[derive(Default, Debug, Clone)]
struct TitleAnswer {
    title: Option<String>,
    native_fallback: Option<String>,
    catalog_title: Option<String>,
    catalog_source: Option<&'static str>,
    antigravity_catalog_source: Option<AntigravityCatalogTitleSource>,
    invalidated_catalog: Option<String>,
    t3_thread_revoked: bool,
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

fn truthy_string(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or("").to_string()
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

fn open_readonly(path: &Path) -> Option<Connection> {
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

fn read_t3_session_meta(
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

fn apply_claude_title_line(line: &[u8], custom_title: &mut String, ai_title: &mut String) {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.len() > 64 * 1024 || line.iter().all(|byte| byte.is_ascii_whitespace()) {
        return;
    }
    let Ok(value) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    match value.get("type").and_then(Value::as_str) {
        Some("custom-title") => {
            let title = clean_catalog_title(value.get("customTitle"));
            if !title.is_empty() {
                *custom_title = title;
            }
        }
        Some("ai-title") => {
            let title = clean_catalog_title(value.get("aiTitle"));
            if !title.is_empty() {
                *ai_title = title;
            }
        }
        _ => {}
    }
}

fn scan_claude_transcript_title(path: &Path) -> String {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut custom_title = String::new();
    let mut ai_title = String::new();
    let mut trailing = Vec::new();
    let mut dropping_long_line = false;
    let mut chunk = [0u8; 256 * 1024];
    loop {
        let read = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => break,
        };
        let bytes = &chunk[..read];
        let mut line_start = 0;
        for (index, byte) in bytes.iter().enumerate() {
            if *byte != b'\n' {
                continue;
            }
            if dropping_long_line {
                dropping_long_line = false;
            } else {
                let mut line = std::mem::take(&mut trailing);
                line.extend_from_slice(&bytes[line_start..index]);
                let too_long = line.len() > 64 * 1024;
                if !too_long {
                    apply_claude_title_line(&line, &mut custom_title, &mut ai_title);
                }
            }
            trailing.clear();
            line_start = index + 1;
        }
        if !dropping_long_line {
            trailing.extend_from_slice(&bytes[line_start..]);
            if trailing.len() > 64 * 1024 {
                trailing.clear();
                dropping_long_line = true;
            }
        }
    }
    if !dropping_long_line {
        apply_claude_title_line(&trailing, &mut custom_title, &mut ai_title);
    }
    if custom_title.is_empty() {
        ai_title
    } else {
        custom_title
    }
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

fn claude_transcript_titles(
    home: &Path,
    env: &HashMap<String, String>,
    session_ids: &[String],
) -> HashMap<String, String> {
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
    files
        .into_iter()
        .filter_map(|(id, path)| {
            let title = scan_claude_transcript_title(&path);
            (!title.is_empty()).then_some((id, title))
        })
        .collect()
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

fn resolve_claude_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    state: &SessionTitleState,
) -> HashMap<String, TitleAnswer> {
    let transcript_titles = claude_transcript_titles(home, env, session_ids);
    let (desktop_titles, desktop_complete) = claude_desktop_titles(home, env, session_ids);
    let (t3_titles, t3_invalidated) = read_t3_session_meta(session_ids, "claudeAgent", home, env);
    let mut out = HashMap::new();
    for session_id in session_ids {
        let key = format!("claude:{session_id}");
        let prior_title = state.t3_titles.get(&key).cloned().flatten();
        let prior_source = state
            .catalog_title_sources
            .get(&key)
            .cloned()
            .unwrap_or_else(|| T3_TITLE_SOURCE.into());
        let transcript = transcript_titles.get(session_id).cloned();
        let mut native = transcript.clone();
        let mut catalog_title = None;
        let mut catalog_source = None;
        if native.is_none() {
            if let Some(title) = desktop_titles.get(session_id) {
                native = Some(title.clone());
                catalog_title = Some(title.clone());
                catalog_source = Some(DESKTOP_TITLE_SOURCE);
            } else if !desktop_complete && prior_source == DESKTOP_TITLE_SOURCE {
                native = prior_title.clone();
                catalog_title = prior_title.clone();
                catalog_source = Some(DESKTOP_TITLE_SOURCE);
            } else if desktop_complete
                && prior_source == DESKTOP_TITLE_SOURCE
                && prior_title.is_some()
            {
                out.insert(
                    session_id.clone(),
                    TitleAnswer {
                        native_fallback: transcript
                            .or_else(|| state.scan_title_fallbacks.get(&key).cloned()),
                        invalidated_catalog: prior_title.clone(),
                        ..TitleAnswer::default()
                    },
                );
                continue;
            }
        }
        if let Some(title) = t3_titles.get(session_id) {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    title: Some(title.clone()),
                    native_fallback: native
                        .or_else(|| state.scan_title_fallbacks.get(&key).cloned()),
                    catalog_title: Some(title.clone()),
                    catalog_source: Some(T3_TITLE_SOURCE),
                    ..TitleAnswer::default()
                },
            );
        } else if (t3_invalidated.contains(session_id) && prior_source != DESKTOP_TITLE_SOURCE)
            || (prior_title.is_some()
                && prior_source == T3_TITLE_SOURCE
                && state.t3_titles.get(&key) == Some(&None))
        {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    native_fallback: native
                        .or_else(|| state.scan_title_fallbacks.get(&key).cloned()),
                    invalidated_catalog: prior_title.clone(),
                    ..TitleAnswer::default()
                },
            );
        } else if prior_source == T3_TITLE_SOURCE && prior_title.is_some() {
            let title = prior_title.clone().unwrap();
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    title: Some(title.clone()),
                    native_fallback: native
                        .or_else(|| state.scan_title_fallbacks.get(&key).cloned()),
                    catalog_title: Some(title),
                    catalog_source: Some(T3_TITLE_SOURCE),
                    ..TitleAnswer::default()
                },
            );
        } else if let Some(title) = native {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    title: Some(title.clone()),
                    native_fallback: Some(title.clone()),
                    catalog_title,
                    catalog_source,
                    ..TitleAnswer::default()
                },
            );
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

fn codex_db_paths(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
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

#[derive(Default)]
struct CodexCatalogRow {
    title: String,
    generated: bool,
}

fn read_codex_catalog(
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
                "SELECT id, {}, {}, {}, {} FROM threads WHERE id IN ({})",
                select("name"),
                select("title"),
                select("thread_source"),
                select("source"),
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
                ))
            }) else {
                continue;
            };
            for row in rows.flatten() {
                if by_thread.contains_key(&row.0) {
                    continue;
                }
                let thread_source = clean_text(&row.3).to_lowercase();
                let compact_source = row
                    .4
                    .chars()
                    .filter(|character| !character.is_whitespace())
                    .collect::<String>()
                    .to_lowercase();
                let background = thread_source != "user"
                    && (thread_source == "guardian_review"
                        || compact_source.contains("\"other\":\"guardian\""));
                if background {
                    continue;
                }
                let name = clean_codex_title(&row.1);
                let fallback = clean_codex_title(&row.2);
                let title = if name.is_empty() {
                    fallback
                } else {
                    name.clone()
                };
                if !title.is_empty() {
                    by_thread.insert(
                        row.0,
                        CodexCatalogRow {
                            title,
                            generated: !name.is_empty(),
                        },
                    );
                }
            }
        }
    }
    let mut out = HashMap::new();
    for (session_id, ids) in candidates {
        if let Some(row) = ids.iter().find_map(|id| by_thread.get(id)) {
            out.insert(
                session_id,
                CodexCatalogRow {
                    title: row.title.clone(),
                    generated: row.generated,
                },
            );
        }
    }
    out
}

fn resolve_codex_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
) -> HashMap<String, TitleAnswer> {
    let catalog = read_codex_catalog(session_ids, home, env);
    let t3_ids = session_ids
        .iter()
        .filter(|id| !catalog.get(*id).is_some_and(|row| row.generated))
        .cloned()
        .collect::<Vec<_>>();
    let (t3_titles, _) = read_t3_session_meta(&t3_ids, "codex", home, env);
    let mut out = HashMap::new();
    for session_id in session_ids {
        let catalog_row = catalog.get(session_id);
        let catalog_title = catalog_row.map(|row| row.title.clone());
        if let Some(row) = catalog_row
            && row.generated
        {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    title: Some(row.title.clone()),
                    native_fallback: Some(row.title.clone()),
                    ..TitleAnswer::default()
                },
            );
            continue;
        }
        if let Some(title) = t3_titles.get(session_id) {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    title: Some(title.clone()),
                    native_fallback: catalog_title,
                    ..TitleAnswer::default()
                },
            );
        } else if let Some(title) = catalog_title {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    title: Some(title.clone()),
                    native_fallback: Some(title),
                    ..TitleAnswer::default()
                },
            );
        }
    }
    out
}

fn resolve_antigravity_titles(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    state: &SessionTitleState,
) -> HashMap<String, TitleAnswer> {
    let mut out = HashMap::new();
    if session_ids.is_empty() {
        return out;
    }
    let result = crate::t3relations::read_t3_session_relation_result_with_options(
        session_ids,
        home,
        env,
        None,
        true,
    );
    for session_id in session_ids {
        let key = format!("antigravity:{session_id}");
        let prior_title = state.t3_titles.get(&key).cloned().flatten();
        let prior_store = state
            .antigravity_catalog_title_sources
            .get(&key)
            .and_then(|source| source.t3.clone());
        let fact = result.facts.get(&key);
        let ambiguous = result.ambiguous.contains(&key);
        let evidence_differs = fact
            .and_then(|fact| fact.title_store.as_ref())
            .map(|store| store.to_string_lossy().into_owned())
            != prior_store;
        let prior_store_incomplete = prior_store
            .as_ref()
            .is_none_or(|store| !result.completed_stores.contains(&PathBuf::from(store)));
        let retain_prior = prior_title.is_some()
            && !ambiguous
            && (result.status == "retryable" || (evidence_differs && prior_store_incomplete));
        let title = fact.and_then(|fact| fact.title.clone()).or_else(|| {
            if retain_prior {
                prior_title.clone()
            } else {
                None
            }
        });
        let revoked = ambiguous
            || (result.ownership_complete
                && fact.is_none()
                && prior_store
                    .as_ref()
                    .is_none_or(|store| result.completed_stores.contains(&PathBuf::from(store))));
        if let Some(title) = title {
            let t3_store = if fact.and_then(|fact| fact.title.as_ref()).is_some() {
                fact.and_then(|fact| fact.title_store.as_ref())
                    .map(|store| store.to_string_lossy().into_owned())
            } else {
                prior_store
            };
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    title: Some(title.clone()),
                    catalog_title: Some(title),
                    antigravity_catalog_source: Some(AntigravityCatalogTitleSource {
                        native: None,
                        t3: t3_store,
                    }),
                    t3_thread_revoked: revoked,
                    ..TitleAnswer::default()
                },
            );
        } else if prior_title.is_some() || revoked {
            out.insert(
                session_id.clone(),
                TitleAnswer {
                    invalidated_catalog: prior_title.clone(),
                    t3_thread_revoked: revoked,
                    ..TitleAnswer::default()
                },
            );
        }
    }
    out
}

impl SessionTitleState {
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
        let mut catalog_projects = Map::new();
        for name in ["today", "month", "allTime", "labels"] {
            catalog_projects.insert(name.to_string(), Value::Object(Map::new()));
        }
        crate::sessionpropagation::PropagationMetadata {
            catalog_projects: Value::Object(catalog_projects),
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

pub fn apply_session_title_metadata(
    periods: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut SessionTitleState,
    capture_scan_fallbacks: bool,
) {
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
    let antigravity_ids = refs
        .iter()
        .filter(|(client, _)| client == "antigravity")
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let mut answers = HashMap::<String, TitleAnswer>::new();
    for (key, answer) in resolve_claude_titles(&claude_ids, home, env, state) {
        answers.insert(format!("claude:{key}"), answer);
    }
    for (key, answer) in resolve_codex_titles(&codex_ids, home, env) {
        answers.insert(format!("codex:{key}"), answer);
    }
    for (key, answer) in resolve_antigravity_titles(&antigravity_ids, home, env, state) {
        answers.insert(format!("antigravity:{key}"), answer);
    }

    for (key, answer) in &answers {
        if let Some(old) = &answer.invalidated_catalog {
            state.invalidated_title_keys.insert(key.clone());
            state.t3_titles.insert(key.clone(), None);
            let mut meta = Map::new();
            meta.insert(String::from("invalidatedTitle"), Value::String(old.clone()));
            meta.insert(String::from("titleOnly"), Value::Bool(true));
            if answer.t3_thread_revoked {
                meta.insert(String::from("t3ThreadRevoked"), Value::Bool(true));
            }
            state
                .metadata_cache
                .insert(key.clone(), Value::Object(meta));
        } else if let Some(catalog) = &answer.catalog_title {
            state.invalidated_title_keys.remove(key);
            state.t3_titles.insert(key.clone(), Some(catalog.clone()));
            if let Some(source) = answer.catalog_source {
                state
                    .catalog_title_sources
                    .insert(key.clone(), source.to_string());
            }
            if let Some(source) = &answer.antigravity_catalog_source {
                state
                    .antigravity_catalog_title_sources
                    .insert(key.clone(), source.clone());
            }
            let mut meta = Map::new();
            meta.insert(String::from("title"), Value::String(catalog.clone()));
            meta.insert(String::from("catalogTitle"), Value::String(catalog.clone()));
            if let Some(source) = answer.catalog_source {
                meta.insert(
                    String::from("catalogTitleSource"),
                    Value::String(source.to_string()),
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
            state
                .metadata_cache
                .insert(key.clone(), Value::Object(meta));
        } else if answer.t3_thread_revoked {
            let mut meta = Map::new();
            meta.insert(String::from("t3ThreadRevoked"), Value::Bool(true));
            state
                .metadata_cache
                .insert(key.clone(), Value::Object(meta));
        }
    }

    for period in periods.values_mut() {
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
            if answer.t3_thread_revoked {
                crate::t3identity::revoke_t3_session_links(row);
            }
            if let Some(old) = &answer.invalidated_catalog {
                let current = truthy_string(row.get("title"));
                let fresh_native_scan = !current.is_empty()
                    && current != *old
                    && state
                        .scan_title_fallbacks
                        .get(key)
                        .is_some_and(|title| *title == current);
                if fresh_native_scan {
                    continue;
                }
                if let Some(native) = answer
                    .native_fallback
                    .as_ref()
                    .or_else(|| state.scan_title_fallbacks.get(key))
                    .filter(|title| !title.is_empty() && *title != old)
                {
                    row.insert(
                        String::from("title"),
                        Value::String(canonical_title(native)),
                    );
                } else {
                    row.remove("title");
                }
                continue;
            }
            if let Some(title) = &answer.title {
                row.insert(String::from("title"), Value::String(canonical_title(title)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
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
        apply_session_title_metadata(&mut periods, &root, &env, &mut state, true);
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
}
