//! JS bindings for `rust/shims/limitsResetBoundary.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `limitsResetBoundaryDelayMs`.
#[napi(js_name = "limitsResetBoundaryDelayMs")]
pub fn limits_reset_boundary_delay_ms() -> napi::Result<String> {
    run(move || {
        let out = port::limits_reset_boundary_delay_ms()?;
        crate::js::to_json(&out)
    })
}

/// `limitsResetBoundaryMinTimerMs`.
#[napi(js_name = "limitsResetBoundaryMinTimerMs")]
pub fn limits_reset_boundary_min_timer_ms() -> napi::Result<String> {
    run(move || {
        let out = port::limits_reset_boundary_min_timer_ms()?;
        crate::js::to_json(&out)
    })
}

/// `limitsResetBoundaryMaxTimerMs`.
#[napi(js_name = "limitsResetBoundaryMaxTimerMs")]
pub fn limits_reset_boundary_max_timer_ms() -> napi::Result<String> {
    run(move || {
        let out = port::limits_reset_boundary_max_timer_ms()?;
        crate::js::to_json(&out)
    })
}

/// `limitResetBoundaryEntries`.
#[napi(js_name = "limitResetBoundaryEntries")]
pub fn limit_reset_boundary_entries(limits: String) -> napi::Result<String> {
    run(move || {
        let limits = crate::js::from_json(&limits)?;
        let out = port::limit_reset_boundary_entries(limits)?;
        crate::js::to_json(&out)
    })
}

/// `nextLimitsResetBoundary`.
#[napi(js_name = "nextLimitsResetBoundary")]
pub fn next_limits_reset_boundary(
    limits: String,
    now_ms: String,
    attempted: String,
) -> napi::Result<String> {
    run(move || {
        let limits = crate::js::from_json(&limits)?;
        let now_ms = crate::js::from_json(&now_ms)?;
        let attempted = crate::js::from_json(&attempted)?;
        let out = port::next_limits_reset_boundary(limits, now_ms, attempted)?;
        crate::js::to_json(&out)
    })
}

/// `pruneAttemptedResetBoundaries`.
#[napi(js_name = "pruneAttemptedResetBoundaries")]
pub fn prune_attempted_reset_boundaries(limits: String, attempted: String) -> napi::Result<String> {
    run(move || {
        let limits = crate::js::from_json(&limits)?;
        let attempted = crate::js::from_json(&attempted)?;
        let out = port::prune_attempted_reset_boundaries(limits, attempted)?;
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

static S_LIMITS_RESET_BOUNDARY_DELAY_MS_OUT: wire::Schema = wire::Schema::Dyn;

/// `limitsResetBoundaryDelayMs` over the binary wire.
#[napi(js_name = "limitsResetBoundaryDelayMsWire")]
pub fn limits_reset_boundary_delay_ms_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::limits_reset_boundary_delay_ms()?;
        wire::write_value(w, out, &S_LIMITS_RESET_BOUNDARY_DELAY_MS_OUT)?;
        Ok(())
    })
}

static S_LIMITS_RESET_BOUNDARY_MIN_TIMER_MS_OUT: wire::Schema = wire::Schema::Dyn;

/// `limitsResetBoundaryMinTimerMs` over the binary wire.
#[napi(js_name = "limitsResetBoundaryMinTimerMsWire")]
pub fn limits_reset_boundary_min_timer_ms_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::limits_reset_boundary_min_timer_ms()?;
        wire::write_value(w, out, &S_LIMITS_RESET_BOUNDARY_MIN_TIMER_MS_OUT)?;
        Ok(())
    })
}

static S_LIMITS_RESET_BOUNDARY_MAX_TIMER_MS_OUT: wire::Schema = wire::Schema::Dyn;

/// `limitsResetBoundaryMaxTimerMs` over the binary wire.
#[napi(js_name = "limitsResetBoundaryMaxTimerMsWire")]
pub fn limits_reset_boundary_max_timer_ms_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::limits_reset_boundary_max_timer_ms()?;
        wire::write_value(w, out, &S_LIMITS_RESET_BOUNDARY_MAX_TIMER_MS_OUT)?;
        Ok(())
    })
}

static S_LIMIT_RESET_BOUNDARY_ENTRIES_0: wire::Schema = wire::Schema::Dyn;
static S_LIMIT_RESET_BOUNDARY_ENTRIES_OUT: wire::Schema = wire::Schema::Dyn;

/// `limitResetBoundaryEntries` over the binary wire.
#[napi(js_name = "limitResetBoundaryEntriesWire")]
pub fn limit_reset_boundary_entries_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let limits: serde_json::Value = wire::read_value(r, &S_LIMIT_RESET_BOUNDARY_ENTRIES_0)?;
        let out = &port::limit_reset_boundary_entries(limits)?;
        wire::write_value(w, out, &S_LIMIT_RESET_BOUNDARY_ENTRIES_OUT)?;
        Ok(())
    })
}

static S_NEXT_LIMITS_RESET_BOUNDARY_0: wire::Schema = wire::Schema::Dyn;
static S_NEXT_LIMITS_RESET_BOUNDARY_1: wire::Schema = wire::Schema::Dyn;
static S_NEXT_LIMITS_RESET_BOUNDARY_2: wire::Schema = wire::Schema::Dyn;
static S_NEXT_LIMITS_RESET_BOUNDARY_OUT: wire::Schema = wire::Schema::Dyn;

/// `nextLimitsResetBoundary` over the binary wire.
#[napi(js_name = "nextLimitsResetBoundaryWire")]
pub fn next_limits_reset_boundary_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let limits: serde_json::Value = wire::read_value(r, &S_NEXT_LIMITS_RESET_BOUNDARY_0)?;
        let now_ms: serde_json::Value = wire::read_value(r, &S_NEXT_LIMITS_RESET_BOUNDARY_1)?;
        let attempted: serde_json::Value = wire::read_value(r, &S_NEXT_LIMITS_RESET_BOUNDARY_2)?;
        let out = &port::next_limits_reset_boundary(limits, now_ms, attempted)?;
        wire::write_value(w, out, &S_NEXT_LIMITS_RESET_BOUNDARY_OUT)?;
        Ok(())
    })
}

static S_PRUNE_ATTEMPTED_RESET_BOUNDARIES_0: wire::Schema = wire::Schema::Dyn;
static S_PRUNE_ATTEMPTED_RESET_BOUNDARIES_1: wire::Schema = wire::Schema::Dyn;
static S_PRUNE_ATTEMPTED_RESET_BOUNDARIES_OUT: wire::Schema = wire::Schema::Dyn;

/// `pruneAttemptedResetBoundaries` over the binary wire.
#[napi(js_name = "pruneAttemptedResetBoundariesWire")]
pub fn prune_attempted_reset_boundaries_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let limits: serde_json::Value = wire::read_value(r, &S_PRUNE_ATTEMPTED_RESET_BOUNDARIES_0)?;
        let attempted: serde_json::Value =
            wire::read_value(r, &S_PRUNE_ATTEMPTED_RESET_BOUNDARIES_1)?;
        let out = &port::prune_attempted_reset_boundaries(limits, attempted)?;
        wire::write_value(w, out, &S_PRUNE_ATTEMPTED_RESET_BOUNDARIES_OUT)?;
        Ok(())
    })
}
