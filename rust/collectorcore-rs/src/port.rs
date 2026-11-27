//! The Rust port of `rust/shims/collectorCore.js` (`src/shared/collector.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

fn process_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn blank_dropped(env: &Value, platform: &Value) -> Result<Value, String> {
    if env.is_null() || jssemantics::is_undefined(env) {
        return Err(String::from(
            "Cannot convert undefined or null to object", // recorded-literal: V8 error text
        ));
    }
    if !env.is_object() {
        return Ok(env.clone());
    }
    let case_insensitive = if jssemantics::is_undefined(platform) {
        process_platform() == "win32"
    } else {
        platform.as_str() == Some("win32")
    };
    let object = env.as_object().expect("object checked");
    let keys: Vec<String> = object.keys().cloned().collect();
    let mut dropped: Option<Map<String, Value>> = None;
    for key in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "TOKSCALE_HEADLESS_DIR"] {
        let names: Vec<String> = if case_insensitive {
            let lowered = key.to_lowercase();
            keys.iter()
                .filter(|name| name.to_lowercase() == lowered)
                .cloned()
                .collect()
        } else if object.contains_key(key) {
            vec![String::from(key)]
        } else {
            Vec::new()
        };
        for name in names {
            let value = object.get(&name).expect("key enumerated");
            if !value
                .as_str()
                .is_some_and(|text| jssemantics::js_trim(text).is_empty())
            {
                continue;
            }
            let target = dropped.get_or_insert_with(|| object.clone());
            target.remove(&name);
        }
    }
    Ok(dropped.map_or_else(|| env.clone(), Value::Object))
}

fn client_filter(clients: &Value) -> String {
    let text = if clients.is_null() || jssemantics::is_undefined(clients) {
        String::new()
    } else {
        jssemantics::string_convert(clients)
    };
    let mut ordered: Vec<String> = Vec::new();
    for id in text
        .split(',')
        .map(|part| String::from(jssemantics::js_trim(part)))
        .filter(|part| !part.is_empty())
    {
        let scan_ids =
            crate::tokscaleclientmapping_port::tokscale_scan_client_ids(Value::String(id))
                .expect("tokscale_scan_client_ids is infallible");
        let Some(items) = scan_ids.as_array() else {
            continue;
        };
        for item in items {
            let scan_id = jssemantics::string_convert(item);
            if !ordered.contains(&scan_id) {
                ordered.push(scan_id);
            }
        }
    }
    ordered.join(",")
}

fn normalize_history_interval(value: &Value) -> Value {
    let parsed = jssemantics::to_number(value);
    let valid = [300_000.0, 600_000.0, 900_000.0, 1_800_000.0, 3_600_000.0].contains(&parsed);
    crate::js::number(if valid { parsed } else { 900_000.0 })
}

fn should_include(
    now: &Value,
    last: &Value,
    interval: &Value,
    force: &Value,
    enabled: &Value,
) -> bool {
    if matches!(enabled, Value::Bool(false)) {
        return false;
    }
    if jssemantics::truthy(force) {
        return true;
    }
    let baseline = if jssemantics::truthy(last) {
        jssemantics::to_number(last)
    } else {
        0.0
    };
    jssemantics::to_number(now) - baseline >= jssemantics::to_number(interval)
}

/// Port of `tokscaleEnvWithBlanksDropped` (`rust/shims/collectorCore.js:3`).
pub fn tokscale_env_with_blanks_dropped(
    env: serde_json::Value,
    platform: serde_json::Value,
) -> Result<serde_json::Value, String> {
    blank_dropped(&env, &platform)
}

/// Port of `tokscaleClientFilter` (`rust/shims/collectorCore.js:4`).
pub fn tokscale_client_filter(clients: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(client_filter(&clients)))
}

/// Port of `normalizeHistoryIntervalMs` (`rust/shims/collectorCore.js:5`).
pub fn normalize_history_interval_ms(
    value: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(normalize_history_interval(&value))
}

/// Port of `shouldIncludeHistory` (`rust/shims/collectorCore.js:6`).
pub fn should_include_history(
    now_ms: serde_json::Value,
    last_history_at_ms: serde_json::Value,
    history_interval_ms: serde_json::Value,
    force: serde_json::Value,
    enabled: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(Value::Bool(should_include(
        &now_ms,
        &last_history_at_ms,
        &history_interval_ms,
        &force,
        &enabled,
    )))
}
