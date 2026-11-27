//! JS bindings for `rust/shims/collectorActivity.js`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

#[path = "../../history-rs/src/port.rs"]
pub mod history_port;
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

/// `clientActivityDaysFromHistory`.
#[napi(js_name = "clientActivityDaysFromHistory")]
pub fn client_activity_days_from_history(history: String) -> napi::Result<String> {
    run(move || {
        let history = crate::js::from_json(&history)?;
        let out = port::client_activity_days_from_history(history)?;
        crate::js::to_json(&out)
    })
}

/// `mergeClientActivityDays`.
#[napi(js_name = "mergeClientActivityDays")]
pub fn merge_client_activity_days(
    previous: String,
    history: String,
    today_period: String,
    today_key: String,
) -> napi::Result<String> {
    run(move || {
        let previous = crate::js::from_json(&previous)?;
        let history = crate::js::from_json(&history)?;
        let today_period = crate::js::from_json(&today_period)?;
        let today_key = crate::js::from_json(&today_key)?;
        let out = port::merge_client_activity_days(previous, history, today_period, today_key)?;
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

static S_CLIENT_ACTIVITY_DAYS_FROM_HISTORY_0: wire::Schema = wire::Schema::Dyn;
static S_CLIENT_ACTIVITY_DAYS_FROM_HISTORY_OUT: wire::Schema = wire::Schema::Dyn;

/// `clientActivityDaysFromHistory` over the binary wire.
#[napi(js_name = "clientActivityDaysFromHistoryWire")]
pub fn client_activity_days_from_history_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let history: serde_json::Value =
            wire::read_value(r, &S_CLIENT_ACTIVITY_DAYS_FROM_HISTORY_0)?;
        let out = &port::client_activity_days_from_history(history)?;
        wire::write_value(w, out, &S_CLIENT_ACTIVITY_DAYS_FROM_HISTORY_OUT)?;
        Ok(())
    })
}

static S_MERGE_CLIENT_ACTIVITY_DAYS_0: wire::Schema = wire::Schema::Dyn;
static S_MERGE_CLIENT_ACTIVITY_DAYS_1: wire::Schema = wire::Schema::Dyn;
static S_MERGE_CLIENT_ACTIVITY_DAYS_2: wire::Schema = wire::Schema::Dyn;
static S_MERGE_CLIENT_ACTIVITY_DAYS_3: wire::Schema = wire::Schema::Dyn;
static S_MERGE_CLIENT_ACTIVITY_DAYS_OUT: wire::Schema = wire::Schema::Dyn;

/// `mergeClientActivityDays` over the binary wire.
#[napi(js_name = "mergeClientActivityDaysWire")]
pub fn merge_client_activity_days_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let previous: serde_json::Value = wire::read_value(r, &S_MERGE_CLIENT_ACTIVITY_DAYS_0)?;
        let history: serde_json::Value = wire::read_value(r, &S_MERGE_CLIENT_ACTIVITY_DAYS_1)?;
        let today_period: serde_json::Value = wire::read_value(r, &S_MERGE_CLIENT_ACTIVITY_DAYS_2)?;
        let today_key: serde_json::Value = wire::read_value(r, &S_MERGE_CLIENT_ACTIVITY_DAYS_3)?;
        let out = &port::merge_client_activity_days(previous, history, today_period, today_key)?;
        wire::write_value(w, out, &S_MERGE_CLIENT_ACTIVITY_DAYS_OUT)?;
        Ok(())
    })
}
