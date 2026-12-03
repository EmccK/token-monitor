use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const CONTEXT_READ_WINDOW_MS: i64 = 30 * 60 * 1000;
const CATPAW_CONTEXT_SQL: &str = "SELECT payload FROM ui_sdk_messages WHERE conversation_id = ? AND role = 'assistant' ORDER BY seq DESC LIMIT 20";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CatPawSessionContext {
    pub context_tokens: f64,
    pub context_window: f64,
}

#[derive(Clone, Debug, Default)]
struct CatPawDbCacheEntry {
    stamp: String,
    entries: HashMap<String, Option<CatPawSessionContext>>,
}

#[derive(Clone, Debug, Default)]
pub struct CatPawContextCache {
    dbs: HashMap<String, CatPawDbCacheEntry>,
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(jssemantics::truthy)
}

fn timestamp_ms(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if !jssemantics::truthy(value) {
        return None;
    }
    jssemantics::parse_lenient_date_ms(&jssemantics::string_convert(value))
}

fn should_read_session_context(last_used_at: Option<&Value>, now_ms: i64) -> bool {
    timestamp_ms(last_used_at).is_some_and(|last| last >= now_ms - CONTEXT_READ_WINDOW_MS)
}

fn catpaw_row_is_live(row: &Value, now_ms: i64) -> bool {
    let last_used = row.get("lastUsedAt");
    let selected = if truthy(last_used) {
        last_used
    } else {
        row.get("startedAt")
    };
    should_read_session_context(selected, now_ms)
}

fn session_is_live(session_id: &str, periods: &Map<String, Value>, now_ms: i64) -> bool {
    let key = format!("catpaw:{session_id}");
    periods.values().any(|period| {
        period
            .get("sessions")
            .and_then(Value::as_object)
            .and_then(|sessions| sessions.get(&key))
            .is_some_and(|row| catpaw_row_is_live(row, now_ms))
    })
}

fn is_lower_hex_12(value: &str) -> bool {
    value.len() == 12
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn parse_catpaw_session_id(session_id: &str) -> Option<(String, String)> {
    let rest = session_id.strip_prefix("catpaw:")?;
    if rest.len() < 12 || !is_lower_hex_12(&rest[..12]) || rest.as_bytes().get(12) != Some(&b':') {
        return None;
    }
    let after_support = &rest[13..];
    let edition_end = after_support.find(':')?;
    if edition_end == 0 {
        return None;
    }
    let edition = &after_support[..edition_end];
    let after_edition = &after_support[edition_end + 1..];
    if after_edition.len() < 12
        || !is_lower_hex_12(&after_edition[..12])
        || after_edition.as_bytes().get(12) != Some(&b':')
    {
        return None;
    }
    let conversation_id = &after_edition[13..];
    if conversation_id.is_empty()
        || conversation_id
            .chars()
            .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
    {
        return None;
    }
    Some((
        format!("{}:{}:{}", &rest[..12], edition, &after_edition[..12]),
        conversation_id.to_string(),
    ))
}

fn short_hash(value: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(value.as_bytes()));
    digest[..12].to_string()
}

fn dirname(path: &str) -> Option<&str> {
    Path::new(path).parent().and_then(Path::to_str)
}

fn basename(path: &str) -> Option<&str> {
    Path::new(path).file_name().and_then(|name| name.to_str())
}

pub(crate) fn catpaw_db_key_for_path(db_path: &str) -> Option<String> {
    let edition_dir = dirname(db_path)?;
    let edition = basename(edition_dir)?;
    let support = dirname(edition_dir)?;
    Some(format!(
        "{}:{}:{}",
        short_hash(support),
        edition,
        short_hash(db_path)
    ))
}

fn stat_stamp(path: &str) -> String {
    let Ok(metadata) = std::fs::metadata(path) else {
        return String::new();
    };
    let ms = match metadata.modified() {
        Ok(modified) => match modified.duration_since(std::time::UNIX_EPOCH) {
            Ok(duration) => {
                duration.as_secs() as f64 * 1000.0
                    + f64::from(duration.subsec_nanos()) / 1_000_000.0
            }
            Err(error) => {
                let duration = error.duration();
                -(duration.as_secs() as f64 * 1000.0
                    + f64::from(duration.subsec_nanos()) / 1_000_000.0)
            }
        },
        Err(_) => 0.0,
    };
    format!("{}:{}", metadata.len(), jssemantics::number_to_string(ms))
}

fn database_stamp(db_path: &str) -> String {
    let main = stat_stamp(db_path);
    if main.is_empty() {
        return String::new();
    }
    format!("{}|{}", main, stat_stamp(&format!("{db_path}-wal")))
}

fn positive_integer(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if !jssemantics::js_trim(text).is_empty() => {
            jssemantics::string_to_number(text)
        }
        _ => return 0.0,
    };
    if number.is_finite() && number > 0.0 {
        number.round()
    } else {
        0.0
    }
}

fn normalize_session_context(
    context_tokens: f64,
    context_window: f64,
) -> Option<CatPawSessionContext> {
    if context_tokens > 0.0 && context_window > 0.0 {
        Some(CatPawSessionContext {
            context_tokens,
            context_window,
        })
    } else {
        None
    }
}

fn token_count(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => {
            let number = number.as_f64().unwrap_or(f64::NAN);
            if number.is_finite() && number > 0.0 {
                number.round()
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

fn context_from_payload(payload: &rusqlite::types::Value) -> Option<CatPawSessionContext> {
    let rusqlite::types::Value::Text(text) = payload else {
        return None;
    };
    if text.is_empty() {
        return None;
    }
    let parsed = serde_json::from_str::<Value>(text).ok()?;
    let info = parsed.get("extra")?.get("contextInfo")?;
    let usage = info.get("usage")?.as_object()?;
    let context_tokens = token_count(usage.get("promptTokens"))
        + token_count(usage.get("cacheReadTokens"))
        + token_count(usage.get("cacheWriteTokens"));
    normalize_session_context(
        positive_integer(Some(&Value::from(context_tokens))),
        positive_integer(info.get("contextWindowTokens")),
    )
}

fn open_catpaw_db(db_path: &str) -> Option<Connection> {
    #[cfg(test)]
    crate::testprobe::record("catpaw-db-opened");
    let db = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.execute_batch("PRAGMA busy_timeout = 250").ok()?;
    db.execute_batch("PRAGMA query_only = ON").ok()?;
    Some(db)
}

fn unique_ids(conversation_ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    conversation_ids
        .iter()
        .filter(|id| seen.insert((*id).clone()))
        .cloned()
        .collect()
}

fn read_conversations_with_stamp<F>(
    db_path: &str,
    conversation_ids: &[String],
    cache: &mut CatPawContextCache,
    mut stamp_of: F,
) -> Option<HashMap<String, Option<CatPawSessionContext>>>
where
    F: FnMut(&str) -> String,
{
    let stamp = stamp_of(db_path);
    if stamp.is_empty() {
        return None;
    }
    let mut cached = cache.dbs.get(db_path).cloned().unwrap_or_default();
    if cached.stamp != stamp {
        cached = CatPawDbCacheEntry {
            stamp: stamp.clone(),
            entries: HashMap::new(),
        };
    }
    let missing = unique_ids(conversation_ids)
        .into_iter()
        .filter(|id| !cached.entries.contains_key(id))
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Some(cached.entries);
    }

    let db = open_catpaw_db(db_path)?;
    let mut fetched: Vec<(String, Option<CatPawSessionContext>)> = Vec::new();
    let result = (|| -> Option<()> {
        let mut statement = db.prepare(CATPAW_CONTEXT_SQL).ok()?;
        for id in &missing {
            let mut rows = statement.query(rusqlite::params![id]).ok()?;
            let mut found = None;
            while let Some(row) = rows.next().ok()? {
                let payload = row.get::<_, rusqlite::types::Value>(0).ok()?;
                if let Some(context) = context_from_payload(&payload) {
                    found = Some(context);
                    break;
                }
            }
            fetched.push((id.clone(), found));
        }
        Some(())
    })();
    result?;

    if stamp_of(db_path) == stamp {
        for (id, context) in fetched {
            cached.entries.insert(id, context);
        }
        cache.dbs.insert(db_path.to_string(), cached.clone());
        Some(cached.entries)
    } else {
        let mut entries = cached.entries;
        entries.extend(fetched);
        Some(entries)
    }
}

fn read_conversations(
    db_path: &str,
    conversation_ids: &[String],
    cache: &mut CatPawContextCache,
) -> Option<HashMap<String, Option<CatPawSessionContext>>> {
    read_conversations_with_stamp(db_path, conversation_ids, cache, database_stamp)
}

pub fn resolve_catpaw_session_contexts(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    platform: &str,
    periods: &Map<String, Value>,
    now_ms: i64,
    cache: &mut CatPawContextCache,
) -> HashMap<String, CatPawSessionContext> {
    let mut result = HashMap::new();
    let mut wanted_by_db_key: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for session_id in session_ids {
        if !session_is_live(session_id, periods, now_ms) {
            continue;
        }
        let Some((db_key, conversation_id)) = parse_catpaw_session_id(session_id) else {
            continue;
        };
        wanted_by_db_key
            .entry(db_key)
            .or_default()
            .push((session_id.clone(), conversation_id));
    }
    if wanted_by_db_key.is_empty() {
        return result;
    }

    let (_roots, db_paths) = crate::sources::catpaw_data_sources_with_options(
        &home.to_string_lossy(),
        platform,
        env,
        true,
        None,
    );
    for db_path in db_paths {
        let Some(db_key) = catpaw_db_key_for_path(&db_path) else {
            continue;
        };
        let Some(targets) = wanted_by_db_key.get(&db_key) else {
            continue;
        };
        let conversation_ids = targets
            .iter()
            .map(|(_, conversation_id)| conversation_id.clone())
            .collect::<Vec<_>>();
        let Some(entries) = read_conversations(&db_path, &conversation_ids, cache) else {
            continue;
        };
        for (session_id, conversation_id) in targets {
            if let Some(Some(context)) = entries.get(conversation_id) {
                result.insert(session_id.clone(), *context);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("tm-catpaw-context-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_db(path: &Path) -> Connection {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE ui_sdk_messages (conversation_id TEXT NOT NULL, seq INTEGER NOT NULL, role TEXT NOT NULL, payload, PRIMARY KEY(conversation_id, seq));",
        )
        .unwrap();
        db
    }

    fn insert_message(
        db: &Connection,
        conversation: &str,
        seq: i64,
        role: &str,
        payload: rusqlite::types::Value,
    ) {
        db.execute(
            "INSERT INTO ui_sdk_messages VALUES (?, ?, ?, ?)",
            rusqlite::params![conversation, seq, role, payload],
        )
        .unwrap();
    }

    fn payload(prompt: f64, read: f64, write: f64, window: serde_json::Value) -> String {
        serde_json::json!({
            "extra": {"contextInfo": {"contextWindowTokens": window, "usage": {
                "promptTokens": prompt, "cacheReadTokens": read, "cacheWriteTokens": write,
                "completionTokens": 9, "totalTokens": 999
            }}},
            "private": "private assistant content"
        })
        .to_string()
    }

    #[test]
    fn payload_numeric_rules_and_newest_first_limit() {
        let root = temp_root("payload");
        let path = root.join("catpaw.db");
        let db = write_db(&path);
        insert_message(
            &db,
            "c",
            100,
            "user",
            rusqlite::types::Value::Text(payload(999.0, 0.0, 0.0, Value::from(1))),
        );
        insert_message(
            &db,
            "c",
            30,
            "assistant",
            rusqlite::types::Value::Text(payload(10.5, 20.5, 1.0, Value::from(200))),
        );
        insert_message(
            &db,
            "c",
            20,
            "assistant",
            rusqlite::types::Value::Text(payload(77.0, 0.0, 0.0, Value::from(200))),
        );
        insert_message(
            &db,
            "c",
            10,
            "assistant",
            rusqlite::types::Value::Text(String::from("{broken")),
        );
        for seq in 41..=60 {
            insert_message(
                &db,
                "limited",
                seq,
                "assistant",
                rusqlite::types::Value::Text(String::from("not json")),
            );
        }
        insert_message(
            &db,
            "limited",
            40,
            "assistant",
            rusqlite::types::Value::Text(payload(5.0, 0.0, 0.0, Value::from(100))),
        );
        for seq in 41..=59 {
            insert_message(
                &db,
                "included",
                seq,
                "assistant",
                rusqlite::types::Value::Text(String::from("not json")),
            );
        }
        insert_message(
            &db,
            "included",
            40,
            "assistant",
            rusqlite::types::Value::Text(payload(6.0, 0.0, 0.0, Value::from(100))),
        );
        insert_message(
            &db,
            "types",
            1,
            "assistant",
            rusqlite::types::Value::Blob(payload(9.0, 0.0, 0.0, Value::from(100)).into_bytes()),
        );
        insert_message(
            &db,
            "types",
            2,
            "assistant",
            rusqlite::types::Value::Integer(42),
        );
        drop(db);

        let mut cache = CatPawContextCache::default();
        let entries = read_conversations(
            &path.to_string_lossy(),
            &[
                "c".into(),
                "limited".into(),
                "included".into(),
                "types".into(),
            ],
            &mut cache,
        )
        .unwrap();
        assert_eq!(
            entries["c"].unwrap().context_tokens,
            33.0,
            "newest valid assistant wins; user rows do not count"
        );
        assert_eq!(entries["c"].unwrap().context_window, 200.0);
        assert_eq!(
            entries["limited"], None,
            "the valid row is 21st newest and outside LIMIT 20"
        );
        assert_eq!(
            entries["included"].unwrap().context_tokens,
            6.0,
            "the valid row at exactly 20th newest is included"
        );
        assert_eq!(
            entries["types"], None,
            "non-string payloads are invalid even when bytes look like JSON"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn payload_malformed_and_numeric_edge_cases() {
        let valid_window_string = context_from_payload(&rusqlite::types::Value::Text(
            serde_json::json!({"extra":{"contextInfo":{"contextWindowTokens":"100.5","usage":{"promptTokens":0.5,"cacheReadTokens":"bad","cacheWriteTokens":-2}}}}).to_string(),
        ))
        .unwrap();
        assert_eq!(valid_window_string.context_tokens, 1.0);
        assert_eq!(valid_window_string.context_window, 101.0);
        let feff_empty = serde_json::json!({"extra":{"contextInfo":{"contextWindowTokens":"\u{feff}","usage":{"promptTokens":1}}}}).to_string();
        assert_eq!(
            context_from_payload(&rusqlite::types::Value::Text(feff_empty)),
            None
        );
        for payload_value in [
            String::new(),
            String::from("null"),
            String::from("{}"),
            serde_json::json!({"extra":{"contextInfo":{"usage":{}}}}).to_string(),
            serde_json::json!({"extra":{"contextInfo":{"contextWindowTokens":0,"usage":{"promptTokens":1}}}}).to_string(),
            serde_json::json!({"extra":{"contextInfo":{"contextWindowTokens":100,"usage":{"promptTokens":"12"}}}}).to_string(),
        ] {
            assert_eq!(context_from_payload(&rusqlite::types::Value::Text(payload_value)), None);
        }
    }

    #[test]
    fn session_id_parser_accepts_colon_conversation_and_rejects_malformed_ids() {
        let (key, conversation) = parse_catpaw_session_id(
            "catpaw:0123456789ab:catpaw-moon:abcdef012345:conv:with:colons",
        )
        .unwrap();
        assert_eq!(key, "0123456789ab:catpaw-moon:abcdef012345");
        assert_eq!(conversation, "conv:with:colons");
        for invalid in [
            "",
            "catpaw:",
            "catpaw:0123456789ab::abcdef012345:c",
            "catpaw:0123456789ab:edition:abcdef012345:",
            "catpaw:0123456789AB:edition:abcdef012345:c",
            "catpaw:0123456789a:edition:abcdef012345:c",
            "catpaw:0123456789ab:edi:tion:abcdef012345:c",
            "xcatpaw:0123456789ab:edition:abcdef012345:c",
            "catpaw:0123456789ab:edition:abcdef012345:line\nbreak",
        ] {
            assert_eq!(parse_catpaw_session_id(invalid), None, "{invalid}");
        }
    }

    fn live_periods(key: &str, row: Value) -> Map<String, Value> {
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {key: row}}),
        );
        periods
    }

    #[test]
    fn live_gate_uses_thirty_minute_window_future_and_js_timestamp_fallback() {
        let now = 1_800_000_000_000_i64;
        let session = "catpaw:0123456789ab:catpaw-moon:abcdef012345:c";
        let key = format!("catpaw:{session}");
        let iso = |ms| crate::archivehelpers::iso_string(ms);
        for (row, expected, name) in [
            (
                serde_json::json!({"lastUsedAt": iso(now - 1_800_000)}),
                true,
                "boundary is live",
            ),
            (
                serde_json::json!({"lastUsedAt": iso(now - 1_800_001)}),
                false,
                "older is not live",
            ),
            (
                serde_json::json!({"lastUsedAt": iso(now + 999_999)}),
                true,
                "future is live",
            ),
            (
                serde_json::json!({"startedAt": iso(now)}),
                true,
                "startedAt fallback is live",
            ),
            (
                serde_json::json!({"lastUsedAt":"not a date","startedAt": iso(now)}),
                false,
                "truthy invalid lastUsedAt blocks fallback",
            ),
            (
                serde_json::json!({"lastUsedAt":"","startedAt":"garbage"}),
                false,
                "invalid fallback is not live",
            ),
            (
                serde_json::json!({}),
                false,
                "missing timestamps are not live",
            ),
        ] {
            assert_eq!(
                session_is_live(session, &live_periods(&key, row), now),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn cache_null_stamp_invalidation_and_race_writeback() {
        let root = temp_root("cache");
        let path = root.join("catpaw.db");
        let db = write_db(&path);
        drop(db);
        let path_text = path.to_string_lossy().into_owned();
        let ids = vec![String::from("c")];
        let mut cache = CatPawContextCache::default();

        crate::testprobe::clear();
        let entries =
            read_conversations_with_stamp(&path_text, &ids, &mut cache, |_| String::from("stable"))
                .unwrap();
        assert_eq!(entries["c"], None);
        assert_eq!(
            crate::testprobe::snapshot()
                .iter()
                .filter(|event| **event == "catpaw-db-opened")
                .count(),
            1
        );
        std::fs::remove_file(&path).unwrap();
        let entries =
            read_conversations_with_stamp(&path_text, &ids, &mut cache, |_| String::from("stable"))
                .unwrap();
        assert_eq!(
            entries["c"], None,
            "a cached null is still a completed lookup"
        );
        assert_eq!(
            crate::testprobe::snapshot()
                .iter()
                .filter(|event| **event == "catpaw-db-opened")
                .count(),
            1,
            "cache hit does not reopen SQLite"
        );

        let db = write_db(&path);
        insert_message(
            &db,
            "c",
            1,
            "assistant",
            rusqlite::types::Value::Text(payload(8.0, 0.0, 0.0, Value::from(100))),
        );
        drop(db);
        let entries = read_conversations(&path_text, &ids, &mut cache).unwrap();
        assert_eq!(
            entries["c"].unwrap().context_tokens,
            8.0,
            "a stamp change clears the cached null"
        );
        assert!(cache.dbs[&path_text].entries.contains_key("c"));

        let mut race_cache = CatPawContextCache::default();
        let mut calls = 0;
        let raced = read_conversations_with_stamp(&path_text, &ids, &mut race_cache, |_| {
            calls += 1;
            String::from(if calls == 1 { "before" } else { "after" })
        })
        .unwrap();
        assert_eq!(
            raced["c"].unwrap().context_tokens,
            8.0,
            "a race during the query may still use the result"
        );
        assert!(
            !race_cache.dbs.contains_key(&path_text),
            "a raced result must not be written back"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn resolver_matches_hash_path_and_ignores_nonlive_or_malformed_sessions() {
        let root = temp_root("resolve");
        let home = root.join("home");
        let db_path = home.join("Library/Application Support/catpaw-moon/catpaw-memory-work.db");
        let db = write_db(&db_path);
        insert_message(
            &db,
            "conv:with:colon",
            1,
            "assistant",
            rusqlite::types::Value::Text(payload(44.0, 0.0, 0.0, Value::from(200))),
        );
        drop(db);
        let key = catpaw_db_key_for_path(&db_path.to_string_lossy()).unwrap();
        let session = format!("catpaw:{key}:conv:with:colon");
        let row_key = format!("catpaw:{session}");
        let now = crate::runtime::now_ms();
        let row = serde_json::json!({"client":"catpaw","sessionId":session,"lastUsedAt":crate::archivehelpers::iso_string(now)});
        let periods = live_periods(&row_key, row);
        let mut cache = CatPawContextCache::default();
        let env = HashMap::new();
        let resolved = resolve_catpaw_session_contexts(
            &[session.clone(), String::from("not-a-catpaw-id")],
            &home,
            &env,
            "darwin",
            &periods,
            now,
            &mut cache,
        );
        assert_eq!(resolved[&session].context_tokens, 44.0);
        assert_eq!(resolved[&session].context_window, 200.0);

        let stale_periods = live_periods(
            &row_key,
            serde_json::json!({"lastUsedAt":"2000-01-01T00:00:00.000Z"}),
        );
        crate::testprobe::clear();
        let stale = resolve_catpaw_session_contexts(
            &[session],
            &home,
            &env,
            "darwin",
            &stale_periods,
            now,
            &mut cache,
        );
        assert!(stale.is_empty());
        assert!(
            !crate::testprobe::snapshot().contains(&"catpaw-db-opened"),
            "non-live sessions must not read SQLite"
        );
        let unsupported =
            resolve_catpaw_session_contexts(&[], &home, &env, "linux", &periods, now, &mut cache);
        assert!(unsupported.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schema_and_sql_errors_only_produce_no_answer() {
        let root = temp_root("bad-db");
        let path = root.join("bad.db");
        std::fs::write(&path, b"not sqlite").unwrap();
        let mut cache = CatPawContextCache::default();
        assert!(
            read_conversations(&path.to_string_lossy(), &[String::from("c")], &mut cache).is_none()
        );
        let path = root.join("empty.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE other (x)").unwrap();
        drop(db);
        assert!(
            read_conversations(&path.to_string_lossy(), &[String::from("c")], &mut cache).is_none()
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
