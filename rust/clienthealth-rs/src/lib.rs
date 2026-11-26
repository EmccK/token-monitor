//! JS bindings for `rust/shims/clientHealth.js`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

pub mod js;
pub mod port;
pub mod wire;

#[allow(unused_imports)]
use serde_json::Value;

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

/// `countOverall`.
#[napi(js_name = "countOverall")]
pub fn count_overall(health: String) -> napi::Result<String> {
    run(move || {
        let health = crate::js::from_json(&health)?;
        let out = port::count_overall(health)?;
        crate::js::to_json(&out)
    })
}

/// `deriveClientOverall`.
#[napi(js_name = "deriveClientOverall")]
pub fn derive_client_overall(health: String) -> napi::Result<String> {
    run(move || {
        let health = crate::js::from_json(&health)?;
        let out = port::derive_client_overall(health)?;
        crate::js::to_json(&out)
    })
}

/// `deriveLegacyClientStatus`.
#[napi(js_name = "deriveLegacyClientStatus")]
pub fn derive_legacy_client_status(health: String) -> napi::Result<String> {
    run(move || {
        let health = crate::js::from_json(&health)?;
        let out = port::derive_legacy_client_status(health)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeClientHealth`.
#[napi(js_name = "normalizeClientHealth")]
pub fn normalize_client_health(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_client_health(value)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeClientSyncDetailCode`.
#[napi(js_name = "normalizeClientSyncDetailCode")]
pub fn normalize_client_sync_detail_code(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_client_sync_detail_code(value)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeClientSyncExitCode`.
#[napi(js_name = "normalizeClientSyncExitCode")]
pub fn normalize_client_sync_exit_code(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_client_sync_exit_code(value)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeClientSyncFailureStage`.
#[napi(js_name = "normalizeClientSyncFailureStage")]
pub fn normalize_client_sync_failure_stage(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_client_sync_failure_stage(value)?;
        crate::js::to_json(&out)
    })
}

/// `classifyClientSyncDetailCode`.
#[napi(js_name = "classifyClientSyncDetailCode")]
pub fn classify_client_sync_detail_code(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::classify_client_sync_detail_code(value)?;
        crate::js::to_json(&out)
    })
}

// ---- the binary wire ------------------------------------------------------------------------

type WireBuffers = (
    napi::bindgen_prelude::Uint8Array,
    napi::bindgen_prelude::Uint8Array,
    napi::bindgen_prelude::Uint32Array,
);

thread_local! {
    static WIRE: std::cell::RefCell<Option<WireBuffers>> = const { std::cell::RefCell::new(None) };
    static PENDING: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Registers the argument, result and argument-length buffers `index.cjs` uses.
#[napi(js_name = "rustAnythingWireInit")]
pub fn rust_anything_wire_init(
    input: napi::bindgen_prelude::Uint8Array,
    output: napi::bindgen_prelude::Uint8Array,
    len: napi::bindgen_prelude::Uint32Array,
) {
    WIRE.with(|w| *w.borrow_mut() = Some((input, output, len)));
}

/// Copies a result that did not fit into the (now larger) result buffer.
#[napi(js_name = "rustAnythingWireFlush")]
pub fn rust_anything_wire_flush() -> f64 {
    let bytes = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    WIRE.with(|w| {
        let mut w = w.borrow_mut();
        let Some((_, output, _)) = w.as_mut() else {
            return -1.0;
        };
        // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
        let out = unsafe { output.as_mut() };
        let n = bytes.len().min(out.len());
        out[..n].copy_from_slice(&bytes[..n]);
        n as f64
    })
}

/// Reads the argument bytes (`wLen[0]` of them), runs `f`, and writes its result; a negative
/// return is the size of a result that did not fit, kept for `rustAnythingWireFlush`.
fn wire_io(
    f: impl FnOnce(&mut wire::Reader, &mut wire::Writer) -> Result<(), String>,
) -> napi::Result<f64> {
    WIRE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some((input, output, len)) = guard.as_mut() else {
            return Err(napi::Error::from_reason(
                "rust-anything: the wire buffers are not registered",
            ));
        };
        let len = (len.first().copied().unwrap_or(0) as usize).min(input.len());
        let mut w = wire::Writer(SCRATCH.with(|s| std::mem::take(&mut *s.borrow_mut())));
        w.0.clear();
        let result = run(|| f(&mut wire::Reader::new(&input[..len]), &mut w));
        let keep = |w: wire::Writer| SCRATCH.with(|s| *s.borrow_mut() = w.0);
        match result {
            // A result of another shape than the TS type: JS runs the call through JSON.
            Err(e) if e.reason.starts_with(wire::MISMATCH) => {
                keep(w);
                return Ok(f64::NAN);
            }
            Err(e) => {
                keep(w);
                let mut m = wire::Writer::default();
                m.string16(&e.reason);
                // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
                let out = unsafe { output.as_mut() };
                if m.0.len() > out.len() {
                    return Err(e);
                }
                out[..m.0.len()].copy_from_slice(&m.0);
                return Ok(f64::INFINITY);
            }
            Ok(()) => {}
        }
        // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
        let out = unsafe { output.as_mut() };
        let n = w.0.len();
        if n > out.len() {
            PENDING.with(|p| *p.borrow_mut() = w.0);
            return Ok(-(n as f64));
        }
        out[..n].copy_from_slice(&w.0);
        keep(w);
        Ok(n as f64)
    })
}

static S_COUNT_OVERALL_0: wire::Schema = wire::Schema::Dyn;
static S_COUNT_OVERALL_OUT: wire::Schema = wire::Schema::Dyn;

/// `countOverall` over the binary wire.
#[napi(js_name = "countOverallWire")]
pub fn count_overall_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let health: serde_json::Value = wire::read_value(r, &S_COUNT_OVERALL_0)?;
        let out = &port::count_overall(health)?;
        wire::write_value(w, out, &S_COUNT_OVERALL_OUT)?;
        Ok(())
    })
}

static S_DERIVE_CLIENT_OVERALL_0: wire::Schema = wire::Schema::Dyn;
static S_DERIVE_CLIENT_OVERALL_OUT: wire::Schema = wire::Schema::Dyn;

/// `deriveClientOverall` over the binary wire.
#[napi(js_name = "deriveClientOverallWire")]
pub fn derive_client_overall_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let health: serde_json::Value = wire::read_value(r, &S_DERIVE_CLIENT_OVERALL_0)?;
        let out = &port::derive_client_overall(health)?;
        wire::write_value(w, out, &S_DERIVE_CLIENT_OVERALL_OUT)?;
        Ok(())
    })
}

static S_DERIVE_LEGACY_CLIENT_STATUS_0: wire::Schema = wire::Schema::Dyn;
static S_DERIVE_LEGACY_CLIENT_STATUS_OUT: wire::Schema = wire::Schema::Dyn;

/// `deriveLegacyClientStatus` over the binary wire.
#[napi(js_name = "deriveLegacyClientStatusWire")]
pub fn derive_legacy_client_status_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let health: serde_json::Value = wire::read_value(r, &S_DERIVE_LEGACY_CLIENT_STATUS_0)?;
        let out = &port::derive_legacy_client_status(health)?;
        wire::write_value(w, out, &S_DERIVE_LEGACY_CLIENT_STATUS_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_CLIENT_HEALTH_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_CLIENT_HEALTH_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeClientHealth` over the binary wire.
#[napi(js_name = "normalizeClientHealthWire")]
pub fn normalize_client_health_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_NORMALIZE_CLIENT_HEALTH_0)?;
        let out = &port::normalize_client_health(value)?;
        wire::write_value(w, out, &S_NORMALIZE_CLIENT_HEALTH_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_CLIENT_SYNC_DETAIL_CODE_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_CLIENT_SYNC_DETAIL_CODE_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeClientSyncDetailCode` over the binary wire.
#[napi(js_name = "normalizeClientSyncDetailCodeWire")]
pub fn normalize_client_sync_detail_code_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_NORMALIZE_CLIENT_SYNC_DETAIL_CODE_0)?;
        let out = &port::normalize_client_sync_detail_code(value)?;
        wire::write_value(w, out, &S_NORMALIZE_CLIENT_SYNC_DETAIL_CODE_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_CLIENT_SYNC_EXIT_CODE_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_CLIENT_SYNC_EXIT_CODE_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeClientSyncExitCode` over the binary wire.
#[napi(js_name = "normalizeClientSyncExitCodeWire")]
pub fn normalize_client_sync_exit_code_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_NORMALIZE_CLIENT_SYNC_EXIT_CODE_0)?;
        let out = &port::normalize_client_sync_exit_code(value)?;
        wire::write_value(w, out, &S_NORMALIZE_CLIENT_SYNC_EXIT_CODE_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_CLIENT_SYNC_FAILURE_STAGE_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_CLIENT_SYNC_FAILURE_STAGE_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeClientSyncFailureStage` over the binary wire.
#[napi(js_name = "normalizeClientSyncFailureStageWire")]
pub fn normalize_client_sync_failure_stage_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value =
            wire::read_value(r, &S_NORMALIZE_CLIENT_SYNC_FAILURE_STAGE_0)?;
        let out = &port::normalize_client_sync_failure_stage(value)?;
        wire::write_value(w, out, &S_NORMALIZE_CLIENT_SYNC_FAILURE_STAGE_OUT)?;
        Ok(())
    })
}

static S_CLASSIFY_CLIENT_SYNC_DETAIL_CODE_0: wire::Schema = wire::Schema::Dyn;
static S_CLASSIFY_CLIENT_SYNC_DETAIL_CODE_OUT: wire::Schema = wire::Schema::Dyn;

/// `classifyClientSyncDetailCode` over the binary wire.
#[napi(js_name = "classifyClientSyncDetailCodeWire")]
pub fn classify_client_sync_detail_code_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_CLASSIFY_CLIENT_SYNC_DETAIL_CODE_0)?;
        let out = &port::classify_client_sync_detail_code(value)?;
        wire::write_value(w, out, &S_CLASSIFY_CLIENT_SYNC_DETAIL_CODE_OUT)?;
        Ok(())
    })
}
