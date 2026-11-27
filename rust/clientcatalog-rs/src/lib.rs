//! JS bindings for `rust/shims/clientCatalog.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `clientCatalog`.
#[napi(js_name = "clientCatalog")]
pub fn client_catalog() -> napi::Result<String> {
    run(move || {
        let out = port::client_catalog()?;
        crate::js::to_json(&out)
    })
}

/// `nonCatalogClientLabels`.
#[napi(js_name = "nonCatalogClientLabels")]
pub fn non_catalog_client_labels() -> napi::Result<String> {
    run(move || {
        let out = port::non_catalog_client_labels()?;
        crate::js::to_json(&out)
    })
}

/// `clientIds`.
#[napi(js_name = "clientIds")]
pub fn client_ids() -> napi::Result<String> {
    run(move || {
        let out = port::client_ids()?;
        crate::js::to_json(&out)
    })
}

/// `defaultClientIds`.
#[napi(js_name = "defaultClientIds")]
pub fn default_client_ids() -> napi::Result<String> {
    run(move || {
        let out = port::default_client_ids()?;
        crate::js::to_json(&out)
    })
}

/// `forkOnlyClientIds`.
#[napi(js_name = "forkOnlyClientIds")]
pub fn fork_only_client_ids() -> napi::Result<String> {
    run(move || {
        let out = port::fork_only_client_ids()?;
        crate::js::to_json(&out)
    })
}

/// `clientLabels`.
#[napi(js_name = "clientLabels")]
pub fn client_labels() -> napi::Result<String> {
    run(move || {
        let out = port::client_labels()?;
        crate::js::to_json(&out)
    })
}

/// `knownClientList`.
#[napi(js_name = "knownClientList")]
pub fn known_client_list() -> napi::Result<String> {
    run(move || {
        let out = port::known_client_list()?;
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

static S_CLIENT_CATALOG_OUT: wire::Schema = wire::Schema::Dyn;

/// `clientCatalog` over the binary wire.
#[napi(js_name = "clientCatalogWire")]
pub fn client_catalog_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::client_catalog()?;
        wire::write_value(w, out, &S_CLIENT_CATALOG_OUT)?;
        Ok(())
    })
}

static S_NON_CATALOG_CLIENT_LABELS_OUT: wire::Schema = wire::Schema::Dyn;

/// `nonCatalogClientLabels` over the binary wire.
#[napi(js_name = "nonCatalogClientLabelsWire")]
pub fn non_catalog_client_labels_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::non_catalog_client_labels()?;
        wire::write_value(w, out, &S_NON_CATALOG_CLIENT_LABELS_OUT)?;
        Ok(())
    })
}

static S_CLIENT_IDS_OUT: wire::Schema = wire::Schema::Dyn;

/// `clientIds` over the binary wire.
#[napi(js_name = "clientIdsWire")]
pub fn client_ids_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::client_ids()?;
        wire::write_value(w, out, &S_CLIENT_IDS_OUT)?;
        Ok(())
    })
}

static S_DEFAULT_CLIENT_IDS_OUT: wire::Schema = wire::Schema::Dyn;

/// `defaultClientIds` over the binary wire.
#[napi(js_name = "defaultClientIdsWire")]
pub fn default_client_ids_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::default_client_ids()?;
        wire::write_value(w, out, &S_DEFAULT_CLIENT_IDS_OUT)?;
        Ok(())
    })
}

static S_FORK_ONLY_CLIENT_IDS_OUT: wire::Schema = wire::Schema::Dyn;

/// `forkOnlyClientIds` over the binary wire.
#[napi(js_name = "forkOnlyClientIdsWire")]
pub fn fork_only_client_ids_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::fork_only_client_ids()?;
        wire::write_value(w, out, &S_FORK_ONLY_CLIENT_IDS_OUT)?;
        Ok(())
    })
}

static S_CLIENT_LABELS_OUT: wire::Schema = wire::Schema::Dyn;

/// `clientLabels` over the binary wire.
#[napi(js_name = "clientLabelsWire")]
pub fn client_labels_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::client_labels()?;
        wire::write_value(w, out, &S_CLIENT_LABELS_OUT)?;
        Ok(())
    })
}

static S_KNOWN_CLIENT_LIST_OUT: wire::Schema = wire::Schema::Dyn;

/// `knownClientList` over the binary wire.
#[napi(js_name = "knownClientListWire")]
pub fn known_client_list_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::known_client_list()?;
        wire::write_value(w, out, &S_KNOWN_CLIENT_LIST_OUT)?;
        Ok(())
    })
}
