//! Tokio driver for [`LimitsRuntimeCore`]: executes effects — timer arming,
//! probe dispatch with the physical deadline plus cleanup grace, cancellation
//! — and feeds probe outcomes and timer fires back as events. One driver task
//! owns the core, so every state transition keeps the JS single-threaded
//! ordering the port depends on.
//!
//! Timer handling uses a single recomputed sleep rather than per-timer tasks:
//! effects rewrite the deadline table and the loop sleeps until the earliest
//! one, which makes cancellation exact without fencing tokens.
//!
//! The production probe seam is deliberately empty in this slice: no provider
//! fetchers are ported yet, so every probe resolves the same way the JS
//! collector resolves a provider without a fetcher — a single `notConfigured`
//! row. The seam accepts injected fetchers for tests.

use crate::limitsruntime::{
    DispatchRequest, Effect, LimitsRuntimeConfig, LimitsRuntimeCore, ProbeOutcome, TimerKind,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc, oneshot, watch};

pub type LimitsFetcher =
    Arc<dyn Fn(DispatchRequest, Arc<dyn Fn(f64) + Send + Sync>) -> ProbeOutcome + Send + Sync>;

enum Command {
    Refresh {
        scope: Value,
        reason: String,
        done: oneshot::Sender<()>,
    },
    ProbeDone {
        dispatch_id: u64,
        outcome: ProbeOutcome,
        retry_after_ms: Option<f64>,
    },
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum TimerSlot {
    Interval,
    Reset,
    Urgency,
    Retry(u8),
}

#[derive(Clone)]
pub struct LimitsRuntimeHandle {
    commands: mpsc::UnboundedSender<Command>,
    snapshots: watch::Receiver<Value>,
}

impl LimitsRuntimeHandle {
    /// Resolves when every intent of this refresh has settled — settled being
    /// committed, superseded or deferred, mirroring the JS promise.
    pub async fn refresh(&self, scope: Value, reason: &str) {
        let (done, wait) = oneshot::channel();
        if self
            .commands
            .send(Command::Refresh {
                scope,
                reason: String::from(reason),
                done,
            })
            .is_ok()
        {
            let _ = wait.await;
        }
    }

    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
    }

    /// The latest published normalized limits summary. Always present — the
    /// constructor publishes the initial (usually empty) snapshot.
    pub fn current_snapshot(&self) -> Value {
        self.snapshots.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Value> {
        self.snapshots.clone()
    }
}

fn js_random_unit() -> f64 {
    // Math.random equivalent: uniform in [0, 1) from OS entropy. The retry
    // jitter clamps the draw into [0, 0.999999999] itself.
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("OS entropy for retry jitter");
    let bits = u64::from_le_bytes(bytes) >> 11;
    (bits as f64) / ((1u64 << 53) as f64)
}

fn wall_now_ms() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn slot_key(provider: &str) -> u8 {
    // Retry timers are per provider; the slot key only needs to distinguish
    // providers inside one driver's deadline table.
    let mut hash: u8 = 0;
    for byte in provider.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(byte);
    }
    hash
}

/// The default probe seam: mirrors `probeLimitProvider` for a provider whose
/// fetcher is missing — one normalized `notConfigured` row, no network.
fn default_probe_rows(provider: &str) -> Vec<Value> {
    vec![json!({
        "provider": provider,
        "status": "notConfigured",
        "updatedAt": crate::runtime::iso_from_ms(wall_now_ms() as i64),
        "windows": []
    })]
}

pub fn spawn_limits_runtime(
    config: LimitsRuntimeConfig,
    fetcher: Option<LimitsFetcher>,
) -> LimitsRuntimeHandle {
    let now: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(wall_now_ms);
    let random: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(js_random_unit);
    let mut core = LimitsRuntimeCore::new(config, now, random);
    core.start();
    let (commands, mut inbox) = mpsc::unbounded_channel::<Command>();
    let (snapshots, receiver) = watch::channel(core.snapshot());
    let initial = core.snapshot();
    drop(initial);
    let commands_for_probes = commands.clone();
    tokio::spawn(async move {
        let core = Arc::new(Mutex::new(core));
        let mut deadlines: HashMap<TimerSlot, (String, f64)> = HashMap::new();
        let mut probe_cancel: HashMap<u64, tokio::task::AbortHandle> = HashMap::new();
        let mut joins: Vec<(HashSet<u64>, oneshot::Sender<()>)> = Vec::new();
        loop {
            // Compute the earliest pending deadline for the select sleep.
            let earliest = deadlines
                .values()
                .map(|(_, at)| *at)
                .fold(f64::INFINITY, f64::min);
            let sleep = tokio::time::sleep(if earliest.is_finite() {
                let delay = (earliest - wall_now_ms()).max(0.0);
                std::time::Duration::from_millis(delay as u64)
            } else {
                std::time::Duration::from_millis(u64::MAX / 2)
            });
            tokio::select! {
                command = inbox.recv() => {
                    let Some(command) = command else { break };
                    match command {
                        Command::Refresh { scope, reason, done } => {
                            let intent_ids = {
                                let mut core = core.lock().await;
                                core.refresh(scope, &reason)
                            };
                            // A refresh joins once every spawned intent has
                            // settled — committed, superseded or deferred.
                            if intent_ids.is_empty() {
                                let _ = done.send(());
                            } else {
                                joins.push((intent_ids.into_iter().collect(), done));
                            }
                            process_effects(&core, &mut deadlines, &mut probe_cancel, &commands_for_probes, &snapshots, &mut joins, fetcher.as_ref()).await;
                            flush_pump(&core, &mut deadlines, &mut probe_cancel, &commands_for_probes, &snapshots, &mut joins, fetcher.as_ref()).await;
                        }
                        Command::ProbeDone { dispatch_id, outcome, retry_after_ms } => {
                            probe_cancel.remove(&dispatch_id);
                            {
                                let mut core = core.lock().await;
                                core.probe_finished(dispatch_id, outcome, retry_after_ms);
                            }
                            process_effects(&core, &mut deadlines, &mut probe_cancel, &commands_for_probes, &snapshots, &mut joins, fetcher.as_ref()).await;
                            flush_pump(&core, &mut deadlines, &mut probe_cancel, &commands_for_probes, &snapshots, &mut joins, fetcher.as_ref()).await;
                        }
                        Command::Stop => {
                            {
                                let mut core = core.lock().await;
                                core.stop();
                            }
                            process_effects(&core, &mut deadlines, &mut probe_cancel, &commands_for_probes, &snapshots, &mut joins, fetcher.as_ref()).await;
                            for (_, sender) in joins.drain(..) {
                                let _ = sender.send(());
                            }
                            break;
                        }
                    }
                }
                _ = sleep => {
                    let now = wall_now_ms();
                    let fired: Vec<(TimerSlot, String)> = deadlines
                        .iter()
                        .filter(|(_, (_, at))| *at <= now)
                        .map(|(slot, (provider, _))| (*slot, provider.clone()))
                        .collect();
                    for (slot, provider) in fired {
                        deadlines.remove(&slot);
                        let timer = match slot {
                            TimerSlot::Interval => TimerKind::Interval,
                            TimerSlot::Reset => TimerKind::Reset,
                            TimerSlot::Urgency => TimerKind::Urgency,
                            TimerSlot::Retry(_) => TimerKind::Retry(provider),
                        };
                        {
                            let mut core = core.lock().await;
                            core.timer_fired(timer);
                        }
                        process_effects(&core, &mut deadlines, &mut probe_cancel, &commands_for_probes, &snapshots, &mut joins, fetcher.as_ref()).await;
                    }
                    flush_pump(&core, &mut deadlines, &mut probe_cancel, &commands_for_probes, &snapshots, &mut joins, fetcher.as_ref()).await;
                }
            }
        }
    });
    LimitsRuntimeHandle {
        commands,
        snapshots: receiver,
    }
}

async fn flush_pump(
    core: &Arc<Mutex<LimitsRuntimeCore>>,
    deadlines: &mut HashMap<TimerSlot, (String, f64)>,
    probe_cancel: &mut HashMap<u64, tokio::task::AbortHandle>,
    commands: &mpsc::UnboundedSender<Command>,
    snapshots: &watch::Sender<Value>,
    joins: &mut Vec<(HashSet<u64>, oneshot::Sender<()>)>,
    fetcher: Option<&LimitsFetcher>,
) {
    {
        let mut core = core.lock().await;
        core.run_scheduled_pump();
    }
    process_effects(
        core,
        deadlines,
        probe_cancel,
        commands,
        snapshots,
        joins,
        fetcher,
    )
    .await;
}

async fn process_effects(
    core: &Arc<Mutex<LimitsRuntimeCore>>,
    deadlines: &mut HashMap<TimerSlot, (String, f64)>,
    probe_cancel: &mut HashMap<u64, tokio::task::AbortHandle>,
    commands: &mpsc::UnboundedSender<Command>,
    snapshots: &watch::Sender<Value>,
    joins: &mut Vec<(HashSet<u64>, oneshot::Sender<()>)>,
    fetcher: Option<&LimitsFetcher>,
) {
    let effects = {
        let mut core = core.lock().await;
        core.take_effects()
    };
    for effect in effects {
        match effect {
            Effect::ArmInterval { delay_ms } => {
                deadlines.insert(
                    TimerSlot::Interval,
                    (String::new(), wall_now_ms() + delay_ms),
                );
            }
            Effect::CancelInterval => {
                deadlines.remove(&TimerSlot::Interval);
            }
            Effect::ArmReset { delay_ms } => {
                deadlines.insert(TimerSlot::Reset, (String::new(), wall_now_ms() + delay_ms));
            }
            Effect::CancelReset => {
                deadlines.remove(&TimerSlot::Reset);
            }
            Effect::ArmUrgency { delay_ms } => {
                deadlines.insert(
                    TimerSlot::Urgency,
                    (String::new(), wall_now_ms() + delay_ms),
                );
            }
            Effect::CancelUrgency => {
                deadlines.remove(&TimerSlot::Urgency);
            }
            Effect::ArmRetry { provider, delay_ms } => {
                deadlines.insert(
                    TimerSlot::Retry(slot_key(&provider)),
                    (provider, wall_now_ms() + delay_ms),
                );
            }
            Effect::CancelRetry { provider } => {
                deadlines.remove(&TimerSlot::Retry(slot_key(&provider)));
            }
            Effect::Dispatch(request) => {
                spawn_probe(request, probe_cancel, commands, fetcher);
            }
            Effect::CancelProbe { dispatch_id } => {
                if let Some(handle) = probe_cancel.remove(&dispatch_id) {
                    handle.abort();
                }
                // An aborted probe still reports back: the completion path is
                // the single place executor capacity is released, and the core
                // fences the commit through its epochs either way.
                let _ = commands.send(Command::ProbeDone {
                    dispatch_id,
                    outcome: ProbeOutcome::Error {
                        status: None,
                        code: Some(String::from("ABORT_ERR")),
                        retry_after_ms: None,
                    },
                    retry_after_ms: None,
                });
            }
            Effect::Publish { snapshot } => {
                let _ = snapshots.send(snapshot);
            }
            Effect::SettleIntent {
                intent_id,
                outcome: _,
            } => {
                let mut completed = Vec::new();
                for (index, (pending, _)) in joins.iter_mut().enumerate() {
                    pending.remove(&intent_id);
                    if pending.is_empty() {
                        completed.push(index);
                    }
                }
                for index in completed.into_iter().rev() {
                    let (_, sender) = joins.remove(index);
                    let _ = sender.send(());
                }
            }
        }
    }
}

fn spawn_probe(
    request: DispatchRequest,
    probe_cancel: &mut HashMap<u64, tokio::task::AbortHandle>,
    commands: &mpsc::UnboundedSender<Command>,
    fetcher: Option<&LimitsFetcher>,
) {
    let dispatch_id = request.dispatch_id;
    let provider = request.provider.clone();
    let deadline_ms = request.deadline_ms;
    let fetcher = fetcher.cloned();
    let commands = commands.clone();
    let task = tokio::spawn(async move {
        let reported: Arc<std::sync::Mutex<Option<f64>>> = Arc::new(std::sync::Mutex::new(None));
        let reporter: Arc<dyn Fn(f64) + Send + Sync> = {
            let reported = reported.clone();
            Arc::new(move |value| {
                if value.is_finite() && value > 0.0 {
                    let mut guard = reported.lock().expect("reported");
                    *guard = Some(guard.map_or(value, |current| current.max(value)));
                }
            })
        };
        let outcome = tokio::select! {
            result = tokio::task::spawn_blocking({
                let request = request;
                let reporter = reporter.clone();
                move || {
                    if let Some(fetcher) = fetcher {
                        fetcher(request, reporter)
                    } else {
                        ProbeOutcome::Rows(default_probe_rows(&request.provider))
                    }
                }
            }) => {
                match result {
                    Ok(outcome) => outcome,
                    Err(_) => ProbeOutcome::Error { status: None, code: Some(String::from("ABORT_ERR")), retry_after_ms: None },
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(deadline_ms as u64)) => {
                ProbeOutcome::Error {
                    status: Some(String::from("timeout")),
                    code: Some(String::from("PROBE_TIMEOUT")),
                    retry_after_ms: None,
                }
            }
        };
        let retry_after_ms = reported.lock().expect("reported").to_owned();
        let _ = provider;
        let _ = commands.send(Command::ProbeDone {
            dispatch_id,
            outcome,
            retry_after_ms,
        });
    });
    probe_cancel.insert(dispatch_id, task.abort_handle());
}

/// `parseLimitProviders`: omission keeps the historical default (every
/// catalog provider); an explicitly empty setting means none. Unknown ids are
/// dropped against the catalog allowlist, deduped, lowercased.
pub fn parse_limit_providers(raw: &str) -> Vec<String> {
    let catalog = limitproviders_rs::port::catalog_ids();
    let source: Vec<String> = if raw.trim().is_empty() {
        catalog.iter().map(|id| String::from(*id)).collect()
    } else {
        raw.split(',')
            .map(|item| item.trim().to_lowercase())
            .collect()
    };
    let mut seen = std::collections::HashSet::new();
    let mut providers = Vec::new();
    for provider in source {
        if provider.is_empty()
            || !catalog.contains(&provider.as_str())
            || !seen.insert(provider.clone())
        {
            continue;
        }
        providers.push(provider);
    }
    providers
}

pub fn config_from_agent(
    enabled: bool,
    providers_csv: &str,
    refresh_mode: &str,
    refresh_ms: f64,
) -> Option<LimitsRuntimeConfig> {
    if !enabled {
        return None;
    }
    let providers = parse_limit_providers(providers_csv);
    Some(LimitsRuntimeConfig {
        options: json!({
            "limitsEnabled": true,
            "limitProviders": providers,
            "limitsRefreshMode": refresh_mode,
            "limitsRefreshMs": refresh_ms
        }),
        enabled: true,
        adaptive: refresh_mode == "adaptive",
        refresh_ms,
        providers,
    })
}

/// `deviceState` wire contract: the limits block is the record's last key.
/// Re-inserting guarantees the position even if a stale block exists, and the
/// summary is always a plain object here. Usage content is never touched.
pub fn merge_limits_into_summary(summary: &mut Value, snapshot: &Value) {
    if let Some(object) = summary.as_object_mut() {
        object.remove("limits");
        object.insert(String::from("limits"), snapshot.clone());
    }
}

/// Production seam: no provider fetchers are ported in this slice, so probes
/// resolve through the missing-fetcher path (a `notConfigured` row), exactly
/// like the JS collector for a provider without a fetcher.
pub fn spawn_limits_runtime_with_defaults(config: LimitsRuntimeConfig) -> LimitsRuntimeHandle {
    spawn_limits_runtime(config, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_limit_providers_defaults_to_catalog_and_filters_unknowns() {
        let catalog = limitproviders_rs::port::catalog_ids();
        let defaulted = parse_limit_providers("");
        assert_eq!(defaulted.len(), catalog.len());
        assert_eq!(defaulted[0], catalog[0]);
        let filtered = parse_limit_providers("Claude, bogus, claude, codex");
        assert_eq!(
            filtered,
            vec![String::from("claude"), String::from("codex")]
        );
    }

    #[test]
    fn merge_places_limits_as_the_last_key_and_never_touches_usage() {
        let mut summary = json!({
            "deviceId": "dev",
            "today": { "totalTokens": 42, "claudeWebCookie": "never-here" },
            "month": {},
            "allTime": {},
            "sessions": []
        });
        let before: serde_json::Map<String, Value> = summary.as_object().unwrap().clone();
        let snapshot = json!({ "updatedAt": null, "refreshMs": 300000, "providers": [] });
        merge_limits_into_summary(&mut summary, &snapshot);
        let keys: Vec<&String> = summary.as_object().unwrap().keys().collect();
        assert_eq!(keys.last().copied(), Some(&String::from("limits")));
        // Every pre-existing key is byte-identical and in its original position.
        for (index, key) in keys.iter().take(keys.len() - 1).enumerate() {
            let original = before.keys().nth(index).expect("original key");
            assert_eq!(key, &original);
            assert_eq!(summary.get(*key), before.get(*key));
        }
        // A repeated merge replaces rather than duplicates, keeping last position.
        let updated = json!({ "updatedAt": "2026-07-21T00:00:00.000Z", "refreshMs": 300000, "providers": [] });
        merge_limits_into_summary(&mut summary, &updated);
        let keys: Vec<&String> = summary.as_object().unwrap().keys().collect();
        assert_eq!(keys.iter().filter(|k| ***k == "limits").count(), 1);
        assert_eq!(keys.last().copied(), Some(&String::from("limits")));
        assert_eq!(
            summary["limits"]["updatedAt"],
            json!("2026-07-21T00:00:00.000Z")
        );
    }

    #[tokio::test]
    async fn driver_publishes_not_configured_rows_through_the_missing_fetcher_path() {
        let config = config_from_agent(true, "claude,codex", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime(config, None);
        handle.refresh(json!({}), "startup-once").await;
        let snapshot = handle.current_snapshot();
        let keys: Vec<&String> = snapshot.as_object().unwrap().keys().collect();
        assert_eq!(keys, vec!["updatedAt", "refreshMs", "providers"]);
        let rows = snapshot["providers"].as_array().expect("providers");
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| row["status"] == json!("notConfigured"))
        );
        assert!(
            rows.iter()
                .all(|row| row["windows"].as_array().unwrap().is_empty())
        );
        assert!(snapshot.get("multiAccountProviders").is_none());
        handle.stop();
    }

    #[tokio::test]
    async fn probe_input_narrows_providers_and_never_leaks_credentials_into_rows() {
        // A credential in the agent config legitimately reaches the probe
        // input — providers need it — but the committed rows and published
        // snapshot must never contain it.
        let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured_clone = captured.clone();
        let fetcher: LimitsFetcher = Arc::new(move |request, _reporter| {
            captured_clone.lock().unwrap().push(request);
            ProbeOutcome::Rows(vec![json!({
                "provider": "claude",
                "status": "ok",
                "updatedAt": "2026-07-21T00:00:00.000Z",
                "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 10.0 }]
            })])
        });
        let mut config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        config.options.as_object_mut().unwrap().insert(
            String::from("opencodeCookie"),
            json!("sk-secret-cookie-value"),
        );
        let handle = spawn_limits_runtime(config, Some(fetcher));
        handle.refresh(json!({}), "startup-once").await;
        let requests = captured.lock().unwrap();
        assert!(!requests.is_empty());
        let first = &requests[0];
        assert_eq!(first.config["limitProviders"], json!(["claude"]));
        // The credential was available to the probe input (as in JS)…
        assert_eq!(
            first.config["opencodeCookie"],
            json!("sk-secret-cookie-value")
        );
        // …but the published snapshot carries no trace of it.
        let wire = handle.current_snapshot().to_string();
        assert!(!wire.contains("sk-secret-cookie-value"));
        assert!(!wire.contains("opencodeCookie"));
        // previousLimits is scoped to this runtime's accepted rows only.
        assert!(
            first.config["previousLimits"]["providers"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        handle.stop();
    }

    #[tokio::test]
    async fn rate_limited_probe_enters_cooldown_and_defers_interval_refresh() {
        let calls = Arc::new(std::sync::Mutex::new(0usize));
        let calls_clone = calls.clone();
        let fetcher: LimitsFetcher = Arc::new(move |_request, reporter| {
            *calls_clone.lock().unwrap() += 1;
            reporter(2_000.0);
            ProbeOutcome::Error {
                status: Some(String::from("rateLimited")),
                code: None,
                retry_after_ms: None,
            }
        });
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime(config, Some(fetcher));
        handle.refresh(json!({}), "startup-once").await;
        let snapshot = handle.current_snapshot();
        assert_eq!(snapshot["providers"][0]["status"], json!("rateLimited"));
        let probed = *calls.lock().unwrap();
        // A non-bypass refresh inside the cooldown defers rather than probing again.
        handle
            .refresh(json!({ "provider": "claude" }), "interval")
            .await;
        assert_eq!(
            *calls.lock().unwrap(),
            probed,
            "cooldown deferral never reaches the probe"
        );
        handle.stop();
    }
}
