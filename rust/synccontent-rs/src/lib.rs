//! JS bindings for `rust/shims/syncContent.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `sharedSyncKinds`.
#[napi(js_name = "sharedSyncKinds")]
pub fn shared_sync_kinds() -> napi::Result<String> {
    run(move || {
        let out = port::shared_sync_kinds()?;
        crate::js::to_json(&out)
    })
}

/// `normalizeSharedSyncValue`.
#[napi(js_name = "normalizeSharedSyncValue")]
pub fn normalize_shared_sync_value(kind: String, value: String) -> napi::Result<String> {
    run(move || {
        let kind = crate::js::from_json(&kind)?;
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_shared_sync_value(kind, value)?;
        crate::js::to_json(&out)
    })
}

/// `emptySharedSyncDocument`.
#[napi(js_name = "emptySharedSyncDocument")]
pub fn empty_shared_sync_document() -> napi::Result<String> {
    run(move || {
        let out = port::empty_shared_sync_document()?;
        crate::js::to_json(&out)
    })
}

/// `nextSharedSyncDocument`.
#[napi(js_name = "nextSharedSyncDocument")]
pub fn next_shared_sync_document(
    kind: String,
    stored: String,
    payload: String,
) -> napi::Result<String> {
    run(move || {
        let kind = crate::js::from_json(&kind)?;
        let stored = crate::js::from_json(&stored)?;
        let payload = crate::js::from_json(&payload)?;
        let out = port::next_shared_sync_document(kind, stored, payload)?;
        crate::js::to_json(&out)
    })
}

/// `syncContentCapability`.
#[napi(js_name = "syncContentCapability")]
pub fn sync_content_capability(enabled: String) -> napi::Result<String> {
    run(move || {
        let enabled = crate::js::from_json(&enabled)?;
        let out = port::sync_content_capability(enabled)?;
        crate::js::to_json(&out)
    })
}

/// `syncSessionTitlesEnabled`.
#[napi(js_name = "syncSessionTitlesEnabled")]
pub fn sync_session_titles_enabled(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::sync_session_titles_enabled(value)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeTitlePolicy`.
#[napi(js_name = "normalizeTitlePolicy")]
pub fn normalize_title_policy(policy: String) -> napi::Result<String> {
    run(move || {
        let policy = crate::js::from_json(&policy)?;
        let out = port::normalize_title_policy(policy)?;
        crate::js::to_json(&out)
    })
}

/// `nextTitlePolicy`.
#[napi(js_name = "nextTitlePolicy")]
pub fn next_title_policy(policy: String, enabled: String) -> napi::Result<String> {
    run(move || {
        let policy = crate::js::from_json(&policy)?;
        let enabled = crate::js::from_json(&enabled)?;
        let out = port::next_title_policy(policy, enabled)?;
        crate::js::to_json(&out)
    })
}

/// `acceptsSessionTitles`.
#[napi(js_name = "acceptsSessionTitles")]
pub fn accepts_session_titles(
    server_enabled: String,
    policy: String,
    generation: String,
) -> napi::Result<String> {
    run(move || {
        let server_enabled = crate::js::from_json(&server_enabled)?;
        let policy = crate::js::from_json(&policy)?;
        let generation = crate::js::from_json(&generation)?;
        let out = port::accepts_session_titles(server_enabled, policy, generation)?;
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

static S_SHARED_SYNC_KINDS_OUT: wire::Schema = wire::Schema::Dyn;

/// `sharedSyncKinds` over the binary wire.
#[napi(js_name = "sharedSyncKindsWire")]
pub fn shared_sync_kinds_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::shared_sync_kinds()?;
        wire::write_value(w, out, &S_SHARED_SYNC_KINDS_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_SHARED_SYNC_VALUE_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_SHARED_SYNC_VALUE_1: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_SHARED_SYNC_VALUE_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeSharedSyncValue` over the binary wire.
#[napi(js_name = "normalizeSharedSyncValueWire")]
pub fn normalize_shared_sync_value_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let kind: serde_json::Value = wire::read_value(r, &S_NORMALIZE_SHARED_SYNC_VALUE_0)?;
        let value: serde_json::Value = wire::read_value(r, &S_NORMALIZE_SHARED_SYNC_VALUE_1)?;
        let out = &port::normalize_shared_sync_value(kind, value)?;
        wire::write_value(w, out, &S_NORMALIZE_SHARED_SYNC_VALUE_OUT)?;
        Ok(())
    })
}

static S_EMPTY_SHARED_SYNC_DOCUMENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `emptySharedSyncDocument` over the binary wire.
#[napi(js_name = "emptySharedSyncDocumentWire")]
pub fn empty_shared_sync_document_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::empty_shared_sync_document()?;
        wire::write_value(w, out, &S_EMPTY_SHARED_SYNC_DOCUMENT_OUT)?;
        Ok(())
    })
}

static S_NEXT_SHARED_SYNC_DOCUMENT_0: wire::Schema = wire::Schema::Dyn;
static S_NEXT_SHARED_SYNC_DOCUMENT_1: wire::Schema = wire::Schema::Dyn;
static S_NEXT_SHARED_SYNC_DOCUMENT_2: wire::Schema = wire::Schema::Dyn;
static S_NEXT_SHARED_SYNC_DOCUMENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `nextSharedSyncDocument` over the binary wire.
#[napi(js_name = "nextSharedSyncDocumentWire")]
pub fn next_shared_sync_document_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let kind: serde_json::Value = wire::read_value(r, &S_NEXT_SHARED_SYNC_DOCUMENT_0)?;
        let stored: serde_json::Value = wire::read_value(r, &S_NEXT_SHARED_SYNC_DOCUMENT_1)?;
        let payload: serde_json::Value = wire::read_value(r, &S_NEXT_SHARED_SYNC_DOCUMENT_2)?;
        let out = &port::next_shared_sync_document(kind, stored, payload)?;
        wire::write_value(w, out, &S_NEXT_SHARED_SYNC_DOCUMENT_OUT)?;
        Ok(())
    })
}

static S_SYNC_CONTENT_CAPABILITY_0: wire::Schema = wire::Schema::Dyn;
static S_SYNC_CONTENT_CAPABILITY_OUT: wire::Schema = wire::Schema::Dyn;

/// `syncContentCapability` over the binary wire.
#[napi(js_name = "syncContentCapabilityWire")]
pub fn sync_content_capability_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let enabled: serde_json::Value = wire::read_value(r, &S_SYNC_CONTENT_CAPABILITY_0)?;
        let out = &port::sync_content_capability(enabled)?;
        wire::write_value(w, out, &S_SYNC_CONTENT_CAPABILITY_OUT)?;
        Ok(())
    })
}

static S_SYNC_SESSION_TITLES_ENABLED_0: wire::Schema = wire::Schema::Dyn;
static S_SYNC_SESSION_TITLES_ENABLED_OUT: wire::Schema = wire::Schema::Dyn;

/// `syncSessionTitlesEnabled` over the binary wire.
#[napi(js_name = "syncSessionTitlesEnabledWire")]
pub fn sync_session_titles_enabled_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_SYNC_SESSION_TITLES_ENABLED_0)?;
        let out = &port::sync_session_titles_enabled(value)?;
        wire::write_value(w, out, &S_SYNC_SESSION_TITLES_ENABLED_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_TITLE_POLICY_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_TITLE_POLICY_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeTitlePolicy` over the binary wire.
#[napi(js_name = "normalizeTitlePolicyWire")]
pub fn normalize_title_policy_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let policy: serde_json::Value = wire::read_value(r, &S_NORMALIZE_TITLE_POLICY_0)?;
        let out = &port::normalize_title_policy(policy)?;
        wire::write_value(w, out, &S_NORMALIZE_TITLE_POLICY_OUT)?;
        Ok(())
    })
}

static S_NEXT_TITLE_POLICY_0: wire::Schema = wire::Schema::Dyn;
static S_NEXT_TITLE_POLICY_1: wire::Schema = wire::Schema::Dyn;
static S_NEXT_TITLE_POLICY_OUT: wire::Schema = wire::Schema::Dyn;

/// `nextTitlePolicy` over the binary wire.
#[napi(js_name = "nextTitlePolicyWire")]
pub fn next_title_policy_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let policy: serde_json::Value = wire::read_value(r, &S_NEXT_TITLE_POLICY_0)?;
        let enabled: serde_json::Value = wire::read_value(r, &S_NEXT_TITLE_POLICY_1)?;
        let out = &port::next_title_policy(policy, enabled)?;
        wire::write_value(w, out, &S_NEXT_TITLE_POLICY_OUT)?;
        Ok(())
    })
}

static S_ACCEPTS_SESSION_TITLES_0: wire::Schema = wire::Schema::Dyn;
static S_ACCEPTS_SESSION_TITLES_1: wire::Schema = wire::Schema::Dyn;
static S_ACCEPTS_SESSION_TITLES_2: wire::Schema = wire::Schema::Dyn;
static S_ACCEPTS_SESSION_TITLES_OUT: wire::Schema = wire::Schema::Dyn;

/// `acceptsSessionTitles` over the binary wire.
#[napi(js_name = "acceptsSessionTitlesWire")]
pub fn accepts_session_titles_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let server_enabled: serde_json::Value = wire::read_value(r, &S_ACCEPTS_SESSION_TITLES_0)?;
        let policy: serde_json::Value = wire::read_value(r, &S_ACCEPTS_SESSION_TITLES_1)?;
        let generation: serde_json::Value = wire::read_value(r, &S_ACCEPTS_SESSION_TITLES_2)?;
        let out = &port::accepts_session_titles(server_enabled, policy, generation)?;
        wire::write_value(w, out, &S_ACCEPTS_SESSION_TITLES_OUT)?;
        Ok(())
    })
}
