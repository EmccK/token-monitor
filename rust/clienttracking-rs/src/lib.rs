//! JS bindings for `rust/shims/clientTracking.js`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

pub mod js;

#[allow(dead_code)]
#[path = "../../clientcatalog-rs/src/port.rs"]
pub mod clientcatalog_port;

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

/// `defaultClients`.
#[napi(js_name = "defaultClients")]
pub fn default_clients() -> napi::Result<String> {
    run(move || {
        let out = port::default_clients()?;
        crate::js::to_json(&out)
    })
}

/// `knownClients`.
#[napi(js_name = "knownClients")]
pub fn known_clients() -> napi::Result<String> {
    run(move || {
        let out = port::known_clients()?;
        crate::js::to_json(&out)
    })
}

/// `legacyClientIdAliases`.
#[napi(js_name = "legacyClientIdAliases")]
pub fn legacy_client_id_aliases() -> napi::Result<String> {
    run(move || {
        let out = port::legacy_client_id_aliases()?;
        crate::js::to_json(&out)
    })
}

/// `normalizeTrackedClientId`.
#[napi(js_name = "normalizeTrackedClientId")]
pub fn normalize_tracked_client_id(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_tracked_client_id(value)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeClientsCsv`.
#[napi(js_name = "normalizeClientsCsv")]
pub fn normalize_clients_csv(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_clients_csv(value)?;
        crate::js::to_json(&out)
    })
}

/// `clientsCsvForSetting`.
#[napi(js_name = "clientsCsvForSetting")]
pub fn clients_csv_for_setting(value: String, fallback: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let fallback = crate::js::from_json(&fallback)?;
        let out = port::clients_csv_for_setting(value, fallback)?;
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

static S_DEFAULT_CLIENTS_OUT: wire::Schema = wire::Schema::Dyn;

/// `defaultClients` over the binary wire.
#[napi(js_name = "defaultClientsWire")]
pub fn default_clients_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::default_clients()?;
        wire::write_value(w, out, &S_DEFAULT_CLIENTS_OUT)?;
        Ok(())
    })
}

static S_KNOWN_CLIENTS_OUT: wire::Schema = wire::Schema::Dyn;

/// `knownClients` over the binary wire.
#[napi(js_name = "knownClientsWire")]
pub fn known_clients_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::known_clients()?;
        wire::write_value(w, out, &S_KNOWN_CLIENTS_OUT)?;
        Ok(())
    })
}

static S_LEGACY_CLIENT_ID_ALIASES_OUT: wire::Schema = wire::Schema::Dyn;

/// `legacyClientIdAliases` over the binary wire.
#[napi(js_name = "legacyClientIdAliasesWire")]
pub fn legacy_client_id_aliases_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::legacy_client_id_aliases()?;
        wire::write_value(w, out, &S_LEGACY_CLIENT_ID_ALIASES_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_TRACKED_CLIENT_ID_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_TRACKED_CLIENT_ID_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeTrackedClientId` over the binary wire.
#[napi(js_name = "normalizeTrackedClientIdWire")]
pub fn normalize_tracked_client_id_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_NORMALIZE_TRACKED_CLIENT_ID_0)?;
        let out = &port::normalize_tracked_client_id(value)?;
        wire::write_value(w, out, &S_NORMALIZE_TRACKED_CLIENT_ID_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_CLIENTS_CSV_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_CLIENTS_CSV_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeClientsCsv` over the binary wire.
#[napi(js_name = "normalizeClientsCsvWire")]
pub fn normalize_clients_csv_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_NORMALIZE_CLIENTS_CSV_0)?;
        let out = &port::normalize_clients_csv(value)?;
        wire::write_value(w, out, &S_NORMALIZE_CLIENTS_CSV_OUT)?;
        Ok(())
    })
}

static S_CLIENTS_CSV_FOR_SETTING_0: wire::Schema = wire::Schema::Dyn;
static S_CLIENTS_CSV_FOR_SETTING_1: wire::Schema = wire::Schema::Dyn;
static S_CLIENTS_CSV_FOR_SETTING_OUT: wire::Schema = wire::Schema::Dyn;

/// `clientsCsvForSetting` over the binary wire.
#[napi(js_name = "clientsCsvForSettingWire")]
pub fn clients_csv_for_setting_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_CLIENTS_CSV_FOR_SETTING_0)?;
        let fallback: serde_json::Value = wire::read_value(r, &S_CLIENTS_CSV_FOR_SETTING_1)?;
        let out = &port::clients_csv_for_setting(value, fallback)?;
        wire::write_value(w, out, &S_CLIENTS_CSV_FOR_SETTING_OUT)?;
        Ok(())
    })
}
