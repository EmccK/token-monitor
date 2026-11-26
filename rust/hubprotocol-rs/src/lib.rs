//! JS bindings for `rust/shims/hubProtocol.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `headerValue`.
#[napi(js_name = "headerValue")]
pub fn header_value(source: String, name: String) -> napi::Result<String> {
    run(move || {
        let source = crate::js::from_json(&source)?;
        let name = crate::js::from_json(&name)?;
        let out = port::header_value(source, name)?;
        crate::js::to_json(&out)
    })
}

/// `wantsMinimalResponse`.
#[napi(js_name = "wantsMinimalResponse")]
pub fn wants_minimal_response(source: String) -> napi::Result<String> {
    run(move || {
        let source = crate::js::from_json(&source)?;
        let out = port::wants_minimal_response(source)?;
        crate::js::to_json(&out)
    })
}

/// `wantsFreshnessEvents`.
#[napi(js_name = "wantsFreshnessEvents")]
pub fn wants_freshness_events(source: String) -> napi::Result<String> {
    run(move || {
        let source = crate::js::from_json(&source)?;
        let out = port::wants_freshness_events(source)?;
        crate::js::to_json(&out)
    })
}

/// `wantsDeltaEvents`.
#[napi(js_name = "wantsDeltaEvents")]
pub fn wants_delta_events(source: String) -> napi::Result<String> {
    run(move || {
        let source = crate::js::from_json(&source)?;
        let out = port::wants_delta_events(source)?;
        crate::js::to_json(&out)
    })
}

/// `acceptsEncoding`.
#[napi(js_name = "acceptsEncoding")]
pub fn accepts_encoding(source: String, encoding: String) -> napi::Result<String> {
    run(move || {
        let source = crate::js::from_json(&source)?;
        let encoding = crate::js::from_json(&encoding)?;
        let out = port::accepts_encoding(source, encoding)?;
        crate::js::to_json(&out)
    })
}

/// `hubStatsContentKey`.
#[napi(js_name = "hubStatsContentKey")]
pub fn hub_stats_content_key(stats: String) -> napi::Result<String> {
    run(move || {
        let stats = crate::js::from_json(&stats)?;
        let out = port::hub_stats_content_key(stats)?;
        crate::js::to_json(&out)
    })
}

/// `freshnessEvent`.
#[napi(js_name = "freshnessEvent")]
pub fn freshness_event(stats: String, reason: String, at: String) -> napi::Result<String> {
    run(move || {
        let stats = crate::js::from_json(&stats)?;
        let reason = crate::js::from_json(&reason)?;
        let at = crate::js::from_json(&at)?;
        let out = port::freshness_event(stats, reason, at)?;
        crate::js::to_json(&out)
    })
}

/// `applyFreshnessEvent`.
#[napi(js_name = "applyFreshnessEvent")]
pub fn apply_freshness_event(stats: String, event: String) -> napi::Result<String> {
    run(move || {
        let stats = crate::js::from_json(&stats)?;
        let event = crate::js::from_json(&event)?;
        let out = port::apply_freshness_event(stats, event)?;
        crate::js::to_json(&out)
    })
}

/// `encodeSseEvent`.
#[napi(js_name = "encodeSseEvent")]
pub fn encode_sse_event(event: String, data: String) -> napi::Result<String> {
    run(move || {
        let event = crate::js::from_json(&event)?;
        let data = crate::js::from_json(&data)?;
        let out = port::encode_sse_event(event, data)?;
        crate::js::to_json(&out)
    })
}

/// `sseClientKinds`.
#[napi(js_name = "sseClientKinds")]
pub fn sse_client_kinds(clients: String) -> napi::Result<String> {
    run(move || {
        let clients = crate::js::from_json(&clients)?;
        let out = port::sse_client_kinds(clients)?;
        crate::js::to_json(&out)
    })
}

/// `prepareSseFanout`.
#[napi(js_name = "prepareSseFanout")]
pub fn prepare_sse_fanout(options: String) -> napi::Result<String> {
    run(move || {
        let options = crate::js::from_json(&options)?;
        let out = port::prepare_sse_fanout(options)?;
        crate::js::to_json(&out)
    })
}

/// `sseFrameForClient`.
#[napi(js_name = "sseFrameForClient")]
pub fn sse_frame_for_client(frames: String, client: String) -> napi::Result<String> {
    run(move || {
        let frames = crate::js::from_json(&frames)?;
        let client = crate::js::from_json(&client)?;
        let out = port::sse_frame_for_client(frames, client)?;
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

static S_HEADER_VALUE_0: wire::Schema = wire::Schema::Dyn;
static S_HEADER_VALUE_1: wire::Schema = wire::Schema::Dyn;
static S_HEADER_VALUE_OUT: wire::Schema = wire::Schema::Dyn;

/// `headerValue` over the binary wire.
#[napi(js_name = "headerValueWire")]
pub fn header_value_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let source: Value = wire::read_value(r, &S_HEADER_VALUE_0)?;
        let name: Value = wire::read_value(r, &S_HEADER_VALUE_1)?;
        let out = &port::header_value(source, name)?;
        wire::write_value(w, out, &S_HEADER_VALUE_OUT)?;
        Ok(())
    })
}

static S_WANTS_MINIMAL_RESPONSE_0: wire::Schema = wire::Schema::Dyn;
static S_WANTS_MINIMAL_RESPONSE_OUT: wire::Schema = wire::Schema::Dyn;

/// `wantsMinimalResponse` over the binary wire.
#[napi(js_name = "wantsMinimalResponseWire")]
pub fn wants_minimal_response_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let source: Value = wire::read_value(r, &S_WANTS_MINIMAL_RESPONSE_0)?;
        let out = &port::wants_minimal_response(source)?;
        wire::write_value(w, out, &S_WANTS_MINIMAL_RESPONSE_OUT)?;
        Ok(())
    })
}

static S_WANTS_FRESHNESS_EVENTS_0: wire::Schema = wire::Schema::Dyn;
static S_WANTS_FRESHNESS_EVENTS_OUT: wire::Schema = wire::Schema::Dyn;

/// `wantsFreshnessEvents` over the binary wire.
#[napi(js_name = "wantsFreshnessEventsWire")]
pub fn wants_freshness_events_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let source: Value = wire::read_value(r, &S_WANTS_FRESHNESS_EVENTS_0)?;
        let out = &port::wants_freshness_events(source)?;
        wire::write_value(w, out, &S_WANTS_FRESHNESS_EVENTS_OUT)?;
        Ok(())
    })
}

static S_WANTS_DELTA_EVENTS_0: wire::Schema = wire::Schema::Dyn;
static S_WANTS_DELTA_EVENTS_OUT: wire::Schema = wire::Schema::Dyn;

/// `wantsDeltaEvents` over the binary wire.
#[napi(js_name = "wantsDeltaEventsWire")]
pub fn wants_delta_events_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let source: Value = wire::read_value(r, &S_WANTS_DELTA_EVENTS_0)?;
        let out = &port::wants_delta_events(source)?;
        wire::write_value(w, out, &S_WANTS_DELTA_EVENTS_OUT)?;
        Ok(())
    })
}

static S_ACCEPTS_ENCODING_0: wire::Schema = wire::Schema::Dyn;
static S_ACCEPTS_ENCODING_1: wire::Schema = wire::Schema::Dyn;
static S_ACCEPTS_ENCODING_OUT: wire::Schema = wire::Schema::Dyn;

/// `acceptsEncoding` over the binary wire.
#[napi(js_name = "acceptsEncodingWire")]
pub fn accepts_encoding_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let source: Value = wire::read_value(r, &S_ACCEPTS_ENCODING_0)?;
        let encoding: Value = wire::read_value(r, &S_ACCEPTS_ENCODING_1)?;
        let out = &port::accepts_encoding(source, encoding)?;
        wire::write_value(w, out, &S_ACCEPTS_ENCODING_OUT)?;
        Ok(())
    })
}

static S_HUB_STATS_CONTENT_KEY_0: wire::Schema = wire::Schema::Dyn;
static S_HUB_STATS_CONTENT_KEY_OUT: wire::Schema = wire::Schema::Dyn;

/// `hubStatsContentKey` over the binary wire.
#[napi(js_name = "hubStatsContentKeyWire")]
pub fn hub_stats_content_key_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let stats: Value = wire::read_value(r, &S_HUB_STATS_CONTENT_KEY_0)?;
        let out = &port::hub_stats_content_key(stats)?;
        wire::write_value(w, out, &S_HUB_STATS_CONTENT_KEY_OUT)?;
        Ok(())
    })
}

static S_FRESHNESS_EVENT_0: wire::Schema = wire::Schema::Dyn;
static S_FRESHNESS_EVENT_1: wire::Schema = wire::Schema::Dyn;
static S_FRESHNESS_EVENT_2: wire::Schema = wire::Schema::Dyn;
static S_FRESHNESS_EVENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `freshnessEvent` over the binary wire.
#[napi(js_name = "freshnessEventWire")]
pub fn freshness_event_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let stats: Value = wire::read_value(r, &S_FRESHNESS_EVENT_0)?;
        let reason: Value = wire::read_value(r, &S_FRESHNESS_EVENT_1)?;
        let at: Value = wire::read_value(r, &S_FRESHNESS_EVENT_2)?;
        let out = &port::freshness_event(stats, reason, at)?;
        wire::write_value(w, out, &S_FRESHNESS_EVENT_OUT)?;
        Ok(())
    })
}

static S_APPLY_FRESHNESS_EVENT_0: wire::Schema = wire::Schema::Dyn;
static S_APPLY_FRESHNESS_EVENT_1: wire::Schema = wire::Schema::Dyn;
static S_APPLY_FRESHNESS_EVENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `applyFreshnessEvent` over the binary wire.
#[napi(js_name = "applyFreshnessEventWire")]
pub fn apply_freshness_event_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let stats: Value = wire::read_value(r, &S_APPLY_FRESHNESS_EVENT_0)?;
        let event: Value = wire::read_value(r, &S_APPLY_FRESHNESS_EVENT_1)?;
        let out = &port::apply_freshness_event(stats, event)?;
        wire::write_value(w, out, &S_APPLY_FRESHNESS_EVENT_OUT)?;
        Ok(())
    })
}

static S_ENCODE_SSE_EVENT_0: wire::Schema = wire::Schema::Dyn;
static S_ENCODE_SSE_EVENT_1: wire::Schema = wire::Schema::Dyn;
static S_ENCODE_SSE_EVENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `encodeSseEvent` over the binary wire.
#[napi(js_name = "encodeSseEventWire")]
pub fn encode_sse_event_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let event: Value = wire::read_value(r, &S_ENCODE_SSE_EVENT_0)?;
        let data: Value = wire::read_value(r, &S_ENCODE_SSE_EVENT_1)?;
        let out = &port::encode_sse_event(event, data)?;
        wire::write_value(w, out, &S_ENCODE_SSE_EVENT_OUT)?;
        Ok(())
    })
}

static S_SSE_CLIENT_KINDS_0: wire::Schema = wire::Schema::Dyn;
static S_SSE_CLIENT_KINDS_OUT: wire::Schema = wire::Schema::Dyn;

/// `sseClientKinds` over the binary wire.
#[napi(js_name = "sseClientKindsWire")]
pub fn sse_client_kinds_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let clients: Value = wire::read_value(r, &S_SSE_CLIENT_KINDS_0)?;
        let out = &port::sse_client_kinds(clients)?;
        wire::write_value(w, out, &S_SSE_CLIENT_KINDS_OUT)?;
        Ok(())
    })
}

static S_PREPARE_SSE_FANOUT_0: wire::Schema = wire::Schema::Dyn;
static S_PREPARE_SSE_FANOUT_OUT: wire::Schema = wire::Schema::Dyn;

/// `prepareSseFanout` over the binary wire.
#[napi(js_name = "prepareSseFanoutWire")]
pub fn prepare_sse_fanout_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let options: Value = wire::read_value(r, &S_PREPARE_SSE_FANOUT_0)?;
        let out = &port::prepare_sse_fanout(options)?;
        wire::write_value(w, out, &S_PREPARE_SSE_FANOUT_OUT)?;
        Ok(())
    })
}

static S_SSE_FRAME_FOR_CLIENT_0: wire::Schema = wire::Schema::Dyn;
static S_SSE_FRAME_FOR_CLIENT_1: wire::Schema = wire::Schema::Dyn;
static S_SSE_FRAME_FOR_CLIENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `sseFrameForClient` over the binary wire.
#[napi(js_name = "sseFrameForClientWire")]
pub fn sse_frame_for_client_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let frames: Value = wire::read_value(r, &S_SSE_FRAME_FOR_CLIENT_0)?;
        let client: Value = wire::read_value(r, &S_SSE_FRAME_FOR_CLIENT_1)?;
        let out = &port::sse_frame_for_client(frames, client)?;
        wire::write_value(w, out, &S_SSE_FRAME_FOR_CLIENT_OUT)?;
        Ok(())
    })
}
