use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::cursorusagesource::SyncOutcome;
use crate::tokscale::TokscaleCommand;

const SYNC_MIN_INTERVAL_MS: i64 = 300_000;
const SYNC_SOURCE_EVENT_MIN_INTERVAL_MS: i64 = 10_000;
const ANTIGRAVITY_SYNC_TIMEOUT_MS: u64 = 30_000;
const LOCK_MAX_BYTES: u64 = 128;
// Enough UTF-8 bytes to preserve the 8K UTF-16-code-unit classification window.
const STDERR_MAX_BYTES: usize = 24 * 1024;

#[derive(Clone, Debug, Default)]
struct SyncState {
    last_sync_at: i64,
    last_sync_failed: bool,
    attempt_seq: i64,
    pending_attempt_seq: i64,
    pending_claim_previous_sync_at: Option<i64>,
    attempt_previous_sync_at: i64,
    attempt_previous_last_attempt_at: i64,
    has_completed_attempt: bool,
    last_attempt_at: i64,
    last_success_at: i64,
    last_failure_code: String,
    last_failure_stage: String,
    last_detail_code: String,
    last_exit_code: Option<i32>,
}

#[derive(Clone, Default)]
pub struct SelfSyncThrottle {
    states: Arc<Mutex<HashMap<String, SyncState>>>,
}

struct AttemptOutcome {
    failed: bool,
    code: String,
    failure_stage: String,
    detail_code: String,
    exit_code: Option<i32>,
    now_ms: i64,
}

impl SelfSyncThrottle {
    pub fn claim(&self, kind: &str, min_interval_ms: i64, now_ms: i64) -> bool {
        let mut states = self.states.lock().unwrap();
        let state = states.entry(kind.to_string()).or_default();
        let elapsed = now_ms - state.last_sync_at;
        if elapsed >= 0 && elapsed < min_interval_ms {
            return false;
        }
        state.pending_claim_previous_sync_at = Some(state.last_sync_at);
        state.last_sync_at = now_ms;
        true
    }

    pub fn ms_until_due(&self, kind: &str, min_interval_ms: i64, now_ms: i64) -> i64 {
        let states = self.states.lock().unwrap();
        let Some(state) = states.get(kind) else {
            return 0;
        };
        let elapsed = now_ms - state.last_sync_at;
        if elapsed < 0 {
            return 0;
        }
        (min_interval_ms - elapsed).max(0)
    }

    pub fn source_floor_ms(&self, kind: &str) -> i64 {
        if self
            .states
            .lock()
            .unwrap()
            .get(kind)
            .is_some_and(|state| state.last_sync_failed)
        {
            SYNC_MIN_INTERVAL_MS
        } else {
            SYNC_SOURCE_EVENT_MIN_INTERVAL_MS
        }
    }

    pub fn begin_attempt(&self, kind: &str, now_ms: i64) -> i64 {
        let mut states = self.states.lock().unwrap();
        let state = states.entry(kind.to_string()).or_default();
        state.attempt_seq += 1;
        state.pending_attempt_seq = state.attempt_seq;
        state.attempt_previous_sync_at = state
            .pending_claim_previous_sync_at
            .take()
            .unwrap_or(state.last_sync_at);
        state.attempt_previous_last_attempt_at = state.last_attempt_at;
        state.last_attempt_at = now_ms;
        state.attempt_seq
    }

    pub fn cancel_attempt(&self, kind: &str, attempt: i64) -> bool {
        let mut states = self.states.lock().unwrap();
        let state = states.entry(kind.to_string()).or_default();
        if attempt != state.attempt_seq || state.pending_attempt_seq != attempt {
            return false;
        }
        state.last_sync_at = state.attempt_previous_sync_at;
        state.last_attempt_at = state.attempt_previous_last_attempt_at;
        state.pending_attempt_seq = 0;
        state.attempt_seq += 1;
        true
    }

    fn complete_attempt(&self, kind: &str, attempt: i64, outcome: AttemptOutcome) {
        let mut states = self.states.lock().unwrap();
        let state = states.entry(kind.to_string()).or_default();
        if attempt != state.attempt_seq || state.pending_attempt_seq != attempt {
            return;
        }
        state.pending_attempt_seq = 0;
        state.has_completed_attempt = true;
        state.last_sync_failed = outcome.failed;
        if !outcome.failed {
            state.last_success_at = outcome.now_ms;
            state.last_failure_code.clear();
            state.last_failure_stage.clear();
            state.last_detail_code.clear();
            state.last_exit_code = None;
            return;
        }
        state.last_failure_code = if matches!(
            outcome.code.as_str(),
            "sync-failed" | "sync-timeout" | "sync-spawn-failed" | "sync-exit-error"
        ) {
            outcome.code
        } else {
            String::from("sync-failed")
        };
        state.last_failure_stage = if outcome.failure_stage.is_empty() {
            String::from("unknown")
        } else {
            outcome.failure_stage
        };
        state.last_detail_code = if outcome.detail_code.is_empty() {
            String::from("unknown")
        } else {
            outcome.detail_code
        };
        state.last_exit_code = outcome.exit_code;
    }

    pub fn status(&self, kind: &str) -> Value {
        let states = self.states.lock().unwrap();
        let Some(state) = states.get(kind) else {
            return json!({
                "state": "idle",
                "lastAttemptAt": 0,
                "lastSuccessAt": 0,
                "failureCode": "",
                "failureStage": "",
                "detailCode": "",
                "exitCode": Value::Null
            });
        };
        let status = if state.pending_attempt_seq != 0 {
            "pending"
        } else if state.has_completed_attempt {
            if state.last_sync_failed {
                "failed"
            } else {
                "ok"
            }
        } else {
            "idle"
        };
        json!({
            "state": status,
            "lastAttemptAt": state.last_attempt_at,
            "lastSuccessAt": state.last_success_at,
            "failureCode": state.last_failure_code,
            "failureStage": state.last_failure_stage,
            "detailCode": state.last_detail_code,
            "exitCode": state.last_exit_code.map(Value::from).unwrap_or(Value::Null)
        })
    }

    pub fn statuses_json(&self) -> Value {
        let mut object = Map::new();
        object.insert(String::from("cursor"), self.status("cursor"));
        object.insert(String::from("antigravity"), self.status("antigravity"));
        Value::Object(object)
    }
}

fn enabled(clients_csv: &str, client: &str) -> bool {
    clients_csv
        .split(',')
        .map(|value| value.trim().to_ascii_lowercase())
        .collect::<HashSet<_>>()
        .contains(client)
}

fn antigravity_data_present(home: &str) -> bool {
    ["antigravity", "antigravity-ide", "antigravity-backup"]
        .iter()
        .any(|name| Path::new(home).join(".gemini").join(name).is_dir())
}

fn sync_lock_path(
    home: &str,
    env: &HashMap<String, String>,
    platform: &str,
) -> Result<String, String> {
    let mut object = Map::new();
    for (key, value) in env {
        object.insert(key.clone(), Value::String(value.clone()));
    }
    let config = tokscaleconfig_rs::port::tokscale_config_dir(json!({
        "env": Value::Object(object),
        "homeDir": home,
        "platform": platform,
        "windowsFolders": crate::sources::windows_folders_json(),
    }))?
    .as_str()
    .ok_or_else(|| String::from("tokscaleConfigDir did not return a string"))?
    .to_string();
    Ok(Path::new(&config)
        .join("antigravity-cache")
        .join("sync.lock")
        .to_string_lossy()
        .into_owned())
}

#[cfg(unix)]
fn same_file_identity(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    left.dev() == right.dev() && left.ino() == right.ino()
}

#[cfg(not(unix))]
fn same_file_identity(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    left.len() == right.len()
        && left
            .modified()
            .ok()
            .zip(right.modified().ok())
            .is_some_and(|(a, b)| a == b)
}

fn remove_owned_sync_lock(
    lock_path: &str,
    child_pid: u32,
    child_started_at_ms: i64,
    now_ms: i64,
) -> bool {
    if child_pid == 0 {
        return false;
    }
    let path = Path::new(lock_path);
    let Ok(first) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !first.file_type().is_file()
        || first.file_type().is_symlink()
        || first.len() > LOCK_MAX_BYTES
    {
        return false;
    }
    let Ok(record) = std::fs::read_to_string(path) else {
        return false;
    };
    let mut parts = record.split_whitespace();
    let recorded_pid = parts.next().and_then(|part| part.parse::<u32>().ok());
    let recorded_at = parts.next().and_then(|part| part.parse::<i64>().ok());
    if parts.next().is_some() || recorded_pid != Some(child_pid) {
        return false;
    }
    let Some(recorded_at) = recorded_at else {
        return false;
    };
    let earliest = child_started_at_ms / 1000 - 1;
    let latest = now_ms / 1000 + 1;
    if recorded_at < earliest || recorded_at > latest {
        return false;
    }
    let Ok(final_stat) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !same_file_identity(&first, &final_stat) {
        return false;
    }
    if std::fs::read_to_string(path).ok().as_deref() != Some(record.as_str()) {
        return false;
    }
    std::fs::remove_file(path).is_ok()
}

/// Per-collector queue of source events whose client cache sync is waiting on
/// the shared throttle floor. Timer ownership stays in the collector runtime.
#[derive(Default)]
pub struct SourceSyncQueue {
    pending: Vec<String>,
    pending_set: HashSet<String>,
}

impl SourceSyncQueue {
    pub fn record(&mut self, kind: &str) {
        if self.pending_set.insert(kind.to_string()) {
            self.pending.push(kind.to_string());
        }
    }

    pub fn take_due(&mut self, throttle: &SelfSyncThrottle, now_ms: i64) -> Vec<String> {
        let mut due = Vec::new();
        let mut retained = Vec::new();
        for kind in std::mem::take(&mut self.pending) {
            let floor = throttle.source_floor_ms(&kind);
            if throttle.ms_until_due(&kind, floor, now_ms) == 0 {
                self.pending_set.remove(&kind);
                due.push(kind);
            } else {
                retained.push(kind);
            }
        }
        self.pending = retained;
        due
    }

    pub fn next_delay_ms(&self, throttle: &SelfSyncThrottle, now_ms: i64) -> Option<i64> {
        if self.pending.is_empty() {
            return None;
        }
        self.pending
            .iter()
            .map(|kind| throttle.ms_until_due(kind, throttle.source_floor_ms(kind), now_ms))
            .min()
            .map(|wait| wait.max(1).min(i64::from(i32::MAX)))
    }

    pub fn acknowledge(&mut self, kinds: &[String]) -> Vec<String> {
        let mut acknowledged = Vec::new();
        for kind in kinds {
            if self.pending_set.remove(kind) {
                acknowledged.push(kind.clone());
            }
        }
        if !acknowledged.is_empty() {
            self.pending.retain(|kind| self.pending_set.contains(kind));
        }
        acknowledged
    }

    pub fn restore(&mut self, consumed: &[String], kind: &str) {
        if consumed.iter().any(|consumed| consumed == kind) {
            self.record(kind);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

async fn run_antigravity_sync_process(
    command: &TokscaleCommand,
    timeout_ms: u64,
    lock_path: &str,
) -> Result<(), crate::syncprocess::ProcessFailure> {
    let args = [String::from("antigravity"), String::from("sync")];
    let result = crate::syncprocess::run_tokscale_process_capture(
        command,
        "antigravity",
        &args,
        timeout_ms,
        STDERR_MAX_BYTES,
        true,
    )
    .await;
    if let Err(failure) = &result
        && failure.stage == "timeout"
    {
        remove_owned_sync_lock(
            lock_path,
            failure.child_pid,
            failure.started_at_ms,
            crate::runtime::now_ms(),
        );
    }
    result.map(|_| ())
}

struct AntigravitySyncInput<'a> {
    command: &'a TokscaleCommand,
    clients_csv: &'a str,
    home: &'a str,
    env: &'a HashMap<String, String>,
    platform: &'a str,
    dry_run: bool,
}

async fn maybe_sync_antigravity_inner(
    input: &AntigravitySyncInput<'_>,
    throttle: &SelfSyncThrottle,
    min_interval_ms: i64,
) -> Result<bool, String> {
    if !enabled(input.clients_csv, "antigravity") || !antigravity_data_present(input.home) {
        return Ok(false);
    }
    let now = crate::runtime::now_ms();
    if !throttle.claim("antigravity", min_interval_ms, now) {
        return Ok(false);
    }
    let attempt = throttle.begin_attempt("antigravity", now);
    let lock_path = sync_lock_path(input.home, input.env, input.platform)?;
    let result =
        run_antigravity_sync_process(input.command, ANTIGRAVITY_SYNC_TIMEOUT_MS, &lock_path).await;
    let finished_at = crate::runtime::now_ms();
    match result {
        Ok(()) => {
            throttle.complete_attempt(
                "antigravity",
                attempt,
                AttemptOutcome {
                    failed: false,
                    code: String::new(),
                    failure_stage: String::new(),
                    detail_code: String::new(),
                    exit_code: None,
                    now_ms: finished_at,
                },
            );
        }
        Err(failure) => {
            if input.dry_run {
                eprintln!("antigravity sync failed: {}", failure.code);
            } else {
                println!("antigravity sync failed: {}", failure.code);
            }
            throttle.complete_attempt(
                "antigravity",
                attempt,
                AttemptOutcome {
                    failed: true,
                    code: failure.code.to_string(),
                    failure_stage: failure.stage.to_string(),
                    detail_code: failure.detail,
                    exit_code: failure.exit_code,
                    now_ms: finished_at,
                },
            );
        }
    }
    Ok(true)
}

/// Run the Antigravity cache sync when this ordinary tick is allowed to.
/// Cursor intentionally remains outside this first slice: its account-aware
/// snapshot/lifecycle lane is a separate runtime contract.
pub async fn maybe_sync_antigravity(
    command: &TokscaleCommand,
    clients_csv: &str,
    home: &str,
    env: &HashMap<String, String>,
    platform: &str,
    throttle: &SelfSyncThrottle,
    dry_run: bool,
) -> Result<bool, String> {
    maybe_sync_antigravity_inner(
        &AntigravitySyncInput {
            command,
            clients_csv,
            home,
            env,
            platform,
            dry_run,
        },
        throttle,
        SYNC_MIN_INTERVAL_MS,
    )
    .await
}

/// Source-event catch-up uses the shared failure-aware floor: normally ten
/// seconds, but back to the idle cadence after a failed sync.
pub async fn maybe_sync_antigravity_source_event(
    command: &TokscaleCommand,
    clients_csv: &str,
    home: &str,
    env: &HashMap<String, String>,
    platform: &str,
    throttle: &SelfSyncThrottle,
    dry_run: bool,
) -> Result<bool, String> {
    let floor = throttle.source_floor_ms("antigravity");
    maybe_sync_antigravity_inner(
        &AntigravitySyncInput {
            command,
            clients_csv,
            home,
            env,
            platform,
            dry_run,
        },
        throttle,
        floor,
    )
    .await
}

struct CursorSyncInput<'a> {
    command: &'a TokscaleCommand,
    clients_csv: &'a str,
    lifecycle: &'a crate::cursorlifecycle::CursorLifecycle,
    cancel: Option<&'a crate::cancellation::CancellationToken>,
    timeout_ms: u64,
    dry_run: bool,
    on_failure: Option<&'a crate::cursorusagesource::FailureCallback>,
}

async fn maybe_sync_cursor_inner(
    input: &CursorSyncInput<'_>,
    throttle: &SelfSyncThrottle,
    min_interval_ms: i64,
) -> Result<SyncOutcome, String> {
    if input.cancel.is_some_and(|cancel| cancel.is_cancelled()) {
        return Ok(SyncOutcome::Cancelled);
    }
    if !enabled(input.clients_csv, "cursor") {
        return Ok(SyncOutcome::NotAttempted);
    }
    let now = crate::runtime::now_ms();
    if !throttle.claim("cursor", min_interval_ms, now) {
        return Ok(SyncOutcome::NotAttempted);
    }
    let attempt = throttle.begin_attempt("cursor", now);
    let result = crate::cursorsync::run_cursor_sync_cancellable(
        input.command,
        input.lifecycle,
        input.timeout_ms,
        input.cancel,
    )
    .await;
    let finished_at = crate::runtime::now_ms();
    match result {
        Ok(_) => {
            throttle.complete_attempt(
                "cursor",
                attempt,
                AttemptOutcome {
                    failed: false,
                    code: String::new(),
                    failure_stage: String::new(),
                    detail_code: String::new(),
                    exit_code: None,
                    now_ms: finished_at,
                },
            );
        }
        Err(failure) => {
            if failure.stage == "cancelled"
                || input.cancel.is_some_and(|cancel| cancel.is_cancelled())
            {
                throttle.cancel_attempt("cursor", attempt);
                return Ok(SyncOutcome::Cancelled);
            }
            if input.dry_run {
                eprintln!("cursor sync failed: {}", failure.code);
            } else {
                println!("cursor sync failed: {}", failure.code);
            }
            throttle.complete_attempt(
                "cursor",
                attempt,
                AttemptOutcome {
                    failed: true,
                    code: failure.code.to_string(),
                    failure_stage: failure.stage.to_string(),
                    detail_code: failure.detail,
                    exit_code: failure.exit_code,
                    now_ms: finished_at,
                },
            );
            if let Some(on_failure) = input.on_failure {
                on_failure("cursor");
            }
        }
    }
    Ok(SyncOutcome::Completed)
}

/// Run the Cursor cache sync when this ordinary tick is allowed to. The
/// account-aware snapshot lane that decides when runtime events consume this
/// actor remains a separate collector contract.
pub async fn maybe_sync_cursor(
    command: &TokscaleCommand,
    clients_csv: &str,
    lifecycle: &crate::cursorlifecycle::CursorLifecycle,
    throttle: &SelfSyncThrottle,
    dry_run: bool,
) -> Result<bool, String> {
    let outcome = maybe_sync_cursor_inner(
        &CursorSyncInput {
            command,
            clients_csv,
            lifecycle,
            cancel: None,
            timeout_ms: crate::cursorsync::CURSOR_BACKGROUND_SYNC_TIMEOUT_MS,
            dry_run,
            on_failure: None,
        },
        throttle,
        SYNC_MIN_INTERVAL_MS,
    )
    .await?;
    Ok(matches!(outcome, SyncOutcome::Completed))
}

pub struct CursorSyncControl<'a> {
    pub cancel: &'a crate::cancellation::CancellationToken,
    pub min_interval_ms: i64,
    pub timeout_ms: u64,
    pub throttle: &'a SelfSyncThrottle,
    pub dry_run: bool,
    pub on_failure: &'a crate::cursorusagesource::FailureCallback,
}

/// Cancellable Cursor sync entry used by the usage snapshot lane.
pub async fn maybe_sync_cursor_cancellable(
    command: &TokscaleCommand,
    clients_csv: &str,
    lifecycle: &crate::cursorlifecycle::CursorLifecycle,
    control: CursorSyncControl<'_>,
) -> Result<SyncOutcome, String> {
    maybe_sync_cursor_inner(
        &CursorSyncInput {
            command,
            clients_csv,
            lifecycle,
            cancel: Some(control.cancel),
            timeout_ms: control.timeout_ms,
            dry_run: control.dry_run,
            on_failure: Some(control.on_failure),
        },
        control.throttle,
        control.min_interval_ms,
    )
    .await
}

/// Source-event catch-up uses the shared failure-aware floor.
pub async fn maybe_sync_cursor_source_event(
    command: &TokscaleCommand,
    clients_csv: &str,
    lifecycle: &crate::cursorlifecycle::CursorLifecycle,
    throttle: &SelfSyncThrottle,
    dry_run: bool,
) -> Result<bool, String> {
    let floor = throttle.source_floor_ms("cursor");
    let outcome = maybe_sync_cursor_inner(
        &CursorSyncInput {
            command,
            clients_csv,
            lifecycle,
            cancel: None,
            timeout_ms: crate::cursorsync::CURSOR_BACKGROUND_SYNC_TIMEOUT_MS,
            dry_run,
            on_failure: None,
        },
        throttle,
        floor,
    )
    .await?;
    Ok(matches!(outcome, SyncOutcome::Completed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_rations_and_reports_success() {
        let throttle = SelfSyncThrottle::default();
        assert!(throttle.claim("antigravity", 300_000, 1_000_000));
        let attempt = throttle.begin_attempt("antigravity", 1_000_000);
        throttle.complete_attempt(
            "antigravity",
            attempt,
            AttemptOutcome {
                failed: false,
                code: String::new(),
                failure_stage: String::new(),
                detail_code: String::new(),
                exit_code: None,
                now_ms: 1_001_000,
            },
        );
        assert!(!throttle.claim("antigravity", 300_000, 1_100_000));
        assert!(throttle.claim("antigravity", 300_000, 1_301_000));
        let status = throttle.status("antigravity");
        assert_eq!(status["state"], "ok");
        assert_eq!(status["lastAttemptAt"], 1_000_000);
        assert_eq!(status["lastSuccessAt"], 1_001_000);
    }

    #[test]
    fn throttle_records_failure_details() {
        let throttle = SelfSyncThrottle::default();
        assert!(throttle.claim("antigravity", 300_000, 1_000_000));
        let attempt = throttle.begin_attempt("antigravity", 1_000_000);
        throttle.complete_attempt(
            "antigravity",
            attempt,
            AttemptOutcome {
                failed: true,
                code: String::from("sync-exit-error"),
                failure_stage: String::from("process-exit"),
                detail_code: String::from("rpc-failed"),
                exit_code: Some(7),
                now_ms: 1_002_000,
            },
        );
        let status = throttle.status("antigravity");
        assert_eq!(status["state"], "failed");
        assert_eq!(status["failureCode"], "sync-exit-error");
        assert_eq!(status["failureStage"], "process-exit");
        assert_eq!(status["detailCode"], "rpc-failed");
        assert_eq!(status["exitCode"], 7);
    }

    fn failed_attempt(throttle: &SelfSyncThrottle, now_ms: i64) {
        assert!(throttle.claim("antigravity", 300_000, now_ms));
        let attempt = throttle.begin_attempt("antigravity", now_ms);
        throttle.complete_attempt(
            "antigravity",
            attempt,
            AttemptOutcome {
                failed: true,
                code: String::from("sync-failed"),
                failure_stage: String::from("unknown"),
                detail_code: String::from("rpc-failed"),
                exit_code: None,
                now_ms: now_ms + 100,
            },
        );
    }

    #[test]
    fn source_sync_queue_waits_out_short_floor() {
        let throttle = SelfSyncThrottle::default();
        assert!(throttle.claim("antigravity", 300_000, 1_000_000));
        let mut queue = SourceSyncQueue::default();
        queue.record("antigravity");
        assert!(queue.take_due(&throttle, 1_005_000).is_empty());
        assert_eq!(queue.next_delay_ms(&throttle, 1_005_000), Some(5_000));
        assert_eq!(
            queue.take_due(&throttle, 1_010_000),
            vec![String::from("antigravity")]
        );
        assert!(queue.is_empty());
        assert_eq!(queue.next_delay_ms(&throttle, 1_010_000), None);
    }

    #[test]
    fn failed_sync_raises_source_floor_to_idle_cadence() {
        let throttle = SelfSyncThrottle::default();
        failed_attempt(&throttle, 1_000_000);
        let mut queue = SourceSyncQueue::default();
        queue.record("antigravity");
        assert_eq!(queue.next_delay_ms(&throttle, 1_010_000), Some(290_000));
        assert!(queue.take_due(&throttle, 1_010_000).is_empty());
    }

    #[test]
    fn acknowledge_and_restore_only_apply_to_consumed_events() {
        let mut queue = SourceSyncQueue::default();
        queue.record("cursor");
        queue.record("antigravity");
        assert_eq!(
            queue.acknowledge(&[String::from("cursor")]),
            vec![String::from("cursor")]
        );
        queue.restore(&[String::from("cursor")], "cursor");
        queue.restore(&[String::from("cursor")], "antigravity");
        assert_eq!(
            queue.take_due(&SelfSyncThrottle::default(), 1_000_000),
            vec![String::from("antigravity"), String::from("cursor")]
        );
    }

    #[test]
    fn cancelled_attempt_restores_claim_and_reporting_state() {
        let throttle = SelfSyncThrottle::default();
        assert!(throttle.claim("cursor", 300_000, 1_000_000));
        let attempt = throttle.begin_attempt("cursor", 1_000_100);
        assert!(throttle.cancel_attempt("cursor", attempt));
        assert_eq!(throttle.ms_until_due("cursor", 300_000, 1_000_200), 0);
        assert_eq!(throttle.status("cursor")["state"], "idle");
        assert_eq!(throttle.status("cursor")["lastAttemptAt"], 0);
    }

    #[cfg(unix)]
    fn fake_tokscale(script: &str, identity: &str) -> crate::tokscale::TokscaleCommand {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!(
            "token-monitor-agent-selfsync-{}-{}",
            identity,
            std::process::id()
        ));
        std::fs::write(&path, script).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        crate::tokscale::TokscaleCommand {
            bin: path,
            prefix_args: vec![],
            env: vec![],
            identity: identity.into(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_sync_is_rationed_after_success() {
        let root = std::env::temp_dir().join(format!("tm-selfsync-home-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".gemini/antigravity")).unwrap();
        let count_file = root.join("count");
        let command = fake_tokscale(
            format!(
                "#!/bin/sh\necho sync >> '{}'\nexit 0\n",
                count_file.display()
            )
            .as_str(),
            "antigravity-success-test",
        );
        let env = HashMap::new();
        let home_text = home.to_string_lossy().into_owned();
        let throttle = SelfSyncThrottle::default();
        for _ in 0..2 {
            assert!(
                maybe_sync_antigravity(
                    &command,
                    "antigravity",
                    &home_text,
                    &env,
                    "darwin",
                    &throttle,
                    true,
                )
                .await
                .unwrap()
                    || throttle.status("antigravity")["state"] == "ok"
            );
        }
        assert_eq!(
            std::fs::read_to_string(&count_file)
                .unwrap()
                .lines()
                .count(),
            1
        );
        assert_eq!(throttle.status("antigravity")["state"], "ok");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_sync_exit_failure_is_recorded() {
        let root =
            std::env::temp_dir().join(format!("tm-selfsync-fail-home-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".gemini/antigravity")).unwrap();
        let command = fake_tokscale(
            "#!/bin/sh\necho 'rpc failed' >&2\nexit 7\n",
            "antigravity-failure-test",
        );
        let env = HashMap::new();
        let home_text = home.to_string_lossy().into_owned();
        let throttle = SelfSyncThrottle::default();
        assert!(
            maybe_sync_antigravity(
                &command,
                "antigravity",
                &home_text,
                &env,
                "darwin",
                &throttle,
                true,
            )
            .await
            .unwrap()
        );
        let status = throttle.status("antigravity");
        assert_eq!(status["state"], "failed");
        assert_eq!(status["failureCode"], "sync-exit-error");
        assert_eq!(status["failureStage"], "process-exit");
        assert_eq!(status["exitCode"], 7);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cursor_sync_is_rationed_after_success() {
        let root = std::env::temp_dir().join(format!("tm-cursor-selfsync-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let count_file = root.join("count");
        let command = fake_tokscale(
            format!(
                "#!/bin/sh
echo sync >> '{}'
printf '%s' '{{\"synced\":true,\"rows\":1}}'
",
                count_file.display()
            )
            .as_str(),
            "cursor-success-test",
        );
        let lifecycle = crate::cursorlifecycle::CursorLifecycle::default();
        let throttle = SelfSyncThrottle::default();
        for _ in 0..2 {
            assert!(
                maybe_sync_cursor(&command, "cursor", &lifecycle, &throttle, true)
                    .await
                    .unwrap()
                    || throttle.status("cursor")["state"] == "ok"
            );
        }
        assert_eq!(
            std::fs::read_to_string(&count_file)
                .unwrap()
                .lines()
                .count(),
            1
        );
        assert_eq!(throttle.status("cursor")["state"], "ok");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cursor_sync_exit_failure_is_recorded() {
        let command = fake_tokscale(
            "#!/bin/sh
echo 'rpc failed' >&2
exit 7
",
            "cursor-failure-test",
        );
        let lifecycle = crate::cursorlifecycle::CursorLifecycle::default();
        let throttle = SelfSyncThrottle::default();
        assert!(
            maybe_sync_cursor(&command, "cursor", &lifecycle, &throttle, true)
                .await
                .unwrap()
        );
        let status = throttle.status("cursor");
        assert_eq!(status["state"], "failed");
        assert_eq!(status["failureCode"], "sync-exit-error");
        assert_eq!(status["failureStage"], "process-exit");
        assert_eq!(status["exitCode"], 7);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_child_and_removes_only_owned_lock() {
        let root = std::env::temp_dir().join(format!("tm-selfsync-lock-{}", std::process::id()));
        let lock = root.join("sync.lock");
        std::fs::create_dir_all(&root).unwrap();
        let command = fake_tokscale(
            format!(
                "#!/bin/sh\ntrap '' TERM\nprintf '%s %s' \"$$\" \"$(/bin/date +%s)\" > '{}'\nwhile true; do /bin/sleep 1; done\n",
                lock.display()
            )
            .as_str(),
            "antigravity-timeout-test",
        );
        let result = run_antigravity_sync_process(&command, 500, &lock.to_string_lossy()).await;
        assert!(result.is_err());
        assert!(!lock.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
