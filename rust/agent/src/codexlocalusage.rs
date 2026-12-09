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
        stmt
            .query_map([], |row| {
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
                            let mut out = serde_json::from_str::<Value>(&metadata)
                                .unwrap_or_else(|_| json!({}));
                            if let Some(obj) = out.as_object_mut() {
                                obj.insert(String::from("threadId"), json!(thread_id));
                                obj.insert(String::from("turnId"), json!(turn_id));
                                obj.insert(String::from("model"), json!(model));
                                obj.insert(String::from("cwd"), json!(cwd));
                                obj.insert(String::from("observedAt"), json!(observed_at));
                                obj.insert(
                                    String::from("usage"),
                                    serde_json::from_str::<Value>(&usage)
                                        .unwrap_or_else(|_| json!({})),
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

#[cfg(test)]
mod tests {
    use super::*;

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
