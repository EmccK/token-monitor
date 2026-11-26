//! The Rust port of `src/shared/syncUploadInterval.js`.

#![forbid(unsafe_code)]

use crate::js;
use serde_json::Value;

const OPTIONS: [f64; 4] = [0.0, 600_000.0, 1_200_000.0, 1_800_000.0];

/// ECMAScript `Number(value)` for wire values.
fn to_number(value: &Value) -> f64 {
    if js::is_undefined(value) {
        return f64::NAN;
    }
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(_) => js::as_number(value).unwrap_or(f64::NAN),
        Value::String(s) => string_to_number(s),
        Value::Array(items) => {
            // ToPrimitive default: Array.prototype.toString → join(",").
            let joined = items
                .iter()
                .map(|item| match item {
                    Value::Null => String::new(),
                    _ if js::is_undefined(item) => String::new(),
                    other => primitive_to_string(other),
                })
                .collect::<Vec<_>>()
                .join(",");
            string_to_number(&joined)
        }
        Value::Object(o) => {
            if o.len() == 1 && o.contains_key("$num") {
                js::as_number(value).unwrap_or(f64::NAN)
            } else {
                f64::NAN
            }
        }
    }
}

/// ToPrimitive-then-String of a scalar/array (join semantics inside arrays).
fn primitive_to_string(value: &Value) -> String {
    if js::is_undefined(value) {
        return String::from("undefined");
    }
    match value {
        Value::Null => String::from("null"),
        Value::Bool(true) => String::from("true"),
        Value::Bool(false) => String::from("false"),
        Value::Number(_) => js::number_to_string(js::as_number(value).unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                _ if js::is_undefined(item) => String::new(),
                other => primitive_to_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(o) => {
            if o.len() == 1 && o.contains_key("$num") {
                js::number_to_string(js::as_number(value).unwrap_or(f64::NAN))
            } else {
                String::from("[object Object]")
            }
        }
    }
}

/// ECMAScript StringNumericLiteral parsing: strict, whitespace-trimmed.
fn string_to_number(raw: &str) -> f64 {
    let s = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if s.is_empty() {
        return 0.0;
    }
    if s == "Infinity" || s == "+Infinity" {
        return f64::INFINITY;
    }
    if s == "-Infinity" {
        return f64::NEG_INFINITY;
    }
    let unsigned = s.strip_prefix('+').unwrap_or(s);
    let hex = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"));
    if let Some(digits) = hex {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return f64::NAN;
        }
        let mut result = 0.0f64;
        for b in digits.bytes() {
            let digit = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                _ => b - b'A' + 10,
            };
            result = result * 16.0 + f64::from(digit);
        }
        return result;
    }
    for (prefix, base) in [("0b", 2u32), ("0o", 8u32), ("0B", 2u32), ("0O", 8u32)] {
        if let Some(digits) = unsigned.strip_prefix(prefix) {
            if digits.is_empty()
                || !digits
                    .bytes()
                    .all(|b| b.is_ascii_digit() && (b - b'0') < base as u8)
            {
                return f64::NAN;
            }
            let mut result = 0.0f64;
            for b in digits.bytes() {
                result = result * f64::from(base) + f64::from(b - b'0');
            }
            return result;
        }
    }
    // Strict decimal: [+-]?(digits[.digits]?|.digits)([eE][+-]?digits)?
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - digits_start;
    let mut frac_digits = 0;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i - frac_start;
    }
    if int_digits == 0 && frac_digits == 0 {
        return f64::NAN;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return f64::NAN;
        }
    }
    if i != bytes.len() {
        return f64::NAN;
    }
    s.parse::<f64>().unwrap_or(f64::NAN)
}

/// Port of `normalizeSyncUploadIntervalMs` (`src/shared/syncUploadInterval.js:14`).
pub fn normalize_sync_upload_interval_ms(
    value: Value,
    fallback: Option<Value>,
) -> Result<Value, String> {
    let numeric = to_number(&value);
    if OPTIONS.contains(&numeric) {
        return Ok(js::number(numeric));
    }
    let fallback_numeric = fallback.as_ref().map_or(0.0, to_number);
    let result = if OPTIONS.contains(&fallback_numeric) {
        fallback_numeric
    } else {
        0.0
    };
    Ok(js::number(result))
}

/// Port of `staleAfterMsForSyncUpload` (`src/shared/syncUploadInterval.js:23`).
pub fn stale_after_ms_for_sync_upload(
    value: Value,
    stale_after_ms: Option<Value>,
) -> Result<Value, String> {
    let numeric_stale = stale_after_ms.as_ref().map_or(0.0, to_number);
    let base = if numeric_stale.is_finite() && numeric_stale > 0.0 {
        numeric_stale
    } else {
        0.0
    };
    if base <= 0.0 {
        return Ok(js::number(0.0));
    }
    let interval_ms = match normalize_sync_upload_interval_ms(value, None)? {
        v => js::as_number(&v).unwrap_or(0.0),
    };
    let result = if interval_ms > 0.0 {
        base.max(interval_ms * 2.0)
    } else {
        base
    };
    Ok(js::number(result))
}
