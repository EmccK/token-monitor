//! The Rust port of `src/shared/limits/providers.js` (function surface).

#![forbid(unsafe_code)]

use serde_json::Value;

/// Provider ids in catalog order (`LIMIT_PROVIDER_IDS`).
const IDS: [&str; 35] = [
    "claude",
    "codex",
    "opencode",
    "cursor",
    "antigravity",
    "cline",
    "factory",
    "kimi",
    "grok",
    "copilot",
    "zed",
    "commandcode",
    "mimo",
    "muse",
    "zai",
    "zaiteam",
    "kiro",
    "workbuddy",
    "qoder",
    "deepseek",
    "devin",
    "minimax",
    "mistral",
    "typesafe",
    "openrouter",
    "volcengine",
    "ollama",
    "trae",
    "alibaba",
    "stepfun",
    "notion",
    "manus",
    "hark",
    "opendesign",
    "thirdparty",
];

/// Catalog ids for shells implementing provider-selection configuration.
pub fn catalog_ids() -> &'static [&'static str] {
    &IDS
}

/// Client ids that map to a differently-named provider (`LIMIT_PROVIDER_BY_CLIENT`).
fn provider_by_client(client: &str) -> Option<&'static str> {
    Some(match client {
        "droid" => "factory",
        "zcode" => "zai",
        "qodercn" => "qoder",
        "dsh" => "deepseek",
        "mcode" => "minimax",
        _ => return None,
    })
}

/// Port of `limitProviderForClient` (`src/shared/limits/providers.js:78`).
pub fn limit_provider_for_client(client: Value) -> Result<Value, String> {
    let raw = if jssemantics::truthy(&client) {
        jssemantics::string_convert(&client)
    } else {
        String::new()
    };
    let client_id = jssemantics::js_trim(&raw).to_lowercase();
    if client_id.is_empty() {
        return Ok(Value::Null);
    }
    let provider = provider_by_client(&client_id).unwrap_or(&client_id);
    if IDS.contains(&provider) {
        Ok(Value::String(provider.to_string()))
    } else {
        Ok(Value::Null)
    }
}

/// Port of `limitProvidersForDetectedClients` (`src/shared/limits/providers.js:99`).
pub fn limit_providers_for_detected_clients(client_health: Option<Value>) -> Result<Value, String> {
    let Some(health) = client_health else {
        return Ok(Value::Array(vec![]));
    };
    let clients = health.as_object().and_then(|o| o.get("clients"));
    let Some(clients) = clients else {
        return Ok(Value::Array(vec![]));
    };
    if !clients.is_object() || clients.is_array() {
        return Ok(Value::Array(vec![]));
    }
    let mut detected: Vec<String> = vec![];
    if let Value::Object(map) = clients {
        for (client, entry) in map {
            let state = entry
                .as_object()
                .and_then(|e| e.get("source"))
                .and_then(|s| s.as_object())
                .and_then(|s| s.get("state"))
                .and_then(Value::as_str);
            if state != Some("detected") {
                continue;
            }
            if let Ok(Value::String(provider)) =
                limit_provider_for_client(Value::String(client.clone()))
                && !detected.contains(&provider)
            {
                detected.push(provider);
            }
        }
    }
    let out: Vec<Value> = IDS
        .iter()
        .filter(|id| detected.iter().any(|d| d == *id))
        .map(|id| Value::String(id.to_string()))
        .collect();
    Ok(Value::Array(out))
}

/// Port of `isPluginLimitModuleId` (`src/shared/limits/providers.js:110`).
pub fn is_plugin_limit_module_id(value: Value) -> Result<Value, String> {
    let Some(s) = value.as_str() else {
        return Ok(Value::Bool(false));
    };
    // /^plugin:[a-z0-9][a-z0-9-]{1,39}:[a-z][a-z0-9-]{0,31}$/
    let valid = regex_lite_match(s);
    Ok(Value::Bool(valid))
}

fn regex_lite_match(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("plugin:") else {
        return false;
    };
    let Some((middle, tail)) = rest.split_once(':') else {
        return false;
    };
    let middle_ok = middle.len() >= 2
        && middle.len() <= 40
        && middle
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && middle
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let tail_ok = !tail.is_empty()
        && tail.len() <= 32
        && tail.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && tail
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    middle_ok && tail_ok
}
