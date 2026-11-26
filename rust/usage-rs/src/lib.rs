//! JS bindings for `rust/shims/usage.js`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

pub mod js;

// Cross-unit dependencies: the original usage.js requires these shared modules.
// They are included as source via #[path] so each compiles into this crate
// without registering a second napi module (which would collide on the wire
// runtime exports). Every included port.rs resolves `crate::js` to this
// crate's own generated js module, identical across units.
#[allow(dead_code)]
#[path = "../../clienthealth-rs/src/port.rs"]
pub mod clienthealth_port;
#[allow(dead_code)]
#[path = "../../devicekind-rs/src/port.rs"]
pub mod devicekind_port;
#[allow(dead_code)]
#[path = "../../history-rs/src/port.rs"]
pub mod history_port;
#[allow(dead_code)]
#[path = "../../limitscore-rs/src/port.rs"]
pub mod limitscore_port;
#[allow(dead_code)]
#[path = "../../projectkey-rs/src/port.rs"]
pub mod projectkey_port;
#[allow(dead_code)]
#[path = "../../reasonixsessionguard-rs/src/port.rs"]
pub mod reasonixsessionguard_port;
#[allow(dead_code)]
#[path = "../../sessionactivityproviders-rs/src/port.rs"]
pub mod sessionactivityproviders_port;
#[allow(dead_code)]
#[path = "../../sessionlive-rs/src/port.rs"]
pub mod sessionlive_port;
#[allow(dead_code)]
#[path = "../../syncuploadinterval-rs/src/port.rs"]
pub mod syncuploadinterval_port;

pub mod port;

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

#[allow(dead_code)]
fn run<T>(f: impl FnOnce() -> Result<T, String>) -> napi::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result.map_err(napi::Error::from_reason),
        Err(payload) => Err(napi::Error::from_reason(format!(
            "Rust panic: {}",
            panic_message(&*payload)
        ))),
    }
}

/// `addPeriodInto`.
#[napi(js_name = "addPeriodInto")]
pub fn add_period_into(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::add_period_into(args)?;
        crate::js::to_json(&out)
    })
}

/// `isPeriodExpired`.
#[napi(js_name = "isPeriodExpired")]
pub fn is_period_expired(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::is_period_expired(args)?;
        crate::js::to_json(&out)
    })
}

/// `aggregateDevices`.
#[napi(js_name = "aggregateDevices")]
pub fn aggregate_devices(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::aggregate_devices(args)?;
        crate::js::to_json(&out)
    })
}

/// `aggregateHistory`.
#[napi(js_name = "aggregateHistory")]
pub fn aggregate_history(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::aggregate_history(args)?;
        crate::js::to_json(&out)
    })
}

/// `applyPeriodDelta`.
#[napi(js_name = "applyPeriodDelta")]
pub fn apply_period_delta(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::apply_period_delta(args)?;
        crate::js::to_json(&out)
    })
}

/// `applyProjectRollups`.
#[napi(js_name = "applyProjectRollups")]
pub fn apply_project_rollups(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::apply_project_rollups(args)?;
        crate::js::to_json(&out)
    })
}

/// `canonicalProjectKey`.
#[napi(js_name = "canonicalProjectKey")]
pub fn canonical_project_key(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::canonical_project_key(args)?;
        crate::js::to_json(&out)
    })
}

/// `carryDeviceHistory`.
#[napi(js_name = "carryDeviceHistory")]
pub fn carry_device_history(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::carry_device_history(args)?;
        crate::js::to_json(&out)
    })
}

/// `restoreDeviceHistory`.
#[napi(js_name = "restoreDeviceHistory")]
pub fn restore_device_history(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::restore_device_history(args)?;
        crate::js::to_json(&out)
    })
}

/// `emptyPeriod`.
#[napi(js_name = "emptyPeriod")]
pub fn empty_period(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::empty_period(args)?;
        crate::js::to_json(&out)
    })
}

/// `extractUsageBundleFromTokscale`.
#[napi(js_name = "extractUsageBundleFromTokscale")]
pub fn extract_usage_bundle_from_tokscale(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::extract_usage_bundle_from_tokscale(args)?;
        crate::js::to_json(&out)
    })
}

/// `extractUsageFromTokscale`.
#[napi(js_name = "extractUsageFromTokscale")]
pub fn extract_usage_from_tokscale(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::extract_usage_from_tokscale(args)?;
        crate::js::to_json(&out)
    })
}

/// `mergeDeviceRecord`.
#[napi(js_name = "mergeDeviceRecord")]
pub fn merge_device_record(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::merge_device_record(args)?;
        crate::js::to_json(&out)
    })
}

/// `mergeNormalizedPeriods`.
#[napi(js_name = "mergeNormalizedPeriods")]
pub fn merge_normalized_periods(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::merge_normalized_periods(args)?;
        crate::js::to_json(&out)
    })
}

/// `mergeSyncDeviceRecord`.
#[napi(js_name = "mergeSyncDeviceRecord")]
pub fn merge_sync_device_record(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::merge_sync_device_record(args)?;
        crate::js::to_json(&out)
    })
}

/// `mergePeriods`.
#[napi(js_name = "mergePeriods")]
pub fn merge_periods(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::merge_periods(args)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeClientName`.
#[napi(js_name = "normalizeClientName")]
pub fn normalize_client_name(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::normalize_client_name(args)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeModelName`.
#[napi(js_name = "normalizeModelName")]
pub fn normalize_model_name(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::normalize_model_name(args)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeModelNameForClient`.
#[napi(js_name = "normalizeModelNameForClient")]
pub fn normalize_model_name_for_client(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::normalize_model_name_for_client(args)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeLatestModel`.
#[napi(js_name = "normalizeLatestModel")]
pub fn normalize_latest_model(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::normalize_latest_model(args)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeDeviceRecord`.
#[napi(js_name = "normalizeDeviceRecord")]
pub fn normalize_device_record(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::normalize_device_record(args)?;
        crate::js::to_json(&out)
    })
}

/// `normalizePeriod`.
#[napi(js_name = "normalizePeriod")]
pub fn normalize_period(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::normalize_period(args)?;
        crate::js::to_json(&out)
    })
}

/// `projectRollupFromSessions`.
#[napi(js_name = "projectRollupFromSessions")]
pub fn project_rollup_from_sessions(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::project_rollup_from_sessions(args)?;
        crate::js::to_json(&out)
    })
}

/// `stripSessionTextFromDeviceRecord`.
#[napi(js_name = "stripSessionTextFromDeviceRecord")]
pub fn strip_session_text_from_device_record(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::strip_session_text_from_device_record(args)?;
        crate::js::to_json(&out)
    })
}

/// `stripSessionTextFromPeriod`.
#[napi(js_name = "stripSessionTextFromPeriod")]
pub fn strip_session_text_from_period(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::strip_session_text_from_period(args)?;
        crate::js::to_json(&out)
    })
}
