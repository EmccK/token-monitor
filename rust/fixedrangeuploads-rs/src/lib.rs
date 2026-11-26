//! JS bindings for `rust/shims/fixedRangeUploads.js`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

pub mod js;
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

/// `retireFixedRangeSnapshot`.
#[napi(js_name = "retireFixedRangeSnapshot")]
pub fn retire_fixed_range_snapshot(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::retire_fixed_range_snapshot(args)?;
        crate::js::to_json(&out)
    })
}

/// `rememberFixedRangeObservation`.
#[napi(js_name = "rememberFixedRangeObservation")]
pub fn remember_fixed_range_observation(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::remember_fixed_range_observation(args)?;
        crate::js::to_json(&out)
    })
}

/// `hasCurrentFixedRangeObservation`.
#[napi(js_name = "hasCurrentFixedRangeObservation")]
pub fn has_current_fixed_range_observation(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::has_current_fixed_range_observation(args)?;
        crate::js::to_json(&out)
    })
}

/// `withoutFixedRangeObservation`.
#[napi(js_name = "withoutFixedRangeObservation")]
pub fn without_fixed_range_observation(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::without_fixed_range_observation(args)?;
        crate::js::to_json(&out)
    })
}

/// `fixedRangeRequestPages`.
#[napi(js_name = "fixedRangeRequestPages")]
pub fn fixed_range_request_pages(args: String) -> napi::Result<String> {
    run(move || {
        let args = crate::js::from_json(&args)?;
        let out = port::fixed_range_request_pages(args)?;
        crate::js::to_json(&out)
    })
}
