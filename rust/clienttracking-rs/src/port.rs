//! The Rust port of `rust/shims/clientTracking.js` (`src/shared/clientTracking.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};
use std::collections::HashSet;

fn string_or_empty(value: &Value) -> String {
    if jssemantics::truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

/// `String(value ?? '')` — null/undefined become the empty string.
fn string_coalesce(value: &Value) -> String {
    if value.is_null() || jssemantics::is_undefined(value) {
        String::new()
    } else {
        jssemantics::string_convert(value)
    }
}

fn join_strings(values: &[String]) -> String {
    values.join(",")
}

fn default_client_id_values() -> Result<Vec<String>, String> {
    let ids = crate::clientcatalog_port::default_client_ids()?;
    Ok(ids
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default())
}

fn default_clients_string() -> Result<String, String> {
    Ok(join_strings(&default_client_id_values()?))
}

fn known_clients_string() -> Result<String, String> {
    let ids = crate::clientcatalog_port::client_ids()?;
    let ids: Vec<String> = ids
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    Ok(join_strings(&ids))
}

/// Port of `defaultClients` (`rust/shims/clientTracking.js:3`).
pub fn default_clients() -> Result<serde_json::Value, String> {
    Ok(Value::String(default_clients_string()?))
}

/// Port of `knownClients` (`rust/shims/clientTracking.js:4`).
pub fn known_clients() -> Result<serde_json::Value, String> {
    Ok(Value::String(known_clients_string()?))
}

/// Port of `legacyClientIdAliases` (`rust/shims/clientTracking.js:5`).
pub fn legacy_client_id_aliases() -> Result<serde_json::Value, String> {
    let mut aliases = Map::new();
    for (from, to) in [
        ("kilocode", "kilo"),
        ("devin-cli", "devin"),
        ("devin-desktop", "devin"),
        ("micode", "mimo"),
    ] {
        aliases.insert(String::from(from), Value::String(String::from(to)));
    }
    Ok(Value::Object(aliases))
}

fn normalize_id_string(raw: &str) -> String {
    let id = jssemantics::js_trim(raw).to_lowercase();
    match id.as_str() {
        "kilocode" => String::from("kilo"),
        "devin-cli" | "devin-desktop" => String::from("devin"),
        "micode" => String::from("mimo"),
        _ => id,
    }
}

/// Port of `normalizeTrackedClientId` (`rust/shims/clientTracking.js:6`).
pub fn normalize_tracked_client_id(value: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(normalize_id_string(&string_or_empty(&value))))
}

fn normalize_csv_string(raw: &str) -> String {
    let mut seen = HashSet::new();
    let mut clients = Vec::new();
    for part in raw.split(',') {
        let client = normalize_id_string(part);
        if client.is_empty() || seen.contains(&client) {
            continue;
        }
        seen.insert(client.clone());
        clients.push(client);
    }
    join_strings(&clients)
}

/// Port of `normalizeClientsCsv` (`rust/shims/clientTracking.js:7`).
pub fn normalize_clients_csv(value: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(normalize_csv_string(&string_coalesce(
        &value,
    ))))
}

/// Port of `clientsCsvForSetting` (`rust/shims/clientTracking.js:8`).
pub fn clients_csv_for_setting(
    value: serde_json::Value,
    fallback: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let fallback = if jssemantics::is_undefined(&fallback) {
        Value::String(default_clients_string()?)
    } else {
        fallback
    };
    if value.is_null() || jssemantics::is_undefined(&value) {
        normalize_clients_csv(fallback)
    } else {
        normalize_clients_csv(value)
    }
}
