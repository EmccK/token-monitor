//! The Rust port of `rust/shims/fixedRangeUploads.js`.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

const MAX_DAILY_RANGE_PAGES: f64 = 64.0;

const ERR_NOT_ITERABLE: &str = "(snapshot.retiredRevisions || []) is not iterable"; // recorded-literal: V8 error text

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

/// Own enumerable properties the way a JS object spread or rest destructuring enumerates
/// them: plain objects by key order (integer-like keys first), arrays and strings by index.
/// Wire marker objects stand for primitives there and contribute nothing.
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

/// Reading `value[key]` the way JS does on wire data: primitives yield `undefined` except
/// string indexing and `length`; nothing throws.
fn prop(value: &Value, key: &str) -> Value {
    if is_undefined(value) || is_number_wire(value) || matches!(value, Value::Bool(_)) {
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
        Value::Null => undefined(),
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
        return match (string_units(left), string_units(right)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        // JSON wire data carries no object identity, and a JSON.parse'd payload never shares
        // one object reference between two positions: object operands never compare equal.
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => false,
        _ => false,
    }
}

/// `Number.isSafeInteger`: integral and within 2^53 - 1.
fn is_safe_integer(value: &Value) -> bool {
    if !is_number_wire(value) {
        return false;
    }
    let n = num_value(value);
    n.is_finite() && n.fract() == 0.0 && n.abs() <= 2f64.powi(53) - 1.0
}

/// `Date.parse(value)`: the argument coerces to a string first, then V8's lenient
/// parse runs. Never throws; an unparseable string is NaN.
fn date_parse_ms(value: &Value) -> f64 {
    let text = jssemantics::string_convert(value);
    match jssemantics::parse_lenient_date_ms(&text) {
        Some(ms) => ms as f64,
        None => f64::NAN,
    }
}

/// The elements of `[...value]` for the wire-iterables: arrays in order, strings by
/// Unicode code point (the JS string iterator keeps surrogate pairs together).
fn spread_iterable(value: &Value) -> Option<Vec<Value>> {
    if let Value::Array(items) = value {
        return Some(items.clone());
    }
    let units = string_units(value)?;
    let mut out = vec![];
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..0xDC00).contains(&unit)
            && index + 1 < units.len()
            && (0xDC00..0xE000).contains(&units[index + 1])
        {
            out.push(crate::js::utf16_string(&[unit, units[index + 1]]));
            index += 2;
        } else {
            out.push(crate::js::utf16_string(&[unit]));
            index += 1;
        }
    }
    Some(out)
}

/// Port of `retireFixedRangeSnapshot` (`rust/shims/fixedRangeUploads.js:3`).
pub fn retire_fixed_range_snapshot(args: Option<Vec<Value>>) -> Result<Value, String> {
    let snapshot = arg(&args, 0);
    let observed_at = if is_nullish(&snapshot) {
        return Err(cannot_read(&snapshot, "observedAt"));
    } else {
        prop(&snapshot, "observedAt")
    };
    let retired_input = prop(&snapshot, "retiredRevisions");
    let source = if truthy(&retired_input) {
        match spread_iterable(&retired_input) {
            Some(items) => items,
            None => return Err(String::from(ERR_NOT_ITERABLE)),
        }
    } else {
        vec![]
    };
    let revision = prop(&snapshot, "revision");
    let mut retired = source;
    retired.push(revision);
    let mut out = object();
    set_prop(&mut out, "observedAt", observed_at);
    set_prop(&mut out, "revision", Value::Null);
    set_prop(&mut out, "pageCount", number(0.0));
    set_prop(&mut out, "pages", Value::Array(vec![]));
    set_prop(&mut out, "retiredRevisions", Value::Array(retired));
    Ok(out)
}

/// Port of `rememberFixedRangeObservation` (`rust/shims/fixedRangeUploads.js:6`). The shim
/// returns the post-call record: the original's only effect is the in-place mutation.
pub fn remember_fixed_range_observation(args: Option<Vec<Value>>) -> Result<Value, String> {
    let mut record = arg(&args, 0);
    let previous = arg(&args, 1);
    let latest = if is_nullish(&previous) {
        undefined()
    } else {
        let observed = prop(&previous, "fixedRangeObservedAt");
        if is_nullish(&observed) {
            prop(&previous, "updatedAt")
        } else {
            observed
        }
    };
    let latest_time = date_parse_ms(&latest);
    if is_nullish(&record) {
        return Err(cannot_read(&record, "updatedAt"));
    }
    let incoming_time = date_parse_ms(&prop(&record, "updatedAt"));
    if latest_time.is_finite() && (!incoming_time.is_finite() || latest_time > incoming_time) {
        let plain_object = matches!(&record, Value::Object(_))
            && !is_number_wire(&record)
            && !is_utf16_wire(&record);
        if plain_object {
            if let Value::Object(map) = &mut record {
                insert_js(map, String::from("fixedRangeObservedAt"), latest.clone());
            }
        } else if matches!(record, Value::Array(_)) {
            // Arrays accept the property in JS but JSON.stringify drops non-index keys,
            // so the mutation never reaches the wire.
        } else if let Value::Bool(b) = record {
            return Err(format!(
                "Cannot create property 'fixedRangeObservedAt' on boolean '{b}'" // recorded-literal: V8 error text
            ));
        } else if is_number_wire(&record) {
            return Err(format!(
                "Cannot create property 'fixedRangeObservedAt' on number '{}'", // recorded-literal: V8 error text
                jssemantics::number_to_string(num_value(&record))
            ));
        } else if is_string_wire(&record) {
            let units = string_units(&record).unwrap_or_default();
            return Err(format!(
                "Cannot create property 'fixedRangeObservedAt' on string '{}'", // recorded-literal: V8 error text
                String::from_utf16_lossy(&units)
            ));
        }
    }
    Ok(record)
}

/// Port of `hasCurrentFixedRangeObservation` (`rust/shims/fixedRangeUploads.js:7`).
pub fn has_current_fixed_range_observation(args: Option<Vec<Value>>) -> Result<Value, String> {
    let device = arg(&args, 0);
    if !truthy(&device) {
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(!truthy(&prop(&device, "fixedRangeObservedAt"))))
}

/// Port of `withoutFixedRangeObservation` (`rust/shims/fixedRangeUploads.js:8`).
pub fn without_fixed_range_observation(args: Option<Vec<Value>>) -> Result<Value, String> {
    let device = arg(&args, 0);
    if is_nullish(&device) {
        return Err(cannot_read(&device, "fixedRangeObservedAt"));
    }
    if !truthy(&prop(&device, "fixedRangeObservedAt")) {
        return Ok(device);
    }
    let mut out = object();
    for (key, item) in spread_entries(&device) {
        if key != "fixedRangeObservedAt" {
            set_prop(&mut out, &key, item);
        }
    }
    Ok(out)
}

/// Port of `fixedRangeRequestPages` (`rust/shims/fixedRangeUploads.js:9`).
pub fn fixed_range_request_pages(args: Option<Vec<Value>>) -> Result<Value, String> {
    let payload = arg(&args, 0);
    let pages_value = if is_nullish(&payload) {
        undefined()
    } else {
        prop(&payload, "pages")
    };
    if is_undefined(&pages_value) {
        return Ok(Value::Array(vec![payload]));
    }
    let first_page = prop(&payload, "firstPage");
    if !is_undefined(&first_page) {
        let revision = prop(&payload, "revision");
        let observed_at = prop(&payload, "observedAt");
        let title_generation = prop(&payload, "sessionTitleSyncGeneration");
        let base_revision = prop(&payload, "baseRevision");
        let pages = pages_value.clone();
        let valid = is_safe_integer(&first_page)
            && num_value(&first_page) >= 0.0
            && matches!(&pages, Value::Array(items) if !items.is_empty())
            && num_value(&first_page) + pages.as_array().map_or(0.0, |p| p.len() as f64)
                <= MAX_DAILY_RANGE_PAGES;
        if !valid {
            return Ok(Value::Null);
        }
        let items = pages.as_array().cloned().unwrap_or_default();
        let first = num_value(&first_page);
        let mut expanded = vec![];
        let mut rejected = false;
        for (offset, entry) in items.iter().enumerate() {
            let mut entry = entry.clone();
            if is_safe_integer(&entry) && num_value(&entry) >= 0.0 && is_string_wire(&base_revision)
            {
                let mut delta = object();
                set_prop(&mut delta, "baseRevision", base_revision.clone());
                set_prop(&mut delta, "basePage", entry.clone());
                set_prop(&mut delta, "upsert", Value::Array(vec![]));
                set_prop(&mut delta, "remove", Value::Array(vec![]));
                let mut wrapper = object();
                set_prop(&mut wrapper, "delta", delta);
                entry = wrapper;
            }
            let is_plain_object = matches!(&entry, Value::Object(_))
                && !is_number_wire(&entry)
                && !is_undefined(&entry)
                && !is_utf16_wire(&entry);
            if !truthy(&entry) || !is_plain_object {
                rejected = true;
                expanded.push(Value::Null);
                continue;
            }
            let mut out = object();
            for (key, item) in spread_entries(&entry) {
                set_prop(&mut out, &key, item);
            }
            set_prop(&mut out, "page", number(first + offset as f64));
            set_prop(&mut out, "revision", revision.clone());
            set_prop(&mut out, "observedAt", observed_at.clone());
            set_prop(
                &mut out,
                "sessionTitleSyncGeneration",
                title_generation.clone(),
            );
            expanded.push(out);
        }
        if rejected {
            return Ok(Value::Null);
        }
        return Ok(Value::Array(expanded));
    }
    let valid_batch = matches!(&pages_value, Value::Array(items) if items.len() >= 2 && items.len() as f64 <= MAX_DAILY_RANGE_PAGES);
    if !valid_batch {
        return Ok(Value::Null);
    }
    let items = pages_value.as_array().cloned().unwrap_or_default();
    let first = &items[0];
    let first_page_value = if is_nullish(first) {
        undefined()
    } else {
        prop(first, "page")
    };
    let first_len_ok = is_safe_integer(&first_page_value)
        && num_value(&first_page_value) >= 0.0
        && num_value(&first_page_value) + items.len() as f64 <= MAX_DAILY_RANGE_PAGES;
    if !first_len_ok {
        return Ok(Value::Null);
    }
    let base = num_value(&first_page_value);
    let first_revision = prop(first, "revision");
    let first_observed = prop(first, "observedAt");
    let first_generation = prop(first, "sessionTitleSyncGeneration");
    let matches_all = items.iter().enumerate().all(|(offset, page)| {
        let page_page = if is_nullish(page) {
            undefined()
        } else {
            prop(page, "page")
        };
        if !strict_eq(&page_page, &number(base + offset as f64)) {
            return false;
        }
        strict_eq(&prop(page, "revision"), &first_revision)
            && strict_eq(&prop(page, "observedAt"), &first_observed)
            && strict_eq(&prop(page, "sessionTitleSyncGeneration"), &first_generation)
    });
    if matches_all {
        Ok(Value::Array(items))
    } else {
        Ok(Value::Null)
    }
}
