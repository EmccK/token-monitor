//! Turns the desktop app's `settings.json` and `credentials.json` into the argv
//! and environment the standalone hub and agent already understand.
//!
//! Only keys that have a counterpart in the headless agent are translated; every
//! other app setting (display, windows, multi-account limits, ...) is ignored by
//! design, exactly as it is for the Node headless agent. A missing key leaves the
//! agent's own default in force, so a core without a settings file behaves like
//! a freshly started standalone agent.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub struct Plan {
    pub hub_argv: Vec<String>,
    pub agent_argv: Vec<String>,
    pub agent_env: HashMap<String, String>,
    pub data_dir: PathBuf,
    pub hostname: String,
    pub home: String,
    pub platform: &'static str,
    pub device_id: String,
}

const DEFAULT_PORT: u16 = 17321;

fn read_json(path: &Path) -> Result<Option<Value>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|error| format!("{} is not valid JSON: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

fn flag_value(argv: &[String], name: &str) -> Option<String> {
    argv.iter()
        .position(|arg| arg == name)
        .and_then(|index| argv.get(index + 1))
        .cloned()
}

fn hostname() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| String::from("device"))
}

/// Booleans reach the agent as `1`/`0`, the spelling its own parser documents.
fn boolean(value: &Value) -> Option<String> {
    value
        .as_bool()
        .map(|flag| String::from(if flag { "1" } else { "0" }))
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

type Convert = fn(&Value) -> Option<String>;

/// `settings.json` key -> agent environment variable, with the value spelling the
/// agent expects.
const MAPPED: &[(&str, &str, Convert)] = &[
    ("deviceId", "TOKEN_MONITOR_DEVICE_ID", text),
    ("clients", "TOKEN_MONITOR_CLIENTS", text),
    ("allTimeSince", "TOKEN_MONITOR_ALL_TIME_SINCE", text),
    ("historyEnabled", "TOKEN_MONITOR_HISTORY_ENABLED", boolean),
    (
        "historyIntervalMs",
        "TOKEN_MONITOR_HISTORY_INTERVAL_MS",
        text,
    ),
    ("projectsEnabled", "TOKEN_MONITOR_PROJECTS_ENABLED", boolean),
    (
        "sessionUsageArchiveEnabled",
        "TOKEN_MONITOR_SESSION_USAGE_ARCHIVE_ENABLED",
        boolean,
    ),
    ("wslScanEnabled", "TOKEN_MONITOR_WSL_SCAN", boolean),
    (
        "hubSyncSessionTitles",
        "TOKEN_MONITOR_SYNC_SESSION_TITLES",
        boolean,
    ),
    ("limitsEnabled", "TOKEN_MONITOR_LIMITS_ENABLED", boolean),
    ("limitProviders", "TOKEN_MONITOR_LIMIT_PROVIDERS", text),
    ("limitsRefreshMs", "TOKEN_MONITOR_LIMITS_REFRESH_MS", text),
    (
        "limitsRefreshMode",
        "TOKEN_MONITOR_LIMITS_REFRESH_MODE",
        text,
    ),
    (
        "opencodeLocalLimitsEnabled",
        "TOKEN_MONITOR_OPENCODE_LOCAL_LIMITS",
        boolean,
    ),
    (
        "opencodeAmbientEnabled",
        "TOKEN_MONITOR_OPENCODE_AMBIENT",
        boolean,
    ),
];

pub fn plan(argv: &[String], process_env: &HashMap<String, String>) -> Result<Plan, String> {
    let platform = if std::env::consts::OS == "macos" {
        "darwin"
    } else {
        std::env::consts::OS
    };
    let home = process_env
        .get("HOME")
        .or_else(|| process_env.get("USERPROFILE"))
        .cloned()
        .unwrap_or_default();
    let data_dir = flag_value(argv, "--data-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            token_monitor_agent::paths::shared_data_dir(process_env, platform, &home)
        });
    let settings_dir = flag_value(argv, "--settings-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.clone());
    let settings = read_json(&settings_dir.join("settings.json"))?.unwrap_or(Value::Null);
    let credentials = read_json(&settings_dir.join("credentials.json"))?.unwrap_or(Value::Null);

    let port = match flag_value(argv, "--port") {
        Some(port) => port
            .parse::<u16>()
            .map_err(|_| format!("--port is not a port: {port}"))?,
        None => settings
            .get("hubHostPort")
            .and_then(Value::as_u64)
            .and_then(|port| u16::try_from(port).ok())
            .unwrap_or(DEFAULT_PORT),
    };
    let secret = process_env
        .get("TOKEN_MONITOR_SECRET")
        .cloned()
        .or_else(|| {
            credentials["credentials"]["hub"]["clientSecret"]
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_default();

    let mut agent_env = process_env.clone();
    for (key, variable, convert) in MAPPED {
        if let Some(value) = settings.get(*key).and_then(convert) {
            agent_env.entry((*variable).to_string()).or_insert(value);
        }
    }
    // An explicitly interval-driven app has no watcher; live and smart do.
    if settings.get("collectionMode").and_then(Value::as_str) == Some("interval") {
        agent_env
            .entry(String::from("TOKEN_MONITOR_WATCH"))
            .or_insert_with(|| String::from("0"));
    }
    if let Some(interval) = settings.get("collectionIntervalMs").and_then(text) {
        agent_env
            .entry(String::from("TOKEN_MONITOR_INTERVAL_MS"))
            .or_insert(interval);
    }
    // The agent always talks to the hub that lives in this process.
    agent_env.insert(
        String::from("TOKEN_MONITOR_HUB_URL"),
        format!("http://127.0.0.1:{port}"),
    );
    agent_env.insert(String::from("TOKEN_MONITOR_SECRET"), secret.clone());
    agent_env.insert(
        String::from("TOKEN_MONITOR_SHARED_DIR"),
        data_dir.to_string_lossy().into_owned(),
    );

    let mut hub_argv = vec![
        String::from("--port"),
        port.to_string(),
        String::from("--host"),
        String::from("127.0.0.1"),
        String::from("--dataFile"),
        data_dir
            .join("hub-devices.json")
            .to_string_lossy()
            .into_owned(),
    ];
    if !secret.is_empty() {
        hub_argv.extend([String::from("--secret"), secret]);
    }
    if settings
        .get("hubSyncSessionTitles")
        .and_then(Value::as_bool)
        == Some(true)
    {
        hub_argv.push(String::from("--sync-session-titles"));
    }

    let device_id = agent_env
        .get("TOKEN_MONITOR_DEVICE_ID")
        .cloned()
        .unwrap_or_else(hostname);
    Ok(Plan {
        hub_argv,
        agent_argv: Vec::new(),
        agent_env,
        data_dir,
        hostname: hostname(),
        home,
        platform,
        device_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, value: Value) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), value.to_string()).unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tm-core-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn args(dir: &Path) -> Vec<String> {
        vec![
            String::from("--data-dir"),
            dir.to_string_lossy().into_owned(),
            String::from("--port"),
            String::from("19999"),
        ]
    }

    #[test]
    fn app_settings_become_agent_environment_and_hub_secret_comes_from_credentials() {
        let dir = temp("settings");
        write(
            &dir,
            "settings.json",
            serde_json::json!({
                "deviceId": "my-mac", "clients": "claude,codex", "historyEnabled": false,
                "limitsEnabled": true, "limitProviders": "claude,codex", "collectionIntervalMs": 300000,
                "collectionMode": "live", "hubSyncSessionTitles": true, "windowBounds": {"x": 1}
            }),
        );
        write(
            &dir,
            "credentials.json",
            serde_json::json!({"credentials":{"hub":{"clientSecret":"s3cret"}}}),
        );
        let plan = plan(&args(&dir), &HashMap::new()).unwrap();
        let env = &plan.agent_env;
        assert_eq!(env["TOKEN_MONITOR_DEVICE_ID"], "my-mac");
        assert_eq!(env["TOKEN_MONITOR_CLIENTS"], "claude,codex");
        assert_eq!(env["TOKEN_MONITOR_HISTORY_ENABLED"], "0");
        assert_eq!(env["TOKEN_MONITOR_LIMITS_ENABLED"], "1");
        assert_eq!(env["TOKEN_MONITOR_LIMIT_PROVIDERS"], "claude,codex");
        assert_eq!(env["TOKEN_MONITOR_INTERVAL_MS"], "300000");
        assert_eq!(env["TOKEN_MONITOR_SYNC_SESSION_TITLES"], "1");
        assert_eq!(env["TOKEN_MONITOR_HUB_URL"], "http://127.0.0.1:19999");
        assert_eq!(env["TOKEN_MONITOR_SECRET"], "s3cret");
        assert!(
            !env.contains_key("TOKEN_MONITOR_WATCH"),
            "live mode keeps the watcher on"
        );
        assert!(
            plan.hub_argv
                .windows(2)
                .any(|pair| pair == ["--secret", "s3cret"])
        );
        assert!(
            plan.hub_argv
                .contains(&String::from("--sync-session-titles"))
        );
        assert!(
            plan.hub_argv
                .windows(2)
                .any(|pair| pair == ["--host", "127.0.0.1"])
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_environment_beats_settings_and_interval_mode_turns_the_watcher_off() {
        let dir = temp("precedence");
        write(
            &dir,
            "settings.json",
            serde_json::json!({"deviceId": "from-settings", "collectionMode": "interval"}),
        );
        let env = HashMap::from([(
            String::from("TOKEN_MONITOR_DEVICE_ID"),
            String::from("from-env"),
        )]);
        let plan = plan(&args(&dir), &env).unwrap();
        assert_eq!(plan.agent_env["TOKEN_MONITOR_DEVICE_ID"], "from-env");
        assert_eq!(plan.agent_env["TOKEN_MONITOR_WATCH"], "0");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_settings_file_is_a_fresh_install_but_a_broken_one_is_an_error() {
        let dir = temp("missing");
        std::fs::create_dir_all(&dir).unwrap();
        let plan_ok = plan(&args(&dir), &HashMap::new()).unwrap();
        assert!(!plan_ok.agent_env.contains_key("TOKEN_MONITOR_CLIENTS"));
        assert!(plan_ok.agent_env["TOKEN_MONITOR_SECRET"].is_empty());
        std::fs::write(dir.join("settings.json"), "{not json").unwrap();
        assert!(plan(&args(&dir), &HashMap::new()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
