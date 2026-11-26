//! The Rust port of `rust/shims/fixedRangeSync.js`.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};
use std::cmp::Ordering;

mod pinned;

const DAY_MS: f64 = 86_400_000.0;
const DAILY_RANGE_DAYS: usize = 31;
const FIXED_RANGE_PAGE_BYTES: f64 = 512.0 * 1024.0;
const MAX_FIXED_RANGE_PAGES: f64 = 32.0;
const MAX_DAILY_RANGE_PAGES: f64 = 64.0;
const SYNC_WEEK_STARTS_ON: f64 = 1.0;
const FIXED_RANGE_NAMES: [&str; 4] = ["yesterday", "week", "last7", "last30"];

const ERR_INVALID_TIME_VALUE: &str = "Invalid time value"; // recorded-literal: V8 error text
const ERR_ROW_BUDGET: &str = "fixed range detail row exceeds page budget"; // recorded-literal: V8 error text
const ERR_CONVERT_OBJECT: &str = "Cannot convert undefined or null to object"; // recorded-literal: V8 error text
const ERR_DESTRUCTURE_MAX_UNDEFINED: &str =
    "Cannot destructure property 'maxPageBytes' of 'undefined' as it is undefined."; // recorded-literal: V8 error text
const ERR_DESTRUCTURE_MAX_NULL: &str =
    "Cannot destructure property 'maxPageBytes' of 'object null' as it is null."; // recorded-literal: V8 error text
const ERR_ADMIT_OPTIONS_NULL: &str =
    "Cannot read properties of null (reading 'preserveSessionTitles')"; // recorded-literal: V8 error text
const ERR_FILTER_NOT_FUNCTION: &str = "existing.trackedClients.filter is not a function"; // recorded-literal: V8 error text
const ERR_TODAY_SLICE_NOT_FUNCTION: &str = "today.slice is not a function"; // recorded-literal: V8 error text
const ERR_PAGES_SLICE_NOT_FUNCTION: &str = "pages.slice is not a function"; // recorded-literal: V8 error text
const ERR_ROW_NOT_ITERABLE: &str = ".for is not iterable"; // recorded-literal: V8 error text
const ERR_RETIRED_NOT_ITERABLE: &str = "(snapshot.retiredRevisions || []) is not iterable"; // recorded-literal: V8 error text

fn undefined() -> Value {
    crate::js::undefined()
}

fn is_undefined(value: &Value) -> bool {
    crate::js::is_undefined(value)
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

fn is_utf16_wire(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.len() == 1 && o.contains_key("$utf16"))
}

fn is_string_wire(value: &Value) -> bool {
    matches!(value, Value::String(_)) || is_utf16_wire(value)
}

fn type_of(value: &Value) -> &'static str {
    if is_undefined(value) {
        "undefined"
    } else if is_number_wire(value) {
        "number"
    } else if is_string_wire(value) {
        "string"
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

fn truthy(value: &Value) -> bool {
    if let Some(units) = string_units(value) {
        return !units.is_empty();
    }
    jssemantics::truthy(value)
}

fn arg(args: &Option<Vec<Value>>, index: usize) -> Value {
    args.as_ref()
        .and_then(|items| items.get(index))
        .cloned()
        .unwrap_or_else(undefined)
}

fn number(value: f64) -> Value {
    crate::js::number(value)
}

fn num_value(value: &Value) -> f64 {
    jssemantics::as_number(value).unwrap_or(f64::NAN)
}

fn string_units(value: &Value) -> Option<Vec<u16>> {
    crate::js::string_units(value)
}

fn string_lossy(value: &Value) -> String {
    if let Some(units) = string_units(value) {
        String::from_utf16_lossy(&units)
    } else {
        jssemantics::string_convert(value)
    }
}

fn string_equal(left: &Value, right: &Value) -> bool {
    match (string_units(left), string_units(right)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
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

fn set_prop(value: &mut Value, key: &str, item: Value) {
    if let Value::Object(map) = value {
        insert_js(map, String::from(key), item);
    }
}

fn object() -> Value {
    Value::Object(Map::new())
}

fn spread_entries(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(map)
            if !is_number_wire(value) && !is_undefined(value) && !is_utf16_wire(value) =>
        {
            jssemantics::key_order(map.keys().cloned())
                .into_iter()
                .map(|key| {
                    let item = map.get(&key).cloned().unwrap_or_else(undefined);
                    (key, item)
                })
                .collect()
        }
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        _ if is_string_wire(value) => string_units(value)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, unit)| (index.to_string(), crate::js::utf16_string(&[unit])))
            .collect(),
        _ => vec![],
    }
}

fn spread_into(target: &mut Value, source: &Value) {
    for (key, item) in spread_entries(source) {
        set_prop(target, &key, item);
    }
}

fn spread_object(source: &Value) -> Value {
    let mut out = object();
    spread_into(&mut out, source);
    out
}

fn object_keys_strict(value: &Value) -> Result<Vec<String>, String> {
    if is_nullish(value) {
        return Err(String::from(ERR_CONVERT_OBJECT));
    }
    Ok(spread_entries(value)
        .into_iter()
        .map(|(key, _)| key)
        .collect())
}

fn object_entries_strict(value: &Value) -> Result<Vec<(String, Value)>, String> {
    if is_nullish(value) {
        return Err(String::from(ERR_CONVERT_OBJECT));
    }
    Ok(spread_entries(value))
}

fn rest_object(value: &Value, excluded: &[&str]) -> Value {
    let mut out = object();
    for (key, item) in spread_entries(value) {
        if !excluded.iter().any(|skip| *skip == key) {
            set_prop(&mut out, &key, item);
        }
    }
    out
}

fn canonical_array_index(key: &str) -> Option<usize> {
    if key.is_empty() || key.len() > 10 {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    if !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse::<usize>().ok()
}

fn prop(value: &Value, key: &str) -> Value {
    if is_undefined(value) || is_number_wire(value) {
        return undefined();
    }
    if is_string_wire(value) {
        let units = string_units(value).unwrap_or_default();
        if key == "length" {
            return number(units.len() as f64);
        }
        return canonical_array_index(key)
            .and_then(|index| units.get(index).copied())
            .map(|unit| crate::js::utf16_string(&[unit]))
            .unwrap_or_else(undefined);
    }
    match value {
        Value::Object(map) => map.get(key).cloned().unwrap_or_else(undefined),
        Value::Array(items) => {
            if key == "length" {
                return number(items.len() as f64);
            }
            canonical_array_index(key)
                .and_then(|index| items.get(index))
                .cloned()
                .unwrap_or_else(undefined)
        }
        _ => undefined(),
    }
}

fn cannot_read(value: &Value, key: &str) -> String {
    if value.is_null() {
        format!("Cannot read properties of null (reading '{key}')") // recorded-literal: V8 error text
    } else {
        format!("Cannot read properties of undefined (reading '{key}')") // recorded-literal: V8 error text
    }
}

fn prop_required(value: &Value, key: &str) -> Result<Value, String> {
    if is_nullish(value) {
        Err(cannot_read(value, key))
    } else {
        Ok(prop(value, key))
    }
}

fn property_key(value: &Value) -> String {
    string_lossy(value)
}

fn object_has_own(value: &Value, key_value: &Value) -> Result<bool, String> {
    if is_nullish(value) {
        return Err(String::from(ERR_CONVERT_OBJECT));
    }
    let key = property_key(key_value);
    if is_number_wire(value) || matches!(value, Value::Bool(_)) {
        return Ok(false);
    }
    if is_string_wire(value) {
        return Ok(key == "length"
            || canonical_array_index(&key)
                .is_some_and(|index| index < string_units(value).unwrap_or_default().len()));
    }
    Ok(match value {
        Value::Object(map) => map.contains_key(&key),
        Value::Array(items) => {
            key == "length" || canonical_array_index(&key).is_some_and(|index| index < items.len())
        }
        _ => false,
    })
}

fn strict_eq(left: &Value, right: &Value) -> bool {
    if is_number_wire(left) || is_number_wire(right) {
        return match (jssemantics::as_number(left), jssemantics::as_number(right)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
    }
    if is_undefined(left) || is_undefined(right) {
        return is_undefined(left) && is_undefined(right);
    }
    if is_string_wire(left) || is_string_wire(right) {
        return string_equal(left, right);
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        // JSON wire data cannot preserve object identity. Distinct input occurrences are
        // distinct JS objects in the recorded corpus, so object operands never compare equal.
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => false,
        _ => false,
    }
}

fn same_value_zero(left: &Value, right: &Value) -> bool {
    if is_number_wire(left) && is_number_wire(right) {
        let a = num_value(left);
        let b = num_value(right);
        return (a.is_nan() && b.is_nan()) || a == b;
    }
    strict_eq(left, right)
}

fn set_contains(set: &[Value], needle: &Value) -> bool {
    set.iter().any(|item| same_value_zero(item, needle))
}

fn to_primitive_number_hint(value: &Value) -> Value {
    match value {
        Value::Array(_) => Value::String(string_lossy(value)),
        Value::Object(_)
            if !is_number_wire(value) && !is_undefined(value) && !is_utf16_wire(value) =>
        {
            Value::String(string_lossy(value))
        }
        _ => value.clone(),
    }
}

fn to_number_js(value: &Value) -> f64 {
    if let Some(units) = string_units(value) {
        return jssemantics::string_to_number(&String::from_utf16_lossy(&units));
    }
    jssemantics::to_number(value)
}

fn relational_order(left: &Value, right: &Value) -> Option<Ordering> {
    let left = to_primitive_number_hint(left);
    let right = to_primitive_number_hint(right);
    if is_string_wire(&left) && is_string_wire(&right) {
        let left_units = string_units(&left).unwrap_or_default();
        let right_units = string_units(&right).unwrap_or_default();
        return Some(left_units.cmp(&right_units));
    }
    let a = to_number_js(&left);
    let b = to_number_js(&right);
    if a.is_nan() || b.is_nan() {
        None
    } else {
        a.partial_cmp(&b)
    }
}

fn js_less(left: &Value, right: &Value) -> bool {
    relational_order(left, right) == Some(Ordering::Less)
}

fn js_greater(left: &Value, right: &Value) -> bool {
    relational_order(left, right) == Some(Ordering::Greater)
}

fn compare_keys(left: &Value, right: &Value) -> f64 {
    if js_less(left, right) {
        -1.0
    } else if js_greater(left, right) {
        1.0
    } else {
        0.0
    }
}

fn js_add(left: &Value, right: &Value) -> Value {
    let left = to_primitive_number_hint(left);
    let right = to_primitive_number_hint(right);
    if is_string_wire(&left) || is_string_wire(&right) {
        let mut text = string_lossy(&left);
        text.push_str(&string_lossy(&right));
        return Value::String(text);
    }
    number(to_number_js(&left) + to_number_js(&right))
}

fn is_integer_f64(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

fn is_integer_value(value: &Value) -> bool {
    jssemantics::as_number(value).is_some_and(is_integer_f64)
}

fn is_safe_integer_value(value: &Value) -> bool {
    jssemantics::as_number(value)
        .is_some_and(|n| n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
}

fn push_json_text(out: &mut Vec<u16>, text: &str) {
    out.extend(text.encode_utf16());
}

fn write_json_string_units(out: &mut Vec<u16>, units: &[u16]) {
    out.push(u16::from(b'"'));
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        match unit {
            0x22 => push_json_text(out, "\\\""),
            0x5c => push_json_text(out, "\\\\"),
            0x08 => push_json_text(out, "\\b"),
            0x0c => push_json_text(out, "\\f"),
            0x0a => push_json_text(out, "\\n"),
            0x0d => push_json_text(out, "\\r"),
            0x09 => push_json_text(out, "\\t"),
            0x00..=0x1f => push_json_text(out, &format!("\\u{:04x}", unit)),
            0xD800..=0xDBFF
                if index + 1 < units.len() && (0xDC00..=0xDFFF).contains(&units[index + 1]) =>
            {
                out.push(unit);
                out.push(units[index + 1]);
                index += 1;
            }
            0xD800..=0xDFFF => push_json_text(out, &format!("\\u{:04x}", unit)),
            _ => out.push(unit),
        }
        index += 1;
    }
    out.push(u16::from(b'"'));
}

fn write_json_finite_number(out: &mut Vec<u16>, n: f64) {
    if n == 0.0 {
        out.push(u16::from(b'0'));
    } else if n.fract() == 0.0 && n.abs() < 1e21 {
        if n.abs() < 9_223_372_036_854_775_808.0 {
            push_json_text(out, &(n as i64).to_string());
        } else {
            push_json_text(out, &format!("{}", n));
        }
    } else {
        push_json_text(out, &jssemantics::number_to_string(n));
    }
}

fn write_json_number(out: &mut Vec<u16>, n: &serde_json::Number) {
    if let Some(i) = n.as_i64() {
        push_json_text(out, &i.to_string());
        return;
    }
    if let Some(u) = n.as_u64() {
        push_json_text(out, &u.to_string());
        return;
    }
    let f = n.as_f64().unwrap_or(0.0);
    if f.is_finite() {
        write_json_finite_number(out, f);
    } else {
        push_json_text(out, "null");
    }
}

fn write_json_value_units(out: &mut Vec<u16>, value: &Value, in_array: bool) {
    if is_undefined(value) {
        if in_array {
            push_json_text(out, "null");
        }
        return;
    }
    if is_number_wire(value) {
        match jssemantics::as_number(value) {
            Some(n) if n.is_finite() => write_json_finite_number(out, n),
            _ => push_json_text(out, "null"),
        }
        return;
    }
    if is_utf16_wire(value) {
        write_json_string_units(out, &string_units(value).unwrap_or_default());
        return;
    }
    match value {
        Value::Null => push_json_text(out, "null"),
        Value::Bool(true) => push_json_text(out, "true"),
        Value::Bool(false) => push_json_text(out, "false"),
        Value::Number(n) => write_json_number(out, n),
        Value::String(text) => {
            let units: Vec<u16> = text.encode_utf16().collect();
            write_json_string_units(out, &units);
        }
        Value::Array(items) => {
            out.push(u16::from(b'['));
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(u16::from(b','));
                }
                write_json_value_units(out, item, true);
            }
            out.push(u16::from(b']'));
        }
        Value::Object(map) => {
            out.push(u16::from(b'{'));
            let mut first = true;
            for key in jssemantics::key_order(map.keys().cloned()) {
                let item = map.get(&key).unwrap_or(&Value::Null);
                if is_undefined(item) {
                    continue;
                }
                if !first {
                    out.push(u16::from(b','));
                }
                first = false;
                let key_units: Vec<u16> = key.encode_utf16().collect();
                write_json_string_units(out, &key_units);
                out.push(u16::from(b':'));
                write_json_value_units(out, item, false);
            }
            out.push(u16::from(b'}'));
        }
    }
}

fn json_stringify_units(value: &Value) -> Vec<u16> {
    let mut out = vec![];
    write_json_value_units(&mut out, value, false);
    out
}

fn utf8_len_from_utf16(units: &[u16]) -> usize {
    let mut len = 0;
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if unit <= 0x7f {
            len += 1;
        } else if unit <= 0x7ff {
            len += 2;
        } else if (0xD800..0xDC00).contains(&unit)
            && index + 1 < units.len()
            && (0xDC00..0xE000).contains(&units[index + 1])
        {
            len += 4;
            index += 1;
        } else {
            len += 3;
        }
        index += 1;
    }
    len
}

fn json_utf8_len(value: &Value) -> usize {
    utf8_len_from_utf16(&json_stringify_units(value))
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3_600_000;
    let minute = (rem % 3_600_000) / 60_000;
    let second = (rem % 60_000) / 1000;
    let milli = rem % 1000;
    let year_text = if (0..=9999).contains(&year) {
        format!("{:04}", year)
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{:06}", year)
    };
    format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year_text, month, day, hour, minute, second, milli
    )
}

fn valid_date_constructor_ms(ms: f64) -> Option<i64> {
    if ms.is_finite() && ms.abs() <= 8_640_000_000_000_000.0 {
        Some(ms.trunc() as i64)
    } else {
        None
    }
}

fn date_parse_ms(value: &Value) -> f64 {
    let text = string_lossy(value);
    jssemantics::parse_lenient_date_ms(&text).map_or(f64::NAN, |ms| ms as f64)
}

fn iso_date_time_ms(date: &str) -> Option<i64> {
    jssemantics::parse_iso_ms(&format!("{date}T00:00:00Z"))
}

fn valid_iso_ms(ms: f64) -> Option<i64> {
    valid_date_constructor_ms(ms)
}

fn shift_day(key: &Value, days: f64) -> Result<String, String> {
    let ms = date_parse_ms(key) + days * DAY_MS;
    let Some(ms) = valid_iso_ms(ms) else {
        return Err(String::from(ERR_INVALID_TIME_VALUE));
    };
    Ok(iso_from_ms(ms)[0..10].to_string())
}

fn utc_weekday(ms: i64) -> f64 {
    ((ms.div_euclid(86_400_000) + 4).rem_euclid(7)) as f64
}

fn date_key(value: &Value) -> String {
    if !is_string_wire(value) {
        return String::new();
    }
    let text = string_lossy(value);
    let bytes = text.as_bytes();
    if bytes.len() != 10
        || !bytes.iter().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                *byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
    {
        return String::new();
    }
    let Some(ms) = iso_date_time_ms(&text) else {
        return String::new();
    };
    if iso_from_ms(ms)[0..10] == text {
        text
    } else {
        String::new()
    }
}

fn detail_range_name(name: &Value) -> bool {
    if !is_string_wire(name) {
        return false;
    }
    let text = string_lossy(name);
    FIXED_RANGE_NAMES.iter().any(|fixed| *fixed == text) || !date_key(name).is_empty()
}

fn sort_strings_utf16(items: &mut [String]) {
    items.sort_by(|a, b| jssemantics::utf16_cmp(a, b));
}

fn iterable_values(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Array(items) => Some(items.clone()),
        _ if is_string_wire(value) => {
            let units = string_units(value).unwrap_or_default();
            let mut out = vec![];
            let mut index = 0;
            while index < units.len() {
                let unit = units[index];
                if (0xD800..0xDC00).contains(&unit)
                    && index + 1 < units.len()
                    && (0xDC00..0xE000).contains(&units[index + 1])
                {
                    let combined = 0x10000
                        + (((unit as u32) - 0xD800) << 10)
                        + (units[index + 1] as u32 - 0xDC00);
                    if let Some(ch) = char::from_u32(combined) {
                        out.push(Value::String(ch.to_string()));
                    }
                    index += 2;
                } else {
                    out.push(crate::js::utf16_string(&[unit]));
                    index += 1;
                }
            }
            Some(out)
        }
        Value::Object(map) if map.len() == 1 && map.contains_key("$set") => {
            map.get("$set").and_then(Value::as_array).cloned()
        }
        Value::Object(map) if map.len() == 1 && map.contains_key("$map") => {
            map.get("$map").and_then(Value::as_array).map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_array().map(|pair| Value::Array(pair.clone())))
                    .collect()
            })
        }
        _ => None,
    }
}

fn iter_values_or_err(value: &Value, expression: &str) -> Result<Vec<Value>, String> {
    iterable_values(value).ok_or_else(|| format!("{expression} is not iterable")) // recorded-literal: V8 error text
}

fn destructure_four(value: &Value) -> Result<[Value; 4], String> {
    let Some(items) = iterable_values(value) else {
        return Err(String::from(ERR_ROW_NOT_ITERABLE));
    };
    Ok([
        items.first().cloned().unwrap_or_else(undefined),
        items.get(1).cloned().unwrap_or_else(undefined),
        items.get(2).cloned().unwrap_or_else(undefined),
        items.get(3).cloned().unwrap_or_else(undefined),
    ])
}

fn to_integer_or_infinity(value: &Value) -> f64 {
    let n = to_number_js(value);
    if n.is_nan() {
        0.0
    } else if n.is_infinite() {
        n
    } else {
        n.trunc()
    }
}

fn slice_bound(relative: f64, len: f64) -> f64 {
    if relative == f64::NEG_INFINITY {
        0.0
    } else if relative < 0.0 {
        (len + relative).max(0.0)
    } else {
        relative.min(len)
    }
}

fn slice_indices(len: usize, start: &Value, end: Option<&Value>) -> (usize, usize) {
    let len_f = len as f64;
    let from = slice_bound(to_integer_or_infinity(start), len_f);
    let to = end.map_or(len_f, |value| {
        slice_bound(to_integer_or_infinity(value), len_f)
    });
    ((to - from).max(0.0) as usize, from as usize)
}

fn slice_method(
    value: &Value,
    start: &Value,
    end: &Value,
    expression: &str,
) -> Result<Value, String> {
    if is_nullish(value) {
        return Err(cannot_read(value, "slice"));
    }
    match value {
        Value::Array(items) => {
            let (count, from) = slice_indices(items.len(), start, Some(end));
            Ok(Value::Array(
                items.iter().skip(from).take(count).cloned().collect(),
            ))
        }
        _ if is_string_wire(value) => {
            let units = string_units(value).unwrap_or_default();
            let (count, from) = slice_indices(units.len(), start, Some(end));
            Ok(crate::js::utf16_string(
                &units
                    .iter()
                    .skip(from)
                    .take(count)
                    .copied()
                    .collect::<Vec<_>>(),
            ))
        }
        _ => Err(if expression == "today" {
            String::from(ERR_TODAY_SLICE_NOT_FUNCTION)
        } else {
            String::from(ERR_PAGES_SLICE_NOT_FUNCTION)
        }),
    }
}

fn object_from_entries(entries: Vec<(Value, Value)>) -> Value {
    let mut out = object();
    for (key, item) in entries {
        let key = property_key(&key);
        set_prop(&mut out, &key, item);
    }
    out
}

fn map_has(entries: &[(Value, Value)], key: &Value) -> bool {
    entries.iter().any(|(item, _)| same_value_zero(item, key))
}

fn map_set(entries: &mut Vec<(Value, Value)>, key: Value, value: Value) {
    if let Some((_, existing)) = entries
        .iter_mut()
        .find(|(item, _)| same_value_zero(item, &key))
    {
        *existing = value;
    } else {
        entries.push((key, value));
    }
}

fn make_set(value: &Value) -> Result<Vec<Value>, String> {
    if is_nullish(value) {
        return Ok(vec![]);
    }
    let Some(items) = iterable_values(value) else {
        let description = match type_of(value) {
            "number" => format!("number {}", jssemantics::number_to_string(num_value(value))),
            "boolean" => format!("boolean {}", if truthy(value) { "true" } else { "false" }),
            "string" => String::from("string"),
            _ => String::from("object"),
        };
        return Err(format!(
            "{description} is not iterable (cannot read property Symbol(Symbol.iterator))" // recorded-literal: V8 error text
        ));
    };
    let mut out = vec![];
    for item in items {
        if !set_contains(&out, &item) {
            out.push(item);
        }
    }
    Ok(out)
}

fn merge_periods_call(periods: Vec<Value>) -> Result<Value, String> {
    crate::usage_port::merge_periods(Some(periods))
}

fn normalize_period_call(input: Value, options: Value) -> Result<Value, String> {
    crate::usage_port::normalize_period(Some(vec![input, options]))
}

fn strip_session_text_call(period: Value, preserve_session_titles: Value) -> Result<Value, String> {
    let mut options = Map::new();
    insert_js(
        &mut options,
        String::from("preserveSessionTitles"),
        preserve_session_titles,
    );
    crate::usage_port::strip_session_text_from_period(Some(vec![period, Value::Object(options)]))
}

fn daily_range_keys_inner(window: &Value) -> Result<Vec<String>, String> {
    let start_value = if is_nullish(window) {
        undefined()
    } else {
        prop(window, "start")
    };
    let end_value = if is_nullish(window) {
        undefined()
    } else {
        prop(window, "end")
    };
    let start = date_key(&start_value);
    let end = date_key(&end_value);
    let start_ms = date_parse_ms(&Value::String(start.clone()));
    let end_ms = date_parse_ms(&Value::String(end.clone()));
    let length = (end_ms - start_ms) / DAY_MS + 1.0;
    if !is_integer_f64(length) || length < 1.0 || length > DAILY_RANGE_DAYS as f64 {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for index in 0..(length as usize) {
        out.push(shift_day(&Value::String(start.clone()), index as f64)?);
    }
    Ok(out)
}

fn daily_range_keys_value(start: Value, end: Value) -> Result<Vec<String>, String> {
    let mut window = Map::new();
    insert_js(&mut window, String::from("start"), start);
    insert_js(&mut window, String::from("end"), end);
    daily_range_keys_inner(&Value::Object(window))
}

fn removed_paged_clients_inner(existing: &Value, incoming: &Value) -> Result<Value, String> {
    let omitted = if is_nullish(existing) {
        undefined()
    } else {
        prop(existing, "sessionDetailsOmitted")
    };
    if !truthy(&omitted) {
        return Ok(Value::Array(vec![]));
    }
    let tracked = prop(existing, "trackedClients");
    if !truthy(&tracked) {
        return Ok(Value::Array(vec![]));
    }
    let incoming_tracked = prop_required(incoming, "trackedClients")?;
    let Some(incoming_clients) = incoming_tracked.as_array() else {
        return Ok(Value::Array(vec![]));
    };
    let active = make_set(&Value::Array(incoming_clients.clone()))?;
    let Some(existing_clients) = tracked.as_array() else {
        return Err(String::from(ERR_FILTER_NOT_FUNCTION));
    };
    Ok(Value::Array(
        existing_clients
            .iter()
            .filter(|client| !set_contains(&active, client))
            .cloned()
            .collect(),
    ))
}

fn decode_fixed_range_period_inner(
    index: &Value,
    pages: &Value,
    name: &Value,
) -> Result<Value, String> {
    if !detail_range_name(name) {
        return Ok(Value::Null);
    }
    if !object_has_own(index, name)? {
        return Ok(Value::Null);
    }
    let name_text = property_key(name);
    let metadata = prop(index, &name_text);
    let pages_length = prop_required(pages, "length")?;
    let page_count = prop_required(&metadata, "pageCount")?;
    if !strict_eq(&pages_length, &page_count) {
        return Ok(Value::Null);
    }
    let pages_iter = iter_values_or_err(pages, "pages")?;
    let mut sessions: Vec<(Value, Value)> = vec![];
    let mut projects: Vec<(Value, Value)> = vec![];
    for page in pages_iter {
        let rows = iter_values_or_err(&page, "page")?;
        for input in rows {
            let [range, kind, key, row] = destructure_four(&input)?;
            if !strict_eq(&range, name) {
                return Ok(Value::Null);
            }
            let in_sessions = strict_eq(&kind, &Value::String(String::from("sessions")));
            let in_projects = strict_eq(&kind, &Value::String(String::from("projects")));
            if !in_sessions && !in_projects {
                return Ok(Value::Null);
            }
            let details = if in_sessions {
                &mut sessions
            } else {
                &mut projects
            };
            if map_has(details, &key) {
                return Ok(Value::Null);
            }
            map_set(details, key, row);
        }
    }
    if !strict_eq(&number(sessions.len() as f64), &prop(&metadata, "sessions"))
        || !strict_eq(&number(projects.len() as f64), &prop(&metadata, "projects"))
    {
        return Ok(Value::Null);
    }
    let mut out = spread_object(&prop(&metadata, "totals"));
    set_prop(&mut out, "sessions", object_from_entries(sessions));
    set_prop(&mut out, "projects", object_from_entries(projects));
    Ok(out)
}

fn object_keys_len(value: &Value) -> Result<f64, String> {
    Ok(object_keys_strict(value)?.len() as f64)
}

fn encode_fixed_range_snapshot_inner(
    record: &Value,
    options_input: &Value,
) -> Result<Value, String> {
    if is_undefined(options_input) {
        return Err(String::from(ERR_DESTRUCTURE_MAX_UNDEFINED));
    }
    if options_input.is_null() {
        return Err(String::from(ERR_DESTRUCTURE_MAX_NULL));
    }
    let max_page_bytes = prop(options_input, "maxPageBytes");
    let mut preserve_session_titles = prop(options_input, "preserveSessionTitles");
    if is_undefined(&preserve_session_titles) {
        preserve_session_titles = Value::Bool(false);
    }

    let days = prop_required(record, "dailySessionPeriods")?;
    let mut names = vec![];
    if truthy(&days) {
        names = object_keys_strict(&days)?;
        sort_strings_utf16(&mut names);
    } else {
        names.extend(FIXED_RANGE_NAMES.iter().map(|name| String::from(*name)));
    }

    let mut ranges = object();
    let mut pages: Vec<Value> = vec![];
    for name in names {
        let window = if truthy(&days) {
            let mut out = Map::new();
            insert_js(&mut out, String::from("start"), Value::String(name.clone()));
            insert_js(&mut out, String::from("end"), Value::String(name.clone()));
            Value::Object(out)
        } else {
            let base = prop(record, "nativeRangeWindows");
            if is_nullish(&base) {
                undefined()
            } else {
                prop(&base, &name)
            }
        };
        let period = if truthy(&days) {
            prop(&days, &name)
        } else {
            let base = prop(record, "nativeRanges");
            if is_nullish(&base) {
                undefined()
            } else {
                prop(&base, &name)
            }
        };
        let start = date_key(&prop(&window, "start"));
        let end = date_key(&prop(&window, "end"));
        let total_tokens = if is_nullish(&period) {
            undefined()
        } else {
            prop(&period, "totalTokens")
        };
        if start.is_empty()
            || end.is_empty()
            || js_less(&Value::String(end.clone()), &Value::String(start.clone()))
            || !is_safe_integer_value(&total_tokens)
            || js_less(&prop(&period, "totalTokens"), &number(0.0))
        {
            continue;
        }

        let source = strip_session_text_call(period.clone(), preserve_session_titles.clone())?;
        let projects_enabled = Value::Bool(!strict_eq(
            &prop(record, "projectsEnabled"),
            &Value::Bool(false),
        ));
        let mut normalize_options = Map::new();
        insert_js(
            &mut normalize_options,
            String::from("projectsEnabled"),
            projects_enabled,
        );
        let normalized = normalize_period_call(source, Value::Object(normalize_options))?;
        let sessions = prop(&normalized, "sessions");
        let projects = prop(&normalized, "projects");
        let totals = rest_object(&normalized, &["sessions", "projects"]);

        let first_page = pages.len();
        let mut range_meta = Map::new();
        insert_js(&mut range_meta, String::from("start"), Value::String(start));
        insert_js(&mut range_meta, String::from("end"), Value::String(end));
        insert_js(&mut range_meta, String::from("totals"), totals);
        insert_js(
            &mut range_meta,
            String::from("sessions"),
            number(object_keys_len(&sessions)?),
        );
        insert_js(
            &mut range_meta,
            String::from("projects"),
            number(object_keys_len(&projects)?),
        );

        let mut page: Vec<Value> = vec![];
        let mut page_bytes = 2.0;
        for (kind, rows) in [("sessions", sessions), ("projects", projects)] {
            let mut entries = object_entries_strict(&rows)?;
            entries.sort_by(|(left, _), (right, _)| {
                if js_less(&Value::String(left.clone()), &Value::String(right.clone())) {
                    Ordering::Less
                } else if js_greater(&Value::String(left.clone()), &Value::String(right.clone())) {
                    Ordering::Greater
                } else {
                    Ordering::Equal
                }
            });
            for (key, value) in entries {
                let row = Value::Array(vec![
                    Value::String(name.clone()),
                    Value::String(String::from(kind)),
                    Value::String(key),
                    value,
                ]);
                let bytes = json_utf8_len(&row) as f64;
                if js_greater(&number(bytes + 2.0), &max_page_bytes) {
                    return Err(String::from(ERR_ROW_BUDGET));
                }
                let comma = if page.is_empty() { 0.0 } else { 1.0 };
                if js_greater(&number(page_bytes + bytes + comma), &max_page_bytes) {
                    pages.push(Value::Array(page));
                    page = vec![];
                    page_bytes = 2.0;
                }
                let comma = if page.is_empty() { 0.0 } else { 1.0 };
                page_bytes += bytes + comma;
                page.push(row);
            }
        }
        if !page.is_empty() {
            pages.push(Value::Array(page));
        }
        insert_js(
            &mut range_meta,
            String::from("firstPage"),
            number(first_page as f64),
        );
        insert_js(
            &mut range_meta,
            String::from("pageCount"),
            number(pages.len() as f64 - first_page as f64),
        );
        if let Value::Object(map) = &mut ranges {
            insert_js(map, name, Value::Object(range_meta));
        }
    }

    let mut out = Map::new();
    insert_js(&mut out, String::from("ranges"), ranges);
    insert_js(&mut out, String::from("pages"), Value::Array(pages));
    Ok(Value::Object(out))
}

fn legacy_fixed_range_view_inner(
    index: &Value,
    pages: &Value,
    today: &Value,
) -> Result<Value, String> {
    let yesterday = shift_day(today, -1.0)?;
    let today_iso_input = js_add(today, &Value::String(String::from("T00:00:00Z")));
    let weekday_ms = date_parse_ms(&today_iso_input);
    let weekday = valid_date_constructor_ms(weekday_ms).map_or(f64::NAN, utc_weekday);
    let week_delta = -((weekday - SYNC_WEEK_STARTS_ON + 7.0) % 7.0);
    let week_start = shift_day(today, week_delta)?;
    let last7_start = shift_day(today, -6.0)?;
    let last30_start = shift_day(today, -29.0)?;

    let mut windows = Map::new();
    let mut insert_window = |name: &str, start: String, end: Value| {
        let mut window = Map::new();
        insert_js(&mut window, String::from("start"), Value::String(start));
        insert_js(&mut window, String::from("end"), end);
        insert_js(&mut windows, String::from(name), Value::Object(window));
    };
    insert_window("yesterday", yesterday.clone(), Value::String(yesterday));
    insert_window("week", week_start, today.clone());
    insert_window("last7", last7_start, today.clone());
    insert_window("last30", last30_start, today.clone());
    let windows = Value::Object(windows);

    let entries = object_entries_strict(index)?;
    let mut decoded_entries = vec![];
    for (key, range) in entries {
        let first_page = prop_required(&range, "firstPage")?;
        let page_count = prop_required(&range, "pageCount")?;
        let end = js_add(&first_page, &page_count);
        let selected = slice_method(pages, &first_page, &end, "pages")?;
        let decoded =
            decode_fixed_range_period_inner(index, &selected, &Value::String(key.clone()))?;
        decoded_entries.push((Value::String(key), decoded));
    }
    let decoded = object_from_entries(decoded_entries);

    let mut native_ranges = object();
    if let Value::Object(window_map) = &windows {
        for (name, window) in window_map {
            let days = daily_range_keys_inner(window)?;
            if !days.is_empty() && days.iter().all(|day| truthy(&prop(&decoded, day))) {
                let periods = days
                    .iter()
                    .map(|day| prop(&decoded, day))
                    .collect::<Vec<_>>();
                let merged = merge_periods_call(periods)?;
                if let Value::Object(map) = &mut native_ranges {
                    insert_js(map, name.clone(), merged);
                }
            }
        }
    }

    let mut input = Map::new();
    insert_js(&mut input, String::from("nativeRanges"), native_ranges);
    insert_js(&mut input, String::from("nativeRangeWindows"), windows);
    let mut options = Map::new();
    insert_js(
        &mut options,
        String::from("maxPageBytes"),
        number(FIXED_RANGE_PAGE_BYTES),
    );
    insert_js(
        &mut options,
        String::from("preserveSessionTitles"),
        Value::Bool(true),
    );
    encode_fixed_range_snapshot_inner(&Value::Object(input), &Value::Object(options))
}

fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    for byte in &mut bytes {
        *byte = (pinned::random() * 256.0).floor() as u8;
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = |byte: u8| format!("{:02x}", byte);
    format!(
        "{}{}{}{}-{}{}-{}{}-{}{}-{}{}{}{}{}{}",
        hex(bytes[0]),
        hex(bytes[1]),
        hex(bytes[2]),
        hex(bytes[3]),
        hex(bytes[4]),
        hex(bytes[5]),
        hex(bytes[6]),
        hex(bytes[7]),
        hex(bytes[8]),
        hex(bytes[9]),
        hex(bytes[10]),
        hex(bytes[11]),
        hex(bytes[12]),
        hex(bytes[13]),
        hex(bytes[14]),
        hex(bytes[15])
    )
}

fn admit_fixed_range_page_inner(value: &Value, options_input: &Value) -> Result<Value, String> {
    let options = if is_undefined(options_input) {
        object()
    } else {
        options_input.clone()
    };
    if options.is_null() {
        return Err(String::from(ERR_ADMIT_OPTIONS_NULL));
    }
    let mut preserve_session_titles = prop(&options, "preserveSessionTitles");
    if is_undefined(&preserve_session_titles) {
        preserve_session_titles = Value::Bool(false);
    }
    let mut projects_enabled = prop(&options, "projectsEnabled");
    if is_undefined(&projects_enabled) {
        projects_enabled = Value::Bool(true);
    }

    let Some(items) = value.as_array() else {
        return Ok(Value::Null);
    };
    if items.is_empty() || json_utf8_len(value) as f64 > FIXED_RANGE_PAGE_BYTES {
        return Ok(Value::Null);
    }
    let mut admitted = vec![];
    for input in items {
        let Some(row_items) = input.as_array() else {
            return Ok(Value::Null);
        };
        if row_items.len() != 4 {
            return Ok(Value::Null);
        }
        let name = &row_items[0];
        let raw_kind = &row_items[1];
        let key = &row_items[2];
        let row = &row_items[3];
        if !is_string_wire(name)
            || !detail_range_name(name)
            || !is_string_wire(key)
            || !truthy(key)
            || !is_object_value(row)
        {
            return Ok(Value::Null);
        }
        let sessions_kind = strict_eq(raw_kind, &Value::String(String::from("sessions")));
        let projects_kind = strict_eq(raw_kind, &Value::String(String::from("projects")));
        if !sessions_kind && !projects_kind {
            return Ok(Value::Null);
        }
        let kind = if projects_kind {
            "projects"
        } else {
            "sessions"
        };
        if projects_kind && !truthy(&projects_enabled) {
            return Ok(Value::Null);
        }

        let mut inner = object();
        set_prop(&mut inner, &string_lossy(key), row.clone());
        let mut period_input = object();
        set_prop(&mut period_input, kind, inner);
        let stripped = strip_session_text_call(period_input, preserve_session_titles.clone())?;
        let mut normalize_options = Map::new();
        insert_js(
            &mut normalize_options,
            String::from("projectsEnabled"),
            projects_enabled.clone(),
        );
        let period = normalize_period_call(stripped, Value::Object(normalize_options))?;
        let normalized_entries = object_entries_strict(&prop(&period, kind))?;
        if normalized_entries.len() != 1
            || !strict_eq(&Value::String(normalized_entries[0].0.clone()), key)
        {
            return Ok(Value::Null);
        }
        admitted.push(Value::Array(vec![
            name.clone(),
            Value::String(String::from(kind)),
            key.clone(),
            normalized_entries[0].1.clone(),
        ]));
    }
    Ok(Value::Array(admitted))
}

fn admit_fixed_range_page_no_options(value: &Value) -> Result<Value, String> {
    admit_fixed_range_page_inner(value, &undefined())
}

fn redact_daily_range_snapshot_inner(snapshot: &Value, day: &Value) -> Result<Value, String> {
    if !truthy(day) {
        return Ok(Value::Null);
    }
    let ranges_value = prop_required(snapshot, "ranges")?;
    let ranges_value = if truthy(&ranges_value) {
        ranges_value
    } else {
        object()
    };
    if !object_has_own(&ranges_value, day)? {
        return Ok(Value::Null);
    }
    let pages_value = prop_required(snapshot, "pages")?;
    let Some(page_items) = pages_value.as_array() else {
        return Ok(Value::Null);
    };
    let mut pages = vec![];
    for page in page_items {
        pages.push(admit_fixed_range_page_no_options(page)?);
    }
    if pages.iter().any(|page| !truthy(page)) {
        return Ok(Value::Null);
    }

    let mut out = rest_object(snapshot, &["titleGeneration"]);
    set_prop(&mut out, "pages", Value::Array(pages));
    set_prop(&mut out, "revision", Value::String(random_uuid()));

    let retired_source = prop(snapshot, "retiredRevisions");
    let retired_source = if truthy(&retired_source) {
        retired_source
    } else {
        Value::Array(vec![])
    };
    let Some(retired_items) = iterable_values(&retired_source) else {
        return Err(String::from(ERR_RETIRED_NOT_ITERABLE));
    };
    let mut retired = retired_items;
    retired.push(prop(snapshot, "revision"));
    set_prop(&mut out, "retiredRevisions", Value::Array(retired));
    Ok(out)
}

fn is_object_value(value: &Value) -> bool {
    !value.is_null() && type_of(value) == "object" && !matches!(value, Value::Array(_))
}

fn valid_fixed_range_index(ranges: &Value, total_pages: &Value) -> Result<bool, String> {
    if !is_object_value(ranges) {
        return Ok(false);
    }
    let mut names = object_keys_strict(ranges)?;
    let daily = names
        .iter()
        .all(|name| !date_key(&Value::String(name.clone())).is_empty());
    if names.is_empty()
        || names.len() as f64
            > if daily {
                DAILY_RANGE_DAYS as f64
            } else {
                FIXED_RANGE_NAMES.len() as f64
            }
        || !is_integer_value(total_pages)
        || js_less(total_pages, &number(0.0))
        || js_greater(
            total_pages,
            &number(if daily {
                MAX_DAILY_RANGE_PAGES
            } else {
                MAX_FIXED_RANGE_PAGES
            }),
        )
        || (!daily
            && names
                .iter()
                .any(|name| !FIXED_RANGE_NAMES.iter().any(|fixed| fixed == name)))
    {
        return Ok(false);
    }
    let mut next_page = 0.0;
    let iteration_names: Vec<String> = if daily {
        sort_strings_utf16(&mut names);
        names
    } else {
        FIXED_RANGE_NAMES
            .iter()
            .map(|name| String::from(*name))
            .collect()
    };
    for name in iteration_names {
        if !object_has_own(ranges, &Value::String(name.clone()))? {
            continue;
        }
        let metadata = prop(ranges, &name);
        if !is_object_value(&metadata) {
            return Ok(false);
        }
        let start = prop(&metadata, "start");
        let end = prop(&metadata, "end");
        let totals = prop(&metadata, "totals");
        let sessions = prop(&metadata, "sessions");
        let projects = prop(&metadata, "projects");
        let first_page = prop(&metadata, "firstPage");
        let page_count = prop(&metadata, "pageCount");
        if !is_object_value(&totals)
            || date_key(&start).is_empty()
            || date_key(&end).is_empty()
            || js_greater(&start, &end)
            || !is_safe_integer_value(&prop(&totals, "totalTokens"))
            || js_less(&prop(&totals, "totalTokens"), &number(0.0))
            || !is_integer_value(&sessions)
            || js_less(&sessions, &number(0.0))
            || !is_integer_value(&projects)
            || js_less(&projects, &number(0.0))
            || !strict_eq(&first_page, &number(next_page))
            || !is_integer_value(&page_count)
            || js_less(&page_count, &number(0.0))
        {
            return Ok(false);
        }
        let details_sum = js_add(&sessions, &projects);
        let zero_details = strict_eq(&details_sum, &number(0.0));
        let zero_pages = strict_eq(&page_count, &number(0.0));
        if zero_pages != zero_details {
            return Ok(false);
        }
        next_page += num_value(&page_count);
    }
    Ok(strict_eq(&number(next_page), total_pages))
}

fn admit_fixed_range_index_inner(ranges: &Value, total_pages: &Value) -> Result<Value, String> {
    if !valid_fixed_range_index(ranges, total_pages)? {
        return Ok(Value::Null);
    }
    let mut out_entries = vec![];
    for (name, entry) in object_entries_strict(ranges)? {
        let mut input = spread_object(&prop(&entry, "totals"));
        set_prop(&mut input, "sessions", object());
        set_prop(&mut input, "projects", object());
        let normalized = normalize_period_call(input, undefined())?;
        let totals = rest_object(&normalized, &["sessions", "projects"]);
        let mut admitted = Map::new();
        insert_js(&mut admitted, String::from("start"), prop(&entry, "start"));
        insert_js(&mut admitted, String::from("end"), prop(&entry, "end"));
        insert_js(
            &mut admitted,
            String::from("firstPage"),
            prop(&entry, "firstPage"),
        );
        insert_js(
            &mut admitted,
            String::from("pageCount"),
            prop(&entry, "pageCount"),
        );
        insert_js(
            &mut admitted,
            String::from("sessions"),
            prop(&entry, "sessions"),
        );
        insert_js(
            &mut admitted,
            String::from("projects"),
            prop(&entry, "projects"),
        );
        insert_js(&mut admitted, String::from("totals"), totals);
        out_entries.push((Value::String(name), Value::Object(admitted)));
    }
    Ok(object_from_entries(out_entries))
}

fn ranges_match_device_day_inner(ranges: &Value, today: &Value) -> Result<Value, String> {
    let key = date_key(today);
    if key.is_empty() {
        return Ok(Value::Bool(false));
    }
    let today_ms = date_parse_ms(&Value::String(key.clone()));
    let names = object_keys_strict(ranges)?;
    if names
        .iter()
        .any(|name| !date_key(&Value::String(name.clone())).is_empty())
    {
        let start = shift_day(&Value::String(key.clone()), 1.0 - DAILY_RANGE_DAYS as f64)?;
        let days = daily_range_keys_value(Value::String(start), Value::String(key))?;
        let matches = names.len() == days.len()
            && days.iter().all(|day| {
                let range = prop(ranges, day);
                let start = if is_nullish(&range) {
                    undefined()
                } else {
                    prop(&range, "start")
                };
                strict_eq(&start, &Value::String(day.clone()))
                    && strict_eq(&prop(&range, "end"), &Value::String(day.clone()))
            });
        return Ok(Value::Bool(matches));
    }

    for (name, range) in object_entries_strict(ranges)? {
        let end_value = prop_required(&range, "end")?;
        let start_value = prop_required(&range, "start")?;
        let end = date_parse_ms(&end_value);
        let start = date_parse_ms(&start_value);
        let days = (end - start) / DAY_MS + 1.0;
        if name == "yesterday" {
            if !(days == 1.0 && end == today_ms - DAY_MS) {
                return Ok(Value::Bool(false));
            }
            continue;
        }
        if end != today_ms {
            return Ok(Value::Bool(false));
        }
        let valid = if name == "week" {
            (1.0..=7.0).contains(&days)
        } else {
            days == if name == "last7" { 7.0 } else { 30.0 }
        };
        if !valid {
            return Ok(Value::Bool(false));
        }
    }
    Ok(Value::Bool(true))
}

fn restore_paged_client_sessions_inner(
    existing: &Value,
    index: &Value,
    pages: &Value,
    removed: &Value,
) -> Result<Value, String> {
    let period_windows = prop_required(existing, "periodWindows")?;
    let today = if is_nullish(&period_windows) {
        undefined()
    } else {
        let today_object = prop(&period_windows, "today");
        if is_nullish(&today_object) {
            undefined()
        } else {
            prop(&today_object, "key")
        }
    };
    if !truthy(&today) || !object_has_own(index, &today)? {
        return Ok(existing.clone());
    }

    let mut periods = spread_object(&prop(existing, "periods"));
    let removed_set = make_set(removed)?;
    for name in ["today", "month"] {
        let omitted_base = prop(existing, "sessionDetailsOmitted");
        let omitted = if is_nullish(&omitted_base) {
            undefined()
        } else {
            prop(&omitted_base, name)
        };
        if !truthy(&omitted) {
            continue;
        }
        let start = if name == "month" {
            let prefix = slice_method(&today, &number(0.0), &number(7.0), "today")?;
            js_add(&prefix, &Value::String(String::from("-01")))
        } else {
            today.clone()
        };
        let keys = daily_range_keys_value(start, today.clone())?;
        let mut slices = vec![];
        for key in keys {
            let range = prop(index, &key);
            if !truthy(&range) {
                continue;
            }
            let first_page = prop_required(&range, "firstPage")?;
            let page_count = prop_required(&range, "pageCount")?;
            let end = js_add(&first_page, &page_count);
            let selected = slice_method(pages, &first_page, &end, "pages")?;
            let period =
                decode_fixed_range_period_inner(index, &selected, &Value::String(key.clone()))?;
            if truthy(&period) {
                let mut filtered = vec![];
                for (session_key, session) in object_entries_strict(&prop(&period, "sessions"))? {
                    let client = prop_required(&session, "client")?;
                    if set_contains(&removed_set, &client) {
                        filtered.push((Value::String(session_key), session));
                    }
                }
                let mut slice = Map::new();
                insert_js(
                    &mut slice,
                    String::from("sessions"),
                    object_from_entries(filtered),
                );
                slices.push(Value::Object(slice));
            }
        }
        let merged = merge_periods_call(slices)?;
        let retained = prop(&merged, "sessions");
        let existing_period = prop(&periods, name);
        let mut replacement = spread_object(&existing_period);
        let base_sessions = if is_nullish(&existing_period) {
            return Err(cannot_read(&existing_period, "sessions"));
        } else {
            prop(&existing_period, "sessions")
        };
        let mut merged_sessions = spread_object(&base_sessions);
        spread_into(&mut merged_sessions, &retained);
        set_prop(&mut replacement, "sessions", merged_sessions);
        set_prop(&mut periods, name, replacement);
    }

    let mut out = spread_object(existing);
    set_prop(&mut out, "periods", periods);
    Ok(out)
}

fn fixed_range_row_key_inner(row: &Value) -> Result<Value, String> {
    let first = prop_required(row, "0")?;
    let second = prop_required(row, "1")?;
    let third = prop_required(row, "2")?;
    Ok(crate::js::utf16_string(&json_stringify_units(
        &Value::Array(vec![first, second, third]),
    )))
}

fn compare_fixed_range_rows_inner(left: &Value, right: &Value) -> Result<Value, String> {
    let left0 = prop_required(left, "0")?;
    let right0 = prop_required(right, "0")?;
    let mut result = compare_keys(&left0, &right0);
    if result == 0.0 {
        let right1 = prop_required(right, "1")?;
        let left1 = prop_required(left, "1")?;
        result = compare_keys(&right1, &left1);
    }
    if result == 0.0 {
        let left2 = prop_required(left, "2")?;
        let right2 = prop_required(right, "2")?;
        result = compare_keys(&left2, &right2);
    }
    Ok(number(result))
}

/// Port of `dailyRangeKeys` (`rust/shims/fixedRangeSync.js:3`).
pub fn daily_range_keys(args: Option<Vec<Value>>) -> Result<Value, String> {
    Ok(Value::Array(
        daily_range_keys_inner(&arg(&args, 0))?
            .into_iter()
            .map(Value::String)
            .collect(),
    ))
}

/// Port of `encodeFixedRangeSnapshot` (`rust/shims/fixedRangeSync.js:4`).
pub fn encode_fixed_range_snapshot(args: Option<Vec<Value>>) -> Result<Value, String> {
    encode_fixed_range_snapshot_inner(&arg(&args, 0), &arg(&args, 1))
}

/// Port of `decodeFixedRangePeriod` (`rust/shims/fixedRangeSync.js:5`).
pub fn decode_fixed_range_period(args: Option<Vec<Value>>) -> Result<Value, String> {
    decode_fixed_range_period_inner(&arg(&args, 0), &arg(&args, 1), &arg(&args, 2))
}

/// Port of `legacyFixedRangeView` (`rust/shims/fixedRangeSync.js:6`).
pub fn legacy_fixed_range_view(args: Option<Vec<Value>>) -> Result<Value, String> {
    legacy_fixed_range_view_inner(&arg(&args, 0), &arg(&args, 1), &arg(&args, 2))
}

/// Port of `removedPagedClients` (`rust/shims/fixedRangeSync.js:7`).
pub fn removed_paged_clients(args: Option<Vec<Value>>) -> Result<Value, String> {
    removed_paged_clients_inner(&arg(&args, 0), &arg(&args, 1))
}

/// Port of `restorePagedClientSessions` (`rust/shims/fixedRangeSync.js:8`).
pub fn restore_paged_client_sessions(args: Option<Vec<Value>>) -> Result<Value, String> {
    restore_paged_client_sessions_inner(
        &arg(&args, 0),
        &arg(&args, 1),
        &arg(&args, 2),
        &arg(&args, 3),
    )
}

/// Port of `redactDailyRangeSnapshot` (`rust/shims/fixedRangeSync.js:9`).
pub fn redact_daily_range_snapshot(args: Option<Vec<Value>>) -> Result<Value, String> {
    redact_daily_range_snapshot_inner(&arg(&args, 0), &arg(&args, 1))
}

/// Port of `admitFixedRangeIndex` (`rust/shims/fixedRangeSync.js:10`).
pub fn admit_fixed_range_index(args: Option<Vec<Value>>) -> Result<Value, String> {
    admit_fixed_range_index_inner(&arg(&args, 0), &arg(&args, 1))
}

/// Port of `admitFixedRangePage` (`rust/shims/fixedRangeSync.js:11`).
pub fn admit_fixed_range_page(args: Option<Vec<Value>>) -> Result<Value, String> {
    admit_fixed_range_page_inner(&arg(&args, 0), &arg(&args, 1))
}

/// Port of `rangesMatchDeviceDay` (`rust/shims/fixedRangeSync.js:12`).
pub fn ranges_match_device_day(args: Option<Vec<Value>>) -> Result<Value, String> {
    ranges_match_device_day_inner(&arg(&args, 0), &arg(&args, 1))
}

/// Port of `fixedRangeRowKey` (`rust/shims/fixedRangeSync.js:13`).
pub fn fixed_range_row_key(args: Option<Vec<Value>>) -> Result<Value, String> {
    fixed_range_row_key_inner(&arg(&args, 0))
}

/// Port of `compareFixedRangeRows` (`rust/shims/fixedRangeSync.js:14`).
pub fn compare_fixed_range_rows(args: Option<Vec<Value>>) -> Result<Value, String> {
    compare_fixed_range_rows_inner(&arg(&args, 0), &arg(&args, 1))
}
