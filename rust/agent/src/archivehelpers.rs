use serde_json::{Map, Value};

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn js_number(value: f64) -> Value {
    if !value.is_finite() {
        return Value::Null;
    }
    if value == 0.0 {
        return Value::from(0);
    }
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

pub(crate) fn object_entries(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Object(map) => jssemantics::key_order(map.keys().cloned())
            .into_iter()
            .filter_map(|key| map.get(&key).map(|value| (key, value)))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn object_values(value: &Value) -> Vec<&Value> {
    object_entries(value)
        .into_iter()
        .map(|(_, value)| value)
        .collect()
}

pub(crate) fn has_own_property(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => map.contains_key(key),
        Value::Array(items) => key
            .parse::<usize>()
            .ok()
            .is_some_and(|index| index < items.len() && index.to_string() == key),
        _ => false,
    }
}

/// `Number(value || 0)`, with non-finite results clamped to zero.
pub fn number_value(value: Option<&Value>) -> f64 {
    let parsed = match value {
        Some(value) if jssemantics::truthy(value) => jssemantics::to_number(value),
        _ => 0.0,
    };
    if parsed.is_finite() { parsed } else { 0.0 }
}

pub(crate) fn js_round(value: f64) -> f64 {
    if !value.is_finite() || value == 0.0 {
        return value;
    }
    if (-0.5..0.0).contains(&value) {
        return -0.0;
    }
    (value + 0.5).floor()
}

/// Input tokens reconstructed for an archived row, clamped at zero when the
/// total is smaller than the sum of the separately accounted components.
pub fn archived_session_input(session: &Value) -> f64 {
    let total = js_round(number_value(session.get("totalTokens"))).max(0.0);
    let cache_read = js_round(number_value(session.get("cacheReadTokens"))).max(0.0);
    let cache_write = js_round(number_value(session.get("cacheWriteTokens"))).max(0.0);
    let output = js_round(number_value(session.get("outputTokens"))).max(0.0);
    let input = js_round(number_value(session.get("inputTokens"))).max(0.0);
    input.min((total - cache_read - cache_write - output).max(0.0))
}

fn clone_json_inner(value: &Value, in_array: bool) -> Value {
    if jssemantics::is_undefined(value) {
        return if in_array { Value::Null } else { value.clone() };
    }
    if let Some(number) = jssemantics::as_number(value) {
        return js_number(number);
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| {
                    let cloned = clone_json_inner(item, true);
                    if jssemantics::is_undefined(&cloned) {
                        Value::Null
                    } else {
                        cloned
                    }
                })
                .collect(),
        ),
        Value::Object(map) => {
            let ordered = jssemantics::key_order(map.keys().cloned());
            let mut out = Map::new();
            for key in ordered {
                let Some(item) = map.get(&key) else { continue };
                if jssemantics::is_undefined(item) {
                    continue;
                }
                out.insert(key, clone_json_inner(item, false));
            }
            Value::Object(out)
        }
        _ => value.clone(),
    }
}

/// `JSON.parse(JSON.stringify(value || {}))` for the JSON-shaped values used
/// by the collector. Undefined object members disappear; undefined array slots
/// and non-finite numbers become null.
pub fn clone_json(value: &Value) -> Value {
    if !jssemantics::truthy(value) {
        return Value::Object(Map::new());
    }
    clone_json_inner(value, false)
}

fn strict_number_equal(a: f64, b: f64) -> bool {
    if a.is_nan() || b.is_nan() {
        return a.is_nan() && b.is_nan();
    }
    if a == b {
        if a == 0.0 {
            a.is_sign_negative() == b.is_sign_negative()
        } else {
            true
        }
    } else {
        false
    }
}

/// `util.isDeepStrictEqual` for the JSON-shaped subset used here. Object key
/// order is insignificant; undefined members are real members, NaN equals NaN,
/// and +0 does not equal -0.
pub fn deep_strict_equal(left: &Value, right: &Value) -> bool {
    if jssemantics::is_undefined(left) || jssemantics::is_undefined(right) {
        return jssemantics::is_undefined(left) && jssemantics::is_undefined(right);
    }
    let left_number = jssemantics::as_number(left);
    let right_number = jssemantics::as_number(right);
    if left_number.is_some() || right_number.is_some() {
        return match (left_number, right_number) {
            (Some(left), Some(right)) => strict_number_equal(left, right),
            _ => false,
        };
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| deep_strict_equal(left, right))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, left_value)| {
                    right
                        .get(key)
                        .is_some_and(|right_value| deep_strict_equal(left_value, right_value))
                })
        }
        _ => false,
    }
}

pub fn normalize_period_value(value: &Value) -> Result<Value, String> {
    usage_rs::port::normalize_period(Some(vec![value.clone()]))
}

/// `normalizePeriod(record.periods?.[periodName] || record[periodName])`.
pub fn period_for(record: &Value, period_name: &str) -> Result<Value, String> {
    let nested = record
        .get("periods")
        .filter(|periods| matches!(periods, Value::Object(_) | Value::Array(_)))
        .and_then(|periods| periods.get(period_name));
    let raw = match nested {
        Some(value) if jssemantics::truthy(value) => value,
        _ => record.get(period_name).unwrap_or(&Value::Null),
    };
    normalize_period_value(raw)
}

/// Normalize one summary period in place, preserving either the nested
/// `periods` shape or the flat wire shape already present on the record.
pub fn target_period(summary: &mut Value, period_name: &str) -> Result<(), String> {
    let nested = summary
        .get("periods")
        .is_some_and(|periods| matches!(periods, Value::Object(_) | Value::Array(_)));
    if nested {
        let existing = summary
            .get("periods")
            .and_then(|periods| periods.get(period_name))
            .cloned()
            .unwrap_or(Value::Null);
        let normalized = normalize_period_value(&existing)?;
        if let Some(Value::Object(periods)) = summary.get_mut("periods") {
            periods.insert(String::from(period_name), normalized);
        }
    } else {
        let existing = summary.get(period_name).cloned().unwrap_or(Value::Null);
        let normalized = normalize_period_value(&existing)?;
        if let Value::Object(object) = summary {
            object.insert(String::from(period_name), normalized);
        }
    }
    Ok(())
}

pub fn summary_period_mut<'a>(summary: &'a mut Value, period_name: &str) -> Option<&'a mut Value> {
    let nested = summary
        .get("periods")
        .is_some_and(|periods| matches!(periods, Value::Object(_) | Value::Array(_)));
    if nested {
        if let Some(Value::Object(periods)) = summary.get_mut("periods") {
            return periods.get_mut(period_name);
        }
        None
    } else {
        summary.get_mut(period_name)
    }
}

pub fn has_summary_period(summary: &Value, period_name: &str) -> bool {
    if let Some(periods) = summary
        .get("periods")
        .filter(|periods| matches!(periods, Value::Object(_) | Value::Array(_)))
    {
        has_own_property(periods, period_name)
    } else {
        has_own_property(summary, period_name)
    }
}

pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = (month + 9).rem_euclid(12);
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn year_text(year: i64) -> String {
    if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    }
}

pub fn iso_string(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3_600_000;
    let minute = rem % 3_600_000 / 60_000;
    let second = rem % 60_000 / 1000;
    let millis = rem % 1000;
    format!(
        "{}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z",
        year_text(year)
    )
}

fn zoned(ms: i64) -> Option<jiff::Zoned> {
    let stamp = jiff::Timestamp::from_millisecond(ms).ok()?;
    Some(stamp.to_zoned(jiff::tz::TimeZone::system()))
}

pub fn local_day(ms: i64) -> String {
    let Some(zoned) = zoned(ms) else {
        return String::from("NaN-NaN-NaN");
    };
    let date = zoned.date();
    format!("{}-{:02}-{:02}", date.year(), date.month(), date.day())
}

pub fn local_month(ms: i64) -> String {
    let Some(zoned) = zoned(ms) else {
        return String::from("NaN-NaN");
    };
    let date = zoned.date();
    format!("{}-{:02}", date.year(), date.month())
}

pub fn day_key_add_days(day_key: &str, delta: i64) -> Option<String> {
    let year = day_key.get(0..4)?.parse::<i64>().ok()?;
    let month = day_key.get(5..7)?.parse::<i64>().ok()?;
    let day = day_key.get(8..10)?.parse::<i64>().ok()?;
    let days = days_from_civil(year, month, day) + delta;
    let (year, month, day) = civil_from_days(days);
    if !(0..=9999).contains(&year) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// `new Date(value || Date.now())`, including the archive helper's final
/// invalid-date fallback to the current time.
pub fn to_date_ms(value: Option<&Value>) -> i64 {
    match value {
        Some(value) if jssemantics::truthy(value) => {
            jssemantics::date_constructor_ms(value).unwrap_or_else(now_ms)
        }
        _ => now_ms(),
    }
}

/// Date.parse over the JS string conversion of a persisted timestamp.
pub fn date_parse_ms(value: Option<&Value>) -> Option<i64> {
    let text = jssemantics::string_convert(value.unwrap_or(&Value::Null));
    jssemantics::parse_lenient_date_ms(&text)
}

pub(crate) fn valid_day_key(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deep_strict_equality_has_node_leaf_semantics() {
        let nan = json!({"$num":"NaN"});
        assert!(deep_strict_equal(&nan, &nan));
        let negative_zero = json!({"$num":"-0"});
        assert!(!deep_strict_equal(&negative_zero, &json!(0)));
        assert!(!deep_strict_equal(
            &json!({"a": {"$undefined": true}}),
            &json!({})
        ));
        assert!(deep_strict_equal(
            &json!({"a":1,"b":{"c":[2]}}),
            &json!({"b":{"c":[2]},"a":1})
        ));
    }

    #[test]
    fn clone_json_drops_undefined_members_and_normalizes_non_finite_numbers() {
        let input = json!({
            "drop": {"$undefined": true},
            "items": [{"$undefined": true}, {"$num":"NaN"}, {"$num":"-0"}],
            "nested": {"bad": {"$num":"Infinity"}, "good": 1.5},
        });
        assert_eq!(
            clone_json(&input),
            json!({"items":[null,null,0],"nested":{"bad":null,"good":1.5}})
        );
        assert_eq!(clone_json(&Value::Null), json!({}));
    }

    #[test]
    fn archived_input_is_clamped_against_components() {
        assert_eq!(
            archived_session_input(&json!({
                "totalTokens": 100,
                "inputTokens": 80,
                "cacheReadTokens": 30,
                "cacheWriteTokens": 20,
                "outputTokens": 10,
            })),
            40.0
        );
        assert_eq!(
            archived_session_input(&json!({
                "totalTokens": 10,
                "inputTokens": 80,
                "cacheReadTokens": 8,
                "cacheWriteTokens": 8,
                "outputTokens": 8,
            })),
            0.0
        );
    }
    fn period_with_sessions(count: usize) -> Value {
        let mut sessions = serde_json::Map::new();
        for index in 0..count {
            let id = format!("s{index}");
            sessions.insert(
                format!("claude:{id}"),
                serde_json::json!({
                    "client": "claude", "sessionId": id, "totalTokens": 10 + index,
                    "costUsd": 0.5, "messageCount": 1, "model": "m",
                    "models": {"m": 10}, "modelCosts": {"m": 0.5},
                    "lastUsedAt": "2026-12-10T00:00:00.000Z"
                }),
            );
        }
        serde_json::json!({"totalTokens": 0, "sessions": sessions})
    }

    /// Normalizing a period visits every session; handing each visit its own copy
    /// of the whole period made that quadratic (a 1.6 MB allTime took ~4.7 s a
    /// tick). Doubling the sessions must stay near double the time, and the
    /// result must not depend on how the period was passed.
    #[test]
    fn normalizing_a_period_scales_linearly_with_its_sessions() {
        let time = |count: usize| {
            let period = period_with_sessions(count);
            let started = std::time::Instant::now();
            let normalized = normalize_period_value(&period).unwrap();
            assert_eq!(normalized["sessions"].as_object().unwrap().len(), count);
            started.elapsed().as_secs_f64()
        };
        // Warm the allocator, then take the best of a few runs: only the ratio matters.
        time(200);
        let small = (0..3).map(|_| time(400)).fold(f64::MAX, f64::min);
        let large = (0..3).map(|_| time(800)).fold(f64::MAX, f64::min);
        assert!(
            large < small * 3.2,
            "800 sessions took {large:.4}s against {small:.4}s for 400: not linear"
        );
    }

    #[test]
    fn session_activity_lookup_reads_the_period_without_taking_it() {
        let period = serde_json::json!({
            "sessions": {"claude:a": {"client": "claude", "sessionId": "a", "totalTokens": 1}},
            "sessionActivity": {"claude:a": {"state": "running", "observedAt": "2026-12-10T00:00:00.000Z"}}
        });
        let by_value = usage_rs::sessionlive_port::session_with_activity(
            period.clone(),
            Value::String(String::from("claude:a")),
            period["sessions"]["claude:a"].clone(),
            None,
        )
        .unwrap();
        let by_reference = usage_rs::sessionlive_port::session_with_activity_in(
            &period,
            Value::String(String::from("claude:a")),
            period["sessions"]["claude:a"].clone(),
            None,
        )
        .unwrap();
        assert_eq!(by_value, by_reference);
    }
}
