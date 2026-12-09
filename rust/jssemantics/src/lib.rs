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

// ---- JSON.stringify ------------------------------------------------------------

/// `JSON.stringify(value)` byte for byte: insertion-order keys, ECMAScript
/// number formatting, undefined object members skipped, undefined/NaN/Infinity
/// in arrays become null.
pub fn stringify(value: &Value) -> String {
    let mut out = String::new();
    write_json_value(&mut out, value, false);
    out
}

fn write_json_value(out: &mut String, value: &Value, in_array: bool) {
    // undefined: skipped in objects by the caller, null inside arrays; a bare
    // undefined at the root returns undefined (not a string) in JS, but the wire
    // never carries that shape into a stringify comparison.
    if is_undefined(value) {
        if in_array {
            out.push_str("null");
        }
        return;
    }
    // $num markers: NaN and ±Infinity stringify as null; -0 as 0.
    if let Value::Object(o) = value
        && o.len() == 1
        && o.contains_key("$num")
    {
        match as_number(value) {
            Some(n) if n.is_finite() => {
                if n == 0.0 {
                    out.push('0');
                } else if n.fract() == 0.0 && n.abs() < 1e21 {
                    out.push_str(&format!("{n}"));
                } else {
                    out.push_str(&number_to_string(n));
                }
            }
            _ => out.push_str("null"),
        }
        return;
    }
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => write_json_number(out, n),
        Value::String(s) => write_json_string(out, s),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_value(out, item, true);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut first = true;
            for (key, item) in map {
                // JSON.stringify skips undefined object members entirely.
                if is_undefined(item) {
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                write_json_string(out, key);
                out.push(':');
                write_json_value(out, item, false);
            }
            out.push('}');
        }
    }
}

fn write_json_number(out: &mut String, n: &serde_json::Number) {
    if let Some(i) = n.as_i64() {
        out.push_str(&i.to_string());
        return;
    }
    if let Some(u) = n.as_u64() {
        out.push_str(&u.to_string());
        return;
    }
    let f = n.as_f64().unwrap_or(0.0);
    if !f.is_finite() {
        out.push_str("null");
    } else if f == 0.0 {
        out.push('0');
    } else if f.fract() == 0.0 && f.abs() < 1e21 {
        out.push_str(&(f as i64).to_string());
    } else {
        out.push_str(&number_to_string(f));
    }
}

fn write_json_string(out: &mut String, s: &str) {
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

/// `Object.keys` ordering: array-index keys (canonical integers below 2^32-1)
/// ascending first, then string keys in insertion order. serde_json only keeps
/// insertion order, so the integer group must be re-sorted for byte-exact
/// enumeration.
pub fn key_order(keys: impl Iterator<Item = String>) -> Vec<String> {
    let mut ints: Vec<(u32, String)> = vec![];
    let mut rest: Vec<String> = vec![];
    for key in keys {
        if let Some(n) = array_index_key(&key) {
            ints.push((n, key));
        } else {
            rest.push(key);
        }
    }
    ints.sort_by_key(|(n, _)| *n);
    ints.into_iter().map(|(_, k)| k).chain(rest).collect()
}

/// A canonical array-index key: "0" or a non-zero-prefixed integer < 2^32-1.
fn array_index_key(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = key.parse().ok()?;
    if n < u64::from(u32::MAX) {
        Some(n as u32)
    } else {
        None
    }
}

/// Deep equality with JS `===` leaf semantics: NaN never equals, -0 equals +0.
/// Objects and arrays compare structurally — for tree-shaped wire data this is
/// what reference equality fast-paths to in the original's own walk.
pub fn deep_equal(a: &Value, b: &Value) -> bool {
    if is_undefined(a) || is_undefined(b) {
        return is_undefined(a) && is_undefined(b);
    }
    let num_a = as_number(a);
    let num_b = as_number(b);
    if num_a.is_some() || num_b.is_some() {
        return match (num_a, num_b) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        };
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(u, v)| deep_equal(u, v))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| deep_equal(v, w)))
        }
        _ => false,
    }
}

/// UTF-16 code unit length, the unit of JS `string.length`.
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Parse an ISO-8601 timestamp to epoch milliseconds the way `Date.parse`
/// handles conforming input. Non-ISO strings that V8 accepts through its
/// legacy fallback are out of scope here.
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    // Date-only forms (`YYYY-MM-DD`, `YYYY-MM`) are UTC midnight per ES spec.
    if bytes.len() == 10 && bytes.get(4) == Some(&b'-') && bytes.get(7) == Some(&b'-') {
        let year: i64 = text.get(0..4)?.parse().ok()?;
        let month: u32 = text.get(5..7)?.parse().ok()?;
        let day: u32 = text.get(8..10)?.parse().ok()?;
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        return Some(days_from_civil(year, month, day) * 86_400_000);
    }
    if bytes.len() == 7 && bytes.get(4) == Some(&b'-') {
        let year: i64 = text.get(0..4)?.parse().ok()?;
        let month: u32 = text.get(5..7)?.parse().ok()?;
        if !(1..=12).contains(&month) {
            return None;
        }
        return Some(days_from_civil(year, month, 1) * 86_400_000);
    }
    if bytes.len() < 20 {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<i64> { text.get(from..from + len)?.parse().ok() };
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let year = num(0, 4)?;
    let month = num(5, 2)?;
    let day = num(8, 2)?;
    if bytes.get(10) != Some(&b'T') && bytes.get(10) != Some(&b' ') {
        return None;
    }
    let hour = num(11, 2)?;
    if bytes.get(13) != Some(&b':') {
        return None;
    }
    let minute = num(14, 2)?;
    if bytes.get(16) != Some(&b':') {
        return None;
    }
    let second = num(17, 2)?;
    let mut index = 19;
    let mut millis = 0i64;
    if bytes.get(index) == Some(&b'.') {
        let start = index + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let digits = &text[start..end];
        if digits.is_empty() {
            return None;
        }
        let padded = format!("{:0<3}", &digits[..digits.len().min(3)]);
        millis = padded[..3].parse().ok()?;
        index = end;
    }
    let offset_ms: i64 = match bytes.get(index) {
        Some(b'Z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let oh = num(index + 1, 2)?;
            let colon = usize::from(bytes.get(index + 3) == Some(&b':'));
            let om = num(index + 3 + colon, 2)?;
            let total = (oh * 60 + om) * 60_000;
            if *sign == b'+' { -total } else { total }
        }
        _ => {
            // V8's legacy fallback recognizes a trailing timezone token after
            // the civil time: UTC/GMT/UT (case-insensitive) and the North
            // American names, each optionally followed by a numeric offset,
            // and bare `+HHMM`/`+HH:MM` suffixes. Anything else — or nothing —
            // is local time per the ES date-time rule. Empirical V8 evidence:
            // `… UTC`/`utc`/`GMT`/`UT`/`GMT+0800`/`EST`/`PST` all apply their
            // offset; `CET`/`IST`/`GMT+X` are NaN upstream but parse as local
            // here only when no tz token matches — CET/IST must therefore be
            // rejected like V8 rather than read as local.
            let rest = text[index..].trim();
            if !rest.is_empty() {
                let upper = rest.to_ascii_uppercase();
                let named: Option<i64> = match upper.as_str() {
                    "UTC" | "GMT" | "UT" => Some(0),
                    "EST" => Some(5),
                    "EDT" => Some(4),
                    "CST" => Some(6),
                    "CDT" => Some(5),
                    "MST" => Some(7),
                    "MDT" => Some(6),
                    "PST" => Some(8),
                    "PDT" => Some(7),
                    _ => None,
                };
                if let Some(hours) = named {
                    return days_from_civil(year, month as u32, day as u32)
                        .checked_mul(86_400_000)
                        .map(|base| base + (hour * 3600 + minute * 60 + second) * 1000 + millis + hours * 3_600_000);
                }
                let offset_text = if upper.starts_with('+') || upper.starts_with('-') {
                    Some(upper.as_str())
                } else {
                    ["UTC", "GMT", "UT"]
                        .iter()
                        .filter_map(|n| upper.strip_prefix(n))
                        .find(|tail| tail.starts_with(['+', '-']))
                };
                if let Some(tz) = offset_text {
                    let sign = if tz.starts_with('-') { 1i64 } else { -1i64 };
                    let digits = &tz[1..];
                    let (oh, om) = if let Some((h, m)) = digits.split_once(':') {
                        (h.parse::<i64>().ok(), m.parse::<i64>().ok())
                    } else if digits.len() == 4 {
                        (digits[..2].parse::<i64>().ok(), digits[2..].parse::<i64>().ok())
                    } else {
                        (digits.parse::<i64>().ok(), Some(0))
                    };
                    if let (Some(oh), Some(om)) = (oh, om) {
                        let total = sign * (oh * 60 + om) * 60_000;
                        return Some(
                            days_from_civil(year, month as u32, day as u32) * 86_400_000
                                + (hour * 3600 + minute * 60 + second) * 1000
                                + millis
                                + total,
                        );
                    }
                }
                // A trailing word V8 does not know (CET/IST/…) is garbage, not
                // local time — but only letters trigger NaN in V8 here; keep
                // the local-time fallback for anything else to avoid shrinking
                // the accepted surface below what shipped before this fix.
                if rest.chars().all(|c| c.is_ascii_alphabetic()) {
                    return None;
                }
            }
            // No offset: datetime forms are interpreted as local time.
            return local_midnight_ms(year, month as u32, day as u32)
                .map(|base| base + hour * 3_600_000 + minute * 60_000 + second * 1_000 + millis);
        }
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month as u32, day as u32);
    Some(days * 86_400_000 + (hour * 3600 + minute * 60 + second) * 1000 + millis + offset_ms)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Own enumerable string-keyed entries the way object spread and rest
/// destructuring enumerate them: objects in `Object.keys` order, strings by
/// UTF-16 index, arrays by dense index; numbers and booleans yield nothing.
pub fn spread_entries(value: &Value) -> Vec<(String, Value)> {
    let mut entries = vec![];
    match value {
        Value::Object(map) => {
            for key in key_order(map.keys().cloned()) {
                entries.push((key.clone(), map[&key].clone()));
            }
        }
        Value::String(s) => {
            for (index, unit) in s.encode_utf16().enumerate() {
                entries.push((
                    index.to_string(),
                    Value::String(String::from_utf16_lossy(&[unit])),
                ));
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                entries.push((index.to_string(), item.clone()));
            }
        }
        _ => {}
    }
    entries
}

// ---- Lenient legacy date parsing (V8 `new Date(string)` fallback) ------------------

fn local_midnight_ms(year: i64, month: u32, day: u32) -> Option<i64> {
    // jiff constructs civil dates in -9999..=9999 and panics on input outside its
    // calendar: lenient parses can produce any year (a bare number is a year as-is)
    // and unchecked month/day pairs, so out-of-range input must be NaN, not a panic.
    if !(-9999..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month_civil(year, month)
    {
        return None;
    }
    let date = jiff::civil::date(year as i16, month as i8, day as i8);
    let datetime = date.at(0, 0, 0, 0);
    let zoned = jiff::tz::TimeZone::system().to_zoned(datetime).ok()?;
    Some(zoned.timestamp().as_millisecond() as i64)
}

fn pivot_year(n: i64) -> i64 {
    if (0..50).contains(&n) {
        2000 + n
    } else if (50..100).contains(&n) {
        1900 + n
    } else {
        n
    }
}

fn month_index(word: &str) -> Option<u32> {
    let lowered = word.to_lowercase();
    let names = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let short = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    names
        .iter()
        .position(|m| *m == lowered)
        .or_else(|| short.iter().position(|m| *m == lowered))
        .map(|i| i as u32 + 1)
}

fn days_in_month_civil(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Pragmatic subset of V8's legacy `Date.parse` fallback. Covers bare numbers,
/// slash/comma/dash numeric forms, month names, and leading garbage; trailing
/// tokens after a complete date invalidate, mirroring observed V8 behavior.
pub fn parse_lenient_date_ms(text: &str) -> Option<i64> {
    if let Some(ms) = parse_iso_ms(text) {
        return Some(ms);
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    // ISO year-only form ("2024") parses as UTC midnight.
    if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let year: i64 = trimmed.parse().ok()?;
        let days = days_from_civil(year, 1, 1);
        return Some(days * 86_400_000);
    }
    // Tokenize into numbers, month names, separators and other words.
    let mut numbers: Vec<i64> = vec![];
    let mut months: Vec<u32> = vec![];
    let mut garbage_after = false;
    let mut seen_date_part = false;
    let mut current = String::new();
    let mut tokens: Vec<String> = vec![];
    for ch in trimmed.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else {
            if !current.is_empty() {
                tokens.push(current.clone());
                current.clear();
            }
            tokens.push(ch.to_string());
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    for token in &tokens {
        if token.chars().all(|c| c.is_ascii_digit()) && !token.is_empty() {
            if garbage_after {
                return None;
            }
            if let Ok(n) = token.parse::<i64>() {
                numbers.push(n);
                seen_date_part = true;
            }
        } else if month_index(token).is_some() {
            if garbage_after {
                return None;
            }
            months.push(month_index(token)?);
            seen_date_part = true;
        } else if matches!(token.as_str(), "/" | "," | "-" | " " | "." | ":" | "\t") {
            // separators are inert
        } else if token.chars().any(|c| c.is_alphanumeric()) && seen_date_part {
            garbage_after = true;
        }
    }
    if garbage_after {
        return None;
    }
    if numbers.is_empty() && months.is_empty() {
        return None;
    }
    let (year, month, day) = if !months.is_empty() {
        let month = months[0];
        match numbers.len() {
            0 => return None,
            1 => {
                let n = numbers[0];
                if n > 31 {
                    (pivot_year(n), month, 1)
                } else {
                    (2001, month, n as u32)
                }
            }
            _ => {
                let day = numbers[0];
                let year = pivot_year(numbers[1]);
                (year, month, day as u32)
            }
        }
    } else {
        match numbers.len() {
            1 => {
                let n = numbers[0];
                if (1..=12).contains(&n) {
                    (2001, n as u32, 1)
                } else if n <= 31 {
                    return None;
                } else {
                    (pivot_year(n), 1, 1)
                }
            }
            2 => {
                let month = numbers[0];
                let day = numbers[1];
                if !(1..=12).contains(&month) {
                    return None;
                }
                (2001, month as u32, day as u32)
            }
            _ => {
                let month = numbers[0];
                let day = numbers[1];
                if !(1..=12).contains(&month) {
                    return None;
                }
                (pivot_year(numbers[2]), month as u32, day as u32)
            }
        }
    };
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month_civil(year, month) {
        return None;
    }
    local_midnight_ms(year, month, day)
}

/// `new Date(value)` single-argument conversion semantics.
pub fn date_constructor_ms(value: &Value) -> Option<i64> {
    match value {
        Value::Null => Some(0),
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        Value::Number(_) => {
            let n = as_number(value)?;
            if n.is_finite() && n.abs() <= 8_640_000_000_000_000.0 {
                Some(n.trunc() as i64)
            } else {
                None
            }
        }
        Value::String(s) => parse_lenient_date_ms(s),
        _ => {
            // Objects and arrays convert through ToPrimitive (string) first.
            let text = string_convert(value);
            if text == "[object Object]" {
                return None;
            }
            parse_lenient_date_ms(&text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_iso_ms;

    #[test]
    fn iso_datetime_trailing_timezone_tokens() {
        // V8 empirical matrix on machine-independent instants:
        // 2026-12-09 08:52:46 UTC == ...Z == 1796806366000
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 UTC"), Some(1_796_806_366_000));
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 gmt"), Some(1_796_806_366_000));
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 UT"), Some(1_796_806_366_000));
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 UTC "), Some(1_796_806_366_000));
        // named North American zones: EST is UTC-5 -> civil + 5h
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 EST"), Some(1_796_806_366_000 + 5 * 3_600_000));
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 PST"), Some(1_796_806_366_000 + 8 * 3_600_000));
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 EDT"), Some(1_796_806_366_000 + 4 * 3_600_000));
        // numeric offsets after a space: +0500 means civil minus 5h
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 +0500"), Some(1_796_806_366_000 - 5 * 3_600_000));
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 -0500"), Some(1_796_806_366_000 + 5 * 3_600_000));
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 GMT+0800"), Some(1_796_806_366_000 - 8 * 3_600_000));
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 GMT+08:00"), Some(1_796_806_366_000 - 8 * 3_600_000));
        // unknown trailing alphabetic tokens are NaN in V8
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 CET"), None);
        assert_eq!(parse_iso_ms("2026-12-09 08:52:46 IST"), None);
    }
}
