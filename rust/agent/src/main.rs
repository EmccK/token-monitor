use std::collections::HashMap;

fn process_env() -> HashMap<String, String> {
    std::env::vars().collect()
}

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut sigint = signal(SignalKind::interrupt()).expect("installing SIGINT handler");
    let mut sigterm = signal(SignalKind::terminate()).expect("installing SIGTERM handler");
    let mut sighup = signal(SignalKind::hangup()).expect("installing SIGHUP handler");
    tokio::select! {
        _ = sigint.recv() => {}
        _ = sigterm.recv() => {}
        _ = sighup.recv() => {}
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    tokio::signal::ctrl_c()
        .await
        .expect("installing Ctrl-C handler");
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

async fn collect_and_post(
    config: &token_monitor_agent::config::AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &std::path::Path,
    hostname: &str,
    uploader: &mut token_monitor_agent::upload::SyncUploader,
    include_history: bool,
    state: &mut token_monitor_agent::collect::CollectionState,
) -> Result<(), String> {
    let summary = token_monitor_agent::collect::collect_raw_usage_once(
        config,
        env,
        data_dir,
        hostname,
        include_history,
        state,
    )
    .await?;
    uploader
        .post_usage(&config.hub_url, &config.secret, &summary)
        .await?;
    println!(
        "posted {}: today={} month={} allTime={}",
        summary
            .get("deviceId")
            .and_then(|v| v.as_str())
            .unwrap_or(&config.device_id),
        summary
            .pointer("/today/totalTokens")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        summary
            .pointer("/month/totalTokens")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        summary
            .pointer("/allTime/totalTokens")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
    );
    Ok(())
}

#[tokio::main]
async fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    token_monitor_agent::dotenv::load_dotenv();
    let env = process_env();
    let config = token_monitor_agent::config::config_from(&argv, &env, &hostname());
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .cloned()
        .unwrap_or_default();
    let platform = if std::env::consts::OS == "macos" {
        "darwin"
    } else {
        std::env::consts::OS
    };
    let data_dir = token_monitor_agent::paths::shared_data_dir(&env, platform, &home);
    let _pid_guard = if config.dry_run {
        None
    } else {
        Some(
            match token_monitor_agent::pid::PidFileGuard::register(
                &token_monitor_agent::paths::pid_file_path(&data_dir),
            ) {
                Ok(guard) => guard,
                Err(error) => {
                    eprintln!("Token Monitor agent failed to write pid file: {error}");
                    std::process::exit(1);
                }
            },
        )
    };
    let startup_message = format!(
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
            let providers = if config.limit_providers.is_empty() {
                "none"
            } else {
                &config.limit_providers
            };
            if config.limits_refresh_mode == "adaptive" {
                format!("{providers}:adaptive")
            } else {
                format!("{providers}:{}ms", config.limits_refresh_ms)
            }
        } else {
            String::from("off")
        }
    );
    if config.dry_run {
        eprintln!("{startup_message}");
    } else {
        println!("{startup_message}");
    }
    if config.secret.is_empty() {
        eprintln!(
            "Warning: TOKEN_MONITOR_SECRET is not set. Posting without authorization header."
        );
    }
    if config.once {
        if config.dry_run {
            let mut collection_state = token_monitor_agent::collect::CollectionState::default();
            match token_monitor_agent::collect::collect_raw_usage_once(
                &config,
                &env,
                &data_dir,
                &hostname(),
                true,
                &mut collection_state,
            )
            .await
            {
                Ok(summary) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&summary)
                            .unwrap_or_else(|_| String::from("{}"))
                    );
                    return;
                }
                Err(error) => {
                    eprintln!("Token Monitor agent collection failed: {error}");
                    std::process::exit(1);
                }
            }
        }
        let mut uploader = token_monitor_agent::upload::SyncUploader::default();
        let mut collection_state = token_monitor_agent::collect::CollectionState::default();
        match collect_and_post(
            &config,
            &env,
            &data_dir,
            &hostname(),
            &mut uploader,
            true,
            &mut collection_state,
        )
        .await
        {
            Ok(()) => return,
            Err(error) => {
                eprintln!("Token Monitor agent failed: {error}");
                std::process::exit(1);
            }
        }
    }

    // Interim runtime: full scans on the configured interval. Watch-triggered
    // today-only deltas, anchors and ordered self-sync remain unimplemented.
    let hostname_value = hostname();
    let mut uploader = token_monitor_agent::upload::SyncUploader::default();
    let mut history_schedule = token_monitor_agent::runtime::HistorySchedule::default();
    let mut collection_state = token_monitor_agent::collect::CollectionState::default();
    loop {
        let planned = history_schedule.plan(
            token_monitor_agent::runtime::now_ms(),
            config.history_interval_ms,
            config.history_enabled,
        );
        let Ok((include_history, today_key)) = planned else {
            eprintln!("Token Monitor agent tick failed: could not compute history schedule");
            break;
        };
        let tick = collect_and_post(
            &config,
            &env,
            &data_dir,
            &hostname_value,
            &mut uploader,
            include_history,
            &mut collection_state,
        );
        tokio::pin!(tick);
        tokio::select! {
            result = &mut tick => {
                match result {
                    Ok(()) => history_schedule.finish(today_key),
                    Err(error) => eprintln!("Token Monitor agent tick failed: {error}"),
                }
            }
            _ = shutdown_signal() => {
                println!("Token Monitor agent stopped");
                return;
            }
        }
        let delay = std::time::Duration::from_millis(config.interval_ms.max(1000.0) as u64);
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = shutdown_signal() => {
                println!("Token Monitor agent stopped");
                return;
            }
        }
    }
}
