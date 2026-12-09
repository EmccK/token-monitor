//! Port of the headless-reachable core of `src/shared/limits/runtime.js`:
//! refresh scheduling, per-provider serial lanes behind a bounded concurrent
//! executor, latest-wins supersede semantics, retry backoff with Retry-After,
//! the reset-boundary timer, adaptive-mode urgency probes and the commit
//! pipeline that turns probe rows into the published wire summary.
//!
//! The core is a synchronous state machine: every method call mutates state
//! and appends `Effect`s, which a driver (tokio in production, manual in
//! tests) executes. Probe results re-enter as events. The one piece of JS
//! event-loop ordering the wire can observe is the microtask-deferred pump:
//! queueing only schedules a pump, and the driver flushes it once per message
//! batch via [`LimitsRuntimeCore::run_scheduled_pump`]. This is what lets a
//! `startup-once` refresh supersede `startup` intents while they are still
//! pending instead of aborting physical probes, exactly as in JS.
//!
//! Deliberately out of this slice, with evidence:
//! - `reconfigure`/`clear`: control-plane entry points; the headless agent
//!   only ever starts and stops the runtime.
//! - `config.previousLimits` lane seeding: `src/agent/agent.js` builds
//!   `limitsOptions` without it, so the branch is unreachable headless.
//! - Account-slot row ordering/labels in `providerRows` and the
//!   `multiAccountProviders` wire key: slots and ambient accounts live in
//!   Electron's settings.json, which headless never populates; rows publish
//!   in lane insertion order and the wire key stays absent.
//! - Diagnostics (`getDiagnostics`, events, failure detail, subscribe): no
//!   headless consumer exists and none of it reaches the wire shape.
//! - `commitAcceptedReading`/`providerRuntimeState` hooks and
//!   `resolveConfigSnapshot`: provider-layer seams that need real fetchers.

use crate::limitsburn::{
    LIMITS_ADAPTIVE_BASE_MS, LimitsBurnState, mark_limits_probe_success,
    next_limits_urgency_refresh, prune_limits_burn_state, record_limits_sample,
    record_limits_urgency_attempt,
};
use crate::limitsretry::{compute_retry_delay_ms, is_retryable_limit_status};
use crate::limitsscope::{
    is_account_scope, normalized_scope, provider_id, row_identity_key, row_matches_scope,
    scope_identity_key,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

pub const DEFAULT_LIMITS_MAX_CONCURRENCY: usize = 3;
pub const PROVIDER_CLEANUP_GRACE_MS: f64 = 5_000.0;
pub const DEFAULT_PROVIDER_PHYSICAL_BOUND_MS: f64 = 120_000.0;

pub const TRANSIENT_STATUSES: [&str; 5] = [
    "timeout",
    "rateLimited",
    "sourceRateLimited",
    "unavailable",
    "error",
];

fn is_transient(status: &str) -> bool {
    TRANSIENT_STATUSES.contains(&status)
}

/// `burn-rate` is deliberately absent: a backing-off lane defers urgency
/// probes like any other non-bypass reason.
const COOLDOWN_BYPASS_REASONS: [&str; 14] = [
    "account-added",
    "account-state",
    "credential-change",
    "credential-edit",
    "credential-save",
    "enabled",
    "identity-switch",
    "login",
    "profile-rename",
    "profile-save",
    "profile-state",
    "provider-added",
    "settings-change",
    "system-account-switch",
];

fn bypasses_provider_cooldown(reason: &str) -> bool {
    COOLDOWN_BYPASS_REASONS.contains(&reason)
}

fn clean(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn field(value: &Value, key: &str) -> Value {
    value
        .as_object()
        .and_then(|object| object.get(key).cloned())
        .unwrap_or(Value::Null)
}

fn truthy_text(value: &Value) -> String {
    clean(value)
}

fn public_attempt_status(status: &str) -> String {
    if status == "timeout" {
        String::from("error")
    } else if status.is_empty() {
        String::from("unavailable")
    } else {
        String::from(status)
    }
}

fn iso_now(now_ms: f64) -> String {
    crate::runtime::iso_from_ms(now_ms as i64)
}

/// Insertion-ordered string-keyed map mirroring JavaScript `Map` iteration;
/// identity order is observable in the published provider row order.
struct OrderedMap<V> {
    order: Vec<String>,
    map: HashMap<String, V>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            map: HashMap::new(),
        }
    }
}

impl<V> OrderedMap<V> {
    fn insert(&mut self, key: String, value: V) {
        if !self.map.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.map.insert(key, value);
    }
    fn get(&self, key: &str) -> Option<&V> {
        self.map.get(key)
    }
    fn remove(&mut self, key: &str) -> Option<V> {
        let removed = self.map.remove(key);
        if removed.is_some() {
            self.order.retain(|k| k != key);
        }
        removed
    }
    fn clear(&mut self) {
        self.order.clear();
        self.map.clear();
    }
    fn keys(&self) -> Vec<String> {
        self.order.clone()
    }
    fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.order
            .iter()
            .filter_map(|key| self.map.get(key).map(|value| (key, value)))
    }
    fn values(&self) -> impl Iterator<Item = &V> {
        self.order.iter().filter_map(|key| self.map.get(key))
    }
    fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.map.values_mut()
    }
    fn len(&self) -> usize {
        self.map.len()
    }
    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[derive(Clone)]
struct Attempt {
    status: String,
    at: String,
    row: Value,
}

#[derive(Clone, Default)]
struct IdentityState {
    last_good: Option<Value>,
    last_attempt: Option<Attempt>,
    antigravity_oauth_last_good: Option<Value>,
    alibaba_cli_last_good: Option<Value>,
    alibaba_cli_last_attempt: Option<Attempt>,
}

impl IdentityState {
    /// `lastAttempt?.row || lastGood` recency order used by the carry-forward
    /// branches; `lastGood || lastAttempt?.row` is the display order used by
    /// the expected-row scope matching.
    fn attempt_or_good_row(&self) -> Option<Value> {
        self.last_attempt
            .as_ref()
            .map(|attempt| attempt.row.clone())
            .or_else(|| self.last_good.clone())
    }
    fn good_or_attempt_row(&self) -> Option<Value> {
        self.last_good.clone().or_else(|| {
            self.last_attempt
                .as_ref()
                .map(|attempt| attempt.row.clone())
        })
    }
    fn visible_source(&self) -> String {
        self.last_attempt
            .as_ref()
            .map(|attempt| clean(&field(&attempt.row, "source")))
            .filter(|source| !source.is_empty())
            .or_else(|| {
                self.last_good
                    .as_ref()
                    .map(|good| clean(&field(good, "source")))
            })
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntentOutcome {
    pub superseded: bool,
    pub deferred: bool,
    pub reason: Option<String>,
    pub retry_at: Option<String>,
}

impl IntentOutcome {
    fn superseded(reason: &str) -> Self {
        Self {
            superseded: true,
            deferred: false,
            reason: Some(String::from(reason)),
            retry_at: None,
        }
    }
    fn disabled() -> Self {
        Self::superseded("disabled")
    }
    fn deferred(retry_at: String) -> Self {
        Self {
            superseded: false,
            deferred: true,
            reason: None,
            retry_at: Some(retry_at),
        }
    }
    fn finished(superseded: bool) -> Self {
        Self {
            superseded,
            deferred: false,
            reason: None,
            retry_at: None,
        }
    }
}

struct Intent {
    intent_id: u64,
    sequence: u64,
    key: String,
    identity_key: String,
    account_scoped: bool,
    scope: Value,
    reason: String,
}

struct DispatchState {
    provider: String,
    runtime_epoch: u64,
    provider_epoch: u64,
    account_scoped: bool,
    scope: Value,
    identity_key: String,
    account_revision: u64,
    account_revisions: HashMap<String, u64>,
    expected_identity_keys: Vec<String>,
    intent_id: u64,
}

#[derive(Default)]
struct Lane {
    provider: String,
    epoch: u64,
    account_revisions: HashMap<String, u64>,
    pending: OrderedMap<Intent>,
    active_dispatch: Option<u64>,
    active_intent_key: Option<String>,
    identities: OrderedMap<IdentityState>,
    retry_attempt: f64,
    retry_not_before: f64,
    retry_scope: Option<Value>,
    retry_timer_armed: bool,
}

pub enum ProbeOutcome {
    Rows(Vec<Value>),
    Error {
        status: Option<String>,
        code: Option<String>,
        retry_after_ms: Option<f64>,
    },
}

pub struct DispatchRequest {
    pub dispatch_id: u64,
    pub provider: String,
    pub config: Value,
    pub scope: Value,
    pub reason: String,
    pub deadline_ms: f64,
}

pub enum Effect {
    ArmInterval {
        delay_ms: f64,
    },
    CancelInterval,
    ArmReset {
        delay_ms: f64,
    },
    CancelReset,
    ArmUrgency {
        delay_ms: f64,
    },
    CancelUrgency,
    ArmRetry {
        provider: String,
        delay_ms: f64,
    },
    CancelRetry {
        provider: String,
    },
    Dispatch(DispatchRequest),
    CancelProbe {
        dispatch_id: u64,
    },
    Publish {
        snapshot: Value,
    },
    SettleIntent {
        intent_id: u64,
        outcome: IntentOutcome,
    },
}

pub enum TimerKind {
    Interval,
    Reset,
    Urgency,
    Retry(String),
}

pub struct LimitsRuntimeConfig {
    /// The cloned limits options object; carried into probe config snapshots.
    /// Credentials inside it never enter lane state, rows or the snapshot.
    pub options: Value,
    pub enabled: bool,
    pub adaptive: bool,
    pub refresh_ms: f64,
    pub providers: Vec<String>,
}

struct PendingReset {
    keys: Vec<String>,
    scopes: Vec<Value>,
}

struct PendingUrgency {
    keys: Vec<String>,
    scopes: Vec<Value>,
}

pub struct LimitsRuntimeCore {
    config: Value,
    enabled: bool,
    adaptive: bool,
    refresh_ms: f64,
    configured_providers: Vec<String>,
    runtime_epoch: u64,
    stopped: bool,
    started: bool,
    sequence: u64,
    executor_active: usize,
    max_concurrency: usize,
    lanes: HashMap<String, Lane>,
    provider_queue: VecDeque<String>,
    queued_providers: HashSet<String>,
    pump_scheduled: bool,
    attempted_reset_boundaries: Vec<String>,
    burn_state: LimitsBurnState,
    snapshot: Value,
    last_scheduled_full_at: f64,
    effects: VecDeque<Effect>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    random: Arc<dyn Fn() -> f64 + Send + Sync>,
    next_intent_id: u64,
    next_dispatch_id: u64,
    dispatches: HashMap<u64, DispatchState>,
    retry_base_ms: f64,
    retry_max_ms: f64,
    auto_retry: bool,
    cleanup_grace_ms: f64,
    physical_bound_ms: f64,
    env: HashMap<String, String>,
    pending_reset: Option<PendingReset>,
    pending_urgency: Option<PendingUrgency>,
    urgency_in_flight_intents: HashMap<u64, String>,
}

impl LimitsRuntimeCore {
    pub fn new(
        config: LimitsRuntimeConfig,
        now: Arc<dyn Fn() -> f64 + Send + Sync>,
        random: Arc<dyn Fn() -> f64 + Send + Sync>,
    ) -> Self {
        let refresh_ms = if config.adaptive {
            LIMITS_ADAPTIVE_BASE_MS
        } else {
            config.refresh_ms
        };
        let mut core = Self {
            config: if config.options.is_object() {
                config.options
            } else {
                json!({})
            },
            enabled: config.enabled,
            adaptive: config.adaptive,
            refresh_ms,
            configured_providers: config.providers,
            runtime_epoch: 1,
            stopped: false,
            started: false,
            sequence: 0,
            executor_active: 0,
            max_concurrency: DEFAULT_LIMITS_MAX_CONCURRENCY,
            lanes: HashMap::new(),
            provider_queue: VecDeque::new(),
            queued_providers: HashSet::new(),
            pump_scheduled: false,
            attempted_reset_boundaries: Vec::new(),
            burn_state: LimitsBurnState::new(),
            snapshot: Value::Null,
            last_scheduled_full_at: 0.0,
            effects: VecDeque::new(),
            now,
            random,
            next_intent_id: 1,
            next_dispatch_id: 1,
            dispatches: HashMap::new(),
            retry_base_ms: crate::limitsretry::DEFAULT_LIMITS_RETRY_BASE_MS,
            retry_max_ms: crate::limitsretry::DEFAULT_LIMITS_RETRY_MAX_MS,
            auto_retry: true,
            cleanup_grace_ms: PROVIDER_CLEANUP_GRACE_MS,
            physical_bound_ms: DEFAULT_PROVIDER_PHYSICAL_BOUND_MS,
            env: HashMap::new(),
            pending_reset: None,
            pending_urgency: None,
            urgency_in_flight_intents: HashMap::new(),
        };
        core.rebuild_snapshot();
        core
    }

    /// Test seam mirroring the JS deps: smaller caps and faster retry policies
    /// make lane/executor behavior observable without wall-clock waits.
    pub fn with_executor(mut self, max_concurrency: usize) -> Self {
        self.max_concurrency = max_concurrency.max(1);
        self
    }

    pub fn with_retry_policy(mut self, base_ms: f64, max_ms: f64, auto_retry: bool) -> Self {
        self.retry_base_ms = base_ms.max(1.0);
        self.retry_max_ms = max_ms.max(self.retry_base_ms);
        self.auto_retry = auto_retry;
        self
    }

    pub fn with_probe_bounds(mut self, physical_ms: f64, cleanup_grace_ms: f64) -> Self {
        self.physical_bound_ms = physical_ms;
        self.cleanup_grace_ms = cleanup_grace_ms.max(0.0);
        self
    }

    /// JS passes `deps.env` into the runtime; account-slot job counts and the
    /// multiAccountProviders wire key both derive from it.
    pub fn with_env(mut self, env: HashMap<String, String>) -> Self {
        self.env = env;
        self
    }

    fn now(&self) -> f64 {
        (self.now)()
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        self.effects.drain(..).collect()
    }

    pub fn snapshot(&self) -> Value {
        self.snapshot.clone()
    }

    fn lane_for(&mut self, provider: &str) -> &mut Lane {
        self.lanes
            .entry(String::from(provider))
            .or_insert_with(|| Lane {
                provider: String::from(provider),
                ..Lane::default()
            })
    }

    fn alloc_intent_id(&mut self) -> u64 {
        let id = self.next_intent_id;
        self.next_intent_id += 1;
        id
    }

    /// Single choke point for intent settlement: urgency in-flight keys are
    /// released exactly when the owning intent settles, mirroring the
    /// `.finally` on the JS refresh promise.
    fn emit_settle(&mut self, intent_id: u64, outcome: IntentOutcome) {
        let urgency_key = self.urgency_in_flight_intents.remove(&intent_id);
        if let Some(key) = &urgency_key {
            self.burn_state.in_flight.remove(key);
        }
        self.effects
            .push_back(Effect::SettleIntent { intent_id, outcome });
        if urgency_key.is_some() {
            self.schedule_urgency_timer();
        }
    }

    // ----- snapshot construction -----

    fn normalize_row(input: Value) -> Option<Value> {
        let row = limitscore_rs::port::normalize_limit_provider(input)
            .expect("normalize_limit_provider is total over constructed JSON inputs");
        if row.is_null() { None } else { Some(row) }
    }

    fn provider_rows(&self, provider: &str) -> Vec<Value> {
        let mut rows = Vec::new();
        if let Some(lane) = self.lanes.get(provider) {
            for state in lane.identities.values() {
                let Some(attempt) = &state.last_attempt else {
                    continue;
                };
                let status = public_attempt_status(&attempt.status);
                let row = if let Some(last_good) = &state.last_good {
                    let mut input = last_good.clone();
                    if let Some(object) = input.as_object_mut() {
                        object.insert(String::from("status"), json!(status));
                    }
                    Self::normalize_row(input)
                } else {
                    let mut input = Map::new();
                    if let Some(attempt_row) = attempt.row.as_object() {
                        for (key, value) in attempt_row {
                            input.insert(key.clone(), value.clone());
                        }
                    }
                    input.insert(String::from("provider"), json!(provider));
                    input.insert(String::from("status"), json!(status));
                    input.insert(String::from("updatedAt"), json!(attempt.at));
                    input.insert(String::from("windows"), json!([]));
                    Self::normalize_row(Value::Object(input))
                };
                if let Some(row) = row {
                    rows.push(row);
                }
            }
        }
        rows
    }

    fn rebuild_snapshot(&mut self) {
        let mut providers = Vec::new();
        if self.enabled && !self.stopped {
            for provider in self.configured_providers.clone() {
                providers.extend(self.provider_rows(&provider));
            }
        }
        let mut summary_input = Map::new();
        // JS configuredMultiAccountProviders: registry order, only configured
        // providers whose account lanes exceed one. Saved slots are GUI-only,
        // so headless this reduces to the discovery providers.
        if self.enabled && !self.stopped {
            let multi: Vec<String> = limitproviders_rs::port::catalog_ids()
                .iter()
                .filter(|id| self.configured_providers.iter().any(|p| p.as_str() == **id))
                .filter(|id| {
                    crate::limitsproviders::headless_multi_account_count(
                        id,
                        &self.config,
                        &self.env,
                    ) > 1
                })
                .map(|id| (*id).to_string())
                .collect();
            if !multi.is_empty() {
                summary_input.insert(
                    String::from("multiAccountProviders"),
                    Value::Array(multi.into_iter().map(Value::String).collect()),
                );
            }
        }
        summary_input.insert(String::from("updatedAt"), json!(iso_now(self.now())));
        summary_input.insert(String::from("refreshMs"), json!(self.refresh_ms));
        summary_input.insert(String::from("providers"), Value::Array(providers));
        self.snapshot = limitscore_rs::port::normalize_limits_summary(Value::Object(summary_input))
            .expect("normalize_limits_summary is total over constructed JSON inputs");
        self.prune_attempted_reset_boundaries();
        // Only sample once this runtime is actually polling: constructor-seeded
        // rows are arbitrarily old and must never become a burn baseline.
        if self.started && !self.stopped {
            let snapshot = self.snapshot.clone();
            let now_ms = self.now();
            record_limits_sample(&mut self.burn_state, &snapshot, now_ms);
            prune_limits_burn_state(&mut self.burn_state, &snapshot);
        }
        self.schedule_reset_timer();
        self.schedule_urgency_timer();
        let published = self.snapshot.clone();
        self.effects.push_back(Effect::Publish {
            snapshot: published,
        });
    }

    fn prune_attempted_reset_boundaries(&mut self) {
        let attempted = Value::Array(
            self.attempted_reset_boundaries
                .iter()
                .map(|k| json!(k))
                .collect(),
        );
        let pruned = limitsresetboundary_rs::port::prune_attempted_reset_boundaries(
            self.snapshot.clone(),
            attempted,
        )
        .expect("prune_attempted_reset_boundaries is total over constructed inputs");
        self.attempted_reset_boundaries = pruned
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
    }

    // ----- timers -----

    fn schedule_reset_timer(&mut self) {
        self.effects.push_back(Effect::CancelReset);
        self.pending_reset = None;
        if !self.started || self.stopped || !self.enabled {
            return;
        }
        let attempted = Value::Array(
            self.attempted_reset_boundaries
                .iter()
                .map(|k| json!(k))
                .collect(),
        );
        let next = limitsresetboundary_rs::port::next_limits_reset_boundary(
            self.snapshot.clone(),
            json!(self.now()),
            attempted,
        )
        .expect("next_limits_reset_boundary is total over constructed inputs");
        if next.is_null() {
            return;
        }
        let delay_ms = field(&next, "delayMs").as_f64().unwrap_or(0.0);
        let keys: Vec<String> = field(&next, "keys")
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let scopes = field(&next, "scopes")
            .as_array()
            .cloned()
            .unwrap_or_default();
        self.pending_reset = Some(PendingReset { keys, scopes });
        self.effects.push_back(Effect::ArmReset { delay_ms });
    }

    fn fire_reset_timer(&mut self) {
        let Some(pending) = self.pending_reset.take() else {
            return;
        };
        for key in &pending.keys {
            if !self.attempted_reset_boundaries.contains(key) {
                self.attempted_reset_boundaries.push(key.clone());
            }
        }
        let mut seen = HashSet::new();
        let mut scopes = Vec::new();
        for scope in &pending.scopes {
            let normalized = normalized_scope(Some(scope));
            let signature = normalized.to_string();
            if seen.insert(signature) {
                scopes.push(normalized);
            }
        }
        for scope in scopes {
            if self.scope_filtered_out(&scope) {
                continue;
            }
            self.refresh_internal(scope, "reset-boundary");
        }
        self.schedule_reset_timer();
    }

    /// The reset/urgency scope filter: unconfigured providers skip, and a
    /// multi-row provider scope without a strong identity cannot narrow the
    /// refresh — except Muse, whose rows are anonymous source partitions.
    fn scope_filtered_out(&self, scope: &Value) -> bool {
        let provider = provider_id(&field(scope, "provider"));
        let row_count = self
            .snapshot
            .get("providers")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter(|row| field(row, "provider") == json!(provider))
                    .count()
            })
            .unwrap_or(0);
        let strong_identity = !truthy_text(&field(scope, "accountKey")).is_empty()
            || !truthy_text(&field(scope, "accountEmail")).is_empty()
            || !truthy_text(&field(scope, "accountName")).is_empty();
        !self.configured_providers.contains(&provider)
            || (provider != "muse" && row_count > 1 && !strong_identity)
    }

    fn schedule_urgency_timer(&mut self) {
        self.effects.push_back(Effect::CancelUrgency);
        self.pending_urgency = None;
        if !self.started || self.stopped || !self.enabled || !self.adaptive {
            return;
        }
        let Some(due) = next_limits_urgency_refresh(
            &self.snapshot,
            &self.burn_state,
            self.now(),
            self.refresh_ms,
            None,
            None,
        ) else {
            return;
        };
        self.pending_urgency = Some(PendingUrgency {
            keys: due.keys,
            scopes: due.scopes,
        });
        self.effects.push_back(Effect::ArmUrgency {
            delay_ms: due.delay_ms,
        });
    }

    fn fire_urgency_timer(&mut self) {
        let Some(pending) = self.pending_urgency.take() else {
            return;
        };
        // Recorded for every key rather than only the dispatched ones, so a
        // skipped scope still consumes its deadline instead of re-firing.
        let now_ms = self.now();
        record_limits_urgency_attempt(&mut self.burn_state, &pending.keys, now_ms);
        for (index, input_scope) in pending.scopes.iter().enumerate() {
            let scope = normalized_scope(Some(input_scope));
            if self.scope_filtered_out(&scope) {
                continue;
            }
            // A lane already covering this scope stands down: an urgency tick
            // must not abort or preempt work that answers for this account.
            if self.urgency_scope_covered(&scope) {
                continue;
            }
            // Held until the probe settles, not merely until it is dispatched:
            // the lane is latest-wins, so re-scheduling a scope whose probe is
            // still running would abort it.
            let key = pending.keys[index].clone();
            self.burn_state.in_flight.insert(key.clone());
            let intent_ids = self.refresh_internal(scope, "burn-rate");
            for intent_id in intent_ids {
                self.urgency_in_flight_intents
                    .insert(intent_id, key.clone());
            }
        }
        // Re-armed unconditionally: whatever was just dispatched is now in
        // in-flight and skipped, so this picks up the next provider due.
        self.schedule_urgency_timer();
    }

    /// Compares through `rowMatchesScope` rather than identity keys because an
    /// account is addressable by several aliases and callers enqueue whichever
    /// one they hold.
    fn urgency_scope_covered(&self, scope: &Value) -> bool {
        let provider = provider_id(&field(scope, "provider"));
        let Some(lane) = self.lanes.get(&provider) else {
            return false;
        };
        let active = lane.active_dispatch.and_then(|id| self.dispatches.get(&id));
        if !is_account_scope(scope) {
            return active.is_some() || !lane.pending.is_empty();
        }
        if let Some(dispatch) = active
            && !dispatch.account_scoped
        {
            return true;
        }
        if lane.pending.get(&format!("{provider}:*")).is_some() {
            return true;
        }
        if let Some(dispatch) = active
            && dispatch.account_scoped
            && row_matches_scope(scope, &dispatch.scope)
        {
            return true;
        }
        lane.pending
            .values()
            .any(|intent| row_matches_scope(scope, &intent.scope))
    }

    fn schedule_interval(&mut self, delay_ms: Option<f64>) {
        self.effects.push_back(Effect::CancelInterval);
        if !self.started || self.stopped || !self.enabled {
            return;
        }
        let delay = delay_ms.unwrap_or(self.refresh_ms).max(0.0);
        self.effects
            .push_back(Effect::ArmInterval { delay_ms: delay });
    }

    fn run_scheduled_full_refresh(&mut self) {
        if !self.started || self.stopped || !self.enabled {
            return;
        }
        self.last_scheduled_full_at = self.now();
        self.refresh_internal(json!({}), "interval");
        self.schedule_interval(None);
    }

    // ----- retry policy -----

    fn clear_retry_timer(&mut self, provider: &str) {
        let armed = self
            .lanes
            .get(provider)
            .map(|lane| lane.retry_timer_armed)
            .unwrap_or(false);
        if armed {
            self.effects.push_back(Effect::CancelRetry {
                provider: String::from(provider),
            });
        }
        if let Some(lane) = self.lanes.get_mut(provider) {
            lane.retry_timer_armed = false;
        }
    }

    fn reset_retry_policy(&mut self, provider: &str) {
        self.clear_retry_timer(provider);
        if let Some(lane) = self.lanes.get_mut(provider) {
            lane.retry_attempt = 0.0;
            lane.retry_not_before = 0.0;
            lane.retry_scope = None;
        }
    }

    fn schedule_retry_timer(&mut self, provider: &str) {
        self.clear_retry_timer(provider);
        let eligible = self.auto_retry
            && !self.stopped
            && self.enabled
            && self.configured_providers.iter().any(|p| p == provider);
        let (retry_not_before, has_scope) = match self.lanes.get(provider) {
            Some(lane) => (lane.retry_not_before, lane.retry_scope.is_some()),
            None => return,
        };
        if !eligible || !has_scope {
            return;
        }
        let delay_ms = (retry_not_before - self.now()).max(0.0);
        if let Some(lane) = self.lanes.get_mut(provider) {
            lane.retry_timer_armed = true;
        }
        self.effects.push_back(Effect::ArmRetry {
            provider: String::from(provider),
            delay_ms,
        });
    }

    fn fire_retry_timer(&mut self, provider: &str) {
        let Some(lane) = self.lanes.get_mut(provider) else {
            return;
        };
        lane.retry_timer_armed = false;
        if self.stopped || !self.enabled || !self.configured_providers.iter().any(|p| p == provider)
        {
            return;
        }
        lane.retry_not_before = 0.0;
        let scope = lane.retry_scope.clone();
        if let Some(scope) = scope {
            self.refresh_internal(scope, "retry");
        }
    }

    fn retry_status(
        rows: &[Value],
        error_status: Option<&str>,
        error_code: Option<&str>,
    ) -> String {
        if error_status.is_some() || error_code.is_some() {
            let status = error_status.map(String::from).unwrap_or_else(|| {
                if error_code == Some("PROBE_TIMEOUT") {
                    String::from("timeout")
                } else {
                    String::from("unavailable")
                }
            });
            return if is_retryable_limit_status(&status) {
                status
            } else {
                String::new()
            };
        }
        rows.iter()
            .map(|row| clean(&field(row, "status")))
            .find(|status| is_retryable_limit_status(status))
            .unwrap_or_default()
    }

    fn apply_retry_policy(
        &mut self,
        provider: &str,
        scope: &Value,
        rows: &[Value],
        error_status: Option<&str>,
        error_code: Option<&str>,
        retry_after_ms: Option<f64>,
    ) {
        let status = Self::retry_status(rows, error_status, error_code);
        if status.is_empty() {
            self.reset_retry_policy(provider);
            return;
        }
        let attempt = {
            let lane = self.lane_for(provider);
            lane.retry_attempt += 1.0;
            lane.retry_attempt
        };
        let delay_ms = compute_retry_delay_ms(
            attempt,
            self.retry_base_ms,
            self.retry_max_ms,
            retry_after_ms,
            (self.random)(),
        );
        let not_before = self.now() + delay_ms;
        {
            let lane = self.lane_for(provider);
            lane.retry_not_before = not_before;
            lane.retry_scope = Some(scope.clone());
        }
        self.schedule_retry_timer(provider);
    }

    // ----- queueing -----

    /// Queueing only schedules a pump — the microtask boundary matters, see
    /// the module docs. The driver flushes once per message batch.
    fn enqueue_provider(&mut self, provider: &str) {
        let Some(lane) = self.lanes.get(provider) else {
            return;
        };
        if lane.active_dispatch.is_some()
            || lane.pending.is_empty()
            || self.queued_providers.contains(provider)
        {
            return;
        }
        self.queued_providers.insert(String::from(provider));
        self.provider_queue.push_back(String::from(provider));
        if !self.pump_scheduled {
            self.pump_scheduled = true;
        }
    }

    /// The microtask flush: runs the pump at most once per batch, after all
    /// synchronous queueing in the batch has completed.
    pub fn run_scheduled_pump(&mut self) {
        if !self.pump_scheduled {
            return;
        }
        self.pump_scheduled = false;
        self.pump();
    }

    fn next_intent(lane: &mut Lane) -> Option<Intent> {
        let mut selected_key: Option<String> = None;
        let mut selected_sequence = u64::MAX;
        for (key, intent) in lane.pending.iter() {
            if intent.sequence < selected_sequence {
                selected_sequence = intent.sequence;
                selected_key = Some(key.clone());
            }
        }
        selected_key.and_then(|key| lane.pending.remove(&key))
    }

    fn pump(&mut self) {
        if self.stopped {
            return;
        }
        while self.executor_active < self.max_concurrency && !self.provider_queue.is_empty() {
            let provider = self.provider_queue.pop_front().expect("queue non-empty");
            self.queued_providers.remove(&provider);
            let dispatchable = {
                let Some(lane) = self.lanes.get(&provider) else {
                    continue;
                };
                lane.active_dispatch.is_none()
                    && !lane.pending.is_empty()
                    && self.configured_providers.contains(&provider)
            };
            if !dispatchable {
                continue;
            }
            let intent = {
                let lane = self.lanes.get_mut(&provider).expect("checked above");
                Self::next_intent(lane)
            };
            let Some(intent) = intent else { continue };
            self.executor_active += 1;
            self.begin_dispatch(&provider, intent);
        }
    }

    fn settle_lane_pending(&mut self, provider: &str, reason: &str) {
        let mut settles: Vec<(u64, IntentOutcome)> = Vec::new();
        {
            let lane = self.lane_for(provider);
            let keys = lane.pending.keys();
            for key in keys {
                if let Some(intent) = lane.pending.remove(&key) {
                    settles.push((intent.intent_id, IntentOutcome::superseded(reason)));
                }
            }
        }
        for (intent_id, outcome) in settles {
            self.emit_settle(intent_id, outcome);
        }
    }

    fn queue_scope(&mut self, scope: Value, reason: &str) -> u64 {
        let provider = provider_id(&field(&scope, "provider"));
        if provider.is_empty()
            || self.stopped
            || !self.enabled
            || !self.configured_providers.contains(&provider)
        {
            let intent_id = self.alloc_intent_id();
            self.emit_settle(intent_id, IntentOutcome::disabled());
            return intent_id;
        }
        if bypasses_provider_cooldown(reason) {
            self.reset_retry_policy(&provider);
        } else {
            let retry_not_before = self
                .lanes
                .get(&provider)
                .map(|lane| lane.retry_not_before)
                .unwrap_or(0.0);
            if retry_not_before > self.now() {
                self.schedule_retry_timer(&provider);
                let intent_id = self.alloc_intent_id();
                self.emit_settle(
                    intent_id,
                    IntentOutcome::deferred(iso_now(retry_not_before)),
                );
                return intent_id;
            }
        }
        let account_scoped = is_account_scope(&scope);
        let identity_key = scope_identity_key(&scope);
        let key = if account_scoped {
            identity_key.clone()
        } else {
            format!("{provider}:*")
        };

        if account_scoped {
            let abort_dispatch = {
                let lane = self.lane_for(&provider);
                let revision = lane
                    .account_revisions
                    .get(&identity_key)
                    .copied()
                    .unwrap_or(0)
                    + 1;
                lane.account_revisions
                    .insert(identity_key.clone(), revision);
                if lane.active_intent_key.as_deref() == Some(key.as_str()) {
                    lane.active_dispatch
                } else {
                    None
                }
            };
            if let Some(dispatch_id) = abort_dispatch {
                self.effects.push_back(Effect::CancelProbe { dispatch_id });
                if let Some(dispatch) = self.dispatches.get(&dispatch_id) {
                    let intent_id = dispatch.intent_id;
                    self.emit_settle(intent_id, IntentOutcome::superseded("superseded"));
                }
            }
        } else {
            let abort_dispatch = {
                let lane = self.lane_for(&provider);
                lane.epoch += 1;
                lane.active_dispatch
            };
            if let Some(dispatch_id) = abort_dispatch {
                self.effects.push_back(Effect::CancelProbe { dispatch_id });
                if let Some(dispatch) = self.dispatches.get(&dispatch_id) {
                    let intent_id = dispatch.intent_id;
                    self.emit_settle(intent_id, IntentOutcome::superseded("superseded"));
                }
            }
            self.settle_lane_pending(&provider, "provider-wide");
        }

        let previous = {
            let lane = self.lane_for(&provider);
            lane.pending.remove(&key)
        };
        if let Some(previous) = previous {
            self.emit_settle(previous.intent_id, IntentOutcome::superseded("superseded"));
        }
        self.sequence += 1;
        let intent_id = self.alloc_intent_id();
        let intent = Intent {
            intent_id,
            sequence: self.sequence,
            key: key.clone(),
            identity_key,
            account_scoped,
            scope: scope.clone(),
            reason: String::from(reason),
        };
        {
            let lane = self.lane_for(&provider);
            lane.pending.insert(key, intent);
        }
        self.enqueue_provider(&provider);
        intent_id
    }

    /// `refresh`: a provider-less scope fans out over every configured
    /// provider in config order. Returns the intent ids to join on.
    pub fn refresh(&mut self, scope: Value, reason: &str) -> Vec<u64> {
        self.refresh_internal(scope, reason)
    }

    fn refresh_internal(&mut self, scope: Value, reason: &str) -> Vec<u64> {
        let normalized = normalized_scope(Some(&scope));
        let provider = provider_id(&field(&normalized, "provider"));
        if !provider.is_empty() {
            return vec![self.queue_scope(normalized, reason)];
        }
        if reason == "manual" && self.started && self.enabled && !self.stopped {
            self.last_scheduled_full_at = self.now();
            self.schedule_interval(None);
        }
        self.configured_providers
            .clone()
            .iter()
            .map(|provider| self.queue_scope(json!({ "provider": provider }), reason))
            .collect()
    }

    // ----- dispatch -----

    fn begin_dispatch(&mut self, provider: &str, intent: Intent) {
        let dispatch_id = self.next_dispatch_id;
        self.next_dispatch_id += 1;
        let (provider_epoch, account_revision, account_revisions, expected_identity_keys) = {
            let lane = self.lanes.get(provider).expect("lane exists for dispatch");
            (
                lane.epoch,
                lane.account_revisions
                    .get(&intent.identity_key)
                    .copied()
                    .unwrap_or(0),
                lane.account_revisions.clone(),
                lane.identities.keys(),
            )
        };
        let dispatch = DispatchState {
            provider: String::from(provider),
            runtime_epoch: self.runtime_epoch,
            provider_epoch,
            account_scoped: intent.account_scoped,
            scope: intent.scope.clone(),
            identity_key: intent.identity_key.clone(),
            account_revision,
            account_revisions,
            expected_identity_keys,
            intent_id: intent.intent_id,
        };
        // Config snapshot: single-provider, scoped when account-scoped (or the
        // MiniMax API source lane), and previousLimits limited to the rows this
        // runtime actually accepted for the provider.
        let mut config_snapshot = self.config.clone();
        let snapshot_object = config_snapshot
            .as_object_mut()
            .expect("config is an object");
        snapshot_object.insert(String::from("limitProviders"), json!([provider]));
        if intent.account_scoped
            || (provider == "minimax" && clean(&field(&intent.scope, "source")) == "api")
        {
            snapshot_object.insert(String::from("limitRefreshScope"), intent.scope.clone());
        } else {
            snapshot_object.remove("limitRefreshScope");
        }
        snapshot_object.insert(
            String::from("previousLimits"),
            json!({ "providers": self.provider_rows(provider) }),
        );
        // JS providerPhysicalBoundMs multiplies the base by accountSlotJobs:
        // a provider fanning out to serial account lanes gets the base per lane.
        let jobs =
            crate::limitsproviders::headless_account_slot_jobs(provider, &self.config, &self.env)
                as f64;
        let deadline_ms = self.physical_bound_ms * jobs + self.cleanup_grace_ms;
        {
            let lane = self.lanes.get_mut(provider).expect("lane exists");
            lane.active_dispatch = Some(dispatch_id);
            lane.active_intent_key = Some(intent.key.clone());
        }
        self.dispatches.insert(dispatch_id, dispatch);
        self.effects.push_back(Effect::Dispatch(DispatchRequest {
            dispatch_id,
            provider: String::from(provider),
            config: config_snapshot,
            scope: intent.scope,
            reason: intent.reason,
            deadline_ms,
        }));
    }

    /// Probe completion event. `reported_retry_after_ms` is the maximum
    /// positive value the probe reported through its retry-after channel.
    pub fn probe_finished(
        &mut self,
        dispatch_id: u64,
        outcome: ProbeOutcome,
        reported_retry_after_ms: Option<f64>,
    ) {
        let Some(dispatch) = self.dispatches.remove(&dispatch_id) else {
            return;
        };
        let provider = dispatch.provider.clone();
        match outcome {
            ProbeOutcome::Rows(rows) => {
                let committed = self.commit_rows(&provider, &dispatch, rows, None, None);
                // Retry decisions follow the published status, including
                // partial successes that still retain stale windows.
                if let Some(rows) = &committed {
                    self.apply_retry_policy(
                        &provider,
                        &dispatch.scope,
                        rows,
                        None,
                        None,
                        reported_retry_after_ms,
                    );
                }
                self.emit_settle(
                    dispatch.intent_id,
                    IntentOutcome::finished(committed.is_none()),
                );
            }
            ProbeOutcome::Error {
                status,
                code,
                retry_after_ms,
            } => {
                let committed = self.commit_rows(
                    &provider,
                    &dispatch,
                    Vec::new(),
                    status.as_deref(),
                    code.as_deref(),
                );
                if committed.is_some() {
                    // `reportedRetryAfterMs || error?.retryAfterMs`: a missing
                    // or non-positive report falls back to the thrown value.
                    let effective = reported_retry_after_ms
                        .filter(|value| *value > 0.0)
                        .or(retry_after_ms);
                    self.apply_retry_policy(
                        &provider,
                        &dispatch.scope,
                        &[],
                        status.as_deref(),
                        code.as_deref(),
                        effective,
                    );
                }
                self.emit_settle(
                    dispatch.intent_id,
                    IntentOutcome::finished(committed.is_none()),
                );
            }
        }
        if let Some(lane) = self.lanes.get_mut(&provider)
            && lane.active_dispatch == Some(dispatch_id)
        {
            lane.active_dispatch = None;
            lane.active_intent_key = None;
        }
        self.executor_active = self.executor_active.saturating_sub(1);
        let pending_remaining = self
            .lanes
            .get(&provider)
            .map(|lane| lane.pending.len())
            .unwrap_or(0);
        if pending_remaining > 0 {
            self.enqueue_provider(&provider);
        }
        self.pump();
    }

    // ----- commit pipeline -----

    fn account_revision_still_current(
        lane: &Lane,
        identity_key: &str,
        dispatch: &DispatchState,
    ) -> bool {
        let mut keys = vec![String::from(identity_key)];
        // An account-wide clear also fences variants first discovered by this probe.
        if lane.provider == "alibaba"
            && identity_key.contains(":region:")
            && let Some(index) = identity_key.rfind(":region:")
        {
            keys.push(String::from(&identity_key[..index]));
        }
        keys.iter().all(|key| {
            lane.account_revisions.get(key).copied().unwrap_or(0)
                == dispatch.account_revisions.get(key).copied().unwrap_or(0)
        })
    }

    /// Returns `None` when the commit is fenced (superseded), `Some(rows)` with
    /// the committed rows otherwise — empty for the error path, mirroring the
    /// JS truthiness contract of `[]`.
    fn commit_rows(
        &mut self,
        provider: &str,
        dispatch: &DispatchState,
        raw_rows: Vec<Value>,
        error_status: Option<&str>,
        error_code: Option<&str>,
    ) -> Option<Vec<Value>> {
        if self.stopped
            || self.runtime_epoch != dispatch.runtime_epoch
            || !self.enabled
            || !self.configured_providers.iter().any(|p| p == provider)
        {
            return None;
        }
        {
            let lane = self.lanes.get(provider)?;
            if lane.epoch != dispatch.provider_epoch {
                return None;
            }
            if dispatch.account_scoped {
                let current = lane
                    .account_revisions
                    .get(&dispatch.identity_key)
                    .copied()
                    .unwrap_or(0);
                if current != dispatch.account_revision {
                    return None;
                }
            }
        }

        let attempt_at = iso_now(self.now());
        let has_error = error_status.is_some() || error_code.is_some();
        let input_rows = raw_rows;
        // A provider that discovers identities locally can see one disappear
        // while others still answer. Missing rows are normally retained as
        // transient, so an explicit removal is the narrow way to delete an
        // identity. It is consumed here and never enters the wire shape.
        let removals: Vec<Value> = input_rows
            .iter()
            .filter(|row| field(row, "removed") == json!(true))
            .cloned()
            .collect();
        let mut cache_invalidations: HashMap<String, HashSet<String>> = HashMap::new();
        let mut normalized_rows: Vec<Value> = Vec::new();
        for input in input_rows
            .iter()
            .filter(|row| field(row, "removed") != json!(true))
        {
            let mut merged = input.clone();
            if let Some(object) = merged.as_object_mut() {
                object.insert(String::from("provider"), json!(provider));
            }
            let Some(row) = Self::normalize_row(merged) else {
                continue;
            };
            if !clean(&field(&row, "accountKey")).is_empty()
                && let Some(labels) = field(input, "invalidateCachedWindowLabels").as_array()
            {
                let valid: HashSet<String> = labels
                    .iter()
                    .filter_map(|label| label.as_str().filter(|s| !s.is_empty()).map(String::from))
                    .collect();
                cache_invalidations.insert(row_identity_key(&row), valid);
            }
            normalized_rows.push(row);
        }

        // A MiniMax API-only settings refresh shares the provider executor
        // with Code, but does not own Code's retained identity or freshness.
        let api_only = provider == "minimax"
            && clean(&field(&dispatch.scope, "source")) == "api"
            && !dispatch.account_scoped;
        let belongs_to_api = |lane: &Lane, identity_key: &str| -> bool {
            if !api_only {
                return true;
            }
            lane.identities
                .get(identity_key)
                .map(|state| state.visible_source() == "api")
                .unwrap_or(false)
        };

        let mut expected: Vec<String> = Vec::new();
        {
            let lane = self.lanes.get(provider)?;
            for key in &dispatch.expected_identity_keys {
                if !belongs_to_api(lane, key) {
                    continue;
                }
                if dispatch.account_scoped {
                    let matches = lane
                        .identities
                        .get(key)
                        .and_then(IdentityState::good_or_attempt_row)
                        .map(|row| row_matches_scope(&row, &dispatch.scope))
                        .unwrap_or(false);
                    if !matches {
                        continue;
                    }
                }
                expected.push(key.clone());
            }
        }
        let mut represented: HashSet<String> = HashSet::new();
        let mut committed_rows: Vec<Value> = Vec::new();

        if has_error {
            let status = error_status.map(String::from).unwrap_or_else(|| {
                if error_code == Some("PROBE_TIMEOUT") {
                    String::from("timeout")
                } else {
                    String::from("unavailable")
                }
            });
            let targets: Vec<String> = if dispatch.account_scoped {
                if !expected.is_empty() {
                    expected.clone()
                } else {
                    vec![dispatch.identity_key.clone()]
                }
            } else if !expected.is_empty() {
                expected.clone()
            } else if api_only
                && self
                    .lanes
                    .get(provider)
                    .map(|lane| lane.identities.len())
                    .unwrap_or(0)
                    > 0
            {
                Vec::new()
            } else {
                vec![format!("{provider}:*")]
            };
            for identity_key in targets {
                let revision_current = {
                    let lane = self.lane_for(provider);
                    Self::account_revision_still_current(lane, &identity_key, dispatch)
                };
                if !revision_current {
                    continue;
                }
                let mut placeholder = Map::new();
                placeholder.insert(String::from("provider"), json!(provider));
                let source = field(&dispatch.scope, "source");
                if !source.is_null() {
                    placeholder.insert(String::from("source"), source);
                }
                self.apply_attempt(
                    provider,
                    &identity_key,
                    Value::Object(placeholder),
                    &status,
                    &attempt_at,
                    None,
                    None,
                );
            }
            self.rebuild_snapshot();
            return Some(Vec::new());
        }

        let generic_terminal = normalized_rows.len() == 1
            && row_identity_key(&normalized_rows[0]) == format!("{provider}:*")
            && !is_transient(&clean(&field(&normalized_rows[0], "status")))
            && clean(&field(&normalized_rows[0], "status")) != "ok";
        if generic_terminal && !dispatch.account_scoped {
            if api_only {
                for key in &expected {
                    self.lane_for(provider).identities.remove(key);
                }
                let has_oauth = self
                    .lanes
                    .get(provider)
                    .map(|lane| {
                        lane.identities
                            .values()
                            .any(|state| state.visible_source() == "oauth")
                    })
                    .unwrap_or(false);
                // Without API credentials the collector hides this optional
                // placeholder whenever a real Code account is already present.
                if has_oauth {
                    self.rebuild_snapshot();
                    return Some(Vec::new());
                }
            } else {
                self.lane_for(provider).identities.clear();
            }
        }

        let mut remove_anonymous = false;
        let mut replacement_removals: Vec<Value> = Vec::new();
        for removal in &removals {
            let mut keyed = removal.clone();
            if let Some(object) = keyed.as_object_mut() {
                object.insert(String::from("provider"), json!(provider));
            }
            let identity_key = row_identity_key(&keyed);
            if removal.get("replacementAccount").is_some() {
                replacement_removals.push(removal.clone());
                continue;
            }
            if identity_key == format!("{provider}:*") {
                remove_anonymous = true;
                continue;
            }
            if dispatch.account_scoped
                && identity_key != dispatch.identity_key
                && !row_matches_scope(&keyed, &dispatch.scope)
            {
                continue;
            }
            if api_only && !belongs_to_api(self.lane_for(provider), &identity_key) {
                continue;
            }
            let revision_current = {
                let lane = self.lane_for(provider);
                Self::account_revision_still_current(lane, &identity_key, dispatch)
            };
            if !revision_current {
                continue;
            }
            represented.insert(identity_key.clone());
            self.lane_for(provider).identities.remove(&identity_key);
        }

        for row in normalized_rows {
            let mut identity_key = row_identity_key(&row);
            if identity_key == format!("{provider}:*") && dispatch.account_scoped {
                if provider == "alibaba" && !expected.is_empty() {
                    for expected_key in &expected {
                        let revision_current = {
                            let lane = self.lane_for(provider);
                            Self::account_revision_still_current(lane, expected_key, dispatch)
                        };
                        if !revision_current {
                            continue;
                        }
                        represented.insert(expected_key.clone());
                        let committed = self.apply_attempt(
                            provider,
                            expected_key,
                            row.clone(),
                            &clean(&field(&row, "status")),
                            &attempt_at,
                            None,
                            None,
                        );
                        committed_rows.push(committed);
                    }
                    continue;
                }
                identity_key = dispatch.identity_key.clone();
            }
            if api_only
                && identity_key != format!("{provider}:*")
                && self
                    .lanes
                    .get(provider)
                    .map(|lane| lane.identities.get(&identity_key).is_some())
                    .unwrap_or(false)
                && !belongs_to_api(self.lane_for(provider), &identity_key)
            {
                continue;
            }
            let revision_current = {
                let lane = self.lane_for(provider);
                Self::account_revision_still_current(lane, &identity_key, dispatch)
            };
            if !revision_current {
                continue;
            }
            if dispatch.account_scoped && identity_key != dispatch.identity_key {
                if provider == "alibaba" && !clean(&field(&row, "accountKey")).is_empty() {
                    if !row_matches_scope(&row, &dispatch.scope) {
                        continue;
                    }
                } else {
                    identity_key = dispatch.identity_key.clone();
                }
            }

            if identity_key == format!("{provider}:*")
                && is_transient(&clean(&field(&row, "status")))
                && !expected.is_empty()
            {
                for expected_key in &expected {
                    let revision_current = {
                        let lane = self.lane_for(provider);
                        Self::account_revision_still_current(lane, expected_key, dispatch)
                    };
                    if !revision_current {
                        continue;
                    }
                    represented.insert(expected_key.clone());
                    let committed = self.apply_attempt(
                        provider,
                        expected_key,
                        row.clone(),
                        &clean(&field(&row, "status")),
                        &attempt_at,
                        None,
                        None,
                    );
                    committed_rows.push(committed);
                }
                continue;
            }

            represented.insert(identity_key.clone());
            let invalidations = cache_invalidations.get(&row_identity_key(&row)).cloned();
            let committed = self.apply_attempt(
                provider,
                &identity_key,
                row.clone(),
                &clean(&field(&row, "status")),
                &attempt_at,
                invalidations,
                None,
            );
            committed_rows.push(committed.clone());
            // Marks the row as measurable by this runtime, so a persisted seed
            // for an unanswered provider can never become a burn baseline.
            if clean(&field(&committed, "status")) == "ok" {
                mark_limits_probe_success(&mut self.burn_state, &committed);
            }
        }

        // Retire anonymous state only after its healthy replacement actually
        // commits; a result invalidated by a concurrent account clear cannot.
        if remove_anonymous
            && !dispatch.account_scoped
            && committed_rows
                .iter()
                .any(|row| clean(&field(row, "status")) == "ok")
        {
            let anonymous_key = format!("{provider}:*");
            let revision_current = {
                let lane = self.lane_for(provider);
                Self::account_revision_still_current(lane, &anonymous_key, dispatch)
            };
            if revision_current {
                represented.insert(anonymous_key.clone());
                self.lane_for(provider).identities.remove(&anonymous_key);
            }
        }

        // Source replacement differs from confirmed account disappearance:
        // retire the old row only when its specific replacement survived the
        // commit fences.
        for removal in &replacement_removals {
            let mut keyed = removal.clone();
            if let Some(object) = keyed.as_object_mut() {
                object.insert(String::from("provider"), json!(provider));
            }
            let identity_key = row_identity_key(&keyed);
            let mut replacement = removal
                .get("replacementAccount")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if let Some(object) = replacement.as_object_mut() {
                object.insert(String::from("provider"), json!(provider));
            }
            let replacement_key = row_identity_key(&replacement);
            if dispatch.account_scoped {
                continue;
            }
            let revision_current = {
                let lane = self.lane_for(provider);
                Self::account_revision_still_current(lane, &identity_key, dispatch)
            };
            if !revision_current {
                continue;
            }
            if api_only && !belongs_to_api(self.lane_for(provider), &identity_key) {
                continue;
            }
            let replacement_ok = committed_rows.iter().any(|row| {
                clean(&field(row, "status")) == "ok" && row_identity_key(row) == replacement_key
            });
            if !replacement_ok {
                continue;
            }
            let self_ok = committed_rows.iter().any(|row| {
                clean(&field(row, "status")) == "ok" && row_identity_key(row) == identity_key
            });
            if self_ok {
                continue;
            }
            represented.insert(identity_key.clone());
            self.lane_for(provider).identities.remove(&identity_key);
        }

        if !dispatch.account_scoped && !generic_terminal {
            for identity_key in &expected {
                if represented.contains(identity_key) {
                    continue;
                }
                let revision_current = {
                    let lane = self.lane_for(provider);
                    Self::account_revision_still_current(lane, identity_key, dispatch)
                };
                if !revision_current {
                    continue;
                }
                self.apply_attempt(
                    provider,
                    identity_key,
                    json!({ "provider": provider }),
                    "unavailable",
                    &attempt_at,
                    None,
                    None,
                );
            }
        }
        self.rebuild_snapshot();
        Some(committed_rows)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_attempt(
        &mut self,
        provider: &str,
        identity_key: &str,
        row: Value,
        status: &str,
        at: &str,
        invalidated_window_labels: Option<HashSet<String>>,
        oauth_reading: Option<Value>,
    ) -> Value {
        let lane = self.lane_for(provider);
        let mut state = lane
            .identities
            .get(identity_key)
            .cloned()
            .unwrap_or_default();
        let mut row = row;
        let mut status = String::from(status);

        if provider == "antigravity" {
            let oauth = if clean(&field(&row, "source")) == "oauth" {
                Some(row.clone())
            } else {
                oauth_reading
            };
            // Keep the independent OAuth reading in case RPC is turned off
            // after a merged reading takes over the displayed identity.
            if state.antigravity_oauth_last_good.is_none()
                && state
                    .last_good
                    .as_ref()
                    .map(|good| clean(&field(good, "source")))
                    == Some(String::from("oauth"))
            {
                state.antigravity_oauth_last_good = state.last_good.clone();
            }
            match &oauth {
                Some(oauth) if clean(&field(oauth, "status")) == "ok" => {
                    state.antigravity_oauth_last_good = Some(oauth.clone());
                }
                Some(oauth) if !is_transient(&clean(&field(oauth, "status"))) => {
                    state.antigravity_oauth_last_good = None;
                }
                _ => {}
            }
        }
        if provider == "alibaba"
            && clean(&field(&row, "source")) == "cli"
            && !clean(&field(&row, "region")).is_empty()
        {
            // CLI and Cookie can report the same identity. Keep the CLI's own
            // quota when a later Cookie result becomes the displayed row.
            if status == "ok" || !is_transient(&status) {
                let region = clean(&field(&row, "region"));
                for other in lane.identities.values_mut() {
                    let matches = other
                        .alibaba_cli_last_good
                        .as_ref()
                        .map(|good| clean(&field(good, "region")))
                        == Some(region.clone());
                    if matches {
                        other.alibaba_cli_last_good = None;
                        other.alibaba_cli_last_attempt = None;
                    }
                }
            }
            if status == "ok" && !clean(&field(&row, "accountKey")).is_empty() {
                state.alibaba_cli_last_good = Some(row.clone());
            }
        }
        if status == "ok" {
            let retained_windows: Vec<Value> = match (&state.last_good, &invalidated_window_labels)
            {
                (Some(last_good), Some(labels)) => field(last_good, "windows")
                    .as_array()
                    .map(|windows| {
                        windows
                            .iter()
                            .filter(|window| {
                                !labels.contains(clean(&field(window, "label")).as_str())
                                    && !field(&row, "windows")
                                        .as_array()
                                        .map(|current| {
                                            current.iter().any(|c| {
                                                clean(&field(c, "label"))
                                                    == clean(&field(window, "label"))
                                            })
                                        })
                                        .unwrap_or(false)
                            })
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            if !retained_windows.is_empty() {
                // The wire has row-level freshness only. Update independently
                // reported windows, but keep cached windows visibly stale and
                // eligible for retry.
                status = String::from("unavailable");
                let last_good = state.last_good.clone().expect("retained implies last_good");
                let mut merged_windows = retained_windows.clone();
                if let Some(current) = field(&row, "windows").as_array() {
                    merged_windows.extend(current.iter().cloned());
                }
                let lacks_balance = field(&row, "balance").is_null();
                let has_credits = retained_windows
                    .iter()
                    .any(|window| clean(&field(window, "metric")) == "credits");
                if let Some(object) = row.as_object_mut() {
                    object.insert(String::from("status"), json!(status));
                    object.insert(String::from("updatedAt"), field(&last_good, "updatedAt"));
                    object.insert(String::from("windows"), Value::Array(merged_windows));
                    if lacks_balance && has_credits {
                        object.insert(String::from("balance"), field(&last_good, "balance"));
                    }
                }
            }
            state.last_good = Some(row.clone());
        } else if !is_transient(&status) {
            state.last_good = None;
        } else if let (Some(last_good), Some(labels)) =
            (&state.last_good, &invalidated_window_labels)
        {
            let mut updated = last_good.clone();
            if let Some(object) = updated.as_object_mut()
                && let Some(windows) = field(last_good, "windows").as_array()
            {
                let kept: Vec<Value> = windows
                    .iter()
                    .filter(|window| !labels.contains(clean(&field(window, "label")).as_str()))
                    .cloned()
                    .collect();
                object.insert(String::from("windows"), Value::Array(kept));
            }
            state.last_good = Some(updated);
        }
        if provider == "minimax"
            && clean(&field(&row, "source")).is_empty()
            && clean(&field(&row, "accountKey")).is_empty()
            && let Some(previous) = state.attempt_or_good_row()
        {
            let source = clean(&field(&previous, "source"));
            if !source.is_empty()
                && let Some(object) = row.as_object_mut()
            {
                object.insert(String::from("source"), json!(source));
            }
        }
        if (provider == "workbuddy" || provider == "alibaba")
            && is_transient(&status)
            && clean(&field(&row, "accountKey")).is_empty()
        {
            // A partial discovery can miss an encrypted identity which has
            // never produced lastGood quota. Preserve its last known metadata
            // until explicit removal confirms absence; the failed attempt must
            // not erase the subscription key.
            if let Some(previous) = state.attempt_or_good_row()
                && let Some(object) = row.as_object_mut()
            {
                for key in [
                    "accountKey",
                    "accountName",
                    "accountEmail",
                    "accountLabel",
                    "region",
                    "source",
                    "sourceDetail",
                ] {
                    let existing = object.get(key).cloned().unwrap_or(Value::Null);
                    if clean(&existing).is_empty() && !clean(&field(&previous, key)).is_empty() {
                        object.insert(String::from(key), field(&previous, key));
                    }
                }
            }
        }
        state.last_attempt = Some(Attempt {
            status: status.clone(),
            at: String::from(at),
            row: row.clone(),
        });
        if provider == "alibaba"
            && clean(&field(&row, "source")) == "cli"
            && state.alibaba_cli_last_good.is_some()
        {
            state.alibaba_cli_last_attempt = state.last_attempt.clone();
        }
        lane.identities.insert(String::from(identity_key), state);
        row
    }

    // ----- timer events -----

    pub fn timer_fired(&mut self, timer: TimerKind) {
        match timer {
            TimerKind::Interval => self.run_scheduled_full_refresh(),
            TimerKind::Reset => self.fire_reset_timer(),
            TimerKind::Urgency => self.fire_urgency_timer(),
            TimerKind::Retry(provider) => self.fire_retry_timer(&provider),
        }
    }

    // ----- lifecycle -----

    pub fn start(&mut self) {
        if self.started || self.stopped {
            return;
        }
        self.started = true;
        if !self.enabled {
            return;
        }
        self.last_scheduled_full_at = self.now();
        self.refresh_internal(json!({}), "startup");
        self.schedule_interval(None);
        self.schedule_reset_timer();
        self.schedule_urgency_timer();
    }

    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.runtime_epoch += 1;
        self.effects.push_back(Effect::CancelInterval);
        self.effects.push_back(Effect::CancelUrgency);
        self.effects.push_back(Effect::CancelReset);
        let providers: Vec<String> = self.lanes.keys().cloned().collect();
        for provider in providers {
            let active = {
                let lane = self.lane_for(&provider);
                lane.epoch += 1;
                lane.active_dispatch
            };
            if let Some(dispatch_id) = active {
                self.effects.push_back(Effect::CancelProbe { dispatch_id });
                if let Some(dispatch) = self.dispatches.get(&dispatch_id) {
                    let intent_id = dispatch.intent_id;
                    self.emit_settle(intent_id, IntentOutcome::superseded("runtime stopped"));
                }
            }
            self.settle_lane_pending(&provider, "runtime stopped");
            self.reset_retry_policy(&provider);
        }
        self.provider_queue.clear();
        self.queued_providers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    struct Harness {
        core: LimitsRuntimeCore,
        clock: Arc<Mutex<f64>>,
    }

    fn make_core(providers: &[&str], adaptive: bool) -> Harness {
        let clock = Arc::new(Mutex::new(1_700_000_000_000.0f64));
        let clock_clone = clock.clone();
        let now: Arc<dyn Fn() -> f64 + Send + Sync> =
            Arc::new(move || *clock_clone.lock().expect("clock"));
        let random: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(|| 0.5);
        let core = LimitsRuntimeCore::new(
            LimitsRuntimeConfig {
                options: json!({ "limitsEnabled": true }),
                enabled: true,
                adaptive,
                refresh_ms: 300_000.0,
                providers: providers.iter().map(|p| String::from(*p)).collect(),
            },
            now,
            random,
        )
        .with_retry_policy(1_000.0, 4_000.0, true);
        Harness { core, clock }
    }

    impl Harness {
        fn set_now(&self, ms: f64) {
            *self.clock.lock().expect("clock") = ms;
        }
        fn now(&self) -> f64 {
            *self.clock.lock().expect("clock")
        }
        fn flush(&mut self) -> Vec<Effect> {
            self.core.run_scheduled_pump();
            self.core.take_effects()
        }
        fn dispatches(effects: &[Effect]) -> Vec<&DispatchRequest> {
            effects
                .iter()
                .filter_map(|effect| match effect {
                    Effect::Dispatch(request) => Some(request),
                    _ => None,
                })
                .collect()
        }
        fn settles(effects: &[Effect]) -> Vec<(u64, &IntentOutcome)> {
            effects
                .iter()
                .filter_map(|effect| match effect {
                    Effect::SettleIntent { intent_id, outcome } => Some((*intent_id, outcome)),
                    _ => None,
                })
                .collect()
        }
    }

    fn ok_row(provider: &str, used_percent: f64) -> Value {
        json!({
            "provider": provider,
            "status": "ok",
            "updatedAt": "2026-07-21T00:00:00.000Z",
            "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": used_percent }]
        })
    }

    #[test]
    fn startup_once_supersedes_startup_while_still_pending() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        // Before the pump flush, the startup-once refresh lands in the same
        // synchronous batch — exactly like runAgentOnce.
        harness.core.refresh(json!({}), "startup-once");
        let effects = harness.flush();
        let dispatches = Harness::dispatches(&effects);
        // One dispatch only, and it is the startup-once intent: the startup
        // probe never physically ran.
        assert_eq!(dispatches.len(), 1);
        assert_eq!(dispatches[0].reason, "startup-once");
        assert_eq!(dispatches[0].provider, "claude");
        let settles = Harness::settles(&effects);
        assert!(settles.iter().any(|(_, outcome)| outcome.superseded));
    }

    #[test]
    fn executor_bounds_global_concurrency_and_serializes_lanes() {
        let mut harness = make_core(&["claude", "codex", "cursor", "grok"], false);
        harness.core.start();
        let effects = harness.flush();
        let dispatches = Harness::dispatches(&effects);
        // Four providers, executor cap three: exactly three in flight.
        assert_eq!(dispatches.len(), 3);
        // grok is still queued; finishing one dispatch frees its slot.
        let finished_id = dispatches[0].dispatch_id;
        let provider = dispatches[0].provider.clone();
        harness.core.probe_finished(
            finished_id,
            ProbeOutcome::Rows(vec![ok_row(&provider, 10.0)]),
            None,
        );
        let effects = harness.flush();
        let dispatches = Harness::dispatches(&effects);
        assert_eq!(dispatches.len(), 1);
        assert_eq!(dispatches[0].provider, "grok");
    }

    #[test]
    fn provider_wide_refresh_supersedes_and_fences_the_running_probe() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        // A second provider-wide refresh aborts the running probe and queues.
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "manual");
        let effects = harness.flush();
        assert!(effects.iter().any(
            |effect| matches!(effect, Effect::CancelProbe { dispatch_id } if *dispatch_id == first)
        ));
        let second = Harness::dispatches(&effects);
        // The lane is serial: no second dispatch until the first settles.
        assert!(second.is_empty());
        // The stale probe's late result must not commit.
        harness.core.probe_finished(
            first,
            ProbeOutcome::Rows(vec![ok_row("claude", 10.0)]),
            None,
        );
        let effects = harness.flush();
        let dispatches = Harness::dispatches(&effects);
        assert_eq!(
            dispatches.len(),
            1,
            "trailing intent dispatches after settle"
        );
        let snapshot = harness.core.snapshot();
        let providers = snapshot["providers"].as_array().expect("providers");
        assert!(
            providers.is_empty(),
            "fenced commit never reached the snapshot"
        );
    }

    #[test]
    fn transient_failure_keeps_last_good_windows_but_marks_row_failed() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.probe_finished(
            first,
            ProbeOutcome::Rows(vec![ok_row("claude", 42.0)]),
            None,
        );
        harness.flush();
        let snapshot = harness.core.snapshot();
        assert_eq!(snapshot["providers"][0]["status"], json!("ok"));
        // Interval-triggered refresh fails as unavailable.
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "manual");
        let effects = harness.flush();
        let second = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.probe_finished(
            second,
            ProbeOutcome::Error {
                status: Some(String::from("unavailable")),
                code: None,
                retry_after_ms: None,
            },
            None,
        );
        harness.flush();
        let snapshot = harness.core.snapshot();
        let row = &snapshot["providers"][0];
        assert_eq!(row["status"], json!("unavailable"));
        // Windows survive from the last good reading.
        assert_eq!(row["windows"][0]["usedPercent"], json!(42));
    }

    #[test]
    fn terminal_failure_drops_last_good() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.probe_finished(
            first,
            ProbeOutcome::Rows(vec![ok_row("claude", 42.0)]),
            None,
        );
        harness.flush();
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "manual");
        let effects = harness.flush();
        let second = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.probe_finished(
            second,
            ProbeOutcome::Rows(vec![json!({
                "provider": "claude", "status": "unauthorized", "windows": []
            })]),
            None,
        );
        harness.flush();
        let snapshot = harness.core.snapshot();
        let row = &snapshot["providers"][0];
        assert_eq!(row["status"], json!("unauthorized"));
        assert_eq!(row["windows"].as_array().expect("windows").len(), 0);
    }

    #[test]
    fn retry_after_error_defers_non_bypass_refreshes_and_recovers() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        let now = harness.now();
        harness.core.probe_finished(
            first,
            ProbeOutcome::Error {
                status: None,
                code: Some(String::from("PROBE_TIMEOUT")),
                retry_after_ms: None,
            },
            None,
        );
        let effects = harness.flush();
        // Timeout publishes as error and arms a retry timer.
        assert!(effects.iter().any(
            |effect| matches!(effect, Effect::ArmRetry { provider, .. } if provider == "claude")
        ));
        let snapshot = harness.core.snapshot();
        assert_eq!(snapshot["providers"][0]["status"], json!("error"));
        // A non-bypass refresh during cooldown defers instead of queueing.
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "interval");
        let effects = harness.flush();
        let settles = Harness::settles(&effects);
        assert!(settles.iter().any(|(_, outcome)| outcome.deferred));
        assert!(Harness::dispatches(&effects).is_empty());
        let _ = now;
        // The retry timer re-queues with reason 'retry'.
        harness
            .core
            .timer_fired(TimerKind::Retry(String::from("claude")));
        let effects = harness.flush();
        let dispatches = Harness::dispatches(&effects);
        assert_eq!(dispatches.len(), 1);
        assert_eq!(dispatches[0].reason, "retry");
        // A success resets the policy: no further retry timer is armed.
        let dispatch_id = dispatches[0].dispatch_id;
        harness.core.probe_finished(
            dispatch_id,
            ProbeOutcome::Rows(vec![ok_row("claude", 5.0)]),
            None,
        );
        let effects = harness.flush();
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::ArmRetry { .. }))
        );
    }

    #[test]
    fn bypass_reasons_reset_the_cooldown() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.probe_finished(
            first,
            ProbeOutcome::Error {
                status: Some(String::from("unavailable")),
                code: None,
                retry_after_ms: None,
            },
            None,
        );
        harness.flush();
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "settings-change");
        let effects = harness.flush();
        assert_eq!(
            Harness::dispatches(&effects).len(),
            1,
            "bypass reason queued immediately"
        );
    }

    #[test]
    fn expected_identity_not_returned_becomes_unavailable() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        let account_row = json!({
            "provider": "claude", "accountKey": "sha256:acc", "status": "ok",
            "updatedAt": "2026-07-21T00:00:00.000Z",
            "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 10.0 }]
        });
        harness
            .core
            .probe_finished(first, ProbeOutcome::Rows(vec![account_row.clone()]), None);
        harness.flush();
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "manual");
        let effects = harness.flush();
        let second = Harness::dispatches(&effects)[0].dispatch_id;
        // The provider answers with nothing at all: the known identity is
        // marked unavailable rather than silently dropped.
        harness
            .core
            .probe_finished(second, ProbeOutcome::Rows(vec![]), None);
        harness.flush();
        let snapshot = harness.core.snapshot();
        let row = &snapshot["providers"][0];
        assert_eq!(row["status"], json!("unavailable"));
        assert_eq!(
            row["windows"][0]["usedPercent"],
            json!(10),
            "lastGood windows retained"
        );
    }

    #[test]
    fn explicit_removal_deletes_identity_and_never_enters_wire() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        let account_row = json!({
            "provider": "claude", "accountKey": "sha256:acc", "status": "ok",
            "updatedAt": "2026-07-21T00:00:00.000Z",
            "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 10.0 }]
        });
        harness
            .core
            .probe_finished(first, ProbeOutcome::Rows(vec![account_row]), None);
        harness.flush();
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "manual");
        let effects = harness.flush();
        let second = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.probe_finished(
            second,
            ProbeOutcome::Rows(vec![
                json!({ "provider": "claude", "accountKey": "sha256:acc", "removed": true }),
                json!({ "provider": "claude", "status": "notConfigured", "windows": [] }),
            ]),
            None,
        );
        harness.flush();
        let snapshot = harness.core.snapshot();
        let rows = snapshot["providers"].as_array().expect("providers");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], json!("notConfigured"));
        assert!(
            rows[0].get("removed").is_none(),
            "removal marker never reaches the wire"
        );
    }

    #[test]
    fn generic_terminal_failure_clears_the_lane() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        let account_row = json!({
            "provider": "claude", "accountKey": "sha256:acc", "status": "ok",
            "updatedAt": "2026-07-21T00:00:00.000Z",
            "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 10.0 }]
        });
        harness
            .core
            .probe_finished(first, ProbeOutcome::Rows(vec![account_row]), None);
        harness.flush();
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "manual");
        let effects = harness.flush();
        let second = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.probe_finished(
            second,
            ProbeOutcome::Rows(vec![
                json!({ "provider": "claude", "status": "notConfigured", "windows": [] }),
            ]),
            None,
        );
        harness.flush();
        let snapshot = harness.core.snapshot();
        let rows = snapshot["providers"].as_array().expect("providers");
        assert_eq!(
            rows.len(),
            1,
            "account row replaced by the single generic row"
        );
        let account_key = rows[0].get("accountKey").cloned().unwrap_or(Value::Null);
        assert!(
            account_key.is_null() || account_key == json!(""),
            "generic row carries no account identity: {account_key}"
        );
    }

    #[test]
    fn account_scoped_refresh_does_not_disturb_other_accounts() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        let rows = vec![
            json!({ "provider": "claude", "accountKey": "sha256:a", "status": "ok",
                "updatedAt": "2026-07-21T00:00:00.000Z",
                "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 10.0 }] }),
            json!({ "provider": "claude", "accountKey": "sha256:b", "status": "ok",
                "updatedAt": "2026-07-21T00:00:00.000Z",
                "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 20.0 }] }),
        ];
        harness
            .core
            .probe_finished(first, ProbeOutcome::Rows(rows), None);
        harness.flush();
        harness.core.refresh(
            json!({ "provider": "claude", "accountKey": "sha256:a" }),
            "manual",
        );
        let effects = harness.flush();
        let dispatches = Harness::dispatches(&effects);
        assert_eq!(dispatches.len(), 1);
        assert_eq!(dispatches[0].scope["accountKey"], json!("sha256:a"));
        // Config snapshot narrows to the single provider and carries the scope.
        assert_eq!(dispatches[0].config["limitProviders"], json!(["claude"]));
        assert_eq!(
            dispatches[0].config["limitRefreshScope"]["accountKey"],
            json!("sha256:a")
        );
        let dispatch_id = dispatches[0].dispatch_id;
        harness.core.probe_finished(
            dispatch_id,
            ProbeOutcome::Rows(vec![
                json!({ "provider": "claude", "accountKey": "sha256:a", "status": "ok",
                "updatedAt": "2026-07-21T00:05:00.000Z",
                "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 30.0 }] }),
            ]),
            None,
        );
        harness.flush();
        let snapshot = harness.core.snapshot();
        let rows = snapshot["providers"].as_array().expect("providers");
        assert_eq!(rows.len(), 2, "the other account row survives untouched");
    }

    #[test]
    fn interval_timer_fires_full_refresh() {
        let mut harness = make_core(&["claude", "codex"], false);
        harness.core.start();
        let effects = harness.flush();
        assert!(effects.iter().any(
            |effect| matches!(effect, Effect::ArmInterval { delay_ms } if *delay_ms == 300_000.0)
        ));
        let initial: u64 = Harness::dispatches(&effects)
            .iter()
            .map(|d| d.dispatch_id)
            .collect::<Vec<_>>()
            .into_iter()
            .sum();
        for effect in Harness::dispatches(&effects)
            .iter()
            .map(|d| d.dispatch_id)
            .collect::<Vec<_>>()
        {
            harness
                .core
                .probe_finished(effect, ProbeOutcome::Rows(vec![]), None);
        }
        harness.flush();
        harness.core.timer_fired(TimerKind::Interval);
        let effects = harness.flush();
        let dispatches = Harness::dispatches(&effects);
        assert_eq!(dispatches.len(), 2, "both providers re-probed");
        assert!(dispatches.iter().all(|d| d.reason == "interval"));
        let _ = initial;
    }

    #[test]
    fn snapshot_wire_shape_and_key_order_are_exact() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.probe_finished(
            first,
            ProbeOutcome::Rows(vec![ok_row("claude", 42.0)]),
            None,
        );
        harness.flush();
        let snapshot = harness.core.snapshot();
        let keys: Vec<&String> = snapshot.as_object().expect("object").keys().collect();
        assert_eq!(keys, vec!["updatedAt", "refreshMs", "providers"]);
        assert_eq!(snapshot["refreshMs"], json!(300000));
        assert!(
            snapshot.get("multiAccountProviders").is_none(),
            "empty multi-account list stays absent"
        );
    }

    #[test]
    fn probe_config_never_leaks_into_snapshot_and_deadline_is_physical_plus_grace() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let dispatch = Harness::dispatches(&effects)[0];
        assert_eq!(dispatch.deadline_ms, 125_000.0);
        // Credentials in the config reach the probe input — but nothing in the
        // lane state or snapshot carries them.
        harness.core.probe_finished(
            dispatch.dispatch_id,
            ProbeOutcome::Rows(vec![ok_row("claude", 1.0)]),
            None,
        );
        harness.flush();
        let serialized = harness.core.snapshot().to_string();
        assert!(!serialized.contains("cookie"));
    }

    #[test]
    fn adaptive_urgency_dispatches_scoped_burn_rate_refresh() {
        let mut harness = make_core(&["claude"], true);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        let base = harness.now();
        let t0 = crate::runtime::iso_from_ms(base as i64);
        harness.core.probe_finished(
            first,
            ProbeOutcome::Rows(vec![json!({
                "provider": "claude", "accountKey": "sha256:a", "status": "ok",
                "updatedAt": t0,
                "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 68.0 }]
            })]),
            None,
        );
        harness.flush();
        // Second sample 5 minutes later with heavy burn.
        harness.set_now(base + 300_000.0);
        harness
            .core
            .refresh(json!({ "provider": "claude" }), "interval");
        let effects = harness.flush();
        let second = Harness::dispatches(&effects)[0].dispatch_id;
        let t1 = crate::runtime::iso_from_ms((base + 300_000.0) as i64);
        harness.core.probe_finished(
            second,
            ProbeOutcome::Rows(vec![json!({
                "provider": "claude", "accountKey": "sha256:a", "status": "ok",
                "updatedAt": t1,
                "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": 88.0 }]
            })]),
            None,
        );
        let effects = harness.flush();
        let urgency_armed = effects
            .iter()
            .any(|effect| matches!(effect, Effect::ArmUrgency { .. }));
        assert!(urgency_armed, "burning quota arms the urgency timer");
        harness.core.timer_fired(TimerKind::Urgency);
        let effects = harness.flush();
        let dispatches = Harness::dispatches(&effects);
        assert_eq!(dispatches.len(), 1);
        assert_eq!(dispatches[0].reason, "burn-rate");
        assert_eq!(dispatches[0].scope["accountKey"], json!("sha256:a"));
    }

    #[test]
    fn stop_cancels_everything_and_fences_late_commits() {
        let mut harness = make_core(&["claude"], false);
        harness.core.start();
        let effects = harness.flush();
        let first = Harness::dispatches(&effects)[0].dispatch_id;
        harness.core.stop();
        let effects = harness.flush();
        assert!(effects.iter().any(
            |effect| matches!(effect, Effect::CancelProbe { dispatch_id } if *dispatch_id == first)
        ));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::CancelInterval))
        );
        harness.core.probe_finished(
            first,
            ProbeOutcome::Rows(vec![ok_row("claude", 10.0)]),
            None,
        );
        harness.flush();
        let snapshot = harness.core.snapshot();
        assert!(
            snapshot["providers"]
                .as_array()
                .expect("providers")
                .is_empty()
        );
    }
}
