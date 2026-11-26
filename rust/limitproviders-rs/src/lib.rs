//! JS bindings for `rust/shims/limitProviders.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `limitProviderForClient`.
#[napi(js_name = "limitProviderForClient")]
pub fn limit_provider_for_client(client: String) -> napi::Result<String> {
    run(move || {
        let client = crate::js::from_json(&client)?;
        let out = port::limit_provider_for_client(client)?;
        crate::js::to_json(&out)
    })
}

/// `limitProvidersForDetectedClients`.
#[napi(js_name = "limitProvidersForDetectedClients")]
pub fn limit_providers_for_detected_clients(client_health: String) -> napi::Result<String> {
    run(move || {
        let client_health = crate::js::from_json(&client_health)?;
        let out = port::limit_providers_for_detected_clients(client_health)?;
        crate::js::to_json(&out)
    })
}

/// `isPluginLimitModuleId`.
#[napi(js_name = "isPluginLimitModuleId")]
pub fn is_plugin_limit_module_id(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::is_plugin_limit_module_id(value)?;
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

static S_LIMIT_PROVIDER_FOR_CLIENT_0: wire::Schema = wire::Schema::Dyn;
static S_LIMIT_PROVIDER_FOR_CLIENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `limitProviderForClient` over the binary wire.
#[napi(js_name = "limitProviderForClientWire")]
pub fn limit_provider_for_client_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let client: Value = wire::read_value(r, &S_LIMIT_PROVIDER_FOR_CLIENT_0)?;
        let out = &port::limit_provider_for_client(client)?;
        wire::write_value(w, out, &S_LIMIT_PROVIDER_FOR_CLIENT_OUT)?;
        Ok(())
    })
}

static S_LIMIT_PROVIDERS_FOR_DETECTED_CLIENTS_OUT: wire::Schema = wire::Schema::Dyn;

/// `limitProvidersForDetectedClients` over the binary wire.
#[napi(js_name = "limitProvidersForDetectedClientsWire")]
pub fn limit_providers_for_detected_clients_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let client_health: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::limit_providers_for_detected_clients(client_health)?;
        wire::write_value(w, out, &S_LIMIT_PROVIDERS_FOR_DETECTED_CLIENTS_OUT)?;
        Ok(())
    })
}

static S_IS_PLUGIN_LIMIT_MODULE_ID_0: wire::Schema = wire::Schema::Dyn;
static S_IS_PLUGIN_LIMIT_MODULE_ID_OUT: wire::Schema = wire::Schema::Dyn;

/// `isPluginLimitModuleId` over the binary wire.
#[napi(js_name = "isPluginLimitModuleIdWire")]
pub fn is_plugin_limit_module_id_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_IS_PLUGIN_LIMIT_MODULE_ID_0)?;
        let out = &port::is_plugin_limit_module_id(value)?;
        wire::write_value(w, out, &S_IS_PLUGIN_LIMIT_MODULE_ID_OUT)?;
        Ok(())
    })
}
