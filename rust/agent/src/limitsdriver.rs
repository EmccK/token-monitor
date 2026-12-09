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
//! Provider fetchers are resolved through an id-keyed registry: a missing
//! entry keeps the JS collector's missing-fetcher result — a single
//! `notConfigured` row — while a registered provider owns only its own probe.
//! The seam itself is async and cancellable: a fetcher builds a future instead
//! of blocking a thread, so dropping it at the hard deadline actually cancels
//! in-flight IO, and the cancellation token mirrors the JS probe signal for
//! cooperative unwinding of resources plain future-drop cannot reclaim.

use crate::cancellation::CancellationToken;
use crate::limitsruntime::{
    DispatchRequest, Effect, LimitsRuntimeConfig, LimitsRuntimeCore, ProbeOutcome, TimerKind,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc, oneshot, watch};

pub type ProbeFuture = Pin<Box<dyn Future<Output = ProbeOutcome> + Send>>;

/// The per-probe channels mirroring the JS probe context. The dispatch
/// request carries the config snapshot, scope, reason and deadline; these
/// are the two pieces of plumbing the probe needs while it runs.
pub struct ProbeContext {
    /// Mirrors `onRetryAfter`: the driver keeps the maximum positive finite
    /// value reported during the probe and feeds it to the retry policy.
    pub report_retry_after: Arc<dyn Fn(f64) + Send + Sync>,
    /// Mirrors the probe abort signal: fired when the dispatch is superseded
    /// or the runtime stops, and again when the hard deadline expires. The
    /// probe future itself is never killed before the deadline, so a fetcher
    /// can unwind resources plain future-drop cannot reclaim — exactly like
    /// a JS probe reacting to its signal while the runtime stops listening.
    pub cancel: CancellationToken,
}

pub type LimitsFetcher = Arc<dyn Fn(DispatchRequest, ProbeContext) -> ProbeFuture + Send + Sync>;
/// Fetcher lookup by provider id. A missing entry is the JS missing-fetcher
/// path; a present entry owns that provider's probe without affecting others.
pub type LimitsFetcherRegistry = Arc<dyn Fn(&str) -> Option<LimitsFetcher> + Send + Sync>;
pub type LimitsUpdateObserver = Arc<dyn Fn(Value) + Send + Sync>;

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
    /// Queue a refresh synchronously and return the promise-like receiver. The
    /// synchronous half matters for startup-once parity: JS queues that command
    /// before the runtime's first microtask pump, so it supersedes the queued
    /// startup refresh before either becomes a physical probe.
    pub fn queue_refresh(&self, scope: Value, reason: &str) -> oneshot::Receiver<()> {
        let (done, wait) = oneshot::channel();
        let _ = self.commands.send(Command::Refresh {
            scope,
            reason: String::from(reason),
            done,
        });
        wait
    }

    /// Resolves when every intent of this refresh has settled — settled being
    /// committed, superseded or deferred, mirroring the JS promise.
    pub async fn refresh(&self, scope: Value, reason: &str) {
        let _ = self.queue_refresh(scope, reason).await;
    }

    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
    }

    /// The latest published normalized limits summary. Always present — the
    /// constructor publishes the initial (usually empty) snapshot.
    pub fn current_snapshot(&self) -> Value {
        self.snapshots.borrow().clone()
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

pub(crate) fn wall_now_ms() -> f64 {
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

/// Build an id-dispatching registry from explicit entries. Tests and the
/// production provider wave use the same shape; cloning the Arc fetcher is
/// cheap and keeps the lookup itself synchronous like JS object indexing.
pub fn registry_from_fetchers(entries: Vec<(&str, LimitsFetcher)>) -> LimitsFetcherRegistry {
    let entries: HashMap<String, LimitsFetcher> = entries
        .into_iter()
        .map(|(provider, fetcher)| (String::from(provider), fetcher))
        .collect();
    Arc::new(move |provider| entries.get(provider).cloned())
}

struct EffectDriver {
    commands: mpsc::UnboundedSender<Command>,
    snapshots: watch::Sender<Value>,
    joins: Vec<(HashSet<u64>, oneshot::Sender<()>)>,
    fetchers: Option<LimitsFetcherRegistry>,
    on_update: Option<LimitsUpdateObserver>,
}

impl EffectDriver {
    async fn process_effects(
        &mut self,
        core: &Arc<Mutex<LimitsRuntimeCore>>,
        deadlines: &mut HashMap<TimerSlot, (String, f64)>,
        probe_cancel: &mut HashMap<u64, CancellationToken>,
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
                    spawn_probe(
                        request,
                        probe_cancel,
                        &self.commands,
                        self.fetchers.as_ref(),
                    );
                }
                Effect::CancelProbe { dispatch_id } => {
                    // Cancellation is cooperative: the token mirrors the JS
                    // controller abort, and the probe task keeps running so the
                    // fetcher can unwind before the hard deadline drops it.
                    if let Some(token) = probe_cancel.remove(&dispatch_id) {
                        token.cancel();
                    }
                    // A cancelled probe still reports back: the completion path is
                    // the single place executor capacity is released, and the core
                    // fences the commit through its epochs either way.
                    let _ = self.commands.send(Command::ProbeDone {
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
                    // JS calls onUpdate synchronously while rebuilding the
                    // snapshot, before the refresh intent settles. The observer
                    // therefore runs before SettleIntent effects below.
                    if let Some(on_update) = &self.on_update {
                        on_update(snapshot.clone());
                    }
                    let _ = self.snapshots.send(snapshot);
                }
                Effect::SettleIntent {
                    intent_id,
                    outcome: _,
                } => {
                    let mut completed = Vec::new();
                    for (index, (pending, _)) in self.joins.iter_mut().enumerate() {
                        pending.remove(&intent_id);
                        if pending.is_empty() {
                            completed.push(index);
                        }
                    }
                    for index in completed.into_iter().rev() {
                        let (_, sender) = self.joins.remove(index);
                        let _ = sender.send(());
                    }
                }
            }
        }
    }

    async fn flush_pump(
        &mut self,
        core: &Arc<Mutex<LimitsRuntimeCore>>,
        deadlines: &mut HashMap<TimerSlot, (String, f64)>,
        probe_cancel: &mut HashMap<u64, CancellationToken>,
    ) {
        {
            let mut core = core.lock().await;
            core.run_scheduled_pump();
        }
        self.process_effects(core, deadlines, probe_cancel).await;
    }

    fn settle_all_joins(&mut self) {
        for (_, sender) in self.joins.drain(..) {
            let _ = sender.send(());
        }
    }
}

pub fn spawn_limits_runtime(
    config: LimitsRuntimeConfig,
    fetchers: Option<LimitsFetcherRegistry>,
) -> LimitsRuntimeHandle {
    spawn_limits_runtime_with_observer(config, fetchers, None)
}

pub fn spawn_limits_runtime_with_observer(
    config: LimitsRuntimeConfig,
    fetchers: Option<LimitsFetcherRegistry>,
    on_update: Option<LimitsUpdateObserver>,
) -> LimitsRuntimeHandle {
    spawn_limits_runtime_inner(config, fetchers, on_update, None, HashMap::new())
}

/// JS passes `deps.env` into the limits runtime; production uses this so
/// account-slot job counts and the multiAccountProviders wire key are real.
pub fn spawn_limits_runtime_with_env(
    config: LimitsRuntimeConfig,
    fetchers: Option<LimitsFetcherRegistry>,
    on_update: Option<LimitsUpdateObserver>,
    env: HashMap<String, String>,
) -> LimitsRuntimeHandle {
    spawn_limits_runtime_inner(config, fetchers, on_update, None, env)
}

/// `probe_bounds` mirrors the JS `providerPhysicalBoundMs`/`cleanupGraceMs`
/// deps: production never customizes them, but tests need a short deadline to
/// observe the timeout path without a two-minute wait.
fn spawn_limits_runtime_inner(
    config: LimitsRuntimeConfig,
    fetchers: Option<LimitsFetcherRegistry>,
    on_update: Option<LimitsUpdateObserver>,
    probe_bounds: Option<(f64, f64)>,
    env: HashMap<String, String>,
) -> LimitsRuntimeHandle {
    let now: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(wall_now_ms);
    let random: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(js_random_unit);
    let mut core = LimitsRuntimeCore::new(config, now, random).with_env(env);
    if let Some((physical_ms, cleanup_grace_ms)) = probe_bounds {
        core = core.with_probe_bounds(physical_ms, cleanup_grace_ms);
    }
    // The constructor's first rebuild is synchronous in JS. Consume its queued
    // publish here and invoke the observer before start(), while watch
    // subscribers already see the same initial value in the channel itself.
    drop(core.take_effects());
    if let Some(observer) = &on_update {
        observer(core.snapshot());
    }
    core.start();
    let (commands, mut inbox) = mpsc::unbounded_channel::<Command>();
    let (snapshots, receiver) = watch::channel(core.snapshot());
    let commands_for_probes = commands.clone();
    tokio::spawn(async move {
        let core = Arc::new(Mutex::new(core));
        let mut deadlines: HashMap<TimerSlot, (String, f64)> = HashMap::new();
        let mut probe_cancel: HashMap<u64, CancellationToken> = HashMap::new();
        let mut effects = EffectDriver {
            commands: commands_for_probes,
            snapshots,
            joins: Vec::new(),
            fetchers,
            on_update,
        };
        // `start()` queues a startup refresh, but JS does not pump it until a
        // microtask. This zero-delay branch is the driver equivalent; the
        // biased select gives an already queued startup-once refresh priority,
        // preserving its supersede-before-first-physical-probe ordering.
        let mut startup_flush_pending = true;
        loop {
            let earliest = deadlines
                .values()
                .map(|(_, at)| *at)
                .fold(f64::INFINITY, f64::min);
            let timer_deadline = earliest.is_finite();
            let sleep = tokio::time::sleep(if timer_deadline {
                let delay = (earliest - wall_now_ms()).max(0.0);
                std::time::Duration::from_millis(delay as u64)
            } else {
                std::time::Duration::ZERO
            });
            tokio::select! {
                biased;
                command = inbox.recv() => {
                    let Some(command) = command else { break };
                    startup_flush_pending = false;
                    match command {
                        Command::Refresh { scope, reason, done } => {
                            let intent_ids = {
                                let mut core = core.lock().await;
                                core.refresh(scope, &reason)
                            };
                            if intent_ids.is_empty() {
                                let _ = done.send(());
                            } else {
                                effects.joins.push((intent_ids.into_iter().collect(), done));
                            }
                            effects.process_effects(&core, &mut deadlines, &mut probe_cancel).await;
                            effects.flush_pump(&core, &mut deadlines, &mut probe_cancel).await;
                        }
                        Command::ProbeDone { dispatch_id, outcome, retry_after_ms } => {
                            probe_cancel.remove(&dispatch_id);
                            {
                                let mut core = core.lock().await;
                                core.probe_finished(dispatch_id, outcome, retry_after_ms);
                            }
                            effects.process_effects(&core, &mut deadlines, &mut probe_cancel).await;
                            effects.flush_pump(&core, &mut deadlines, &mut probe_cancel).await;
                        }
                        Command::Stop => {
                            {
                                let mut core = core.lock().await;
                                core.stop();
                            }
                            effects.process_effects(&core, &mut deadlines, &mut probe_cancel).await;
                            effects.settle_all_joins();
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::ZERO), if startup_flush_pending => {
                    startup_flush_pending = false;
                    effects.process_effects(&core, &mut deadlines, &mut probe_cancel).await;
                    effects.flush_pump(&core, &mut deadlines, &mut probe_cancel).await;
                }
                _ = sleep, if timer_deadline => {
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
                        effects.process_effects(&core, &mut deadlines, &mut probe_cancel).await;
                    }
                    effects.flush_pump(&core, &mut deadlines, &mut probe_cancel).await;
                }
            }
        }
    });
    LimitsRuntimeHandle {
        commands,
        snapshots: receiver,
    }
}

fn spawn_probe(
    request: DispatchRequest,
    probe_cancel: &mut HashMap<u64, CancellationToken>,
    commands: &mpsc::UnboundedSender<Command>,
    fetcher: Option<&LimitsFetcherRegistry>,
) {
    let dispatch_id = request.dispatch_id;
    let cancel = CancellationToken::default();
    probe_cancel.insert(dispatch_id, cancel.clone());
    let fetcher = fetcher.and_then(|registry| registry(&request.provider));
    let commands = commands.clone();
    tokio::spawn(async move {
        let run = run_probe(request, fetcher, cancel).await;
        let _ = commands.send(Command::ProbeDone {
            dispatch_id,
            outcome: run.outcome,
            retry_after_ms: run.retry_after_ms,
        });
    });
}

struct ProbeRun {
    outcome: ProbeOutcome,
    retry_after_ms: Option<f64>,
}

/// Static per-provider product lists, ported from the JS limits registry
/// `sources[].products` flatten-unique (`limitProviderEntry`). Multi-product
/// providers never receive the single-product window backfill.
fn provider_products(provider: &str) -> &'static [&'static str] {
    match provider {
        "claude" => &["claude"],
        "codex" => &["codex"],
        "opencode" => &["go", "zen"],
        "cursor" => &["cursor"],
        "antigravity" => &["antigravity"],
        "cline" => &["cline"],
        "factory" => &["factory"],
        "kimi" => &["kimi"],
        "grok" => &["grok"],
        "copilot" => &["copilot"],
        "zed" => &["zed"],
        "commandcode" => &["commandcode"],
        "mimo" => &["console", "membership"],
        "muse" => &["code", "web"],
        "zai" => &["zai"],
        "zaiteam" => &["zaiteam"],
        "kiro" => &["kiro"],
        "workbuddy" => &["workbuddy"],
        "qoder" => &["qoder"],
        "deepseek" => &["deepseek"],
        "devin" => &["devin"],
        "minimax" => &["api", "mcode"],
        "mistral" => &["mistral"],
        "typesafe" => &["typesafe"],
        "openrouter" => &["openrouter"],
        "volcengine" => &["coding-plan", "ark", "agent-plan"],
        "ollama" => &["ollama"],
        "trae" => &["trae"],
        "alibaba" => &["token-plan-team", "token-plan-personal"],
        "stepfun" => &["stepfun"],
        "notion" => &["notion"],
        "manus" => &["manus"],
        "hark" => &["hark"],
        "opendesign" => &["opendesign"],
        "thirdparty" => &["thirdparty"],
        _ => &[],
    }
}

fn js_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::Number(number) => match number.as_f64() {
            Some(n) => n != 0.0,
            None => true,
        },
        serde_json::Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// `probeLimitProvider` post-processing: when the provider registry entry
/// resolves to exactly one product, every window without a truthy productId
/// gains `productId` appended at the end of the window keys (JS object spread
/// order). Windows of multi-product providers pass through untouched.
fn backfill_single_product_ids(provider: &str, rows: &mut [serde_json::Value]) {
    let products = provider_products(provider);
    if products.len() != 1 {
        return;
    }
    for row in rows.iter_mut() {
        let Some(windows) = row
            .get_mut("windows")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        for window in windows.iter_mut() {
            let lacks = match window.get("productId") {
                None => true,
                Some(existing) => !js_truthy(existing),
            };
            if lacks && let Some(object) = window.as_object_mut() {
                object.insert(
                    String::from("productId"),
                    serde_json::Value::String(String::from(products[0])),
                );
            }
        }
    }
}

/// Runs one probe under the physical deadline plus cleanup grace. The fetcher
/// future is spawned as its own task so a panicking fetcher surfaces as a
/// completion — the completion path is the single place executor capacity is
/// released, so a panic must never escape as a silent task death. The future
/// is never killed early: a superseded probe unwinds cooperatively through
/// the cancellation token, exactly like a JS probe reacting to the controller
/// abort. At the hard deadline the token fires (the JS signal aborts there
/// too) and the task is aborted, which drops the future and actually cancels
/// its in-flight IO — unlike the blocking thread a `spawn_blocking` probe
/// would have leaked.
async fn run_probe(
    request: DispatchRequest,
    fetcher: Option<LimitsFetcher>,
    cancel: CancellationToken,
) -> ProbeRun {
    let deadline_ms = request.deadline_ms;
    let reported: Arc<std::sync::Mutex<Option<f64>>> = Arc::new(std::sync::Mutex::new(None));
    let reporter: Arc<dyn Fn(f64) + Send + Sync> = {
        let reported = reported.clone();
        Arc::new(move |value| {
            if value.is_finite() && value > 0.0 {
                let mut guard = reported.lock().expect("reported");
                *guard = Some(guard.map_or(value, |current: f64| current.max(value)));
            }
        })
    };
    let context = ProbeContext {
        report_retry_after: reporter,
        cancel: cancel.clone(),
    };
    let request_provider = request.provider.clone();
    let mut probe = tokio::spawn(async move {
        let future = match fetcher {
            Some(fetcher) => fetcher(request, context),
            None => {
                let rows = default_probe_rows(&request.provider);
                Box::pin(async move { ProbeOutcome::Rows(rows) })
            }
        };
        future.await
    });
    let probe_abort = probe.abort_handle();
    let outcome = tokio::select! {
        biased;
        result = &mut probe => {
            match result {
                Ok(outcome) => outcome,
                // The join only fails on a panic: cancellation never aborts the
                // probe task, and the deadline abort below is not observed.
                Err(_) => ProbeOutcome::Error {
                    status: None,
                    code: Some(String::from("ABORT_ERR")),
                    retry_after_ms: None,
                },
            }
        }
        _ = tokio::time::sleep(std::time::Duration::from_millis(deadline_ms as u64)) => {
            cancel.cancel();
            probe_abort.abort();
            ProbeOutcome::Error {
                status: Some(String::from("timeout")),
                code: Some(String::from("PROBE_TIMEOUT")),
                retry_after_ms: None,
            }
        }
    };
    let retry_after_ms = *reported.lock().expect("reported");
    let outcome = match outcome {
        ProbeOutcome::Rows(mut rows) => {
            backfill_single_product_ids(&request_provider, &mut rows);
            ProbeOutcome::Rows(rows)
        }
        other => other,
    };
    ProbeRun {
        outcome,
        retry_after_ms,
    }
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
    // JS creates the limits runtime even when disabled: the constructor's
    // unconditional rebuildSnapshot() publishes the stamped empty shape
    // `{updatedAt, refreshMs, providers: []}` either way, so the device record
    // always carries a `limits` key. Returning None here dropped it.
    let providers = parse_limit_providers(providers_csv);
    Some(LimitsRuntimeConfig {
        options: json!({
            "limitsEnabled": enabled,
            "limitProviders": providers,
            "limitsRefreshMode": refresh_mode,
            "limitsRefreshMs": refresh_ms
        }),
        enabled,
        adaptive: refresh_mode == "adaptive",
        refresh_ms,
        providers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn registry(fetcher: LimitsFetcher) -> Option<LimitsFetcherRegistry> {
        Some(registry_from_fetchers(vec![("claude", fetcher)]))
    }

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
        let fetcher: LimitsFetcher = Arc::new(move |request, _context| {
            captured_clone.lock().unwrap().push(request);
            Box::pin(async move {
                ProbeOutcome::Rows(vec![json!({
                    "provider": "claude",
                    "status": "ok",
                    "updatedAt": "2026-07-21T00:00:00.000Z",
                    "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 10.0 }]
                })])
            })
        });
        let mut config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        config.options.as_object_mut().unwrap().insert(
            String::from("opencodeCookie"),
            json!("sk-secret-cookie-value"),
        );
        let handle = spawn_limits_runtime(config, registry(fetcher));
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
        let fetcher: LimitsFetcher = Arc::new(move |_request, context| {
            *calls_clone.lock().unwrap() += 1;
            (context.report_retry_after)(2_000.0);
            Box::pin(async move {
                ProbeOutcome::Error {
                    status: Some(String::from("rateLimited")),
                    code: None,
                    retry_after_ms: None,
                }
            })
        });
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime(config, registry(fetcher));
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

    async fn wait_until(mut predicate: impl FnMut() -> bool, what: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !predicate() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    #[tokio::test]
    async fn async_fetcher_completion_commits_rows() {
        // The seam is genuinely async: the outcome is produced across yield
        // points rather than on a blocking thread.
        let fetcher: LimitsFetcher = Arc::new(move |_request, _context| {
            Box::pin(async move {
                tokio::task::yield_now().await;
                tokio::task::yield_now().await;
                ProbeOutcome::Rows(vec![json!({
                    "provider": "claude",
                    "status": "ok",
                    "updatedAt": "2026-07-21T00:00:00.000Z",
                    "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 33.0 }]
                })])
            })
        });
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime(config, registry(fetcher));
        handle.refresh(json!({}), "startup-once").await;
        let snapshot = handle.current_snapshot();
        assert_eq!(snapshot["providers"][0]["status"], json!("ok"));
        assert_eq!(
            snapshot["providers"][0]["windows"][0]["usedPercent"]
                .as_f64()
                .expect("usedPercent"),
            33.0
        );
        handle.stop();
    }

    #[tokio::test]
    async fn async_fetcher_error_completion_commits_the_error_status() {
        let fetcher: LimitsFetcher = Arc::new(move |_request, _context| {
            Box::pin(async move {
                tokio::task::yield_now().await;
                ProbeOutcome::Error {
                    status: Some(String::from("unavailable")),
                    code: None,
                    retry_after_ms: None,
                }
            })
        });
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime(config, registry(fetcher));
        handle.refresh(json!({}), "startup-once").await;
        let snapshot = handle.current_snapshot();
        assert_eq!(snapshot["providers"][0]["status"], json!("unavailable"));
        handle.stop();
    }

    #[tokio::test]
    async fn superseded_probe_never_commits_its_late_rows() {
        // The first probe parks on a gate and ignores the cancellation token;
        // a provider-wide refresh supersedes it. The abort completion must
        // release executor capacity so the second probe runs while the first
        // is still parked, and when the first probe finally finishes anyway,
        // its rows must be fenced out of every published snapshot.
        let calls = Arc::new(std::sync::Mutex::new(0usize));
        let first_started = Arc::new(tokio::sync::Notify::new());
        let release_first = Arc::new(tokio::sync::Notify::new());
        let first_finished = Arc::new(tokio::sync::Notify::new());
        let fetcher: LimitsFetcher = {
            let calls = calls.clone();
            let first_started = first_started.clone();
            let release_first = release_first.clone();
            let first_finished = first_finished.clone();
            Arc::new(move |_request, _context| {
                let call = {
                    let mut guard = calls.lock().unwrap();
                    *guard += 1;
                    *guard
                };
                let first_started = first_started.clone();
                let release_first = release_first.clone();
                let first_finished = first_finished.clone();
                Box::pin(async move {
                    if call == 1 {
                        first_started.notify_one();
                        release_first.notified().await;
                        first_finished.notify_one();
                        ProbeOutcome::Rows(vec![json!({
                            "provider": "claude",
                            "status": "ok",
                            "updatedAt": "2026-07-21T00:00:00.000Z",
                            "windows": [{ "kind": "session", "label": "stale-window", "usedPercent": 11.0 }]
                        })])
                    } else {
                        ProbeOutcome::Rows(vec![json!({
                            "provider": "claude",
                            "status": "ok",
                            "updatedAt": "2026-07-21T00:01:00.000Z",
                            "windows": [{ "kind": "session", "label": "fresh-window", "usedPercent": 22.0 }]
                        })])
                    }
                })
            })
        };
        let published = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observer: LimitsUpdateObserver = {
            let published = published.clone();
            Arc::new(move |snapshot| published.lock().unwrap().push(snapshot.to_string()))
        };
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime_with_observer(config, registry(fetcher), Some(observer));
        tokio::time::timeout(std::time::Duration::from_secs(2), first_started.notified())
            .await
            .expect("first probe started");
        // The superseding refresh only settles when the second probe commits:
        // the join resolving at all proves the abort completion released the
        // executor and unblocked the lane while the first probe was parked.
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle.refresh(json!({ "provider": "claude" }), "manual"),
        )
        .await
        .expect("superseding refresh settles");
        assert_eq!(*calls.lock().unwrap(), 2);
        release_first.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), first_finished.notified())
            .await
            .expect("first probe finishes");
        // Flush the driver inbox: this refresh is enqueued after the late
        // completion, so its settle guarantees the late outcome was processed
        // (and fenced) by the core.
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle.refresh(json!({ "provider": "claude" }), "manual"),
        )
        .await
        .expect("flush refresh settles");
        let snapshots = published.lock().unwrap();
        assert!(
            snapshots
                .iter()
                .any(|snapshot| snapshot.contains("fresh-window")),
            "the superseding probe committed"
        );
        assert!(
            !snapshots
                .iter()
                .any(|snapshot| snapshot.contains("stale-window")),
            "the cancelled probe's late rows never reached a publication"
        );
        drop(snapshots);
        handle.stop();
    }

    #[tokio::test]
    async fn cancellation_token_reaches_the_probe_for_cooperative_unwind() {
        // The JS contract: the controller abort signals the probe, and a
        // cooperative provider unwinds on its own. The first probe parks
        // forever unless its token fires; the token reaching it — without any
        // gate release — is what lets the fetcher return at all.
        let calls = Arc::new(std::sync::Mutex::new(0usize));
        let unwound = Arc::new(tokio::sync::Notify::new());
        let fetcher: LimitsFetcher = {
            let calls = calls.clone();
            let unwound = unwound.clone();
            Arc::new(move |_request, context| {
                let call = {
                    let mut guard = calls.lock().unwrap();
                    *guard += 1;
                    *guard
                };
                let unwound = unwound.clone();
                Box::pin(async move {
                    if call != 1 {
                        return ProbeOutcome::Rows(vec![json!({
                            "provider": "claude",
                            "status": "ok",
                            "updatedAt": "2026-07-21T00:01:00.000Z",
                            "windows": []
                        })]);
                    }
                    tokio::select! {
                        _ = std::future::pending::<()>() => ProbeOutcome::Rows(vec![]),
                        () = context.cancel.cancelled() => {
                            unwound.notify_one();
                            ProbeOutcome::Error {
                                status: None,
                                code: Some(String::from("ABORT_ERR")),
                                retry_after_ms: None,
                            }
                        }
                    }
                })
            })
        };
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime(config, registry(fetcher));
        wait_until(|| *calls.lock().unwrap() == 1, "first probe started").await;
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle.refresh(json!({ "provider": "claude" }), "manual"),
        )
        .await
        .expect("superseding refresh settles");
        tokio::time::timeout(std::time::Duration::from_secs(2), unwound.notified())
            .await
            .expect("the cancellation token reached the parked probe");
        handle.stop();
    }

    #[tokio::test]
    async fn probe_deadline_times_out_and_drops_the_future() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let cancel_seen = Arc::new(AtomicBool::new(false));
        let fetcher: LimitsFetcher = {
            let dropped = dropped.clone();
            let cancel_seen = cancel_seen.clone();
            Arc::new(move |_request, context| {
                let dropped = dropped.clone();
                let cancel_seen = cancel_seen.clone();
                Box::pin(async move {
                    // A detached watchdog mirrors the JS evidence that the
                    // probe signal is aborted when the deadline expires; it
                    // outlives the probe future's own drop.
                    let watchdog = context.cancel.clone();
                    tokio::spawn(async move {
                        watchdog.cancelled().await;
                        cancel_seen.store(true, Ordering::SeqCst);
                    });
                    let _guard = DropFlag(dropped);
                    std::future::pending::<ProbeOutcome>().await
                })
            })
        };
        // physical 50ms + grace 20ms: the hard deadline fires at 70ms.
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime_inner(
            config,
            registry(fetcher),
            None,
            Some((50.0, 20.0)),
            HashMap::new(),
        );
        wait_until(
            || handle.current_snapshot()["providers"][0]["status"] == json!("error"),
            "timeout publishes as error",
        )
        .await;
        // Unlike the spawn_blocking seam, the async probe is actually
        // cancelled at the deadline: the future is dropped, not detached.
        wait_until(
            || dropped.load(Ordering::SeqCst),
            "probe future dropped at the deadline",
        )
        .await;
        wait_until(
            || cancel_seen.load(Ordering::SeqCst),
            "cancellation token fires at the deadline",
        )
        .await;
        handle.stop();
    }

    #[tokio::test]
    async fn a_panicking_fetcher_still_completes_and_releases_the_executor() {
        // A panic inside the probe future must surface as a completion — the
        // completion path is the only place executor capacity is released, so
        // a silent task death would wedge the lane for good.
        let fetcher: LimitsFetcher = Arc::new(move |_request, _context| {
            Box::pin(async move {
                panic!("test provider panic");
            })
        });
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime(config, registry(fetcher));
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle.refresh(json!({}), "startup-once"),
        )
        .await
        .expect("panicking probe still settles its intent");
        let snapshot = handle.current_snapshot();
        assert_eq!(snapshot["providers"][0]["status"], json!("unavailable"));
        handle.stop();
    }

    #[tokio::test]
    async fn retry_after_reporting_keeps_the_maximum_positive_finite_value() {
        let fetcher: LimitsFetcher = Arc::new(move |_request, context| {
            Box::pin(async move {
                for value in [300.0, 2_000.0, 800.0] {
                    (context.report_retry_after)(value);
                }
                // Non-positive and non-finite reports never register.
                (context.report_retry_after)(0.0);
                (context.report_retry_after)(-5.0);
                (context.report_retry_after)(f64::NAN);
                (context.report_retry_after)(f64::INFINITY);
                ProbeOutcome::Error {
                    status: Some(String::from("rateLimited")),
                    code: None,
                    retry_after_ms: None,
                }
            })
        });
        let request = DispatchRequest {
            dispatch_id: 1,
            provider: String::from("claude"),
            config: json!({}),
            scope: json!({}),
            reason: String::from("test"),
            deadline_ms: 10_000.0,
        };
        let run = run_probe(request, Some(fetcher), CancellationToken::default()).await;
        assert_eq!(run.retry_after_ms, Some(2_000.0));
    }

    #[tokio::test]
    async fn reported_retry_after_reaches_the_retry_policy() {
        // The retry-after channel end to end: multiple reports aggregate as
        // the maximum (800ms here), and the re-probe fires well before the
        // 2500ms floor the plain exponential backoff would impose.
        use std::time::Instant;
        let stamps = Arc::new(std::sync::Mutex::new(Vec::<Instant>::new()));
        let fetcher: LimitsFetcher = {
            let stamps = stamps.clone();
            Arc::new(move |_request, context| {
                let call = {
                    let mut guard = stamps.lock().unwrap();
                    guard.push(Instant::now());
                    guard.len()
                };
                Box::pin(async move {
                    if call == 1 {
                        (context.report_retry_after)(300.0);
                        (context.report_retry_after)(800.0);
                        (context.report_retry_after)(100.0);
                        ProbeOutcome::Error {
                            status: Some(String::from("rateLimited")),
                            code: None,
                            retry_after_ms: None,
                        }
                    } else {
                        ProbeOutcome::Rows(vec![json!({
                            "provider": "claude",
                            "status": "ok",
                            "updatedAt": "2026-07-21T00:00:00.000Z",
                            "windows": []
                        })])
                    }
                })
            })
        };
        let config = config_from_agent(true, "claude", "fixed", 300_000.0).expect("config");
        let handle = spawn_limits_runtime(config, registry(fetcher));
        wait_until(
            || stamps.lock().unwrap().len() >= 2,
            "retry probe dispatched",
        )
        .await;
        let delta = {
            let stamps = stamps.lock().unwrap();
            stamps[1].saturating_duration_since(stamps[0])
        };
        assert!(
            delta < std::time::Duration::from_millis(2_000),
            "retry-after 800ms beat the 2500ms backoff floor (delta {delta:?})"
        );
        handle.stop();
    }
}
