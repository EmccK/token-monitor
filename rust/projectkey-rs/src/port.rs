//! The Rust port of `src/shared/projectKey.js`.

#![forbid(unsafe_code)]

use crate::js;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

fn js_whitespace_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// ECMAScript `String(x)` for wire values (arrays join, objects stringify as a tag).
fn string_convert(value: &Value) -> String {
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
                other => string_convert(other),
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

/// JS falsiness for wire values.
fn truthy(value: &Value) -> bool {
    if js::is_undefined(value) {
        return false;
    }
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(_) => js::as_number(value).is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => {
            if let Value::Object(o) = value {
                if o.len() == 1 && o.contains_key("$num") {
                    return js::as_number(value).is_some_and(|n| n != 0.0 && !n.is_nan());
                }
            }
            true
        }
    }
}

fn string_or_empty(value: &Value) -> String {
    if truthy(value) {
        string_convert(value)
    } else {
        String::new()
    }
}

/// Port of `canonicalProjectKey` (`src/shared/projectKey.js:6`).
pub fn canonical_project_key(value: Value) -> Result<Value, String> {
    let label = nfc(js_whitespace_trim(&string_or_empty(&value)));
    let result = if label.is_empty() {
        String::new()
    } else {
        nfc(&label.to_lowercase())
    };
    Ok(Value::String(result))
}

/// UTF-16 code-unit comparison, the semantics of `<` on JS strings.
fn utf16_less(a: &str, b: &str) -> bool {
    let au: Vec<u16> = a.encode_utf16().collect();
    let bu: Vec<u16> = b.encode_utf16().collect();
    au < bu
}

/// Port of `deterministicProjectLabel` (`src/shared/projectKey.js:11`).
pub fn deterministic_project_label(left: Value, right: Value) -> Result<Value, String> {
    let a = nfc(js_whitespace_trim(&string_or_empty(&left)));
    let b = nfc(js_whitespace_trim(&string_or_empty(&right)));
    if a.is_empty() {
        return Ok(Value::String(b));
    }
    if b.is_empty() {
        return Ok(Value::String(a));
    }
    Ok(Value::String(if utf16_less(&a, &b) { a } else { b }))
}
