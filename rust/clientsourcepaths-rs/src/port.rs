//! The Rust port of `rust/shims/clientSourcePaths.js` (`src/shared/clientSources.js`).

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

fn process_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn os_homedir() -> Value {
    Value::String(std::env::var("HOME").unwrap_or_else(|_| String::from("/")))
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

fn join_strings(parts: &[String]) -> String {
    crate::tokscaleconfig_port::host_path_join_strings(parts)
}

fn join_values(parts: &[Value]) -> Result<String, String> {
    for part in parts {
        if !part.is_string() {
            return Err(path_type_error(part));
        }
    }
    let strings: Vec<String> = parts
        .iter()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect();
    Ok(join_strings(&strings))
}

fn join_one(base: String, parts: &[&str]) -> String {
    let mut values = vec![base];
    values.extend(parts.iter().map(|part| String::from(*part)));
    join_strings(&values)
}

fn non_blank_env_path(name: &str, fallback: String, env: &Value) -> Result<String, String> {
    let value = env_prop(env, name)?;
    if value
        .as_str()
        .is_some_and(|text| !jssemantics::js_trim(text).is_empty())
    {
        Ok(jssemantics::string_convert(&value))
    } else {
        Ok(fallback)
    }
}

fn absolute_env_path(name: &str, fallback: String, env: &Value) -> Result<String, String> {
    let value = env_prop(env, name)?;
    if value.as_str().is_some_and(|text| text.starts_with('/')) {
        Ok(jssemantics::string_convert(&value))
    } else {
        Ok(fallback)
    }
}

fn cherry_destructure_error() -> String {
    String::from(
        "Cannot destructure property 'homeDir' of '(intermediate value)(intermediate value)(intermediate value)' as it is null.", // recorded-literal: V8 error text
    )
}

fn cherry_roots(options: &Value) -> Result<Vec<Vec<String>>, String> {
    if options.is_null() {
        return Err(cherry_destructure_error());
    }
    let home_value = prop(options, "homeDir");
    let home = if jssemantics::truthy(&home_value) {
        home_value
    } else {
        os_homedir()
    };
    let platform_value = prop(options, "platform");
    let platform = if jssemantics::is_undefined(&platform_value) {
        String::from(process_platform())
    } else {
        jssemantics::string_convert(&platform_value)
    };
    let env_value = prop(options, "env");
    let env = if jssemantics::is_undefined(&env_value) {
        process_env_object()
    } else {
        env_value
    };
    let app_data_root = if platform == "win32" {
        let fallback = join_values(&[
            home.clone(),
            Value::String(String::from("AppData")),
            Value::String(String::from("Roaming")),
        ])?;
        non_blank_env_path("APPDATA", fallback, &env)?
    } else if platform == "darwin" {
        join_values(&[
            home.clone(),
            Value::String(String::from("Library")),
            Value::String(String::from("Application Support")),
        ])?
    } else {
        let fallback = join_values(&[home.clone(), Value::String(String::from(".config"))])?;
        absolute_env_path("XDG_CONFIG_HOME", fallback, &env)?
    };
    Ok(vec![
        vec![
            String::from("cherrystudio-transcripts"),
            join_one(
                app_data_root.clone(),
                &["CherryStudio", "Data", "Agents", ".claude", "projects"],
            ),
        ],
        vec![
            String::from("cherrystudio-transcripts"),
            join_one(app_data_root, &["CherryStudio", ".claude", "projects"]),
        ],
    ])
}

fn antigravity_dir(options: &Value) -> Result<String, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'homeDir')", // recorded-literal: V8 error text
        ));
    }
    let home_value = prop(options, "homeDir");
    let home = if jssemantics::is_undefined(&home_value) {
        os_homedir()
    } else {
        home_value
    };
    let env_value = prop(options, "env");
    let env = if jssemantics::is_undefined(&env_value) {
        process_env_object()
    } else {
        env_value
    };
    let configured = env_prop(&env, "GEMINI_CLI_HOME")?;
    let gemini_home = if jssemantics::truthy(&configured) {
        configured
    } else {
        Value::String(join_values(&[
            home,
            Value::String(String::from(".gemini")),
        ])?)
    };
    join_values(&[
        gemini_home,
        Value::String(String::from("antigravity-cli")),
        Value::String(String::from("conversations")),
    ])
}

/// Port of `cherryStudioTranscriptRoots` (`rust/shims/clientSourcePaths.js:3`).
pub fn cherry_studio_transcript_roots(
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    Ok(Value::Array(
        cherry_roots(&options)?
            .into_iter()
            .map(|parts| Value::Array(parts.into_iter().map(Value::String).collect()))
            .collect(),
    ))
}

/// Port of `antigravityCliDataDir` (`rust/shims/clientSourcePaths.js:4`).
pub fn antigravity_cli_data_dir(options: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(Value::String(antigravity_dir(&options)?))
}
