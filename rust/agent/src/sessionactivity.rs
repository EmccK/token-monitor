//! Port of `src/shared/providers/codex/sessionActivity.js` plus the collector-side
//! slices of `src/shared/sessionActivityProjection.js` and
//! `src/shared/t3/sessionActivity.js` that the headless collect path exercises.
//!
//! Scope notes (evidence in rust/HANDOFF.md):
//! - The JS headless agent forces `sessionActivityPolling: false`
//!   (`src/agent/runtime.js`), so the polling lane, `activityPatch`,
//!   `applyActivityPatch`, `needsActivityRenewal` and the activity watch sources
//!   never run in the headless product. They are widget-runtime surface and are
//!   deliberately not ported here.
//! - The JS discovery cache is keyed by the reusable summary object of the
//!   long-lived polling lane. Each headless collect builds a fresh summary, so
//!   the cache could never hit; discovery runs uncached once per collect.
//! - Custom scan paths are not yet a headless-agent configuration surface, so
//!   the production wiring passes no custom roots; the seam exists for parity.

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const MAX_SESSIONS: usize = 256;
const RUNNING_WINDOW_MS: i64 = 600_000;
pub(crate) const RENEW_INTERVAL_MS: i64 = 10_000;
pub(crate) const LIVE_ACTIVITY_TTL_MS: i64 = 30_000;
pub(crate) const PERIODS: [&str; 7] = [
    "today",
    "month",
    "allTime",
    "yesterday",
    "week",
    "last7",
    "last30",
];
pub(crate) const NATIVE_PERIODS: [&str; 3] = ["today", "month", "allTime"];
const REQUEST_KINDS: [&str; 6] = [
    "command",
    "file-read",
    "file-change",
    "permission",
    "mcp-elicitation",
    "user_input",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveReading {
    pub(crate) state: String,
    pub(crate) observed_at: String,
}

impl LiveReading {
    pub(crate) fn value(&self) -> Value {
        serde_json::json!({"state": self.state, "observedAt": self.observed_at})
    }
}

/// Insertion-ordered string-keyed map. JavaScript `Map`/`Set` iteration order
/// is insertion order, and that order is observable in the emitted wire JSON,
/// so discovery, readings and candidates all keep it.
#[derive(Clone, Debug)]
pub(crate) struct OrderedMap<V> {
    order: Vec<String>,
    map: HashMap<String, V>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            map: HashMap::new(),
        }
    }
}

impl<V> OrderedMap<V> {
    pub(crate) fn insert(&mut self, key: String, value: V) {
        if !self.map.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.map.insert(key, value);
    }

    pub(crate) fn get(&self, key: &str) -> Option<&V> {
        self.map.get(key)
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &String> {
        self.order.iter()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.order
            .iter()
            .filter_map(|key| self.map.get(key).map(|value| (key, value)))
    }
}

#[derive(Clone, Debug)]
struct DiscoveredFile {
    file: PathBuf,
    native_id: String,
    last_used_at: String,
    mtime_ms: i64,
}

pub(crate) struct CodexActivity {
    pub(crate) readings: OrderedMap<LiveReading>,
    pub(crate) sessions: Map<String, Value>,
}

#[derive(Default)]
pub(crate) struct ActivityOptions<'a> {
    pub(crate) custom_scan_paths: Option<&'a [PathBuf]>,
    pub(crate) process_starts: Option<HashMap<i64, i64>>,
    pub(crate) scoped_home: bool,
    /// JS `createProcessStartBatch`: one collection shares the memoized batch
    /// across the registry and T3 readers. `process_starts` is the test
    /// injection seam and wins when present, exactly like JS
    /// `options.readProcessStarts`.
    pub(crate) batch: Option<&'a std::cell::RefCell<crate::processstarts::ProcessStartBatch>>,
}

fn object() -> Map<String, Value> {
    Map::new()
}

fn iso(ms: i64) -> String {
    crate::runtime::iso_from_ms(ms)
}

fn now_system_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn metadata_mtime_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn clean_text(value: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for character in value.trim().chars() {
        if character.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(character);
        }
    }
    out
}

fn resolve_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn is_path_inside(root: &Path, file: &Path) -> bool {
    file.strip_prefix(root).is_ok() && file != root
}

/// `/^rollout-.+\.jsonl(?:\.zst)?$/` — at least one middle character before the
/// `.jsonl` suffix in either spelling.
fn rollout_basename(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("rollout-") else {
        return false;
    };
    if let Some(middle) = rest.strip_suffix(".jsonl.zst") {
        return !middle.is_empty();
    }
    if let Some(middle) = rest.strip_suffix(".jsonl") {
        return !middle.is_empty();
    }
    false
}

/// `path.basename(file).replace(/\.jsonl(?:\.zst)?$/, '')` on the preferred
/// spelling — the compressed suffix goes with its `.jsonl`, never alone.
fn rollout_id_for_preferred(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if let Some(stripped) = name.strip_suffix(".jsonl.zst") {
        return stripped.to_string();
    }
    name.strip_suffix(".jsonl").unwrap_or(name).to_string()
}

/// Port of `preferredCodexSessionFile` (`src/shared/sessionFiles.js`): the
/// `.jsonl.zst` replacement is anchored at the end of the string, the plain
/// spelling wins when it stats as a file, and the compressed sibling is
/// lstat-ed (a compressed symlink is still a readable transcript, while the
/// plain spelling must resolve to a real file).
fn preferred_codex_session_file(file: &Path) -> Option<PathBuf> {
    let text = file.to_string_lossy();
    let plain = text
        .strip_suffix(".jsonl.zst")
        .map(|prefix| format!("{prefix}.jsonl"))
        .unwrap_or_else(|| text.to_string());
    if !plain.ends_with(".jsonl") {
        return None;
    }
    let plain_path = PathBuf::from(&plain);
    if std::fs::metadata(&plain_path)
        .map(|stat| stat.is_file())
        .unwrap_or(false)
    {
        return Some(plain_path);
    }
    let compressed = PathBuf::from(format!("{plain}.zst"));
    if std::fs::symlink_metadata(&compressed)
        .map(|stat| stat.is_file())
        .unwrap_or(false)
    {
        return Some(compressed);
    }
    None
}

fn codex_home_dir(home: &Path, env: &HashMap<String, String>) -> PathBuf {
    let configured = clean_text(env.get("CODEX_HOME").map(String::as_str).unwrap_or(""));
    if configured.is_empty() {
        home.join(".codex")
    } else {
        resolve_path(Path::new(&configured))
    }
}

fn session_roots(
    home: &Path,
    env: &HashMap<String, String>,
    options: &ActivityOptions<'_>,
) -> Vec<PathBuf> {
    let mut roots = vec![codex_home_dir(home, env).join("sessions")];
    if let Some(custom) = options.custom_scan_paths {
        for root in custom {
            roots.push(root.clone());
        }
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for root in roots {
        let absolute = resolve_path(&root);
        if !out.contains(&absolute) {
            out.push(absolute);
        }
    }
    out
}

fn local_day_parts(clock: i64, offset: i64) -> (String, String, String) {
    let zone = jiff::tz::TimeZone::system();
    let timestamp = jiff::Timestamp::from_millisecond(clock).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let date = timestamp
        .to_zoned(zone)
        .date()
        .checked_sub(jiff::Span::new().days(offset));
    let date = date.unwrap_or_else(|_| timestamp.to_zoned(jiff::tz::TimeZone::system()).date());
    (
        format!("{}", date.year()),
        format!("{:02}", date.month()),
        format!("{:02}", date.day()),
    )
}

fn truthy_string(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|text| !text.is_empty())
}

// --- summary index helpers (port of the collector-used slices of
// --- src/shared/sessionActivityProjection.js) ---

fn periods_of(summary: &Value) -> &Value {
    summary.get("periods").unwrap_or(summary)
}

fn range_held(summary: &Value, name: &str) -> bool {
    periods_of(summary).get(name).is_none()
        && !NATIVE_PERIODS.contains(&name)
        && summary
            .get("nativeRanges")
            .and_then(Value::as_object)
            .is_some_and(|ranges| ranges.contains_key(name))
}

pub(crate) fn period_named<'a>(summary: &'a Value, name: &str) -> Option<&'a Value> {
    if range_held(summary, name) {
        return summary
            .get("nativeRanges")
            .and_then(Value::as_object)
            .and_then(|ranges| ranges.get(name));
    }
    periods_of(summary).get(name)
}

pub(crate) fn is_archived(session: &Value) -> bool {
    session.get("archived") == Some(&Value::Bool(true))
        || session.get("deleted") == Some(&Value::Bool(true))
        || session.get("sourceDeleted") == Some(&Value::Bool(true))
}

pub(crate) fn normalize_live_reading(value: &Value) -> Option<LiveReading> {
    let state = value.get("state").and_then(Value::as_str)?;
    if !matches!(state, "running" | "waiting" | "idle" | "unknown") {
        return None;
    }
    let observed = value
        .get("observedAt")
        .and_then(Value::as_str)
        .and_then(jssemantics::parse_lenient_date_ms)?;
    if observed == 0 {
        return None;
    }
    Some(LiveReading {
        state: state.to_string(),
        observed_at: iso(observed),
    })
}

/// One pass over the accounting maps, mirroring `indexFor`: which periods use
/// non-canonical keys at all (only those get a cold all-key scan), and which
/// codex sessions carry a still-valid live lease. The lease clock is the
/// summary's own `updatedAt`, so a stale publication does not extend a lease.
pub(crate) struct SummaryIndex {
    legacy_periods: HashSet<String>,
    leased: HashMap<String, Vec<String>>,
}

pub(crate) fn index_summary(summary: &Value) -> SummaryIndex {
    let clock = summary
        .get("updatedAt")
        .and_then(Value::as_str)
        .and_then(jssemantics::parse_lenient_date_ms);
    let mut legacy_periods = HashSet::new();
    // `indexFor` leases per activity client: a claude row's still-valid reading
    // leases the claude adapter exactly the way a codex row's leases codex.
    let mut leased: HashMap<String, Vec<String>> = HashMap::new();
    let mut leased_seen = HashSet::new();
    for name in PERIODS {
        let Some(period) = period_named(summary, name) else {
            continue;
        };
        let Some(sessions) = period.get("sessions").and_then(Value::as_object) else {
            continue;
        };
        for (key, row) in sessions {
            let client = row.get("client").and_then(Value::as_str).unwrap_or("");
            let session_id = row.get("sessionId").and_then(Value::as_str).unwrap_or("");
            // `indexFor` gates every lookup index entry on the activity-client
            // set first: rows of other clients neither mark a period legacy nor
            // lease, but archived activity rows still mark legacy before the
            // archived skip.
            if !matches!(client, "claude" | "codex") {
                continue;
            }
            if key != &format!("{client}:{session_id}") {
                legacy_periods.insert(name.to_string());
            }
            if is_archived(row) {
                continue;
            }
            let reading = period
                .get("sessionActivity")
                .and_then(Value::as_object)
                .and_then(|activity| activity.get(key))
                .filter(|value| !value.is_null())
                .or_else(|| row.get("liveActivity"))
                .and_then(normalize_live_reading);
            let Some(reading) = reading else { continue };
            if reading.state == "unknown" {
                continue;
            }
            let valid = match clock {
                Some(clock) => jssemantics::parse_lenient_date_ms(&reading.observed_at)
                    .is_some_and(|observed| observed + LIVE_ACTIVITY_TTL_MS > clock),
                None => true,
            };
            let seen_key = (client.to_string(), session_id.to_string());
            if valid && !leased_seen.contains(&seen_key) {
                leased_seen.insert(seen_key);
                leased
                    .entry(client.to_string())
                    .or_default()
                    .push(session_id.to_string());
            }
        }
    }
    SummaryIndex {
        legacy_periods,
        leased,
    }
}

fn locations_for(
    summary: &Value,
    index: &SummaryIndex,
    client: &str,
    id: &str,
) -> Vec<(String, String)> {
    let canonical = format!("{client}:{id}");
    let mut out = Vec::new();
    for name in PERIODS {
        let Some(sessions) = period_named(summary, name)
            .and_then(|period| period.get("sessions"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        if index.legacy_periods.contains(name) {
            for (raw_key, row) in sessions {
                if row.get("client").and_then(Value::as_str) == Some(client)
                    && row.get("sessionId").and_then(Value::as_str) == Some(id)
                {
                    out.push((name.to_string(), raw_key.clone()));
                }
            }
        } else if sessions.get(&canonical).is_some_and(|row| {
            row.get("client").and_then(Value::as_str) == Some(client)
                && row.get("sessionId").and_then(Value::as_str) == Some(id)
        }) {
            out.push((name.to_string(), canonical.clone()));
        }
    }
    out
}

pub(crate) fn has_known_session(
    summary: &Value,
    index: &SummaryIndex,
    client: &str,
    id: &str,
    period: Option<&str>,
    include_archived: bool,
) -> bool {
    locations_for(summary, index, client, id)
        .into_iter()
        .any(|(name, key)| {
            period.is_none_or(|wanted| name == wanted)
                && (include_archived
                    || period_named(summary, &name)
                        .and_then(|period| period.get("sessions"))
                        .and_then(Value::as_object)
                        .and_then(|sessions| sessions.get(&key))
                        .is_some_and(|row| !is_archived(row)))
        })
}

// --- discovery ---

#[allow(clippy::too_many_arguments)]
fn accept_discovered_file(
    input: &Path,
    catalog_active: bool,
    files: &mut OrderedMap<DiscoveredFile>,
    accepted: &mut HashSet<PathBuf>,
    real_roots: &[PathBuf],
    activity: &OrderedMap<LiveReading>,
    summary: &Value,
    index: &SummaryIndex,
    now: i64,
) {
    if files.len() >= MAX_SESSIONS
        || !input
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(rollout_basename)
    {
        return;
    }
    let Some(preferred) = preferred_codex_session_file(input) else {
        return;
    };
    let id = rollout_id_for_preferred(&preferred);
    if id.is_empty()
        || (activity.map.is_empty()
            && has_known_session(summary, index, "codex", &id, Some("today"), false))
    {
        return;
    }
    let Ok(real) = std::fs::canonicalize(&preferred) else {
        return;
    };
    if !real_roots.iter().any(|root| is_path_inside(root, &real)) || !accepted.insert(real.clone())
    {
        return;
    }
    let Ok(stat) = std::fs::metadata(&real) else {
        return;
    };
    if !stat.is_file() {
        return;
    }
    let mtime = metadata_mtime_ms(&stat);
    if mtime > now + 1000 {
        return;
    }
    let stale = now - mtime > RUNNING_WINDOW_MS;
    if stale && !catalog_active && !activity.keys().any(|native_id| id.contains(native_id)) {
        return;
    }
    let native_id = crate::codexidentity::native_id_for_file(&real);
    if stale
        && !matches!(
            activity
                .get(&native_id)
                .map(|reading| reading.state.as_str()),
            Some("running" | "waiting")
        )
    {
        return;
    }
    files.insert(
        id,
        DiscoveredFile {
            file: real,
            native_id,
            last_used_at: iso(mtime),
            mtime_ms: mtime,
        },
    );
}

fn codex_catalog_rollout_paths(
    home: &Path,
    env: &HashMap<String, String>,
    ids: &[String],
    now: i64,
) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let since = (now - RUNNING_WINDOW_MS) / 1000;
    for path in crate::sessiontitles::codex_db_paths(home, env) {
        if !path.is_file() {
            continue;
        }
        let Some(db) = crate::sessiontitles::open_readonly(&path) else {
            continue;
        };
        let mut sql = String::from("SELECT id, rollout_path FROM threads WHERE updated_at >= ?");
        if !ids.is_empty() {
            sql.push_str(&format!(
                " OR id IN ({})",
                ids.iter().map(|_| "?").collect::<Vec<_>>().join(",")
            ));
        }
        sql.push_str(" ORDER BY updated_at DESC LIMIT ?");
        let Ok(mut statement) = db.prepare(&sql) else {
            continue;
        };
        let mut params: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Integer(since)];
        params.extend(ids.iter().cloned().map(rusqlite::types::Value::Text));
        params.push(rusqlite::types::Value::Integer(MAX_SESSIONS as i64));
        let Ok(rows) = statement.query_map(rusqlite::params_from_iter(params), |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get::<_, String>(1).unwrap_or_default(),
            ))
        }) else {
            continue;
        };
        for row in rows.flatten() {
            if row.1.is_empty() {
                continue;
            }
            let active = ids.iter().any(|id| id == &row.0);
            out.push((row.1, active));
        }
    }
    out
}

fn discover_files(
    home: &Path,
    env: &HashMap<String, String>,
    options: &ActivityOptions<'_>,
    activity: &OrderedMap<LiveReading>,
    summary: &Value,
    index: &SummaryIndex,
    now: i64,
) -> OrderedMap<DiscoveredFile> {
    let mut files = OrderedMap::default();
    let roots = session_roots(home, env, options);
    let real_roots = roots
        .iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .collect::<Vec<_>>();
    let mut accepted = HashSet::new();
    let ids = activity.keys().cloned().collect::<Vec<_>>();
    for (rollout, active) in codex_catalog_rollout_paths(home, env, &ids, now) {
        accept_discovered_file(
            Path::new(&rollout),
            active,
            &mut files,
            &mut accepted,
            &real_roots,
            activity,
            summary,
            index,
            now,
        );
    }
    for root in &roots {
        for offset in [0, 1] {
            let (year, month, day) = local_day_parts(now, offset);
            let dir = root.join(year).join(month).join(day);
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut names = entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| rollout_basename(name))
                .map(|name| {
                    name.strip_suffix(".zst")
                        .map(str::to_string)
                        .unwrap_or(name)
                })
                .collect::<Vec<_>>();
            names.sort();
            names.reverse();
            names.dedup();
            for name in names.into_iter().take(MAX_SESSIONS) {
                accept_discovered_file(
                    &dir.join(name),
                    false,
                    &mut files,
                    &mut accepted,
                    &real_roots,
                    activity,
                    summary,
                    index,
                    now,
                );
            }
        }
    }
    files
}

// --- T3 server activity (port of src/shared/t3/sessionActivity.js) ---

pub(crate) fn read_t3_activity(
    home: &Path,
    env: &HashMap<String, String>,
    now: i64,
    driver: &str,
    options: &ActivityOptions<'_>,
) -> OrderedMap<LiveReading> {
    let mut result = OrderedMap::default();
    if options.scoped_home {
        return result;
    }
    for file in crate::sessiontitles::discover_t3_db_paths(home, env) {
        if file.file_name().and_then(|name| name.to_str()) != Some("statev2.sqlite")
            || !file.is_file()
        {
            continue;
        }
        let runtime_file = file
            .parent()
            .map(|parent| parent.join("server-runtime.json"))
            .unwrap_or_default();
        let Ok(runtime_stat) = std::fs::metadata(&runtime_file) else {
            continue;
        };
        if runtime_stat.len() > 8192 {
            continue;
        }
        let Ok(runtime_text) = std::fs::read_to_string(&runtime_file) else {
            continue;
        };
        let Ok(runtime) = serde_json::from_str::<Value>(&runtime_text) else {
            continue;
        };
        let Some(pid) = runtime
            .get("pid")
            .and_then(Value::as_i64)
            .filter(|pid| *pid > 0 && *pid <= 2_147_483_647)
        else {
            continue;
        };
        let runtime_started = runtime
            .get("startedAt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some(started_at) = jssemantics::parse_lenient_date_ms(&runtime_started) else {
            continue;
        };
        if runtime.get("version").and_then(Value::as_i64) != Some(1) || started_at > now {
            continue;
        }
        let starts = if let Some(starts) = &options.process_starts {
            starts.clone()
        } else if let Some(batch) = options.batch {
            batch
                .borrow_mut()
                .starts(&[pid], crate::processstarts::host_platform())
        } else {
            crate::processstarts::process_starts_for_platform(
                &[pid],
                crate::processstarts::host_platform(),
            )
        };
        if starts
            .get(&pid)
            .is_none_or(|actual| *actual > started_at + 1000)
        {
            continue;
        }
        let Some(db) = crate::sessiontitles::open_readonly(&file) else {
            continue;
        };
        let completed_expression =
            if crate::sessiontitles::table_columns(&db, "orchestration_v2_projection_runs")
                .contains("completed_at")
            {
                "r.completed_at"
            } else {
                "NULL"
            };
        let kinds = REQUEST_KINDS
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            r#"
SELECT json_extract(c.payloadJson, '$.nativeThreadRef.nativeId') AS nativeId,
       c.providerStatus, c.runStatus, c.requestedAt, c.completedAt, c.deleted,
       EXISTS (
         SELECT 1 FROM orchestration_v2_projection_runtime_requests q
         JOIN orchestration_v2_projection_nodes n ON n.node_id = q.node_id
         WHERE n.provider_thread_id = c.providerThreadId AND n.run_id = c.runId
           AND q.thread_id = c.threadId AND q.status = 'pending' AND q.resolved_at IS NULL
           AND n.status = 'waiting' AND n.completed_at IS NULL
           AND q.kind IN ({kinds})
           AND json_valid(q.payload_json)
           AND json_extract(q.payload_json, '$.responseCapability.type') IN ('live', 'message')
           AND q.created_at >= ?
           AND (c.runStatus = 'running' OR (c.runStatus = 'completed' AND q.kind = 'user_input' AND json_extract(q.payload_json, '$.responseCapability.type') = 'message'))
       ) AS waiting,
       CASE WHEN c.runStatus = 'completed' THEN (
         SELECT MAX(q.resolved_at) FROM orchestration_v2_projection_runtime_requests q
         JOIN orchestration_v2_projection_nodes n ON n.node_id = q.node_id
         WHERE n.provider_thread_id = c.providerThreadId AND n.run_id = c.runId
           AND q.thread_id = c.threadId AND q.kind = 'user_input'
           AND q.status IN ('resolved', 'cancelled', 'expired') AND q.resolved_at IS NOT NULL
           AND json_valid(q.payload_json)
           AND json_extract(q.payload_json, '$.responseCapability.type') = 'message'
           AND q.created_at >= ?
       ) END AS resolvedAt
FROM (
  SELECT p.provider_thread_id AS providerThreadId, p.thread_id AS threadId,
         p.payload_json AS payloadJson, p.status AS providerStatus,
         r.run_id AS runId, r.status AS runStatus, r.requested_at AS requestedAt,
         {completed_expression} AS completedAt, t.deleted_at AS deleted
  FROM orchestration_v2_projection_provider_threads p
  JOIN orchestration_v2_projection_threads t ON t.thread_id = p.thread_id
  JOIN orchestration_v2_projection_runs r ON r.provider_thread_id = p.provider_thread_id AND r.ordinal = p.last_run_ordinal
  WHERE COALESCE(p.driver, p.provider) = ? AND json_valid(p.payload_json) AND r.requested_at >= ?
  ORDER BY p.updated_at DESC LIMIT ?
) c"#
        );
        let Ok(mut statement) = db.prepare(&sql) else {
            continue;
        };
        let mut params = REQUEST_KINDS
            .iter()
            .map(|kind| rusqlite::types::Value::Text((*kind).to_string()))
            .collect::<Vec<_>>();
        params.push(rusqlite::types::Value::Text(runtime_started.clone()));
        params.push(rusqlite::types::Value::Text(runtime_started.clone()));
        params.push(rusqlite::types::Value::Text(driver.to_string()));
        params.push(rusqlite::types::Value::Text(runtime_started));
        params.push(rusqlite::types::Value::Integer(MAX_SESSIONS as i64));
        let Ok(rows) = statement.query_map(rusqlite::params_from_iter(params), |row| {
            Ok((
                row.get::<_, Option<String>>(0).unwrap_or_default(),
                row.get::<_, Option<String>>(1).unwrap_or_default(),
                row.get::<_, Option<String>>(2).unwrap_or_default(),
                row.get::<_, Option<String>>(3).unwrap_or_default(),
                row.get::<_, Option<String>>(4).unwrap_or_default(),
                row.get::<_, Option<String>>(5).unwrap_or_default(),
                row.get::<_, i64>(6).unwrap_or(0),
                row.get::<_, Option<String>>(7).unwrap_or_default(),
            ))
        }) else {
            continue;
        };
        for row in rows.flatten() {
            let (
                Some(native_id),
                provider_status,
                run_status,
                requested_at,
                completed_at,
                deleted,
                waiting,
                resolved_at,
            ) = row
            else {
                continue;
            };
            if native_id.is_empty() || result.contains_key(&native_id) {
                continue;
            }
            // `Date.parse(row.requestedAt)` is NaN for corrupt values in JS,
            // and NaN comparisons are false — an unparseable stamp passes both
            // gates rather than discarding the row.
            let requested_ms = requested_at
                .as_deref()
                .and_then(jssemantics::parse_lenient_date_ms);
            if requested_ms.is_some_and(|requested| requested > now) {
                continue;
            }
            let terminal = matches!(
                run_status.as_deref(),
                Some("completed" | "cancelled" | "interrupted" | "failed" | "rolled_back")
            );
            let state = if truthy_string(&deleted) {
                Some("idle")
            } else if waiting != 0 && matches!(run_status.as_deref(), Some("running" | "completed"))
            {
                Some("waiting")
            } else if terminal {
                Some("idle")
            } else if provider_status.as_deref() == Some("active")
                && run_status.as_deref() == Some("running")
            {
                Some("running")
            } else {
                None
            };
            let Some(state) = state else { continue };
            let mut observed = now;
            if state == "idle" {
                let completion = completed_at
                    .as_deref()
                    .and_then(jssemantics::parse_lenient_date_ms);
                let resolved = resolved_at
                    .as_deref()
                    .and_then(jssemantics::parse_lenient_date_ms);
                observed = completion.into_iter().chain(resolved).max().unwrap_or(-1);
            }
            if observed < 0
                || observed > now
                || requested_ms.is_some_and(|requested| observed < requested)
                || observed + LIVE_ACTIVITY_TTL_MS <= now
            {
                continue;
            }
            result.insert(
                native_id,
                LiveReading {
                    state: state.to_string(),
                    observed_at: iso(observed),
                },
            );
        }
    }
    result
}

// --- transcript-derived readings ---

fn transcript_reading(
    state: &crate::sessiontitles::CodexTranscriptEvidence,
    last_used_at: &str,
    clock: i64,
) -> Option<LiveReading> {
    let modified = jssemantics::parse_lenient_date_ms(last_used_at)?;
    if modified > clock
        || clock - modified > RUNNING_WINDOW_MS
        || (state.turn_ended.is_none() && state.waiting_for_input != Some(true))
    {
        return None;
    }
    let session = serde_json::json!({
        "client":"codex", "lastUsedAt":last_used_at,
        "turnEnded": state.turn_ended, "waitingForInput": state.waiting_for_input,
    });
    let native_state =
        usage_rs::sessionlive_port::session_activity_state(session, Some(Value::from(clock)))
            .ok()?
            .as_str()?
            .to_string();
    let idle = native_state == "ended" || native_state == "idle";
    Some(LiveReading {
        state: if idle {
            String::from("idle")
        } else {
            native_state
        },
        observed_at: iso(if idle { modified } else { clock }),
    })
}

// --- candidates (port of codexActivityCandidates without the hint caches) ---

fn rollout_suffix(session_id: &str) -> &str {
    // `/^rollout-\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-(.+)$/` — fixed-width
    // timestamp digits, then the remainder as the identity hint source.
    let bytes = session_id.as_bytes();
    let prefix_len = "rollout-".len() + 4 + 1 + 2 + 1 + 2 + 1 + 2 + 1 + 2 + 1 + 2 + 1;
    if bytes.len() <= prefix_len || !session_id.starts_with("rollout-") {
        return session_id;
    }
    let digits = [
        (8usize, 4usize),
        (13, 2),
        (16, 2),
        (19, 2),
        (22, 2),
        (25, 2),
    ];
    let separators = [12usize, 15, 21, 24, 27];
    if bytes[18] != b'T'
        || !digits
            .iter()
            .all(|(start, len)| bytes[*start..*start + *len].iter().all(u8::is_ascii_digit))
        || !separators.iter().all(|at| bytes[*at] == b'-')
    {
        return session_id;
    }
    &session_id[prefix_len..]
}

fn uuid_hints(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    for start in 0..bytes.len() {
        if start + 36 > bytes.len() {
            break;
        }
        let Ok(candidate) = std::str::from_utf8(&bytes[start..start + 36]) else {
            continue;
        };
        let parts = candidate.split('-').collect::<Vec<_>>();
        if parts.len() == 5
            && parts[0].len() == 8
            && parts[1].len() == 4
            && parts[2].len() == 4
            && parts[3].len() == 4
            && parts[4].len() == 12
            && candidate.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            out.push(candidate.to_string());
        }
    }
    if out.is_empty() {
        out.push(text.to_string());
    }
    out
}

fn codex_activity_candidates(
    summary: &Value,
    index: &SummaryIndex,
    ids: impl Iterator<Item = String>,
    files: &OrderedMap<DiscoveredFile>,
) -> Vec<String> {
    let wanted: Vec<String> = ids.collect();
    let mut result: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let add = |id: &str, seen: &mut HashSet<String>, result: &mut Vec<String>| {
        if seen.insert(id.to_string()) {
            result.push(id.to_string());
        }
    };
    let mut pending: Vec<String> = Vec::new();
    for native_id in &wanted {
        let mut matched = false;
        for (id, file) in files.iter() {
            if file.native_id == *native_id
                && has_known_session(summary, index, "codex", id, None, true)
            {
                add(id, &mut seen, &mut result);
                matched = true;
            }
        }
        if matched {
            continue;
        }
        if has_known_session(summary, index, "codex", native_id, None, true) {
            add(native_id, &mut seen, &mut result);
        } else {
            pending.push(native_id.clone());
        }
    }
    if !pending.is_empty() {
        let pending_set: HashSet<&str> = pending.iter().map(String::as_str).collect();
        for name in PERIODS {
            let Some(sessions) = period_named(summary, name)
                .and_then(|period| period.get("sessions"))
                .and_then(Value::as_object)
            else {
                continue;
            };
            for row in sessions.values() {
                if row.get("client").and_then(Value::as_str) != Some("codex") || is_archived(row) {
                    continue;
                }
                let Some(session_id) = row.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                for hint in uuid_hints(rollout_suffix(session_id)) {
                    if pending_set.contains(hint.as_str()) {
                        add(session_id, &mut seen, &mut result);
                    }
                }
            }
        }
    }
    result
}

// --- metadata for pre-token rows ---

fn normalize_model(value: &Value) -> Value {
    usage_rs::port::normalize_latest_model(Some(vec![
        value.clone(),
        Value::String(String::from("codex")),
    ]))
    .unwrap_or(Value::Null)
}

fn codex_activity_catalog_metadata(
    ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
) -> (HashMap<String, Map<String, Value>>, HashMap<String, bool>) {
    let mut out = HashMap::new();
    let mut generated = HashMap::new();
    let catalog = crate::sessiontitles::read_codex_catalog(ids, home, env);
    for id in ids {
        if let Some(row) = catalog.get(id) {
            let mut meta = object();
            if !row.title.is_empty() {
                meta.insert(String::from("title"), Value::String(row.title.clone()));
            }
            if let Some(model) = &row.latest_model {
                meta.insert(String::from("latestModel"), model.clone());
            }
            if let Some(effort) = &row.reasoning_effort {
                meta.insert(String::from("reasoningEffort"), effort.clone());
            }
            generated.insert(id.clone(), row.generated);
            out.insert(id.clone(), meta);
        }
    }
    (out, generated)
}

// --- read ---

pub(crate) fn read_codex_session_activity(
    summary: &Value,
    home: &Path,
    env: &HashMap<String, String>,
    cache: &mut crate::sessiontitles::SessionTitleCache,
    now: i64,
    options: &ActivityOptions<'_>,
) -> CodexActivity {
    let index = index_summary(summary);
    let t3 = read_t3_activity(home, env, now, "codex", options);
    let files = discover_files(home, env, options, &t3, summary, &index, now);
    let mut readings = OrderedMap::default();
    let candidates = codex_activity_candidates(summary, &index, t3.keys().cloned(), &files);
    let codex_home = codex_home_dir(home, env);
    for id in candidates {
        let file = files
            .get(&id)
            .map(|file| file.file.clone())
            .or_else(|| crate::codexidentity::codex_session_file(&codex_home, &id));
        let native_id = files
            .get(&id)
            .map(|file| file.native_id.clone())
            .or_else(|| {
                file.as_deref()
                    .map(crate::codexidentity::native_id_for_file)
            })
            .unwrap_or_default();
        let mut reading = t3.get(&native_id).cloned();
        if reading.as_ref().is_some_and(|value| value.state == "idle") {
            let mut modified = files.get(&id).map(|file| file.mtime_ms);
            if modified.is_none() {
                modified = file
                    .as_ref()
                    .and_then(|path| std::fs::metadata(path).ok())
                    .map(|stat| metadata_mtime_ms(&stat));
            }
            if let (Some(modified), Some(old)) = (
                modified,
                reading
                    .as_ref()
                    .and_then(|value| jssemantics::parse_lenient_date_ms(&value.observed_at)),
            ) && modified > old
            {
                // A newer transcript supersedes a terminal T3 observation; the
                // replacement is the transcript reading even when that is no
                // evidence at all (failed scans read as an empty state).
                let evidence = file
                    .as_deref()
                    .and_then(|path| cache.scan_codex_activity_state(path))
                    .unwrap_or_default();
                reading = transcript_reading(&evidence, &iso(modified), now);
            }
        }
        if let Some(reading) = reading {
            readings.insert(id, reading);
        }
    }
    let ids = files
        .iter()
        .filter(|(id, file)| {
            !file.native_id.is_empty()
                && !has_known_session(summary, &index, "codex", id, Some("today"), false)
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    let (metadata, generated) = codex_activity_catalog_metadata(&ids, home, env);
    let (t3_titles, _) = crate::sessiontitles::read_t3_session_meta(&ids, "codex", home, env);
    let mut sessions = object();
    for id in &ids {
        let Some(file) = files.get(id) else { continue };
        // A failed scan is an empty evidence object in JS (`readCodexSessionState`
        // catches and returns `{}`); it must not skip a row a registry reading
        // still supports.
        let state = cache
            .scan_codex_activity_state(&file.file)
            .unwrap_or_default();
        let t3_reading = t3.get(&file.native_id);
        let mut reading = readings.get(id).cloned();
        if reading.is_none() {
            reading = match t3_reading {
                Some(t3_reading)
                    if t3_reading.state == "idle"
                        && jssemantics::parse_lenient_date_ms(&t3_reading.observed_at)
                            .is_some_and(|observed| file.mtime_ms > observed) =>
                {
                    None
                }
                other => other.cloned(),
            };
        }
        // A resumed historical rollout can report a question before today's
        // first token. Project that protocol state onto its accounting rows —
        // deliberately without adopting it as this row's own liveActivity.
        if reading.is_none()
            && has_known_session(summary, &index, "codex", id, None, true)
            && let Some(native_reading) = transcript_reading(&state, &file.last_used_at, now)
        {
            readings.insert(id.clone(), native_reading);
        }
        if state.turn_ended != Some(false) && reading.is_none() {
            continue;
        }
        let mut row = object();
        row.insert(String::from("client"), Value::String(String::from("codex")));
        row.insert(String::from("sessionId"), Value::String(id.clone()));
        row.insert(
            String::from("nativeSessionId"),
            Value::String(file.native_id.clone()),
        );
        row.insert(String::from("totalTokens"), Value::from(0));
        row.insert(String::from("costUsd"), Value::from(0));
        row.insert(String::from("models"), Value::Object(object()));
        row.insert(String::from("native"), Value::Bool(true));
        row.insert(String::from("tokenDataUnavailable"), Value::Bool(true));
        row.insert(String::from("sessionDetailAvailable"), Value::Bool(true));
        row.insert(
            String::from("lastUsedAt"),
            Value::String(file.last_used_at.clone()),
        );
        row.insert(
            String::from("lastMessageAt"),
            Value::String(file.last_used_at.clone()),
        );
        if let Some(meta) = metadata.get(id) {
            for (key, value) in meta {
                row.insert(key.clone(), value.clone());
            }
        }
        if generated.get(id) != Some(&true)
            && let Some(title) = t3_titles.get(id)
        {
            row.insert(String::from("title"), Value::String(title.clone()));
        }
        if let Some(ended) = state.turn_ended {
            row.insert(String::from("turnEnded"), Value::Bool(ended));
        }
        if let Some(waiting) = state.waiting_for_input {
            row.insert(String::from("waitingForInput"), Value::Bool(waiting));
        }
        if let Some(model) = &state.latest_model {
            row.insert(String::from("latestModel"), normalize_model(model));
        }
        if let Some(effort) = &state.reasoning_effort {
            row.insert(String::from("reasoningEffort"), effort.clone());
        }
        if let Some(reading) = &reading {
            row.insert(String::from("liveActivity"), reading.value());
        }
        let row_value = Value::Object(row);
        let activity_state = usage_rs::sessionlive_port::session_activity_state(
            row_value.clone(),
            Some(Value::from(now)),
        )
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default();
        if matches!(activity_state.as_str(), "running" | "waiting") {
            sessions.insert(format!("codex:{id}"), row_value);
        }
    }
    CodexActivity { readings, sessions }
}

// --- projection (port of projectSessionActivity) ---

pub(crate) fn compact_activity(period: &Value, clock: i64) -> Map<String, Value> {
    let mut out = object();
    if let Some(readings) = period.get("sessionActivity").and_then(Value::as_object) {
        for (key, reading) in readings {
            if reading
                .get("observedAt")
                .and_then(Value::as_str)
                .and_then(jssemantics::parse_lenient_date_ms)
                .is_some_and(|observed| observed + LIVE_ACTIVITY_TTL_MS > clock)
            {
                out.insert(key.clone(), reading.clone());
            }
        }
    }
    out
}

fn session_with_overlay(period: &Value, key: &str, row: &Value) -> Value {
    // `sessionWithActivity` without an explicit clock reads the wall clock only
    // inside `canReplaceLiveActivity`, exactly like the JS default parameter.
    usage_rs::sessionlive_port::session_with_activity(
        period.clone(),
        Value::String(key.to_string()),
        row.clone(),
        None,
    )
    .unwrap_or_else(|_| row.clone())
}

pub(crate) fn activity_entries(
    summary: &Value,
    index: &SummaryIndex,
    client: &str,
    ids: impl Iterator<Item = String>,
) -> Vec<(String, String, Value)> {
    let mut selected: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for id in ids {
        if seen.insert(id.clone()) {
            selected.push(id);
        }
    }
    if let Some(leased) = index.leased.get(client) {
        for id in leased {
            if seen.insert(id.clone()) {
                selected.push(id.clone());
            }
        }
    }
    let mut out = Vec::new();
    for id in selected {
        for (name, key) in locations_for(summary, index, client, &id) {
            let Some(period) = period_named(summary, &name) else {
                continue;
            };
            let Some(row) = period
                .get("sessions")
                .and_then(Value::as_object)
                .and_then(|sessions| sessions.get(&key))
            else {
                continue;
            };
            let merged = session_with_overlay(period, &key, row);
            if is_archived(&merged) {
                continue;
            }
            out.push((name, key, merged));
        }
    }
    out
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

pub(crate) fn native_sessions_for_period(
    summary: &Value,
    index: &SummaryIndex,
    client: &str,
    sessions: &Map<String, Value>,
    name: &str,
) -> Map<String, Value> {
    let mut out = object();
    for (key, row) in sessions {
        let Some(id) = row.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if has_known_session(summary, index, client, id, Some(name), false) {
            continue;
        }
        let mut linked = row.as_object().cloned().unwrap_or_default();
        if let Some(previous) = summary
            .get("nativeSessions")
            .and_then(Value::as_object)
            .and_then(|native| native.get(name))
            .and_then(Value::as_object)
            .and_then(|rows| rows.get(key))
        {
            if !truthy(linked.get("t3ThreadId")) && truthy(previous.get("t3ThreadId")) {
                linked.insert(
                    String::from("t3ThreadId"),
                    previous.get("t3ThreadId").cloned().unwrap_or(Value::Null),
                );
            }
            if !truthy(linked.get("parentSessionId")) && truthy(previous.get("parentSessionId")) {
                linked.insert(
                    String::from("parentSessionId"),
                    previous
                        .get("parentSessionId")
                        .cloned()
                        .unwrap_or(Value::Null),
                );
                if truthy(previous.get("parentClient")) {
                    linked.insert(
                        String::from("parentClient"),
                        previous.get("parentClient").cloned().unwrap_or(Value::Null),
                    );
                }
                if truthy(previous.get("t3ParentLink")) {
                    linked.insert(String::from("t3ParentLink"), Value::Bool(true));
                }
            }
        }
        out.insert(key.clone(), Value::Object(linked));
    }
    out
}

fn strip_clock_fields(value: &Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .iter()
                .filter(|(key, _)| {
                    !matches!(key.as_str(), "observedAt" | "lastUsedAt" | "lastMessageAt")
                })
                .map(|(key, value)| (key.clone(), strip_clock_fields(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(strip_clock_fields).collect()),
        other => other.clone(),
    }
}

fn codex_only(view: Option<&Value>) -> Map<String, Value> {
    view.and_then(Value::as_object)
        .map(|rows| {
            rows.iter()
                .filter(|(_, row)| row.get("client").and_then(Value::as_str) == Some("codex"))
                .map(|(key, row)| (key.clone(), row.clone()))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn project_codex_session_activity(
    summary: &Value,
    activity: &CodexActivity,
    now: i64,
) -> Option<Value> {
    let index = index_summary(summary);
    let mut next: Option<Value> = None;
    let entries = activity_entries(summary, &index, "codex", activity.readings.keys().cloned());
    for name in NATIVE_PERIODS {
        let mut sessions: Option<Map<String, Value>> = None;
        for (_, key, session) in entries
            .iter()
            .filter(|(entry_name, _, _)| entry_name.as_str() == name)
        {
            if session.get("client").and_then(Value::as_str) != Some("codex")
                || is_archived(session)
            {
                continue;
            }
            let session_id = session
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let reading = activity.readings.get(session_id);
            let previous = session.get("liveActivity");
            let state = reading
                .map(|value| value.state.as_str())
                .unwrap_or("unknown");
            let observed_at = if state == "idle" && reading.is_some() {
                reading
                    .map(|value| value.observed_at.clone())
                    .unwrap_or_default()
            } else {
                iso(now)
            };
            if previous.is_some_and(|value| {
                value.get("state").and_then(Value::as_str) == Some(state)
                    && value.get("observedAt").and_then(Value::as_str) == Some(observed_at.as_str())
            }) {
                continue;
            }
            if (reading.is_none()
                && previous.is_none_or(|value| {
                    value.get("state").and_then(Value::as_str) == Some("unknown")
                }))
                || (previous
                    .is_some_and(|value| value.get("state").and_then(Value::as_str) == Some(state))
                    && (state == "unknown"
                        || previous
                            .and_then(|value| value.get("observedAt"))
                            .and_then(Value::as_str)
                            .and_then(jssemantics::parse_lenient_date_ms)
                            .is_some_and(|at| now - at < RENEW_INTERVAL_MS)))
            {
                continue;
            }
            let period = period_named(summary, name)
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let map = sessions.get_or_insert_with(|| compact_activity(&period, now));
            let live = serde_json::json!({"state":state,"observedAt":observed_at});
            map.insert(key.clone(), live);
        }
        if let Some(map) = sessions {
            let base = next.take().unwrap_or_else(|| summary.clone());
            let mut object = base.as_object().cloned().unwrap_or_default();
            let mut period = period_named(summary, name)
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}))
                .as_object()
                .cloned()
                .unwrap_or_default();
            period.insert(String::from("sessionActivity"), Value::Object(map));
            object.insert(String::from(name), Value::Object(period));
            next = Some(Value::Object(object));
        }
    }
    let source = next.clone().unwrap_or_else(|| summary.clone());
    let old_native = summary.get("nativeSessions");
    let mut by_period = object();
    for name in NATIVE_PERIODS {
        by_period.insert(
            String::from(name),
            Value::Object(native_sessions_for_period(
                summary,
                &index,
                "codex",
                &activity.sessions,
                name,
            )),
        );
    }
    let changed = NATIVE_PERIODS.iter().any(|name| {
        let old = codex_only(
            old_native
                .and_then(Value::as_object)
                .and_then(|native| native.get(*name)),
        );
        serde_json::to_string(&strip_clock_fields(&Value::Object(old))).unwrap_or_default()
            != serde_json::to_string(&strip_clock_fields(&by_period[*name])).unwrap_or_default()
    });
    let renew = codex_only(
        old_native
            .and_then(Value::as_object)
            .and_then(|native| native.get("today")),
    )
    .values()
    .any(|session| {
        if let Some(live) = session.get("liveActivity") {
            live.get("observedAt")
                .and_then(Value::as_str)
                .and_then(jssemantics::parse_lenient_date_ms)
                .is_some_and(|at| now - at >= RENEW_INTERVAL_MS)
        } else {
            let key = format!(
                "codex:{}",
                session
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            );
            let fresh = activity
                .sessions
                .get(&key)
                .and_then(|row| row.get("lastUsedAt"))
                .and_then(Value::as_str)
                .and_then(jssemantics::parse_lenient_date_ms);
            let old = session
                .get("lastUsedAt")
                .and_then(Value::as_str)
                .and_then(jssemantics::parse_lenient_date_ms);
            matches!((fresh, old), (Some(fresh), Some(old)) if fresh - old >= RENEW_INTERVAL_MS)
        }
    });
    if changed || renew {
        let mut object = source.as_object().cloned().unwrap_or_default();
        // `{...summary.nativeSessions}`: pre-existing keys (and their positions)
        // survive; each period's codex rows are replaced in place.
        let mut native = old_native
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for name in NATIVE_PERIODS {
            let mut existing = Map::new();
            if let Some(rows) = old_native
                .and_then(Value::as_object)
                .and_then(|value| value.get(name))
                .and_then(Value::as_object)
            {
                for (key, row) in rows {
                    if row.get("client").and_then(Value::as_str) != Some("codex") {
                        existing.insert(key.clone(), row.clone());
                    }
                }
            }
            if let Some(rows) = by_period.get(name).and_then(Value::as_object) {
                for (key, row) in rows {
                    existing.insert(key.clone(), row.clone());
                }
            }
            native.insert(String::from(name), Value::Object(existing));
        }
        object.insert(String::from("nativeSessions"), Value::Object(native));
        next = Some(Value::Object(object));
    }
    if let Some(value) = next.as_mut()
        && let Some(object) = value.as_object_mut()
    {
        object.insert(String::from("updatedAt"), Value::String(iso(now)));
    }
    next
}

// --- materialize (port of materializeActivity) ---

pub(crate) fn materialize_activity(summary: &Value) -> Value {
    let mut updates: Vec<(String, Value, bool)> = Vec::new();
    for name in PERIODS {
        let Some(period) = period_named(summary, name) else {
            continue;
        };
        if period.get("sessionActivity").is_none() {
            continue;
        }
        let mut next_period = period.as_object().cloned().unwrap_or_default();
        let mut sessions = period
            .get("sessions")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(activity) = period.get("sessionActivity").and_then(Value::as_object) {
            for key in activity.keys() {
                if let Some(row) = sessions.get(key).cloned() {
                    sessions.insert(key.clone(), session_with_overlay(period, key, &row));
                }
            }
        }
        next_period.insert(String::from("sessions"), Value::Object(sessions));
        next_period.shift_remove("sessionActivity");
        updates.push((
            name.to_string(),
            Value::Object(next_period),
            range_held(summary, name),
        ));
    }
    if updates.is_empty() {
        return summary.clone();
    }
    let mut result = summary.as_object().cloned().unwrap_or_default();
    let mut ranges = summary
        .get("nativeRanges")
        .and_then(Value::as_object)
        .cloned();
    for (name, period, in_ranges) in updates {
        if in_ranges {
            if let Some(map) = ranges.as_mut() {
                map.insert(name, period);
            }
        } else {
            result.insert(name, period);
        }
    }
    if let Some(map) = ranges {
        result.insert(String::from("nativeRanges"), Value::Object(map));
    }
    Value::Object(result)
}

/// Test-only composition of the read→project→materialize→restore primitives;
/// production orchestration (chained with the claude adapter) lives in collect.rs.
#[cfg(test)]
pub(crate) fn refresh_codex_session_activity(
    summary: &Value,
    home: &Path,
    env: &HashMap<String, String>,
    cache: &mut crate::sessiontitles::SessionTitleCache,
    now: i64,
    options: &ActivityOptions<'_>,
) -> Value {
    let original_updated_at = summary.get("updatedAt").cloned();
    let activity = read_codex_session_activity(summary, home, env, cache, now, options);
    let projected =
        project_codex_session_activity(summary, &activity, now).unwrap_or_else(|| summary.clone());
    let mut result = materialize_activity(&projected);
    // Activity is observed after the scans; it must not re-date their
    // accounting snapshot. The collector restores the original stamp even when
    // the projection renewed its own clock (`collector.js` return statement).
    if let Some(updated_at) = original_updated_at
        && let Some(object) = result.as_object_mut()
    {
        object.insert(String::from("updatedAt"), updated_at);
    }
    result
}

pub(crate) fn current_time_ms() -> i64 {
    now_system_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1791460800000; // 2026-10-08T12:00:00.000Z
    const BOOT: i64 = NOW - 120_000;
    const NATIVE: &str = "11111111-1111-4111-8111-111111111111";

    fn entry(kind: &str, payload: Value) -> String {
        serde_json::json!({"type":kind,"payload":payload}).to_string()
    }

    fn started() -> String {
        entry("event_msg", serde_json::json!({"type":"task_started"}))
    }

    fn question() -> String {
        entry(
            "response_item",
            serde_json::json!({"type":"function_call","name":"request_user_input","call_id":"question","arguments":"PRIVATE question"}),
        )
    }

    fn answer() -> String {
        entry(
            "response_item",
            serde_json::json!({"type":"function_call_output","call_id":"question","output":"PRIVATE answer"}),
        )
    }

    fn completed() -> String {
        entry("event_msg", serde_json::json!({"type":"task_complete"}))
    }

    struct Fixture {
        root: PathBuf,
        file: PathBuf,
        id: String,
    }

    fn day_dir(root: &Path, clock: i64, offset: i64) -> PathBuf {
        let (year, month, day) = local_day_parts(clock, offset);
        root.join(".codex/sessions")
            .join(year)
            .join(month)
            .join(day)
    }

    fn fixture() -> Fixture {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "tm-codex-activity-test-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = day_dir(&root, NOW, 0);
        std::fs::create_dir_all(&dir).unwrap();
        let id = format!("rollout-2026-10-08T12-00-00-{NATIVE}");
        let file = dir.join(format!("{id}.jsonl"));
        Fixture { root, file, id }
    }

    impl Fixture {
        fn write(&self, lines: &[String], mtime: i64) {
            let mut content = entry("session_meta", serde_json::json!({"id":NATIVE}));
            for line in lines {
                content.push('\n');
                content.push_str(line);
            }
            content.push('\n');
            std::fs::write(&self.file, content).unwrap();
            std::fs::File::open(&self.file)
                .unwrap()
                .set_modified(
                    std::time::UNIX_EPOCH + std::time::Duration::from_millis(mtime as u64),
                )
                .unwrap();
        }

        fn cleanup(&self) {
            std::fs::remove_dir_all(&self.root).unwrap();
        }
    }

    fn empty_summary() -> Value {
        serde_json::json!({"today":{"sessions":{}},"month":{"sessions":{}},"allTime":{"sessions":{}}})
    }

    fn usage_summary(id: &str) -> Value {
        let key = format!("codex:{id}");
        let row = serde_json::json!({"client":"codex","sessionId":id,"totalTokens":100,"lastUsedAt":iso(NOW)});
        serde_json::json!({
            "today":{"sessions":{key.clone():row.clone()}},
            "month":{"sessions":{key.clone():row.clone()}},
            "allTime":{"sessions":{key:row}},
        })
    }

    fn default_cache() -> crate::sessiontitles::SessionTitleCache {
        crate::sessiontitles::SessionTitleCache::default()
    }

    fn read(summary: &Value, fixture: &Fixture, now: i64) -> CodexActivity {
        let mut cache = default_cache();
        read_codex_session_activity(
            summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            now,
            &ActivityOptions::default(),
        )
    }

    /// Mirror of the JS fixture T3 store: one active provider thread with a
    /// pending user_input request whose response capability is live.
    fn write_t3_store(root: &Path, native_id: &str) -> PathBuf {
        let dir = root.join(".t3/userdata");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("server-runtime.json"),
            serde_json::json!({"version":1,"pid":1234,"startedAt":iso(BOOT)}).to_string(),
        )
        .unwrap();
        let db_path = dir.join("statev2.sqlite");
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, title TEXT, deleted_at TEXT, updated_at TEXT);
             CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, driver TEXT, provider TEXT, status TEXT, last_run_ordinal INTEGER, updated_at TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_runs (run_id TEXT PRIMARY KEY, provider_thread_id TEXT, ordinal INTEGER, status TEXT, requested_at TEXT, completed_at TEXT);
             CREATE TABLE orchestration_v2_projection_nodes (node_id TEXT PRIMARY KEY, thread_id TEXT, provider_thread_id TEXT, run_id TEXT, status TEXT, completed_at TEXT);
             CREATE TABLE orchestration_v2_projection_runtime_requests (node_id TEXT, thread_id TEXT, status TEXT, resolved_at TEXT, kind TEXT, created_at TEXT, payload_json TEXT);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?, ?, NULL, ?)",
            rusqlite::params!["app", "T3 title", iso(NOW)],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                "provider",
                "app",
                "codex",
                "custom-codex",
                "active",
                1,
                iso(NOW),
                serde_json::json!({"nativeThreadRef":{"nativeId":native_id}}).to_string()
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, provider_thread_id, ordinal, status, requested_at) VALUES (?, ?, ?, ?, ?)",
            rusqlite::params!["run", "provider", 1, "running", iso(NOW - 5000)],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_nodes VALUES (?, ?, ?, ?, ?, NULL)",
            rusqlite::params!["node", "app", "provider", "run", "waiting"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests VALUES (?, ?, ?, NULL, ?, ?, ?)",
            rusqlite::params![
                "node",
                "app",
                "pending",
                "user_input",
                iso(NOW - 1000),
                serde_json::json!({"responseCapability":{"type":"live"},"prompt":"PRIVATE"}).to_string()
            ],
        )
        .unwrap();
        db.close().unwrap();
        db_path
    }

    fn t3_options() -> ActivityOptions<'static> {
        ActivityOptions {
            process_starts: Some(HashMap::from([(1234, BOOT - 1000)])),
            ..ActivityOptions::default()
        }
    }

    fn write_catalog(root: &Path, native_id: &str, rollout: &Path, updated_at: i64) {
        let db_path = root.join(".codex/state_5.sqlite");
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE threads (id TEXT, rollout_path TEXT, updated_at INTEGER, title TEXT)",
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES (?, ?, ?, ?)",
            rusqlite::params![
                native_id,
                rollout.to_string_lossy(),
                updated_at,
                "Native title"
            ],
        )
        .unwrap();
        db.close().unwrap();
    }

    #[test]
    fn discovery_admits_plain_and_compressed_rollouts_inside_roots() {
        let fixture = fixture();
        fixture.write(&[started()], NOW);
        let summary = empty_summary();
        let index = index_summary(&summary);
        let found = discover_files(
            &fixture.root,
            &HashMap::new(),
            &ActivityOptions::default(),
            &OrderedMap::default(),
            &summary,
            &index,
            NOW,
        );
        assert!(found.contains_key(&fixture.id));
        fixture.cleanup();
    }

    #[test]
    fn pre_token_question_row_shape_and_privacy_without_any_reading() {
        let fixture = fixture();
        fixture.write(&[started(), question()], NOW);
        let summary = empty_summary();
        let activity = read(&summary, &fixture, NOW);
        let key = format!("codex:{}", fixture.id);
        let row = activity.sessions.get(&key).unwrap();
        assert_eq!(row.get("totalTokens").and_then(Value::as_i64), Some(0));
        assert_eq!(row.get("costUsd").and_then(Value::as_f64), Some(0.0));
        assert_eq!(row.get("native"), Some(&Value::Bool(true)));
        assert_eq!(row.get("tokenDataUnavailable"), Some(&Value::Bool(true)));
        assert_eq!(row.get("waitingForInput"), Some(&Value::Bool(true)));
        assert_eq!(row.get("turnEnded"), Some(&Value::Bool(false)));
        // No T3/registry reading exists for a brand-new transcript, and the
        // pre-token loop never adopts the transcript fallback for the row
        // itself — waitingForInput alone carries the waiting display state.
        assert_eq!(row.get("liveActivity"), None);
        let keys = row.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(
            keys,
            vec![
                "client",
                "sessionId",
                "nativeSessionId",
                "totalTokens",
                "costUsd",
                "models",
                "native",
                "tokenDataUnavailable",
                "sessionDetailAvailable",
                "lastUsedAt",
                "lastMessageAt",
                "turnEnded",
                "waitingForInput",
                "reasoningEffort",
            ]
        );
        // `task_started` resets the effort reading to a present null: the key
        // exists even though no turn_context ever supplied a value.
        assert_eq!(row.get("reasoningEffort"), Some(&Value::Null));
        assert!(!serde_json::to_string(row).unwrap().contains("PRIVATE"));
        let projected = project_codex_session_activity(&summary, &activity, NOW).unwrap();
        assert!(
            projected["nativeSessions"]["today"]
                .as_object()
                .unwrap()
                .contains_key(&key)
        );
        assert_eq!(projected["today"]["sessions"].as_object().unwrap().len(), 0);
        fixture.cleanup();
    }

    #[test]
    fn native_row_disappears_when_unarchived_usage_exists() {
        let fixture = fixture();
        fixture.write(&[started()], NOW);
        let key = format!("codex:{}", fixture.id);
        let summary = usage_summary(&fixture.id);
        let activity = read(&summary, &fixture, NOW);
        assert!(!activity.sessions.contains_key(&key));
        let projected = project_codex_session_activity(&summary, &activity, NOW)
            .unwrap_or_else(|| summary.clone());
        assert!(
            projected["nativeSessions"]["today"]
                .as_object()
                .is_none_or(|rows| !rows.contains_key(&key))
        );
        fixture.cleanup();
    }

    #[test]
    fn archived_known_usage_does_not_hide_a_resumed_native_question() {
        let fixture = fixture();
        fixture.write(&[started(), question()], NOW);
        let mut summary = usage_summary(&fixture.id);
        for name in ["today", "month", "allTime"] {
            summary[name]["sessions"][format!("codex:{}", fixture.id)]["archived"] =
                Value::Bool(true);
        }
        let key = format!("codex:{}", fixture.id);
        let activity = read(&summary, &fixture, NOW);
        assert_eq!(
            activity
                .sessions
                .get(&key)
                .and_then(|row| row.get("waitingForInput")),
            Some(&Value::Bool(true)),
            "an archived accounting row is not unarchived usage, so the native row survives"
        );
        fixture.cleanup();
    }

    #[test]
    fn t3_waiting_running_idle_and_expiry_follow_server_contract() {
        let fixture = fixture();
        fixture.write(&[started()], NOW - 2000);
        write_t3_store(&fixture.root, NATIVE);
        write_catalog(&fixture.root, NATIVE, &fixture.file, NOW / 1000);
        let options = t3_options();
        let mut cache = default_cache();
        let summary = usage_summary(&fixture.id);
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &options,
        );
        assert_eq!(
            activity
                .readings
                .get(&fixture.id)
                .map(|reading| reading.state.as_str()),
            Some("waiting")
        );
        let serialized = serde_json::to_string(
            &activity
                .readings
                .iter()
                .map(|(key, reading)| (key.clone(), reading.value()))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(!serialized.contains("PRIVATE"));

        // Resolving the request without a transcript write returns to running.
        let db_path = fixture.root.join(".t3/userdata/statev2.sqlite");
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_runtime_requests SET status = 'resolved'",
            [],
        )
        .unwrap();
        db.close().unwrap();
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &options,
        );
        assert_eq!(
            activity
                .readings
                .get(&fixture.id)
                .map(|reading| reading.state.as_str()),
            Some("running")
        );

        // A terminal run reports idle at its completion time, never the clock —
        // as long as the transcript did not move past that completion.
        fixture.write(&[started()], NOW - 2000);
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_runs SET status = 'completed', completed_at = ?",
            rusqlite::params![iso(NOW - 1000)],
        )
        .unwrap();
        db.close().unwrap();
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &options,
        );
        let reading = activity.readings.get(&fixture.id).unwrap();
        assert_eq!(reading.state, "idle");
        assert_eq!(reading.observed_at, iso(NOW - 1000));

        // The terminal observation expires with the live TTL.
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW + 31_000,
            &options,
        );
        assert!(activity.readings.get(&fixture.id).is_none());
        fixture.cleanup();
    }

    #[test]
    fn t3_runtime_validation_rejects_bad_incarnations() {
        let fixture = fixture();
        fixture.write(&[started()], NOW);
        write_t3_store(&fixture.root, NATIVE);
        let summary = usage_summary(&fixture.id);
        let t3 = read_t3_activity(&fixture.root, &HashMap::new(), NOW, "codex", &t3_options());
        assert_eq!(
            t3.get(NATIVE).map(|reading| reading.state.as_str()),
            Some("waiting")
        );

        // No process probe match, a too-late process start and scoped homes all
        // invalidate the server incarnation.
        for starts in [HashMap::new(), HashMap::from([(1234, NOW)])] {
            let options = ActivityOptions {
                process_starts: Some(starts),
                ..ActivityOptions::default()
            };
            assert!(
                read_t3_activity(&fixture.root, &HashMap::new(), NOW, "codex", &options).len() == 0
            );
        }
        let scoped = ActivityOptions {
            scoped_home: true,
            ..t3_options()
        };
        assert!(read_t3_activity(&fixture.root, &HashMap::new(), NOW, "codex", &scoped).len() == 0);

        // A missing database with a leftover runtime marker never probes at all.
        std::fs::rename(
            fixture.root.join(".t3/userdata/statev2.sqlite"),
            fixture.root.join(".t3/userdata/statev2.sqlite.removed"),
        )
        .unwrap();
        assert!(
            read_t3_activity(&fixture.root, &HashMap::new(), NOW, "codex", &t3_options()).len()
                == 0
        );
        let _ = summary;
        fixture.cleanup();
    }

    #[test]
    fn newer_transcript_supersedes_terminal_t3_observation() {
        let fixture = fixture();
        fixture.write(&[started()], NOW - 2000);
        write_t3_store(&fixture.root, NATIVE);
        write_catalog(&fixture.root, NATIVE, &fixture.file, NOW / 1000);
        let db_path = fixture.root.join(".t3/userdata/statev2.sqlite");
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_runs SET status = 'completed', completed_at = ?",
            rusqlite::params![iso(NOW - 1000)],
        )
        .unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_runtime_requests SET status = 'resolved'",
            [],
        )
        .unwrap();
        db.close().unwrap();
        let options = t3_options();
        let summary = usage_summary(&fixture.id);

        // The transcript is older than the terminal observation: T3 idle stays.
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &options,
        );
        assert_eq!(
            activity
                .readings
                .get(&fixture.id)
                .map(|reading| reading.state.as_str()),
            Some("idle")
        );

        // A newer transcript reporting an open question supersedes it.
        fixture.write(&[started(), question()], NOW + 2000);
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW + 12_000,
            &options,
        );
        assert_eq!(
            activity
                .readings
                .get(&fixture.id)
                .map(|reading| reading.state.as_str()),
            Some("waiting")
        );
        fixture.cleanup();
    }

    #[test]
    fn completed_transcript_idle_observation_does_not_renew_across_reads() {
        let fixture = fixture();
        fixture.write(&[completed()], NOW);
        let mut summary = usage_summary(&fixture.id);
        summary["today"] = serde_json::json!({"sessions":{}});
        let mut first_summary = summary.clone();
        let mut observed = Vec::new();
        for offset in [1000i64, 12_000, 23_000] {
            let clock = NOW + offset;
            let activity = read(&first_summary, &fixture, clock);
            let next = project_codex_session_activity(&first_summary, &activity, clock)
                .unwrap_or_else(|| first_summary.clone());
            let live = next["month"]["sessionActivity"][format!("codex:{}", fixture.id)]
                .get("observedAt")
                .and_then(Value::as_str)
                .map(str::to_string);
            observed.push(live);
            first_summary = next;
        }
        assert_eq!(
            observed,
            vec![Some(iso(NOW)), Some(iso(NOW)), Some(iso(NOW)),],
            "an idle observation keeps the transcript completion time instead of renewing"
        );
        fixture.cleanup();
    }

    #[test]
    fn vanished_readings_clear_leases_as_unknown() {
        let fixture = fixture();
        fixture.write(&[started()], NOW);
        write_t3_store(&fixture.root, NATIVE);
        write_catalog(&fixture.root, NATIVE, &fixture.file, NOW / 1000);
        let options = t3_options();
        let summary = usage_summary(&fixture.id);
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &options,
        );
        let projected = project_codex_session_activity(&summary, &activity, NOW).unwrap();
        let key = format!("codex:{}", fixture.id);
        assert_eq!(
            projected["today"]["sessionActivity"][&key]["state"],
            Value::String(String::from("waiting"))
        );

        // The server incarnation disappears: the still-leased row must publish
        // one explicit unknown instead of silently keeping the stale lease.
        std::fs::remove_file(fixture.root.join(".t3/userdata/server-runtime.json")).unwrap();
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &projected,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW + 1000,
            &options,
        );
        assert!(activity.readings.get(&fixture.id).is_none());
        let cleared = project_codex_session_activity(&projected, &activity, NOW + 1000).unwrap();
        assert_eq!(
            cleared["today"]["sessionActivity"][&key]["state"],
            Value::String(String::from("unknown"))
        );
        fixture.cleanup();
    }

    #[test]
    fn discovery_rejects_outside_symlink_and_future_files() {
        let fixture = fixture();
        fixture.write(&[started(), question()], NOW);
        let summary = empty_summary();
        let index = index_summary(&summary);
        let scan = || {
            discover_files(
                &fixture.root,
                &HashMap::new(),
                &ActivityOptions::default(),
                &OrderedMap::default(),
                &summary,
                &index,
                NOW,
            )
        };
        assert!(scan().contains_key(&fixture.id));

        // A future mtime is not evidence yet.
        fixture.write(&[started(), question()], NOW + 2000);
        assert!(!scan().contains_key(&fixture.id));

        // A symlink resolving outside every real root is rejected.
        fixture.write(&[started(), question()], NOW);
        let outside = fixture.root.join("outside.jsonl");
        std::fs::write(&outside, format!("{}\n", started())).unwrap();
        std::fs::remove_file(&fixture.file).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, &fixture.file).unwrap();
            std::fs::File::open(&outside)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(NOW as u64))
                .unwrap();
            assert!(!scan().contains_key(&fixture.id));
        }
        fixture.cleanup();
    }

    #[test]
    fn stale_files_need_a_live_t3_reading_even_with_catalog_rows() {
        let fixture = fixture();
        fixture.write(&[started(), question()], NOW - RUNNING_WINDOW_MS - 1000);
        let summary = empty_summary();
        let index = index_summary(&summary);
        let scan = |activity: &OrderedMap<LiveReading>, now: i64| {
            discover_files(
                &fixture.root,
                &HashMap::new(),
                &ActivityOptions::default(),
                activity,
                &summary,
                &index,
                now,
            )
        };
        let none = OrderedMap::default();
        assert!(
            !scan(&none, NOW).contains_key(&fixture.id),
            "a quiet file outside the running window is not discovery evidence"
        );
        // A fresh catalog row alone does not admit a stale file either: the
        // second staleness gate still wants a running/waiting T3 reading.
        write_catalog(&fixture.root, NATIVE, &fixture.file, NOW / 1000);
        assert!(!scan(&none, NOW).contains_key(&fixture.id));
        // With a live waiting reading the same file is admitted, because the
        // rollout filename already hints at the native id.
        let mut activity = OrderedMap::default();
        activity.insert(
            String::from(NATIVE),
            LiveReading {
                state: String::from("waiting"),
                observed_at: iso(NOW),
            },
        );
        assert!(scan(&activity, NOW).contains_key(&fixture.id));
        fixture.cleanup();
    }

    #[test]
    fn catalog_confirms_stale_candidates_whose_filenames_hint_nothing() {
        let fixture = fixture();
        // The rollout basename carries no native id hint; only the catalog row
        // ties it to the T3 native identity.
        let id = "rollout-2026-10-08T12-00-00-plainlabel";
        let file = fixture.file.with_file_name(format!("{id}.jsonl"));
        std::fs::write(
            &file,
            format!(
                "{}\n{}\n{}\n",
                entry("session_meta", serde_json::json!({"id":NATIVE})),
                started(),
                question()
            ),
        )
        .unwrap();
        std::fs::File::open(&file)
            .unwrap()
            .set_modified(
                std::time::UNIX_EPOCH
                    + std::time::Duration::from_millis((NOW - RUNNING_WINDOW_MS - 1000) as u64),
            )
            .unwrap();
        write_catalog(&fixture.root, NATIVE, &file, NOW / 1000);
        let mut activity = OrderedMap::default();
        activity.insert(
            String::from(NATIVE),
            LiveReading {
                state: String::from("waiting"),
                observed_at: iso(NOW),
            },
        );
        let summary = empty_summary();
        let index = index_summary(&summary);
        let found = discover_files(
            &fixture.root,
            &HashMap::new(),
            &ActivityOptions::default(),
            &activity,
            &summary,
            &index,
            NOW,
        );
        assert!(
            found.contains_key(id),
            "catalogActive bypasses the filename-hint gate so the header can verify"
        );
        fixture.cleanup();
    }

    #[test]
    fn compressed_rollout_reads_identity_and_corrupt_fails_closed() {
        let fixture = fixture();
        let plain = format!(
            "{}\n{}\n{}\n",
            entry("session_meta", serde_json::json!({"id":NATIVE})),
            started(),
            question()
        );
        let compressed = zstd::encode_all(std::io::Cursor::new(plain.as_bytes()), 3).unwrap();
        let zst_path = fixture.file.with_extension("jsonl.zst");
        std::fs::write(&zst_path, &compressed).unwrap();
        std::fs::File::open(&zst_path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(NOW as u64))
            .unwrap();
        let summary = empty_summary();
        let activity = read(&summary, &fixture, NOW);
        let key = format!("codex:{}", fixture.id);
        assert_eq!(
            activity
                .sessions
                .get(&key)
                .and_then(|row| row.get("waitingForInput")),
            Some(&Value::Bool(true)),
            "a valid compressed transcript reads identity and question state"
        );

        // Corruption of the compressed bytes is not a question, a title or an
        // identity: the row disappears rather than inventing state.
        std::fs::write(&zst_path, b"not a zstd frame at all").unwrap();
        std::fs::File::open(&zst_path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(NOW as u64))
            .unwrap();
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &ActivityOptions::default(),
        );
        assert!(!activity.sessions.contains_key(&key));
        fixture.cleanup();
    }

    #[test]
    fn multi_uuid_filename_candidates_require_header_identity() {
        let fixture = fixture();
        write_t3_store(&fixture.root, NATIVE);
        let other = "22222222-2222-4222-8222-222222222222";
        let id = format!("rollout-2026-10-08T12-00-00-{other}-{NATIVE}");
        let file = fixture.file.with_file_name(format!("{id}.jsonl"));
        std::fs::write(
            &file,
            format!(
                "{}\n{}\n",
                entry("session_meta", serde_json::json!({"id":NATIVE})),
                started()
            ),
        )
        .unwrap();
        std::fs::File::open(&file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(NOW as u64))
            .unwrap();
        let key = format!("codex:{id}");
        let row = serde_json::json!({"client":"codex","sessionId":id,"totalTokens":100,"lastUsedAt":iso(NOW)});
        let summary = serde_json::json!({
            "today":{"sessions":{key.clone():row.clone()}},
            "month":{"sessions":{key.clone():row.clone()}},
            "allTime":{"sessions":{key:row}},
        });
        let options = t3_options();
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &options,
        );
        assert_eq!(
            activity
                .readings
                .get(&id)
                .map(|reading| reading.state.as_str()),
            Some("waiting"),
            "the matching header identity verifies the filename candidate"
        );

        // A header that disagrees with the T3 native id is not proof.
        std::fs::write(
            &file,
            format!(
                "{}\n{}\n",
                entry("session_meta", serde_json::json!({"id":other})),
                started()
            ),
        )
        .unwrap();
        std::fs::File::open(&file)
            .unwrap()
            .set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_millis((NOW + 1) as u64),
            )
            .unwrap();
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &options,
        );
        assert!(activity.readings.get(&id).is_none());
        fixture.cleanup();
    }

    #[test]
    fn pre_token_row_lifecycle_ends_with_the_answered_turn() {
        let fixture = fixture();
        fixture.write(&[started(), question()], NOW);
        let summary = empty_summary();
        let key = format!("codex:{}", fixture.id);
        let activity = read(&summary, &fixture, NOW);
        assert!(activity.sessions.contains_key(&key));
        // Once the answer lands and the turn completes, nothing keeps the
        // native row alive: no usage, no open turn, no pending question.
        fixture.write(&[started(), question(), answer(), completed()], NOW + 1000);
        let mut cache = default_cache();
        let activity = read_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW + 1000,
            &ActivityOptions::default(),
        );
        assert!(!activity.sessions.contains_key(&key));
        fixture.cleanup();
    }

    #[test]
    fn refresh_restores_the_accounting_updated_at() {
        let fixture = fixture();
        fixture.write(&[started(), question()], NOW);
        let mut summary = empty_summary();
        summary["updatedAt"] = Value::String(iso(NOW - 5000));
        let mut cache = default_cache();
        let refreshed = refresh_codex_session_activity(
            &summary,
            &fixture.root,
            &HashMap::new(),
            &mut cache,
            NOW,
            &ActivityOptions::default(),
        );
        assert_eq!(
            refreshed["updatedAt"],
            Value::String(iso(NOW - 5000)),
            "activity must not re-date the accounting snapshot"
        );
        assert!(
            refreshed["nativeSessions"]["today"]
                .as_object()
                .unwrap()
                .contains_key(&format!("codex:{}", fixture.id))
        );
        // Materialize leaves no sessionActivity overlay maps behind.
        for name in ["today", "month", "allTime"] {
            assert!(refreshed[name].get("sessionActivity").is_none(), "{name}");
        }
        fixture.cleanup();
    }

    #[test]
    fn rollout_basename_matches_the_js_regex_edges() {
        assert!(rollout_basename("rollout-x.jsonl"));
        assert!(rollout_basename("rollout-x.jsonl.zst"));
        assert!(rollout_basename("rollout-a.b.jsonl"));
        assert!(!rollout_basename("rollout-.jsonl"));
        assert!(!rollout_basename("rollout-.jsonl.zst"));
        assert!(!rollout_basename("rollout-x.json"));
        assert!(!rollout_basename("x-rollout-x.jsonl"));
        assert!(!rollout_basename("rollout-x.zst"));
    }

    #[test]
    fn rollout_suffix_requires_fixed_width_date_digits() {
        assert_eq!(rollout_suffix("rollout-2026-10-08T12-00-00-aaaa"), "aaaa");
        assert_eq!(
            rollout_suffix("rollout-2026-10-08T12-00-0x-aaaa"),
            "rollout-2026-10-08T12-00-0x-aaaa"
        );
        assert_eq!(rollout_suffix("rollout-short"), "rollout-short");
    }
}
