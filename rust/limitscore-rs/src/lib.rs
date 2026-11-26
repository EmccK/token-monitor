//! JS bindings for `rust/shims/limitsCore.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `normalizeLimitWindow`.
#[napi(js_name = "normalizeLimitWindow")]
pub fn normalize_limit_window(input: String) -> napi::Result<String> {
    run(move || {
        let input = crate::js::from_json(&input)?;
        let out = port::normalize_limit_window(input)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeProviderUsageSummary`.
#[napi(js_name = "normalizeProviderUsageSummary")]
pub fn normalize_provider_usage_summary(input: String) -> napi::Result<String> {
    run(move || {
        let input = crate::js::from_json(&input)?;
        let out = port::normalize_provider_usage_summary(input)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeLimitProvider`.
#[napi(js_name = "normalizeLimitProvider")]
pub fn normalize_limit_provider(input: String) -> napi::Result<String> {
    run(move || {
        let input = crate::js::from_json(&input)?;
        let out = port::normalize_limit_provider(input)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeLimitsSummary`.
#[napi(js_name = "normalizeLimitsSummary")]
pub fn normalize_limits_summary(input: String) -> napi::Result<String> {
    run(move || {
        let input = crate::js::from_json(&input)?;
        let out = port::normalize_limits_summary(input)?;
        crate::js::to_json(&out)
    })
}

/// `isProviderStale`.
#[napi(js_name = "isProviderStale")]
pub fn is_provider_stale(
    provider: String,
    summary: String,
    device: String,
    stale_after_ms: String,
    now_ms: String,
) -> napi::Result<String> {
    run(move || {
        let provider = crate::js::from_json(&provider)?;
        let summary = crate::js::from_json(&summary)?;
        let device = crate::js::from_json(&device)?;
        let stale_after_ms = crate::js::from_json(&stale_after_ms)?;
        let now_ms = crate::js::from_json(&now_ms)?;
        let out = port::is_provider_stale(provider, summary, device, stale_after_ms, now_ms)?;
        crate::js::to_json(&out)
    })
}

/// `aggregateLimits`.
#[napi(js_name = "aggregateLimits")]
pub fn aggregate_limits(
    devices: String,
    stale_after_ms: String,
    now_ms: String,
) -> napi::Result<String> {
    run(move || {
        let devices = crate::js::from_json(&devices)?;
        let stale_after_ms = crate::js::from_json(&stale_after_ms)?;
        let now_ms = crate::js::from_json(&now_ms)?;
        let out = port::aggregate_limits(devices, stale_after_ms, now_ms)?;
        crate::js::to_json(&out)
    })
}

/// `openCodeWindowKey`.
#[napi(js_name = "openCodeWindowKey")]
pub fn open_code_window_key(window: String) -> napi::Result<String> {
    run(move || {
        let window = crate::js::from_json(&window)?;
        let out = port::open_code_window_key(window)?;
        crate::js::to_json(&out)
    })
}

/// `mergeCodexTransientWindows`.
#[napi(js_name = "mergeCodexTransientWindows")]
pub fn merge_codex_transient_windows(
    previous_input: String,
    current_input: String,
    now_ms: String,
    retention_ms: String,
) -> napi::Result<String> {
    run(move || {
        let previous_input = crate::js::from_json(&previous_input)?;
        let current_input = crate::js::from_json(&current_input)?;
        let now_ms = crate::js::from_json(&now_ms)?;
        let retention_ms = crate::js::from_json(&retention_ms)?;
        let out = port::merge_codex_transient_windows(
            previous_input,
            current_input,
            now_ms,
            retention_ms,
        )?;
        crate::js::to_json(&out)
    })
}

/// `publicLimits`.
#[napi(js_name = "publicLimits")]
pub fn public_limits(limits: String) -> napi::Result<String> {
    run(move || {
        let limits = crate::js::from_json(&limits)?;
        let out = port::public_limits(limits)?;
        crate::js::to_json(&out)
    })
}

/// `syncLimits`.
#[napi(js_name = "syncLimits")]
pub fn sync_limits(limits: String) -> napi::Result<String> {
    run(move || {
        let limits = crate::js::from_json(&limits)?;
        let out = port::sync_limits(limits)?;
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

static S_NORMALIZE_LIMIT_WINDOW_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_LIMIT_WINDOW_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeLimitWindow` over the binary wire.
#[napi(js_name = "normalizeLimitWindowWire")]
pub fn normalize_limit_window_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let input: Value = wire::read_value(r, &S_NORMALIZE_LIMIT_WINDOW_0)?;
        let out = &port::normalize_limit_window(input)?;
        wire::write_value(w, out, &S_NORMALIZE_LIMIT_WINDOW_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_PROVIDER_USAGE_SUMMARY_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_PROVIDER_USAGE_SUMMARY_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeProviderUsageSummary` over the binary wire.
#[napi(js_name = "normalizeProviderUsageSummaryWire")]
pub fn normalize_provider_usage_summary_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let input: Value = wire::read_value(r, &S_NORMALIZE_PROVIDER_USAGE_SUMMARY_0)?;
        let out = &port::normalize_provider_usage_summary(input)?;
        wire::write_value(w, out, &S_NORMALIZE_PROVIDER_USAGE_SUMMARY_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_LIMIT_PROVIDER_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_LIMIT_PROVIDER_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeLimitProvider` over the binary wire.
#[napi(js_name = "normalizeLimitProviderWire")]
pub fn normalize_limit_provider_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let input: Value = wire::read_value(r, &S_NORMALIZE_LIMIT_PROVIDER_0)?;
        let out = &port::normalize_limit_provider(input)?;
        wire::write_value(w, out, &S_NORMALIZE_LIMIT_PROVIDER_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_LIMITS_SUMMARY_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_LIMITS_SUMMARY_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeLimitsSummary` over the binary wire.
#[napi(js_name = "normalizeLimitsSummaryWire")]
pub fn normalize_limits_summary_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let input: Value = wire::read_value(r, &S_NORMALIZE_LIMITS_SUMMARY_0)?;
        let out = &port::normalize_limits_summary(input)?;
        wire::write_value(w, out, &S_NORMALIZE_LIMITS_SUMMARY_OUT)?;
        Ok(())
    })
}

static S_IS_PROVIDER_STALE_0: wire::Schema = wire::Schema::Dyn;
static S_IS_PROVIDER_STALE_1: wire::Schema = wire::Schema::Dyn;
static S_IS_PROVIDER_STALE_2: wire::Schema = wire::Schema::Dyn;
static S_IS_PROVIDER_STALE_3: wire::Schema = wire::Schema::Dyn;
static S_IS_PROVIDER_STALE_4: wire::Schema = wire::Schema::Dyn;
static S_IS_PROVIDER_STALE_OUT: wire::Schema = wire::Schema::Dyn;

/// `isProviderStale` over the binary wire.
#[napi(js_name = "isProviderStaleWire")]
pub fn is_provider_stale_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let provider: Value = wire::read_value(r, &S_IS_PROVIDER_STALE_0)?;
        let summary: Value = wire::read_value(r, &S_IS_PROVIDER_STALE_1)?;
        let device: Value = wire::read_value(r, &S_IS_PROVIDER_STALE_2)?;
        let stale_after_ms: Value = wire::read_value(r, &S_IS_PROVIDER_STALE_3)?;
        let now_ms: Value = wire::read_value(r, &S_IS_PROVIDER_STALE_4)?;
        let out = &port::is_provider_stale(provider, summary, device, stale_after_ms, now_ms)?;
        wire::write_value(w, out, &S_IS_PROVIDER_STALE_OUT)?;
        Ok(())
    })
}

static S_AGGREGATE_LIMITS_0: wire::Schema = wire::Schema::Dyn;
static S_AGGREGATE_LIMITS_1: wire::Schema = wire::Schema::Dyn;
static S_AGGREGATE_LIMITS_2: wire::Schema = wire::Schema::Dyn;
static S_AGGREGATE_LIMITS_OUT: wire::Schema = wire::Schema::Dyn;

/// `aggregateLimits` over the binary wire.
#[napi(js_name = "aggregateLimitsWire")]
pub fn aggregate_limits_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let devices: Value = wire::read_value(r, &S_AGGREGATE_LIMITS_0)?;
        let stale_after_ms: Value = wire::read_value(r, &S_AGGREGATE_LIMITS_1)?;
        let now_ms: Value = wire::read_value(r, &S_AGGREGATE_LIMITS_2)?;
        let out = &port::aggregate_limits(devices, stale_after_ms, now_ms)?;
        wire::write_value(w, out, &S_AGGREGATE_LIMITS_OUT)?;
        Ok(())
    })
}

static S_OPEN_CODE_WINDOW_KEY_0: wire::Schema = wire::Schema::Dyn;
static S_OPEN_CODE_WINDOW_KEY_OUT: wire::Schema = wire::Schema::Dyn;

/// `openCodeWindowKey` over the binary wire.
#[napi(js_name = "openCodeWindowKeyWire")]
pub fn open_code_window_key_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let window: Value = wire::read_value(r, &S_OPEN_CODE_WINDOW_KEY_0)?;
        let out = &port::open_code_window_key(window)?;
        wire::write_value(w, out, &S_OPEN_CODE_WINDOW_KEY_OUT)?;
        Ok(())
    })
}

static S_MERGE_CODEX_TRANSIENT_WINDOWS_0: wire::Schema = wire::Schema::Dyn;
static S_MERGE_CODEX_TRANSIENT_WINDOWS_1: wire::Schema = wire::Schema::Dyn;
static S_MERGE_CODEX_TRANSIENT_WINDOWS_2: wire::Schema = wire::Schema::Dyn;
static S_MERGE_CODEX_TRANSIENT_WINDOWS_3: wire::Schema = wire::Schema::Dyn;
static S_MERGE_CODEX_TRANSIENT_WINDOWS_OUT: wire::Schema = wire::Schema::Dyn;

/// `mergeCodexTransientWindows` over the binary wire.
#[napi(js_name = "mergeCodexTransientWindowsWire")]
pub fn merge_codex_transient_windows_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let previous_input: Value = wire::read_value(r, &S_MERGE_CODEX_TRANSIENT_WINDOWS_0)?;
        let current_input: Value = wire::read_value(r, &S_MERGE_CODEX_TRANSIENT_WINDOWS_1)?;
        let now_ms: Value = wire::read_value(r, &S_MERGE_CODEX_TRANSIENT_WINDOWS_2)?;
        let retention_ms: Value = wire::read_value(r, &S_MERGE_CODEX_TRANSIENT_WINDOWS_3)?;
        let out = &port::merge_codex_transient_windows(
            previous_input,
            current_input,
            now_ms,
            retention_ms,
        )?;
        wire::write_value(w, out, &S_MERGE_CODEX_TRANSIENT_WINDOWS_OUT)?;
        Ok(())
    })
}

static S_PUBLIC_LIMITS_0: wire::Schema = wire::Schema::Dyn;
static S_PUBLIC_LIMITS_OUT: wire::Schema = wire::Schema::Dyn;

/// `publicLimits` over the binary wire.
#[napi(js_name = "publicLimitsWire")]
pub fn public_limits_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let limits: Value = wire::read_value(r, &S_PUBLIC_LIMITS_0)?;
        let out = &port::public_limits(limits)?;
        wire::write_value(w, out, &S_PUBLIC_LIMITS_OUT)?;
        Ok(())
    })
}

static S_SYNC_LIMITS_0: wire::Schema = wire::Schema::Dyn;
static S_SYNC_LIMITS_OUT: wire::Schema = wire::Schema::Dyn;

/// `syncLimits` over the binary wire.
#[napi(js_name = "syncLimitsWire")]
pub fn sync_limits_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let limits: Value = wire::read_value(r, &S_SYNC_LIMITS_0)?;
        let out = &port::sync_limits(limits)?;
        wire::write_value(w, out, &S_SYNC_LIMITS_OUT)?;
        Ok(())
    })
}

pub use crate::port::normalize_account_label;
