use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct TokscaleCommand {
    pub bin: PathBuf,
    pub prefix_args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub identity: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTokscaleBinary {
    pub source: String,
    pub path: PathBuf,
    pub version: Option<String>,
}

fn binary_name(platform: &str) -> &'static str {
    if platform == "win32" {
        "tokscale.exe"
    } else {
        "tokscale"
    }
}

fn package_candidates(platform: &str, arch: &str) -> Vec<&'static str> {
    match (platform, arch) {
        ("darwin", "arm64") => vec!["@tokscale/cli-darwin-arm64"],
        ("darwin", "x64") => vec!["@tokscale/cli-darwin-x64"],
        ("win32", "arm64") => vec!["@tokscale/cli-win32-arm64-msvc"],
        ("win32", "x64") => vec!["@tokscale/cli-win32-x64-msvc"],
        ("linux", "arm64") => vec![
            "@tokscale/cli-linux-arm64-gnu",
            "@tokscale/cli-linux-arm64-musl",
        ],
        ("linux", "x64") => vec![
            "@tokscale/cli-linux-x64-gnu",
            "@tokscale/cli-linux-x64-musl",
        ],
        _ => vec![],
    }
}

fn package_json_version(path: &Path) -> String {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|json| {
            json.get("version")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| String::from("0.0.0"))
}

/// `node_modules` directories to look in. A host that ships the binary outside
/// any `node_modules` ancestor of this executable (the desktop app unpacks it
/// under `app.asar.unpacked`) names them in `TOKEN_MONITOR_TOKSCALE_ROOTS`,
/// separated like `PATH`; they are tried before the ancestor search.
fn repo_roots() -> Vec<PathBuf> {
    node_modules_roots(std::env::var_os("TOKEN_MONITOR_TOKSCALE_ROOTS").as_deref())
}

fn node_modules_roots(explicit: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = explicit
        .map(|list| {
            std::env::split_paths(list)
                .filter(|root| root.is_dir())
                .collect()
        })
        .unwrap_or_default();
    for start in [std::env::current_exe().ok(), std::env::current_dir().ok()]
        .into_iter()
        .flatten()
    {
        for ancestor in start.ancestors() {
            let root = ancestor.join("node_modules");
            if root.is_dir() && !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

fn locate_bundled_binary(platform: &str, arch: &str) -> Option<ResolvedTokscaleBinary> {
    locate_bundled_binary_in(&repo_roots(), platform, arch)
}

fn locate_bundled_binary_in(
    roots: &[PathBuf],
    platform: &str,
    arch: &str,
) -> Option<ResolvedTokscaleBinary> {
    for root in roots {
        for package in package_candidates(platform, arch) {
            let package_dir = root.join(package);
            let package_json = package_dir.join("package.json");
            let path = package_dir.join("bin").join(binary_name(platform));
            if path.is_file() {
                return Some(ResolvedTokscaleBinary {
                    source: String::from("bundled"),
                    path,
                    version: Some(package_json_version(&package_json)),
                });
            }
        }
    }
    None
}

pub(crate) fn resolve_platform_binary(
    platform: &str,
    arch: &str,
) -> Option<ResolvedTokscaleBinary> {
    locate_bundled_binary(platform, arch).or_else(|| {
        locate_shim().map(|path| ResolvedTokscaleBinary {
            source: String::from("shim"),
            path,
            version: None,
        })
    })
}

fn locate_shim() -> Option<PathBuf> {
    for root in repo_roots() {
        let bin = root.join("@tokscale").join("cli").join("bin.js");
        if bin.is_file() {
            return Some(bin);
        }
    }
    None
}

fn env_object(env: &[(String, String)]) -> Value {
    let mut object = Map::new();
    for (key, value) in env {
        object.insert(key.clone(), Value::String(value.clone()));
    }
    Value::Object(object)
}

fn env_vec(value: &Value) -> Vec<(String, String)> {
    value
        .as_object()
        .map(|object| {
            object
                .iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|text| (key.clone(), text.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn tokscale_env_with_blanks_dropped(
    env: Vec<(String, String)>,
    platform: &str,
) -> Vec<(String, String)> {
    collectorcore_rs::port::tokscale_env_with_blanks_dropped(
        env_object(&env),
        Value::String(platform.to_string()),
    )
    .map(|value| env_vec(&value))
    .unwrap_or(env)
}

pub fn tokscale_command(
    platform: &str,
    arch: &str,
    env: Vec<(String, String)>,
) -> Option<TokscaleCommand> {
    let env = tokscale_env_with_blanks_dropped(env, platform);
    let resolved = resolve_platform_binary(platform, arch)?;
    let identity = format!(
        "{}|{}|{}|",
        resolved.source,
        resolved.path.display(),
        resolved.version.as_deref().unwrap_or("")
    );
    if resolved.source != "shim" {
        return Some(TokscaleCommand {
            identity,
            bin: resolved.path,
            prefix_args: vec![],
            env,
        });
    }
    let mut shim_env = env;
    shim_env.push((String::from("ELECTRON_RUN_AS_NODE"), String::from("1")));
    Some(TokscaleCommand {
        identity,
        bin: PathBuf::from("node"),
        prefix_args: vec![resolved.path.display().to_string()],
        env: shim_env,
    })
}

#[derive(Debug, Clone)]
pub struct TokscaleFailure {
    pub message: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

impl std::fmt::Display for TokscaleFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TokscaleFailure {}

pub fn parse_json_output(stdout: &str) -> Result<Value, String> {
    let text = stdout.trim();
    if text.is_empty() {
        return Err(String::from("tokscale produced empty stdout"));
    }
    if let Ok(value) = serde_json::from_str(text) {
        return Ok(value);
    }
    let mut starts: Vec<usize> = [text.find('{'), text.find('[')]
        .into_iter()
        .flatten()
        .collect();
    starts.sort_unstable();
    for start in starts {
        if let Ok(value) = serde_json::from_str(&text[start..]) {
            return Ok(value);
        }
    }
    Err(format!(
        "Could not parse tokscale JSON output: {}",
        text.chars().take(300).collect::<String>()
    ))
}

#[derive(Debug)]
pub struct TokscaleOutput {
    pub stdout: String,
    pub stderr: String,
    pub status: std::process::ExitStatus,
}

pub async fn run_output(
    command: &TokscaleCommand,
    args: &[String],
    timeout_ms: u64,
) -> Result<TokscaleOutput, TokscaleFailure> {
    run_output_cancellable(command, args, timeout_ms, None).await
}

pub async fn run_output_cancellable(
    command: &TokscaleCommand,
    args: &[String],
    timeout_ms: u64,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<TokscaleOutput, TokscaleFailure> {
    use tokio::io::AsyncReadExt;

    let mut process = tokio::process::Command::new(&command.bin);
    process
        .args(command.prefix_args.iter().chain(args.iter()))
        .env_clear()
        .envs(command.env.iter().map(|(key, value)| (key, value)))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = process.spawn().map_err(|error| TokscaleFailure {
        message: error.to_string(),
        stderr: String::new(),
        exit_code: None,
        timed_out: false,
    })?;
    let child_pid = child.id().unwrap_or(0);
    // collector.js:279 lowers every scan child right after spawn; off Windows
    // this is a no-op and spawns no task.
    let _restore_guard =
        crate::subprocesspriority::lower_with_restore(crate::pricing::host_platform(), child_pid);
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_task = tokio::spawn(async move {
        let mut out = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut out).await;
        }
        out
    });
    let stderr_task = tokio::spawn(async move {
        let mut out = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut out).await;
        }
        out
    });
    let cancel_wait = async move {
        if let Some(cancel) = cancel {
            cancel.cancelled().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::pin!(cancel_wait);
    enum Terminal {
        Completed(Result<std::io::Result<std::process::ExitStatus>, tokio::time::error::Elapsed>),
        Cancelled,
    }
    let terminal = tokio::select! {
        _ = &mut cancel_wait => Terminal::Cancelled,
        result = tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), child.wait()) => Terminal::Completed(result),
    };
    let status = match terminal {
        Terminal::Cancelled => {
            crate::syncprocess::terminate_child(&mut child, child_pid).await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(TokscaleFailure {
                message: String::from("tokscale scan cancelled"),
                stderr: String::new(),
                exit_code: None,
                timed_out: false,
            });
        }
        Terminal::Completed(Err(_)) => {
            crate::syncprocess::terminate_child(&mut child, child_pid).await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(TokscaleFailure {
                message: format!("tokscale timed out after {timeout_ms}ms"),
                stderr: String::new(),
                exit_code: None,
                timed_out: true,
            });
        }
        Terminal::Completed(Ok(result)) => result.map_err(|error| TokscaleFailure {
            message: error.to_string(),
            stderr: String::new(),
            exit_code: None,
            timed_out: false,
        })?,
    };
    let stdout = stdout_task.await.ok().unwrap_or_default();
    let stderr = stderr_task.await.ok().unwrap_or_default();
    Ok(TokscaleOutput {
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
        status,
    })
}

pub async fn run_json_detailed(
    command: &TokscaleCommand,
    args: &[String],
    timeout_ms: u64,
) -> Result<Value, TokscaleFailure> {
    run_json_detailed_cancellable(command, args, timeout_ms, None).await
}

pub async fn run_json_detailed_cancellable(
    command: &TokscaleCommand,
    args: &[String],
    timeout_ms: u64,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<Value, TokscaleFailure> {
    let output = run_output_cancellable(command, args, timeout_ms, cancel).await?;
    if !output.status.success() {
        let stderr = output.stderr.trim().chars().take(300).collect::<String>();
        return Err(TokscaleFailure {
            message: format!("tokscale exited with status {}: {}", output.status, stderr),
            stderr,
            exit_code: output.status.code(),
            timed_out: false,
        });
    }
    parse_json_output(&output.stdout).map_err(|message| TokscaleFailure {
        message,
        stderr: String::new(),
        exit_code: None,
        timed_out: false,
    })
}

pub async fn run_json(
    command: &TokscaleCommand,
    args: &[String],
    timeout_ms: u64,
) -> Result<Value, String> {
    run_json_detailed(command, args, timeout_ms)
        .await
        .map_err(|error| error.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_roots_find_a_binary_that_has_no_node_modules_ancestor() {
        let root = std::env::temp_dir().join(format!("tm-tokscale-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (platform, arch) = ("darwin", "arm64");
        let package = package_candidates(platform, arch)[0];
        let bin = root.join("unpacked/node_modules").join(package).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(binary_name(platform)), b"#!/bin/sh\n").unwrap();
        std::fs::write(
            root.join("unpacked/node_modules")
                .join(package)
                .join("package.json"),
            r#"{"version":"9.9.9"}"#,
        )
        .unwrap();
        let roots = node_modules_roots(Some(root.join("unpacked/node_modules").as_os_str()));
        assert_eq!(roots.first(), Some(&root.join("unpacked/node_modules")));
        let found =
            locate_bundled_binary_in(&roots, platform, arch).expect("explicit root is searched");
        assert_eq!(found.version.as_deref(), Some("9.9.9"));
        assert!(locate_bundled_binary_in(&[], platform, arch).is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parses_json_after_noise_prefix() {
        assert_eq!(
            parse_json_output("noise {\"entries\":[]}").unwrap(),
            serde_json::json!({"entries": []})
        );
    }

    #[test]
    fn drops_blank_xdg_env_on_posix() {
        let env = vec![
            ("XDG_DATA_HOME".to_string(), "   ".to_string()),
            ("KEEP".to_string(), "1".to_string()),
        ];
        let out = tokscale_env_with_blanks_dropped(env, "linux");
        assert!(!out.iter().any(|(key, _)| key == "XDG_DATA_HOME"));
        assert!(out.iter().any(|(key, _)| key == "KEEP"));
    }

    #[test]
    fn finds_the_development_bundled_binary() {
        let command = tokscale_command("darwin", "arm64", vec![]).unwrap();
        assert!(command.bin.is_file() || command.bin == *"node");
        assert!(command.identity.starts_with("bundled|") || command.identity.starts_with("shim|"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_json_captures_child_stdout() {
        let command = TokscaleCommand {
            bin: PathBuf::from("/bin/sh"),
            prefix_args: vec!["-c".into(), "printf '{\"ok\":true}'".into()],
            env: vec![],
            identity: String::new(),
        };
        assert_eq!(
            run_json(&command, &[], 1000).await.unwrap(),
            serde_json::json!({"ok": true})
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn cancellable_output_confirms_child_close() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("tm-tokscale-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let pid_file = root.join("pid");
        let bin = root.join("fake-tokscale");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nwhile true; do /bin/sleep 1; done\n",
                pid_file.display()
            ),
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&bin).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&bin, permissions).unwrap();
        let cancel = crate::cancellation::CancellationToken::default();
        let call_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let command = TokscaleCommand {
                bin,
                prefix_args: vec![],
                env: vec![],
                identity: String::from("tokscale-cancel-test"),
            };
            run_output_cancellable(&command, &[], 30_000, Some(&call_cancel)).await
        });
        let mut pid = None;
        for _ in 0..100 {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(value) = text.trim().parse::<i32>()
            {
                pid = Some(value);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let pid = pid.expect("fake tokscale did not write its pid");
        cancel.cancel();
        let failure = task.await.unwrap().unwrap_err();
        assert!(!failure.timed_out);
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        let _ = std::fs::remove_dir_all(root);
    }
}
