//! The Rust port of `rust/shims/limitsResetBoundary.js` (`src/shared/limits/resetBoundary.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};
use std::collections::HashSet;

const DELAY_MS: f64 = 30_000.0;
const MIN_TIMER_MS: f64 = 5_000.0;
const MAX_TIMER_MS: f64 = i32::MAX as f64;

fn undefined_value() -> Value {
    let mut object = Map::new();
    object.insert(String::from("$undefined"), Value::Bool(true));
    Value::Object(object)
}

fn prop(value: &Value, key: &str) -> Value {
    value
        .as_object()
        .and_then(|object| object.get(key))
        .cloned()
        .unwrap_or_else(undefined_value)
}

fn string_or_empty(value: &Value) -> String {
    if jssemantics::truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

fn trimmed(value: &Value) -> String {
    String::from(jssemantics::js_trim(&string_or_empty(value)))
}

fn iterable(value: &Value) -> Result<&[Value], String> {
    if !jssemantics::truthy(value) || value.is_string() {
        return Ok(&[]);
    }
    if let Some(items) = value.as_array() {
        return Ok(items);
    }
    let description = match value {
        Value::Bool(b) => format!("boolean {b}"),
        Value::Number(_) => format!(
            "number {}",
            jssemantics::number_to_string(jssemantics::as_number(value).unwrap_or(f64::NAN))
        ),
        _ => String::from("object"),
    };
    Err(format!(
        "{description} is not iterable (cannot read property Symbol(Symbol.iterator))" // recorded-literal: V8 error text
    ))
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let year_text = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{:06}", year)
    };
    format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year_text,
        month,
        day,
        rem / 3_600_000,
        (rem % 3_600_000) / 60_000,
        (rem % 60_000) / 1000,
        rem % 1000
    )
}

fn scope_for(provider: &Value) -> Value {
    let mut scope = Map::new();
    for key in [
        "provider",
        "accountKey",
        "accountEmail",
        "accountName",
        "accountLabel",
        "sourceDetail",
    ] {
        let mut text = trimmed(&prop(provider, key));
        if key == "accountEmail" {
            text = text.to_lowercase();
        }
        scope.insert(String::from(key), Value::String(text));
    }
    Value::Object(scope)
}

fn entries(limits: &Value) -> Result<Vec<Value>, String> {
    let providers = if limits.is_null() || jssemantics::is_undefined(limits) {
        undefined_value()
    } else {
        prop(limits, "providers")
    };
    let mut out = Vec::new();
    for provider in iterable(&providers)? {
        let provider_key = ["provider", "accountKey", "accountEmail", "accountLabel"]
            .iter()
            .map(|key| trimmed(&prop(provider, key)))
            .collect::<Vec<_>>()
            .join(":");
        let scope = scope_for(provider);
        let windows = if provider.is_null() || jssemantics::is_undefined(provider) {
            undefined_value()
        } else {
            prop(provider, "windows")
        };
        for window in iterable(&windows)? {
            let reset_text = string_or_empty(&prop(window, "resetsAt"));
            let Some(reset_at) = jssemantics::parse_lenient_date_ms(&reset_text) else {
                continue;
            };
            let kind = trimmed(&prop(window, "kind"));
            let iso = iso_from_ms(reset_at);
            let mut entry = Map::new();
            entry.insert(String::from("resetAt"), crate::js::number(reset_at as f64));
            entry.insert(
                String::from("key"),
                Value::String(format!("{provider_key}:{kind}:{iso}")),
            );
            entry.insert(String::from("scope"), scope.clone());
            out.push(Value::Object(entry));
        }
    }
    Ok(out)
}

enum Attempted {
    Set(HashSet<String>),
    Null,
    Invalid,
}

fn attempted_keys(attempted: &Value) -> Attempted {
    if jssemantics::is_undefined(attempted) {
        return Attempted::Set(HashSet::new());
    }
    if attempted.is_null() {
        return Attempted::Null;
    }
    let Some(items) = attempted.as_array() else {
        return Attempted::Invalid;
    };
    Attempted::Set(
        items
            .iter()
            .filter_map(|item| item.as_str().map(String::from))
            .collect(),
    )
}

fn now_ms(value: &Value) -> f64 {
    if jssemantics::is_undefined(value) {
        return std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as f64)
            .unwrap_or(0.0);
    }
    jssemantics::to_number(value)
}

fn next_boundary(limits: &Value, now_value: &Value, attempted: &Value) -> Result<Value, String> {
    let entries = entries(limits)?;
    let attempted = attempted_keys(attempted);
    let mut refresh_at = f64::INFINITY;
    let mut keys: Vec<String> = Vec::new();
    let mut scope_order: Vec<String> = Vec::new();
    let mut scopes: Vec<Value> = Vec::new();
    for entry in &entries {
        let key = prop(entry, "key");
        let key_text = jssemantics::string_convert(&key);
        match &attempted {
            Attempted::Set(set) if set.contains(&key_text) => continue,
            Attempted::Set(_) => {}
            Attempted::Null => {
                return Err(String::from(
                    "Cannot read properties of null (reading 'has')", // recorded-literal: V8 error text
                ));
            }
            Attempted::Invalid => {
                return Err(String::from(
                    "attempted.has is not a function", // recorded-literal: V8 error text
                ));
            }
        }
        let reset_at = jssemantics::as_number(&prop(entry, "resetAt")).unwrap_or(f64::NAN);
        let candidate = reset_at + DELAY_MS;
        if candidate < refresh_at {
            refresh_at = candidate;
            keys = vec![key_text];
            scope_order.clear();
            scopes.clear();
            let scope = prop(entry, "scope");
            let serialized = serde_json::to_string(&scope).unwrap_or_default();
            scope_order.push(serialized);
            scopes.push(scope);
        } else if candidate == refresh_at {
            keys.push(key_text);
            let scope = prop(entry, "scope");
            let serialized = serde_json::to_string(&scope).unwrap_or_default();
            if !scope_order.contains(&serialized) {
                scope_order.push(serialized);
                scopes.push(scope);
            }
        }
    }
    if !refresh_at.is_finite() {
        return Ok(Value::Null);
    }
    let difference = refresh_at - now_ms(now_value);
    let delay = if difference.is_nan() {
        f64::NAN
    } else {
        difference.clamp(MIN_TIMER_MS, MAX_TIMER_MS)
    };
    let mut out = Map::new();
    out.insert(String::from("refreshAt"), crate::js::number(refresh_at));
    out.insert(String::from("delayMs"), crate::js::number(delay));
    out.insert(
        String::from("keys"),
        Value::Array(keys.into_iter().map(Value::String).collect()),
    );
    out.insert(String::from("scopes"), Value::Array(scopes));
    Ok(Value::Object(out))
}

fn prune(limits: &Value, attempted: &Value) -> Result<Value, String> {
    let current: HashSet<String> = entries(limits)?
        .iter()
        .map(|entry| jssemantics::string_convert(&prop(entry, "key")))
        .collect();
    let Some(items) = attempted.as_array() else {
        return Err(String::from(
            "attempted is not iterable", // recorded-literal: V8 error text
        ));
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let Some(key) = item.as_str() else {
            continue;
        };
        if !seen.insert(key.to_string()) {
            continue;
        }
        if current.contains(key) {
            out.push(Value::String(String::from(key)));
        }
    }
    Ok(Value::Array(out))
}

/// Port of `limitsResetBoundaryDelayMs` (`rust/shims/limitsResetBoundary.js:3`).
pub fn limits_reset_boundary_delay_ms() -> Result<serde_json::Value, String> {
    Ok(crate::js::number(DELAY_MS))
}

/// Port of `limitsResetBoundaryMinTimerMs` (`rust/shims/limitsResetBoundary.js:4`).
pub fn limits_reset_boundary_min_timer_ms() -> Result<serde_json::Value, String> {
    Ok(crate::js::number(MIN_TIMER_MS))
}

/// Port of `limitsResetBoundaryMaxTimerMs` (`rust/shims/limitsResetBoundary.js:5`).
pub fn limits_reset_boundary_max_timer_ms() -> Result<serde_json::Value, String> {
    Ok(crate::js::number(MAX_TIMER_MS))
}

/// Port of `limitResetBoundaryEntries` (`rust/shims/limitsResetBoundary.js:6`).
pub fn limit_reset_boundary_entries(
    limits: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(Value::Array(entries(&limits)?))
}

/// Port of `nextLimitsResetBoundary` (`rust/shims/limitsResetBoundary.js:8`).
pub fn next_limits_reset_boundary(
    limits: serde_json::Value,
    now_ms: serde_json::Value,
    attempted: serde_json::Value,
) -> Result<serde_json::Value, String> {
    next_boundary(&limits, &now_ms, &attempted)
}

/// Port of `pruneAttemptedResetBoundaries` (`rust/shims/limitsResetBoundary.js:10`).
pub fn prune_attempted_reset_boundaries(
    limits: serde_json::Value,
    attempted: serde_json::Value,
) -> Result<serde_json::Value, String> {
    prune(&limits, &attempted)
}
