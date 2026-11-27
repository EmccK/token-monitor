//! The Rust port of `rust/shims/customScanPaths.js` (`src/shared/customScanPaths.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};
use std::collections::HashSet;

const MAX_CUSTOM_SCAN_PATHS: usize = 64;
const MAX_CUSTOM_SCAN_PATHS_PER_CLIENT: usize = 16;
const MAX_CUSTOM_SCAN_PATH_LENGTH: usize = 4096;
const GLOBAL_LIMIT: &str = "custom-scan-path-limit-global";
const PER_CLIENT_LIMIT: &str = "custom-scan-path-limit-per-client";

fn undefined_value() -> Value {
    let mut marker = Map::new();
    marker.insert(String::from("$undefined"), Value::Bool(true));
    Value::Object(marker)
}

fn prop_or_undefined(value: &Value, key: &str) -> Value {
    value
        .as_object()
        .and_then(|object| object.get(key))
        .cloned()
        .unwrap_or_else(undefined_value)
}

fn process_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn client_ids() -> Result<Vec<String>, String> {
    let ids = crate::clientcatalog_port::client_ids()?;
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

fn default_allowed_clients() -> Result<HashSet<String>, String> {
    let unsupported: HashSet<&str> = ["catpaw", "qodercn", "opencode", "cursor", "goose", "proma"]
        .into_iter()
        .collect();
    Ok(client_ids()?
        .into_iter()
        .filter(|client| !unsupported.contains(client.as_str()))
        .collect())
}

fn set_values(value: &Value) -> Option<Vec<Value>> {
    value
        .as_object()
        .and_then(|object| object.get("$set"))
        .and_then(Value::as_array)
        .cloned()
}

fn allowed_clients(options: &Value) -> Result<HashSet<String>, String> {
    let supplied = prop_or_undefined(options, "allowedClients");
    if !jssemantics::truthy(&supplied) {
        return default_allowed_clients();
    }
    if let Some(values) = set_values(&supplied) {
        return Ok(values
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect());
    }
    Err(String::from("allowedClients.has is not a function")) // recorded-literal: V8 error text
}

fn win32_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    let node_absolute = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || bytes
            .first()
            .is_some_and(|byte| *byte == b'\\' || *byte == b'/');
    let accepted = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || (bytes.len() >= 3 && bytes[0] == b'\\' && bytes[1] == b'\\' && bytes[2] != b'\\');
    node_absolute && accepted
}

fn absolute_path(value: &str, platform: &str) -> bool {
    if platform == "win32" {
        win32_absolute(value)
    } else {
        value.starts_with('/')
    }
}

fn legacy_keys_for(client: &str) -> &'static [&'static str] {
    match client {
        "kilo" => &["kilocode"],
        "devin" => &["devin-cli", "devin-desktop"],
        "mimo" => &["micode"],
        _ => &[],
    }
}

fn valid_custom_scan_paths(
    value: &Value,
    options: &Value,
) -> Result<Vec<(String, Vec<String>)>, String> {
    if !jssemantics::truthy(value) || !value.is_object() || value.is_array() {
        return Ok(Vec::new());
    }
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'platform')", // recorded-literal: V8 error text
        ));
    }
    let options = if jssemantics::is_undefined(options) {
        Value::Object(Map::new())
    } else {
        options.clone()
    };
    let platform_value = prop_or_undefined(&options, "platform");
    let platform = if jssemantics::truthy(&platform_value) {
        jssemantics::string_convert(&platform_value)
    } else {
        String::from(process_platform())
    };
    let allowed = allowed_clients(&options)?;
    let mut result = Vec::new();
    for client in client_ids()? {
        if !allowed.contains(&client) {
            continue;
        }
        let mut raw_paths = Vec::new();
        for key in std::iter::once(client.as_str()).chain(legacy_keys_for(&client).iter().copied())
        {
            if let Some(Value::Array(items)) = value.get(key) {
                raw_paths.extend(items.iter().cloned());
            }
        }
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        for raw_path in raw_paths {
            let dir = raw_path.as_str().map(jssemantics::js_trim).unwrap_or("");
            if dir.is_empty()
                || dir.encode_utf16().count() > MAX_CUSTOM_SCAN_PATH_LENGTH
                || !absolute_path(dir, &platform)
                || dir.contains(',')
                || dir.contains('\0')
                || dir.contains('\r')
                || dir.contains('\n')
            {
                continue;
            }
            let key = if platform == "win32" {
                dir.to_lowercase()
            } else {
                String::from(dir)
            };
            if seen.insert(key) {
                paths.push(String::from(dir));
            }
        }
        if !paths.is_empty() {
            result.push((client, paths));
        }
    }
    Ok(result)
}

fn normalize_entries(value: &Value, options: &Value) -> Result<Vec<(String, Vec<String>)>, String> {
    let valid = valid_custom_scan_paths(value, options)?;
    let mut result = Vec::new();
    let mut total = 0usize;
    for (client, raw_paths) in valid {
        let remaining = MAX_CUSTOM_SCAN_PATHS.saturating_sub(total);
        if remaining == 0 {
            break;
        }
        let count = raw_paths
            .len()
            .min(MAX_CUSTOM_SCAN_PATHS_PER_CLIENT)
            .min(remaining);
        let paths: Vec<String> = raw_paths.into_iter().take(count).collect();
        if !paths.is_empty() {
            total += paths.len();
            result.push((client, paths));
        }
    }
    Ok(result)
}

fn object_from_entries(entries: &[(String, Vec<String>)]) -> Value {
    let mut object = Map::new();
    for (client, paths) in entries {
        object.insert(
            client.clone(),
            Value::Array(paths.iter().cloned().map(Value::String).collect()),
        );
    }
    Value::Object(object)
}

/// Port of `customScanPathLimitError` (`rust/shims/customScanPaths.js:3`).
pub fn custom_scan_path_limit_error(
    value: serde_json::Value,
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let valid = valid_custom_scan_paths(&value, &options)?;
    let mut total = 0usize;
    for (_, paths) in valid {
        if paths.len() > MAX_CUSTOM_SCAN_PATHS_PER_CLIENT {
            return Ok(Value::String(String::from(PER_CLIENT_LIMIT)));
        }
        total += paths.len();
    }
    Ok(Value::String(if total > MAX_CUSTOM_SCAN_PATHS {
        String::from(GLOBAL_LIMIT)
    } else {
        String::new()
    }))
}

/// Port of `customScanPathEntries` (`rust/shims/customScanPaths.js:4`).
pub fn custom_scan_path_entries(
    value: serde_json::Value,
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let entries = normalize_entries(&value, &options)?;
    let mut out = Vec::new();
    for (client, paths) in entries {
        for dir in paths {
            let mut item = Map::new();
            item.insert(String::from("client"), Value::String(client.clone()));
            item.insert(String::from("dir"), Value::String(dir));
            out.push(Value::Object(item));
        }
    }
    Ok(Value::Array(out))
}

/// Port of `customScanPathsFingerprint` (`rust/shims/customScanPaths.js:5`).
pub fn custom_scan_paths_fingerprint(
    value: serde_json::Value,
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let entries = normalize_entries(&value, &options)?;
    if entries.is_empty() {
        return Ok(Value::String(String::new()));
    }
    let object = object_from_entries(&entries);
    serde_json::to_string(&object)
        .map(Value::String)
        .map_err(|error| error.to_string())
}

/// Port of `normalizeCustomScanPaths` (`rust/shims/customScanPaths.js:6`).
pub fn normalize_custom_scan_paths(
    value: serde_json::Value,
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(object_from_entries(&normalize_entries(&value, &options)?))
}
