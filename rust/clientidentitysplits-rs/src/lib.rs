//! JS bindings for `rust/shims/clientIdentitySplits.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `clientIdentityGeneration`.
#[napi(js_name = "clientIdentityGeneration")]
pub fn client_identity_generation() -> napi::Result<String> {
    run(move || {
        let out = port::client_identity_generation()?;
        crate::js::to_json(&out)
    })
}

/// `clientIdentitySplits`.
#[napi(js_name = "clientIdentitySplits")]
pub fn client_identity_splits() -> napi::Result<String> {
    run(move || {
        let out = port::client_identity_splits()?;
        crate::js::to_json(&out)
    })
}

/// `isPreSplitEntry`.
#[napi(js_name = "isPreSplitEntry")]
pub fn is_pre_split_entry(entry: String) -> napi::Result<String> {
    run(move || {
        let entry = crate::js::from_json(&entry)?;
        let out = port::is_pre_split_entry(entry)?;
        crate::js::to_json(&out)
    })
}

/// `mergedClientIdFor`.
#[napi(js_name = "mergedClientIdFor")]
pub fn merged_client_id_for(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::merged_client_id_for(value)?;
        crate::js::to_json(&out)
    })
}

/// `seedSplitClients`.
#[napi(js_name = "seedSplitClients")]
pub fn seed_split_clients(clients_csv: String, options: String) -> napi::Result<String> {
    run(move || {
        let clients_csv = crate::js::from_json(&clients_csv)?;
        let options = crate::js::from_json(&options)?;
        let out = port::seed_split_clients(clients_csv, options)?;
        crate::js::to_json(&out)
    })
}

/// `splitClientIdFor`.
#[napi(js_name = "splitClientIdFor")]
pub fn split_client_id_for(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::split_client_id_for(value)?;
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

static S_CLIENT_IDENTITY_GENERATION_OUT: wire::Schema = wire::Schema::Dyn;

/// `clientIdentityGeneration` over the binary wire.
#[napi(js_name = "clientIdentityGenerationWire")]
pub fn client_identity_generation_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::client_identity_generation()?;
        wire::write_value(w, out, &S_CLIENT_IDENTITY_GENERATION_OUT)?;
        Ok(())
    })
}

static S_CLIENT_IDENTITY_SPLITS_OUT: wire::Schema = wire::Schema::Dyn;

/// `clientIdentitySplits` over the binary wire.
#[napi(js_name = "clientIdentitySplitsWire")]
pub fn client_identity_splits_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::client_identity_splits()?;
        wire::write_value(w, out, &S_CLIENT_IDENTITY_SPLITS_OUT)?;
        Ok(())
    })
}

static S_IS_PRE_SPLIT_ENTRY_0: wire::Schema = wire::Schema::Dyn;
static S_IS_PRE_SPLIT_ENTRY_OUT: wire::Schema = wire::Schema::Dyn;

/// `isPreSplitEntry` over the binary wire.
#[napi(js_name = "isPreSplitEntryWire")]
pub fn is_pre_split_entry_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let entry: serde_json::Value = wire::read_value(r, &S_IS_PRE_SPLIT_ENTRY_0)?;
        let out = &port::is_pre_split_entry(entry)?;
        wire::write_value(w, out, &S_IS_PRE_SPLIT_ENTRY_OUT)?;
        Ok(())
    })
}

static S_MERGED_CLIENT_ID_FOR_0: wire::Schema = wire::Schema::Dyn;
static S_MERGED_CLIENT_ID_FOR_OUT: wire::Schema = wire::Schema::Dyn;

/// `mergedClientIdFor` over the binary wire.
#[napi(js_name = "mergedClientIdForWire")]
pub fn merged_client_id_for_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_MERGED_CLIENT_ID_FOR_0)?;
        let out = &port::merged_client_id_for(value)?;
        wire::write_value(w, out, &S_MERGED_CLIENT_ID_FOR_OUT)?;
        Ok(())
    })
}

static S_SEED_SPLIT_CLIENTS_0: wire::Schema = wire::Schema::Dyn;
static S_SEED_SPLIT_CLIENTS_1: wire::Schema = wire::Schema::Dyn;
static S_SEED_SPLIT_CLIENTS_OUT: wire::Schema = wire::Schema::Dyn;

/// `seedSplitClients` over the binary wire.
#[napi(js_name = "seedSplitClientsWire")]
pub fn seed_split_clients_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let clients_csv: serde_json::Value = wire::read_value(r, &S_SEED_SPLIT_CLIENTS_0)?;
        let options: serde_json::Value = wire::read_value(r, &S_SEED_SPLIT_CLIENTS_1)?;
        let out = &port::seed_split_clients(clients_csv, options)?;
        wire::write_value(w, out, &S_SEED_SPLIT_CLIENTS_OUT)?;
        Ok(())
    })
}

static S_SPLIT_CLIENT_ID_FOR_0: wire::Schema = wire::Schema::Dyn;
static S_SPLIT_CLIENT_ID_FOR_OUT: wire::Schema = wire::Schema::Dyn;

/// `splitClientIdFor` over the binary wire.
#[napi(js_name = "splitClientIdForWire")]
pub fn split_client_id_for_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_SPLIT_CLIENT_ID_FOR_0)?;
        let out = &port::split_client_id_for(value)?;
        wire::write_value(w, out, &S_SPLIT_CLIENT_ID_FOR_OUT)?;
        Ok(())
    })
}
