//! Codex local executor discovery (localExecutor.js parity): the desktop
//! launches `codex exec-server --environment-id <id>`; matching that process
//! is evidence of this computer's executor. Command lines are never retained
//! or logged.

use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;

fn assignment_re_fragment() -> &'static str {
    r#"(?:[A-Za-z0-9_.-]+=(?:\\"|[^\s"']|"(?:[^"\\]|\\.)*"|'[^']*')+|"[A-Za-z0-9_.-]+=(?:[^"\\]|\\.)*"|'[A-Za-z0-9_.-]+=[^']*')"#
}

fn executor_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            r#"^\s*(?:"(?:[^"]*[\\/])?codex(?:\.exe)?"|(?:[^\s"]*[\\/])?codex(?:\.exe)?)(?:\s+(?:-c|--config)\s+{})*\s+exec-server\s"#,
            assignment_re_fragment()
        ))
        .expect("executor regex compiles")
    })
}

fn environment_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:^|\s)--environment-id\s+"?([A-Za-z0-9_-]+)(?:"|\s|$)"#)
            .expect("environment-id regex compiles")
    })
}

pub fn executor_ids_from_processes(text: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let executor = executor_re();
    let env_id = environment_id_re();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(command) = executor.find(line) else {
            continue;
        };
        if let Some(captures) = env_id.captures(&line[command.end()..]) {
            ids.insert(captures[1].to_string());
        }
    }
    ids
}

/// JS truthiness for loosely-typed JSON markers: missing/null/false/""/0 are
/// falsy, everything else (including empty objects and arrays) is truthy.
pub fn js_truthy(value: Option<&serde_json::Value>) -> bool {
    match value {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        Some(serde_json::Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(_) => true,
    }
}

pub fn dots_originators() -> [&'static str; 2] {
    ["codex_work_cca", "codex_work_web"]
}

pub fn dots_thread_source(originator: &str) -> Option<&'static str> {
    match originator {
        "codex_work_cca" => Some("aeon_child"),
        "codex_work_web" => Some("user"),
        _ => None,
    }
}

/// localThreadEnvironment (localExecutor.js:74): admits exactly one local
/// environment owned by a live executor, an absolute cwd, a non-empty id and
/// model, and no path/ephemeral markers.
pub fn local_thread_environment(
    thread: &serde_json::Value,
    executor_ids: &BTreeSet<String>,
) -> Option<(String, String)> {
    let originator = thread
        .get("originator")
        .and_then(serde_json::Value::as_str)?;
    let expected_source = dots_thread_source(originator)?;
    if thread
        .get("threadSource")
        .and_then(serde_json::Value::as_str)
        != Some(expected_source)
    {
        return None;
    }
    if js_truthy(thread.get("path")) || js_truthy(thread.get("ephemeral")) {
        return None;
    }
    let id = thread.get("id").and_then(serde_json::Value::as_str)?;
    if id.is_empty() {
        return None;
    }
    let model = thread.get("model").and_then(serde_json::Value::as_str)?;
    if model.is_empty() {
        return None;
    }
    let environments = thread
        .get("environments")
        .and_then(serde_json::Value::as_array)?;
    if environments.len() != 1 {
        return None;
    }
    let environment = &environments[0];
    let environment_id = environment
        .get("environmentId")
        .and_then(serde_json::Value::as_str)?;
    if !executor_ids.contains(environment_id) {
        return None;
    }
    let cwd = environment.get("cwd").and_then(serde_json::Value::as_str)?;
    if cwd.is_empty() {
        return None;
    }
    let absolute = cwd.starts_with('/')
        || cwd.starts_with("\\\\")
        || (cwd.len() >= 3
            && cwd.as_bytes()[0].is_ascii_alphabetic()
            && cwd.as_bytes()[1] == b':'
            && (cwd.as_bytes()[2] == b'/' || cwd.as_bytes()[2] == b'\\'));
    if !absolute {
        return None;
    }
    Some((environment_id.to_string(), cwd.to_string()))
}

/// localExecutorIds (localExecutor.js:25): probe executor processes through
/// `ps -axo args=` or, on win32, a PowerShell CIM query. Returns None when the
/// probe itself is inconclusive (spawn failure, nonzero exit, timeout) so the
/// caller keeps its last observed owner set; stdout is capped at 4MiB and the
/// command line text is never retained beyond the parse.
pub async fn local_executor_ids(platform: &str) -> Option<BTreeSet<String>> {
    let win32 = platform == "win32";
    let (program, args): (&str, Vec<&str>) = if win32 {
        (
            "powershell.exe",
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_Process -Filter \"Name = 'codex.exe'\" | ForEach-Object { $_.CommandLine }",
            ],
        )
    } else {
        ("ps", vec!["-axo", "args="])
    };
    let timeout = std::time::Duration::from_millis(if win32 { 15000 } else { 2000 });
    let mut command = tokio::process::Command::new(program);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let read = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut text = Vec::new();
        let mut buffer = [0u8; 8192];
        let mut overflow = false;
        loop {
            match stdout.read(&mut buffer).await {
                Ok(0) => break,
                Ok(n) => {
                    if text.len() + n > 4 * 1024 * 1024 {
                        overflow = true;
                        break;
                    }
                    text.extend_from_slice(&buffer[..n]);
                }
                Err(_) => break,
            }
        }
        (text, overflow)
    });
    let outcome = tokio::time::timeout(timeout, child.wait()).await;
    let (text, overflow) = read.await.unwrap_or_default();
    match outcome {
        Ok(Ok(status)) if status.success() && !overflow => {
            Some(executor_ids_from_processes(&String::from_utf8_lossy(&text)))
        }
        Ok(Ok(_)) => None,
        Ok(Err(_)) => None,
        Err(_) => {
            // Timeout: kill the probe so a wedged ps cannot leak.
            let _ = child.kill().await;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(text: &str) -> Vec<String> {
        executor_ids_from_processes(text).into_iter().collect()
    }

    #[test]
    fn executor_ids_match_js_vectors() {
        assert_eq!(
            ids("codex exec-server --environment-id abc123 --other"),
            ["abc123"]
        );
        assert_eq!(
            ids("/usr/local/bin/codex exec-server --environment-id abc_def-1 x"),
            ["abc_def-1"]
        );
        assert_eq!(
            ids("\"/usr/local/bin/codex\" exec-server --environment-id q1 rest"),
            ["q1"]
        );
        assert_eq!(
            ids("codex -c foo=bar exec-server --environment-id c1 rest"),
            ["c1"]
        );
        assert_eq!(
            ids("codex --config foo=\"a b\" exec-server --environment-id c2 rest"),
            ["c2"]
        );
        assert_eq!(
            ids("codex.exe exec-server --environment-id w1 rest"),
            ["w1"]
        );
        assert!(ids("codex shell --environment-id nope").is_empty());
        assert!(ids("codex other exec-serverx --environment-id nope").is_empty());
        assert_eq!(
            ids("codex exec-server --environment-id \"qid9\" rest"),
            ["qid9"]
        );
        assert_eq!(
            ids(
                "noise\ncodex exec-server --environment-id first x\nmore\ncodex exec-server --environment-id second y"
            ),
            ["first", "second"]
        );
    }

    #[test]
    fn local_thread_environment_contract() {
        let executors = BTreeSet::from([String::from("env1")]);
        let good = serde_json::json!({
            "originator": "codex_work_cca", "threadSource": "aeon_child",
            "id": "t1", "model": "gpt-5", "environments": [{"environmentId": "env1", "cwd": "/home/u/p"}]
        });
        assert_eq!(
            local_thread_environment(&good, &executors),
            Some((String::from("env1"), String::from("/home/u/p")))
        );
        let mut wrong_source = good.clone();
        wrong_source["threadSource"] = serde_json::json!("user");
        assert_eq!(local_thread_environment(&wrong_source, &executors), None);
        let mut with_path = good.clone();
        with_path["path"] = serde_json::json!("/tmp/x");
        assert_eq!(local_thread_environment(&with_path, &executors), None);
        let mut two_envs = good.clone();
        two_envs["environments"] = serde_json::json!([
            {"environmentId": "env1", "cwd": "/a"},
            {"environmentId": "env1", "cwd": "/b"}
        ]);
        assert_eq!(local_thread_environment(&two_envs, &executors), None);
        let mut unknown_exec = good.clone();
        unknown_exec["environments"] = serde_json::json!([{"environmentId": "other", "cwd": "/a"}]);
        assert_eq!(local_thread_environment(&unknown_exec, &executors), None);
        let mut relative_cwd = good.clone();
        relative_cwd["environments"] =
            serde_json::json!([{"environmentId": "env1", "cwd": "rel/path"}]);
        assert_eq!(local_thread_environment(&relative_cwd, &executors), None);
        let web = serde_json::json!({
            "originator": "codex_work_web", "threadSource": "user",
            "id": "t2", "model": "gpt-5", "environments": [{"environmentId": "env1", "cwd": "C:\\work"}]
        });
        assert_eq!(
            local_thread_environment(&web, &executors),
            Some((String::from("env1"), String::from("C:\\work")))
        );
    }
}
