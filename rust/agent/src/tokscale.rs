use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct TokscaleCommand {
    pub bin: PathBuf,
    pub prefix_args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub identity: String,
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

fn repo_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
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

fn locate_bundled_binary(platform: &str, arch: &str) -> Option<(PathBuf, String)> {
    for root in repo_roots() {
        for package in package_candidates(platform, arch) {
            let package_dir = root.join(package);
            let package_json = package_dir.join("package.json");
            let bin = package_dir.join("bin").join(binary_name(platform));
            if bin.is_file() {
                return Some((bin, package_json_version(&package_json)));
            }
        }
    }
    None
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
    if let Some((bin, version)) = locate_bundled_binary(platform, arch) {
        return Some(TokscaleCommand {
            identity: format!("bundled|{}|{version}|", bin.display()),
            bin,
            prefix_args: vec![],
            env,
        });
    }
    let shim = locate_shim()?;
    let mut shim_env = env;
    shim_env.push((String::from("ELECTRON_RUN_AS_NODE"), String::from("1")));
    Some(TokscaleCommand {
        identity: format!("shim|{}||", shim.display()),
        bin: PathBuf::from("node"),
        prefix_args: vec![shim.display().to_string()],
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
        &text.chars().take(300).collect::<String>()
    ))
}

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
    let mut process = tokio::process::Command::new(&command.bin);
    process
        .args(command.prefix_args.iter().chain(args.iter()))
        .env_clear()
        .envs(command.env.iter().map(|(key, value)| (key, value)))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let child = process.spawn().map_err(|error| TokscaleFailure {
        message: error.to_string(),
        stderr: String::new(),
        exit_code: None,
        timed_out: false,
    })?;
    let output = match tokio::time::timeout(
        std::time::Duration::from_millis(timeout_ms),
        child.wait_with_output(),
    )
    .await
    {
        Ok(result) => result.map_err(|error| TokscaleFailure {
            message: error.to_string(),
            stderr: String::new(),
            exit_code: None,
            timed_out: false,
        })?,
        Err(_) => {
            return Err(TokscaleFailure {
                message: format!("tokscale timed out after {timeout_ms}ms"),
                stderr: String::new(),
                exit_code: None,
                timed_out: true,
            });
        }
    };
    Ok(TokscaleOutput {
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        status: output.status,
    })
}

pub async fn run_json_detailed(
    command: &TokscaleCommand,
    args: &[String],
    timeout_ms: u64,
) -> Result<Value, TokscaleFailure> {
    let output = run_output(command, args, timeout_ms).await?;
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
        assert!(command.bin.is_file() || command.bin == PathBuf::from("node"));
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
}
