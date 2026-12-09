use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRoot {
    pub id: String,
    pub dir: String,
    pub source_path: Option<String>,
    pub optional: bool,
    pub custom: bool,
}

impl SourceRoot {
    fn new(id: &str, dir: String) -> Self {
        Self {
            id: id.into(),
            dir,
            source_path: None,
            optional: false,
            custom: false,
        }
    }
    fn file(id: &str, dir: String, file: String) -> Self {
        Self {
            id: id.into(),
            dir,
            source_path: Some(file),
            optional: false,
            custom: false,
        }
    }
    fn optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }
}

fn join(base: &str, parts: &[&str]) -> String {
    let mut path = PathBuf::from(base);
    for part in parts {
        path.push(part);
    }
    path.to_string_lossy().into_owned()
}

fn dirname(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(crate) fn normalize_absolute_lexical(path: &str) -> String {
    let input = Path::new(path);
    let absolute = if input.is_absolute() {
        input.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(input)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    if normalized.as_os_str().is_empty() {
        normalized.push(".");
    }
    normalized.to_string_lossy().into_owned()
}

fn canonical_watch_file_path(file: &str, platform: &str) -> String {
    let dir = dirname(file);
    let name = Path::new(file)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut resolved = normalize_absolute_lexical(&dir);
    if platform == "win32" {
        resolved = realpath_or(&resolved);
    }
    join(&resolved, &[&name])
}

fn nonblank<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
}

fn nonblank_path(env: &HashMap<String, String>, key: &str, fallback: String) -> String {
    nonblank(env, key).unwrap_or(&fallback).to_string()
}

pub(crate) fn env_json(env: &HashMap<String, String>) -> Value {
    Value::Object(
        env.iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect::<Map<_, _>>(),
    )
}

fn path_options(env: &HashMap<String, String>, home: &str, platform: &str) -> Value {
    json!({
        "env": env_json(env),
        "homeDir": home,
        "platform": platform,
        "windowsFolders": windows_folders_json(),
    })
}

fn string_port(value: Value) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| String::from("path helper did not return a string"))
}

pub(crate) fn tokscale_home(
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<String, String> {
    string_port(tokscaleconfig_rs::port::tokscale_home_dir(path_options(
        env, home, platform,
    ))?)
}

fn tokscale_config(
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<String, String> {
    string_port(tokscaleconfig_rs::port::tokscale_config_dir(path_options(
        env, home, platform,
    ))?)
}

fn xdg_data_home(tokscale_home: &str, env: &HashMap<String, String>) -> String {
    nonblank_path(
        env,
        "XDG_DATA_HOME",
        join(tokscale_home, &[".local", "share"]),
    )
}

fn is_dir(path: &str) -> bool {
    std::fs::metadata(path)
        .map(|stat| stat.is_dir())
        .unwrap_or(false)
}

fn is_file(path: &str) -> bool {
    std::fs::metadata(path)
        .map(|stat| stat.is_file())
        .unwrap_or(false)
}

fn realpath_or(path: &str) -> String {
    std::fs::canonicalize(path)
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn simple_host_roots(client: &str, home: &str) -> Result<Vec<(String, String)>, String> {
    let value = clientsourceregistration_rs::port::simple_host_source_roots(
        Value::String(client.into()),
        Value::String(home.into()),
    )?;
    let mut out = Vec::new();
    for pair in value.as_array().into_iter().flatten() {
        let Some(values) = pair.as_array() else {
            continue;
        };
        if values.len() == 2 {
            out.push((
                values[0].as_str().unwrap_or_default().to_string(),
                values[1].as_str().unwrap_or_default().to_string(),
            ));
        }
    }
    Ok(out)
}

fn add_simple(
    by_client: &mut HashMap<String, Vec<SourceRoot>>,
    enabled: &HashSet<String>,
    client: &str,
    home: &str,
) -> Result<(), String> {
    if enabled.contains(client) {
        let roots = simple_host_roots(client, home)?
            .into_iter()
            .map(|(id, dir)| SourceRoot::new(&id, dir))
            .collect();
        by_client.insert(client.into(), roots);
    }
    Ok(())
}

fn tokscale_headless_roots(home: &str, env: &HashMap<String, String>) -> Vec<(String, bool)> {
    if let Some(configured) = nonblank(env, "TOKSCALE_HEADLESS_DIR") {
        return vec![(configured.to_string(), false)];
    }
    vec![
        (join(home, &[".config", "tokscale", "headless"]), true),
        (
            join(
                home,
                &["Library", "Application Support", "tokscale", "headless"],
            ),
            true,
        ),
    ]
}

fn resolve_hermes_home(env: &HashMap<String, String>, home: &str, platform: &str) -> String {
    if let Some(configured) = nonblank(env, "HERMES_HOME") {
        return configured.to_string();
    }
    let dot = join(home, &[".hermes"]);
    if is_file(&join(&dot, &["state.db"])) {
        return dot.clone();
    }
    if platform == "win32" {
        let local = nonblank_path(env, "LOCALAPPDATA", join(home, &["AppData", "Local"]));
        let native = join(&local, &["hermes"]);
        if is_file(&join(&native, &["state.db"])) {
            return native;
        }
    }
    dot
}

fn hermes_profile_dirs(hermes_home: &str) -> Vec<String> {
    let profiles = join(hermes_home, &["profiles"]);
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&profiles) {
        for entry in entries.flatten() {
            if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                continue;
            }
            let dir = entry.path().to_string_lossy().into_owned();
            if is_file(&join(&dir, &["state.db"])) {
                out.push(dir);
            }
        }
    }
    out.sort();
    out
}

fn goose_files(
    home: &str,
    tokscale_home: &str,
    platform: &str,
    env: &HashMap<String, String>,
) -> Vec<String> {
    if let Some(root) = nonblank(env, "GOOSE_PATH_ROOT")
        && Path::new(root).is_absolute()
    {
        return vec![join(root, &["data", "sessions", "sessions.db"])];
    }
    let mut files = Vec::new();
    if platform == "win32" {
        let roaming = nonblank_path(env, "APPDATA", join(home, &["AppData", "Roaming"]));
        files.push(join(
            &roaming,
            &["Block", "goose", "data", "sessions", "sessions.db"],
        ));
        if !env.get("APPDATA").is_some_and(|value| !value.is_empty()) {
            let desktop_home = nonblank_path(env, "HOME", home.to_string());
            files.push(join(
                &desktop_home,
                &[
                    "AppData",
                    "Roaming",
                    "Block",
                    "goose",
                    "data",
                    "sessions",
                    "sessions.db",
                ],
            ));
        }
    }
    files.extend([
        join(
            &xdg_data_home(tokscale_home, env),
            &["goose", "sessions", "sessions.db"],
        ),
        join(
            home,
            &[
                "Library",
                "Application Support",
                "goose",
                "sessions",
                "sessions.db",
            ],
        ),
        join(
            home,
            &[
                "Library",
                "Application Support",
                "Block",
                "goose",
                "sessions",
                "sessions.db",
            ],
        ),
        join(
            home,
            &[
                ".local",
                "share",
                "Block",
                "goose",
                "sessions",
                "sessions.db",
            ],
        ),
    ]);
    let mut seen = HashSet::new();
    files
        .into_iter()
        .filter(|file| seen.insert(file.clone()))
        .collect()
}

fn cursor_cache_dir(env: &HashMap<String, String>, tokscale_home: &str) -> String {
    let config = nonblank(env, "TOKSCALE_CONFIG_DIR")
        .map(str::to_string)
        .unwrap_or_else(|| join(tokscale_home, &[".config", "tokscale"]));
    join(&config, &["cursor-cache"])
}

pub(crate) fn antigravity_cli_data_dir(home: &str, env: &HashMap<String, String>) -> String {
    let gemini_home = nonblank_path(env, "GEMINI_CLI_HOME", join(home, &[".gemini"]));
    join(&gemini_home, &["antigravity-cli", "conversations"])
}

pub(crate) fn discover_antigravity_acp_paths(
    home: &str,
    env: &HashMap<String, String>,
) -> Vec<String> {
    let configured = nonblank(env, "T3CODE_HOME").map(str::to_string);
    let t3_home = configured.unwrap_or_else(|| join(home, &[".t3"]));
    let profiles = join(&t3_home, &["userdata", "providers", "antigravity"]);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(&profiles) {
        let mut names = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        for name in names {
            let dir = join(&profiles, &[&name, "antigravity-acp", "conversations"]);
            if dir.contains(',') || dir.contains('\n') || dir.contains('\r') || !is_dir(&dir) {
                continue;
            }
            if seen.insert(realpath_or(&dir)) {
                out.push(dir);
            }
        }
    }
    out
}

fn kimi_code_sessions_home(home: &str, env: &HashMap<String, String>) -> String {
    let root = nonblank_path(env, "KIMI_CODE_HOME", join(home, &[".kimi-code"]));
    join(&root, &["sessions"])
}

fn kimi_work_sessions_roots(
    home: &str,
    platform: &str,
    env: &HashMap<String, String>,
) -> Vec<String> {
    let suffix = [
        "kimi-desktop",
        "daimon-share",
        "daimon",
        "runtime",
        "kimi-code",
        "home",
        "sessions",
    ];
    if platform == "darwin" {
        return vec![join(
            home,
            &[&["Library", "Application Support"][..], &suffix[..]].concat(),
        )];
    }
    if platform == "win32" {
        let mut roots = vec![join(
            home,
            &[&["AppData", "Roaming"][..], &suffix[..]].concat(),
        )];
        if let Some(appdata) = env.get("APPDATA").filter(|value| !value.is_empty()) {
            let configured = join(appdata, &["kimi-desktop", "daimon-storage.json"]);
            let share = std::fs::read_to_string(configured)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|json| {
                    json.get("shareDir")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .filter(|value| !value.trim().is_empty())
                .map(|share| {
                    join(
                        &share,
                        &["daimon", "runtime", "kimi-code", "home", "sessions"],
                    )
                });
            roots.push(share.unwrap_or_else(|| join(appdata, &suffix)));
        }
        let mut seen = HashSet::new();
        return roots
            .into_iter()
            .filter(|root| seen.insert(root.clone()))
            .collect();
    }
    vec![]
}

pub(crate) struct CopilotExporterWatch {
    pub(crate) dir: String,
    pub(crate) file: String,
    pub(crate) canonical_file: String,
    pub(crate) canonical_parent: String,
}

pub(crate) fn copilot_exporter_watch(
    env: &HashMap<String, String>,
    home: &str,
) -> Option<CopilotExporterWatch> {
    let configured = nonblank(env, "COPILOT_OTEL_FILE_EXPORTER_PATH")?;
    let file = if Path::new(configured).is_absolute() {
        configured.to_string()
    } else {
        std::env::current_dir()
            .ok()?
            .join(configured)
            .to_string_lossy()
            .into_owned()
    };
    let file = normalize_absolute_lexical(&file);
    let dir = dirname(&file);
    if dir.is_empty() || dir == "/" {
        return None;
    }
    let canonical_file = canonical_watch_file_path(&file, std::env::consts::OS);
    let otel_root = normalize_absolute_lexical(&join(home, &[".copilot", "otel"]));
    if canonical_file.starts_with(&format!("{otel_root}/")) {
        return None;
    }
    let canonical_parent = dirname(&canonical_file);
    Some(CopilotExporterWatch {
        dir,
        file,
        canonical_file,
        canonical_parent,
    })
}

fn copilot_exporter(env: &HashMap<String, String>, home: &str) -> Option<(String, String)> {
    copilot_exporter_watch(env, home).map(|exporter| (exporter.dir, exporter.file))
}

fn prime_agent_session_roots(home: &str, env: &HashMap<String, String>) -> Vec<String> {
    let expand = |value: &str| {
        if value == "~" {
            home.to_string()
        } else if let Some(rest) = value.strip_prefix("~/") {
            join(home, &[rest])
        } else {
            value.to_string()
        }
    };
    let with_artifacts = |sessions: String| {
        let artifacts = join(&dirname(&sessions), &["session-artifacts"]);
        vec![sessions, artifacts]
    };
    if let Some(override_dir) = env
        .get("PRIME_AGENT_SESSION_DIR")
        .or_else(|| env.get("PRIME_AGENT_CODING_AGENT_SESSION_DIR"))
        .filter(|value| !value.is_empty())
    {
        return with_artifacts(expand(override_dir));
    }
    let agent_dir = env
        .get("PRIME_AGENT_CODING_AGENT_DIR")
        .filter(|value| !value.is_empty())
        .map(|value| expand(value))
        .unwrap_or_else(|| join(home, &[".prime", "agent"]));
    let cwd = std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::from("."));
    let mut session_dir: Option<Option<String>> = None;
    for file in [
        join(&agent_dir, &["settings.json"]),
        join(&cwd, &[".prime", "agent", "settings.json"]),
    ] {
        if let Ok(text) = std::fs::read_to_string(file)
            && let Ok(settings) = serde_json::from_str::<Value>(&text)
        {
            if settings.get("sessionDir").is_some_and(Value::is_null) {
                session_dir = Some(None);
            } else if let Some(value) = settings.get("sessionDir").and_then(Value::as_str) {
                session_dir = Some(Some(value.to_string()));
            }
        }
    }
    match session_dir {
        Some(None) => with_artifacts(join(&agent_dir, &["sessions"])),
        Some(Some(value)) if value.is_empty() => {
            vec![cwd.clone(), join(&cwd, &["session-artifacts"])]
        }
        Some(Some(value)) => with_artifacts(expand(&value)),
        None => with_artifacts(join(&agent_dir, &["sessions"])),
    }
}

fn mcode_session_dirs(home: &str, env: &HashMap<String, String>) -> Vec<String> {
    for key in ["MINIMAX_DATA_DIR", "MAVIS_DATA_DIR"] {
        if let Some(value) = nonblank(env, key) {
            return vec![join(value, &["v2", "sessions"])];
        }
    }
    let mut names = vec![String::from(".minimax"), String::from(".mavis")];
    if let Ok(entries) = std::fs::read_dir(home) {
        let mut profiles = entries
            .flatten()
            .filter(|entry| {
                entry
                    .file_type()
                    .map(|kind| kind.is_dir() || kind.is_symlink())
                    .unwrap_or(false)
            })
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| {
                [".minimax", ".mavis"].iter().any(|base| {
                    name.starts_with(&format!("{base}-")) && name.len() > base.len() + 1
                })
            })
            .collect::<Vec<_>>();
        profiles.sort();
        names.extend(profiles);
    }
    let mut seen = HashSet::new();
    names
        .into_iter()
        .map(|name| join(home, &[&name]))
        .filter(|dir| seen.insert(realpath_or(dir)))
        .map(|dir| join(&dir, &["v2", "sessions"]))
        .collect()
}

#[derive(Clone, PartialEq, Eq)]
enum SenpiTaskState {
    NoBlock,
    NonAbsolute,
    Absolute(String),
}

fn strip_jsonc(text: &str) -> String {
    fn scan(input: &[u8], strip_comments: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len());
        let mut i = 0;
        let mut string = false;
        let mut escaped = false;
        while i < input.len() {
            let b = input[i];
            if string {
                out.push(b);
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    string = false;
                }
                i += 1;
                continue;
            }
            if b == b'"' {
                string = true;
                out.push(b);
                i += 1;
                continue;
            }
            if strip_comments && b == b'/' && input.get(i + 1) == Some(&b'/') {
                while i < input.len() && input[i] != b'\n' && input[i] != b'\r' {
                    i += 1;
                }
                continue;
            }
            if strip_comments && b == b'/' && input.get(i + 1) == Some(&b'*') {
                i += 2;
                while i + 1 < input.len() && !(input[i] == b'*' && input[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(input.len());
                continue;
            }
            if !strip_comments && b == b',' {
                let mut next = i + 1;
                while next < input.len() && input[next].is_ascii_whitespace() {
                    next += 1;
                }
                if matches!(input.get(next), Some(b'}') | Some(b']')) {
                    i += 1;
                    continue;
                }
            }
            out.push(b);
            i += 1;
        }
        out
    }
    let without_comments = scan(text.as_bytes(), true);
    let without_commas = scan(&without_comments, false);
    String::from_utf8_lossy(&without_commas).into_owned()
}

fn read_senpi_task_state(project: &str) -> SenpiTaskState {
    for name in ["omo.jsonc", "omo.json"] {
        let file = join(project, &[".omo", name]);
        let Ok(meta) = std::fs::metadata(&file) else {
            continue;
        };
        if meta.len() > 256 * 1024 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Ok(config) = serde_json::from_str::<Value>(&strip_jsonc(&text)) else {
            continue;
        };
        if !config
            .as_object()
            .is_some_and(|object| object.contains_key("task"))
        {
            return SenpiTaskState::NoBlock;
        }
        return config
            .get("task")
            .and_then(|task| task.get("state_dir"))
            .and_then(Value::as_str)
            .filter(|dir| Path::new(dir).is_absolute())
            .map(|dir| SenpiTaskState::Absolute(dir.to_string()))
            .unwrap_or(SenpiTaskState::NonAbsolute);
    }
    SenpiTaskState::NoBlock
}

fn senpi_project_cwds(sessions: &str) -> HashSet<String> {
    let mut projects = HashSet::new();
    let Ok(entries) = std::fs::read_dir(sessions) else {
        return projects;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let kind = entry.file_type().ok();
        let is_dir_entry = kind.is_some_and(|kind| kind.is_dir())
            || (kind.is_some_and(|kind| kind.is_symlink()) && dir.is_dir());
        if !is_dir_entry {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&dir) else {
            continue;
        };
        for file in files.flatten() {
            if !file.file_name().to_string_lossy().ends_with(".jsonl") {
                continue;
            }
            let kind = file.file_type().ok();
            if !kind.is_some_and(|kind| kind.is_file() || kind.is_symlink()) {
                continue;
            }
            let path = file.path();
            if !std::fs::metadata(&path)
                .map(|meta| meta.is_file())
                .unwrap_or(false)
            {
                continue;
            }
            use std::io::Read;
            let mut bytes = vec![0; 8192];
            let count = std::fs::File::open(&path)
                .and_then(|mut file| file.read(&mut bytes))
                .unwrap_or(0);
            let end = bytes[..count]
                .iter()
                .position(|byte| *byte == b'\n')
                .unwrap_or(count);
            let Ok(header) = serde_json::from_slice::<Value>(&bytes[..end]) else {
                continue;
            };
            if header.get("type").and_then(Value::as_str) != Some("session") {
                continue;
            }
            if let Some(cwd) = header
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|cwd| Path::new(cwd).is_absolute())
            {
                projects.insert(cwd.to_string());
            }
        }
    }
    projects
}

struct SenpiTopology {
    roots: Vec<SourceRoot>,
    config_files: Vec<String>,
}

fn senpi_topology(home: &str, env: &HashMap<String, String>) -> SenpiTopology {
    let sessions = nonblank(env, "SENPI_CODING_AGENT_DIR")
        .map(|dir| join(dir, &["sessions"]))
        .unwrap_or_else(|| join(home, &[".senpi", "agent", "sessions"]));
    let omo_sessions = join(home, &[".omo", "agent", "sessions"]);
    let mut roots = vec![
        SourceRoot::new("senpi-sessions", sessions.clone()),
        SourceRoot::new("senpi-omo-sessions", omo_sessions.clone()),
        SourceRoot::new("senpi-omo-memory", join(home, &[".omo", "memory"])),
    ];
    let extra = nonblank(env, "SENPI_CODING_AGENT_SESSION_DIR").map(str::to_string);
    let mut projects = HashSet::from([home.to_string()]);
    if let Ok(cwd) = std::env::current_dir() {
        projects.insert(cwd.to_string_lossy().into_owned());
    }
    let mut scan_dirs = HashSet::from([sessions, omo_sessions]);
    if let Some(extra) = &extra {
        scan_dirs.insert(extra.clone());
    }
    for dir in scan_dirs {
        projects.extend(senpi_project_cwds(&dir));
    }
    let user_state = read_senpi_task_state(home);
    let mut task_dirs = HashSet::new();
    let mut config_files = Vec::new();
    let mut sorted_projects = projects.into_iter().collect::<Vec<_>>();
    sorted_projects.sort();
    for project in sorted_projects {
        let state = read_senpi_task_state(&project);
        let effective = if state == SenpiTaskState::NoBlock {
            &user_state
        } else {
            &state
        };
        let dir = match effective {
            SenpiTaskState::Absolute(dir) => join(dir, &["children"]),
            SenpiTaskState::NoBlock | SenpiTaskState::NonAbsolute => {
                join(&project, &[".omo", "senpi-task", "children"])
            }
        };
        task_dirs.insert(dir);
        for name in ["omo.jsonc", "omo.json"] {
            config_files.push(join(&project, &[".omo", name]));
        }
    }
    let home_projects = join(home, &[".omo", "agent", "projects"]);
    if let Ok(entries) = std::fs::read_dir(&home_projects) {
        for entry in entries.flatten() {
            let children = entry.path().join("senpi-task").join("children");
            if children.is_dir() {
                task_dirs.insert(children.to_string_lossy().into_owned());
            }
        }
    }
    let mut sorted_task_dirs = task_dirs.into_iter().collect::<Vec<_>>();
    sorted_task_dirs.sort();
    roots.extend(
        sorted_task_dirs
            .into_iter()
            .map(|dir| SourceRoot::new("senpi-task-children", dir)),
    );
    if let Some(extra) = extra {
        roots.push(SourceRoot::new("senpi-sessions", extra));
    }
    SenpiTopology {
        roots,
        config_files,
    }
}

fn senpi_roots(home: &str, env: &HashMap<String, String>) -> Vec<SourceRoot> {
    senpi_topology(home, env).roots
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SenpiWatchTarget {
    pub(crate) path: String,
    pub(crate) recursive: bool,
    pub(crate) project_children: bool,
}

fn existing_ancestor(path: &str) -> String {
    let mut current = path.to_string();
    while !is_dir(&current) {
        let parent = dirname(&current);
        if parent.is_empty() || parent == current {
            break;
        }
        current = parent;
    }
    current
}

pub(crate) fn senpi_watch_targets(
    home: &str,
    env: &HashMap<String, String>,
) -> Vec<SenpiWatchTarget> {
    let topology = senpi_topology(home, env);
    let mut targets = topology
        .roots
        .iter()
        .map(|root| SenpiWatchTarget {
            path: root.dir.clone(),
            recursive: true,
            project_children: false,
        })
        .collect::<Vec<_>>();
    targets.extend(topology.config_files.iter().map(|file| SenpiWatchTarget {
        path: file.clone(),
        recursive: false,
        project_children: false,
    }));
    targets.push(SenpiWatchTarget {
        path: join(home, &[".omo", "agent", "projects"]),
        recursive: false,
        project_children: true,
    });
    targets
}

fn senpi_watch_dirs(home: &str, env: &HashMap<String, String>) -> Vec<String> {
    let mut dirs = Vec::new();
    for target in senpi_watch_targets(home, env) {
        let start = if target.recursive {
            target.path.clone()
        } else {
            dirname(&target.path)
        };
        let dir = existing_ancestor(&start);
        let parent = dirname(&dir);
        if is_dir(&dir) && dir != home && parent != dir && !dir.is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn senpi_watch_target_paths(home: &str, env: &HashMap<String, String>) -> Vec<String> {
    senpi_watch_targets(home, env)
        .into_iter()
        .map(|target| target.path)
        .collect()
}

fn qoder_projects_dir(ts_home: &str, env: &HashMap<String, String>) -> String {
    join(
        &nonblank_path(env, "QODER_CONFIG_DIR", join(ts_home, &[".qoder"])),
        &["projects"],
    )
}

fn qodercn_projects_dir(ts_home: &str, env: &HashMap<String, String>) -> String {
    if let Some(path) = nonblank(env, "TOKEN_MONITOR_QODER_CN_PROJECTS_PATH") {
        path.to_string()
    } else if let Some(config) = nonblank(env, "QODERCN_CONFIG_DIR") {
        join(config, &["projects"])
    } else {
        join(ts_home, &[".qoder-cn", "projects"])
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CatpawWindowsFolders {
    pub profile: Option<String>,
    pub roaming: Option<String>,
}

#[cfg(target_os = "windows")]
fn native_windows_folders() -> CatpawWindowsFolders {
    // JS `nativeWindowsFolders` memoizes the FFI read process-wide; the known
    // folder set cannot change within a process.
    static CACHE: std::sync::OnceLock<CatpawWindowsFolders> = std::sync::OnceLock::new();
    CACHE.get_or_init(read_native_windows_folders).clone()
}

#[cfg(target_os = "windows")]
fn read_native_windows_folders() -> CatpawWindowsFolders {
    type VoidPtr = *mut core::ffi::c_void;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const u8,
            flags: u32,
            token: VoidPtr,
            out: *mut *mut u16,
        ) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(pointer: VoidPtr);
        fn CoInitializeEx(reserved: VoidPtr, coinit: u32) -> i32;
        fn CoUninitialize();
    }

    fn folder(guid: &[u8; 16]) -> Option<String> {
        // The GUID bytes are already in the little-endian in-memory layout that
        // SHGetKnownFolderPath expects (the same layout the JS koffi caller passes).
        let mut pointer: *mut u16 = std::ptr::null_mut();
        let result =
            unsafe { SHGetKnownFolderPath(guid.as_ptr(), 0, std::ptr::null_mut(), &mut pointer) };
        let decoded = if result == 0 && !pointer.is_null() {
            let mut length = 0usize;
            // SAFETY: a successful call returns a null-terminated UTF-16 string.
            while unsafe { *pointer.add(length) } != 0 {
                length += 1;
            }
            // SAFETY: `length` bytes were just bounded by the terminator walk.
            let text =
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(pointer, length) });
            (!text.is_empty()).then_some(text)
        } else {
            None
        };
        if !pointer.is_null() {
            // SAFETY: successful and failed outputs that are non-null are owned
            // shell allocations and must be released with CoTaskMemFree.
            unsafe { CoTaskMemFree(pointer.cast()) };
        }
        decoded
    }

    let initialized = unsafe { CoInitializeEx(std::ptr::null_mut(), 2) };
    let folders = CatpawWindowsFolders {
        profile: folder(&[
            0x8f, 0x85, 0x6c, 0x5e, 0x22, 0x0e, 0x60, 0x47, 0x9a, 0xfe, 0xea, 0x33, 0x17, 0xb6,
            0x71, 0x73,
        ]),
        roaming: folder(&[
            0xdb, 0x85, 0xb6, 0x3e, 0xf9, 0x65, 0xf6, 0x4c, 0xa0, 0x3a, 0xe3, 0xef, 0x65, 0x72,
            0x9f, 0x3d,
        ]),
    };
    if initialized >= 0 {
        unsafe { CoUninitialize() };
    }
    folders
}

#[cfg(not(target_os = "windows"))]
fn native_windows_folders() -> CatpawWindowsFolders {
    CatpawWindowsFolders::default()
}

/// `windowsFolders` option value for the tokscaleconfig-rs port: on win32 the
/// native known-folder read, everywhere else the empty object JS
/// `nativeWindowsFolders` returns for a non-win32 `process.platform`.
pub(crate) fn windows_folders_json() -> Value {
    let folders = native_windows_folders();
    let mut object = Map::new();
    if let Some(profile) = folders.profile.filter(|value| !value.is_empty()) {
        object.insert(String::from("profile"), Value::String(profile));
    }
    if let Some(roaming) = folders.roaming.filter(|value| !value.is_empty()) {
        object.insert(String::from("roaming"), Value::String(roaming));
    }
    Value::Object(object)
}

fn process_home_dir(platform: &str) -> String {
    let non_empty = |key: &str| std::env::var(key).ok().filter(|value| !value.is_empty());
    if platform == "win32" {
        if let Some(value) = non_empty("USERPROFILE").or_else(|| non_empty("HOME")) {
            return value;
        }
        match (non_empty("HOMEDRIVE"), non_empty("HOMEPATH")) {
            (Some(drive), Some(path)) => format!("{drive}{path}"),
            _ => String::new(),
        }
    } else {
        non_empty("HOME").unwrap_or_default()
    }
}

fn windows_native_absolute_path(value: &str) -> bool {
    let raw = jssemantics::js_trim(value);
    let bytes = raw.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
    {
        return true;
    }
    if bytes.len() < 5 || !matches!(bytes[0], b'/' | b'\\') || !matches!(bytes[1], b'/' | b'\\') {
        return false;
    }
    let mut index = 2;
    let server_start = index;
    while index < bytes.len() && !matches!(bytes[index], b'/' | b'\\') {
        index += 1;
    }
    if index == server_start || index == bytes.len() {
        return false;
    }
    index += 1;
    let share_start = index;
    while index < bytes.len() && !matches!(bytes[index], b'/' | b'\\') {
        index += 1;
    }
    index > share_start
}

fn catpaw_home(env: &HashMap<String, String>, requested_home: &str, platform: &str) -> String {
    if platform == "win32"
        && env
            .get("HOME")
            .is_some_and(|value| windows_native_absolute_path(value))
    {
        return jssemantics::js_trim(env.get("HOME").expect("checked")).to_string();
    }
    requested_home.to_string()
}

fn win32_root_len(value: &str) -> usize {
    let bytes = value.as_bytes();
    let len = bytes.len();
    let separator = |byte: u8| matches!(byte, b'/' | b'\\');
    if len == 1 {
        return usize::from(separator(bytes[0]));
    }
    if len >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return if len >= 3 && separator(bytes[2]) {
            3
        } else {
            2
        };
    }
    if len < 2 || !separator(bytes[0]) {
        return 0;
    }
    let mut root_end = 1;
    if separator(bytes[1]) {
        let mut index = 2;
        let mut last = index;
        while index < len && !separator(bytes[index]) {
            index += 1;
        }
        if index < len && index != last {
            last = index;
            while index < len && separator(bytes[index]) {
                index += 1;
            }
            if index < len && index != last {
                last = index;
                while index < len && !separator(bytes[index]) {
                    index += 1;
                }
                if index == len {
                    root_end = index;
                } else if index != last {
                    root_end = index + 1;
                }
            }
        }
    }
    root_end
}

fn windows_components_key(value: &str) -> Vec<String> {
    let root_len = win32_root_len(value);
    let root = &value[..root_len];
    let mut prefix = root.replace('/', "\\");
    if prefix.len() >= 2
        && prefix.as_bytes()[0].is_ascii_alphabetic()
        && prefix.as_bytes()[1] == b':'
    {
        prefix.replace_range(..1, &prefix[..1].to_ascii_uppercase());
    }
    let parts = value[root_len..]
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .map(str::to_string);
    std::iter::once(prefix).chain(parts).collect()
}

fn same_windows_directory(a: &str, b: &str) -> bool {
    let real = |value: &str| {
        std::fs::canonicalize(value)
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
    };
    match (real(a), real(b)) {
        (Some(a), Some(b)) => a == b,
        _ => windows_components_key(a) == windows_components_key(b),
    }
}

fn normalize_posix_joined(path: &str) -> String {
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
                    parts.push(part);
                }
            }
            _ => parts.push(part),
        }
    }
    let mut out = String::new();
    if absolute {
        out.push('/');
    }
    out.push_str(&parts.join("/"));
    if out.is_empty() {
        out.push('.');
    }
    if trailing && out != "/" && !out.ends_with('/') {
        out.push('/');
    }
    out
}

fn normalize_win32_joined(path: &str) -> String {
    if path.is_empty() {
        return String::from(".");
    }
    let separator = |byte: u8| matches!(byte, b'/' | b'\\');
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 1 {
        return if separator(bytes[0]) {
            String::from("\\")
        } else {
            path.to_string()
        };
    }

    let mut root_end = 0usize;
    let mut device: Option<String> = None;
    let mut absolute = false;
    if separator(bytes[0]) {
        absolute = true;
        if len > 1 && separator(bytes[1]) {
            let mut index = 2;
            let mut last = index;
            while index < len && !separator(bytes[index]) {
                index += 1;
            }
            if index < len && index != last {
                let first_part = &path[2..index];
                last = index;
                while index < len && separator(bytes[index]) {
                    index += 1;
                }
                if index < len && index != last {
                    last = index;
                    while index < len && !separator(bytes[index]) {
                        index += 1;
                    }
                    if index == len {
                        return format!("\\\\{first_part}\\{}\\", &path[last..index]);
                    }
                    if index != last {
                        device = Some(format!("\\\\{first_part}\\{}", &path[last..index]));
                        root_end = index;
                    }
                }
            }
        } else {
            root_end = 1;
        }
    } else if len >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        device = Some(path[..2].to_string());
        root_end = 2;
        if len > 2 && separator(bytes[2]) {
            absolute = true;
            root_end = 3;
        }
    }

    let mut parts: Vec<&str> = Vec::new();
    for part in path[root_end..].split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push(part);
                }
            }
            _ => parts.push(part),
        }
    }
    let mut tail = parts.join("\\");
    if tail.is_empty() && !absolute {
        tail.push('.');
    }
    if !tail.is_empty() && separator(bytes[len - 1]) && !tail.ends_with('\\') {
        tail.push('\\');
    }
    if let Some(device) = device {
        if absolute {
            format!("{device}\\{tail}")
        } else {
            format!("{device}{tail}")
        }
    } else if absolute {
        format!("\\{tail}")
    } else {
        tail
    }
}

fn catpaw_path_join(base: &str, parts: &[&str], platform: &str) -> String {
    let mut values = vec![base];
    values.extend(parts.iter().copied());
    let values = values
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if values.is_empty() {
        return String::from(".");
    }
    if platform == "win32" {
        normalize_win32_joined(&values.join("\\"))
    } else {
        normalize_posix_joined(&values.join("/"))
    }
}

fn catpaw_database_file_name(name: &str) -> bool {
    let Some(scope) = name
        .strip_prefix("catpaw-memory-")
        .and_then(|rest| rest.strip_suffix(".db"))
    else {
        return false;
    };
    !scope.is_empty()
        && scope != "anon"
        && scope
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(crate) fn catpaw_data_sources_with_options(
    home_dir: &str,
    platform: &str,
    env: &HashMap<String, String>,
    use_env_roots: bool,
    windows_folders: Option<CatpawWindowsFolders>,
) -> (Vec<String>, Vec<String>) {
    if platform != "darwin" && platform != "win32" {
        return (vec![], vec![]);
    }
    let native = if platform == "win32" && use_env_roots {
        windows_folders.unwrap_or_else(native_windows_folders)
    } else {
        CatpawWindowsFolders::default()
    };
    let profile = native
        .profile
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| process_home_dir(platform));
    let requested_home = if home_dir.is_empty() {
        profile.clone()
    } else {
        home_dir.to_string()
    };
    let home = if use_env_roots {
        catpaw_home(env, &requested_home, platform)
    } else {
        requested_home
    };
    let roaming = if use_env_roots
        && same_windows_directory(&home, &profile)
        && native
            .roaming
            .as_deref()
            .is_some_and(|value| !value.is_empty())
    {
        native.roaming.expect("checked")
    } else {
        catpaw_path_join(&home, &["AppData", "Roaming"], platform)
    };
    let support = if platform == "darwin" {
        catpaw_path_join(&home, &["Library", "Application Support"], platform)
    } else {
        roaming
    };
    let roots = vec![
        catpaw_path_join(&support, &["catpaw-moon"], platform),
        catpaw_path_join(&support, &["catpaw-overseas"], platform),
    ];
    let mut db_paths = Vec::new();
    for root in &roots {
        if let Ok(entries) = std::fs::read_dir(root) {
            db_paths.extend(
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| catpaw_database_file_name(name))
                    .map(|name| catpaw_path_join(root, &[&name], platform)),
            );
        }
    }
    db_paths.sort_by(|a, b| jssemantics::utf16_cmp(a, b));
    (roots, db_paths)
}

fn catpaw_sources(
    home: &str,
    platform: &str,
    env: &HashMap<String, String>,
) -> (Vec<String>, Vec<String>) {
    catpaw_data_sources_with_options(home, platform, env, true, None)
}

pub(crate) fn scan_source_fingerprint(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<String, String> {
    let enabled = crate::watchdelta::normalize_clients(clients_csv)?
        .into_iter()
        .collect::<HashSet<_>>();
    let mut out = String::new();
    let needs_tokscale_home =
        enabled.contains("catpaw") || enabled.contains("qoder") || enabled.contains("qodercn");
    let ts_home = if needs_tokscale_home {
        Some(tokscale_home(env, home, platform)?)
    } else {
        None
    };
    if enabled.contains("qodercn") {
        out.push_str(&format!(
            "|qodercnProjects:{}",
            qodercn_projects_dir(ts_home.as_deref().unwrap_or_default(), env)
        ));
    }
    if enabled.contains("qoder") {
        out.push_str(&format!(
            "|qoder:{}",
            qoder_projects_dir(ts_home.as_deref().unwrap_or_default(), env)
        ));
    }
    if enabled.contains("catpaw") {
        let (roots, db_paths) = catpaw_sources(home, platform, env);
        out.push_str("|catpaw:");
        out.push_str(
            &serde_json::to_string(&serde_json::json!({
                "roots": roots,
                "dbPaths": db_paths,
            }))
            .map_err(|error| error.to_string())?,
        );
    }
    if enabled.contains("antigravity") {
        let acp_paths = discover_antigravity_acp_paths(home, env);
        if !acp_paths.is_empty() {
            out.push_str("|antigravityAcp:");
            out.push_str(&serde_json::to_string(&acp_paths).map_err(|error| error.to_string())?);
        }
    }
    Ok(out)
}

fn port_string_array(value: Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect()
}

fn add_root(
    by_client: &mut HashMap<String, Vec<SourceRoot>>,
    enabled: &HashSet<String>,
    client: &str,
    roots: Vec<SourceRoot>,
) {
    if enabled.contains(client) {
        by_client.insert(client.to_string(), roots);
    }
}

/// Client source roots, including filesystem-enumerated provider roots. Watch
/// target derivation is separate; this table is the stat-only probing basis.
pub fn client_source_roots(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<HashMap<String, Vec<SourceRoot>>, String> {
    let enabled: HashSet<String> = clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .filter(|client| !client.is_empty())
        .collect();
    let mut by_client: HashMap<String, Vec<SourceRoot>> = HashMap::new();
    let ts_home = tokscale_home(env, home, platform)?;
    let xdg_home = xdg_data_home(&ts_home, env);

    if enabled.contains("claude") {
        let roots_value = claudepaths_rs::port::claude_session_roots(
            json!({"env": env_json(env), "homeDir": home}),
        )?;
        let mut roots = vec![
            SourceRoot::new(
                "claude-projects",
                roots_value
                    .get("projects")
                    .and_then(Value::as_str)
                    .unwrap_or(&join(home, &[".claude", "projects"]))
                    .to_string(),
            ),
            SourceRoot::new(
                "claude-transcripts",
                roots_value
                    .get("transcripts")
                    .and_then(Value::as_str)
                    .unwrap_or(&join(home, &[".claude", "transcripts"]))
                    .to_string(),
            ),
        ];
        for (id, dir) in simple_host_roots("claude", &ts_home)? {
            roots.push(SourceRoot::new(&id, dir).optional(true));
        }
        add_root(&mut by_client, &enabled, "claude", roots);
    }

    if enabled.contains("codex") {
        let codex_home = nonblank_path(env, "CODEX_HOME", join(home, &[".codex"]));
        let mut roots = vec![
            SourceRoot::new("codex-sessions", join(&codex_home, &["sessions"])),
            SourceRoot::new("codex-sessions", join(&codex_home, &["archived_sessions"])),
        ];
        for (dir, optional) in tokscale_headless_roots(home, env) {
            roots
                .push(SourceRoot::new("codex-sessions", join(&dir, &["codex"])).optional(optional));
        }
        add_root(&mut by_client, &enabled, "codex", roots);
    }

    if enabled.contains("hermes") {
        let hermes_home = resolve_hermes_home(env, home, platform);
        let mut roots = vec![SourceRoot::new("hermes-home", hermes_home.clone())];
        roots.extend(
            hermes_profile_dirs(&hermes_home)
                .into_iter()
                .map(|dir| SourceRoot::new("hermes-profile", dir)),
        );
        add_root(&mut by_client, &enabled, "hermes", roots);
    }

    add_root(
        &mut by_client,
        &enabled,
        "jcode",
        vec![SourceRoot::new(
            "jcode-sessions",
            join(
                &nonblank_path(env, "JCODE_HOME", join(&ts_home, &[".jcode"])),
                &["sessions"],
            ),
        )],
    );
    if enabled.contains("prime-agent") {
        let roots = prime_agent_session_roots(&ts_home, env);
        add_root(
            &mut by_client,
            &enabled,
            "prime-agent",
            vec![
                SourceRoot::new(
                    "prime-agent-sessions",
                    roots.first().cloned().unwrap_or_default(),
                ),
                SourceRoot::new(
                    "prime-agent-artifacts",
                    roots.get(1).cloned().unwrap_or_default(),
                ),
            ],
        );
    }
    add_simple(&mut by_client, &enabled, "junie", &ts_home)?;
    add_simple(&mut by_client, &enabled, "opencodereview", &ts_home)?;
    if enabled.contains("goose") {
        add_root(
            &mut by_client,
            &enabled,
            "goose",
            goose_files(home, &ts_home, platform, env)
                .into_iter()
                .map(|file| SourceRoot::file("goose-db", dirname(&file), file))
                .collect(),
        );
    }
    add_root(
        &mut by_client,
        &enabled,
        "mistral",
        vec![SourceRoot::new(
            "mistral-sessions",
            join(
                &nonblank_path(env, "VIBE_HOME", join(&ts_home, &[".vibe"])),
                &["logs", "session"],
            ),
        )],
    );
    add_root(
        &mut by_client,
        &enabled,
        "opencode",
        vec![SourceRoot::new(
            "opencode-data",
            join(&xdg_home, &["opencode"]),
        )],
    );
    add_root(
        &mut by_client,
        &enabled,
        "openclaw",
        vec![SourceRoot::new(
            "openclaw-agents",
            join(home, &[".openclaw", "agents"]),
        )],
    );
    add_root(
        &mut by_client,
        &enabled,
        "amp",
        vec![
            SourceRoot::new("amp-threads", join(&xdg_home, &["amp", "threads"])),
            SourceRoot::new(
                "amp-threads",
                join(
                    &tokscale_config(env, home, platform)?,
                    &["amp-cache", "threads"],
                ),
            )
            .optional(true),
        ],
    );
    add_simple(&mut by_client, &enabled, "droid", home)?;
    add_root(
        &mut by_client,
        &enabled,
        "cursor",
        vec![SourceRoot::new(
            "tokscale-cursor-cache",
            cursor_cache_dir(env, &ts_home),
        )],
    );
    let ts_config = tokscale_config(env, home, platform)?;
    if enabled.contains("antigravity") {
        let mut roots = vec![
            SourceRoot::new(
                "tokscale-antigravity-cache",
                join(&ts_config, &["antigravity-cache"]),
            ),
            SourceRoot::new(
                "antigravity-extension-data",
                join(home, &[".gemini", "antigravity", "conversations"]),
            ),
        ];
        roots.extend(
            discover_antigravity_acp_paths(home, env)
                .into_iter()
                .map(|dir| SourceRoot::new("t3-antigravity-acp", dir).optional(true)),
        );
        add_root(&mut by_client, &enabled, "antigravity", roots);
    }
    add_root(
        &mut by_client,
        &enabled,
        "gemini",
        vec![SourceRoot::new(
            "gemini-sessions",
            join(
                &nonblank_path(env, "GEMINI_CLI_HOME", join(&ts_home, &[".gemini"])),
                &["tmp"],
            ),
        )],
    );
    if enabled.contains("kimi") {
        let mut roots = vec![
            SourceRoot::new("kimi-sessions", join(home, &[".kimi", "sessions"])),
            SourceRoot::new("kimi-code-sessions", kimi_code_sessions_home(home, env)),
        ];
        roots.extend(
            kimi_work_sessions_roots(home, platform, env)
                .into_iter()
                .map(|dir| SourceRoot::new("kimi-code-sessions", dir).optional(true)),
        );
        add_root(&mut by_client, &enabled, "kimi", roots);
    }
    add_simple(&mut by_client, &enabled, "qwen", home)?;
    if enabled.contains("grok") {
        let grok_home = nonblank_path(env, "GROK_HOME", join(home, &[".grok"]));
        add_root(
            &mut by_client,
            &enabled,
            "grok",
            vec![
                SourceRoot::new("grok-sessions", join(&grok_home, &["sessions"])),
                SourceRoot::file(
                    "grok-unified-log",
                    join(&grok_home, &["logs"]),
                    join(&grok_home, &["logs", "unified.jsonl"]),
                ),
            ],
        );
    }
    if enabled.contains("copilot") {
        let suffix = ["Code", "User", "workspaceStorage"];
        let mut workspace_roots = vec![
            join(
                home,
                &[&["Library", "Application Support"][..], &suffix[..]].concat(),
            ),
            join(home, &[&[".config"][..], &suffix[..]].concat()),
            join(home, &[&["AppData", "Roaming"][..], &suffix[..]].concat()),
        ];
        if platform == "win32" {
            let appdata = nonblank_path(env, "APPDATA", join(home, &["AppData", "Roaming"]));
            workspace_roots.insert(2, join(&appdata, &suffix));
        }
        workspace_roots.dedup();
        let copilot_home = join(home, &[".copilot"]);
        let mut roots = vec![
            SourceRoot::new("copilot-otel", join(&copilot_home, &["otel"])),
            SourceRoot::new(
                "copilot-session-state",
                join(&copilot_home, &["session-state"]),
            ),
            SourceRoot::file(
                "copilot-data",
                copilot_home.clone(),
                join(&copilot_home, &["data.db"]),
            ),
            SourceRoot::file(
                "copilot-session-store",
                copilot_home.clone(),
                join(&copilot_home, &["session-store.db"]),
            ),
        ];
        for dir in &workspace_roots {
            roots.push(SourceRoot::new("vscode-workspace-storage", dir.clone()));
        }
        for dir in &workspace_roots {
            roots.push(SourceRoot::new(
                "vscode-empty-window-sessions",
                join(&dirname(dir), &["globalStorage", "emptyWindowChatSessions"]),
            ));
        }
        if let Some((dir, file)) = copilot_exporter(env, home) {
            roots.push(SourceRoot::file("copilot-otel-exporter", dir, file));
        }
        add_root(&mut by_client, &enabled, "copilot", roots);
    }
    add_simple(&mut by_client, &enabled, "pi", home)?;
    add_simple(&mut by_client, &enabled, "omp", home)?;
    if enabled.contains("senpi") {
        add_root(
            &mut by_client,
            &enabled,
            "senpi",
            senpi_roots(&ts_home, env),
        );
    }
    add_root(
        &mut by_client,
        &enabled,
        "zed",
        vec![
            SourceRoot::new("zed-threads", join(&xdg_home, &["zed", "threads"])),
            SourceRoot::new(
                "zed-threads",
                join(home, &["Library", "Application Support", "Zed", "threads"]),
            ),
            SourceRoot::new(
                "zed-threads",
                join(
                    &nonblank_path(env, "LOCALAPPDATA", join(home, &["AppData", "Local"])),
                    &["Zed", "threads"],
                ),
            ),
        ],
    );
    if enabled.contains("kilo") {
        let suffix = [
            "Code",
            "User",
            "globalStorage",
            "kilocode.kilo-code",
            "tasks",
        ];
        let mut roots = vec![
            SourceRoot::file(
                "kilo-db",
                join(&xdg_home, &["kilo"]),
                join(&xdg_home, &["kilo", "kilo.db"]),
            ),
            SourceRoot::new(
                "kilocode-tasks",
                join(&ts_home, &[&[".config"][..], &suffix[..]].concat()),
            ),
            SourceRoot::new(
                "kilocode-tasks",
                join(
                    &ts_home,
                    &[
                        ".vscode-server",
                        "data",
                        "User",
                        "globalStorage",
                        "kilocode.kilo-code",
                        "tasks",
                    ],
                ),
            ),
            SourceRoot::new(
                "kilocode-tasks",
                join(
                    &ts_home,
                    &[&["Library", "Application Support"][..], &suffix[..]].concat(),
                ),
            ),
            SourceRoot::new(
                "kilocode-tasks",
                join(
                    &ts_home,
                    &[&["AppData", "Roaming"][..], &suffix[..]].concat(),
                ),
            ),
        ];
        if platform == "win32" && env.contains_key("APPDATA") {
            roots.push(SourceRoot::new(
                "kilocode-tasks",
                join(env.get("APPDATA").unwrap(), &suffix),
            ));
        }
        add_root(&mut by_client, &enabled, "kilo", roots);
    }
    add_simple(&mut by_client, &enabled, "commandcode", home)?;
    add_root(
        &mut by_client,
        &enabled,
        "mimo",
        vec![
            SourceRoot::new("mimocode-data", join(&xdg_home, &["mimocode"])),
            SourceRoot::new(
                "mimocode-orca-data",
                join(
                    home,
                    &[
                        "Library",
                        "Application Support",
                        "orca",
                        "mimocode-hooks",
                        "shared",
                        "data",
                    ],
                ),
            ),
        ],
    );
    add_root(
        &mut by_client,
        &enabled,
        "muse",
        vec![SourceRoot::new(
            "muse-sessions",
            join(&xdg_home, &["muse", "sessions"]),
        )],
    );
    if enabled.contains("zcode") {
        let db_dir = join(home, &[".zcode", "cli", "db"]);
        add_root(
            &mut by_client,
            &enabled,
            "zcode",
            vec![
                SourceRoot::new("zcode-projects", join(home, &[".zcode", "projects"])),
                SourceRoot::file(
                    "zcode-cli-db",
                    db_dir.clone(),
                    join(&db_dir, &["db.sqlite"]),
                ),
            ],
        );
    }
    if enabled.contains("codebuddy") {
        let mut ext_roots = vec![join(
            home,
            &["AppData", "Local", "CodeBuddyExtension", "Logs"],
        )];
        let native = if platform == "win32" {
            join(
                &nonblank_path(env, "LOCALAPPDATA", join(home, &["AppData", "Local"])),
                &["CodeBuddyExtension", "Logs"],
            )
        } else if platform == "darwin" {
            join(
                home,
                &[
                    "Library",
                    "Application Support",
                    "CodeBuddyExtension",
                    "Logs",
                ],
            )
        } else {
            join(&xdg_home, &["CodeBuddyExtension", "Logs"])
        };
        if !ext_roots.contains(&native) {
            ext_roots.push(native);
        }
        let mut roots = vec![SourceRoot::new(
            "codebuddy-projects",
            join(home, &[".codebuddy", "projects"]),
        )];
        roots.extend(
            ext_roots
                .into_iter()
                .map(|dir| SourceRoot::new("codebuddy-extension-logs", dir)),
        );
        add_root(&mut by_client, &enabled, "codebuddy", roots);
    }
    add_root(
        &mut by_client,
        &enabled,
        "workbuddy",
        vec![
            SourceRoot::new(
                "workbuddy-projects",
                join(home, &[".workbuddy", "projects"]),
            ),
            SourceRoot::new(
                "workbuddy-projects",
                join(home, &[".workbuddy-ai", "projects"]),
            ),
        ],
    );
    if enabled.contains("proma") {
        let mut roots = Vec::new();
        for base in [".proma", ".proma-dev"] {
            for suffix in [
                ["agent-sessions"].as_slice(),
                ["sdk-config", "sessions"].as_slice(),
                ["sdk-config", "projects"].as_slice(),
            ] {
                roots.push(SourceRoot::new(
                    "proma-sessions",
                    join(&ts_home, &[&[base][..], suffix].concat()),
                ));
            }
        }
        add_root(&mut by_client, &enabled, "proma", roots);
    }
    if enabled.contains("catpaw") {
        let (dirs, db_paths) = catpaw_sources(home, platform, env);
        let mut roots = dirs
            .into_iter()
            .map(|dir| SourceRoot::new("catpaw-data", dir))
            .collect::<Vec<_>>();
        roots.extend(
            db_paths
                .into_iter()
                .map(|file| SourceRoot::file("catpaw-db", dirname(&file), file)),
        );
        add_root(&mut by_client, &enabled, "catpaw", roots);
    }
    add_root(
        &mut by_client,
        &enabled,
        "qoder",
        vec![SourceRoot::new(
            "qoder-projects",
            qoder_projects_dir(&ts_home, env),
        )],
    );
    if enabled.contains("qodercn") {
        let dir = qodercn_projects_dir(&ts_home, env);
        add_root(
            &mut by_client,
            &enabled,
            "qodercn",
            vec![SourceRoot::new("qodercn-projects", dir)],
        );
    }
    if enabled.contains("mcode") {
        let mut roots = mcode_session_dirs(&ts_home, env)
            .into_iter()
            .enumerate()
            .map(|(index, dir)| SourceRoot::new("mcode-sessions", dir).optional(index > 0))
            .collect::<Vec<_>>();
        for (dir, optional) in tokscale_headless_roots(home, env) {
            roots
                .push(SourceRoot::new("mcode-sessions", join(&dir, &["mcode"])).optional(optional));
        }
        add_root(&mut by_client, &enabled, "mcode", roots);
    }
    if enabled.contains("reasonix") {
        let dir = string_port(reasonixpaths_rs::port::resolve_reasonix_stats_dir(json!({
            "env": env_json(env), "homeDir": home, "platform": platform,
            "cwdDir": std::env::current_dir().ok().map(|path| path.to_string_lossy().into_owned())
        }))?)?;
        add_root(
            &mut by_client,
            &enabled,
            "reasonix",
            vec![SourceRoot::new("reasonix-stats", dir)],
        );
    }
    if enabled.contains("dsh") {
        let dir = string_port(dshpaths_rs::port::resolve_dsh_sessions_dir(json!({
            "env": env_json(env), "homeDir": home, "platform": platform
        }))?)?;
        add_root(
            &mut by_client,
            &enabled,
            "dsh",
            vec![SourceRoot::new("dsh-sessions", dir)],
        );
    }
    if enabled.contains("kiro") {
        let ide_suffix = ["Kiro", "User", "globalStorage", "kiro.kiroagent"];
        let mut roots = vec![
            SourceRoot::new("kiro-sessions", join(home, &[".kiro", "sessions"])),
            SourceRoot::new(
                "kiro-ide-globalstorage",
                join(
                    home,
                    &[&["Library", "Application Support"][..], &ide_suffix[..]].concat(),
                ),
            ),
            SourceRoot::new(
                "kiro-ide-globalstorage",
                join(home, &[&[".config"][..], &ide_suffix[..]].concat()),
            ),
        ];
        roots.push(SourceRoot::new(
            "kiro-ide-globalstorage",
            join(
                home,
                &[
                    &[".config"][..],
                    &["kiro", "User", "globalStorage", "kiro.kiroagent"][..],
                ]
                .concat(),
            ),
        ));
        roots.push(SourceRoot::new(
            "kiro-ide-globalstorage",
            join(
                &nonblank_path(env, "APPDATA", join(home, &["AppData", "Roaming"])),
                &ide_suffix,
            ),
        ));
        roots.push(SourceRoot::new(
            "kiro-cli-data",
            join(home, &[".local", "share", "kiro-cli"]),
        ));
        roots.push(SourceRoot::new(
            "kiro-cli-data",
            join(home, &["Library", "Application Support", "kiro-cli"]),
        ));
        add_root(&mut by_client, &enabled, "kiro", roots);
    }
    if enabled.contains("cline") {
        let task_suffix = [
            "Code",
            "User",
            "globalStorage",
            "saoudrizwan.claude-dev",
            "tasks",
        ];
        let cli_root = nonblank(env, "CLINE_SESSION_DATA_DIR")
            .map(str::to_string)
            .or_else(|| nonblank(env, "CLINE_DATA_DIR").map(|dir| join(dir, &["sessions"])))
            .or_else(|| nonblank(env, "CLINE_DIR").map(|dir| join(dir, &["data", "sessions"])))
            .unwrap_or_else(|| join(home, &[".cline", "data", "sessions"]));
        add_root(
            &mut by_client,
            &enabled,
            "cline",
            vec![
                SourceRoot::new(
                    "cline-tasks",
                    join(home, &[&[".config"][..], &task_suffix[..]].concat()),
                ),
                SourceRoot::new(
                    "cline-tasks",
                    join(
                        home,
                        &[&["Library", "Application Support"][..], &task_suffix[..]].concat(),
                    ),
                ),
                SourceRoot::new(
                    "cline-tasks",
                    join(
                        &nonblank_path(env, "APPDATA", join(home, &["AppData", "Roaming"])),
                        &task_suffix,
                    ),
                ),
                SourceRoot::new(
                    "cline-tasks",
                    join(
                        home,
                        &[
                            ".vscode-server",
                            "data",
                            "User",
                            "globalStorage",
                            "saoudrizwan.claude-dev",
                            "tasks",
                        ],
                    ),
                ),
                SourceRoot::new("cline-cli-sessions", cli_root),
            ],
        );
    }
    if enabled.contains("cherrystudio") {
        let roots_value = clientsourcepaths_rs::port::cherry_studio_transcript_roots(json!({
            "homeDir": home, "platform": platform, "env": env_json(env)
        }))?;
        let mut roots = roots_value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pair| {
                let values = pair.as_array()?;
                Some(SourceRoot::new(
                    values.first()?.as_str()?,
                    values.get(1)?.as_str()?.to_string(),
                ))
            })
            .collect::<Vec<_>>();
        if let Some(legacy) = roots.get(1).map(|root| root.dir.clone()) {
            let data_dir = Path::new(&legacy)
                .parent()
                .and_then(Path::parent)
                .map(|path| path.join("Data"))
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default();
            roots.push(SourceRoot::file(
                "cherrystudio-db",
                data_dir.clone(),
                join(&data_dir, &["cherrystudio.sqlite"]),
            ));
        }
        add_root(&mut by_client, &enabled, "cherrystudio", roots);
    }
    if enabled.contains("lmstudio") {
        let root = nonblank_path(env, "LM_STUDIO_HOME", join(home, &[".lmstudio"]));
        add_root(
            &mut by_client,
            &enabled,
            "lmstudio",
            vec![SourceRoot::new(
                "lmstudio-server-logs",
                join(&root, &["server-logs"]),
            )],
        );
    }
    if enabled.contains("unsloth") {
        let root = nonblank_path(
            env,
            "UNSLOTH_STUDIO_HOME",
            join(home, &[".unsloth", "studio"]),
        );
        add_root(
            &mut by_client,
            &enabled,
            "unsloth",
            vec![SourceRoot::file(
                "unsloth-db",
                root.clone(),
                join(&root, &["studio.db"]),
            )],
        );
    }
    if enabled.contains("devin") {
        let options = json!({"env": env_json(env), "homeDir": ts_home, "platform": platform});
        let cli = port_string_array(devinpaths_rs::port::devin_cli_db_dirs(options.clone())?);
        let desktop = port_string_array(devinpaths_rs::port::devin_desktop_acp_dirs(options)?);
        let mut roots = cli
            .into_iter()
            .map(|dir| SourceRoot::file("devin-cli-db", dir.clone(), join(&dir, &["sessions.db"])))
            .collect::<Vec<_>>();
        roots.extend(
            desktop
                .into_iter()
                .map(|dir| SourceRoot::new("devin-desktop-acp", dir)),
        );
        add_root(&mut by_client, &enabled, "devin", roots);
    }
    add_simple(&mut by_client, &enabled, "fx", home)?;
    Ok(by_client)
}

fn unique_push(list: &mut Vec<String>, values: impl IntoIterator<Item = String>) {
    for value in values {
        if !list.contains(&value) {
            list.push(value);
        }
    }
}

fn existing_dirs(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    unique_push(&mut out, values.into_iter().filter(|dir| is_dir(dir)));
    out
}

pub(crate) fn cursor_desktop_watch_roots(
    home: &str,
    platform: &str,
    env: &HashMap<String, String>,
) -> Vec<String> {
    let suffix = ["Cursor", "User", "globalStorage"];
    if platform == "darwin" {
        return vec![join(
            home,
            &[&["Library", "Application Support"][..], &suffix[..]].concat(),
        )];
    }
    if platform == "win32" {
        let mut out = Vec::new();
        if let Some(appdata) = nonblank(env, "APPDATA") {
            out.push(join(appdata, &suffix));
        }
        out.push(join(
            home,
            &["AppData", "Roaming", "Cursor", "User", "globalStorage"],
        ));
        let mut seen = HashSet::new();
        return out
            .into_iter()
            .filter(|dir| seen.insert(dir.clone()))
            .collect();
    }
    vec![join(home, &[".config", "Cursor", "User", "globalStorage"])]
}

pub(crate) fn antigravity_data_roots(home: &str) -> Vec<String> {
    ["antigravity", "antigravity-ide", "antigravity-backup"]
        .iter()
        .map(|name| join(home, &[".gemini", name]))
        .collect()
}

pub(crate) fn antigravity_summary_candidates(
    home: &str,
    env: &HashMap<String, String>,
    platform: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(explicit) = nonblank(env, "ANTIGRAVITY_HOME") {
        out.push(join(explicit, &["conversation_summaries.db"]));
    }
    if let Some(explicit) = nonblank(env, "ANTIGRAVITY_DATA_DIR") {
        out.push(join(explicit, &["conversation_summaries.db"]));
    }
    for root in antigravity_data_roots(home) {
        out.push(join(&root, &["conversation_summaries.db"]));
    }
    let cli_parent = dirname(&antigravity_cli_data_dir(home, env));
    out.push(join(&cli_parent, &["conversation_summaries.db"]));
    for dir in discover_antigravity_acp_paths(home, env) {
        out.push(join(&dirname(&dir), &["conversation_summaries.db"]));
    }
    let mut seen = HashSet::new();
    out.into_iter()
        .map(|file| canonical_watch_file_path(&file, platform))
        .filter(|file| seen.insert(file.clone()))
        .collect()
}

pub(crate) fn reasonix_native_watch_roots(
    home: &str,
    env: &HashMap<String, String>,
    platform: &str,
) -> Result<Vec<String>, String> {
    let cwd = std::env::current_dir()
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    let state_home = string_port(reasonixpaths_rs::port::resolve_reasonix_home(json!({
        "env": env_json(env),
        "homeDir": home,
        "platform": platform,
        "cwdDir": cwd
    }))?)?;
    Ok(vec![
        join(&state_home, &["sessions"]),
        join(&state_home, &["projects"]),
    ])
}

/// Paths worth handing to a watcher before existence filtering. This is the
/// Rust shell counterpart of `clientWatchCandidates`: Copilot's overlapping
/// data children collapse into their parent, Kiro's unbounded GlobalStorage
/// stays interval-only, and Senpi adds the nearest existing ancestors of its
/// config-file targets.
pub fn client_watch_candidates(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<HashMap<String, Vec<String>>, String> {
    let roots = client_source_roots(clients_csv, env, home, platform)?;
    let ts_home = tokscale_home(env, home, platform)?;
    let mut by_client = HashMap::new();
    for (client, roots) in roots {
        let dirs = roots
            .into_iter()
            .filter(|root| {
                !(client == "copilot"
                    && ["copilot-otel", "copilot-session-state"].contains(&root.id.as_str()))
                    && root.id != "kiro-ide-globalstorage"
            })
            .map(|root| root.dir)
            .collect::<Vec<_>>();
        by_client.insert(client, dirs);
    }
    if clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .any(|client| client == "senpi")
        && let Some(existing) = by_client.get_mut("senpi")
    {
        existing.extend(senpi_watch_dirs(&ts_home, env));
        let mut seen = HashSet::new();
        existing.retain(|dir| seen.insert(dir.clone()));
    }
    Ok(by_client)
}

/// External native roots whose writes can request a self-sync. This excludes
/// tokscale's own cache directories and Antigravity's parse-local CLI store.
pub fn self_sync_source_roots(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> HashMap<String, Vec<String>> {
    let enabled: HashSet<String> = clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .filter(|client| !client.is_empty())
        .collect();
    let mut out = HashMap::new();
    if enabled.contains("cursor") {
        let roots = existing_dirs(cursor_desktop_watch_roots(home, platform, env));
        if !roots.is_empty() {
            out.insert(String::from("cursor"), roots);
        }
    }
    if enabled.contains("antigravity") {
        let roots = existing_dirs(antigravity_data_roots(home));
        if !roots.is_empty() {
            out.insert(String::from("antigravity"), roots);
        }
    }
    out
}

/// Existing watch roots for one collection tick. Headless agent options do not
/// expose structured custom scan paths, so self-sync cache roots are excluded
/// and only external provider sources are added back, matching the original
/// headless input surface.
pub fn watch_client_roots(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<HashMap<String, Vec<String>>, String> {
    let candidates = client_watch_candidates(clients_csv, env, home, platform)?;
    let enabled: HashSet<String> = clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .filter(|client| !client.is_empty())
        .collect();
    let mut roots_by_client = HashMap::new();
    for (client, dirs) in candidates {
        let external = if client == "cursor" || client == "antigravity" {
            Vec::new()
        } else {
            dirs
        };
        let existing = existing_dirs(external);
        if !existing.is_empty() {
            roots_by_client.insert(client, existing);
        }
    }
    for (client, dirs) in self_sync_source_roots(clients_csv, env, home, platform) {
        unique_push(roots_by_client.entry(client).or_default(), dirs);
    }
    if enabled.contains("antigravity") {
        let antigravity = roots_by_client
            .entry(String::from("antigravity"))
            .or_default();
        let cli_dir = antigravity_cli_data_dir(home, env);
        if is_dir(&cli_dir) {
            unique_push(antigravity, [cli_dir]);
        }
        let acp_dirs = discover_antigravity_acp_paths(home, env);
        let summary_dirs = antigravity_summary_candidates(home, env, platform)
            .into_iter()
            .map(|file| dirname(&file))
            .filter(|dir| is_dir(dir))
            .collect::<Vec<_>>();
        if !acp_dirs.is_empty() || !summary_dirs.is_empty() {
            unique_push(antigravity, acp_dirs);
            unique_push(antigravity, summary_dirs);
        }
        if antigravity.is_empty() {
            roots_by_client.remove("antigravity");
        }
    }
    if enabled.contains("reasonix") {
        let native = existing_dirs(reasonix_native_watch_roots(home, env, platform)?);
        if !native.is_empty() {
            unique_push(
                roots_by_client.entry(String::from("reasonix")).or_default(),
                native,
            );
        }
    }
    Ok(roots_by_client)
}

/// Attribution prefixes corresponding to one already-derived watch-root map.
/// Exact-file sources are watched by parent but attributed by file path, so an
/// arbitrary parent cannot make unrelated events target the wrong client.
pub fn watch_attribution_roots(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<HashMap<String, Vec<String>>, String> {
    let watch_roots = watch_client_roots(clients_csv, env, home, platform)?;
    let mut attributed = watch_roots.clone();
    let ts_home = tokscale_home(env, home, platform)?;
    if watch_roots.contains_key("senpi") {
        attributed.insert(
            String::from("senpi"),
            senpi_watch_target_paths(&ts_home, env),
        );
    }
    if let Some((exporter_dir, exporter_file)) = copilot_exporter(env, home)
        && let Some(copilot_roots) = watch_roots.get("copilot")
    {
        let canonical_file = canonical_watch_file_path(&exporter_file, platform);
        let otel_root = normalize_absolute_lexical(&join(home, &[".copilot", "otel"]));
        let separator = if platform == "win32" { '\\' } else { '/' };
        if !canonical_file.starts_with(&format!("{otel_root}{separator}")) {
            let exporter_dir = normalize_absolute_lexical(&exporter_dir);
            let roots = client_source_roots(clients_csv, env, home, platform)?;
            let owned_by_other_source = roots
                .get("copilot")
                .into_iter()
                .flatten()
                .filter(|root| root.id != "copilot-otel-exporter")
                .map(|root| normalize_absolute_lexical(&root.dir))
                .collect::<HashSet<_>>();
            let mut copilot = copilot_roots
                .iter()
                .filter(|root| {
                    normalize_absolute_lexical(root) != exporter_dir
                        || owned_by_other_source.contains(&exporter_dir)
                })
                .cloned()
                .collect::<Vec<_>>();
            copilot.push(canonical_file);
            let mut deduped = Vec::new();
            unique_push(&mut deduped, copilot);
            attributed.insert(String::from("copilot"), deduped);
        }
    }
    if let Some(antigravity_roots) = watch_roots.get("antigravity") {
        let canonical_root = |dir: &str| normalize_absolute_lexical(dir);
        let mut usage_values = antigravity_data_roots(home);
        usage_values.push(antigravity_cli_data_dir(home, env));
        usage_values.extend(discover_antigravity_acp_paths(home, env));
        let usage_roots = usage_values
            .iter()
            .map(|dir| canonical_root(dir))
            .collect::<HashSet<_>>();
        let summaries = antigravity_summary_candidates(home, env, platform)
            .into_iter()
            .map(|file| {
                let dir = dirname(&file);
                (file, dir)
            })
            .collect::<Vec<_>>();
        let summary_dirs = summaries
            .iter()
            .map(|(_, dir)| dir.clone())
            .collect::<HashSet<_>>();
        let watched = antigravity_roots
            .iter()
            .map(|dir| canonical_root(dir))
            .collect::<HashSet<_>>();
        let mut antigravity = antigravity_roots
            .iter()
            .filter(|dir| {
                let canonical = canonical_root(dir);
                !summary_dirs.contains(&canonical) || usage_roots.contains(&canonical)
            })
            .cloned()
            .collect::<Vec<_>>();
        for (file, dir) in summaries {
            if watched.contains(&dir) {
                antigravity.push(file.clone());
                antigravity.push(format!("{file}-wal"));
            }
        }
        let mut deduped = Vec::new();
        unique_push(&mut deduped, antigravity);
        attributed.insert(String::from("antigravity"), deduped);
    }
    Ok(attributed)
}

fn copilot_workspace_has_chat_sessions(root: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
            && is_dir(&entry.path().join("chatSessions").to_string_lossy())
    })
}

fn root_exists(root: &SourceRoot) -> bool {
    if let Some(file) = &root.source_path {
        return is_file(file);
    }
    if root.id == "vscode-workspace-storage" {
        return copilot_workspace_has_chat_sessions(&root.dir);
    }
    is_dir(&root.dir)
}

/// Collapse roots by stable check id and probe only the filesystem.
pub fn client_source_checks(
    clients_csv: &str,
    env: &HashMap<String, String>,
    home: &str,
    platform: &str,
) -> Result<Value, String> {
    let roots = client_source_roots(clients_csv, env, home, platform)?;
    let mut checks = Map::new();
    let enabled: Vec<String> = clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .filter(|client| !client.is_empty())
        .collect();
    for client in enabled {
        let mut collapsed: Vec<Value> = Vec::new();
        if let Some(list) = roots.get(&client) {
            for root in list {
                let exists = root_exists(root);
                if let Some(found) = collapsed
                    .iter_mut()
                    .find(|entry| entry.get("id").and_then(Value::as_str) == Some(root.id.as_str()))
                {
                    if exists {
                        found["exists"] = Value::Bool(true);
                    }
                } else {
                    collapsed.push(json!({"id": root.id, "exists": exists}));
                }
            }
        }
        if client == "antigravity" {
            let ide_exists = ["antigravity", "antigravity-ide", "antigravity-backup"]
                .iter()
                .any(|name| is_dir(&join(home, &[".gemini", name])));
            let cli_dir = antigravity_cli_data_dir(home, env);
            for (id, exists) in [
                ("antigravity-ide-source", ide_exists),
                ("antigravity-cli-data", is_dir(&cli_dir)),
            ] {
                if let Some(found) = collapsed
                    .iter_mut()
                    .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
                {
                    if exists {
                        found["exists"] = Value::Bool(true);
                    }
                } else {
                    collapsed.push(json!({"id": id, "exists": exists}));
                }
            }
        }
        checks.insert(client, Value::Array(collapsed));
    }
    Ok(Value::Object(checks))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> HashMap<String, String> {
        HashMap::new()
    }

    #[test]
    fn claude_roots_include_primary_and_desktop_markers() {
        let roots = client_source_roots("claude", &env(), "/tmp/home", "darwin").unwrap();
        let list = &roots["claude"];
        assert_eq!(list[0].id, "claude-projects");
        assert_eq!(list[0].dir, "/tmp/home/.claude/projects");
        assert!(
            list.iter()
                .any(|root| root.id == "claude-desktop-cache" && root.optional)
        );
    }

    #[test]
    fn repeated_source_ids_are_collapsed_with_or_semantics() {
        let root = std::env::temp_dir().join(format!("tm-source-or-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".codex/archived_sessions")).unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let checks = client_source_checks("codex", &env(), &home_text, "darwin").unwrap();
        let rows = checks["codex"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], "codex-sessions");
        assert_eq!(rows[0]["exists"], true);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn vscode_workspace_storage_requires_direct_child_chat_sessions() {
        let root = std::env::temp_dir().join(format!("tm-source-vscode-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(
            home.join(".config/Code/User/workspaceStorage/workspace-one/chatSessions"),
        )
        .unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let checks = client_source_checks("copilot", &env(), &home_text, "darwin").unwrap();
        let row = checks["copilot"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "vscode-workspace-storage")
            .unwrap();
        assert_eq!(row["exists"], true);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn senpi_project_headers_and_jsonc_task_state_shape_roots() {
        let root = std::env::temp_dir().join(format!("tm-source-senpi-{}", std::process::id()));
        let home = root.join("home");
        let project = root.join("project-a");
        let state = root.join("task-state");
        let sessions = home.join(".senpi/agent/sessions/p1");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(project.join(".omo")).unwrap();
        std::fs::write(
            sessions.join("a.jsonl"),
            format!(
                "{{\"type\":\"session\",\"cwd\":\"{}\"}}\n",
                project.display()
            ),
        )
        .unwrap();
        std::fs::write(
            project.join(".omo/omo.jsonc"),
            format!(
                "{{ // c\n\"task\": {{\"state_dir\": \"{}\"}},\n}}",
                state.display()
            ),
        )
        .unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let roots = senpi_roots(&home_text, &env());
        assert!(roots.iter().any(|root| root.id == "senpi-task-children"
            && root.dir == state.join("children").to_string_lossy()));
        assert!(roots.iter().any(|root| root.id == "senpi-sessions"
            && root.dir == home.join(".senpi/agent/sessions").to_string_lossy()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn watch_candidates_collapse_copilot_and_skip_interval_only_kiro() {
        let root = std::env::temp_dir().join(format!("tm-watch-candidates-{}", std::process::id()));
        let home = root.join("home");
        let project = root.join("project");
        let sessions = home.join(".senpi/agent/sessions/p1");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            sessions.join("session.jsonl"),
            format!(
                "{{\"type\":\"session\",\"cwd\":\"{}\"}}\n",
                project.display()
            ),
        )
        .unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let candidates =
            client_watch_candidates("copilot,kiro,senpi", &env(), &home_text, "darwin").unwrap();
        let copilot_home = home.join(".copilot").to_string_lossy().into_owned();
        let copilot = &candidates["copilot"];
        assert!(copilot.contains(&copilot_home));
        assert!(!copilot.iter().any(|dir| dir.ends_with(".copilot/otel")));
        assert!(
            !copilot
                .iter()
                .any(|dir| dir.ends_with(".copilot/session-state"))
        );
        let kiro = &candidates["kiro"];
        assert!(kiro.iter().any(|dir| dir.ends_with(".kiro/sessions")));
        assert!(!kiro.iter().any(|dir| dir.contains("kiro.kiroagent")));
        let project_text = project.to_string_lossy().into_owned();
        assert!(candidates["senpi"].contains(&project_text));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn watch_roots_exclude_selfsync_caches_and_add_external_sources() {
        let root = std::env::temp_dir().join(format!("tm-watch-roots-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(home.join("Library/Application Support/Cursor/User/globalStorage"))
            .unwrap();
        std::fs::create_dir_all(home.join(".config/tokscale/cursor-cache")).unwrap();
        std::fs::create_dir_all(home.join(".config/tokscale/antigravity-cache")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/antigravity")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/antigravity-cli/conversations")).unwrap();
        std::fs::create_dir_all(
            home.join(".t3/userdata/providers/antigravity/p1/antigravity-acp/conversations"),
        )
        .unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let roots = watch_client_roots("cursor,antigravity", &env(), &home_text, "darwin").unwrap();
        assert_eq!(
            roots["cursor"],
            vec![
                home.join("Library/Application Support/Cursor/User/globalStorage")
                    .to_string_lossy()
                    .into_owned()
            ]
        );
        let antigravity = &roots["antigravity"];
        assert!(
            !antigravity
                .iter()
                .any(|dir| dir.contains("antigravity-cache"))
        );
        for expected in [
            home.join(".gemini/antigravity"),
            home.join(".gemini/antigravity-cli/conversations"),
            home.join(".gemini/antigravity-cli"),
            home.join(".t3/userdata/providers/antigravity/p1/antigravity-acp/conversations"),
            home.join(".t3/userdata/providers/antigravity/p1/antigravity-acp"),
        ] {
            assert!(
                antigravity.contains(&expected.to_string_lossy().into_owned()),
                "missing {}",
                expected.display()
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reasonix_watch_roots_use_native_sessions_and_projects() {
        let root = std::env::temp_dir().join(format!("tm-watch-reasonix-{}", std::process::id()));
        let home = root.join("home");
        let state = root.join("reasonix-state");
        std::fs::create_dir_all(state.join("sessions")).unwrap();
        std::fs::create_dir_all(state.join("projects")).unwrap();
        let env = HashMap::from([(
            String::from("REASONIX_STATE_HOME"),
            state.to_string_lossy().into_owned(),
        )]);
        let home_text = home.to_string_lossy().into_owned();
        let roots = watch_client_roots("reasonix", &env, &home_text, "darwin").unwrap();
        assert_eq!(
            roots["reasonix"],
            vec![
                state.join("sessions").to_string_lossy().into_owned(),
                state.join("projects").to_string_lossy().into_owned()
            ]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn canonical_watch_file_path_normalizes_dot_segments() {
        assert_eq!(
            canonical_watch_file_path("/tmp/a/../b/conversation_summaries.db", "darwin"),
            "/tmp/b/conversation_summaries.db"
        );
        assert_eq!(
            canonical_watch_file_path("/tmp/a/./b/conversation_summaries.db-wal", "darwin"),
            "/tmp/a/b/conversation_summaries.db-wal"
        );
    }

    #[test]
    fn self_sync_sources_include_only_external_native_roots() {
        let root = std::env::temp_dir().join(format!("tm-selfsync-roots-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(home.join("Library/Application Support/Cursor/User/globalStorage"))
            .unwrap();
        std::fs::create_dir_all(home.join(".config/tokscale/cursor-cache")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/antigravity")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/antigravity-cli/conversations")).unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let roots = self_sync_source_roots("cursor,antigravity", &env(), &home_text, "darwin");
        assert_eq!(
            roots["cursor"],
            vec![
                home.join("Library/Application Support/Cursor/User/globalStorage")
                    .to_string_lossy()
                    .into_owned()
            ]
        );
        assert_eq!(
            roots["antigravity"],
            vec![
                home.join(".gemini/antigravity")
                    .to_string_lossy()
                    .into_owned()
            ]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn attribution_roots_use_exact_files_for_exporter_and_summaries() {
        let root = std::env::temp_dir().join(format!("tm-watch-attr-{}", std::process::id()));
        let home = root.join("home");
        let project = root.join("project");
        let exporter_dir = root.join("exporter");
        let summary = root.join("summary");
        std::fs::create_dir_all(home.join(".copilot")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/antigravity")).unwrap();
        std::fs::create_dir_all(home.join(".senpi/agent/sessions/p1")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&exporter_dir).unwrap();
        std::fs::create_dir_all(&summary).unwrap();
        std::fs::write(
            home.join(".senpi/agent/sessions/p1/session.jsonl"),
            format!(
                "{{\"type\":\"session\",\"cwd\":\"{}\"}}\n",
                project.display()
            ),
        )
        .unwrap();
        let exporter = exporter_dir.join("otel.jsonl");
        let env = HashMap::from([
            (
                String::from("COPILOT_OTEL_FILE_EXPORTER_PATH"),
                exporter.to_string_lossy().into_owned(),
            ),
            (
                String::from("ANTIGRAVITY_HOME"),
                summary.to_string_lossy().into_owned(),
            ),
        ]);
        let home_text = home.to_string_lossy().into_owned();
        let attributed =
            watch_attribution_roots("copilot,antigravity,senpi", &env, &home_text, "darwin")
                .unwrap();
        let copilot = &attributed["copilot"];
        assert!(copilot.contains(&exporter.to_string_lossy().into_owned()));
        assert!(!copilot.contains(&exporter_dir.to_string_lossy().into_owned()));
        let summary_file = summary.join("conversation_summaries.db");
        let antigravity = &attributed["antigravity"];
        assert!(antigravity.contains(&summary_file.to_string_lossy().into_owned()));
        assert!(antigravity.contains(&format!("{}-wal", summary_file.to_string_lossy())));
        assert!(!antigravity.contains(&summary.to_string_lossy().into_owned()));
        let senpi = &attributed["senpi"];
        assert!(
            senpi.contains(
                &project
                    .join(".omo/omo.jsonc")
                    .to_string_lossy()
                    .into_owned()
            )
        );
        assert!(
            senpi.contains(
                &home
                    .join(".omo/agent/projects")
                    .to_string_lossy()
                    .into_owned()
            )
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn copilot_file_sources_probe_files_not_parent_dirs() {
        let temp = std::env::temp_dir().join(format!("tm-source-test-{}", std::process::id()));
        let copilot = temp.join(".copilot");
        std::fs::create_dir_all(&copilot).unwrap();
        std::fs::write(copilot.join("data.db"), "").unwrap();
        let home = temp.to_string_lossy().into_owned();
        let roots = client_source_roots("copilot", &env(), &home, "darwin").unwrap();
        let data = roots["copilot"]
            .iter()
            .find(|root| root.id == "copilot-data")
            .unwrap();
        assert!(root_exists(data));
        let state = roots["copilot"]
            .iter()
            .find(|root| root.id == "copilot-session-state")
            .unwrap();
        assert!(!root_exists(state));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn catpaw_discovery_filters_direct_account_databases_and_sorts_paths() {
        let root = std::env::temp_dir().join(format!("tm-catpaw-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let moon = home.join("Library/Application Support/catpaw-moon");
        let overseas = home.join("Library/Application Support/catpaw-overseas");
        std::fs::create_dir_all(&moon).unwrap();
        std::fs::create_dir_all(&overseas).unwrap();
        let valid_a = moon.join("catpaw-memory-z.db");
        let valid_b = overseas.join("catpaw-memory-a_1.db");
        std::fs::write(&valid_a, "").unwrap();
        std::fs::write(&valid_b, "").unwrap();
        for name in [
            "catpaw-memory-anon.db",
            "catpaw-memory-.db",
            "catpaw-memory-has space.db",
            "catpaw-memory-nonascii-é.db",
            "catpaw-memory-work.db-wal",
            "auth.db",
        ] {
            std::fs::write(moon.join(name), "").unwrap();
        }
        std::fs::create_dir_all(moon.join("logs")).unwrap();
        std::fs::write(moon.join("logs/catpaw-memory-nested.db"), "").unwrap();
        let home_text = home.to_string_lossy().into_owned();
        let env = HashMap::new();
        let (roots, db_paths) =
            catpaw_data_sources_with_options(&home_text, "darwin", &env, true, None);
        assert_eq!(roots.len(), 2);
        let mut expected = vec![
            valid_a.to_string_lossy().into_owned(),
            valid_b.to_string_lossy().into_owned(),
        ];
        expected.sort_by(|a, b| jssemantics::utf16_cmp(a, b));
        assert_eq!(db_paths, expected);
        assert!(
            catpaw_data_sources_with_options(&home_text, "linux", &env, true, None)
                .0
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn catpaw_windows_home_roaming_scoped_env_and_case_semantics_match_js() {
        let folders = || {
            Some(CatpawWindowsFolders {
                profile: Some(String::from("C:/Users/profile")),
                roaming: Some(String::from("D:/Roaming")),
            })
        };
        let env = HashMap::from([(String::from("APPDATA"), String::from("Z:/wrong"))]);
        let (roots, _) =
            catpaw_data_sources_with_options("C:/Users/profile", "win32", &env, true, folders());
        assert_eq!(roots[0], "D:\\Roaming\\catpaw-moon");

        let redirected_env = HashMap::from([(String::from("HOME"), String::from("E:/CatPawHome"))]);
        let (roots, _) = catpaw_data_sources_with_options(
            "C:/Users/profile",
            "win32",
            &redirected_env,
            true,
            folders(),
        );
        assert_eq!(roots[0], "E:\\CatPawHome\\AppData\\Roaming\\catpaw-moon");
        let (roots, _) = catpaw_data_sources_with_options(
            "C:/Users/profile",
            "win32",
            &redirected_env,
            false,
            folders(),
        );
        assert_eq!(
            roots[0], "C:\\Users\\profile\\AppData\\Roaming\\catpaw-moon",
            "scoped homes ignore HOME and native folders"
        );

        let case_options = |home: &str| {
            let env = HashMap::from([(String::from("HOME"), String::from(home))]);
            catpaw_data_sources_with_options(
                "Z:/tm-missing/Alice",
                "win32",
                &env,
                true,
                Some(CatpawWindowsFolders {
                    profile: Some(String::from("Z:/tm-missing/Alice")),
                    roaming: Some(String::from("Y:/Roaming")),
                }),
            )
        };
        assert_eq!(
            case_options("Z:/TM-MISSING/ALICE").0[0],
            "Z:\\TM-MISSING\\ALICE\\AppData\\Roaming\\catpaw-moon"
        );
        assert_eq!(
            case_options("Z:/tm-missing/Alice/absent/..").0[0],
            "Z:\\tm-missing\\Alice\\AppData\\Roaming\\catpaw-moon",
            "path.join normalizes parent components before hashing"
        );
        assert_eq!(
            case_options("z:\\tm-missing\\.\\Alice\\").0[0],
            "Y:\\Roaming\\catpaw-moon"
        );

        for (path, root_len) in [
            ("C:/a", 3),
            ("C:a", 2),
            ("/a", 1),
            ("//server", 1),
            ("//server/", 1),
            ("//server/share", 14),
            ("//server/share/", 15),
            ("//server/share//more", 15),
            ("//server//share", 15),
            ("//server///share", 16),
            ("//?/UNC/server/share", 8),
        ] {
            assert_eq!(win32_root_len(path), root_len, "{path}");
        }

        let no_native_roaming = Some(CatpawWindowsFolders {
            profile: Some(String::from("C:/Users/profile")),
            roaming: None,
        });
        let (roots, _) = catpaw_data_sources_with_options(
            "C:/Users/profile",
            "win32",
            &env,
            true,
            no_native_roaming,
        );
        assert_eq!(
            roots[0], "C:\\Users\\profile\\AppData\\Roaming\\catpaw-moon",
            "APPDATA never relocates CatPaw"
        );
    }

    #[test]
    fn scan_source_fingerprint_tracks_catpaw_and_antigravity_inputs() {
        let root =
            std::env::temp_dir().join(format!("tm-source-fingerprint-{}", std::process::id()));
        let home = root.join("home");
        let catpaw = home.join("Library/Application Support/catpaw-moon");
        std::fs::create_dir_all(&catpaw).unwrap();
        std::fs::write(catpaw.join("catpaw-memory-work.db"), "").unwrap();
        let acp = home.join(".t3/userdata/providers/antigravity/p1/antigravity-acp/conversations");
        std::fs::create_dir_all(&acp).unwrap();
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let fingerprint = scan_source_fingerprint(
            "catpaw,antigravity",
            &env,
            &home.to_string_lossy(),
            "darwin",
        )
        .unwrap();
        assert!(fingerprint.starts_with("|catpaw:{\"roots\":["));
        assert!(fingerprint.contains("\"dbPaths\":["));
        assert!(fingerprint.contains("|antigravityAcp:["));
        assert!(fingerprint.contains("antigravity-acp/conversations"));
        let qoder =
            scan_source_fingerprint("qoder,qodercn", &env, &home.to_string_lossy(), "darwin")
                .unwrap();
        assert!(qoder.contains("|qodercnProjects:"));
        assert!(qoder.contains("|qoder:"));
        assert!(qoder.find("|qodercnProjects:") < qoder.find("|qoder:"));
        assert_eq!(
            scan_source_fingerprint("claude", &env, &home.to_string_lossy(), "darwin").unwrap(),
            ""
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
