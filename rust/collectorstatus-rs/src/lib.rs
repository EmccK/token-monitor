//! JS bindings for `rust/shims/collectorStatus.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `clientDataDirPresence`.
#[napi(js_name = "clientDataDirPresence")]
pub fn client_data_dir_presence(clients_csv: String, options: String) -> napi::Result<String> {
    run(move || {
        let clients_csv = crate::js::from_json(&clients_csv)?;
        let options = crate::js::from_json(&options)?;
        let out = port::client_data_dir_presence(clients_csv, options)?;
        crate::js::to_json(&out)
    })
}

/// `statusFromSignals`.
#[napi(js_name = "statusFromSignals")]
pub fn status_from_signals(
    clients: String,
    presence: String,
    usage_clients: String,
) -> napi::Result<String> {
    run(move || {
        let clients = crate::js::from_json(&clients)?;
        let presence = crate::js::from_json(&presence)?;
        let usage_clients = crate::js::from_json(&usage_clients)?;
        let out = port::status_from_signals(clients, presence, usage_clients)?;
        crate::js::to_json(&out)
    })
}

/// `deriveClientStatus`.
#[napi(js_name = "deriveClientStatus")]
pub fn derive_client_status(
    clients_csv: String,
    all_time_period: String,
    options: String,
) -> napi::Result<String> {
    run(move || {
        let clients_csv = crate::js::from_json(&clients_csv)?;
        let all_time_period = crate::js::from_json(&all_time_period)?;
        let options = crate::js::from_json(&options)?;
        let out = port::derive_client_status(clients_csv, all_time_period, options)?;
        crate::js::to_json(&out)
    })
}

/// `wslPeriodsForPreview`.
#[napi(js_name = "wslPeriodsForPreview")]
pub fn wsl_periods_for_preview(
    wsl_anchor: String,
    anchor_date_key: String,
    today_key: String,
) -> napi::Result<String> {
    run(move || {
        let wsl_anchor = crate::js::from_json(&wsl_anchor)?;
        let anchor_date_key = crate::js::from_json(&anchor_date_key)?;
        let today_key = crate::js::from_json(&today_key)?;
        let out = port::wsl_periods_for_preview(wsl_anchor, anchor_date_key, today_key)?;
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

static S_CLIENT_DATA_DIR_PRESENCE_0: wire::Schema = wire::Schema::Dyn;
static S_CLIENT_DATA_DIR_PRESENCE_1: wire::Schema = wire::Schema::Dyn;
static S_CLIENT_DATA_DIR_PRESENCE_OUT: wire::Schema = wire::Schema::Dyn;

/// `clientDataDirPresence` over the binary wire.
#[napi(js_name = "clientDataDirPresenceWire")]
pub fn client_data_dir_presence_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let clients_csv: serde_json::Value = wire::read_value(r, &S_CLIENT_DATA_DIR_PRESENCE_0)?;
        let options: serde_json::Value = wire::read_value(r, &S_CLIENT_DATA_DIR_PRESENCE_1)?;
        let out = &port::client_data_dir_presence(clients_csv, options)?;
        wire::write_value(w, out, &S_CLIENT_DATA_DIR_PRESENCE_OUT)?;
        Ok(())
    })
}

static S_STATUS_FROM_SIGNALS_0: wire::Schema = wire::Schema::Dyn;
static S_STATUS_FROM_SIGNALS_1: wire::Schema = wire::Schema::Dyn;
static S_STATUS_FROM_SIGNALS_2: wire::Schema = wire::Schema::Dyn;
static S_STATUS_FROM_SIGNALS_OUT: wire::Schema = wire::Schema::Dyn;

/// `statusFromSignals` over the binary wire.
#[napi(js_name = "statusFromSignalsWire")]
pub fn status_from_signals_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let clients: serde_json::Value = wire::read_value(r, &S_STATUS_FROM_SIGNALS_0)?;
        let presence: serde_json::Value = wire::read_value(r, &S_STATUS_FROM_SIGNALS_1)?;
        let usage_clients: serde_json::Value = wire::read_value(r, &S_STATUS_FROM_SIGNALS_2)?;
        let out = &port::status_from_signals(clients, presence, usage_clients)?;
        wire::write_value(w, out, &S_STATUS_FROM_SIGNALS_OUT)?;
        Ok(())
    })
}

static S_DERIVE_CLIENT_STATUS_0: wire::Schema = wire::Schema::Dyn;
static S_DERIVE_CLIENT_STATUS_1: wire::Schema = wire::Schema::Dyn;
static S_DERIVE_CLIENT_STATUS_2: wire::Schema = wire::Schema::Dyn;
static S_DERIVE_CLIENT_STATUS_OUT: wire::Schema = wire::Schema::Dyn;

/// `deriveClientStatus` over the binary wire.
#[napi(js_name = "deriveClientStatusWire")]
pub fn derive_client_status_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let clients_csv: serde_json::Value = wire::read_value(r, &S_DERIVE_CLIENT_STATUS_0)?;
        let all_time_period: serde_json::Value = wire::read_value(r, &S_DERIVE_CLIENT_STATUS_1)?;
        let options: serde_json::Value = wire::read_value(r, &S_DERIVE_CLIENT_STATUS_2)?;
        let out = &port::derive_client_status(clients_csv, all_time_period, options)?;
        wire::write_value(w, out, &S_DERIVE_CLIENT_STATUS_OUT)?;
        Ok(())
    })
}

static S_WSL_PERIODS_FOR_PREVIEW_0: wire::Schema = wire::Schema::Dyn;
static S_WSL_PERIODS_FOR_PREVIEW_1: wire::Schema = wire::Schema::Dyn;
static S_WSL_PERIODS_FOR_PREVIEW_2: wire::Schema = wire::Schema::Dyn;
static S_WSL_PERIODS_FOR_PREVIEW_OUT: wire::Schema = wire::Schema::Dyn;

/// `wslPeriodsForPreview` over the binary wire.
#[napi(js_name = "wslPeriodsForPreviewWire")]
pub fn wsl_periods_for_preview_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let wsl_anchor: serde_json::Value = wire::read_value(r, &S_WSL_PERIODS_FOR_PREVIEW_0)?;
        let anchor_date_key: serde_json::Value = wire::read_value(r, &S_WSL_PERIODS_FOR_PREVIEW_1)?;
        let today_key: serde_json::Value = wire::read_value(r, &S_WSL_PERIODS_FOR_PREVIEW_2)?;
        let out = &port::wsl_periods_for_preview(wsl_anchor, anchor_date_key, today_key)?;
        wire::write_value(w, out, &S_WSL_PERIODS_FOR_PREVIEW_OUT)?;
        Ok(())
    })
}
