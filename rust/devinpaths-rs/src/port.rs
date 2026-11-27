//! The Rust port of `rust/shims/devinPaths.js` (`src/shared/providers/devin/paths.js`).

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
        while current.ends_with(if platform == "win32" { '\\' } else { '/' })
            || (platform == "win32" && current.ends_with('/'))
        {
            current.pop();
        }
        let mut next = next.as_str();
        while next.starts_with(if platform == "win32" { '\\' } else { '/' })
            || (platform == "win32" && next.starts_with('/'))
        {
            next = &next[1..];
        }
        current.push(separator);
        current.push_str(next);
    }
    current
}

fn windows_native_absolute_path(value: &Value) -> bool {
    let raw = non_empty(value);
    let bytes = raw.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || (bytes.len() >= 5
            && (bytes[0] == b'\\' || bytes[0] == b'/')
            && (bytes[1] == b'\\' || bytes[1] == b'/')
            && bytes[2] != b'\\'
            && bytes[2] != b'/'
            && raw[2..].contains(['\\', '/'])
            && raw[2..]
                .split(['\\', '/'])
                .next()
                .is_some_and(|server| !server.is_empty())
            && raw[2..]
                .split(['\\', '/'])
                .nth(1)
                .is_some_and(|share| !share.is_empty()))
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
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'env')", // recorded-literal: V8 error text
        ));
    }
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
    let platform_value = prop(options, "platform");
    let platform = if jssemantics::is_undefined(&platform_value) {
        String::new()
    } else {
        jssemantics::string_convert(&platform_value)
    };
    let mut profile = non_empty(&home);
    if profile.is_empty() && platform == "win32" {
        profile = non_empty(&env_prop(&env, "USERPROFILE")?);
    }
    if profile.is_empty() {
        profile = non_empty(&env_prop(&env, "HOME")?);
    }
    if profile.is_empty() && platform == "win32" {
        let home_path = non_empty(&env_prop(&env, "HOMEPATH")?);
        profile = join_path(&platform, &env_prop(&env, "HOMEDRIVE")?, &[&home_path]);
    }
    let env_home = env_prop(&env, "HOME")?;
    if platform == "win32" && windows_native_absolute_path(&env_home) {
        return Ok(non_empty(&env_home));
    }
    Ok(profile)
}

fn options_parts(options: &Value) -> Result<(String, Value), String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'platform')", // recorded-literal: V8 error text
        ));
    }
    let platform_value = prop(options, "platform");
    let platform = if jssemantics::truthy(&platform_value) {
        jssemantics::string_convert(&platform_value)
    } else {
        String::new()
    };
    let env = prop(options, "env");
    let env = if jssemantics::truthy(&env) {
        env
    } else {
        Value::Object(Map::new())
    };
    Ok((platform, env))
}

fn dedupe(dirs: Vec<String>) -> Value {
    let mut seen = std::collections::HashSet::new();
    Value::Array(
        dirs.into_iter()
            .filter(|dir| seen.insert(dir.clone()))
            .map(Value::String)
            .collect(),
    )
}

fn cli_dirs(options: &Value) -> Result<Vec<String>, String> {
    let (platform, env) = options_parts(options)?;
    let home = home_dir_for(options)?;
    let xdg_env = env_prop(&env, "XDG_DATA_HOME")?;
    let xdg = non_empty(&xdg_env);
    let xdg_data = if !xdg.is_empty() {
        xdg
    } else {
        join_path(
            &platform,
            &Value::String(home.clone()),
            &[".local", "share"],
        )
    };
    let mut dirs = vec![join_path(
        &platform,
        &Value::String(xdg_data),
        &["devin", "cli"],
    )];
    if platform == "win32" {
        let app_data = non_empty(&env_prop(&env, "APPDATA")?);
        if !app_data.is_empty() {
            dirs.push(join_path(
                &platform,
                &Value::String(app_data),
                &["devin", "cli"],
            ));
        }
    }
    dirs.push(join_path(
        &platform,
        &Value::String(home),
        &["AppData", "Roaming", "devin", "cli"],
    ));
    Ok(dirs)
}

fn desktop_dirs(options: &Value) -> Result<Vec<String>, String> {
    let (platform, env) = options_parts(options)?;
    let home = home_dir_for(options)?;
    let mut dirs = vec![
        join_path(
            &platform,
            &Value::String(home.clone()),
            &[
                "Library",
                "Application Support",
                "Devin",
                "User",
                "acp-events",
            ],
        ),
        join_path(
            &platform,
            &Value::String(home.clone()),
            &[".config", "Devin", "User", "acp-events"],
        ),
        join_path(
            &platform,
            &Value::String(home.clone()),
            &[".config", "devin", "User", "acp-events"],
        ),
    ];
    if platform == "win32" {
        let app_data = non_empty(&env_prop(&env, "APPDATA")?);
        if !app_data.is_empty() {
            dirs.push(join_path(
                &platform,
                &Value::String(app_data),
                &["Devin", "User", "acp-events"],
            ));
        }
    }
    dirs.push(join_path(
        &platform,
        &Value::String(home),
        &["AppData", "Roaming", "Devin", "User", "acp-events"],
    ));
    Ok(dirs)
}

/// Port of `devinClient` (`rust/shims/devinPaths.js:3`).
pub fn devin_client() -> Result<serde_json::Value, String> {
    Ok(Value::String(String::from("devin")))
}

/// Port of `devinCliSourceCheckId` (`rust/shims/devinPaths.js:4`).
pub fn devin_cli_source_check_id() -> Result<serde_json::Value, String> {
    Ok(Value::String(String::from("devin-cli-db")))
}

/// Port of `devinDesktopSourceCheckId` (`rust/shims/devinPaths.js:5`).
pub fn devin_desktop_source_check_id() -> Result<serde_json::Value, String> {
    Ok(Value::String(String::from("devin-desktop-acp")))
}

/// Port of `devinCliDbDirs` (`rust/shims/devinPaths.js:6`).
pub fn devin_cli_db_dirs(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(dedupe(cli_dirs(&options)?))
}

/// Port of `devinCliDbPaths` (`rust/shims/devinPaths.js:7`).
pub fn devin_cli_db_paths(options: serde_json::Value) -> Result<serde_json::Value, String> {
    let platform = if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'platform')", // recorded-literal: V8 error text
        ));
    } else {
        let value = prop(&options, "platform");
        if jssemantics::truthy(&value) {
            jssemantics::string_convert(&value)
        } else {
            String::new()
        }
    };
    Ok(Value::Array(
        dedupe(cli_dirs(&options)?)
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|dir| {
                Value::String(join_path(
                    &platform,
                    &Value::String(String::from(dir)),
                    &["sessions.db"],
                ))
            })
            .collect(),
    ))
}

/// Port of `devinDesktopAcpDirs` (`rust/shims/devinPaths.js:8`).
pub fn devin_desktop_acp_dirs(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(dedupe(desktop_dirs(&options)?))
}
