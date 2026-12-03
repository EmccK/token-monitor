use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct AgentConfig {
    pub hub_url: String,
    pub secret: String,
    pub device_id: String,
    pub interval_ms: f64,
    pub watch_enabled: bool,
    pub watch_debounce_ms: f64,
    pub clients: String,
    pub all_time_since: String,
    pub command_timeout_ms: f64,
    pub all_time_timeout_ms: f64,
    pub limits_enabled: bool,
    pub limit_providers: String,
    pub limits_refresh_ms: f64,
    pub limits_refresh_mode: String,
    pub history_enabled: bool,
    pub history_interval_ms: f64,
    pub sync_session_titles: bool,
    pub projects_enabled: bool,
    pub session_usage_archive_enabled: bool,
    pub wsl_scan_enabled: bool,
    pub opencode_local_limits_enabled: bool,
    pub opencode_ambient_enabled: bool,
    pub opencode_cookie: String,
    pub once: bool,
    pub dry_run: bool,
}

pub fn parse_args(argv: &[String]) -> HashMap<String, String> {
    let mut args = HashMap::new();
    let mut index = 0;
    while index < argv.len() {
        let token = &argv[index];
        if !token.starts_with("--") {
            index += 1;
            continue;
        }
        let stripped = &token[2..];
        if stripped.is_empty() {
            index += 1;
            continue;
        }
        if let Some(eq) = stripped.find('=') {
            args.insert(stripped[..eq].to_string(), stripped[eq + 1..].to_string());
        } else if index + 1 >= argv.len() || argv[index + 1].starts_with("--") {
            args.insert(stripped.to_string(), String::from("true"));
        } else {
            args.insert(stripped.to_string(), argv[index + 1].clone());
            index += 1;
        }
        index += 1;
    }
    args
}

fn arg_or_env<'a>(
    args: &'a HashMap<String, String>,
    keys: &[&str],
    env: &'a HashMap<String, String>,
    env_key: &str,
) -> Option<&'a str> {
    for key in keys {
        if let Some(value) = args.get(*key) {
            return Some(value);
        }
    }
    env.get(env_key).map(String::as_str)
}

fn parse_boolean(value: Option<&str>, fallback: bool) -> bool {
    let Some(value) = value else {
        return fallback;
    };
    if value.is_empty() {
        return fallback;
    }
    !matches!(
        value.trim().to_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn number(value: Option<&str>, fallback: f64) -> f64 {
    value
        .and_then(|text| jssemantics::string_to_number(text).into())
        .filter(|n| n.is_finite())
        .unwrap_or(fallback)
}

fn normalize_limits_refresh_ms(value: Option<&str>) -> f64 {
    let parsed = number(value, f64::NAN);
    if matches!(
        parsed as i64,
        60_000 | 120_000 | 300_000 | 900_000 | 1_800_000
    ) && parsed.fract() == 0.0
    {
        parsed
    } else {
        300_000.0
    }
}

fn normalize_limits_refresh_mode(value: Option<&str>) -> String {
    if value.unwrap_or("").trim().eq_ignore_ascii_case("adaptive") {
        String::from("adaptive")
    } else {
        String::from("fixed")
    }
}

fn default_device_id(hostname: &str) -> String {
    let mut slug = String::new();
    let mut bad = false;
    for c in hostname.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            slug.push(c);
            bad = false;
        } else if !bad {
            slug.push('-');
            bad = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        String::from("device")
    } else {
        trimmed.to_string()
    }
}

fn finite_positive_number(value: Option<&str>) -> Option<f64> {
    value
        .and_then(|text| jssemantics::string_to_number(text).into())
        .filter(|number| number.is_finite() && *number > 0.0)
}

fn parse_limit_providers(value: Option<&str>) -> String {
    let ids = limitproviders_rs::port::catalog_ids();
    let mut seen = std::collections::HashSet::new();
    let mut providers = Vec::new();
    match value {
        None => return ids.join(","),
        Some(raw) => {
            for item in raw.split(',') {
                let provider = item.trim().to_lowercase();
                if ids.contains(&provider.as_str()) && seen.insert(provider.clone()) {
                    providers.push(provider);
                }
            }
        }
    }
    providers.join(",")
}

fn clamp_timer_delay_ms(value: serde_json::Value, fallback_ms: f64) -> f64 {
    selfsynccore_rs::port::clamp_timer_delay_ms(value, serde_json::Value::from(fallback_ms))
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(fallback_ms)
}

pub fn config_from(argv: &[String], env: &HashMap<String, String>, hostname: &str) -> AgentConfig {
    let args = parse_args(argv);
    let hub_url = arg_or_env(&args, &["hub", "hubUrl"], env, "TOKEN_MONITOR_HUB_URL")
        .unwrap_or("http://127.0.0.1:17321")
        .trim_end_matches('/')
        .to_string();
    let secret = arg_or_env(&args, &["secret"], env, "TOKEN_MONITOR_SECRET")
        .unwrap_or("")
        .trim()
        .to_string();
    let device_id = arg_or_env(
        &args,
        &["device", "deviceId"],
        env,
        "TOKEN_MONITOR_DEVICE_ID",
    )
    .map(String::from)
    .unwrap_or_else(|| default_device_id(hostname));
    let clients_input = arg_or_env(&args, &["clients"], env, "TOKEN_MONITOR_CLIENTS").map_or_else(
        || serde_json::json!({"$undefined": true}),
        |value| serde_json::Value::String(value.to_string()),
    );
    let clients = clienttracking_rs::port::clients_csv_for_setting(
        clients_input,
        serde_json::json!({"$undefined": true}),
    )
    .ok()
    .and_then(|value| value.as_str().map(str::to_string))
    .unwrap_or_default();
    let interval_ms = number(
        arg_or_env(
            &args,
            &["interval", "intervalMs"],
            env,
            "TOKEN_MONITOR_INTERVAL_MS",
        ),
        300_000.0,
    );
    let watch_raw = arg_or_env(&args, &["watch"], env, "TOKEN_MONITOR_WATCH").unwrap_or("1");
    let command_timeout_ms = number(
        arg_or_env(
            &args,
            &["timeoutMs"],
            env,
            "TOKEN_MONITOR_TOKSCALE_TIMEOUT_MS",
        ),
        120_000.0,
    );
    let explicit_all_time =
        finite_positive_number(args.get("allTimeTimeoutMs").map(String::as_str));
    let env_all_time = env
        .get("TOKEN_MONITOR_ALL_TIME_TIMEOUT_MS")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty());
    let legacy_all_time = if args.contains_key("timeoutMs")
        || env.contains_key("TOKEN_MONITOR_TOKSCALE_TIMEOUT_MS")
    {
        Some(command_timeout_ms)
    } else {
        None
    };
    let all_time_input = explicit_all_time
        .map(serde_json::Value::from)
        .or_else(|| env_all_time.map(|value| serde_json::Value::String(value.to_string())))
        .or_else(|| legacy_all_time.map(serde_json::Value::from))
        .unwrap_or_else(|| serde_json::json!({"$undefined": true}));
    let command_fallback =
        clamp_timer_delay_ms(serde_json::Value::from(command_timeout_ms), 120_000.0).max(300_000.0);
    let all_time_timeout_ms = clamp_timer_delay_ms(all_time_input, command_fallback);
    AgentConfig {
        hub_url,
        secret,
        device_id,
        interval_ms,
        watch_enabled: watch_raw != "0",
        watch_debounce_ms: number(
            arg_or_env(
                &args,
                &["watchDebounceMs"],
                env,
                "TOKEN_MONITOR_WATCH_DEBOUNCE_MS",
            ),
            1500.0,
        ),
        clients,
        all_time_since: arg_or_env(
            &args,
            &["since", "allTimeSince"],
            env,
            "TOKEN_MONITOR_ALL_TIME_SINCE",
        )
        .unwrap_or("2024-01-01")
        .to_string(),
        command_timeout_ms,
        all_time_timeout_ms,
        limits_enabled: parse_boolean(
            arg_or_env(
                &args,
                &["limits", "limitsEnabled"],
                env,
                "TOKEN_MONITOR_LIMITS_ENABLED",
            ),
            true,
        ),
        limit_providers: parse_limit_providers(arg_or_env(
            &args,
            &["limitProviders"],
            env,
            "TOKEN_MONITOR_LIMIT_PROVIDERS",
        )),
        limits_refresh_ms: normalize_limits_refresh_ms(arg_or_env(
            &args,
            &["limitsRefreshMs"],
            env,
            "TOKEN_MONITOR_LIMITS_REFRESH_MS",
        )),
        limits_refresh_mode: normalize_limits_refresh_mode(arg_or_env(
            &args,
            &["limitsRefreshMode"],
            env,
            "TOKEN_MONITOR_LIMITS_REFRESH_MODE",
        )),
        history_enabled: parse_boolean(
            arg_or_env(
                &args,
                &["history", "historyEnabled"],
                env,
                "TOKEN_MONITOR_HISTORY_ENABLED",
            ),
            true,
        ),
        history_interval_ms: collectorcore_rs::port::normalize_history_interval_ms(
            env.get("TOKEN_MONITOR_HISTORY_INTERVAL_MS")
                .map(|value| serde_json::Value::String(value.clone()))
                .unwrap_or_else(|| serde_json::json!({"$undefined": true})),
        )
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(900_000.0),
        sync_session_titles: parse_boolean(
            arg_or_env(
                &args,
                &["syncSessionTitles", "sync-session-titles"],
                env,
                "TOKEN_MONITOR_SYNC_SESSION_TITLES",
            ),
            false,
        ),
        projects_enabled: parse_boolean(
            arg_or_env(
                &args,
                &["projects", "projectsEnabled"],
                env,
                "TOKEN_MONITOR_PROJECTS_ENABLED",
            ),
            true,
        ),
        session_usage_archive_enabled: parse_boolean(
            arg_or_env(
                &args,
                &["sessionArchive", "sessionUsageArchiveEnabled"],
                env,
                "TOKEN_MONITOR_SESSION_USAGE_ARCHIVE_ENABLED",
            ),
            true,
        ),
        wsl_scan_enabled: parse_boolean(
            arg_or_env(
                &args,
                &["wslScan", "wslScanEnabled"],
                env,
                "TOKEN_MONITOR_WSL_SCAN",
            ),
            false,
        ),
        opencode_local_limits_enabled: parse_boolean(
            arg_or_env(
                &args,
                &[
                    "opencode-local-limits",
                    "opencodeLocalLimits",
                    "opencodeLocalLimitsEnabled",
                ],
                env,
                "TOKEN_MONITOR_OPENCODE_LOCAL_LIMITS",
            ),
            false,
        ),
        opencode_ambient_enabled: parse_boolean(
            arg_or_env(
                &args,
                &[
                    "opencode-ambient",
                    "opencodeAmbient",
                    "opencodeAmbientEnabled",
                ],
                env,
                "TOKEN_MONITOR_OPENCODE_AMBIENT",
            ),
            true,
        ),
        opencode_cookie: env
            .get("TOKEN_MONITOR_OPENCODE_COOKIE")
            .map_or("", String::as_str)
            .trim()
            .to_string(),
        once: args.contains_key("once"),
        dry_run: args.contains_key("dry-run") || args.contains_key("dryRun"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn parses_long_options_like_node() {
        let args = parse_args(&[
            "--hub".into(),
            "http://x/".into(),
            "--interval=10".into(),
            "--once".into(),
            "ignored".into(),
        ]);
        assert_eq!(args.get("hub").unwrap(), "http://x/");
        assert_eq!(args.get("interval").unwrap(), "10");
        assert_eq!(args.get("once").unwrap(), "ignored");
    }

    #[test]
    fn config_applies_defaults_and_precedence() {
        let env = env(&[
            ("TOKEN_MONITOR_HUB_URL", "http://env/"),
            ("TOKEN_MONITOR_HISTORY_ENABLED", "off"),
        ]);
        let config = config_from(&["--hub".into(), "http://flag/".into()], &env, "Mac Studio");
        assert_eq!(config.hub_url, "http://flag");
        assert_eq!(config.device_id, "mac-studio");
        assert!(!config.history_enabled);
        assert!(config.session_usage_archive_enabled);
        assert_eq!(config.interval_ms, 300_000.0);
        assert_eq!(config.limits_refresh_ms, 300_000.0);
    }

    #[test]
    fn boolean_and_mode_normalization_match_agent_rules() {
        let config = config_from(
            &[
                "--limitsRefreshMode".into(),
                "ADAPTIVE".into(),
                "--watch".into(),
                "0".into(),
            ],
            &HashMap::new(),
            "host",
        );
        assert_eq!(config.limits_refresh_mode, "adaptive");
        assert!(!config.watch_enabled);

        let env = env(&[("TOKEN_MONITOR_SESSION_USAGE_ARCHIVE_ENABLED", "0")]);
        assert!(!config_from(&[], &env, "host").session_usage_archive_enabled);
        assert!(
            config_from(&["--sessionArchive".into(), "1".into()], &env, "host")
                .session_usage_archive_enabled
        );
    }
    #[test]
    fn sync_session_titles_default_cli_and_env_match_headless_consent() {
        assert!(!config_from(&[], &HashMap::new(), "host").sync_session_titles);
        let env = env(&[("TOKEN_MONITOR_SYNC_SESSION_TITLES", "true")]);
        assert!(config_from(&[], &env, "host").sync_session_titles);
        assert!(
            !config_from(&["--sync-session-titles=false".into()], &env, "host").sync_session_titles
        );
        assert!(!config_from(&["--syncSessionTitles=0".into()], &env, "host").sync_session_titles);
        assert!(
            config_from(&["--sync-session-titles".into()], &HashMap::new(), "host")
                .sync_session_titles
        );
        assert!(
            config_from(
                &["--syncSessionTitles=true".into()],
                &HashMap::new(),
                "host"
            )
            .sync_session_titles
        );
    }

    #[test]
    fn all_time_timeout_defaults_to_five_minutes() {
        let env = HashMap::new();
        let config = config_from(&[], &env, "host");
        assert_eq!(config.all_time_timeout_ms, 300_000.0);
    }

    #[test]
    fn explicit_command_timeout_becomes_legacy_all_time_timeout() {
        let env = HashMap::new();
        let config = config_from(&["--timeoutMs".into(), "600000".into()], &env, "host");
        assert_eq!(config.command_timeout_ms, 600_000.0);
        assert_eq!(config.all_time_timeout_ms, 600_000.0);
    }

    #[test]
    fn all_time_timeout_explicit_value_wins() {
        let mut env = HashMap::new();
        env.insert("TOKEN_MONITOR_ALL_TIME_TIMEOUT_MS".into(), "900000".into());
        let config = config_from(&["--timeoutMs".into(), "600000".into()], &env, "host");
        assert_eq!(config.all_time_timeout_ms, 900_000.0);
    }

    #[test]
    fn limit_providers_preserve_input_order_and_explicit_empty() {
        let config = config_from(
            &[
                "--limitProviders".into(),
                "codex,bogus,claude,codex,droid".into(),
            ],
            &HashMap::new(),
            "host",
        );
        assert_eq!(config.limit_providers, "codex,claude");
        let env = env(&[("TOKEN_MONITOR_LIMIT_PROVIDERS", "")]);
        assert_eq!(config_from(&[], &env, "host").limit_providers, "");
        assert!(
            config_from(&[], &HashMap::new(), "host")
                .limit_providers
                .starts_with("claude,codex,opencode")
        );
    }
}
