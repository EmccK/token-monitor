mod config;

use std::collections::HashMap;

fn process_env() -> HashMap<String, String> {
    std::env::vars().collect()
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

#[tokio::main]
async fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let config = config::config_from(&argv, &process_env(), &hostname());
    println!(
        "Token Monitor agent device={} hub={} intervalMs={} watch={} projects={} history={} sessionArchive={} limits={}",
        config.device_id,
        config.hub_url,
        config.interval_ms,
        config.watch_enabled,
        if config.projects_enabled { "on" } else { "off" },
        if config.history_enabled { "on" } else { "off" },
        if config.session_usage_archive_enabled {
            "on"
        } else {
            "off"
        },
        if config.limits_enabled {
            if config.limits_refresh_mode == "adaptive" {
                ":adaptive".to_string()
            } else {
                format!(":{}ms", config.limits_refresh_ms)
            }
        } else {
            String::from("off")
        }
    );
    eprintln!("token-monitor-agent collection runtime is not implemented yet");
    std::process::exit(2);
}
