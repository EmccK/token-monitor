//! The Rust port of `rust/shims/reasonixPaths.js` (`src/shared/providers/reasonix/paths.js`).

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

fn env_read(env: &Value, key: &str) -> Result<Value, String> {
    if env.is_null() {
        return Err(format!(
            "Cannot read properties of null (reading '{key}')" // recorded-literal: V8 error text
        ));
    }
    Ok(prop(env, key))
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

fn home_dir_for(options: &Value) -> Result<String, String> {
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
    let configured = non_empty(&home);
    if !configured.is_empty() {
        return Ok(configured);
    }
    if platform == "win32" {
        let user_profile = non_empty(&env_read(&env, "USERPROFILE")?);
        if !user_profile.is_empty() {
            return Ok(user_profile);
        }
        let home_env = non_empty(&env_read(&env, "HOME")?);
        if !home_env.is_empty() {
            return Ok(home_env);
        }
        let home_path = non_empty(&env_read(&env, "HOMEPATH")?);
        return Ok(join_path(
            &platform,
            &env_read(&env, "HOMEDRIVE")?,
            &[&home_path],
        ));
    }
    Ok(non_empty(&env_read(&env, "HOME")?))
}

fn expand_env_references(value: &Value, env: &Value) -> String {
    let input = if value.is_null() || jssemantics::is_undefined(value) {
        String::new()
    } else {
        jssemantics::string_convert(value)
    };
    let mut out = String::new();
    let mut index = 0usize;
    while index < input.len() {
        if !input[index..].starts_with("${") {
            let ch = input[index..]
                .chars()
                .next()
                .expect("index is a char boundary");
            out.push(ch);
            index += ch.len_utf8();
            continue;
        }
        let mut cursor = index + 2;
        let name_start = cursor;
        if cursor >= input.len()
            || !input[cursor..]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        {
            out.push_str("${");
            index += 2;
            continue;
        }
        while cursor < input.len() {
            let ch = input[cursor..]
                .chars()
                .next()
                .expect("index is a char boundary");
            if !(ch.is_ascii_alphanumeric() || ch == '_') {
                break;
            }
            cursor += ch.len_utf8();
        }
        let name = &input[name_start..cursor];
        let mut fallback: Option<&str> = None;
        if input[cursor..].starts_with(":-") {
            let fallback_start = cursor + 2;
            let Some(close) = input[fallback_start..]
                .find('}')
                .map(|at| fallback_start + at)
            else {
                out.push_str("${");
                index += 2;
                continue;
            };
            fallback = Some(&input[fallback_start..close]);
            cursor = close;
        } else if !input[cursor..].starts_with('}') {
            out.push_str("${");
            index += 2;
            continue;
        }
        if !input[cursor..].starts_with('}') {
            out.push_str("${");
            index += 2;
            continue;
        }
        let configured = non_empty(&prop(env, name));
        if !configured.is_empty() {
            out.push_str(&configured);
        } else if let Some(fallback) = fallback {
            out.push_str(fallback);
        }
        index = cursor + 1;
    }
    out
}

fn is_absolute_path(value: &str, platform: &str) -> bool {
    if platform == "win32" {
        let bytes = value.as_bytes();
        bytes.first() == Some(&b'\\')
            || (bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/'))
    } else {
        value.starts_with('/')
    }
}

fn normalize_posix_path(value: &str) -> String {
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
        return format!("/{normalized}");
    }
    if normalized.is_empty() {
        String::from(".")
    } else {
        normalized
    }
}

fn normalize_windows_path(value: &str) -> String {
    let input = value.replace('/', "\\");
    let mut root = String::new();
    let mut absolute = false;
    let segments: Vec<&str>;

    if let Some(stripped) = input.strip_prefix("\\\\") {
        let parts: Vec<&str> = stripped.split('\\').collect();
        let server = parts.first().copied().unwrap_or("");
        let share = parts.get(1).copied().unwrap_or("");
        root = format!("\\\\{server}");
        if !share.is_empty() {
            root.push('\\');
            root.push_str(share);
        }
        segments = parts.get(2..).unwrap_or(&[]).to_vec();
        absolute = true;
    } else if input.len() >= 2
        && input.as_bytes()[0].is_ascii_alphabetic()
        && input.as_bytes()[1] == b':'
    {
        root = input[..2].to_string();
        let mut rest = &input[2..];
        if let Some(stripped) = rest.strip_prefix('\\') {
            root.push('\\');
            rest = stripped;
            absolute = true;
        }
        segments = rest.split('\\').collect();
    } else if let Some(stripped) = input.strip_prefix('\\') {
        root = String::from("\\");
        segments = stripped.split('\\').collect();
        absolute = true;
    } else {
        segments = input.split('\\').collect();
    }

    let mut stack = Vec::new();
    for segment in segments {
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
    let suffix = stack.join("\\");
    if !root.is_empty() {
        if suffix.is_empty() {
            return root;
        }
        return if root.ends_with('\\') {
            format!("{root}{suffix}")
        } else {
            format!("{root}\\{suffix}")
        };
    }
    if suffix.is_empty() {
        String::from(".")
    } else {
        suffix
    }
}

fn normalize_path(value: &str, platform: &str) -> String {
    if platform == "win32" {
        normalize_windows_path(value)
    } else {
        normalize_posix_path(value)
    }
}

fn current_directory(options: &Value) -> Result<String, String> {
    let cwd = prop(options, "cwdDir");
    let cwd = if jssemantics::is_undefined(&cwd) {
        Value::String(String::new())
    } else {
        cwd
    };
    let configured = non_empty(&cwd);
    if !configured.is_empty() {
        return Ok(configured);
    }
    let env = prop(options, "env");
    let env = if jssemantics::is_undefined(&env) {
        Value::Object(Map::new())
    } else {
        env
    };
    let pwd = non_empty(&env_read(&env, "PWD")?);
    if !pwd.is_empty() {
        return Ok(pwd);
    }
    let init_cwd = non_empty(&env_read(&env, "INIT_CWD")?);
    if !init_cwd.is_empty() {
        return Ok(init_cwd);
    }
    Ok(std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default())
}

fn options_platform(options: &Value) -> Result<String, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'platform')", // recorded-literal: V8 error text
        ));
    }
    let platform = prop(options, "platform");
    Ok(if jssemantics::truthy(&platform) {
        jssemantics::string_convert(&platform)
    } else {
        String::new()
    })
}

fn options_env(options: &Value) -> Value {
    let env = prop(options, "env");
    if jssemantics::truthy(&env) {
        env
    } else {
        Value::Object(Map::new())
    }
}

fn clean_env_dir_value(value: &Value, options: &Value) -> Result<String, String> {
    let platform = options_platform(options)?;
    let env = options_env(options);
    let mut cleaned = non_empty(value);
    if cleaned.is_empty() {
        return Ok(String::new());
    }
    cleaned = String::from(jssemantics::js_trim(&expand_env_references(
        &Value::String(cleaned),
        &env,
    )));
    if cleaned.is_empty() {
        return Ok(String::new());
    }
    let home_dir = home_dir_for(options)?;
    if cleaned == "~" || cleaned.starts_with("~/") || cleaned.starts_with("~\\") {
        cleaned = join_path(&platform, &Value::String(home_dir), &[&cleaned[1..]]);
    }
    if !is_absolute_path(&cleaned, &platform) {
        let cwd = current_directory(options)?;
        if !cwd.is_empty() {
            cleaned = join_path(&platform, &Value::String(cwd), &[&cleaned]);
        }
    }
    Ok(normalize_path(&cleaned, &platform))
}

fn resolve_home(options: &Value) -> Result<String, String> {
    let platform = options_platform(options)?;
    let env = options_env(options);
    let state_home = clean_env_dir_value(&prop(&env, "REASONIX_STATE_HOME"), options)?;
    if !state_home.is_empty() {
        return Ok(state_home);
    }
    let configured_home = clean_env_dir_value(&prop(&env, "REASONIX_HOME"), options)?;
    if !configured_home.is_empty() {
        return Ok(configured_home);
    }
    if platform == "win32" {
        let home_dir = home_dir_for(options)?;
        let mut app_data = clean_env_dir_value(&prop(&env, "APPDATA"), options)?;
        if app_data.is_empty() {
            let fallback = join_path(&platform, &Value::String(home_dir), &["AppData", "Roaming"]);
            app_data = clean_env_dir_value(&Value::String(fallback), options)?;
        }
        return Ok(normalize_path(
            &join_path(&platform, &Value::String(app_data), &["reasonix"]),
            &platform,
        ));
    }
    Ok(normalize_path(
        &join_path(
            &platform,
            &Value::String(home_dir_for(options)?),
            &[".reasonix"],
        ),
        &platform,
    ))
}

/// Port of `reasonixClient` (`rust/shims/reasonixPaths.js:3`).
pub fn reasonix_client() -> Result<serde_json::Value, String> {
    Ok(Value::String(String::from("reasonix")))
}

/// Port of `reasonixSourceCheckId` (`rust/shims/reasonixPaths.js:4`).
pub fn reasonix_source_check_id() -> Result<serde_json::Value, String> {
    Ok(Value::String(String::from("reasonix-stats")))
}

/// Port of `cleanEnvDir` (`rust/shims/reasonixPaths.js:5`).
pub fn clean_env_dir(
    value: serde_json::Value,
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(Value::String(clean_env_dir_value(&value, &options)?))
}

/// Port of `resolveReasonixHome` (`rust/shims/reasonixPaths.js:6`).
pub fn resolve_reasonix_home(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(resolve_home(&options)?))
}

/// Port of `resolveReasonixStatsDir` (`rust/shims/reasonixPaths.js:7`).
pub fn resolve_reasonix_stats_dir(options: serde_json::Value) -> Result<serde_json::Value, String> {
    let platform = options_platform(&options)?;
    Ok(Value::String(normalize_path(
        &join_path(
            &platform,
            &Value::String(resolve_home(&options)?),
            &["stats"],
        ),
        &platform,
    )))
}
