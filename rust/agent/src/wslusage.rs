//! Port of `src/shared/wslUsage.js` (headless-reachable slice): WSL usage
//! attribution on Windows. Everything is dependency-injected so the win32
//! contract is testable on any host; on non-win32 platforms every entry point
//! is the same no-op the JS gates produce.
//!
//! Non-headless exclusions: `detectWslClientsAsync` is consumed only by
//! electron (`clientSourceIpc.js`/`main.js`) and is not ported.

use serde_json::{Map, Value};
use std::path::Path;

pub(crate) const LXSS_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Lxss";

/// `WSL_DATA_MARKERS`/`MARKER_CLIENTS`, derived from `SOURCE_MARKERS` in scan
/// order (exported from the JS module verbatim).
pub(crate) const WSL_DATA_MARKERS: &[(&str, &str)] = &[
    (".claude/projects", "claude"),
    (".claude/transcripts", "claude"),
    (".codex/sessions", "codex"),
    (".local/share/opencode", "opencode"),
    (".openclaw/agents", "openclaw"),
    (".clawdbot/agents", "openclaw"),
    (".moltbot/agents", "openclaw"),
    (".moldbot/agents", "openclaw"),
    (".local/share/goose/sessions/sessions.db", "goose"),
    (".local/share/Block/goose/sessions/sessions.db", "goose"),
    (".hermes", "hermes"),
    (".kimi/sessions", "kimi"),
    (".kimi-code/sessions", "kimi"),
    (".qwen/projects", "qwen"),
    (".grok/sessions", "grok"),
    (".copilot/otel", "copilot"),
    (".copilot/session-state", "copilot"),
    (".gemini/antigravity-cli/conversations", "antigravity"),
    (".gemini/antigravity/conversations", "antigravity"),
    (".gemini/tmp", "gemini"),
    (
        ".config/Code/User/globalStorage/saoudrizwan.claude-dev/tasks",
        "cline",
    ),
    (
        ".vscode-server/data/User/globalStorage/saoudrizwan.claude-dev/tasks",
        "cline",
    ),
    (".local/share/amp/threads", "amp"),
    (".config/tokscale/amp-cache/threads", "amp"),
    (".pi/agent/sessions", "pi"),
    (".omp/agent/sessions", "omp"),
    (".omo/agent/projects", "senpi"),
    (".omo/memory", "senpi"),
    (
        ".config/Code/User/globalStorage/emptyWindowChatSessions",
        "copilot",
    ),
    (".omo/agent/sessions", "senpi"),
    (".senpi/agent/sessions", "senpi"),
    (".omo/senpi-task", "senpi"),
    (".local/share/zed/threads/threads.db", "zed"),
    (".local/share/kilo/kilo.db", "kilo"),
    (
        ".config/Code/User/globalStorage/kilocode.kilo-code/tasks",
        "kilo",
    ),
    (
        "Library/Application Support/Code/User/globalStorage/kilocode.kilo-code/tasks",
        "kilo",
    ),
    (
        "AppData/Roaming/Code/User/globalStorage/kilocode.kilo-code/tasks",
        "kilo",
    ),
    (
        ".vscode-server/data/User/globalStorage/kilocode.kilo-code/tasks",
        "kilo",
    ),
    (".commandcode/projects", "commandcode"),
    (".dsh/sessions", "dsh"),
    (".factory/sessions", "droid"),
    (".local/share/mimocode/mimocode.db", "mimo"),
    (".local/share/muse/sessions", "muse"),
    (".zcode/projects", "zcode"),
    (".zcode/cli/db", "zcode"),
    (".kiro/sessions", "kiro"),
    (".local/share/kiro-cli/data.sqlite3", "kiro"),
    (".config/Kiro/User/globalStorage/kiro.kiroagent", "kiro"),
    (".config/kiro/User/globalStorage/kiro.kiroagent", "kiro"),
    (".codebuddy/projects", "codebuddy"),
    (".workbuddy", "workbuddy"),
    (".workbuddy-ai", "workbuddy"),
    (".proma/agent-sessions", "proma"),
    (".proma/sdk-config/sessions", "proma"),
    (".proma/sdk-config/projects", "proma"),
    (".proma-dev/agent-sessions", "proma"),
    (".proma-dev/sdk-config/sessions", "proma"),
    (".proma-dev/sdk-config/projects", "proma"),
    (".lmstudio/server-logs", "lmstudio"),
    (".unsloth/studio/studio.db", "unsloth"),
    (".local/share/devin/cli/sessions.db", "devin"),
    ("AppData/Roaming/devin/cli/sessions.db", "devin"),
    (".config/Devin/User/acp-events", "devin"),
    (".config/devin/User/acp-events", "devin"),
    ("AppData/Roaming/Devin/User/acp-events", "devin"),
    ("Library/Application Support/Devin/User/acp-events", "devin"),
    (".fx/sessions", "fx"),
    (".minimax/v2/sessions", "mcode"),
    (".mavis/v2/sessions", "mcode"),
    (".vibe/logs/session", "mistral"),
    (".prime/agent/sessions", "prime-agent"),
    (".prime/agent/session-artifacts", "prime-agent"),
    (".qoder/projects", "qoder"),
    (".qoder-cn/projects", "qodercn"),
    (".jcode/sessions", "jcode"),
    (".junie/sessions", "junie"),
    (".opencodereview/sessions", "opencodereview"),
    (
        "Library/Application Support/Claude/local-agent-mode-sessions",
        "claude",
    ),
    (
        "Library/Application Support/Claude/claude-code-sessions",
        "claude",
    ),
    (
        "Library/Application Support/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb",
        "claude",
    ),
    (
        "Library/Application Support/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob",
        "claude",
    ),
    ("AppData/Roaming/Claude/local-agent-mode-sessions", "claude"),
    ("AppData/Roaming/Claude/claude-code-sessions", "claude"),
    (
        "AppData/Roaming/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb",
        "claude",
    ),
    (
        "AppData/Roaming/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob",
        "claude",
    ),
    (".config/Claude/local-agent-mode-sessions", "claude"),
    (".config/Claude/claude-code-sessions", "claude"),
    (
        ".config/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb",
        "claude",
    ),
    (
        ".config/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob",
        "claude",
    ),
];

const WSL_EXCLUDED_CLIENTS: &[&str] = &["reasonix", "catpaw"];

/// JS `parseRunningWslDistros`: wsl.exe emits UTF-16LE by default and may emit
/// UTF-8 with WSL_UTF8=1. UTF-16LE line endings contain NUL bytes, which cannot
/// occur in UTF-8 distro names.
pub(crate) fn parse_running_wsl_distros(output: &[u8]) -> Vec<String> {
    let utf16 =
        output.contains(&0) || (output.first() == Some(&0xff) && output.get(1) == Some(&0xfe));
    let text = if utf16 {
        let mut units = Vec::with_capacity(output.len() / 2);
        let mut bytes = output.iter().copied();
        // Skip a BOM if present; paired little-endian units otherwise.
        if output.first() == Some(&0xff) && output.get(1) == Some(&0xfe) {
            bytes.next();
            bytes.next();
        }
        while let (Some(lo), Some(hi)) = (bytes.next(), bytes.next()) {
            units.push(u16::from_le_bytes([lo, hi]));
        }
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(output).into_owned()
    };
    // JS splits on /\r?\n/ — a lone '\r' does not separate lines.
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .map(|line| line.replace('\u{0}', "").trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// JS `wslHomePath`: forward slashes become backslashes under the UNC home.
pub(crate) fn wsl_home_path(home: &str, relative_path: &str) -> String {
    format!("{}\\{}", home, relative_path.replace('/', "\\"))
}

fn is_mcode_profile_dir(name: &str) -> bool {
    [".minimax", ".mavis"]
        .iter()
        .any(|base| name.len() > base.len() + 1 && name.starts_with(&format!("{base}-")))
}

/// Injectable filesystem surface mirroring the JS deps exactly. Production
/// wiring uses the real filesystem; tests drive fixtures in memory.
type ReaddirFn = Box<dyn Fn(&str) -> Vec<String> + Send + Sync>;

pub(crate) struct WslFs {
    pub(crate) exists: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pub(crate) readdir: ReaddirFn,
}

impl Default for WslFs {
    fn default() -> Self {
        Self {
            exists: Box::new(|path| Path::new(path).exists()),
            readdir: Box::new(|path| {
                std::fs::read_dir(path)
                    .map(|entries| {
                        entries
                            .flatten()
                            .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default()
            }),
        }
    }
}

/// JS `homeHasData`: tracked-client ids whose marker is present in this home
/// (deduped, in first-hit order). Empty = no tracked client stores data here.
pub(crate) fn home_has_data(home: &str, fs: &WslFs) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for (marker, client) in WSL_DATA_MARKERS {
        if (fs.exists)(&wsl_home_path(home, marker)) && !ids.iter().any(|id| id == client) {
            ids.push((*client).to_string());
        }
    }
    // workspaceStorage is not Copilot-specific, so require the nested source
    // Tokscale actually parses instead of marking every VS Code WSL home.
    let workspace_root = wsl_home_path(home, ".config/Code/User/workspaceStorage");
    for workspace in (fs.readdir)(&workspace_root) {
        if (fs.exists)(&format!("{workspace_root}\\{workspace}\\chatSessions")) {
            if !ids.iter().any(|id| id == "copilot") {
                ids.push(String::from("copilot"));
            }
            break;
        }
    }
    // MiniMax Code profiles (`.minimax-<profile>`, `.mavis-<profile>`) have no
    // fixed name to mark, and the fork reads them under --home too.
    if !ids.iter().any(|id| id == "mcode") {
        for name in (fs.readdir)(home) {
            if is_mcode_profile_dir(&name)
                && (fs.exists)(&wsl_home_path(home, &format!("{name}/v2/sessions")))
            {
                ids.push(String::from("mcode"));
                break;
            }
        }
    }
    ids
}

/// Process execution surface. JS defaultExec: stdin NUL, 5s timeout,
/// windowsHide, buffer encoding. Err covers non-zero exit and spawn failure
/// alike, matching execFileSync throwing.
pub(crate) type WslExec = Box<dyn Fn(&str, &[&str]) -> Result<Vec<u8>, ()> + Send + Sync>;

pub(crate) struct WslDeps {
    pub(crate) platform: String,
    pub(crate) exec: WslExec,
    pub(crate) fs: WslFs,
}

impl WslDeps {
    /// Production wiring. The platform gate is checked before any exec, so the
    /// non-win32 host never spawns; the win32 exec body is cfg-gated.
    pub(crate) fn production() -> Self {
        Self {
            platform: crate::processstarts::host_platform().to_string(),
            exec: Box::new(wsl_exec),
            fs: WslFs::default(),
        }
    }
}

#[cfg(windows)]
fn wsl_exec(cmd: &str, args: &[&str]) -> Result<Vec<u8>, ()> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map_err(|_| ())?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(())
    }
}

#[cfg(not(windows))]
fn wsl_exec(_cmd: &str, _args: &[&str]) -> Result<Vec<u8>, ()> {
    Err(())
}

/// JS `isWslInstalled`: install-proof gate — reg.exe is read-only and cannot
/// trigger a WSL install. If the Lxss key is absent, reg exits non-zero.
pub(crate) fn is_wsl_installed(deps: &WslDeps) -> bool {
    if deps.platform != "win32" {
        return false;
    }
    (deps.exec)("reg", &["query", LXSS_KEY]).is_ok()
}

/// JS `listRunningWslDistros`.
pub(crate) fn list_running_wsl_distros(deps: &WslDeps) -> Vec<String> {
    if !is_wsl_installed(deps) {
        return Vec::new();
    }
    let Ok(out) = (deps.exec)("wsl.exe", &["--list", "--quiet", "--running"]) else {
        return Vec::new();
    };
    parse_running_wsl_distros(&out)
}

/// JS `wslUsageHomes`: per running distro, every `\\wsl$\<distro>\home\<user>`
/// plus the `\root` fallback, keeping only homes with marker data.
pub(crate) fn wsl_usage_homes(deps: &WslDeps) -> Vec<String> {
    let mut homes = Vec::new();
    for distro in list_running_wsl_distros(deps) {
        let mut candidates = Vec::new();
        let home_root = format!("\\\\wsl$\\{distro}\\home");
        for user in (deps.fs.readdir)(&home_root) {
            candidates.push(format!("{home_root}\\{user}"));
        }
        candidates.push(format!("\\\\wsl$\\{distro}\\root"));
        for home in candidates {
            if !home_has_data(&home, &deps.fs).is_empty() {
                homes.push(home);
            }
        }
    }
    homes
}

/// JS `probeWslState`: cheap readiness probe (no tokscale).
pub(crate) fn probe_wsl_state(deps: &WslDeps) -> &'static str {
    if !is_wsl_installed(deps) {
        return "not-installed";
    }
    if list_running_wsl_distros(deps).is_empty() {
        return "not-running";
    }
    "ok"
}

/// JS `emptyWslBundle`.
pub(crate) fn empty_wsl_bundle_value() -> Value {
    Value::Object(empty_wsl_bundle())
}

pub(crate) fn empty_wsl_bundle() -> Map<String, Value> {
    let mut bundle = Map::new();
    for name in ["today", "month", "allTime"] {
        if let Ok(period) = crate::watchdelta::empty_period() {
            bundle.insert(String::from(name), period);
        }
    }
    bundle
}

pub(crate) fn wsl_excluded(client: &str) -> bool {
    WSL_EXCLUDED_CLIENTS.contains(&client)
}

pub(crate) struct WslCollectOptions<'a> {
    pub(crate) clients: &'a str,
    pub(crate) tracked_clients: &'a str,
    pub(crate) all_time_since: &'a str,
    pub(crate) command_timeout_ms: u64,
    pub(crate) all_time_timeout_ms: u64,
}

pub(crate) struct WslCollectOutcome {
    pub(crate) bundle: Map<String, Value>,
    pub(crate) detected: Vec<String>,
}

pub(crate) type BoxedScan<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send + 'a>>;

/// JS `collectWslUsage`: serial per home (issue #15 — never concurrent),
/// marker-based attribution independent of whether a parser returns data, and
/// per-home scan failures logged and skipped rather than fatal. `run_scan`
/// receives tokscale flags (`--home` already appended) plus the clients csv.
pub(crate) async fn collect_wsl_usage<'a, D>(
    deps: &WslDeps,
    options: &WslCollectOptions<'_>,
    run_scan: &(dyn Fn(Vec<String>, &str, u64) -> BoxedScan<'a> + Send + Sync + 'a),
    mut decorate: D,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> WslCollectOutcome
where
    D: FnMut(&mut Map<String, Value>, &str),
{
    let mut bundle = empty_wsl_bundle();
    let mut detected: Vec<String> = Vec::new();
    if options.tracked_clients.is_empty() {
        return WslCollectOutcome { bundle, detected };
    }
    let tracked: std::collections::HashSet<String> = options
        .tracked_clients
        .split(',')
        .map(|client| client.trim().to_string())
        .filter(|client| !client.is_empty())
        .collect();
    let clients_csv = options
        .clients
        .split(',')
        .map(|client| client.trim())
        .filter(|client| !client.is_empty() && !wsl_excluded(client))
        .collect::<Vec<_>>()
        .join(",");
    for home in wsl_usage_homes(deps) {
        if cancel.is_some_and(crate::cancellation::CancellationToken::is_cancelled) {
            break;
        }
        for id in home_has_data(&home, &deps.fs) {
            if tracked.contains(&id) && !detected.contains(&id) {
                detected.push(id);
            }
        }
        // Tokscale 4.6+ keeps explicit --home scans isolated from host-native
        // roots, so every requested client passes through per home. The empty
        // guard stays because an empty --client expands to all clients.
        if clients_csv.is_empty() {
            continue;
        }
        let mut failed = false;
        let mut periods = Map::new();
        for (name, flags, timeout) in [
            ("today", vec!["--today"], options.command_timeout_ms),
            ("month", vec!["--month"], options.command_timeout_ms),
            (
                "allTime",
                vec!["--since", options.all_time_since],
                options.all_time_timeout_ms,
            ),
        ] {
            if cancel.is_some_and(crate::cancellation::CancellationToken::is_cancelled) {
                break;
            }
            let mut args: Vec<String> = flags.iter().map(|f| f.to_string()).collect();
            args.push(String::from("--home"));
            args.push(home.clone());
            match run_scan(args, &clients_csv, timeout).await {
                Ok(json) => {
                    if let Ok(period) =
                        usage_rs::port::extract_usage_from_tokscale(Some(vec![json]))
                    {
                        periods.insert(String::from(name), period);
                    } else {
                        failed = true;
                        break;
                    }
                }
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        if failed || periods.len() != 3 {
            continue;
        }
        if cancel.is_some_and(crate::cancellation::CancellationToken::is_cancelled) {
            break;
        }
        decorate(&mut periods, &home);
        for name in ["today", "month", "allTime"] {
            let merged = usage_rs::port::merge_periods(Some(vec![
                bundle.get(name).cloned().unwrap_or(Value::Null),
                periods.get(name).cloned().unwrap_or(Value::Null),
            ]));
            if let (Ok(merged), Some(slot)) = (merged, bundle.get_mut(name)) {
                *slot = merged;
            }
        }
    }
    WslCollectOutcome { bundle, detected }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    fn mem_fs(files: &[&str], dirs: &[(&str, &[&str])]) -> WslFs {
        let file_set: HashSet<String> = files.iter().map(|f| f.to_string()).collect();
        let dir_map: HashMap<String, Vec<String>> = dirs
            .iter()
            .map(|(d, entries)| {
                (
                    d.to_string(),
                    entries.iter().map(|e| e.to_string()).collect(),
                )
            })
            .collect();
        WslFs {
            exists: Box::new(move |path| file_set.contains(path)),
            readdir: Box::new(move |path| dir_map.get(path).cloned().unwrap_or_default()),
        }
    }

    fn win32_deps(fs: WslFs, distros: &[&str]) -> WslDeps {
        let distro_text = distros.join("\n") + "\n";
        WslDeps {
            platform: String::from("win32"),
            exec: Box::new(move |cmd, args| {
                if cmd == "reg" {
                    return Ok(Vec::new());
                }
                if cmd == "wsl.exe" && args == ["--list", "--quiet", "--running"] {
                    return Ok(distro_text.clone().into_bytes());
                }
                Err(())
            }),
            fs,
        }
    }

    #[test]
    fn utf16le_output_parses_distro_names() {
        let mut bytes = Vec::new();
        for unit in "Ubuntu\r\nDebian\r\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(parse_running_wsl_distros(&bytes), vec!["Ubuntu", "Debian"]);
    }

    #[test]
    fn utf8_output_and_nul_stripping() {
        assert_eq!(
            parse_running_wsl_distros(b"Ubuntu\n\nDebian\n"),
            vec!["Ubuntu", "Debian"]
        );
        // Any NUL byte flips the whole output to UTF-16LE decoding in JS, so
        // there is no UTF-8-with-NULs path to test here.
        assert_eq!(parse_running_wsl_distros(b"a\rb\n"), vec!["a\rb"]);
        // UTF-16LE with a BOM is decoded as UTF-16 too.
        let mut bom = vec![0xff, 0xfe];
        for unit in "Ubuntu\n".encode_utf16() {
            bom.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(parse_running_wsl_distros(&bom), vec!["Ubuntu"]);
    }

    #[test]
    fn non_win32_gate_is_noop() {
        let deps = WslDeps {
            platform: String::from("darwin"),
            exec: Box::new(|_, _| panic!("exec must not run off win32")),
            fs: WslFs::default(),
        };
        assert!(!is_wsl_installed(&deps));
        assert!(list_running_wsl_distros(&deps).is_empty());
        assert_eq!(probe_wsl_state(&deps), "not-installed");
        assert!(wsl_usage_homes(&deps).is_empty());
    }

    #[test]
    fn probe_states_track_install_and_running() {
        let fs = mem_fs(&[], &[]);
        let no_install = WslDeps {
            platform: String::from("win32"),
            exec: Box::new(|_, _| Err(())),
            fs: mem_fs(&[], &[]),
        };
        assert_eq!(probe_wsl_state(&no_install), "not-installed");
        let installed_not_running = WslDeps {
            platform: String::from("win32"),
            exec: Box::new(|cmd, _| {
                if cmd == "reg" {
                    Ok(Vec::new())
                } else {
                    Err(())
                }
            }),
            fs,
        };
        assert_eq!(probe_wsl_state(&installed_not_running), "not-running");
    }

    #[test]
    fn homes_require_marker_data() {
        let home = "\\\\wsl$\\Ubuntu\\home\\kai";
        let claude_marker = wsl_home_path(home, ".claude/projects");
        let files: Vec<&str> = vec![Box::leak(claude_marker.into_boxed_str())];
        let home_root = "\\\\wsl$\\Ubuntu\\home";
        let fs = mem_fs(&files, &[(home_root, &["kai"])]);
        let deps = win32_deps(fs, &["Ubuntu"]);
        let homes = wsl_usage_homes(&deps);
        assert_eq!(homes, vec![home.to_string()]);
        assert_eq!(home_has_data(home, &deps.fs), vec!["claude"]);
    }

    #[test]
    fn mcode_profile_dirs_mark_minimax_forks() {
        let home = "\\\\wsl$\\Ubuntu\\root";
        let sessions = wsl_home_path(home, ".minimax-prod/v2/sessions");
        let files: Vec<&str> = vec![Box::leak(sessions.into_boxed_str())];
        let fs = mem_fs(&files, &[(home, &[".minimax-prod"])]);
        assert_eq!(home_has_data(home, &fs), vec!["mcode"]);
    }

    #[test]
    fn wsl_home_path_converts_separators() {
        assert_eq!(
            wsl_home_path("\\\\wsl$\\U\\root", ".claude/projects"),
            "\\\\wsl$\\U\\root\\.claude\\projects"
        );
    }

    #[tokio::test]
    async fn collect_merges_serial_scans_and_attributes_detected() {
        let home = "\\\\wsl$\\Ubuntu\\home\\kai";
        let marker = wsl_home_path(home, ".claude/projects");
        let files: Vec<&str> = vec![Box::leak(marker.into_boxed_str())];
        let fs = mem_fs(&files, &[("\\\\wsl$\\Ubuntu\\home", &["kai"])]);
        let deps = win32_deps(fs, &["Ubuntu"]);
        let options = WslCollectOptions {
            clients: "claude,reasonix",
            tracked_clients: "claude",
            all_time_since: "2020-01-01",
            command_timeout_ms: 1000,
            all_time_timeout_ms: 2000,
        };
        let json = serde_json::json!({"models": {}, "sessions": []});
        let outcome = collect_wsl_usage(
            &deps,
            &options,
            &move |_args, _clients, _timeout| {
                let json = json.clone();
                Box::pin(async move { Ok(json) })
            },
            |_periods, _home| {},
            None,
        )
        .await;
        assert_eq!(outcome.detected, vec!["claude"]);
        assert!(outcome.bundle.contains_key("today"));
    }

    #[tokio::test]
    async fn failing_home_scan_is_skipped_not_fatal() {
        let home = "\\\\wsl$\\Ubuntu\\home\\kai";
        let marker = wsl_home_path(home, ".claude/projects");
        let files: Vec<&str> = vec![Box::leak(marker.into_boxed_str())];
        let fs = mem_fs(&files, &[("\\\\wsl$\\Ubuntu\\home", &["kai"])]);
        let deps = win32_deps(fs, &["Ubuntu"]);
        let options = WslCollectOptions {
            clients: "claude",
            tracked_clients: "claude",
            all_time_since: "2020-01-01",
            command_timeout_ms: 1000,
            all_time_timeout_ms: 2000,
        };
        let outcome = collect_wsl_usage(
            &deps,
            &options,
            &|_args, _clients, _timeout| Box::pin(async move { Err(String::from("spawn failed")) }),
            |_periods, _home| {},
            None,
        )
        .await;
        // Marker attribution survives a failed scan; no tokens merge.
        assert_eq!(outcome.detected, vec!["claude"]);
    }
}
