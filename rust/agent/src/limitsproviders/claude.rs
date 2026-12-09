//! Claude limits provider.
//!
//! The headless lane is the OAuth credential plus Claude CLI fallback. Managed
//! Web accounts are settings-owned UI state and are not injected by agent.js;
//! the module still owns OAuth identity/cache, credential write-back, request
//! shape and local CLI quota parsing exactly as the shared JS contract.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::io::AsyncReadExt;

const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const CLAUDE_PROFILE_URL: &str = "https://api.anthropic.com/api/oauth/profile";
const CLAUDE_RESET_GRANTS_QUERY: &str = "cedar_ember=1";
const CLAUDE_CLI_USER_AGENT: &str = "claude-cli/2.1.280 (external, cli)";
const CLAUDE_OAUTH_TOKEN_URL: &str = "https://console.anthropic.com/v1/oauth/token";
const CLAUDE_OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_REFRESH_LEEWAY_MS: f64 = 5.0 * 60.0 * 1000.0;
const CLAUDE_IDENTITY_CACHE_TTL_MS: f64 = 60.0 * 60.0 * 1000.0;
const CLAUDE_IDENTITY_CACHE_MAX_ENTRIES: usize = 16;
const CLAUDE_SESSION_WINDOW_MINUTES: f64 = 5.0 * 60.0;
const CLAUDE_WEEKLY_WINDOW_MINUTES: f64 = 7.0 * 24.0 * 60.0;
const CLAUDE_HTTP_TIMEOUT_MS: u64 = 12_000;
const CLAUDE_AUTH_STATUS_TIMEOUT_MS: u64 = 8_000;
const CLAUDE_VERSION_TIMEOUT_MS: u64 = 5_000;
const CLAUDE_PRINTED_TIMEOUT_MS: u64 = 30_000;
const CLAUDE_PTY_TIMEOUT_MS: u64 = 45_000;
const CLAUDE_STATUS_TIMEOUT_MS: u64 = 25_000;
const CLAUDE_PROCESS_MAX_OUTPUT: usize = 256 * 1024;
const CLAUDE_PROBE_ARGS: [&str; 7] = [
    "--allowed-tools",
    "",
    "--setting-sources",
    "user",
    "--settings",
    "{\"disableAllHooks\":true,\"disableDeepLinkRegistration\":\"disable\"}",
    "--strict-mcp-config",
];

const CLAUDE_PTY_PYTHON_SCRIPT: &str = r####"import errno, fcntl, json, os, pty, re, select, signal, stat, struct, subprocess, sys, termios, time
cmd = os.environ.get("TOKEN_MONITOR_CLAUDE_COMMAND_PATH", "claude")
cwd = os.environ.get("TOKEN_MONITOR_CLAUDE_PROBE_DIR") or os.getcwd()
timeout = float(os.environ.get("TOKEN_MONITOR_CLAUDE_CLI_TIMEOUT", "35"))
slash_command = os.environ.get("TOKEN_MONITOR_CLAUDE_SLASH_COMMAND", "/usage")
exit_marker = os.environ.get("TOKEN_MONITOR_CLAUDE_EXIT_MARKER_REGEX", "currentsession.*?[0-9]{1,3}(?:\\.[0-9]+)?%")
exit_pattern = re.compile(exit_marker) if exit_marker else None
# Check and pin the prepared cwd before allowing any workspace trust response.
try:
    directory = os.open(cwd, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    info = os.fstat(directory)
    if (info.st_uid != os.getuid() or (stat.S_IMODE(info.st_mode) & 0o777) != 0o700
            or str(info.st_dev) != os.environ["TOKEN_MONITOR_CLAUDE_PROBE_DEV"]
            or str(info.st_ino) != os.environ["TOKEN_MONITOR_CLAUDE_PROBE_INO"]):
        raise RuntimeError("Claude probe directory changed before launch")
    os.fchdir(directory)
    os.close(directory)
except (OSError, RuntimeError):
    sys.stderr.write("TOKEN_MONITOR_UNSAFE_PROBE: Claude probe directory changed before launch")
    sys.exit(78)
# Version and printed usage share the same isolated interpreter and cwd pin.
# exec preserves the CLI exit status and pipes, without opening a terminal.
if os.environ.get("TOKEN_MONITOR_CLAUDE_NONINTERACTIVE") == "1":
    # execFile has no detached option: isolate ordinary wrapper descendants here.
    os.setsid()
    os.execvp(cmd, [cmd] + json.loads(os.environ["TOKEN_MONITOR_CLAUDE_PROBE_ARGS"]))
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 160, 0, 0))
proc = subprocess.Popen([cmd] + json.loads(os.environ["TOKEN_MONITOR_CLAUDE_PROBE_ARGS"]), stdin=slave, stdout=slave, stderr=slave, cwd=".", close_fds=True, start_new_session=True)
os.close(slave)
fcntl.fcntl(master, fcntl.F_SETFL, os.O_NONBLOCK)
ansi = re.compile(rb"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[()][A-Za-z0-9]|\x1b[78=>][^\x1b]*")
def compact(data):
    text = ansi.sub(b"", data).decode("utf-8", "ignore").lower()
    return re.sub(r"[^a-z0-9%]+", "", text)
def menu_text(data):
    # Ink can position words by column rather than outputting literal spaces.
    return ansi.sub(b"", re.sub(rb"\x1b\[[0-9]+[GC]", b" ", data)).decode("utf-8", "ignore")
def input_prompt(data):
    text = menu_text(data)
    return (re.search(r"Claude\s+Code\s+v[0-9]", text)
            and re.search(r"(?:^|[\r\n])\s*[❯›>][ \t\u00a0]*(?:[\r\n]|$)", text))
def write_master(data):
    try:
        os.write(master, data)
        return True
    except OSError:
        return False
buf = b""
start = time.time()
last_enter = 0
sent_cmd = False
matched_at = None
handled_prompts = set()
prompt_tokens = [
    "pressentertocontinue", "showplanusage", "showplan"
]
# Trust is a menu, not a press-Enter prompt. Wait for its complete rendering,
# observe the affirmative selection, then wait for the normal input prompt.
trust_state = "unseen"
trust_ready_at = None
trust_selection_end = 0
trust_confirm_end = 0
slash_bytes = (slash_command + "\r").encode("utf-8")
pty_closed = False
try:
    while time.time() - start < timeout:
        io_closed = False
        readable, _, _ = select.select([master], [], [], 0.08)
        if readable:
            try:
                chunk = os.read(master, 8192)
                if not chunk:
                    pty_closed = True
                    break
                buf += chunk
                if b"\x1b[6n" in buf[-32:] and not write_master(b"\x1b[1;1R"):
                    io_closed = True
            except BlockingIOError:
                pass
            except OSError as error:
                pty_closed = error.errno == errno.EIO
                break
        if io_closed:
            break
        scan = compact(buf[-20000:])
        now = time.time()
        if trust_state == "unseen" and any(token in scan for token in ("quicksafetycheck", "readytocodehere", "yesitrustthisfolder")):
            trust_state = "menu"
        if trust_state in ("menu", "selection", "confirmed"):
            text = menu_text(buf)
            if trust_state == "confirmed":
                if input_prompt(buf[trust_confirm_end:]):
                    trust_state = "done"
            elif ("yesitrustthisfolder" in scan and ("noexit" in scan or "nocontinuewithoutthesepermissions" in scan)
                    and ("entertoconfirm" in scan or "entertoselect" in scan)):
                # Claude 2.1.309 refuses confirmation for 150 ms after mount.
                # Allow the complete menu to settle without blocking PTY reads.
                if trust_ready_at is None:
                    trust_ready_at = now
                if now - trust_ready_at < 0.25:
                    continue
                choices = list(re.finditer(r"[❯›>] *(?:[0-9]+\. *)?(Yes, I trust this folder|No, exit|No, continue without these permissions)", text))
                if choices:
                    choice = choices[-1]
                    if choice.group(1) == "Yes, I trust this folder" and (trust_state == "menu" or choice.end() > trust_selection_end):
                        if not write_master(b"\r"):
                            break
                        trust_state = "confirmed"
                        trust_confirm_end = len(buf)
                    elif trust_state == "menu":
                        # Use the displayed order, never assume Yes is the default.
                        direction = b"\x1b[B" if text.rfind("Yes, I trust this folder") > choice.start() else b"\x1b[A"
                        if not write_master(direction):
                            break
                        trust_state = "selection"
                        trust_selection_end = choice.end()
            if trust_state != "done":
                continue
        prompt_token = next(
            (
                token for token in sorted(prompt_tokens, key=len, reverse=True)
                if token in scan and token not in handled_prompts
            ),
            None
        )
        if prompt_token is not None:
            if not write_master(b"\r"):
                io_closed = True
            else:
                handled_prompts.update(
                    token for token in prompt_tokens
                    if prompt_token.startswith(token)
                )
                last_enter = now
        if io_closed:
            break
        if not sent_cmd and now - start > 5 and input_prompt(buf):
            if not write_master(slash_bytes):
                break
            sent_cmd = True
            last_enter = now
        if sent_cmd and now - last_enter > 0.8:
            if not write_master(b"\r"):
                break
            last_enter = now
        if sent_cmd and exit_pattern is not None and exit_pattern.search(scan) and matched_at is None:
            matched_at = now
        if matched_at is not None and now - matched_at >= 2:
            break
    sys.stdout.buffer.write(buf)
finally:
    # Only propagate a failure that happened before our intentional shutdown.
    # Claude handles SIGTERM by exiting 143 even after a successful /usage.
    early_exit_code = proc.poll()
    # PTY EOF or EIO may precede a waitable child exit. Collect
    # that exit before sending SIGTERM; marker/timeout shutdown keeps using poll.
    if pty_closed and early_exit_code is None:
        try:
            early_exit_code = proc.wait(timeout=1)
        except subprocess.TimeoutExpired:
            pass
    write_master(b"/exit\r")
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except Exception:
        pass
    try:
        proc.wait(timeout=1)
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        proc.wait()
# A signal observed before our cleanup is a failure, not an intentional stop.
if early_exit_code is not None and early_exit_code < 0:
    early_exit_code = 128 - early_exit_code
if trust_state in ("menu", "selection", "confirmed") and not early_exit_code:
    raise RuntimeError("Claude workspace trust did not complete")
if not sent_cmd and early_exit_code is None:
    raise RuntimeError("Claude input prompt did not become ready")
sys.exit(early_exit_code if early_exit_code is not None else 0)"####;

#[derive(Clone)]
struct ClaudeEndpoints {
    usage: String,
    profile: String,
    token: String,
}

impl Default for ClaudeEndpoints {
    fn default() -> Self {
        Self {
            usage: String::from(CLAUDE_USAGE_URL),
            profile: String::from(CLAUDE_PROFILE_URL),
            token: String::from(CLAUDE_OAUTH_TOKEN_URL),
        }
    }
}

#[derive(Clone)]
struct ClaudeCredentials {
    source: &'static str,
    file_path: Option<PathBuf>,
    file_shape: Option<&'static str>,
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<f64>,
    account_label: String,
}

#[derive(Clone, Default)]
struct ClaudeIdentity {
    account_key: String,
    account_email: String,
    account_name: String,
}

struct ClaudeIdentityEntry {
    identity: ClaudeIdentity,
    resolved_at_ms: f64,
}

#[derive(Default)]
struct ClaudeRegistryState {
    identity_cache: Mutex<Vec<(String, ClaudeIdentityEntry)>>,
}

impl ClaudeRegistryState {
    fn cached_identity(
        &self,
        fingerprint: &str,
        now_ms: f64,
        allow_stale: bool,
    ) -> Option<ClaudeIdentity> {
        let mut cache = self.identity_cache.lock().ok()?;
        let index = cache.iter().position(|(key, _)| key == fingerprint)?;
        let fresh = now_ms - cache[index].1.resolved_at_ms <= CLAUDE_IDENTITY_CACHE_TTL_MS;
        if !allow_stale && !fresh {
            return None;
        }
        let (_, entry) = cache.remove(index);
        let identity = entry.identity.clone();
        cache.push((String::from(fingerprint), entry));
        Some(identity)
    }

    fn cache_identity(&self, fingerprint: &str, identity: ClaudeIdentity, now_ms: f64) {
        if identity.account_key.is_empty() {
            return;
        }
        if let Ok(mut cache) = self.identity_cache.lock() {
            if let Some(index) = cache.iter().position(|(key, _)| key == fingerprint) {
                cache.remove(index);
            }
            cache.push((
                String::from(fingerprint),
                ClaudeIdentityEntry {
                    identity,
                    resolved_at_ms: now_ms,
                },
            ));
            while cache.len() > CLAUDE_IDENTITY_CACHE_MAX_ENTRIES {
                cache.remove(0);
            }
        }
    }
}

#[derive(Debug)]
struct ClaudeFailure {
    status: &'static str,
    code: Option<&'static str>,
    cause_status: Option<&'static str>,
}

impl ClaudeFailure {
    fn new(status: &'static str) -> Self {
        Self {
            status,
            code: None,
            cause_status: None,
        }
    }

    fn coded(status: &'static str, code: &'static str) -> Self {
        Self {
            status,
            code: Some(code),
            cause_status: None,
        }
    }

    fn identity_lookup_failed(cause: &ClaudeFailure) -> Self {
        Self {
            status: "unavailable",
            code: Some("CLAUDE_IDENTITY_UNAVAILABLE"),
            cause_status: Some(cause.status),
        }
    }
}

fn claude_error_row(status: &str, updated_at: &str) -> Value {
    limitscore_rs::port::normalize_limit_provider(json!({
        "provider": "claude",
        "status": status,
        "updatedAt": updated_at,
        "windows": []
    }))
    .expect("internally constructed claude row must normalize")
}

fn claude_endpoint_base(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

fn claude_usage_url(base: &str) -> String {
    let separator = if base.contains('?') { "&" } else { "?" };
    format!("{base}{separator}{CLAUDE_RESET_GRANTS_QUERY}")
}

fn js_truthy_string(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if !jssemantics::truthy(value) {
        return None;
    }
    let text = js_string_or_empty(Some(value));
    (!text.is_empty()).then_some(text)
}

fn claude_normalize_expires(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if value.is_null() || value.as_str().is_some_and(str::is_empty) {
        return None;
    }
    if let Some(number) = value.as_f64() {
        if !number.is_finite() {
            return None;
        }
        return Some(
            (if number > 20_000_000_000.0 {
                number
            } else {
                number * 1000.0
            })
            .floor(),
        );
    }
    let text = js_string_or_empty(Some(value));
    jssemantics::parse_lenient_date_ms(&text).map(|ms| ms as f64)
}

fn claude_extract_oauth(credentials: &Value) -> Option<&Value> {
    for key in ["claudeAiOauth", "oauth"] {
        if let Some(value) = credentials.get(key)
            && jssemantics::truthy(value)
        {
            return Some(value);
        }
    }
    jssemantics::truthy(credentials).then_some(credentials)
}

fn clean_plan_text_without_prefixes(text: &str) -> String {
    let raw = trim_js(text);
    if raw.is_empty() || raw.contains('@') {
        return String::new();
    }
    let mut collapsed = String::new();
    let mut pending_space = false;
    for char in raw.chars() {
        if js_whitespace(char) || char == '_' || char == '-' {
            pending_space = !collapsed.is_empty();
        } else {
            if pending_space {
                collapsed.push(' ');
                pending_space = false;
            }
            collapsed.extend(char.to_lowercase());
        }
    }
    trim_js(&collapsed).to_string()
}

fn claude_rate_limit_tier_label(rate_limit_tier: &str) -> String {
    let raw = clean_plan_text_without_prefixes(rate_limit_tier);
    if raw.is_empty() {
        return String::new();
    }
    let words: Vec<&str> = raw
        .split(js_whitespace)
        .filter(|word| !word.is_empty() && !["default", "claude", "ai", "raven"].contains(word))
        .collect();
    if words.is_empty() {
        String::new()
    } else {
        plan_label_from_parts(&[&words.join(" ")])
    }
}

fn claude_plan_label_from_parts(subscription_type: &str, rate_limit_tier: &str) -> String {
    let subscription_label = plan_label_from_parts(&[subscription_type]);
    let tier_label = claude_rate_limit_tier_label(rate_limit_tier);
    let tier_is_max_multiplier = Regex::new(r"(?i)^Max\s+(?:5x|20x)$")
        .expect("valid max tier regex")
        .is_match(&tier_label);
    let label = if subscription_label == "Max" && tier_is_max_multiplier {
        tier_label
    } else if !subscription_label.is_empty() {
        subscription_label
    } else {
        tier_label
    };
    match label.as_str() {
        "Max 5x" => String::from("Max"),
        "Max 20x" => String::from("Ultra"),
        _ => label,
    }
}

fn claude_credentials_from_value(
    parsed: &Value,
    source: &'static str,
    file_path: Option<PathBuf>,
    file_shape: Option<&'static str>,
    identity_label: &str,
) -> Option<ClaudeCredentials> {
    let oauth = claude_extract_oauth(parsed)?;
    let access_token = js_truthy_string(oauth.get("accessToken"))?;
    let refresh_token = js_truthy_string(oauth.get("refreshToken"));
    let expires_at = claude_normalize_expires(oauth.get("expiresAt"));
    let subscription_type = js_string_or_empty(oauth.get("subscriptionType"));
    let rate_limit_tier = js_string_or_empty(oauth.get("rateLimitTier"));
    let account_label = claude_plan_label_from_parts(&subscription_type, &rate_limit_tier);
    let _ = (source, identity_label);
    Some(ClaudeCredentials {
        source,
        file_path,
        file_shape,
        access_token,
        refresh_token,
        expires_at,
        account_label,
    })
}

#[derive(Clone)]
struct ClaudeCredentialCandidate {
    path: PathBuf,
    identity_label: String,
}

fn claude_os_home(env: &HashMap<String, String>, platform: &str) -> Option<String> {
    if platform == "win32" {
        env.get("USERPROFILE")
            .or_else(|| {
                env.keys()
                    .find(|key| key.eq_ignore_ascii_case("userprofile"))
                    .and_then(|key| env.get(key))
            })
            .filter(|value| !value.is_empty())
            .cloned()
    } else {
        env.get("HOME")
            .filter(|value| !value.is_empty())
            .cloned()
            .or_else(claude_passwd_home)
    }
}

#[cfg(unix)]
fn claude_passwd_home() -> Option<String> {
    let passwd = unsafe { libc::getpwuid(libc::getuid()) };
    if passwd.is_null() || unsafe { (*passwd).pw_dir }.is_null() {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr((*passwd).pw_dir) }
        .to_string_lossy()
        .into_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(not(unix))]
fn claude_passwd_home() -> Option<String> {
    None
}

fn claude_native_credential_candidate(
    env: &HashMap<String, String>,
    platform: &str,
) -> Option<ClaudeCredentialCandidate> {
    if let Some(config_dir) = env
        .get("CLAUDE_CONFIG_DIR")
        .filter(|value| !value.is_empty())
    {
        return Some(ClaudeCredentialCandidate {
            path: Path::new(config_dir).join(".credentials.json"),
            identity_label: String::from("CLAUDE_CONFIG_DIR/.credentials.json"),
        });
    }
    let home = claude_os_home(env, platform)?;
    Some(ClaudeCredentialCandidate {
        path: Path::new(&home).join(".claude/.credentials.json"),
        identity_label: String::from("~/.claude/.credentials.json"),
    })
}

async fn claude_wsl_credential_candidates(
    env: &HashMap<String, String>,
    platform: &str,
) -> Vec<ClaudeCredentialCandidate> {
    if platform != "win32"
        || env
            .get("CLAUDE_CONFIG_DIR")
            .is_some_and(|value| !value.is_empty())
    {
        return Vec::new();
    }
    claude_running_wsl_distros()
        .await
        .into_iter()
        .flat_map(|distro| {
            let home_root = format!(r"\\wsl$\{distro}\home");
            let users = std::fs::read_dir(&home_root)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            users.into_iter().map(move |user| {
                let path = format!(r"\\wsl$\{distro}\home\{user}\.claude\.credentials.json");
                let label = format!(
                    "wsl:{}",
                    path[7..].trim_end_matches(r"\.claude\.credentials.json")
                );
                ClaudeCredentialCandidate {
                    path: PathBuf::from(path),
                    identity_label: label,
                }
            })
        })
        .collect()
}

#[cfg(not(windows))]
async fn claude_running_wsl_distros() -> Vec<String> {
    Vec::new()
}

#[cfg(windows)]
async fn claude_running_wsl_distros() -> Vec<String> {
    let installed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .status(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .map(|status| status.success())
    .unwrap_or(false);
    if !installed {
        return Vec::new();
    }
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::process::Command::new("wsl.exe")
            .args(["--list", "--quiet", "--running"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x08000000)
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok);
    let Some(output) = output.filter(|output| output.status.success()) else {
        return Vec::new();
    };
    let bytes = output.stdout;
    let utf16 = bytes.contains(&0) || bytes.starts_with(&[0xff, 0xfe]);
    let text = if utf16 {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    text.lines()
        .map(|line| line.replace('\0', "").trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

fn rank_claude_credential_files(
    candidates: &[ClaudeCredentialCandidate],
) -> Vec<ClaudeCredentialCandidate> {
    let mut ranked: Vec<(f64, usize, ClaudeCredentialCandidate)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, candidate)| {
            let modified = std::fs::metadata(&candidate.path)
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs_f64() * 1000.0)?;
            Some((modified, index, candidate.clone()))
        })
        .collect();
    ranked.sort_by(|left, right| right.0.total_cmp(&left.0).then(left.1.cmp(&right.1)));
    ranked
        .into_iter()
        .map(|(_, _, candidate)| candidate)
        .collect()
}

async fn read_claude_keychain_secret(
    platform: &str,
    timeout: std::time::Duration,
) -> Option<String> {
    if platform != "darwin" {
        return None;
    }
    let mut child = tokio::process::Command::new("security")
        .args([
            "find-generic-password",
            "-s",
            "Claude Code-credentials",
            "-w",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout_pipe = child.stdout.take()?;
    let stdout_task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        let mut pipe = stdout_pipe;
        let _ = pipe.read_to_end(&mut bytes).await;
        bytes
    });
    let wait = tokio::time::timeout(timeout, child.wait()).await;
    if wait.is_err() {
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            unsafe {
                let _ = libc::kill(pid as i32, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        let _ = child.start_kill();
        let _ = child.wait().await;
        stdout_task.abort();
        return None;
    }
    let status = wait.ok()?.ok()?;
    let bytes = stdout_task.await.unwrap_or_default();
    if !status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes).trim().to_string();
    (!text.is_empty()).then_some(text)
}

async fn read_claude_credentials(
    env: &HashMap<String, String>,
    platform: &str,
    os_stores: bool,
) -> Result<ClaudeCredentials, ClaudeFailure> {
    if let Some(access_token) = env
        .get("CLAUDE_CODE_OAUTH_TOKEN")
        .filter(|token| !token.is_empty())
    {
        return Ok(ClaudeCredentials {
            source: "env",
            file_path: None,
            file_shape: None,
            access_token: access_token.clone(),
            refresh_token: None,
            expires_at: None,
            account_label: String::new(),
        });
    }

    let mut candidates = Vec::new();
    if let Some(native) = claude_native_credential_candidate(env, platform) {
        candidates.push(native);
    }
    candidates.extend(claude_wsl_credential_candidates(env, platform).await);
    for candidate in rank_claude_credential_files(&candidates) {
        let Ok(text) = std::fs::read_to_string(&candidate.path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let file_shape = if parsed.get("claudeAiOauth").is_some_and(jssemantics::truthy) {
            Some("claudeAiOauth")
        } else {
            Some("root")
        };
        if let Some(credentials) = claude_credentials_from_value(
            &parsed,
            "file",
            Some(candidate.path),
            file_shape,
            &candidate.identity_label,
        ) {
            return Ok(credentials);
        }
    }

    if !os_stores {
        return Err(ClaudeFailure::new("notConfigured"));
    }
    if platform == "win32" {
        if let Some(text) = read_claude_wincred_secret(env).await
            && let Ok(value) = serde_json::from_str::<Value>(&text)
            && let Some(credentials) = claude_credentials_from_value(
                &value,
                "wincred",
                None,
                None,
                "wincred:Claude Code-credentials",
            )
        {
            return Ok(credentials);
        }
    } else if platform == "darwin"
        && let Some(text) =
            read_claude_keychain_secret(platform, context_free_keychain_timeout()).await
    {
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return Err(ClaudeFailure::new("unavailable"));
        };
        if let Some(credentials) = claude_credentials_from_value(
            &value,
            "keychain",
            None,
            None,
            "keychain:Claude Code-credentials",
        ) {
            return Ok(credentials);
        }
    }
    Err(ClaudeFailure::new("notConfigured"))
}

fn env_value<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a String> {
    env.get(name).or_else(|| {
        env.keys()
            .find(|key| key.eq_ignore_ascii_case(name))
            .and_then(|key| env.get(key))
    })
}

fn context_free_keychain_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(5)
}

#[cfg(not(windows))]
async fn read_claude_wincred_secret(_env: &HashMap<String, String>) -> Option<String> {
    None
}

#[cfg(windows)]
async fn read_claude_wincred_secret(env: &HashMap<String, String>) -> Option<String> {
    read_windows_claude_credential_secret(env)
}

#[cfg(windows)]
fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn decode_windows_credential_blob(blob: *mut u8, size: u32) -> Option<String> {
    if blob.is_null() || size == 0 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(blob, size as usize) };
    let utf8 = String::from_utf8_lossy(bytes)
        .trim_end_matches('\0')
        .trim()
        .to_string();
    let utf16 = if bytes.len() % 2 == 0 {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
            .collect();
        String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .trim()
            .to_string()
    } else {
        String::new()
    };
    let looks_json = |text: &str| {
        let trimmed = text.trim_start();
        trimmed.starts_with('{') || trimmed.starts_with('[') || text.contains("accessToken")
    };
    if looks_json(&utf8) {
        Some(utf8)
    } else if looks_json(&utf16) {
        Some(utf16)
    } else if !utf8.is_empty() {
        Some(utf8)
    } else {
        (!utf16.is_empty()).then_some(utf16)
    }
}

#[cfg(windows)]
fn read_windows_claude_credential_secret(env: &HashMap<String, String>) -> Option<String> {
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
    };
    let service = "Claude Code-credentials";
    let mut targets = vec![String::from(service)];
    for key in ["USER", "USERNAME"] {
        if let Some(value) = env_value(env, key).filter(|value| !value.is_empty()) {
            targets.push(format!("{service}:{value}"));
            targets.push(format!("{service}/{value}"));
        }
    }
    let mut seen_targets = HashSet::new();
    targets.retain(|target| seen_targets.insert(target.clone()));
    for target in targets {
        let wide = wide_null(&target);
        let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
        let ok = unsafe { CredReadW(wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 || credential.is_null() {
            continue;
        }
        let text = unsafe {
            let credential_ref = &*credential;
            decode_windows_credential_blob(
                credential_ref.CredentialBlob,
                credential_ref.CredentialBlobSize,
            )
        };
        unsafe { CredFree(credential.cast()) };
        if text.as_deref().is_some_and(|value| !value.is_empty()) {
            return text;
        }
    }
    None
}

fn claude_identity_fingerprint(credentials: &ClaudeCredentials) -> String {
    let secret = credentials
        .refresh_token
        .as_deref()
        .unwrap_or(&credentials.access_token);
    hash_key(&["claude-oauth-identity-cache", credentials.source, secret])
}

fn claude_stable_identity(account_id: &str, organization_id: &str, email: &str) -> String {
    if !account_id.is_empty() && !organization_id.is_empty() {
        format!("account:{account_id}:organization:{organization_id}")
    } else if !account_id.is_empty() {
        format!("account:{account_id}")
    } else if !organization_id.is_empty() {
        format!("organization:{organization_id}")
    } else {
        String::from(email)
    }
}

fn first_truthy_js_string(values: &[Option<&Value>]) -> String {
    values
        .iter()
        .flatten()
        .find_map(|value| js_truthy_string(Some(*value)))
        .unwrap_or_default()
}

fn claude_oauth_account_identity(profile: &Value) -> Result<ClaudeIdentity, ClaudeFailure> {
    let empty = json!({});
    let account = profile
        .get("account")
        .filter(|value| value.is_object())
        .unwrap_or(&empty);
    let organization = profile
        .get("organization")
        .filter(|value| value.is_object())
        .unwrap_or(&empty);
    let account_id = trim_js(&first_truthy_js_string(&[
        account.get("uuid"),
        account.get("id"),
        profile.get("account_uuid"),
    ]))
    .to_string();
    let organization_id = trim_js(&first_truthy_js_string(&[
        organization.get("uuid"),
        organization.get("id"),
        profile.get("organization_uuid"),
    ]))
    .to_string();
    let account_email = trim_js(&first_truthy_js_string(&[
        account.get("email"),
        account.get("email_address"),
        profile.get("email"),
        profile.get("email_address"),
    ]))
    .to_lowercase();
    let account_name = trim_js(&first_truthy_js_string(&[
        account.get("display_name"),
        account.get("full_name"),
        account.get("name"),
        organization.get("display_name"),
        organization.get("name"),
    ]))
    .to_string();
    let stable = claude_stable_identity(&account_id, &organization_id, &account_email);
    if stable.is_empty() {
        return Err(ClaudeFailure::coded(
            "unavailable",
            "CLAUDE_IDENTITY_UNAVAILABLE",
        ));
    }
    Ok(ClaudeIdentity {
        account_key: hash_key(&["claude-account", &stable]),
        account_email,
        account_name,
    })
}

fn token_monitor_user_agent() -> String {
    format!(
        "token-monitor/{} (+https://github.com/Javis603/token-monitor)",
        crate::hostmeta::app_version()
    )
}

fn claude_headers(access_token: &str, profile: bool) -> Vec<(&'static str, Vec<u8>)> {
    let mut headers = vec![
        ("accept", b"application/json".to_vec()),
        (
            "authorization",
            format!("Bearer {access_token}").into_bytes(),
        ),
    ];
    if profile {
        headers.push(("user-agent", token_monitor_user_agent().into_bytes()));
    } else {
        headers.push(("anthropic-beta", b"oauth-2025-04-20".to_vec()));
        headers.push(("user-agent", CLAUDE_CLI_USER_AGENT.as_bytes().to_vec()));
    }
    headers
}

fn claude_status_from_http(status: u16) -> &'static str {
    match status {
        401 => "unauthorized",
        429 => "sourceRateLimited",
        _ => "unavailable",
    }
}

async fn claude_get_json(
    http: &ProbeHttp,
    url: &str,
    access_token: &str,
    profile: bool,
    context: &ProbeContext,
) -> Result<Value, ClaudeFailure> {
    if context.cancel.is_cancelled() {
        return Err(ClaudeFailure::new("error"));
    }
    let task = async {
        let headers = claude_headers(access_token, profile);
        let response = http
            .send_get_byte_headers(url, &headers, context)
            .await
            .map_err(|_| ClaudeFailure::new("unavailable"))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let _ = ProbeHttp::read_text(response, context).await;
            return Err(ClaudeFailure::new(claude_status_from_http(status)));
        }
        ProbeHttp::read_json(response, context)
            .await
            .map_err(|_| ClaudeFailure::new("unavailable"))
    };
    tokio::time::timeout(
        std::time::Duration::from_millis(CLAUDE_HTTP_TIMEOUT_MS),
        task,
    )
    .await
    .map_err(|_| ClaudeFailure::coded("unavailable", "REQUEST_TIMEOUT"))?
}

fn claude_value_from_aliases<'a>(payload: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    if !payload.is_object() {
        return None;
    }
    for key in keys {
        if let Some(value) = payload.get(*key)
            && !value.is_null()
        {
            return Some(value);
        }
    }
    None
}

fn claude_optional_window(payload: &Value, keys: &[&str]) -> Option<Value> {
    claude_value_from_aliases(payload, keys)
        .filter(|value| value.is_object())
        .cloned()
}

fn claude_used_percent_raw(payload: &Value) -> Value {
    claude_value_from_aliases(payload, &["usedPercent", "used_percent"])
        .or_else(|| claude_value_from_aliases(payload, &["utilization", "percent"]))
        .cloned()
        .unwrap_or(Value::Null)
}

fn claude_reset_raw(payload: &Value) -> Value {
    claude_value_from_aliases(payload, &["resets_at", "resetsAt"])
        .cloned()
        .unwrap_or(Value::Null)
}

fn claude_usage_window(kind: &str, payload: Option<&Value>) -> Option<Value> {
    let payload = payload?;
    Some(json!({
        "kind": kind,
        "usedPercent": claude_used_percent_raw(payload),
        "resetsAt": claude_reset_raw(payload)
    }))
}

fn claude_money(value: Option<&Value>) -> Option<(f64, Option<String>)> {
    let value = value?;
    if !value.is_object() {
        return None;
    }
    let minor = jssemantics::to_number(claude_value_from_aliases(
        value,
        &["amount_minor", "amountMinor"],
    )?);
    if !minor.is_finite() {
        return None;
    }
    let exponent = claude_value_from_aliases(value, &["exponent"])
        .map(jssemantics::to_number)
        .unwrap_or(f64::NAN);
    let scale = if exponent.is_finite() {
        10f64.powf(exponent)
    } else {
        100.0
    };
    let currency = trim_js(
        &claude_value_from_aliases(value, &["currency"])
            .map(jssemantics::string_convert)
            .unwrap_or_default(),
    )
    .to_uppercase();
    Some((minor / scale, (!currency.is_empty()).then_some(currency)))
}

fn claude_extra_money(extra: Option<&Value>, key: &str) -> Option<f64> {
    let extra = extra?;
    let raw = jssemantics::to_number(claude_value_from_aliases(extra, &[key])?);
    if !raw.is_finite() {
        return None;
    }
    let places = claude_value_from_aliases(extra, &["decimal_places", "decimalPlaces"])
        .map(jssemantics::to_number)
        .unwrap_or(f64::NAN);
    let places = if places.is_finite() && places >= 0.0 {
        places
    } else {
        2.0
    };
    Some(raw / 10f64.powf(places))
}

fn claude_usage_credits_window(usage: &Value) -> Option<Value> {
    let spend = claude_optional_window(usage, &["spend"]);
    let extra = claude_optional_window(usage, &["extra_usage", "extraUsage"]);
    let enabled = spend
        .as_ref()
        .and_then(|value| claude_value_from_aliases(value, &["enabled"]))
        .and_then(Value::as_bool)
        == Some(true)
        || extra
            .as_ref()
            .and_then(|value| claude_value_from_aliases(value, &["is_enabled", "isEnabled"]))
            .and_then(Value::as_bool)
            == Some(true);
    if !enabled {
        return None;
    }
    let spend_used = spend
        .as_ref()
        .and_then(|value| claude_money(value.get("used")))
        .map(|money| money.0);
    let spend_currency = spend
        .as_ref()
        .and_then(|value| claude_money(value.get("used")))
        .and_then(|money| money.1);
    let spend_limit_pair = spend
        .as_ref()
        .and_then(|value| claude_money(value.get("limit")));
    let spend_limit = spend_limit_pair.as_ref().map(|money| money.0);
    let extra_used = claude_extra_money(extra.as_ref(), "used_credits");
    let extra_limit = claude_extra_money(extra.as_ref(), "monthly_limit");
    let used = spend_used.or(extra_used)?;
    let limit = spend_limit.or(extra_limit);
    let currency = spend_currency.unwrap_or_else(|| {
        let extra_currency = trim_js(
            &extra
                .as_ref()
                .and_then(|value| claude_value_from_aliases(value, &["currency"]))
                .map(jssemantics::string_convert)
                .unwrap_or_default(),
        )
        .to_uppercase();
        if extra_currency.is_empty() {
            String::from("USD")
        } else {
            extra_currency
        }
    });
    Some(json!({
        "kind": "billing",
        "metric": "spend",
        "label": "Usage credits",
        "used": number_json(used),
        "limit": limit.map_or(Value::Null, number_json),
        "currency": currency,
        "showMeter": limit.is_some()
    }))
}

fn claude_reset_credits(usage: &Value, now_ms: f64) -> Option<Value> {
    let block = usage.get("cedar_ember")?.as_object()?;
    let grants = block.get("grants")?.as_array()?;
    let mut available_count = 0.0;
    let mut expirations = Vec::new();
    let mut detail = Vec::new();
    for grant in grants {
        let resets_left = jssemantics::to_number(grant.get("resets_left").unwrap_or(&Value::Null));
        if resets_left.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            continue;
        }
        let ends_at = js_truthy_string(grant.get("ends_at"));
        let ends_ms = ends_at
            .as_deref()
            .and_then(jssemantics::parse_lenient_date_ms);
        if ends_ms.is_some_and(|ms| (ms as f64) <= now_ms) {
            continue;
        }
        available_count += resets_left.floor();
        if let Some(ms) = ends_ms {
            expirations.push((ms, grant.get("ends_at").cloned().unwrap_or(Value::Null)));
        }
        let mut detail_entry = Map::new();
        for (wire, source) in [
            ("id", "id"),
            ("label", "label"),
            ("resetsLeft", "resets_left"),
            ("resetsTotal", "resets_total"),
            ("startsAt", "starts_at"),
            ("endsAt", "ends_at"),
            ("clears", "clears"),
            ("usableNow", "usable_now"),
            ("useRequiresLimit", "use_requires_limit"),
            ("paused", "paused"),
        ] {
            if let Some(value) = grant.get(source) {
                detail_entry.insert(String::from(wire), value.clone());
            }
        }
        detail.push(Value::Object(detail_entry));
    }
    if detail.is_empty() {
        return None;
    }
    expirations.sort_by_key(|left| left.0);
    Some(json!({
        "availableCount": number_json(available_count),
        "nextExpiresAt": expirations.first().map_or(Value::Null, |(_, text)| text.clone()),
        "expirations": expirations.into_iter().map(|(_, text)| text).collect::<Vec<_>>(),
        "grants": detail
    }))
}

fn claude_map_usage_to_provider(
    usage: &Value,
    identity: &ClaudeIdentity,
    credentials: &ClaudeCredentials,
    updated_at: &str,
    now_ms: f64,
) -> Result<Value, ClaudeFailure> {
    let mut windows = Vec::new();
    if let Some(window) = claude_usage_window(
        "session",
        claude_value_from_aliases(usage, &["five_hour", "fiveHour"]),
    ) {
        windows.push(window);
    }
    if let Some(window) = claude_usage_window(
        "weekly",
        claude_value_from_aliases(usage, &["seven_day", "sevenDay"]),
    ) {
        windows.push(window);
    }
    if let Some(limits) = usage.get("limits").and_then(Value::as_array) {
        for limit in limits {
            if limit.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
                continue;
            }
            let display_name_raw = js_string_or_empty(
                limit
                    .get("scope")
                    .and_then(|scope| scope.get("model"))
                    .and_then(|model| model.get("display_name")),
            );
            let display_name = trim_js(&display_name_raw);
            if !display_name.eq_ignore_ascii_case("fable") {
                continue;
            }
            windows.push(json!({
                "kind": "weekly",
                "label": display_name,
                "usedPercent": claude_used_percent_raw(limit),
                "resetsAt": claude_reset_raw(limit)
            }));
            break;
        }
    }

    if let Some(credits) = claude_usage_credits_window(usage) {
        windows.push(credits);
    }
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("claude"));
    input.insert(String::from("source"), json!("oauth"));
    input.insert(String::from("status"), json!("ok"));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    if !identity.account_key.is_empty() {
        input.insert(String::from("accountKey"), json!(identity.account_key));
    }
    if !identity.account_email.is_empty() {
        input.insert(String::from("accountEmail"), json!(identity.account_email));
    }
    if !identity.account_name.is_empty() {
        input.insert(String::from("accountName"), json!(identity.account_name));
    }
    if !credentials.account_label.is_empty() {
        input.insert(
            String::from("accountLabel"),
            json!(credentials.account_label),
        );
    }
    if let Some(reset_credits) = claude_reset_credits(usage, now_ms) {
        input.insert(String::from("resetCredits"), reset_credits);
    }
    limitscore_rs::port::normalize_limit_provider(Value::Object(input))
        .map_err(|_| ClaudeFailure::new("unavailable"))
}

async fn claude_post_form(
    http: &ProbeHttp,
    url: &str,
    form: &str,
    context: &ProbeContext,
) -> Result<Value, ClaudeFailure> {
    if context.cancel.is_cancelled() {
        return Err(ClaudeFailure::new("error"));
    }
    let task = async {
        let client = http
            .client
            .as_ref()
            .map_err(|_| ClaudeFailure::new("unavailable"))?
            .clone();
        let request = client
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .header("user-agent", token_monitor_user_agent())
            .body(String::from(form));
        let response = tokio::select! {
            () = context.cancel.cancelled() => return Err(ClaudeFailure::new("error")),
            result = request.send() => result.map_err(|_| ClaudeFailure::new("unavailable"))?,
        };
        let status = response.status().as_u16();
        if status == 400 || status == 401 {
            return Err(ClaudeFailure::new("unauthorized"));
        }
        if status == 429 {
            return Err(ClaudeFailure::new("sourceRateLimited"));
        }
        if !(200..300).contains(&status) {
            return Err(ClaudeFailure::new("unavailable"));
        }
        let bytes = tokio::select! {
            () = context.cancel.cancelled() => return Err(ClaudeFailure::new("error")),
            result = response.bytes() => result.map_err(|_| ClaudeFailure::new("unavailable"))?,
        };
        serde_json::from_slice(&bytes).map_err(|_| ClaudeFailure::new("unavailable"))
    };
    tokio::time::timeout(
        std::time::Duration::from_millis(CLAUDE_HTTP_TIMEOUT_MS),
        task,
    )
    .await
    .map_err(|_| ClaudeFailure::coded("unavailable", "REQUEST_TIMEOUT"))?
}

fn form_escape(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'*' | b'-' | b'.' | b'_') {
            out.push(char::from(byte));
        } else if byte == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn refresh_claude_access_token(
    refresh_token: &str,
    http: &ProbeHttp,
    endpoints: &ClaudeEndpoints,
    context: &ProbeContext,
) -> Result<(String, Option<String>, Option<f64>), ClaudeFailure> {
    let body = format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}",
        form_escape(refresh_token),
        CLAUDE_OAUTH_CLIENT_ID
    );
    let json =
        claude_post_form(http, claude_endpoint_base(&endpoints.token), &body, context).await?;
    let access_token = match json.get("access_token") {
        None => String::from("undefined"),
        Some(Value::Null) => String::from("null"),
        Some(value) => jssemantics::string_convert(value),
    };
    let refresh = js_truthy_string(json.get("refresh_token"));
    let expires_in = jssemantics::to_number(json.get("expires_in").unwrap_or(&Value::Null));
    let lifetime = if expires_in != 0.0 && !expires_in.is_nan() {
        expires_in
    } else {
        3600.0
    };
    let expires_at = Some(wall_now_ms() + lifetime.max(60.0) * 1000.0);
    Ok((access_token, refresh, expires_at))
}

async fn persist_claude_refresh(
    credentials: &ClaudeCredentials,
    access_token: &str,
    refresh_token: Option<&str>,
    expires_at: Option<f64>,
) -> Result<(), ClaudeFailure> {
    if credentials.source != "file" {
        return Ok(());
    }
    let Some(file_path) = &credentials.file_path else {
        return Ok(());
    };
    let text = std::fs::read_to_string(file_path).map_err(|_| ClaudeFailure::new("unavailable"))?;
    let mut existing: Value =
        serde_json::from_str(&text).map_err(|_| ClaudeFailure::new("unavailable"))?;
    let shape = credentials.file_shape.unwrap_or("root");
    let oauth = if shape == "root" {
        &mut existing
    } else {
        if !existing.get(shape).is_some_and(Value::is_object) {
            existing[shape] = json!({});
        }
        existing
            .get_mut(shape)
            .filter(|value| value.is_object())
            .ok_or_else(|| ClaudeFailure::new("unavailable"))?
    };
    oauth["accessToken"] = json!(access_token);
    if let Some(refresh_token) = refresh_token {
        oauth["refreshToken"] = json!(refresh_token);
    }
    if let Some(expires_at) = expires_at {
        oauth["expiresAt"] = number_json(expires_at);
    }
    let mut serialized =
        serde_json::to_string_pretty(&existing).map_err(|_| ClaudeFailure::new("unavailable"))?;
    serialized.push('\n');
    let tmp = file_path.with_file_name(format!(
        "{}.tmp-{}-{}",
        file_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(".credentials.json"),
        std::process::id(),
        wall_now_ms() as u128
    ));
    let result = (|| {
        {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&tmp)
                .map_err(|_| ClaudeFailure::new("unavailable"))?;
            use std::io::Write;
            file.write_all(serialized.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|_| ClaudeFailure::new("unavailable"))?;
        }
        std::fs::rename(&tmp, file_path).map_err(|_| ClaudeFailure::new("unavailable"))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

async fn refresh_claude_credentials(
    credentials: &ClaudeCredentials,
    env: &HashMap<String, String>,
    platform: &str,
    http: &ProbeHttp,
    endpoints: &ClaudeEndpoints,
    context: &ProbeContext,
    os_stores: bool,
) -> Result<ClaudeCredentials, ClaudeFailure> {
    if platform == "darwin" {
        // Claude Code owns keychain/file renewal on macOS. Trigger the same
        // `/status` PTY lane, then re-read whichever credential store won.
        let _ = touch_claude_auth_path(env, platform, context).await;
        let fresh = read_claude_credentials(env, platform, os_stores).await?;
        if fresh.access_token.is_empty() || fresh.access_token == credentials.access_token {
            return Err(ClaudeFailure::new("unauthorized"));
        }
        return Ok(fresh);
    }
    let Some(refresh_token) = credentials.refresh_token.clone() else {
        return Err(ClaudeFailure::new("unauthorized"));
    };
    let (access_token, new_refresh, expires_at) =
        refresh_claude_access_token(&refresh_token, http, endpoints, context).await?;
    let _ = persist_claude_refresh(
        credentials,
        &access_token,
        new_refresh.as_deref(),
        expires_at,
    )
    .await;
    Ok(ClaudeCredentials {
        access_token,
        refresh_token: new_refresh.or(Some(refresh_token)),
        expires_at,
        ..credentials.clone()
    })
}

fn strip_ansi_codes(text: &str) -> String {
    let csi = Regex::new("\x1b\\[[0-9;?]*[ -/]*[@-~]").expect("valid ansi regex");
    let charset = Regex::new("\x1b[()][A-Za-z0-9]").expect("valid ansi regex");
    let controls = Regex::new("\x1b[78=>][^\x1b]*").expect("valid ansi regex");
    let text = csi.replace_all(text, "");
    let text = charset.replace_all(&text, "");
    controls.replace_all(&text, "").into_owned()
}

fn normalize_for_label_search(text: &str) -> String {
    text.chars()
        .filter(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || *char == '%')
        .collect()
}

fn claude_quota_section(line: &str) -> &'static str {
    let normalized = normalize_for_label_search(&line.to_lowercase());
    if normalized.starts_with("currentsession") {
        return "session";
    }
    if !normalized.starts_with("currentweek") {
        return "";
    }
    let suffix = &normalized["currentweek".len()..];
    if suffix.is_empty()
        || suffix.starts_with("allmodels")
        || suffix
            .chars()
            .next()
            .is_some_and(|char| char.is_ascii_digit())
    {
        "weekly"
    } else {
        "other-weekly"
    }
}

fn line_percent_left(line: &str) -> Option<f64> {
    let regex = Regex::new(r"([0-9]{1,3}(?:\.[0-9]+)?)\s*%").expect("valid percent regex");
    let captures = regex.captures(line)?;
    let number = captures
        .get(1)?
        .as_str()
        .parse::<f64>()
        .ok()?
        .clamp(0.0, 100.0);
    let lower = line.to_lowercase();
    if lower.contains("used") || lower.contains("spent") || lower.contains("consumed") {
        Some(100.0 - number)
    } else if lower.contains("left") || lower.contains("remaining") || lower.contains("available") {
        Some(number)
    } else {
        None
    }
}

fn extract_claude_percent(lines: &[&str], section: &str) -> Option<f64> {
    for (index, line) in lines.iter().enumerate() {
        if claude_quota_section(line) != section {
            continue;
        }
        for offset in 0..12.min(lines.len() - index) {
            let candidate = lines[index + offset];
            if offset > 0 && !claude_quota_section(candidate).is_empty() {
                break;
            }
            if let Some(percent) = line_percent_left(candidate) {
                return Some(percent.round());
            }
        }
    }
    None
}

fn clean_claude_reset_line(line: &str) -> String {
    let regex = Regex::new(r"(?i)resets[^\r\n]*").expect("valid reset regex");
    let Some(found) = regex.find(line) else {
        return String::new();
    };
    let mut text = found.as_str().to_string();
    text = Regex::new(r"\([^)]*\)?")
        .unwrap()
        .replace_all(&text, "")
        .into_owned();
    let lower = text.to_lowercase();
    if let Some(prefix_len) = if lower.starts_with("resets") {
        Some(6)
    } else if lower.starts_with("reset") {
        Some(5)
    } else {
        None
    } && lower[prefix_len..]
        .chars()
        .next()
        .is_some_and(|char| !char.is_whitespace() && char != ':')
    {
        text.insert(prefix_len, ' ');
    }
    text = Regex::new(r"(?i)\b(jan|feb|mar|apr|may|jun|jul|aug|sept?|oct|nov|dec)(\d{1,2})")
        .unwrap()
        .replace_all(&text, "$1 $2")
        .into_owned();
    text = Regex::new(r"(?i)(\d{1,2})(at)(\d{1,2})")
        .unwrap()
        .replace_all(&text, "$1 $2 $3")
        .into_owned();
    text = Regex::new(r"(?i)([a-z])(\d{1,2})(?::(\d{2}))?\s*(am|pm)\b")
        .unwrap()
        .replace_all(&text, "$1 $2$3$4")
        .into_owned();
    text = Regex::new(r"[)\s]+$")
        .unwrap()
        .replace_all(&text, "")
        .into_owned();
    Regex::new(r"\s+")
        .unwrap()
        .replace_all(&text, " ")
        .trim()
        .to_string()
}

fn extract_claude_reset(lines: &[&str], section: &str) -> String {
    for (index, line) in lines.iter().enumerate() {
        if claude_quota_section(line) != section {
            continue;
        }
        for offset in 0..14.min(lines.len() - index) {
            let candidate = lines[index + offset];
            if offset > 0 && !claude_quota_section(candidate).is_empty() {
                break;
            }
            let reset = clean_claude_reset_line(candidate);
            if !reset.is_empty() {
                return reset;
            }
        }
    }
    String::new()
}

fn all_claude_reset_lines(lines: &[&str]) -> Vec<String> {
    let mut section = "";
    let mut resets = Vec::new();
    for line in lines {
        let current = claude_quota_section(line);
        if !current.is_empty() {
            section = current;
        }
        if section != "session" && section != "weekly" {
            continue;
        }
        let reset = clean_claude_reset_line(line);
        if !reset.is_empty() && !resets.contains(&reset) {
            resets.push(reset);
        }
    }
    resets
}

fn claude_reset_shape(text: &str) -> &'static str {
    let mut raw = text.trim().to_string();
    raw = Regex::new(r"(?i)^resets?:?\s*")
        .unwrap()
        .replace(&raw, "")
        .into_owned();
    raw = Regex::new(r"\([^)]*\)")
        .unwrap()
        .replace_all(&raw, "")
        .into_owned();
    raw = Regex::new(r"(?i)\bat\b")
        .unwrap()
        .replace_all(&raw, " ")
        .into_owned();
    raw = Regex::new(r"\s+")
        .unwrap()
        .replace_all(&raw, " ")
        .trim()
        .to_string();
    if Regex::new(r"(?i)^\d{1,2}(?::\d{2})?\s*(am|pm)$")
        .unwrap()
        .is_match(&raw)
    {
        "time"
    } else if Regex::new(r"(?i)^[a-z]{3,4}\s+\d{1,2}(?:,?\s+\d{1,2}(?::\d{2})?\s*(am|pm)?)?$")
        .unwrap()
        .is_match(&raw)
    {
        "date"
    } else {
        ""
    }
}

fn parse_clock(hour_text: &str, minute_text: Option<&str>, meridiem: Option<&str>) -> (i8, i8) {
    let mut hour = hour_text.parse::<i32>().unwrap_or(0);
    let minute = minute_text
        .and_then(|text| text.parse::<i32>().ok())
        .unwrap_or(0);
    match meridiem.unwrap_or_default().to_lowercase().as_str() {
        "pm" if hour < 12 => hour += 12,
        "am" if hour == 12 => hour = 0,
        _ => {}
    }
    (hour as i8, minute as i8)
}

fn month_number(month: &str) -> Option<i8> {
    match month.to_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" | "sept" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn parse_claude_reset_date(text: &str, now_ms: i64) -> Option<String> {
    let mut raw = text.trim().to_string();
    if raw.is_empty() {
        return None;
    }
    raw = Regex::new(r"(?i)^resets?:?\s*")
        .unwrap()
        .replace(&raw, "")
        .into_owned();
    raw = Regex::new(r"\([^)]*\)")
        .unwrap()
        .replace_all(&raw, "")
        .into_owned();
    raw = Regex::new(r"(?i)\bat\b")
        .unwrap()
        .replace_all(&raw, " ")
        .into_owned();
    raw = Regex::new(r"\s+")
        .unwrap()
        .replace_all(&raw, " ")
        .trim()
        .to_string();
    if raw.is_empty() {
        return None;
    }
    let zone = jiff::tz::TimeZone::system();
    let now = jiff::Timestamp::from_millisecond(now_ms)
        .ok()?
        .to_zoned(zone.clone());
    let time_only = Regex::new(r"(?i)^(\d{1,2})(?::(\d{2}))?\s*(am|pm)$").unwrap();
    if let Some(captures) = time_only.captures(&raw) {
        let (hour, minute) = parse_clock(
            captures.get(1)?.as_str(),
            captures.get(2).map(|m| m.as_str()),
            captures.get(3).map(|m| m.as_str()),
        );
        let date = now.date();
        let mut datetime = jiff::civil::date(date.year(), date.month(), date.day())
            .at(hour, minute, 0, 0)
            .to_zoned(zone.clone())
            .ok()?;
        if datetime.timestamp().as_millisecond() <= now_ms {
            datetime = datetime.checked_add(jiff::Span::new().days(1)).ok()?;
        }
        return Some(crate::runtime::iso_from_ms(
            datetime.timestamp().as_millisecond(),
        ));
    }
    let month_date =
        Regex::new(r"(?i)^([a-z]{3,4})\s+(\d{1,2})(?:,?\s+(\d{1,2})(?::(\d{2}))?\s*(am|pm)?)?$")
            .unwrap();
    if let Some(captures) = month_date.captures(&raw) {
        let month = month_number(captures.get(1)?.as_str())?;
        let day = captures.get(2)?.as_str().parse::<i8>().ok()?;
        let (hour, minute) = if let Some(hour) = captures.get(3) {
            parse_clock(
                hour.as_str(),
                captures.get(4).map(|m| m.as_str()),
                captures.get(5).map(|m| m.as_str()),
            )
        } else {
            (0, 0)
        };
        let mut year = now.date().year();
        let build = |year| {
            jiff::civil::date(year, month, day)
                .at(hour, minute, 0, 0)
                .to_zoned(zone.clone())
                .ok()
        };
        let mut datetime = build(year)?;
        if datetime.timestamp().as_millisecond() <= now_ms {
            year += 1;
            datetime = build(year)?;
        }
        return Some(crate::runtime::iso_from_ms(
            datetime.timestamp().as_millisecond(),
        ));
    }
    None
}

struct ClaudeCliParsed {
    session_percent_left: Option<f64>,
    weekly_percent_left: Option<f64>,
    primary_reset_description: String,
    secondary_reset_description: String,
    primary_resets_at: Option<String>,
    secondary_resets_at: Option<String>,
    account_email: String,
    account_name: String,
    account_label: String,
    account_key: String,
}

fn parse_claude_cli_usage_text(text: &str, now_ms: i64) -> Result<ClaudeCliParsed, ClaudeFailure> {
    let clean = strip_ansi_codes(text);
    let lines: Vec<&str> = clean
        .split("\n")
        .map(|line| line.trim_end_matches('\r').trim())
        .filter(|line| !line.is_empty())
        .collect();
    let session_percent_left = extract_claude_percent(&lines, "session");
    let weekly_percent_left = extract_claude_percent(&lines, "weekly");
    let mut primary_reset_description = extract_claude_reset(&lines, "session");
    let mut secondary_reset_description = extract_claude_reset(&lines, "weekly");
    if primary_reset_description.is_empty()
        && claude_reset_shape(&secondary_reset_description) == "time"
    {
        let reset_lines = all_claude_reset_lines(&lines);
        if let Some(weekly_date) = reset_lines
            .iter()
            .find(|line| claude_reset_shape(line) == "date")
        {
            primary_reset_description = secondary_reset_description;
            secondary_reset_description = weekly_date.clone();
        }
    }
    let capture = |pattern: &str| {
        Regex::new(pattern).ok().and_then(|regex| {
            regex
                .captures(&clean)
                .and_then(|captures| captures.get(1).map(|m| m.as_str().to_string()))
        })
    };
    let account_email = capture(r"(?i)(?:Account|Email):\s*([^\s@]+@[^\s@]+)").unwrap_or_default();
    let account_name = capture(r"(?i)(?:Org|Organization):\s*(.+)")
        .map(|text| text.trim().to_string())
        .unwrap_or_default();
    let plan_text =
        capture(r"(?i)(?:Plan|Subscription):\s*([A-Za-z][A-Za-z0-9 _-]{0,30})").unwrap_or_default();
    let account_label = claude_plan_label_from_parts(&plan_text, "");
    if session_percent_left.is_none() && weekly_percent_left.is_none() {
        return Err(ClaudeFailure::new("unavailable"));
    }
    let key_parts: Vec<&str> = [&account_email, &account_name]
        .into_iter()
        .map(String::as_str)
        .filter(|part| !part.is_empty())
        .collect();
    let account_key = if key_parts.is_empty() {
        String::from("claude-cli")
    } else {
        key_parts.join("|")
    };
    Ok(ClaudeCliParsed {
        session_percent_left,
        weekly_percent_left,
        primary_resets_at: parse_claude_reset_date(&primary_reset_description, now_ms),
        secondary_resets_at: parse_claude_reset_date(&secondary_reset_description, now_ms),
        primary_reset_description,
        secondary_reset_description,
        account_email,
        account_name,
        account_label,
        account_key,
    })
}

fn cli_window(
    kind: &str,
    percent_left: Option<f64>,
    reset_description: &str,
    resets_at: Option<String>,
    minutes: f64,
) -> Option<Value> {
    let percent_left = percent_left?;
    Some(json!({
        "kind": kind,
        "usedPercent": number_json((100.0 - percent_left).clamp(0.0, 100.0)),
        "resetsAt": resets_at.map_or(Value::Null, Value::String),
        "resetDescription": reset_description,
        "windowMinutes": number_json(minutes)
    }))
}

fn map_claude_cli_usage_to_provider(
    text: &str,
    updated_at: &str,
    now_ms: i64,
) -> Result<Value, ClaudeFailure> {
    let parsed = parse_claude_cli_usage_text(text, now_ms)?;
    let windows: Vec<Value> = [
        cli_window(
            "session",
            parsed.session_percent_left,
            &parsed.primary_reset_description,
            parsed.primary_resets_at,
            CLAUDE_SESSION_WINDOW_MINUTES,
        ),
        cli_window(
            "weekly",
            parsed.weekly_percent_left,
            &parsed.secondary_reset_description,
            parsed.secondary_resets_at,
            CLAUDE_WEEKLY_WINDOW_MINUTES,
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    limitscore_rs::port::normalize_limit_provider(json!({
        "provider": "claude",
        "accountKey": hash_key(&["claude-cli", &parsed.account_key]),
        "accountLabel": parsed.account_label,
        "accountName": parsed.account_name,
        "accountEmail": parsed.account_email,
        "source": "cli",
        "status": "ok",
        "updatedAt": updated_at,
        "windows": windows
    }))
    .map_err(|_| ClaudeFailure::new("unavailable"))
}

struct ClaudeProcessOutput {
    status: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClaudeProcessMode {
    SpawnText,
    Captured,
}

async fn claude_read_pipe_limited(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    cap: Option<usize>,
    overflow: Arc<std::sync::atomic::AtomicBool>,
    overflow_notify: Arc<tokio::sync::Notify>,
) -> Result<Vec<u8>, std::io::Error> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if cap.is_some_and(|cap| out.len() + n > cap) {
                    overflow.store(true, std::sync::atomic::Ordering::SeqCst);
                    overflow_notify.notify_one();
                    return Err(std::io::Error::other("maxBuffer"));
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(unix)]
async fn kill_captured_child(child: &mut tokio::process::Child) -> bool {
    let Some(pid) = child.id() else {
        return true;
    };
    let pid = pid as i32;
    let group_result = unsafe { libc::kill(-pid, libc::SIGKILL) };
    let group_ok =
        group_result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    let _ = child.start_kill();
    let _ = child.wait().await;
    group_ok
}

#[cfg(windows)]
async fn kill_captured_child(
    child: &mut tokio::process::Child,
    env: &HashMap<String, String>,
    windows_tree: bool,
) -> bool {
    let mut clean = true;
    if windows_tree && let Some(pid) = child.id() {
        let root = env_value(env, "SystemRoot")
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_else(|| String::from(r"C:\Windows"));
        let taskkill = Path::new(&root).join("System32").join("taskkill.exe");
        let run = tokio::process::Command::new(taskkill)
            .args(["/pid", &pid.to_string(), "/t", "/f"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let finished = tokio::time::timeout(std::time::Duration::from_secs(2), run).await;
        clean = matches!(finished, Ok(Ok(status)) if status.success());
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
    clean
}

#[allow(clippy::too_many_arguments)]
async fn run_claude_process(
    command: &str,
    args: &[String],
    env: &HashMap<String, String>,
    cwd: Option<&Path>,
    timeout_ms: u64,
    context: &ProbeContext,
    mode: ClaudeProcessMode,
    windows_tree: bool,
) -> Result<ClaudeProcessOutput, ClaudeFailure> {
    let _ = windows_tree;
    let mut builder = tokio::process::Command::new(command);
    builder
        .args(args)
        .env_clear()
        .envs(env.iter())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(cwd) = cwd {
        builder.current_dir(cwd);
    }
    let mut child = builder.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ClaudeFailure::coded("notConfigured", "ENOENT")
        } else {
            ClaudeFailure::new("unavailable")
        }
    })?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let cap = (mode == ClaudeProcessMode::Captured).then_some(CLAUDE_PROCESS_MAX_OUTPUT);
    let overflow = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let overflow_notify = Arc::new(tokio::sync::Notify::new());
    let stdout_task = tokio::spawn(claude_read_pipe_limited(
        stdout,
        cap,
        overflow.clone(),
        overflow_notify.clone(),
    ));
    let stderr_task = tokio::spawn(claude_read_pipe_limited(
        stderr,
        cap,
        overflow.clone(),
        overflow_notify.clone(),
    ));
    let timeout = tokio::time::sleep(std::time::Duration::from_millis(timeout_ms));
    tokio::pin!(timeout);
    enum Exit {
        Finished(std::io::Result<std::process::ExitStatus>),
        Timeout,
        Cancelled,
        MaxBuffer,
    }
    let exit = tokio::select! {
        result = child.wait() => Exit::Finished(result),
        _ = &mut timeout => Exit::Timeout,
        () = context.cancel.cancelled() => Exit::Cancelled,
        () = overflow_notify.notified(), if cap.is_some() => Exit::MaxBuffer,
    };
    let timed_out = matches!(exit, Exit::Timeout);
    if matches!(exit, Exit::MaxBuffer) {
        #[cfg(unix)]
        let cleanup_ok = kill_captured_child(&mut child).await;
        #[cfg(windows)]
        let cleanup_ok = kill_captured_child(&mut child, env, windows_tree).await;
        stdout_task.abort();
        stderr_task.abort();
        return Err(if cleanup_ok {
            ClaudeFailure::coded("unavailable", "ERR_CHILD_PROCESS_STDIO_MAXBUFFER")
        } else {
            ClaudeFailure::coded("unavailable", "CLAUDE_PROBE_CLEANUP_FAILED")
        });
    }
    if mode == ClaudeProcessMode::Captured && !matches!(exit, Exit::Finished(_)) {
        #[cfg(unix)]
        let cleanup_ok = kill_captured_child(&mut child).await;
        #[cfg(windows)]
        let cleanup_ok = kill_captured_child(&mut child, env, windows_tree).await;
        if !cleanup_ok {
            stdout_task.abort();
            stderr_task.abort();
            return Err(ClaudeFailure::coded(
                "unavailable",
                "CLAUDE_PROBE_CLEANUP_FAILED",
            ));
        }
    } else if mode == ClaudeProcessMode::SpawnText && !matches!(exit, Exit::Finished(_)) {
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            unsafe {
                let _ = libc::kill(pid as i32, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child.start_kill();
        }
        stdout_task.abort();
        stderr_task.abort();
        return Ok(ClaudeProcessOutput {
            status: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out,
        });
    }
    let stdout_bytes = stdout_task
        .await
        .unwrap_or_else(|_| Ok(Vec::new()))
        .unwrap_or_default();
    let stderr_bytes = stderr_task
        .await
        .unwrap_or_else(|_| Ok(Vec::new()))
        .unwrap_or_default();
    if overflow.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(ClaudeFailure::coded(
            "unavailable",
            "ERR_CHILD_PROCESS_STDIO_MAXBUFFER",
        ));
    }
    let status = match exit {
        Exit::Finished(Ok(status)) => status.code(),
        Exit::Finished(Err(_)) | Exit::Timeout | Exit::Cancelled | Exit::MaxBuffer => None,
    };
    Ok(ClaudeProcessOutput {
        status,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out,
    })
}

fn claude_command_candidates(env: &HashMap<String, String>, platform: &str) -> Vec<String> {
    if let Some(command) = env
        .get("TOKEN_MONITOR_CLAUDE_COMMAND")
        .filter(|value| !value.is_empty())
    {
        return vec![command.clone()];
    }
    let mut candidates = Vec::new();
    if platform == "win32" {
        for key in ["LOCALAPPDATA", "APPDATA", "USERPROFILE"] {
            if let Some(base) = env_value(env, key).filter(|value| !value.is_empty()) {
                match key {
                    "LOCALAPPDATA" => {
                        candidates.push(format!(r"{base}\Programs\claude\claude.exe"));
                        candidates.push(format!(r"{base}\npm\claude.cmd"));
                        candidates.push(format!(r"{base}\Volta\tools\image\packages\@anthropic-ai\claude-code\bin\claude.cmd"));
                        candidates.push(format!(r"{base}\fnm_multishells\claude.cmd"));
                    }
                    "APPDATA" => candidates.push(format!(r"{base}\npm\claude.cmd")),
                    _ => candidates.push(format!(r"{base}\.npm-global\claude.cmd")),
                }
            }
        }
        candidates.push(String::from("claude.cmd"));
        candidates.push(String::from("claude.exe"));
    } else {
        if let Some(home) = env.get("HOME").filter(|value| !value.is_empty()) {
            candidates.push(format!("{home}/.npm-global/bin/claude"));
            candidates.push(format!("{home}/.local/bin/claude"));
        }
        candidates.push(String::from("/opt/homebrew/bin/claude"));
        candidates.push(String::from("/usr/local/bin/claude"));
        candidates.push(String::from("/usr/bin/claude"));
    }
    candidates.push(String::from("claude"));
    let mut unique = Vec::new();
    for candidate in candidates {
        if !unique.contains(&candidate) {
            unique.push(candidate);
        }
    }
    unique
}

fn existing_claude_command(candidates: &[String]) -> Option<String> {
    candidates.iter().find_map(|candidate| {
        if Path::new(candidate).is_absolute() && !Path::new(candidate).exists() {
            None
        } else {
            Some(candidate.clone())
        }
    })
}

fn with_claude_path_hints(
    env: &HashMap<String, String>,
    platform: &str,
) -> HashMap<String, String> {
    let mut out = env.clone();
    let delimiter = if platform == "win32" { ';' } else { ':' };
    let path_key = out
        .keys()
        .find(|key| key.eq_ignore_ascii_case("path"))
        .cloned()
        .unwrap_or_else(|| String::from("PATH"));
    let current = out.get(&path_key).cloned().unwrap_or_default();
    let mut hints = Vec::new();
    if platform == "win32" {
        for key in ["LOCALAPPDATA", "APPDATA", "USERPROFILE"] {
            if let Some(base) = env_value(env, key).filter(|value| !value.is_empty()) {
                match key {
                    "LOCALAPPDATA" => {
                        hints.push(format!(r"{base}\Programs\claude"));
                        hints.push(format!(r"{base}\npm"));
                        hints.push(format!(
                            r"{base}\Volta\tools\image\packages\@anthropic-ai\claude-code\bin"
                        ));
                        hints.push(format!(r"{base}\fnm_multishells"));
                    }
                    "APPDATA" => hints.push(format!(r"{base}\npm")),
                    _ => hints.push(format!(r"{base}\.npm-global")),
                }
            }
        }
    } else {
        hints.extend([
            "/opt/homebrew/bin".to_string(),
            "/usr/local/bin".to_string(),
            "/usr/bin".to_string(),
            "/bin".to_string(),
        ]);
        if let Some(home) = env.get("HOME").filter(|value| !value.is_empty()) {
            hints.push(format!("{home}/.npm-global/bin"));
            hints.push(format!("{home}/.local/bin"));
        }
    }
    let mut parts: Vec<String> = hints;
    parts.extend(
        current
            .split(delimiter)
            .filter(|part| !part.is_empty())
            .map(String::from),
    );
    let mut seen = HashSet::new();
    parts.retain(|part| seen.insert(part.clone()));
    out.insert(path_key, parts.join(&delimiter.to_string()));
    out.insert(String::from("DISABLE_AUTOUPDATER"), String::from("1"));
    out.insert(
        String::from("CLAUDE_CODE_SKIP_PROMPT_HISTORY"),
        String::from("1"),
    );
    out
}

fn prepare_claude_probe_dir(
    env: &HashMap<String, String>,
    platform: &str,
) -> Result<(PathBuf, String, String), ClaudeFailure> {
    let selected = if platform == "win32" {
        let home = env.get("USERPROFILE").cloned().unwrap_or_default();
        if home.is_empty() || home.starts_with(r"\\") {
            return Err(ClaudeFailure::coded(
                "unavailable",
                "CLAUDE_UNSAFE_PROBE_DIR",
            ));
        }
        Path::new(&home)
            .join("AppData")
            .join("Local")
            .join("Token Monitor")
            .join("claude-probe")
    } else {
        let home = env.get("HOME").cloned().unwrap_or_default();
        crate::paths::shared_data_dir(env, platform, &home).join("claude-probe")
    };
    let parent = selected
        .parent()
        .ok_or_else(|| ClaudeFailure::coded("unavailable", "CLAUDE_UNSAFE_PROBE_DIR"))?;
    std::fs::create_dir_all(parent)
        .map_err(|_| ClaudeFailure::coded("unavailable", "CLAUDE_UNSAFE_PROBE_DIR"))?;
    let canonical_parent = std::fs::canonicalize(parent)
        .map_err(|_| ClaudeFailure::coded("unavailable", "CLAUDE_UNSAFE_PROBE_DIR"))?;
    let leaf = selected
        .file_name()
        .ok_or_else(|| ClaudeFailure::coded("unavailable", "CLAUDE_UNSAFE_PROBE_DIR"))?;
    let dir = canonical_parent.join(leaf);
    let metadata = match std::fs::symlink_metadata(&dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(&dir)
                .map_err(|_| ClaudeFailure::coded("unavailable", "CLAUDE_UNSAFE_PROBE_DIR"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            }
            std::fs::symlink_metadata(&dir)
                .map_err(|_| ClaudeFailure::coded("unavailable", "CLAUDE_UNSAFE_PROBE_DIR"))?
        }
        Err(_) => {
            return Err(ClaudeFailure::coded(
                "unavailable",
                "CLAUDE_UNSAFE_PROBE_DIR",
            ));
        }
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(ClaudeFailure::coded(
            "unavailable",
            "CLAUDE_UNSAFE_PROBE_DIR",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if (metadata.permissions().mode() & 0o777) != 0o700
            || metadata.uid() != unsafe { libc::getuid() }
        {
            return Err(ClaudeFailure::coded(
                "unavailable",
                "CLAUDE_UNSAFE_PROBE_DIR",
            ));
        }
        if platform == "darwin" {
            let output = std::process::Command::new("/bin/ls")
                .arg("-lde")
                .arg(&dir)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .output()
                .map_err(|_| ClaudeFailure::coded("unavailable", "CLAUDE_UNSAFE_PROBE_DIR"))?;
            let text = String::from_utf8_lossy(&output.stdout);
            if text.lines().any(|line| {
                let trimmed = line.trim_start();
                trimmed.split_once(':').is_some_and(|(index, rest)| {
                    index.chars().all(|c| c.is_ascii_digit()) && rest.contains(" allow ")
                })
            }) {
                return Err(ClaudeFailure::coded(
                    "unavailable",
                    "CLAUDE_UNSAFE_PROBE_DIR",
                ));
            }
        }
        Ok((dir, metadata.dev().to_string(), metadata.ino().to_string()))
    }
    #[cfg(not(unix))]
    Ok((dir, String::from("0"), String::from("0")))
}

fn claude_probe_output_must_stop(stdout: &str, stderr: &str) -> bool {
    let detail = if stderr.is_empty() {
        String::from(stdout)
    } else if stdout.is_empty() {
        String::from(stderr)
    } else {
        format!("{stderr}\n{stdout}")
    };
    Regex::new(r"(?i)TOKEN_MONITOR_UNSAFE_PROBE|(?:unknown option|unrecognized arguments?|unsupported|invalid option)[^\n]*(?:--allowed-tools|--allowedTools|--setting-sources|--settings|--strict-mcp-config|--tools|--no-session-persistence)")
        .expect("valid claude probe stop regex")
        .is_match(&detail)
}

fn claude_probe_args(extra: &[&str]) -> Vec<String> {
    CLAUDE_PROBE_ARGS
        .iter()
        .map(|part| String::from(*part))
        .chain(extra.iter().map(|part| String::from(*part)))
        .collect()
}

#[allow(clippy::too_many_arguments)]
async fn run_claude_posix_probe(
    slash_command: &str,
    exit_marker_regex: &str,
    direct_args: Option<Vec<String>>,
    timeout_ms: u64,
    inner_timeout_seconds: u64,
    env: &HashMap<String, String>,
    platform: &str,
    context: &ProbeContext,
) -> Result<String, ClaudeFailure> {
    if platform == "win32" {
        return Err(ClaudeFailure::new("unavailable"));
    }
    let candidates = claude_command_candidates(env, platform);
    let Some(command) = existing_claude_command(&candidates) else {
        return Err(ClaudeFailure::new("notConfigured"));
    };
    let (probe_dir, dev, ino) = prepare_claude_probe_dir(env, platform)?;
    let mut run_env = env.clone();
    run_env.insert(String::from("DISABLE_AUTOUPDATER"), String::from("1"));
    run_env.insert(
        String::from("CLAUDE_CODE_SKIP_PROMPT_HISTORY"),
        String::from("1"),
    );
    if env.get("TERM").filter(|term| *term != "dumb").is_none() {
        run_env.insert(String::from("TERM"), String::from("xterm-256color"));
    }
    run_env
        .entry(String::from("COLORTERM"))
        .or_insert_with(|| String::from("truecolor"));
    if direct_args.is_none() {
        run_env.insert(String::from("FORCE_COLOR"), String::from("1"));
        run_env.remove("NO_COLOR");
    }
    run_env.insert(String::from("TOKEN_MONITOR_CLAUDE_COMMAND_PATH"), command);
    run_env.insert(
        String::from("TOKEN_MONITOR_CLAUDE_PROBE_DIR"),
        probe_dir.to_string_lossy().into_owned(),
    );
    run_env.insert(String::from("TOKEN_MONITOR_CLAUDE_PROBE_DEV"), dev);
    run_env.insert(String::from("TOKEN_MONITOR_CLAUDE_PROBE_INO"), ino);
    run_env.insert(
        String::from("TOKEN_MONITOR_CLAUDE_PROBE_ARGS"),
        serde_json::to_string(
            &direct_args
                .clone()
                .unwrap_or_else(|| claude_probe_args(&[])),
        )
        .unwrap_or_else(|_| String::from("[]")),
    );
    run_env.insert(
        String::from("TOKEN_MONITOR_CLAUDE_NONINTERACTIVE"),
        if direct_args.is_some() {
            String::from("1")
        } else {
            String::from("0")
        },
    );
    run_env.insert(
        String::from("TOKEN_MONITOR_CLAUDE_CLI_TIMEOUT"),
        inner_timeout_seconds.to_string(),
    );
    run_env.insert(
        String::from("TOKEN_MONITOR_CLAUDE_SLASH_COMMAND"),
        String::from(slash_command),
    );
    run_env.insert(
        String::from("TOKEN_MONITOR_CLAUDE_EXIT_MARKER_REGEX"),
        String::from(exit_marker_regex),
    );
    let mut last = ClaudeFailure::new("unavailable");
    for python in ["python3", "python"] {
        let args = vec![
            String::from("-I"),
            String::from("-c"),
            String::from(CLAUDE_PTY_PYTHON_SCRIPT),
        ];
        match run_claude_process(
            python,
            &args,
            &run_env,
            Some(&probe_dir),
            timeout_ms,
            context,
            if direct_args.is_some() {
                ClaudeProcessMode::Captured
            } else {
                ClaudeProcessMode::SpawnText
            },
            false,
        )
        .await
        {
            Ok(output) if output.status == Some(0) && !output.stdout.trim().is_empty() => {
                return Ok(output.stdout);
            }
            Ok(output) => {
                if claude_probe_output_must_stop(&output.stdout, &output.stderr) {
                    return Err(ClaudeFailure::coded(
                        "unavailable",
                        "CLAUDE_PROBE_MUST_STOP",
                    ));
                }
                last = if output.timed_out {
                    ClaudeFailure::coded("unavailable", "REQUEST_TIMEOUT")
                } else {
                    ClaudeFailure::new("unavailable")
                };
                break;
            }
            Err(error) if error.code == Some("ENOENT") => {
                last = error;
            }
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

fn claude_windows_quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c.is_whitespace() || c == '"') {
        return String::from(arg);
    }
    let mut out = String::from("\"");
    let mut slashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            slashes += 1;
        } else if ch == '"' {
            out.push_str(&"\\".repeat(slashes * 2));
            out.push_str("\\\"");
            slashes = 0;
        } else {
            out.push_str(&"\\".repeat(slashes));
            out.push(ch);
            slashes = 0;
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

fn claude_direct_invocation(
    command: &str,
    args: &[String],
    platform: &str,
    env: &HashMap<String, String>,
) -> (String, Vec<String>, bool) {
    if platform != "win32" || command.to_ascii_lowercase().ends_with(".exe") {
        return (String::from(command), args.to_vec(), false);
    }
    let shell = env_value(env, "ComSpec")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| String::from("cmd.exe"));
    let quoted_command = format!("\"{}\"", command.replace('"', "\"\""));
    let quoted_args: Vec<String> = args
        .iter()
        .map(|arg| claude_windows_quote_arg(arg))
        .collect();
    let line = format!(
        "\"{}\"",
        [quoted_command]
            .into_iter()
            .chain(quoted_args)
            .collect::<Vec<_>>()
            .join(" ")
    );
    (
        shell,
        vec![
            String::from("/d"),
            String::from("/s"),
            String::from("/c"),
            line,
        ],
        true,
    )
}

async fn run_claude_direct_command(
    args: &[&str],
    timeout_ms: u64,
    env: &HashMap<String, String>,
    platform: &str,
    context: &ProbeContext,
    cwd: Option<&Path>,
) -> Result<String, ClaudeFailure> {
    let candidates = claude_command_candidates(env, platform);
    let Some(command) = existing_claude_command(&candidates) else {
        return Err(ClaudeFailure::new("notConfigured"));
    };
    let run_env = with_claude_path_hints(env, platform);
    let owned: Vec<String> = args.iter().map(|arg| String::from(*arg)).collect();
    let (invoke_command, invoke_args, windows_verbatim) =
        claude_direct_invocation(&command, &owned, platform, env);
    let output = run_claude_process(
        &invoke_command,
        &invoke_args,
        &run_env,
        cwd,
        timeout_ms,
        context,
        ClaudeProcessMode::SpawnText,
        windows_verbatim,
    )
    .await?;
    if output.status == Some(0) && !output.stdout.trim().is_empty() {
        Ok(output.stdout)
    } else {
        if claude_probe_output_must_stop(&output.stdout, &output.stderr) {
            return Err(ClaudeFailure::coded(
                "unavailable",
                "CLAUDE_PROBE_MUST_STOP",
            ));
        }
        Err(if output.timed_out {
            ClaudeFailure::coded("unavailable", "REQUEST_TIMEOUT")
        } else {
            ClaudeFailure::new("unavailable")
        })
    }
}

async fn run_claude_noninteractive(
    args: &[&str],
    timeout_ms: u64,
    env: &HashMap<String, String>,
    platform: &str,
    context: &ProbeContext,
) -> Result<String, ClaudeFailure> {
    let restricted: Vec<String> = claude_probe_args(args);
    if platform != "win32" {
        return run_claude_posix_probe(
            "",
            "",
            Some(restricted),
            timeout_ms,
            35,
            env,
            platform,
            context,
        )
        .await;
    }
    let (probe_dir, _, _) = prepare_claude_probe_dir(env, platform)?;
    let candidates = claude_command_candidates(env, platform);
    let Some(command) = existing_claude_command(&candidates) else {
        return Err(ClaudeFailure::new("notConfigured"));
    };
    let run_env = with_claude_path_hints(env, platform);
    let (invoke_command, invoke_args, windows_verbatim) =
        claude_direct_invocation(&command, &restricted, platform, env);
    let output = run_claude_process(
        &invoke_command,
        &invoke_args,
        &run_env,
        Some(&probe_dir),
        timeout_ms,
        context,
        ClaudeProcessMode::Captured,
        windows_verbatim,
    )
    .await?;
    if output.status == Some(0) && !output.stdout.trim().is_empty() {
        Ok(output.stdout)
    } else {
        if claude_probe_output_must_stop(&output.stdout, &output.stderr) {
            return Err(ClaudeFailure::coded(
                "unavailable",
                "CLAUDE_PROBE_MUST_STOP",
            ));
        }
        Err(if output.timed_out {
            ClaudeFailure::coded("unavailable", "REQUEST_TIMEOUT")
        } else {
            ClaudeFailure::new("unavailable")
        })
    }
}

fn supports_claude_printed_usage(text: &str) -> bool {
    let regex =
        Regex::new(r"^(\d+)\.(\d+)\.(\d+)(?: \(Claude Code\))?$").expect("valid version regex");
    let Some(captures) = regex.captures(text.trim()) else {
        return false;
    };
    let major = captures
        .get(1)
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .unwrap_or(0);
    let minor = captures
        .get(2)
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .unwrap_or(0);
    let patch = captures
        .get(3)
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .unwrap_or(0);
    major > 2 || (major == 2 && (minor > 1 || (minor == 1 && patch >= 178)))
}

async fn is_claude_cli_authenticated(
    env: &HashMap<String, String>,
    platform: &str,
    context: &ProbeContext,
) -> bool {
    let Ok(text) = run_claude_direct_command(
        &["auth", "status", "--json"],
        CLAUDE_AUTH_STATUS_TIMEOUT_MS,
        env,
        platform,
        context,
        None,
    )
    .await
    else {
        return false;
    };
    let clean = strip_ansi_codes(&text);
    let clean = clean.trim();
    let Some(start) = clean.find('{') else {
        return false;
    };
    let Some(end) = clean.rfind('}') else {
        return false;
    };
    if end < start {
        return false;
    }
    serde_json::from_str::<Value>(&clean[start..=end])
        .ok()
        .and_then(|status| status.get("loggedIn").and_then(Value::as_bool))
        == Some(true)
}

async fn run_claude_usage_cli(
    env: &HashMap<String, String>,
    platform: &str,
    context: &ProbeContext,
    now_ms: i64,
) -> Result<String, ClaudeFailure> {
    let printed_attempt = async {
        let version = run_claude_noninteractive(
            &["--version"],
            CLAUDE_VERSION_TIMEOUT_MS,
            env,
            platform,
            context,
        )
        .await?;
        if !supports_claude_printed_usage(&version) {
            return Err(ClaudeFailure::new("unavailable"));
        }
        let text = run_claude_noninteractive(
            &[
                "--tools",
                "",
                "--no-session-persistence",
                "-p",
                "--",
                "/usage",
            ],
            CLAUDE_PRINTED_TIMEOUT_MS,
            env,
            platform,
            context,
        )
        .await?;
        parse_claude_cli_usage_text(&text, now_ms)?;
        Ok(text)
    };
    match printed_attempt.await {
        Ok(text) => return Ok(text),
        Err(error)
            if error.code == Some("CLAUDE_UNSAFE_PROBE_DIR")
                || error.code == Some("CLAUDE_PROBE_CLEANUP_FAILED")
                || error.code == Some("CLAUDE_PROBE_MUST_STOP")
                || context.cancel.is_cancelled() =>
        {
            return Err(error);
        }
        Err(_) => {}
    }
    if platform == "win32" {
        let args = [
            "--allowed-tools",
            "",
            "--setting-sources",
            "user",
            "--settings",
            "{\"disableAllHooks\":true,\"disableDeepLinkRegistration\":\"disable\"}",
            "--strict-mcp-config",
            "--",
            "/usage",
        ];
        let probe_dir = prepare_claude_probe_dir(env, platform)?;
        return run_claude_direct_command(
            &args,
            12_000,
            env,
            platform,
            context,
            Some(&probe_dir.0),
        )
        .await;
    }
    run_claude_posix_probe(
        "/usage",
        r"(?:currentsession.*?|currentweek(?:allmodels)?)[0-9]{1,3}(?:\.[0-9]+)?%",
        None,
        CLAUDE_PTY_TIMEOUT_MS,
        35,
        env,
        platform,
        context,
    )
    .await
}

async fn touch_claude_auth_path(
    env: &HashMap<String, String>,
    platform: &str,
    context: &ProbeContext,
) -> Result<String, ClaudeFailure> {
    run_claude_posix_probe(
        "/status",
        r"(?:loggedin|subscription|account|model|version|email|organization)",
        None,
        CLAUDE_STATUS_TIMEOUT_MS,
        20,
        env,
        platform,
        context,
    )
    .await
}

fn should_try_claude_cli_fallback(status: &str) -> bool {
    matches!(
        status,
        "notConfigured" | "sourceRateLimited" | "unavailable" | "error"
    )
}

fn claude_host_platform() -> &'static str {
    if std::env::consts::OS == "macos" {
        "darwin"
    } else if std::env::consts::OS == "windows" {
        "win32"
    } else {
        "linux"
    }
}

async fn resolve_claude_oauth_identity(
    credentials: &ClaudeCredentials,
    state: &ClaudeRegistryState,
    http: &ProbeHttp,
    endpoints: &ClaudeEndpoints,
    context: &ProbeContext,
    now_ms: f64,
) -> Result<ClaudeIdentity, ClaudeFailure> {
    let fingerprint = claude_identity_fingerprint(credentials);
    if let Some(identity) = state.cached_identity(&fingerprint, now_ms, false) {
        return Ok(identity);
    }
    let stale = state.cached_identity(&fingerprint, now_ms, true);
    let resolved = async {
        let profile = claude_get_json(
            http,
            claude_endpoint_base(&endpoints.profile),
            &credentials.access_token,
            true,
            context,
        )
        .await?;
        claude_oauth_account_identity(&profile)
    }
    .await;
    match resolved {
        Ok(identity) => {
            state.cache_identity(&fingerprint, identity.clone(), now_ms);
            Ok(identity)
        }
        Err(error) => {
            if let Some(identity) = stale {
                return Ok(identity);
            }
            if error.code == Some("CLAUDE_IDENTITY_UNAVAILABLE") {
                Err(error)
            } else {
                Err(ClaudeFailure::identity_lookup_failed(&error))
            }
        }
    }
}

fn carry_claude_cached_identity(
    previous: &ClaudeCredentials,
    next: &ClaudeCredentials,
    state: &ClaudeRegistryState,
    now_ms: f64,
) {
    let old = claude_identity_fingerprint(previous);
    if let Some(identity) = state.cached_identity(&old, now_ms, true) {
        state.cache_identity(&claude_identity_fingerprint(next), identity, now_ms);
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_claude_oauth_lane(
    env: &HashMap<String, String>,
    platform: &str,
    http: &ProbeHttp,
    endpoints: &ClaudeEndpoints,
    state: &ClaudeRegistryState,
    context: &ProbeContext,
    now_ms: f64,
    os_stores: bool,
) -> Result<Value, ClaudeFailure> {
    let updated_at = crate::runtime::iso_from_ms(now_ms as i64);
    let mut credentials = read_claude_credentials(env, platform, os_stores).await?;
    if platform != "darwin"
        && credentials.refresh_token.is_some()
        && credentials
            .expires_at
            .is_some_and(|expires| expires != 0.0 && expires - now_ms < CLAUDE_REFRESH_LEEWAY_MS)
        && let Ok(fresh) = refresh_claude_credentials(
            &credentials,
            env,
            platform,
            http,
            endpoints,
            context,
            os_stores,
        )
        .await
    {
        carry_claude_cached_identity(&credentials, &fresh, state, now_ms);
        credentials = fresh;
    }

    let usage_url = claude_usage_url(claude_endpoint_base(&endpoints.usage));
    let usage =
        match claude_get_json(http, &usage_url, &credentials.access_token, false, context).await {
            Ok(usage) => usage,
            Err(error) if error.status == "unauthorized" => {
                let previous = credentials.clone();
                credentials = refresh_claude_credentials(
                    &credentials,
                    env,
                    platform,
                    http,
                    endpoints,
                    context,
                    os_stores,
                )
                .await?;
                carry_claude_cached_identity(&previous, &credentials, state, now_ms);
                claude_get_json(http, &usage_url, &credentials.access_token, false, context).await?
            }
            Err(error) => return Err(error),
        };

    let identity =
        match resolve_claude_oauth_identity(&credentials, state, http, endpoints, context, now_ms)
            .await
        {
            Ok(identity) => identity,
            Err(error) if error.code == Some("CLAUDE_IDENTITY_UNAVAILABLE") => {
                if error.cause_status != Some("unauthorized") {
                    return Err(error);
                }
                let previous = credentials.clone();
                credentials = refresh_claude_credentials(
                    &credentials,
                    env,
                    platform,
                    http,
                    endpoints,
                    context,
                    os_stores,
                )
                .await?;
                carry_claude_cached_identity(&previous, &credentials, state, now_ms);
                resolve_claude_oauth_identity(&credentials, state, http, endpoints, context, now_ms)
                    .await?
            }
            Err(error) => return Err(error),
        };
    claude_map_usage_to_provider(&usage, &identity, &credentials, &updated_at, now_ms)
}

#[allow(clippy::too_many_arguments)]
async fn fetch_claude_local_lane(
    env: &HashMap<String, String>,
    platform: &str,
    http: &ProbeHttp,
    endpoints: &ClaudeEndpoints,
    state: &ClaudeRegistryState,
    context: &ProbeContext,
    now_ms: f64,
    os_stores: bool,
) -> Result<Value, ClaudeFailure> {
    let updated_at = crate::runtime::iso_from_ms(now_ms as i64);
    match fetch_claude_oauth_lane(
        env, platform, http, endpoints, state, context, now_ms, os_stores,
    )
    .await
    {
        Ok(row) => Ok(row),
        Err(error) => {
            if error.code == Some("CLAUDE_IDENTITY_UNAVAILABLE")
                || context.cancel.is_cancelled()
                || !should_try_claude_cli_fallback(error.status)
            {
                return Err(error);
            }
            let stale_identity = read_claude_credentials(env, platform, os_stores)
                .await
                .ok()
                .and_then(|credentials| {
                    state.cached_identity(&claude_identity_fingerprint(&credentials), now_ms, true)
                });
            if !is_claude_cli_authenticated(env, platform, context).await {
                return Err(error);
            }
            let Ok(text) = run_claude_usage_cli(env, platform, context, now_ms as i64).await else {
                return Err(error);
            };
            let Ok(mut row) = map_claude_cli_usage_to_provider(&text, &updated_at, now_ms as i64)
            else {
                return Err(error);
            };
            if let Some(identity) = stale_identity
                && let Some(object) = row.as_object_mut()
            {
                object.insert(String::from("accountKey"), json!(identity.account_key));
                object.insert(String::from("accountEmail"), json!(identity.account_email));
                object.insert(String::from("accountName"), json!(identity.account_name));
            }
            Ok(row)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_claude(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    endpoints: ClaudeEndpoints,
    state: Arc<ClaudeRegistryState>,
    platform: &'static str,
    os_stores: bool,
) -> ProbeOutcome {
    let now_ms = wall_now_ms();
    let updated_at = crate::runtime::iso_from_ms(now_ms as i64);
    let local = fetch_claude_local_lane(
        &env, platform, &http, &endpoints, &state, &context, now_ms, os_stores,
    )
    .await;
    let mut rows = Vec::new();
    let local_status;
    match local {
        Ok(row) => {
            local_status = String::from("ok");
            rows.push(row);
        }
        Err(error) => {
            local_status = String::from(error.status);
            rows.push(claude_error_row(error.status, &updated_at));
        }
    }

    // The headless agent injects `claudeWebCookie: ''` and no managed-account
    // slots, so only the automatic local lane exists. Scoped refreshes still
    // follow the JS account wrapper's filtering/synthetic-row semantics.
    let scope_value = request.scope.clone();
    let scope = scope_value.as_object();
    let clean_scope = |key: &str| -> String {
        scope
            .and_then(|scope| scope.get(key))
            .filter(|value| jssemantics::truthy(value))
            .map(jssemantics::string_convert)
            .unwrap_or_default()
    };
    let scope_id = {
        let account_id = clean_scope("accountId");
        if !account_id.is_empty() {
            account_id
        } else {
            clean_scope("managedAccountId")
        }
    };
    if !scope_id.is_empty() {
        return ProbeOutcome::Rows(Vec::new());
    }
    let scope_field = ["accountKey", "accountEmail", "accountName"]
        .into_iter()
        .find(|key| !clean_scope(key).is_empty());
    let represented: HashSet<String> = rows
        .iter()
        .filter_map(|row| {
            row.get("accountKey")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .collect();
    if scope_field.is_none()
        && let Some(previous) = request
            .config
            .get("previousLimits")
            .and_then(|limits| limits.get("providers"))
            .and_then(Value::as_array)
    {
        for row in previous {
            if row.get("provider").and_then(Value::as_str) != Some("claude") {
                continue;
            }
            let Some(account_key) = row.get("accountKey").and_then(Value::as_str) else {
                continue;
            };
            // With no configured Web lane `unidentifiedWebFailure` is false in
            // the JS wrapper, so Web rows retire unconditionally. Local rows
            // retire only when the automatic lane proves the account is gone.
            let is_web = row.get("source").and_then(Value::as_str) == Some("web");
            let retired = is_web || matches!(local_status.as_str(), "ok" | "notConfigured");
            if retired && !represented.contains(account_key) {
                rows.push(json!({
                    "provider": "claude",
                    "accountKey": account_key,
                    "removed": true
                }));
            }
        }
    }
    if let Some(field) = scope_field {
        let wanted = clean_scope(field).to_lowercase();
        rows.retain(|row| {
            row.get(field)
                .filter(|value| jssemantics::truthy(value))
                .map(|value| jssemantics::string_convert(value).to_lowercase())
                .as_deref()
                == Some(wanted.as_str())
        });
        if rows.is_empty() {
            let mut row = Map::new();
            row.insert(String::from("provider"), json!("claude"));
            row.insert(
                String::from(field),
                scope
                    .and_then(|scope| scope.get(field))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            if matches!(local_status.as_str(), "ok" | "notConfigured") {
                row.insert(String::from("removed"), json!(true));
            } else {
                row.insert(String::from("status"), json!("unavailable"));
                row.insert(String::from("windows"), json!([]));
            }
            rows.push(Value::Object(row));
        }
    }
    ProbeOutcome::Rows(rows)
}

pub fn claude_registry(env: HashMap<String, String>) -> LimitsFetcherRegistry {
    claude_registry_with_platform(
        env,
        ClaudeEndpoints::default(),
        claude_host_platform(),
        true,
    )
}

pub fn claude_registry_with_endpoints(
    env: HashMap<String, String>,
    usage_url: String,
    profile_url: String,
    token_url: String,
) -> LimitsFetcherRegistry {
    claude_registry_with_platform(
        env,
        ClaudeEndpoints {
            usage: usage_url,
            profile: profile_url,
            token: token_url,
        },
        "linux",
        false,
    )
}

fn claude_registry_with_platform(
    env: HashMap<String, String>,
    endpoints: ClaudeEndpoints,
    platform: &'static str,
    os_stores: bool,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let state = Arc::new(ClaudeRegistryState::default());
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let endpoints = endpoints.clone();
        let state = state.clone();
        Box::pin(async move {
            fetch_claude(
                request, context, env, http, endpoints, state, platform, os_stores,
            )
            .await
        })
    });
    registry_from_fetchers(vec![("claude", fetcher)])
}
