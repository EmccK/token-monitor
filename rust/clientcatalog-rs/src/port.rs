//! The Rust port of `rust/shims/clientCatalog.js` (`src/shared/clientCatalog.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

// Exact wire data of CLIENT_CATALOG. Keeping it as one ordered JSON document
// preserves the object key order produced by the source object's spread.
const CLIENT_CATALOG_JSON: &str = r#"[{"defaultTracked":true,"forkOnly":false,"id":"claude","label":"Claude Code"},{"defaultTracked":true,"forkOnly":false,"id":"codex","label":"Codex"},{"defaultTracked":true,"forkOnly":false,"id":"opencode","label":"OpenCode"},{"defaultTracked":true,"forkOnly":false,"id":"hermes","label":"Hermes Agent"},{"defaultTracked":true,"forkOnly":false,"id":"openclaw","label":"OpenClaw"},{"defaultTracked":true,"forkOnly":false,"id":"cursor","label":"Cursor"},{"defaultTracked":true,"forkOnly":false,"id":"antigravity","label":"Antigravity"},{"defaultTracked":true,"forkOnly":false,"id":"gemini","label":"Gemini CLI"},{"defaultTracked":true,"forkOnly":false,"id":"cline","label":"Cline"},{"defaultTracked":true,"forkOnly":false,"id":"amp","label":"Amp"},{"defaultTracked":true,"forkOnly":false,"id":"droid","label":"Factory Droid"},{"defaultTracked":true,"forkOnly":false,"id":"kimi","label":"Kimi"},{"defaultTracked":true,"forkOnly":false,"id":"qwen","label":"Qwen"},{"defaultTracked":true,"forkOnly":false,"id":"grok","label":"Grok Build"},{"defaultTracked":true,"forkOnly":false,"id":"copilot","label":"GitHub Copilot"},{"defaultTracked":true,"forkOnly":false,"id":"pi","label":"Pi"},{"defaultTracked":true,"forkOnly":false,"id":"omp","label":"Oh My Pi"},{"defaultTracked":true,"forkOnly":false,"id":"senpi","label":"OmO Native"},{"defaultTracked":true,"forkOnly":false,"id":"goose","label":"Goose"},{"defaultTracked":true,"forkOnly":false,"id":"zed","label":"Zed"},{"defaultTracked":true,"forkOnly":false,"id":"kilo","label":"Kilo"},{"defaultTracked":true,"forkOnly":false,"id":"commandcode","label":"Command Code"},{"defaultTracked":true,"forkOnly":false,"id":"mimo","label":"Xiaomi MiMo"},{"defaultTracked":true,"forkOnly":false,"id":"muse","label":"Muse Code"},{"defaultTracked":true,"forkOnly":false,"id":"zcode","label":"ZCode"},{"defaultTracked":true,"forkOnly":false,"id":"kiro","label":"Kiro"},{"defaultTracked":true,"forkOnly":false,"id":"codebuddy","label":"CodeBuddy"},{"defaultTracked":true,"forkOnly":false,"id":"workbuddy","label":"WorkBuddy"},{"defaultTracked":true,"forkOnly":false,"id":"proma","label":"Proma"},{"defaultTracked":false,"forkOnly":true,"id":"catpaw","label":"CatPaw"},{"defaultTracked":true,"forkOnly":false,"id":"qoder","label":"Qoder"},{"defaultTracked":true,"forkOnly":true,"id":"qodercn","label":"Qoder CN"},{"defaultTracked":true,"forkOnly":false,"id":"reasonix","label":"Reasonix"},{"defaultTracked":true,"forkOnly":false,"id":"dsh","label":"DeepSeek Harness"},{"defaultTracked":true,"forkOnly":false,"id":"cherrystudio","label":"Cherry Studio"},{"defaultTracked":true,"forkOnly":false,"id":"lmstudio","label":"LM Studio"},{"defaultTracked":true,"forkOnly":false,"id":"unsloth","label":"Unsloth"},{"defaultTracked":true,"forkOnly":false,"id":"devin","label":"Devin"},{"defaultTracked":true,"forkOnly":false,"id":"fx","label":"fx"},{"defaultTracked":true,"forkOnly":false,"id":"mcode","label":"MiniMax Code"},{"defaultTracked":true,"forkOnly":false,"id":"mistral","label":"Mistral Vibe"},{"defaultTracked":true,"forkOnly":false,"id":"prime-agent","label":"Prime Agent"},{"defaultTracked":true,"forkOnly":false,"id":"jcode","label":"Jcode"},{"defaultTracked":true,"forkOnly":false,"id":"junie","label":"Junie"},{"defaultTracked":true,"forkOnly":false,"id":"opencodereview","label":"OpenCodeReview"}]"#;

fn catalog() -> Value {
    serde_json::from_str(CLIENT_CATALOG_JSON).expect("embedded client catalog must be valid JSON")
}

fn catalog_entries() -> Vec<Value> {
    catalog()
        .as_array()
        .expect("embedded client catalog must be an array")
        .clone()
}

fn entry_field<'a>(entry: &'a Value, key: &str) -> &'a str {
    entry
        .get(key)
        .and_then(Value::as_str)
        .expect("embedded client catalog entries must have string id/label")
}

fn ids_matching(mut keep: impl FnMut(&Value) -> bool) -> Value {
    Value::Array(
        catalog_entries()
            .iter()
            .filter(|entry| keep(entry))
            .map(|entry| Value::String(String::from(entry_field(entry, "id"))))
            .collect(),
    )
}

/// Port of `clientCatalog` (`rust/shims/clientCatalog.js:3`).
pub fn client_catalog() -> Result<serde_json::Value, String> {
    Ok(catalog())
}

/// Port of `nonCatalogClientLabels` (`rust/shims/clientCatalog.js:4`).
pub fn non_catalog_client_labels() -> Result<serde_json::Value, String> {
    Ok(Value::Object(Map::new()))
}

/// Port of `clientIds` (`rust/shims/clientCatalog.js:5`).
pub fn client_ids() -> Result<serde_json::Value, String> {
    Ok(ids_matching(|_| true))
}

/// Port of `defaultClientIds` (`rust/shims/clientCatalog.js:6`).
pub fn default_client_ids() -> Result<serde_json::Value, String> {
    Ok(ids_matching(|entry| {
        entry.get("defaultTracked") == Some(&Value::Bool(true))
    }))
}

/// Port of `forkOnlyClientIds` (`rust/shims/clientCatalog.js:7`).
pub fn fork_only_client_ids() -> Result<serde_json::Value, String> {
    Ok(ids_matching(|entry| {
        entry.get("forkOnly") == Some(&Value::Bool(true))
    }))
}

/// Port of `clientLabels` (`rust/shims/clientCatalog.js:8`).
pub fn client_labels() -> Result<serde_json::Value, String> {
    let mut labels = Map::new();
    for entry in catalog_entries() {
        labels.insert(
            String::from(entry_field(&entry, "id")),
            Value::String(String::from(entry_field(&entry, "label"))),
        );
    }
    Ok(Value::Object(labels))
}

/// Port of `knownClientList` (`rust/shims/clientCatalog.js:9`).
pub fn known_client_list() -> Result<serde_json::Value, String> {
    let clients = catalog_entries()
        .iter()
        .map(|entry| {
            let mut client = Map::new();
            client.insert(
                String::from("id"),
                Value::String(String::from(entry_field(entry, "id"))),
            );
            client.insert(
                String::from("label"),
                Value::String(String::from(entry_field(entry, "label"))),
            );
            Value::Object(client)
        })
        .collect();
    Ok(Value::Array(clients))
}
