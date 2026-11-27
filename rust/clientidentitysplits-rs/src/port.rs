//! The Rust port of `rust/shims/clientIdentitySplits.js` (`src/shared/clientIdentitySplits.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};
use std::collections::HashSet;

const MERGED_ID: &str = "pi";
const SPLIT_ID: &str = "omp";
const CLIENT_IDENTITY_GENERATION: f64 = 2.0;

fn string_or_empty(value: &Value) -> String {
    if jssemantics::truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

fn normalized_id(value: &Value) -> String {
    jssemantics::js_trim(&string_or_empty(value)).to_lowercase()
}

fn prop<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_object().and_then(|object| object.get(key))
}

fn undefined_value() -> Value {
    let mut marker = Map::new();
    marker.insert(String::from("$undefined"), Value::Bool(true));
    Value::Object(marker)
}

/// Port of `clientIdentityGeneration` (`rust/shims/clientIdentitySplits.js:3`).
pub fn client_identity_generation() -> Result<serde_json::Value, String> {
    Ok(Value::from(2))
}

/// Port of `clientIdentitySplits` (`rust/shims/clientIdentitySplits.js:4`).
pub fn client_identity_splits() -> Result<serde_json::Value, String> {
    let mut split = Map::new();
    split.insert(
        String::from("merged"),
        Value::String(String::from(MERGED_ID)),
    );
    split.insert(String::from("split"), Value::String(String::from(SPLIT_ID)));
    Ok(Value::Array(vec![Value::Object(split)]))
}

/// Port of `isPreSplitEntry` (`rust/shims/clientIdentitySplits.js:5`).
pub fn is_pre_split_entry(entry: serde_json::Value) -> Result<serde_json::Value, String> {
    let generation_value = prop(&entry, "clientIdentityGeneration")
        .cloned()
        .unwrap_or_else(undefined_value);
    let generation = jssemantics::to_number(&generation_value);
    Ok(Value::Bool(
        !generation.is_finite() || generation < CLIENT_IDENTITY_GENERATION,
    ))
}

/// Port of `mergedClientIdFor` (`rust/shims/clientIdentitySplits.js:6`).
pub fn merged_client_id_for(value: serde_json::Value) -> Result<serde_json::Value, String> {
    let raw = normalized_id(&value);
    Ok(if raw == SPLIT_ID {
        Value::String(String::from(MERGED_ID))
    } else {
        Value::Null
    })
}

fn applied_values(options: &Value) -> Vec<Value> {
    let Some(applied) = prop(options, "applied") else {
        return vec![Value::String(String::new())];
    };
    if let Value::Array(items) = applied {
        return items.clone();
    }
    string_or_empty(applied)
        .split(',')
        .map(|part| Value::String(String::from(part)))
        .collect()
}

/// Port of `seedSplitClients` (`rust/shims/clientIdentitySplits.js:7`).
pub fn seed_split_clients(
    clients_csv: serde_json::Value,
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'applied')", // recorded-literal: V8 error text
        ));
    }
    let options = if jssemantics::is_undefined(&options) {
        Value::Object(Map::new())
    } else {
        options
    };

    let applied: HashSet<String> = applied_values(&options)
        .iter()
        .map(normalized_id)
        .filter(|value| !value.is_empty())
        .collect();

    let tracked: Vec<String> = string_or_empty(&clients_csv)
        .split(',')
        .map(|part| jssemantics::js_trim(part).to_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    let present: HashSet<String> = tracked.iter().cloned().collect();
    let mut seeded = Vec::new();
    let mut clients = Vec::new();
    for client in tracked {
        clients.push(client.clone());
        if client != MERGED_ID || applied.contains(SPLIT_ID) || present.contains(SPLIT_ID) {
            continue;
        }
        clients.push(String::from(SPLIT_ID));
        seeded.push(String::from(SPLIT_ID));
    }
    let evaluated = if applied.contains(SPLIT_ID) {
        Vec::new()
    } else {
        vec![String::from(SPLIT_ID)]
    };

    let mut out = Map::new();
    out.insert(String::from("clients"), Value::String(clients.join(",")));
    out.insert(
        String::from("evaluated"),
        Value::Array(evaluated.into_iter().map(Value::String).collect()),
    );
    out.insert(
        String::from("seeded"),
        Value::Array(seeded.into_iter().map(Value::String).collect()),
    );
    Ok(Value::Object(out))
}

/// Port of `splitClientIdFor` (`rust/shims/clientIdentitySplits.js:8`).
pub fn split_client_id_for(value: serde_json::Value) -> Result<serde_json::Value, String> {
    let raw = normalized_id(&value);
    Ok(if raw == MERGED_ID {
        Value::String(String::from(SPLIT_ID))
    } else {
        Value::Null
    })
}
