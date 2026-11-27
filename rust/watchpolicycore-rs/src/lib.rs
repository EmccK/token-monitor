//! JS bindings for `rust/shims/watchPolicyCore.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `watchPollingEnvOverride`.
#[napi(js_name = "watchPollingEnvOverride")]
pub fn watch_polling_env_override(env: String) -> napi::Result<String> {
    run(move || {
        let env = crate::js::from_json(&env)?;
        let out = port::watch_polling_env_override(env)?;
        crate::js::to_json(&out)
    })
}

/// `watchPollingForbidden`.
#[napi(js_name = "watchPollingForbidden")]
pub fn watch_polling_forbidden(env: String) -> napi::Result<String> {
    run(move || {
        let env = crate::js::from_json(&env)?;
        let out = port::watch_polling_forbidden(env)?;
        crate::js::to_json(&out)
    })
}

/// `resolveWatchUsePolling`.
#[napi(js_name = "resolveWatchUsePolling")]
pub fn resolve_watch_use_polling(preferred: String, env: String) -> napi::Result<String> {
    run(move || {
        let preferred = crate::js::from_json(&preferred)?;
        let env = crate::js::from_json(&env)?;
        let out = port::resolve_watch_use_polling(preferred, env)?;
        crate::js::to_json(&out)
    })
}

/// `chokidarPollingEnv`.
#[napi(js_name = "chokidarPollingEnv")]
pub fn chokidar_polling_env(env: String) -> napi::Result<String> {
    run(move || {
        let env = crate::js::from_json(&env)?;
        let out = port::chokidar_polling_env(env)?;
        crate::js::to_json(&out)
    })
}

/// `isSelfWatchSqliteSidecarEvent`.
#[napi(js_name = "isSelfWatchSqliteSidecarEvent")]
pub fn is_self_watch_sqlite_sidecar_event(
    file_path: String,
    roots_by_client: String,
) -> napi::Result<String> {
    run(move || {
        let file_path = crate::js::from_json(&file_path)?;
        let roots_by_client = crate::js::from_json(&roots_by_client)?;
        let out = port::is_self_watch_sqlite_sidecar_event(file_path, roots_by_client)?;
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

static S_WATCH_POLLING_ENV_OVERRIDE_0: wire::Schema = wire::Schema::Dyn;
static S_WATCH_POLLING_ENV_OVERRIDE_OUT: wire::Schema = wire::Schema::Dyn;

/// `watchPollingEnvOverride` over the binary wire.
#[napi(js_name = "watchPollingEnvOverrideWire")]
pub fn watch_polling_env_override_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let env: serde_json::Value = wire::read_value(r, &S_WATCH_POLLING_ENV_OVERRIDE_0)?;
        let out = &port::watch_polling_env_override(env)?;
        wire::write_value(w, out, &S_WATCH_POLLING_ENV_OVERRIDE_OUT)?;
        Ok(())
    })
}

static S_WATCH_POLLING_FORBIDDEN_0: wire::Schema = wire::Schema::Dyn;
static S_WATCH_POLLING_FORBIDDEN_OUT: wire::Schema = wire::Schema::Dyn;

/// `watchPollingForbidden` over the binary wire.
#[napi(js_name = "watchPollingForbiddenWire")]
pub fn watch_polling_forbidden_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let env: serde_json::Value = wire::read_value(r, &S_WATCH_POLLING_FORBIDDEN_0)?;
        let out = &port::watch_polling_forbidden(env)?;
        wire::write_value(w, out, &S_WATCH_POLLING_FORBIDDEN_OUT)?;
        Ok(())
    })
}

static S_RESOLVE_WATCH_USE_POLLING_0: wire::Schema = wire::Schema::Dyn;
static S_RESOLVE_WATCH_USE_POLLING_1: wire::Schema = wire::Schema::Dyn;
static S_RESOLVE_WATCH_USE_POLLING_OUT: wire::Schema = wire::Schema::Dyn;

/// `resolveWatchUsePolling` over the binary wire.
#[napi(js_name = "resolveWatchUsePollingWire")]
pub fn resolve_watch_use_polling_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let preferred: serde_json::Value = wire::read_value(r, &S_RESOLVE_WATCH_USE_POLLING_0)?;
        let env: serde_json::Value = wire::read_value(r, &S_RESOLVE_WATCH_USE_POLLING_1)?;
        let out = &port::resolve_watch_use_polling(preferred, env)?;
        wire::write_value(w, out, &S_RESOLVE_WATCH_USE_POLLING_OUT)?;
        Ok(())
    })
}

static S_CHOKIDAR_POLLING_ENV_0: wire::Schema = wire::Schema::Dyn;
static S_CHOKIDAR_POLLING_ENV_OUT: wire::Schema = wire::Schema::Dyn;

/// `chokidarPollingEnv` over the binary wire.
#[napi(js_name = "chokidarPollingEnvWire")]
pub fn chokidar_polling_env_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let env: serde_json::Value = wire::read_value(r, &S_CHOKIDAR_POLLING_ENV_0)?;
        let out = &port::chokidar_polling_env(env)?;
        wire::write_value(w, out, &S_CHOKIDAR_POLLING_ENV_OUT)?;
        Ok(())
    })
}

static S_IS_SELF_WATCH_SQLITE_SIDECAR_EVENT_0: wire::Schema = wire::Schema::Dyn;
static S_IS_SELF_WATCH_SQLITE_SIDECAR_EVENT_1: wire::Schema = wire::Schema::Dyn;
static S_IS_SELF_WATCH_SQLITE_SIDECAR_EVENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `isSelfWatchSqliteSidecarEvent` over the binary wire.
#[napi(js_name = "isSelfWatchSqliteSidecarEventWire")]
pub fn is_self_watch_sqlite_sidecar_event_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let file_path: serde_json::Value =
            wire::read_value(r, &S_IS_SELF_WATCH_SQLITE_SIDECAR_EVENT_0)?;
        let roots_by_client: serde_json::Value =
            wire::read_value(r, &S_IS_SELF_WATCH_SQLITE_SIDECAR_EVENT_1)?;
        let out = &port::is_self_watch_sqlite_sidecar_event(file_path, roots_by_client)?;
        wire::write_value(w, out, &S_IS_SELF_WATCH_SQLITE_SIDECAR_EVENT_OUT)?;
        Ok(())
    })
}
