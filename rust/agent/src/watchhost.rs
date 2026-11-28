use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::watchpolicy::{watch_policy_entries_from_wire, watch_policy_entries_to_wire};
use crate::watchruntime::{WatchEvent, WatchEventKind, WatchFailure, WatchPrimitive};
use crate::watchsetup::WatchSetup;

pub const WATCH_WORKER_ARG: &str = "--watch-worker";
pub const WATCH_TERMINATE_CONFIRM_MS: u64 = 10_000;

#[derive(Clone)]
struct WatchWorkerConfig {
    dirs: Vec<String>,
    entries: Vec<crate::watchpolicy::WatchPolicyEntry>,
    use_polling: bool,
}

impl WatchWorkerConfig {
    fn from_setup(setup: &WatchSetup) -> Self {
        Self {
            dirs: setup.dirs.clone(),
            entries: setup.policy.entries.clone(),
            use_polling: setup.use_polling,
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "dirs": self.dirs,
            "entries": watch_policy_entries_to_wire(&self.entries),
            "usePolling": self.use_polling,
        })
    }

    fn from_json(value: &serde_json::Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or("watch worker config is not an object")?;
        let dirs = object
            .get("dirs")
            .and_then(serde_json::Value::as_array)
            .ok_or("watch worker config missing dirs")?
            .iter()
            .map(|dir| {
                dir.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| String::from("watch worker dir is not a string"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let entry_values = object
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .ok_or("watch worker config missing entries")?;
        Ok(Self {
            dirs,
            entries: watch_policy_entries_from_wire(entry_values)?,
            use_polling: object
                .get("usePolling")
                .and_then(serde_json::Value::as_bool)
                .ok_or("watch worker config missing usePolling")?,
        })
    }
}

fn event_kind_name(kind: WatchEventKind) -> &'static str {
    match kind {
        WatchEventKind::Add => "add",
        WatchEventKind::AddDir => "addDir",
        WatchEventKind::Change => "change",
        WatchEventKind::Unlink => "unlink",
        WatchEventKind::UnlinkDir => "unlinkDir",
        WatchEventKind::Other => "other",
    }
}

fn event_kind(name: &str) -> Option<WatchEventKind> {
    match name {
        "add" => Some(WatchEventKind::Add),
        "addDir" => Some(WatchEventKind::AddDir),
        "change" => Some(WatchEventKind::Change),
        "unlink" => Some(WatchEventKind::Unlink),
        "unlinkDir" => Some(WatchEventKind::UnlinkDir),
        "other" => Some(WatchEventKind::Other),
        _ => None,
    }
}

fn batch_to_json(events: &[WatchEvent], errors: &[WatchFailure]) -> serde_json::Value {
    serde_json::json!({
        "type": "batch",
        "events": events.iter().map(|event| serde_json::json!({
            "kind": event_kind_name(event.kind),
            "path": event.path,
            "unlinkedExporter": event.unlinked_exporter,
        })).collect::<Vec<_>>(),
        "errors": errors.iter().map(|error| serde_json::json!({
            "message": error.message,
            "descriptorCode": error.descriptor_code,
        })).collect::<Vec<_>>(),
    })
}

fn parse_descriptor_code(value: Option<&str>) -> Option<&'static str> {
    match value {
        Some("ENOSPC") => Some("ENOSPC"),
        Some("EMFILE") => Some("EMFILE"),
        Some("ENFILE") => Some("ENFILE"),
        _ => None,
    }
}

fn batch_from_json(
    value: &serde_json::Value,
) -> Result<(Vec<WatchEvent>, Vec<WatchFailure>), String> {
    if value.get("type").and_then(serde_json::Value::as_str) != Some("batch") {
        return Err(String::from("watch worker message is not a batch"));
    }
    let events = value
        .get("events")
        .and_then(serde_json::Value::as_array)
        .ok_or("watch worker batch missing events")?
        .iter()
        .map(|event| {
            let kind = event
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .and_then(event_kind)
                .ok_or("watch worker event has unknown kind")?;
            let path = event
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or("watch worker event missing path")?
                .to_string();
            Ok(WatchEvent {
                kind,
                path,
                unlinked_exporter: event
                    .get("unlinkedExporter")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let errors = value
        .get("errors")
        .and_then(serde_json::Value::as_array)
        .ok_or("watch worker batch missing errors")?
        .iter()
        .map(|error| {
            Ok(WatchFailure {
                message: error
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .ok_or("watch worker error missing message")?
                    .to_string(),
                descriptor_code: parse_descriptor_code(
                    error
                        .get("descriptorCode")
                        .and_then(serde_json::Value::as_str),
                ),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((events, errors))
}

type WorkerBatch = Result<(Vec<WatchEvent>, Vec<WatchFailure>), String>;

struct ProcessWatcher {
    child: Option<Child>,
    _stdin: Option<tokio::process::ChildStdin>,
    receiver: UnboundedReceiver<WorkerBatch>,
    config: WatchWorkerConfig,
}

impl ProcessWatcher {
    async fn start(
        config: WatchWorkerConfig,
        executable: &std::path::Path,
    ) -> Result<Self, String> {
        let mut child = Command::new(executable)
            .arg(WATCH_WORKER_ARG)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("watch worker spawn failed: {error}"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| String::from("watch worker stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| String::from("watch worker stdout unavailable"))?;
        let line = format!(
            "{}\n",
            serde_json::to_string(&config.to_json()).map_err(|error| error.to_string())?
        );
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|error| format!("watch worker configure failed: {error}"))?;
        stdin
            .flush()
            .await
            .map_err(|error| format!("watch worker configure failed: {error}"))?;
        let stdin = Some(stdin);

        let mut lines = BufReader::new(stdout).lines();
        let ready = lines
            .next_line()
            .await
            .map_err(|error| format!("watch worker ready failed: {error}"))?
            .ok_or_else(|| String::from("watch worker exited before ready"))?;
        let ready_type = serde_json::from_str::<serde_json::Value>(&ready)
            .ok()
            .and_then(|value| {
                value
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            });
        if ready_type.as_deref() != Some("ready") {
            return Err(String::from("watch worker did not confirm ready"));
        }

        let (sender, receiver) = unbounded_channel();
        tokio::spawn(async move {
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) if !line.trim().is_empty() => {
                        let parsed = serde_json::from_str::<serde_json::Value>(&line)
                            .map_err(|error| error.to_string())
                            .and_then(|value| batch_from_json(&value));
                        if sender.send(parsed).is_err() {
                            break;
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(error) => {
                        let _ = sender.send(Err(format!("watch worker output failed: {error}")));
                        break;
                    }
                }
            }
        });
        Ok(Self {
            child: Some(child),
            _stdin: stdin,
            receiver,
            config,
        })
    }

    async fn terminate(mut self) -> bool {
        let Some(mut child) = self.child.take() else {
            return true;
        };
        if let Err(error) = child.kill().await
            && error.kind() != std::io::ErrorKind::InvalidInput
        {
            return false;
        }
        tokio::time::timeout(
            Duration::from_millis(WATCH_TERMINATE_CONFIRM_MS),
            child.wait(),
        )
        .await
        .is_ok()
    }

    async fn confirm_exit(mut self) -> bool {
        let Some(mut child) = self.child.take() else {
            return true;
        };
        tokio::time::timeout(
            Duration::from_millis(WATCH_TERMINATE_CONFIRM_MS),
            child.wait(),
        )
        .await
        .is_ok()
    }
}

/// Watcher execution boundary. Prefer a same-binary child process so native
/// watcher descriptors and watcher memory do not live in the collector. If the
/// worker cannot start or exits, this falls back to the real in-process
/// primitive rather than silently disabling watching.
enum WatchHostInner {
    Process(ProcessWatcher),
    InProcess(WatchPrimitive),
    Closed,
}

pub struct WatchHost {
    inner: WatchHostInner,
}

impl WatchHost {
    pub async fn start(setup: &WatchSetup) -> Result<Self, WatchFailure> {
        let executable = std::env::current_exe().map_err(|error| WatchFailure {
            message: error.to_string(),
            descriptor_code: None,
        })?;
        Self::start_with_executable(setup, &executable).await
    }

    pub async fn start_with_executable(
        setup: &WatchSetup,
        executable: &std::path::Path,
    ) -> Result<Self, WatchFailure> {
        let config = WatchWorkerConfig::from_setup(setup);
        match ProcessWatcher::start(config.clone(), executable).await {
            Ok(process) => Ok(Self {
                inner: WatchHostInner::Process(process),
            }),
            Err(error) => {
                eprintln!(
                    "Token Monitor agent watch worker unavailable: {error}; using in-process watcher"
                );
                WatchPrimitive::start(&config.dirs, config.entries.clone(), config.use_polling).map(
                    |primitive| Self {
                        inner: WatchHostInner::InProcess(primitive),
                    },
                )
            }
        }
    }

    pub async fn next_batch(&mut self) -> Option<(Vec<WatchEvent>, Vec<WatchFailure>)> {
        loop {
            match &mut self.inner {
                WatchHostInner::Closed => return None,
                WatchHostInner::InProcess(primitive) => return primitive.next_batch().await,
                WatchHostInner::Process(process) => match process.receiver.recv().await {
                    Some(Ok(batch)) => return Some(batch),
                    Some(Err(error)) => {
                        return Some((
                            Vec::new(),
                            vec![WatchFailure {
                                message: error,
                                descriptor_code: None,
                            }],
                        ));
                    }
                    None => {}
                },
            }
            let closed = std::mem::replace(&mut self.inner, WatchHostInner::Closed);
            let WatchHostInner::Process(process) = closed else {
                continue;
            };
            let config = process.config.clone();
            if !process.confirm_exit().await {
                return Some((
                    Vec::new(),
                    vec![WatchFailure {
                        message: String::from(
                            "watch worker exit was not confirmed after output closed",
                        ),
                        descriptor_code: None,
                    }],
                ));
            }
            eprintln!("Token Monitor agent watch worker exited; using in-process watcher");
            match WatchPrimitive::start(&config.dirs, config.entries.clone(), config.use_polling) {
                Ok(primitive) => {
                    self.inner = WatchHostInner::InProcess(primitive);
                }
                Err(error) => return Some((Vec::new(), vec![error])),
            }
        }
    }

    /// Terminate the worker and wait for process exit before replacement. A
    /// false result means descriptor release is not confirmed; callers must
    /// not start another watcher generation in that state.
    pub async fn terminate(self) -> bool {
        match self.inner {
            WatchHostInner::Process(process) => process.terminate().await,
            WatchHostInner::InProcess(_) | WatchHostInner::Closed => true,
        }
    }
}

pub async fn run_worker() -> Result<(), String> {
    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    let line = lines
        .next_line()
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| String::from("watch worker config missing"))?;
    let value =
        serde_json::from_str::<serde_json::Value>(&line).map_err(|error| error.to_string())?;
    let config = WatchWorkerConfig::from_json(&value)?;
    let mut primitive = WatchPrimitive::start(&config.dirs, config.entries, config.use_polling)
        .map_err(|error| error.to_string())?;
    let mut stdout = tokio::io::stdout();
    stdout
        .write_all(b"{\"type\":\"ready\"}\n")
        .await
        .map_err(|error| error.to_string())?;
    stdout.flush().await.map_err(|error| error.to_string())?;
    loop {
        tokio::select! {
            batch = primitive.next_batch() => {
                let Some((events, errors)) = batch else { break };
                let line = serde_json::to_string(&batch_to_json(&events, &errors))
                    .map_err(|error| error.to_string())?;
                stdout
                    .write_all(line.as_bytes())
                    .await
                    .map_err(|error| error.to_string())?;
                stdout
                    .write_all(b"\n")
                    .await
                    .map_err(|error| error.to_string())?;
                stdout.flush().await.map_err(|error| error.to_string())?;
            }
            input = lines.next_line() => {
                match input {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_batch_round_trips_events_and_descriptor_errors() {
        let events = vec![
            WatchEvent {
                kind: WatchEventKind::AddDir,
                path: String::from("/tmp/a"),
                unlinked_exporter: None,
            },
            WatchEvent {
                kind: WatchEventKind::Unlink,
                path: String::from("/tmp/b"),
                unlinked_exporter: Some(String::from("/tmp/exporter.jsonl")),
            },
        ];
        let errors = vec![WatchFailure {
            message: String::from("watch limit"),
            descriptor_code: Some("ENOSPC"),
        }];
        let wire = batch_to_json(&events, &errors);
        assert_eq!(batch_from_json(&wire).unwrap(), (events, errors));
    }

    #[test]
    fn invalid_worker_batch_is_rejected() {
        assert!(
            batch_from_json(&serde_json::json!({"type":"batch","events":[],"errors":[]})).is_ok()
        );
        assert!(
            batch_from_json(&serde_json::json!({"type":"other","events":[],"errors":[]})).is_err()
        );
    }
}
