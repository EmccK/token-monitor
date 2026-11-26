//! JS bindings for `rust/shims/currency.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `normalizeCurrency`.
#[napi(js_name = "normalizeCurrency")]
pub fn normalize_currency(value: String, fallback: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let fallback = crate::js::from_json(&fallback)?;
        let out = port::normalize_currency(value, fallback)?;
        crate::js::to_json(&out)
    })
}

/// `convertUsd`.
#[napi(js_name = "convertUsd")]
pub fn convert_usd(value: String, currency: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let currency = crate::js::from_json(&currency)?;
        let out = port::convert_usd(value, currency)?;
        crate::js::to_json(&out)
    })
}

/// `currencyFractionDigits`.
#[napi(js_name = "currencyFractionDigits")]
pub fn currency_fraction_digits(currency: String) -> napi::Result<String> {
    run(move || {
        let currency = crate::js::from_json(&currency)?;
        let out = port::currency_fraction_digits(currency)?;
        crate::js::to_json(&out)
    })
}

/// `formatCurrencyFromUsd`.
#[napi(js_name = "formatCurrencyFromUsd")]
pub fn format_currency_from_usd(value: String, currency: String) -> napi::Result<String> {
    run(move || {
        let value = crate::js::from_json(&value)?;
        let currency = crate::js::from_json(&currency)?;
        let out = port::format_currency_from_usd(value, currency)?;
        crate::js::to_json(&out)
    })
}

/// `configureRates`.
#[napi(js_name = "configureRates")]
pub fn configure_rates(map: String) -> napi::Result<String> {
    run(move || {
        let map = crate::js::from_json(&map)?;
        let out = port::configure_rates(map)?;
        crate::js::to_json(&out)
    })
}

/// `resolveEffectiveRates`.
#[napi(js_name = "resolveEffectiveRates")]
pub fn resolve_effective_rates(fetched: String, overrides: String) -> napi::Result<String> {
    run(move || {
        let fetched = crate::js::from_json(&fetched)?;
        let overrides = crate::js::from_json(&overrides)?;
        let out = port::resolve_effective_rates(fetched, overrides)?;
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

static S_NORMALIZE_CURRENCY_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_CURRENCY_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeCurrency` over the binary wire.
#[napi(js_name = "normalizeCurrencyWire")]
pub fn normalize_currency_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_NORMALIZE_CURRENCY_0)?;
        let fallback: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::normalize_currency(value, fallback)?;
        wire::write_value(w, out, &S_NORMALIZE_CURRENCY_OUT)?;
        Ok(())
    })
}

static S_CONVERT_USD_0: wire::Schema = wire::Schema::Dyn;
static S_CONVERT_USD_OUT: wire::Schema = wire::Schema::Dyn;

/// `convertUsd` over the binary wire.
#[napi(js_name = "convertUsdWire")]
pub fn convert_usd_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_CONVERT_USD_0)?;
        let currency: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::convert_usd(value, currency)?;
        wire::write_value(w, out, &S_CONVERT_USD_OUT)?;
        Ok(())
    })
}

static S_CURRENCY_FRACTION_DIGITS_0: wire::Schema = wire::Schema::Dyn;
static S_CURRENCY_FRACTION_DIGITS_OUT: wire::Schema = wire::Schema::Dyn;

/// `currencyFractionDigits` over the binary wire.
#[napi(js_name = "currencyFractionDigitsWire")]
pub fn currency_fraction_digits_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let currency: Value = wire::read_value(r, &S_CURRENCY_FRACTION_DIGITS_0)?;
        let out = &port::currency_fraction_digits(currency)?;
        wire::write_value(w, out, &S_CURRENCY_FRACTION_DIGITS_OUT)?;
        Ok(())
    })
}

static S_FORMAT_CURRENCY_FROM_USD_0: wire::Schema = wire::Schema::Dyn;
static S_FORMAT_CURRENCY_FROM_USD_OUT: wire::Schema = wire::Schema::Dyn;

/// `formatCurrencyFromUsd` over the binary wire.
#[napi(js_name = "formatCurrencyFromUsdWire")]
pub fn format_currency_from_usd_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: Value = wire::read_value(r, &S_FORMAT_CURRENCY_FROM_USD_0)?;
        let currency: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::format_currency_from_usd(value, currency)?;
        wire::write_value(w, out, &S_FORMAT_CURRENCY_FROM_USD_OUT)?;
        Ok(())
    })
}

static S_CONFIGURE_RATES_0: wire::Schema = wire::Schema::Dyn;
static S_CONFIGURE_RATES_OUT: wire::Schema = wire::Schema::Dyn;

/// `configureRates` over the binary wire.
#[napi(js_name = "configureRatesWire")]
pub fn configure_rates_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let map: Value = wire::read_value(r, &S_CONFIGURE_RATES_0)?;
        let out = &port::configure_rates(map)?;
        wire::write_value(w, out, &S_CONFIGURE_RATES_OUT)?;
        Ok(())
    })
}

static S_RESOLVE_EFFECTIVE_RATES_OUT: wire::Schema = wire::Schema::Dyn;

/// `resolveEffectiveRates` over the binary wire.
#[napi(js_name = "resolveEffectiveRatesWire")]
pub fn resolve_effective_rates_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let fetched: Option<Value> = wire::read_dyn_opt(r)?;
        let overrides: Option<Value> = wire::read_dyn_opt(r)?;
        let out = &port::resolve_effective_rates(fetched, overrides)?;
        wire::write_value(w, out, &S_RESOLVE_EFFECTIVE_RATES_OUT)?;
        Ok(())
    })
}
