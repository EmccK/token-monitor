//! The Rust port of `rust/shims/watchPolicyCore.js` (`src/shared/watchPolicy.js`).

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

fn env_prop(env: &Value, key: &str) -> Result<Value, String> {
    if env.is_null() {
        return Err(format!(
            "Cannot read properties of null (reading '{key}')" // recorded-literal: V8 error text
        ));
    }
    Ok(prop(env, key))
}

fn process_env_object() -> Value {
    let mut object = Map::new();
    for (key, value) in std::env::vars() {
        object.insert(key, Value::String(value));
    }
    Value::Object(object)
}

fn env_or_process(env: &Value) -> Value {
    if jssemantics::is_undefined(env) {
        process_env_object()
    } else {
        env.clone()
    }
}

fn boolean_or_undefined(value: Option<bool>) -> Value {
    value.map_or_else(undefined_value, Value::Bool)
}

fn path_type_error(value: &Value) -> String {
    match value {
        Value::Null => String::from("The \"path\" argument must be of type string. Received null"),
        Value::Bool(b) => {
            format!("The \"path\" argument must be of type string. Received type boolean ({b})")
        }
        Value::Number(_) => format!(
            "The \"path\" argument must be of type string. Received type number ({})",
            jssemantics::number_to_string(jssemantics::as_number(value).unwrap_or(f64::NAN))
        ),
        Value::Array(_) => String::from(
            "The \"path\" argument must be of type string. Received an instance of Array",
        ),
        Value::Object(_) if jssemantics::is_undefined(value) => {
            String::from("The \"path\" argument must be of type string. Received undefined")
        }
        Value::Object(_) => String::from(
            "The \"path\" argument must be of type string. Received an instance of Object",
        ),
        Value::String(_) => unreachable!(),
    }
}

fn normalize_posix(value: &str) -> String {
    let absolute = value.starts_with('/');
    let mut stack = Vec::new();
    for segment in value.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            if stack.last().is_some_and(|last| *last != "..") {
                stack.pop();
            } else if !absolute {
                stack.push(segment);
            }
        } else {
            stack.push(segment);
        }
    }
    let normalized = stack.join("/");
    if absolute {
        format!("/{normalized}")
    } else if normalized.is_empty() {
        String::from(".")
    } else {
        normalized
    }
}

fn resolve_posix(value: &Value) -> Result<String, String> {
    let Some(text) = value.as_str() else {
        return Err(path_type_error(value));
    };
    if text.starts_with('/') {
        return Ok(normalize_posix(text));
    }
    let cwd = std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(normalize_posix(&format!("{cwd}/{text}")))
}

fn basename_posix(text: &str) -> &str {
    let mut end = text.len();
    while end > 1 && text.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }
    let trimmed = &text[..end];
    if trimmed.bytes().all(|byte| byte == b'/') {
        return "/";
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

fn descendant_prefix(root: &str) -> String {
    if root.ends_with('/') {
        String::from(root)
    } else {
        format!("{root}/")
    }
}

fn watch_polling_env_override_value(env: &Value) -> Result<Option<bool>, String> {
    let env = env_or_process(env);
    let raw_value = env_prop(&env, "TOKEN_MONITOR_WATCH_POLLING")?;
    let raw = if raw_value.is_null() || jssemantics::is_undefined(&raw_value) {
        String::new()
    } else {
        jssemantics::string_convert(&raw_value)
    };
    let raw = jssemantics::js_trim(&raw).to_lowercase();
    if raw.is_empty() {
        return Ok(None);
    }
    Ok(Some(!["0", "false", "no", "off"].contains(&raw.as_str())))
}

fn chokidar_polling_env_value(env: &Value) -> Result<Option<bool>, String> {
    let env = env_or_process(env);
    let raw = env_prop(&env, "CHOKIDAR_USEPOLLING")?;
    if jssemantics::is_undefined(&raw) {
        return Ok(None);
    }
    let lower = jssemantics::string_convert(&raw).to_lowercase();
    if lower == "false" || lower == "0" {
        return Ok(Some(false));
    }
    if lower == "true" || lower == "1" {
        return Ok(Some(true));
    }
    Ok(Some(!lower.is_empty()))
}

fn watch_polling_forbidden_value(env: &Value) -> Result<bool, String> {
    if let Some(chokidar) = chokidar_polling_env_value(env)? {
        return Ok(!chokidar);
    }
    Ok(watch_polling_env_override_value(env)? == Some(false))
}

fn resolve_watch_use_polling_value(preferred: &Value, env: &Value) -> Result<bool, String> {
    if let Some(chokidar) = chokidar_polling_env_value(env)? {
        return Ok(chokidar);
    }
    if let Some(override_value) = watch_polling_env_override_value(env)? {
        return Ok(override_value);
    }
    Ok(preferred.as_bool().unwrap_or(false))
}

fn self_watch_sqlite_sidecar(file_path: &Value, roots_by_client: &Value) -> Result<bool, String> {
    let basename_input = if jssemantics::truthy(file_path) {
        jssemantics::string_convert(file_path)
    } else {
        String::new()
    };
    let name = basename_posix(&basename_input);
    let suffix_match = (|| {
        let Some(stem) = name.strip_suffix("-shm") else {
            return false;
        };
        if stem.is_empty() || stem.contains('/') {
            return false;
        }
        let Some((prefix, extension)) = stem.rsplit_once('.') else {
            return false;
        };
        !prefix.is_empty() && matches!(extension, "db" | "sqlite" | "sqlite3" | "vscdb")
    })();
    if !suffix_match {
        return Ok(false);
    }
    let resolved = resolve_posix(file_path)?;
    if roots_by_client.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'antigravity')", // recorded-literal: V8 error text
        ));
    }
    const CLIENTS: [&str; 17] = [
        "antigravity",
        "catpaw",
        "cherrystudio",
        "copilot",
        "cursor",
        "devin",
        "goose",
        "hermes",
        "kilo",
        "kiro",
        "mimo",
        "mcode",
        "opencode",
        "openclaw",
        "unsloth",
        "zcode",
        "zed",
    ];
    for client in CLIENTS {
        let roots = prop(roots_by_client, client);
        let Some(items) = roots.as_array() else {
            continue;
        };
        for root in items {
            let resolved_root = resolve_posix(root)?;
            if resolved.starts_with(&descendant_prefix(&resolved_root)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Port of `watchPollingEnvOverride` (`rust/shims/watchPolicyCore.js:3`).
pub fn watch_polling_env_override(env: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(boolean_or_undefined(watch_polling_env_override_value(
        &env,
    )?))
}

/// Port of `watchPollingForbidden` (`rust/shims/watchPolicyCore.js:4`).
pub fn watch_polling_forbidden(env: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::Bool(watch_polling_forbidden_value(&env)?))
}

/// Port of `resolveWatchUsePolling` (`rust/shims/watchPolicyCore.js:5`).
pub fn resolve_watch_use_polling(
    preferred: serde_json::Value,
    env: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(Value::Bool(resolve_watch_use_polling_value(
        &preferred, &env,
    )?))
}

/// Port of `chokidarPollingEnv` (`rust/shims/watchPolicyCore.js:6`).
pub fn chokidar_polling_env(env: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(boolean_or_undefined(chokidar_polling_env_value(&env)?))
}

/// Port of `isSelfWatchSqliteSidecarEvent` (`rust/shims/watchPolicyCore.js:7`).
pub fn is_self_watch_sqlite_sidecar_event(
    file_path: serde_json::Value,
    roots_by_client: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(Value::Bool(self_watch_sqlite_sidecar(
        &file_path,
        &roots_by_client,
    )?))
}
