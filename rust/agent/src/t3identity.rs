use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;

const DRIVER_CLIENTS: [(&str, &str); 8] = [
    ("codex", "codex"),
    ("claudeAgent", "claude"),
    ("cursor", "cursor"),
    ("opencode", "opencode"),
    ("grok", "grok"),
    ("muse", "muse"),
    ("antigravity", "antigravity"),
    ("kiro", "kiro"),
];

const REGISTRY_CLIENTS: [(&str, &str); 15] = [
    ("codex-acp", "codex"),
    ("claude-acp", "claude"),
    ("cursor", "cursor"),
    ("opencode", "opencode"),
    ("grok-build", "grok"),
    ("devin", "devin"),
    ("amp-acp", "amp"),
    ("cline", "cline"),
    ("codebuddy-code", "codebuddy"),
    ("factory-droid", "droid"),
    ("github-copilot-cli", "copilot"),
    ("kilo", "kilo"),
    ("kimi", "kimi"),
    ("minimax-code", "mcode"),
    ("qwen-code", "qwen"),
];

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let separator = matches!(index, 8 | 13 | 18 | 23);
        if separator {
            if *byte != b'-' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub fn supports_t3_session_client(client: &str) -> bool {
    DRIVER_CLIENTS
        .iter()
        .any(|(_, client_id)| *client_id == client)
        || REGISTRY_CLIENTS
            .iter()
            .any(|(_, client_id)| *client_id == client)
}

/// Normalize only identities with an established accounting contract. Opaque
/// ACP names stay case sensitive; Codex/Claude UUIDs are case-insensitive.
pub fn native_accounting_id(client: &str, value: &str, historical: bool) -> String {
    let id = value.trim();
    if id.is_empty()
        || jssemantics::utf16_len(id) > 512
        || id
            .chars()
            .any(|character| character.is_whitespace() || (character as u32) <= 0x1f)
    {
        return String::new();
    }
    if historical && matches!(client, "codex" | "claude") && !is_uuid(id) {
        return String::new();
    }
    if matches!(client, "codex" | "claude") && is_uuid(id) {
        id.to_ascii_lowercase()
    } else {
        id.to_string()
    }
}

pub(crate) fn truthy_json(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// Read only the settings colocated with the T3 database. A malformed or
/// absent file makes ACP attribution inconclusive rather than letting another
/// environment's catalog guess a provider instance.
pub fn read_t3_identity_bindings(db_path: &Path) -> (HashMap<String, String>, bool) {
    let mut bindings = HashMap::new();
    let settings_path = db_path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join("settings.json");
    let unavailable = |bindings: HashMap<String, String>| (bindings, true);
    let Ok(text) = std::fs::read_to_string(settings_path) else {
        return unavailable(bindings);
    };
    let Ok(settings) = serde_json::from_str::<Value>(&text) else {
        return unavailable(bindings);
    };
    let Some(settings_object) = settings.as_object() else {
        return unavailable(bindings);
    };
    let instances = settings_object.get("providerInstances");
    if let Some(instances) = instances
        && !instances.is_object()
    {
        return unavailable(bindings);
    }
    let empty = Map::new();
    let instances = instances.and_then(Value::as_object).unwrap_or(&empty);
    for (id, instance) in instances {
        let Some(instance) = instance.as_object() else {
            continue;
        };
        if instance.get("driver").and_then(Value::as_str) != Some("acpRegistry") {
            continue;
        }
        let Some(config) = instance.get("config").and_then(Value::as_object) else {
            continue;
        };
        if config
            .get("source")
            .is_some_and(|source| source.as_str() != Some("registry"))
            || truthy_json(config.get("commandPath"))
            || config.get("commandArgs").is_some_and(|args| {
                args.as_array().is_some_and(|items| !items.is_empty())
                    || args.as_str().is_some_and(|items| !items.is_empty())
            })
        {
            continue;
        }
        let Some(agent_id) = config.get("agentId").and_then(Value::as_str) else {
            continue;
        };
        if let Some((_, client)) = REGISTRY_CLIENTS
            .iter()
            .find(|(registry_id, _)| *registry_id == agent_id)
        {
            bindings.insert(id.clone(), (*client).to_string());
        }
    }
    (bindings, false)
}

pub fn t3_accounting_client(
    driver: &str,
    instance_id: Option<&str>,
    bindings: &HashMap<String, String>,
) -> Option<String> {
    if driver == "acpRegistry" {
        return instance_id.and_then(|id| bindings.get(id)).cloned();
    }
    DRIVER_CLIENTS
        .iter()
        .find(|(driver_id, _)| *driver_id == driver)
        .map(|(_, client)| (*client).to_string())
}

pub fn revoke_t3_session_links(row: &mut Map<String, Value>) {
    row.remove("t3ThreadId");
    if !truthy_json(row.get("t3ParentLink")) {
        return;
    }
    row.remove("parentSessionId");
    row.remove("parentClient");
    row.remove("t3ParentLink");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounting_ids_normalize_only_established_uuid_spaces() {
        let uuid = "AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA";
        assert_eq!(
            native_accounting_id("codex", uuid, false),
            uuid.to_lowercase()
        );
        assert_eq!(native_accounting_id("devin", uuid, false), uuid);
        assert_eq!(native_accounting_id("devin", "Bird Notebook", false), "");
        assert_eq!(native_accounting_id("codex", "rollout-name", true), "");
        assert_eq!(native_accounting_id("devin", "opaque", true), "opaque");
    }
}
