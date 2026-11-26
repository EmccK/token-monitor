//! The Rust port of `rust/shims/usage.js`.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};
use std::cmp::Ordering;

mod pinned;

const ERR_NULL_PROJECTS_ENABLED: &str =
    "Cannot read properties of null (reading 'projectsEnabled')"; // recorded-literal: V8 error text
const ERR_NULL_NORMALIZE_PERIOD: &str =
    "Cannot read properties of null (reading 'normalizePeriod')"; // recorded-literal: V8 error text
const ERR_NULL_UPDATED_AT: &str = "Cannot read properties of null (reading 'updatedAt')"; // recorded-literal: V8 error text
const ERR_UNDEFINED_UPDATED_AT: &str = "Cannot read properties of undefined (reading 'updatedAt')"; // recorded-literal: V8 error text
const ERR_DEVICES_NOT_ITERABLE: &str =
    "devices is not iterable (cannot read property Symbol(Symbol.iterator))"; // recorded-literal: V8 error text
const ERR_NULL_TOTAL_TOKENS: &str = "Cannot read properties of null (reading 'totalTokens')"; // recorded-literal: V8 error text
const ERR_UNDEFINED_TOTAL_TOKENS: &str =
    "Cannot read properties of undefined (reading 'totalTokens')"; // recorded-literal: V8 error text

const PERIODS: [&str; 3] = ["today", "month", "allTime"];
const WINDOW_PERIODS: [&str; 2] = ["today", "month"];
const UNATTRIBUTED_USAGE_CLIENT: &str = "__unattributed"; // recorded-literal: internal aggregate client id
const REASONIX_CLIENT: &str = "reasonix"; // recorded-literal: provider client id
const SESSION_TITLE_MAX_LENGTH: usize = 160;

const TOKEN_KEYS: [&str; 7] = [
    "totalTokens",
    "total_tokens",
    "totalTokenCount",
    "total_token_count",
    "tokens",
    "tokenCount",
    "token_count",
];
const TOKEN_COMPONENT_KEYS: [&str; 26] = [
    "input",
    "inputTokens",
    "input_tokens",
    "promptTokens",
    "prompt_tokens",
    "output",
    "outputTokens",
    "output_tokens",
    "completionTokens",
    "completion_tokens",
    "cacheRead",
    "cacheReadTokens",
    "cache_read_tokens",
    "cacheWrite",
    "cacheWriteTokens",
    "cache_write_tokens",
    "cachedTokens",
    "cached_tokens",
    "cacheCreationInputTokens",
    "cache_creation_input_tokens",
    "cacheReadInputTokens",
    "cache_read_input_tokens",
    "totalInput",
    "totalOutput",
    "totalCacheRead",
    "totalCacheWrite",
];
const COST_KEYS: [&str; 6] = [
    "costUsd",
    "cost_usd",
    "costUSD",
    "cost",
    "totalCost",
    "total_cost",
];
const MESSAGE_COUNT_KEYS: [&str; 5] = [
    "messageCount",
    "message_count",
    "messages",
    "totalMessages",
    "total_messages",
];
const SESSION_ID_KEYS: [&str; 7] = [
    "sessionId",
    "session_id",
    "session",
    "conversationId",
    "conversation_id",
    "threadId",
    "thread_id",
];
const INPUT_TOKEN_KEYS: [&str; 6] = [
    "input",
    "inputTokens",
    "input_tokens",
    "promptTokens",
    "prompt_tokens",
    "totalInput",
];
const OUTPUT_TOKEN_KEYS: [&str; 6] = [
    "output",
    "outputTokens",
    "output_tokens",
    "completionTokens",
    "completion_tokens",
    "totalOutput",
];
const CACHE_READ_TOKEN_KEYS: [&str; 7] = [
    "cacheRead",
    "cacheReadTokens",
    "cache_read_tokens",
    "cachedTokens",
    "cached_tokens",
    "cacheReadInputTokens",
    "totalCacheRead",
];
const CACHE_WRITE_TOKEN_KEYS: [&str; 5] = [
    "cacheWrite",
    "cacheWriteTokens",
    "cache_write_tokens",
    "cacheCreationInputTokens",
    "totalCacheWrite",
];
const REASONING_TOKEN_KEYS: [&str; 3] = ["reasoning", "reasoningTokens", "reasoning_tokens"];
const TIMED_DURATION_KEYS: [&str; 4] = [
    "totalDurationMs",
    "total_duration_ms",
    "timedDurationMs",
    "timed_duration_ms",
];
const TIMED_TOKEN_KEYS: [&str; 2] = ["timedTokens", "timed_tokens"];
const STARTED_AT_KEYS: [&str; 4] = ["startedAt", "started_at", "createdAt", "created_at"];
const LAST_USED_AT_KEYS: [&str; 7] = [
    "lastUsedAt",
    "last_used_at",
    "updatedAt",
    "updated_at",
    "lastActivityAt",
    "last_activity_at",
    "timestamp",
];
const SESSION_TITLE_KEYS: [&str; 2] = ["sessionTitle", "session_title"];
const SESSION_TEXT_KEYS: [&str; 11] = [
    "title",
    "sessionTitle",
    "session_title",
    "name",
    "preview",
    "firstUserMessage",
    "first_user_message",
    "customTitle",
    "custom_title",
    "aiTitle",
    "ai_title",
];
const SESSION_MODEL_COMPONENT_FIELDS: [&str; 4] = [
    "inputTokens",
    "cacheReadTokens",
    "cacheWriteTokens",
    "outputTokens",
];
const MODEL_COMPONENT_KEYS: [&str; 5] = [
    "totalTokens",
    "inputTokens",
    "cacheReadTokens",
    "cacheWriteTokens",
    "outputTokens",
];
const GUI_SECRET_LIMIT_PROVIDERS: [&str; 4] = ["copilot", "deepseek", "factory", "minimax"];

const HIDDEN_PREFIX: &str = "\u{0}usage-rs-hidden:";
const HIDDEN_NATIVE_CONFLICT: &str = "\u{0}usage-rs-hidden:native-conflict";
const HIDDEN_T3_CONFLICT: &str = "\u{0}usage-rs-hidden:t3-conflict";
const HIDDEN_LIVE_SOURCE: &str = "\u{0}usage-rs-hidden:live-source";
const HIDDEN_REUSED_SESSION: &str = "\u{0}usage-rs-hidden:reused-session";
const HIDDEN_DELTA_RESULT: &str = "\u{0}usage-rs-hidden:delta-result";
const HIDDEN_SHELLED_PERIOD: &str = "\u{0}usage-rs-hidden:shelled-period";

fn undefined() -> Value {
    crate::js::undefined()
}

fn is_undefined(value: &Value) -> bool {
    crate::js::is_undefined(value)
}

fn truthy(value: &Value) -> bool {
    jssemantics::truthy(value)
}

fn is_nullish(value: &Value) -> bool {
    value.is_null() || is_undefined(value)
}

fn is_number_wire(value: &Value) -> bool {
    matches!(value, Value::Number(_))
        || value
            .as_object()
            .is_some_and(|o| o.len() == 1 && o.contains_key("$num"))
}

fn type_of(value: &Value) -> &'static str {
    if is_undefined(value) {
        "undefined"
    } else if is_number_wire(value) {
        "number"
    } else {
        match value {
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) | Value::Object(_) => "object",
        }
    }
}

fn is_hidden_key(key: &str) -> bool {
    key.starts_with(HIDDEN_PREFIX)
}

fn insert_js(map: &mut Map<String, Value>, key: String, value: Value) {
    if map.contains_key(&key) {
        map.insert(key, value);
        return;
    }
    map.insert(key, value);
    let ordered = jssemantics::key_order(map.keys().cloned());
    if ordered.iter().zip(map.keys()).any(|(a, b)| a != b) {
        let old = std::mem::take(map);
        for key in ordered {
            if let Some(value) = old.get(&key) {
                map.insert(key, value.clone());
            }
        }
    }
}

fn delete_js(map: &mut Map<String, Value>, key: &str) {
    if !map.contains_key(key) {
        return;
    }
    let old = std::mem::take(map);
    for (k, v) in old {
        if k != key {
            map.insert(k, v);
        }
    }
}

fn set_prop(value: &mut Value, key: &str, item: Value) -> bool {
    if let Value::Object(map) = value {
        insert_js(map, String::from(key), item);
        true
    } else {
        false
    }
}

fn delete_prop(value: &mut Value, key: &str) -> bool {
    if let Value::Object(map) = value {
        delete_js(map, key);
        true
    } else {
        false
    }
}

fn prop_ref<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(key),
        Value::Array(items) => {
            if key == "length" {
                None
            } else {
                key.parse::<usize>().ok().and_then(|i| items.get(i))
            }
        }
        _ => None,
    }
}

fn prop(value: &Value, key: &str) -> Value {
    if let Some(found) = prop_ref(value, key) {
        return found.clone();
    }
    match value {
        Value::Array(items) if key == "length" => crate::js::number(items.len() as f64),
        Value::String(s) => {
            if key == "length" {
                return crate::js::number(s.encode_utf16().count() as f64);
            }
            if let Ok(index) = key.parse::<usize>()
                && let Some(unit) = s.encode_utf16().nth(index)
            {
                return crate::js::utf16_string(&[unit]);
            }
            undefined()
        }
        _ => undefined(),
    }
}

fn prop_path(value: &Value, keys: &[&str]) -> Value {
    let mut current = value.clone();
    for key in keys {
        if is_nullish(&current) {
            return undefined();
        }
        current = prop(&current, key);
    }
    current
}

fn has_own(value: &Value, key: &str) -> bool {
    if is_hidden_key(key) {
        return false;
    }
    match value {
        Value::Object(map) => map.contains_key(key),
        Value::Array(items) => key.parse::<usize>().is_ok_and(|i| i < items.len()),
        Value::String(s) => {
            key == "length"
                || key
                    .parse::<usize>()
                    .is_ok_and(|i| i < s.encode_utf16().count())
        }
        _ => false,
    }
}

fn object_entries(value: &Value) -> Vec<(String, Value)> {
    if is_undefined(value) {
        return vec![];
    }
    jssemantics::spread_entries(value)
        .into_iter()
        .filter(|(key, _)| !is_hidden_key(key))
        .collect()
}

fn object_keys(value: &Value) -> Vec<String> {
    object_entries(value)
        .into_iter()
        .map(|(key, _)| key)
        .collect()
}

fn object_values(value: &Value) -> Vec<Value> {
    object_entries(value)
        .into_iter()
        .map(|(_, value)| value)
        .collect()
}

fn spread_into(target: &mut Value, source: &Value) {
    for (key, value) in object_entries(source) {
        set_prop(target, &key, value);
    }
}

fn spread_object(source: &Value) -> Value {
    let mut out = Value::Object(Map::new());
    spread_into(&mut out, source);
    out
}

fn hidden(value: &Value, key: &str) -> bool {
    matches!(prop_ref(value, key), Some(Value::Bool(true)))
}

fn mark_hidden(value: &mut Value, key: &str) {
    if let Value::Object(map) = value {
        map.insert(String::from(key), Value::Bool(true));
    }
}

fn strip_hidden(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                if !is_hidden_key(key) {
                    out.insert(key.clone(), strip_hidden(item));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(strip_hidden).collect()),
        _ => value.clone(),
    }
}

fn string_or_empty(value: &Value) -> String {
    if truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

fn trim_string(value: &Value) -> String {
    jssemantics::js_trim(&string_or_empty(value)).to_string()
}

fn js_whitespace(c: char) -> bool {
    jssemantics::is_js_whitespace(c)
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in input.chars() {
        if js_whitespace(c) {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

fn utf16_slice(s: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let stop = end.min(units.len());
    let from = start.min(stop);
    String::from_utf16_lossy(&units[from..stop])
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn strict_eq(a: &Value, b: &Value) -> bool {
    if is_number_wire(a) || is_number_wire(b) {
        return match (jssemantics::as_number(a), jssemantics::as_number(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        };
    }
    if is_undefined(a) || is_undefined(b) {
        return is_undefined(a) && is_undefined(b);
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => {
            jssemantics::deep_equal(a, b)
        }
        _ => false,
    }
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_positive() || b.is_sign_positive() {
            0.0
        } else {
            -0.0
        }
    } else if a > b {
        a
    } else {
        b
    }
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() || b.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else if a < b {
        a
    } else {
        b
    }
}

fn math_round(value: f64) -> f64 {
    crate::js::math_round(value)
}

fn num_value(value: &Value) -> f64 {
    jssemantics::as_number(value).unwrap_or(f64::NAN)
}

fn finite_num_value(value: &Value) -> Option<f64> {
    jssemantics::as_number(value).filter(|n| n.is_finite())
}

fn as_number(value: &Value, fallback: f64) -> f64 {
    if is_number_wire(value) {
        if let Some(n) = finite_num_value(value) {
            return n;
        }
        return fallback;
    }
    if let Value::String(s) = value
        && !jssemantics::js_trim(s).is_empty()
    {
        let stripped: String = s.chars().filter(|c| *c != '$' && *c != ',').collect();
        let parsed = jssemantics::string_to_number(&stripped);
        if parsed.is_finite() {
            return parsed;
        }
    }
    fallback
}

fn first_number(obj: &Value, keys: &[&str]) -> f64 {
    if !truthy(obj) || type_of(obj) != "object" {
        return 0.0;
    }
    for key in keys {
        if has_own(obj, key) {
            let value = as_number(&prop(obj, key), 0.0);
            if value != 0.0 {
                return value;
            }
        }
    }
    0.0
}

fn first_present(obj: &Value, keys: &[&str]) -> Value {
    if !truthy(obj) || type_of(obj) != "object" {
        return undefined();
    }
    for key in keys {
        if has_own(obj, key) {
            return prop(obj, key);
        }
    }
    undefined()
}

fn first_string(obj: &Value, keys: &[&str]) -> String {
    if !truthy(obj) || type_of(obj) != "object" {
        return String::new();
    }
    for key in keys {
        if has_own(obj, key) {
            let raw = prop(obj, key);
            let text = if truthy(&raw) {
                jssemantics::string_convert(&raw)
            } else {
                String::new()
            };
            let value = jssemantics::js_trim(&text);
            if !value.is_empty() {
                return String::from(value);
            }
        }
    }
    String::new()
}

fn numeric_field(value: &Value, key: &str) -> f64 {
    num_value(&prop(value, key))
}

fn add_numeric_field(target: &mut Value, key: &str, amount: f64) {
    let next = numeric_field(target, key) + amount;
    set_prop(target, key, crate::js::number(next));
}

fn nested_object_mut<'a>(value: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    if let Value::Object(map) = value {
        map.get_mut(key)
    } else {
        None
    }
}

fn arg(args: &Option<Vec<Value>>, index: usize) -> Value {
    args.as_ref()
        .and_then(|items| items.get(index))
        .cloned()
        .unwrap_or_else(undefined)
}

fn date_constructor_ms_wire(value: &Value) -> Option<i64> {
    if let Value::Object(map) = value
        && map.len() == 1
        && let Some(text) = map.get("$date").and_then(Value::as_str)
    {
        if text == "Invalid" {
            return None;
        }
        return jssemantics::parse_iso_ms(text);
    }
    jssemantics::date_constructor_ms(value)
}

fn timestamp_ms(value: &Value) -> f64 {
    if !truthy(value) {
        return 0.0;
    }
    date_constructor_ms_wire(value).map_or(0.0, |ms| ms as f64)
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { y + 1 } else { y }, month, day)
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3_600_000;
    let minute = (rem % 3_600_000) / 60_000;
    let second = (rem % 60_000) / 1000;
    let milli = rem % 1000;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, minute, second, milli
    )
}

fn normalize_iso_timestamp(value: &Value) -> String {
    let ms = timestamp_ms(value);
    if ms > 0.0 {
        iso_from_ms(ms as i64)
    } else {
        String::new()
    }
}

fn date_parse_ms(value: &Value) -> f64 {
    let text = jssemantics::string_convert(value);
    jssemantics::parse_lenient_date_ms(&text).map_or(f64::NAN, |ms| ms as f64)
}

fn utc_month_key(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (year, month, _) = civil_from_days(days);
    format!("{}-{:02}", year, month)
}

fn utc_day_key(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!("{}-{:02}-{:02}", year, month, day)
}

fn local_day_key(ms: f64) -> String {
    if let Ok(stamp) = jiff::Timestamp::from_millisecond(ms as i64) {
        let zoned = stamp.to_zoned(jiff::tz::TimeZone::system());
        let date = zoned.date();
        format!("{}-{:02}-{:02}", date.year(), date.month(), date.day())
    } else {
        String::from("NaN-NaN-NaN")
    }
}

fn valid_date_ms(value: &Value) -> Option<i64> {
    let input = if truthy(value) {
        value.clone()
    } else {
        Value::String(String::new())
    };
    date_constructor_ms_wire(&input)
}

fn record_date_ms(record: &Value) -> Option<i64> {
    let updated = if is_nullish(record) {
        undefined()
    } else {
        prop(record, "updatedAt")
    };
    let received = if is_nullish(record) {
        undefined()
    } else {
        prop(record, "receivedAt")
    };
    let selected = if truthy(&updated) { updated } else { received };
    valid_date_ms(&selected)
}

fn normalize_session_title(value: &Value) -> String {
    let raw = if truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    };
    let collapsed = collapse_whitespace(&raw);
    let trimmed = jssemantics::js_trim(&collapsed);
    trimmed.chars().take(SESSION_TITLE_MAX_LENGTH).collect()
}

fn normalize_session_kind(value: &Value) -> String {
    if trim_string(value) == "background-review" {
        String::from("background-review")
    } else {
        String::new()
    }
}

fn normalize_session_id(value: &Value) -> Option<String> {
    let raw = trim_string(value);
    if raw.is_empty() { None } else { Some(raw) }
}

fn normalize_parent_session_id(
    value: &Value,
    session_id: &str,
    parent_client: &str,
    client: &str,
) -> Option<String> {
    let parent = normalize_session_id(value)?;
    if parent != session_id || (!parent_client.is_empty() && parent_client != client) {
        Some(parent)
    } else {
        None
    }
}

fn normalize_tokscale_client(value: &Value) -> Result<Value, String> {
    crate::history_port::normalize_tokscale_client_name(value.clone())
}

fn separated_middle(raw: &str, prefix: &str, suffix: &str) -> bool {
    let Some(rest) = raw.strip_prefix(prefix) else {
        return false;
    };
    let Some(middle) = rest.strip_suffix(suffix) else {
        return false;
    };
    middle
        .chars()
        .all(|c| js_whitespace(c) || c == '_' || c == '-')
}

fn skip_separators(text: &str) -> &str {
    let mut index = 0;
    for (offset, c) in text.char_indices() {
        if js_whitespace(c) || c == '_' || c == '-' {
            index = offset + c.len_utf8();
        } else {
            break;
        }
    }
    &text[index..]
}

fn oh_my_pi_match(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("oh") else {
        return false;
    };
    let Some(rest) = skip_separators(rest).strip_prefix("my") else {
        return false;
    };
    skip_separators(rest) == "pi"
}

fn optional_paren_suffix(raw: &str, prefix: &str) -> bool {
    if raw == prefix {
        return true;
    }
    let Some(rest) = raw.strip_prefix(prefix) else {
        return false;
    };
    let chars: Vec<char> = rest.chars().collect();
    let mut index = 0;
    while index < chars.len()
        && (js_whitespace(chars[index]) || chars[index] == '_' || chars[index] == '-')
    {
        index += 1;
    }
    if index >= chars.len() || chars[index] != '(' || chars[chars.len() - 1] != ')' {
        return false;
    }
    !rest[..rest.len() - 1].contains(')')
}

fn word_present(raw: &str, needle: &str) -> bool {
    let word_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
    for (start, _) in raw.match_indices(needle) {
        let before = raw[..start].chars().next_back();
        let after = raw[start + needle.len()..].chars().next();
        if before.is_none_or(|c| !word_char(c)) && after.is_none_or(|c| !word_char(c)) {
            return true;
        }
    }
    false
}

fn lowercase_hex_uuid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return false;
    }
    text.chars().all(|c| c == '-' || c.is_ascii_hexdigit())
}

fn valid_t3_thread_id(text: &str) -> bool {
    let units = utf16_len(text);
    if units == 0 || units > 1024 {
        return false;
    }
    let mut chars = text.chars();
    let first = chars.next().unwrap_or(' ');
    if !(first.is_ascii_alphanumeric()) {
        return false;
    }
    text.chars().all(|c| {
        c.is_ascii_alphanumeric() || c == ':' || c == '%' || c == '_' || c == '.' || c == '-'
    })
}

fn normalize_client_name_inner(value: &Value) -> Result<Option<String>, String> {
    let normalized = normalize_tokscale_client(value)?;
    let raw = match normalized {
        Value::String(s) => s,
        _ => return Ok(None),
    };
    if raw.is_empty() {
        return Ok(None);
    }
    let result: Option<&str> = if raw.contains("claude") {
        Some("claude")
    } else if raw.contains("codex") {
        Some("codex")
    } else if raw.contains("hermes") {
        Some("hermes")
    } else if raw == "goose" {
        Some("goose")
    } else if raw.contains("gemini") {
        Some("gemini")
    } else if raw.contains("cursor") {
        Some("cursor")
    } else if raw.contains("antigravity") {
        Some("antigravity")
    } else if raw == "amp" {
        Some("amp")
    } else if raw.contains("kimi") {
        Some("kimi")
    } else if raw.contains("qwen") {
        Some("qwen")
    } else if raw.contains("grok") {
        Some("grok")
    } else if raw == "droid" {
        Some("droid")
    } else if raw.contains("copilot") {
        Some("copilot")
    } else if raw == "senpi"
        || separated_middle(&raw, "omo", "native")
        || optional_paren_suffix(&raw, "senpi")
    {
        Some("senpi")
    } else if raw == "omp" || oh_my_pi_match(&raw) {
        Some("omp")
    } else if word_present(&raw, "pi") {
        Some("pi")
    } else if raw.contains("zed") {
        Some("zed")
    } else if separated_middle(&raw, "kilo", "code") {
        Some("kilo")
    } else if command_code_match(&raw) {
        Some("commandcode")
    } else if raw.contains("micode") || raw.contains("mimo") {
        Some("mimo")
    } else if raw == "muse" || separated_middle(&raw, "muse", "code") {
        Some("muse")
    } else if raw.contains("zcode") {
        Some("zcode")
    } else if raw.contains("kiro") {
        Some("kiro")
    } else if raw.contains("codebuddy") {
        Some("codebuddy")
    } else if raw.contains("workbuddy") {
        Some("workbuddy")
    } else if raw.contains("proma") {
        Some("proma")
    } else if raw == "catpaw" {
        Some("catpaw")
    } else if raw == "qoder" {
        Some("qoder")
    } else if raw.contains("qodercn") || raw == "qoder-cn" || raw == "qoder cn" {
        Some("qodercn")
    } else if raw.contains("reasonix") {
        Some("reasonix")
    } else if separated_middle(&raw, "cherry", "studio") {
        Some("cherrystudio")
    } else if separated_middle(&raw, "lm", "studio") {
        Some("lmstudio")
    } else if unsloth_match(&raw) {
        Some("unsloth")
    } else if raw.contains("dsh") {
        Some("dsh")
    } else if raw.contains("devin") {
        Some("devin")
    } else if separated_middle(&raw, "prime", "agent") {
        Some("prime-agent")
    } else if separated_middle(&raw, "j", "code") {
        Some("jcode")
    } else if raw == "fx" {
        Some("fx")
    } else if raw == "mistral" || separated_middle(&raw, "mistral", "vibe") {
        Some("mistral")
    } else if raw == "mcode" || separated_middle(&raw, "minimax", "code") {
        Some("mcode")
    } else if separated_middle(&raw, "open", "code") && raw.ends_with("review") {
        Some("opencodereview")
    } else if raw.contains("opencode") {
        Some("opencode")
    } else if raw.contains("openclaw")
        || raw.contains("clawd")
        || raw.contains("moltbot")
        || raw.contains("moldbot")
    {
        Some("openclaw")
    } else {
        None
    };
    if let Some(name) = result {
        return Ok(Some(String::from(name)));
    }
    let mut slug = String::new();
    let mut in_bad = false;
    for c in raw.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            slug.push(c);
            in_bad = false;
        } else if !in_bad {
            slug.push('-');
            in_bad = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(String::from(trimmed)))
    }
}

fn command_code_match(raw: &str) -> bool {
    raw.match_indices("command").any(|(start, _)| {
        let rest = &raw[start + "command".len()..];
        let mut index = 0;
        for c in rest.chars() {
            if js_whitespace(c) || c == '_' || c == '-' {
                index += c.len_utf8();
            } else {
                break;
            }
        }
        rest[index..].starts_with("code")
    })
}

fn unsloth_match(raw: &str) -> bool {
    if raw == "unsloth" {
        return true;
    }
    for suffix in ["studio", "api"] {
        if let Some(middle) = raw
            .strip_prefix("unsloth")
            .and_then(|s| s.strip_suffix(suffix))
            && !middle.is_empty()
            && middle
                .chars()
                .all(|c| js_whitespace(c) || c == '_' || c == '-')
        {
            return true;
        }
    }
    false
}

fn normalize_model_name_inner(value: &Value) -> Option<String> {
    let raw = trim_string(value).to_lowercase();
    if raw.is_empty() { None } else { Some(raw) }
}

fn normalize_model_name_for_client_inner(
    value: &Value,
    client: &Value,
) -> Result<Option<String>, String> {
    let tokscale = crate::history_port::normalize_tokscale_model_name_for_client(
        value.clone(),
        client.clone(),
    )?;
    let normalized = normalize_model_name_inner(&tokscale);
    let Some(name) = normalized else {
        return Ok(None);
    };
    let client_name = normalize_client_name_inner(client)?;
    if client_name.as_deref() != Some(REASONIX_CLIENT) {
        return Ok(Some(name));
    }
    for prefix in ["deepseek/", "deepseek-flash/"] {
        if let Some(rest) = name.strip_prefix(prefix)
            && !rest.is_empty()
        {
            return Ok(Some(String::from(rest)));
        }
    }
    Ok(Some(name))
}

fn normalize_latest_model_inner(value: &Value, client: &Value) -> Result<Option<String>, String> {
    if !matches!(value, Value::String(_)) || utf16_len(value.as_str().unwrap_or_default()) > 256 {
        return Ok(None);
    }
    normalize_model_name_for_client_inner(value, client)
}

fn normalize_provider_name(value: &Value) -> Option<String> {
    let raw = trim_string(value).to_lowercase();
    let mut out = String::new();
    let mut in_bad = false;
    for c in raw.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            out.push(c);
            in_bad = false;
        } else if !in_bad {
            out.push('-');
            in_bad = true;
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn detect_client(obj: &Value) -> Result<Option<String>, String> {
    if !truthy(obj) || type_of(obj) != "object" {
        return Ok(None);
    }
    for key in [
        "client", "clients", "source", "platform", "agent", "tool", "name",
    ] {
        let value = prop(obj, key);
        if truthy(&value) {
            return normalize_client_name_inner(&value);
        }
    }
    Ok(None)
}

fn detect_session_id(obj: &Value) -> Option<String> {
    normalize_session_id(&Value::String(first_string(obj, &SESSION_ID_KEYS)))
}

fn detect_model(obj: &Value, client: &Value) -> Result<Option<String>, String> {
    if !truthy(obj) || type_of(obj) != "object" {
        return Ok(None);
    }
    for key in ["model", "modelName", "model_name", "deployment", "engine"] {
        let value = prop(obj, key);
        if truthy(&value) {
            return normalize_model_name_for_client_inner(&value, client);
        }
    }
    Ok(None)
}

fn token_value(obj: &Value) -> f64 {
    let direct = first_number(obj, &TOKEN_KEYS);
    if direct != 0.0 {
        return direct;
    }
    let mut sum = 0.0;
    for key in TOKEN_COMPONENT_KEYS {
        if has_own(obj, key) {
            sum += as_number(&prop(obj, key), 0.0);
        }
    }
    sum
}

fn has_disjoint_reasoning_inner(client: &Value) -> Result<bool, String> {
    Ok(truthy(&crate::history_port::has_disjoint_reasoning(
        client.clone(),
    )?))
}

fn token_value_for_client(obj: &Value, client: &Value) -> Result<f64, String> {
    let base = token_value(obj);
    if !has_disjoint_reasoning_inner(client)? {
        return Ok(base);
    }
    let direct = first_number(obj, &TOKEN_KEYS);
    Ok(if direct != 0.0 {
        base
    } else {
        base + js_max(0.0, first_number(obj, &REASONING_TOKEN_KEYS))
    })
}

fn output_value_for_client(obj: &Value, client: &Value) -> Result<f64, String> {
    let output = js_max(0.0, first_number(obj, &OUTPUT_TOKEN_KEYS));
    Ok(if has_disjoint_reasoning_inner(client)? {
        output + js_max(0.0, first_number(obj, &REASONING_TOKEN_KEYS))
    } else {
        output
    })
}

fn cost_value(obj: &Value) -> f64 {
    first_number(obj, &COST_KEYS)
}

// ---- projects -----------------------------------------------------------------

fn canonical_project_key_inner(value: &Value) -> Result<String, String> {
    Ok(
        crate::projectkey_port::canonical_project_key(value.clone())?
            .as_str()
            .unwrap_or("")
            .to_string(),
    )
}

fn deterministic_project_label_inner(left: &Value, right: &Value) -> Result<String, String> {
    Ok(
        crate::projectkey_port::deterministic_project_label(left.clone(), right.clone())?
            .as_str()
            .unwrap_or("")
            .to_string(),
    )
}

fn empty_project(label: &Value) -> Value {
    let mut out = Map::new();
    insert_js(
        &mut out,
        String::from("label"),
        Value::String(jssemantics::nfc(jssemantics::js_trim(&string_or_empty(
            label,
        )))),
    );
    insert_js(&mut out, String::from("tokens"), crate::js::number(0.0));
    insert_js(&mut out, String::from("costUsd"), crate::js::number(0.0));
    insert_js(&mut out, String::from("clients"), Value::Object(Map::new()));
    Value::Object(out)
}

fn locale_compare(a: &str, b: &str) -> f64 {
    match jssemantics::utf16_cmp(a, b) {
        Ordering::Less => -1.0,
        Ordering::Equal => 0.0,
        Ordering::Greater => 1.0,
    }
}

fn add_project_models(project: &mut Value, models: &Value, token_limit: &Value) {
    if !truthy(models) || type_of(models) != "object" || matches!(models, Value::Array(_)) {
        return;
    }
    let mut remaining = js_max(0.0, math_round(as_number(token_limit, 0.0)));
    let mut entries = object_entries(models);
    crate::js::sort(&mut entries, |a, b| locale_compare(&a.0, &b.0));
    for (raw_model, value) in entries {
        let Some(model) = normalize_model_name_inner(&Value::String(raw_model)) else {
            continue;
        };
        if remaining <= 0.0 {
            continue;
        }
        let tokens = js_min(remaining, js_max(0.0, math_round(as_number(&value, 0.0))));
        if tokens <= 0.0 {
            continue;
        }
        if !matches!(prop_ref(project, "models"), Some(Value::Object(_))) {
            set_prop(project, "models", Value::Object(Map::new()));
        }
        if let Some(target) = nested_object_mut(project, "models") {
            let current = if truthy(&prop(target, &model)) {
                num_value(&prop(target, &model))
            } else {
                0.0
            };
            set_prop(target, &model, crate::js::number(current + tokens));
        }
        remaining -= tokens;
    }
}

fn add_unpriced_tokens(target: &mut Value, source: &Value, maximum: f64) {
    let raw = if is_nullish(source) {
        undefined()
    } else {
        prop(source, "unpricedTokens")
    };
    let count = js_min(maximum, js_max(0.0, math_round(as_number(&raw, 0.0))));
    if count > 0.0 {
        let current = if truthy(&prop(target, "unpricedTokens")) {
            num_value(&prop(target, "unpricedTokens"))
        } else {
            0.0
        };
        set_prop(target, "unpricedTokens", crate::js::number(current + count));
    }
}

fn unpriced_map_total(map: &Value) -> f64 {
    if !truthy(map) || type_of(map) != "object" || matches!(map, Value::Array(_)) {
        return 0.0;
    }
    object_values(map).iter().fold(0.0f64, |sum, value| {
        sum + js_max(0.0, math_round(as_number(value, 0.0)))
    })
}

fn merge_unpriced_maps(target: &mut Value, source: &Value) -> Result<(), String> {
    for field in ["clientUnpricedTokens", "modelUnpricedTokens"] {
        let existing_map = {
            let existing = prop(target, field);
            if truthy(&existing) {
                existing
            } else {
                Value::Object(Map::new())
            }
        };
        let target_unpriced = if truthy(&prop(target, "unpricedTokens")) {
            num_value(&prop(target, "unpricedTokens"))
        } else {
            0.0
        };
        let mut remaining = js_max(0.0, target_unpriced - unpriced_map_total(&existing_map));
        let source_map = prop(source, field);
        let entries_source = if truthy(&source_map) {
            source_map
        } else {
            Value::Object(Map::new())
        };
        for (raw_key, value) in object_entries(&entries_source) {
            let key = if field == "clientUnpricedTokens" {
                normalize_client_name_inner(&Value::String(raw_key))?
            } else {
                normalize_model_name_inner(&Value::String(raw_key))
            };
            let Some(key) = key else { continue };
            let count = js_min(remaining, js_max(0.0, math_round(as_number(&value, 0.0))));
            if count == 0.0 {
                continue;
            }
            if !truthy(&prop(target, field))
                || !matches!(prop_ref(target, field), Some(Value::Object(_)))
            {
                set_prop(target, field, Value::Object(Map::new()));
            }
            if let Some(map) = nested_object_mut(target, field) {
                let current = if truthy(&prop(map, &key)) {
                    num_value(&prop(map, &key))
                } else {
                    0.0
                };
                set_prop(map, &key, crate::js::number(current + count));
            }
            remaining -= count;
        }
    }

    let existing_client_models = {
        let existing = prop(target, "clientModelUnpricedTokens");
        if truthy(&existing) {
            existing
        } else {
            Value::Object(Map::new())
        }
    };
    let target_unpriced = if truthy(&prop(target, "unpricedTokens")) {
        num_value(&prop(target, "unpricedTokens"))
    } else {
        0.0
    };
    let existing_total = object_values(&existing_client_models)
        .iter()
        .fold(0.0f64, |sum, models| sum + unpriced_map_total(models));
    let mut remaining = js_max(0.0, target_unpriced - existing_total);
    let source_client_models = prop(source, "clientModelUnpricedTokens");
    let source_entries = if truthy(&source_client_models) {
        source_client_models
    } else {
        Value::Object(Map::new())
    };
    for (raw_client, models) in object_entries(&source_entries) {
        let Some(client) = normalize_client_name_inner(&Value::String(raw_client))? else {
            continue;
        };
        let existing_models = prop(&existing_client_models, &client);
        let existing_models = if truthy(&existing_models) {
            existing_models
        } else {
            Value::Object(Map::new())
        };
        let client_unpriced_map = prop(target, "clientUnpricedTokens");
        let mut client_remaining = if has_own(&client_unpriced_map, &client) {
            js_max(
                0.0,
                as_number(&prop(&client_unpriced_map, &client), 0.0)
                    - unpriced_map_total(&existing_models),
            )
        } else {
            remaining
        };
        let model_entries_source = if truthy(&models) {
            models
        } else {
            Value::Object(Map::new())
        };
        for (raw_model, value) in object_entries(&model_entries_source) {
            let Some(model) = normalize_model_name_for_client_inner(
                &Value::String(raw_model),
                &Value::String(client.clone()),
            )?
            else {
                continue;
            };
            let count = js_min(
                js_min(remaining, client_remaining),
                js_max(0.0, math_round(as_number(&value, 0.0))),
            );
            if count == 0.0 {
                continue;
            }
            if !matches!(
                prop_ref(target, "clientModelUnpricedTokens"),
                Some(Value::Object(_))
            ) {
                set_prop(
                    target,
                    "clientModelUnpricedTokens",
                    Value::Object(Map::new()),
                );
            }
            if let Some(clients_map) = nested_object_mut(target, "clientModelUnpricedTokens") {
                if !matches!(prop_ref(clients_map, &client), Some(Value::Object(_))) {
                    set_prop(clients_map, &client, Value::Object(Map::new()));
                }
                if let Some(map) = nested_object_mut(clients_map, &client) {
                    let current = if truthy(&prop(map, &model)) {
                        num_value(&prop(map, &model))
                    } else {
                        0.0
                    };
                    set_prop(map, &model, crate::js::number(current + count));
                }
            }
            remaining -= count;
            client_remaining -= count;
        }
    }
    Ok(())
}

fn add_project_into(projects: &mut Value, raw_key: &str, source: &Value) -> Result<(), String> {
    if !truthy(source) || type_of(source) != "object" {
        return Ok(());
    }
    let source_label = prop(source, "label");
    let label_seed = if truthy(&source_label) {
        source_label
    } else if truthy(&Value::String(raw_key.to_string())) {
        Value::String(raw_key.to_string())
    } else {
        Value::String(String::new())
    };
    let label = jssemantics::nfc(jssemantics::js_trim(&string_or_empty(&label_seed)));
    let key_seed = if !label.is_empty() {
        Value::String(label.clone())
    } else {
        Value::String(raw_key.to_string())
    };
    let key = canonical_project_key_inner(&key_seed)?;
    if key.is_empty() {
        return Ok(());
    }
    if !has_own(projects, &key) {
        set_prop(projects, &key, empty_project(&key_seed));
    }
    let target_label_seed = if !label.is_empty() {
        Value::String(label.clone())
    } else {
        Value::String(raw_key.to_string())
    };
    let tokens_raw = {
        let tokens = prop(source, "tokens");
        if is_nullish(&tokens) {
            prop(source, "totalTokens")
        } else {
            tokens
        }
    };
    let tokens = js_max(0.0, math_round(as_number(&tokens_raw, 0.0)));
    let cost_raw = {
        let cost = prop(source, "costUsd");
        if is_nullish(&cost) {
            prop(source, "cost")
        } else {
            cost
        }
    };
    if let Some(target) = nested_object_mut(projects, &key) {
        let existing_label = prop(target, "label");
        let chosen = deterministic_project_label_inner(&existing_label, &target_label_seed)?;
        set_prop(target, "label", Value::String(chosen));
        add_numeric_field(target, "tokens", tokens);
        add_numeric_field(target, "costUsd", as_number(&cost_raw, 0.0));
        add_unpriced_tokens(target, source, tokens);
        add_project_models(target, &prop(source, "models"), &crate::js::number(tokens));
        let clients_source = prop(source, "clients");
        let clients_entries = if truthy(&clients_source) {
            clients_source
        } else {
            Value::Object(Map::new())
        };
        for (client, tokens_value) in object_entries(&clients_entries) {
            let Some(client_key) = normalize_client_name_inner(&Value::String(client))? else {
                continue;
            };
            if !matches!(prop_ref(target, "clients"), Some(Value::Object(_))) {
                set_prop(target, "clients", Value::Object(Map::new()));
            }
            if let Some(clients) = nested_object_mut(target, "clients") {
                let current = if has_own(clients, &client_key) {
                    num_value(&prop(clients, &client_key))
                } else {
                    0.0
                };
                let addition = js_max(0.0, math_round(as_number(&tokens_value, 0.0)));
                set_prop(clients, &client_key, crate::js::number(current + addition));
            }
        }
    }
    Ok(())
}

fn normalize_projects(value: &Value) -> Result<Value, String> {
    let mut projects = Value::Object(Map::new());
    if !truthy(value) || type_of(value) != "object" {
        return Ok(projects);
    }
    for (key, project) in object_entries(value) {
        add_project_into(&mut projects, &key, &project)?;
    }
    Ok(projects)
}

fn is_reasonix_synthetic(session: &Value, key: &Value) -> Result<bool, String> {
    Ok(truthy(
        &crate::reasonixsessionguard_port::is_reasonix_synthetic_session(
            session.clone(),
            key.clone(),
        )?,
    ))
}

fn project_rollup_from_sessions_inner(sessions: &Value) -> Result<Value, String> {
    let mut projects = Value::Object(Map::new());
    let source = if truthy(sessions) {
        sessions.clone()
    } else {
        Value::Object(Map::new())
    };
    for session in object_values(&source) {
        if is_reasonix_synthetic(&session, &undefined())? {
            continue;
        }
        let label_raw = if is_nullish(&session) {
            undefined()
        } else {
            prop(&session, "projectLabel")
        };
        let label = jssemantics::nfc(jssemantics::js_trim(&string_or_empty(&label_raw)));
        let key = canonical_project_key_inner(&Value::String(label.clone()))?;
        if key.is_empty() {
            continue;
        }
        if !has_own(&projects, &key) {
            set_prop(
                &mut projects,
                &key,
                empty_project(&Value::String(label.clone())),
            );
        }
        let tokens = js_max(
            0.0,
            math_round(as_number(&prop(&session, "totalTokens"), 0.0)),
        );
        if let Some(project) = nested_object_mut(&mut projects, &key) {
            let existing_label = prop(project, "label");
            let chosen =
                deterministic_project_label_inner(&existing_label, &Value::String(label.clone()))?;
            set_prop(project, "label", Value::String(chosen));
            add_numeric_field(project, "tokens", tokens);
            add_numeric_field(
                project,
                "costUsd",
                as_number(&prop(&session, "costUsd"), 0.0),
            );
            add_unpriced_tokens(project, &session, tokens);
            add_project_models(
                project,
                &prop(&session, "models"),
                &crate::js::number(tokens),
            );
            if let Some(client) = normalize_client_name_inner(&prop(&session, "client"))?
                && tokens > 0.0
            {
                if !matches!(prop_ref(project, "clients"), Some(Value::Object(_))) {
                    set_prop(project, "clients", Value::Object(Map::new()));
                }
                if let Some(clients) = nested_object_mut(project, "clients") {
                    let current = if has_own(clients, &client) {
                        num_value(&prop(clients, &client))
                    } else {
                        0.0
                    };
                    set_prop(clients, &client, crate::js::number(current + tokens));
                }
            }
        }
    }
    Ok(projects)
}

fn apply_project_rollups_inner(summary: &Value) -> Result<Value, String> {
    if !truthy(summary) || type_of(summary) != "object" {
        return Ok(summary.clone());
    }
    let mut result = summary.clone();
    for period_name in PERIODS {
        let periods = prop(&result, "periods");
        let in_periods = if is_nullish(&periods) {
            undefined()
        } else {
            prop(&periods, period_name)
        };
        let direct = prop(&result, period_name);
        let period = if truthy(&in_periods) {
            in_periods
        } else {
            direct
        };
        if !truthy(&period) || type_of(&period) != "object" {
            continue;
        }
        let rollup = project_rollup_from_sessions_inner(&prop(&period, "sessions"))?;
        if let Some(mut_period) = if has_own(&result, period_name) {
            nested_object_mut(&mut result, period_name)
        } else {
            None
        } {
            set_prop(mut_period, "projects", rollup);
        } else if let Some(periods_mut) = nested_object_mut(&mut result, "periods")
            && let Some(mut_period) = nested_object_mut(periods_mut, period_name)
        {
            set_prop(mut_period, "projects", rollup);
        }
    }
    let native_ranges = prop(&result, "nativeRanges");
    let native_entries = if truthy(&native_ranges) {
        native_ranges
    } else {
        Value::Object(Map::new())
    };
    for (range_key, period) in object_entries(&native_entries) {
        if truthy(&period) && type_of(&period) == "object" {
            let rollup = project_rollup_from_sessions_inner(&prop(&period, "sessions"))?;
            if let Some(ranges) = nested_object_mut(&mut result, "nativeRanges")
                && let Some(target) = nested_object_mut(ranges, &range_key)
            {
                set_prop(target, "projects", rollup);
            }
        }
    }
    Ok(result)
}

// ---- small record normalizers ---------------------------------------------------

fn normalize_tracked_clients(value: &Value) -> Result<Vec<String>, String> {
    let values: Vec<Value> = if let Value::Array(items) = value {
        items.clone()
    } else {
        let raw = if is_nullish(value) {
            String::new()
        } else {
            jssemantics::string_convert(value)
        };
        raw.split(',')
            .map(|s| Value::String(String::from(s)))
            .collect()
    };
    let mut out: Vec<String> = vec![];
    for value in values {
        if let Some(client) = normalize_client_name_inner(&value)?
            && !out.contains(&client)
        {
            out.push(client);
        }
    }
    Ok(out)
}

fn normalize_client_status(value: &Value) -> Result<Value, String> {
    let mut out = Map::new();
    if !truthy(value) || type_of(value) != "object" {
        return Ok(Value::Object(out));
    }
    for (client, state) in object_entries(value) {
        if let Some(name) = normalize_client_name_inner(&Value::String(client))?
            && matches!(
                state.as_str(),
                Some("active") | Some("waiting") | Some("missing")
            )
        {
            insert_js(&mut out, name, state);
        }
    }
    Ok(Value::Object(out))
}

fn normalize_wsl_status(value: &Value) -> Result<Value, String> {
    if !truthy(value) || type_of(value) != "object" {
        return Ok(Value::Null);
    }
    let state = prop(value, "state");
    if !matches!(
        state.as_str(),
        Some("active")
            | Some("no-data")
            | Some("not-running")
            | Some("not-installed")
            | Some("disabled")
    ) {
        return Ok(Value::Null);
    }
    let ids = |input: &Value| -> Result<Vec<Value>, String> {
        let mut out = vec![];
        if let Value::Array(items) = input {
            for item in items {
                if let Some(client) = normalize_client_name_inner(item)? {
                    out.push(Value::String(client));
                }
            }
        }
        Ok(out)
    };
    let mut out = Map::new();
    insert_js(&mut out, String::from("state"), state);
    insert_js(
        &mut out,
        String::from("detected"),
        Value::Array(ids(&prop(value, "detected"))?),
    );
    insert_js(
        &mut out,
        String::from("withData"),
        Value::Array(ids(&prop(value, "withData"))?),
    );
    Ok(Value::Object(out))
}

fn normalize_period_windows(value: &Value) -> Value {
    if !truthy(value) || type_of(value) != "object" {
        return Value::Null;
    }
    let mut result = Map::new();
    for period_name in WINDOW_PERIODS {
        let window = prop(value, period_name);
        if !truthy(&window) || type_of(&window) != "object" {
            continue;
        }
        let ends_at = normalize_iso_timestamp(&prop(&window, "endsAt"));
        if ends_at.is_empty() {
            continue;
        }
        let mut target = Map::new();
        insert_js(&mut target, String::from("endsAt"), Value::String(ends_at));
        if truthy(&prop(&window, "key")) {
            insert_js(
                &mut target,
                String::from("key"),
                Value::String(jssemantics::string_convert(&prop(&window, "key"))),
            );
        }
        insert_js(
            &mut result,
            String::from(period_name),
            Value::Object(target),
        );
    }
    if result.is_empty() {
        return Value::Null;
    }
    let timezone_raw = prop(value, "timeZone");
    let timezone_text = if truthy(&timezone_raw) {
        jssemantics::string_convert(&timezone_raw)
    } else {
        String::new()
    };
    let timezone = utf16_slice(jssemantics::js_trim(&timezone_text), 0, 128);
    if !timezone.is_empty() && jiff::tz::TimeZone::get(&timezone).is_ok() {
        insert_js(
            &mut result,
            String::from("timeZone"),
            Value::String(timezone),
        );
    }
    Value::Object(result)
}

fn normalize_period_omission_counts(value: &Value) -> Value {
    if !truthy(value) || type_of(value) != "object" {
        return Value::Null;
    }
    let mut out = Map::new();
    for period_name in ["today", "month"] {
        let count = js_max(0.0, math_round(as_number(&prop(value, period_name), 0.0)));
        if count > 0.0 {
            insert_js(
                &mut out,
                String::from(period_name),
                crate::js::number(count),
            );
        }
    }
    if out.is_empty() {
        Value::Null
    } else {
        Value::Object(out)
    }
}

fn normalize_device_os_version(value: &Value) -> String {
    utf16_slice(jssemantics::js_trim(&string_or_empty(value)), 0, 128)
}

fn normalize_device_os_name(value: &Value) -> String {
    utf16_slice(jssemantics::js_trim(&string_or_empty(value)), 0, 64)
}

// ---- periods and sessions -------------------------------------------------------

fn empty_period_inner() -> Value {
    let mut capabilities = Map::new();
    insert_js(
        &mut capabilities,
        String::from("tokenComponents"),
        Value::Bool(true),
    );
    insert_js(
        &mut capabilities,
        String::from("throughput"),
        Value::Bool(true),
    );
    let mut out = Map::new();
    let entries: Vec<(&str, Value)> = vec![
        ("capabilities", Value::Object(capabilities)),
        ("totalTokens", crate::js::number(0.0)),
        ("costUsd", crate::js::number(0.0)),
        ("cacheReadTokens", crate::js::number(0.0)),
        ("cacheWriteTokens", crate::js::number(0.0)),
        ("outputTokens", crate::js::number(0.0)),
        ("unclassifiedTokens", crate::js::number(0.0)),
        ("timedTokens", crate::js::number(0.0)),
        ("timedOutputTokens", crate::js::number(0.0)),
        ("timedDurationMs", crate::js::number(0.0)),
        ("modelThroughput", Value::Object(Map::new())),
        ("clients", Value::Object(Map::new())),
        ("clientCosts", Value::Object(Map::new())),
        ("clientCacheReads", Value::Object(Map::new())),
        ("clientCacheWrites", Value::Object(Map::new())),
        ("clientOutputs", Value::Object(Map::new())),
        ("clientUnclassifiedTokens", Value::Object(Map::new())),
        ("models", Value::Object(Map::new())),
        ("modelCosts", Value::Object(Map::new())),
        ("modelCacheReads", Value::Object(Map::new())),
        ("modelCacheWrites", Value::Object(Map::new())),
        ("modelOutputs", Value::Object(Map::new())),
        ("modelUnclassifiedTokens", Value::Object(Map::new())),
        ("clientModels", Value::Object(Map::new())),
        ("clientModelCosts", Value::Object(Map::new())),
        ("projects", Value::Object(Map::new())),
        ("sessions", Value::Object(Map::new())),
    ];
    for (key, value) in entries {
        insert_js(&mut out, String::from(key), value);
    }
    Value::Object(out)
}

fn empty_session(client: &str, id: &str) -> Value {
    let mut out = Map::new();
    let entries: Vec<(&str, Value)> = vec![
        ("client", Value::String(String::from(client))),
        ("sessionId", Value::String(String::from(id))),
        ("totalTokens", crate::js::number(0.0)),
        ("costUsd", crate::js::number(0.0)),
        ("messageCount", crate::js::number(0.0)),
        ("inputTokens", crate::js::number(0.0)),
        ("outputTokens", crate::js::number(0.0)),
        ("cacheReadTokens", crate::js::number(0.0)),
        ("cacheWriteTokens", crate::js::number(0.0)),
        ("reasoningTokens", crate::js::number(0.0)),
        ("timedOutputTokens", crate::js::number(0.0)),
        ("timedDurationMs", crate::js::number(0.0)),
        ("startedAt", Value::String(String::new())),
        ("lastUsedAt", Value::String(String::new())),
        ("contextTokens", crate::js::number(0.0)),
        ("contextWindow", crate::js::number(0.0)),
        ("projectId", Value::String(String::new())),
        ("projectLabel", Value::String(String::new())),
        ("title", Value::String(String::new())),
        ("sessionKind", Value::String(String::new())),
        ("models", Value::Object(Map::new())),
        ("modelCosts", Value::Object(Map::new())),
        ("providers", Value::Object(Map::new())),
    ];
    for (key, value) in entries {
        insert_js(&mut out, String::from(key), value);
    }
    Value::Object(out)
}

fn normalize_prompt_cache(input: &Value) -> Value {
    let observed_raw = if is_nullish(input) {
        undefined()
    } else {
        prop(input, "observedAt")
    };
    let observed_at = normalize_iso_timestamp(&observed_raw);
    let ttl = if is_nullish(input) {
        undefined()
    } else {
        prop(input, "ttlSeconds")
    };
    let valid_ttl = [300.0, 1800.0, 3600.0]
        .iter()
        .any(|n| strict_eq(&ttl, &crate::js::number(*n)));
    if !observed_at.is_empty() && valid_ttl {
        let mut out = Map::new();
        insert_js(
            &mut out,
            String::from("observedAt"),
            Value::String(observed_at),
        );
        insert_js(&mut out, String::from("ttlSeconds"), ttl);
        Value::Object(out)
    } else {
        Value::Null
    }
}

fn is_safe_integer_value(value: &Value) -> bool {
    is_number_wire(value)
        && jssemantics::as_number(value).is_some_and(|n| {
            n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0
        })
}

fn truthy_number_or_zero(value: &Value) -> f64 {
    if truthy(value) { num_value(value) } else { 0.0 }
}

fn component_zero_row() -> Value {
    let mut out = Map::new();
    for key in MODEL_COMPONENT_KEYS {
        insert_js(&mut out, String::from(key), crate::js::number(0.0));
    }
    Value::Object(out)
}

fn normalize_session_model_components(
    input: &Value,
    session: &Value,
    normalize_model: &dyn Fn(&str) -> Result<Option<String>, String>,
) -> Result<Option<Value>, String> {
    if !truthy(input) || type_of(input) != "object" || matches!(input, Value::Array(_)) {
        return Ok(None);
    }
    let mut result = Value::Object(Map::new());
    for (raw_model, row) in object_entries(input) {
        let Some(model) = normalize_model(&raw_model)? else {
            return Ok(None);
        };
        if !truthy(&row) || type_of(&row) != "object" {
            return Ok(None);
        }
        for key in MODEL_COMPONENT_KEYS {
            let value = prop(&row, key);
            if !is_safe_integer_value(&value) || num_value(&value) < 0.0 {
                return Ok(None);
            }
        }
        let component_sum = SESSION_MODEL_COMPONENT_FIELDS
            .iter()
            .fold(0.0f64, |sum, key| sum + num_value(&prop(&row, key)));
        if component_sum > num_value(&prop(&row, "totalTokens")) {
            return Ok(None);
        }
        if !matches!(prop_ref(&result, &model), Some(Value::Object(_))) {
            set_prop(&mut result, &model, component_zero_row());
        }
        if let Some(target) = nested_object_mut(&mut result, &model) {
            for key in MODEL_COMPONENT_KEYS {
                let next = num_value(&prop(target, key)) + num_value(&prop(&row, key));
                set_prop(target, key, crate::js::number(next));
            }
        }
    }
    for (model, row) in object_entries(&result) {
        for key in MODEL_COMPONENT_KEYS {
            if !is_safe_integer_value(&prop(&row, key)) {
                return Ok(None);
            }
        }
        let session_model_tokens = truthy_number_or_zero(&prop(&prop(session, "models"), &model));
        if num_value(&prop(&row, "totalTokens")) > session_model_tokens {
            return Ok(None);
        }
    }
    let total_tokens: f64 = object_values(&result).iter().fold(0.0f64, |sum, row| {
        sum + num_value(&prop(row, "totalTokens"))
    });
    if total_tokens > num_value(&prop(session, "totalTokens")) {
        return Ok(None);
    }
    for field in SESSION_MODEL_COMPONENT_FIELDS {
        let total: f64 = object_values(&result)
            .iter()
            .fold(0.0f64, |sum, row| sum + num_value(&prop(row, field)));
        if total > num_value(&prop(session, field)) {
            return Ok(None);
        }
    }
    if object_keys(&result).is_empty() {
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

fn merge_session_model_components(target: &mut Value, source: &Value) {
    let components = prop(source, "modelTokenComponents");
    if !truthy(&components) {
        return;
    }
    if !matches!(
        prop_ref(target, "modelTokenComponents"),
        Some(Value::Object(_))
    ) {
        set_prop(target, "modelTokenComponents", Value::Object(Map::new()));
    }
    let entries = object_entries(&components);
    if let Some(target_components) = nested_object_mut(target, "modelTokenComponents") {
        for (model, row) in entries {
            if !matches!(prop_ref(target_components, &model), Some(Value::Object(_))) {
                set_prop(target_components, &model, component_zero_row());
            }
            if let Some(next) = nested_object_mut(target_components, &model) {
                for key in MODEL_COMPONENT_KEYS {
                    let sum = num_value(&prop(next, key)) + num_value(&prop(&row, key));
                    set_prop(next, key, crate::js::number(sum));
                }
            }
        }
    }
}

fn session_token_components(input: &Value) -> Value {
    let mut out = Map::new();
    let values: Vec<(&str, f64)> = vec![
        (
            "inputTokens",
            js_max(0.0, math_round(first_number(input, &INPUT_TOKEN_KEYS))),
        ),
        (
            "outputTokens",
            js_max(0.0, math_round(first_number(input, &OUTPUT_TOKEN_KEYS))),
        ),
        (
            "cacheReadTokens",
            js_max(0.0, math_round(first_number(input, &CACHE_READ_TOKEN_KEYS))),
        ),
        (
            "cacheWriteTokens",
            js_max(
                0.0,
                math_round(first_number(input, &CACHE_WRITE_TOKEN_KEYS)),
            ),
        ),
        (
            "reasoningTokens",
            js_max(0.0, math_round(first_number(input, &REASONING_TOKEN_KEYS))),
        ),
    ];
    for (key, value) in values {
        insert_js(&mut out, String::from(key), crate::js::number(value));
    }
    Value::Object(out)
}

fn apply_native_session_id(target: &mut Value, source: &Value) {
    let native = prop(source, "nativeSessionId");
    let id =
        if prop(source, "client").as_str() == Some("codex") && matches!(native, Value::String(_)) {
            let text = native.as_str().unwrap_or_default();
            if lowercase_hex_uuid(text) {
                text.to_lowercase()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
    if id.is_empty() || hidden(target, HIDDEN_NATIVE_CONFLICT) {
        return;
    }
    let existing = prop(target, "nativeSessionId");
    if truthy(&existing) && !strict_eq(&existing, &Value::String(id.clone())) {
        delete_prop(target, "nativeSessionId");
        mark_hidden(target, HIDDEN_NATIVE_CONFLICT);
    } else {
        set_prop(target, "nativeSessionId", Value::String(id));
    }
}

fn apply_t3_thread_id(target: &mut Value, source: &Value) {
    let raw = prop(source, "t3ThreadId");
    let id = if let Value::String(text) = &raw {
        if valid_t3_thread_id(text) {
            text.clone()
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    if id.is_empty() || hidden(target, HIDDEN_T3_CONFLICT) {
        return;
    }
    let existing = prop(target, "t3ThreadId");
    if truthy(&existing) && !strict_eq(&existing, &Value::String(id.clone())) {
        delete_prop(target, "t3ThreadId");
        mark_hidden(target, HIDDEN_T3_CONFLICT);
    } else {
        set_prop(target, "t3ThreadId", Value::String(id));
    }
}

fn nullish_or(first: Value, second: Value) -> Value {
    if is_nullish(&first) { second } else { first }
}

fn truthy_or(first: Value, second: Value) -> Value {
    if truthy(&first) { first } else { second }
}

fn apply_parent_link(target: &mut Value, source: &Value) -> Result<(), String> {
    let parent_raw = nullish_or(prop(source, "parentClient"), prop(source, "parent_client"));
    let normalized_parent = normalize_client_name_inner(&parent_raw)?;
    let parent_client = if let Some(name) = normalized_parent {
        name
    } else {
        string_or_empty(&prop(target, "client"))
    };
    let parent_session_raw = nullish_or(
        prop(source, "parentSessionId"),
        prop(source, "parent_session_id"),
    );
    let Some(parent_session_id) = normalize_parent_session_id(
        &parent_session_raw,
        &string_or_empty(&prop(target, "sessionId")),
        &parent_client,
        &string_or_empty(&prop(target, "client")),
    ) else {
        return Ok(());
    };
    set_prop(target, "parentSessionId", Value::String(parent_session_id));
    if strict_eq(&prop(source, "t3ParentLink"), &Value::Bool(true)) {
        set_prop(target, "t3ParentLink", Value::Bool(true));
    } else {
        delete_prop(target, "t3ParentLink");
    }
    if parent_client != string_or_empty(&prop(target, "client")) {
        set_prop(target, "parentClient", Value::String(parent_client));
    } else {
        delete_prop(target, "parentClient");
    }
    Ok(())
}

fn dependency_now(now: &Value) -> Option<Value> {
    if is_undefined(now) {
        Some(crate::js::number(pinned::now_ms()))
    } else {
        Some(now.clone())
    }
}

fn session_activity_client(value: &Value) -> Result<bool, String> {
    Ok(truthy(
        &crate::sessionactivityproviders_port::is_session_activity_client(value.clone())?,
    ))
}

fn reasoning_effort_client(value: &Value) -> Result<bool, String> {
    Ok(truthy(
        &crate::sessionlive_port::is_session_reasoning_effort_client(value.clone())?,
    ))
}

fn normalize_reasoning_effort_inner(value: &Value) -> Result<Value, String> {
    crate::sessionlive_port::normalize_reasoning_effort(value.clone())
}

fn merge_session(target: &mut Value, source: &Value, now: &Value) -> Result<(), String> {
    merge_session_model_components(target, source);
    let source_tokens = js_max(
        0.0,
        math_round(as_number(&prop(source, "totalTokens"), 0.0)),
    );
    add_numeric_field(target, "totalTokens", source_tokens);
    add_numeric_field(target, "costUsd", as_number(&prop(source, "costUsd"), 0.0));
    add_unpriced_tokens(target, source, source_tokens);
    for (key, source_key) in [
        ("messageCount", "messageCount"),
        ("inputTokens", "inputTokens"),
        ("outputTokens", "outputTokens"),
        ("cacheReadTokens", "cacheReadTokens"),
        ("cacheWriteTokens", "cacheWriteTokens"),
        ("reasoningTokens", "reasoningTokens"),
        ("timedOutputTokens", "timedOutputTokens"),
        ("timedDurationMs", "timedDurationMs"),
    ] {
        let amount = js_max(0.0, math_round(as_number(&prop(source, source_key), 0.0)));
        add_numeric_field(target, key, amount);
    }
    let source_started = timestamp_ms(&prop(source, "startedAt"));
    let target_started = timestamp_ms(&prop(target, "startedAt"));
    if source_started != 0.0 && (target_started == 0.0 || source_started < target_started) {
        set_prop(
            target,
            "startedAt",
            Value::String(iso_from_ms(source_started as i64)),
        );
    }
    let source_last_used = timestamp_ms(&prop(source, "lastUsedAt"));
    let target_last_used = timestamp_ms(&prop(target, "lastUsedAt"));
    if source_last_used != 0.0 && source_last_used > target_last_used {
        set_prop(
            target,
            "lastUsedAt",
            Value::String(iso_from_ms(source_last_used as i64)),
        );
    }
    if has_own(source, "promptCache") && source_last_used >= target_last_used {
        let cache = normalize_prompt_cache(&prop(source, "promptCache"));
        set_prop(target, "promptCache", cache);
    }
    if reasoning_effort_client(&prop(source, "client"))? && source_last_used >= target_last_used {
        if source_last_used > target_last_used || !has_own(target, "reasoningEffort") {
            if has_own(source, "reasoningEffort") || has_own(target, "reasoningEffort") {
                let effort = normalize_reasoning_effort_inner(&prop(source, "reasoningEffort"))?;
                set_prop(target, "reasoningEffort", effort);
            }
        } else if has_own(source, "reasoningEffort")
            && !strict_eq(
                &prop(target, "reasoningEffort"),
                &prop(source, "reasoningEffort"),
            )
        {
            set_prop(target, "reasoningEffort", Value::Null);
        }
    }
    if source_last_used >= target_last_used {
        if source_last_used > target_last_used || !has_own(target, "latestModel") {
            if has_own(source, "latestModel") || has_own(target, "latestModel") {
                let latest = prop(source, "latestModel");
                set_prop(
                    target,
                    "latestModel",
                    if is_nullish(&latest) {
                        Value::Null
                    } else {
                        latest
                    },
                );
            }
        } else if has_own(source, "latestModel")
            && !strict_eq(&prop(target, "latestModel"), &prop(source, "latestModel"))
        {
            set_prop(target, "latestModel", Value::Null);
        }
    }
    let source_project_id = string_or_empty(&prop(source, "projectId"));
    if !truthy(&prop(target, "projectId")) && !source_project_id.is_empty() {
        set_prop(target, "projectId", Value::String(source_project_id));
        set_prop(
            target,
            "projectLabel",
            Value::String(string_or_empty(&prop(source, "projectLabel"))),
        );
    } else if strict_eq(
        &prop(target, "projectId"),
        &Value::String(source_project_id.clone()),
    ) && !truthy(&prop(target, "projectLabel"))
        && truthy(&prop(source, "projectLabel"))
    {
        set_prop(
            target,
            "projectLabel",
            Value::String(jssemantics::string_convert(&prop(source, "projectLabel"))),
        );
    }
    let source_context_window = js_max(
        0.0,
        math_round(as_number(&prop(source, "contextWindow"), 0.0)),
    );
    if source_context_window > 0.0 {
        let target_context_window = js_max(
            0.0,
            math_round(as_number(&prop(target, "contextWindow"), 0.0)),
        );
        if target_context_window <= 0.0 || source_last_used >= target_last_used {
            set_prop(
                target,
                "contextWindow",
                crate::js::number(source_context_window),
            );
            let tokens = js_max(
                0.0,
                math_round(as_number(&prop(source, "contextTokens"), 0.0)),
            );
            set_prop(target, "contextTokens", crate::js::number(tokens));
        }
    }
    if has_own(source, "turnEnded") {
        let source_ended = strict_eq(&prop(source, "turnEnded"), &Value::Bool(true));
        if source_last_used > target_last_used {
            set_prop(target, "turnEnded", Value::Bool(source_ended));
        } else if source_ended && source_last_used == target_last_used {
            set_prop(target, "turnEnded", Value::Bool(true));
        }
    }
    if prop(source, "client").as_str() == Some("codex")
        && matches!(prop(source, "waitingForInput"), Value::Bool(_))
    {
        let waiting = prop(source, "waitingForInput");
        if source_last_used > target_last_used
            || (source_last_used == target_last_used
                && (!strict_eq(&prop(target, "waitingForInput"), &Value::Bool(false))
                    || strict_eq(&waiting, &Value::Bool(false))))
        {
            set_prop(target, "waitingForInput", waiting);
        }
    }
    if session_activity_client(&prop(source, "client"))? {
        let reading =
            crate::sessionlive_port::normalize_live_activity(prop(source, "liveActivity"))?;
        if truthy(&reading) {
            let replace = crate::sessionlive_port::can_replace_live_activity(
                prop(target, "liveActivity"),
                reading.clone(),
                dependency_now(now),
            )?;
            if truthy(&replace) {
                set_prop(target, "liveActivity", reading);
            }
        }
    }
    if !truthy(&prop(target, "title")) && truthy(&prop(source, "title")) {
        let title = normalize_session_title(&prop(source, "title"));
        set_prop(target, "title", Value::String(title));
    }
    if !truthy(&prop(target, "sessionKind")) && truthy(&prop(source, "sessionKind")) {
        let kind = normalize_session_kind(&prop(source, "sessionKind"));
        set_prop(target, "sessionKind", Value::String(kind));
    }
    apply_native_session_id(target, source);
    apply_t3_thread_id(target, source);
    if !truthy(&prop(target, "parentSessionId")) && truthy(&prop(source, "parentSessionId")) {
        apply_parent_link(target, source)?;
    }
    if prop(source, "usageSource").as_str() == Some("codex-dots-local") {
        set_prop(
            target,
            "usageSource",
            Value::String(String::from("codex-dots-local")),
        );
        set_prop(
            target,
            "usageCoverage",
            Value::String(String::from("observed-only")),
        );
    }
    let models = prop(source, "models");
    let model_entries = if truthy(&models) {
        models
    } else {
        Value::Object(Map::new())
    };
    for (model, tokens) in object_entries(&model_entries) {
        if let Some(key) =
            normalize_model_name_for_client_inner(&Value::String(model), &prop(target, "client"))?
            && let Some(models_target) = nested_object_mut(target, "models")
        {
            let current = truthy_number_or_zero(&prop(models_target, &key));
            let amount = js_max(0.0, math_round(as_number(&tokens, 0.0)));
            set_prop(models_target, &key, crate::js::number(current + amount));
        }
    }
    let costs = prop(source, "modelCosts");
    let cost_entries = if truthy(&costs) {
        costs
    } else {
        Value::Object(Map::new())
    };
    for (model, cost) in object_entries(&cost_entries) {
        if let Some(key) =
            normalize_model_name_for_client_inner(&Value::String(model), &prop(target, "client"))?
            && let Some(costs_target) = nested_object_mut(target, "modelCosts")
        {
            let current = truthy_number_or_zero(&prop(costs_target, &key));
            set_prop(
                costs_target,
                &key,
                crate::js::number(current + as_number(&cost, 0.0)),
            );
        }
    }
    let providers = prop(source, "providers");
    let provider_entries = if truthy(&providers) {
        providers
    } else {
        Value::Object(Map::new())
    };
    for (provider, tokens) in object_entries(&provider_entries) {
        if let Some(key) = normalize_provider_name(&Value::String(provider))
            && let Some(providers_target) = nested_object_mut(target, "providers")
        {
            let current = truthy_number_or_zero(&prop(providers_target, &key));
            let amount = js_max(0.0, math_round(as_number(&tokens, 0.0)));
            set_prop(providers_target, &key, crate::js::number(current + amount));
        }
    }
    let source_archived = strict_eq(&prop(source, "archived"), &Value::Bool(true))
        || strict_eq(&prop(source, "deleted"), &Value::Bool(true))
        || strict_eq(&prop(source, "sourceDeleted"), &Value::Bool(true));
    if !source_archived {
        mark_hidden(target, HIDDEN_LIVE_SOURCE);
        delete_prop(target, "archived");
    } else if !hidden(target, HIDDEN_LIVE_SOURCE) {
        set_prop(target, "archived", Value::Bool(true));
    }
    Ok(())
}

fn session_key(client: &Value, session_id: &Value) -> String {
    format!(
        "{}:{}",
        jssemantics::string_convert(client),
        jssemantics::string_convert(session_id)
    )
}

fn add_session(period: &mut Value, session: &Value, now: &Value) -> Result<(), String> {
    let client = if is_nullish(session) {
        undefined()
    } else {
        prop(session, "client")
    };
    let session_id = if is_nullish(session) {
        undefined()
    } else {
        prop(session, "sessionId")
    };
    if !truthy(&client) || !truthy(&session_id) || is_reasonix_synthetic(session, &undefined())? {
        return Ok(());
    }
    let key = session_key(&client, &session_id);
    if is_reasonix_synthetic(session, &Value::String(key.clone()))? {
        return Ok(());
    }
    if !matches!(prop_ref(period, "sessions"), Some(Value::Object(_))) {
        set_prop(period, "sessions", Value::Object(Map::new()));
    }
    if let Some(sessions) = nested_object_mut(period, "sessions") {
        if !truthy(&prop(sessions, &key)) {
            let empty = empty_session(&string_or_empty(&client), &string_or_empty(&session_id));
            set_prop(sessions, &key, empty);
        }
        if let Some(target) = nested_object_mut(sessions, &key) {
            merge_session(target, session, now)?;
        }
    }
    Ok(())
}

fn normalize_timed_output_tokens(value: &Value, output_tokens: f64, duration_ms: f64) -> f64 {
    if duration_ms > 0.0 {
        js_min(
            output_tokens,
            js_max(0.0, math_round(as_number(value, 0.0))),
        )
    } else {
        0.0
    }
}

fn entry_throughput(row: &Value, output: f64, client: &Value) -> Result<Value, String> {
    let performance_raw = if is_nullish(row) {
        undefined()
    } else {
        prop(row, "performance")
    };
    let performance = if truthy(&performance_raw) && type_of(&performance_raw) == "object" {
        performance_raw
    } else {
        Value::Null
    };
    let timed_duration_ms = js_max(
        0.0,
        math_round(first_number(&performance, &TIMED_DURATION_KEYS)),
    );
    let timed_output = first_present(&performance, &["timedOutputTokens", "timed_output_tokens"]);
    let mut out = Map::new();
    if is_undefined(&timed_output) {
        insert_js(
            &mut out,
            String::from("timedOutputTokens"),
            crate::js::number(if timed_duration_ms > 0.0 { output } else { 0.0 }),
        );
        insert_js(
            &mut out,
            String::from("timedDurationMs"),
            crate::js::number(timed_duration_ms),
        );
        return Ok(Value::Object(out));
    }
    let reasoning = if has_disjoint_reasoning_inner(client)? {
        js_max(
            0.0,
            math_round(as_number(
                &first_present(
                    &performance,
                    &["timedReasoningTokens", "timed_reasoning_tokens"],
                ),
                0.0,
            )),
        )
    } else {
        0.0
    };
    let timed = normalize_timed_output_tokens(
        &crate::js::number(js_max(0.0, math_round(as_number(&timed_output, 0.0))) + reasoning),
        output,
        timed_duration_ms,
    );
    insert_js(
        &mut out,
        String::from("timedOutputTokens"),
        crate::js::number(timed),
    );
    insert_js(
        &mut out,
        String::from("timedDurationMs"),
        crate::js::number(timed_duration_ms),
    );
    Ok(Value::Object(out))
}

fn session_from_row(row: &Value) -> Result<Value, String> {
    let Some(client) = detect_client(row)? else {
        return Ok(Value::Null);
    };
    if client == REASONIX_CLIENT || is_reasonix_synthetic(row, &undefined())? {
        return Ok(Value::Null);
    }
    let Some(id) = detect_session_id(row) else {
        return Ok(Value::Null);
    };
    let mut session = empty_session(&client, &id);
    let total = js_max(
        0.0,
        math_round(token_value_for_client(row, &Value::String(client.clone()))?),
    );
    set_prop(&mut session, "totalTokens", crate::js::number(total));
    set_prop(&mut session, "costUsd", crate::js::number(cost_value(row)));
    add_unpriced_tokens(&mut session, row, total);
    let messages = js_max(0.0, math_round(first_number(row, &MESSAGE_COUNT_KEYS)));
    set_prop(&mut session, "messageCount", crate::js::number(messages));
    spread_into(&mut session, &session_token_components(row));
    let output = js_max(
        0.0,
        math_round(output_value_for_client(
            row,
            &Value::String(client.clone()),
        )?),
    );
    set_prop(&mut session, "outputTokens", crate::js::number(output));
    spread_into(
        &mut session,
        &entry_throughput(row, output, &Value::String(client.clone()))?,
    );
    set_prop(
        &mut session,
        "startedAt",
        Value::String(normalize_iso_timestamp(&Value::String(first_string(
            row,
            &STARTED_AT_KEYS,
        )))),
    );
    set_prop(
        &mut session,
        "lastUsedAt",
        Value::String(normalize_iso_timestamp(&Value::String(first_string(
            row,
            &LAST_USED_AT_KEYS,
        )))),
    );
    let project_id_raw = truthy_or(
        prop(row, "projectId"),
        truthy_or(prop(row, "project_id"), Value::String(String::new())),
    );
    set_prop(
        &mut session,
        "projectId",
        Value::String(jssemantics::js_trim(&string_or_empty(&project_id_raw)).to_string()),
    );
    let project_label_raw = truthy_or(
        prop(row, "projectLabel"),
        truthy_or(prop(row, "project_label"), Value::String(String::new())),
    );
    set_prop(
        &mut session,
        "projectLabel",
        Value::String(jssemantics::js_trim(&string_or_empty(&project_label_raw)).to_string()),
    );
    set_prop(
        &mut session,
        "title",
        Value::String(normalize_session_title(&Value::String(first_string(
            row,
            &SESSION_TITLE_KEYS,
        )))),
    );
    let kind_raw = truthy_or(prop(row, "sessionKind"), prop(row, "session_kind"));
    set_prop(
        &mut session,
        "sessionKind",
        Value::String(normalize_session_kind(&kind_raw)),
    );
    apply_parent_link(&mut session, row)?;
    let model = detect_model(row, &Value::String(client.clone()))?;
    if let Some(model) = model {
        if total > 0.0 {
            if let Some(models) = nested_object_mut(&mut session, "models") {
                let current = truthy_number_or_zero(&prop(models, &model));
                set_prop(models, &model, crate::js::number(current + total));
            }
            let mut row_components = Map::new();
            for key in MODEL_COMPONENT_KEYS {
                insert_js(&mut row_components, String::from(key), prop(&session, key));
            }
            let mut component_input = Map::new();
            insert_js(
                &mut component_input,
                model.clone(),
                Value::Object(row_components),
            );
            let identity = |name: &str| Ok(Some(String::from(name)));
            if let Some(components) = normalize_session_model_components(
                &Value::Object(component_input),
                &session,
                &identity,
            )? {
                set_prop(&mut session, "modelTokenComponents", components);
            }
        }
        if cost_value(row) > 0.0
            && let Some(costs) = nested_object_mut(&mut session, "modelCosts")
        {
            let current = truthy_number_or_zero(&prop(costs, &model));
            set_prop(costs, &model, crate::js::number(current + cost_value(row)));
        }
    }
    if let Some(provider) = normalize_provider_name(&prop(row, "provider"))
        && total > 0.0
        && let Some(providers) = nested_object_mut(&mut session, "providers")
    {
        let current = truthy_number_or_zero(&prop(providers, &provider));
        set_prop(providers, &provider, crate::js::number(current + total));
    }
    Ok(session)
}

fn normalize_session_inner(input: &Value, fallback_key: &Value) -> Result<Value, String> {
    if !truthy(input) || type_of(input) != "object" {
        return Ok(Value::Null);
    }
    if is_reasonix_synthetic(input, fallback_key)? {
        return Ok(Value::Null);
    }
    let client_raw = truthy_or(
        prop(input, "client"),
        truthy_or(
            prop(input, "source"),
            truthy_or(
                prop(input, "platform"),
                truthy_or(prop(input, "agent"), prop(input, "tool")),
            ),
        ),
    );
    let Some(client) = normalize_client_name_inner(&client_raw)? else {
        return Ok(Value::Null);
    };
    let mut id_raw = undefined();
    for key in SESSION_ID_KEYS {
        id_raw = prop(input, key);
        if truthy(&id_raw) {
            break;
        }
    }
    if !truthy(&id_raw) {
        id_raw = fallback_key.clone();
    }
    let Some(id) = normalize_session_id(&id_raw) else {
        return Ok(Value::Null);
    };
    if client == REASONIX_CLIENT {
        return Ok(Value::Null);
    }
    let mut session = empty_session(&client, &id);
    let components = session_token_components(input);
    spread_into(&mut session, &components);
    let component_total = num_value(&prop(&components, "inputTokens"))
        + num_value(&prop(&components, "outputTokens"))
        + num_value(&prop(&components, "cacheReadTokens"))
        + num_value(&prop(&components, "cacheWriteTokens"));
    let total_raw = {
        let a = prop(input, "totalTokens");
        let b = if is_nullish(&a) {
            prop(input, "total_tokens")
        } else {
            a
        };
        let c = if is_nullish(&b) {
            prop(input, "tokens")
        } else {
            b
        };
        if is_nullish(&c) {
            crate::js::number(component_total)
        } else {
            c
        }
    };
    let total = js_max(0.0, math_round(as_number(&total_raw, 0.0)));
    set_prop(&mut session, "totalTokens", crate::js::number(total));
    let cost_raw = {
        let a = prop(input, "costUsd");
        let b = if is_nullish(&a) {
            prop(input, "cost_usd")
        } else {
            a
        };
        let c = if is_nullish(&b) {
            prop(input, "cost")
        } else {
            b
        };
        if is_nullish(&c) {
            crate::js::number(0.0)
        } else {
            c
        }
    };
    set_prop(
        &mut session,
        "costUsd",
        crate::js::number(as_number(&cost_raw, 0.0)),
    );
    add_unpriced_tokens(&mut session, input, total);
    let messages = js_max(0.0, math_round(first_number(input, &MESSAGE_COUNT_KEYS)));
    set_prop(&mut session, "messageCount", crate::js::number(messages));
    let duration_raw = {
        let a = prop(input, "timedDurationMs");
        let b = if is_nullish(&a) {
            prop(input, "timed_duration_ms")
        } else {
            a
        };
        if is_nullish(&b) {
            crate::js::number(0.0)
        } else {
            b
        }
    };
    let duration = js_max(0.0, math_round(as_number(&duration_raw, 0.0)));
    set_prop(&mut session, "timedDurationMs", crate::js::number(duration));
    let timed_output_raw = nullish_or(
        prop(input, "timedOutputTokens"),
        prop(input, "timed_output_tokens"),
    );
    let timed_output = normalize_timed_output_tokens(
        &timed_output_raw,
        num_value(&prop(&session, "outputTokens")),
        duration,
    );
    set_prop(
        &mut session,
        "timedOutputTokens",
        crate::js::number(timed_output),
    );
    set_prop(
        &mut session,
        "startedAt",
        Value::String(normalize_iso_timestamp(&Value::String(first_string(
            input,
            &STARTED_AT_KEYS,
        )))),
    );
    set_prop(
        &mut session,
        "lastUsedAt",
        Value::String(normalize_iso_timestamp(&Value::String(first_string(
            input,
            &LAST_USED_AT_KEYS,
        )))),
    );
    if has_own(input, "latestModel") {
        let latest = normalize_latest_model_inner(
            &prop(input, "latestModel"),
            &Value::String(client.clone()),
        )?
        .map(Value::String)
        .unwrap_or(Value::Null);
        set_prop(&mut session, "latestModel", latest);
    }
    if has_own(input, "promptCache") {
        set_prop(
            &mut session,
            "promptCache",
            normalize_prompt_cache(&prop(input, "promptCache")),
        );
    }
    if reasoning_effort_client(&Value::String(client.clone()))? && has_own(input, "reasoningEffort")
    {
        let effort = normalize_reasoning_effort_inner(&prop(input, "reasoningEffort"))?;
        set_prop(&mut session, "reasoningEffort", effort);
    }
    let context_tokens_raw = {
        let a = prop(input, "contextTokens");
        let b = if is_nullish(&a) {
            prop(input, "context_tokens")
        } else {
            a
        };
        if is_nullish(&b) {
            crate::js::number(0.0)
        } else {
            b
        }
    };
    let context_tokens = js_max(0.0, math_round(as_number(&context_tokens_raw, 0.0)));
    set_prop(
        &mut session,
        "contextTokens",
        crate::js::number(context_tokens),
    );
    let context_window_raw = {
        let a = prop(input, "contextWindow");
        let b = if is_nullish(&a) {
            prop(input, "context_window")
        } else {
            a
        };
        if is_nullish(&b) {
            crate::js::number(0.0)
        } else {
            b
        }
    };
    let context_window = js_max(0.0, math_round(as_number(&context_window_raw, 0.0)));
    set_prop(
        &mut session,
        "contextWindow",
        crate::js::number(context_window),
    );
    if strict_eq(&prop(input, "turnEnded"), &Value::Bool(true)) {
        set_prop(&mut session, "turnEnded", Value::Bool(true));
    } else if strict_eq(&prop(input, "turnEnded"), &Value::Bool(false)) {
        set_prop(&mut session, "turnEnded", Value::Bool(false));
    }
    if client == "codex" && matches!(prop(input, "waitingForInput"), Value::Bool(_)) {
        set_prop(
            &mut session,
            "waitingForInput",
            prop(input, "waitingForInput"),
        );
    }
    if session_activity_client(&Value::String(client.clone()))? {
        let activity =
            crate::sessionlive_port::normalize_live_activity(prop(input, "liveActivity"))?;
        if truthy(&activity) {
            set_prop(&mut session, "liveActivity", activity);
        }
    }
    let project_id_raw = truthy_or(
        prop(input, "projectId"),
        truthy_or(prop(input, "project_id"), Value::String(String::new())),
    );
    set_prop(
        &mut session,
        "projectId",
        Value::String(jssemantics::js_trim(&string_or_empty(&project_id_raw)).to_string()),
    );
    let project_label_raw = truthy_or(
        prop(input, "projectLabel"),
        truthy_or(prop(input, "project_label"), Value::String(String::new())),
    );
    set_prop(
        &mut session,
        "projectLabel",
        Value::String(jssemantics::js_trim(&string_or_empty(&project_label_raw)).to_string()),
    );
    let title_raw = truthy_or(
        prop(input, "title"),
        truthy_or(prop(input, "sessionTitle"), prop(input, "session_title")),
    );
    set_prop(
        &mut session,
        "title",
        Value::String(normalize_session_title(&title_raw)),
    );
    let kind_raw = truthy_or(prop(input, "sessionKind"), prop(input, "session_kind"));
    set_prop(
        &mut session,
        "sessionKind",
        Value::String(normalize_session_kind(&kind_raw)),
    );
    apply_native_session_id(&mut session, input);
    apply_t3_thread_id(&mut session, input);
    apply_parent_link(&mut session, input)?;
    if client == "codex" && prop(input, "usageSource").as_str() == Some("codex-dots-local") {
        set_prop(
            &mut session,
            "usageSource",
            Value::String(String::from("codex-dots-local")),
        );
        set_prop(
            &mut session,
            "usageCoverage",
            Value::String(String::from("observed-only")),
        );
    }
    let models_input = prop(input, "models");
    if truthy(&models_input) && type_of(&models_input) == "object" {
        for (model, value) in object_entries(&models_input) {
            if let Some(key) = normalize_model_name_for_client_inner(
                &Value::String(model),
                &Value::String(client.clone()),
            )? && let Some(models) = nested_object_mut(&mut session, "models")
            {
                let current = truthy_number_or_zero(&prop(models, &key));
                let amount = js_max(0.0, math_round(as_number(&value, 0.0)));
                set_prop(models, &key, crate::js::number(current + amount));
            }
        }
    }
    let costs_input = prop(input, "modelCosts");
    if truthy(&costs_input) && type_of(&costs_input) == "object" {
        for (model, value) in object_entries(&costs_input) {
            if let Some(key) = normalize_model_name_for_client_inner(
                &Value::String(model),
                &Value::String(client.clone()),
            )? && let Some(costs) = nested_object_mut(&mut session, "modelCosts")
            {
                let current = truthy_number_or_zero(&prop(costs, &key));
                set_prop(
                    costs,
                    &key,
                    crate::js::number(current + as_number(&value, 0.0)),
                );
            }
        }
    }
    let client_value = Value::String(client.clone());
    let normalizer = |name: &str| {
        normalize_model_name_for_client_inner(&Value::String(String::from(name)), &client_value)
    };
    if let Some(model_components) = normalize_session_model_components(
        &prop(input, "modelTokenComponents"),
        &session,
        &normalizer,
    )? {
        set_prop(&mut session, "modelTokenComponents", model_components);
    }
    let providers_input = prop(input, "providers");
    if truthy(&providers_input) && type_of(&providers_input) == "object" {
        for (provider, value) in object_entries(&providers_input) {
            if let Some(key) = normalize_provider_name(&Value::String(provider))
                && let Some(providers) = nested_object_mut(&mut session, "providers")
            {
                let current = truthy_number_or_zero(&prop(providers, &key));
                let amount = js_max(0.0, math_round(as_number(&value, 0.0)));
                set_prop(providers, &key, crate::js::number(current + amount));
            }
        }
    }
    if strict_eq(&prop(input, "archived"), &Value::Bool(true))
        || strict_eq(&prop(input, "deleted"), &Value::Bool(true))
        || strict_eq(&prop(input, "sourceDeleted"), &Value::Bool(true))
    {
        set_prop(&mut session, "archived", Value::Bool(true));
    }
    Ok(session)
}

// ---- tokscale rows and period normalization --------------------------------------

fn looks_like_usage_row(obj: &Value) -> Result<bool, String> {
    if !truthy(obj) || type_of(obj) != "object" || matches!(obj, Value::Array(_)) {
        return Ok(false);
    }
    let client = detect_client(obj)?
        .map(Value::String)
        .unwrap_or(Value::Null);
    if token_value_for_client(obj, &client)? == 0.0 && cost_value(obj) == 0.0 {
        return Ok(false);
    }
    for key in [
        "client", "clients", "source", "platform", "agent", "tool", "model", "provider", "date",
        "name",
    ] {
        if truthy(&prop(obj, key)) {
            return Ok(true);
        }
    }
    Ok(detect_session_id(obj).is_some())
}

fn collect_usage_rows(node: &Value, rows: &mut Vec<Value>) -> Result<(), String> {
    if !truthy(node) {
        return Ok(());
    }
    if let Value::Array(items) = node {
        for item in items {
            collect_usage_rows(item, rows)?;
        }
        return Ok(());
    }
    if type_of(node) != "object" {
        return Ok(());
    }
    if looks_like_usage_row(node)? {
        rows.push(node.clone());
        return Ok(());
    }
    for value in object_values(node) {
        if truthy(&value) && (matches!(value, Value::Array(_)) || type_of(&value) == "object") {
            collect_usage_rows(&value, rows)?;
        }
    }
    Ok(())
}

fn cursor_auto_raw_models(
    source: &Value,
    round_tokens: bool,
) -> Result<Vec<(String, f64)>, String> {
    let mut totals: Vec<(String, f64)> = vec![];
    let entries_source = if truthy(source) {
        source.clone()
    } else {
        Value::Object(Map::new())
    };
    for (client, models) in object_entries(&entries_source) {
        if normalize_client_name_inner(&Value::String(client))?.as_deref() != Some("cursor") {
            continue;
        }
        if !truthy(&models) || type_of(&models) != "object" {
            continue;
        }
        for (model, value) in object_entries(&models) {
            let Some(raw) = normalize_model_name_inner(&Value::String(model)) else {
                continue;
            };
            if raw != "auto" && raw != "default" {
                continue;
            }
            let numeric = as_number(&value, 0.0);
            let next = js_max(
                0.0,
                if round_tokens {
                    math_round(numeric)
                } else {
                    numeric
                },
            );
            if let Some((_, total)) = totals.iter_mut().find(|(key, _)| *key == raw) {
                *total += next;
            } else {
                totals.push((raw, next));
            }
        }
    }
    Ok(totals)
}

fn set_nested_prop(value: &mut Value, parent_key: &str, key: &str, item: Value) {
    if let Some(parent) = nested_object_mut(value, parent_key) {
        set_prop(parent, key, item);
    }
}

fn delete_nested_prop(value: &mut Value, parent_key: &str, key: &str) {
    if let Some(parent) = nested_object_mut(value, parent_key) {
        delete_prop(parent, key);
    }
}

fn reconcile_cursor_auto_global_models(period: &mut Value, input: &Value) -> Result<(), String> {
    for (raw, moved) in cursor_auto_raw_models(&prop(input, "clientModels"), true)? {
        let available = js_max(
            0.0,
            math_round(as_number(&prop(&prop(period, "models"), &raw), 0.0)),
        );
        if moved <= 0.0 || moved > available {
            continue;
        }
        let exclusive = moved == available;
        let remaining = available - moved;
        if remaining == 0.0 {
            delete_nested_prop(period, "models", &raw);
        } else {
            set_nested_prop(period, "models", &raw, crate::js::number(remaining));
        }
        let cursor_current = truthy_number_or_zero(&prop(&prop(period, "models"), "cursor-auto"));
        set_nested_prop(
            period,
            "models",
            "cursor-auto",
            crate::js::number(cursor_current + moved),
        );
        if exclusive {
            for key in [
                "modelCacheReads",
                "modelCacheWrites",
                "modelOutputs",
                "modelUnclassifiedTokens",
                "modelUnpricedTokens",
            ] {
                let source_value = prop(&prop(period, key), &raw);
                if !truthy(&source_value) {
                    continue;
                }
                let existing = truthy_number_or_zero(&prop(&prop(period, key), "cursor-auto"));
                set_nested_prop(
                    period,
                    key,
                    "cursor-auto",
                    crate::js::number(existing + num_value(&source_value)),
                );
                delete_nested_prop(period, key, &raw);
            }
        } else {
            for key in ["modelCacheReads", "modelCacheWrites", "modelOutputs"] {
                delete_nested_prop(period, key, &raw);
            }
            let raw_total = num_value(&prop(&prop(period, "models"), &raw));
            set_nested_prop(
                period,
                "modelUnclassifiedTokens",
                &raw,
                crate::js::number(raw_total),
            );
            let cursor_total = num_value(&prop(&prop(period, "models"), "cursor-auto"));
            let existing_unclassified = truthy_number_or_zero(&prop(
                &prop(period, "modelUnclassifiedTokens"),
                "cursor-auto",
            ));
            set_nested_prop(
                period,
                "modelUnclassifiedTokens",
                "cursor-auto",
                crate::js::number(js_min(cursor_total, existing_unclassified + moved)),
            );
            if let Some(capabilities) = nested_object_mut(period, "capabilities") {
                set_prop(capabilities, "tokenComponents", Value::Bool(false));
            }
        }
    }
    for (raw, requested) in cursor_auto_raw_models(&prop(input, "clientModelCosts"), false)? {
        let available = js_max(
            0.0,
            as_number(&prop(&prop(period, "modelCosts"), &raw), 0.0),
        );
        if requested <= 0.0 || requested > available + 1e-9 {
            continue;
        }
        let moved = js_min(requested, available);
        let remaining = available - moved;
        if remaining == 0.0 {
            delete_nested_prop(period, "modelCosts", &raw);
        } else {
            set_nested_prop(period, "modelCosts", &raw, crate::js::number(remaining));
        }
        let existing = truthy_number_or_zero(&prop(&prop(period, "modelCosts"), "cursor-auto"));
        set_nested_prop(
            period,
            "modelCosts",
            "cursor-auto",
            crate::js::number(existing + moved),
        );
    }
    Ok(())
}

fn normalize_model_throughput(value: &Value, period: &Value) -> Option<Value> {
    if !truthy(value) || type_of(value) != "object" || matches!(value, Value::Array(_)) {
        return None;
    }
    let mut result = Value::Object(Map::new());
    for (model, counters) in object_entries(value) {
        let Some(key) = normalize_model_name_inner(&Value::String(model)) else {
            continue;
        };
        if !truthy(&counters)
            || type_of(&counters) != "object"
            || matches!(counters, Value::Array(_))
            || !["timedTokens", "timedOutputTokens", "timedDurationMs"]
                .iter()
                .all(|field| has_own(&counters, field))
        {
            continue;
        }
        let duration_ms = js_max(
            0.0,
            math_round(as_number(&prop(&counters, "timedDurationMs"), 0.0)),
        );
        if !matches!(prop_ref(&result, &key), Some(Value::Object(_))) {
            let mut zero = Map::new();
            insert_js(
                &mut zero,
                String::from("timedTokens"),
                crate::js::number(0.0),
            );
            insert_js(
                &mut zero,
                String::from("timedOutputTokens"),
                crate::js::number(0.0),
            );
            insert_js(
                &mut zero,
                String::from("timedDurationMs"),
                crate::js::number(0.0),
            );
            set_prop(&mut result, &key, Value::Object(zero));
        }
        if let Some(target) = nested_object_mut(&mut result, &key) {
            add_numeric_field(
                target,
                "timedTokens",
                js_max(
                    0.0,
                    math_round(as_number(&prop(&counters, "timedTokens"), 0.0)),
                ),
            );
            add_numeric_field(target, "timedDurationMs", duration_ms);
            let timed_output = normalize_timed_output_tokens(
                &prop(&counters, "timedOutputTokens"),
                num_value(&prop(period, "timedOutputTokens")),
                duration_ms,
            );
            add_numeric_field(target, "timedOutputTokens", timed_output);
        }
    }
    for (model, counters) in object_entries(&result.clone()) {
        if let Some(target) = nested_object_mut(&mut result, &model) {
            let timed_tokens = js_min(
                num_value(&prop(&counters, "timedTokens")),
                num_value(&prop(period, "timedTokens")),
            );
            set_prop(target, "timedTokens", crate::js::number(timed_tokens));
            let duration = js_min(
                num_value(&prop(&counters, "timedDurationMs")),
                num_value(&prop(period, "timedDurationMs")),
            );
            set_prop(target, "timedDurationMs", crate::js::number(duration));
            let model_outputs = prop(period, "modelOutputs");
            let output_bound = js_min(
                num_value(&prop(period, "timedOutputTokens")),
                if has_own(&model_outputs, &model) {
                    num_value(&prop(&model_outputs, &model))
                } else {
                    num_value(&prop(period, "outputTokens"))
                },
            );
            let timed_output = normalize_timed_output_tokens(
                &prop(&counters, "timedOutputTokens"),
                output_bound,
                duration,
            );
            set_prop(target, "timedOutputTokens", crate::js::number(timed_output));
        }
    }
    if !object_keys(value).is_empty() && object_keys(&result).is_empty() {
        None
    } else {
        Some(result)
    }
}

fn normalize_period_inner(input: &Value, options: &Value) -> Result<Value, String> {
    if input.is_null() || is_undefined(input) {
        let mut period = empty_period_inner();
        if let Some(capabilities) = nested_object_mut(&mut period, "capabilities") {
            set_prop(capabilities, "throughput", Value::Bool(false));
        }
        delete_prop(&mut period, "modelThroughput");
        return Ok(period);
    }
    if type_of(input) != "object" {
        let mut period = empty_period_inner();
        if let Some(capabilities) = nested_object_mut(&mut period, "capabilities") {
            set_prop(capabilities, "throughput", Value::Bool(false));
        }
        delete_prop(&mut period, "modelThroughput");
        return Ok(period);
    }
    if options.is_null() {
        return Err(String::from(ERR_NULL_PROJECTS_ENABLED));
    }
    let projects_enabled = !strict_eq(&prop(options, "projectsEnabled"), &Value::Bool(false));
    let now = prop(options, "nowMs");
    let mut period = empty_period_inner();
    let total_raw = {
        let a = prop(input, "totalTokens");
        let b = if is_nullish(&a) {
            prop(input, "total_tokens")
        } else {
            a
        };
        if is_nullish(&b) {
            crate::js::number(0.0)
        } else {
            b
        }
    };
    let total_tokens = js_max(0.0, math_round(as_number(&total_raw, 0.0)));
    set_prop(&mut period, "totalTokens", crate::js::number(total_tokens));
    let component_capability = prop(&prop(input, "capabilities"), "tokenComponents");
    let has_legacy_component_shape = [
        "cacheReadTokens",
        "cache_read_tokens",
        "cacheWriteTokens",
        "cache_write_tokens",
        "outputTokens",
        "output_tokens",
    ]
    .iter()
    .any(|key| has_own(input, key));
    let token_components = strict_eq(&component_capability, &Value::Bool(true))
        || (!strict_eq(&component_capability, &Value::Bool(false))
            && (total_tokens == 0.0 || has_legacy_component_shape));
    if let Some(capabilities) = nested_object_mut(&mut period, "capabilities") {
        set_prop(
            capabilities,
            "tokenComponents",
            Value::Bool(token_components),
        );
    }
    let cost_raw = {
        let a = prop(input, "costUsd");
        let b = if is_nullish(&a) {
            prop(input, "cost_usd")
        } else {
            a
        };
        let c = if is_nullish(&b) {
            prop(input, "cost")
        } else {
            b
        };
        if is_nullish(&c) {
            crate::js::number(0.0)
        } else {
            c
        }
    };
    set_prop(
        &mut period,
        "costUsd",
        crate::js::number(as_number(&cost_raw, 0.0)),
    );
    add_unpriced_tokens(&mut period, input, total_tokens);
    merge_unpriced_maps(&mut period, input)?;
    for (target_key, first, second) in [
        ("cacheReadTokens", "cacheReadTokens", "cache_read_tokens"),
        ("cacheWriteTokens", "cacheWriteTokens", "cache_write_tokens"),
        ("outputTokens", "outputTokens", "output_tokens"),
    ] {
        let a = prop(input, first);
        let raw = if is_nullish(&a) {
            prop(input, second)
        } else {
            a
        };
        let raw = if is_nullish(&raw) {
            crate::js::number(0.0)
        } else {
            raw
        };
        let value = js_max(0.0, math_round(as_number(&raw, 0.0)));
        set_prop(&mut period, target_key, crate::js::number(value));
    }
    let known_component_tokens = js_min(
        total_tokens,
        num_value(&prop(&period, "cacheReadTokens"))
            + num_value(&prop(&period, "cacheWriteTokens"))
            + num_value(&prop(&period, "outputTokens")),
    );
    let unclassified_raw = {
        let a = prop(input, "unclassifiedTokens");
        let b = if is_nullish(&a) {
            prop(input, "unclassified_tokens")
        } else {
            a
        };
        if is_nullish(&b) {
            if token_components {
                crate::js::number(0.0)
            } else {
                crate::js::number(total_tokens - known_component_tokens)
            }
        } else {
            b
        }
    };
    let unclassified = js_min(
        total_tokens - known_component_tokens,
        js_max(0.0, math_round(as_number(&unclassified_raw, 0.0))),
    );
    set_prop(
        &mut period,
        "unclassifiedTokens",
        crate::js::number(unclassified),
    );
    let throughput_capability = prop(&prop(input, "capabilities"), "throughput");
    let has_throughput_shape = [
        ["timedTokens", "timed_tokens"],
        ["timedOutputTokens", "timed_output_tokens"],
        ["timedDurationMs", "timed_duration_ms"],
    ]
    .iter()
    .all(|keys| keys.iter().any(|key| has_own(input, key)));
    let throughput = strict_eq(&throughput_capability, &Value::Bool(true))
        || (!strict_eq(&throughput_capability, &Value::Bool(false)) && has_throughput_shape);
    if let Some(capabilities) = nested_object_mut(&mut period, "capabilities") {
        set_prop(capabilities, "throughput", Value::Bool(throughput));
    }
    for (target_key, first, second) in [
        ("timedTokens", "timedTokens", "timed_tokens"),
        ("timedDurationMs", "timedDurationMs", "timed_duration_ms"),
    ] {
        let a = prop(input, first);
        let raw = if is_nullish(&a) {
            prop(input, second)
        } else {
            a
        };
        let raw = if is_nullish(&raw) {
            crate::js::number(0.0)
        } else {
            raw
        };
        let value = js_max(0.0, math_round(as_number(&raw, 0.0)));
        set_prop(&mut period, target_key, crate::js::number(value));
    }
    let timed_output_raw = {
        let a = prop(input, "timedOutputTokens");
        let b = if is_nullish(&a) {
            prop(input, "timed_output_tokens")
        } else {
            a
        };
        if is_nullish(&b) {
            crate::js::number(0.0)
        } else {
            b
        }
    };
    let timed_output = js_min(
        num_value(&prop(&period, "outputTokens")),
        js_max(0.0, math_round(as_number(&timed_output_raw, 0.0))),
    );
    set_prop(
        &mut period,
        "timedOutputTokens",
        crate::js::number(timed_output),
    );

    let clients_input = prop(input, "clients");
    if truthy(&clients_input) && type_of(&clients_input) == "object" {
        for (client, value) in object_entries(&clients_input) {
            let Some(key) = normalize_client_name_inner(&Value::String(client.clone()))? else {
                continue;
            };
            let amount = js_max(0.0, math_round(as_number(&value, 0.0)));
            if let Some(clients) = nested_object_mut(&mut period, "clients") {
                let current = truthy_number_or_zero(&prop(clients, &key));
                set_prop(clients, &key, crate::js::number(current + amount));
            }
            for (target_field, input_field) in [
                ("clientCacheReads", "clientCacheReads"),
                ("clientCacheWrites", "clientCacheWrites"),
                ("clientOutputs", "clientOutputs"),
            ] {
                let source_value = prop(&prop(input, input_field), &client);
                if truthy(&source_value) {
                    let addition = js_max(0.0, math_round(as_number(&source_value, 0.0)));
                    if let Some(target) = nested_object_mut(&mut period, target_field) {
                        let current = truthy_number_or_zero(&prop(target, &key));
                        set_prop(target, &key, crate::js::number(current + addition));
                    }
                }
            }
            let known = js_min(
                num_value(&prop(&prop(&period, "clients"), &key)),
                as_number(&prop(&prop(&period, "clientCacheReads"), &key), 0.0)
                    + as_number(&prop(&prop(&period, "clientCacheWrites"), &key), 0.0)
                    + as_number(&prop(&prop(&period, "clientOutputs"), &key), 0.0),
            );
            let explicit = has_own(input, "clientUnclassifiedTokens");
            let raw_unclassified = if explicit {
                prop(&prop(input, "clientUnclassifiedTokens"), &client)
            } else if token_components {
                crate::js::number(0.0)
            } else {
                crate::js::number(num_value(&prop(&prop(&period, "clients"), &key)) - known)
            };
            let client_unclassified = js_min(
                num_value(&prop(&prop(&period, "clients"), &key)) - known,
                js_max(0.0, math_round(as_number(&raw_unclassified, 0.0))),
            );
            if client_unclassified > 0.0 {
                set_nested_prop(
                    &mut period,
                    "clientUnclassifiedTokens",
                    &key,
                    crate::js::number(client_unclassified),
                );
            }
        }
    }
    let client_costs = prop(input, "clientCosts");
    if truthy(&client_costs) && type_of(&client_costs) == "object" {
        for (client, value) in object_entries(&client_costs) {
            if let Some(key) = normalize_client_name_inner(&Value::String(client))?
                && let Some(costs) = nested_object_mut(&mut period, "clientCosts")
            {
                let current = truthy_number_or_zero(&prop(costs, &key));
                set_prop(
                    costs,
                    &key,
                    crate::js::number(current + as_number(&value, 0.0)),
                );
            }
        }
    }
    let models_input = prop(input, "models");
    if truthy(&models_input) && type_of(&models_input) == "object" {
        for (model, value) in object_entries(&models_input) {
            let Some(key) = normalize_model_name_inner(&Value::String(model.clone())) else {
                continue;
            };
            let amount = js_max(0.0, math_round(as_number(&value, 0.0)));
            if let Some(models) = nested_object_mut(&mut period, "models") {
                let current = truthy_number_or_zero(&prop(models, &key));
                set_prop(models, &key, crate::js::number(current + amount));
            }
            for (target_field, input_field) in [
                ("modelCacheReads", "modelCacheReads"),
                ("modelCacheWrites", "modelCacheWrites"),
                ("modelOutputs", "modelOutputs"),
            ] {
                let source_value = prop(&prop(input, input_field), &model);
                if truthy(&source_value) {
                    let addition = js_max(0.0, math_round(as_number(&source_value, 0.0)));
                    if let Some(target) = nested_object_mut(&mut period, target_field) {
                        let current = truthy_number_or_zero(&prop(target, &key));
                        set_prop(target, &key, crate::js::number(current + addition));
                    }
                }
            }
            let known = js_min(
                num_value(&prop(&prop(&period, "models"), &key)),
                as_number(&prop(&prop(&period, "modelCacheReads"), &key), 0.0)
                    + as_number(&prop(&prop(&period, "modelCacheWrites"), &key), 0.0)
                    + as_number(&prop(&prop(&period, "modelOutputs"), &key), 0.0),
            );
            let explicit = has_own(input, "modelUnclassifiedTokens");
            let raw_unclassified = if explicit {
                prop(&prop(input, "modelUnclassifiedTokens"), &model)
            } else if token_components {
                crate::js::number(0.0)
            } else {
                crate::js::number(num_value(&prop(&prop(&period, "models"), &key)) - known)
            };
            let model_unclassified = js_min(
                num_value(&prop(&prop(&period, "models"), &key)) - known,
                js_max(0.0, math_round(as_number(&raw_unclassified, 0.0))),
            );
            if model_unclassified > 0.0 {
                set_nested_prop(
                    &mut period,
                    "modelUnclassifiedTokens",
                    &key,
                    crate::js::number(model_unclassified),
                );
            }
        }
    }
    if let Some(throughput_map) =
        normalize_model_throughput(&prop(input, "modelThroughput"), &period)
    {
        set_prop(&mut period, "modelThroughput", throughput_map);
    } else {
        delete_prop(&mut period, "modelThroughput");
    }
    let model_costs = prop(input, "modelCosts");
    if truthy(&model_costs) && type_of(&model_costs) == "object" {
        for (model, value) in object_entries(&model_costs) {
            if let Some(key) = normalize_model_name_inner(&Value::String(model))
                && let Some(costs) = nested_object_mut(&mut period, "modelCosts")
            {
                let current = truthy_number_or_zero(&prop(costs, &key));
                set_prop(
                    costs,
                    &key,
                    crate::js::number(current + as_number(&value, 0.0)),
                );
            }
        }
    }
    for (input_field, target_field, normalize_for_client) in [
        ("clientModels", "clientModels", true),
        ("clientModelCosts", "clientModelCosts", true),
    ] {
        let client_models = prop(input, input_field);
        if truthy(&client_models) && type_of(&client_models) == "object" {
            for (client, models) in object_entries(&client_models) {
                let Some(client_key) = normalize_client_name_inner(&Value::String(client))? else {
                    continue;
                };
                if !truthy(&models) || type_of(&models) != "object" {
                    continue;
                }
                for (model, value) in object_entries(&models) {
                    let Some(model_key) = (if normalize_for_client {
                        normalize_model_name_for_client_inner(
                            &Value::String(model),
                            &Value::String(client_key.clone()),
                        )?
                    } else {
                        normalize_model_name_inner(&Value::String(model))
                    }) else {
                        continue;
                    };
                    if !matches!(
                        prop_ref(&prop(&period, target_field), &client_key),
                        Some(Value::Object(_))
                    ) {
                        set_nested_prop(
                            &mut period,
                            target_field,
                            &client_key,
                            Value::Object(Map::new()),
                        );
                    }
                    if let Some(clients) = nested_object_mut(&mut period, target_field)
                        && let Some(target) = nested_object_mut(clients, &client_key)
                    {
                        let current = truthy_number_or_zero(&prop(target, &model_key));
                        let addition = if input_field == "clientModels" {
                            js_max(0.0, math_round(as_number(&value, 0.0)))
                        } else {
                            as_number(&value, 0.0)
                        };
                        set_prop(target, &model_key, crate::js::number(current + addition));
                    }
                }
            }
        }
    }
    reconcile_cursor_auto_global_models(&mut period, input)?;
    let sessions_input = prop(input, "sessions");
    if truthy(&sessions_input) && type_of(&sessions_input) == "object" {
        for (key, value) in object_entries(&sessions_input) {
            let with_activity = crate::sessionlive_port::session_with_activity(
                input.clone(),
                Value::String(key.clone()),
                value,
                dependency_now(&now),
            )?;
            let session = normalize_session_inner(&with_activity, &Value::String(key.clone()))?;
            if session.is_null() {
                continue;
            }
            let session = if !projects_enabled {
                let mut copy = session;
                set_prop(&mut copy, "projectId", Value::String(String::new()));
                set_prop(&mut copy, "projectLabel", Value::String(String::new()));
                copy
            } else {
                session
            };
            add_session(&mut period, &session, &now)?;
        }
    }
    let projects = if projects_enabled {
        if has_own(input, "projects") {
            normalize_projects(&prop(input, "projects"))?
        } else {
            project_rollup_from_sessions_inner(&prop(&period, "sessions"))?
        }
    } else {
        Value::Object(Map::new())
    };
    set_prop(&mut period, "projects", projects);
    if (num_value(&prop(&period, "unclassifiedTokens")) > 0.0
        || !object_keys(&prop(&period, "clientUnclassifiedTokens")).is_empty()
        || !object_keys(&prop(&period, "modelUnclassifiedTokens")).is_empty())
        && let Some(capabilities) = nested_object_mut(&mut period, "capabilities")
    {
        set_prop(capabilities, "tokenComponents", Value::Bool(false));
    }
    Ok(period)
}

fn add_usage_row_to_period(
    period: &mut Value,
    row: &Value,
    detected_client: Option<String>,
) -> Result<(), String> {
    let client_value = detected_client
        .clone()
        .map(Value::String)
        .unwrap_or(Value::Null);
    let tokens = token_value_for_client(row, &client_value)?;
    let cost = cost_value(row);
    let cache_read = js_max(0.0, math_round(first_number(row, &CACHE_READ_TOKEN_KEYS)));
    let cache_write = js_max(0.0, math_round(first_number(row, &CACHE_WRITE_TOKEN_KEYS)));
    let output = js_max(
        0.0,
        math_round(output_value_for_client(row, &client_value)?),
    );
    let performance_raw = prop(row, "performance");
    let performance = if truthy(&performance_raw) && type_of(&performance_raw) == "object" {
        performance_raw
    } else {
        Value::Null
    };
    let timed_tokens = js_max(
        0.0,
        math_round(first_number(&performance, &TIMED_TOKEN_KEYS)),
    );
    let throughput = entry_throughput(row, output, &client_value)?;
    let timed_output_tokens = num_value(&prop(&throughput, "timedOutputTokens"));
    let timed_duration_ms = num_value(&prop(&throughput, "timedDurationMs"));
    let model = detect_model(row, &client_value)?;
    add_numeric_field(period, "totalTokens", js_max(0.0, math_round(tokens)));
    add_numeric_field(period, "costUsd", cost);
    let unpriced = js_min(
        js_max(0.0, math_round(tokens)),
        js_max(
            0.0,
            math_round(as_number(&prop(row, "unpricedTokens"), 0.0)),
        ),
    );
    let mut unpriced_source = Map::new();
    insert_js(
        &mut unpriced_source,
        String::from("unpricedTokens"),
        crate::js::number(unpriced),
    );
    add_unpriced_tokens(period, &Value::Object(unpriced_source), f64::INFINITY);
    if unpriced > 0.0 {
        let mut client_unpriced = Map::new();
        if let Some(client) = detected_client.clone() {
            insert_js(&mut client_unpriced, client, crate::js::number(unpriced));
        }
        let mut model_unpriced = Map::new();
        if let Some(model) = model.clone() {
            insert_js(&mut model_unpriced, model, crate::js::number(unpriced));
        }
        let mut client_model_unpriced = Map::new();
        if let (Some(client), Some(model)) = (detected_client.clone(), model.clone()) {
            let mut inner = Map::new();
            insert_js(&mut inner, model, crate::js::number(unpriced));
            insert_js(&mut client_model_unpriced, client, Value::Object(inner));
        }
        let mut merge_source = Map::new();
        insert_js(
            &mut merge_source,
            String::from("clientUnpricedTokens"),
            Value::Object(client_unpriced),
        );
        insert_js(
            &mut merge_source,
            String::from("modelUnpricedTokens"),
            Value::Object(model_unpriced),
        );
        insert_js(
            &mut merge_source,
            String::from("clientModelUnpricedTokens"),
            Value::Object(client_model_unpriced),
        );
        merge_unpriced_maps(period, &Value::Object(merge_source))?;
    }
    add_numeric_field(period, "cacheReadTokens", cache_read);
    add_numeric_field(period, "cacheWriteTokens", cache_write);
    add_numeric_field(period, "outputTokens", output);
    add_numeric_field(period, "timedTokens", timed_tokens);
    add_numeric_field(period, "timedOutputTokens", timed_output_tokens);
    add_numeric_field(period, "timedDurationMs", timed_duration_ms);
    if let Some(model_name) = model.clone()
        && timed_duration_ms > 0.0
    {
        if !matches!(
            prop_ref(&prop(period, "modelThroughput"), &model_name),
            Some(Value::Object(_))
        ) {
            let mut zero = Map::new();
            insert_js(
                &mut zero,
                String::from("timedTokens"),
                crate::js::number(0.0),
            );
            insert_js(
                &mut zero,
                String::from("timedOutputTokens"),
                crate::js::number(0.0),
            );
            insert_js(
                &mut zero,
                String::from("timedDurationMs"),
                crate::js::number(0.0),
            );
            set_nested_prop(period, "modelThroughput", &model_name, Value::Object(zero));
        }
        if let Some(models) = nested_object_mut(period, "modelThroughput")
            && let Some(counters) = nested_object_mut(models, &model_name)
        {
            add_numeric_field(counters, "timedTokens", timed_tokens);
            add_numeric_field(counters, "timedOutputTokens", timed_output_tokens);
            add_numeric_field(counters, "timedDurationMs", timed_duration_ms);
        }
    }
    if let Some(client) = detected_client.clone() {
        if tokens > 0.0 {
            if let Some(clients) = nested_object_mut(period, "clients") {
                let current = truthy_number_or_zero(&prop(clients, &client));
                set_prop(
                    clients,
                    &client,
                    crate::js::number(current + math_round(tokens)),
                );
            }
            if cache_read > 0.0
                && let Some(map) = nested_object_mut(period, "clientCacheReads")
            {
                let current = truthy_number_or_zero(&prop(map, &client));
                set_prop(map, &client, crate::js::number(current + cache_read));
            }
            if cache_write > 0.0
                && let Some(map) = nested_object_mut(period, "clientCacheWrites")
            {
                let current = truthy_number_or_zero(&prop(map, &client));
                set_prop(map, &client, crate::js::number(current + cache_write));
            }
            if output > 0.0
                && let Some(map) = nested_object_mut(period, "clientOutputs")
            {
                let current = truthy_number_or_zero(&prop(map, &client));
                set_prop(map, &client, crate::js::number(current + output));
            }
        }
        if cost > 0.0
            && let Some(map) = nested_object_mut(period, "clientCosts")
        {
            let current = truthy_number_or_zero(&prop(map, &client));
            set_prop(map, &client, crate::js::number(current + cost));
        }
    }
    if let Some(model_name) = model.clone() {
        if tokens > 0.0 {
            if let Some(models) = nested_object_mut(period, "models") {
                let current = truthy_number_or_zero(&prop(models, &model_name));
                set_prop(
                    models,
                    &model_name,
                    crate::js::number(current + math_round(tokens)),
                );
            }
            if cache_read > 0.0
                && let Some(map) = nested_object_mut(period, "modelCacheReads")
            {
                let current = truthy_number_or_zero(&prop(map, &model_name));
                set_prop(map, &model_name, crate::js::number(current + cache_read));
            }
            if cache_write > 0.0
                && let Some(map) = nested_object_mut(period, "modelCacheWrites")
            {
                let current = truthy_number_or_zero(&prop(map, &model_name));
                set_prop(map, &model_name, crate::js::number(current + cache_write));
            }
            if output > 0.0
                && let Some(map) = nested_object_mut(period, "modelOutputs")
            {
                let current = truthy_number_or_zero(&prop(map, &model_name));
                set_prop(map, &model_name, crate::js::number(current + output));
            }
        }
        if cost > 0.0
            && let Some(map) = nested_object_mut(period, "modelCosts")
        {
            let current = truthy_number_or_zero(&prop(map, &model_name));
            set_prop(map, &model_name, crate::js::number(current + cost));
        }
    }
    if let (Some(client), Some(model_name)) = (detected_client.clone(), model.clone()) {
        if tokens > 0.0 {
            if !matches!(
                prop_ref(&prop(period, "clientModels"), &client),
                Some(Value::Object(_))
            ) {
                set_nested_prop(period, "clientModels", &client, Value::Object(Map::new()));
            }
            if let Some(clients) = nested_object_mut(period, "clientModels")
                && let Some(target) = nested_object_mut(clients, &client)
            {
                let current = truthy_number_or_zero(&prop(target, &model_name));
                set_prop(
                    target,
                    &model_name,
                    crate::js::number(current + math_round(tokens)),
                );
            }
        }
        if cost > 0.0 {
            if !matches!(
                prop_ref(&prop(period, "clientModelCosts"), &client),
                Some(Value::Object(_))
            ) {
                set_nested_prop(
                    period,
                    "clientModelCosts",
                    &client,
                    Value::Object(Map::new()),
                );
            }
            if let Some(clients) = nested_object_mut(period, "clientModelCosts")
                && let Some(target) = nested_object_mut(clients, &client)
            {
                let current = truthy_number_or_zero(&prop(target, &model_name));
                set_prop(target, &model_name, crate::js::number(current + cost));
            }
        }
    }
    let session = session_from_row(row)?;
    if !session.is_null() {
        add_session(period, &session, &undefined())?;
    }
    Ok(())
}

fn fallback_usage_period(json: &Value) -> Value {
    let mut period = empty_period_inner();
    let total = js_max(0.0, math_round(token_value(json)));
    set_prop(&mut period, "totalTokens", crate::js::number(total));
    set_prop(&mut period, "costUsd", crate::js::number(cost_value(json)));
    if let Some(capabilities) = nested_object_mut(&mut period, "capabilities") {
        set_prop(capabilities, "tokenComponents", Value::Bool(total == 0.0));
        set_prop(capabilities, "throughput", Value::Bool(total == 0.0));
    }
    set_prop(&mut period, "unclassifiedTokens", crate::js::number(total));
    period
}

fn extract_usage_bundle_from_tokscale_inner(
    json: &Value,
    options: &Value,
) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'partitions')",
        ));
    }
    if strict_eq(&prop(options, "partitions"), &Value::Bool(false)) {
        let period = extract_usage_from_tokscale_inner(json)?;
        let mut out = Map::new();
        insert_js(&mut out, String::from("period"), period);
        return Ok(Value::Object(out));
    }
    let mut rows = vec![];
    collect_usage_rows(json, &mut rows)?;
    if rows.is_empty() && truthy(json) && type_of(json) == "object" {
        let period = fallback_usage_period(json);
        let mut by_client = Map::new();
        insert_js(
            &mut by_client,
            String::from(UNATTRIBUTED_USAGE_CLIENT),
            period.clone(),
        );
        let mut out = Map::new();
        insert_js(&mut out, String::from("period"), period);
        insert_js(&mut out, String::from("byClient"), Value::Object(by_client));
        return Ok(Value::Object(out));
    }
    let mut period = empty_period_inner();
    let mut by_client = Value::Object(Map::new());
    for row in rows {
        let client = detect_client(&row)?;
        let partition_key = client
            .clone()
            .unwrap_or_else(|| String::from(UNATTRIBUTED_USAGE_CLIENT));
        if !matches!(prop_ref(&by_client, &partition_key), Some(Value::Object(_))) {
            set_prop(&mut by_client, &partition_key, empty_period_inner());
        }
        if let Some(partition) = nested_object_mut(&mut by_client, &partition_key) {
            add_usage_row_to_period(partition, &row, client.clone())?;
        }
        add_usage_row_to_period(&mut period, &row, client)?;
    }
    let mut out = Map::new();
    insert_js(&mut out, String::from("period"), period);
    insert_js(&mut out, String::from("byClient"), by_client);
    Ok(Value::Object(out))
}

fn extract_usage_from_tokscale_inner(json: &Value) -> Result<Value, String> {
    let mut rows = vec![];
    collect_usage_rows(json, &mut rows)?;
    if rows.is_empty() && truthy(json) && type_of(json) == "object" {
        return Ok(fallback_usage_period(json));
    }
    let mut period = empty_period_inner();
    for row in rows {
        let client = detect_client(&row)?;
        add_usage_row_to_period(&mut period, &row, client)?;
    }
    Ok(period)
}

// ---- device history and record normalization -------------------------------------

fn history_with_availability(history: &Value, available: &Value) -> Value {
    if !truthy(history) || !strict_eq(available, &Value::Bool(false)) {
        return history.clone();
    }
    let mut out = spread_object(history);
    let summary_source = prop(history, "summary");
    let mut summary = spread_object(&summary_source);
    set_prop(&mut summary, "activeDaysComplete", Value::Bool(false));
    set_prop(&mut out, "summary", summary);
    out
}

fn normalize_record_history_fields(record: &Value, now_iso: &Value) -> Result<Value, String> {
    if record.is_null() {
        return Err(String::from(ERR_NULL_UPDATED_AT));
    }
    if is_undefined(record) {
        return Err(String::from(ERR_UNDEFINED_UPDATED_AT));
    }
    let updated_raw = truthy_or(prop(record, "updatedAt"), now_iso.clone());
    let received_raw = truthy_or(prop(record, "receivedAt"), now_iso.clone());
    let mut fields = Map::new();
    insert_js(&mut fields, String::from("updatedAt"), updated_raw);
    insert_js(&mut fields, String::from("receivedAt"), received_raw);
    if has_own(record, "historyAvailable") {
        insert_js(
            &mut fields,
            String::from("historyAvailable"),
            Value::Bool(strict_eq(
                &prop(record, "historyAvailable"),
                &Value::Bool(true),
            )),
        );
    }
    if has_own(record, "history") {
        let raw_history = prop(record, "history");
        let coerced = if raw_history.is_null() {
            Value::Null
        } else {
            crate::history_port::coerce_history(raw_history)?
        };
        insert_js(
            &mut fields,
            String::from("history"),
            history_with_availability(&coerced, &prop(record, "historyAvailable")),
        );
    }
    if has_own(record, "periodWindows") {
        let windows = normalize_period_windows(&prop(record, "periodWindows"));
        if truthy(&windows) {
            insert_js(&mut fields, String::from("periodWindows"), windows);
        }
    }
    Ok(Value::Object(fields))
}

fn restore_device_history_inner(record: &Value, incoming: &Value) -> Result<Value, String> {
    if !truthy(record)
        || !has_own(incoming, "history")
        || strict_eq(&prop(record, "historyAvailable"), &Value::Bool(false))
    {
        return Ok(record.clone());
    }
    let mut seed = Map::new();
    insert_js(
        &mut seed,
        String::from("history"),
        prop(incoming, "history"),
    );
    let normalized = normalize_record_history_fields(
        &Value::Object(seed),
        &Value::String(iso_from_ms(pinned::now_ms() as i64)),
    )?;
    let history = prop(&normalized, "history");
    let complete = prop_path(&history, &["summary", "activeDaysComplete"]);
    if !truthy(&complete) || !matches!(prop(&history, "dailyTotals"), Value::Array(_)) {
        return Ok(record.clone());
    }
    let mut out = spread_object(record);
    set_prop(&mut out, "history", history);
    Ok(out)
}

fn normalize_device_record_inner(record: &Value, options: &Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(ERR_NULL_NORMALIZE_PERIOD));
    }
    let _injected = prop(options, "normalizePeriod");
    let now_iso = Value::String(iso_from_ms(pinned::now_ms() as i64));
    let history_fields = normalize_record_history_fields(record, &now_iso)?;
    let device_id_raw = truthy_or(
        prop(record, "deviceId"),
        truthy_or(prop(record, "id"), Value::String(String::from("unknown"))),
    );
    let mut normalized = Map::new();
    insert_js(
        &mut normalized,
        String::from("deviceId"),
        Value::String(jssemantics::string_convert(&device_id_raw)),
    );
    insert_js(
        &mut normalized,
        String::from("hostname"),
        if truthy(&prop(record, "hostname")) {
            Value::String(jssemantics::string_convert(&prop(record, "hostname")))
        } else {
            Value::String(String::new())
        },
    );
    insert_js(
        &mut normalized,
        String::from("platform"),
        if truthy(&prop(record, "platform")) {
            Value::String(jssemantics::string_convert(&prop(record, "platform")))
        } else {
            Value::String(String::new())
        },
    );
    insert_js(
        &mut normalized,
        String::from("updatedAt"),
        prop(&history_fields, "updatedAt"),
    );
    insert_js(
        &mut normalized,
        String::from("receivedAt"),
        prop(&history_fields, "receivedAt"),
    );
    insert_js(
        &mut normalized,
        String::from("agentVersion"),
        if truthy(&prop(record, "agentVersion")) {
            prop(record, "agentVersion")
        } else {
            Value::String(String::new())
        },
    );
    insert_js(
        &mut normalized,
        String::from("agentRuntime"),
        if truthy(&prop(record, "agentRuntime")) {
            Value::String(jssemantics::string_convert(&prop(record, "agentRuntime")))
        } else {
            Value::String(String::new())
        },
    );
    insert_js(
        &mut normalized,
        String::from("periods"),
        Value::Object(Map::new()),
    );
    insert_js(
        &mut normalized,
        String::from("limits"),
        crate::limitscore_port::normalize_limits_summary(prop(record, "limits"))?,
    );
    let mut normalized_value = Value::Object(normalized);
    if has_own(record, "osName") {
        set_prop(
            &mut normalized_value,
            "osName",
            Value::String(normalize_device_os_name(&prop(record, "osName"))),
        );
    }
    if has_own(record, "deviceKind") {
        set_prop(
            &mut normalized_value,
            "deviceKind",
            crate::devicekind_port::normalize_device_kind(prop(record, "deviceKind"))?,
        );
    }
    if has_own(record, "osVersion") {
        set_prop(
            &mut normalized_value,
            "osVersion",
            Value::String(normalize_device_os_version(&prop(record, "osVersion"))),
        );
    }
    if has_own(record, "trackedClients") {
        let clients = normalize_tracked_clients(&prop(record, "trackedClients"))?
            .into_iter()
            .map(Value::String)
            .collect();
        set_prop(
            &mut normalized_value,
            "trackedClients",
            Value::Array(clients),
        );
    }
    if has_own(record, "clientStatus") {
        set_prop(
            &mut normalized_value,
            "clientStatus",
            normalize_client_status(&prop(record, "clientStatus"))?,
        );
    }
    if has_own(record, "clientHealth") {
        let health =
            crate::clienthealth_port::normalize_client_health(prop(record, "clientHealth"))?;
        if truthy(&health) {
            set_prop(&mut normalized_value, "clientHealth", health);
        }
    }
    if has_own(record, "wslStatus") {
        set_prop(
            &mut normalized_value,
            "wslStatus",
            normalize_wsl_status(&prop(record, "wslStatus"))?,
        );
    }
    if has_own(record, "projectsEnabled") {
        set_prop(
            &mut normalized_value,
            "projectsEnabled",
            Value::Bool(!strict_eq(
                &prop(record, "projectsEnabled"),
                &Value::Bool(false),
            )),
        );
    }
    if has_own(record, "allTimeProjectsOmitted") {
        set_prop(
            &mut normalized_value,
            "allTimeProjectsOmitted",
            Value::Bool(strict_eq(
                &prop(record, "allTimeProjectsOmitted"),
                &Value::Bool(true),
            )),
        );
    }
    if has_own(record, "allTimeProjectsIncomplete") {
        set_prop(
            &mut normalized_value,
            "allTimeProjectsIncomplete",
            Value::Bool(strict_eq(
                &prop(record, "allTimeProjectsIncomplete"),
                &Value::Bool(true),
            )),
        );
    }
    if has_own(record, "sessionDetailsOmitted") {
        let omitted = normalize_period_omission_counts(&prop(record, "sessionDetailsOmitted"));
        if truthy(&omitted) {
            set_prop(&mut normalized_value, "sessionDetailsOmitted", omitted);
        }
    }
    if has_own(record, "periodProjectsOmitted") {
        let omitted = normalize_period_omission_counts(&prop(record, "periodProjectsOmitted"));
        if truthy(&omitted) {
            set_prop(&mut normalized_value, "periodProjectsOmitted", omitted);
        }
    }
    if has_own(record, "syncUploadIntervalMs") {
        set_prop(
            &mut normalized_value,
            "syncUploadIntervalMs",
            crate::syncuploadinterval_port::normalize_sync_upload_interval_ms(
                prop(record, "syncUploadIntervalMs"),
                None,
            )?,
        );
    }
    if has_own(&history_fields, "historyAvailable") {
        set_prop(
            &mut normalized_value,
            "historyAvailable",
            prop(&history_fields, "historyAvailable"),
        );
    }
    if has_own(&history_fields, "history") {
        set_prop(
            &mut normalized_value,
            "history",
            prop(&history_fields, "history"),
        );
    }
    if has_own(&history_fields, "periodWindows") {
        set_prop(
            &mut normalized_value,
            "periodWindows",
            prop(&history_fields, "periodWindows"),
        );
    }
    let periods_value = prop(record, "periods");
    let all_time = truthy_or(prop(record, "allTime"), prop(&periods_value, "allTime"));
    let all_time_total = nullish_or(
        prop(&all_time, "totalTokens"),
        prop(&all_time, "total_tokens"),
    );
    if strict_eq(
        &prop(record, "allTimeTokensUnavailable"),
        &Value::Bool(true),
    ) || !as_number(&all_time_total, f64::NAN).is_finite()
    {
        set_prop(
            &mut normalized_value,
            "allTimeTokensUnavailable",
            Value::Bool(true),
        );
    }
    let projects_enabled = !strict_eq(
        &prop(&normalized_value, "projectsEnabled"),
        &Value::Bool(false),
    );
    for period_name in PERIODS {
        let direct = prop(record, period_name);
        let nested = prop(&periods_value, period_name);
        let source = truthy_or(direct, nested);
        let mut period_options = Map::new();
        insert_js(
            &mut period_options,
            String::from("projectsEnabled"),
            Value::Bool(projects_enabled),
        );
        let period = normalize_period_inner(&source, &Value::Object(period_options))?;
        if let Some(periods) = nested_object_mut(&mut normalized_value, "periods") {
            set_prop(periods, period_name, period);
        }
    }
    Ok(normalized_value)
}

// ---- preserving device usage and merging records --------------------------------

fn add_client_model_usage(target: &mut Value, source: &Value, client: &str) {
    let models = prop(&prop(source, "clientModels"), client);
    let costs = prop(&prop(source, "clientModelCosts"), client);
    let model_entries = if truthy(&models) {
        models
    } else {
        Value::Object(Map::new())
    };
    for (model, tokens) in object_entries(&model_entries) {
        if let Some(target_models) = nested_object_mut(target, "models") {
            let current = truthy_number_or_zero(&prop(target_models, &model));
            set_prop(
                target_models,
                &model,
                crate::js::number(current + num_value(&tokens)),
            );
        }
        if !matches!(
            prop_ref(&prop(target, "clientModels"), client),
            Some(Value::Object(_))
        ) {
            set_nested_prop(target, "clientModels", client, Value::Object(Map::new()));
        }
        if let Some(client_models) = nested_object_mut(target, "clientModels")
            && let Some(target_client) = nested_object_mut(client_models, client)
        {
            let current = truthy_number_or_zero(&prop(target_client, &model));
            set_prop(
                target_client,
                &model,
                crate::js::number(current + num_value(&tokens)),
            );
        }
        if as_number(&prop(&prop(source, "models"), &model), 0.0) == as_number(&tokens, 0.0) {
            let token_count = num_value(&tokens);
            let cache_read = js_min(
                token_count,
                as_number(&prop(&prop(source, "modelCacheReads"), &model), 0.0),
            );
            let cache_write = js_min(
                token_count - cache_read,
                as_number(&prop(&prop(source, "modelCacheWrites"), &model), 0.0),
            );
            let output = js_min(
                token_count - cache_read - cache_write,
                as_number(&prop(&prop(source, "modelOutputs"), &model), 0.0),
            );
            let unclassified = js_min(
                token_count - cache_read - cache_write - output,
                as_number(&prop(&prop(source, "modelUnclassifiedTokens"), &model), 0.0),
            );
            for (field, amount) in [
                ("modelCacheReads", cache_read),
                ("modelCacheWrites", cache_write),
                ("modelOutputs", output),
                ("modelUnclassifiedTokens", unclassified),
            ] {
                if amount > 0.0
                    && let Some(map) = nested_object_mut(target, field)
                {
                    let current = truthy_number_or_zero(&prop(map, &model));
                    set_prop(map, &model, crate::js::number(current + amount));
                }
            }
            if unclassified > 0.0
                && let Some(capabilities) = nested_object_mut(target, "capabilities")
            {
                set_prop(capabilities, "tokenComponents", Value::Bool(false));
            }
        } else if num_value(&tokens) > 0.0 {
            if let Some(map) = nested_object_mut(target, "modelUnclassifiedTokens") {
                let current = truthy_number_or_zero(&prop(map, &model));
                set_prop(map, &model, crate::js::number(current + num_value(&tokens)));
            }
            if let Some(capabilities) = nested_object_mut(target, "capabilities") {
                set_prop(capabilities, "tokenComponents", Value::Bool(false));
            }
        }
    }
    let cost_entries = if truthy(&costs) {
        costs
    } else {
        Value::Object(Map::new())
    };
    for (model, cost) in object_entries(&cost_entries) {
        if let Some(target_costs) = nested_object_mut(target, "modelCosts") {
            let current = truthy_number_or_zero(&prop(target_costs, &model));
            set_prop(
                target_costs,
                &model,
                crate::js::number(current + num_value(&cost)),
            );
        }
        if !matches!(
            prop_ref(&prop(target, "clientModelCosts"), client),
            Some(Value::Object(_))
        ) {
            set_nested_prop(
                target,
                "clientModelCosts",
                client,
                Value::Object(Map::new()),
            );
        }
        if let Some(client_costs) = nested_object_mut(target, "clientModelCosts")
            && let Some(target_client) = nested_object_mut(client_costs, client)
        {
            let current = truthy_number_or_zero(&prop(target_client, &model));
            set_prop(
                target_client,
                &model,
                crate::js::number(current + num_value(&cost)),
            );
        }
    }
}

fn add_client_session_usage(
    target: &mut Value,
    client: &str,
    sessions: &Value,
    restored_sessions: &mut Value,
    projects_enabled: bool,
) -> Result<(), String> {
    let entries_source = if truthy(sessions) {
        sessions.clone()
    } else {
        Value::Object(Map::new())
    };
    for (key, session) in object_entries(&entries_source) {
        let session_client = if is_nullish(&session) {
            undefined()
        } else {
            prop(&session, "client")
        };
        if !strict_eq(&session_client, &Value::String(String::from(client))) {
            continue;
        }
        let restored = if projects_enabled {
            session
        } else {
            let mut copy = spread_object(&session);
            set_prop(&mut copy, "projectId", Value::String(String::new()));
            set_prop(&mut copy, "projectLabel", Value::String(String::new()));
            copy
        };
        add_session(target, &restored, &undefined())?;
        if projects_enabled {
            set_prop(restored_sessions, &key, restored);
        }
    }
    Ok(())
}

fn missing_project_attribution(
    source_projects: &Value,
    restored_projects: &Value,
    clients: &[String],
) -> bool {
    let entries_source = if truthy(source_projects) {
        source_projects.clone()
    } else {
        Value::Object(Map::new())
    };
    for (raw_key, source) in object_entries(&entries_source) {
        let label = if is_nullish(&source) {
            undefined()
        } else {
            prop(&source, "label")
        };
        let seed = if truthy(&label) {
            label
        } else {
            Value::String(raw_key.clone())
        };
        let key = canonical_project_key_inner(&seed).unwrap_or_default();
        let restored = prop(restored_projects, &key);
        for client in clients {
            let expected = js_max(
                0.0,
                math_round(as_number(&prop(&prop(&source, "clients"), client), 0.0)),
            );
            let restored_tokens = js_max(
                0.0,
                math_round(as_number(&prop(&prop(&restored, "clients"), client), 0.0)),
            );
            if restored_tokens < expected {
                return true;
            }
        }
    }
    false
}

fn should_preserve_period(
    period_name: &str,
    existing_record: &Value,
    incoming_record: &Value,
) -> bool {
    if period_name == "allTime" {
        return true;
    }
    let Some(existing_date) = record_date_ms(existing_record) else {
        return false;
    };
    let Some(incoming_date) = record_date_ms(incoming_record) else {
        return false;
    };
    if period_name == "today" {
        utc_day_key(existing_date) == utc_day_key(incoming_date)
    } else if period_name == "month" {
        utc_month_key(existing_date) == utc_month_key(incoming_date)
    } else {
        false
    }
}

fn preserve_untracked_client_usage(
    existing_record: &Value,
    incoming_record: &mut Value,
    tracked_clients: &Value,
) -> Result<(), String> {
    let mut active: Vec<String> = vec![];
    if let Value::Array(items) = tracked_clients {
        for item in items {
            if let Value::String(client) = item
                && !active.contains(client)
            {
                active.push(client.clone());
            }
        }
    }
    let projects_enabled = !strict_eq(
        &prop(incoming_record, "projectsEnabled"),
        &Value::Bool(false),
    );
    for period_name in PERIODS {
        if !should_preserve_period(period_name, existing_record, incoming_record) {
            continue;
        }
        let source = truthy_or(
            prop(&prop(existing_record, "periods"), period_name),
            empty_period_inner(),
        );
        let mut target = truthy_or(
            prop(&prop(incoming_record, "periods"), period_name),
            empty_period_inner(),
        );
        let mut restored_sessions = Value::Object(Map::new());
        let mut preserved_clients: Vec<String> = vec![];
        if let Some(periods) = nested_object_mut(incoming_record, "periods") {
            set_prop(periods, period_name, target.clone());
        }
        for (client, tokens) in object_entries(&prop(&source, "clients")) {
            if active.contains(&client) || has_own(&prop(&target, "clients"), &client) {
                continue;
            }
            let cost = truthy_or(
                prop(&prop(&source, "clientCosts"), &client),
                crate::js::number(0.0),
            );
            add_numeric_field(&mut target, "totalTokens", num_value(&tokens));
            add_numeric_field(&mut target, "costUsd", num_value(&cost));
            if let Some(clients) = nested_object_mut(&mut target, "clients") {
                set_prop(clients, &client, tokens.clone());
            }
            if !preserved_clients.contains(&client) {
                preserved_clients.push(client.clone());
            }
            if num_value(&cost) > 0.0
                && let Some(costs) = nested_object_mut(&mut target, "clientCosts")
            {
                set_prop(costs, &client, cost.clone());
            }
            let unpriced = js_min(
                num_value(&tokens),
                as_number(&prop(&prop(&source, "clientUnpricedTokens"), &client), 0.0),
            );
            let mut unpriced_source = Map::new();
            insert_js(
                &mut unpriced_source,
                String::from("unpricedTokens"),
                crate::js::number(unpriced),
            );
            add_unpriced_tokens(
                &mut target,
                &Value::Object(unpriced_source),
                num_value(&tokens),
            );
            let mut model_unpriced = Value::Object(Map::new());
            let mut remaining_unpriced = unpriced;
            let client_model_unpriced = prop(
                &prop(&prop(&source, "clientModelUnpricedTokens"), &client),
                "",
            );
            let _ = client_model_unpriced;
            let models_unpriced_source = prop(&prop(&source, "clientModelUnpricedTokens"), &client);
            let models_entries = if truthy(&models_unpriced_source) {
                models_unpriced_source
            } else {
                Value::Object(Map::new())
            };
            for (model, count) in object_entries(&models_entries) {
                let available = as_number(
                    &prop(&prop(&prop(&source, "clientModels"), &client), &model),
                    0.0,
                );
                let retained = js_min(
                    js_min(remaining_unpriced, available),
                    as_number(&count, 0.0),
                );
                if retained <= 0.0 {
                    continue;
                }
                set_prop(&mut model_unpriced, &model, crate::js::number(retained));
                remaining_unpriced -= retained;
            }
            let mut client_unpriced_map = Map::new();
            insert_js(
                &mut client_unpriced_map,
                client.clone(),
                crate::js::number(unpriced),
            );
            let mut client_model_outer = Map::new();
            insert_js(
                &mut client_model_outer,
                client.clone(),
                model_unpriced.clone(),
            );
            let mut merge_source = Map::new();
            insert_js(
                &mut merge_source,
                String::from("clientUnpricedTokens"),
                Value::Object(client_unpriced_map),
            );
            insert_js(
                &mut merge_source,
                String::from("modelUnpricedTokens"),
                model_unpriced,
            );
            insert_js(
                &mut merge_source,
                String::from("clientModelUnpricedTokens"),
                Value::Object(client_model_outer),
            );
            merge_unpriced_maps(&mut target, &Value::Object(merge_source))?;
            let token_count = num_value(&tokens);
            let cache_read = js_min(
                token_count,
                as_number(&prop(&prop(&source, "clientCacheReads"), &client), 0.0),
            );
            let cache_write = js_min(
                token_count - cache_read,
                as_number(&prop(&prop(&source, "clientCacheWrites"), &client), 0.0),
            );
            let output = js_min(
                token_count - cache_read - cache_write,
                as_number(&prop(&prop(&source, "clientOutputs"), &client), 0.0),
            );
            let unclassified = js_min(
                token_count - cache_read - cache_write - output,
                as_number(
                    &prop(&prop(&source, "clientUnclassifiedTokens"), &client),
                    0.0,
                ),
            );
            add_numeric_field(&mut target, "cacheReadTokens", cache_read);
            add_numeric_field(&mut target, "cacheWriteTokens", cache_write);
            add_numeric_field(&mut target, "outputTokens", output);
            add_numeric_field(&mut target, "unclassifiedTokens", unclassified);
            if cache_read > 0.0 {
                set_nested_prop(
                    &mut target,
                    "clientCacheReads",
                    &client,
                    crate::js::number(cache_read),
                );
            }
            if cache_write > 0.0 {
                set_nested_prop(
                    &mut target,
                    "clientCacheWrites",
                    &client,
                    crate::js::number(cache_write),
                );
            }
            if output > 0.0 {
                set_nested_prop(
                    &mut target,
                    "clientOutputs",
                    &client,
                    crate::js::number(output),
                );
            }
            if unclassified > 0.0 {
                set_nested_prop(
                    &mut target,
                    "clientUnclassifiedTokens",
                    &client,
                    crate::js::number(unclassified),
                );
                if let Some(capabilities) = nested_object_mut(&mut target, "capabilities") {
                    set_prop(capabilities, "tokenComponents", Value::Bool(false));
                }
            }
            add_client_model_usage(&mut target, &source, &client);
            add_client_session_usage(
                &mut target,
                &client,
                &prop(&source, "sessions"),
                &mut restored_sessions,
                projects_enabled,
            )?;
        }
        if let Some(periods) = nested_object_mut(incoming_record, "periods") {
            set_prop(periods, period_name, target.clone());
        }
        if !projects_enabled {
            continue;
        }
        let restored_projects = project_rollup_from_sessions_inner(&restored_sessions)?;
        for (key, project) in object_entries(&restored_projects) {
            if let Some(target_period) = nested_object_mut(incoming_record, "periods")
                .and_then(|periods| nested_object_mut(periods, period_name))
            {
                if !matches!(prop_ref(target_period, "projects"), Some(Value::Object(_))) {
                    set_prop(target_period, "projects", Value::Object(Map::new()));
                }
                if let Some(projects) = nested_object_mut(target_period, "projects") {
                    add_project_into(projects, &key, &project)?;
                }
            }
        }
        if period_name == "allTime"
            && !preserved_clients.is_empty()
            && (strict_eq(
                &prop(existing_record, "allTimeProjectsIncomplete"),
                &Value::Bool(true),
            ) || strict_eq(
                &prop(existing_record, "allTimeProjectsOmitted"),
                &Value::Bool(true),
            ) || strict_eq(
                &prop(existing_record, "projectsEnabled"),
                &Value::Bool(false),
            ) || missing_project_attribution(
                &prop(&source, "projects"),
                &restored_projects,
                &preserved_clients,
            ))
        {
            set_prop(
                incoming_record,
                "allTimeProjectsIncomplete",
                Value::Bool(true),
            );
        }
    }
    Ok(())
}

fn is_configured_limit_provider(provider: &Value) -> bool {
    truthy(&prop(provider, "accountKey"))
        && prop(provider, "status").as_str() != Some("notConfigured")
        && prop(provider, "status").as_str() != Some("disabled")
}

fn should_keep_existing_gui_secret_provider(
    existing_provider: &Value,
    incoming_provider: &Value,
    existing_record: &Value,
    incoming_record: &Value,
) -> bool {
    if !truthy(existing_provider) || !truthy(incoming_provider) {
        return false;
    }
    let provider_id = prop(incoming_provider, "provider");
    if !GUI_SECRET_LIMIT_PROVIDERS.contains(&provider_id.as_str().unwrap_or("")) {
        return false;
    }
    if prop(incoming_provider, "status").as_str() != Some("notConfigured") {
        return false;
    }
    if !is_configured_limit_provider(existing_provider) {
        return false;
    }
    let existing_runtime =
        jssemantics::js_trim(&string_or_empty(&prop(existing_record, "agentRuntime"))).to_string();
    let incoming_runtime =
        jssemantics::js_trim(&string_or_empty(&prop(incoming_record, "agentRuntime"))).to_string();
    if provider_id.as_str() == Some("copilot")
        && prop(existing_provider, "sourceDetail").as_str() == Some("managed")
    {
        return incoming_runtime == "headless-agent";
    }
    !existing_runtime.is_empty()
        && !incoming_runtime.is_empty()
        && existing_runtime != incoming_runtime
}

fn merge_device_limits(existing_record: &Value, incoming_record: &Value) -> Result<Value, String> {
    let existing_limits =
        crate::limitscore_port::normalize_limits_summary(prop(existing_record, "limits"))?;
    let incoming_limits =
        crate::limitscore_port::normalize_limits_summary(prop(incoming_record, "limits"))?;
    let incoming_providers = match prop(&incoming_limits, "providers") {
        Value::Array(items) => items,
        _ => vec![],
    };
    if incoming_providers.is_empty() {
        return Ok(incoming_limits);
    }
    let mut retained_providers: Vec<String> = vec![];
    let mut incoming_accounts: Vec<String> = vec![];
    for provider in &incoming_providers {
        if truthy(&prop(provider, "accountKey")) {
            incoming_accounts.push(format!(
                "{}:{}",
                jssemantics::string_convert(&prop(provider, "provider")),
                jssemantics::string_convert(&prop(provider, "accountKey"))
            ));
        }
    }
    let existing_provider_list = match prop(&existing_limits, "providers") {
        Value::Array(items) => items,
        _ => vec![],
    };
    let mut providers: Vec<Value> = vec![];
    for provider in incoming_providers {
        let provider_id = prop(&provider, "provider")
            .as_str()
            .unwrap_or("")
            .to_string();
        if GUI_SECRET_LIMIT_PROVIDERS.contains(&provider_id.as_str())
            && prop(&provider, "status").as_str() == Some("notConfigured")
        {
            if retained_providers.contains(&provider_id) {
                continue;
            }
            let retained: Vec<Value> = existing_provider_list
                .iter()
                .filter(|existing| {
                    prop(existing, "provider").as_str() == Some(provider_id.as_str())
                        && !incoming_accounts.contains(&format!(
                            "{}:{}",
                            jssemantics::string_convert(&prop(existing, "provider")),
                            jssemantics::string_convert(&prop(existing, "accountKey"))
                        ))
                        && should_keep_existing_gui_secret_provider(
                            existing,
                            &provider,
                            existing_record,
                            incoming_record,
                        )
                })
                .cloned()
                .collect();
            if retained.is_empty() {
                providers.push(provider);
            } else {
                retained_providers.push(provider_id);
                providers.extend(retained);
            }
        } else {
            providers.push(provider);
        }
    }
    let mut multi_account: Vec<Value> = vec![];
    if let Value::Array(items) = prop(&incoming_limits, "multiAccountProviders") {
        multi_account.extend(items);
    }
    if let Value::Array(items) = prop(&existing_limits, "multiAccountProviders") {
        for id in items {
            if id
                .as_str()
                .is_some_and(|id| retained_providers.iter().any(|x| x == id))
            {
                multi_account.push(id);
            }
        }
    }
    let mut merged = spread_object(&incoming_limits);
    set_prop(
        &mut merged,
        "multiAccountProviders",
        Value::Array(multi_account),
    );
    set_prop(&mut merged, "providers", Value::Array(providers));
    crate::limitscore_port::normalize_limits_summary(merged)
}

fn merge_device_record_inner(existing: &Value, incoming: &Value) -> Result<Value, String> {
    let has_existing = truthy(existing) && type_of(existing) == "object";
    let has_incoming_limits =
        truthy(incoming) && type_of(incoming) == "object" && has_own(incoming, "limits");
    let has_incoming_history =
        truthy(incoming) && type_of(incoming) == "object" && has_own(incoming, "history");
    let has_incoming_tracked = has_own(incoming, "trackedClients");
    let incoming_seed = if truthy(incoming) {
        incoming.clone()
    } else {
        Value::Object(Map::new())
    };
    let mut normalized_incoming =
        normalize_device_record_inner(&incoming_seed, &Value::Object(Map::new()))?;
    if !has_existing {
        return Ok(normalized_incoming);
    }
    let normalized_existing = normalize_device_record_inner(existing, &Value::Object(Map::new()))?;
    if !has_own(&normalized_incoming, "deviceKind") && has_own(&normalized_existing, "deviceKind") {
        set_prop(
            &mut normalized_incoming,
            "deviceKind",
            prop(&normalized_existing, "deviceKind"),
        );
    }
    let limits_only = strict_eq(&prop(incoming, "limitsOnly"), &Value::Bool(true));
    if limits_only {
        set_prop(
            &mut normalized_incoming,
            "periods",
            prop(&normalized_existing, "periods"),
        );
        set_prop(
            &mut normalized_incoming,
            "updatedAt",
            prop(&normalized_existing, "updatedAt"),
        );
        delete_prop(&mut normalized_incoming, "allTimeTokensUnavailable");
        if strict_eq(
            &prop(&normalized_existing, "allTimeTokensUnavailable"),
            &Value::Bool(true),
        ) {
            set_prop(
                &mut normalized_incoming,
                "allTimeTokensUnavailable",
                Value::Bool(true),
            );
        }
        for key in [
            "clientStatus",
            "clientHealth",
            "wslStatus",
            "periodWindows",
            "projectsEnabled",
            "allTimeProjectsOmitted",
            "allTimeProjectsIncomplete",
            "sessionDetailsOmitted",
            "periodProjectsOmitted",
        ] {
            if has_own(&normalized_existing, key) && !has_own(&normalized_incoming, key) {
                set_prop(
                    &mut normalized_incoming,
                    key,
                    prop(&normalized_existing, key),
                );
            }
        }
        for key in [
            "historyAvailable",
            "syncUploadIntervalMs",
            "osVersion",
            "osName",
        ] {
            if !has_own(&normalized_incoming, key) && has_own(&normalized_existing, key) {
                set_prop(
                    &mut normalized_incoming,
                    key,
                    prop(&normalized_existing, key),
                );
            }
        }
    }
    if !has_incoming_limits {
        set_prop(
            &mut normalized_incoming,
            "limits",
            prop(&normalized_existing, "limits"),
        );
    } else {
        let merged = merge_device_limits(&normalized_existing, &normalized_incoming)?;
        set_prop(&mut normalized_incoming, "limits", merged);
    }
    if !has_incoming_history && has_own(&normalized_existing, "history") {
        set_prop(
            &mut normalized_incoming,
            "history",
            prop(&normalized_existing, "history"),
        );
    }
    let incoming_history = prop(&normalized_incoming, "history");
    let previous_history = prop(&normalized_existing, "history");
    if !strict_eq(
        &prop(&normalized_incoming, "historyAvailable"),
        &Value::Bool(false),
    ) && num_value(&prop(&incoming_history, "dailyTotalsOmitted")) > 0.0
        && !matches!(prop(&incoming_history, "dailyTotals"), Value::Array(_))
        && truthy(&prop(&incoming_history, "dailyTotalsRevision"))
        && strict_eq(
            &prop(&incoming_history, "dailyTotalsRevision"),
            &prop(&previous_history, "dailyTotalsRevision"),
        )
        && strict_eq(
            &prop_path(&previous_history, &["summary", "activeDaysComplete"]),
            &Value::Bool(true),
        )
        && num_value(&prop(&prop(&previous_history, "dailyTotals"), "length"))
            == num_value(&prop(&incoming_history, "dailyTotalsOmitted"))
    {
        let mut history = spread_object(&incoming_history);
        delete_prop(&mut history, "dailyTotalsOmitted");
        set_prop(
            &mut history,
            "dailyTotals",
            prop(&previous_history, "dailyTotals"),
        );
        let mut summary = spread_object(&prop(&history, "summary"));
        set_prop(&mut summary, "activeDaysComplete", Value::Bool(true));
        set_prop(&mut history, "summary", summary);
        set_prop(&mut normalized_incoming, "history", history);
    }
    if has_own(&normalized_incoming, "history") {
        let history = history_with_availability(
            &prop(&normalized_incoming, "history"),
            &prop(&normalized_incoming, "historyAvailable"),
        );
        set_prop(&mut normalized_incoming, "history", history);
    }
    if has_incoming_tracked {
        let tracked_clients = prop(&normalized_incoming, "trackedClients");
        preserve_untracked_client_usage(
            &normalized_existing,
            &mut normalized_incoming,
            &tracked_clients,
        )?;
    }
    Ok(normalized_incoming)
}

fn merge_sync_device_record_inner(
    existing: &Value,
    incoming: &Value,
    options: &Value,
) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'preserveSessionTitles')",
        ));
    }
    let preserve = strict_eq(&prop(options, "preserveSessionTitles"), &Value::Bool(true));
    let safe_incoming = strip_session_text_from_device_record_inner(incoming, preserve)?;
    let safe_existing = strip_session_text_from_device_record_inner(existing, false)?;
    let mut record = merge_device_record_inner(&safe_existing, &safe_incoming)?;
    if preserve && strict_eq(&prop(&safe_incoming, "limitsOnly"), &Value::Bool(true)) {
        for period_name in PERIODS {
            let period = truthy_or(
                prop(&safe_incoming, period_name),
                prop(&prop(&safe_incoming, "periods"), period_name),
            );
            for (key, value) in object_entries(&prop(&period, "sessions")) {
                if !truthy(&prop(&value, "title")) {
                    continue;
                }
                let session = normalize_session_inner(&value, &Value::String(key.clone()))?;
                if session.is_null() {
                    continue;
                }
                let key2 = session_key(&prop(&session, "client"), &prop(&session, "sessionId"));
                if let Some(periods) = nested_object_mut(&mut record, "periods")
                    && let Some(target_period) = nested_object_mut(periods, period_name)
                    && let Some(sessions) = nested_object_mut(target_period, "sessions")
                    && let Some(retained) = nested_object_mut(sessions, &key2)
                    && truthy(&prop(retained, "client"))
                {
                    set_prop(retained, "title", prop(&session, "title"));
                }
            }
        }
    }
    Ok(record)
}

fn carry_device_history_inner(previous: &Value, incoming: &Value) -> Value {
    if !truthy(incoming) || type_of(incoming) != "object" {
        return incoming.clone();
    }
    if has_own(incoming, "history") {
        return incoming.clone();
    }
    if truthy(previous) && type_of(previous) == "object" && has_own(previous, "history") {
        let mut out = spread_object(incoming);
        set_prop(&mut out, "history", prop(previous, "history"));
        return out;
    }
    incoming.clone()
}

// ---- history aggregation ----------------------------------------------------------

fn calendar_day_key(value: &Value) -> String {
    let key = string_or_empty(value);
    let bytes = key.as_bytes();
    if bytes.len() != 10
        || !bytes.iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return String::new();
    }
    let iso = format!("{key}T00:00:00.000Z");
    let Some(ms) = jssemantics::parse_iso_ms(&iso) else {
        return String::new();
    };
    if iso_from_ms(ms).starts_with(&key) && &iso_from_ms(ms)[0..10] == key.as_str() {
        key
    } else {
        String::new()
    }
}

fn is_plausible_producer_day(key: &str, now_ms: f64) -> bool {
    key >= utc_day_key((now_ms - 12.0 * 3_600_000.0) as i64).as_str()
        && key <= utc_day_key((now_ms + 14.0 * 3_600_000.0) as i64).as_str()
}

fn aggregate_history_inner(devices: &Value, options: &Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'todayKey')",
        ));
    }
    let explicit_today = calendar_day_key(&prop(options, "todayKey"));
    let now_ms = pinned::now_ms();
    let clock_today = local_day_key(now_ms);
    let mut histories = vec![];
    let mut reported_today = String::new();
    let list = match devices {
        Value::Array(items) => items.clone(),
        _ => return Err(String::from(ERR_DEVICES_NOT_ITERABLE)),
    };
    for record in list {
        let normalized =
            normalize_record_history_fields(&record, &Value::String(iso_from_ms(now_ms as i64)))?;
        let all_time = truthy_or(
            prop(&record, "allTime"),
            prop(&prop(&record, "periods"), "allTime"),
        );
        let all_time_total_raw = nullish_or(
            prop(&all_time, "totalTokens"),
            prop(&all_time, "total_tokens"),
        );
        let mut total_tokens = if strict_eq(
            &prop(&record, "allTimeTokensUnavailable"),
            &Value::Bool(true),
        ) {
            f64::NAN
        } else {
            as_number(&all_time_total_raw, f64::NAN)
        };
        if total_tokens == 0.0
            && ["today", "month"].iter().any(|name| {
                let period = truthy_or(prop(&record, name), prop(&prop(&record, "periods"), name));
                as_number(
                    &nullish_or(prop(&period, "totalTokens"), prop(&period, "total_tokens")),
                    0.0,
                ) > 0.0
            })
        {
            total_tokens = f64::NAN;
        }
        if !has_own(&normalized, "history") || prop(&normalized, "history").is_null() {
            if !total_tokens.is_finite() || math_round(total_tokens) > 0.0 {
                let mut summary = Map::new();
                insert_js(
                    &mut summary,
                    String::from("activeDaysComplete"),
                    Value::Bool(false),
                );
                let mut sentinel = Map::new();
                insert_js(&mut sentinel, String::from("daily"), Value::Array(vec![]));
                insert_js(&mut sentinel, String::from("monthly"), Value::Array(vec![]));
                insert_js(
                    &mut sentinel,
                    String::from("summary"),
                    Value::Object(summary),
                );
                histories.push(Value::Object(sentinel));
            }
            continue;
        }
        let history = prop(&normalized, "history");
        let empty_evidence = !strict_eq(
            &prop_path(&history, &["summary", "activeDaysComplete"]),
            &Value::Bool(true),
        ) && total_tokens == 0.0
            && num_value(&prop(&prop(&history, "daily"), "length")) == 0.0
            && num_value(&prop(&prop(&history, "monthly"), "length")) == 0.0
            && !truthy(&prop(&prop(&history, "dailyTotals"), "length"))
            && !truthy(&prop(&history, "dailyTotalsOmitted"))
            && as_number(&prop_path(&history, &["summary", "activeDays"]), 0.0) == 0.0
            && as_number(&prop_path(&history, &["summary", "totalTokens"]), 0.0) == 0.0;
        if empty_evidence {
            continue;
        }
        histories.push(history.clone());
        if num_value(&prop(&prop(&history, "daily"), "length")) == 0.0 {
            continue;
        }
        let reported =
            calendar_day_key(&prop_path(&normalized, &["periodWindows", "today", "key"]));
        if reported.is_empty() {
            continue;
        }
        let expired = is_period_expired_inner(
            &normalized,
            &Value::String(String::from("today")),
            &crate::js::number(now_ms),
        )?;
        let floor = if truthy(&expired) {
            crate::history_port::day_key_add_days(
                Value::String(reported.clone()),
                crate::js::number(1.0),
            )?
            .as_str()
            .unwrap_or("")
            .to_string()
        } else {
            reported
        };
        if floor > reported_today && is_plausible_producer_day(&floor, now_ms) {
            reported_today = floor;
        }
    }
    let today = if !explicit_today.is_empty() {
        explicit_today
    } else if !reported_today.is_empty() {
        reported_today
    } else {
        clock_today
    };
    let mut merge_options = Map::new();
    insert_js(
        &mut merge_options,
        String::from("todayKey"),
        Value::String(today),
    );
    crate::history_port::merge_histories(Value::Array(histories), Value::Object(merge_options))
}

// ---- period addition, aggregation, and deltas -------------------------------------

fn clone_session_for_merge(session: &Value) -> Value {
    let mut copy = spread_object(session);
    if hidden(session, HIDDEN_LIVE_SOURCE) {
        mark_hidden(&mut copy, HIDDEN_LIVE_SOURCE);
    }
    for field in ["models", "modelCosts", "providers"] {
        let value = prop(session, field);
        if truthy(&value) && type_of(&value) == "object" {
            set_prop(&mut copy, field, spread_object(&value));
        }
    }
    let components = prop(session, "modelTokenComponents");
    if truthy(&components) && type_of(&components) == "object" {
        let mut copied = Value::Object(Map::new());
        for (model, row) in object_entries(&components) {
            set_prop(
                &mut copied,
                &model,
                if truthy(&row) && type_of(&row) == "object" {
                    spread_object(&row)
                } else {
                    row
                },
            );
        }
        set_prop(&mut copy, "modelTokenComponents", copied);
    }
    copy
}

fn add_period_into_inner(
    target: &mut Value,
    source: &Value,
    copy_normalized_sessions: bool,
) -> Result<(), String> {
    if target.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'capabilities')",
        ));
    }
    if is_undefined(target) {
        return Err(String::from(
            "Cannot read properties of undefined (reading 'capabilities')",
        ));
    }
    let capabilities_value = prop(target, "capabilities");
    if capabilities_value.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'tokenComponents')",
        ));
    }
    if is_undefined(&capabilities_value) {
        return Err(String::from(
            "Cannot read properties of undefined (reading 'tokenComponents')",
        ));
    }
    if source.is_null() {
        return Err(String::from(ERR_NULL_TOTAL_TOKENS));
    }
    if is_undefined(source) {
        return Err(String::from(ERR_UNDEFINED_TOTAL_TOKENS));
    }
    let token_components = strict_eq(
        &prop_path(target, &["capabilities", "tokenComponents"]),
        &Value::Bool(true),
    ) && strict_eq(
        &prop_path(source, &["capabilities", "tokenComponents"]),
        &Value::Bool(true),
    );
    let throughput_capability = strict_eq(
        &prop_path(target, &["capabilities", "throughput"]),
        &Value::Bool(true),
    ) && strict_eq(
        &prop_path(source, &["capabilities", "throughput"]),
        &Value::Bool(true),
    );
    if let Some(capabilities) = nested_object_mut(target, "capabilities") {
        set_prop(
            capabilities,
            "tokenComponents",
            Value::Bool(token_components),
        );
        set_prop(
            capabilities,
            "throughput",
            Value::Bool(throughput_capability),
        );
    }
    for key in [
        "totalTokens",
        "costUsd",
        "cacheReadTokens",
        "cacheWriteTokens",
        "outputTokens",
        "unclassifiedTokens",
        "timedTokens",
        "timedOutputTokens",
        "timedDurationMs",
    ] {
        add_numeric_field(target, key, num_value(&prop(source, key)));
    }
    add_unpriced_tokens(target, source, num_value(&prop(source, "totalTokens")));
    merge_unpriced_maps(target, source)?;
    if !truthy(&prop(source, "modelThroughput")) {
        delete_prop(target, "modelThroughput");
    }
    if truthy(&prop(target, "modelThroughput")) {
        for (model, counters) in object_entries(&prop(source, "modelThroughput")) {
            if !matches!(
                prop_ref(&prop(target, "modelThroughput"), &model),
                Some(Value::Object(_))
            ) {
                let mut zero = Map::new();
                for field in ["timedTokens", "timedOutputTokens", "timedDurationMs"] {
                    insert_js(&mut zero, String::from(field), crate::js::number(0.0));
                }
                set_nested_prop(target, "modelThroughput", &model, Value::Object(zero));
            }
            if let Some(all) = nested_object_mut(target, "modelThroughput")
                && let Some(merged) = nested_object_mut(all, &model)
            {
                for field in ["timedTokens", "timedOutputTokens", "timedDurationMs"] {
                    add_numeric_field(merged, field, num_value(&prop(&counters, field)));
                }
            }
        }
    }
    for (client, tokens) in object_entries(&prop(source, "clients")) {
        if let Some(clients) = nested_object_mut(target, "clients") {
            let current = truthy_number_or_zero(&prop(clients, &client));
            set_prop(
                clients,
                &client,
                crate::js::number(current + num_value(&tokens)),
            );
        }
        for (source_field, target_field) in [
            ("clientCacheReads", "clientCacheReads"),
            ("clientCacheWrites", "clientCacheWrites"),
            ("clientOutputs", "clientOutputs"),
            ("clientUnclassifiedTokens", "clientUnclassifiedTokens"),
        ] {
            let amount = prop(&prop(source, source_field), &client);
            if truthy(&amount)
                && let Some(map) = nested_object_mut(target, target_field)
            {
                let current = truthy_number_or_zero(&prop(map, &client));
                set_prop(
                    map,
                    &client,
                    crate::js::number(current + num_value(&amount)),
                );
            }
        }
    }
    for (client, cost) in object_entries(&prop(source, "clientCosts")) {
        if let Some(costs) = nested_object_mut(target, "clientCosts") {
            let current = truthy_number_or_zero(&prop(costs, &client));
            set_prop(
                costs,
                &client,
                crate::js::number(current + num_value(&cost)),
            );
        }
    }
    for (model, tokens) in object_entries(&prop(source, "models")) {
        if let Some(models) = nested_object_mut(target, "models") {
            let current = truthy_number_or_zero(&prop(models, &model));
            set_prop(
                models,
                &model,
                crate::js::number(current + num_value(&tokens)),
            );
        }
        for field in [
            "modelCacheReads",
            "modelCacheWrites",
            "modelOutputs",
            "modelUnclassifiedTokens",
        ] {
            let amount = prop(&prop(source, field), &model);
            if truthy(&amount)
                && let Some(map) = nested_object_mut(target, field)
            {
                let current = truthy_number_or_zero(&prop(map, &model));
                set_prop(map, &model, crate::js::number(current + num_value(&amount)));
            }
        }
    }
    for (model, cost) in object_entries(&prop(source, "modelCosts")) {
        if let Some(costs) = nested_object_mut(target, "modelCosts") {
            let current = truthy_number_or_zero(&prop(costs, &model));
            set_prop(costs, &model, crate::js::number(current + num_value(&cost)));
        }
    }
    for (client, models) in object_entries(&prop(source, "clientModels")) {
        if !matches!(
            prop_ref(&prop(target, "clientModels"), &client),
            Some(Value::Object(_))
        ) {
            set_nested_prop(target, "clientModels", &client, Value::Object(Map::new()));
        }
        for (model, tokens) in object_entries(&models) {
            if let Some(clients) = nested_object_mut(target, "clientModels")
                && let Some(target_models) = nested_object_mut(clients, &client)
            {
                let current = truthy_number_or_zero(&prop(target_models, &model));
                set_prop(
                    target_models,
                    &model,
                    crate::js::number(current + num_value(&tokens)),
                );
            }
        }
    }
    for (client, models) in object_entries(&prop(source, "clientModelCosts")) {
        if !matches!(
            prop_ref(&prop(target, "clientModelCosts"), &client),
            Some(Value::Object(_))
        ) {
            set_nested_prop(
                target,
                "clientModelCosts",
                &client,
                Value::Object(Map::new()),
            );
        }
        for (model, cost) in object_entries(&models) {
            if let Some(clients) = nested_object_mut(target, "clientModelCosts")
                && let Some(target_costs) = nested_object_mut(clients, &client)
            {
                let current = truthy_number_or_zero(&prop(target_costs, &model));
                set_prop(
                    target_costs,
                    &model,
                    crate::js::number(current + num_value(&cost)),
                );
            }
        }
    }
    for (key, project) in object_entries(&prop(source, "projects")) {
        if let Some(projects) = nested_object_mut(target, "projects") {
            add_project_into(projects, &key, &project)?;
        }
    }
    if copy_normalized_sessions {
        for (key, session) in object_entries(&prop(source, "sessions")) {
            let existing_exists = truthy(&prop(&prop(target, "sessions"), &key));
            if existing_exists {
                if let Some(sessions) = nested_object_mut(target, "sessions")
                    && let Some(existing) = nested_object_mut(sessions, &key)
                {
                    merge_session(existing, &session, &undefined())?;
                }
            } else if truthy(&prop(&session, "liveActivity")) {
                add_session(target, &session, &undefined())?;
            } else {
                let mut copy = clone_session_for_merge(&session);
                if truthy(&prop(&session, "promptCache")) {
                    set_prop(
                        &mut copy,
                        "promptCache",
                        spread_object(&prop(&session, "promptCache")),
                    );
                }
                if let Some(sessions) = nested_object_mut(target, "sessions") {
                    set_prop(sessions, &key, copy);
                }
            }
        }
    } else {
        for session in object_values(&prop(source, "sessions")) {
            add_session(target, &session, &undefined())?;
        }
    }
    Ok(())
}

fn merge_periods_inner(periods: &[Value]) -> Result<Value, String> {
    let mut target = empty_period_inner();
    for period in periods {
        if truthy(period) {
            let normalized = normalize_period_inner(period, &Value::Object(Map::new()))?;
            add_period_into_inner(&mut target, &normalized, false)?;
        }
    }
    Ok(target)
}

fn is_period_expired_inner(
    record: &Value,
    period_name: &Value,
    now_ms: &Value,
) -> Result<Value, String> {
    if period_name.as_str() == Some("allTime") {
        return Ok(Value::Bool(false));
    }
    let name = period_name.as_str().unwrap_or("");
    let ends_at = prop_path(record, &["periodWindows", name, "endsAt"]);
    if truthy(&ends_at) {
        let end_ms = timestamp_ms(&ends_at);
        if end_ms > 0.0 {
            return Ok(Value::Bool(num_value(now_ms) >= end_ms));
        }
    }
    let Some(recorded) = record_date_ms(record) else {
        return Ok(Value::Bool(false));
    };
    let now_date = date_constructor_ms_wire(now_ms).unwrap_or(0);
    if name == "today" {
        Ok(Value::Bool(utc_day_key(recorded) != utc_day_key(now_date)))
    } else if name == "month" {
        Ok(Value::Bool(
            utc_month_key(recorded) != utc_month_key(now_date),
        ))
    } else {
        Ok(Value::Bool(false))
    }
}

fn fixed6(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    jssemantics::string_to_number(&format!("{value:.6}"))
}

fn aggregate_devices_inner(
    devices: &Value,
    stale_after_ms: &Value,
    now_ms_value: &Value,
    _options: &Value,
) -> Result<Value, String> {
    if _options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'normalizeRecord')",
        ));
    }
    let list = match devices {
        Value::Array(items) => items.clone(),
        _ => return Err(String::from(ERR_DEVICES_NOT_ITERABLE)),
    };
    let now = if is_undefined(now_ms_value) {
        pinned::now_ms()
    } else {
        num_value(now_ms_value)
    };
    let mut aggregate = Map::new();
    insert_js(
        &mut aggregate,
        String::from("updatedAt"),
        Value::String(iso_from_ms(pinned::now_ms() as i64)),
    );
    let mut periods = Map::new();
    for period_name in PERIODS {
        insert_js(
            &mut periods,
            String::from(period_name),
            empty_period_inner(),
        );
    }
    insert_js(
        &mut aggregate,
        String::from("periods"),
        Value::Object(periods),
    );
    insert_js(
        &mut aggregate,
        String::from("devices"),
        Value::Array(vec![]),
    );
    insert_js(
        &mut aggregate,
        String::from("projectsIncomplete"),
        Value::Bool(false),
    );
    let mut aggregate = Value::Object(aggregate);
    let mut device_values = vec![];
    let mut session_details = Value::Object(Map::new());
    let mut period_projects = Value::Object(Map::new());
    for record in list {
        let normalized = normalize_device_record_inner(&record, &Value::Object(Map::new()))?;
        let stamp = truthy_or(
            prop(&normalized, "receivedAt"),
            truthy_or(prop(&normalized, "updatedAt"), crate::js::number(0.0)),
        );
        let age_ms = now - date_parse_ms(&stamp);
        let stale_after = crate::syncuploadinterval_port::stale_after_ms_for_sync_upload(
            prop(&normalized, "syncUploadIntervalMs"),
            Some(stale_after_ms.clone()),
        )?;
        let stale_after_num = num_value(&stale_after);
        let stale = if age_ms.is_finite() && stale_after_num > 0.0 {
            age_ms > stale_after_num
        } else {
            false
        };
        let mut device = Map::new();
        for key in ["deviceId", "hostname"] {
            insert_js(&mut device, String::from(key), prop(&normalized, key));
        }
        if has_own(&normalized, "deviceKind") {
            insert_js(
                &mut device,
                String::from("deviceKind"),
                prop(&normalized, "deviceKind"),
            );
        }
        insert_js(
            &mut device,
            String::from("platform"),
            prop(&normalized, "platform"),
        );
        for key in ["osName", "osVersion"] {
            if has_own(&normalized, key) {
                insert_js(&mut device, String::from(key), prop(&normalized, key));
            }
        }
        for key in ["agentVersion", "agentRuntime", "updatedAt", "receivedAt"] {
            insert_js(&mut device, String::from(key), prop(&normalized, key));
        }
        insert_js(
            &mut device,
            String::from("ageMs"),
            if age_ms.is_finite() {
                crate::js::number(age_ms)
            } else {
                Value::Null
            },
        );
        insert_js(&mut device, String::from("stale"), Value::Bool(stale));
        for key in [
            "trackedClients",
            "clientStatus",
            "clientHealth",
            "wslStatus",
            "projectsEnabled",
            "allTimeProjectsOmitted",
            "allTimeProjectsIncomplete",
            "sessionDetailsOmitted",
            "periodProjectsOmitted",
            "syncUploadIntervalMs",
            "periodWindows",
        ] {
            if has_own(&normalized, key) {
                insert_js(&mut device, String::from(key), prop(&normalized, key));
            }
        }
        insert_js(
            &mut device,
            String::from("periods"),
            prop(&normalized, "periods"),
        );
        insert_js(
            &mut device,
            String::from("limits"),
            prop(&normalized, "limits"),
        );
        device_values.push(Value::Object(device));
        if strict_eq(
            &prop(&normalized, "allTimeProjectsOmitted"),
            &Value::Bool(true),
        ) || strict_eq(
            &prop(&normalized, "allTimeProjectsIncomplete"),
            &Value::Bool(true),
        ) || (strict_eq(&prop(&normalized, "projectsEnabled"), &Value::Bool(false))
            && num_value(&prop_path(
                &normalized,
                &["periods", "allTime", "totalTokens"],
            )) > 0.0)
        {
            set_prop(&mut aggregate, "projectsIncomplete", Value::Bool(true));
        }
        for (target_map, field) in [
            (&mut session_details, "sessionDetailsOmitted"),
            (&mut period_projects, "periodProjectsOmitted"),
        ] {
            for (period_name, count) in object_entries(&prop(&normalized, field)) {
                if truthy(&is_period_expired_inner(
                    &normalized,
                    &Value::String(period_name.clone()),
                    &crate::js::number(now),
                )?) {
                    continue;
                }
                let current = truthy_number_or_zero(&prop(target_map, &period_name));
                set_prop(
                    target_map,
                    &period_name,
                    crate::js::number(current + num_value(&count)),
                );
            }
        }
        for period_name in PERIODS {
            if truthy(&is_period_expired_inner(
                &normalized,
                &Value::String(String::from(period_name)),
                &crate::js::number(now),
            )?) {
                continue;
            }
            let copy_sessions = period_name == "month"
                && strict_eq(
                    &prop(_options, "copyNormalizedMonthSessions"),
                    &Value::Bool(true),
                );
            if let Some(periods_map) = nested_object_mut(&mut aggregate, "periods")
                && let Some(target) = nested_object_mut(periods_map, period_name)
            {
                add_period_into_inner(
                    target,
                    &prop_path(&normalized, &["periods", period_name]),
                    copy_sessions,
                )?;
            }
        }
    }
    device_values.sort_by(|a, b| {
        jssemantics::utf16_cmp(
            prop(a, "deviceId").as_str().unwrap_or(""),
            prop(b, "deviceId").as_str().unwrap_or(""),
        )
    });
    set_prop(&mut aggregate, "devices", Value::Array(device_values));
    let limits = crate::limitscore_port::aggregate_limits(
        prop(&aggregate, "devices"),
        stale_after_ms.clone(),
        crate::js::number(now),
    )?;
    set_prop(&mut aggregate, "limits", limits);
    if !object_keys(&session_details).is_empty() {
        set_prop(&mut aggregate, "sessionDetailsOmitted", session_details);
    }
    if !object_keys(&period_projects).is_empty() {
        set_prop(&mut aggregate, "periodProjectsOmitted", period_projects);
    }
    if let Some(periods_map) = nested_object_mut(&mut aggregate, "periods") {
        for period_name in PERIODS {
            if let Some(period) = nested_object_mut(periods_map, period_name) {
                let total = math_round(num_value(&prop(period, "totalTokens")));
                set_prop(period, "totalTokens", crate::js::number(total));
                let cost = fixed6(num_value(&prop(period, "costUsd")));
                set_prop(period, "costUsd", crate::js::number(cost));
                for field in ["clientCosts", "modelCosts"] {
                    let entries = object_entries(&prop(period, field));
                    if let Some(map) = nested_object_mut(period, field) {
                        for (key, value) in entries {
                            set_prop(map, &key, crate::js::number(fixed6(num_value(&value))));
                        }
                    }
                }
                let nested_entries = object_entries(&prop(period, "clientModelCosts"));
                if let Some(clients) = nested_object_mut(period, "clientModelCosts") {
                    for (client, models) in nested_entries {
                        let model_entries = object_entries(&models);
                        if let Some(model_map) = nested_object_mut(clients, &client) {
                            for (model, cost) in model_entries {
                                set_prop(
                                    model_map,
                                    &model,
                                    crate::js::number(fixed6(num_value(&cost))),
                                );
                            }
                        }
                    }
                }
                let project_entries = object_entries(&prop(period, "projects"));
                if let Some(projects) = nested_object_mut(period, "projects") {
                    for (key, project) in project_entries {
                        if let Some(target_project) = nested_object_mut(projects, &key) {
                            let cost = fixed6(num_value(&prop(&project, "costUsd")));
                            set_prop(target_project, "costUsd", crate::js::number(cost));
                        }
                    }
                }
                let session_entries = object_entries(&prop(period, "sessions"));
                if let Some(sessions) = nested_object_mut(period, "sessions") {
                    for (key, session) in session_entries {
                        if let Some(target_session) = nested_object_mut(sessions, &key) {
                            let cost = fixed6(num_value(&prop(&session, "costUsd")));
                            set_prop(target_session, "costUsd", crate::js::number(cost));
                            let cost_entries = object_entries(&prop(&session, "modelCosts"));
                            if let Some(model_costs) =
                                nested_object_mut(target_session, "modelCosts")
                            {
                                for (model, cost) in cost_entries {
                                    set_prop(
                                        model_costs,
                                        &model,
                                        crate::js::number(fixed6(num_value(&cost))),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(aggregate)
}

// ---- shells and recursive deltas ---------------------------------------------------

fn copy_string_map(map: &Value) -> Value {
    if truthy(map) && type_of(map) == "object" {
        spread_object(map)
    } else {
        map.clone()
    }
}

fn copy_nested_map(map: &Value) -> Value {
    if !truthy(map) || type_of(map) != "object" {
        return map.clone();
    }
    let mut copy = Value::Object(Map::new());
    for (key, value) in object_entries(map) {
        set_prop(
            &mut copy,
            &key,
            if truthy(&value) && type_of(&value) == "object" {
                spread_object(&value)
            } else {
                value
            },
        );
    }
    copy
}

fn copy_projects(projects: &Value) -> Value {
    let mut copy = Value::Object(Map::new());
    for (key, project) in object_entries(projects) {
        if !truthy(&project) || type_of(&project) != "object" {
            continue;
        }
        let mut project_copy = spread_object(&project);
        let clients = prop(&project, "clients");
        set_prop(
            &mut project_copy,
            "clients",
            if truthy(&clients) && type_of(&clients) == "object" {
                spread_object(&clients)
            } else {
                Value::Object(Map::new())
            },
        );
        let models = prop(&project, "models");
        if truthy(&models) && type_of(&models) == "object" {
            set_prop(&mut project_copy, "models", spread_object(&models));
        }
        set_prop(&mut copy, &key, project_copy);
    }
    copy
}

fn adopt_normalized_period(base: &Value) -> Value {
    let mut period = spread_object(base);
    let mut capabilities = Map::new();
    insert_js(
        &mut capabilities,
        String::from("tokenComponents"),
        Value::Bool(strict_eq(
            &prop_path(base, &["capabilities", "tokenComponents"]),
            &Value::Bool(true),
        )),
    );
    insert_js(
        &mut capabilities,
        String::from("throughput"),
        Value::Bool(strict_eq(
            &prop_path(base, &["capabilities", "throughput"]),
            &Value::Bool(true),
        )),
    );
    set_prop(&mut period, "capabilities", Value::Object(capabilities));
    for field in [
        "clients",
        "clientCosts",
        "clientCacheReads",
        "clientCacheWrites",
        "clientOutputs",
        "clientUnclassifiedTokens",
        "clientUnpricedTokens",
        "models",
        "modelCosts",
        "modelCacheReads",
        "modelCacheWrites",
        "modelOutputs",
        "modelUnclassifiedTokens",
        "modelUnpricedTokens",
    ] {
        set_prop(&mut period, field, copy_string_map(&prop(base, field)));
    }
    for field in [
        "clientModels",
        "clientModelCosts",
        "clientModelUnpricedTokens",
    ] {
        set_prop(&mut period, field, copy_nested_map(&prop(base, field)));
    }
    if truthy(&prop(base, "modelThroughput")) {
        let mut throughput = Value::Object(Map::new());
        for (model, counters) in object_entries(&prop(base, "modelThroughput")) {
            set_prop(&mut throughput, &model, spread_object(&counters));
        }
        set_prop(&mut period, "modelThroughput", throughput);
    } else {
        delete_prop(&mut period, "modelThroughput");
    }
    set_prop(
        &mut period,
        "projects",
        copy_projects(&prop(base, "projects")),
    );
    set_prop(&mut period, "sessions", Value::Object(Map::new()));
    for (key, value) in object_entries(&period.clone()) {
        if is_undefined(&value) {
            delete_prop(&mut period, &key);
        }
    }
    period
}

fn reuse_unchanged_session(session: &Value) -> Result<Value, String> {
    let mut copy = clone_session_for_merge(session);
    mark_hidden(&mut copy, HIDDEN_REUSED_SESSION);
    delete_prop(&mut copy, "parentSessionId");
    delete_prop(&mut copy, "parentClient");
    let source = if truthy(&prop(session, "parentSessionId")) {
        session.clone()
    } else {
        Value::Object(Map::new())
    };
    apply_parent_link(&mut copy, &source)?;
    if reasoning_effort_client(&prop(session, "client"))? {
        let retained_at = timestamp_ms(&prop(session, "lastUsedAt"));
        if retained_at > 0.0 {
            if has_own(session, "reasoningEffort") {
                let effort = normalize_reasoning_effort_inner(&prop(session, "reasoningEffort"))?;
                set_prop(&mut copy, "reasoningEffort", effort);
            } else {
                delete_prop(&mut copy, "reasoningEffort");
            }
        } else if !has_own(session, "reasoningEffort") {
            delete_prop(&mut copy, "reasoningEffort");
        }
    }
    Ok(copy)
}

fn detach_sessions(sessions: &Value) -> Result<Value, String> {
    let mut copy = Value::Object(Map::new());
    for (key, session) in object_entries(sessions) {
        let value = if truthy(&session)
            && type_of(&session) == "object"
            && truthy(&prop(&session, "client"))
            && truthy(&prop(&session, "sessionId"))
        {
            reuse_unchanged_session(&session)?
        } else {
            session
        };
        set_prop(&mut copy, &key, value);
    }
    Ok(copy)
}

fn normalized_overlay_changes_merge(period: &Value) -> bool {
    if !truthy(period) || type_of(period) != "object" {
        return false;
    }
    for field in [
        "totalTokens",
        "costUsd",
        "unpricedTokens",
        "cacheReadTokens",
        "cacheWriteTokens",
        "outputTokens",
        "unclassifiedTokens",
        "timedTokens",
        "timedOutputTokens",
        "timedDurationMs",
    ] {
        if as_number(&prop(period, field), 0.0) != 0.0 {
            return true;
        }
    }
    for field in [
        "sessions",
        "clients",
        "clientCosts",
        "clientCacheReads",
        "clientCacheWrites",
        "clientOutputs",
        "clientUnclassifiedTokens",
        "clientUnpricedTokens",
        "models",
        "modelCosts",
        "modelCacheReads",
        "modelCacheWrites",
        "modelOutputs",
        "modelUnclassifiedTokens",
        "modelUnpricedTokens",
        "clientModels",
        "clientModelCosts",
        "clientModelUnpricedTokens",
        "projects",
        "modelThroughput",
    ] {
        let value = prop(period, field);
        if truthy(&value) && type_of(&value) == "object" && !object_keys(&value).is_empty() {
            return true;
        }
    }
    if strict_eq(
        &prop_path(period, &["capabilities", "tokenComponents"]),
        &Value::Bool(false),
    ) || strict_eq(
        &prop_path(period, &["capabilities", "throughput"]),
        &Value::Bool(false),
    ) {
        return true;
    }
    !truthy(&prop(period, "modelThroughput"))
}

fn session_as_merged(session: &Value) -> Result<Value, String> {
    let key = session_key(&prop(session, "client"), &prop(session, "sessionId"));
    let normalized = normalize_session_inner(session, &Value::String(key))?;
    if normalized.is_null() {
        return Ok(Value::Null);
    }
    let mut merged = empty_session(
        prop(&normalized, "client").as_str().unwrap_or(""),
        prop(&normalized, "sessionId").as_str().unwrap_or(""),
    );
    merge_session(&mut merged, &normalized, &undefined())?;
    Ok(merged)
}

fn merge_normalized_periods_inner(base: &Value, extra: &Value) -> Result<Value, String> {
    if !truthy(base) || type_of(base) != "object" {
        return merge_periods_inner(std::slice::from_ref(extra));
    }
    let mut target = adopt_normalized_period(base);
    let from_delta = hidden(base, HIDDEN_DELTA_RESULT);
    let mut touched = vec![];
    if from_delta {
        for (key, session) in object_entries(&prop(base, "sessions")) {
            if !hidden(&session, HIDDEN_REUSED_SESSION) {
                touched.push((key, session));
            }
        }
    }
    if from_delta || hidden(base, HIDDEN_SHELLED_PERIOD) {
        set_prop(
            &mut target,
            "sessions",
            spread_object(&prop(base, "sessions")),
        );
    } else {
        set_prop(
            &mut target,
            "sessions",
            detach_sessions(&prop(base, "sessions"))?,
        );
    }
    for (key, session) in touched {
        let merged = session_as_merged(&session)?;
        if merged.is_null() {
            if let Some(sessions) = nested_object_mut(&mut target, "sessions") {
                delete_prop(sessions, &key);
            }
            continue;
        }
        let merged_key = session_key(&prop(&merged, "client"), &prop(&merged, "sessionId"));
        if !merged_key.is_empty()
            && merged_key != key
            && let Some(sessions) = nested_object_mut(&mut target, "sessions")
        {
            delete_prop(sessions, &key);
        }
        if let Some(sessions) = nested_object_mut(&mut target, "sessions") {
            set_prop(
                sessions,
                if merged_key.is_empty() {
                    &key
                } else {
                    &merged_key
                },
                merged,
            );
        }
    }
    if truthy(extra) && type_of(extra) == "object" {
        let normalized_extra = normalize_period_inner(extra, &Value::Object(Map::new()))?;
        if normalized_overlay_changes_merge(&normalized_extra) {
            for session in object_values(&prop(&normalized_extra, "sessions")) {
                let key = session_key(&prop(&session, "client"), &prop(&session, "sessionId"));
                let existing = prop(&prop(&target, "sessions"), &key);
                if !key.is_empty() && truthy(&existing) {
                    let copy = clone_session_for_merge(&existing);
                    if let Some(sessions) = nested_object_mut(&mut target, "sessions") {
                        set_prop(sessions, &key, copy);
                    }
                }
            }
            add_period_into_inner(&mut target, &normalized_extra, false)?;
        }
    }
    mark_hidden(&mut target, HIDDEN_SHELLED_PERIOD);
    Ok(target)
}

fn delta_value(base: &Value, fresh: &Value, anchor: &Value, key: &str) -> Result<Value, String> {
    if key == "promptCache" {
        return Ok(if is_undefined(fresh) {
            base.clone()
        } else {
            normalize_prompt_cache(fresh)
        });
    }
    if key == "latestModel" {
        return Ok(if is_undefined(fresh) {
            base.clone()
        } else {
            fresh.clone()
        });
    }
    if key == "reasoningEffort" {
        return Ok(if is_undefined(fresh) {
            base.clone()
        } else {
            normalize_reasoning_effort_inner(fresh)?
        });
    }
    if key == "tokenComponents" {
        return Ok(Value::Bool(
            strict_eq(base, &Value::Bool(true)) && strict_eq(fresh, &Value::Bool(true)),
        ));
    }
    if key == "throughput" {
        return Ok(Value::Bool(
            strict_eq(base, &Value::Bool(true))
                && strict_eq(fresh, &Value::Bool(true))
                && strict_eq(anchor, &Value::Bool(true)),
        ));
    }
    if key == "startedAt" || key == "lastUsedAt" {
        let base_ms = timestamp_ms(base);
        let fresh_ms = timestamp_ms(fresh);
        if base_ms != 0.0 && fresh_ms != 0.0 {
            let choose_base = if key == "startedAt" {
                base_ms <= fresh_ms
            } else {
                base_ms >= fresh_ms
            };
            return Ok(if choose_base {
                base.clone()
            } else {
                fresh.clone()
            });
        }
        return Ok(if truthy(base) {
            base.clone()
        } else if truthy(fresh) {
            fresh.clone()
        } else {
            Value::String(String::new())
        });
    }
    if !is_nullish(base)
        && is_nullish(fresh)
        && is_nullish(anchor)
        && type_of(base) == "object"
        && !matches!(base, Value::Array(_))
    {
        if truthy(&prop(base, "client")) && truthy(&prop(base, "sessionId")) {
            return reuse_unchanged_session(base);
        }
        return Ok(base.clone());
    }
    let sample = if !is_nullish(base) {
        base.clone()
    } else if !is_nullish(fresh) {
        fresh.clone()
    } else {
        anchor.clone()
    };
    if type_of(&sample) == "number" {
        return Ok(crate::js::number(js_max(
            0.0,
            as_number(base, 0.0) + as_number(fresh, 0.0) - as_number(anchor, 0.0),
        )));
    }
    if type_of(&sample) == "string" {
        return Ok(if !is_nullish(base) {
            base.clone()
        } else {
            fresh.clone()
        });
    }
    if truthy(&sample) && type_of(&sample) == "object" {
        let keys: Vec<String> = if is_nullish(fresh) && is_nullish(anchor) {
            object_keys(base)
        } else {
            let mut keys = vec![];
            for source in [base, fresh, anchor] {
                for key in object_keys(source) {
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
            }
            keys
        };
        let mut result = Value::Object(Map::new());
        for child_key in keys {
            let child = delta_value(
                &prop(base, &child_key),
                &prop(fresh, &child_key),
                &prop(anchor, &child_key),
                &child_key,
            )?;
            set_prop(&mut result, &child_key, child);
        }
        if truthy(&prop(&sample, "client")) && truthy(&prop(&sample, "sessionId")) {
            if truthy(&prop(&result, "modelTokenComponents"))
                && (as_number(&prop(fresh, "totalTokens"), 0.0) > 0.0
                    || as_number(&prop(anchor, "totalTokens"), 0.0) > 0.0)
            {
                let complete = [base, fresh, anchor].iter().all(|session| {
                    !truthy(session)
                        || as_number(&prop(session, "totalTokens"), 0.0) == 0.0
                        || object_entries(&prop(session, "models"))
                            .iter()
                            .all(|(model, tokens)| {
                                num_value(tokens) == 0.0
                                    || strict_eq(
                                        &prop_path(
                                            session,
                                            &["modelTokenComponents", model, "totalTokens"],
                                        ),
                                        tokens,
                                    )
                            })
                });
                let mut models: Vec<String> = vec![];
                for session in [base, fresh, anchor] {
                    for model in object_keys(&prop(session, "modelTokenComponents")) {
                        if !models.contains(&model) {
                            models.push(model);
                        }
                    }
                }
                let exact = complete
                    && models.iter().all(|model| {
                        MODEL_COMPONENT_KEYS.iter().all(|field| {
                            truthy_number_or_zero(&prop_path(
                                base,
                                &["modelTokenComponents", model, field],
                            )) + truthy_number_or_zero(&prop_path(
                                fresh,
                                &["modelTokenComponents", model, field],
                            )) - truthy_number_or_zero(&prop_path(
                                anchor,
                                &["modelTokenComponents", model, field],
                            )) >= 0.0
                        })
                    });
                let client = prop(&result, "client");
                let normalizer = |model: &str| {
                    normalize_model_name_for_client_inner(
                        &Value::String(String::from(model)),
                        &client,
                    )
                };
                let components = if exact {
                    normalize_session_model_components(
                        &prop(&result, "modelTokenComponents"),
                        &result,
                        &normalizer,
                    )?
                } else {
                    None
                };
                if let Some(components) = components {
                    set_prop(&mut result, "modelTokenComponents", components);
                } else {
                    delete_prop(&mut result, "modelTokenComponents");
                }
            }
            delete_prop(&mut result, "parentSessionId");
            delete_prop(&mut result, "parentClient");
            delete_prop(&mut result, "t3ParentLink");
            let parent_source = if truthy(&prop(base, "parentSessionId")) {
                base.clone()
            } else if truthy(fresh) {
                fresh.clone()
            } else {
                Value::Object(Map::new())
            };
            apply_parent_link(&mut result, &parent_source)?;
            let fresh_model_at = timestamp_ms(&prop(fresh, "lastUsedAt"));
            let retained_model_at = timestamp_ms(&prop(base, "lastUsedAt"));
            if fresh_model_at < retained_model_at {
                if has_own(base, "latestModel") {
                    set_prop(&mut result, "latestModel", prop(base, "latestModel"));
                } else {
                    delete_prop(&mut result, "latestModel");
                }
            } else if !has_own(fresh, "latestModel") && fresh_model_at > retained_model_at {
                set_prop(&mut result, "latestModel", Value::Null);
            }
            if reasoning_effort_client(&prop(&sample, "client"))? {
                let fresh_at = timestamp_ms(&prop(fresh, "lastUsedAt"));
                let retained_at = timestamp_ms(&prop(base, "lastUsedAt"));
                if fresh_at < retained_at {
                    if has_own(base, "reasoningEffort") {
                        let effort =
                            normalize_reasoning_effort_inner(&prop(base, "reasoningEffort"))?;
                        set_prop(&mut result, "reasoningEffort", effort);
                    } else {
                        delete_prop(&mut result, "reasoningEffort");
                    }
                } else if !has_own(fresh, "reasoningEffort") {
                    if fresh_at > retained_at {
                        set_prop(&mut result, "reasoningEffort", Value::Null);
                    } else if !has_own(base, "reasoningEffort") {
                        delete_prop(&mut result, "reasoningEffort");
                    }
                }
            }
        }
        return Ok(result);
    }
    Ok(if !is_nullish(base) {
        base.clone()
    } else {
        fresh.clone()
    })
}

fn apply_period_delta_inner(
    base: &Value,
    fresh_today: &Value,
    anchor_today: &Value,
) -> Result<Value, String> {
    let mut result = delta_value(base, fresh_today, anchor_today, "")?;
    if truthy(&result) && type_of(&result) == "object" {
        mark_hidden(&mut result, HIDDEN_DELTA_RESULT);
    }
    if truthy(&result)
        && (!truthy(&prop(base, "modelThroughput"))
            || !truthy(&prop(fresh_today, "modelThroughput"))
            || !truthy(&prop(anchor_today, "modelThroughput")))
    {
        delete_prop(&mut result, "modelThroughput");
    }
    if truthy(&result) && type_of(&result) == "object" && has_own(&result, "sessions") {
        let filtered = crate::reasonixsessionguard_port::filter_reasonix_synthetic_sessions(prop(
            &result, "sessions",
        ))?;
        set_prop(&mut result, "sessions", filtered);
    }
    Ok(result)
}

// ---- stripping session text ---------------------------------------------------------

fn strip_session_text_from_period_inner(
    period: &Value,
    preserve_session_titles: bool,
) -> Result<Value, String> {
    if !truthy(period)
        || type_of(period) != "object"
        || !truthy(&prop(period, "sessions"))
        || type_of(&prop(period, "sessions")) != "object"
    {
        return Ok(period.clone());
    }
    let mut sessions = Value::Object(Map::new());
    for (key, value) in object_entries(&prop(period, "sessions")) {
        if !truthy(&value) || type_of(&value) != "object" {
            set_prop(&mut sessions, &key, value);
            continue;
        }
        let mut session = spread_object(&value);
        for field in SESSION_TEXT_KEYS {
            delete_prop(&mut session, field);
        }
        if preserve_session_titles
            && matches!(prop(&value, "title"), Value::String(_))
            && truthy(&prop(&value, "title"))
        {
            set_prop(
                &mut session,
                "title",
                Value::String(normalize_session_title(&prop(&value, "title"))),
            );
        }
        set_prop(&mut sessions, &key, session);
    }
    let mut out = spread_object(period);
    set_prop(&mut out, "sessions", sessions);
    Ok(out)
}

fn strip_session_text_from_device_record_inner(
    record: &Value,
    preserve_session_titles: bool,
) -> Result<Value, String> {
    if !truthy(record) || type_of(record) != "object" {
        return Ok(record.clone());
    }
    let mut stripped = spread_object(record);
    for period_name in PERIODS {
        if has_own(&stripped, period_name) {
            let value = strip_session_text_from_period_inner(
                &prop(&stripped, period_name),
                preserve_session_titles,
            )?;
            set_prop(&mut stripped, period_name, value);
        }
    }
    if truthy(&prop(&stripped, "periods")) && type_of(&prop(&stripped, "periods")) == "object" {
        let mut periods = spread_object(&prop(&stripped, "periods"));
        for period_name in PERIODS {
            if has_own(&periods, period_name) {
                let value = strip_session_text_from_period_inner(
                    &prop(&periods, period_name),
                    preserve_session_titles,
                )?;
                set_prop(&mut periods, period_name, value);
            }
        }
        set_prop(&mut stripped, "periods", periods);
    }
    Ok(stripped)
}

// ---- exported variadic entry points ----------------------------------------------

fn finish(value: Value) -> Value {
    strip_hidden(&value)
}

fn opt_string(value: Option<String>) -> Value {
    value.map(Value::String).unwrap_or(Value::Null)
}

fn object_option(value: &Value) -> Value {
    if is_undefined(value) {
        Value::Object(Map::new())
    } else {
        value.clone()
    }
}

fn preserve_titles_option(value: &Value) -> bool {
    strict_eq(&prop(value, "preserveSessionTitles"), &Value::Bool(true))
}

pub fn add_period_into(args: Option<Vec<Value>>) -> Result<Value, String> {
    let mut target = arg(&args, 0);
    add_period_into_inner(&mut target, &arg(&args, 1), truthy(&arg(&args, 2)))?;
    Ok(finish(target))
}

pub fn is_period_expired(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(is_period_expired_inner(
        &arg(&args, 0),
        &arg(&args, 1),
        &arg(&args, 2),
    )?))
}

pub fn aggregate_devices(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(aggregate_devices_inner(
        &arg(&args, 0),
        &arg(&args, 1),
        &arg(&args, 2),
        &object_option(&arg(&args, 3)),
    )?))
}

pub fn aggregate_history(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(aggregate_history_inner(
        &arg(&args, 0),
        &object_option(&arg(&args, 1)),
    )?))
}

pub fn apply_period_delta(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(apply_period_delta_inner(
        &arg(&args, 0),
        &arg(&args, 1),
        &arg(&args, 2),
    )?))
}

pub fn apply_project_rollups(args: Option<Vec<Value>>) -> Result<Value, String> {
    let summary = arg(&args, 0);
    Ok(finish(apply_project_rollups_inner(&summary)?))
}

pub fn canonical_project_key(args: Option<Vec<Value>>) -> Result<Value, String> {
    crate::projectkey_port::canonical_project_key(arg(&args, 0))
}

pub fn carry_device_history(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(carry_device_history_inner(
        &arg(&args, 0),
        &arg(&args, 1),
    )))
}

pub fn restore_device_history(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(restore_device_history_inner(
        &arg(&args, 0),
        &arg(&args, 1),
    )?))
}

pub fn empty_period(_args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(empty_period_inner()))
}

pub fn extract_usage_bundle_from_tokscale(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(extract_usage_bundle_from_tokscale_inner(
        &arg(&args, 0),
        &object_option(&arg(&args, 1)),
    )?))
}

pub fn extract_usage_from_tokscale(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(extract_usage_from_tokscale_inner(&arg(&args, 0))?))
}

pub fn merge_device_record(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(merge_device_record_inner(
        &arg(&args, 0),
        &arg(&args, 1),
    )?))
}

pub fn merge_normalized_periods(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(merge_normalized_periods_inner(
        &arg(&args, 0),
        &arg(&args, 1),
    )?))
}

pub fn merge_sync_device_record(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(merge_sync_device_record_inner(
        &arg(&args, 0),
        &arg(&args, 1),
        &object_option(&arg(&args, 2)),
    )?))
}

pub fn merge_periods(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(merge_periods_inner(args.as_deref().unwrap_or(&[]))?))
}

pub fn normalize_client_name(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(opt_string(normalize_client_name_inner(&arg(&args, 0))?))
}

pub fn normalize_model_name(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(opt_string(normalize_model_name_inner(&arg(&args, 0))))
}

pub fn normalize_model_name_for_client(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(opt_string(normalize_model_name_for_client_inner(
        &arg(&args, 0),
        &arg(&args, 1),
    )?))
}

pub fn normalize_latest_model(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(opt_string(normalize_latest_model_inner(
        &arg(&args, 0),
        &arg(&args, 1),
    )?))
}

pub fn normalize_device_record(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(normalize_device_record_inner(
        &arg(&args, 0),
        &object_option(&arg(&args, 1)),
    )?))
}

pub fn normalize_period(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(normalize_period_inner(
        &arg(&args, 0),
        &object_option(&arg(&args, 1)),
    )?))
}

pub fn project_rollup_from_sessions(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(finish(project_rollup_from_sessions_inner(&arg(&args, 0))?))
}

pub fn strip_session_text_from_device_record(args: Option<Vec<Value>>) -> Result<Value, String> {
    let options = object_option(&arg(&args, 1));
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'preserveSessionTitles')",
        ));
    }
    Ok(finish(strip_session_text_from_device_record_inner(
        &arg(&args, 0),
        preserve_titles_option(&options),
    )?))
}

pub fn strip_session_text_from_period(args: Option<Vec<Value>>) -> Result<Value, String> {
    let options = object_option(&arg(&args, 1));
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'preserveSessionTitles')",
        ));
    }
    Ok(finish(strip_session_text_from_period_inner(
        &arg(&args, 0),
        preserve_titles_option(&options),
    )?))
}
