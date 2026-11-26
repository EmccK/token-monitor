//! `JSON.stringify` byte for byte: V8 key order (integer keys numerically
//! first), ECMAScript number formatting, and the wire markers the unit crates
//! use for values plain JSON cannot carry (`$undefined`, `$num`, `$utf16`).

use serde_json::Value;

/// Serialize like `JSON.stringify(value)`. Object members whose value is the
/// undefined marker are skipped; undefined/NaN/Infinity inside arrays are null.
pub fn stringify(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, false);
    out
}

pub fn is_undefined(value: &Value) -> bool {
    jssemantics::is_undefined(value)
}

/// The undefined marker as the unit crates transport it.
pub fn undefined() -> Value {
    serde_json::json!({ "$undefined": true })
}

fn num_marker(value: &Value) -> Option<f64> {
    jssemantics::as_number(value).filter(|_| {
        value.as_object().is_some_and(|o| o.len() == 1 && o.contains_key("$num"))
    })
}

fn write_value(out: &mut String, value: &Value, in_array: bool) {
    if is_undefined(value) {
        // In objects the caller skips the member; here it is a bare value or
        // an array element, where JSON.stringify writes null.
        if in_array {
            out.push_str("null");
        }
        return;
    }
    if let Some(n) = num_marker(value) {
        write_f64(out, n);
        return;
    }
    if let Value::Object(map) = value
        && map.len() == 1
        && let Some(units) = map.get("$utf16").and_then(Value::as_array)
    {
        // Lone-surrogate strings cannot be represented in Rust strings; the
        // wire never carries them in practice, so write the replacement
        // character per unit, which is what a UTF-8 encoder would produce.
        let text: String = units
            .iter()
            .filter_map(|u| u.as_u64())
            .map(|u| char::from_u32(u as u32).unwrap_or('\u{FFFD}'))
            .collect();
        write_string(out, &text);
        return;
    }
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => write_number(out, n),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(out, item, true);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut first = true;
            for key in jssemantics::key_order(map.keys().cloned()) {
                let item = &map[&key];
                if is_undefined(item) {
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                write_string(out, &key);
                out.push(':');
                write_value(out, item, false);
            }
            out.push('}');
        }
    }
}

fn write_number(out: &mut String, n: &serde_json::Number) {
    if let Some(i) = n.as_i64() {
        out.push_str(&i.to_string());
        return;
    }
    if let Some(u) = n.as_u64() {
        out.push_str(&u.to_string());
        return;
    }
    let f = n.as_f64().unwrap_or(0.0);
    write_f64(out, f);
}

pub fn write_f64(out: &mut String, f: f64) {
    if f.is_nan() || f.is_infinite() {
        // JSON.stringify(NaN/Infinity) → null
        out.push_str("null");
        return;
    }
    if f == 0.0 {
        // -0 stringifies as "0" in ECMAScript.
        out.push('0');
        return;
    }
    if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 && f.abs() < 1e21 {
        out.push_str(&(f as i64).to_string());
        return;
    }
    let mut buffer = zmij_ecma::Buffer::new();
    out.push_str(buffer.format_finite(f));
}

/// JSON string escaping as JSON.stringify does: only `"`, `\` and control
/// characters are escaped; everything else (unicode included) is literal.
fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Parse JSON text the way serde does, preserving key order and depth.
pub fn parse(text: &str) -> Result<Value, serde_json::Error> {
    let mut de = serde_json::Deserializer::from_str(text);
    de.disable_recursion_limit();
    <Value as serde::Deserialize>::deserialize(&mut de)
}
