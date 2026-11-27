//! JS bindings for `rust/shims/collectorCore.js`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

pub mod js;

#[allow(dead_code)]
#[path = "../../tokscaleclientmapping-rs/src/port.rs"]
pub mod tokscaleclientmapping_port;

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

/// `tokscaleEnvWithBlanksDropped`.
#[napi(js_name = "tokscaleEnvWithBlanksDropped")]
pub fn tokscale_env_with_blanks_dropped(env: String, platform: String) -> napi::Result<String> {
    run(move || {
        let env = crate::js::from_json(&env)?;
        let platform = crate::js::from_json(&platform)?;
        let out = port::tokscale_env_with_blanks_dropped(env, platform)?;
        crate::js::to_json(&out)
    })
}

/// `tokscaleClientFilter`.
#[napi(js_name = "tokscaleClientFilter")]
pub fn tokscale_client_filter(clients: String) -> napi::Result<String> {
    run(move || {
        let clients = crate::js::from_json(&clients)?;
        let out = port::tokscale_client_filter(clients)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeHistoryIntervalMs`.
#[napi(js_name = "normalizeHistoryIntervalMs")]
pub fn normalize_history_interval_ms(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_history_interval_ms(value)?;
        crate::js::to_json(&out)
    })
}

/// `shouldIncludeHistory`.
#[napi(js_name = "shouldIncludeHistory")]
pub fn should_include_history(
    now_ms: String,
    last_history_at_ms: String,
    history_interval_ms: String,
    force: String,
    enabled: String,
) -> napi::Result<String> {
    run(move || {
        let now_ms = crate::js::from_json(&now_ms)?;
        let last_history_at_ms = crate::js::from_json(&last_history_at_ms)?;
        let history_interval_ms = crate::js::from_json(&history_interval_ms)?;
        let force = crate::js::from_json(&force)?;
        let enabled = crate::js::from_json(&enabled)?;
        let out = port::should_include_history(
            now_ms,
            last_history_at_ms,
            history_interval_ms,
            force,
            enabled,
        )?;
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

static S_TOKSCALE_ENV_WITH_BLANKS_DROPPED_0: wire::Schema = wire::Schema::Dyn;
static S_TOKSCALE_ENV_WITH_BLANKS_DROPPED_1: wire::Schema = wire::Schema::Dyn;
static S_TOKSCALE_ENV_WITH_BLANKS_DROPPED_OUT: wire::Schema = wire::Schema::Dyn;

/// `tokscaleEnvWithBlanksDropped` over the binary wire.
#[napi(js_name = "tokscaleEnvWithBlanksDroppedWire")]
pub fn tokscale_env_with_blanks_dropped_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let env: serde_json::Value = wire::read_value(r, &S_TOKSCALE_ENV_WITH_BLANKS_DROPPED_0)?;
        let platform: serde_json::Value =
            wire::read_value(r, &S_TOKSCALE_ENV_WITH_BLANKS_DROPPED_1)?;
        let out = &port::tokscale_env_with_blanks_dropped(env, platform)?;
        wire::write_value(w, out, &S_TOKSCALE_ENV_WITH_BLANKS_DROPPED_OUT)?;
        Ok(())
    })
}

static S_TOKSCALE_CLIENT_FILTER_0: wire::Schema = wire::Schema::Dyn;
static S_TOKSCALE_CLIENT_FILTER_OUT: wire::Schema = wire::Schema::Dyn;

/// `tokscaleClientFilter` over the binary wire.
#[napi(js_name = "tokscaleClientFilterWire")]
pub fn tokscale_client_filter_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let clients: serde_json::Value = wire::read_value(r, &S_TOKSCALE_CLIENT_FILTER_0)?;
        let out = &port::tokscale_client_filter(clients)?;
        wire::write_value(w, out, &S_TOKSCALE_CLIENT_FILTER_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_HISTORY_INTERVAL_MS_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_HISTORY_INTERVAL_MS_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeHistoryIntervalMs` over the binary wire.
#[napi(js_name = "normalizeHistoryIntervalMsWire")]
pub fn normalize_history_interval_ms_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_NORMALIZE_HISTORY_INTERVAL_MS_0)?;
        let out = &port::normalize_history_interval_ms(value)?;
        wire::write_value(w, out, &S_NORMALIZE_HISTORY_INTERVAL_MS_OUT)?;
        Ok(())
    })
}

static S_SHOULD_INCLUDE_HISTORY_0: wire::Schema = wire::Schema::Dyn;
static S_SHOULD_INCLUDE_HISTORY_1: wire::Schema = wire::Schema::Dyn;
static S_SHOULD_INCLUDE_HISTORY_2: wire::Schema = wire::Schema::Dyn;
static S_SHOULD_INCLUDE_HISTORY_3: wire::Schema = wire::Schema::Dyn;
static S_SHOULD_INCLUDE_HISTORY_4: wire::Schema = wire::Schema::Dyn;
static S_SHOULD_INCLUDE_HISTORY_OUT: wire::Schema = wire::Schema::Dyn;

/// `shouldIncludeHistory` over the binary wire.
#[napi(js_name = "shouldIncludeHistoryWire")]
pub fn should_include_history_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let now_ms: serde_json::Value = wire::read_value(r, &S_SHOULD_INCLUDE_HISTORY_0)?;
        let last_history_at_ms: serde_json::Value =
            wire::read_value(r, &S_SHOULD_INCLUDE_HISTORY_1)?;
        let history_interval_ms: serde_json::Value =
            wire::read_value(r, &S_SHOULD_INCLUDE_HISTORY_2)?;
        let force: serde_json::Value = wire::read_value(r, &S_SHOULD_INCLUDE_HISTORY_3)?;
        let enabled: serde_json::Value = wire::read_value(r, &S_SHOULD_INCLUDE_HISTORY_4)?;
        let out = &port::should_include_history(
            now_ms,
            last_history_at_ms,
            history_interval_ms,
            force,
            enabled,
        )?;
        wire::write_value(w, out, &S_SHOULD_INCLUDE_HISTORY_OUT)?;
        Ok(())
    })
}
