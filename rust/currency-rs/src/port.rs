//! The Rust port of `src/shared/currency.js`.

#![forbid(unsafe_code)]

use std::sync::Mutex;

use crate::js;
use serde_json::Value;

// code, symbol, rate, fractionDigits — same order as the original table.
const RATES: [(&str, &str, f64, u32); 14] = [
    ("USD", "$", 1.0, 2),
    ("AUD", "A$", 1.44, 2),
    ("BRL", "R$", 5.51, 2),
    ("CAD", "CA$", 1.41, 2),
    ("CHF", "CHF ", 0.82, 2),
    ("CNY", "¥", 6.8, 2),
    ("EUR", "€", 0.89, 2),
    ("GBP", "£", 0.74, 2),
    ("HKD", "HK$", 7.8, 2),
    ("INR", "₹", 93.62, 2),
    ("JPY", "JP¥", 158.0, 0),
    ("KRW", "₩", 1380.0, 0),
    ("SGD", "S$", 1.28, 2),
    ("TWD", "NT$", 31.5, 2),
];

fn rate_entry(code: &str) -> Option<&'static (&'static str, &'static str, f64, u32)> {
    RATES.iter().find(|entry| entry.0 == code)
}

fn default_rates() -> [f64; 14] {
    let mut out = [0.0; 14];
    for (index, entry) in RATES.iter().enumerate() {
        out[index] = entry.2;
    }
    out
}

static ACTIVE_RATES: Mutex<Option<[f64; 14]>> = Mutex::new(None);

fn active_rate(index: usize) -> f64 {
    ACTIVE_RATES
        .lock()
        .expect("rates lock")
        .unwrap_or_else(default_rates)[index]
}

fn is_valid_rate(value: &Value) -> bool {
    let n = jssemantics::to_number(value);
    n.is_finite() && n > 0.0
}

fn lookup<'v>(map: &'v Value, code: &str) -> Option<&'v Value> {
    map.as_object().and_then(|o| o.get(code))
}

/// Port of `normalizeCurrency` (`src/shared/currency.js:69`).
pub fn normalize_currency(value: Value, fallback: Option<Value>) -> Result<Value, String> {
    let raw = if jssemantics::truthy(&value) {
        jssemantics::string_convert(&value)
    } else {
        String::new()
    };
    let code = jssemantics::js_trim(&raw).to_uppercase();
    if rate_entry(&code).is_some() {
        return Ok(Value::String(code));
    }
    let fallback_raw = match &fallback {
        Some(f) if jssemantics::truthy(f) => jssemantics::string_convert(f),
        _ => String::new(),
    };
    let fallback_code = jssemantics::js_trim(&fallback_raw).to_uppercase();
    if rate_entry(&fallback_code).is_some() {
        Ok(Value::String(fallback_code))
    } else {
        Ok(Value::String(String::from("USD")))
    }
}

fn normalized_code(value: &Value) -> String {
    match normalize_currency(value.clone(), None) {
        Ok(Value::String(code)) => code,
        _ => String::from("USD"),
    }
}

/// ECMAScript `Number.prototype.toFixed`, digits ≤ 100, |x| < 1e21.
/// Exact expansion of the binary value decides ties the way the spec does:
/// the nearest representation wins, ties go to the larger magnitude.
pub(crate) fn to_fixed(x: f64, digits: u32) -> String {
    if x.is_nan() {
        return String::from("NaN");
    }
    if x.is_infinite() {
        return String::from(if x > 0.0 { "Infinity" } else { "-Infinity" });
    }
    if x.abs() >= 1e21 {
        return jssemantics::number_to_string(x);
    }
    let negative = x.is_sign_negative() && x != 0.0;
    // Rust prints the exact decimal expansion once precision exceeds it.
    let exact = format!("{:.*}", 1100, x.abs());
    let (int_part, frac_part) = exact.split_once('.').unwrap_or((exact.as_str(), ""));
    let digits = digits as usize;
    let frac: Vec<u8> = frac_part.bytes().map(|b| b - b'0').collect();
    let mut out: Vec<u8> = int_part.bytes().map(|b| b - b'0').collect();
    // Round the exact expansion at position `digits`: half away from zero.
    let mut round_up = false;
    if frac.len() > digits {
        if frac[digits] > 5 {
            round_up = true;
        } else if frac[digits] == 5 {
            // Exact tie or strictly above half: either way the larger magnitude wins.
            round_up = true;
        }
    }
    let mut kept: Vec<u8> = frac[..digits.min(frac.len())].to_vec();
    kept.resize(digits, 0);
    if round_up {
        let mut carry = 1u8;
        for d in kept.iter_mut().rev() {
            let sum = *d + carry;
            *d = sum % 10;
            carry = sum / 10;
        }
        if carry > 0 {
            let mut i = out.len();
            while i > 0 && carry > 0 {
                i -= 1;
                let sum = out[i] + carry;
                out[i] = sum % 10;
                carry = sum / 10;
            }
            if carry > 0 {
                out.insert(0, carry);
            }
        }
    }
    let int_str: String = out.iter().map(|d| (b'0' + d) as char).collect();
    let frac_str: String = kept.iter().map(|d| (b'0' + d) as char).collect();
    let sign = if negative { "-" } else { "" };
    if digits == 0 {
        format!("{sign}{int_str}")
    } else {
        format!("{sign}{int_str}.{frac_str}")
    }
}

/// Port of `convertUsd` (`src/shared/currency.js:75`).
pub fn convert_usd(value: Value, currency: Option<Value>) -> Result<Value, String> {
    let amount = if jssemantics::truthy(&value) {
        jssemantics::to_number(&value)
    } else {
        0.0
    };
    let code = normalized_code(&currency.unwrap_or(Value::String(String::from("USD"))));
    let index = RATES.iter().position(|e| e.0 == code).unwrap_or(0);
    let product = amount * active_rate(index);
    let fixed = to_fixed(product, 6);
    Ok(js::number(fixed.parse::<f64>().unwrap_or(0.0)))
}

/// Port of `currencyFractionDigits` (`src/shared/currency.js:81`).
pub fn currency_fraction_digits(currency: Value) -> Result<Value, String> {
    let code = normalized_code(&currency);
    let entry = rate_entry(&code).expect("normalized code is in the table");
    Ok(js::number(f64::from(entry.3)))
}

fn fraction_digits_for(amount: f64, code: &str) -> u32 {
    let entry = rate_entry(code).expect("normalized code is in the table");
    if entry.3 == 0 {
        return 0;
    }
    if code == "USD" {
        return if amount.abs() >= 10.0 { 2 } else { 4 };
    }
    if amount.abs() >= 1.0 { 2 } else { 4 }
}

/// Port of `formatCurrencyFromUsd` (`src/shared/currency.js:91`).
pub fn format_currency_from_usd(value: Value, currency: Option<Value>) -> Result<Value, String> {
    let code = normalized_code(&currency.unwrap_or(Value::String(String::from("USD"))));
    let converted = convert_usd(value, Some(Value::String(code.clone())))?;
    let amount = js::as_number(&converted).unwrap_or(0.0);
    let digits = fraction_digits_for(amount, &code);
    let entry = rate_entry(&code).expect("normalized code is in the table");
    Ok(Value::String(format!(
        "{}{}",
        entry.1,
        to_fixed(amount, digits)
    )))
}

/// Port of `configureRates` (`src/shared/currency.js:55`).
pub fn configure_rates(map: Value) -> Result<Value, String> {
    let mut next = default_rates();
    // `if (map && typeof map === 'object')`: truthy objects and arrays both enter;
    // array lookups by currency code simply miss.
    if jssemantics::truthy(&map) && (map.is_object() || map.is_array()) {
        for (index, entry) in RATES.iter().enumerate() {
            if let Some(v) = lookup(&map, entry.0).filter(|v| is_valid_rate(v)) {
                next[index] = jssemantics::to_number(v);
            }
        }
    }
    *ACTIVE_RATES.lock().expect("rates lock") = Some(next);
    Ok(js::undefined())
}

/// Port of `resolveEffectiveRates` (`src/shared/currency.js:64`).
pub fn resolve_effective_rates(
    fetched: Option<Value>,
    overrides: Option<Value>,
) -> Result<Value, String> {
    let mut out = serde_json::Map::new();
    for entry in RATES {
        let from_overrides = overrides.as_ref().and_then(|o| lookup(o, entry.0));
        let from_fetched = fetched.as_ref().and_then(|f| lookup(f, entry.0));
        let rate = if let Some(v) = from_overrides.filter(|v| is_valid_rate(v)) {
            jssemantics::to_number(v)
        } else if let Some(v) = from_fetched.filter(|v| is_valid_rate(v)) {
            jssemantics::to_number(v)
        } else {
            entry.2
        };
        out.insert(String::from(entry.0), js::number(rate));
    }
    Ok(Value::Object(out))
}
