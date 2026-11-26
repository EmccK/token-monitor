//! JS bindings for `rust/shims/fixedRangeSync.js`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

pub mod js;

// Cross-unit dependencies: fixedRangeSync requires usage.js (mergePeriods,
// normalizePeriod, stripSessionTextFromPeriod). Source-included via #[path] so no
// second napi module registers. usage-rs's own port references the dependency
// closure by these exact module names, so the whole transitive set is included.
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
#[allow(dead_code)]
#[path = "../../usage-rs/src/port.rs"]
pub mod usage_port;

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

/// `dailyRangeKeys`.
#[napi(js_name = "dailyRangeKeys")]
pub fn daily_range_keys(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::daily_range_keys(args)?;
        crate::js::to_json(&out)
    })
}

/// `encodeFixedRangeSnapshot`.
#[napi(js_name = "encodeFixedRangeSnapshot")]
pub fn encode_fixed_range_snapshot(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::encode_fixed_range_snapshot(args)?;
        crate::js::to_json(&out)
    })
}

/// `decodeFixedRangePeriod`.
#[napi(js_name = "decodeFixedRangePeriod")]
pub fn decode_fixed_range_period(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::decode_fixed_range_period(args)?;
        crate::js::to_json(&out)
    })
}

/// `legacyFixedRangeView`.
#[napi(js_name = "legacyFixedRangeView")]
pub fn legacy_fixed_range_view(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::legacy_fixed_range_view(args)?;
        crate::js::to_json(&out)
    })
}

/// `removedPagedClients`.
#[napi(js_name = "removedPagedClients")]
pub fn removed_paged_clients(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::removed_paged_clients(args)?;
        crate::js::to_json(&out)
    })
}

/// `restorePagedClientSessions`.
#[napi(js_name = "restorePagedClientSessions")]
pub fn restore_paged_client_sessions(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::restore_paged_client_sessions(args)?;
        crate::js::to_json(&out)
    })
}

/// `redactDailyRangeSnapshot`.
#[napi(js_name = "redactDailyRangeSnapshot")]
pub fn redact_daily_range_snapshot(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::redact_daily_range_snapshot(args)?;
        crate::js::to_json(&out)
    })
}

/// `admitFixedRangeIndex`.
#[napi(js_name = "admitFixedRangeIndex")]
pub fn admit_fixed_range_index(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::admit_fixed_range_index(args)?;
        crate::js::to_json(&out)
    })
}

/// `admitFixedRangePage`.
#[napi(js_name = "admitFixedRangePage")]
pub fn admit_fixed_range_page(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::admit_fixed_range_page(args)?;
        crate::js::to_json(&out)
    })
}

/// `rangesMatchDeviceDay`.
#[napi(js_name = "rangesMatchDeviceDay")]
pub fn ranges_match_device_day(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::ranges_match_device_day(args)?;
        crate::js::to_json(&out)
    })
}

/// `fixedRangeRowKey`.
#[napi(js_name = "fixedRangeRowKey")]
pub fn fixed_range_row_key(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::fixed_range_row_key(args)?;
        crate::js::to_json(&out)
    })
}

/// `compareFixedRangeRows`.
#[napi(js_name = "compareFixedRangeRows")]
pub fn compare_fixed_range_rows(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::compare_fixed_range_rows(args)?;
        crate::js::to_json(&out)
    })
}
