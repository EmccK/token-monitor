//! JS bindings for `rust/shims/sessionLive.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `isSessionReasoningEffortClient`.
#[napi(js_name = "isSessionReasoningEffortClient")]
pub fn is_session_reasoning_effort_client(client: String) -> napi::Result<String> {
    run(move || {
        let client = crate::js::from_json(&client)?;
        let out = port::is_session_reasoning_effort_client(client)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeReasoningEffort`.
#[napi(js_name = "normalizeReasoningEffort")]
pub fn normalize_reasoning_effort(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_reasoning_effort(value)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeLiveActivity`.
#[napi(js_name = "normalizeLiveActivity")]
pub fn normalize_live_activity(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_live_activity(value)?;
        crate::js::to_json(&out)
    })
}

/// `canReplaceLiveActivity`.
#[napi(js_name = "canReplaceLiveActivity")]
pub fn can_replace_live_activity(
    previous: String,
    next: String,
    now: String,
) -> napi::Result<String> {
    run(move || {
        let previous = crate::js::from_json(&previous)?;
        let next = crate::js::from_json(&next)?;
        let now = crate::js::from_json(&now)?;
        let out = port::can_replace_live_activity(previous, next, now)?;
        crate::js::to_json(&out)
    })
}

/// `isArchivedSession`.
#[napi(js_name = "isArchivedSession")]
pub fn is_archived_session(session: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let out = port::is_archived_session(session)?;
        crate::js::to_json(&out)
    })
}

/// `sessionWithActivity`.
#[napi(js_name = "sessionWithActivity")]
pub fn session_with_activity(
    period: String,
    key: String,
    session: String,
    now: String,
) -> napi::Result<String> {
    run(move || {
        let period = crate::js::from_json(&period)?;
        let key = crate::js::from_json(&key)?;
        let session = crate::js::from_json(&session)?;
        let now = crate::js::from_json(&now)?;
        let out = port::session_with_activity(period, key, session, now)?;
        crate::js::to_json(&out)
    })
}

/// `liveActivityExpiryAt`.
#[napi(js_name = "liveActivityExpiryAt")]
pub fn live_activity_expiry_at(session: String, now: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let now = crate::js::from_json(&now)?;
        let out = port::live_activity_expiry_at(session, now)?;
        crate::js::to_json(&out)
    })
}

/// `isGrokBotSession`.
#[napi(js_name = "isGrokBotSession")]
pub fn is_grok_bot_session(session: String, key: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let key = crate::js::from_json(&key)?;
        let out = port::is_grok_bot_session(session, key)?;
        crate::js::to_json(&out)
    })
}

/// `sessionActivityState`.
#[napi(js_name = "sessionActivityState")]
pub fn session_activity_state(session: String, now: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let now = crate::js::from_json(&now)?;
        let out = port::session_activity_state(session, now)?;
        crate::js::to_json(&out)
    })
}

/// `isRunningSession`.
#[napi(js_name = "isRunningSession")]
pub fn is_running_session(session: String, now: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let now = crate::js::from_json(&now)?;
        let out = port::is_running_session(session, now)?;
        crate::js::to_json(&out)
    })
}

/// `sessionContextWindow`.
#[napi(js_name = "sessionContextWindow")]
pub fn session_context_window(session: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let out = port::session_context_window(session)?;
        crate::js::to_json(&out)
    })
}

/// `contextTone`.
#[napi(js_name = "contextTone")]
pub fn context_tone(percent_left: String) -> napi::Result<String> {
    run(move || {
        let percent_left = crate::js::from_json(&percent_left)?;
        let out = port::context_tone(percent_left)?;
        crate::js::to_json(&out)
    })
}

/// `sessionContextRow`.
#[napi(js_name = "sessionContextRow")]
pub fn session_context_row(session: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let out = port::session_context_row(session)?;
        crate::js::to_json(&out)
    })
}

/// `sessionContextForRow`.
#[napi(js_name = "sessionContextForRow")]
pub fn session_context_for_row(session: String, now: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let now = crate::js::from_json(&now)?;
        let out = port::session_context_for_row(session, now)?;
        crate::js::to_json(&out)
    })
}

/// `sessionPromptCacheForRow`.
#[napi(js_name = "sessionPromptCacheForRow")]
pub fn session_prompt_cache_for_row(session: String, now: String) -> napi::Result<String> {
    run(move || {
        let session = crate::js::from_json(&session)?;
        let now = crate::js::from_json(&now)?;
        let out = port::session_prompt_cache_for_row(session, now)?;
        crate::js::to_json(&out)
    })
}

/// `nextPromptCacheChangeAt`.
#[napi(js_name = "nextPromptCacheChangeAt")]
pub fn next_prompt_cache_change_at(sessions: String, now: String) -> napi::Result<String> {
    run(move || {
        let sessions = crate::js::from_json(&sessions)?;
        let now = crate::js::from_json(&now)?;
        let out = port::next_prompt_cache_change_at(sessions, now)?;
        crate::js::to_json(&out)
    })
}

/// `nextSessionStatusChangeAt`.
#[napi(js_name = "nextSessionStatusChangeAt")]
pub fn next_session_status_change_at(sessions: String, now: String) -> napi::Result<String> {
    run(move || {
        let sessions = crate::js::from_json(&sessions)?;
        let now = crate::js::from_json(&now)?;
        let out = port::next_session_status_change_at(sessions, now)?;
        crate::js::to_json(&out)
    })
}

/// `sessionStateMarkup`.
#[napi(js_name = "sessionStateMarkup")]
pub fn session_state_markup(classes: String) -> napi::Result<String> {
    run(move || {
        let classes = crate::js::from_json(&classes)?;
        let out = port::session_state_markup(classes)?;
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

static S_IS_SESSION_REASONING_EFFORT_CLIENT_0: wire::Schema = wire::Schema::Dyn;
static S_IS_SESSION_REASONING_EFFORT_CLIENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `isSessionReasoningEffortClient` over the binary wire.
#[napi(js_name = "isSessionReasoningEffortClientWire")]
pub fn is_session_reasoning_effort_client_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let client: Value = wire::read_value(r, &S_IS_SESSION_REASONING_EFFORT_CLIENT_0)?;
        let out = &port::is_session_reasoning_effort_client(client)?;
        wire::write_value(w, out, &S_IS_SESSION_REASONING_EFFORT_CLIENT_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_REASONING_EFFORT_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_REASONING_EFFORT_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeReasoningEffort` over the binary wire.
#[napi(js_name = "normalizeReasoningEffortWire")]
pub fn normalize_reasoning_effort_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_NORMALIZE_REASONING_EFFORT_0)?;
        let out = &port::normalize_reasoning_effort(value)?;
        wire::write_value(w, out, &S_NORMALIZE_REASONING_EFFORT_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_LIVE_ACTIVITY_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_LIVE_ACTIVITY_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeLiveActivity` over the binary wire.
#[napi(js_name = "normalizeLiveActivityWire")]
pub fn normalize_live_activity_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_NORMALIZE_LIVE_ACTIVITY_0)?;
        let out = &port::normalize_live_activity(value)?;
        wire::write_value(w, out, &S_NORMALIZE_LIVE_ACTIVITY_OUT)?;
        Ok(())
    })
}

static S_CAN_REPLACE_LIVE_ACTIVITY_0: wire::Schema = wire::Schema::Dyn;
static S_CAN_REPLACE_LIVE_ACTIVITY_1: wire::Schema = wire::Schema::Dyn;
static S_CAN_REPLACE_LIVE_ACTIVITY_OUT: wire::Schema = wire::Schema::Dyn;

/// `canReplaceLiveActivity` over the binary wire.
#[napi(js_name = "canReplaceLiveActivityWire")]
pub fn can_replace_live_activity_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let previous: Value = wire::read_value(r, &S_CAN_REPLACE_LIVE_ACTIVITY_0)?;
        let next: Value = wire::read_value(r, &S_CAN_REPLACE_LIVE_ACTIVITY_1)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::can_replace_live_activity(previous, next, now)?;
        wire::write_value(w, out, &S_CAN_REPLACE_LIVE_ACTIVITY_OUT)?;
        Ok(())
    })
}

static S_IS_ARCHIVED_SESSION_0: wire::Schema = wire::Schema::Dyn;
static S_IS_ARCHIVED_SESSION_OUT: wire::Schema = wire::Schema::Dyn;

/// `isArchivedSession` over the binary wire.
#[napi(js_name = "isArchivedSessionWire")]
pub fn is_archived_session_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_IS_ARCHIVED_SESSION_0)?;
        let out = &port::is_archived_session(session)?;
        wire::write_value(w, out, &S_IS_ARCHIVED_SESSION_OUT)?;
        Ok(())
    })
}

static S_SESSION_WITH_ACTIVITY_0: wire::Schema = wire::Schema::Dyn;
static S_SESSION_WITH_ACTIVITY_1: wire::Schema = wire::Schema::Dyn;
static S_SESSION_WITH_ACTIVITY_2: wire::Schema = wire::Schema::Dyn;
static S_SESSION_WITH_ACTIVITY_OUT: wire::Schema = wire::Schema::Dyn;

/// `sessionWithActivity` over the binary wire.
#[napi(js_name = "sessionWithActivityWire")]
pub fn session_with_activity_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let period: Value = wire::read_value(r, &S_SESSION_WITH_ACTIVITY_0)?;
        let key: Value = wire::read_value(r, &S_SESSION_WITH_ACTIVITY_1)?;
        let session: Value = wire::read_value(r, &S_SESSION_WITH_ACTIVITY_2)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::session_with_activity(period, key, session, now)?;
        wire::write_value(w, out, &S_SESSION_WITH_ACTIVITY_OUT)?;
        Ok(())
    })
}

static S_LIVE_ACTIVITY_EXPIRY_AT_0: wire::Schema = wire::Schema::Dyn;
static S_LIVE_ACTIVITY_EXPIRY_AT_OUT: wire::Schema = wire::Schema::Dyn;

/// `liveActivityExpiryAt` over the binary wire.
#[napi(js_name = "liveActivityExpiryAtWire")]
pub fn live_activity_expiry_at_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_LIVE_ACTIVITY_EXPIRY_AT_0)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::live_activity_expiry_at(session, now)?;
        wire::write_value(w, out, &S_LIVE_ACTIVITY_EXPIRY_AT_OUT)?;
        Ok(())
    })
}

static S_IS_GROK_BOT_SESSION_0: wire::Schema = wire::Schema::Dyn;
static S_IS_GROK_BOT_SESSION_1: wire::Schema = wire::Schema::Dyn;
static S_IS_GROK_BOT_SESSION_OUT: wire::Schema = wire::Schema::Dyn;

/// `isGrokBotSession` over the binary wire.
#[napi(js_name = "isGrokBotSessionWire")]
pub fn is_grok_bot_session_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_IS_GROK_BOT_SESSION_0)?;
        let key: Value = wire::read_value(r, &S_IS_GROK_BOT_SESSION_1)?;
        let out = &port::is_grok_bot_session(session, key)?;
        wire::write_value(w, out, &S_IS_GROK_BOT_SESSION_OUT)?;
        Ok(())
    })
}

static S_SESSION_ACTIVITY_STATE_0: wire::Schema = wire::Schema::Dyn;
static S_SESSION_ACTIVITY_STATE_OUT: wire::Schema = wire::Schema::Dyn;

/// `sessionActivityState` over the binary wire.
#[napi(js_name = "sessionActivityStateWire")]
pub fn session_activity_state_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_SESSION_ACTIVITY_STATE_0)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::session_activity_state(session, now)?;
        wire::write_value(w, out, &S_SESSION_ACTIVITY_STATE_OUT)?;
        Ok(())
    })
}

static S_IS_RUNNING_SESSION_0: wire::Schema = wire::Schema::Dyn;
static S_IS_RUNNING_SESSION_OUT: wire::Schema = wire::Schema::Dyn;

/// `isRunningSession` over the binary wire.
#[napi(js_name = "isRunningSessionWire")]
pub fn is_running_session_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_IS_RUNNING_SESSION_0)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::is_running_session(session, now)?;
        wire::write_value(w, out, &S_IS_RUNNING_SESSION_OUT)?;
        Ok(())
    })
}

static S_SESSION_CONTEXT_WINDOW_0: wire::Schema = wire::Schema::Dyn;
static S_SESSION_CONTEXT_WINDOW_OUT: wire::Schema = wire::Schema::Dyn;

/// `sessionContextWindow` over the binary wire.
#[napi(js_name = "sessionContextWindowWire")]
pub fn session_context_window_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_SESSION_CONTEXT_WINDOW_0)?;
        let out = &port::session_context_window(session)?;
        wire::write_value(w, out, &S_SESSION_CONTEXT_WINDOW_OUT)?;
        Ok(())
    })
}

static S_CONTEXT_TONE_0: wire::Schema = wire::Schema::Dyn;
static S_CONTEXT_TONE_OUT: wire::Schema = wire::Schema::Dyn;

/// `contextTone` over the binary wire.
#[napi(js_name = "contextToneWire")]
pub fn context_tone_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let percent_left: Value = wire::read_value(r, &S_CONTEXT_TONE_0)?;
        let out = &port::context_tone(percent_left)?;
        wire::write_value(w, out, &S_CONTEXT_TONE_OUT)?;
        Ok(())
    })
}

static S_SESSION_CONTEXT_ROW_0: wire::Schema = wire::Schema::Dyn;
static S_SESSION_CONTEXT_ROW_OUT: wire::Schema = wire::Schema::Dyn;

/// `sessionContextRow` over the binary wire.
#[napi(js_name = "sessionContextRowWire")]
pub fn session_context_row_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_SESSION_CONTEXT_ROW_0)?;
        let out = &port::session_context_row(session)?;
        wire::write_value(w, out, &S_SESSION_CONTEXT_ROW_OUT)?;
        Ok(())
    })
}

static S_SESSION_CONTEXT_FOR_ROW_0: wire::Schema = wire::Schema::Dyn;
static S_SESSION_CONTEXT_FOR_ROW_OUT: wire::Schema = wire::Schema::Dyn;

/// `sessionContextForRow` over the binary wire.
#[napi(js_name = "sessionContextForRowWire")]
pub fn session_context_for_row_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_SESSION_CONTEXT_FOR_ROW_0)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::session_context_for_row(session, now)?;
        wire::write_value(w, out, &S_SESSION_CONTEXT_FOR_ROW_OUT)?;
        Ok(())
    })
}

static S_SESSION_PROMPT_CACHE_FOR_ROW_0: wire::Schema = wire::Schema::Dyn;
static S_SESSION_PROMPT_CACHE_FOR_ROW_OUT: wire::Schema = wire::Schema::Dyn;

/// `sessionPromptCacheForRow` over the binary wire.
#[napi(js_name = "sessionPromptCacheForRowWire")]
pub fn session_prompt_cache_for_row_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let session: Value = wire::read_value(r, &S_SESSION_PROMPT_CACHE_FOR_ROW_0)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::session_prompt_cache_for_row(session, now)?;
        wire::write_value(w, out, &S_SESSION_PROMPT_CACHE_FOR_ROW_OUT)?;
        Ok(())
    })
}

static S_NEXT_PROMPT_CACHE_CHANGE_AT_0: wire::Schema = wire::Schema::Dyn;
static S_NEXT_PROMPT_CACHE_CHANGE_AT_OUT: wire::Schema = wire::Schema::Dyn;

/// `nextPromptCacheChangeAt` over the binary wire.
#[napi(js_name = "nextPromptCacheChangeAtWire")]
pub fn next_prompt_cache_change_at_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let sessions: Value = wire::read_value(r, &S_NEXT_PROMPT_CACHE_CHANGE_AT_0)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::next_prompt_cache_change_at(sessions, now)?;
        wire::write_value(w, out, &S_NEXT_PROMPT_CACHE_CHANGE_AT_OUT)?;
        Ok(())
    })
}

static S_NEXT_SESSION_STATUS_CHANGE_AT_0: wire::Schema = wire::Schema::Dyn;
static S_NEXT_SESSION_STATUS_CHANGE_AT_OUT: wire::Schema = wire::Schema::Dyn;

/// `nextSessionStatusChangeAt` over the binary wire.
#[napi(js_name = "nextSessionStatusChangeAtWire")]
pub fn next_session_status_change_at_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let sessions: Value = wire::read_value(r, &S_NEXT_SESSION_STATUS_CHANGE_AT_0)?;
        let now: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::next_session_status_change_at(sessions, now)?;
        wire::write_value(w, out, &S_NEXT_SESSION_STATUS_CHANGE_AT_OUT)?;
        Ok(())
    })
}

static S_SESSION_STATE_MARKUP_0: wire::Schema = wire::Schema::Dyn;
static S_SESSION_STATE_MARKUP_OUT: wire::Schema = wire::Schema::Dyn;

/// `sessionStateMarkup` over the binary wire.
#[napi(js_name = "sessionStateMarkupWire")]
pub fn session_state_markup_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let classes: Value = wire::read_value(r, &S_SESSION_STATE_MARKUP_0)?;
        let out = &port::session_state_markup(classes)?;
        wire::write_value(w, out, &S_SESSION_STATE_MARKUP_OUT)?;
        Ok(())
    })
}
