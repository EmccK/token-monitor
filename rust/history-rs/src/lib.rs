//! JS bindings for `rust/shims/history.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `num`.
#[napi(js_name = "num")]
pub fn num(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::num(value)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeTokscaleClientName`.
#[napi(js_name = "normalizeTokscaleClientName")]
pub fn normalize_tokscale_client_name(value: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::normalize_tokscale_client_name(value)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeTokscaleModelNameForClient`.
#[napi(js_name = "normalizeTokscaleModelNameForClient")]
pub fn normalize_tokscale_model_name_for_client(
    value: String,
    client: String,
) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let client = crate::js::from_json(&client)?;
        let out = port::normalize_tokscale_model_name_for_client(value, client)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeTokscaleModelComponentSummary`.
#[napi(js_name = "normalizeTokscaleModelComponentSummary")]
pub fn normalize_tokscale_model_component_summary(
    summary: String,
    rows: String,
) -> napi::Result<String> {
    run(move || {
        let summary = crate::js::from_json(&summary)?;
        let rows = crate::js::from_json(&rows)?;
        let out = port::normalize_tokscale_model_component_summary(summary, rows)?;
        crate::js::to_json(&out)
    })
}

/// `hasDisjointReasoning`.
#[napi(js_name = "hasDisjointReasoning")]
pub fn has_disjoint_reasoning(client: String) -> napi::Result<String> {
    run(move || {
        let client = crate::js::from_json(&client)?;
        let out = port::has_disjoint_reasoning(client)?;
        crate::js::to_json(&out)
    })
}

/// `sumTokens`.
#[napi(js_name = "sumTokens")]
pub fn sum_tokens(breakdown: String, client: String) -> napi::Result<String> {
    run(move || {
        let breakdown = crate::js::from_json(&breakdown)?;
        let client = crate::js::from_json(&client)?;
        let out = port::sum_tokens(breakdown, client)?;
        crate::js::to_json(&out)
    })
}

/// `sumOutputTokens`.
#[napi(js_name = "sumOutputTokens")]
pub fn sum_output_tokens(breakdown: String, client: String) -> napi::Result<String> {
    run(move || {
        let breakdown = crate::js::from_json(&breakdown)?;
        let client = crate::js::from_json(&client)?;
        let out = port::sum_output_tokens(breakdown, client)?;
        crate::js::to_json(&out)
    })
}

/// `parseGraphResult`.
#[napi(js_name = "parseGraphResult")]
pub fn parse_graph_result(raw: String) -> napi::Result<String> {
    run(move || {
        let raw = crate::js::from_json(&raw)?;
        let out = port::parse_graph_result(raw)?;
        crate::js::to_json(&out)
    })
}

/// `computeIntensities`.
#[napi(js_name = "computeIntensities")]
pub fn compute_intensities(days: String) -> napi::Result<String> {
    run(move || {
        let days = crate::js::from_json(&days)?;
        let out = port::compute_intensities(days)?;
        crate::js::to_json(&out)
    })
}

/// `dayKeyAddDays`.
#[napi(js_name = "dayKeyAddDays")]
pub fn day_key_add_days(key: String, delta: String) -> napi::Result<String> {
    run(move || {
        let key = crate::js::from_json(&key)?;
        let delta = crate::js::from_json(&delta)?;
        let out = port::day_key_add_days(key, delta)?;
        crate::js::to_json(&out)
    })
}

/// `computeStreaks`.
#[napi(js_name = "computeStreaks")]
pub fn compute_streaks(days: String, today_key: String) -> napi::Result<String> {
    run(move || {
        let days = crate::js::from_json(&days)?;
        let today_key = crate::js::from_json(&today_key)?;
        let out = port::compute_streaks(days, today_key)?;
        crate::js::to_json(&out)
    })
}

/// `monthlyRollup`.
#[napi(js_name = "monthlyRollup")]
pub fn monthly_rollup(days: String) -> napi::Result<String> {
    run(move || {
        let days = crate::js::from_json(&days)?;
        let out = port::monthly_rollup(days)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeHistory`.
#[napi(js_name = "normalizeHistory")]
pub fn normalize_history(graph_data: String, options: String) -> napi::Result<String> {
    run(move || {
        let graph_data = crate::js::from_json(&graph_data)?;
        let options = crate::js::from_json(&options)?;
        let out = port::normalize_history(graph_data, options)?;
        crate::js::to_json(&out)
    })
}

/// `mergeDailyMaps`.
#[napi(js_name = "mergeDailyMaps")]
pub fn merge_daily_maps(histories: String) -> napi::Result<String> {
    run(move || {
        let histories = crate::js::from_json(&histories)?;
        let out = port::merge_daily_maps(histories)?;
        crate::js::to_json(&out)
    })
}

/// `mergeHistories`.
#[napi(js_name = "mergeHistories")]
pub fn merge_histories(histories: String, options: String) -> napi::Result<String> {
    run(move || {
        let histories = crate::js::from_json(&histories)?;
        let options = crate::js::from_json(&options)?;
        let out = port::merge_histories(histories, options)?;
        crate::js::to_json(&out)
    })
}

/// `coerceHistory`.
#[napi(js_name = "coerceHistory")]
pub fn coerce_history(raw: String) -> napi::Result<String> {
    run(move || {
        let raw = crate::js::from_json(&raw)?;
        let out = port::coerce_history(raw)?;
        crate::js::to_json(&out)
    })
}

/// `historyPreview`.
#[napi(js_name = "historyPreview")]
pub fn history_preview(history: String, options: String) -> napi::Result<String> {
    run(move || {
        let history = crate::js::from_json(&history)?;
        let options = crate::js::from_json(&options)?;
        let out = port::history_preview(history, options)?;
        crate::js::to_json(&out)
    })
}

/// `historyRevision`.
#[napi(js_name = "historyRevision")]
pub fn history_revision(history: String) -> napi::Result<String> {
    run(move || {
        let history = crate::js::from_json(&history)?;
        let out = port::history_revision(history)?;
        crate::js::to_json(&out)
    })
}

/// `deviceHistoryRevision`.
#[napi(js_name = "deviceHistoryRevision")]
pub fn device_history_revision(devices: String) -> napi::Result<String> {
    run(move || {
        let devices = crate::js::from_json(&devices)?;
        let out = port::device_history_revision(devices)?;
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

static S_NUM_0: wire::Schema = wire::Schema::Dyn;
static S_NUM_OUT: wire::Schema = wire::Schema::Dyn;

/// `num` over the binary wire.
#[napi(js_name = "numWire")]
pub fn num_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_NUM_0)?;
        let out = &port::num(value)?;
        wire::write_value(w, out, &S_NUM_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_TOKSCALE_CLIENT_NAME_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_TOKSCALE_CLIENT_NAME_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeTokscaleClientName` over the binary wire.
#[napi(js_name = "normalizeTokscaleClientNameWire")]
pub fn normalize_tokscale_client_name_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_NORMALIZE_TOKSCALE_CLIENT_NAME_0)?;
        let out = &port::normalize_tokscale_client_name(value)?;
        wire::write_value(w, out, &S_NORMALIZE_TOKSCALE_CLIENT_NAME_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_TOKSCALE_MODEL_NAME_FOR_CLIENT_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_TOKSCALE_MODEL_NAME_FOR_CLIENT_1: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_TOKSCALE_MODEL_NAME_FOR_CLIENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeTokscaleModelNameForClient` over the binary wire.
#[napi(js_name = "normalizeTokscaleModelNameForClientWire")]
pub fn normalize_tokscale_model_name_for_client_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_NORMALIZE_TOKSCALE_MODEL_NAME_FOR_CLIENT_0)?;
        let client: Value = wire::read_value(r, &S_NORMALIZE_TOKSCALE_MODEL_NAME_FOR_CLIENT_1)?;
        let out = &port::normalize_tokscale_model_name_for_client(value, client)?;
        wire::write_value(w, out, &S_NORMALIZE_TOKSCALE_MODEL_NAME_FOR_CLIENT_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_TOKSCALE_MODEL_COMPONENT_SUMMARY_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_TOKSCALE_MODEL_COMPONENT_SUMMARY_1: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_TOKSCALE_MODEL_COMPONENT_SUMMARY_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeTokscaleModelComponentSummary` over the binary wire.
#[napi(js_name = "normalizeTokscaleModelComponentSummaryWire")]
pub fn normalize_tokscale_model_component_summary_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let summary: Value = wire::read_value(r, &S_NORMALIZE_TOKSCALE_MODEL_COMPONENT_SUMMARY_0)?;
        let rows: Value = wire::read_value(r, &S_NORMALIZE_TOKSCALE_MODEL_COMPONENT_SUMMARY_1)?;
        let out = &port::normalize_tokscale_model_component_summary(summary, rows)?;
        wire::write_value(w, out, &S_NORMALIZE_TOKSCALE_MODEL_COMPONENT_SUMMARY_OUT)?;
        Ok(())
    })
}

static S_HAS_DISJOINT_REASONING_0: wire::Schema = wire::Schema::Dyn;
static S_HAS_DISJOINT_REASONING_OUT: wire::Schema = wire::Schema::Dyn;

/// `hasDisjointReasoning` over the binary wire.
#[napi(js_name = "hasDisjointReasoningWire")]
pub fn has_disjoint_reasoning_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let client: Value = wire::read_value(r, &S_HAS_DISJOINT_REASONING_0)?;
        let out = &port::has_disjoint_reasoning(client)?;
        wire::write_value(w, out, &S_HAS_DISJOINT_REASONING_OUT)?;
        Ok(())
    })
}

static S_SUM_TOKENS_0: wire::Schema = wire::Schema::Dyn;
static S_SUM_TOKENS_OUT: wire::Schema = wire::Schema::Dyn;

/// `sumTokens` over the binary wire.
#[napi(js_name = "sumTokensWire")]
pub fn sum_tokens_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let breakdown: Value = wire::read_value(r, &S_SUM_TOKENS_0)?;
        let client: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::sum_tokens(breakdown, client)?;
        wire::write_value(w, out, &S_SUM_TOKENS_OUT)?;
        Ok(())
    })
}

static S_SUM_OUTPUT_TOKENS_0: wire::Schema = wire::Schema::Dyn;
static S_SUM_OUTPUT_TOKENS_OUT: wire::Schema = wire::Schema::Dyn;

/// `sumOutputTokens` over the binary wire.
#[napi(js_name = "sumOutputTokensWire")]
pub fn sum_output_tokens_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let breakdown: Value = wire::read_value(r, &S_SUM_OUTPUT_TOKENS_0)?;
        let client: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::sum_output_tokens(breakdown, client)?;
        wire::write_value(w, out, &S_SUM_OUTPUT_TOKENS_OUT)?;
        Ok(())
    })
}

static S_PARSE_GRAPH_RESULT_0: wire::Schema = wire::Schema::Dyn;
static S_PARSE_GRAPH_RESULT_OUT: wire::Schema = wire::Schema::Dyn;

/// `parseGraphResult` over the binary wire.
#[napi(js_name = "parseGraphResultWire")]
pub fn parse_graph_result_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let raw: Value = wire::read_value(r, &S_PARSE_GRAPH_RESULT_0)?;
        let out = &port::parse_graph_result(raw)?;
        wire::write_value(w, out, &S_PARSE_GRAPH_RESULT_OUT)?;
        Ok(())
    })
}

static S_COMPUTE_INTENSITIES_0: wire::Schema = wire::Schema::Dyn;
static S_COMPUTE_INTENSITIES_OUT: wire::Schema = wire::Schema::Dyn;

/// `computeIntensities` over the binary wire.
#[napi(js_name = "computeIntensitiesWire")]
pub fn compute_intensities_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let days: Value = wire::read_value(r, &S_COMPUTE_INTENSITIES_0)?;
        let out = &port::compute_intensities(days)?;
        wire::write_value(w, out, &S_COMPUTE_INTENSITIES_OUT)?;
        Ok(())
    })
}

static S_DAY_KEY_ADD_DAYS_0: wire::Schema = wire::Schema::Dyn;
static S_DAY_KEY_ADD_DAYS_1: wire::Schema = wire::Schema::Dyn;
static S_DAY_KEY_ADD_DAYS_OUT: wire::Schema = wire::Schema::Dyn;

/// `dayKeyAddDays` over the binary wire.
#[napi(js_name = "dayKeyAddDaysWire")]
pub fn day_key_add_days_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let key: Value = wire::read_value(r, &S_DAY_KEY_ADD_DAYS_0)?;
        let delta: Value = wire::read_value(r, &S_DAY_KEY_ADD_DAYS_1)?;
        let out = &port::day_key_add_days(key, delta)?;
        wire::write_value(w, out, &S_DAY_KEY_ADD_DAYS_OUT)?;
        Ok(())
    })
}

static S_COMPUTE_STREAKS_0: wire::Schema = wire::Schema::Dyn;
static S_COMPUTE_STREAKS_1: wire::Schema = wire::Schema::Dyn;
static S_COMPUTE_STREAKS_OUT: wire::Schema = wire::Schema::Dyn;

/// `computeStreaks` over the binary wire.
#[napi(js_name = "computeStreaksWire")]
pub fn compute_streaks_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let days: Value = wire::read_value(r, &S_COMPUTE_STREAKS_0)?;
        let today_key: Value = wire::read_value(r, &S_COMPUTE_STREAKS_1)?;
        let out = &port::compute_streaks(days, today_key)?;
        wire::write_value(w, out, &S_COMPUTE_STREAKS_OUT)?;
        Ok(())
    })
}

static S_MONTHLY_ROLLUP_0: wire::Schema = wire::Schema::Dyn;
static S_MONTHLY_ROLLUP_OUT: wire::Schema = wire::Schema::Dyn;

/// `monthlyRollup` over the binary wire.
#[napi(js_name = "monthlyRollupWire")]
pub fn monthly_rollup_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let days: Value = wire::read_value(r, &S_MONTHLY_ROLLUP_0)?;
        let out = &port::monthly_rollup(days)?;
        wire::write_value(w, out, &S_MONTHLY_ROLLUP_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_HISTORY_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_HISTORY_1: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_HISTORY_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeHistory` over the binary wire.
#[napi(js_name = "normalizeHistoryWire")]
pub fn normalize_history_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let graph_data: Value = wire::read_value(r, &S_NORMALIZE_HISTORY_0)?;
        let options: Value = wire::read_value(r, &S_NORMALIZE_HISTORY_1)?;
        let out = &port::normalize_history(graph_data, options)?;
        wire::write_value(w, out, &S_NORMALIZE_HISTORY_OUT)?;
        Ok(())
    })
}

static S_MERGE_DAILY_MAPS_0: wire::Schema = wire::Schema::Dyn;
static S_MERGE_DAILY_MAPS_OUT: wire::Schema = wire::Schema::Dyn;

/// `mergeDailyMaps` over the binary wire.
#[napi(js_name = "mergeDailyMapsWire")]
pub fn merge_daily_maps_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let histories: Value = wire::read_value(r, &S_MERGE_DAILY_MAPS_0)?;
        let out = &port::merge_daily_maps(histories)?;
        wire::write_value(w, out, &S_MERGE_DAILY_MAPS_OUT)?;
        Ok(())
    })
}

static S_MERGE_HISTORIES_0: wire::Schema = wire::Schema::Dyn;
static S_MERGE_HISTORIES_1: wire::Schema = wire::Schema::Dyn;
static S_MERGE_HISTORIES_OUT: wire::Schema = wire::Schema::Dyn;

/// `mergeHistories` over the binary wire.
#[napi(js_name = "mergeHistoriesWire")]
pub fn merge_histories_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let histories: Value = wire::read_value(r, &S_MERGE_HISTORIES_0)?;
        let options: Value = wire::read_value(r, &S_MERGE_HISTORIES_1)?;
        let out = &port::merge_histories(histories, options)?;
        wire::write_value(w, out, &S_MERGE_HISTORIES_OUT)?;
        Ok(())
    })
}

static S_COERCE_HISTORY_0: wire::Schema = wire::Schema::Dyn;
static S_COERCE_HISTORY_OUT: wire::Schema = wire::Schema::Dyn;

/// `coerceHistory` over the binary wire.
#[napi(js_name = "coerceHistoryWire")]
pub fn coerce_history_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let raw: Value = wire::read_value(r, &S_COERCE_HISTORY_0)?;
        let out = &port::coerce_history(raw)?;
        wire::write_value(w, out, &S_COERCE_HISTORY_OUT)?;
        Ok(())
    })
}

static S_HISTORY_PREVIEW_0: wire::Schema = wire::Schema::Dyn;
static S_HISTORY_PREVIEW_1: wire::Schema = wire::Schema::Dyn;
static S_HISTORY_PREVIEW_OUT: wire::Schema = wire::Schema::Dyn;

/// `historyPreview` over the binary wire.
#[napi(js_name = "historyPreviewWire")]
pub fn history_preview_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let history: Value = wire::read_value(r, &S_HISTORY_PREVIEW_0)?;
        let options: Value = wire::read_value(r, &S_HISTORY_PREVIEW_1)?;
        let out = &port::history_preview(history, options)?;
        wire::write_value(w, out, &S_HISTORY_PREVIEW_OUT)?;
        Ok(())
    })
}

static S_HISTORY_REVISION_0: wire::Schema = wire::Schema::Dyn;
static S_HISTORY_REVISION_OUT: wire::Schema = wire::Schema::Dyn;

/// `historyRevision` over the binary wire.
#[napi(js_name = "historyRevisionWire")]
pub fn history_revision_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let history: Value = wire::read_value(r, &S_HISTORY_REVISION_0)?;
        let out = &port::history_revision(history)?;
        wire::write_value(w, out, &S_HISTORY_REVISION_OUT)?;
        Ok(())
    })
}

static S_DEVICE_HISTORY_REVISION_0: wire::Schema = wire::Schema::Dyn;
static S_DEVICE_HISTORY_REVISION_OUT: wire::Schema = wire::Schema::Dyn;

/// `deviceHistoryRevision` over the binary wire.
#[napi(js_name = "deviceHistoryRevisionWire")]
pub fn device_history_revision_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let devices: Value = wire::read_value(r, &S_DEVICE_HISTORY_REVISION_0)?;
        let out = &port::device_history_revision(devices)?;
        wire::write_value(w, out, &S_DEVICE_HISTORY_REVISION_OUT)?;
        Ok(())
    })
}
