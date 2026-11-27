//! The Rust port of `rust/shims/tokscaleConfig.js` (`src/shared/tokscaleConfig.js`).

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

fn process_env_object() -> Value {
    let mut object = Map::new();
    for (key, value) in std::env::vars() {
        object.insert(key, Value::String(value));
    }
    Value::Object(object)
}

fn process_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn os_homedir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| String::from("/"))
}

fn is_path_absolute(value: &str) -> bool {
    value.starts_with('/')
}

fn windows_native_absolute_path(value: &Value) -> bool {
    let Some(raw) = value.as_str() else {
        return false;
    };
    let raw = jssemantics::js_trim(raw);
    let bytes = raw.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if bytes.len() < 5
        || !(bytes[0] == b'\\' || bytes[0] == b'/')
        || !(bytes[1] == b'\\' || bytes[1] == b'/')
    {
        return false;
    }
    let mut index = 2;
    let server_start = index;
    while index < bytes.len() && bytes[index] != b'\\' && bytes[index] != b'/' {
        index += 1;
    }
    if index == server_start || index >= bytes.len() {
        return false;
    }
    index += 1;
    let share_start = index;
    while index < bytes.len() && bytes[index] != b'\\' && bytes[index] != b'/' {
        index += 1;
    }
    index > share_start
}

fn profile_home_dir(home_dir: &Value) -> String {
    if let Some(value) = home_dir.as_str().filter(|value| !value.is_empty()) {
        String::from(value)
    } else {
        os_homedir()
    }
}

fn env_or_process(options: &Value) -> Value {
    let env = prop_or_undefined(options, "env");
    if jssemantics::truthy(&env) {
        env
    } else {
        process_env_object()
    }
}

fn platform_or_process(options: &Value) -> String {
    let platform = prop_or_undefined(options, "platform");
    if jssemantics::truthy(&platform) {
        jssemantics::string_convert(&platform)
    } else {
        String::from(process_platform())
    }
}

fn validate_options(options: &Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'env')", // recorded-literal: V8 error text
        ));
    }
    if jssemantics::is_undefined(options) {
        Ok(Value::Object(Map::new()))
    } else {
        Ok(options.clone())
    }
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

fn posix_normalize(path: &str) -> String {
    if path.is_empty() {
        return String::from(".");
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        if absolute {
            return String::from("/");
        }
        return String::from(if trailing { "./" } else { "." });
    }
    let mut out = String::new();
    if absolute {
        out.push('/');
    }
    out.push_str(&parts.join("/"));
    if trailing && out != "/" {
        out.push('/');
    }
    out
}

fn posix_join_values(values: &[Value]) -> Result<String, String> {
    let mut strings = Vec::new();
    for value in values {
        match value {
            Value::String(text) => strings.push(text.clone()),
            _ => return Err(path_type_error(value)),
        }
    }
    posix_join_strs(&strings)
}

fn posix_join_strs(values: &[String]) -> Result<String, String> {
    let parts: Vec<&str> = values
        .iter()
        .map(String::as_str)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return Ok(String::from("."));
    }
    Ok(posix_normalize(&parts.join("/")))
}

fn join_values(values: &[Value]) -> Result<String, String> {
    // The validation host is POSIX. Windows path semantics are implemented in
    // the eventual shell behind the same boundary; this unit's recorded oracle
    // is Node's host-specific path.join on macOS/Linux.
    posix_join_values(values)
}

pub fn host_path_join_strings(values: &[String]) -> String {
    posix_join_strs(values).unwrap_or_default()
}

fn join_strings(values: &[String]) -> Result<String, String> {
    posix_join_strs(values)
}

fn tokscale_home_dir_value(options: &Value) -> Result<String, String> {
    let options = validate_options(options)?;
    let env = env_or_process(&options);
    let platform = platform_or_process(&options);
    let home = prop_or_undefined(&options, "homeDir");
    let profile_home = profile_home_dir(&home);
    if platform == "win32" && windows_native_absolute_path(&prop_or_undefined(&env, "HOME")) {
        return Ok(String::from(jssemantics::js_trim(
            prop_or_undefined(&env, "HOME").as_str().unwrap_or(""),
        )));
    }
    Ok(profile_home)
}

fn tokscale_config_dir_value(options: &Value) -> Result<String, String> {
    let options = validate_options(options)?;
    let env = env_or_process(&options);
    let platform = platform_or_process(&options);
    let home = prop_or_undefined(&options, "homeDir");
    let home_dir = profile_home_dir(&home);
    let override_value = prop_or_undefined(&env, "TOKSCALE_CONFIG_DIR");
    if let Some(value) = override_value.as_str().filter(|value| !value.is_empty()) {
        return Ok(String::from(value));
    }
    if platform == "darwin" {
        return join_strings(&[home_dir, String::from(".config"), String::from("tokscale")]);
    }
    if platform == "win32" {
        let native_option = prop_or_undefined(&options, "windowsFolders");
        let native = if jssemantics::truthy(&native_option) {
            native_option
        } else {
            Value::Object(Map::new())
        };
        let roaming = prop_or_undefined(&native, "roaming");
        let app_data = prop_or_undefined(&env, "APPDATA");
        let base = if jssemantics::truthy(&roaming) {
            roaming
        } else if let Some(app_data) = app_data.as_str().filter(|value| !value.is_empty()) {
            Value::String(String::from(app_data))
        } else {
            Value::String(join_strings(&[
                home_dir,
                String::from("AppData"),
                String::from("Roaming"),
            ])?)
        };
        return join_values(&[base, Value::String(String::from("tokscale"))]);
    }
    let xdg = prop_or_undefined(&env, "XDG_CONFIG_HOME");
    let config_home = if let Some(xdg) = xdg.as_str().filter(|value| is_path_absolute(value)) {
        String::from(xdg)
    } else {
        join_strings(&[home_dir, String::from(".config")])?
    };
    join_strings(&[config_home, String::from("tokscale")])
}

/// Port of `tokscaleConfigDir` (`rust/shims/tokscaleConfig.js:3`).
pub fn tokscale_config_dir(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(tokscale_config_dir_value(&options)?))
}

/// Port of `tokscaleHomeDir` (`rust/shims/tokscaleConfig.js:4`).
pub fn tokscale_home_dir(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(tokscale_home_dir_value(&options)?))
}

/// Port of `customPricingPath` (`rust/shims/tokscaleConfig.js:5`).
pub fn custom_pricing_path(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(join_strings(&[
        tokscale_config_dir_value(&options)?,
        String::from("custom-pricing.json"),
    ])?))
}
