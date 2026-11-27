//! JS bindings for `rust/shims/selfSyncCore.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `clampTimerDelayMs`.
#[napi(js_name = "clampTimerDelayMs")]
pub fn clamp_timer_delay_ms(value: String, fallback_ms: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let fallback_ms = crate::js::from_json(&fallback_ms)?;
        let out = port::clamp_timer_delay_ms(value, fallback_ms)?;
        crate::js::to_json(&out)
    })
}

/// `selfSyncSelected`.
#[napi(js_name = "selfSyncSelected")]
pub fn self_sync_selected(selection: String, kind: String) -> napi::Result<String> {
    run(move || {
        let selection = crate::js::from_json(&selection)?;
        let kind = crate::js::from_json(&kind)?;
        let out = port::self_sync_selected(selection, kind)?;
        crate::js::to_json(&out)
    })
}

/// `mergeSelfSyncSelection`.
#[napi(js_name = "mergeSelfSyncSelection")]
pub fn merge_self_sync_selection(left: String, right: String) -> napi::Result<String> {
    run(move || {
        let left = crate::js::from_json(&left)?;
        let right = crate::js::from_json(&right)?;
        let out = port::merge_self_sync_selection(left, right)?;
        crate::js::to_json(&out)
    })
}

/// `maxTimerDelayMs`.
#[napi(js_name = "maxTimerDelayMs")]
pub fn max_timer_delay_ms() -> napi::Result<String> {
    run(move || {
        let out = port::max_timer_delay_ms()?;
        crate::js::to_json(&out)
    })
}

/// `syncMinIntervalMs`.
#[napi(js_name = "syncMinIntervalMs")]
pub fn sync_min_interval_ms() -> napi::Result<String> {
    run(move || {
        let out = port::sync_min_interval_ms()?;
        crate::js::to_json(&out)
    })
}

/// `syncSourceEventMinIntervalMs`.
#[napi(js_name = "syncSourceEventMinIntervalMs")]
pub fn sync_source_event_min_interval_ms() -> napi::Result<String> {
    run(move || {
        let out = port::sync_source_event_min_interval_ms()?;
        crate::js::to_json(&out)
    })
}

/// `selfSyncKinds`.
#[napi(js_name = "selfSyncKinds")]
pub fn self_sync_kinds() -> napi::Result<String> {
    run(move || {
        let out = port::self_sync_kinds()?;
        crate::js::to_json(&out)
    })
}

/// `selfSyncFailureCodes`.
#[napi(js_name = "selfSyncFailureCodes")]
pub fn self_sync_failure_codes() -> napi::Result<String> {
    run(move || {
        let out = port::self_sync_failure_codes()?;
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

static S_CLAMP_TIMER_DELAY_MS_0: wire::Schema = wire::Schema::Dyn;
static S_CLAMP_TIMER_DELAY_MS_1: wire::Schema = wire::Schema::Dyn;
static S_CLAMP_TIMER_DELAY_MS_OUT: wire::Schema = wire::Schema::Dyn;

/// `clampTimerDelayMs` over the binary wire.
#[napi(js_name = "clampTimerDelayMsWire")]
pub fn clamp_timer_delay_ms_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_CLAMP_TIMER_DELAY_MS_0)?;
        let fallback_ms: serde_json::Value = wire::read_value(r, &S_CLAMP_TIMER_DELAY_MS_1)?;
        let out = &port::clamp_timer_delay_ms(value, fallback_ms)?;
        wire::write_value(w, out, &S_CLAMP_TIMER_DELAY_MS_OUT)?;
        Ok(())
    })
}

static S_SELF_SYNC_SELECTED_0: wire::Schema = wire::Schema::Dyn;
static S_SELF_SYNC_SELECTED_1: wire::Schema = wire::Schema::Dyn;
static S_SELF_SYNC_SELECTED_OUT: wire::Schema = wire::Schema::Dyn;

/// `selfSyncSelected` over the binary wire.
#[napi(js_name = "selfSyncSelectedWire")]
pub fn self_sync_selected_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let selection: serde_json::Value = wire::read_value(r, &S_SELF_SYNC_SELECTED_0)?;
        let kind: serde_json::Value = wire::read_value(r, &S_SELF_SYNC_SELECTED_1)?;
        let out = &port::self_sync_selected(selection, kind)?;
        wire::write_value(w, out, &S_SELF_SYNC_SELECTED_OUT)?;
        Ok(())
    })
}

static S_MERGE_SELF_SYNC_SELECTION_0: wire::Schema = wire::Schema::Dyn;
static S_MERGE_SELF_SYNC_SELECTION_1: wire::Schema = wire::Schema::Dyn;
static S_MERGE_SELF_SYNC_SELECTION_OUT: wire::Schema = wire::Schema::Dyn;

/// `mergeSelfSyncSelection` over the binary wire.
#[napi(js_name = "mergeSelfSyncSelectionWire")]
pub fn merge_self_sync_selection_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let left: serde_json::Value = wire::read_value(r, &S_MERGE_SELF_SYNC_SELECTION_0)?;
        let right: serde_json::Value = wire::read_value(r, &S_MERGE_SELF_SYNC_SELECTION_1)?;
        let out = &port::merge_self_sync_selection(left, right)?;
        wire::write_value(w, out, &S_MERGE_SELF_SYNC_SELECTION_OUT)?;
        Ok(())
    })
}

static S_MAX_TIMER_DELAY_MS_OUT: wire::Schema = wire::Schema::Dyn;

/// `maxTimerDelayMs` over the binary wire.
#[napi(js_name = "maxTimerDelayMsWire")]
pub fn max_timer_delay_ms_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::max_timer_delay_ms()?;
        wire::write_value(w, out, &S_MAX_TIMER_DELAY_MS_OUT)?;
        Ok(())
    })
}

static S_SYNC_MIN_INTERVAL_MS_OUT: wire::Schema = wire::Schema::Dyn;

/// `syncMinIntervalMs` over the binary wire.
#[napi(js_name = "syncMinIntervalMsWire")]
pub fn sync_min_interval_ms_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::sync_min_interval_ms()?;
        wire::write_value(w, out, &S_SYNC_MIN_INTERVAL_MS_OUT)?;
        Ok(())
    })
}

static S_SYNC_SOURCE_EVENT_MIN_INTERVAL_MS_OUT: wire::Schema = wire::Schema::Dyn;

/// `syncSourceEventMinIntervalMs` over the binary wire.
#[napi(js_name = "syncSourceEventMinIntervalMsWire")]
pub fn sync_source_event_min_interval_ms_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::sync_source_event_min_interval_ms()?;
        wire::write_value(w, out, &S_SYNC_SOURCE_EVENT_MIN_INTERVAL_MS_OUT)?;
        Ok(())
    })
}

static S_SELF_SYNC_KINDS_OUT: wire::Schema = wire::Schema::Dyn;

/// `selfSyncKinds` over the binary wire.
#[napi(js_name = "selfSyncKindsWire")]
pub fn self_sync_kinds_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::self_sync_kinds()?;
        wire::write_value(w, out, &S_SELF_SYNC_KINDS_OUT)?;
        Ok(())
    })
}

static S_SELF_SYNC_FAILURE_CODES_OUT: wire::Schema = wire::Schema::Dyn;

/// `selfSyncFailureCodes` over the binary wire.
#[napi(js_name = "selfSyncFailureCodesWire")]
pub fn self_sync_failure_codes_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::self_sync_failure_codes()?;
        wire::write_value(w, out, &S_SELF_SYNC_FAILURE_CODES_OUT)?;
        Ok(())
    })
}
