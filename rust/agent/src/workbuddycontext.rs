use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value};

const CONTEXT_READ_WINDOW_MS: i64 = 30 * 60 * 1000;

/// JS `readWorkBuddySessionContexts`: `session_usage(used, size)` rows from the
/// first `workbuddy.db` that has the session. WorkBuddy 5.5 moved its home from
/// `~/.workbuddy` to `~/.workbuddy-ai`, so both are read and the first hit wins,
/// even when that hit is not a valid pair.
pub fn read_workbuddy_session_contexts(
    session_ids: &[String],
    home: &Path,
) -> HashMap<String, (f64, f64)> {
    let mut remaining: Vec<&String> = Vec::new();
    for id in session_ids {
        if !remaining.contains(&id) {
            remaining.push(id);
        }
    }
    let mut contexts = HashMap::new();
    for dir in [".workbuddy-ai", ".workbuddy"] {
        if remaining.is_empty() {
            break;
        }
        let path = home.join(dir).join("workbuddy.db");
        let Some(rows) = read_usage_rows(&path, &remaining) else {
            continue;
        };
        remaining.retain(|id| match rows.get(id.as_str()) {
            None => true,
            Some(context) => {
                if let Some(context) = context {
                    contexts.insert((*id).clone(), *context);
                }
                false
            }
        });
    }
    contexts
}

/// `None` when the database is absent or unreadable (the next one is tried);
/// otherwise a map holding only the sessions it has a row for.
fn read_usage_rows(
    path: &Path,
    session_ids: &[&String],
) -> Option<HashMap<String, Option<(f64, f64)>>> {
    std::fs::metadata(path).ok()?;
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut statement = db
        .prepare("SELECT used, size FROM session_usage WHERE session_id = ?")
        .ok()?;
    let mut rows = HashMap::new();
    for id in session_ids {
        let found = statement
            .query_row([id.as_str()], |row| {
                Ok((
                    row.get::<_, rusqlite::types::Value>(0)?,
                    row.get::<_, rusqlite::types::Value>(1)?,
                ))
            })
            .ok();
        if let Some((used, size)) = found {
            rows.insert(
                (*id).clone(),
                normalize_session_context(positive_integer(&used), positive_integer(&size)),
            );
        }
    }
    Some(rows)
}

/// JS `positiveInteger`: only numbers and non-blank numeric strings count.
fn positive_integer(value: &rusqlite::types::Value) -> f64 {
    let number = match value {
        rusqlite::types::Value::Integer(number) => *number as f64,
        rusqlite::types::Value::Real(number) => *number,
        rusqlite::types::Value::Text(text) if !jssemantics::js_trim(text).is_empty() => {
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

fn normalize_session_context(tokens: f64, window: f64) -> Option<(f64, f64)> {
    (tokens > 0.0 && window > 0.0).then_some((tokens, window))
}

fn is_recent(value: Option<&Value>, now_ms: i64) -> bool {
    let Some(value) = value.filter(|value| jssemantics::truthy(value)) else {
        return false;
    };
    jssemantics::parse_lenient_date_ms(&jssemantics::string_convert(value))
        .is_some_and(|last| last >= now_ms - CONTEXT_READ_WINDOW_MS)
}

fn pick_last_used_or_started(row: &Value) -> Option<&Value> {
    match row.get("lastUsedAt") {
        Some(last) if jssemantics::truthy(last) => Some(last),
        _ => row.get("startedAt"),
    }
}

/// Whether the session could still be resumed: its own transcript metadata or
/// any period's row for it was used inside the context read window.
pub fn session_is_live(
    session_id: &str,
    meta_last_used_or_started: Option<&str>,
    periods: &Map<String, Value>,
    now_ms: i64,
) -> bool {
    let from_meta = meta_last_used_or_started.map(|text| Value::String(text.to_string()));
    if is_recent(from_meta.as_ref(), now_ms) {
        return true;
    }
    let key = format!("workbuddy:{session_id}");
    periods.values().any(|period| {
        period
            .get("sessions")
            .and_then(Value::as_object)
            .and_then(|sessions| sessions.get(&key))
            .is_some_and(|row| is_recent(pick_last_used_or_started(row), now_ms))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_db(path: &Path, rows: &[(&str, rusqlite::types::Value, rusqlite::types::Value)]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let db = Connection::open(path).unwrap();
        db.execute_batch("CREATE TABLE session_usage (session_id TEXT, used, size)")
            .unwrap();
        for (id, used, size) in rows {
            db.execute(
                "INSERT INTO session_usage VALUES (?, ?, ?)",
                rusqlite::params![id, used, size],
            )
            .unwrap();
        }
    }

    fn int(value: i64) -> rusqlite::types::Value {
        rusqlite::types::Value::Integer(value)
    }

    fn temp_home(name: &str) -> std::path::PathBuf {
        let home = std::env::temp_dir().join(format!("tm-wbctx-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn first_database_with_a_row_wins_even_when_that_row_is_not_a_valid_pair() {
        let home = temp_home("first-wins");
        write_db(
            &home.join(".workbuddy-ai/workbuddy.db"),
            &[("valid", int(5), int(10)), ("zero", int(0), int(10))],
        );
        write_db(
            &home.join(".workbuddy/workbuddy.db"),
            &[
                ("zero", int(7), int(9)),
                ("legacy", int(3), int(4)),
                ("valid", int(1), int(2)),
            ],
        );
        let ids = ["valid", "zero", "legacy", "absent"].map(String::from);
        let contexts = read_workbuddy_session_contexts(&ids, &home);
        assert_eq!(contexts.get("valid"), Some(&(5.0, 10.0)));
        assert_eq!(
            contexts.get("zero"),
            None,
            "a row in the first database settles the session, valid or not"
        );
        assert_eq!(contexts.get("legacy"), Some(&(3.0, 4.0)));
        assert_eq!(contexts.get("absent"), None);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn values_follow_the_shared_positive_integer_rules() {
        let home = temp_home("coercion");
        write_db(
            &home.join(".workbuddy-ai/workbuddy.db"),
            &[
                ("real", rusqlite::types::Value::Real(12.6), int(100)),
                (
                    "text",
                    rusqlite::types::Value::Text(String::from(" 40 ")),
                    rusqlite::types::Value::Text(String::from("80")),
                ),
                (
                    "blank",
                    rusqlite::types::Value::Text(String::from("  ")),
                    int(100),
                ),
                ("null", rusqlite::types::Value::Null, int(100)),
                ("negative", int(-3), int(100)),
            ],
        );
        let ids = ["real", "text", "blank", "null", "negative"].map(String::from);
        let contexts = read_workbuddy_session_contexts(&ids, &home);
        assert_eq!(contexts.get("real"), Some(&(13.0, 100.0)));
        assert_eq!(contexts.get("text"), Some(&(40.0, 80.0)));
        assert_eq!(
            contexts.len(),
            2,
            "blank, null and negative are not measurements"
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn missing_or_unreadable_databases_yield_nothing() {
        let home = temp_home("missing");
        assert!(read_workbuddy_session_contexts(&[String::from("s")], &home).is_empty());
        std::fs::create_dir_all(home.join(".workbuddy-ai")).unwrap();
        std::fs::write(home.join(".workbuddy-ai/workbuddy.db"), b"not sqlite").unwrap();
        assert!(read_workbuddy_session_contexts(&[String::from("s")], &home).is_empty());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn liveness_uses_the_transcript_or_any_period_row_inside_the_window() {
        let now = 1_800_000_000_000_i64;
        let iso = |ms: i64| crate::runtime::iso_from_ms(ms);
        let recent = iso(now - 29 * 60 * 1000);
        let stale = iso(now - 31 * 60 * 1000);
        let none = Map::new();
        assert!(session_is_live("s", Some(&recent), &none, now));
        assert!(!session_is_live("s", Some(&stale), &none, now));
        assert!(!session_is_live("s", None, &none, now));
        let mut periods = Map::new();
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {"workbuddy:s": {"lastUsedAt": recent}}}),
        );
        assert!(
            session_is_live("s", Some(&stale), &periods, now),
            "a recent row in any period keeps the session live"
        );
        periods.insert(
            String::from("today"),
            serde_json::json!({"sessions": {"workbuddy:s": {"lastUsedAt": "", "startedAt": recent}}}),
        );
        assert!(
            session_is_live("s", None, &periods, now),
            "startedAt stands in for an empty lastUsedAt"
        );
    }
}
