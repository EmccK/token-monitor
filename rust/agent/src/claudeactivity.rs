//! Port of `src/shared/providers/claude/sessionActivity.js` — the Claude
//! session-activity adapter: pid-registry readings validated against process
//! starts, T3 server activity, pre-token native rows and the projection into
//! `sessionActivity`/`nativeSessions`.
//!
//! The adapter runs inside the normal collection path
//! (`collector.js:2000-2005`), which the headless agent always executes for
//! tracked clients; only the polling/patch lane is widget-only.

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::sessionactivity::{
    LiveReading, OrderedMap, activity_entries, compact_activity, has_known_session, index_summary,
    native_sessions_for_period,
};

const MAX_RECORD_BYTES: u64 = 64 * 1024;
const RENEW_INTERVAL_MS: i64 = 10_000;
const NATIVE_PERIODS: [&str; 3] = ["today", "month", "allTime"];

fn object() -> Map<String, Value> {
    Map::new()
}

// --- probe-cwd filtering (port of the isClaudeProbeCwd slice of probe.js) ---

#[cfg(unix)]
fn mac_alias(dir: &str, platform: &str) -> String {
    if platform != "darwin" {
        return dir.to_string();
    }
    for prefix in ["/var", "/tmp"] {
        if dir == prefix || dir.starts_with(&format!("{prefix}/")) {
            return format!("/private{dir}");
        }
    }
    dir.to_string()
}

#[cfg(not(unix))]
fn mac_alias(dir: &str, platform: &str) -> String {
    let _ = platform;
    dir.to_string()
}

fn lexical_resolve(dir: &str) -> String {
    // `path.resolve` without any symlink resolution: normalize `.`/`..`
    // lexically against the process cwd for relative inputs.
    let path = if Path::new(dir).is_absolute() {
        PathBuf::from(dir)
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(dir)
    };
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

fn canonical_path(dir: &str, platform: &str) -> String {
    std::fs::canonicalize(dir)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| mac_alias(&lexical_resolve(dir), platform))
}

#[cfg(unix)]
fn has_private_posix_permissions(stat: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    stat.uid() == unsafe { libc::getuid() } && (stat.permissions().mode() & 0o777) == 0o700
}

#[cfg(not(unix))]
fn has_private_posix_permissions(_stat: &std::fs::Metadata) -> bool {
    true
}

fn path_relative(base: &str, target: &str) -> Option<String> {
    let base_components = Path::new(base).components().count();
    let target_path = Path::new(target);
    let base_path = Path::new(base);
    if target_path.starts_with(base_path) {
        let rest = target_path
            .components()
            .skip(base_components)
            .collect::<PathBuf>();
        return Some(rest.to_string_lossy().into_owned());
    }
    None
}

/// JS `isClaudeProbeCwd`: probe sessions register in the same pid registry and
/// must never surface as user activity. The legacy shared tmp name is matched
/// lexically — it may now be a hostile link to a real project.
fn is_claude_probe_cwd(cwd: &Value, probe_dir: &str, platform: &str) -> bool {
    let Some(cwd) = cwd.as_str().filter(|cwd| !cwd.is_empty()) else {
        return false;
    };
    let legacy = std::env::temp_dir()
        .join("token-monitor-claude-probe")
        .to_string_lossy()
        .into_owned();
    let lexical_cwd = mac_alias(&lexical_resolve(cwd), platform);
    if lexical_cwd == mac_alias(&lexical_resolve(&legacy), platform) {
        return true;
    }
    if probe_dir.is_empty() {
        return false;
    }
    let requested = lexical_resolve(probe_dir);
    let stat = match std::fs::symlink_metadata(&requested) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return lexical_cwd == mac_alias(&requested, platform);
        }
        Err(_) => return false,
    };
    if !stat.is_dir() || stat.file_type().is_symlink() {
        return false;
    }
    if platform != "win32" && !has_private_posix_permissions(&stat) {
        return false;
    }
    // Resolve parent aliases, never a replacement leaf's target.
    let parent = Path::new(&requested)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default();
    let leaf = Path::new(&requested)
        .file_name()
        .map(|leaf| leaf.to_string_lossy().into_owned())
        .unwrap_or_default();
    let current = Path::new(&canonical_path(&parent, platform))
        .join(&leaf)
        .to_string_lossy()
        .into_owned();
    path_relative(&current, &canonical_path(cwd, platform)) == Some(String::new())
}

fn claude_probe_dir(home: &Path, env: &HashMap<String, String>, platform: &str) -> String {
    if platform == "win32" {
        // The JS original reads os.userInfo().homedir — the OS profile rather
        // than environment-controlled roots. USERPROFILE is the closest headless
        // approximation and matches the limits probe's existing simplification.
        let profile = env.get("USERPROFILE").cloned().unwrap_or_default();
        if profile.is_empty() || profile.starts_with(r"\\") {
            return String::new();
        }
        return Path::new(&profile)
            .join("AppData")
            .join("Local")
            .join("Token Monitor")
            .join("claude-probe")
            .to_string_lossy()
            .into_owned();
    }
    crate::paths::shared_data_dir(env, platform, &home.to_string_lossy())
        .join("claude-probe")
        .to_string_lossy()
        .into_owned()
}

// --- registry reading ---

fn read_registry_record(file: &Path) -> Option<Value> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        options.custom_flags(libc::O_NOFOLLOW);
        let handle = options.open(file).ok()?;
        let stat = handle.metadata().ok()?;
        if !stat.is_file() || stat.len() > MAX_RECORD_BYTES {
            return None;
        }
        use std::io::Read;
        let mut buffer = Vec::new();
        // +1 mirrors the JS read of MAX_RECORD_BYTES+1 bytes: an oversized
        // record is rejected rather than truncated-parsed.
        handle
            .take(MAX_RECORD_BYTES + 1)
            .read_to_end(&mut buffer)
            .ok()?;
        if buffer.len() as u64 > MAX_RECORD_BYTES {
            return None;
        }
        serde_json::from_slice(&buffer).ok()
    }
    #[cfg(not(unix))]
    {
        let stat = std::fs::metadata(file).ok()?;
        if !stat.is_file() || stat.len() > MAX_RECORD_BYTES {
            return None;
        }
        let bytes = std::fs::read(file).ok()?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }
}

fn registry_state(record: &Value) -> Option<&'static str> {
    // Desktop-hosted registries do not reliably report their terminal UI state.
    if matches!(
        record.get("entrypoint").and_then(Value::as_str),
        Some("claude-desktop" | "claude-desktop-3p")
    ) {
        return None;
    }
    let tempo = record.get("tempo").and_then(Value::as_str);
    let status = record.get("status").and_then(Value::as_str);
    if tempo == Some("blocked") || status == Some("waiting") {
        return Some("waiting");
    }
    if tempo == Some("active") || status == Some("busy") {
        return Some("running");
    }
    if tempo == Some("idle") || status == Some("idle") {
        return Some("idle");
    }
    None
}

struct RegistryCandidate {
    pid: i64,
    session_id: String,
    state: String,
    ticks: Option<String>,
    timestamp: Option<i64>,
}

pub(crate) struct ClaudeActivityOptions<'a> {
    pub(crate) platform: &'a str,
    pub(crate) scoped_home: bool,
    pub(crate) linux_proc_root: &'a str,
    pub(crate) linux_machine_id_file: &'a str,
    pub(crate) batch: &'a std::cell::RefCell<crate::processstarts::ProcessStartBatch>,
    pub(crate) injected_starts: Option<&'a HashMap<i64, i64>>,
}

/// JS `readSessionActivity` (`providers/claude/sessionActivity.js`). Only the
/// three states and the observation time leave this provider: registry names,
/// prompts, working directories, sockets and peer keys are never copied.
pub(crate) fn read_claude_session_activity(
    session_ids: Option<&HashSet<String>>,
    home: &Path,
    env: &HashMap<String, String>,
    now: i64,
    options: &ClaudeActivityOptions<'_>,
) -> HashMap<String, LiveReading> {
    let mut result = HashMap::new();
    if session_ids.is_some_and(HashSet::is_empty) || options.scoped_home {
        return result;
    }
    let platform = options.platform;
    let config = claudepaths_rs::port::resolve_claude_config_dir(
        serde_json::json!({"env": crate::sources::env_json(env), "homeDir": home.to_string_lossy()}),
    )
    .ok()
    .and_then(|value| value.as_str().map(str::to_string))
    .unwrap_or_else(|| home.join(".claude").to_string_lossy().into_owned());
    let root = Path::new(&config).join("sessions");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return result;
    };
    let mut names = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|name| {
            static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            let re = RE.get_or_init(|| regex::Regex::new(r"^[1-9]\d*\.json$").expect("pid file"));
            re.is_match(name)
        })
        .collect::<Vec<_>>();
    names.sort();
    names.truncate(256);
    if names.is_empty() {
        return result;
    }
    let pid_domain = if platform == "linux" {
        crate::processstarts::read_linux_pid_domain(
            options.linux_proc_root,
            options.linux_machine_id_file,
        )
    } else {
        Some(platform.to_string())
    };
    let Some(pid_domain) = pid_domain else {
        return result;
    };
    let probe_dir = claude_probe_dir(home, env, platform);
    let mut candidates: Vec<RegistryCandidate> = Vec::new();
    for name in &names {
        let file = root.join(name);
        let Ok(stat) = std::fs::symlink_metadata(&file) else {
            continue;
        };
        if !stat.is_file() || stat.len() > MAX_RECORD_BYTES {
            continue;
        }
        let Some(record) = read_registry_record(&file) else {
            continue;
        };
        if is_claude_probe_cwd(
            record.get("cwd").unwrap_or(&Value::Null),
            &probe_dir,
            platform,
        ) {
            continue;
        }
        let Some(pid) = record
            .get("pid")
            .and_then(Value::as_i64)
            .filter(|pid| *pid > 0 && *pid <= 2_147_483_647 && format!("{pid}.json") == *name)
        else {
            continue;
        };
        let Some(session_id) = record
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|id| crate::codexidentity::is_safe_session_id(id))
            .map(str::to_string)
        else {
            continue;
        };
        if let Some(ids) = session_ids
            && !ids.contains(&session_id)
        {
            continue;
        }
        if record.get("pidDomain").and_then(Value::as_str) != Some(pid_domain.as_str()) {
            continue;
        }
        let Some(state) = registry_state(&record) else {
            continue;
        };
        // procStart names the process, unlike startedAt (session registration).
        // Without a start time a recycled pid cannot be ruled out.
        let proc_start = record.get("procStart").and_then(Value::as_str);
        let (ticks, timestamp) = if platform == "linux" {
            match proc_start.filter(|value| {
                value.bytes().all(|byte| byte.is_ascii_digit()) && !value.is_empty()
            }) {
                Some(value) => (Some(value.to_string()), None),
                None => continue,
            }
        } else {
            match proc_start {
                Some(value) => {
                    // JS `Date.parse(`${procStart} UTC`)`: the lenient parser
                    // drops the timezone token and misreads the fields as local
                    // time; parse the fixed UTC civil shape directly.
                    let parsed = crate::processstarts::parse_utc_civil_ms(value);
                    match parsed {
                        Some(ms) => (None, Some(ms)),
                        None => {
                            continue;
                        }
                    }
                }
                None => continue,
            }
        };
        candidates.push(RegistryCandidate {
            pid,
            session_id,
            state: state.to_string(),
            ticks,
            timestamp,
        });
    }
    let unique_pids = candidates
        .iter()
        .map(|candidate| candidate.pid)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let linux_starts: HashMap<i64, String> = if platform == "linux" {
        crate::processstarts::read_linux_process_starts(&unique_pids, options.linux_proc_root)
    } else {
        HashMap::new()
    };
    let starts: HashMap<i64, i64> = if platform == "linux" {
        HashMap::new()
    } else if let Some(injected) = options.injected_starts {
        injected.clone()
    } else {
        options.batch.borrow_mut().starts(&unique_pids, platform)
    };
    let observed_at = crate::runtime::iso_from_ms(now);
    let mut newest: HashMap<String, i128> = HashMap::new();
    for candidate in candidates {
        let ordering_start: i128 = if platform == "linux" {
            let Some(actual) = linux_starts.get(&candidate.pid) else {
                continue;
            };
            let Some(expected) = &candidate.ticks else {
                continue;
            };
            // Compare numerically like the JS BigInt equality: decimal strings
            // with different zero-padding still describe the same boot-time
            // tick count.
            let Ok(actual) = actual.parse::<i128>() else {
                continue;
            };
            let Ok(expected) = expected.parse::<i128>() else {
                continue;
            };
            if actual != expected {
                continue;
            }
            actual
        } else {
            let Some(actual) = starts.get(&candidate.pid) else {
                continue;
            };
            let Some(expected) = candidate.timestamp else {
                continue;
            };
            if (*actual - expected).abs() > 1000 {
                continue;
            }
            *actual as i128
        };
        if newest
            .get(&candidate.session_id)
            .is_some_and(|current| *current >= ordering_start)
        {
            continue;
        }
        newest.insert(candidate.session_id.clone(), ordering_start);
        result.insert(
            candidate.session_id,
            LiveReading {
                state: candidate.state,
                observed_at: observed_at.clone(),
            },
        );
    }
    result
}

// --- summary activity (readSummaryActivity) ---

pub(crate) struct ClaudeRoots {
    pub(crate) projects: PathBuf,
    pub(crate) transcripts: PathBuf,
}

fn claude_roots(home: &Path, env: &HashMap<String, String>, use_env_roots: bool) -> ClaudeRoots {
    let fallback = |name: &str| home.join(".claude").join(name);
    let value = claudepaths_rs::port::claude_session_roots(serde_json::json!({
        "env": crate::sources::env_json(env),
        "homeDir": home.to_string_lossy(),
        "useEnvRoots": use_env_roots,
    }));
    let read = |key: &str, fallback: PathBuf| {
        value
            .as_ref()
            .ok()
            .and_then(|roots| roots.get(key))
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or(fallback)
    };
    ClaudeRoots {
        projects: read("projects", fallback("projects")),
        transcripts: read("transcripts", fallback("transcripts")),
    }
}

/// JS `activityFiles`: probe only main transcripts in the configured root and
/// immediate project folders, never the recursive historical tree. The first
/// hit per id wins, projects before transcripts.
fn activity_files(roots: &ClaudeRoots, ids: &[String]) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    if ids.is_empty() {
        return found;
    }
    for root in [&roots.projects, &roots.transcripts] {
        let mut dirs = vec![root.clone()];
        if let Ok(entries) = std::fs::read_dir(root) {
            let mut subdirs = entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .take(256)
                .map(|entry| entry.path())
                .collect::<Vec<_>>();
            dirs.append(&mut subdirs);
        } else {
            continue;
        }
        for dir in &dirs {
            for id in ids {
                if found.contains_key(id) {
                    continue;
                }
                let file = dir.join(format!("{id}.jsonl"));
                if std::fs::symlink_metadata(&file).is_ok_and(|stat| stat.is_file()) {
                    found.insert(id.clone(), file);
                }
            }
        }
    }
    found
}

pub(crate) struct ClaudeSummaryActivity {
    pub(crate) readings: OrderedMap<LiveReading>,
    pub(crate) sessions: Map<String, Value>,
}

/// JS `readSummaryActivity`: registry discovery includes sessions before the
/// first usage response. These rows are local presentation only; unarchived
/// usage identities win per period.
pub(crate) fn read_claude_summary_activity(
    summary: &Value,
    index: &crate::sessionactivity::SummaryIndex,
    home: &Path,
    env: &HashMap<String, String>,
    now: i64,
    options: &ClaudeActivityOptions<'_>,
    cache: &mut crate::sessiontitles::ClaudeTitleCache,
) -> ClaudeSummaryActivity {
    let registry = read_claude_session_activity(None, home, env, now, options);
    let mut readings = OrderedMap::default();
    for (id, reading) in registry {
        readings.insert(id, reading);
    }
    let t3 = crate::sessionactivity::read_t3_activity(
        home,
        env,
        now,
        "claudeAgent",
        &crate::sessionactivity::ActivityOptions {
            custom_scan_paths: None,
            process_starts: options.injected_starts.cloned(),
            scoped_home: options.scoped_home,
            batch: Some(options.batch),
        },
    );
    for (id, reading) in t3.iter() {
        if !crate::codexidentity::is_safe_session_id(id)
            || (reading.state == "idle" && readings.contains_key(id))
        {
            continue;
        }
        readings.insert(id.clone(), reading.clone());
    }
    let ids = readings
        .iter()
        .filter(|(id, reading)| {
            !has_known_session(summary, index, "claude", id, Some("today"), false)
                && matches!(reading.state.as_str(), "running" | "waiting")
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    let roots = claude_roots(home, env, !options.scoped_home);
    let files = activity_files(&roots, &ids);
    let (titles, _) = crate::sessiontitles::read_t3_session_meta(&ids, "claudeAgent", home, env);
    let mut sessions = object();
    for id in &ids {
        let file = files.get(id);
        let transcript_title = file
            .map(|path| crate::sessiontitles::scan_claude_transcript_evidence(path, cache).title)
            .unwrap_or_default();
        let title = titles
            .get(id)
            .cloned()
            .filter(|title| !title.is_empty())
            .unwrap_or(transcript_title);
        let key = format!("claude:{id}");
        let reading = readings.get(id).expect("ids derive from readings");
        let mut row = object();
        row.insert(
            String::from("client"),
            Value::String(String::from("claude")),
        );
        row.insert(String::from("sessionId"), Value::String(id.clone()));
        row.insert(String::from("native"), Value::Bool(true));
        row.insert(
            String::from("totalTokens"),
            Value::Number(serde_json::Number::from(0)),
        );
        row.insert(
            String::from("costUsd"),
            Value::Number(serde_json::Number::from(0)),
        );
        row.insert(String::from("models"), Value::Object(object()));
        row.insert(String::from("tokenDataUnavailable"), Value::Bool(true));
        row.insert(
            String::from("sessionDetailAvailable"),
            Value::Bool(file.is_some()),
        );
        if !title.is_empty() {
            row.insert(String::from("title"), Value::String(title));
        }
        let previous_last_used = summary
            .get("nativeSessions")
            .and_then(Value::as_object)
            .and_then(|native| native.get("today"))
            .and_then(Value::as_object)
            .and_then(|today| today.get(&key))
            .and_then(Value::as_object)
            .and_then(|existing| existing.get("lastUsedAt"))
            .and_then(Value::as_str)
            .unwrap_or("");
        row.insert(
            String::from("lastUsedAt"),
            Value::String(if previous_last_used.is_empty() {
                reading.observed_at.clone()
            } else {
                previous_last_used.to_string()
            }),
        );
        row.insert(String::from("liveActivity"), reading.value());
        sessions.insert(key, Value::Object(row));
    }
    ClaudeSummaryActivity { readings, sessions }
}

// --- projection (projectSessionActivity) ---

/// JS `nextObservation`: a missing record explicitly clears a previous
/// reading, including across Hub merges where an omitted field means an older
/// producer supplied no evidence.
fn next_observation(
    session: &Value,
    readings: &OrderedMap<LiveReading>,
    now: i64,
    renew: bool,
) -> Option<LiveReading> {
    if session.get("client").and_then(Value::as_str) != Some("claude")
        || crate::sessionactivity::is_archived(session)
    {
        return None;
    }
    let previous = session
        .get("liveActivity")
        .and_then(crate::sessionactivity::normalize_live_reading);
    let session_id = session.get("sessionId").and_then(Value::as_str)?;
    let reading = readings.get(session_id);
    if reading.is_none()
        && (previous.is_none() || previous.as_ref().is_some_and(|p| p.state == "unknown"))
    {
        return None;
    }
    let state = reading
        .map(|reading| reading.state.clone())
        .unwrap_or_else(|| String::from("unknown"));
    let observed_at = match (state.as_str(), reading) {
        ("idle", Some(reading)) => reading.observed_at.clone(),
        _ => crate::runtime::iso_from_ms(now),
    };
    if let Some(previous) = &previous
        && previous.state == state
    {
        if previous.observed_at == observed_at {
            return None;
        }
        let previous_ms = jssemantics::parse_lenient_date_ms(&previous.observed_at);
        if !renew
            || state == "unknown"
            || previous_ms.is_some_and(|ms| now - ms < RENEW_INTERVAL_MS)
        {
            return None;
        }
    }
    Some(LiveReading { state, observed_at })
}

fn strip_clock_fields(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| key.as_str() != "observedAt")
                .map(|(key, value)| (key.clone(), strip_clock_fields(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn claude_only(view: Option<&Value>) -> Map<String, Value> {
    let mut out = object();
    if let Some(rows) = view.and_then(Value::as_object) {
        for (key, row) in rows {
            if row.get("client").and_then(Value::as_str) == Some("claude") {
                out.insert(key.clone(), row.clone());
            }
        }
    }
    out
}

/// JS `projectSessionActivity` (`providers/claude/sessionActivity.js`).
pub(crate) fn project_claude_session_activity(
    summary: &Value,
    activity: &ClaudeSummaryActivity,
    now: i64,
) -> Option<Value> {
    let index = index_summary(summary);
    let mut next: Option<Value> = None;
    let entries = activity_entries(summary, &index, "claude", activity.readings.keys().cloned());
    for name in NATIVE_PERIODS {
        let mut sessions: Option<Map<String, Value>> = None;
        for (entry_name, key, session) in &entries {
            if entry_name != name {
                continue;
            }
            let Some(observation) = next_observation(session, &activity.readings, now, true) else {
                continue;
            };
            let Some(period) = crate::sessionactivity::period_named(summary, name) else {
                continue;
            };
            let target = sessions.get_or_insert_with(|| compact_activity(period, now));
            target.insert(key.clone(), observation.value());
        }
        let Some(sessions) = sessions else {
            continue;
        };
        let base = next.take().unwrap_or_else(|| {
            let mut seeded = summary.as_object().cloned().unwrap_or_default();
            seeded.insert(
                String::from("updatedAt"),
                Value::String(crate::runtime::iso_from_ms(now)),
            );
            Value::Object(seeded)
        });
        let mut object = base.as_object().cloned().unwrap_or_default();
        let mut period = object
            .get(name)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        period.insert(String::from("sessionActivity"), Value::Object(sessions));
        object.insert(String::from(name), Value::Object(period));
        next = Some(Value::Object(object));
    }
    // Native rows merge: compare claude-owned rows without their clocks, renew
    // when any today's claude row has not been re-observed within the interval.
    let old_native = summary.get("nativeSessions");
    let mut by_period = object();
    for name in NATIVE_PERIODS {
        by_period.insert(
            String::from(name),
            Value::Object(native_sessions_for_period(
                summary,
                &index,
                "claude",
                &activity.sessions,
                name,
            )),
        );
    }
    let changed = NATIVE_PERIODS.iter().any(|name| {
        let old = claude_only(
            old_native
                .and_then(Value::as_object)
                .and_then(|native| native.get(*name)),
        );
        serde_json::to_string(&strip_clock_fields(&Value::Object(old))).unwrap_or_default()
            != serde_json::to_string(&strip_clock_fields(&by_period[*name])).unwrap_or_default()
    });
    let renew = old_native
        .and_then(Value::as_object)
        .and_then(|native| native.get("today"))
        .and_then(Value::as_object)
        .map(|today| {
            claude_only(Some(&Value::Object(today.clone())))
                .values()
                .any(|row| {
                    row.get("liveActivity")
                        .and_then(Value::as_object)
                        .and_then(|live| live.get("observedAt"))
                        .and_then(Value::as_str)
                        .and_then(jssemantics::parse_lenient_date_ms)
                        .is_some_and(|ms| now - ms >= RENEW_INTERVAL_MS)
                })
        })
        .unwrap_or(false);
    if changed || renew {
        let base = next.take().unwrap_or_else(|| {
            let mut seeded = summary.as_object().cloned().unwrap_or_default();
            seeded.insert(
                String::from("updatedAt"),
                Value::String(crate::runtime::iso_from_ms(now)),
            );
            Value::Object(seeded)
        });
        let mut top = base.as_object().cloned().unwrap_or_default();
        let mut merged = old_native
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for name in NATIVE_PERIODS {
            let mut existing = object();
            if let Some(rows) = merged.get(name).and_then(Value::as_object) {
                for (key, row) in rows {
                    if row.get("client").and_then(Value::as_str) != Some("claude") {
                        existing.insert(key.clone(), row.clone());
                    }
                }
            }
            if let Value::Object(additions) = &by_period[name] {
                for (key, row) in additions {
                    existing.insert(key.clone(), row.clone());
                }
            }
            merged.insert(String::from(name), Value::Object(existing));
        }
        top.insert(String::from("nativeSessions"), Value::Object(merged));
        next = Some(Value::Object(top));
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_800_000_000_000;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "claudeactivity-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_registry(root: &Path, pid: i64, record: &str) {
        let sessions = root.join(".claude").join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join(format!("{pid}.json")), record).unwrap();
    }

    fn test_options<'a>(
        batch: &'a std::cell::RefCell<crate::processstarts::ProcessStartBatch>,
        starts: &'a HashMap<i64, i64>,
    ) -> ClaudeActivityOptions<'a> {
        ClaudeActivityOptions {
            platform: crate::processstarts::host_platform(),
            scoped_home: false,
            linux_proc_root: "/proc",
            linux_machine_id_file: "/etc/machine-id",
            batch,
            injected_starts: Some(starts),
        }
    }

    fn registry_record(pid: i64, session_id: &str, state_fields: &str) -> String {
        let platform = crate::processstarts::host_platform();
        let proc_start = if platform == "linux" {
            String::from("12345678")
        } else {
            String::from("2027-01-11 09:00:00")
        };
        format!(
            "{{\"pid\":{pid},\"sessionId\":\"{session_id}\",\"pidDomain\":\"{platform}\",\"procStart\":\"{proc_start}\",\"cwd\":\"/Users/test/project\",{state_fields}}}"
        )
    }

    #[test]
    fn registry_reading_validates_process_identity_and_maps_states() {
        let root = temp_root("registry");
        let start_ms = crate::processstarts::parse_utc_civil_ms("2027-01-11 09:00:00").unwrap();
        write_registry(
            &root,
            4001,
            &registry_record(4001, "sess-a", "\"tempo\":\"active\""),
        );
        write_registry(
            &root,
            4002,
            &registry_record(4002, "sess-b", "\"status\":\"waiting\""),
        );
        // pid/name mismatch is not identity evidence.
        write_registry(
            &root,
            4003,
            &registry_record(9999, "sess-c", "\"tempo\":\"active\""),
        );
        // desktop entrypoints never report a state.
        write_registry(
            &root,
            4004,
            &registry_record(
                4004,
                "sess-d",
                "\"entrypoint\":\"claude-desktop\",\"tempo\":\"active\"",
            ),
        );
        let batch = std::cell::RefCell::new(crate::processstarts::ProcessStartBatch::default());
        let mut starts = HashMap::new();
        if crate::processstarts::host_platform() != "linux" {
            starts.insert(4001, start_ms);
            starts.insert(4002, start_ms + 500);
            starts.insert(4003, start_ms);
            starts.insert(4004, start_ms);
        }
        let options = test_options(&batch, &starts);
        let readings = read_claude_session_activity(None, &root, &HashMap::new(), NOW, &options);
        if crate::processstarts::host_platform() == "linux" {
            // Host linux has no fixture /proc entries; the linux lane is
            // covered by the proc-root injection contract instead.
            return;
        }
        assert_eq!(
            readings.get("sess-a").map(|r| r.state.as_str()),
            Some("running")
        );
        assert_eq!(
            readings.get("sess-b").map(|r| r.state.as_str()),
            Some("waiting")
        );
        assert!(!readings.contains_key("sess-c"));
        assert!(!readings.contains_key("sess-d"));
    }

    #[test]
    fn registry_reading_rejects_recycled_pid_when_start_time_differs() {
        let root = temp_root("recycled");
        write_registry(
            &root,
            4100,
            &registry_record(4100, "sess-x", "\"tempo\":\"active\""),
        );
        let batch = std::cell::RefCell::new(crate::processstarts::ProcessStartBatch::default());
        let mut starts = HashMap::new();
        let start_ms = crate::processstarts::parse_utc_civil_ms("2027-01-11 09:00:00").unwrap();
        // Two seconds of drift exceeds the one-second pid-reuse tolerance.
        starts.insert(4100, start_ms + 2000);
        let options = test_options(&batch, &starts);
        let readings = read_claude_session_activity(None, &root, &HashMap::new(), NOW, &options);
        if crate::processstarts::host_platform() != "linux" {
            assert!(!readings.contains_key("sess-x"));
        }
    }

    #[test]
    fn newest_record_wins_per_session() {
        let root = temp_root("newest");
        let start_ms = crate::processstarts::parse_utc_civil_ms("2027-01-11 09:00:00").unwrap();
        write_registry(
            &root,
            4201,
            &registry_record(4201, "sess-shared", "\"tempo\":\"active\""),
        );
        write_registry(
            &root,
            4202,
            &registry_record(4202, "sess-shared", "\"status\":\"waiting\""),
        );
        let batch = std::cell::RefCell::new(crate::processstarts::ProcessStartBatch::default());
        let mut starts = HashMap::new();
        // The older process started earlier; the newer one must win.
        starts.insert(4201, start_ms - 5000);
        starts.insert(4202, start_ms);
        let options = test_options(&batch, &starts);
        let readings = read_claude_session_activity(None, &root, &HashMap::new(), NOW, &options);
        if crate::processstarts::host_platform() != "linux" {
            assert_eq!(
                readings.get("sess-shared").map(|r| r.state.as_str()),
                Some("waiting"),
                "the later-started process supersedes the earlier registration"
            );
        }
    }

    fn summary_with_claude_row(session_id: &str) -> Value {
        json!({
            "updatedAt": crate::runtime::iso_from_ms(NOW - 1000),
            "today": {
                "sessions": {
                    format!("claude:{session_id}"): {
                        "client": "claude",
                        "sessionId": session_id,
                        "totalTokens": 10
                    }
                }
            }
        })
    }

    #[test]
    fn projection_writes_overlay_for_live_session_and_clears_missing() {
        let mut readings = OrderedMap::default();
        readings.insert(
            String::from("sess-live"),
            LiveReading {
                state: String::from("running"),
                observed_at: crate::runtime::iso_from_ms(NOW),
            },
        );
        let activity = ClaudeSummaryActivity {
            readings,
            sessions: object(),
        };
        let summary = summary_with_claude_row("sess-live");
        let projected = project_claude_session_activity(&summary, &activity, NOW)
            .expect("live reading produces a projection");
        let overlay = projected["today"]["sessionActivity"]["claude:sess-live"]
            .as_object()
            .expect("overlay object");
        assert_eq!(overlay["state"], "running");
        assert_eq!(overlay["observedAt"], crate::runtime::iso_from_ms(NOW));

        // A reading-less session keeps no stale evidence: the unknown clear
        // is written explicitly.
        let cleared = project_claude_session_activity(
            &json!({
                "updatedAt": crate::runtime::iso_from_ms(NOW - 1000),
                "today": {
                    "sessions": {
                        "claude:sess-live": {
                            "client": "claude",
                            "sessionId": "sess-live",
                            "liveActivity": {"state": "running", "observedAt": crate::runtime::iso_from_ms(NOW - 5_000)}
                        }
                    }
                }
            }),
            &ClaudeSummaryActivity {
                readings: OrderedMap::default(),
                sessions: object(),
            },
            NOW,
        )
        .expect("missing reading clears the stale lease");
        assert_eq!(
            cleared["today"]["sessionActivity"]["claude:sess-live"]["state"],
            "unknown"
        );
    }

    #[test]
    fn pre_token_rows_are_written_for_unknown_running_sessions() {
        let root = temp_root("pretoken");
        let start_ms = crate::processstarts::parse_utc_civil_ms("2027-01-11 09:00:00").unwrap();
        write_registry(
            &root,
            4301,
            &registry_record(4301, "sess-new", "\"tempo\":\"active\""),
        );
        let batch = std::cell::RefCell::new(crate::processstarts::ProcessStartBatch::default());
        let mut starts = HashMap::new();
        starts.insert(4301, start_ms);
        let options = test_options(&batch, &starts);
        if crate::processstarts::host_platform() == "linux" {
            return;
        }
        let summary = json!({"updatedAt": crate::runtime::iso_from_ms(NOW - 1000), "today": {"sessions": {}}});
        let index = index_summary(&summary);
        let mut cache = crate::sessiontitles::ClaudeTitleCache::default();
        let activity = read_claude_summary_activity(
            &summary,
            &index,
            &root,
            &HashMap::new(),
            NOW,
            &options,
            &mut cache,
        );
        let row = activity
            .sessions
            .get("claude:sess-new")
            .expect("pre-token row");
        assert_eq!(row["client"], "claude");
        assert_eq!(row["native"], true);
        assert_eq!(row["tokenDataUnavailable"], true);
        assert_eq!(row["liveActivity"]["state"], "running");

        let projected = project_claude_session_activity(&summary, &activity, NOW)
            .expect("native sessions projection");
        assert!(
            projected["nativeSessions"]["today"]["claude:sess-new"].is_object(),
            "the unknown running session surfaces in nativeSessions"
        );
    }

    #[test]
    fn scoped_home_reads_nothing() {
        let root = temp_root("scoped");
        write_registry(
            &root,
            4401,
            &registry_record(4401, "sess-s", "\"tempo\":\"active\""),
        );
        let batch = std::cell::RefCell::new(crate::processstarts::ProcessStartBatch::default());
        let starts = HashMap::new();
        let mut options = test_options(&batch, &starts);
        options.scoped_home = true;
        let readings = read_claude_session_activity(None, &root, &HashMap::new(), NOW, &options);
        assert!(readings.is_empty());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn e2e_real_process_validates_through_real_ps_lane() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id() as i64;
        std::thread::sleep(std::time::Duration::from_millis(150));
        let starts = crate::processstarts::process_starts_for_platform(
            &[pid],
            crate::processstarts::host_platform(),
        );
        let start_ms = starts.get(&pid).copied().unwrap_or(0);
        // format as UTC the way claude writes procStart
        let proc_start = {
            let iso = crate::runtime::iso_from_ms(start_ms);
            format!("{} {}", &iso[..10], &iso[11..19])
        };
        let root = temp_root("e2e-real");
        let record = format!(
            "{{\"pid\":{pid},\"sessionId\":\"realsess\",\"pidDomain\":\"darwin\",\"procStart\":\"{proc_start}\",\"cwd\":\"/tmp/x\",\"tempo\":\"active\"}}"
        );
        write_registry(&root, pid, &record);
        let batch = std::cell::RefCell::new(crate::processstarts::ProcessStartBatch::default());
        // NO injection — exercise the real ps lane through the batch
        let options = ClaudeActivityOptions {
            platform: crate::processstarts::host_platform(),
            scoped_home: false,
            linux_proc_root: "/proc",
            linux_machine_id_file: "/etc/machine-id",
            batch: &batch,
            injected_starts: None,
        };
        let readings = read_claude_session_activity(None, &root, &HashMap::new(), NOW, &options);
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            readings.contains_key("realsess"),
            "real process must validate through the real ps lane"
        );
    }
}
