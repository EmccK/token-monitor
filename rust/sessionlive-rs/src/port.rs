//! The Rust port of `src/shared/sessionLive.js`.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

const RUNNING_WINDOW_MS: f64 = 600_000.0;
const LIVE_ACTIVITY_TTL_MS: f64 = 30_000.0;

fn truthy(v: &Value) -> bool {
    jssemantics::truthy(v)
}

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_object().and_then(|o| o.get(key))
}

/// `finiteNumber` — Number() conversion, non-finite becomes 0.
fn finite_number(value: &Value) -> f64 {
    let n = jssemantics::to_number(value);
    if n.is_finite() { n } else { 0.0 }
}

/// `timestampMs` — Date.parse(String(value || '')), invalid becomes 0.
fn timestamp_ms(value: &Value) -> f64 {
    let text = if truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    };
    match jssemantics::parse_iso_ms(&text) {
        Some(ms) => ms as f64,
        None => 0.0,
    }
}

fn system_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `nowMs` — Date instances read their time; other numbers pass; the rest fall
/// back to the wall clock.
fn now_ms(value: &Value) -> f64 {
    // $date markers are the wire form of Date instances.
    if let Value::Object(o) = value
        && o.len() == 1
        && let Some(date) = o.get("$date").and_then(Value::as_str)
    {
        if let Some(ms) = jssemantics::parse_iso_ms(date) {
            return ms as f64;
        }
        return f64::NAN;
    }
    let n = jssemantics::to_number(value);
    if n.is_finite() { n } else { system_now() }
}

fn now_ms_opt(value: Option<&Value>) -> f64 {
    match value {
        Some(v) if !jssemantics::is_undefined(v) => now_ms(v),
        _ => system_now(),
    }
}

/// Vendored `isSessionActivityClient` (sessionactivityproviders-rs; napi crates
/// cannot depend on each other inside one cdylib).
fn is_session_activity_client(client: &Value) -> bool {
    matches!(client.as_str(), Some("claude") | Some("codex"))
}

/// Port of `isSessionReasoningEffortClient` (`src/shared/sessionLive.js:44`).
pub fn is_session_reasoning_effort_client(client: Value) -> Result<Value, String> {
    Ok(Value::Bool(matches!(
        client.as_str(),
        Some("codex") | Some("claude")
    )))
}

/// Port of `normalizeReasoningEffort` (`src/shared/sessionLive.js:48`).
pub fn normalize_reasoning_effort(value: Value) -> Result<Value, String> {
    let Value::String(raw) = &value else {
        return Ok(Value::Null);
    };
    let effort = jssemantics::js_trim(raw);
    // /^[a-z][a-z0-9_-]{0,31}$/i
    let bytes = effort.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_alphabetic()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-');
    if valid && !effort.eq_ignore_ascii_case("unknown") {
        Ok(Value::String(effort.to_string()))
    } else {
        Ok(Value::Null)
    }
}

/// Port of `normalizeLiveActivity` (`src/shared/sessionLive.js:54`).
pub fn normalize_live_activity(value: Value) -> Result<Value, String> {
    let state = get(&value, "state").and_then(Value::as_str);
    let valid = truthy(&value)
        && matches!(
            state,
            Some("running") | Some("waiting") | Some("idle") | Some("unknown")
        );
    if !valid {
        return Ok(Value::Null);
    }
    let observed = get(&value, "observedAt").cloned().unwrap_or(Value::Null);
    let observed_ms = timestamp_ms(&observed);
    if observed_ms == 0.0 {
        return Ok(Value::Null);
    }
    let mut out = Map::new();
    out.insert(
        String::from("state"),
        Value::String(String::from(state.expect("state checked above"))),
    );
    out.insert(
        String::from("observedAt"),
        Value::String(iso_from_ms(observed_ms as i64)),
    );
    Ok(Value::Object(out))
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let secs_of_day = ms.rem_euclid(86_400_000) / 1000;
    let millis = ms.rem_euclid(1000);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = secs_of_day % 3600 / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Port of `canReplaceLiveActivity` (`src/shared/sessionLive.js:64`).
pub fn can_replace_live_activity(
    previous: Value,
    next: Value,
    now: Option<Value>,
) -> Result<Value, String> {
    let incoming = timestamp_ms(&get(&next, "observedAt").cloned().unwrap_or(Value::Null));
    let prior = timestamp_ms(&get(&previous, "observedAt").cloned().unwrap_or(Value::Null));
    let clock = now_ms_opt(now.as_ref());
    let result = incoming > 0.0 && incoming <= clock && (prior > clock || incoming >= prior);
    Ok(Value::Bool(result))
}

fn is_archived(session: &Value) -> bool {
    get(session, "archived") == Some(&Value::Bool(true))
        || get(session, "deleted") == Some(&Value::Bool(true))
        || get(session, "sourceDeleted") == Some(&Value::Bool(true))
}

/// Port of `isArchivedSession` (`src/shared/sessionLive.js:91`).
pub fn is_archived_session(session: Value) -> Result<Value, String> {
    Ok(Value::Bool(is_archived(&session)))
}

/// Port of `sessionWithActivity` (`src/shared/sessionLive.js:72`).
pub fn session_with_activity(
    period: Value,
    key: Value,
    session: Value,
    now: Option<Value>,
) -> Result<Value, String> {
    session_with_activity_in(&period, key, session, now)
}

/// `session_with_activity` for a caller that already holds the period. The
/// period is only read, and a loop over every session of a large period must not
/// copy it once per row.
pub fn session_with_activity_in(
    period: &Value,
    key: Value,
    session: Value,
    now: Option<Value>,
) -> Result<Value, String> {
    let key_str = jssemantics::string_convert(&key);
    let session_value = if jssemantics::is_undefined(&session) {
        get(period, "sessions")
            .and_then(|s| get(s, &key_str))
            .cloned()
            .unwrap_or_else(crate::js::undefined)
    } else {
        session
    };
    if !truthy(&session_value) || is_archived(&session_value) {
        return Ok(session_value);
    }
    let observation_value = get(period, "sessionActivity")
        .and_then(|a| get(a, &key_str))
        .cloned()
        .unwrap_or(Value::Null);
    let observation = normalize_live_activity(observation_value)?;
    if observation.is_null()
        || !is_session_activity_client(get(&session_value, "client").unwrap_or(&Value::Null))
    {
        return Ok(session_value);
    }
    let replace = can_replace_live_activity(
        get(&session_value, "liveActivity")
            .cloned()
            .unwrap_or(Value::Null),
        observation.clone(),
        now,
    )?;
    if !truthy(&replace) {
        return Ok(session_value);
    }
    let mut out = Map::new();
    for (k, v) in jssemantics::spread_entries(&session_value) {
        out.insert(k, v);
    }
    out.insert(String::from("liveActivity"), observation);
    Ok(Value::Object(out))
}

fn normalized_live(session: &Value) -> Value {
    let live = get(session, "liveActivity").cloned().unwrap_or(Value::Null);
    normalize_live_activity(live).unwrap_or(Value::Null)
}

/// Port of `liveActivityExpiryAt` (`src/shared/sessionLive.js:81`).
pub fn live_activity_expiry_at(session: Value, now: Option<Value>) -> Result<Value, String> {
    if !is_session_activity_client(get(&session, "client").unwrap_or(&Value::Null))
        || is_archived(&session)
    {
        return Ok(crate::js::number(0.0));
    }
    let reading = normalized_live(&session);
    if reading.is_null() || get(&reading, "state").and_then(Value::as_str) == Some("unknown") {
        return Ok(crate::js::number(0.0));
    }
    let observed_at = timestamp_ms(get(&reading, "observedAt").unwrap_or(&Value::Null));
    let clock = now_ms_opt(now.as_ref());
    if observed_at > clock || observed_at + LIVE_ACTIVITY_TTL_MS <= clock {
        return Ok(crate::js::number(0.0));
    }
    Ok(crate::js::number(observed_at + LIVE_ACTIVITY_TTL_MS))
}

/// Port of `isGrokBotSession` (`src/shared/sessionLive.js:96`).
pub fn is_grok_bot_session(session: Value, key: Value) -> Result<Value, String> {
    if get(&session, "client").and_then(Value::as_str) != Some("cursor") {
        return Ok(Value::Bool(false));
    }
    if let Some(Value::Bool(flag)) = get(&session, "grokBotSession") {
        return Ok(Value::Bool(*flag));
    }
    let id_raw = get(&session, "sessionId").cloned().unwrap_or(Value::Null);
    let id_trimmed = if truthy(&id_raw) {
        jssemantics::js_trim(&jssemantics::string_convert(&id_raw)).to_string()
    } else {
        String::new()
    };
    let id = if !id_trimmed.is_empty() {
        id_trimmed
    } else {
        let key_text = if truthy(&key) {
            jssemantics::string_convert(&key)
        } else {
            String::new()
        };
        key_text
            .strip_prefix("cursor:")
            .unwrap_or(&key_text)
            .to_string()
    };
    if id.starts_with("sand-subagent-") && id.len() > "sand-subagent-".len() {
        return Ok(Value::Bool(true));
    }
    let models = get(&session, "models").cloned().unwrap_or(Value::Null);
    if let Value::Object(map) = &models {
        for (model, tokens) in map {
            if model.starts_with("grok-bot-")
                && model.len() > "grok-bot-".len()
                && finite_number(tokens) > 0.0
            {
                return Ok(Value::Bool(true));
            }
        }
    }
    Ok(Value::Bool(false))
}

fn grok_bot(session: &Value) -> bool {
    is_grok_bot_session(session.clone(), Value::Null).unwrap_or(Value::Bool(false))
        == Value::Bool(true)
}

/// Port of `sessionActivityState` (`src/shared/sessionLive.js:131`).
pub fn session_activity_state(session: Value, now: Option<Value>) -> Result<Value, String> {
    if is_archived(&session) {
        return Ok(Value::String(String::from("idle")));
    }
    let expiry = live_activity_expiry_at(session.clone(), now.clone())?;
    if jssemantics::as_number(&expiry).unwrap_or(0.0) != 0.0 {
        let state = get(&session, "liveActivity")
            .and_then(|l| get(l, "state"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return Ok(Value::String(String::from(state)));
    }
    let last = timestamp_ms(&get(&session, "lastUsedAt").cloned().unwrap_or(Value::Null));
    if last == 0.0 {
        return Ok(Value::String(String::from("idle")));
    }
    let clock = now_ms_opt(now.as_ref());
    let recent = clock - last <= RUNNING_WINDOW_MS;
    if get(&session, "turnEnded") == Some(&Value::Bool(true)) {
        return Ok(Value::String(String::from(if recent {
            "ended"
        } else {
            "idle"
        })));
    }
    if grok_bot(&session) && get(&session, "turnEnded") != Some(&Value::Bool(false)) {
        return Ok(Value::String(String::from("idle")));
    }
    if recent
        && get(&session, "client").and_then(Value::as_str) == Some("codex")
        && get(&session, "waitingForInput") == Some(&Value::Bool(true))
    {
        return Ok(Value::String(String::from("waiting")));
    }
    Ok(Value::String(String::from(if recent {
        "running"
    } else {
        "idle"
    })))
}

/// Port of `isRunningSession` (`src/shared/sessionLive.js:105`).
pub fn is_running_session(session: Value, now: Option<Value>) -> Result<Value, String> {
    let state = session_activity_state(session, now)?;
    Ok(Value::Bool(state.as_str() == Some("running")))
}

/// Port of `sessionContextWindow` (`src/shared/sessionLive.js:150`).
pub fn session_context_window(session: Value) -> Result<Value, String> {
    let context_tokens = finite_number(
        &get(&session, "contextTokens")
            .cloned()
            .unwrap_or(Value::Null),
    );
    let context_window = finite_number(
        &get(&session, "contextWindow")
            .cloned()
            .unwrap_or(Value::Null),
    );
    if context_tokens <= 0.0 || context_window <= 0.0 {
        return Ok(Value::Null);
    }
    // JS Math.round rounds half toward +Infinity; max(0, …) clamps after rounding.
    let raw = ((context_window - context_tokens) / context_window) * 100.0;
    let percent_left = (raw + 0.5).floor().max(0.0);
    let mut out = Map::new();
    out.insert(
        String::from("contextTokens"),
        crate::js::number(context_tokens),
    );
    out.insert(
        String::from("contextWindow"),
        crate::js::number(context_window),
    );
    out.insert(String::from("percentLeft"), crate::js::number(percent_left));
    out.insert(
        String::from("percentUsed"),
        crate::js::number(100.0 - percent_left),
    );
    Ok(Value::Object(out))
}

/// Port of `contextTone` (`src/shared/sessionLive.js:177`).
pub fn context_tone(percent_left: Value) -> Result<Value, String> {
    let n = jssemantics::to_number(&percent_left);
    if n <= 10.0 {
        return Ok(Value::String(String::from("low")));
    }
    if n <= 30.0 {
        return Ok(Value::String(String::from("caution")));
    }
    Ok(Value::String(String::new()))
}

/// Port of `sessionContextRow` (`src/shared/sessionLive.js:184`).
pub fn session_context_row(session: Value) -> Result<Value, String> {
    let context = session_context_window(session)?;
    if context.is_null() {
        return Ok(crate::js::undefined());
    }
    let mut out = Map::new();
    for (k, v) in jssemantics::spread_entries(&context) {
        out.insert(k, v);
    }
    let percent_left = get(&context, "percentLeft").cloned().unwrap_or(Value::Null);
    let tone = context_tone(percent_left)?;
    out.insert(String::from("tone"), tone);
    Ok(Value::Object(out))
}

/// Port of `sessionContextForRow` (`src/shared/sessionLive.js:201`).
pub fn session_context_for_row(session: Value, now: Option<Value>) -> Result<Value, String> {
    let state = session_activity_state(session.clone(), now)?;
    if state.as_str() == Some("idle") {
        return Ok(crate::js::undefined());
    }
    session_context_row(session)
}

/// Port of `sessionPromptCacheForRow` (`src/shared/sessionLive.js:206`).
pub fn session_prompt_cache_for_row(session: Value, now: Option<Value>) -> Result<Value, String> {
    if is_archived(&session) || get(&session, "client").and_then(Value::as_str) != Some("claude") {
        return Ok(Value::Null);
    }
    let observed_at = timestamp_ms(
        &get(&session, "promptCache")
            .and_then(|p| get(p, "observedAt"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    let ttl = get(&session, "promptCache")
        .and_then(|p| get(p, "ttlSeconds"))
        .cloned();
    let ttl_seconds = match &ttl {
        Some(v @ Value::Number(_)) => jssemantics::as_number(v).unwrap_or(0.0),
        _ => 0.0,
    };
    if observed_at == 0.0 || ![300.0, 1800.0, 3600.0].contains(&ttl_seconds) {
        return Ok(Value::Null);
    }
    let clock = now_ms_opt(now.as_ref());
    if observed_at > clock {
        return Ok(Value::Null);
    }
    let expires_at = observed_at + ttl_seconds * 1000.0;
    if expires_at <= clock {
        return Ok(Value::Null);
    }
    let minutes = ((expires_at - clock) / 60_000.0).ceil();
    let mut out = Map::new();
    out.insert(String::from("expiresAt"), crate::js::number(expires_at));
    out.insert(String::from("ttlSeconds"), crate::js::number(ttl_seconds));
    out.insert(String::from("minutes"), crate::js::number(minutes));
    Ok(Value::Object(out))
}

/// Port of `nextPromptCacheChangeAt` (`src/shared/sessionLive.js:220`).
pub fn next_prompt_cache_change_at(sessions: Value, now: Option<Value>) -> Result<Value, String> {
    if truthy(&sessions) && !sessions.is_array() && !sessions.is_string() {
        return Err(String::from("(sessions || []) is not iterable"));
    }
    let clock = now_ms_opt(now.as_ref());
    let mut next = 0.0;
    if let Value::Array(list) = &sessions {
        for session in list {
            let reading =
                session_prompt_cache_for_row(session.clone(), Some(crate::js::number(clock)))?;
            if reading.is_null() {
                continue;
            }
            let expires_at =
                jssemantics::as_number(get(&reading, "expiresAt").unwrap_or(&Value::Null))
                    .unwrap_or(0.0);
            let minutes = jssemantics::as_number(get(&reading, "minutes").unwrap_or(&Value::Null))
                .unwrap_or(0.0);
            let boundary = expires_at - (minutes - 1.0) * 60_000.0;
            if next == 0.0 || boundary < next {
                next = boundary;
            }
        }
    }
    Ok(crate::js::number(next))
}

/// Port of `nextSessionStatusChangeAt` (`src/shared/sessionLive.js:233`).
pub fn next_session_status_change_at(sessions: Value, now: Option<Value>) -> Result<Value, String> {
    if truthy(&sessions) && !sessions.is_array() && !sessions.is_string() {
        return Err(String::from("(sessions || []) is not iterable"));
    }
    let clock = now_ms_opt(now.as_ref());
    let now_value = crate::js::number(clock);
    let mut next = jssemantics::as_number(&next_prompt_cache_change_at(
        sessions.clone(),
        Some(now_value.clone()),
    )?)
    .unwrap_or(0.0);
    if let Value::Array(list) = &sessions {
        for session in list {
            if is_archived(session) {
                continue;
            }
            let activity_expiry = jssemantics::as_number(&live_activity_expiry_at(
                session.clone(),
                Some(now_value.clone()),
            )?)
            .unwrap_or(0.0);
            if activity_expiry != 0.0 && (next == 0.0 || activity_expiry < next) {
                next = activity_expiry;
            }
            let last = timestamp_ms(&get(session, "lastUsedAt").cloned().unwrap_or(Value::Null));
            let expiry = last + RUNNING_WINDOW_MS + 1.0;
            if last != 0.0 && expiry > clock && (next == 0.0 || expiry < next) {
                next = expiry;
            }
        }
    }
    Ok(crate::js::number(next))
}

/// Port of `sessionStateMarkup` (`src/shared/sessionLive.js:268`).
pub fn session_state_markup(classes: Value) -> Result<Value, String> {
    if classes.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'spin')",
        ));
    }
    let class_or = |key: &str, default: &str| -> String {
        let value = get(&classes, key).cloned().unwrap_or(Value::Null);
        if truthy(&value) {
            jssemantics::string_convert(&value)
        } else {
            String::from(default)
        }
    };
    let turn = class_or("spin", "spin");
    let check = class_or("check", "check");
    let idle = class_or("idle", "idle");
    let waiting = class_or("waiting", "waiting");
    let tick = [
        "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18",
        "m8.7 12.2 2.1 2.1 4.5-4.6",
    ]
    .iter()
    .map(|d| format!(r#"<path d="{d}"/>"#))
    .collect::<String>();
    let markup = format!(
        r#"<span class="{turn}"></span><svg class="{check}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{tick}</svg><span class="{idle}"></span><svg class="{waiting}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round"><path d="M8 5v14M16 5v14"/></svg>"#
    );
    Ok(Value::String(markup))
}
