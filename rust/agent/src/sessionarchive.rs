use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::archivehelpers::{
    archived_session_input, clone_json, date_parse_ms, day_key_add_days, deep_strict_equal,
    has_own_property, has_summary_period, iso_string, js_number, js_round, local_day, local_month,
    normalize_period_value, now_ms, number_value, object_entries, object_values, period_for,
    summary_period_mut, target_period, to_date_ms, valid_day_key,
};
use crate::cursorsessionguard::{
    is_legacy_cursor_entry, legacy_cursor_lookup, superseding_cursor_session_id,
};
use crate::cursorusageevents::CursorUsageEventSnapshot;
use crate::ompreconciliation::resolve_omp_fork_parents;
use crate::promasessionguard::is_fork_era_proma_session;

pub const SESSION_DAY_RETENTION: i64 = 30;
const PERIODS: [&str; 3] = ["today", "month", "allTime"];

thread_local! {
    static SESSION_KEY_CACHE: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(jssemantics::truthy)
}

fn truthy_or<'a>(primary: Option<&'a Value>, fallback: Option<&'a Value>) -> Option<&'a Value> {
    match primary {
        Some(value) if jssemantics::truthy(value) => Some(value),
        _ => fallback,
    }
}

fn truthy_string(value: Option<&Value>) -> String {
    match value {
        Some(value) if jssemantics::truthy(value) => jssemantics::string_convert(value),
        _ => String::new(),
    }
}

fn object_or_empty() -> Value {
    Value::Object(Map::new())
}

fn ensure_object<'a>(value: &'a mut Value, key: &str) -> Option<&'a mut Map<String, Value>> {
    let Value::Object(object) = value else {
        return None;
    };
    if !object.get(key).is_some_and(Value::is_object) {
        object.insert(String::from(key), object_or_empty());
    }
    match object.get_mut(key) {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn is_reasonix_session(session: &Value, key: &str) -> Result<bool, String> {
    Ok(matches!(
        reasonixsessionguard_rs::port::is_reasonix_synthetic_session(
            session.clone(),
            Value::String(String::from(key)),
        )?,
        Value::Bool(true)
    ))
}

fn is_pre_split(entry: &Value) -> Result<bool, String> {
    Ok(matches!(
        clientidentitysplits_rs::port::is_pre_split_entry(entry.clone())?,
        Value::Bool(true)
    ))
}

fn split_client_id(value: &Value) -> Result<Option<String>, String> {
    match clientidentitysplits_rs::port::split_client_id_for(value.clone())? {
        Value::String(id) => Ok(Some(id)),
        _ => Ok(None),
    }
}

fn compute_session_key(client: &Value, session_id: &Value) -> Result<Option<String>, String> {
    let mut candidate = Map::new();
    candidate.insert(String::from("client"), client.clone());
    candidate.insert(String::from("sessionId"), session_id.clone());
    candidate.insert(String::from("totalTokens"), Value::from(1));
    let mut sessions = Map::new();
    sessions.insert(String::from("candidate"), Value::Object(candidate));
    let mut input = Map::new();
    input.insert(String::from("sessions"), Value::Object(sessions));
    let period = normalize_period_value(&Value::Object(input))?;
    let Some(session) = period
        .get("sessions")
        .and_then(Value::as_object)
        .and_then(|sessions| sessions.values().next())
    else {
        return Ok(None);
    };
    if !session.is_object() {
        return Ok(None);
    }
    let client = session.get("client").unwrap_or(&Value::Null);
    let session_id = session.get("sessionId").unwrap_or(&Value::Null);
    if !jssemantics::truthy(client) || !jssemantics::truthy(session_id) {
        return Ok(None);
    }
    Ok(Some(format!(
        "{}:{}",
        jssemantics::string_convert(client),
        jssemantics::string_convert(session_id)
    )))
}

fn session_key_values(client: &Value, session_id: &Value) -> Result<Option<String>, String> {
    if let (Value::String(client), Value::String(session_id)) = (client, session_id) {
        let cache_key = format!("{client}\0{session_id}");
        let cached = SESSION_KEY_CACHE.with(|cache| cache.borrow().get(&cache_key).cloned());
        if let Some(cached) = cached {
            return Ok(cached);
        }
        let computed = compute_session_key(
            &Value::String(client.clone()),
            &Value::String(session_id.clone()),
        )?;
        SESSION_KEY_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if cache.len() >= 50_000 {
                cache.clear();
            }
            cache.insert(cache_key, computed.clone());
        });
        return Ok(computed);
    }
    compute_session_key(client, session_id)
}

fn session_key(client: &str, session_id: &str) -> Result<Option<String>, String> {
    session_key_values(
        &Value::String(String::from(client)),
        &Value::String(String::from(session_id)),
    )
}

fn normalized_session_from(value: &Value, fallback_key: &str) -> Result<Option<Value>, String> {
    if is_reasonix_session(value, fallback_key)? {
        return Ok(None);
    }
    let key = if fallback_key.is_empty() {
        "session"
    } else {
        fallback_key
    };
    let mut sessions = Map::new();
    sessions.insert(String::from(key), value.clone());
    let mut input = Map::new();
    input.insert(String::from("sessions"), Value::Object(sessions));
    let normalized = normalize_period_value(&Value::Object(input))?;
    Ok(normalized
        .get("sessions")
        .and_then(Value::as_object)
        .and_then(|sessions| sessions.values().next().cloned())
        .filter(Value::is_object))
}

fn same_json(left: Option<&Value>, right: Option<&Value>) -> bool {
    let null = Value::Null;
    let left = match left {
        Some(value) if jssemantics::truthy(value) => value,
        _ => &null,
    };
    let right = match right {
        Some(value) if jssemantics::truthy(value) => value,
        _ => &null,
    };
    deep_strict_equal(left, right)
}

fn has_session_usage(session: Option<&Value>) -> bool {
    number_value(session.and_then(|session| session.get("totalTokens"))) > 0.0
        || number_value(session.and_then(|session| session.get("costUsd"))) > 0.0
}

fn strip_live_fields(session: &mut Value) {
    if let Value::Object(object) = session {
        object.shift_remove("liveActivity");
        object.shift_remove("waitingForInput");
    }
}

fn session_with_retained_settings(
    session: &Value,
    previous: Option<&Value>,
) -> Result<Value, String> {
    let timestamp = session
        .get("lastUsedAt")
        .and_then(|value| date_parse_ms(Some(value)));
    let Some(previous) = previous else {
        return Ok(session.clone());
    };
    let Some(timestamp) = timestamp else {
        return Ok(session.clone());
    };
    if Some(timestamp)
        != previous
            .get("lastUsedAt")
            .and_then(|value| date_parse_ms(Some(value)))
    {
        return Ok(session.clone());
    }
    let reasoning_client = matches!(
        usage_rs::sessionlive_port::is_session_reasoning_effort_client(
            session.get("client").cloned().unwrap_or(Value::Null),
        )?,
        Value::Bool(true)
    );
    let mut fields = vec!["latestModel"];
    if reasoning_client {
        fields.push("reasoningEffort");
    }
    let mut retained = Vec::new();
    for field in fields {
        if !has_own_property(session, field)
            && has_own_property(previous, field)
            && let Some(value) = previous.get(field)
        {
            retained.push((field, value.clone()));
        }
    }
    if retained.is_empty() {
        return Ok(session.clone());
    }
    let mut out = clone_json(session);
    if let Value::Object(object) = &mut out {
        for (field, value) in retained {
            object.insert(String::from(field), value);
        }
    }
    Ok(out)
}

fn normalize_archive_entry(raw_key: &str, raw_entry: &Value) -> Result<Option<Value>, String> {
    if !raw_entry.is_object() || is_reasonix_session(raw_entry, raw_key)? {
        return Ok(None);
    }
    let raw_periods = match raw_entry.get("periods") {
        Some(periods) if matches!(periods, Value::Object(_) | Value::Array(_)) => periods.clone(),
        _ => raw_entry.clone(),
    };
    let captured_ms = to_date_ms(raw_entry.get("capturedAt"));
    let mut entry = Map::new();
    entry.insert(String::from("client"), Value::String(String::new()));
    entry.insert(String::from("sessionId"), Value::String(String::new()));
    entry.insert(
        String::from("capturedAt"),
        Value::String(iso_string(captured_ms)),
    );
    entry.insert(
        String::from("day"),
        Value::String(if truthy(raw_entry.get("day")) {
            truthy_string(raw_entry.get("day"))
        } else {
            local_day(to_date_ms(raw_entry.get("capturedAt")))
        }),
    );
    entry.insert(
        String::from("month"),
        Value::String(if truthy(raw_entry.get("month")) {
            truthy_string(raw_entry.get("month"))
        } else {
            local_month(to_date_ms(raw_entry.get("capturedAt")))
        }),
    );
    if raw_entry
        .get("clientIdentityGeneration")
        .is_some_and(|value| !jssemantics::is_undefined(value))
    {
        entry.insert(
            String::from("clientIdentityGeneration"),
            js_number(number_value(raw_entry.get("clientIdentityGeneration"))),
        );
    }
    entry.insert(String::from("periodWindows"), object_or_empty());
    entry.insert(String::from("periods"), object_or_empty());
    let mut entry_value = Value::Object(entry);

    let raw_days = raw_entry.get("days").cloned().unwrap_or(Value::Null);
    for (day, raw_day) in object_entries(&raw_days) {
        if !valid_day_key(&day) {
            continue;
        }
        let raw_session = raw_day.get("session").cloned().unwrap_or(Value::Null);
        let Some(mut session) = normalized_session_from(&raw_session, raw_key)? else {
            continue;
        };
        if !has_session_usage(Some(&session)) {
            continue;
        }
        if session_key_values(
            session.get("client").unwrap_or(&Value::Null),
            session.get("sessionId").unwrap_or(&Value::Null),
        )?
        .is_none()
        {
            continue;
        }
        strip_live_fields(&mut session);
        if let Value::Object(entry) = &mut entry_value {
            entry.insert(
                String::from("client"),
                session.get("client").cloned().unwrap_or(Value::Null),
            );
            entry.insert(
                String::from("sessionId"),
                session.get("sessionId").cloned().unwrap_or(Value::Null),
            );
        }
        let captured_value = match raw_day.get("capturedAt") {
            Some(value) if jssemantics::truthy(value) => value.clone(),
            _ => raw_entry.get("capturedAt").cloned().unwrap_or(Value::Null),
        };
        let mut row = Map::new();
        row.insert(
            String::from("capturedAt"),
            Value::String(iso_string(to_date_ms(Some(&captured_value)))),
        );
        row.insert(String::from("session"), session);
        if let Some(days) = ensure_object(&mut entry_value, "days") {
            days.insert(day, Value::Object(row));
        }
    }

    for period_name in PERIODS {
        let raw_session = raw_periods.get(period_name).cloned().unwrap_or(Value::Null);
        let Some(mut session) = normalized_session_from(&raw_session, raw_key)? else {
            continue;
        };
        if is_reasonix_session(&session, raw_key)? {
            continue;
        }
        let explicit_zero = matches!(
            raw_session.get("totalTokens"),
            Some(value) if jssemantics::as_number(value).is_some_and(|number| number == 0.0)
        );
        if !has_session_usage(Some(&session)) && !explicit_zero {
            continue;
        }
        strip_live_fields(&mut session);
        let Some(key) = session_key_values(
            session.get("client").unwrap_or(&Value::Null),
            session.get("sessionId").unwrap_or(&Value::Null),
        )?
        else {
            continue;
        };
        let _ = key;
        if let Value::Object(entry) = &mut entry_value {
            entry.insert(
                String::from("client"),
                session.get("client").cloned().unwrap_or(Value::Null),
            );
            entry.insert(
                String::from("sessionId"),
                session.get("sessionId").cloned().unwrap_or(Value::Null),
            );
        }
        if let Some(periods) = ensure_object(&mut entry_value, "periods") {
            periods.insert(String::from(period_name), session);
        }
        let raw_window = raw_entry
            .get("periodWindows")
            .and_then(|windows| windows.get(period_name))
            .cloned()
            .unwrap_or_else(object_or_empty);
        let captured_value = match raw_window.get("capturedAt") {
            Some(value) if jssemantics::truthy(value) => value.clone(),
            _ => raw_entry.get("capturedAt").cloned().unwrap_or(Value::Null),
        };
        let captured = to_date_ms(Some(&captured_value));
        let mut window = Map::new();
        window.insert(
            String::from("capturedAt"),
            Value::String(iso_string(captured)),
        );
        if period_name == "today" {
            let day = if truthy(raw_window.get("day")) {
                truthy_string(raw_window.get("day"))
            } else if truthy(raw_entry.get("day")) {
                truthy_string(raw_entry.get("day"))
            } else {
                local_day(to_date_ms(raw_entry.get("capturedAt")))
            };
            window.insert(String::from("day"), Value::String(day));
        }
        if period_name == "month" {
            let month = if truthy(raw_window.get("month")) {
                truthy_string(raw_window.get("month"))
            } else if truthy(raw_entry.get("month")) {
                truthy_string(raw_entry.get("month"))
            } else {
                local_month(to_date_ms(raw_entry.get("capturedAt")))
            };
            window.insert(String::from("month"), Value::String(month));
        }
        if let Some(windows) = ensure_object(&mut entry_value, "periodWindows") {
            windows.insert(String::from(period_name), Value::Object(window));
        }
    }

    let client = truthy_string(entry_value.get("client"));
    let session_id = truthy_string(entry_value.get("sessionId"));
    let has_periods = entry_value
        .get("periods")
        .and_then(Value::as_object)
        .is_some_and(|periods| !periods.is_empty());
    let has_days = entry_value.get("days").is_some();
    if client.is_empty() || session_id.is_empty() || (!has_periods && !has_days) {
        return Ok(None);
    }

    if truthy(raw_entry.get("supersededBy")) {
        let stripped = truthy_string(raw_entry.get("supersededBy"))
            .strip_prefix("cursor:")
            .map(String::from)
            .unwrap_or_else(|| truthy_string(raw_entry.get("supersededBy")));
        if let Some(cursor_key) = session_key("cursor", &stripped)?
            && is_legacy_cursor_entry(&entry_value)
            && let Value::Object(entry) = &mut entry_value
        {
            entry.insert(String::from("supersededBy"), Value::String(cursor_key));
        }
    }
    if entry_value.get("client").and_then(Value::as_str) == Some("pi")
        && is_pre_split(&entry_value)?
        && raw_entry
            .get("supersededBy")
            .and_then(Value::as_str)
            .is_some_and(|value| value.starts_with("omp:"))
    {
        let parent = raw_entry
            .get("supersededBy")
            .and_then(Value::as_str)
            .unwrap_or("")
            .strip_prefix("omp:")
            .unwrap_or("");
        if let Some(parent_key) = session_key("omp", parent)?
            && let Value::Object(entry) = &mut entry_value
        {
            entry.insert(String::from("supersededBy"), Value::String(parent_key));
        }
    }
    Ok(Some(entry_value))
}

fn merge_archive_entry(existing: &mut Value, raw_key: &str, canonical_key: &str, incoming: &Value) {
    let incoming_periods = incoming
        .get("periods")
        .cloned()
        .unwrap_or_else(object_or_empty);
    for (period_name, incoming_session) in object_entries(&incoming_periods) {
        let before_window = existing
            .get("periodWindows")
            .and_then(|windows| windows.get(&period_name))
            .and_then(|window| window.get("capturedAt"));
        let before = date_parse_ms(truthy_or(before_window, existing.get("capturedAt")))
            .map_or(0.0, |ms| ms as f64);
        let after_window = incoming
            .get("periodWindows")
            .and_then(|windows| windows.get(&period_name))
            .and_then(|window| window.get("capturedAt"));
        let after = date_parse_ms(truthy_or(after_window, incoming.get("capturedAt")))
            .map_or(0.0, |ms| ms as f64);
        if truthy(
            existing
                .get("periods")
                .and_then(|periods| periods.get(&period_name)),
        ) && (before > after || (before == after && raw_key != canonical_key))
        {
            continue;
        }
        if let Some(periods) = ensure_object(existing, "periods") {
            periods.insert(period_name.clone(), incoming_session.clone());
        }
        if let Some(window) = incoming
            .get("periodWindows")
            .and_then(|windows| windows.get(&period_name))
            && let Some(windows) = ensure_object(existing, "periodWindows")
        {
            windows.insert(period_name, window.clone());
        }
    }
    let incoming_days = incoming
        .get("days")
        .cloned()
        .unwrap_or_else(object_or_empty);
    for (day, incoming_day) in object_entries(&incoming_days) {
        let kept = existing.get("days").and_then(|days| days.get(&day));
        if let Some(kept) = kept {
            let kept_captured = kept.get("capturedAt").and_then(Value::as_str).unwrap_or("");
            let incoming_captured = incoming_day
                .get("capturedAt")
                .and_then(Value::as_str)
                .unwrap_or("");
            if jssemantics::utf16_cmp(kept_captured, incoming_captured)
                == std::cmp::Ordering::Greater
                || (kept_captured == incoming_captured && raw_key != canonical_key)
            {
                continue;
            }
        }
        if let Some(days) = ensure_object(existing, "days") {
            days.insert(day, incoming_day.clone());
        }
    }
    let existing_captured = existing
        .get("capturedAt")
        .and_then(Value::as_str)
        .unwrap_or("");
    let incoming_captured = incoming
        .get("capturedAt")
        .and_then(Value::as_str)
        .unwrap_or("");
    if jssemantics::utf16_cmp(incoming_captured, existing_captured) == std::cmp::Ordering::Greater
        && let Value::Object(existing_object) = existing
    {
        for key in ["capturedAt", "day", "month"] {
            if let Some(value) = incoming.get(key) {
                existing_object.insert(String::from(key), value.clone());
            }
        }
    }
}

pub fn normalize_session_usage_archive(raw_archive: &Value) -> Result<Value, String> {
    let source = match raw_archive.get("sessions") {
        Some(sessions) if matches!(sessions, Value::Object(_) | Value::Array(_)) => {
            sessions.clone()
        }
        _ => raw_archive.clone(),
    };
    let mut sessions = Map::new();
    if matches!(source, Value::Object(_) | Value::Array(_)) {
        for (raw_key, raw_entry) in object_entries(&source) {
            let Some(entry) = normalize_archive_entry(&raw_key, raw_entry)? else {
                continue;
            };
            let client = truthy_string(entry.get("client"));
            let session_id = truthy_string(entry.get("sessionId"));
            let canonical_key = format!("{client}:{session_id}");
            if let Some(existing) = sessions.get_mut(&canonical_key) {
                merge_archive_entry(existing, &raw_key, &canonical_key, &entry);
            } else {
                sessions.insert(canonical_key, entry);
            }
        }
    }
    let mut archive = Map::new();
    archive.insert(String::from("version"), Value::from(1));
    archive.insert(String::from("sessions"), Value::Object(sessions));
    Ok(Value::Object(archive))
}

pub fn canonical_session_usage_archive(value: &Value) -> bool {
    value
        .get("version")
        .and_then(jssemantics::as_number)
        .is_some_and(|version| version == 1.0)
        && value
            .get("sessions")
            .is_some_and(|sessions| matches!(sessions, Value::Object(_) | Value::Array(_)))
}

pub fn session_usage_archive_date(device_record: Option<&Value>, fallback_ms: i64) -> i64 {
    let Some(device_record) = device_record else {
        return fallback_ms;
    };
    match device_record.get("updatedAt") {
        Some(value) if jssemantics::truthy(value) => {
            jssemantics::date_constructor_ms(value).unwrap_or(fallback_ms)
        }
        _ => fallback_ms,
    }
}

fn is_full_session_scan(device_record: &Value) -> bool {
    device_record
        .get("sessionUsageArchiveFullScan")
        .is_some_and(|value| matches!(value, Value::Bool(true)))
        && PERIODS.iter().all(|name| {
            let nested = device_record
                .get("periods")
                .and_then(|periods| periods.get(name));
            let value = match nested {
                Some(value) if jssemantics::truthy(value) => value,
                _ => device_record.get(name).unwrap_or(&Value::Null),
            };
            matches!(value, Value::Object(_) | Value::Array(_))
                && value.get("sessions").is_some_and(|sessions| {
                    matches!(sessions, Value::Object(_) | Value::Array(_))
                        && jssemantics::truthy(sessions)
                })
        })
}

fn prune_expired_session_usage_periods(archive: &mut Value, capture_ms: i64) -> Vec<String> {
    let day = local_day(capture_ms);
    let month = local_month(capture_ms);
    let prune_day = !truthy(archive.get("prunedDay"))
        || archive
            .get("prunedDay")
            .and_then(Value::as_str)
            .is_some_and(|frontier| {
                jssemantics::utf16_cmp(frontier, &day) == std::cmp::Ordering::Less
            });
    let prune_month = !truthy(archive.get("prunedMonth"))
        || archive
            .get("prunedMonth")
            .and_then(Value::as_str)
            .is_some_and(|frontier| {
                jssemantics::utf16_cmp(frontier, &month) == std::cmp::Ordering::Less
            });
    if !prune_day && !prune_month {
        return Vec::new();
    }
    let oldest_day = day_key_add_days(&day, -(SESSION_DAY_RETENTION - 1))
        .unwrap_or_else(|| String::from("0000-01-01"));
    let mut changed_keys = Vec::new();
    if let Some(Value::Object(sessions)) = archive.get_mut("sessions") {
        for (archive_key, entry) in sessions.iter_mut() {
            let mut changed = false;
            if prune_day
                && entry.get("days").is_some()
                && let Some(Value::Object(days)) = entry.get_mut("days")
            {
                let remove: Vec<String> = days
                    .keys()
                    .filter(|day| {
                        jssemantics::utf16_cmp(day, &oldest_day) == std::cmp::Ordering::Less
                    })
                    .cloned()
                    .collect();
                if !remove.is_empty() {
                    changed = true;
                    for day in remove {
                        days.remove(&day);
                    }
                }
                if days.is_empty()
                    && let Value::Object(entry_object) = entry
                {
                    entry_object.shift_remove("days");
                }
            }
            ensure_object(entry, "periodWindows");

            let retained_day = {
                let window_day = entry
                    .get("periodWindows")
                    .and_then(|windows| windows.get("today"))
                    .and_then(|window| window.get("day"));
                if truthy(window_day) {
                    truthy_string(window_day)
                } else {
                    truthy_string(entry.get("day"))
                }
            };
            if prune_day
                && truthy(
                    entry
                        .get("periods")
                        .and_then(|periods| periods.get("today")),
                )
                && (retained_day.is_empty()
                    || jssemantics::utf16_cmp(&retained_day, &day) == std::cmp::Ordering::Less)
            {
                if !retained_day.is_empty()
                    && jssemantics::utf16_cmp(&retained_day, &oldest_day)
                        != std::cmp::Ordering::Less
                    && has_session_usage(
                        entry
                            .get("periods")
                            .and_then(|periods| periods.get("today")),
                    )
                {
                    let observed_at = entry
                        .get("periodWindows")
                        .and_then(|windows| windows.get("today"))
                        .and_then(|window| window.get("capturedAt"))
                        .filter(|value| jssemantics::truthy(value))
                        .cloned()
                        .or_else(|| entry.get("capturedAt").cloned())
                        .unwrap_or(Value::Null);
                    let kept = entry
                        .get("days")
                        .and_then(|days| days.get(&retained_day))
                        .cloned();
                    let replace = kept.as_ref().is_none_or(|kept| {
                        let kept_ms = kept
                            .get("capturedAt")
                            .and_then(|value| date_parse_ms(Some(value)))
                            .map(|ms| ms as f64)
                            .unwrap_or(f64::NAN);
                        let observed_ms = date_parse_ms(Some(&observed_at))
                            .map(|ms| ms as f64)
                            .unwrap_or(f64::NAN);
                        kept_ms < observed_ms
                    });
                    if replace {
                        let mut row = Map::new();
                        row.insert(String::from("capturedAt"), observed_at);
                        row.insert(
                            String::from("session"),
                            entry
                                .get("periods")
                                .and_then(|periods| periods.get("today"))
                                .cloned()
                                .unwrap_or(Value::Null),
                        );
                        if let Some(days) = ensure_object(entry, "days") {
                            days.insert(retained_day.clone(), Value::Object(row));
                        }
                    }
                }
                if let Some(Value::Object(periods)) = entry.get_mut("periods") {
                    periods.shift_remove("today");
                }
                if let Some(Value::Object(windows)) = entry.get_mut("periodWindows") {
                    windows.shift_remove("today");
                }
                changed = true;
            }

            let retained_month = {
                let window_month = entry
                    .get("periodWindows")
                    .and_then(|windows| windows.get("month"))
                    .and_then(|window| window.get("month"));
                if truthy(window_month) {
                    truthy_string(window_month)
                } else {
                    truthy_string(entry.get("month"))
                }
            };
            if prune_month
                && truthy(
                    entry
                        .get("periods")
                        .and_then(|periods| periods.get("month")),
                )
                && (retained_month.is_empty()
                    || jssemantics::utf16_cmp(&retained_month, &month) == std::cmp::Ordering::Less)
            {
                if let Some(Value::Object(periods)) = entry.get_mut("periods") {
                    periods.shift_remove("month");
                }
                if let Some(Value::Object(windows)) = entry.get_mut("periodWindows") {
                    windows.shift_remove("month");
                }
                changed = true;
            }
            if changed {
                changed_keys.push(archive_key.clone());
            }
        }
    }
    if prune_day && let Value::Object(object) = archive {
        object.insert(String::from("prunedDay"), Value::String(day));
    }
    if prune_month && let Value::Object(object) = archive {
        object.insert(String::from("prunedMonth"), Value::String(month));
    }
    changed_keys
}

#[derive(Default)]
pub struct SessionArchiveUpdateOptions<'a> {
    pub canonical_summary: bool,
    pub home_dir: Option<&'a str>,
    pub cursor_usage_events: Option<&'a mut (dyn FnMut() -> Option<CursorUsageEventSnapshot> + 'a)>,
}

fn raw_period(record: &Value, period_name: &str) -> Value {
    let nested = record
        .get("periods")
        .filter(|periods| matches!(periods, Value::Object(_) | Value::Array(_)))
        .and_then(|periods| periods.get(period_name));
    match nested {
        Some(value) if jssemantics::truthy(value) => value.clone(),
        _ => record.get(period_name).cloned().unwrap_or(Value::Null),
    }
}

fn push_changed(changed_keys: &mut Vec<String>, changed_set: &mut HashSet<String>, key: &str) {
    if changed_set.insert(String::from(key)) {
        changed_keys.push(String::from(key));
    }
}

fn new_archive_entry(client: &str, session_id: &str, capture_ms: i64) -> Value {
    let mut entry = Map::new();
    entry.insert(String::from("client"), Value::String(String::from(client)));
    entry.insert(
        String::from("sessionId"),
        Value::String(String::from(session_id)),
    );
    entry.insert(
        String::from("capturedAt"),
        Value::String(iso_string(capture_ms)),
    );
    entry.insert(String::from("day"), Value::String(local_day(capture_ms)));
    entry.insert(
        String::from("month"),
        Value::String(local_month(capture_ms)),
    );
    entry.insert(String::from("clientIdentityGeneration"), Value::from(2));
    entry.insert(String::from("periodWindows"), object_or_empty());
    entry.insert(String::from("periods"), object_or_empty());
    Value::Object(entry)
}

fn capture_session_days(
    archive: &mut Value,
    device_record: &Value,
    capture_ms: i64,
    live_keys: Option<&HashSet<String>>,
    source_archived_keys: &HashSet<String>,
    changed_keys: &mut Vec<String>,
    changed_set: &mut HashSet<String>,
) -> Result<(), String> {
    let Some(days_value) = device_record.get("nativeRangeDays") else {
        return Ok(());
    };
    if !matches!(days_value, Value::Object(_) | Value::Array(_)) {
        return Ok(());
    }
    let captured_at = iso_string(capture_ms);
    let oldest_day = day_key_add_days(&local_day(capture_ms), -(SESSION_DAY_RETENTION - 1))
        .unwrap_or_else(|| String::from("0000-01-01"));
    let today = local_day(capture_ms);
    let scanned_days: Vec<String> = object_entries(days_value)
        .into_iter()
        .map(|(day, _)| day)
        .filter(|day| {
            valid_day_key(day)
                && jssemantics::utf16_cmp(day, &oldest_day) != std::cmp::Ordering::Less
                && jssemantics::utf16_cmp(day, &today) == std::cmp::Ordering::Less
        })
        .collect();
    let mut seen: HashMap<String, HashSet<String>> = scanned_days
        .iter()
        .map(|day| (day.clone(), HashSet::new()))
        .collect();

    for day in &scanned_days {
        let sessions = days_value
            .get(day)
            .and_then(|row| row.get("sessions"))
            .cloned()
            .unwrap_or(Value::Null);
        for observation in object_values(&sessions) {
            if is_reasonix_session(observation, "")? || !has_session_usage(Some(observation)) {
                continue;
            }
            let Some(key) = session_key_values(
                observation.get("client").unwrap_or(&Value::Null),
                observation.get("sessionId").unwrap_or(&Value::Null),
            )?
            else {
                continue;
            };
            if let Some(day_seen) = seen.get_mut(day) {
                day_seen.insert(key.clone());
            }
            if source_archived_keys.contains(&key) {
                continue;
            }
            let previous = archive
                .get("sessions")
                .and_then(|entries| entries.get(&key))
                .and_then(|entry| entry.get("days"))
                .and_then(|days| days.get(day))
                .cloned();
            if previous.as_ref().is_some_and(|row| {
                date_parse_ms(row.get("capturedAt")).is_some_and(|retained| retained > capture_ms)
            }) {
                continue;
            }
            if previous
                .as_ref()
                .is_some_and(|row| same_json(row.get("session"), Some(observation)))
            {
                continue;
            }
            let mut session = clone_json(observation);
            strip_live_fields(&mut session);
            if previous
                .as_ref()
                .is_some_and(|row| same_json(row.get("session"), Some(&session)))
            {
                continue;
            }
            let client = truthy_string(session.get("client"));
            let session_id = truthy_string(session.get("sessionId"));
            let mut row = Map::new();
            row.insert(
                String::from("capturedAt"),
                Value::String(captured_at.clone()),
            );
            row.insert(String::from("session"), session);
            if let Some(Value::Object(entries)) = archive.get_mut("sessions") {
                if !entries.contains_key(&key) {
                    entries.insert(
                        key.clone(),
                        new_archive_entry(&client, &session_id, capture_ms),
                    );
                }
                if let Some(entry) = entries.get_mut(&key)
                    && let Some(days) = ensure_object(entry, "days")
                {
                    days.insert(day.clone(), Value::Object(row));
                }
            }
            push_changed(changed_keys, changed_set, &key);
        }
    }

    let Some(live_keys) = live_keys else {
        return Ok(());
    };
    if let Some(Value::Object(entries)) = archive.get_mut("sessions") {
        for (key, entry) in entries.iter_mut() {
            if entry.get("days").is_none() {
                continue;
            }
            let identity = session_key_values(
                entry.get("client").unwrap_or(&Value::Null),
                entry.get("sessionId").unwrap_or(&Value::Null),
            )?;
            if !identity
                .as_ref()
                .is_some_and(|identity| live_keys.contains(identity))
            {
                continue;
            }
            let mut changed = false;
            for day in &scanned_days {
                let kept = entry.get("days").and_then(|days| days.get(day)).cloned();
                let Some(kept) = kept else {
                    continue;
                };
                if seen.get(day).is_some_and(|keys| keys.contains(key))
                    || date_parse_ms(kept.get("capturedAt"))
                        .is_some_and(|retained| retained > capture_ms)
                {
                    continue;
                }
                if let Some(Value::Object(days)) = entry.get_mut("days") {
                    days.remove(day);
                }
                changed = true;
            }
            if entry
                .get("days")
                .and_then(Value::as_object)
                .is_some_and(Map::is_empty)
                && let Value::Object(entry_object) = entry
            {
                entry_object.shift_remove("days");
            }
            if changed {
                push_changed(changed_keys, changed_set, key);
            }
        }
    }
    Ok(())
}

fn legacy_pi_fork_parents(
    archive: &Value,
    device_record: Option<&Value>,
    fallback_ms: i64,
    home_dir: &str,
) -> Result<Vec<(String, String)>, String> {
    let Some(device_record) = device_record else {
        return Ok(Vec::new());
    };
    if !is_full_session_scan(device_record) {
        return Ok(Vec::new());
    }
    let scan_time = session_usage_archive_date(Some(device_record), fallback_ms);
    let all_time = raw_period(device_record, "allTime");
    let live = all_time
        .get("sessions")
        .cloned()
        .unwrap_or_else(object_or_empty);
    let live_map = match &live {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    let mut candidates = Vec::new();
    for (_, entry) in object_entries(archive.get("sessions").unwrap_or(&Value::Null)) {
        if entry.get("client").and_then(Value::as_str) != Some("pi")
            || !is_pre_split(entry)?
            || truthy(entry.get("supersededBy"))
        {
            continue;
        }
        let window_captured = entry
            .get("periodWindows")
            .and_then(|windows| windows.get("allTime"))
            .and_then(|window| window.get("capturedAt"));
        let captured = truthy_or(window_captured, entry.get("capturedAt"));
        if date_parse_ms(captured).is_some_and(|captured| captured > scan_time) {
            continue;
        }
        let session_id = truthy_string(entry.get("sessionId"));
        if session_id.is_empty()
            || live
                .get(format!("pi:{session_id}").as_str())
                .is_some_and(jssemantics::truthy)
            || live
                .get(format!("omp:{session_id}").as_str())
                .is_some_and(jssemantics::truthy)
        {
            continue;
        }
        candidates.push((session_id, entry));
    }
    if candidates.is_empty()
        || !object_values(&live)
            .iter()
            .any(|session| session.get("client").and_then(Value::as_str) == Some("omp"))
    {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = candidates.into_iter().map(|(id, _)| id).collect();
    Ok(resolve_omp_fork_parents(&ids, &live_map, home_dir))
}

fn link_legacy_cursor_events(
    archive: &mut Value,
    options: &mut SessionArchiveUpdateOptions<'_>,
    changed_keys: &mut Vec<String>,
    changed_set: &mut HashSet<String>,
) -> Result<(), String> {
    if options.cursor_usage_events.is_none() {
        return Ok(());
    }
    let mut pending = Vec::new();
    for (key, entry) in object_entries(archive.get("sessions").unwrap_or(&Value::Null)) {
        if truthy(entry.get("supersededBy")) || !is_legacy_cursor_entry(entry) {
            continue;
        }
        if let Some(lookup) = legacy_cursor_lookup(entry) {
            pending.push((key, lookup));
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    let Some(reader) = options.cursor_usage_events.as_deref_mut() else {
        return Ok(());
    };
    let Some(snapshot) = reader() else {
        return Ok(());
    };
    for (key, lookup) in pending {
        let Some(session_id) = superseding_cursor_session_id(lookup, &snapshot) else {
            continue;
        };
        let canonical = session_key("cursor", &session_id)?;
        if let Some(Value::Object(entries)) = archive.get_mut("sessions")
            && let Some(Value::Object(entry)) = entries.get_mut(&key)
        {
            entry.insert(
                String::from("supersededBy"),
                canonical.map(Value::String).unwrap_or(Value::Null),
            );
        }
        push_changed(changed_keys, changed_set, &key);
    }
    Ok(())
}

pub fn update_session_usage_archive(
    archive: &mut Value,
    device_record: Option<&Value>,
    capture_ms: i64,
    options: &mut SessionArchiveUpdateOptions<'_>,
) -> Result<Vec<String>, String> {
    if !canonical_session_usage_archive(archive) {
        *archive = normalize_session_usage_archive(archive)?;
    }
    let mut changed_keys = prune_expired_session_usage_periods(archive, capture_ms);
    let mut changed_set: HashSet<String> = changed_keys.iter().cloned().collect();
    let Some(device_record) = device_record.filter(|record| record.is_object()) else {
        return Ok(changed_keys);
    };
    let captured_at_iso = iso_string(capture_ms);
    let day = local_day(capture_ms);
    let month = local_month(capture_ms);
    let source_archived_keys: HashSet<String> = device_record
        .get("codexLocalSessionKeys")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let full_scan = is_full_session_scan(device_record);
    let all_time = if options.canonical_summary {
        raw_period(device_record, "allTime")
    } else if full_scan {
        period_for(device_record, "allTime")?
    } else {
        Value::Null
    };
    let mut live_keys = HashSet::new();
    if full_scan {
        for session in object_values(all_time.get("sessions").unwrap_or(&Value::Null)) {
            if let Some(key) = session_key_values(
                session.get("client").unwrap_or(&Value::Null),
                session.get("sessionId").unwrap_or(&Value::Null),
            )? {
                live_keys.insert(key);
            }
        }
    }
    let watch_today = if device_record
        .get("sessionUsageArchiveFullScan")
        .is_some_and(|value| matches!(value, Value::Bool(false)))
    {
        Some(if options.canonical_summary {
            raw_period(device_record, "today")
        } else {
            period_for(device_record, "today")?
        })
    } else {
        None
    };

    for period_name in PERIODS {
        if period_name == "today"
            && truthy(archive.get("prunedDay"))
            && archive
                .get("prunedDay")
                .and_then(Value::as_str)
                .is_some_and(|frontier| {
                    jssemantics::utf16_cmp(&day, frontier) == std::cmp::Ordering::Less
                })
        {
            continue;
        }
        if period_name == "month"
            && truthy(archive.get("prunedMonth"))
            && archive
                .get("prunedMonth")
                .and_then(Value::as_str)
                .is_some_and(|frontier| {
                    jssemantics::utf16_cmp(&month, frontier) == std::cmp::Ordering::Less
                })
        {
            continue;
        }
        let raw = raw_period(device_record, period_name);
        let period = if options.canonical_summary {
            if matches!(raw, Value::Object(_) | Value::Array(_)) {
                raw
            } else {
                object_or_empty()
            }
        } else {
            period_for(device_record, period_name)?
        };
        let mut observations = object_values(period.get("sessions").unwrap_or(&Value::Null))
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        if full_scan && period_name != "allTime" {
            let mut synthetic = Vec::new();
            for (key, entry) in object_entries(archive.get("sessions").unwrap_or(&Value::Null)) {
                let identity = session_key_values(
                    entry.get("client").unwrap_or(&Value::Null),
                    entry.get("sessionId").unwrap_or(&Value::Null),
                )?;
                if !truthy(
                    entry
                        .get("periods")
                        .and_then(|periods| periods.get(period_name)),
                ) || !identity
                    .as_ref()
                    .is_some_and(|identity| live_keys.contains(identity))
                    || period
                        .get("sessions")
                        .and_then(|sessions| sessions.get(identity.as_deref().unwrap_or("")))
                        .is_some_and(jssemantics::truthy)
                    || source_archived_keys.contains(&key)
                {
                    continue;
                }
                synthetic.push(serde_json::json!({
                    "client": entry.get("client").cloned().unwrap_or(Value::Null),
                    "sessionId": entry.get("sessionId").cloned().unwrap_or(Value::Null),
                    "totalTokens": 0,
                    "costUsd": 0,
                }));
            }
            observations.extend(synthetic);
        }

        for observation in observations {
            let has_usage = has_session_usage(Some(&observation));
            let explicit_zero = matches!(
                observation.get("totalTokens"),
                Some(value) if jssemantics::as_number(value).is_some_and(|number| number == 0.0)
            );
            if is_reasonix_session(&observation, "")? || (!has_usage && !explicit_zero) {
                continue;
            }
            let Some(archive_key) = session_key_values(
                observation.get("client").unwrap_or(&Value::Null),
                observation.get("sessionId").unwrap_or(&Value::Null),
            )?
            else {
                continue;
            };
            if source_archived_keys.contains(&archive_key) {
                continue;
            }
            let previous_entry = archive
                .get("sessions")
                .and_then(|entries| entries.get(&archive_key))
                .cloned();
            let previous_period = previous_entry
                .as_ref()
                .and_then(|entry| entry.get("periods"))
                .and_then(|periods| periods.get(period_name))
                .cloned();
            let session = session_with_retained_settings(&observation, previous_period.as_ref())?;
            if watch_today.as_ref().is_some_and(|watch| {
                period_name != "today"
                    && !has_usage
                    && !watch
                        .get("sessions")
                        .and_then(|sessions| sessions.get(&archive_key))
                        .is_some_and(jssemantics::truthy)
            }) {
                continue;
            }
            let entry_exists = previous_entry.is_some();
            let window = previous_entry
                .as_ref()
                .and_then(|entry| entry.get("periodWindows"))
                .and_then(|windows| windows.get(period_name))
                .cloned()
                .unwrap_or_else(object_or_empty);
            if let Some(retained) = window
                .get("capturedAt")
                .and_then(|value| date_parse_ms(Some(value)))
                && retained > capture_ms
            {
                continue;
            }
            if period_name == "allTime"
                && previous_entry
                    .as_ref()
                    .is_some_and(|entry| entry.get("client").and_then(Value::as_str) == Some("pi"))
                && previous_entry
                    .as_ref()
                    .is_some_and(|entry| matches!(is_pre_split(entry), Ok(true)))
            {
                if let Some(Value::Object(entries)) = archive.get_mut("sessions")
                    && let Some(Value::Object(entry)) = entries.get_mut(&archive_key)
                {
                    entry.insert(String::from("clientIdentityGeneration"), Value::from(2));
                    if entry
                        .get("supersededBy")
                        .and_then(Value::as_str)
                        .is_some_and(|superseded| superseded.starts_with("omp:"))
                    {
                        entry.shift_remove("supersededBy");
                    }
                }
                push_changed(&mut changed_keys, &mut changed_set, &archive_key);
            }
            let same_window = match period_name {
                "today" => window.get("day").and_then(Value::as_str) == Some(day.as_str()),
                "month" => window.get("month").and_then(Value::as_str) == Some(month.as_str()),
                _ => true,
            };
            let existing_session = previous_entry
                .as_ref()
                .and_then(|entry| entry.get("periods"))
                .and_then(|periods| periods.get(period_name))
                .cloned();
            if same_window && same_json(existing_session.as_ref(), Some(&session)) {
                continue;
            }
            let mut next_session = clone_json(&session);
            strip_live_fields(&mut next_session);
            if same_window && same_json(existing_session.as_ref(), Some(&next_session)) {
                continue;
            }

            let client = truthy_string(session.get("client"));
            let session_id = truthy_string(session.get("sessionId"));
            if let Some(Value::Object(entries)) = archive.get_mut("sessions") {
                if !entry_exists {
                    entries.insert(
                        archive_key.clone(),
                        new_archive_entry(&client, &session_id, capture_ms),
                    );
                }
                if let Some(entry) = entries.get_mut(&archive_key) {
                    if let Value::Object(object) = entry {
                        object.insert(String::from("client"), Value::String(client));
                        object.insert(String::from("sessionId"), Value::String(session_id));
                        object.insert(
                            String::from("capturedAt"),
                            Value::String(captured_at_iso.clone()),
                        );
                        object.insert(String::from("day"), Value::String(day.clone()));
                        object.insert(String::from("month"), Value::String(month.clone()));
                    }
                    if let Some(periods) = ensure_object(entry, "periods") {
                        periods.insert(String::from(period_name), next_session);
                    }
                    let mut window_object = Map::new();
                    window_object.insert(
                        String::from("capturedAt"),
                        Value::String(captured_at_iso.clone()),
                    );
                    if period_name == "today" {
                        window_object.insert(String::from("day"), Value::String(day.clone()));
                    }
                    if period_name == "month" {
                        window_object.insert(String::from("month"), Value::String(month.clone()));
                    }
                    if let Some(windows) = ensure_object(entry, "periodWindows") {
                        windows.insert(String::from(period_name), Value::Object(window_object));
                    }
                }
            }
            push_changed(&mut changed_keys, &mut changed_set, &archive_key);
        }
    }

    capture_session_days(
        archive,
        device_record,
        capture_ms,
        full_scan.then_some(&live_keys),
        &source_archived_keys,
        &mut changed_keys,
        &mut changed_set,
    )?;
    link_legacy_cursor_events(archive, options, &mut changed_keys, &mut changed_set)?;
    let fallback_home = std::env::var("HOME").unwrap_or_default();
    let home_dir = options.home_dir.unwrap_or(fallback_home.as_str());
    for (id, parent) in legacy_pi_fork_parents(archive, Some(device_record), capture_ms, home_dir)?
    {
        let Some(key) = session_key("pi", &id)? else {
            continue;
        };
        if let Some(Value::Object(entries)) = archive.get_mut("sessions")
            && let Some(Value::Object(entry)) = entries.get_mut(&key)
        {
            entry.insert(String::from("supersededBy"), Value::String(parent));
            push_changed(&mut changed_keys, &mut changed_set, &key);
        }
    }
    Ok(changed_keys)
}

pub fn capture_session_usage_archive(
    archive: &Value,
    device_record: Option<&Value>,
    capture_ms: i64,
    options: &mut SessionArchiveUpdateOptions<'_>,
) -> Result<Value, String> {
    let mut next = normalize_session_usage_archive(archive)?;
    update_session_usage_archive(&mut next, device_record, capture_ms, options)?;
    Ok(next)
}

#[derive(Default)]
pub struct SessionArchiveApplyOptions<'a> {
    pub canonical: bool,
    pub canonical_summary: bool,
    pub now_ms: Option<i64>,
    pub home_dir: Option<&'a str>,
}

fn increment_nested(object: &mut Map<String, Value>, parent: &str, key: &str, delta: f64) {
    if !object.get(parent).is_some_and(Value::is_object) {
        object.insert(String::from(parent), object_or_empty());
    }
    if let Some(Value::Object(map)) = object.get_mut(parent) {
        let current = number_value(map.get(key));
        map.insert(String::from(key), js_number(current + delta));
    }
}

fn increment_client_model(
    object: &mut Map<String, Value>,
    parent: &str,
    client: &str,
    model: &str,
    delta: f64,
) {
    if !object.get(parent).is_some_and(Value::is_object) {
        object.insert(String::from(parent), object_or_empty());
    }
    if let Some(Value::Object(clients)) = object.get_mut(parent) {
        if !clients.get(client).is_some_and(Value::is_object) {
            clients.insert(String::from(client), object_or_empty());
        }
        if let Some(Value::Object(models)) = clients.get_mut(client) {
            let current = number_value(models.get(model));
            models.insert(String::from(model), js_number(current + delta));
        }
    }
}

fn increment_top(object: &mut Map<String, Value>, key: &str, delta: f64) {
    let current = number_value(object.get(key));
    object.insert(String::from(key), js_number(current + delta));
}

fn add_archived_session(
    period: &mut Value,
    session: &Value,
    archive_key: Option<&str>,
) -> Result<(), String> {
    if is_reasonix_session(session, "")? {
        return Ok(());
    }
    let key = match archive_key {
        Some(key) if !key.is_empty() => Some(String::from(key)),
        _ => session_key_values(
            session.get("client").unwrap_or(&Value::Null),
            session.get("sessionId").unwrap_or(&Value::Null),
        )?,
    };
    let Some(key) = key else {
        return Ok(());
    };
    if period
        .get("sessions")
        .and_then(|sessions| sessions.get(&key))
        .is_some_and(jssemantics::truthy)
    {
        return Ok(());
    }
    let mut archived = clone_json(session);
    if let Value::Object(object) = &mut archived {
        object.insert(String::from("archived"), Value::Bool(true));
    }
    if !period.get("sessions").is_some_and(Value::is_object)
        && let Value::Object(object) = period
    {
        object.insert(String::from("sessions"), object_or_empty());
    }
    if let Some(Value::Object(sessions)) = period.get_mut("sessions") {
        sessions.insert(key.clone(), archived.clone());
    }

    let tokens = js_round(number_value(archived.get("totalTokens"))).max(0.0);
    let cost = number_value(archived.get("costUsd"));
    let cache_read = js_round(number_value(archived.get("cacheReadTokens"))).max(0.0);
    let cache_write = js_round(number_value(archived.get("cacheWriteTokens"))).max(0.0);
    let output = js_round(number_value(archived.get("outputTokens"))).max(0.0);
    let client = truthy_string(archived.get("client"));
    let Some(period_object) = period.as_object_mut() else {
        return Ok(());
    };
    increment_top(period_object, "totalTokens", tokens);
    increment_top(period_object, "costUsd", cost);
    increment_top(period_object, "cacheReadTokens", cache_read);
    increment_top(period_object, "cacheWriteTokens", cache_write);
    increment_top(period_object, "outputTokens", output);
    let unclassified =
        (tokens - cache_read - cache_write - output - archived_session_input(&archived)).max(0.0);
    if unclassified > 0.0 {
        increment_top(period_object, "unclassifiedTokens", unclassified);
        increment_nested(
            period_object,
            "clientUnclassifiedTokens",
            &client,
            unclassified,
        );
        if !period_object
            .get("capabilities")
            .is_some_and(Value::is_object)
        {
            period_object.insert(String::from("capabilities"), object_or_empty());
        }
        if let Some(Value::Object(capabilities)) = period_object.get_mut("capabilities") {
            capabilities.insert(String::from("tokenComponents"), Value::Bool(false));
        }
    }
    if tokens > 0.0 {
        increment_nested(period_object, "clients", &client, tokens);
    }
    if cost > 0.0 {
        increment_nested(period_object, "clientCosts", &client, cost);
    }
    for (model, model_tokens) in object_entries(archived.get("models").unwrap_or(&Value::Null)) {
        let next = js_round(number_value(Some(model_tokens))).max(0.0);
        if next <= 0.0 {
            continue;
        }
        increment_nested(period_object, "models", &model, next);
        increment_client_model(period_object, "clientModels", &client, &model, next);
    }
    for (model, model_cost) in object_entries(archived.get("modelCosts").unwrap_or(&Value::Null)) {
        let next = number_value(Some(model_cost));
        if next <= 0.0 {
            continue;
        }
        increment_nested(period_object, "modelCosts", &model, next);
        increment_client_model(period_object, "clientModelCosts", &client, &model, next);
    }
    add_session_breakdown_exact(period, &archived);
    Ok(())
}

fn add_session_breakdown_exact(period: &mut Value, session: &Value) {
    let client = truthy_string(session.get("client"));
    let cache_read = js_round(number_value(session.get("cacheReadTokens"))).max(0.0);
    let cache_write = js_round(number_value(session.get("cacheWriteTokens"))).max(0.0);
    let output = js_round(number_value(session.get("outputTokens"))).max(0.0);
    let Some(period_object) = period.as_object_mut() else {
        return;
    };
    if cache_read > 0.0 {
        increment_nested(period_object, "clientCacheReads", &client, cache_read);
    }
    if cache_write > 0.0 {
        increment_nested(period_object, "clientCacheWrites", &client, cache_write);
    }
    if output > 0.0 {
        increment_nested(period_object, "clientOutputs", &client, output);
    }
    let model_tokens: Vec<(String, f64)> =
        object_entries(session.get("models").unwrap_or(&Value::Null))
            .into_iter()
            .filter_map(|(model, tokens)| {
                let tokens = number_value(Some(tokens));
                (tokens > 0.0).then_some((model, tokens))
            })
            .collect();
    let total_model_tokens = model_tokens
        .iter()
        .fold(0.0f64, |sum, (_, tokens)| sum + tokens);
    if total_model_tokens == 0.0 {
        return;
    }
    let single = model_tokens.len() == 1;
    for (model, tokens) in model_tokens {
        let observed = if single {
            None
        } else {
            session
                .get("modelTokenComponents")
                .and_then(|components| components.get(&model))
        };
        let cr = if let Some(observed) = observed {
            number_value(observed.get("cacheReadTokens"))
        } else if single {
            cache_read.min(tokens)
        } else {
            0.0
        };
        let cw = if let Some(observed) = observed {
            number_value(observed.get("cacheWriteTokens"))
        } else if single {
            cache_write.min(tokens - cr)
        } else {
            0.0
        };
        let ou = if let Some(observed) = observed {
            number_value(observed.get("outputTokens"))
        } else if single {
            output.min(tokens - cr - cw)
        } else {
            0.0
        };
        let input = if let Some(observed) = observed {
            number_value(observed.get("inputTokens"))
        } else if single {
            archived_session_input(session)
        } else {
            0.0
        };
        if cr > 0.0 {
            increment_nested(period_object, "modelCacheReads", &model, cr);
        }
        if cw > 0.0 {
            increment_nested(period_object, "modelCacheWrites", &model, cw);
        }
        if ou > 0.0 {
            increment_nested(period_object, "modelOutputs", &model, ou);
        }
        let unclassified = (tokens - cr - cw - ou - input).max(0.0);
        if unclassified > 0.0 {
            increment_nested(
                period_object,
                "modelUnclassifiedTokens",
                &model,
                unclassified,
            );
            if !period_object
                .get("capabilities")
                .is_some_and(Value::is_object)
            {
                period_object.insert(String::from("capabilities"), object_or_empty());
            }
            if let Some(Value::Object(capabilities)) = period_object.get_mut("capabilities") {
                capabilities.insert(String::from("tokenComponents"), Value::Bool(false));
            }
        }
    }
}

fn should_apply_period(period_name: &str, entry: &Value, now: i64) -> bool {
    if period_name == "allTime" {
        return true;
    }
    if period_name == "today" {
        let value = entry
            .get("periodWindows")
            .and_then(|windows| windows.get(period_name))
            .and_then(|window| window.get("day"))
            .filter(|value| jssemantics::truthy(value))
            .or_else(|| entry.get("day"));
        return truthy_string(value) == local_day(now);
    }
    let value = entry
        .get("periodWindows")
        .and_then(|windows| windows.get(period_name))
        .and_then(|window| window.get("month"))
        .filter(|value| jssemantics::truthy(value))
        .or_else(|| entry.get("month"));
    truthy_string(value) == local_month(now)
}

struct RetainedRow<'a> {
    period_name: &'static str,
    key: String,
    entry: &'a Value,
    session: &'a Value,
    observed_at: f64,
    archive_key: String,
}

fn prepare_period(
    summary: &mut Value,
    period_name: &'static str,
    canonical_summary: bool,
    prepared: &mut HashSet<&'static str>,
) -> Result<(), String> {
    if !prepared.contains(period_name) {
        if !canonical_summary {
            target_period(summary, period_name)?;
        }
        prepared.insert(period_name);
    }
    Ok(())
}

fn filter_live_reasonix_sessions(summary: &mut Value) -> Result<(), String> {
    for period_name in PERIODS {
        let Some(period) = summary_period_mut(summary, period_name) else {
            continue;
        };
        if !matches!(period, Value::Object(_) | Value::Array(_))
            || !has_own_property(period, "sessions")
        {
            continue;
        }
        let sessions = period.get("sessions").cloned().unwrap_or(Value::Null);
        let filtered = reasonixsessionguard_rs::port::filter_reasonix_synthetic_sessions(sessions)?;
        if let Value::Object(period_object) = period {
            period_object.insert(String::from("sessions"), filtered);
        }
    }
    Ok(())
}

fn add_archived_to_period(
    summary: &mut Value,
    period_name: &'static str,
    key: &str,
    session: &Value,
    canonical_summary: bool,
    prepared: &mut HashSet<&'static str>,
) -> Result<(), String> {
    prepare_period(summary, period_name, canonical_summary, prepared)?;
    if let Some(period) = summary_period_mut(summary, period_name) {
        add_archived_session(period, session, Some(key))?;
    }
    Ok(())
}

fn live_under_split_id(period: &Value, entry: &Value, session: &Value) -> Result<bool, String> {
    let Some(split) = split_client_id(session.get("client").unwrap_or(&Value::Null))? else {
        return Ok(false);
    };
    let session_id = truthy_string(session.get("sessionId"));
    let session_id = if session_id.is_empty() {
        truthy_string(entry.get("sessionId"))
    } else {
        session_id
    };
    let session_id = jssemantics::js_trim(&session_id);
    if session_id.is_empty() {
        return Ok(false);
    }
    Ok(period
        .get("sessions")
        .and_then(|sessions| sessions.get(format!("{split}:{session_id}").as_str()))
        .is_some_and(jssemantics::truthy))
}

fn replay_rows(
    summary: &mut Value,
    rows: Vec<RetainedRow<'_>>,
    canonical_summary: bool,
    prepared: &mut HashSet<&'static str>,
    fork_parents: &HashMap<String, String>,
) -> Result<(), String> {
    struct Superseded<'a> {
        period_name: &'static str,
        key: String,
        session: &'a Value,
        superseded_by: String,
    }
    let mut merged_rows = Vec::new();
    let mut superseded_rows: Vec<Superseded<'_>> = Vec::new();
    for row in rows {
        if !has_session_usage(Some(row.session)) {
            continue;
        }
        if split_client_id(if truthy(row.session.get("client")) {
            row.session.get("client").unwrap()
        } else {
            row.entry.get("client").unwrap_or(&Value::Null)
        })?
        .is_some()
        {
            merged_rows.push(row);
        } else if truthy(row.entry.get("supersededBy")) {
            superseded_rows.push(Superseded {
                period_name: row.period_name,
                key: row.key,
                session: row.session,
                superseded_by: truthy_string(row.entry.get("supersededBy")),
            });
        } else {
            add_archived_to_period(
                summary,
                row.period_name,
                &row.key,
                row.session,
                canonical_summary,
                prepared,
            )?;
        }
    }
    for row in merged_rows {
        prepare_period(summary, row.period_name, canonical_summary, prepared)?;
        let already = summary_period_mut(summary, row.period_name)
            .and_then(|period| period.get("sessions").cloned())
            .is_some_and(|sessions| sessions.get(&row.key).is_some_and(jssemantics::truthy));
        if already {
            continue;
        }
        let live_split = summary_period_mut(summary, row.period_name).is_some_and(|period| {
            matches!(
                live_under_split_id(period, row.entry, row.session),
                Ok(true)
            )
        });
        if live_split {
            continue;
        }
        let superseded_by = if truthy(row.entry.get("supersededBy")) {
            truthy_string(row.entry.get("supersededBy"))
        } else {
            fork_parents
                .get(&truthy_string(row.entry.get("sessionId")))
                .cloned()
                .unwrap_or_default()
        };
        if !superseded_by.is_empty() {
            superseded_rows.push(Superseded {
                period_name: row.period_name,
                key: row.key,
                session: row.session,
                superseded_by,
            });
        } else {
            add_archived_to_period(
                summary,
                row.period_name,
                &row.key,
                row.session,
                canonical_summary,
                prepared,
            )?;
        }
    }
    for row in superseded_rows {
        prepare_period(summary, row.period_name, canonical_summary, prepared)?;
        let replacement_exists = summary_period_mut(summary, row.period_name)
            .and_then(|period| period.get("sessions").cloned())
            .is_some_and(|sessions| {
                sessions
                    .get(&row.superseded_by)
                    .is_some_and(jssemantics::truthy)
            });
        if !replacement_exists {
            add_archived_to_period(
                summary,
                row.period_name,
                &row.key,
                row.session,
                canonical_summary,
                prepared,
            )?;
        }
    }
    Ok(())
}

fn apply_archive_into_summary(
    summary: &mut Value,
    archive: &Value,
    options: &SessionArchiveApplyOptions<'_>,
) -> Result<(), String> {
    let normalized_archive;
    let archive = if options.canonical {
        archive
    } else {
        normalized_archive = normalize_session_usage_archive(archive)?;
        &normalized_archive
    };
    let now = options.now_ms.unwrap_or_else(now_ms);
    let fallback_home = std::env::var("HOME").unwrap_or_default();
    let home_dir = options.home_dir.unwrap_or(fallback_home.as_str());
    let scan_time = session_usage_archive_date(Some(summary), now);
    let fork_parents: HashMap<String, String> =
        legacy_pi_fork_parents(archive, Some(summary), scan_time, home_dir)?
            .into_iter()
            .collect();
    filter_live_reasonix_sessions(summary)?;
    let mut prepared = HashSet::new();
    let mut rows: Vec<RetainedRow<'_>> = Vec::new();
    let mut selected: HashMap<(String, String), usize> = HashMap::new();

    for (archive_key, entry) in object_entries(archive.get("sessions").unwrap_or(&Value::Null)) {
        if is_fork_era_proma_session(
            &truthy_string(entry.get("client")),
            &truthy_string(entry.get("sessionId")),
        ) {
            continue;
        }
        for period_name in PERIODS {
            let Some(session) = entry
                .get("periods")
                .and_then(|periods| periods.get(period_name))
            else {
                continue;
            };
            if !jssemantics::truthy(session) || !should_apply_period(period_name, entry, now) {
                continue;
            }
            if !has_summary_period(summary, period_name) {
                continue;
            }
            prepare_period(
                summary,
                period_name,
                options.canonical_summary,
                &mut prepared,
            )?;
            let key = session_key_values(
                if truthy(session.get("client")) {
                    session.get("client").unwrap()
                } else {
                    entry.get("client").unwrap_or(&Value::Null)
                },
                if truthy(session.get("sessionId")) {
                    session.get("sessionId").unwrap()
                } else {
                    entry.get("sessionId").unwrap_or(&Value::Null)
                },
            )?
            .unwrap_or_else(|| archive_key.clone());
            let existing = summary_period_mut(summary, period_name)
                .and_then(|period| period.get("sessions"))
                .and_then(|sessions| sessions.get(&key))
                .filter(|value| jssemantics::truthy(value))
                .cloned();
            if let Some(existing) = existing {
                let merged = session_with_retained_settings(&existing, Some(session))?;
                if let Some(period) = summary_period_mut(summary, period_name)
                    && let Some(Value::Object(sessions)) = period.get_mut("sessions")
                {
                    sessions.insert(key.clone(), merged);
                }
                continue;
            }
            let window_captured = entry
                .get("periodWindows")
                .and_then(|windows| windows.get(period_name))
                .and_then(|window| window.get("capturedAt"));
            let observed_at = date_parse_ms(truthy_or(window_captured, entry.get("capturedAt")))
                .map_or(0.0, |ms| ms as f64);
            let row = RetainedRow {
                period_name,
                key: key.clone(),
                entry,
                session,
                observed_at,
                archive_key: archive_key.clone(),
            };
            let selection_key = (String::from(period_name), key.clone());
            if let Some(index) = selected.get(&selection_key).copied() {
                let previous = &rows[index];
                let keep_previous = previous.observed_at > row.observed_at
                    || (previous.observed_at == row.observed_at && previous.archive_key == row.key);
                if !keep_previous {
                    rows[index] = row;
                }
            } else {
                selected.insert(selection_key, rows.len());
                rows.push(row);
            }
        }
    }
    replay_rows(
        summary,
        rows,
        options.canonical_summary,
        &mut prepared,
        &fork_parents,
    )
}

pub fn apply_session_usage_archive(
    summary: &Value,
    archive: &Value,
    options: &SessionArchiveApplyOptions<'_>,
) -> Result<Value, String> {
    let mut next = clone_json(summary);
    apply_archive_into_summary(&mut next, archive, options)?;
    Ok(next)
}

pub fn apply_session_usage_archive_in_place(
    summary: &mut Value,
    archive: &Value,
    options: &SessionArchiveApplyOptions<'_>,
) -> Result<(), String> {
    apply_archive_into_summary(summary, archive, options)
}

const RANGE_IDENTITY_FIELDS: [&str; 6] = [
    "title",
    "sessionKind",
    "nativeSessionId",
    "t3ThreadId",
    "parentSessionId",
    "parentClient",
];
const RANGE_PROJECT_FIELDS: [&str; 2] = ["projectId", "projectLabel"];

#[derive(Default)]
pub struct SessionDayArchiveApplyOptions<'a> {
    pub canonical: bool,
    pub now_ms: Option<i64>,
    pub active_clients: Option<&'a str>,
    pub home_dir: Option<&'a str>,
}

fn normalized_client_name(value: &str) -> Result<String, String> {
    let normalized =
        usage_rs::port::normalize_client_name(Some(vec![Value::String(String::from(value))]))?;
    Ok(normalized.as_str().unwrap_or_default().to_string())
}

fn session_for_range(
    entry: &Value,
    window: &Value,
    today: &str,
    now: i64,
    key: &str,
) -> Result<Option<(Value, f64)>, String> {
    let start = window.get("start").and_then(Value::as_str).unwrap_or("");
    let end = window.get("end").and_then(Value::as_str).unwrap_or("");
    let mut rows = Vec::new();
    let mut captures = Vec::new();
    let single = if start == end && start < today {
        entry.get("days").and_then(|days| days.get(start))
    } else {
        None
    };
    if start == end {
        if let Some(row) = single {
            rows.push(row.get("session").cloned().unwrap_or(Value::Null));
            captures
                .push(date_parse_ms(row.get("capturedAt")).map_or(0.0, |captured| captured as f64));
        }
    } else {
        for (day, row) in object_entries(entry.get("days").unwrap_or(&Value::Null)) {
            if day.as_str() >= start && day.as_str() <= end && day.as_str() < today {
                rows.push(row.get("session").cloned().unwrap_or(Value::Null));
                captures.push(
                    date_parse_ms(row.get("capturedAt")).map_or(0.0, |captured| captured as f64),
                );
            }
        }
    }
    let retained_today = entry
        .get("periods")
        .and_then(|periods| periods.get("today"));
    if start <= today
        && today <= end
        && retained_today.is_some_and(jssemantics::truthy)
        && should_apply_period("today", entry, now)
    {
        rows.push(retained_today.cloned().unwrap_or(Value::Null));
        let window_captured = entry
            .get("periodWindows")
            .and_then(|windows| windows.get("today"))
            .and_then(|window| window.get("capturedAt"));
        captures.push(
            date_parse_ms(truthy_or(window_captured, entry.get("capturedAt")))
                .map_or(0.0, |captured| captured as f64),
        );
    }
    if rows.is_empty() {
        return Ok(None);
    }
    let inputs = rows
        .into_iter()
        .map(|row| {
            let mut sessions = Map::new();
            sessions.insert(String::from(key), row);
            let mut period = Map::new();
            period.insert(String::from("sessions"), Value::Object(sessions));
            Value::Object(period)
        })
        .collect::<Vec<_>>();
    let merged = usage_rs::port::merge_periods(Some(inputs))?;
    let Some(session) = merged
        .get("sessions")
        .and_then(Value::as_object)
        .and_then(|sessions| sessions.values().next())
        .filter(|session| session.is_object())
        .cloned()
    else {
        return Ok(None);
    };
    let observed_at = captures
        .into_iter()
        .fold(0.0f64, |latest, captured| latest.max(captured));
    let mut session = if let Value::Object(object) = session {
        object
    } else {
        return Ok(None);
    };
    let Some(all_time) = entry
        .get("periods")
        .and_then(|periods| periods.get("allTime"))
        .filter(|period| period.is_object())
    else {
        return Ok(Some((Value::Object(session), observed_at)));
    };
    for (field, value) in object_entries(all_time) {
        let copyable = value.is_string() || value.is_boolean();
        let missing = session
            .get(&field)
            .is_none_or(|current| current.as_str() == Some(""));
        if copyable && missing {
            session.insert(field, value.clone());
        }
    }
    for field in RANGE_IDENTITY_FIELDS {
        if let Some(value) = all_time
            .get(field)
            .filter(|value| jssemantics::truthy(value))
        {
            session.insert(String::from(field), value.clone());
        }
    }
    for field in RANGE_PROJECT_FIELDS {
        if let Some(value) = all_time
            .get(field)
            .filter(|value| jssemantics::truthy(value))
        {
            session.insert(String::from(field), value.clone());
        } else {
            session.remove(field);
        }
    }
    Ok(Some((Value::Object(session), observed_at)))
}

struct DayRetainedRow {
    range_name: String,
    key: String,
    session: Value,
    observed_at: f64,
    archive_key: String,
    split_client: bool,
    superseded_by: String,
    entry_session_id: String,
    entry_client: Value,
}

fn range_period_has_session(period: &Value, key: &str) -> bool {
    period
        .get("sessions")
        .and_then(|sessions| sessions.get(key))
        .is_some_and(jssemantics::truthy)
}

fn replay_day_retained_rows(
    targets: &mut HashMap<String, Value>,
    rows: Vec<DayRetainedRow>,
    fork_parents: &HashMap<String, String>,
) -> Result<(), String> {
    let mut merged_rows = Vec::new();
    let mut superseded_rows = Vec::new();
    for row in rows {
        if !has_session_usage(Some(&row.session)) {
            continue;
        }
        if row.split_client {
            merged_rows.push(row);
        } else if !row.superseded_by.is_empty() {
            superseded_rows.push(row);
        } else if let Some(period) = targets.get_mut(&row.range_name) {
            add_archived_session(period, &row.session, Some(&row.key))?;
        }
    }
    for row in merged_rows {
        let Some(period) = targets.get(&row.range_name) else {
            continue;
        };
        if range_period_has_session(period, &row.key) {
            continue;
        }
        let session_id = {
            let direct = truthy_string(row.session.get("sessionId"));
            if direct.is_empty() {
                jssemantics::js_trim(&row.entry_session_id).to_string()
            } else {
                jssemantics::js_trim(&direct).to_string()
            }
        };
        let live_split = if session_id.is_empty() {
            false
        } else {
            match split_client_id(if truthy(row.session.get("client")) {
                row.session.get("client").unwrap_or(&Value::Null)
            } else {
                &row.entry_client
            })? {
                Some(split) => period
                    .get("sessions")
                    .and_then(|sessions| sessions.get(format!("{split}:{session_id}").as_str()))
                    .is_some_and(jssemantics::truthy),
                None => false,
            }
        };
        if live_split {
            continue;
        }
        let superseded_by = if row.superseded_by.is_empty() {
            fork_parents
                .get(&row.entry_session_id)
                .cloned()
                .unwrap_or_default()
        } else {
            row.superseded_by.clone()
        };
        if superseded_by.is_empty() {
            if let Some(period) = targets.get_mut(&row.range_name) {
                add_archived_session(period, &row.session, Some(&row.key))?;
            }
        } else {
            superseded_rows.push(DayRetainedRow {
                superseded_by,
                ..row
            });
        }
    }
    for row in superseded_rows {
        let replacement_exists = targets
            .get(&row.range_name)
            .is_some_and(|period| range_period_has_session(period, &row.superseded_by));
        if !replacement_exists && let Some(period) = targets.get_mut(&row.range_name) {
            add_archived_session(period, &row.session, Some(&row.key))?;
        }
    }
    Ok(())
}

/// Project retained native-range days onto renderer-facing ranges. Ranges keep
/// scanned rows authoritative; only sessions missing from a range are rebuilt
/// from their retained days, with identity and project decoration taken from
/// the archived All Time row exactly as in `applySessionDayArchive()`.
pub fn apply_session_day_archive(
    summary: &Value,
    archive: &Value,
    options: &SessionDayArchiveApplyOptions<'_>,
) -> Result<Value, String> {
    let Some(ranges) = summary
        .get("nativeRanges")
        .filter(|ranges| matches!(ranges, Value::Object(_) | Value::Array(_)))
    else {
        return Ok(summary.clone());
    };
    let Some(windows) = summary
        .get("nativeRangeWindows")
        .filter(|windows| matches!(windows, Value::Object(_) | Value::Array(_)))
    else {
        return Ok(summary.clone());
    };
    let normalized_archive;
    let archive = if options.canonical {
        archive
    } else {
        normalized_archive = normalize_session_usage_archive(archive)?;
        &normalized_archive
    };
    let now = options.now_ms.unwrap_or_else(now_ms);
    let today = local_day(now);
    let mut tracked = HashSet::new();
    if let Some(active_clients) = options.active_clients {
        for client in active_clients.split(',') {
            let normalized = normalized_client_name(client)?;
            if !normalized.is_empty() {
                tracked.insert(normalized);
            }
        }
    }

    let mut candidates = Vec::new();
    for (archive_key, entry) in object_entries(archive.get("sessions").unwrap_or(&Value::Null)) {
        if !truthy(entry.get("days"))
            && !truthy(
                entry
                    .get("periods")
                    .and_then(|periods| periods.get("today")),
            )
        {
            continue;
        }
        if !tracked.is_empty() {
            let client = normalized_client_name(&truthy_string(entry.get("client")))?;
            if !tracked.contains(&client) {
                continue;
            }
        }
        if is_fork_era_proma_session(
            &truthy_string(entry.get("client")),
            &truthy_string(entry.get("sessionId")),
        ) {
            continue;
        }
        let key = session_key_values(
            entry.get("client").unwrap_or(&Value::Null),
            entry.get("sessionId").unwrap_or(&Value::Null),
        )?
        .unwrap_or_else(|| archive_key.clone());
        candidates.push((key, entry, archive_key));
    }
    if candidates.is_empty() {
        return Ok(summary.clone());
    }

    let mut day_candidates: HashMap<String, Vec<usize>> = HashMap::new();
    for (_, window) in object_entries(windows) {
        let start = window.get("start").and_then(Value::as_str).unwrap_or("");
        let end = window.get("end").and_then(Value::as_str).unwrap_or("");
        if !start.is_empty() && start == end {
            day_candidates.entry(String::from(start)).or_default();
        }
    }
    if !day_candidates.is_empty() {
        for (index, (_, entry, _)) in candidates.iter().enumerate() {
            for (day, _) in object_entries(entry.get("days").unwrap_or(&Value::Null)) {
                if day.as_str() < today.as_str()
                    && let Some(list) = day_candidates.get_mut(&day)
                {
                    list.push(index);
                }
            }
            if truthy(
                entry
                    .get("periods")
                    .and_then(|periods| periods.get("today")),
            ) && let Some(list) = day_candidates.get_mut(&today)
            {
                list.push(index);
            }
        }
    }

    let mut targets: HashMap<String, Value> = HashMap::new();
    let mut rows: Vec<DayRetainedRow> = Vec::new();
    let mut selected: HashMap<(String, String), usize> = HashMap::new();
    for (name, range) in object_entries(ranges) {
        let window = windows.get(&name).unwrap_or(&Value::Null);
        let start = window.get("start").and_then(Value::as_str).unwrap_or("");
        let end = window.get("end").and_then(Value::as_str).unwrap_or("");
        if !matches!(range, Value::Object(_) | Value::Array(_))
            || start.is_empty()
            || end.is_empty()
        {
            continue;
        }
        let relevant: Vec<usize> = if start == end {
            day_candidates.get(start).cloned().unwrap_or_default()
        } else {
            (0..candidates.len()).collect()
        };
        for index in relevant {
            let (key, entry, archive_key) = &candidates[index];
            if range
                .get("sessions")
                .and_then(|sessions| sessions.get(key))
                .is_some_and(jssemantics::truthy)
            {
                continue;
            }
            let Some((session, observed_at)) = session_for_range(entry, window, &today, now, key)?
            else {
                continue;
            };
            targets
                .entry(name.clone())
                .or_insert_with(|| clone_json(range));
            let split_client = split_client_id(if truthy(session.get("client")) {
                session.get("client").unwrap_or(&Value::Null)
            } else {
                entry.get("client").unwrap_or(&Value::Null)
            })?
            .is_some();
            let row = DayRetainedRow {
                range_name: name.clone(),
                key: key.clone(),
                session,
                observed_at,
                archive_key: archive_key.clone(),
                split_client,
                superseded_by: truthy_string(entry.get("supersededBy")),
                entry_session_id: truthy_string(entry.get("sessionId")),
                entry_client: entry.get("client").cloned().unwrap_or(Value::Null),
            };
            let selection_key = (name.clone(), key.clone());
            if let Some(existing) = selected.get(&selection_key).copied() {
                let previous = &rows[existing];
                let keep_previous = previous.observed_at > row.observed_at
                    || (previous.observed_at == row.observed_at && previous.archive_key == row.key);
                if !keep_previous {
                    rows[existing] = row;
                }
            } else {
                selected.insert(selection_key, rows.len());
                rows.push(row);
            }
        }
    }
    if targets.is_empty() {
        return Ok(summary.clone());
    }
    let scan_time = session_usage_archive_date(Some(summary), now);
    let fallback_home = std::env::var("HOME").unwrap_or_default();
    let home_dir = options.home_dir.unwrap_or(fallback_home.as_str());
    let fork_parents: HashMap<String, String> =
        legacy_pi_fork_parents(archive, Some(summary), scan_time, home_dir)?
            .into_iter()
            .collect();
    replay_day_retained_rows(&mut targets, rows, &fork_parents)?;

    let mut next_ranges = ranges.clone();
    if let Value::Object(next_ranges_object) = &mut next_ranges {
        for (name, target) in targets {
            next_ranges_object.insert(name, target);
        }
    }
    let mut next = clone_json(summary);
    if let Value::Object(object) = &mut next {
        object.insert(String::from("nativeRanges"), next_ranges);
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn local_ms(year: i16, month: i8, day: i8, hour: i8) -> i64 {
        jiff::civil::date(year, month, day)
            .at(hour, 12, 0, 0)
            .to_zoned(jiff::tz::TimeZone::system())
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    fn session(client: &str, id: &str, total: i64) -> Value {
        json!({
            "client": client,
            "sessionId": id,
            "totalTokens": total,
            "costUsd": 0,
            "models": {"gpt-5": total},
        })
    }

    fn device_with_sessions(
        today: Vec<Value>,
        month: Vec<Value>,
        all_time: Vec<Value>,
        updated: i64,
    ) -> Value {
        fn period(sessions: Vec<Value>) -> Value {
            let mut object = Map::new();
            for (index, session) in sessions.into_iter().enumerate() {
                let key = match (
                    session.get("client").and_then(Value::as_str),
                    session.get("sessionId").and_then(Value::as_str),
                ) {
                    (Some(client), Some(id)) => format!("{client}:{id}"),
                    _ => format!("s{index}"),
                };
                object.insert(key, session);
            }
            json!({"sessions": object})
        }
        json!({
            "updatedAt": iso_string(updated),
            "sessionUsageArchiveFullScan": true,
            "today": period(today),
            "month": period(month),
            "allTime": period(all_time),
        })
    }

    fn empty_archive() -> Value {
        json!({"version":1,"sessions":{}})
    }

    fn default_options() -> SessionArchiveUpdateOptions<'static> {
        SessionArchiveUpdateOptions::default()
    }

    #[test]
    fn update_is_in_place_canonicalizes_keys_and_does_not_persist_live_state() {
        let at = local_ms(2026, 1, 10, 12);
        let mut live = session("OpenCode", "o1", 12);
        live["liveActivity"] = json!({"state":"running"});
        live["waitingForInput"] = json!(true);
        let device = device_with_sessions(vec![live.clone()], vec![live.clone()], vec![live], at);
        let mut archive = empty_archive();
        let mut options = default_options();
        let changed =
            update_session_usage_archive(&mut archive, Some(&device), at, &mut options).unwrap();
        assert_eq!(changed, ["opencode:o1"]);
        let entry = archive["sessions"]["opencode:o1"].clone();
        assert_eq!(entry["clientIdentityGeneration"], json!(2));
        for period in ["today", "month", "allTime"] {
            assert_eq!(entry["periods"][period]["totalTokens"], json!(12));
            assert!(entry["periods"][period].get("liveActivity").is_none());
            assert!(entry["periods"][period].get("waitingForInput").is_none());
            assert_eq!(
                entry["periodWindows"][period]["capturedAt"],
                json!(iso_string(at))
            );
        }
        assert_eq!(entry["periodWindows"]["today"]["day"], json!(local_day(at)));
        assert!(entry["periodWindows"]["today"].get("month").is_none());
        assert_eq!(
            entry["periodWindows"]["month"]["month"],
            json!(local_month(at))
        );
        assert!(entry["periodWindows"]["month"].get("day").is_none());
        assert!(entry["periodWindows"]["allTime"].get("day").is_none());

        let before = archive.clone();
        let changed =
            update_session_usage_archive(&mut archive, Some(&device), at, &mut options).unwrap();
        assert_eq!(changed, Vec::<String>::new());
        assert_eq!(archive, before);
    }

    #[test]
    fn full_scan_injects_zero_only_for_live_retained_rows() {
        let first_at = local_ms(2026, 1, 10, 12);
        let second_at = local_ms(2026, 1, 10, 15);
        let row = session("opencode", "o1", 100);
        let first = device_with_sessions(
            vec![row.clone()],
            vec![row.clone()],
            vec![row.clone()],
            first_at,
        );
        let mut archive = empty_archive();
        let mut options = default_options();
        update_session_usage_archive(&mut archive, Some(&first), first_at, &mut options).unwrap();

        let second = device_with_sessions(vec![], vec![], vec![row], second_at);
        update_session_usage_archive(&mut archive, Some(&second), second_at, &mut options).unwrap();
        let entry = archive["sessions"]["opencode:o1"].clone();
        assert_eq!(entry["periods"]["today"]["totalTokens"], json!(0));
        assert_eq!(entry["periods"]["month"]["totalTokens"], json!(0));
        assert_eq!(entry["periods"]["allTime"]["totalTokens"], json!(100));

        // A marker alone is not a full scan: all three period objects with
        // sessions must be present before missing rows can become zeros.
        let before = archive.clone();
        let mut incomplete = device_with_sessions(
            vec![],
            vec![],
            vec![session("opencode", "o1", 100)],
            second_at + 1000,
        );
        incomplete.as_object_mut().unwrap().shift_remove("month");
        update_session_usage_archive(
            &mut archive,
            Some(&incomplete),
            second_at + 1000,
            &mut options,
        )
        .unwrap();
        assert_eq!(archive, before);
    }

    #[test]
    fn watch_zero_requires_canonical_identity_in_today() {
        let at = local_ms(2026, 1, 10, 12);
        let later = local_ms(2026, 1, 11, 12);
        let row = session("mimo", "one", 100);
        let full = device_with_sessions(vec![row.clone()], vec![row.clone()], vec![row], at);
        let mut archive = empty_archive();
        let mut options = default_options();
        update_session_usage_archive(&mut archive, Some(&full), at, &mut options).unwrap();

        let zero = session("micode", "one", 0);
        let mut watch = json!({
            "updatedAt": iso_string(later),
            "sessionUsageArchiveFullScan": false,
            "today": {"sessions": {"z": zero.clone()}},
            "month": {"sessions": {"z": zero.clone()}},
            "allTime": {"sessions": {"z": zero.clone()}},
        });
        update_session_usage_archive(&mut archive, Some(&watch), later, &mut options).unwrap();
        assert_eq!(
            archive["sessions"]["mimo:one"]["periods"]["month"]["totalTokens"],
            json!(0)
        );

        let mut archive = empty_archive();
        update_session_usage_archive(&mut archive, Some(&full), at, &mut options).unwrap();
        watch["today"] = json!({"sessions": {"other": session("claude", "other", 1)}});
        update_session_usage_archive(&mut archive, Some(&watch), later, &mut options).unwrap();
        assert_eq!(
            archive["sessions"]["mimo:one"]["periods"]["month"]["totalTokens"],
            json!(100)
        );
    }

    #[test]
    fn captured_at_never_moves_backwards_per_period() {
        let at = local_ms(2026, 1, 10, 12);
        let later = at + 60_000;
        let row = session("opencode", "o1", 100);
        let device = device_with_sessions(vec![row.clone()], vec![row.clone()], vec![row], later);
        let mut archive = empty_archive();
        let mut options = default_options();
        update_session_usage_archive(&mut archive, Some(&device), later, &mut options).unwrap();

        let older = device_with_sessions(vec![session("opencode", "o1", 200)], vec![], vec![], at);
        update_session_usage_archive(&mut archive, Some(&older), at, &mut options).unwrap();
        assert_eq!(
            archive["sessions"]["opencode:o1"]["periods"]["today"]["totalTokens"],
            json!(100)
        );
        assert_eq!(
            archive["sessions"]["opencode:o1"]["periodWindows"]["today"]["capturedAt"],
            json!(iso_string(later))
        );

        let same =
            device_with_sessions(vec![session("opencode", "o1", 200)], vec![], vec![], later);
        update_session_usage_archive(&mut archive, Some(&same), later, &mut options).unwrap();
        assert_eq!(
            archive["sessions"]["opencode:o1"]["periods"]["today"]["totalTokens"],
            json!(200)
        );
    }

    #[test]
    fn normalize_merges_alias_entries_by_whole_period_observation() {
        let older = "2026-01-10T12:00:00.000Z";
        let newer = "2026-01-11T12:00:00.000Z";
        let raw = json!({
            "sessions": {
                "micode:one": {
                    "client": "micode", "sessionId": "one", "capturedAt": older,
                    "periods": {"allTime": session("micode", "one", 10)},
                    "periodWindows": {"allTime": {"capturedAt": older}}
                },
                "mimo:one": {
                    "client": "mimo", "sessionId": "one", "capturedAt": newer,
                    "periods": {"allTime": session("mimo", "one", 20)},
                    "periodWindows": {"allTime": {"capturedAt": newer}}
                }
            }
        });
        let archive = normalize_session_usage_archive(&raw).unwrap();
        let keys: Vec<_> = archive["sessions"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(keys, ["mimo:one"]);
        assert_eq!(
            archive["sessions"]["mimo:one"]["periods"]["allTime"]["totalTokens"],
            json!(20)
        );
    }

    #[test]
    fn archive_date_uses_updated_at_only_when_truthy_and_valid() {
        let fallback = local_ms(2026, 1, 10, 12);
        assert_eq!(
            session_usage_archive_date(Some(&json!({"updatedAt":0})), fallback),
            fallback
        );
        assert_eq!(
            session_usage_archive_date(Some(&json!({"updatedAt":"bad"})), fallback),
            fallback
        );
        assert_eq!(
            session_usage_archive_date(
                Some(&json!({"updatedAt":"2026-01-01T00:00:00.000Z"})),
                fallback
            ),
            1_767_225_600_000
        );
    }

    fn archive_with_period_session(
        client: &str,
        id: &str,
        period: &str,
        row: Value,
        at: i64,
    ) -> Value {
        let day = local_day(at);
        let month = local_month(at);
        let mut window = json!({"capturedAt": iso_string(at)});
        if period == "today" {
            window["day"] = json!(day);
        }
        if period == "month" {
            window["month"] = json!(month);
        }
        json!({
            "version": 1,
            "sessions": {
                format!("{client}:{id}"): {
                    "client": client,
                    "sessionId": id,
                    "capturedAt": iso_string(at),
                    "day": day,
                    "month": month,
                    "clientIdentityGeneration": 2,
                    "periodWindows": {period: window},
                    "periods": {period: row},
                }
            }
        })
    }

    fn apply_options(at: i64) -> SessionArchiveApplyOptions<'static> {
        SessionArchiveApplyOptions {
            now_ms: Some(at),
            ..SessionArchiveApplyOptions::default()
        }
    }

    #[test]
    fn apply_replays_archived_all_time_and_exact_token_breakdown() {
        let at = local_ms(2026, 1, 10, 12);
        let row = json!({
            "client": "opencode", "sessionId": "o1", "totalTokens": 100, "costUsd": 2,
            "inputTokens": 20, "cacheReadTokens": 30, "cacheWriteTokens": 10, "outputTokens": 10,
            "models": {"gpt-5": 100}, "modelCosts": {"gpt-5": 2}
        });
        let archive = archive_with_period_session("opencode", "o1", "allTime", row, at);
        let summary = json!({"updatedAt": iso_string(at), "allTime": {"sessions": {}}});
        let applied = apply_session_usage_archive(&summary, &archive, &apply_options(at)).unwrap();
        let period = &applied["allTime"];
        assert_eq!(period["totalTokens"], json!(100));
        assert_eq!(period["costUsd"], json!(2));
        assert_eq!(period["cacheReadTokens"], json!(30));
        assert_eq!(period["cacheWriteTokens"], json!(10));
        assert_eq!(period["outputTokens"], json!(10));
        assert_eq!(period["unclassifiedTokens"], json!(30));
        assert_eq!(period["clients"], json!({"opencode":100}));
        assert_eq!(period["clientCosts"], json!({"opencode":2}));
        assert_eq!(period["clientCacheReads"], json!({"opencode":30}));
        assert_eq!(period["clientCacheWrites"], json!({"opencode":10}));
        assert_eq!(period["clientOutputs"], json!({"opencode":10}));
        assert_eq!(period["clientUnclassifiedTokens"], json!({"opencode":30}));
        assert_eq!(period["models"], json!({"gpt-5":100}));
        assert_eq!(period["modelCosts"], json!({"gpt-5":2}));
        assert_eq!(period["modelCacheReads"], json!({"gpt-5":30}));
        assert_eq!(period["modelCacheWrites"], json!({"gpt-5":10}));
        assert_eq!(period["modelOutputs"], json!({"gpt-5":10}));
        assert_eq!(period["modelUnclassifiedTokens"], json!({"gpt-5":30}));
        assert_eq!(period["capabilities"]["tokenComponents"], json!(false));
        assert_eq!(period["sessions"]["opencode:o1"]["archived"], json!(true));
    }

    #[test]
    fn apply_multi_model_uses_observed_components_without_input_distribution() {
        let at = local_ms(2026, 1, 10, 12);
        let row = json!({
            "client": "opencode", "sessionId": "o1", "totalTokens": 100, "costUsd": 0,
            "inputTokens": 20, "cacheReadTokens": 30, "cacheWriteTokens": 10, "outputTokens": 10,
            "models": {"a": 60, "b": 40},
            "modelTokenComponents": {
                "a": {"totalTokens":60,"cacheReadTokens":20,"cacheWriteTokens":5,"outputTokens":5,"inputTokens":10},
                "b": {"totalTokens":40,"cacheReadTokens":10,"cacheWriteTokens":5,"outputTokens":5,"inputTokens":5}
            }
        });
        let archive = archive_with_period_session("opencode", "o1", "allTime", row, at);
        let summary = json!({"updatedAt": iso_string(at), "allTime": {"sessions": {}}});
        let applied = apply_session_usage_archive(&summary, &archive, &apply_options(at)).unwrap();
        let period = &applied["allTime"];
        assert_eq!(period["modelCacheReads"], json!({"a":20,"b":10}));
        assert_eq!(period["modelCacheWrites"], json!({"a":5,"b":5}));
        assert_eq!(period["modelOutputs"], json!({"a":5,"b":5}));
        assert_eq!(period["modelUnclassifiedTokens"], json!({"a":20,"b":15}));
        assert_eq!(period["unclassifiedTokens"], json!(30));
        assert_eq!(period["capabilities"]["tokenComponents"], json!(false));
    }

    #[test]
    fn apply_never_creates_missing_periods_and_skips_stale_today() {
        let at = local_ms(2026, 1, 10, 12);
        let row = session("opencode", "o1", 10);
        let archive = archive_with_period_session("opencode", "o1", "allTime", row.clone(), at);
        let summary = json!({"updatedAt": iso_string(at), "today": {"sessions": {}}});
        let applied = apply_session_usage_archive(&summary, &archive, &apply_options(at)).unwrap();
        assert!(applied.get("allTime").is_none());

        let yesterday = local_ms(2026, 1, 9, 12);
        let archive = archive_with_period_session("opencode", "o1", "today", row, yesterday);
        let summary = json!({"updatedAt": iso_string(at), "today": {"sessions": {}}});
        let applied = apply_session_usage_archive(&summary, &archive, &apply_options(at)).unwrap();
        assert!(applied["today"].get("totalTokens").is_none());
        assert!(applied["today"]["sessions"].as_object().unwrap().is_empty());
    }

    #[test]
    fn apply_defers_merged_pi_rows_and_never_counts_split_usage_twice() {
        let at = local_ms(2026, 1, 10, 12);
        let pi = session("pi", "same", 100);
        let omp = session("omp", "same", 100);
        let day = local_day(at);
        let month = local_month(at);
        let mut sessions = Map::new();
        for (client, row) in [("pi", pi), ("omp", omp)] {
            sessions.insert(
                format!("{client}:same"),
                json!({
                    "client": client,
                    "sessionId": "same",
                    "capturedAt": iso_string(at),
                    "day": day,
                    "month": month,
                    "clientIdentityGeneration": 2,
                    "periodWindows": {"allTime": {"capturedAt": iso_string(at)}},
                    "periods": {"allTime": row},
                }),
            );
        }
        let archive = json!({"version":1,"sessions":sessions});
        let summary = json!({"updatedAt": iso_string(at), "allTime": {"sessions": {}}});
        let applied = apply_session_usage_archive(&summary, &archive, &apply_options(at)).unwrap();
        let period = &applied["allTime"];
        assert_eq!(period["totalTokens"], json!(100));
        assert!(period["sessions"].get("omp:same").is_some());
        assert!(period["sessions"].get("pi:same").is_none());
    }

    #[test]
    fn apply_superseded_rows_replay_only_without_replacement() {
        let at = local_ms(2026, 1, 10, 12);
        let legacy_id = "cursor-active-2026-08-13T02:42:39Z";
        let row = session("cursor", legacy_id, 40);
        let archive = json!({
            "sessions": {
                format!("cursor:{legacy_id}"): {
                    "client": "cursor", "sessionId": legacy_id, "capturedAt": iso_string(at),
                    "day": local_day(at), "month": local_month(at),
                    "clientIdentityGeneration": 2,
                    "supersededBy": "cursor:new",
                    "periods": {"allTime": row},
                    "periodWindows": {"allTime": {"capturedAt": iso_string(at)}}
                }
            }
        });
        let replacement = session("cursor", "new", 50);
        let summary =
            json!({"updatedAt": iso_string(at), "allTime": {"sessions": {"r": replacement}}});
        let applied = apply_session_usage_archive(&summary, &archive, &apply_options(at)).unwrap();
        assert!(
            applied["allTime"]["sessions"]
                .get(format!("cursor:{legacy_id}").as_str())
                .is_none()
        );
        assert_eq!(applied["allTime"]["totalTokens"], json!(0));
        assert!(applied["allTime"]["sessions"].get("cursor:new").is_some());

        let summary = json!({"updatedAt": iso_string(at), "allTime": {"sessions": {}}});
        let applied = apply_session_usage_archive(&summary, &archive, &apply_options(at)).unwrap();
        assert_eq!(applied["allTime"]["totalTokens"], json!(40));
        assert!(
            applied["allTime"]["sessions"]
                .get(format!("cursor:{legacy_id}").as_str())
                .is_some()
        );
    }

    #[test]
    fn day_capture_and_full_scan_delete_follow_retention_contract() {
        let at = local_ms(2026, 1, 10, 12);
        let yesterday = local_ms(2026, 1, 9, 12);
        let day = local_day(yesterday);
        let row = session("opencode", "o1", 40);
        let mut device =
            device_with_sessions(vec![row.clone()], vec![row.clone()], vec![row.clone()], at);
        device["nativeRangeDays"] = json!({day.clone(): {"sessions": {"a": row.clone()}}});
        let mut archive = empty_archive();
        let mut options = default_options();
        update_session_usage_archive(&mut archive, Some(&device), at, &mut options).unwrap();
        assert_eq!(
            archive["sessions"]["opencode:o1"]["days"][day.clone()]["session"]["totalTokens"],
            json!(40)
        );

        let later = local_ms(2026, 1, 10, 15);
        let mut empty_days =
            device_with_sessions(vec![row.clone()], vec![row.clone()], vec![row], later);
        empty_days["nativeRangeDays"] = json!({day.clone(): {"sessions": {}}});
        update_session_usage_archive(&mut archive, Some(&empty_days), later, &mut options).unwrap();
        assert!(archive["sessions"]["opencode:o1"].get("days").is_none());
    }

    #[test]
    fn source_archived_sessions_are_not_captured_but_reported_days_are_seen() {
        let at = local_ms(2026, 1, 10, 12);
        let later = local_ms(2026, 1, 10, 15);
        let day = local_day(local_ms(2026, 1, 9, 12));
        let row = session("codex", "c1", 40);
        let mut device =
            device_with_sessions(vec![row.clone()], vec![row.clone()], vec![row.clone()], at);
        device["nativeRangeDays"] = json!({day.clone(): {"sessions": {"a": row.clone()}}});
        let mut archive = empty_archive();
        let mut options = default_options();
        update_session_usage_archive(&mut archive, Some(&device), at, &mut options).unwrap();
        let first_day = archive["sessions"]["codex:c1"]["days"][day.clone()].clone();

        let changed = session("codex", "c1", 90);
        let mut source = device_with_sessions(
            vec![changed.clone()],
            vec![changed.clone()],
            vec![changed.clone()],
            later,
        );
        source["codexLocalSessionKeys"] = json!(["codex:c1"]);
        source["nativeRangeDays"] = json!({day.clone(): {"sessions": {"a": changed}}});
        update_session_usage_archive(&mut archive, Some(&source), later, &mut options).unwrap();
        assert_eq!(
            archive["sessions"]["codex:c1"]["periods"]["allTime"]["totalTokens"],
            json!(40)
        );
        assert_eq!(archive["sessions"]["codex:c1"]["days"][day], first_day);
    }

    #[test]
    fn expired_today_becomes_a_retained_day_inside_thirty_day_window_then_expires() {
        let old = local_ms(2026, 1, 10, 12);
        let boundary = local_ms(2026, 2, 8, 12);
        let after = local_ms(2026, 2, 9, 12);
        let old_day = local_day(old);
        let raw = json!({
            "sessions": {
                "opencode:o1": {
                    "client": "opencode", "sessionId": "o1", "capturedAt": iso_string(old),
                    "day": old_day, "month": local_month(old),
                    "periods": {"today": session("opencode", "o1", 25)},
                    "periodWindows": {"today": {"capturedAt": iso_string(old), "day": old_day}}
                }
            }
        });
        let mut archive = normalize_session_usage_archive(&raw).unwrap();
        let mut options = default_options();
        update_session_usage_archive(&mut archive, None, boundary, &mut options).unwrap();
        let entry = archive["sessions"]["opencode:o1"].clone();
        assert!(entry["periods"].get("today").is_none());
        assert_eq!(entry["days"][old_day]["session"]["totalTokens"], json!(25));

        update_session_usage_archive(&mut archive, None, after, &mut options).unwrap();
        assert!(archive["sessions"]["opencode:o1"].get("days").is_none());
    }

    #[test]
    fn cursor_legacy_rows_link_once_and_are_never_requeried() {
        let at = local_ms(2026, 8, 13, 12);
        let event_ms = jssemantics::parse_iso_ms("2026-08-13T02:42:39.510Z").unwrap();
        let legacy_id = "cursor-active-2026-08-13T02:42:39.510Z";
        let row = session("cursor", legacy_id, 100);
        let device = device_with_sessions(vec![row.clone()], vec![row.clone()], vec![row], at);
        let snapshot =
            CursorUsageEventSnapshot::from_events_for_test(&[(event_ms, "real-id", 100)]);
        let mut archive = empty_archive();
        let mut reads = 0usize;
        {
            let mut reader = || {
                reads += 1;
                Some(snapshot.clone())
            };
            let mut options = SessionArchiveUpdateOptions {
                cursor_usage_events: Some(&mut reader),
                ..SessionArchiveUpdateOptions::default()
            };
            update_session_usage_archive(&mut archive, Some(&device), at, &mut options).unwrap();
        }
        assert_eq!(reads, 1);
        assert_eq!(
            archive["sessions"][format!("cursor:{legacy_id}")]["supersededBy"],
            json!("cursor:real-id")
        );

        let grown = device_with_sessions(
            vec![session("cursor", legacy_id, 200)],
            vec![session("cursor", legacy_id, 200)],
            vec![session("cursor", legacy_id, 200)],
            at + 1000,
        );
        {
            let mut reader = || {
                reads += 1;
                Some(snapshot.clone())
            };
            let mut options = SessionArchiveUpdateOptions {
                cursor_usage_events: Some(&mut reader),
                ..SessionArchiveUpdateOptions::default()
            };
            update_session_usage_archive(&mut archive, Some(&grown), at + 1000, &mut options)
                .unwrap();
        }
        assert_eq!(reads, 1);
    }

    #[test]
    fn pi_fork_reconciles_to_live_omp_parent_only_for_pre_split_rows() {
        let unique = format!("tm-sessionarchive-{}-{}", std::process::id(), now_ms());
        let home = std::env::temp_dir().join(unique);
        let sessions_dir = home.join(".omp/agent/sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(
            sessions_dir.join("fork.jsonl"),
            "{\"type\":\"session\",\"id\":\"fork\",\"parentSession\":\"parent\"}\n",
        )
        .unwrap();
        std::fs::write(
            sessions_dir.join("parent.jsonl"),
            "{\"type\":\"session\",\"id\":\"parent\"}\n",
        )
        .unwrap();

        let at = local_ms(2026, 1, 10, 12);
        let raw = json!({
            "sessions": {
                "pi:fork": {
                    "client": "pi", "sessionId": "fork", "capturedAt": iso_string(at),
                    "day": local_day(at), "month": local_month(at), "clientIdentityGeneration": 1,
                    "periods": {"allTime": session("pi", "fork", 30)},
                    "periodWindows": {"allTime": {"capturedAt": iso_string(at)}}
                }
            }
        });
        let mut archive = normalize_session_usage_archive(&raw).unwrap();
        let parent = session("omp", "parent", 30);
        let device = device_with_sessions(vec![], vec![], vec![parent], at + 1000);
        let mut options = SessionArchiveUpdateOptions {
            home_dir: Some(home.to_str().unwrap()),
            ..SessionArchiveUpdateOptions::default()
        };
        update_session_usage_archive(&mut archive, Some(&device), at + 1000, &mut options).unwrap();
        assert_eq!(
            archive["sessions"]["pi:fork"]["supersededBy"],
            json!("omp:parent")
        );

        let mut post_split = archive.clone();
        post_split["sessions"]["pi:fork"]["clientIdentityGeneration"] = json!(2);
        post_split["sessions"]["pi:fork"]
            .as_object_mut()
            .unwrap()
            .shift_remove("supersededBy");
        update_session_usage_archive(&mut post_split, Some(&device), at + 2000, &mut options)
            .unwrap();
        assert!(
            post_split["sessions"]["pi:fork"]
                .get("supersededBy")
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn day_archive_rebuilds_missing_native_range_rows_without_replacing_live_rows() {
        let now = local_ms(2026, 1, 10, 12);
        let mut all_time = session("claude", "s", 100);
        all_time["title"] = json!("Resolved title");
        all_time["projectId"] = json!("project");
        all_time["projectLabel"] = json!("Repo");
        all_time["sessionKind"] = json!("interactive");
        let mut day8 = session("claude", "s", 30);
        day8["title"] = json!("stale");
        let mut day9 = session("claude", "s", 40);
        day9["costUsd"] = json!(0.4);
        let raw = json!({
            "sessions": {
                "claude:s": {
                    "client": "claude", "sessionId": "s", "capturedAt": iso_string(now),
                    "day": "2026-01-10", "month": "2026-01", "clientIdentityGeneration": 2,
                    "periods": {"allTime": all_time},
                    "periodWindows": {"allTime": {"capturedAt": iso_string(now)}},
                    "days": {
                        "2026-01-08": {"capturedAt": iso_string(now - 1000), "session": day8},
                        "2026-01-09": {"capturedAt": iso_string(now), "session": day9}
                    }
                }
            }
        });
        let archive = normalize_session_usage_archive(&raw).unwrap();
        let mut live = session("claude", "s", 5);
        live["title"] = json!("live");
        let summary = json!({
            "nativeRanges": {
                "week": {"totalTokens": 0, "costUsd": 0, "sessions": {}},
                "yesterday": {"totalTokens": 5, "costUsd": 0, "sessions": {"claude:s": live}}
            },
            "nativeRangeWindows": {
                "week": {"start": "2026-01-08", "end": "2026-01-09"},
                "yesterday": {"start": "2026-01-09", "end": "2026-01-09"},
                "malformed": {"start": "2026-01-09"}
            }
        });
        let projected = apply_session_day_archive(
            &summary,
            &archive,
            &SessionDayArchiveApplyOptions {
                canonical: true,
                now_ms: Some(now),
                active_clients: Some("claude"),
                home_dir: Some("/tmp"),
            },
        )
        .unwrap();
        let row = &projected["nativeRanges"]["week"]["sessions"]["claude:s"];
        assert_eq!(row["totalTokens"], json!(70));
        assert_eq!(row["archived"], json!(true));
        assert_eq!(row["title"], json!("Resolved title"));
        assert_eq!(row["projectId"], json!("project"));
        assert_eq!(projected["nativeRanges"]["week"]["totalTokens"], json!(70));
        assert_eq!(
            projected["nativeRanges"]["yesterday"]["sessions"]["claude:s"]["title"],
            json!("live"),
            "a scanned live row remains authoritative over the retained day"
        );
        assert!(
            projected["nativeRanges"]["malformed"]["sessions"].is_null(),
            "malformed windows are ignored rather than repaired"
        );

        let untracked = apply_session_day_archive(
            &summary,
            &archive,
            &SessionDayArchiveApplyOptions {
                canonical: true,
                now_ms: Some(now),
                active_clients: Some("codex"),
                home_dir: Some("/tmp"),
            },
        )
        .unwrap();
        assert!(
            untracked["nativeRanges"]["week"]["sessions"]
                .as_object()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn day_archive_includes_retained_today_only_when_the_range_contains_today() {
        let now = local_ms(2026, 1, 10, 12);
        let today_row = session("claude", "s", 60);
        let mut all_time = session("claude", "s", 60);
        all_time["title"] = json!("Current");
        let raw = json!({
            "sessions": {
                "claude:s": {
                    "client": "claude", "sessionId": "s", "capturedAt": iso_string(now),
                    "day": local_day(now), "month": local_month(now), "clientIdentityGeneration": 2,
                    "periods": {"today": today_row, "allTime": all_time},
                    "periodWindows": {"today": {"capturedAt": iso_string(now)}, "allTime": {"capturedAt": iso_string(now)}}
                }
            }
        });
        let archive = normalize_session_usage_archive(&raw).unwrap();
        let day = local_day(now);
        let summary = json!({
            "nativeRanges": {
                "todayOnly": {"totalTokens": 0, "costUsd": 0, "sessions": {}},
                "beforeToday": {"totalTokens": 0, "costUsd": 0, "sessions": {}}
            },
            "nativeRangeWindows": {
                "todayOnly": {"start": day, "end": day},
                "beforeToday": {"start": "2026-01-01", "end": "2026-01-09"}
            }
        });
        let projected = apply_session_day_archive(
            &summary,
            &archive,
            &SessionDayArchiveApplyOptions {
                canonical: true,
                now_ms: Some(now),
                active_clients: Some("claude"),
                home_dir: Some("/tmp"),
            },
        )
        .unwrap();
        assert_eq!(
            projected["nativeRanges"]["todayOnly"]["sessions"]["claude:s"]["totalTokens"],
            json!(60)
        );
        assert!(
            projected["nativeRanges"]["beforeToday"]["sessions"]
                .as_object()
                .unwrap()
                .is_empty()
        );
    }
}
