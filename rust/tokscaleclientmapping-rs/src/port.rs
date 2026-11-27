//! The Rust port of `rust/shims/tokscaleClientMapping.js` (`src/shared/tokscaleClientMapping.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

fn string_array(values: &[&str]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|value| Value::String(String::from(*value)))
            .collect(),
    )
}

fn aliases_for(client: &str) -> Option<&'static [&'static str]> {
    match client {
        "mistral" => Some(&["vibe"]),
        "antigravity" => Some(&["antigravity-cli", "antigravity-extension"]),
        "mimo" => Some(&["micode", "micode-desktop"]),
        "kilo" => Some(&["kilocode"]),
        "devin" => Some(&["devin-cli", "devin-desktop"]),
        _ => None,
    }
}

fn scan_ids_for(client: &str) -> Option<&'static [&'static str]> {
    match client {
        "mistral" => Some(&["vibe"]),
        "mimo" => Some(&["micode", "micode-desktop"]),
        "devin" => Some(&["devin-cli", "devin-desktop"]),
        _ => None,
    }
}

fn custom_scan_ids_for(client: &str) -> Option<&'static [&'static str]> {
    match client {
        "antigravity" => Some(&["antigravity", "antigravity-cli"]),
        "kilo" => Some(&["kilocode"]),
        _ => None,
    }
}

const GROUP_ORDER: [&str; 5] = ["mistral", "antigravity", "mimo", "kilo", "devin"];

/// Port of `tokscaleClientAliases` (`rust/shims/tokscaleClientMapping.js:3`).
pub fn tokscale_client_aliases() -> Result<serde_json::Value, String> {
    let mut out = Map::new();
    for client in GROUP_ORDER {
        if let Some(aliases) = aliases_for(client) {
            out.insert(String::from(client), string_array(aliases));
        }
    }
    Ok(Value::Object(out))
}

/// Port of `tokscaleClientGroups` (`rust/shims/tokscaleClientMapping.js:4`).
pub fn tokscale_client_groups() -> Result<serde_json::Value, String> {
    let mut out = Map::new();
    for client in GROUP_ORDER {
        let mut group = Map::new();
        if let Some(aliases) = aliases_for(client) {
            group.insert(String::from("aliases"), string_array(aliases));
        }
        if let Some(scan_ids) = scan_ids_for(client) {
            group.insert(String::from("scanIds"), string_array(scan_ids));
        }
        if let Some(custom_scan_ids) = custom_scan_ids_for(client) {
            group.insert(String::from("customScanIds"), string_array(custom_scan_ids));
        }
        out.insert(String::from(client), Value::Object(group));
    }
    Ok(Value::Object(out))
}

fn scan_ids_value(client: &Value) -> Value {
    let key = jssemantics::string_convert(client);
    if let Some(scan_ids) = scan_ids_for(&key) {
        return string_array(scan_ids);
    }
    let mut out = vec![client.clone()];
    if let Some(aliases) = aliases_for(&key) {
        out.extend(
            aliases
                .iter()
                .map(|alias| Value::String(String::from(*alias))),
        );
    }
    Value::Array(out)
}

/// Port of `tokscaleCustomScanClientIds` (`rust/shims/tokscaleClientMapping.js:5`).
pub fn tokscale_custom_scan_client_ids(
    client: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let key = jssemantics::string_convert(&client);
    if let Some(custom_scan_ids) = custom_scan_ids_for(&key) {
        Ok(string_array(custom_scan_ids))
    } else {
        Ok(scan_ids_value(&client))
    }
}

/// Port of `tokscaleScanClientIds` (`rust/shims/tokscaleClientMapping.js:6`).
pub fn tokscale_scan_client_ids(client: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(scan_ids_value(&client))
}
