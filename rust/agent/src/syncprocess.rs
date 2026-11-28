use crate::tokscale::TokscaleCommand;

#[cfg(unix)]
fn signal_pid(pid: u32, signal: i32) {
    if pid > 0 && pid <= i32::MAX as u32 {
        unsafe {
            libc::kill(pid as i32, signal);
        }
    }
}

async fn terminate_child(child: &mut tokio::process::Child, pid: u32) -> bool {
    #[cfg(unix)]
    {
        signal_pid(pid, libc::SIGTERM);
        if matches!(
            tokio::time::timeout(std::time::Duration::from_millis(2_000), child.wait()).await,
            Ok(Ok(_))
        ) {
            return true;
        }
    }
    let _ = child.start_kill();
    matches!(
        tokio::time::timeout(std::time::Duration::from_millis(5_000), child.wait()).await,
        Ok(Ok(_))
    )
}

pub struct ProcessCapture {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub struct ProcessFailure {
    pub code: &'static str,
    pub stage: &'static str,
    pub detail: String,
    pub exit_code: Option<i32>,
    pub child_pid: u32,
    pub started_at_ms: i64,
}

pub(crate) fn classify_detail(client: &str, text: &str) -> String {
    clienthealth_rs::port::classify_client_sync_detail_code(serde_json::json!({
        "client": client,
        "text": text
    }))
    .ok()
    .and_then(|value| value.as_str().map(str::to_string))
    .unwrap_or_else(|| String::from("unknown"))
}

/// Run one tokscale subcommand with bounded stdout/stderr capture and a real
/// termination pass on timeout. Lock ownership and provider-specific result
/// parsing stay with the caller.
pub async fn run_tokscale_process_capture(
    command: &TokscaleCommand,
    client: &str,
    args: &[String],
    timeout_ms: u64,
    stderr_max_bytes: usize,
) -> Result<ProcessCapture, ProcessFailure> {
    use tokio::io::AsyncReadExt;

    let mut process = tokio::process::Command::new(&command.bin);
    let full_args = command
        .prefix_args
        .iter()
        .cloned()
        .chain(args.iter().cloned())
        .collect::<Vec<_>>();
    process
        .args(full_args)
        .env_clear()
        .envs(command.env.iter().map(|(key, value)| (key, value)))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let started_at_ms = crate::runtime::now_ms();
    let mut child = process.spawn().map_err(|error| ProcessFailure {
        code: "sync-spawn-failed",
        stage: "spawn",
        detail: classify_detail(client, &error.to_string()),
        exit_code: None,
        child_pid: 0,
        started_at_ms,
    })?;
    let child_pid = child.id().unwrap_or(0);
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
            let mut chunk = [0_u8; 8192];
            while let Ok(read) = pipe.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                let remaining = stderr_max_bytes.saturating_sub(out.len());
                if remaining > 0 {
                    out.extend_from_slice(&chunk[..read.min(remaining)]);
                }
            }
        }
        out
    });
    let wait_result =
        tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), child.wait()).await;
    let (status, timed_out) = match wait_result {
        Ok(result) => (Some(result.map_err(|error| error.to_string())), false),
        Err(_) => {
            let _ = terminate_child(&mut child, child_pid).await;
            (None, true)
        }
    };
    if timed_out {
        stderr_task.abort();
        stdout_task.abort();
        return Err(ProcessFailure {
            code: "sync-timeout",
            stage: "timeout",
            detail: String::from("unknown"),
            exit_code: None,
            child_pid,
            started_at_ms,
        });
    }
    let stderr = stderr_task.await.ok().unwrap_or_default();
    let stdout = stdout_task.await.ok().unwrap_or_default();
    let status = match status.unwrap() {
        Ok(status) => status,
        Err(error) => {
            return Err(ProcessFailure {
                code: "sync-spawn-failed",
                stage: "spawn",
                detail: classify_detail(client, &error),
                exit_code: None,
                child_pid,
                started_at_ms,
            });
        }
    };
    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr).to_string();
        return Err(ProcessFailure {
            code: "sync-exit-error",
            stage: "process-exit",
            detail: classify_detail(client, &stderr_text),
            exit_code: status.code(),
            child_pid,
            started_at_ms,
        });
    }
    Ok(ProcessCapture { stdout, stderr })
}
