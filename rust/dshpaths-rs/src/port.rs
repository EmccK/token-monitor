//! The Rust port of `rust/shims/dshPaths.js` (`src/shared/providers/dsh/paths.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

fn undefined_value() -> Value {
    let mut object = Map::new();
    object.insert(String::from("$undefined"), Value::Bool(true));
    Value::Object(object)
}

fn prop(value: &Value, key: &str) -> Value {
    value
        .as_object()
        .and_then(|object| object.get(key))
        .cloned()
        .unwrap_or_else(undefined_value)
}

fn non_empty(value: &Value) -> String {
    let text = if value.is_null() || jssemantics::is_undefined(value) {
        String::new()
    } else {
        jssemantics::string_convert(value)
    };
    String::from(jssemantics::js_trim(&text))
}

fn join_path(platform: &str, root: &Value, parts: &[&str]) -> String {
    let separator = if platform == "win32" { '\\' } else { '/' };
    let mut current = non_empty(root);
    for part in parts {
        let next = String::from(jssemantics::js_trim(part));
        if next.is_empty() {
            continue;
        }
        if current.is_empty() {
            current = next;
            continue;
        }
        while current.ends_with('\\') || current.ends_with('/') {
            current.pop();
        }
        let mut next = next.as_str();
        while next.starts_with('\\') || next.starts_with('/') {
            next = &next[1..];
        }
        current.push(separator);
        current.push_str(next);
    }
    current
}

fn options_parts(options: &Value) -> Result<(String, Value), String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'env')", // recorded-literal: V8 error text
        ));
    }
    let platform_value = prop(options, "platform");
    let platform = if jssemantics::truthy(&platform_value) {
        jssemantics::string_convert(&platform_value)
    } else {
        String::new()
    };
    let env_value = prop(options, "env");
    let env = if jssemantics::truthy(&env_value) {
        env_value
    } else {
        Value::Object(Map::new())
    };
    Ok((platform, env))
}

fn env_prop(env: &Value, key: &str) -> Result<Value, String> {
    if env.is_null() {
        return Err(format!(
            "Cannot read properties of null (reading '{key}')" // recorded-literal: V8 error text
        ));
    }
    Ok(prop(env, key))
}

fn home_dir_for(options: &Value) -> Result<String, String> {
    let (platform, _) = options_parts(options)?;
    let env = prop(options, "env");
    let env = if jssemantics::is_undefined(&env) {
        Value::Object(Map::new())
    } else {
        env
    };
    let home = prop(options, "homeDir");
    let home = if jssemantics::is_undefined(&home) {
        Value::String(String::new())
    } else {
        home
    };
    let configured = non_empty(&home);
    if !configured.is_empty() {
        return Ok(configured);
    }
    if platform == "win32" {
        let user_profile = non_empty(&env_prop(&env, "USERPROFILE")?);
        if !user_profile.is_empty() {
            return Ok(user_profile);
        }
        let home_env = non_empty(&env_prop(&env, "HOME")?);
        if !home_env.is_empty() {
            return Ok(home_env);
        }
        let home_path = non_empty(&env_prop(&env, "HOMEPATH")?);
        return Ok(join_path(
            &platform,
            &env_prop(&env, "HOMEDRIVE")?,
            &[&home_path],
        ));
    }
    Ok(non_empty(&env_prop(&env, "HOME")?))
}

fn resolve_home(options: &Value) -> Result<String, String> {
    let (platform, env) = options_parts(options)?;
    let configured = non_empty(&prop(&env, "DSH_HOME"));
    if !configured.is_empty() {
        return Ok(configured);
    }
    Ok(join_path(
        &platform,
        &Value::String(home_dir_for(options)?),
        &[".dsh"],
    ))
}

/// Port of `dshClient` (`rust/shims/dshPaths.js:3`).
pub fn dsh_client() -> Result<serde_json::Value, String> {
    Ok(Value::String(String::from("dsh")))
}

/// Port of `dshSourceCheckId` (`rust/shims/dshPaths.js:4`).
pub fn dsh_source_check_id() -> Result<serde_json::Value, String> {
    Ok(Value::String(String::from("dsh-sessions")))
}

/// Port of `resolveDshHome` (`rust/shims/dshPaths.js:5`).
pub fn resolve_dsh_home(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(resolve_home(&options)?))
}

/// Port of `resolveDshSessionsDir` (`rust/shims/dshPaths.js:6`).
pub fn resolve_dsh_sessions_dir(options: serde_json::Value) -> Result<serde_json::Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'platform')", // recorded-literal: V8 error text
        ));
    }
    let (platform, _) = options_parts(&options)?;
    Ok(Value::String(join_path(
        &platform,
        &Value::String(resolve_home(&options)?),
        &["sessions"],
    )))
}
