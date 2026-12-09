//! Port of `src/shared/providers/codex/localUsageStore.js` and the pure parts
//! of `localUsage.js`: the SQLite ledger that records Codex thread token usage
//! observed through the app-server lane, and the view builder that turns ledger
//! rows into today/month/allTime periods merged into the main usage wire.
//!
//! Headless evidence: agent.js never sets `codexLocalUsageEnabled` or
//! `codexDotsVisible`, so both default to enabled and collector.js:1789 merges
//! this view into every tick's periods.

use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn database_path(shared_dir: &Path) -> PathBuf {
    shared_dir.join("codex-local-usage.sqlite")
}

/// JS `usageCounters`: strict validation of one RPC tokenUsage object.
/// Returns `{input, cacheRead, cacheWrite, output, reasoning, total}` or None.
pub fn usage_counters(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let int = |key: &str| -> Option<i64> {
        let v = obj.get(key)?.as_i64()?;
        (v >= 0).then_some(v)
    };
    let input_tokens = int("inputTokens")?;
    let cached = int("cachedInputTokens")?;
    let output_tokens = int("outputTokens")?;
    let reasoning = int("reasoningOutputTokens")?;
    let total = int("totalTokens")?;
    let write = obj
        .get("cacheWriteInputTokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if write < 0
        || cached + write > input_tokens
        || reasoning > output_tokens
        || total != input_tokens + output_tokens
    {
        return None;
    }
    Some(json!({
        "input": input_tokens - cached - write,
        "cacheRead": cached,
        "cacheWrite": write,
        "output": output_tokens,
        "reasoning": reasoning,
        "total": total,
    }))
}

pub struct LocalUsageStore {
    path: PathBuf,
    conn: Option<Connection>,
    closed: bool,
}

const SCHEMA: &str = "
  CREATE TABLE IF NOT EXISTS threads (
    account_key TEXT NOT NULL, thread_id TEXT NOT NULL, metadata TEXT NOT NULL,
    checkpoint TEXT, PRIMARY KEY (account_key, thread_id)
  );
  CREATE TABLE IF NOT EXISTS requests (
    account_key TEXT NOT NULL, thread_id TEXT NOT NULL, checkpoint_total INTEGER NOT NULL,
    observed_at TEXT NOT NULL, turn_id TEXT NOT NULL, model TEXT NOT NULL, cwd TEXT NOT NULL, usage TEXT NOT NULL,
    PRIMARY KEY (account_key, thread_id, checkpoint_total)
  );
  CREATE INDEX IF NOT EXISTS requests_thread ON requests(thread_id, observed_at);
  CREATE TABLE IF NOT EXISTS observer (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1), owner TEXT NOT NULL,
    pid INTEGER NOT NULL, expires_at INTEGER NOT NULL
  );
  CREATE TABLE IF NOT EXISTS agent_observer_intent (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1), pid INTEGER NOT NULL, expires_at INTEGER NOT NULL
  );
";

impl LocalUsageStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            conn: None,
            closed: false,
        }
    }

    /// JS `open(write)`: read-only opens of a missing database yield None;
    /// write opens create the parent directory and the schema.
    fn open(&mut self, write: bool) -> Option<&Connection> {
        if self.closed {
            return None;
        }
        if self.conn.is_some() {
            return self.conn.as_ref();
        }
        if !write && !self.path.exists() {
            return None;
        }
        if let Some(parent) = self.path.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            return None;
        }
        let conn = Connection::open(&self.path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        }
        conn.busy_timeout(std::time::Duration::from_millis(2000))
            .ok()?;
        conn.execute_batch(SCHEMA).ok()?;
        self.conn = Some(conn);
        self.conn.as_ref()
    }

    /// JS `observe`: record one thread observation. Rejects non-monotonic or
    /// replayed counters, nativeBacked threads, and overlapping input charges;
    /// only the incremental part of the last request is attributed.
    #[allow(clippy::too_many_arguments)]
    pub fn observe(
        &mut self,
        account_key: &str,
        thread_id: &str,
        metadata: &Value,
        token_usage_last: &Value,
        token_usage_total: &Value,
        turn_id: &str,
        model: &str,
        cwd: &str,
        baseline_only: bool,
        observed_at: &str,
    ) -> bool {
        let mut last = match usage_counters(token_usage_last) {
            Some(v) => v,
            None => return false,
        };
        let total = match usage_counters(token_usage_total) {
            Some(v) => v,
            None => return false,
        };
        let keys = ["input", "cacheRead", "cacheWrite", "output", "reasoning"];
        if account_key.is_empty()
            || thread_id.is_empty()
            || turn_id.is_empty()
            || model.is_empty()
            || keys.iter().any(|key| {
                last.get(key).and_then(Value::as_i64).unwrap_or(0)
                    > total.get(key).and_then(Value::as_i64).unwrap_or(0)
            })
        {
            return false;
        }
        if self.open(true).is_none() {
            return false;
        }
        let conn = self.conn.as_ref().unwrap();
        let previous: Option<(Option<String>, String)> = conn
            .query_row(
                "SELECT checkpoint, metadata FROM threads WHERE account_key = ? AND thread_id = ?",
                [account_key, thread_id],
                |row| Ok((row.get(0).ok().flatten(), row.get(1)?)),
            )
            .ok();
        if let Some((_, prev_metadata)) = &previous {
            let parsed: Value = serde_json::from_str(prev_metadata).unwrap_or_else(|_| json!({}));
            if parsed.get("nativeBacked") == Some(&json!(true)) {
                return false;
            }
        }
        let checkpoint: Option<Value> = previous
            .as_ref()
            .and_then(|(cp, _)| cp.as_deref())
            .and_then(|cp| serde_json::from_str(cp).ok());
        let total_total = total.get("total").and_then(Value::as_i64).unwrap_or(0);
        if let Some(cp) = &checkpoint {
            let cp_total = cp.get("total").and_then(Value::as_i64).unwrap_or(0);
            if total_total <= cp_total {
                return false;
            }
            let monotonic = keys.iter().all(|key| {
                total.get(key).and_then(Value::as_i64).unwrap_or(0)
                    >= cp.get(key).and_then(Value::as_i64).unwrap_or(0)
            });
            if !monotonic {
                return false;
            }
            let last_total = last.get("total").and_then(Value::as_i64).unwrap_or(0);
            if total_total - cp_total < last_total {
                let mut delta = serde_json::Map::new();
                let mut overflow = false;
                for key in [
                    "input",
                    "cacheRead",
                    "cacheWrite",
                    "output",
                    "reasoning",
                    "total",
                ] {
                    let d = total.get(key).and_then(Value::as_i64).unwrap_or(0)
                        - cp.get(key).and_then(Value::as_i64).unwrap_or(0);
                    if d > last.get(key).and_then(Value::as_i64).unwrap_or(0) {
                        overflow = true;
                    }
                    delta.insert(String::from(key), json!(d));
                }
                if overflow {
                    return false;
                }
                last = Value::Object(delta);
            }
        }
        let checkpoint_json = serde_json::to_string(&total).unwrap_or_default();
        let metadata_json = serde_json::to_string(metadata).unwrap_or_default();
        let _ = conn.execute(
            "INSERT INTO threads VALUES (?, ?, ?, ?)
             ON CONFLICT(account_key, thread_id) DO UPDATE SET metadata = excluded.metadata, checkpoint = excluded.checkpoint",
            rusqlite::params![account_key, thread_id, metadata_json, checkpoint_json],
        );
        let last_total = last.get("total").and_then(Value::as_i64).unwrap_or(0);
        if !baseline_only && last_total > 0 {
            let usage_json = serde_json::to_string(&last).unwrap_or_default();
            let _ = conn.execute(
                "INSERT OR IGNORE INTO requests VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                rusqlite::params![
                    account_key,
                    thread_id,
                    total_total,
                    observed_at,
                    turn_id,
                    model,
                    cwd,
                    usage_json
                ],
            );
        }
        !baseline_only && last_total > 0
    }

    /// JS `rows()`: every request joined with its thread metadata, ordered by
    /// observed_at then checkpoint_total, metadata spread first then explicit
    /// fields (explicit keys win in JS object spread order).
    /// JS `updateThread`: merge one metadata patch into the stored thread row;
    /// reports whether the serialized metadata actually changed. Missing rows
    /// are a no-op, matching the JS `previous &&` chain.
    pub fn update_thread(&mut self, account_key: &str, thread_id: &str, patch: &Value) -> bool {
        let Some(conn) = self.open(false) else {
            return false;
        };
        let mut stmt = match conn
            .prepare("SELECT metadata FROM threads WHERE account_key = ?1 AND thread_id = ?2")
        {
            Ok(stmt) => stmt,
            Err(_) => return false,
        };
        let previous: Option<Value> = stmt
            .query_row(rusqlite::params![account_key, thread_id], |row| {
                row.get::<_, String>(0)
            })
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok());
        let Some(previous) = previous else {
            return false;
        };
        let mut next = previous.clone();
        if let (Some(base), Some(overlay)) = (next.as_object_mut(), patch.as_object()) {
            for (key, value) in overlay {
                base.insert(key.clone(), value.clone());
            }
        }
        if next == previous {
            return false;
        }
        // JS wraps read+write in BEGIN IMMEDIATE: the metadata merge must not
        // interleave with another process writing the same row.
        let ok = conn.execute_batch("BEGIN IMMEDIATE").is_ok()
            && conn
                .execute(
                    "UPDATE threads SET metadata = ?1 WHERE account_key = ?2 AND thread_id = ?3",
                    rusqlite::params![
                        serde_json::to_string(&next).unwrap_or_default(),
                        account_key,
                        thread_id
                    ],
                )
                .is_ok()
            && conn.execute_batch("COMMIT").is_ok();
        if !ok {
            let _ = conn.execute_batch("ROLLBACK");
        }
        ok
    }

    /// JS `claimObserver`: singleton lease with a 30s expiry. Allowed when the
    /// row is absent, owned by the same caller, expired, or its pid is dead.
    pub fn claim_observer(
        &mut self,
        owner: &str,
        pid: i64,
        at_ms: i64,
        alive: impl Fn(i64) -> bool,
    ) -> bool {
        let Some(conn) = self.open(true) else {
            return false;
        };
        // JS BEGIN IMMEDIATE around check+insert: two processes racing the
        // lease must serialize on the singleton row, not both read it absent.
        if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            return false;
        }
        let previous = conn
            .query_row(
                "SELECT owner, pid, expires_at FROM observer WHERE singleton = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .ok();
        let allowed = match &previous {
            None => true,
            Some((owner_, _, _)) if owner_ == owner => true,
            Some((_, _, expires_at)) if *expires_at <= at_ms => true,
            Some((_, pid_, _)) => !alive(*pid_),
        };
        if allowed {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO observer VALUES (1, ?1, ?2, ?3)",
                rusqlite::params![owner, pid, at_ms + 30000],
            );
        }
        let _ = conn.execute_batch("COMMIT");
        allowed
    }

    pub fn release_observer(&mut self, owner: &str) {
        if let Some(conn) = self.open(false) {
            let _ = conn.execute(
                "DELETE FROM observer WHERE owner = ?1",
                rusqlite::params![owner],
            );
        }
    }

    pub fn request_agent_observer(&mut self, pid: i64, at_ms: i64) {
        if let Some(conn) = self.open(true) {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO agent_observer_intent VALUES (1, ?1, ?2)",
                rusqlite::params![pid, at_ms + 60000],
            );
        }
    }

    pub fn agent_observer_requested(&mut self, at_ms: i64) -> bool {
        let Some(conn) = self.open(false) else {
            return false;
        };
        conn.query_row(
            "SELECT expires_at FROM agent_observer_intent WHERE singleton = 1",
            [],
            |row| row.get::<_, i64>(0),
        )
        .is_ok_and(|expires_at| expires_at > at_ms)
    }

    pub fn release_agent_observer(&mut self, pid: i64) {
        if let Some(conn) = self.open(false) {
            let _ = conn.execute(
                "DELETE FROM agent_observer_intent WHERE pid = ?1",
                rusqlite::params![pid],
            );
        }
    }

    pub fn rows(&mut self) -> Vec<Value> {
        let Some(conn) = self.open(false) else {
            return Vec::new();
        };
        let mut stmt = match conn.prepare(
            "SELECT r.*, t.metadata FROM requests r JOIN threads t
             ON r.account_key = t.account_key AND r.thread_id = t.thread_id
             ORDER BY r.observed_at, r.checkpoint_total",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(1)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })
        .map(|mapped| {
            mapped
                .filter_map(|r| r.ok())
                .map(
                    |(thread_id, observed_at, turn_id, model, cwd, usage, metadata)| {
                        let mut out =
                            serde_json::from_str::<Value>(&metadata).unwrap_or_else(|_| json!({}));
                        if let Some(obj) = out.as_object_mut() {
                            obj.insert(String::from("threadId"), json!(thread_id));
                            obj.insert(String::from("turnId"), json!(turn_id));
                            obj.insert(String::from("model"), json!(model));
                            obj.insert(String::from("cwd"), json!(cwd));
                            obj.insert(String::from("observedAt"), json!(observed_at));
                            obj.insert(
                                String::from("usage"),
                                serde_json::from_str::<Value>(&usage).unwrap_or_else(|_| json!({})),
                            );
                        }
                        out
                    },
                )
                .collect()
        })
        .unwrap_or_default()
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.conn = None;
    }
}

/// JS `estimatedCost`: price one usage bucket; missing/negative rates count as
/// unpriced tokens rather than zero cost.
pub fn estimated_cost(usage: &Value, pricing: Option<&Value>) -> (f64, f64) {
    let total = usage.get("total").and_then(Value::as_f64).unwrap_or(0.0);
    let Some(pricing) = pricing else {
        return (0.0, total);
    };
    let mut cost = 0.0;
    let mut unpriced = 0.0;
    for (field, rate) in [
        ("input", "inputCostPerToken"),
        ("cacheRead", "cacheReadInputTokenCost"),
        ("cacheWrite", "cacheCreationInputTokenCost"),
        ("output", "outputCostPerToken"),
    ] {
        let amount = usage.get(field).and_then(Value::as_f64).unwrap_or(0.0);
        if amount == 0.0 {
            continue;
        }
        match pricing.get(rate).and_then(Value::as_f64) {
            Some(price) if price >= 0.0 => cost += amount * price,
            _ => unpriced += amount,
        }
    }
    (cost, unpriced)
}

fn local_midnight_ms(year: i64, month: u32, day: u32) -> i64 {
    let date = jiff::civil::date(year as i16, month as i8, day as i8);
    let zoned = jiff::tz::TimeZone::system()
        .to_zoned(date.at(0, 0, 0, 0))
        .expect("system timezone resolves civil midnight");
    zoned.timestamp().as_millisecond() as i64
}

fn local_ymd(ms: i64) -> (i64, u32, u32) {
    let zoned = jiff::Timestamp::from_millisecond(ms)
        .expect("ms in jiff range")
        .to_zoned(jiff::tz::TimeZone::system());
    (
        zoned.year() as i64,
        zoned.month() as u32,
        zoned.day() as u32,
    )
}

fn local_day_key(ms: i64) -> String {
    let (y, m, d) = local_ymd(ms);
    format!("{y}-{m:02}-{d:02}")
}

/// JS `buildLocalUsageView`: turn ledger rows into today/month/allTime periods,
/// per-day graph contributions and the session key list. Mirrors the exact
/// skip rules, entry shape and session metadata injection in localUsage.js.
pub fn build_local_usage_view(
    rows: &[Value],
    now_ms: i64,
    all_time_since: &str,
    native_period: Option<&Value>,
    pricing_by_model: &std::collections::HashMap<String, Option<Value>>,
    projects_enabled: bool,
    project_identity: &(dyn Fn(&str) -> Value + Send + Sync),
) -> Value {
    let (y, m, d) = local_ymd(now_ms);
    let today_start = local_midnight_ms(y, m, d);
    let month_start = local_midnight_ms(y, m, 1);
    let since = jssemantics::parse_iso_ms(all_time_since).unwrap_or(0);

    // UUIDs of native-backed sessions: any codex session id or embedded UUID.
    let mut native_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some(period) = native_period
        && let Some(sessions) = period.get("sessions").and_then(Value::as_object)
    {
        let uuid_re =
            regex::Regex::new("[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}").expect("uuid regex");
        for session in sessions.values() {
            if session.get("client").and_then(Value::as_str) != Some("codex") {
                continue;
            }
            if let Some(id) = session.get("nativeSessionId").and_then(Value::as_str) {
                native_ids.insert(String::from(id));
            }
            if let Some(id) = session.get("sessionId").and_then(Value::as_str) {
                for hit in uuid_re.find_iter(id) {
                    native_ids.insert(String::from(hit.as_str()));
                }
            }
        }
    }

    let mut entries: Vec<Value> = Vec::new();
    let mut metadata: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    let mut session_key_order: Vec<String> = Vec::new();
    let mut days: Vec<Value> = Vec::new();

    for row in rows {
        let thread_id = row.get("threadId").and_then(Value::as_str).unwrap_or("");
        if native_ids.contains(thread_id) || row.get("nativeBacked") == Some(&json!(true)) {
            continue;
        }
        let observed = row.get("observedAt").and_then(Value::as_str).unwrap_or("");
        let at = jssemantics::parse_iso_ms(observed).unwrap_or(-1);
        if at < 0 || at > now_ms {
            continue;
        }
        let usage = row.get("usage").cloned().unwrap_or_else(|| json!({}));
        let model = row.get("model").and_then(Value::as_str).unwrap_or("");
        let pricing = if model == "unknown" {
            None
        } else {
            pricing_by_model
                .get(&model.to_lowercase())
                .cloned()
                .flatten()
        };
        let (cost, unpriced) = estimated_cost(&usage, pricing.as_ref());

        let mut entry = serde_json::Map::new();
        entry.insert(String::from("client"), json!("codex"));
        entry.insert(String::from("provider"), json!("openai"));
        entry.insert(String::from("sessionId"), json!(thread_id));
        entry.insert(String::from("model"), json!(model));
        if let Some(obj) = usage.as_object() {
            for (key, value) in obj {
                entry.insert(key.clone(), value.clone());
            }
        }
        let output = usage.get("output").and_then(Value::as_i64).unwrap_or(0)
            - usage.get("reasoning").and_then(Value::as_i64).unwrap_or(0);
        entry.insert(String::from("output"), json!(output));
        entry.insert(String::from("cost"), json!(cost));
        if unpriced > 0.0 {
            entry.insert(String::from("unpricedTokens"), json!(unpriced));
        }
        entry.insert(String::from("messageCount"), json!(1));
        entry.insert(
            String::from("sessionTitle"),
            row.get("title").cloned().unwrap_or_else(|| json!("")),
        );
        entry.insert(String::from("startedAt"), json!(observed));
        entry.insert(String::from("lastUsedAt"), json!(observed));
        if projects_enabled
            && let Some(obj) =
                project_identity(row.get("cwd").and_then(Value::as_str).unwrap_or("")).as_object()
        {
            for (key, value) in obj {
                entry.insert(key.clone(), value.clone());
            }
        }
        entry.remove("total");
        entries.push(Value::Object(entry));

        if !metadata.contains_key(thread_id) {
            session_key_order.push(String::from(thread_id));
        }
        metadata.insert(String::from(thread_id), row.clone());

        // graph contributions: per local day per model token/cost/message sums
        let date = local_day_key(at);
        let mut day = days
            .iter_mut()
            .find(|day| day.get("date") == Some(&json!(date.clone())));
        if day.is_none() {
            days.push(json!({"date": date, "clients": []}));
            day = days.last_mut();
        }
        let day = day.expect("day just inserted");
        let clients = day
            .get_mut("clients")
            .and_then(Value::as_array_mut)
            .expect("clients array");
        let position = clients
            .iter()
            .position(|item| item.get("modelId") == Some(&json!(model)));
        if position.is_none() {
            clients.push(json!({
                "client": "codex", "modelId": model,
                "tokens": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "reasoning": 0},
                "cost": 0, "messages": 0
            }));
        }
        let index = position.unwrap_or(clients.len() - 1);
        let item = &mut clients[index];
        let cost_now = item.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
        let prev_unpriced = item
            .get("unpricedTokens")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let messages_now = item.get("messages").and_then(Value::as_i64).unwrap_or(0);
        {
            let tokens = item
                .get_mut("tokens")
                .and_then(Value::as_object_mut)
                .expect("tokens");
            for key in ["input", "output", "cacheRead", "cacheWrite", "reasoning"] {
                let amount = if key == "output" {
                    usage.get("output").and_then(Value::as_i64).unwrap_or(0)
                        - usage.get("reasoning").and_then(Value::as_i64).unwrap_or(0)
                } else {
                    usage.get(key).and_then(Value::as_i64).unwrap_or(0)
                };
                let current = tokens.get(key).and_then(Value::as_i64).unwrap_or(0);
                tokens.insert(String::from(key), json!(current + amount));
            }
        }
        let item_obj = item.as_object_mut().expect("model object");
        item_obj.insert(String::from("cost"), json!(cost_now + cost));
        if unpriced > 0.0 {
            item_obj.insert(
                String::from("unpricedTokens"),
                json!(prev_unpriced + unpriced),
            );
        }
        item_obj.insert(String::from("messages"), json!(messages_now + 1));
    }

    let period = |start: i64| -> Value {
        let filtered: Vec<Value> = entries
            .iter()
            .filter(|entry| {
                jssemantics::parse_iso_ms(
                    entry
                        .get("lastUsedAt")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                )
                .map(|at| at >= start)
                .unwrap_or(false)
            })
            .cloned()
            .collect();
        let mut result = usage_rs::port::extract_usage_from_tokscale(Some(vec![json!({
            "entries": filtered
        })]))
        .unwrap_or_else(|_| json!({}));
        if let Some(sessions) = result.get_mut("sessions").and_then(Value::as_object_mut) {
            for session in sessions.values_mut() {
                let id = session
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let Some(row) = metadata.get(id) else {
                    continue;
                };
                session
                    .as_object_mut()
                    .expect("session object")
                    .insert(String::from("usageSource"), json!("codex-dots-local"));
                session
                    .as_object_mut()
                    .expect("session object")
                    .insert(String::from("usageCoverage"), json!("observed-only"));
                session.as_object_mut().expect("session object").insert(
                    String::from("turnEnded"),
                    json!(row.get("turnEnded") == Some(&json!(true))),
                );
                session.as_object_mut().expect("session object").insert(
                    String::from("contextTokens"),
                    json!(
                        row.get("contextTokens")
                            .and_then(Value::as_i64)
                            .unwrap_or(0)
                    ),
                );
                session.as_object_mut().expect("session object").insert(
                    String::from("contextWindow"),
                    json!(
                        row.get("contextWindow")
                            .and_then(Value::as_i64)
                            .unwrap_or(0)
                    ),
                );
            }
        }
        result
    };

    let session_keys: Vec<Value> = session_key_order
        .iter()
        .map(|id| json!(format!("codex:{id}")))
        .collect();
    json!({
        "today": period(today_start),
        "month": period(month_start),
        "allTime": period(since),
        "graph": { "contributions": days },
        "sessionKeys": session_keys,
    })
}

// ---- model pricing resolution (localUsage.js pricingCache) ----

const MAX_PRICING_LOOKUPS_PER_TICK: usize = 4;
const PRICING_CACHE_MAX: usize = 256;

struct PricingCacheEntry {
    pricing: Option<Value>,
    until_ms: i64,
    inserted: u64,
}

static PRICING_CACHE: std::sync::LazyLock<std::sync::Mutex<Vec<(String, PricingCacheEntry)>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));
static PRICING_CURSOR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PRICING_INSERT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn pricing_cache_key(revision: &str, model: &str) -> String {
    format!("{revision}:{model}")
}

fn pricing_cache_get(key: &str) -> Option<(Option<Value>, i64)> {
    let cache = PRICING_CACHE.lock().expect("pricing cache poisoned");
    cache
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, entry)| (entry.pricing.clone(), entry.until_ms))
}

fn pricing_cache_set(key: &str, pricing: Option<Value>, until_ms: i64) {
    let mut cache = PRICING_CACHE.lock().expect("pricing cache poisoned");
    if let Some(existing) = cache.iter_mut().find(|(k, _)| k == key) {
        existing.1 = PricingCacheEntry {
            pricing,
            until_ms,
            inserted: existing.1.inserted,
        };
    } else {
        let inserted = PRICING_INSERT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        cache.push((
            String::from(key),
            PricingCacheEntry {
                pricing,
                until_ms,
                inserted,
            },
        ));
    }
    // JS Map eviction removes the oldest inserted entry once size exceeds 256.
    while cache.len() > PRICING_CACHE_MAX {
        let oldest = cache
            .iter()
            .enumerate()
            .min_by_key(|(_, (_, entry))| entry.inserted)
            .map(|(index, _)| index)
            .unwrap_or(0);
        cache.remove(oldest);
    }
}

/// JS `lookupModelPricing`: `tokscale --offline pricing <id> --json --no-spinner`.
pub async fn lookup_model_pricing(
    command: &crate::tokscale::TokscaleCommand,
    model: &str,
    timeout_ms: u64,
) -> Result<Value, String> {
    let id = model.trim();
    if id.is_empty() {
        return Err(String::from("lookupModelPricing: modelId is required"));
    }
    let args = vec![
        String::from("--offline"),
        String::from("pricing"),
        String::from(id),
        String::from("--json"),
        String::from("--no-spinner"),
    ];
    crate::tokscale::run_json(command, &args, timeout_ms).await
}

/// JS `refreshModelPricing`: failure retries in 30s and keeps any cached rate;
/// success retries in 300s. A transport error never erases a known price.
pub async fn refresh_model_pricing(
    command: &crate::tokscale::TokscaleCommand,
    model: &str,
    revision: &str,
    timeout_ms: u64,
    now_ms: i64,
) -> Option<Value> {
    let key = pricing_cache_key(revision, model);
    let mut retry_ms = 30_000;
    let lookup = lookup_model_pricing(command, model, timeout_ms).await;
    let pricing = match lookup {
        Ok(output) => {
            let pricing = output
                .get("pricing")
                .cloned()
                .filter(|value| !value.is_null());
            if pricing.is_some() {
                retry_ms = 300_000;
            }
            pricing
        }
        Err(_) => pricing_cache_get(&key).and_then(|(cached, _)| cached),
    };
    pricing_cache_set(&key, pricing.clone(), now_ms + retry_ms);
    pricing
}

/// JS `resolveLocalUsagePricing`: bounded serial catalog lookups rotating
/// through pending models so failures cannot starve later models.
pub async fn resolve_local_usage_pricing(
    rows: &[Value],
    command: &crate::tokscale::TokscaleCommand,
    revision: &str,
    timeout_ms: u64,
    now_ms: i64,
) -> std::collections::HashMap<String, Option<Value>> {
    let mut result: std::collections::HashMap<String, Option<Value>> =
        std::collections::HashMap::new();
    let mut models: Vec<String> = Vec::new();
    for row in rows {
        let model = row
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if !models.contains(&model) {
            models.push(model);
        }
    }
    let mut pending: Vec<usize> = Vec::new();
    for (index, model) in models.iter().enumerate() {
        if model == "unknown" {
            result.insert(model.clone(), None);
            continue;
        }
        let key = pricing_cache_key(revision, model);
        match pricing_cache_get(&key) {
            Some((pricing, until)) if until > now_ms => {
                result.insert(model.clone(), pricing);
            }
            cached => {
                result.insert(model.clone(), cached.and_then(|(pricing, _)| pricing));
                pending.push(index);
            }
        }
    }
    // Rotate: sort pending by distance from the cursor in model order.
    let start = PRICING_CURSOR.load(std::sync::atomic::Ordering::Relaxed) % models.len().max(1);
    pending.sort_by_key(|index| (index + models.len() - start) % models.len().max(1));
    for index in pending.iter().take(MAX_PRICING_LOOKUPS_PER_TICK) {
        PRICING_CURSOR.store(index + 1, std::sync::atomic::Ordering::Relaxed);
        let pricing =
            refresh_model_pricing(command, &models[*index], revision, timeout_ms, now_ms).await;
        result.insert(models[*index].clone(), pricing);
    }
    result
}

/// JS `readLocalUsageView`: open the ledger, resolve pricing, build the view.
#[allow(clippy::too_many_arguments)]
pub async fn read_local_usage_view(
    shared_dir: &Path,
    command: &crate::tokscale::TokscaleCommand,
    now_ms: i64,
    all_time_since: &str,
    native_period: Option<&Value>,
    revision: &str,
    pricing_timeout_ms: u64,
    projects_enabled: bool,
    project_identity: &(dyn Fn(&str) -> Value + Send + Sync),
) -> Value {
    let mut store = LocalUsageStore::new(database_path(shared_dir));
    let rows = store.rows();
    let pricing_by_model = if rows.is_empty() {
        std::collections::HashMap::new()
    } else {
        resolve_local_usage_pricing(&rows, command, revision, pricing_timeout_ms, now_ms).await
    };
    let view = build_local_usage_view(
        &rows,
        now_ms,
        all_time_since,
        native_period,
        &pricing_by_model,
        projects_enabled,
        project_identity,
    );
    store.close();
    view
}

/// Test-only seed: the cache is process-global like the JS module Map, so
/// collector integration tests pre-seed it instead of depending on subprocess
/// startup finishing inside the production 1500ms pricing deadline.
#[cfg(test)]
pub(crate) fn seed_pricing_cache_for_test(
    revision: &str,
    model: &str,
    pricing: Value,
    until_ms: i64,
) {
    pricing_cache_set(&pricing_cache_key(revision, model), Some(pricing), until_ms);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pricing_tokscale(identity: &str, log: &std::path::Path) -> crate::tokscale::TokscaleCommand {
        use std::os::unix::fs::PermissionsExt;
        let script = format!(
            r#"#!/bin/sh
echo "$@" >> {}
for arg in "$@"; do model=$arg; done
case "$*" in
  *pricing*gpt-5*) printf '{{"pricing":{{"inputCostPerToken":0.001,"outputCostPerToken":0.004}}}}' ;;
  *pricing*failmodel*) echo 'catalog offline' >&2; exit 1 ;;
  *pricing*) printf '{{"pricing":{{"inputCostPerToken":0.002,"outputCostPerToken":0.008}}}}' ;;
esac
"#,
            log.display()
        );
        let path = std::env::temp_dir().join(format!(
            "token-monitor-agent-pricing-test-{identity}-{}",
            std::process::id()
        ));
        std::fs::write(&path, script).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        crate::tokscale::TokscaleCommand {
            bin: path,
            prefix_args: vec![],
            env: vec![],
            identity: identity.into(),
        }
    }

    fn pricing_row(model: &str) -> Value {
        json!({"model": model, "usage": {"input": 1, "output": 1, "total": 2}})
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pricing_resolution_bounds_lookups_and_skips_unknown() {
        let log = std::env::temp_dir().join(format!("tm-pricing-log-{}", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let command = pricing_tokscale("bound", &log);
        let rows: Vec<Value> = (0..6)
            .map(|index| pricing_row(&format!("model{index}")))
            .chain(std::iter::once(pricing_row("unknown")))
            .collect();
        let revision = format!("rev-{}", std::process::id());
        let now = crate::runtime::now_ms();
        let result = resolve_local_usage_pricing(&rows, &command, &revision, 5_000, now).await;
        assert_eq!(result["unknown"], None);
        let spawns = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(
            spawns.matches("pricing").count(),
            4,
            "at most MAX_PRICING_LOOKUPS_PER_TICK catalog spawns per tick"
        );
        // a second tick handles the remaining pending models through rotation
        let result2 = resolve_local_usage_pricing(&rows, &command, &revision, 5_000, now).await;
        let spawns2 = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(spawns2.matches("pricing").count(), 6);
        let priced: Vec<&String> = result2
            .keys()
            .filter(|key| key.as_str() != "unknown")
            .collect();
        assert_eq!(priced.len(), 6);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pricing_failure_keeps_cache_and_retries_in_30s() {
        let log = std::env::temp_dir().join(format!("tm-pricing-fail-log-{}", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let command = pricing_tokscale("fail", &log);
        let revision = format!("revfail-{}", std::process::id());
        let now = crate::runtime::now_ms();
        let rows = vec![pricing_row("failmodel")];
        let result = resolve_local_usage_pricing(&rows, &command, &revision, 5_000, now).await;
        assert_eq!(result["failmodel"], None, "failed lookup yields no rate");
        // within the 30s failure TTL, no new spawn happens
        let before = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .matches("pricing")
            .count();
        let _ = resolve_local_usage_pricing(&rows, &command, &revision, 5_000, now + 10_000).await;
        let after = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .matches("pricing")
            .count();
        assert_eq!(before, after, "failure TTL suppresses immediate respawn");
        // after the TTL the lookup retries
        let _ = resolve_local_usage_pricing(&rows, &command, &revision, 5_000, now + 31_000).await;
        let retried = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .matches("pricing")
            .count();
        assert!(retried > after, "expired failure TTL retries the lookup");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_view_end_to_end_merges_pricing_into_sessions() {
        let root = std::env::temp_dir().join(format!("tm-codexlu-e2e-{}", std::process::id()));
        let mut store = LocalUsageStore::new(database_path(&root));
        let (row_ms, now) = same_day_local_times();
        assert!(store.observe(
            "acct",
            "thread-1",
            &json!({"title": "t", "turnEnded": true, "contextTokens": 10, "contextWindow": 100}),
            &json!({"inputTokens": 100, "cachedInputTokens": 0, "outputTokens": 40, "reasoningOutputTokens": 15, "totalTokens": 140}),
            &json!({"inputTokens": 100, "cachedInputTokens": 0, "outputTokens": 40, "reasoningOutputTokens": 15, "totalTokens": 140}),
            "turn-1",
            "gpt-5",
            "/repo",
            false,
            &crate::runtime::iso_from_ms(row_ms),
        ));
        store.close();
        let log = std::env::temp_dir().join(format!("tm-pricing-e2e-log-{}", std::process::id()));
        let command = pricing_tokscale("e2e", &log);
        let revision = format!("reve2e-{}", std::process::id());
        let view = read_local_usage_view(
            &root,
            &command,
            now,
            "2020-01-01T00:00:00.000Z",
            None,
            &revision,
            5_000,
            true,
            &|_cwd| json!({"projectId": "p1"}),
        )
        .await;
        let session = view["allTime"]["sessions"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap();
        assert!((session["costUsd"].as_f64().unwrap() - 0.26).abs() < 1e-9);
        assert_eq!(session["usageSource"], json!("codex-dots-local"));
        assert_eq!(view["sessionKeys"], json!(["codex:thread-1"]));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn usage_counters_validation_matches_js() {
        let valid = usage_counters(&json!({
            "inputTokens": 100, "cachedInputTokens": 30, "outputTokens": 50,
            "reasoningOutputTokens": 20, "totalTokens": 150
        }))
        .unwrap();
        assert_eq!(valid["input"], json!(70));
        assert_eq!(valid["cacheRead"], json!(30));
        assert_eq!(valid["cacheWrite"], json!(0));
        assert_eq!(valid["total"], json!(150));
        // write counts toward input but never overlaps cached+input
        let with_write = usage_counters(&json!({
            "inputTokens": 100, "cachedInputTokens": 30, "cacheWriteInputTokens": 10,
            "outputTokens": 50, "reasoningOutputTokens": 20, "totalTokens": 150
        }))
        .unwrap();
        assert_eq!(with_write["input"], json!(60));
        // total must equal input+output exactly
        assert!(
            usage_counters(&json!({
                "inputTokens": 100, "cachedInputTokens": 30, "outputTokens": 50,
                "reasoningOutputTokens": 20, "totalTokens": 151
            }))
            .is_none()
        );
        // cached+write over input is invalid
        assert!(
            usage_counters(&json!({
                "inputTokens": 100, "cachedInputTokens": 80, "cacheWriteInputTokens": 30,
                "outputTokens": 50, "reasoningOutputTokens": 20, "totalTokens": 150
            }))
            .is_none()
        );
        // reasoning can never exceed output
        assert!(
            usage_counters(&json!({
                "inputTokens": 100, "cachedInputTokens": 0, "outputTokens": 50,
                "reasoningOutputTokens": 60, "totalTokens": 150
            }))
            .is_none()
        );
        // negatives and missing fields rejected
        assert!(
            usage_counters(&json!({
                "inputTokens": -1, "cachedInputTokens": 0, "outputTokens": 50,
                "reasoningOutputTokens": 0, "totalTokens": 50
            }))
            .is_none()
        );
        assert!(usage_counters(&json!({"inputTokens": 100})).is_none());
        assert!(usage_counters(&json!(null)).is_none());
    }

    #[test]
    fn missing_database_reads_empty_without_creating_file() {
        let root = std::env::temp_dir().join(format!("tm-codexlu-{}", std::process::id()));
        let path = root.join("nested/codex-local-usage.sqlite");
        let mut store = LocalUsageStore::new(path.clone());
        assert!(store.rows().is_empty());
        assert!(
            !path.exists(),
            "read-only open must not create the database"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn write_observation(
        store: &mut LocalUsageStore,
        total: i64,
        last: i64,
        observed_at: &str,
    ) -> bool {
        store.observe(
            "acct",
            "thread-1",
            &json!({"title":"t","contextTokens":0}),
            &json!({
                "inputTokens": last, "cachedInputTokens": 0, "outputTokens": 0,
                "reasoningOutputTokens": 0, "totalTokens": last
            }),
            &json!({
                "inputTokens": total, "cachedInputTokens": 0, "outputTokens": 0,
                "reasoningOutputTokens": 0, "totalTokens": total
            }),
            "turn-1",
            "gpt-5",
            "/repo",
            false,
            observed_at,
        )
    }

    #[test]
    fn observe_checkpoint_rules_match_js() {
        let root = std::env::temp_dir().join(format!("tm-codexlu-obs-{}", std::process::id()));
        let mut store = LocalUsageStore::new(root.join("codex-local-usage.sqlite"));
        // first observation writes the full last bucket
        assert!(write_observation(
            &mut store,
            100,
            100,
            "2026-01-01T10:00:00Z"
        ));
        assert_eq!(store.rows().len(), 1);
        // replayed total is rejected
        assert!(!write_observation(
            &mut store,
            100,
            100,
            "2026-01-01T10:01:00Z"
        ));
        // monotonic growth with delta smaller than last: charge only the delta
        assert!(write_observation(
            &mut store,
            130,
            100,
            "2026-01-01T10:02:00Z"
        ));
        let rows = store.rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["usage"]["total"], json!(30));
        // non-monotonic total drop is rejected
        assert!(!write_observation(
            &mut store,
            120,
            50,
            "2026-01-01T10:03:00Z"
        ));
        // baselineOnly writes checkpoint without a request row
        assert!(!store.observe(
            "acct",
            "thread-2",
            &json!({}),
            &json!({"inputTokens": 10, "cachedInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 10}),
            &json!({"inputTokens": 10, "cachedInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 10}),
            "turn-x",
            "gpt-5",
            "/repo",
            true,
            "2026-01-01T10:04:00Z",
        ));
        assert_eq!(store.rows().len(), 2);
        store.close();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn observe_rejects_native_backed_threads() {
        let root = std::env::temp_dir().join(format!("tm-codexlu-nb-{}", std::process::id()));
        let mut store = LocalUsageStore::new(root.join("codex-local-usage.sqlite"));
        assert!(write_observation(
            &mut store,
            100,
            100,
            "2026-01-01T10:00:00Z"
        ));
        // once the thread metadata carries nativeBacked, further writes stop
        store.observe(
            "acct",
            "thread-1",
            &json!({"nativeBacked": true}),
            &json!({"inputTokens": 50, "cachedInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 50}),
            &json!({"inputTokens": 150, "cachedInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 150}),
            "turn-2",
            "gpt-5",
            "/repo",
            false,
            "2026-01-01T10:05:00Z",
        );
        assert!(!write_observation(
            &mut store,
            200,
            50,
            "2026-01-01T10:06:00Z"
        ));
        store.close();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// (row_ms, now_ms) on the same local day: 10:00 and 20:00 local time.
    fn same_day_local_times() -> (i64, i64) {
        let base = jssemantics::parse_iso_ms("2026-01-10T12:00:00.000Z").unwrap();
        let (y, m, d) = local_ymd(base);
        let midnight = local_midnight_ms(y, m, d);
        (midnight + 10 * 3_600_000, midnight + 20 * 3_600_000)
    }

    fn iso(ms: i64) -> String {
        crate::runtime::iso_from_ms(ms)
    }

    fn view_row(thread: &str, model: &str, observed: &str, usage: Value) -> Value {
        json!({
            "title": "t", "turnEnded": true, "contextTokens": 500, "contextWindow": 272000,
            "threadId": thread, "turnId": "turn-1", "model": model, "cwd": "/repo",
            "observedAt": observed, "usage": usage
        })
    }

    fn usage_bucket(input: i64, output: i64, reasoning: i64) -> Value {
        json!({"input": input, "cacheRead": 0, "cacheWrite": 0, "output": output, "reasoning": reasoning, "total": input + output})
    }

    #[test]
    fn view_builds_periods_sessions_and_graph_like_js() {
        let (row_ms, now) = same_day_local_times();
        let rows = vec![view_row(
            "thread-1",
            "gpt-5",
            &iso(row_ms),
            usage_bucket(100, 40, 15),
        )];
        let mut pricing = std::collections::HashMap::new();
        pricing.insert(
            String::from("gpt-5"),
            Some(json!({"inputCostPerToken": 0.001, "outputCostPerToken": 0.004})),
        );
        let view = build_local_usage_view(
            &rows,
            now,
            "2020-01-01T00:00:00.000Z",
            None,
            &pricing,
            true,
            &|_cwd| json!({"projectId": "p1"}),
        );
        for period in ["today", "month", "allTime"] {
            let sessions = view[period]["sessions"].as_object().unwrap();
            assert!(!sessions.is_empty(), "{period} carries the session");
        }
        let session = view["allTime"]["sessions"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .clone();
        assert_eq!(session["usageSource"], json!("codex-dots-local"));
        assert_eq!(session["usageCoverage"], json!("observed-only"));
        assert_eq!(session["turnEnded"], json!(true));
        assert_eq!(session["contextTokens"], json!(500));
        assert_eq!(session["contextWindow"], json!(272000));
        // entry carries disjoint output 25; the decoder rebuilds inclusive 40
        assert_eq!(session["outputTokens"], json!(40));
        assert_eq!(session["reasoningTokens"], json!(15));
        assert_eq!(session["inputTokens"], json!(100));
        assert_eq!(session["totalTokens"], json!(140));
        // JS estimatedCost charges the inclusive output bucket: 100*0.001 + 40*0.004 = 0.26
        assert!((session["costUsd"].as_f64().unwrap() - 0.26).abs() < 1e-9);
        assert_eq!(view["sessionKeys"], json!(["codex:thread-1"]));
        let contributions = view["graph"]["contributions"].as_array().unwrap();
        assert_eq!(contributions.len(), 1);
        let bucket = &contributions[0]["clients"][0];
        assert_eq!(bucket["tokens"]["output"], json!(25));
        assert_eq!(bucket["tokens"]["input"], json!(100));
        assert_eq!(bucket["tokens"]["reasoning"], json!(15));
        assert_eq!(bucket["messages"], json!(1));
    }

    #[test]
    fn view_skips_native_future_and_unknown_pricing_like_js() {
        let (row_ms, now) = same_day_local_times();
        let mut native_backed =
            view_row("thread-nb", "gpt-5", &iso(row_ms), usage_bucket(100, 40, 0));
        native_backed["nativeBacked"] = json!(true);
        let future = view_row(
            "thread-future",
            "gpt-5",
            &iso(now + 3_600_000),
            usage_bucket(100, 40, 0),
        );
        let uuid_thread = "123e4567-e89b-42d3-a456-426614174000";
        let native_overlap = view_row(uuid_thread, "gpt-5", &iso(row_ms), usage_bucket(100, 40, 0));
        let unknown_model = view_row(
            "thread-u",
            "unknown",
            &iso(row_ms),
            usage_bucket(100, 40, 0),
        );
        let rows = vec![native_backed, future, native_overlap, unknown_model];
        let native_period = json!({"sessions": {"s1": {"client": "codex", "sessionId": format!("codex-{uuid_thread}-x")}}});
        let view = build_local_usage_view(
            &rows,
            now,
            "",
            Some(&native_period),
            &std::collections::HashMap::new(),
            false,
            &|_cwd| json!({}),
        );
        assert_eq!(view["sessionKeys"], json!(["codex:thread-u"]));
        let contributions = view["graph"]["contributions"].as_array().unwrap();
        assert_eq!(contributions.len(), 1);
        // unknown model: no pricing lookup, cost 0, everything unpriced
        let session = view["allTime"]["sessions"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap();
        assert_eq!(session["costUsd"], json!(0));
    }

    #[test]
    fn estimated_cost_matches_js_bucket_rules() {
        let usage =
            json!({"input": 100, "cacheRead": 50, "cacheWrite": 10, "output": 40, "total": 200});
        let pricing = json!({
            "inputCostPerToken": 0.001, "cacheReadInputTokenCost": 0.0001,
            "cacheCreationInputTokenCost": 0.002, "outputCostPerToken": 0.004
        });
        let (cost, unpriced) = estimated_cost(&usage, Some(&pricing));
        assert!(
            (cost - (100.0 * 0.001 + 50.0 * 0.0001 + 10.0 * 0.002 + 40.0 * 0.004)).abs() < 1e-9
        );
        assert_eq!(unpriced, 0.0);
        // missing pricing entirely: everything unpriced
        let (cost, unpriced) = estimated_cost(&usage, None);
        assert_eq!(cost, 0.0);
        assert_eq!(unpriced, 200.0);
        // missing rate for one bucket: only that bucket unpriced
        let partial = json!({"inputCostPerToken": 0.001});
        let (_, unpriced) = estimated_cost(&usage, Some(&partial));
        assert_eq!(unpriced, 100.0);
    }
}
