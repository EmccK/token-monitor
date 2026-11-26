//! JS bindings for `rust/shims/subscriptionDisplay.js`: generated from the signatures in `port.rs` by rust-anything.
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

/// `intervals`.
#[napi(js_name = "intervals")]
pub fn intervals() -> napi::Result<String> {
    run(move || {
        let out = port::intervals()?;
        crate::js::to_json(&out)
    })
}

/// `kinds`.
#[napi(js_name = "kinds")]
pub fn kinds() -> napi::Result<String> {
    run(move || {
        let out = port::kinds()?;
        crate::js::to_json(&out)
    })
}

/// `activeSubscriptions`.
#[napi(js_name = "activeSubscriptions")]
pub fn active_subscriptions(subscriptions: String, today: String) -> napi::Result<String> {
    run(move || {
        let subscriptions = crate::js::from_json(&subscriptions)?;
        let today = crate::js::from_json(&today)?;
        let out = port::active_subscriptions(subscriptions, today)?;
        crate::js::to_json(&out)
    })
}

/// `addMonthsAnchored`.
#[napi(js_name = "addMonthsAnchored")]
pub fn add_months_anchored(anchor: String, months_to_add: String) -> napi::Result<String> {
    run(move || {
        let anchor = crate::js::from_json(&anchor)?;
        let months_to_add = crate::js::from_json(&months_to_add)?;
        let out = port::add_months_anchored(anchor, months_to_add)?;
        crate::js::to_json(&out)
    })
}

/// `amountUnits`.
#[napi(js_name = "amountUnits")]
pub fn amount_units(subscription: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let out = port::amount_units(subscription)?;
        crate::js::to_json(&out)
    })
}

/// `amountUsd`.
#[napi(js_name = "amountUsd")]
pub fn amount_usd(subscription: String, currency_api: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let currency_api = crate::js::from_json(&currency_api)?;
        let out = port::amount_usd(subscription, currency_api)?;
        crate::js::to_json(&out)
    })
}

/// `bindingFromAccount`.
#[napi(js_name = "bindingFromAccount")]
pub fn binding_from_account(account: String) -> napi::Result<String> {
    run(move || {
        let account = crate::js::from_json(&account)?;
        let out = port::binding_from_account(account)?;
        crate::js::to_json(&out)
    })
}

/// `convertMinor`.
#[napi(js_name = "convertMinor")]
pub fn convert_minor(
    amount_minor: String,
    from_currency: String,
    to_currency: String,
    currency_api: String,
) -> napi::Result<String> {
    run(move || {
        let amount_minor = crate::js::from_json(&amount_minor)?;
        let from_currency = crate::js::from_json(&from_currency)?;
        let to_currency = crate::js::from_json(&to_currency)?;
        let currency_api = crate::js::from_json(&currency_api)?;
        let out = port::convert_minor(amount_minor, from_currency, to_currency, currency_api)?;
        crate::js::to_json(&out)
    })
}

/// `coverageEndDate`.
#[napi(js_name = "coverageEndDate")]
pub fn coverage_end_date(subscription: String, today: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let today = crate::js::from_json(&today)?;
        let out = port::coverage_end_date(subscription, today)?;
        crate::js::to_json(&out)
    })
}

/// `coverageStopDate`.
#[napi(js_name = "coverageStopDate")]
pub fn coverage_stop_date(subscription: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let out = port::coverage_stop_date(subscription)?;
        crate::js::to_json(&out)
    })
}

/// `daysBetween`.
#[napi(js_name = "daysBetween")]
pub fn days_between(from_date: String, to_date: String) -> napi::Result<String> {
    run(move || {
        let from_date = crate::js::from_json(&from_date)?;
        let to_date = crate::js::from_json(&to_date)?;
        let out = port::days_between(from_date, to_date)?;
        crate::js::to_json(&out)
    })
}

/// `daysUntilRenewal`.
#[napi(js_name = "daysUntilRenewal")]
pub fn days_until_renewal(subscription: String, today: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let today = crate::js::from_json(&today)?;
        let out = port::days_until_renewal(subscription, today)?;
        crate::js::to_json(&out)
    })
}

/// `elapsedPeriods`.
#[napi(js_name = "elapsedPeriods")]
pub fn elapsed_periods(subscription: String, today: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let today = crate::js::from_json(&today)?;
        let out = port::elapsed_periods(subscription, today)?;
        crate::js::to_json(&out)
    })
}

/// `emptySubscriptionDocument`.
#[napi(js_name = "emptySubscriptionDocument")]
pub fn empty_subscription_document() -> napi::Result<String> {
    run(move || {
        let out = port::empty_subscription_document()?;
        crate::js::to_json(&out)
    })
}

/// `firstTopUpDate`.
#[napi(js_name = "firstTopUpDate")]
pub fn first_top_up_date(record: String) -> napi::Result<String> {
    run(move || {
        let record = crate::js::from_json(&record)?;
        let out = port::first_top_up_date(record)?;
        crate::js::to_json(&out)
    })
}

/// `intervalMonths`.
#[napi(js_name = "intervalMonths")]
pub fn interval_months(subscription: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let out = port::interval_months(subscription)?;
        crate::js::to_json(&out)
    })
}

/// `isBalanceOnlyAccount`.
#[napi(js_name = "isBalanceOnlyAccount")]
pub fn is_balance_only_account(provider: String) -> napi::Result<String> {
    run(move || {
        let provider = crate::js::from_json(&provider)?;
        let out = port::is_balance_only_account(provider)?;
        crate::js::to_json(&out)
    })
}

/// `isStaleSubscriptionWrite`.
#[napi(js_name = "isStaleSubscriptionWrite")]
pub fn is_stale_subscription_write(
    stored: String,
    base_updated_at: String,
) -> napi::Result<String> {
    run(move || {
        let stored = crate::js::from_json(&stored)?;
        let base_updated_at = crate::js::from_json(&base_updated_at)?;
        let out = port::is_stale_subscription_write(stored, base_updated_at)?;
        crate::js::to_json(&out)
    })
}

/// `isTopUp`.
#[napi(js_name = "isTopUp")]
pub fn is_top_up(record: String) -> napi::Result<String> {
    run(move || {
        let record = crate::js::from_json(&record)?;
        let out = port::is_top_up(record)?;
        crate::js::to_json(&out)
    })
}

/// `lastTopUp`.
#[napi(js_name = "lastTopUp")]
pub fn last_top_up(record: String) -> napi::Result<String> {
    run(move || {
        let record = crate::js::from_json(&record)?;
        let out = port::last_top_up(record)?;
        crate::js::to_json(&out)
    })
}

/// `matchProviderAccount`.
#[napi(js_name = "matchProviderAccount")]
pub fn match_provider_account(subscription: String, providers: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let providers = crate::js::from_json(&providers)?;
        let out = port::match_provider_account(subscription, providers)?;
        crate::js::to_json(&out)
    })
}

/// `monthlyAmountUsd`.
#[napi(js_name = "monthlyAmountUsd")]
pub fn monthly_amount_usd(
    subscription: String,
    currency_api: String,
    today: String,
) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let currency_api = crate::js::from_json(&currency_api)?;
        let today = crate::js::from_json(&today)?;
        let out = port::monthly_amount_usd(subscription, currency_api, today)?;
        crate::js::to_json(&out)
    })
}

/// `monthlyTotalUsd`.
#[napi(js_name = "monthlyTotalUsd")]
pub fn monthly_total_usd(
    subscriptions: String,
    currency_api: String,
    today: String,
) -> napi::Result<String> {
    run(move || {
        let subscriptions = crate::js::from_json(&subscriptions)?;
        let currency_api = crate::js::from_json(&currency_api)?;
        let today = crate::js::from_json(&today)?;
        let out = port::monthly_total_usd(subscriptions, currency_api, today)?;
        crate::js::to_json(&out)
    })
}

/// `needsRebinding`.
#[napi(js_name = "needsRebinding")]
pub fn needs_rebinding(subscription: String, providers: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let providers = crate::js::from_json(&providers)?;
        let out = port::needs_rebinding(subscription, providers)?;
        crate::js::to_json(&out)
    })
}

/// `nextRenewalDate`.
#[napi(js_name = "nextRenewalDate")]
pub fn next_renewal_date(subscription: String, today: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let today = crate::js::from_json(&today)?;
        let out = port::next_renewal_date(subscription, today)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeSubscription`.
#[napi(js_name = "normalizeSubscription")]
pub fn normalize_subscription(input: String, options: String) -> napi::Result<String> {
    run(move || {
        let input = crate::js::from_json(&input)?;
        let options = crate::js::from_json(&options)?;
        let out = port::normalize_subscription(input, options)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeSubscriptions`.
#[napi(js_name = "normalizeSubscriptions")]
pub fn normalize_subscriptions(input: String, options: String) -> napi::Result<String> {
    run(move || {
        let input = crate::js::from_json(&input)?;
        let options = crate::js::from_json(&options)?;
        let out = port::normalize_subscriptions(input, options)?;
        crate::js::to_json(&out)
    })
}

/// `normalizeTopUps`.
#[napi(js_name = "normalizeTopUps")]
pub fn normalize_top_ups(input: String) -> napi::Result<String> {
    run(move || {
        let input = crate::js::from_json(&input)?;
        let out = port::normalize_top_ups(input)?;
        crate::js::to_json(&out)
    })
}

/// `paidToDateMinor`.
#[napi(js_name = "paidToDateMinor")]
pub fn paid_to_date_minor(subscription: String, today: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let today = crate::js::from_json(&today)?;
        let out = port::paid_to_date_minor(subscription, today)?;
        crate::js::to_json(&out)
    })
}

/// `providerRollup`.
#[napi(js_name = "providerRollup")]
pub fn provider_rollup(
    subscriptions: String,
    provider_id: String,
    currency_api: String,
    today: String,
) -> napi::Result<String> {
    run(move || {
        let subscriptions = crate::js::from_json(&subscriptions)?;
        let provider_id = crate::js::from_json(&provider_id)?;
        let currency_api = crate::js::from_json(&currency_api)?;
        let today = crate::js::from_json(&today)?;
        let out = port::provider_rollup(subscriptions, provider_id, currency_api, today)?;
        crate::js::to_json(&out)
    })
}

/// `subscribedMonths`.
#[napi(js_name = "subscribedMonths")]
pub fn subscribed_months(subscription: String, today: String) -> napi::Result<String> {
    run(move || {
        let subscription = crate::js::from_json(&subscription)?;
        let today = crate::js::from_json(&today)?;
        let out = port::subscribed_months(subscription, today)?;
        crate::js::to_json(&out)
    })
}

/// `subscriptionDocument`.
#[napi(js_name = "subscriptionDocument")]
pub fn subscription_document(subscriptions: String, options: String) -> napi::Result<String> {
    run(move || {
        let subscriptions = crate::js::from_json(&subscriptions)?;
        let options = crate::js::from_json(&options)?;
        let out = port::subscription_document(subscriptions, options)?;
        crate::js::to_json(&out)
    })
}

/// `todayString`.
#[napi(js_name = "todayString")]
pub fn today_string(now: String) -> napi::Result<String> {
    run(move || {
        let now = crate::js::from_json(&now)?;
        let out = port::today_string(now)?;
        crate::js::to_json(&out)
    })
}

/// `topUpEntries`.
#[napi(js_name = "topUpEntries")]
pub fn top_up_entries(record: String) -> napi::Result<String> {
    run(move || {
        let record = crate::js::from_json(&record)?;
        let out = port::top_up_entries(record)?;
        crate::js::to_json(&out)
    })
}

/// `topUpMonthMinor`.
#[napi(js_name = "topUpMonthMinor")]
pub fn top_up_month_minor(record: String, today: String) -> napi::Result<String> {
    run(move || {
        let record = crate::js::from_json(&record)?;
        let today = crate::js::from_json(&today)?;
        let out = port::top_up_month_minor(record, today)?;
        crate::js::to_json(&out)
    })
}

/// `topUpProjection`.
#[napi(js_name = "topUpProjection")]
pub fn top_up_projection(
    record: String,
    balance_amount: String,
    today: String,
    options: String,
) -> napi::Result<String> {
    run(move || {
        let record = crate::js::from_json(&record)?;
        let balance_amount = crate::js::from_json(&balance_amount)?;
        let today = crate::js::from_json(&today)?;
        let options = crate::js::from_json(&options)?;
        let out = port::top_up_projection(record, balance_amount, today, options)?;
        crate::js::to_json(&out)
    })
}

/// `topUpTotalMinor`.
#[napi(js_name = "topUpTotalMinor")]
pub fn top_up_total_minor(record: String) -> napi::Result<String> {
    run(move || {
        let record = crate::js::from_json(&record)?;
        let out = port::top_up_total_minor(record)?;
        crate::js::to_json(&out)
    })
}

/// `valueMultiple`.
#[napi(js_name = "valueMultiple")]
pub fn value_multiple(monthly_usd: String, usage_cost_usd: String) -> napi::Result<String> {
    run(move || {
        let monthly_usd = crate::js::from_json(&monthly_usd)?;
        let usage_cost_usd = crate::js::from_json(&usage_cost_usd)?;
        let out = port::value_multiple(monthly_usd, usage_cost_usd)?;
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

static S_INTERVALS_OUT: wire::Schema = wire::Schema::Dyn;

/// `intervals` over the binary wire.
#[napi(js_name = "intervalsWire")]
pub fn intervals_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::intervals()?;
        wire::write_value(w, out, &S_INTERVALS_OUT)?;
        Ok(())
    })
}

static S_KINDS_OUT: wire::Schema = wire::Schema::Dyn;

/// `kinds` over the binary wire.
#[napi(js_name = "kindsWire")]
pub fn kinds_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::kinds()?;
        wire::write_value(w, out, &S_KINDS_OUT)?;
        Ok(())
    })
}

static S_ACTIVE_SUBSCRIPTIONS_0: wire::Schema = wire::Schema::Dyn;
static S_ACTIVE_SUBSCRIPTIONS_1: wire::Schema = wire::Schema::Dyn;
static S_ACTIVE_SUBSCRIPTIONS_OUT: wire::Schema = wire::Schema::Dyn;

/// `activeSubscriptions` over the binary wire.
#[napi(js_name = "activeSubscriptionsWire")]
pub fn active_subscriptions_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscriptions: serde_json::Value = wire::read_value(r, &S_ACTIVE_SUBSCRIPTIONS_0)?;
        let today: serde_json::Value = wire::read_value(r, &S_ACTIVE_SUBSCRIPTIONS_1)?;
        let out = &port::active_subscriptions(subscriptions, today)?;
        wire::write_value(w, out, &S_ACTIVE_SUBSCRIPTIONS_OUT)?;
        Ok(())
    })
}

static S_ADD_MONTHS_ANCHORED_0: wire::Schema = wire::Schema::Dyn;
static S_ADD_MONTHS_ANCHORED_1: wire::Schema = wire::Schema::Dyn;
static S_ADD_MONTHS_ANCHORED_OUT: wire::Schema = wire::Schema::Dyn;

/// `addMonthsAnchored` over the binary wire.
#[napi(js_name = "addMonthsAnchoredWire")]
pub fn add_months_anchored_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let anchor: serde_json::Value = wire::read_value(r, &S_ADD_MONTHS_ANCHORED_0)?;
        let months_to_add: serde_json::Value = wire::read_value(r, &S_ADD_MONTHS_ANCHORED_1)?;
        let out = &port::add_months_anchored(anchor, months_to_add)?;
        wire::write_value(w, out, &S_ADD_MONTHS_ANCHORED_OUT)?;
        Ok(())
    })
}

static S_AMOUNT_UNITS_0: wire::Schema = wire::Schema::Dyn;
static S_AMOUNT_UNITS_OUT: wire::Schema = wire::Schema::Dyn;

/// `amountUnits` over the binary wire.
#[napi(js_name = "amountUnitsWire")]
pub fn amount_units_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_AMOUNT_UNITS_0)?;
        let out = &port::amount_units(subscription)?;
        wire::write_value(w, out, &S_AMOUNT_UNITS_OUT)?;
        Ok(())
    })
}

static S_AMOUNT_USD_0: wire::Schema = wire::Schema::Dyn;
static S_AMOUNT_USD_1: wire::Schema = wire::Schema::Dyn;
static S_AMOUNT_USD_OUT: wire::Schema = wire::Schema::Dyn;

/// `amountUsd` over the binary wire.
#[napi(js_name = "amountUsdWire")]
pub fn amount_usd_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_AMOUNT_USD_0)?;
        let currency_api: serde_json::Value = wire::read_value(r, &S_AMOUNT_USD_1)?;
        let out = &port::amount_usd(subscription, currency_api)?;
        wire::write_value(w, out, &S_AMOUNT_USD_OUT)?;
        Ok(())
    })
}

static S_BINDING_FROM_ACCOUNT_0: wire::Schema = wire::Schema::Dyn;
static S_BINDING_FROM_ACCOUNT_OUT: wire::Schema = wire::Schema::Dyn;

/// `bindingFromAccount` over the binary wire.
#[napi(js_name = "bindingFromAccountWire")]
pub fn binding_from_account_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let account: serde_json::Value = wire::read_value(r, &S_BINDING_FROM_ACCOUNT_0)?;
        let out = &port::binding_from_account(account)?;
        wire::write_value(w, out, &S_BINDING_FROM_ACCOUNT_OUT)?;
        Ok(())
    })
}

static S_CONVERT_MINOR_0: wire::Schema = wire::Schema::Dyn;
static S_CONVERT_MINOR_1: wire::Schema = wire::Schema::Dyn;
static S_CONVERT_MINOR_2: wire::Schema = wire::Schema::Dyn;
static S_CONVERT_MINOR_3: wire::Schema = wire::Schema::Dyn;
static S_CONVERT_MINOR_OUT: wire::Schema = wire::Schema::Dyn;

/// `convertMinor` over the binary wire.
#[napi(js_name = "convertMinorWire")]
pub fn convert_minor_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let amount_minor: serde_json::Value = wire::read_value(r, &S_CONVERT_MINOR_0)?;
        let from_currency: serde_json::Value = wire::read_value(r, &S_CONVERT_MINOR_1)?;
        let to_currency: serde_json::Value = wire::read_value(r, &S_CONVERT_MINOR_2)?;
        let currency_api: serde_json::Value = wire::read_value(r, &S_CONVERT_MINOR_3)?;
        let out = &port::convert_minor(amount_minor, from_currency, to_currency, currency_api)?;
        wire::write_value(w, out, &S_CONVERT_MINOR_OUT)?;
        Ok(())
    })
}

static S_COVERAGE_END_DATE_0: wire::Schema = wire::Schema::Dyn;
static S_COVERAGE_END_DATE_1: wire::Schema = wire::Schema::Dyn;
static S_COVERAGE_END_DATE_OUT: wire::Schema = wire::Schema::Dyn;

/// `coverageEndDate` over the binary wire.
#[napi(js_name = "coverageEndDateWire")]
pub fn coverage_end_date_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_COVERAGE_END_DATE_0)?;
        let today: serde_json::Value = wire::read_value(r, &S_COVERAGE_END_DATE_1)?;
        let out = &port::coverage_end_date(subscription, today)?;
        wire::write_value(w, out, &S_COVERAGE_END_DATE_OUT)?;
        Ok(())
    })
}

static S_COVERAGE_STOP_DATE_0: wire::Schema = wire::Schema::Dyn;
static S_COVERAGE_STOP_DATE_OUT: wire::Schema = wire::Schema::Dyn;

/// `coverageStopDate` over the binary wire.
#[napi(js_name = "coverageStopDateWire")]
pub fn coverage_stop_date_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_COVERAGE_STOP_DATE_0)?;
        let out = &port::coverage_stop_date(subscription)?;
        wire::write_value(w, out, &S_COVERAGE_STOP_DATE_OUT)?;
        Ok(())
    })
}

static S_DAYS_BETWEEN_0: wire::Schema = wire::Schema::Dyn;
static S_DAYS_BETWEEN_1: wire::Schema = wire::Schema::Dyn;
static S_DAYS_BETWEEN_OUT: wire::Schema = wire::Schema::Dyn;

/// `daysBetween` over the binary wire.
#[napi(js_name = "daysBetweenWire")]
pub fn days_between_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let from_date: serde_json::Value = wire::read_value(r, &S_DAYS_BETWEEN_0)?;
        let to_date: serde_json::Value = wire::read_value(r, &S_DAYS_BETWEEN_1)?;
        let out = &port::days_between(from_date, to_date)?;
        wire::write_value(w, out, &S_DAYS_BETWEEN_OUT)?;
        Ok(())
    })
}

static S_DAYS_UNTIL_RENEWAL_0: wire::Schema = wire::Schema::Dyn;
static S_DAYS_UNTIL_RENEWAL_1: wire::Schema = wire::Schema::Dyn;
static S_DAYS_UNTIL_RENEWAL_OUT: wire::Schema = wire::Schema::Dyn;

/// `daysUntilRenewal` over the binary wire.
#[napi(js_name = "daysUntilRenewalWire")]
pub fn days_until_renewal_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_DAYS_UNTIL_RENEWAL_0)?;
        let today: serde_json::Value = wire::read_value(r, &S_DAYS_UNTIL_RENEWAL_1)?;
        let out = &port::days_until_renewal(subscription, today)?;
        wire::write_value(w, out, &S_DAYS_UNTIL_RENEWAL_OUT)?;
        Ok(())
    })
}

static S_ELAPSED_PERIODS_0: wire::Schema = wire::Schema::Dyn;
static S_ELAPSED_PERIODS_1: wire::Schema = wire::Schema::Dyn;
static S_ELAPSED_PERIODS_OUT: wire::Schema = wire::Schema::Dyn;

/// `elapsedPeriods` over the binary wire.
#[napi(js_name = "elapsedPeriodsWire")]
pub fn elapsed_periods_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_ELAPSED_PERIODS_0)?;
        let today: serde_json::Value = wire::read_value(r, &S_ELAPSED_PERIODS_1)?;
        let out = &port::elapsed_periods(subscription, today)?;
        wire::write_value(w, out, &S_ELAPSED_PERIODS_OUT)?;
        Ok(())
    })
}

static S_EMPTY_SUBSCRIPTION_DOCUMENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `emptySubscriptionDocument` over the binary wire.
#[napi(js_name = "emptySubscriptionDocumentWire")]
pub fn empty_subscription_document_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::empty_subscription_document()?;
        wire::write_value(w, out, &S_EMPTY_SUBSCRIPTION_DOCUMENT_OUT)?;
        Ok(())
    })
}

static S_FIRST_TOP_UP_DATE_0: wire::Schema = wire::Schema::Dyn;
static S_FIRST_TOP_UP_DATE_OUT: wire::Schema = wire::Schema::Dyn;

/// `firstTopUpDate` over the binary wire.
#[napi(js_name = "firstTopUpDateWire")]
pub fn first_top_up_date_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let record: serde_json::Value = wire::read_value(r, &S_FIRST_TOP_UP_DATE_0)?;
        let out = &port::first_top_up_date(record)?;
        wire::write_value(w, out, &S_FIRST_TOP_UP_DATE_OUT)?;
        Ok(())
    })
}

static S_INTERVAL_MONTHS_0: wire::Schema = wire::Schema::Dyn;
static S_INTERVAL_MONTHS_OUT: wire::Schema = wire::Schema::Dyn;

/// `intervalMonths` over the binary wire.
#[napi(js_name = "intervalMonthsWire")]
pub fn interval_months_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_INTERVAL_MONTHS_0)?;
        let out = &port::interval_months(subscription)?;
        wire::write_value(w, out, &S_INTERVAL_MONTHS_OUT)?;
        Ok(())
    })
}

static S_IS_BALANCE_ONLY_ACCOUNT_0: wire::Schema = wire::Schema::Dyn;
static S_IS_BALANCE_ONLY_ACCOUNT_OUT: wire::Schema = wire::Schema::Dyn;

/// `isBalanceOnlyAccount` over the binary wire.
#[napi(js_name = "isBalanceOnlyAccountWire")]
pub fn is_balance_only_account_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let provider: serde_json::Value = wire::read_value(r, &S_IS_BALANCE_ONLY_ACCOUNT_0)?;
        let out = &port::is_balance_only_account(provider)?;
        wire::write_value(w, out, &S_IS_BALANCE_ONLY_ACCOUNT_OUT)?;
        Ok(())
    })
}

static S_IS_STALE_SUBSCRIPTION_WRITE_0: wire::Schema = wire::Schema::Dyn;
static S_IS_STALE_SUBSCRIPTION_WRITE_1: wire::Schema = wire::Schema::Dyn;
static S_IS_STALE_SUBSCRIPTION_WRITE_OUT: wire::Schema = wire::Schema::Dyn;

/// `isStaleSubscriptionWrite` over the binary wire.
#[napi(js_name = "isStaleSubscriptionWriteWire")]
pub fn is_stale_subscription_write_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let stored: serde_json::Value = wire::read_value(r, &S_IS_STALE_SUBSCRIPTION_WRITE_0)?;
        let base_updated_at: serde_json::Value =
            wire::read_value(r, &S_IS_STALE_SUBSCRIPTION_WRITE_1)?;
        let out = &port::is_stale_subscription_write(stored, base_updated_at)?;
        wire::write_value(w, out, &S_IS_STALE_SUBSCRIPTION_WRITE_OUT)?;
        Ok(())
    })
}

static S_IS_TOP_UP_0: wire::Schema = wire::Schema::Dyn;
static S_IS_TOP_UP_OUT: wire::Schema = wire::Schema::Dyn;

/// `isTopUp` over the binary wire.
#[napi(js_name = "isTopUpWire")]
pub fn is_top_up_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let record: serde_json::Value = wire::read_value(r, &S_IS_TOP_UP_0)?;
        let out = &port::is_top_up(record)?;
        wire::write_value(w, out, &S_IS_TOP_UP_OUT)?;
        Ok(())
    })
}

static S_LAST_TOP_UP_0: wire::Schema = wire::Schema::Dyn;
static S_LAST_TOP_UP_OUT: wire::Schema = wire::Schema::Dyn;

/// `lastTopUp` over the binary wire.
#[napi(js_name = "lastTopUpWire")]
pub fn last_top_up_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let record: serde_json::Value = wire::read_value(r, &S_LAST_TOP_UP_0)?;
        let out = &port::last_top_up(record)?;
        wire::write_value(w, out, &S_LAST_TOP_UP_OUT)?;
        Ok(())
    })
}

static S_MATCH_PROVIDER_ACCOUNT_0: wire::Schema = wire::Schema::Dyn;
static S_MATCH_PROVIDER_ACCOUNT_1: wire::Schema = wire::Schema::Dyn;
static S_MATCH_PROVIDER_ACCOUNT_OUT: wire::Schema = wire::Schema::Dyn;

/// `matchProviderAccount` over the binary wire.
#[napi(js_name = "matchProviderAccountWire")]
pub fn match_provider_account_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_MATCH_PROVIDER_ACCOUNT_0)?;
        let providers: serde_json::Value = wire::read_value(r, &S_MATCH_PROVIDER_ACCOUNT_1)?;
        let out = &port::match_provider_account(subscription, providers)?;
        wire::write_value(w, out, &S_MATCH_PROVIDER_ACCOUNT_OUT)?;
        Ok(())
    })
}

static S_MONTHLY_AMOUNT_USD_0: wire::Schema = wire::Schema::Dyn;
static S_MONTHLY_AMOUNT_USD_1: wire::Schema = wire::Schema::Dyn;
static S_MONTHLY_AMOUNT_USD_2: wire::Schema = wire::Schema::Dyn;
static S_MONTHLY_AMOUNT_USD_OUT: wire::Schema = wire::Schema::Dyn;

/// `monthlyAmountUsd` over the binary wire.
#[napi(js_name = "monthlyAmountUsdWire")]
pub fn monthly_amount_usd_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_MONTHLY_AMOUNT_USD_0)?;
        let currency_api: serde_json::Value = wire::read_value(r, &S_MONTHLY_AMOUNT_USD_1)?;
        let today: serde_json::Value = wire::read_value(r, &S_MONTHLY_AMOUNT_USD_2)?;
        let out = &port::monthly_amount_usd(subscription, currency_api, today)?;
        wire::write_value(w, out, &S_MONTHLY_AMOUNT_USD_OUT)?;
        Ok(())
    })
}

static S_MONTHLY_TOTAL_USD_0: wire::Schema = wire::Schema::Dyn;
static S_MONTHLY_TOTAL_USD_1: wire::Schema = wire::Schema::Dyn;
static S_MONTHLY_TOTAL_USD_2: wire::Schema = wire::Schema::Dyn;
static S_MONTHLY_TOTAL_USD_OUT: wire::Schema = wire::Schema::Dyn;

/// `monthlyTotalUsd` over the binary wire.
#[napi(js_name = "monthlyTotalUsdWire")]
pub fn monthly_total_usd_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscriptions: serde_json::Value = wire::read_value(r, &S_MONTHLY_TOTAL_USD_0)?;
        let currency_api: serde_json::Value = wire::read_value(r, &S_MONTHLY_TOTAL_USD_1)?;
        let today: serde_json::Value = wire::read_value(r, &S_MONTHLY_TOTAL_USD_2)?;
        let out = &port::monthly_total_usd(subscriptions, currency_api, today)?;
        wire::write_value(w, out, &S_MONTHLY_TOTAL_USD_OUT)?;
        Ok(())
    })
}

static S_NEEDS_REBINDING_0: wire::Schema = wire::Schema::Dyn;
static S_NEEDS_REBINDING_1: wire::Schema = wire::Schema::Dyn;
static S_NEEDS_REBINDING_OUT: wire::Schema = wire::Schema::Dyn;

/// `needsRebinding` over the binary wire.
#[napi(js_name = "needsRebindingWire")]
pub fn needs_rebinding_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_NEEDS_REBINDING_0)?;
        let providers: serde_json::Value = wire::read_value(r, &S_NEEDS_REBINDING_1)?;
        let out = &port::needs_rebinding(subscription, providers)?;
        wire::write_value(w, out, &S_NEEDS_REBINDING_OUT)?;
        Ok(())
    })
}

static S_NEXT_RENEWAL_DATE_0: wire::Schema = wire::Schema::Dyn;
static S_NEXT_RENEWAL_DATE_1: wire::Schema = wire::Schema::Dyn;
static S_NEXT_RENEWAL_DATE_OUT: wire::Schema = wire::Schema::Dyn;

/// `nextRenewalDate` over the binary wire.
#[napi(js_name = "nextRenewalDateWire")]
pub fn next_renewal_date_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_NEXT_RENEWAL_DATE_0)?;
        let today: serde_json::Value = wire::read_value(r, &S_NEXT_RENEWAL_DATE_1)?;
        let out = &port::next_renewal_date(subscription, today)?;
        wire::write_value(w, out, &S_NEXT_RENEWAL_DATE_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_SUBSCRIPTION_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_SUBSCRIPTION_1: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_SUBSCRIPTION_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeSubscription` over the binary wire.
#[napi(js_name = "normalizeSubscriptionWire")]
pub fn normalize_subscription_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let input: serde_json::Value = wire::read_value(r, &S_NORMALIZE_SUBSCRIPTION_0)?;
        let options: serde_json::Value = wire::read_value(r, &S_NORMALIZE_SUBSCRIPTION_1)?;
        let out = &port::normalize_subscription(input, options)?;
        wire::write_value(w, out, &S_NORMALIZE_SUBSCRIPTION_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_SUBSCRIPTIONS_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_SUBSCRIPTIONS_1: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_SUBSCRIPTIONS_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeSubscriptions` over the binary wire.
#[napi(js_name = "normalizeSubscriptionsWire")]
pub fn normalize_subscriptions_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let input: serde_json::Value = wire::read_value(r, &S_NORMALIZE_SUBSCRIPTIONS_0)?;
        let options: serde_json::Value = wire::read_value(r, &S_NORMALIZE_SUBSCRIPTIONS_1)?;
        let out = &port::normalize_subscriptions(input, options)?;
        wire::write_value(w, out, &S_NORMALIZE_SUBSCRIPTIONS_OUT)?;
        Ok(())
    })
}

static S_NORMALIZE_TOP_UPS_0: wire::Schema = wire::Schema::Dyn;
static S_NORMALIZE_TOP_UPS_OUT: wire::Schema = wire::Schema::Dyn;

/// `normalizeTopUps` over the binary wire.
#[napi(js_name = "normalizeTopUpsWire")]
pub fn normalize_top_ups_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let input: serde_json::Value = wire::read_value(r, &S_NORMALIZE_TOP_UPS_0)?;
        let out = &port::normalize_top_ups(input)?;
        wire::write_value(w, out, &S_NORMALIZE_TOP_UPS_OUT)?;
        Ok(())
    })
}

static S_PAID_TO_DATE_MINOR_0: wire::Schema = wire::Schema::Dyn;
static S_PAID_TO_DATE_MINOR_1: wire::Schema = wire::Schema::Dyn;
static S_PAID_TO_DATE_MINOR_OUT: wire::Schema = wire::Schema::Dyn;

/// `paidToDateMinor` over the binary wire.
#[napi(js_name = "paidToDateMinorWire")]
pub fn paid_to_date_minor_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_PAID_TO_DATE_MINOR_0)?;
        let today: serde_json::Value = wire::read_value(r, &S_PAID_TO_DATE_MINOR_1)?;
        let out = &port::paid_to_date_minor(subscription, today)?;
        wire::write_value(w, out, &S_PAID_TO_DATE_MINOR_OUT)?;
        Ok(())
    })
}

static S_PROVIDER_ROLLUP_0: wire::Schema = wire::Schema::Dyn;
static S_PROVIDER_ROLLUP_1: wire::Schema = wire::Schema::Dyn;
static S_PROVIDER_ROLLUP_2: wire::Schema = wire::Schema::Dyn;
static S_PROVIDER_ROLLUP_3: wire::Schema = wire::Schema::Dyn;
static S_PROVIDER_ROLLUP_OUT: wire::Schema = wire::Schema::Dyn;

/// `providerRollup` over the binary wire.
#[napi(js_name = "providerRollupWire")]
pub fn provider_rollup_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscriptions: serde_json::Value = wire::read_value(r, &S_PROVIDER_ROLLUP_0)?;
        let provider_id: serde_json::Value = wire::read_value(r, &S_PROVIDER_ROLLUP_1)?;
        let currency_api: serde_json::Value = wire::read_value(r, &S_PROVIDER_ROLLUP_2)?;
        let today: serde_json::Value = wire::read_value(r, &S_PROVIDER_ROLLUP_3)?;
        let out = &port::provider_rollup(subscriptions, provider_id, currency_api, today)?;
        wire::write_value(w, out, &S_PROVIDER_ROLLUP_OUT)?;
        Ok(())
    })
}

static S_SUBSCRIBED_MONTHS_0: wire::Schema = wire::Schema::Dyn;
static S_SUBSCRIBED_MONTHS_1: wire::Schema = wire::Schema::Dyn;
static S_SUBSCRIBED_MONTHS_OUT: wire::Schema = wire::Schema::Dyn;

/// `subscribedMonths` over the binary wire.
#[napi(js_name = "subscribedMonthsWire")]
pub fn subscribed_months_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscription: serde_json::Value = wire::read_value(r, &S_SUBSCRIBED_MONTHS_0)?;
        let today: serde_json::Value = wire::read_value(r, &S_SUBSCRIBED_MONTHS_1)?;
        let out = &port::subscribed_months(subscription, today)?;
        wire::write_value(w, out, &S_SUBSCRIBED_MONTHS_OUT)?;
        Ok(())
    })
}

static S_SUBSCRIPTION_DOCUMENT_0: wire::Schema = wire::Schema::Dyn;
static S_SUBSCRIPTION_DOCUMENT_1: wire::Schema = wire::Schema::Dyn;
static S_SUBSCRIPTION_DOCUMENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `subscriptionDocument` over the binary wire.
#[napi(js_name = "subscriptionDocumentWire")]
pub fn subscription_document_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let subscriptions: serde_json::Value = wire::read_value(r, &S_SUBSCRIPTION_DOCUMENT_0)?;
        let options: serde_json::Value = wire::read_value(r, &S_SUBSCRIPTION_DOCUMENT_1)?;
        let out = &port::subscription_document(subscriptions, options)?;
        wire::write_value(w, out, &S_SUBSCRIPTION_DOCUMENT_OUT)?;
        Ok(())
    })
}

static S_TODAY_STRING_0: wire::Schema = wire::Schema::Dyn;
static S_TODAY_STRING_OUT: wire::Schema = wire::Schema::Dyn;

/// `todayString` over the binary wire.
#[napi(js_name = "todayStringWire")]
pub fn today_string_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let now: serde_json::Value = wire::read_value(r, &S_TODAY_STRING_0)?;
        let out = &port::today_string(now)?;
        wire::write_value(w, out, &S_TODAY_STRING_OUT)?;
        Ok(())
    })
}

static S_TOP_UP_ENTRIES_0: wire::Schema = wire::Schema::Dyn;
static S_TOP_UP_ENTRIES_OUT: wire::Schema = wire::Schema::Dyn;

/// `topUpEntries` over the binary wire.
#[napi(js_name = "topUpEntriesWire")]
pub fn top_up_entries_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let record: serde_json::Value = wire::read_value(r, &S_TOP_UP_ENTRIES_0)?;
        let out = &port::top_up_entries(record)?;
        wire::write_value(w, out, &S_TOP_UP_ENTRIES_OUT)?;
        Ok(())
    })
}

static S_TOP_UP_MONTH_MINOR_0: wire::Schema = wire::Schema::Dyn;
static S_TOP_UP_MONTH_MINOR_1: wire::Schema = wire::Schema::Dyn;
static S_TOP_UP_MONTH_MINOR_OUT: wire::Schema = wire::Schema::Dyn;

/// `topUpMonthMinor` over the binary wire.
#[napi(js_name = "topUpMonthMinorWire")]
pub fn top_up_month_minor_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let record: serde_json::Value = wire::read_value(r, &S_TOP_UP_MONTH_MINOR_0)?;
        let today: serde_json::Value = wire::read_value(r, &S_TOP_UP_MONTH_MINOR_1)?;
        let out = &port::top_up_month_minor(record, today)?;
        wire::write_value(w, out, &S_TOP_UP_MONTH_MINOR_OUT)?;
        Ok(())
    })
}

static S_TOP_UP_PROJECTION_0: wire::Schema = wire::Schema::Dyn;
static S_TOP_UP_PROJECTION_1: wire::Schema = wire::Schema::Dyn;
static S_TOP_UP_PROJECTION_2: wire::Schema = wire::Schema::Dyn;
static S_TOP_UP_PROJECTION_3: wire::Schema = wire::Schema::Dyn;
static S_TOP_UP_PROJECTION_OUT: wire::Schema = wire::Schema::Dyn;

/// `topUpProjection` over the binary wire.
#[napi(js_name = "topUpProjectionWire")]
pub fn top_up_projection_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let record: serde_json::Value = wire::read_value(r, &S_TOP_UP_PROJECTION_0)?;
        let balance_amount: serde_json::Value = wire::read_value(r, &S_TOP_UP_PROJECTION_1)?;
        let today: serde_json::Value = wire::read_value(r, &S_TOP_UP_PROJECTION_2)?;
        let options: serde_json::Value = wire::read_value(r, &S_TOP_UP_PROJECTION_3)?;
        let out = &port::top_up_projection(record, balance_amount, today, options)?;
        wire::write_value(w, out, &S_TOP_UP_PROJECTION_OUT)?;
        Ok(())
    })
}

static S_TOP_UP_TOTAL_MINOR_0: wire::Schema = wire::Schema::Dyn;
static S_TOP_UP_TOTAL_MINOR_OUT: wire::Schema = wire::Schema::Dyn;

/// `topUpTotalMinor` over the binary wire.
#[napi(js_name = "topUpTotalMinorWire")]
pub fn top_up_total_minor_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let record: serde_json::Value = wire::read_value(r, &S_TOP_UP_TOTAL_MINOR_0)?;
        let out = &port::top_up_total_minor(record)?;
        wire::write_value(w, out, &S_TOP_UP_TOTAL_MINOR_OUT)?;
        Ok(())
    })
}

static S_VALUE_MULTIPLE_0: wire::Schema = wire::Schema::Dyn;
static S_VALUE_MULTIPLE_1: wire::Schema = wire::Schema::Dyn;
static S_VALUE_MULTIPLE_OUT: wire::Schema = wire::Schema::Dyn;

/// `valueMultiple` over the binary wire.
#[napi(js_name = "valueMultipleWire")]
pub fn value_multiple_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let monthly_usd: serde_json::Value = wire::read_value(r, &S_VALUE_MULTIPLE_0)?;
        let usage_cost_usd: serde_json::Value = wire::read_value(r, &S_VALUE_MULTIPLE_1)?;
        let out = &port::value_multiple(monthly_usd, usage_cost_usd)?;
        wire::write_value(w, out, &S_VALUE_MULTIPLE_OUT)?;
        Ok(())
    })
}
