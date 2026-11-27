//! The Rust port of `rust/shims/claudePaths.js` (`src/shared/providers/claude/paths.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

fn undefined_value() -> Value {
    let mut marker = Map::new();
    marker.insert(String::from("$undefined"), Value::Bool(true));
    Value::Object(marker)
}

fn prop<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_object().and_then(|object| object.get(key))
}

fn prop_or_undefined(value: &Value, key: &str) -> Value {
    prop(value, key).cloned().unwrap_or_else(undefined_value)
}

fn truthy(value: &Value) -> bool {
    jssemantics::truthy(value)
}

fn string_coalesce(value: &Value) -> String {
    if value.is_null() || jssemantics::is_undefined(value) {
        String::new()
    } else {
        jssemantics::string_convert(value)
    }
}

fn non_blank(value: &Value) -> String {
    String::from(jssemantics::js_trim(&string_coalesce(value)))
}

fn options_object(options: &Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'env')",
        )); // recorded-literal: V8 error text
    }
    Ok(if jssemantics::is_undefined(options) {
        Value::Object(Map::new())
    } else {
        options.clone()
    })
}

fn env_object(options: &Value) -> Value {
    let env = prop_or_undefined(options, "env");
    if truthy(&env) {
        env
    } else {
        let mut object = Map::new();
        for (key, value) in std::env::vars() {
            object.insert(key, Value::String(value));
        }
        Value::Object(object)
    }
}

fn resolve(options: &Value) -> Result<String, String> {
    let options = options_object(options)?;
    let env = env_object(&options);
    let home = prop_or_undefined(&options, "homeDir");
    let home_dir = if home.is_null() || jssemantics::is_undefined(&home) {
        String::new()
    } else {
        jssemantics::string_convert(&home)
    };
    let use_env_roots = prop(&options, "useEnvRoots").is_none_or(truthy);
    let configured = if use_env_roots {
        non_blank(&prop_or_undefined(&env, "CLAUDE_CONFIG_DIR"))
    } else {
        String::new()
    };
    Ok(if !configured.is_empty() {
        configured
    } else {
        crate::tokscaleconfig_port::host_path_join_strings(&[home_dir, String::from(".claude")])
    })
}

/// Port of `resolveClaudeConfigDir` (`rust/shims/claudePaths.js:3`).
pub fn resolve_claude_config_dir(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(resolve(&options)?))
}

/// Port of `claudeSessionRoots` (`rust/shims/claudePaths.js:4`).
pub fn claude_session_roots(options: serde_json::Value) -> Result<serde_json::Value, String> {
    let config = resolve(&options)?;
    let mut out = Map::new();
    out.insert(
        String::from("projects"),
        Value::String(crate::tokscaleconfig_port::host_path_join_strings(&[
            config.clone(),
            String::from("projects"),
        ])),
    );
    out.insert(
        String::from("transcripts"),
        Value::String(crate::tokscaleconfig_port::host_path_join_strings(&[
            config,
            String::from("transcripts"),
        ])),
    );
    Ok(Value::Object(out))
}
