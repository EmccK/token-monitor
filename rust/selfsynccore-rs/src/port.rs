//! The Rust port of `rust/shims/selfSyncCore.js` (`src/shared/selfSyncThrottle.js`).

#![forbid(unsafe_code)]

use serde_json::Value;

fn strict_eq(left: &Value, right: &Value) -> bool {
    if jssemantics::as_number(left).is_some() || jssemantics::as_number(right).is_some() {
        return match (jssemantics::as_number(left), jssemantics::as_number(right)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
    }
    if jssemantics::is_undefined(left) || jssemantics::is_undefined(right) {
        return jssemantics::is_undefined(left) && jssemantics::is_undefined(right);
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        // Object identity cannot survive the JSON wire; distinct occurrences are distinct objects.
        _ => false,
    }
}

fn same_value_zero(left: &Value, right: &Value) -> bool {
    if let (Some(a), Some(b)) = (jssemantics::as_number(left), jssemantics::as_number(right)) {
        return (a.is_nan() && b.is_nan()) || a == b;
    }
    strict_eq(left, right)
}

fn clamp_timer(value: &Value, fallback: &Value) -> Value {
    let parsed = jssemantics::to_number(value);
    if !parsed.is_finite() || parsed <= 0.0 {
        return fallback.clone();
    }
    crate::js::number(parsed.clamp(1.0, i32::MAX as f64))
}

fn selected(selection: &Value, kind: &Value) -> bool {
    if matches!(selection, Value::Bool(true)) {
        return true;
    }
    selection
        .as_array()
        .is_some_and(|items| items.iter().any(|item| same_value_zero(item, kind)))
}

fn merge(left: &Value, right: &Value) -> Value {
    if matches!(left, Value::Bool(true)) || matches!(right, Value::Bool(true)) {
        return Value::Bool(true);
    }
    let mut merged = Vec::new();
    for selection in [left, right] {
        if let Some(items) = selection.as_array() {
            for item in items {
                if !merged.iter().any(|seen| same_value_zero(seen, item)) {
                    merged.push(item.clone());
                }
            }
        }
    }
    if merged.is_empty() {
        Value::Null
    } else {
        Value::Array(merged)
    }
}

/// Port of `clampTimerDelayMs` (`rust/shims/selfSyncCore.js:3`).
pub fn clamp_timer_delay_ms(
    value: serde_json::Value,
    fallback_ms: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(clamp_timer(&value, &fallback_ms))
}

/// Port of `selfSyncSelected` (`rust/shims/selfSyncCore.js:4`).
pub fn self_sync_selected(
    selection: serde_json::Value,
    kind: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(Value::Bool(selected(&selection, &kind)))
}

/// Port of `mergeSelfSyncSelection` (`rust/shims/selfSyncCore.js:5`).
pub fn merge_self_sync_selection(
    left: serde_json::Value,
    right: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(merge(&left, &right))
}

/// Port of `maxTimerDelayMs` (`rust/shims/selfSyncCore.js:6`).
pub fn max_timer_delay_ms() -> Result<serde_json::Value, String> {
    Ok(crate::js::number(i32::MAX as f64))
}

/// Port of `syncMinIntervalMs` (`rust/shims/selfSyncCore.js:7`).
pub fn sync_min_interval_ms() -> Result<serde_json::Value, String> {
    Ok(crate::js::number(300_000.0))
}

/// Port of `syncSourceEventMinIntervalMs` (`rust/shims/selfSyncCore.js:8`).
pub fn sync_source_event_min_interval_ms() -> Result<serde_json::Value, String> {
    Ok(crate::js::number(10_000.0))
}

/// Port of `selfSyncKinds` (`rust/shims/selfSyncCore.js:9`).
pub fn self_sync_kinds() -> Result<serde_json::Value, String> {
    Ok(serde_json::json!(["cursor", "antigravity"]))
}

/// Port of `selfSyncFailureCodes` (`rust/shims/selfSyncCore.js:10`).
pub fn self_sync_failure_codes() -> Result<serde_json::Value, String> {
    Ok(serde_json::json!([
        "sync-failed",
        "sync-timeout",
        "sync-spawn-failed",
        "sync-exit-error"
    ]))
}
