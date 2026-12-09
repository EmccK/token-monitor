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

async fn collect_and_post(
    config: &token_monitor_agent::config::AgentConfig,
    title_sync: std::sync::Arc<token_monitor_agent::titlesync::AgentTitleSync>,
    env: &HashMap<String, String>,
    data_dir: &std::path::Path,
    hostname: &str,
    include_history: bool,
    state: &mut token_monitor_agent::collect::CollectionState,
) -> Result<(), String> {
    // runAgentOnce: startup-once refresh is concurrent with usage collection.
    // Usage publishes immediately when ready; a later limits publish enters the
    // same ordered lane as a second complete record.
    let limits_config = token_monitor_agent::limitsdriver::config_from_agent(
        config.limits_enabled,
        &config.limit_providers,
        &config.limits_refresh_mode,
        config.limits_refresh_ms,
    );
    let sink = token_monitor_agent::delivery::spawn_ordered_sink(config, Some(title_sync), None);
    let runtime = token_monitor_agent::deviceruntime::DeviceRuntime::start_with_env(
        token_monitor_agent::deviceruntime::headless_envelope(config),
        limits_config,
        Some(sink),
        env.clone(),
    );
    let startup_limits = runtime.queue_startup_once_refresh();
    let publisher = runtime.publisher();
    let result = async {
        let summary = token_monitor_agent::collect::collect_raw_usage_once(
            config,
            env,
            data_dir,
            hostname,
            include_history,
            state,
        )
        .await?;
        let archive = state
            .session_archive
            .as_ref()
            .ok_or_else(|| String::from("session archive runtime is unavailable"))?;
        let summary =
            archive.transform_summary(summary, token_monitor_agent::scan::collection_clock_ms())?;
        token_monitor_agent::collect::capture_transformed_daily_live(
            config, data_dir, state, &summary,
        );
        publisher.update_usage(summary, "interval")?;
        if let Some(startup_limits) = startup_limits {
            let _ = startup_limits.await;
        }
        publisher.flush().await;
        Ok(())
    }
    .await;
    runtime.stop();
    result
}

#[tokio::main]
async fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some(token_monitor_agent::watchhost::WATCH_WORKER_ARG) {
        if let Err(error) = token_monitor_agent::watchhost::run_worker().await {
            eprintln!("Token Monitor watch worker failed: {error}");
            std::process::exit(1);
        }
        return;
    }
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
            let archive_runtime =
                token_monitor_agent::sessionarchiveruntime::SessionUsageArchiveRuntime::new(
                    &config, &data_dir, &env, &home, platform, None,
                );
            collection_state.session_archive = Some(archive_runtime.clone());
            let limits_config = token_monitor_agent::limitsdriver::config_from_agent(
                config.limits_enabled,
                &config.limit_providers,
                &config.limits_refresh_mode,
                config.limits_refresh_ms,
            );
            let runtime = token_monitor_agent::deviceruntime::DeviceRuntime::start_with_env(
                token_monitor_agent::deviceruntime::headless_envelope(&config),
                limits_config,
                None,
                env.clone(),
            );
            let startup_limits = runtime.queue_startup_once_refresh();
            let publisher = runtime.publisher();
            let result = async {
                let summary = token_monitor_agent::collect::collect_raw_usage_once(
                    &config,
                    &env,
                    &data_dir,
                    &hostname(),
                    true,
                    &mut collection_state,
                )
                .await?;
                let summary = archive_runtime
                    .transform_summary(summary, token_monitor_agent::scan::collection_clock_ms())?;
                token_monitor_agent::collect::capture_transformed_daily_live(
                    &config,
                    &data_dir,
                    &mut collection_state,
                    &summary,
                );
                publisher.update_usage(summary, "interval")?;
                if let Some(startup_limits) = startup_limits {
                    let _ = startup_limits.await;
                }
                Ok::<(), String>(())
            }
            .await;
            let close_result = archive_runtime.close();
            runtime.stop();
            match (result, close_result) {
                (Ok(()), Ok(())) => {
                    let record = publisher
                        .snapshot()
                        .expect("successful once collection publishes a complete record");
                    token_monitor_agent::delivery::print_dry_run_record(&record);
                    return;
                }
                (Err(error), _) => {
                    eprintln!("Token Monitor agent collection failed: {error}");
                    std::process::exit(1);
                }
                (Ok(()), Err(error)) => {
                    eprintln!("[session-archive] close failed: {error}");
                    std::process::exit(1);
                }
            }
        }
        let title_sync = std::sync::Arc::new(token_monitor_agent::titlesync::AgentTitleSync::new(
            &data_dir,
        ));
        let authorization =
            (!config.secret.is_empty()).then(|| format!("Bearer {}", config.secret));
        title_sync
            .negotiate(
                &config.hub_url,
                &config.device_id,
                authorization.as_deref(),
                config.sync_session_titles,
            )
            .await;
        let mut collection_state = token_monitor_agent::collect::CollectionState::default();
        let archive_runtime =
            token_monitor_agent::sessionarchiveruntime::SessionUsageArchiveRuntime::new(
                &config, &data_dir, &env, &home, platform, None,
            );
        collection_state.session_archive = Some(archive_runtime.clone());
        let result = collect_and_post(
            &config,
            title_sync,
            &env,
            &data_dir,
            &hostname(),
            true,
            &mut collection_state,
        )
        .await;
        let close_result = archive_runtime.close();
        match (result, close_result) {
            (Ok(()), Ok(())) => return,
            (Err(error), _) => {
                eprintln!("Token Monitor agent failed: {error}");
                std::process::exit(1);
            }
            (Ok(()), Err(error)) => {
                eprintln!("[session-archive] close failed: {error}");
                std::process::exit(1);
            }
        }
    }

    if let Err(error) = token_monitor_agent::continuous::run_continuous(
        &config,
        &env,
        &data_dir,
        &hostname(),
        &home,
        platform,
    )
    .await
    {
        eprintln!("Token Monitor agent failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn once_post_pipeline_orders_transform_capture_and_upload() {
        let source = include_str!("main.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let collect = source.find("collect_raw_usage_once(").unwrap();
        let transform = source.find(".transform_summary(summary").unwrap();
        let capture = source.find("capture_transformed_daily_live(").unwrap();
        let publish = source.find("publisher.update_usage(summary").unwrap();
        let flush = source.find("publisher.flush().await").unwrap();
        assert!(
            collect < transform && transform < capture && capture < publish && publish < flush,
            "once must collect, transform, capture the transformed live row, publish, then drain the post lane"
        );
    }
}
