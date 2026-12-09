use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

pub fn empty_catalog_projects() -> Value {
    serde_json::json!({"today":{},"month":{},"allTime":{},"labels":{}})
}

pub fn normalized_catalog_projects(value: Option<&Value>) -> Value {
    let mut normalized = serde_json::Map::new();
    for period in ["today", "month", "allTime", "labels"] {
        let entries = value
            .and_then(|catalog| catalog.get(period))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        normalized.insert(String::from(period), Value::Object(entries));
    }
    Value::Object(normalized)
}

#[derive(Default, Clone)]
pub struct PropagationMetadata {
    pub catalog_projects: Value,
    pub metadata_cache: HashMap<String, Value>,
    pub projects_from_today: bool,
    pub scan_title_clears: HashSet<String>,
    pub invalidated_title_keys: HashSet<String>,
    pub t3_titles: HashMap<String, String>,
}

fn object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn has_own(value: &Value, key: &str) -> bool {
    object(value).is_some_and(|object| object.contains_key(key))
}

fn copy_or_remove(target: &mut Map<String, Value>, key: &str, source: &Value) {
    if let Some(value) = source.get(key) {
        target.insert(key.to_string(), value.clone());
    } else {
        target.remove(key);
    }
}

fn truthy_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(value)) => value.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn number(value: Option<&Value>) -> f64 {
    value
        .and_then(jssemantics::as_number)
        .filter(|number| number.is_finite())
        .unwrap_or(0.0)
}

fn json_number(value: f64) -> Value {
    if value.is_finite()
        && value.fract() == 0.0
        && value >= i64::MIN as f64
        && value <= i64::MAX as f64
    {
        return Value::from(value as i64);
    }
    serde_json::Number::from_f64(value)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

fn timestamp_ms(value: Option<&Value>) -> f64 {
    if !truthy(value) {
        return 0.0;
    }
    value
        .and_then(jssemantics::date_constructor_ms)
        .map_or(0.0, |ms| ms as f64)
}

fn is_reasoning_effort_client(client: &str) -> bool {
    client == "codex" || client == "claude"
}

fn normalize_reasoning_effort(value: &Value) -> Value {
    let Some(text) = value.as_str() else {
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

fn metadata_truthy(metadata: Option<&Value>, key: &str) -> bool {
    metadata
        .and_then(|metadata| metadata.get(key))
        .is_some_and(|value| truthy(Some(value)))
}

/// Copy freshly decorated session identity from today into derived periods.
/// This is replacement semantics, not additive period merging: fresh scans are
/// authoritative for context, turn state and titles, including their cleared states.
pub fn propagate_today_projects(
    today: &Value,
    periods: &mut Map<String, Value>,
    metadata: &mut PropagationMetadata,
) {
    let Some(today_sessions) = today.get("sessions").and_then(Value::as_object) else {
        return;
    };
    // `sessionHasPeriodUsage` answers whether a session key carries positive
    // usage. The mutation pass never touches totalTokens, so the answer is
    // stable for the whole pass: precompute it once per period instead of
    // cloning the entire period per session, which is quadratic in the number
    // of sessions. (JS reads the shared object in place; Rust cannot borrow
    // the period immutably while a session inside it is borrowed mutably.)
    let usage_keys: HashMap<String, HashSet<String>> = periods
        .iter()
        .map(|(name, period)| {
            let keys = period
                .get("sessions")
                .and_then(Value::as_object)
                .map(|sessions| {
                    sessions
                        .iter()
                        .filter(|(_, session)| {
                            session
                                .get("totalTokens")
                                .and_then(jssemantics::as_number)
                                .unwrap_or(0.0)
                                > 0.0
                        })
                        .map(|(key, _)| key.clone())
                        .collect()
                })
                .unwrap_or_default();
            (name.clone(), keys)
        })
        .collect();
    for (key, session) in today_sessions {
        if object(session).is_none() {
            continue;
        }
        for (period_name, period) in periods.iter_mut() {
            let usage_positive = |client: &str, session_id: &str| {
                usage_keys
                    .get(period_name)
                    .is_some_and(|keys| keys.contains(&format!("{client}:{session_id}")))
            };
            let session_key = key.clone();
            let Some(period_sessions) = period
                .get_mut("sessions")
                .and_then(Value::as_object_mut)
                .filter(|sessions| sessions.contains_key(&session_key))
            else {
                continue;
            };
            let Some(target) = period_sessions
                .get_mut(&session_key)
                .and_then(Value::as_object_mut)
            else {
                continue;
            };

            let target_project_id = truthy_string(target.get("projectId"));
            let session_project_id = truthy_string(session.get("projectId"));
            let catalog_today_has_key = metadata
                .catalog_projects
                .get("today")
                .and_then(Value::as_object)
                .and_then(|sources| sources.get(key))
                .is_some_and(|value| truthy(Some(value)));
            let owned = metadata
                .catalog_projects
                .get(period_name)
                .and_then(Value::as_object)
                .and_then(|sources| sources.get(key))
                .and_then(Value::as_str)
                .is_some_and(|source| !source.is_empty() && source == target_project_id);
            let catalog_project_resolved = metadata
                .metadata_cache
                .get(key)
                .is_some_and(|meta| metadata_truthy(Some(meta), "catalogProjectResolved"));
            if metadata.projects_from_today
                || (!session_project_id.is_empty() && (target_project_id.is_empty() || owned))
                || (owned && catalog_project_resolved)
            {
                if session_project_id.is_empty() {
                    target.shift_remove("projectId");
                    target.shift_remove("projectLabel");
                } else {
                    target.insert(
                        String::from("projectId"),
                        Value::String(session_project_id.clone()),
                    );
                    copy_or_remove(target, "projectLabel", session);
                }
                if let Some(sources) = metadata
                    .catalog_projects
                    .get_mut(period_name)
                    .and_then(Value::as_object_mut)
                {
                    if catalog_today_has_key {
                        sources.insert(key.clone(), Value::String(session_project_id.clone()));
                    } else {
                        sources.remove(key);
                    }
                }
            }

            if truthy(session.get("title")) {
                target.insert(
                    String::from("title"),
                    session.get("title").cloned().unwrap(),
                );
            } else if metadata.scan_title_clears.contains(key)
                || (metadata.invalidated_title_keys.contains(key) && {
                    let invalidated_title = metadata
                        .metadata_cache
                        .get(key)
                        .and_then(|entry| entry.get("invalidatedTitle"))
                        .and_then(Value::as_str);
                    let ledger_title = metadata.t3_titles.get(key).map(String::as_str);
                    invalidated_title.or(ledger_title).is_some_and(|title| {
                        target.get("title").and_then(Value::as_str) == Some(title)
                    })
                })
            {
                target.shift_remove("title");
            }

            if truthy(session.get("sessionKind")) && !truthy(target.get("sessionKind")) {
                target.insert(
                    String::from("sessionKind"),
                    session.get("sessionKind").cloned().unwrap(),
                );
            }
            if truthy(session.get("nativeSessionId")) {
                target.insert(
                    String::from("nativeSessionId"),
                    session.get("nativeSessionId").cloned().unwrap(),
                );
            }
            if truthy(session.get("t3ThreadId")) && !truthy(target.get("t3ParentLink")) {
                target.insert(
                    String::from("t3ThreadId"),
                    session.get("t3ThreadId").cloned().unwrap(),
                );
            }

            let parent_session_id = truthy_string(session.get("parentSessionId"));
            if !parent_session_id.is_empty() {
                let session_t3_parent = truthy(session.get("t3ParentLink"));
                let target_t3_parent = truthy(target.get("t3ParentLink"));
                let parent_client = if truthy(session.get("parentClient")) {
                    truthy_string(session.get("parentClient"))
                } else {
                    truthy_string(session.get("client"))
                };
                let target_parent_client = if truthy(target.get("parentClient")) {
                    truthy_string(target.get("parentClient"))
                } else {
                    truthy_string(target.get("client"))
                };
                let target_parent_session_id = truthy_string(target.get("parentSessionId"));
                let parent_has_usage = usage_positive(&parent_client, &parent_session_id);
                let target_parent_has_usage =
                    usage_positive(&target_parent_client, &target_parent_session_id);
                let replaces_t3_link = target_t3_parent
                    && !session_t3_parent
                    && ((parent_client == target_parent_client
                        && parent_session_id == target_parent_session_id)
                        || parent_has_usage
                        || !target_parent_has_usage);
                let replaces_parent_link = (parent_session_id != target_parent_session_id
                    || parent_client != target_parent_client)
                    && (target_parent_session_id.is_empty()
                        || (!target_parent_has_usage && parent_has_usage));
                if replaces_t3_link || replaces_parent_link {
                    target.insert(
                        String::from("parentSessionId"),
                        Value::String(parent_session_id.clone()),
                    );
                    if session_t3_parent {
                        target.insert(String::from("t3ParentLink"), Value::Bool(true));
                    } else {
                        target.shift_remove("t3ParentLink");
                    }
                    if parent_client != truthy_string(target.get("client")) {
                        target.insert(String::from("parentClient"), Value::String(parent_client));
                    } else {
                        target.shift_remove("parentClient");
                    }
                }
            }

            target.insert(
                String::from("contextWindow"),
                json_number(number(session.get("contextWindow"))),
            );
            target.insert(
                String::from("contextTokens"),
                json_number(number(session.get("contextTokens"))),
            );
            if has_own(session, "promptCache") {
                target.insert(
                    String::from("promptCache"),
                    session.get("promptCache").cloned().unwrap_or(Value::Null),
                );
            }

            let fresh_at = timestamp_ms(session.get("lastUsedAt"));
            let retained_at = timestamp_ms(target.get("lastUsedAt"));
            if fresh_at >= retained_at {
                if has_own(session, "latestModel") {
                    target.insert(
                        String::from("latestModel"),
                        session.get("latestModel").cloned().unwrap_or(Value::Null),
                    );
                } else if fresh_at > retained_at {
                    target.insert(String::from("latestModel"), Value::Null);
                }
            }
            let client = truthy_string(session.get("client"));
            if is_reasoning_effort_client(&client) {
                if fresh_at >= retained_at && has_own(session, "reasoningEffort") {
                    let effort = normalize_reasoning_effort(
                        session.get("reasoningEffort").unwrap_or(&Value::Null),
                    );
                    target.insert(String::from("reasoningEffort"), effort);
                } else if fresh_at > retained_at {
                    target.insert(String::from("reasoningEffort"), Value::Null);
                }
            }

            match session.get("turnEnded") {
                Some(Value::Bool(ended)) => {
                    target.insert(String::from("turnEnded"), Value::Bool(*ended));
                }
                _ => {
                    target.shift_remove("turnEnded");
                }
            }
            if client == "codex"
                && let Some(Value::Bool(waiting)) = session.get("waitingForInput")
            {
                target.insert(String::from("waitingForInput"), Value::Bool(*waiting));
            }

            if truthy(session.get("startedAt"))
                && (!truthy(target.get("startedAt"))
                    || timestamp_ms(session.get("startedAt"))
                        < timestamp_ms(target.get("startedAt")))
            {
                target.insert(
                    String::from("startedAt"),
                    session.get("startedAt").cloned().unwrap(),
                );
            }
            if truthy(session.get("lastUsedAt"))
                && (!truthy(target.get("lastUsedAt"))
                    || timestamp_ms(session.get("lastUsedAt"))
                        > timestamp_ms(target.get("lastUsedAt")))
            {
                target.insert(
                    String::from("lastUsedAt"),
                    session.get("lastUsedAt").cloned().unwrap(),
                );
            }
        }
    }
}

const PAST_DAY_IDENTITY_FIELDS: [&str; 9] = [
    "title",
    "projectId",
    "projectLabel",
    "sessionKind",
    "nativeSessionId",
    "t3ThreadId",
    "parentSessionId",
    "parentClient",
    "t3ParentLink",
];

/// Undo an invalidated t3 parent/title link inside already copied day periods.
/// Parent rows are authoritative only when every retained copy is titleless at
/// the same observation time; a nonempty metadata cache key opts the row into
/// this one-way revocation.
pub fn revoke_t3_session_links(days: &mut Map<String, Value>, metadata: &PropagationMetadata) {
    let mut keys = Vec::new();
    for period in days.values() {
        if let Some(sessions) = period.get("sessions").and_then(Value::as_object) {
            for key in sessions.keys() {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
    }
    for key in keys {
        let invalidated = metadata
            .metadata_cache
            .get(&key)
            .and_then(|entry| entry.get("invalidatedTitle"))
            .is_some_and(|value| truthy(Some(value)));
        if !invalidated {
            continue;
        }
        let Some(first_row) = days
            .values()
            .find_map(|period| {
                period
                    .get("sessions")
                    .and_then(|sessions| sessions.get(&key))
            })
            .cloned()
        else {
            continue;
        };
        let title = truthy_string(first_row.get("title"));
        let parent_session_id = truthy_string(first_row.get("parentSessionId"));
        if title.is_empty()
            || parent_session_id.is_empty()
            || !truthy(first_row.get("t3ParentLink"))
        {
            continue;
        }
        let parent_client = if truthy(first_row.get("parentClient")) {
            truthy_string(first_row.get("parentClient"))
        } else {
            truthy_string(first_row.get("client"))
        };
        let parent_key = format!("{parent_client}:{parent_session_id}");
        let mut parent_rows = Vec::new();
        for period in days.values() {
            if let Some(row) = period
                .get("sessions")
                .and_then(|sessions| sessions.get(&parent_key))
            {
                parent_rows.push(row.clone());
            }
        }
        let all_cleared = !parent_rows.is_empty()
            && parent_rows.iter().all(|parent| {
                if truthy(parent.get("title")) {
                    return false;
                }
                let at = timestamp_ms(parent.get("lastUsedAt"));
                parent_rows
                    .iter()
                    .all(|other| timestamp_ms(other.get("lastUsedAt")) <= at + 999.0)
            });
        if !all_cleared {
            continue;
        }
        for period in days.values_mut() {
            let Some(row) = period
                .get_mut("sessions")
                .and_then(Value::as_object_mut)
                .and_then(|sessions| sessions.get_mut(&key))
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            row.shift_remove("title");
            row.shift_remove("parentSessionId");
            row.shift_remove("t3ParentLink");
            row.shift_remove("parentClient");
            if !truthy(row.get("t3ThreadId")) {
                row.shift_remove("t3ThreadId");
            }
        }
    }
}

/// Closed-day ranges receive identity only. Their timestamps, context and turn
/// state continue to describe that closed day rather than today's live session.
pub fn propagate_identity(
    source: &Value,
    periods: &mut Map<String, Value>,
    metadata: &mut PropagationMetadata,
) {
    let mut scratch = Map::new();
    for (name, period) in periods.iter() {
        scratch.insert(name.clone(), period.clone());
    }
    propagate_today_projects(source, &mut scratch, metadata);
    for (name, period) in periods.iter_mut() {
        let Some(rows) = period.get_mut("sessions").and_then(Value::as_object_mut) else {
            continue;
        };
        for (key, row) in rows.iter_mut() {
            let Some(next) = scratch
                .get(name)
                .and_then(|period| period.get("sessions"))
                .and_then(|sessions| sessions.get(key))
                .and_then(Value::as_object)
            else {
                continue;
            };
            let Some(row) = row.as_object_mut() else {
                continue;
            };
            for field in PAST_DAY_IDENTITY_FIELDS {
                if let Some(value) = next.get(field) {
                    row.insert(field.to_string(), value.clone());
                } else {
                    row.remove(field);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn periods(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn fresh_scan_replaces_context_turn_and_project_identity() {
        let today = json!({"sessions": {"claude:s": {
            "client": "claude", "projectId": "p2", "projectLabel": "New",
            "title": "Fresh", "contextWindow": 200000, "contextTokens": 12,
            "turnEnded": false, "startedAt": "2026-11-27T01:00:00.000Z",
            "lastUsedAt": "2026-11-27T02:00:00.000Z"
        }}});
        let mut periods = periods(json!({"month": {"sessions": {"claude:s": {
            "client": "claude", "projectId": "p1", "projectLabel": "Old",
            "contextWindow": 1, "contextTokens": 2, "turnEnded": true,
            "startedAt": "2026-11-27T03:00:00.000Z", "lastUsedAt": "2026-11-27T01:00:00.000Z"
        }}}}));
        let mut metadata = PropagationMetadata {
            projects_from_today: true,
            ..PropagationMetadata::default()
        };
        propagate_today_projects(&today, &mut periods, &mut metadata);
        let row = &periods["month"]["sessions"]["claude:s"];
        assert_eq!(row["projectId"], "p2");
        assert_eq!(row["title"], "Fresh");
        assert_eq!(row["contextWindow"].as_f64(), Some(200000.0));
        assert_eq!(row["contextTokens"].as_f64(), Some(12.0));
        assert_eq!(row["turnEnded"], false);
        assert_eq!(row["startedAt"], "2026-11-27T01:00:00.000Z");
        assert_eq!(row["lastUsedAt"], "2026-11-27T02:00:00.000Z");
    }

    #[test]
    fn codex_waiting_for_input_propagates_only_explicit_booleans() {
        let key = "codex:s";
        let mut periods = periods(json!({"month": {"sessions": {key: {
            "client": "codex", "waitingForInput": true
        }}}}));
        let mut metadata = PropagationMetadata::default();
        let absent = json!({"sessions": {key: {"client": "codex"}}});
        propagate_today_projects(&absent, &mut periods, &mut metadata);
        assert_eq!(
            periods["month"]["sessions"][key]["waitingForInput"], true,
            "absent today evidence does not clear the retained value"
        );

        let resolved = json!({"sessions": {key: {"client": "codex", "waitingForInput": false}}});
        propagate_today_projects(&resolved, &mut periods, &mut metadata);
        assert_eq!(periods["month"]["sessions"][key]["waitingForInput"], false);

        let waiting = json!({"sessions": {key: {"client": "codex", "waitingForInput": true}}});
        propagate_today_projects(&waiting, &mut periods, &mut metadata);
        assert_eq!(periods["month"]["sessions"][key]["waitingForInput"], true);

        let non_codex =
            json!({"sessions": {"claude:s": {"client": "claude", "waitingForInput": false}}});
        propagate_today_projects(&non_codex, &mut periods, &mut metadata);
        assert!(periods["month"]["sessions"].get("claude:s").is_none());
    }

    #[test]
    fn closed_day_identity_does_not_copy_context_or_times() {
        let source = json!({"sessions": {"claude:s": {
            "client": "claude", "projectId": "p2", "title": "New title",
            "contextWindow": 200000, "turnEnded": false,
            "startedAt": "2026-11-27T01:00:00.000Z", "lastUsedAt": "2026-11-27T02:00:00.000Z"
        }}});
        let mut periods = periods(json!({"yesterday": {"sessions": {"claude:s": {
            "client": "claude", "projectId": "p1", "title": "Old",
            "contextWindow": 123, "turnEnded": true,
            "startedAt": "2026-11-26T01:00:00.000Z", "lastUsedAt": "2026-11-26T02:00:00.000Z"
        }}}}));
        let mut metadata = PropagationMetadata {
            projects_from_today: true,
            ..PropagationMetadata::default()
        };
        propagate_identity(&source, &mut periods, &mut metadata);
        let row = &periods["yesterday"]["sessions"]["claude:s"];
        assert_eq!(row["projectId"], "p2");
        assert_eq!(row["title"], "New title");
        assert_eq!(row["contextWindow"].as_f64(), Some(123.0));
        assert_eq!(row["turnEnded"], true);
        assert_eq!(row["startedAt"], "2026-11-26T01:00:00.000Z");
        assert_eq!(row["lastUsedAt"], "2026-11-26T02:00:00.000Z");
    }
    #[test]
    fn cleared_title_and_context_are_authoritative() {
        let today = json!({"sessions": {"claude:s": {
            "client": "claude", "contextWindow": 0, "contextTokens": 0,
            "lastUsedAt": "2026-11-27T02:00:00.000Z"
        }}});
        let mut periods = periods(json!({"month": {"sessions": {"claude:s": {
            "client": "claude", "title": "Stale", "contextWindow": 200000,
            "contextTokens": 100, "turnEnded": true,
            "lastUsedAt": "2026-11-27T01:00:00.000Z"
        }}}}));
        let mut metadata = PropagationMetadata::default();
        metadata.scan_title_clears.insert(String::from("claude:s"));
        propagate_today_projects(&today, &mut periods, &mut metadata);
        let row = &periods["month"]["sessions"]["claude:s"];
        assert!(row.get("title").is_none());
        assert_eq!(row["contextWindow"], 0);
        assert_eq!(row["contextTokens"], 0);
        assert!(row.get("turnEnded").is_none());
    }

    #[test]
    fn watch_project_identity_does_not_overwrite_non_catalog_rows() {
        let today = json!({"sessions": {"claude:s": {
            "client": "claude", "projectId": "p2", "projectLabel": "New"
        }}});
        let mut periods = periods(json!({"month": {"sessions": {"claude:s": {
            "client": "claude", "projectId": "p1", "projectLabel": "Old"
        }}}}));
        let mut metadata = PropagationMetadata {
            projects_from_today: false,
            catalog_projects: json!({"today":{},"month":{},"allTime":{},"labels":{}}),
            ..PropagationMetadata::default()
        };
        propagate_today_projects(&today, &mut periods, &mut metadata);
        let row = &periods["month"]["sessions"]["claude:s"];
        assert_eq!(row["projectId"], "p1");
        assert_eq!(row["projectLabel"], "Old");
    }

    #[test]
    fn catalog_owned_project_follows_fresh_scan_and_updates_sources() {
        let key = "antigravity:s";
        let today = json!({"sessions": {key: {
            "client": "antigravity", "projectId": "p2", "projectLabel": "New"
        }}});
        let mut periods = periods(json!({"month": {"sessions": {key: {
            "client": "antigravity", "projectId": "p1", "projectLabel": "Old"
        }}}}));
        let mut metadata = PropagationMetadata {
            projects_from_today: false,
            catalog_projects: json!({
                "today":{key:"p1"},"month":{key:"p1"},"allTime":{},"labels":{}
            }),
            ..PropagationMetadata::default()
        };
        propagate_today_projects(&today, &mut periods, &mut metadata);
        let row = &periods["month"]["sessions"][key];
        assert_eq!(row["projectId"], "p2");
        assert_eq!(row["projectLabel"], "New");
        assert_eq!(metadata.catalog_projects["month"][key], "p2");
    }

    #[test]
    fn confirmed_catalog_project_removal_clears_owned_rows_and_sources() {
        let key = "antigravity:s";
        let today = json!({"sessions": {key: {"client": "antigravity"}}});
        let mut periods = periods(json!({"month": {"sessions": {key: {
            "client": "antigravity", "projectId": "p1", "projectLabel": "Old"
        }}}}));
        let mut metadata = PropagationMetadata {
            projects_from_today: false,
            catalog_projects: json!({"today":{},"month":{key:"p1"},"allTime":{},"labels":{}}),
            ..PropagationMetadata::default()
        };
        metadata
            .metadata_cache
            .insert(String::from(key), json!({"catalogProjectResolved": true}));
        propagate_today_projects(&today, &mut periods, &mut metadata);
        let row = &periods["month"]["sessions"][key];
        assert!(row.get("projectId").is_none());
        assert!(row.get("projectLabel").is_none());
        assert!(metadata.catalog_projects["month"].get(key).is_none());
    }
}
