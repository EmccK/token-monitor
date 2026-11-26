//! ECMAScript implicit-conversion semantics over `serde_json::Value` wire data.
//!
//! The unit crates each receive a generated `js` module for markers
//! (`$undefined`, `$num`, `$utf16`); those helpers are re-implemented here in
//! marker-only form so every conversion in one place.

#![forbid(unsafe_code)]

use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

/// Whether a structured value received from JS was `undefined`.
pub fn is_undefined(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.len() == 1 && o.get("$undefined") == Some(&Value::Bool(true)))
}

/// A number received from JS inside a structured value, plain or `$num`-marked.
pub fn as_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::Object(o) if o.len() == 1 => match o.get("$num")?.as_str()? {
            "NaN" => Some(f64::NAN),
            "Infinity" => Some(f64::INFINITY),
            "-Infinity" => Some(f64::NEG_INFINITY),
            "-0" => Some(-0.0),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the value is a number (plain or `$num`-marked).
fn is_numberish(value: &Value) -> bool {
    matches!(value, Value::Number(_))
        || value
            .as_object()
            .is_some_and(|o| o.len() == 1 && o.contains_key("$num"))
}

/// `Number::toString` formatting: integers without `.0`, exponent notation for
/// tiny or huge magnitudes, `NaN`/`Infinity` spelled out.
pub fn number_to_string(x: f64) -> String {
    if x.is_nan() {
        return String::from("NaN");
    }
    if x.is_infinite() {
        return String::from(if x > 0.0 { "Infinity" } else { "-Infinity" });
    }
    if x == 0.0 {
        return String::from("0");
    }
    if x.fract() == 0.0 && x.abs() < 1e21 {
        return (x as i64).to_string();
    }
    let mut buffer = zmij_ecma::Buffer::new();
    buffer.format_finite(x).to_string()
}

/// ECMAScript `String(x)` for wire values.
pub fn string_convert(value: &Value) -> String {
    if is_undefined(value) {
        return String::from("undefined");
    }
    match value {
        Value::Null => String::from("null"),
        Value::Bool(true) => String::from("true"),
        Value::Bool(false) => String::from("false"),
        Value::Number(_) => number_to_string(as_number(value).unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                _ if is_undefined(item) => String::new(),
                other => string_convert(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => {
            if is_numberish(value) {
                number_to_string(as_number(value).unwrap_or(f64::NAN))
            } else {
                String::from("[object Object]")
            }
        }
    }
}

/// JS truthiness: undefined, null, false, ±0, NaN and "" are falsy.
pub fn truthy(value: &Value) -> bool {
    if is_undefined(value) {
        return false;
    }
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(_) => as_number(value).is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) => true,
        Value::Object(_) => {
            if is_numberish(value) {
                as_number(value).is_some_and(|n| n != 0.0 && !n.is_nan())
            } else {
                true
            }
        }
    }
}

/// ECMAScript `Number(x)` for wire values.
pub fn to_number(value: &Value) -> f64 {
    if is_undefined(value) {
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
        Value::Number(_) => as_number(value).unwrap_or(f64::NAN),
        Value::String(s) => string_to_number(s),
        Value::Array(_) => string_to_number(&string_convert_primitive_array(value)),
        Value::Object(_) => {
            if is_numberish(value) {
                as_number(value).unwrap_or(f64::NAN)
            } else {
                // Object → ToPrimitive default: "[object Object]" → NaN.
                f64::NAN
            }
        }
    }
}

/// Array toPrimitive for Number(): the join(",") string.
fn string_convert_primitive_array(value: &Value) -> String {
    match value {
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                _ if is_undefined(item) => String::new(),
                other => string_convert(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        other => string_convert(other),
    }
}

/// String.prototype.trim whitespace: Unicode White_Space plus FEFF.
pub fn is_js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

/// NFC normalization as in `str.normalize('NFC')`.
pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// UTF-16 code-unit ordering, the semantics of `<` on JS strings.
pub fn utf16_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let au: Vec<u16> = a.encode_utf16().collect();
    let bu: Vec<u16> = b.encode_utf16().collect();
    au.cmp(&bu)
}

/// ECMAScript StringNumericLiteral parsing: strict, whitespace-trimmed,
/// hex/octal/binary prefixes, Infinity spellings.
pub fn string_to_number(raw: &str) -> f64 {
    let s = js_trim(raw);
    if s.is_empty() {
        return 0.0;
    }
    if s == "Infinity" || s == "+Infinity" {
        return f64::INFINITY;
    }
    if s == "-Infinity" {
        return f64::NEG_INFINITY;
    }
    // Signs never combine with radix prefixes: Number("-0x10") is NaN,
    // so the prefixes are only matched at the very start of the string.
    let unsigned = s;
    let radix_value = |digits: &str, base: u32, valid: fn(u8, u32) -> bool| -> Option<f64> {
        if digits.is_empty() || !digits.bytes().all(|b| valid(b, base)) {
            return None;
        }
        let mut result = 0.0f64;
        for b in digits.bytes() {
            let digit = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                _ => b - b'A' + 10,
            };
            result = result * f64::from(base) + f64::from(digit);
        }
        Some(result)
    };
    for (prefix, base) in [
        ("0x", 16u32),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(digits) = unsigned.strip_prefix(prefix) {
            let parsed = radix_value(digits, base, |b, base| {
                if base == 16 {
                    b.is_ascii_hexdigit()
                } else {
                    b.is_ascii_digit() && u32::from(b - b'0') < base
                }
            });
            return parsed.unwrap_or(f64::NAN);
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
