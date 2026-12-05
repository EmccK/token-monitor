//! Port of `src/shared/limits/burnRate.js`: the adaptive-mode data-driven
//! urgency scheduler. A quota's time-to-exhaustion shortens the base interval
//! but never lengthens it; idle quotas fall back to the configured cadence.

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

pub const LIMITS_ADAPTIVE_BASE_MS: f64 = 300_000.0;
pub const LIMITS_URGENCY_FLOOR_MS: f64 = 60_000.0;
pub const LIMITS_URGENCY_SAMPLES_AHEAD: f64 = 4.0;
pub const LIMITS_URGENCY_RELEASE_WEIGHT: f64 = 0.3;

fn text(value: &Value) -> String {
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

/// Mirrors the provider key in `resetBoundary`: stable and unique per account,
/// deliberately not lowercased — it only has to read the snapshot consistently.
pub fn provider_identity_key(provider: &Value) -> String {
    [
        field(provider, "provider"),
        field(provider, "accountKey"),
        field(provider, "accountEmail"),
        field(provider, "accountLabel"),
    ]
    .iter()
    .map(text)
    .collect::<Vec<_>>()
    .join(":")
}

pub fn provider_scope(provider: &Value) -> Value {
    let mut scope = Map::new();
    for key in [
        "provider",
        "accountKey",
        "accountEmail",
        "accountName",
        "accountLabel",
        "sourceDetail",
    ] {
        let mut value = text(&field(provider, key));
        if key == "accountEmail" {
            value = value.to_lowercase();
        }
        scope.insert(String::from(key), Value::String(value));
    }
    Value::Object(scope)
}

/// Same triple the OpenCode window merge keys on, so a provider that reorders
/// or relabels its windows keeps its history.
fn window_key(window: &Value) -> String {
    [
        field(window, "kind"),
        field(window, "metric"),
        field(window, "label"),
    ]
    .iter()
    .map(text)
    .collect::<Vec<_>>()
    .join(":")
}

/// A balance window's headline is money and its remainingPercent is a display
/// derivation deliberately absent from the wire, so there is nothing here to
/// measure a rate against. A missing percentage must not read as zero either.
fn measurable_window(window: &Value) -> Option<f64> {
    if text(&field(window, "metric")) == "credits" {
        return None;
    }
    match field(window, "usedPercent") {
        Value::Number(number) => number.as_f64(),
        _ => None,
    }
}

#[derive(Clone)]
pub struct WindowSample {
    pub used_percent: f64,
    pub at: f64,
    pub updated_at_ms: f64,
    pub resets_at: Option<String>,
    pub rate: f64,
}

pub struct WindowSampleEntry {
    pub used_percent: f64,
    pub at: f64,
    pub updated_at: String,
    pub resets_at: String,
    pub rate: f64,
}

#[derive(Default)]
pub struct LimitsBurnState {
    pub windows: HashMap<String, WindowSampleEntry>,
    pub attempts: HashMap<String, f64>,
    pub in_flight: HashSet<String>,
    pub live: HashSet<String>,
}

impl LimitsBurnState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Port of `recordLimitsSample`. Only a successful probe from this runtime is
/// a measurement: failed probes republish retained windows under the failure
/// status, and a row this runtime never probed is a persisted seed — sampling
/// either would invent burn the evidence does not support.
pub fn record_limits_sample(state: &mut LimitsBurnState, limits: &Value, now_ms: f64) {
    let Some(providers) = limits.get("providers").and_then(Value::as_array) else {
        return;
    };
    for provider in providers {
        if text(&field(provider, "status")) != "ok" {
            continue;
        }
        let updated_at = text(&field(provider, "updatedAt"));
        if updated_at.is_empty() {
            continue;
        }
        let identity = provider_identity_key(provider);
        if !state.live.contains(&identity) {
            continue;
        }
        let Some(windows) = field(provider, "windows").as_array().cloned() else {
            continue;
        };
        for window in windows {
            let Some(used_percent) = measurable_window(&window) else {
                continue;
            };
            let key = format!("{identity}|{}", window_key(&window));
            let resets_at = text(&field(&window, "resetsAt"));
            match state.windows.get(&key) {
                None => {
                    state.windows.insert(
                        key,
                        WindowSampleEntry {
                            used_percent,
                            at: now_ms,
                            updated_at: updated_at.clone(),
                            resets_at,
                            rate: 0.0,
                        },
                    );
                }
                Some(previous) => {
                    if previous.updated_at == updated_at {
                        continue;
                    }
                    let elapsed_ms = now_ms - previous.at;
                    // Across a reset the difference is not a burn: re-baseline
                    // and carry the previous estimate rather than decaying it
                    // toward zero on evidence that was never there.
                    let reset =
                        resets_at != previous.resets_at || used_percent < previous.used_percent;
                    let mut rate = previous.rate;
                    if !reset && elapsed_ms > 0.0 {
                        let instant = (used_percent - previous.used_percent) / elapsed_ms;
                        rate = if instant >= previous.rate {
                            instant
                        } else {
                            LIMITS_URGENCY_RELEASE_WEIGHT * instant
                                + (1.0 - LIMITS_URGENCY_RELEASE_WEIGHT) * previous.rate
                        };
                    }
                    state.windows.insert(
                        key,
                        WindowSampleEntry {
                            used_percent,
                            at: now_ms,
                            updated_at: updated_at.clone(),
                            resets_at,
                            rate,
                        },
                    );
                }
            }
        }
    }
}

/// Called by the runtime for every row a probe of its own committed
/// successfully. Nothing else may mark an identity measurable.
pub fn mark_limits_probe_success(state: &mut LimitsBurnState, row: &Value) {
    state.live.insert(provider_identity_key(row));
}

pub fn record_limits_urgency_attempt(state: &mut LimitsBurnState, keys: &[String], now_ms: f64) {
    for key in keys {
        state.attempts.insert(key.clone(), now_ms);
    }
}

pub fn prune_limits_burn_state(state: &mut LimitsBurnState, limits: &Value) {
    let mut identities = HashSet::new();
    let mut windows = HashSet::new();
    if let Some(providers) = limits.get("providers").and_then(Value::as_array) {
        for provider in providers {
            let identity = provider_identity_key(provider);
            identities.insert(identity.clone());
            if let Some(list) = field(provider, "windows").as_array() {
                for window in list {
                    windows.insert(format!("{identity}|{}", window_key(window)));
                }
            }
        }
    }
    state.windows.retain(|key, _| windows.contains(key));
    state.attempts.retain(|key, _| identities.contains(key));
    state.live.retain(|key| identities.contains(key));
}

pub struct UrgencyDue {
    pub refresh_at: f64,
    pub delay_ms: f64,
    pub keys: Vec<String>,
    pub scopes: Vec<Value>,
}

/// Port of `nextLimitsUrgencyRefresh`: the candidate is anchored to the sample
/// that produced it, and the attempt floor holds even when a probe fails.
pub fn next_limits_urgency_refresh(
    limits: &Value,
    state: &LimitsBurnState,
    now_ms: f64,
    base_refresh_ms: f64,
    floor_ms: Option<f64>,
    samples_ahead: Option<f64>,
) -> Option<UrgencyDue> {
    if !base_refresh_ms.is_finite() || base_refresh_ms <= 0.0 {
        return None;
    }
    let floor = floor_ms
        .filter(|value| value.is_finite())
        .unwrap_or(LIMITS_URGENCY_FLOOR_MS)
        .max(0.0);
    // Nothing to add once the configured cadence is already at or below the
    // floor: this only ever shortens an interval, never introduces one the
    // user could not have selected themselves.
    if base_refresh_ms <= floor {
        return None;
    }
    let ahead = samples_ahead
        .filter(|value| *value > 0.0)
        .unwrap_or(LIMITS_URGENCY_SAMPLES_AHEAD);

    let mut refresh_at = f64::INFINITY;
    let mut keys: Vec<String> = Vec::new();
    let mut scopes: Vec<(String, Value)> = Vec::new();
    if let Some(providers) = limits.get("providers").and_then(Value::as_array) {
        for provider in providers {
            let identity = provider_identity_key(provider);
            if state.in_flight.contains(&identity) {
                continue;
            }
            let attempted_at = state.attempts.get(&identity).copied().unwrap_or(0.0);
            let Some(list) = field(provider, "windows").as_array().cloned() else {
                continue;
            };
            for window in list {
                let Some(used_percent) = measurable_window(&window) else {
                    continue;
                };
                let remaining = 100.0 - used_percent;
                if remaining <= 0.0 {
                    continue;
                }
                let Some(sample) = state
                    .windows
                    .get(&format!("{identity}|{}", window_key(&window)))
                else {
                    continue;
                };
                if sample.rate <= 0.0 {
                    continue;
                }
                let delay_ms = remaining / sample.rate / ahead;
                if delay_ms >= base_refresh_ms {
                    continue;
                }
                let candidate = (sample.at + delay_ms.max(floor)).max(attempted_at + floor);
                if candidate > refresh_at {
                    continue;
                }
                if candidate < refresh_at {
                    refresh_at = candidate;
                    keys = Vec::new();
                    scopes = Vec::new();
                }
                if !keys.contains(&identity) {
                    keys.push(identity.clone());
                    scopes.push((identity.clone(), provider_scope(provider)));
                }
            }
        }
    }
    if !refresh_at.is_finite() {
        return None;
    }
    // keys and scopes are parallel: keys[i] is the identity of scopes[i].
    Some(UrgencyDue {
        refresh_at,
        delay_ms: (refresh_at - now_ms).max(0.0),
        keys,
        scopes: scopes.into_iter().map(|(_, scope)| scope).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(provider: &str, used_percent: f64, updated_at: &str) -> Value {
        json!({
            "provider": provider,
            "accountKey": "acct",
            "status": "ok",
            "updatedAt": updated_at,
            "windows": [{ "kind": "session", "label": "5-hour", "usedPercent": used_percent }]
        })
    }

    fn summary(providers: Vec<Value>) -> Value {
        json!({ "providers": providers })
    }

    #[test]
    fn idle_quota_never_earns_an_early_refresh() {
        let mut state = LimitsBurnState::new();
        let first = summary(vec![row("claude", 88.0, "2026-07-21T00:00:00.000Z")]);
        let identity = provider_identity_key(&first["providers"][0]);
        state.live.insert(identity);
        record_limits_sample(&mut state, &first, 1_000.0);
        // Same rate of zero across a second sample: no positive rate exists.
        let second = summary(vec![row("claude", 88.0, "2026-07-21T00:05:00.000Z")]);
        record_limits_sample(&mut state, &second, 301_000.0);
        assert!(
            next_limits_urgency_refresh(&second, &state, 301_000.0, 300_000.0, None, None)
                .is_none()
        );
    }

    #[test]
    fn burning_quota_earns_an_early_scoped_refresh() {
        let mut state = LimitsBurnState::new();
        let identity_row = row("claude", 68.0, "2026-07-21T00:00:00.000Z");
        state.live.insert(provider_identity_key(&identity_row));
        record_limits_sample(&mut state, &summary(vec![identity_row]), 1_000.0);
        let later = row("claude", 88.0, "2026-07-21T00:05:00.000Z");
        record_limits_sample(&mut state, &summary(vec![later]), 301_000.0);
        let snapshot = summary(vec![row("claude", 88.0, "2026-07-21T00:05:00.000Z")]);
        let due = next_limits_urgency_refresh(&snapshot, &state, 301_000.0, 300_000.0, None, None)
            .expect("a burning quota is due early");
        // 20 points per 300s, 12 left: ttl 180s, /4 = 45s floored to 60s,
        // anchored at the second sample (t=301s).
        assert_eq!(due.refresh_at, 361_000.0);
        assert_eq!(due.delay_ms, 60_000.0);
        assert_eq!(due.keys.len(), 1);
        assert_eq!(
            due.scopes[0]["provider"],
            Value::String(String::from("claude"))
        );
        assert_eq!(
            due.scopes[0]["accountKey"],
            Value::String(String::from("acct"))
        );
    }

    #[test]
    fn attempt_floor_holds_after_a_failed_probe() {
        let mut state = LimitsBurnState::new();
        let first = row("claude", 68.0, "2026-07-21T00:00:00.000Z");
        state.live.insert(provider_identity_key(&first));
        record_limits_sample(&mut state, &summary(vec![first]), 1_000.0);
        let later = row("claude", 88.0, "2026-07-21T00:05:00.000Z");
        record_limits_sample(&mut state, &summary(vec![later.clone()]), 301_000.0);
        let identity = provider_identity_key(&later);
        record_limits_urgency_attempt(&mut state, std::slice::from_ref(&identity), 361_000.0);
        let snapshot = summary(vec![later]);
        let due = next_limits_urgency_refresh(&snapshot, &state, 362_000.0, 300_000.0, None, None)
            .expect("attempt floor still schedules, just later");
        assert_eq!(due.refresh_at, 361_000.0 + 60_000.0);
    }

    #[test]
    fn in_flight_identity_is_skipped() {
        let mut state = LimitsBurnState::new();
        let first = row("claude", 68.0, "2026-07-21T00:00:00.000Z");
        state.live.insert(provider_identity_key(&first));
        record_limits_sample(&mut state, &summary(vec![first]), 1_000.0);
        let later = row("claude", 88.0, "2026-07-21T00:05:00.000Z");
        record_limits_sample(&mut state, &summary(vec![later.clone()]), 301_000.0);
        state
            .in_flight
            .insert(provider_identity_key(&later.clone()));
        let snapshot = summary(vec![later]);
        assert!(
            next_limits_urgency_refresh(&snapshot, &state, 301_000.0, 300_000.0, None, None)
                .is_none()
        );
    }

    #[test]
    fn base_at_or_below_floor_never_schedules() {
        let mut state = LimitsBurnState::new();
        let first = row("claude", 68.0, "2026-07-21T00:00:00.000Z");
        state.live.insert(provider_identity_key(&first));
        record_limits_sample(&mut state, &summary(vec![first]), 1_000.0);
        let later = row("claude", 98.0, "2026-07-21T00:05:00.000Z");
        record_limits_sample(&mut state, &summary(vec![later.clone()]), 301_000.0);
        let snapshot = summary(vec![later]);
        assert!(
            next_limits_urgency_refresh(&snapshot, &state, 301_000.0, 60_000.0, None, None)
                .is_none()
        );
    }

    #[test]
    fn reset_re_baselines_without_decaying_the_rate() {
        let mut state = LimitsBurnState::new();
        let first = row("claude", 68.0, "2026-07-21T00:00:00.000Z");
        state.live.insert(provider_identity_key(&first));
        record_limits_sample(&mut state, &summary(vec![first]), 1_000.0);
        let later = row("claude", 88.0, "2026-07-21T00:05:00.000Z");
        record_limits_sample(&mut state, &summary(vec![later]), 301_000.0);
        // After a reset the usage drops: not a burn, rate carries.
        let reset_row = row("claude", 5.0, "2026-07-21T00:10:00.000Z");
        record_limits_sample(&mut state, &summary(vec![reset_row]), 601_000.0);
        let key = format!(
            "{}|session::5-hour",
            provider_identity_key(&row("claude", 0.0, ""))
        );
        let sample = state.windows.get(&key).expect("sample survives");
        assert!(
            sample.rate > 0.0,
            "previous estimate carries across a reset"
        );
    }

    #[test]
    fn prune_drops_identities_and_windows_no_longer_present() {
        let mut state = LimitsBurnState::new();
        let first = row("claude", 68.0, "2026-07-21T00:00:00.000Z");
        let identity = provider_identity_key(&first);
        state.live.insert(identity.clone());
        record_limits_sample(&mut state, &summary(vec![first]), 1_000.0);
        record_limits_urgency_attempt(&mut state, std::slice::from_ref(&identity), 2_000.0);
        prune_limits_burn_state(&mut state, &summary(vec![]));
        assert!(state.windows.is_empty());
        assert!(state.attempts.is_empty());
        assert!(state.live.is_empty());
    }

    #[test]
    fn balance_windows_are_never_measurable() {
        let window =
            json!({ "kind": "billing", "metric": "credits", "label": "Balance", "remaining": 9.0 });
        assert_eq!(measurable_window(&window), None);
        let missing = json!({ "kind": "session", "label": "5-hour" });
        assert_eq!(measurable_window(&missing), None);
    }
}
