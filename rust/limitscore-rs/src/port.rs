//! The Rust port of `src/shared/limits/core.js` and its provider-policy closure.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

const DEFAULT_LIMITS_REFRESH_MS: f64 = 5.0 * 60.0 * 1000.0;
const MAX_ACCOUNT_KEY_ALIASES: usize = 8;
const WINDOW_ORDER: [&str; 4] = ["session", "daily", "weekly", "billing"];
const VALID_STATUSES: [&str; 8] = [
    "ok",
    "disabled",
    "notConfigured",
    "unauthorized",
    "rateLimited",
    "sourceRateLimited",
    "unavailable",
    "error",
];
const VALID_SOURCES: [&str; 6] = ["oauth", "cli", "web", "rpc", "local", "api"];
const VALID_SOURCE_DETAILS: [&str; 5] = ["app", "cli", "ide", "managed", "unknown"];
const VALID_ACTION_REQUIREMENTS: [&str; 2] = ["accountVerification", "appSessionEncrypted"];
const VALID_BOUNDARY_KINDS: [&str; 3] = ["reset", "expiry", "mixed"];
const LIMIT_PROVIDER_IDS: [&str; 35] = [
    "claude",
    "codex",
    "opencode",
    "cursor",
    "antigravity",
    "cline",
    "factory",
    "kimi",
    "grok",
    "copilot",
    "zed",
    "commandcode",
    "mimo",
    "muse",
    "zai",
    "zaiteam",
    "kiro",
    "workbuddy",
    "qoder",
    "deepseek",
    "devin",
    "minimax",
    "mistral",
    "typesafe",
    "openrouter",
    "volcengine",
    "ollama",
    "trae",
    "alibaba",
    "stepfun",
    "notion",
    "manus",
    "hark",
    "opendesign",
    "thirdparty",
];
const PORTABLE_ACCOUNT_PROVIDERS: [&str; 17] = [
    "claude",
    "codex",
    "opencode",
    "cursor",
    "cline",
    "factory",
    "mimo",
    "zaiteam",
    "deepseek",
    "openrouter",
    "volcengine",
    "alibaba",
    "notion",
    "manus",
    "hark",
    "opendesign",
    "thirdparty",
];

fn js_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

fn truthy(v: &Value) -> bool {
    jssemantics::truthy(v)
}

fn is_object(v: &Value) -> bool {
    v.is_object() && !v.is_array()
}

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_object().and_then(|o| o.get(key))
}

fn pick<'v>(value: &'v Value, keys: &[&str]) -> Option<&'v Value> {
    for key in keys {
        if let Some(v) = get(value, key)
            && !jssemantics::is_undefined(v)
        {
            return Some(v);
        }
    }
    None
}

/// `??` semantics: first defined-and-non-null key.
fn coalesce<'v>(value: &'v Value, keys: &[&str]) -> Option<&'v Value> {
    for key in keys {
        if let Some(v) = get(value, key)
            && !v.is_null()
            && !jssemantics::is_undefined(v)
        {
            return Some(v);
        }
    }
    None
}

/// `asNumber` (`limits/core.js:33`): finite numbers pass; strings strip `[%,$]`
/// then parse strictly; everything else is null — NOT zero.
fn as_number(value: &Value) -> Option<f64> {
    if matches!(value, Value::Number(_)) {
        let n = jssemantics::to_number(value);
        if n.is_finite() {
            return Some(n);
        }
    }
    if let Value::String(s) = value
        && !s.trim().is_empty()
    {
        let stripped: String = s
            .chars()
            .filter(|c| *c != '%' && *c != ',' && *c != '$')
            .collect();
        let parsed = jssemantics::string_to_number(&stripped);
        if parsed.is_finite() {
            return Some(parsed);
        }
    }
    None
}

fn number_or_null(value: &Value) -> Value {
    match as_number(value) {
        Some(n) => crate::js::number(n),
        None => Value::Null,
    }
}

fn as_f64_or_null(value: Option<&Value>) -> Option<f64> {
    value.and_then(as_number)
}

fn clamp(value: f64, min: f64, max: f64) -> f64 {
    min.max(max.min(value))
}

fn string_or_empty(value: &Value) -> String {
    if truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

fn utf16_slice(s: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let stop = end.min(units.len());
    let from = start.min(stop);
    String::from_utf16_lossy(&units[from..stop])
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn normalize_provider_id(value: &Value) -> Option<String> {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    if !LIMIT_PROVIDER_IDS.contains(&raw.as_str()) {
        return None;
    }
    Some(raw)
}

fn normalize_status(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_string();
    if VALID_STATUSES.contains(&raw.as_str()) {
        raw
    } else {
        String::from("error")
    }
}

fn normalize_source(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    if VALID_SOURCES.contains(&raw.as_str()) {
        raw
    } else {
        String::new()
    }
}

fn normalize_source_detail(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    if VALID_SOURCE_DETAILS.contains(&raw.as_str()) {
        raw
    } else {
        String::new()
    }
}

fn normalize_action_required(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_string();
    if VALID_ACTION_REQUIREMENTS.contains(&raw.as_str()) {
        raw
    } else {
        String::new()
    }
}

fn contains_sensitive_account_text(value: &str) -> bool {
    let normalized: String = value.nfkc().collect();
    normalized.contains('@')
        || regex::Regex::new("https?://")
            .expect("static")
            .is_match(&normalized.to_lowercase())
}

fn strip_chars(value: &str, allow_plus: bool) -> String {
    let re = if allow_plus {
        regex::Regex::new(r"[^\p{L}\p{M}\p{N} +._-]").expect("static")
    } else {
        regex::Regex::new(r"[^\p{L}\p{M}\p{N} ._-]").expect("static")
    };
    re.replace_all(value, "").to_string()
}

fn collapse_spaces(value: &str) -> String {
    regex::Regex::new(r"\s+")
        .expect("static")
        .replace_all(value, " ")
        .to_string()
}

pub fn normalize_account_label(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_string();
    if raw.is_empty() || utf16_len(&raw) > 256 || contains_sensitive_account_text(&raw) {
        return String::new();
    }
    let nfc: String = raw.nfc().collect();
    let stripped = strip_chars(&nfc, true);
    let collapsed = collapse_spaces(&stripped);
    let clean = jssemantics::js_trim(&collapsed).to_string();
    if !clean.is_empty() && clean.chars().count() <= 32 {
        clean
    } else {
        String::new()
    }
}

fn normalize_account_name(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_string();
    if raw.is_empty() || utf16_len(&raw) > 512 || contains_sensitive_account_text(&raw) {
        return String::new();
    }
    let nfc: String = raw.nfc().collect();
    let stripped = strip_chars(&nfc, false);
    let collapsed = collapse_spaces(&stripped);
    let clean = jssemantics::js_trim(&collapsed).to_string();
    if !clean.is_empty() && clean.chars().count() <= 64 {
        clean
    } else {
        String::new()
    }
}

fn normalize_account_email(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    if raw.is_empty() || utf16_len(&raw) > 254 || !raw.contains('@') {
        return String::new();
    }
    let re = regex::Regex::new(r"^[^\s@]+@[^\s@]+\.[^\s@]+$").expect("static");
    if re.is_match(&raw) {
        raw
    } else {
        String::new()
    }
}

fn normalize_window_kind(value: &Value) -> Option<String> {
    let lowered = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    let raw: String = lowered
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}'))
        .collect();
    match raw.as_str() {
        "session" => Some(String::from("session")),
        "daily" => Some(String::from("daily")),
        "weekly" => Some(String::from("weekly")),
        "billing" | "billingcycle" | "monthly" => Some(String::from("billing")),
        _ => None,
    }
}

fn normalize_boundary_kind(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    if VALID_BOUNDARY_KINDS.contains(&raw.as_str()) {
        raw
    } else {
        String::new()
    }
}

fn normalize_window_label(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_string();
    if raw.is_empty() || utf16_len(&raw) > 32 {
        return String::new();
    }
    let re = regex::Regex::new(r"[^a-zA-Z0-9 +./_-]").expect("static");
    let stripped = re.replace_all(&raw, "").to_string();
    let collapsed = regex::Regex::new(r"\s+")
        .expect("static")
        .replace_all(&stripped, " ")
        .to_string();
    let clean = jssemantics::js_trim(&collapsed).to_string();
    if utf16_len(&clean) <= 32 {
        clean
    } else {
        String::new()
    }
}

fn normalize_window_limit_id(value: &Value) -> String {
    let control = regex::Regex::new(r"[\u{0}-\u{1f}\u{7f}]").expect("static");
    let text = if truthy(value) {
        string_convert_full(value)
    } else {
        String::new()
    };
    let stripped = control.replace_all(&text, "").to_string();
    let raw = jssemantics::js_trim(&stripped).to_string();
    if !raw.is_empty() && utf16_len(&raw) <= 128 {
        raw
    } else {
        String::new()
    }
}

fn string_convert_full(value: &Value) -> String {
    jssemantics::string_convert(value)
}

fn normalize_window_detail(value: &Value) -> String {
    let control = regex::Regex::new(r"[\u{0}-\u{1f}\u{7f}]").expect("static");
    let text = if truthy(value) {
        string_convert_full(value)
    } else {
        String::new()
    };
    let stripped = control.replace_all(&text, " ").to_string();
    let collapsed = regex::Regex::new(r"\s+")
        .expect("static")
        .replace_all(&stripped, " ")
        .to_string();
    let clean = jssemantics::js_trim(&collapsed).to_string();
    utf16_slice(&clean, 0, 96)
}

fn normalize_window_currency(value: &Value) -> Value {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_uppercase();
    let sliced = utf16_slice(&raw, 0, 8);
    if sliced.is_empty() {
        Value::Null
    } else {
        Value::String(sliced)
    }
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let secs_of_day = ms.rem_euclid(86_400_000) / 1000;
    let millis = ms.rem_euclid(1000);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = secs_of_day % 3600 / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn iso_from_ms_f64(ms: f64) -> Option<String> {
    if !ms.is_finite() || ms.abs() > 8_640_000_000_000_000.0 {
        return None;
    }
    Some(iso_from_ms(ms.trunc() as i64))
}

/// `||` semantics: first truthy key.
fn truthy_pick<'v>(value: &'v Value, keys: &[&str]) -> Option<&'v Value> {
    for key in keys {
        if let Some(v) = get(value, key)
            && truthy(v)
        {
            return Some(v);
        }
    }
    None
}

/// `normalizeIsoTimestamp` (`limits/core.js:143`): bare numbers below 20e9 are
/// seconds, anything else milliseconds; strings parse as dates.
fn normalize_iso_timestamp(value: &Value) -> Value {
    if value.is_null() || jssemantics::is_undefined(value) {
        return Value::Null;
    }
    if let Value::String(s) = value
        && s.is_empty()
    {
        return Value::Null;
    }
    let ms: f64 = if matches!(value, Value::Number(_)) {
        let n = jssemantics::to_number(value);
        if !n.is_finite() {
            return Value::Null;
        }
        if n < 20_000_000_000.0 { n * 1000.0 } else { n }
    } else {
        let text = jssemantics::string_convert(value);
        match jssemantics::parse_iso_ms(&text) {
            Some(ms) => ms as f64,
            None => return Value::Null,
        }
    };
    match iso_from_ms_f64(ms) {
        Some(iso) => Value::String(iso),
        None => Value::Null,
    }
}

fn normalize_date_text(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_string();
    if raw.is_empty() {
        return String::new();
    }
    let bytes = raw.as_bytes();
    if bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && raw.bytes().all(|b| b.is_ascii_digit() || b == b'-')
    {
        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 8 {
            return raw;
        }
    }
    let iso = normalize_iso_timestamp(&Value::String(raw.clone()));
    if let Value::String(iso_text) = iso {
        return utf16_slice(&iso_text, 0, 10);
    }
    if utf16_len(&raw) <= 32 {
        raw
    } else {
        String::new()
    }
}

fn to_fixed_copied(x: f64, digits: u32) -> String {
    if x.is_nan() {
        return String::from("NaN");
    }
    if x.is_infinite() {
        return String::from(if x > 0.0 { "Infinity" } else { "-Infinity" });
    }
    if x == 0.0 {
        return format!(
            "0{}",
            if digits > 0 {
                format!(".{}", "0".repeat(digits as usize))
            } else {
                String::new()
            }
        );
    }
    let negative = x.is_sign_negative();
    let magnitude = x.abs();
    let scaled = format!("{:.*}", digits as usize, magnitude);
    if negative {
        format!("-{scaled}")
    } else {
        scaled
    }
}

fn to_fixed_number(x: f64, digits: u32) -> f64 {
    jssemantics::string_to_number(&to_fixed_copied(x, digits))
}

fn percent_from_window(input: &Value, used: Option<f64>, limit: Option<f64>) -> Option<f64> {
    let explicit = as_f64_or_null(coalesce(
        input,
        &["usedPercent", "used_percent", "utilization", "percent"],
    ));
    if let Some(value) = explicit {
        return Some(clamp(value, 0.0, 100.0));
    }
    if let (Some(u), Some(l)) = (used, limit)
        && l > 0.0
    {
        return Some(clamp((u / l) * 100.0, 0.0, 100.0));
    }
    None
}

fn normalize_limit_product_id(value: &Value) -> Option<String> {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    if raw.is_empty() || utf16_len(&raw) > 64 {
        return None;
    }
    let re = regex::Regex::new(r"^[a-z0-9][a-z0-9._-]*$").expect("static");
    if re.is_match(&raw) { Some(raw) } else { None }
}

/// Port of `normalizeLimitWindow` (`limits/core.js:171`).
pub fn normalize_limit_window(input: Value) -> Result<Value, String> {
    if !truthy(&input) || !is_object(&input) {
        return Ok(Value::Null);
    }
    let kind_value = truthy_pick(&input, &["kind", "type", "name", "window", "windowKind"])
        .cloned()
        .unwrap_or(Value::Null);
    let Some(kind) = normalize_window_kind(&kind_value) else {
        return Ok(Value::Null);
    };
    let metric_value = jssemantics::js_trim(&string_or_empty(
        &get(&input, "metric").cloned().unwrap_or(Value::Null),
    ))
    .to_lowercase();
    let metric = if ["credits", "spend"].contains(&metric_value.as_str()) {
        metric_value
    } else {
        String::new()
    };
    let source_value = jssemantics::js_trim(&string_or_empty(
        &get(&input, "source").cloned().unwrap_or(Value::Null),
    ))
    .to_lowercase();
    let source = if ["web", "local"].contains(&source_value.as_str()) {
        source_value
    } else {
        String::new()
    };
    let used = as_f64_or_null(get(&input, "used"));
    let limit = as_f64_or_null(get(&input, "limit"));
    let remaining = as_f64_or_null(get(&input, "remaining"));
    let used_percent = percent_from_window(&input, used, limit);
    let limit_id = normalize_window_limit_id(
        &coalesce(&input, &["limitId", "limit_id"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    let boundary_kind = normalize_boundary_kind(
        &coalesce(&input, &["boundaryKind", "boundary_kind"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    let product =
        normalize_limit_product_id(&get(&input, "productId").cloned().unwrap_or(Value::Null));
    let mut out = Map::new();
    out.insert(String::from("kind"), Value::String(kind));
    if !metric.is_empty() {
        out.insert(String::from("metric"), Value::String(metric));
    }
    if !source.is_empty() {
        out.insert(String::from("source"), Value::String(source));
    }
    if !limit_id.is_empty() {
        out.insert(String::from("limitId"), Value::String(limit_id));
    }
    if let Some(p) = product {
        out.insert(String::from("productId"), Value::String(p));
    }
    if !boundary_kind.is_empty() {
        out.insert(String::from("boundaryKind"), Value::String(boundary_kind));
    }
    if get(&input, "additional") == Some(&Value::Bool(true)) {
        out.insert(String::from("additional"), Value::Bool(true));
    }
    let label = normalize_window_label(
        &truthy_pick(&input, &["label", "displayLabel", "title"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(String::from("label"), Value::String(label));
    out.insert(
        String::from("used"),
        used.map(crate::js::number).unwrap_or(Value::Null),
    );
    out.insert(
        String::from("limit"),
        limit.map(crate::js::number).unwrap_or(Value::Null),
    );
    out.insert(
        String::from("remaining"),
        remaining.map(crate::js::number).unwrap_or(Value::Null),
    );
    out.insert(
        String::from("usedPercent"),
        used_percent.map(crate::js::number).unwrap_or(Value::Null),
    );
    let remaining_percent = used_percent.map(|p| to_fixed_number(100.0 - p, 3));
    out.insert(
        String::from("remainingPercent"),
        remaining_percent
            .map(crate::js::number)
            .unwrap_or(Value::Null),
    );
    out.insert(
        String::from("resetsAt"),
        normalize_iso_timestamp(
            &coalesce(&input, &["resetsAt", "resets_at", "resetAt", "reset_at"])
                .cloned()
                .unwrap_or(Value::Null),
        ),
    );
    out.insert(
        String::from("windowMinutes"),
        number_or_null(
            &coalesce(
                &input,
                &["windowMinutes", "window_minutes", "windowDurationMins"],
            )
            .cloned()
            .unwrap_or(Value::Null),
        ),
    );
    let reset_description = get(&input, "resetDescription");
    out.insert(
        String::from("resetDescription"),
        match reset_description {
            Some(v) if truthy(v) => Value::String(jssemantics::string_convert(v)),
            _ => Value::String(String::new()),
        },
    );
    out.insert(
        String::from("detail"),
        Value::String(normalize_window_detail(
            &coalesce(&input, &["detail", "detailText", "detail_text"])
                .cloned()
                .unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("currency"),
        normalize_window_currency(&get(&input, "currency").cloned().unwrap_or(Value::Null)),
    );
    let show_meter = get(&input, "showMeter") != Some(&Value::Bool(false))
        && get(&input, "meter") != Some(&Value::Bool(false));
    out.insert(String::from("showMeter"), Value::Bool(show_meter));
    Ok(Value::Object(out))
}

fn opt_number_value(value: Option<f64>) -> Value {
    value.map(crate::js::number).unwrap_or(Value::Null)
}

/// `normalizeBalanceTranches` (`limits/core.js:196`).
fn normalize_balance_tranches(input: &Value) -> Vec<Value> {
    let raw = get(input, "tranches");
    let Some(Value::Array(items)) = raw else {
        return vec![];
    };
    let mut tranches: Vec<Map<String, Value>> = vec![];
    for entry in items {
        if !truthy(entry) || !is_object(entry) {
            continue;
        }
        let Some(amount) = as_f64_or_null(get(entry, "amount")) else {
            continue;
        };
        let mut out = Map::new();
        out.insert(String::from("amount"), crate::js::number(amount));
        let currency_raw = jssemantics::js_trim(&string_or_empty(
            &get(entry, "currency").cloned().unwrap_or(Value::Null),
        ))
        .to_uppercase();
        let currency = utf16_slice(&currency_raw, 0, 8);
        out.insert(
            String::from("currency"),
            if currency.is_empty() {
                Value::Null
            } else {
                Value::String(currency)
            },
        );
        out.insert(
            String::from("expiresAt"),
            normalize_iso_timestamp(
                &coalesce(entry, &["expiresAt", "expires_at"])
                    .cloned()
                    .unwrap_or(Value::Null),
            ),
        );
        tranches.push(out);
    }
    tranches.sort_by(|a, b| {
        let ae = a.get("expiresAt").and_then(Value::as_str);
        let be = b.get("expiresAt").and_then(Value::as_str);
        match (ae, be) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, _) => std::cmp::Ordering::Greater,
            (_, None) => std::cmp::Ordering::Less,
            (Some(x), Some(y)) => {
                let xa = jssemantics::parse_iso_ms(x).unwrap_or(0);
                let yb = jssemantics::parse_iso_ms(y).unwrap_or(0);
                xa.cmp(&yb)
            }
        }
    });
    tranches.into_iter().map(Value::Object).collect()
}

/// `normalizeProviderBalance` (`limits/core.js:221`).
fn normalize_provider_balance(input: &Value) -> Value {
    if !truthy(input) || !is_object(input) {
        return Value::Null;
    }
    let amount = as_f64_or_null(coalesce(
        input,
        &["amount", "balance", "accountBalance", "account_balance"],
    ));
    let currency_raw = {
        let v = pick(
            input,
            &[
                "currency",
                "balanceCurrency",
                "balance_currency",
                "accountCurrency",
                "account_currency",
            ],
        )
        .cloned()
        .unwrap_or(Value::Null);
        jssemantics::js_trim(&string_or_empty(&v)).to_uppercase()
    };
    let currency = utf16_slice(&currency_raw, 0, 8);
    let currency = if currency.is_empty() {
        None
    } else {
        Some(currency)
    };
    let today_spend = as_f64_or_null(coalesce(input, &["todaySpend", "today_spend"]));
    let week_spend = as_f64_or_null(coalesce(input, &["weekSpend", "week_spend"]));
    let month_spend = as_f64_or_null(coalesce(input, &["monthSpend", "month_spend"]));
    let all_time_spend = as_f64_or_null(coalesce(input, &["allTimeSpend", "all_time_spend"]));
    let search_spend = as_f64_or_null(coalesce(input, &["searchSpend", "search_spend"]));
    let fetch_spend = as_f64_or_null(coalesce(input, &["fetchSpend", "fetch_spend"]));
    let request_count = as_f64_or_null(coalesce(input, &["requestCount", "request_count"]))
        .map(|n| n.trunc().max(0.0));
    let quota_group = {
        let v = coalesce(input, &["quotaGroup", "quota_group"])
            .cloned()
            .unwrap_or(Value::Null);
        let text = if v.is_null() {
            String::new()
        } else {
            jssemantics::string_convert(&v)
        };
        utf16_slice(jssemantics::js_trim(&text), 0, 64)
    };
    let expires_at = normalize_iso_timestamp(
        &coalesce(input, &["expiresAt", "expires_at"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    let tracking_since = normalize_iso_timestamp(
        &coalesce(input, &["trackingSince", "tracking_since"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    let month_since_tracking =
        coalesce(input, &["monthSinceTracking", "month_since_tracking"]).cloned();
    let gift_balance = as_f64_or_null(coalesce(input, &["giftBalance", "gift_balance"]));
    let cash_balance = as_f64_or_null(coalesce(input, &["cashBalance", "cash_balance"]));
    let plan_used = as_f64_or_null(coalesce(input, &["planUsed", "plan_used"]));
    let plan_limit = as_f64_or_null(coalesce(input, &["planLimit", "plan_limit"]));
    let plan_percent = as_f64_or_null(coalesce(input, &["planPercent", "plan_percent"]));
    let plan_status_raw = coalesce(input, &["planStatus", "plan_status"])
        .cloned()
        .unwrap_or(Value::Null);
    let plan_status_text = jssemantics::js_trim(&string_or_empty(&plan_status_raw)).to_lowercase();
    let plan_status = if ["active", "expired"].contains(&plan_status_text.as_str()) {
        Some(plan_status_text)
    } else {
        None
    };
    let today_token_total =
        as_f64_or_null(coalesce(input, &["todayTokenTotal", "today_token_total"]));
    let today_usage_date = normalize_date_text(
        &coalesce(input, &["todayUsageDate", "today_usage_date"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    let latest_model_usage_date = normalize_date_text(
        &coalesce(input, &["latestModelUsageDate", "latest_model_usage_date"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    let today_usage_basis = {
        let v = coalesce(input, &["todayUsageBasis", "today_usage_basis"])
            .cloned()
            .unwrap_or(Value::Null);
        let text = if v.is_null() {
            String::new()
        } else {
            jssemantics::string_convert(&v)
        };
        utf16_slice(jssemantics::js_trim(&text), 0, 64)
    };
    let snapshot_date = normalize_date_text(
        &coalesce(input, &["snapshotDate", "snapshot_date", "date"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    let tranches = normalize_balance_tranches(input);
    if amount.is_none()
        && currency.is_none()
        && today_spend.is_none()
        && week_spend.is_none()
        && month_spend.is_none()
        && all_time_spend.is_none()
        && search_spend.is_none()
        && fetch_spend.is_none()
        && request_count.is_none()
        && quota_group.is_empty()
        && expires_at.is_null()
        && tracking_since.is_null()
        && month_since_tracking.is_none()
        && gift_balance.is_none()
        && cash_balance.is_none()
        && plan_used.is_none()
        && plan_limit.is_none()
        && plan_percent.is_none()
        && plan_status.is_none()
        && today_token_total.is_none()
        && today_usage_date.is_empty()
        && latest_model_usage_date.is_empty()
        && today_usage_basis.is_empty()
        && snapshot_date.is_empty()
        && tranches.is_empty()
    {
        return Value::Null;
    }
    let mut out = Map::new();
    out.insert(String::from("amount"), opt_number_value(amount));
    out.insert(
        String::from("currency"),
        currency.map(Value::String).unwrap_or(Value::Null),
    );
    out.insert(String::from("todaySpend"), opt_number_value(today_spend));
    out.insert(String::from("weekSpend"), opt_number_value(week_spend));
    out.insert(String::from("monthSpend"), opt_number_value(month_spend));
    out.insert(
        String::from("allTimeSpend"),
        opt_number_value(all_time_spend),
    );
    if let Some(s) = search_spend {
        out.insert(String::from("searchSpend"), crate::js::number(s));
    }
    if let Some(f) = fetch_spend {
        out.insert(String::from("fetchSpend"), crate::js::number(f));
    }
    out.insert(
        String::from("requestCount"),
        opt_number_value(request_count),
    );
    out.insert(String::from("quotaGroup"), Value::String(quota_group));
    out.insert(String::from("expiresAt"), expires_at);
    out.insert(String::from("trackingSince"), tracking_since);
    out.insert(
        String::from("monthSinceTracking"),
        Value::Bool(month_since_tracking.as_ref().is_some_and(truthy)),
    );
    out.insert(String::from("giftBalance"), opt_number_value(gift_balance));
    out.insert(String::from("cashBalance"), opt_number_value(cash_balance));
    out.insert(String::from("planUsed"), opt_number_value(plan_used));
    out.insert(String::from("planLimit"), opt_number_value(plan_limit));
    out.insert(String::from("planPercent"), opt_number_value(plan_percent));
    out.insert(
        String::from("planStatus"),
        plan_status.map(Value::String).unwrap_or(Value::Null),
    );
    out.insert(
        String::from("todayTokenTotal"),
        opt_number_value(today_token_total),
    );
    out.insert(
        String::from("todayUsageDate"),
        Value::String(today_usage_date),
    );
    out.insert(
        String::from("latestModelUsageDate"),
        Value::String(latest_model_usage_date),
    );
    out.insert(
        String::from("todayUsageBasis"),
        Value::String(today_usage_basis),
    );
    out.insert(String::from("snapshotDate"), Value::String(snapshot_date));
    if !tranches.is_empty() {
        out.insert(String::from("tranches"), Value::Array(tranches));
    }
    Value::Object(out)
}

/// `normalizeResetCreditExpirations` (`limits/core.js:298`).
fn normalize_reset_credit_expirations(input: &Value) -> Vec<String> {
    let raw = coalesce(
        input,
        &[
            "expirations",
            "expirationTimes",
            "expiresAtList",
            "expires_at_list",
            "credits",
        ],
    );
    let Some(Value::Array(items)) = raw else {
        return vec![];
    };
    let mut seen: Vec<String> = vec![];
    for value in items {
        if truthy(value) && is_object(value) {
            let status = get(value, "status")
                .map(|s| string_or_empty(s).to_lowercase())
                .unwrap_or_default();
            if !status.is_empty() && status != "available" {
                continue;
            }
        }
        let source_value = if truthy(value) && is_object(value) {
            coalesce(
                value,
                &[
                    "expiresAt",
                    "expires_at",
                    "nextExpiresAt",
                    "next_expires_at",
                ],
            )
            .cloned()
            .unwrap_or(Value::Null)
        } else {
            value.clone()
        };
        let normalized = normalize_iso_timestamp(&source_value);
        let Value::String(text) = normalized else {
            continue;
        };
        if seen.contains(&text) {
            continue;
        }
        seen.push(text);
    }
    seen.sort_by_key(|a| jssemantics::parse_iso_ms(a).unwrap_or(0));
    seen
}

/// `normalizeResetCreditGrants` (`limits/core.js:338`).
fn normalize_reset_credit_grants(input: &Value) -> Vec<Value> {
    let Value::Array(items) = input else {
        return vec![];
    };
    let mut grants = vec![];
    for entry in items {
        if !truthy(entry) || !is_object(entry) {
            continue;
        }
        let resets_left = as_f64_or_null(coalesce(entry, &["resetsLeft", "resets_left"]));
        let resets_total = as_f64_or_null(coalesce(entry, &["resetsTotal", "resets_total"]));
        let starts_at = normalize_iso_timestamp(
            &coalesce(entry, &["startsAt", "starts_at"])
                .cloned()
                .unwrap_or(Value::Null),
        );
        let ends_at = normalize_iso_timestamp(
            &coalesce(entry, &["endsAt", "ends_at"])
                .cloned()
                .unwrap_or(Value::Null),
        );
        let clears: Vec<Value> = {
            if let Some(Value::Array(list)) = get(entry, "clears") {
                let mut dedup: Vec<String> = vec![];
                for v in list {
                    let text = jssemantics::js_trim(&string_or_empty(v)).to_string();
                    if !text.is_empty() && !dedup.contains(&text) {
                        dedup.push(text);
                    }
                }
                dedup.into_iter().map(Value::String).collect()
            } else {
                vec![]
            }
        };
        let mut out = Map::new();
        if let Some(id) = get(entry, "id")
            && truthy(id)
        {
            out.insert(
                String::from("id"),
                Value::String(jssemantics::string_convert(id)),
            );
        }
        if let Some(label) = get(entry, "label")
            && truthy(label)
        {
            out.insert(
                String::from("label"),
                Value::String(jssemantics::string_convert(label)),
            );
        }
        if let Some(n) = resets_left {
            out.insert(
                String::from("resetsLeft"),
                crate::js::number(n.floor().max(0.0)),
            );
        }
        if let Some(n) = resets_total {
            out.insert(
                String::from("resetsTotal"),
                crate::js::number(n.floor().max(0.0)),
            );
        }
        if !starts_at.is_null() {
            out.insert(String::from("startsAt"), starts_at);
        }
        if !ends_at.is_null() {
            out.insert(String::from("endsAt"), ends_at);
        }
        if !clears.is_empty() {
            out.insert(String::from("clears"), Value::Array(clears));
        }
        let usable_now = coalesce(entry, &["usableNow", "usable_now"]);
        if let Some(v) = usable_now
            && !jssemantics::is_undefined(v)
        {
            out.insert(String::from("usableNow"), Value::Bool(truthy(v)));
        }
        let use_requires = coalesce(entry, &["useRequiresLimit", "use_requires_limit"]);
        if let Some(v) = use_requires
            && !jssemantics::is_undefined(v)
        {
            out.insert(String::from("useRequiresLimit"), Value::Bool(truthy(v)));
        }
        if let Some(v) = get(entry, "paused")
            && !jssemantics::is_undefined(v)
        {
            out.insert(String::from("paused"), Value::Bool(truthy(v)));
        }
        grants.push(Value::Object(out));
    }
    grants
}

/// `normalizeProviderResetCredits` (`limits/core.js:316`).
fn normalize_provider_reset_credits(input: &Value) -> Value {
    if !truthy(input) || !is_object(input) {
        return Value::Null;
    }
    let available = as_f64_or_null(coalesce(
        input,
        &[
            "availableCount",
            "available_count",
            "available",
            "remainingCount",
            "remaining_count",
        ],
    ));
    let next_expires = normalize_iso_timestamp(
        &coalesce(
            input,
            &[
                "nextExpiresAt",
                "next_expires_at",
                "nextExpirationAt",
                "next_expiration_at",
                "expiresAt",
                "expires_at",
            ],
        )
        .cloned()
        .unwrap_or(Value::Null),
    );
    let expirations = normalize_reset_credit_expirations(input);
    let first_expiration = expirations.first().cloned();
    let mut candidates: Vec<String> = vec![];
    if let Value::String(s) = &next_expires {
        candidates.push(s.clone());
    }
    if let Some(first) = first_expiration {
        candidates.push(first);
    }
    candidates.sort_by_key(|a| jssemantics::parse_iso_ms(a).unwrap_or(0));
    let effective = candidates.first().cloned();
    let grants =
        normalize_reset_credit_grants(&get(input, "grants").cloned().unwrap_or(Value::Null));
    if available.is_none() && effective.is_none() && expirations.is_empty() && grants.is_empty() {
        return Value::Null;
    }
    let mut out = Map::new();
    out.insert(
        String::from("availableCount"),
        available
            .map(|n| crate::js::number(n.floor().max(0.0)))
            .unwrap_or(Value::Null),
    );
    out.insert(
        String::from("nextExpiresAt"),
        effective.map(Value::String).unwrap_or(Value::Null),
    );
    if !expirations.is_empty() {
        out.insert(
            String::from("expirations"),
            Value::Array(expirations.into_iter().map(Value::String).collect()),
        );
    }
    if !grants.is_empty() {
        out.insert(String::from("grants"), Value::Array(grants));
    }
    Value::Object(out)
}

fn normalize_region(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    if raw.is_empty() {
        return String::new();
    }
    if raw == "cn" || raw == "en" || raw == "global" {
        return raw;
    }
    if utf16_len(&raw) <= 16 {
        raw
    } else {
        String::new()
    }
}

fn normalize_workspace_kind(value: &Value) -> String {
    if jssemantics::js_trim(&string_or_empty(value)).to_lowercase() == "personal" {
        String::from("personal")
    } else {
        String::new()
    }
}

fn normalize_adapter_id(value: &Value) -> String {
    let raw = jssemantics::js_trim(&string_or_empty(value)).to_lowercase();
    let re = regex::Regex::new(r"^[a-z0-9-]{1,32}$").expect("static");
    if re.is_match(&raw) {
        raw
    } else {
        String::new()
    }
}

/// Port of `normalizeProviderUsageSummary` (`limits/core.js:430`).
pub fn normalize_provider_usage_summary(input: Value) -> Result<Value, String> {
    if !truthy(&input) || !is_object(&input) {
        return Ok(Value::Null);
    }
    let period_value = jssemantics::js_trim(&string_or_empty(
        &get(&input, "period").cloned().unwrap_or(Value::Null),
    ))
    .to_string();
    let period = if ["today", "week", "month", "allTime"].contains(&period_value.as_str()) {
        period_value
    } else {
        String::new()
    };
    let count =
        |v: Option<&Value>| -> Option<f64> { as_f64_or_null(v).map(|n| n.trunc().max(0.0)) };
    let non_negative = |v: Option<&Value>| -> Option<f64> { as_f64_or_null(v).map(|n| n.max(0.0)) };
    let mut summary = Map::new();
    summary.insert(String::from("period"), Value::String(period));
    summary.insert(
        String::from("requests"),
        opt_number_value(count(get(&input, "requests"))),
    );
    summary.insert(
        String::from("todayTokens"),
        opt_number_value(count(coalesce(&input, &["todayTokens", "today_tokens"]))),
    );
    summary.insert(
        String::from("weekTokens"),
        opt_number_value(count(coalesce(&input, &["weekTokens", "week_tokens"]))),
    );
    summary.insert(
        String::from("inputTokens"),
        opt_number_value(count(coalesce(&input, &["inputTokens", "input_tokens"]))),
    );
    summary.insert(
        String::from("outputTokens"),
        opt_number_value(count(coalesce(&input, &["outputTokens", "output_tokens"]))),
    );
    summary.insert(
        String::from("cacheReadTokens"),
        opt_number_value(count(coalesce(
            &input,
            &["cacheReadTokens", "cache_read_tokens"],
        ))),
    );
    summary.insert(
        String::from("cacheCreationTokens"),
        opt_number_value(count(coalesce(
            &input,
            &["cacheCreationTokens", "cache_creation_tokens"],
        ))),
    );
    summary.insert(
        String::from("totalTokens"),
        opt_number_value(count(coalesce(&input, &["totalTokens", "total_tokens"]))),
    );
    summary.insert(
        String::from("standardCost"),
        opt_number_value(non_negative(coalesce(
            &input,
            &["standardCost", "standard_cost"],
        ))),
    );
    summary.insert(
        String::from("actualCost"),
        opt_number_value(non_negative(coalesce(
            &input,
            &["actualCost", "actual_cost"],
        ))),
    );
    summary.insert(
        String::from("averageDurationMs"),
        opt_number_value(non_negative(coalesce(
            &input,
            &["averageDurationMs", "average_duration_ms"],
        ))),
    );
    let any = summary
        .values()
        .any(|v| !v.is_null() && !matches!(v, Value::String(s) if s.is_empty()));
    if any {
        Ok(Value::Object(summary))
    } else {
        Ok(Value::Null)
    }
}

fn normalize_account_key_aliases_impl(values: &Value, account_key: &str) -> Vec<String> {
    let Value::Array(items) = values else {
        return vec![];
    };
    let canonical = jssemantics::js_trim(account_key).to_string();
    let mut dedup: Vec<String> = vec![];
    for v in items {
        let text = jssemantics::js_trim(&string_or_empty(v)).to_string();
        if !text.is_empty()
            && text != canonical
            && utf16_len(&text) <= 128
            && !dedup.contains(&text)
        {
            dedup.push(text);
        }
    }
    dedup.sort();
    dedup.truncate(MAX_ACCOUNT_KEY_ALIASES);
    dedup
}

fn window_rank_for(provider: &str, window: &Value, order: &[&str]) -> i64 {
    match provider {
        "codex" => {
            let additional = if get(window, "additional") == Some(&Value::Bool(true)) {
                1i64
            } else {
                0
            };
            let kind = get(window, "kind").and_then(Value::as_str).unwrap_or("");
            additional * order.len() as i64
                + order
                    .iter()
                    .position(|k| *k == kind)
                    .map(|i| i as i64)
                    .unwrap_or(-1)
        }
        "antigravity" => {
            let label = get(window, "label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let group_re = regex::Regex::new(r"^(.+) (?:5-hour|weekly)$").expect("static");
            let name = group_re
                .captures(&label)
                .map(|c| c[1].to_string())
                .unwrap_or_default();
            if name.is_empty() {
                let group = if label.contains("gemini") {
                    0i64
                } else if label.contains("claude") || label.contains("gpt") {
                    1
                } else {
                    2
                };
                let kind = get(window, "kind").and_then(Value::as_str).unwrap_or("");
                return group * order.len() as i64
                    + order
                        .iter()
                        .position(|k| *k == kind)
                        .map(|i| i as i64)
                        .unwrap_or(-1);
            }
            let rank_names = ["gemini", "gemini 4 argon", "claude/gpt"];
            let lowered = name.to_lowercase();
            let group = rank_names
                .iter()
                .position(|n| *n == lowered)
                .map(|i| i as i64)
                .unwrap_or(rank_names.len() as i64);
            let kind = get(window, "kind").and_then(Value::as_str).unwrap_or("");
            let inner = if group == rank_names.len() as i64 {
                0
            } else {
                order
                    .iter()
                    .position(|k| *k == kind)
                    .map(|i| i as i64)
                    .unwrap_or(-1)
            };
            group * order.len() as i64 + inner
        }
        "cursor" => {
            let metric = get(window, "metric").and_then(Value::as_str).unwrap_or("");
            let label = get(window, "label").and_then(Value::as_str).unwrap_or("");
            if metric == "spend" {
                4
            } else if label == "Requests" || label == "Cursor Models" {
                0
            } else if label == "Other Models" {
                1
            } else if label == "Grok Bot" {
                2
            } else {
                3
            }
        }
        _ => {
            let kind = get(window, "kind").and_then(Value::as_str).unwrap_or("");
            order
                .iter()
                .position(|k| *k == kind)
                .map(|i| i as i64)
                .unwrap_or(-1)
        }
    }
}

fn is_placeholder(_provider: &str, _row: &Value) -> bool {
    false
}

fn is_configured_provider(provider: &Value) -> bool {
    let key = get(provider, "accountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    let status = get(provider, "status")
        .and_then(Value::as_str)
        .unwrap_or("");
    let provider_id = get(provider, "provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    !key.is_empty()
        && status != "notConfigured"
        && status != "disabled"
        && !is_placeholder(provider_id, provider)
}

fn provider_aggregate_key(provider: &Value) -> String {
    let provider_id = get(provider, "provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    let account_key = get(provider, "accountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    let status = get(provider, "status")
        .and_then(Value::as_str)
        .unwrap_or("");
    let base = format!(
        "{}:{}",
        provider_id,
        if account_key.is_empty() {
            status
        } else {
            account_key
        }
    );
    let region = get(provider, "region")
        .and_then(Value::as_str)
        .unwrap_or("");
    let source = get(provider, "source")
        .and_then(Value::as_str)
        .unwrap_or("");
    let device = get(provider, "sourceDeviceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let email = get(provider, "accountEmail")
        .and_then(Value::as_str)
        .unwrap_or("");
    match provider_id {
        "alibaba" => format!("{base}:{region}"),
        "antigravity" => {
            if !email.is_empty() && is_configured_provider(provider) {
                base
            } else {
                format!("{base}:device:{device}")
            }
        }
        "muse" => {
            let source_key = format!("{base}:source:{source}");
            if source == "web" {
                source_key
            } else {
                format!("{source_key}:device:{device}")
            }
        }
        "qoder" => {
            let site_key = format!("{base}:site:{region}");
            if account_key
                == "sha256:c325fbf2f2b9a182e7edbdf6f2163efde2b6b8c460a7c93bcc607c8cf31a5b52"
            {
                format!("{site_key}:device:{device}")
            } else {
                site_key
            }
        }
        _ => base,
    }
}

fn provider_collapse_key(provider: &Value, aggregate_key: &str) -> String {
    let provider_id = get(provider, "provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    match provider_id {
        "antigravity" => String::from(aggregate_key),
        "muse" => {
            let source = get(provider, "source")
                .and_then(Value::as_str)
                .unwrap_or("");
            if source == "web" {
                String::from("muse:source:web")
            } else {
                String::from(aggregate_key)
            }
        }
        "qoder" => {
            if qoder_preserve_stale_account(provider) {
                String::from(aggregate_key)
            } else {
                String::new()
            }
        }
        _ => String::from(aggregate_key),
    }
}

fn has_collapse_policy(provider_id: &str) -> bool {
    matches!(provider_id, "antigravity" | "muse" | "qoder")
}

fn qoder_preserve_stale_account(row: &Value) -> bool {
    let key = get(row, "accountKey").and_then(Value::as_str).unwrap_or("");
    let status = get(row, "status").and_then(Value::as_str).unwrap_or("");
    !key.is_empty() && status != "notConfigured" && status != "disabled"
}

fn preserve_account_policy(provider_id: &str) -> bool {
    matches!(provider_id, "copilot" | "minimax")
}

fn preserve_stale_account_policy(provider: &Value) -> bool {
    let provider_id = get(provider, "provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    match provider_id {
        "copilot" | "minimax" => true,
        "qoder" => qoder_preserve_stale_account(provider),
        _ => false,
    }
}

fn provider_freshness_key(provider: &Value) -> String {
    let provider_id = get(provider, "provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    let source = get(provider, "source")
        .and_then(Value::as_str)
        .unwrap_or("");
    let account_key = get(provider, "accountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    match provider_id {
        "minimax" | "muse" => format!("{provider_id}:{source}"),
        "opendesign" => {
            if account_key.is_empty() {
                String::from(provider_id)
            } else {
                format!("opendesign:{account_key}")
            }
        }
        _ => String::from(provider_id),
    }
}

fn provider_snapshot_rank(provider: &Value) -> i64 {
    let provider_id = get(provider, "provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    let count = match get(provider, "windows") {
        Some(Value::Array(list)) => list.len() as i64,
        _ => 0,
    };
    match provider_id {
        "codex" => i64::from(count > 0),
        "opencode" => count,
        _ => 0,
    }
}

fn suppress_candidates(provider_id: &str, rows: &[Value], multi_account: bool) -> Vec<usize> {
    match provider_id {
        "minimax" => {
            let sources: Vec<String> = rows
                .iter()
                .filter(|row| {
                    !get(row, "accountKey")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .is_empty()
                })
                .map(|row| {
                    get(row, "source")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                })
                .collect();
            rows.iter()
                .enumerate()
                .filter(|(_, row)| {
                    let key = get(row, "accountKey").and_then(Value::as_str).unwrap_or("");
                    let source = get(row, "source").and_then(Value::as_str).unwrap_or("");
                    key.is_empty()
                        && (sources.contains(&source.to_string())
                            || (!sources.is_empty() && source.is_empty()))
                })
                .map(|(i, _)| i)
                .collect()
        }
        "opendesign" => {
            if !rows.iter().any(is_configured_provider) {
                return vec![];
            }
            rows.iter()
                .enumerate()
                .filter(|(_, row)| {
                    let key = get(row, "accountKey").and_then(Value::as_str).unwrap_or("");
                    let status = get(row, "status").and_then(Value::as_str).unwrap_or("");
                    !(multi_account && !key.is_empty())
                        && ["notConfigured", "disabled"].contains(&status)
                })
                .map(|(i, _)| i)
                .collect()
        }
        "qoder" => {
            let portable: Vec<&Value> = rows
                .iter()
                .filter(|row| {
                    get(row, "accountKeyPortable") == Some(&Value::Bool(true))
                        && is_configured_provider(row)
                })
                .collect();
            rows.iter()
                .enumerate()
                .filter(|(_, row)| {
                    let key = get(row, "accountKey").and_then(Value::as_str).unwrap_or("");
                    if get(row, "accountKeyPortable") == Some(&Value::Bool(true))
                        || key.is_empty()
                        || key == "sha256:c325fbf2f2b9a182e7edbdf6f2163efde2b6b8c460a7c93bcc607c8cf31a5b52"
                    {
                        return false;
                    }
                    let region = get(row, "region").and_then(Value::as_str).unwrap_or("");
                    let matches: Vec<&&Value> = portable
                        .iter()
                        .filter(|account| {
                            let acc_region = get(account, "region").and_then(Value::as_str).unwrap_or("");
                            let aliases = match get(account, "accountKeyAliases") {
                                Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect::<Vec<_>>(),
                                _ => vec![],
                            };
                            region == acc_region && aliases.contains(&key)
                        })
                        .collect();
                    if matches.len() == 1 {
                        let winner = matches[0];
                        let winner_ok = get(winner, "status").and_then(Value::as_str) == Some("ok");
                        let winner_stale = get(winner, "stale") == Some(&Value::Bool(true));
                        let row_stale = get(row, "stale") == Some(&Value::Bool(true));
                        winner_ok && (!winner_stale || row_stale)
                    } else {
                        false
                    }
                })
                .map(|(i, _)| i)
                .collect()
        }
        _ => vec![],
    }
}

fn carry_observation(provider_id: &str, winner: Value, loser: &Value) -> Value {
    if provider_id != "minimax" {
        return winner;
    }
    if get(loser, "provider").and_then(Value::as_str) != Some("minimax") {
        return winner;
    }
    let winner_key = get(&winner, "accountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    let loser_key = get(loser, "accountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    if winner_key.is_empty() || winner_key != loser_key {
        return winner;
    }
    let winner_region = get(&winner, "region").and_then(Value::as_str).unwrap_or("");
    let loser_region = get(loser, "region").and_then(Value::as_str).unwrap_or("");
    if winner_region.is_empty() || winner_region != loser_region {
        return winner;
    }
    let winner_related = get(&winner, "relatedAccountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    let loser_related = get(loser, "relatedAccountKey")
        .cloned()
        .unwrap_or(Value::Null);
    if !winner_related.is_empty() || loser_related.is_null() {
        return winner;
    }
    if let Value::Object(mut map) = winner {
        map.insert(String::from("relatedAccountKey"), loser_related);
        Value::Object(map)
    } else {
        winner
    }
}

/// Port of `normalizeLimitProvider` (`limits/core.js:475`).
pub fn normalize_limit_provider(input: Value) -> Result<Value, String> {
    if !truthy(&input) || !is_object(&input) {
        return Ok(Value::Null);
    }
    let Some(provider) =
        normalize_provider_id(&get(&input, "provider").cloned().unwrap_or(Value::Null))
    else {
        return Ok(Value::Null);
    };
    let account_key_raw = get(&input, "accountKey").cloned().unwrap_or(Value::Null);
    let account_key = if truthy(&account_key_raw) {
        jssemantics::string_convert(&account_key_raw)
    } else {
        String::new()
    };
    let source = normalize_source(&get(&input, "source").cloned().unwrap_or(Value::Null));
    let related_raw = get(&input, "relatedAccountKey")
        .cloned()
        .unwrap_or(Value::Null);
    let related_account_key = {
        let is_candidate = provider == "minimax"
            && source == "api"
            && matches!(&related_raw, Value::String(s) if {
                let b = s.as_bytes();
                s.starts_with("sha256:") && b.len() == 71 && s[7..].bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                    && *s != account_key
            });
        if is_candidate {
            related_raw.as_str().unwrap_or("").to_string()
        } else {
            String::new()
        }
    };
    let aliases = normalize_account_key_aliases_impl(
        &get(&input, "accountKeyAliases")
            .cloned()
            .unwrap_or(Value::Null),
        &account_key,
    );
    let account_label =
        normalize_account_label(&get(&input, "accountLabel").cloned().unwrap_or(Value::Null));
    let mut windows: Vec<Value> = match get(&input, "windows") {
        Some(Value::Array(list)) => {
            let mut out = vec![];
            for w in list {
                let normalized = normalize_limit_window(w.clone())?;
                if !normalized.is_null() {
                    out.push(normalized);
                }
            }
            out
        }
        _ => vec![],
    };
    let provider_for_rank = provider.clone();
    windows.sort_by(|a, b| {
        window_rank_for(&provider_for_rank, a, &WINDOW_ORDER).cmp(&window_rank_for(
            &provider_for_rank,
            b,
            &WINDOW_ORDER,
        ))
    });
    let balance =
        normalize_provider_balance(&get(&input, "balance").cloned().unwrap_or(Value::Null));
    let adapter_id = if provider == "thirdparty" {
        normalize_adapter_id(
            &coalesce(&input, &["adapterId", "adapter_id"])
                .cloned()
                .unwrap_or(Value::Null),
        )
    } else {
        String::new()
    };
    let usage_summary = normalize_provider_usage_summary(
        coalesce(&input, &["usageSummary", "usage_summary"])
            .cloned()
            .unwrap_or(Value::Null),
    )?;
    if !balance.is_null()
        && get(&balance, "amount").is_some_and(|a| !a.is_null())
        && !windows
            .iter()
            .any(|w| get(w, "metric").and_then(Value::as_str) == Some("credits"))
    {
        let synth_input = {
            let mut m = Map::new();
            m.insert(String::from("kind"), Value::String(String::from("billing")));
            m.insert(
                String::from("metric"),
                Value::String(String::from("credits")),
            );
            m.insert(
                String::from("label"),
                Value::String(String::from("Balance")),
            );
            m.insert(
                String::from("remaining"),
                get(&balance, "amount").cloned().unwrap_or(Value::Null),
            );
            m.insert(
                String::from("currency"),
                get(&balance, "currency").cloned().unwrap_or(Value::Null),
            );
            Value::Object(m)
        };
        let synthesized = normalize_limit_window(synth_input)?;
        windows.push(synthesized);
    }
    let action_required = normalize_action_required(
        &get(&input, "actionRequired")
            .cloned()
            .unwrap_or(Value::Null),
    );
    let mut out = Map::new();
    out.insert(String::from("provider"), Value::String(provider.clone()));
    if !adapter_id.is_empty() {
        out.insert(String::from("adapterId"), Value::String(adapter_id));
    }
    out.insert(
        String::from("accountKey"),
        Value::String(account_key.clone()),
    );
    if provider == "qoder"
        && !account_key.is_empty()
        && get(&input, "accountKeyPortable") == Some(&Value::Bool(true))
    {
        out.insert(String::from("accountKeyPortable"), Value::Bool(true));
    }
    if !related_account_key.is_empty() {
        out.insert(
            String::from("relatedAccountKey"),
            Value::String(related_account_key),
        );
    }
    if provider == "opencode" && get(&input, "webAccountKey").is_some_and(truthy) {
        out.insert(
            String::from("webAccountKey"),
            Value::String(jssemantics::string_convert(
                get(&input, "webAccountKey").unwrap(),
            )),
        );
    }
    if !aliases.is_empty() {
        out.insert(
            String::from("accountKeyAliases"),
            Value::Array(aliases.into_iter().map(Value::String).collect()),
        );
    }
    out.insert(String::from("accountLabel"), Value::String(account_label));
    out.insert(
        String::from("planLabel"),
        Value::String(normalize_account_label(
            &get(&input, "planLabel").cloned().unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("accountName"),
        Value::String(normalize_account_name(
            &coalesce(&input, &["accountName", "accountLogin", "login"])
                .cloned()
                .unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("accountEmail"),
        Value::String(normalize_account_email(
            &coalesce(&input, &["accountEmail", "email"])
                .cloned()
                .unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("workspaceKind"),
        Value::String(normalize_workspace_kind(
            &get(&input, "workspaceKind").cloned().unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("status"),
        Value::String(normalize_status(
            &get(&input, "status").cloned().unwrap_or(Value::Null),
        )),
    );
    if !action_required.is_empty() {
        out.insert(
            String::from("actionRequired"),
            Value::String(action_required),
        );
    }
    out.insert(String::from("source"), Value::String(source));
    out.insert(
        String::from("sourceDetail"),
        Value::String(normalize_source_detail(
            &coalesce(&input, &["sourceDetail", "source_detail"])
                .cloned()
                .unwrap_or(Value::Null),
        )),
    );
    let updated =
        normalize_iso_timestamp(&get(&input, "updatedAt").cloned().unwrap_or(Value::Null));
    let updated = if updated.is_null() {
        normalize_iso_timestamp(&get(&input, "checkedAt").cloned().unwrap_or(Value::Null))
    } else {
        updated
    };
    out.insert(String::from("updatedAt"), updated);
    out.insert(String::from("windows"), Value::Array(windows));
    out.insert(
        String::from("balanceUsd"),
        number_or_null(&get(&input, "balanceUsd").cloned().unwrap_or(Value::Null)),
    );
    out.insert(String::from("balance"), balance);
    if !usage_summary.is_null() {
        out.insert(String::from("usageSummary"), usage_summary);
    }
    out.insert(
        String::from("resetCredits"),
        normalize_provider_reset_credits(
            &coalesce(
                &input,
                &[
                    "resetCredits",
                    "rateLimitResetCredits",
                    "rate_limit_reset_credits",
                ],
            )
            .cloned()
            .unwrap_or(Value::Null),
        ),
    );
    out.insert(
        String::from("region"),
        Value::String(normalize_region(
            &get(&input, "region").cloned().unwrap_or(Value::Null),
        )),
    );
    Ok(Value::Object(out))
}

fn normalize_refresh_ms(value: &Value) -> f64 {
    match as_number(value) {
        Some(n) if n > 0.0 => crate::js::math_round(n),
        _ => DEFAULT_LIMITS_REFRESH_MS,
    }
}

/// Port of `normalizeLimitsSummary` (`limits/core.js:532`).
pub fn normalize_limits_summary(input: Value) -> Result<Value, String> {
    let source = if truthy(&input) && is_object(&input) {
        input
    } else {
        Value::Object(Map::new())
    };
    let mut providers = vec![];
    if let Some(Value::Array(list)) = get(&source, "providers") {
        for p in list {
            let normalized = normalize_limit_provider(p.clone())?;
            if !normalized.is_null() {
                providers.push(normalized);
            }
        }
    }
    let multi: Vec<String> = {
        let list = match get(&source, "multiAccountProviders") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect::<Vec<_>>(),
            _ => vec![],
        };
        LIMIT_PROVIDER_IDS
            .iter()
            .filter(|id| list.iter().any(|x| x == *id))
            .map(|id| String::from(*id))
            .collect()
    };
    let mut out = Map::new();
    if !multi.is_empty() {
        out.insert(
            String::from("multiAccountProviders"),
            Value::Array(multi.into_iter().map(Value::String).collect()),
        );
    }
    out.insert(
        String::from("updatedAt"),
        normalize_iso_timestamp(&get(&source, "updatedAt").cloned().unwrap_or(Value::Null)),
    );
    out.insert(
        String::from("refreshMs"),
        crate::js::number(normalize_refresh_ms(
            &get(&source, "refreshMs").cloned().unwrap_or(Value::Null),
        )),
    );
    out.insert(String::from("providers"), Value::Array(providers));
    Ok(Value::Object(out))
}

fn status_rank(status: &str) -> i64 {
    match status {
        "ok" => 3,
        "rateLimited" => 2,
        "sourceRateLimited" | "unauthorized" | "unavailable" | "error" => 1,
        _ => 0,
    }
}

fn timestamp_ms(value: &Value) -> f64 {
    let text = if truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    };
    match jssemantics::parse_iso_ms(&text) {
        Some(ms) => ms as f64,
        None => 0.0,
    }
}

fn normalize_sync_upload_interval_ms(value: f64) -> f64 {
    if [0.0, 600_000.0, 1_200_000.0, 1_800_000.0].contains(&value) {
        value
    } else {
        0.0
    }
}

fn stale_after_ms_for_sync_upload(sync_upload_interval_ms: f64, stale_after_ms: f64) -> f64 {
    let base = if stale_after_ms.is_finite() && stale_after_ms > 0.0 {
        stale_after_ms
    } else {
        0.0
    };
    if base <= 0.0 {
        return 0.0;
    }
    let interval_ms = normalize_sync_upload_interval_ms(sync_upload_interval_ms);
    if interval_ms > 0.0 {
        base.max(interval_ms * 2.0)
    } else {
        base
    }
}

/// Port of `isProviderStale` (`limits/core.js:550`).
pub fn is_provider_stale(
    provider: Value,
    summary: Value,
    device: Value,
    stale_after_ms: Value,
    now_ms: Value,
) -> Result<Value, String> {
    if provider.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'updatedAt')",
        )); // recorded-literal: V8 error text
    }
    if jssemantics::is_undefined(&provider) {
        return Err(String::from(
            "Cannot read properties of undefined (reading 'updatedAt')",
        )); // recorded-literal: V8 error text
    }
    if get(&device, "stale") == Some(&Value::Bool(true)) {
        return Ok(Value::Bool(true));
    }
    let updated_raw = get(&provider, "updatedAt").cloned().unwrap_or(Value::Null);
    let updated_text = if truthy(&updated_raw) {
        updated_raw
    } else {
        if summary.is_null() {
            return Err(String::from(
                "Cannot read properties of null (reading 'updatedAt')",
            )); // recorded-literal: V8 error text
        }
        if jssemantics::is_undefined(&summary) {
            return Err(String::from(
                "Cannot read properties of undefined (reading 'updatedAt')",
            )); // recorded-literal: V8 error text
        }
        get(&summary, "updatedAt").cloned().unwrap_or(Value::Null)
    };
    let updated_at = timestamp_ms(&updated_text);
    if updated_at == 0.0 {
        return Ok(Value::Bool(false));
    }
    let interval = jssemantics::to_number(
        &get(&device, "syncUploadIntervalMs")
            .cloned()
            .unwrap_or(Value::Null),
    );
    let stale = jssemantics::to_number(&stale_after_ms);
    let refresh = normalize_refresh_ms(&get(&summary, "refreshMs").cloned().unwrap_or(Value::Null));
    let threshold = (refresh * 2.0).max(stale_after_ms_for_sync_upload(interval, stale));
    let now = jssemantics::to_number(&now_ms);
    if threshold > 0.0 {
        Ok(Value::Bool(now - updated_at > threshold))
    } else {
        Ok(Value::Bool(false))
    }
}

fn carry_provider_balance(winner: Value, loser: &Value) -> Value {
    let loser_stale = get(loser, "stale") == Some(&Value::Bool(true));
    let winner_has_balance = get(&winner, "balance").is_some_and(|b| !b.is_null());
    let loser_balance = get(loser, "balance").cloned().unwrap_or(Value::Null);
    if loser_balance.is_null() || winner_has_balance || loser_stale {
        return winner;
    }
    let winner_has_credits = match get(&winner, "windows") {
        Some(Value::Array(list)) => list
            .iter()
            .any(|w| get(w, "metric").and_then(Value::as_str) == Some("credits")),
        _ => false,
    };
    let loser_credits_window = match get(loser, "windows") {
        Some(Value::Array(list)) => list
            .iter()
            .find(|w| get(w, "metric").and_then(Value::as_str) == Some("credits"))
            .cloned(),
        _ => None,
    };
    let windows = if let (Some(cw), false) = (loser_credits_window.clone(), winner_has_credits) {
        let mut list = match get(&winner, "windows") {
            Some(Value::Array(items)) => items.clone(),
            _ => vec![],
        };
        list.push(cw);
        Value::Array(list)
    } else {
        get(&winner, "windows").cloned().unwrap_or(Value::Null)
    };
    let mut out = match &winner {
        Value::Object(m) => m.clone(),
        _ => return winner,
    };
    out.insert(String::from("balance"), loser_balance);
    if !windows.is_null() {
        out.insert(String::from("windows"), windows);
    } else {
        out.remove("windows");
    }
    Value::Object(out)
}

fn pick_better_provider(current: Value, candidate: Value, multi_account: bool) -> Value {
    if current.is_null() {
        return candidate;
    }
    let winner = better_provider(&current, &candidate);
    let (winner, loser) = if winner {
        (current, candidate)
    } else {
        (candidate, current)
    };
    if multi_account
        && get(&winner, "accountKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            != get(&loser, "accountKey")
                .and_then(Value::as_str)
                .unwrap_or("")
    {
        return winner;
    }
    let balanced = carry_provider_balance(winner, &loser);
    let provider_id = get(&balanced, "provider")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if provider_id == "minimax" {
        carry_observation(&provider_id, balanced, &loser)
    } else {
        balanced
    }
}

/// Returns true when `current` wins over `candidate`.
fn better_provider(current: &Value, candidate: &Value) -> bool {
    let current_stale = get(current, "stale") == Some(&Value::Bool(true));
    let candidate_stale = get(candidate, "stale") == Some(&Value::Bool(true));
    if current_stale != candidate_stale {
        return !current_stale;
    }
    let rank_diff = status_rank(
        get(candidate, "status")
            .and_then(Value::as_str)
            .unwrap_or(""),
    ) - status_rank(get(current, "status").and_then(Value::as_str).unwrap_or(""));
    if rank_diff != 0 {
        return rank_diff < 0;
    }
    let window_diff = provider_snapshot_rank(candidate) - provider_snapshot_rank(current);
    if window_diff != 0 {
        return window_diff < 0;
    }
    timestamp_ms(&get(candidate, "updatedAt").cloned().unwrap_or(Value::Null))
        < timestamp_ms(&get(current, "updatedAt").cloned().unwrap_or(Value::Null))
}

fn provider_collapse_key_for(candidate: &Value, multi_account: bool) -> String {
    let account_key = get(candidate, "accountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    let provider_id = get(candidate, "provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    let aggregate = provider_aggregate_key(candidate);
    if multi_account && !account_key.is_empty() {
        return aggregate;
    }
    if preserve_account_policy(provider_id) && !account_key.is_empty() {
        return aggregate;
    }
    if has_collapse_policy(provider_id) {
        let key = provider_collapse_key(candidate, &aggregate);
        if (!key.is_empty() || provider_id != "qoder" || qoder_preserve_stale_account(candidate))
            && (!key.is_empty() || provider_id != "qoder")
            && !key.is_empty()
        {
            return key;
        }
        if !key.is_empty() {
            return key;
        }
        // qoder's policy can return an empty key, which is falsy and falls through.
    }
    if PORTABLE_ACCOUNT_PROVIDERS.contains(&provider_id) && is_configured_provider(candidate) {
        return aggregate;
    }
    String::from(provider_id)
}

/// Port of `aggregateLimits` (`limits/core.js:651`).
pub fn aggregate_limits(
    devices: Value,
    stale_after_ms: Value,
    now_ms: Value,
) -> Result<Value, String> {
    let now = if jssemantics::is_undefined(&now_ms) {
        js_now()
    } else {
        match jssemantics::date_constructor_ms(&now_ms) {
            Some(ms) => ms as f64,
            None => f64::NAN,
        }
    };
    let stale_ms = if jssemantics::is_undefined(&stale_after_ms) {
        0.0
    } else {
        jssemantics::to_number(&stale_after_ms)
    };
    if truthy(&devices) && !devices.is_array() {
        return Err(String::from("(devices || []).flatMap is not a function")); // recorded-literal: V8 error text
    }
    if !now.is_finite() || now.abs() > 8_640_000_000_000_000.0 {
        return Err(String::from("Invalid time value")); // recorded-literal: V8 error text
    }
    let device_list: Vec<Value> = match &devices {
        Value::Array(list) => list.clone(),
        _ => vec![],
    };
    let aggregate_updated = Value::String(iso_from_ms(now.trunc() as i64));
    let mut multi_account: Vec<String> = vec![];
    for device in &device_list {
        let summary =
            normalize_limits_summary(get(device, "limits").cloned().unwrap_or(Value::Null))?;
        if let Some(Value::Array(items)) = get(&summary, "multiAccountProviders") {
            for item in items {
                if let Value::String(id) = item
                    && !multi_account.contains(id)
                {
                    multi_account.push(id.clone());
                }
            }
        }
    }
    let mut by_key: Vec<(String, Value)> = vec![];
    let mut candidates_by_key: Vec<(String, Vec<Value>)> = vec![];
    let mut opencode_candidates: Vec<Value> = vec![];
    let mut configured_accounts: Vec<String> = vec![];
    let mut fresh_configured: Vec<String> = vec![];
    let mut fresh_observations: Vec<String> = vec![];
    let mut configured_lanes: Vec<String> = vec![];

    for device in &device_list {
        let summary =
            normalize_limits_summary(get(device, "limits").cloned().unwrap_or(Value::Null))?;
        let providers = match get(&summary, "providers") {
            Some(Value::Array(list)) => list.clone(),
            _ => vec![],
        };
        for provider in &providers {
            let device_id = {
                let raw = get(device, "deviceId").cloned().unwrap_or(Value::Null);
                if truthy(&raw) {
                    jssemantics::string_convert(&raw)
                } else {
                    String::new()
                }
            };
            let stale = is_provider_stale(
                provider.clone(),
                summary.clone(),
                device.clone(),
                crate::js::number(stale_ms),
                crate::js::number(now),
            )?;
            let mut candidate = match provider {
                Value::Object(m) => m.clone(),
                _ => continue,
            };
            candidate.insert(String::from("sourceDeviceId"), Value::String(device_id));
            candidate.insert(String::from("stale"), stale);
            let candidate = Value::Object(candidate);
            let freshness = provider_freshness_key(&candidate);
            if is_configured_provider(&candidate) {
                if !configured_accounts.contains(&freshness) {
                    configured_accounts.push(freshness.clone());
                }
                let mut lane_probe = match &candidate {
                    Value::Object(m) => m.clone(),
                    _ => Map::new(),
                };
                lane_probe.insert(String::from("accountKey"), Value::String(String::new()));
                let lane_key = provider_freshness_key(&Value::Object(lane_probe));
                if !configured_lanes.contains(&lane_key) {
                    configured_lanes.push(lane_key);
                }
            }
            if get(&candidate, "stale") != Some(&Value::Bool(true)) {
                if !fresh_observations.contains(&freshness) {
                    fresh_observations.push(freshness.clone());
                }
                if is_configured_provider(&candidate) && !fresh_configured.contains(&freshness) {
                    fresh_configured.push(freshness.clone());
                }
            }
            let key = provider_aggregate_key(&candidate);
            if get(&candidate, "provider").and_then(Value::as_str) == Some("opencode")
                && is_configured_provider(&candidate)
            {
                opencode_candidates.push(candidate);
                continue;
            }
            match candidates_by_key.iter_mut().find(|(k, _)| *k == key) {
                Some((_, list)) => list.push(candidate),
                None => candidates_by_key.push((key, vec![candidate])),
            }
        }
    }

    for (key, candidates) in &candidates_by_key {
        let mut winner = Value::Null;
        for candidate in candidates {
            let multi = {
                let pid = get(candidate, "provider")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                multi_account.iter().any(|m| m == pid)
            };
            winner = pick_better_provider(winner, candidate.clone(), multi);
        }
        by_key.push((key.clone(), winner));
    }
    for group in group_opencode_candidates(&opencode_candidates) {
        let provider = merge_opencode_provider_components(&group)?;
        let key = provider_aggregate_key(&provider);
        match by_key.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => *v = provider,
            None => by_key.push((key, provider)),
        }
    }

    let suppressed = compute_suppressed(&by_key, &multi_account);
    let mut by_provider: Vec<(String, Value)> = vec![];
    for (index, (_, candidate)) in by_key.iter().enumerate() {
        if suppressed.contains(&index) {
            continue;
        }
        let provider_id = get(candidate, "provider")
            .and_then(Value::as_str)
            .unwrap_or("");
        let multi = multi_account.iter().any(|m| m == provider_id);
        let account_key = get(candidate, "accountKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        let known_account =
            !account_key.is_empty() && (multi || preserve_stale_account_policy(candidate));
        let freshness = provider_freshness_key(candidate);
        if multi && account_key.is_empty() {
            let mut probe = match candidate {
                Value::Object(m) => m.clone(),
                _ => Map::new(),
            };
            probe.insert(String::from("accountKey"), Value::String(String::new()));
            let lane = provider_freshness_key(&Value::Object(probe));
            if configured_lanes.contains(&lane) {
                continue;
            }
        }
        let has_fresh = fresh_observations.contains(&freshness);
        if !known_account && get(candidate, "stale") == Some(&Value::Bool(true)) && has_fresh {
            continue;
        }
        let configured = if has_fresh {
            &fresh_configured
        } else {
            &configured_accounts
        };
        if !known_account && !is_configured_provider(candidate) && configured.contains(&freshness) {
            continue;
        }
        let collapse_key = provider_collapse_key_for(candidate, multi);
        let existing = by_provider
            .iter()
            .find(|(k, _)| *k == collapse_key)
            .map(|(_, v)| v.clone());
        let merged = match existing {
            Some(current) => pick_better_provider(current, candidate.clone(), multi),
            None => candidate.clone(),
        };
        match by_provider.iter_mut().find(|(k, _)| *k == collapse_key) {
            Some((_, v)) => *v = merged,
            None => by_provider.push((collapse_key, merged)),
        }
    }
    let mut rows: Vec<Value> = by_provider.into_iter().map(|(_, v)| v).collect();
    rows.sort_by(|a, b| {
        let pa = get(a, "provider").and_then(Value::as_str).unwrap_or("");
        let pb = get(b, "provider").and_then(Value::as_str).unwrap_or("");
        let order = pa.cmp(pb);
        if order != std::cmp::Ordering::Equal {
            return order;
        }
        let label_of = |row: &Value| {
            for key in ["accountEmail", "accountName", "accountLabel", "accountKey"] {
                if let Some(Value::String(s)) = get(row, key)
                    && !s.is_empty()
                {
                    return s.clone();
                }
            }
            String::new()
        };
        label_of(a).cmp(&label_of(b))
    });
    let mut out = Map::new();
    out.insert(String::from("updatedAt"), aggregate_updated);
    out.insert(String::from("providers"), Value::Array(rows));
    Ok(Value::Object(out))
}

fn compute_suppressed(by_key: &[(String, Value)], multi_account: &[String]) -> Vec<usize> {
    let mut rows_by_provider: Vec<(String, Vec<usize>)> = vec![];
    for (index, (_, row)) in by_key.iter().enumerate() {
        let provider_id = get(row, "provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        match rows_by_provider.iter_mut().find(|(p, _)| *p == provider_id) {
            Some((_, list)) => list.push(index),
            None => rows_by_provider.push((provider_id, vec![index])),
        }
    }
    let mut suppressed: Vec<usize> = vec![];
    for (provider_id, indices) in rows_by_provider {
        if !matches!(provider_id.as_str(), "minimax" | "opendesign" | "qoder") {
            continue;
        }
        let rows: Vec<Value> = indices.iter().map(|i| by_key[*i].1.clone()).collect();
        let multi = multi_account.contains(&provider_id);
        for local in suppress_candidates(&provider_id, &rows, multi) {
            suppressed.push(indices[local]);
        }
    }
    suppressed
}

fn opencode_identity_keys(provider: &Value) -> Vec<String> {
    if get(provider, "provider").and_then(Value::as_str) != Some("opencode") {
        return vec![];
    }
    let mut keys: Vec<String> = vec![];
    let mut push = |v: &Value| {
        let text = jssemantics::js_trim(&string_or_empty(v)).to_string();
        if !text.is_empty() && !keys.contains(&text) {
            keys.push(text);
        }
    };
    push(&get(provider, "accountKey").cloned().unwrap_or(Value::Null));
    push(
        &get(provider, "webAccountKey")
            .cloned()
            .unwrap_or(Value::Null),
    );
    if let Some(Value::Array(list)) = get(provider, "accountKeyAliases") {
        for item in list {
            push(item);
        }
    }
    keys
}

fn group_opencode_candidates(candidates: &[Value]) -> Vec<Vec<Value>> {
    let mut groups: Vec<(Vec<Value>, Vec<String>)> = vec![];
    for candidate in candidates {
        let identity = opencode_identity_keys(candidate);
        let matching: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, (_, keys))| identity.iter().any(|k| keys.contains(k)))
            .map(|(i, _)| i)
            .collect();
        if matching.is_empty() {
            groups.push((vec![candidate.clone()], identity));
            continue;
        }
        let mut merged_candidates = vec![candidate.clone()];
        let mut merged_keys = identity;
        for index in matching.iter().rev() {
            let (list, keys) = groups.remove(*index);
            for c in list {
                merged_candidates.push(c);
            }
            for k in keys {
                if !merged_keys.contains(&k) {
                    merged_keys.push(k);
                }
            }
        }
        groups.push((merged_candidates, merged_keys));
    }
    groups.into_iter().map(|(list, _)| list).collect()
}

fn opencode_tiebreak_key(provider: &Value) -> String {
    let parts = Value::Array(vec![
        get(provider, "sourceDeviceId")
            .cloned()
            .unwrap_or(Value::String(String::new())),
        get(provider, "source")
            .cloned()
            .unwrap_or(Value::String(String::new())),
        get(provider, "accountLabel")
            .cloned()
            .unwrap_or(Value::String(String::new())),
        get(provider, "windows")
            .cloned()
            .unwrap_or(Value::Array(vec![])),
        get(provider, "balanceUsd").cloned().unwrap_or(Value::Null),
    ]);
    jssemantics::stringify(&parts)
}

fn better_opencode_provider(current: &Value, candidate: &Value) -> bool {
    let current_stale = get(current, "stale") == Some(&Value::Bool(true));
    let candidate_stale = get(candidate, "stale") == Some(&Value::Bool(true));
    if current_stale != candidate_stale {
        return !current_stale;
    }
    let rank_diff = status_rank(
        get(candidate, "status")
            .and_then(Value::as_str)
            .unwrap_or(""),
    ) - status_rank(get(current, "status").and_then(Value::as_str).unwrap_or(""));
    if rank_diff != 0 {
        return rank_diff < 0;
    }
    let time_diff = timestamp_ms(&get(candidate, "updatedAt").cloned().unwrap_or(Value::Null))
        - timestamp_ms(&get(current, "updatedAt").cloned().unwrap_or(Value::Null));
    if time_diff != 0.0 {
        return time_diff < 0.0;
    }
    let window_diff = provider_snapshot_rank(candidate) - provider_snapshot_rank(current);
    if window_diff != 0 {
        return window_diff < 0;
    }
    opencode_tiebreak_key(candidate) <= opencode_tiebreak_key(current)
}

fn opencode_window_source_rank(window: &Value) -> i64 {
    match get(window, "source").and_then(Value::as_str) {
        Some("web") => 2,
        Some("local") => 1,
        _ => 0,
    }
}

/// Port of `openCodeWindowKey` (`providers/opencode/corePolicy.js`).
pub fn open_code_window_key(window: Value) -> Result<Value, String> {
    let normalized = normalize_limit_window(window)?;
    if normalized.is_null() {
        return Ok(Value::String(String::new()));
    }
    let kind = get(&normalized, "kind").cloned().unwrap_or(Value::Null);
    let metric = get(&normalized, "metric").cloned().unwrap_or(Value::Null);
    let label = get(&normalized, "label").cloned().unwrap_or(Value::Null);
    let parts: Vec<String> = [kind, metric, label]
        .iter()
        .map(|v| {
            if truthy(v) {
                jssemantics::string_convert(v)
            } else {
                String::new()
            }
        })
        .collect();
    Ok(Value::String(parts.join(":")))
}

fn better_opencode_window(
    current: Option<(Value, Value)>,
    candidate: (Value, Value),
) -> (Value, Value) {
    let Some(current) = current else {
        return candidate;
    };
    let (cw, cp) = &current;
    let (nw, np) = &candidate;
    let source_diff = opencode_window_source_rank(nw) - opencode_window_source_rank(cw);
    if source_diff != 0 {
        return if source_diff > 0 { candidate } else { current };
    }
    if get(cp, "provider").and_then(Value::as_str) == get(np, "provider").and_then(Value::as_str)
        && opencode_window_source_rank(cw) == 0
        && opencode_window_source_rank(nw) == 0
    {
        return current;
    }
    let time_diff = timestamp_ms(&get(np, "updatedAt").cloned().unwrap_or(Value::Null))
        - timestamp_ms(&get(cp, "updatedAt").cloned().unwrap_or(Value::Null));
    if time_diff != 0.0 {
        return if time_diff > 0.0 { candidate } else { current };
    }
    let candidate_key = jssemantics::stringify(&Value::Array(vec![
        get(np, "sourceDeviceId")
            .cloned()
            .unwrap_or(Value::String(String::new())),
        nw.clone(),
    ]));
    let current_key = jssemantics::stringify(&Value::Array(vec![
        get(cp, "sourceDeviceId")
            .cloned()
            .unwrap_or(Value::String(String::new())),
        cw.clone(),
    ]));
    if candidate_key > current_key {
        candidate
    } else {
        current
    }
}

fn merge_opencode_provider_components(candidates: &[Value]) -> Result<Value, String> {
    let mut winner = Value::Null;
    for candidate in candidates {
        winner = if winner.is_null() {
            candidate.clone()
        } else if better_opencode_provider(&winner, candidate) {
            winner
        } else {
            candidate.clone()
        };
    }
    if winner.is_null() || get(&winner, "provider").and_then(Value::as_str) != Some("opencode") {
        return Ok(winner);
    }
    let winner_stale = get(&winner, "stale") == Some(&Value::Bool(true));
    let winner_ok = get(&winner, "status").and_then(Value::as_str) == Some("ok");
    let eligible: Vec<Value> = candidates
        .iter()
        .filter(|provider| {
            let stale = get(provider, "stale") == Some(&Value::Bool(true));
            let status_ok = get(provider, "status").and_then(Value::as_str) == Some("ok");
            !((stale && !winner_stale) || (!status_ok && winner_ok))
        })
        .cloned()
        .collect();
    let mut entries: Vec<(String, (Value, Value))> = vec![];
    for provider in &eligible {
        let windows = match get(provider, "windows") {
            Some(Value::Array(list)) => list.clone(),
            _ => vec![],
        };
        for window in windows {
            let key_value = open_code_window_key(window.clone())?;
            let key = key_value.as_str().unwrap_or("").to_string();
            let existing = entries
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone());
            let merged = better_opencode_window(existing, (window, provider.clone()));
            match entries.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => *v = merged,
                None => entries.push((key, merged)),
            }
        }
    }
    let mut windows: Vec<Value> = entries.iter().map(|(_, (w, _))| w.clone()).collect();
    windows.sort_by(|a, b| {
        let ka = get(a, "kind").and_then(Value::as_str).unwrap_or("");
        let kb = get(b, "kind").and_then(Value::as_str).unwrap_or("");
        let ia = WINDOW_ORDER
            .iter()
            .position(|k| *k == ka)
            .map(|i| i as i64)
            .unwrap_or(-1);
        let ib = WINDOW_ORDER
            .iter()
            .position(|k| *k == kb)
            .map(|i| i as i64)
            .unwrap_or(-1);
        ia.cmp(&ib).then_with(|| {
            let la = get(a, "label").and_then(Value::as_str).unwrap_or("");
            let lb = get(b, "label").and_then(Value::as_str).unwrap_or("");
            la.cmp(lb)
        })
    });
    let mut balance_candidates: Vec<Value> = eligible
        .iter()
        .filter(|p| {
            get(p, "balanceUsd").is_some_and(|v| !v.is_null() && !jssemantics::is_undefined(v))
        })
        .cloned()
        .collect();
    balance_candidates.sort_by(|a, b| {
        let time = timestamp_ms(&get(b, "updatedAt").cloned().unwrap_or(Value::Null))
            - timestamp_ms(&get(a, "updatedAt").cloned().unwrap_or(Value::Null));
        time.partial_cmp(&0.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| opencode_tiebreak_key(b).cmp(&opencode_tiebreak_key(a)))
    });
    let balance_usd = match balance_candidates.first() {
        Some(provider) => get(provider, "balanceUsd").cloned().unwrap_or(Value::Null),
        None => get(&winner, "balanceUsd").cloned().unwrap_or(Value::Null),
    };
    let has_web = windows
        .iter()
        .any(|w| get(w, "source").and_then(Value::as_str) == Some("web"))
        || (!balance_usd.is_null() && !jssemantics::is_undefined(&balance_usd));
    let any_local = windows
        .iter()
        .any(|w| get(w, "source").and_then(Value::as_str) == Some("local"));
    let component_providers: Vec<Value> = entries.iter().map(|(_, (_, p))| p.clone()).collect();
    let every_api = !component_providers.is_empty()
        && component_providers
            .iter()
            .all(|p| get(p, "source").and_then(Value::as_str) == Some("api"));
    let merged_source = if any_local {
        String::from("local")
    } else if every_api {
        String::from("api")
    } else if has_web {
        String::from("web")
    } else {
        get(&winner, "source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let mut web_keys: Vec<String> = vec![];
    for provider in candidates {
        let text = jssemantics::js_trim(&string_or_empty(
            &get(provider, "webAccountKey")
                .cloned()
                .unwrap_or(Value::Null),
        ))
        .to_string();
        if !text.is_empty() && !web_keys.contains(&text) {
            web_keys.push(text);
        }
    }
    web_keys.sort();
    let roots: Vec<String> = web_keys
        .iter()
        .filter(|key| {
            !candidates.iter().any(|provider| {
                let own = get(provider, "webAccountKey")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                !own.is_empty()
                    && own != key.as_str()
                    && match get(provider, "accountKeyAliases") {
                        Some(Value::Array(list)) => {
                            list.iter().any(|a| a.as_str() == Some(key.as_str()))
                        }
                        _ => false,
                    }
            })
        })
        .cloned()
        .collect();
    let canonical_web = if roots.len() == 1 {
        roots[0].clone()
    } else {
        web_keys.first().cloned().unwrap_or_default()
    };
    let account_key = if canonical_web.is_empty() {
        get(&winner, "accountKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        canonical_web.clone()
    };
    let all_keys: Vec<Value> = candidates
        .iter()
        .flat_map(opencode_identity_keys)
        .map(Value::String)
        .collect();
    let aliases = normalize_account_key_aliases_impl(&Value::Array(all_keys), &account_key);
    let mut out = match &winner {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    };
    out.insert(String::from("accountKey"), Value::String(account_key));
    if !canonical_web.is_empty() {
        out.insert(String::from("webAccountKey"), Value::String(canonical_web));
    } else {
        out.remove("webAccountKey");
    }
    if !aliases.is_empty() {
        out.insert(
            String::from("accountKeyAliases"),
            Value::Array(aliases.into_iter().map(Value::String).collect()),
        );
    } else {
        out.remove("accountKeyAliases");
    }
    out.insert(String::from("source"), Value::String(merged_source));
    out.insert(String::from("windows"), Value::Array(windows));
    out.insert(String::from("balanceUsd"), balance_usd);
    Ok(Value::Object(out))
}

const CODEX_TRANSIENT_STATUSES: [&str; 4] =
    ["unavailable", "error", "rateLimited", "sourceRateLimited"];

fn codex_identity_keys(provider: &Value) -> Vec<String> {
    if get(provider, "provider").and_then(Value::as_str) != Some("codex") {
        return vec![];
    }
    let mut keys = vec![];
    let account = get(provider, "accountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !account.is_empty() {
        keys.push(format!("key:{account}"));
    }
    let email = get(provider, "accountEmail")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !email.is_empty() {
        keys.push(format!("email:{email}"));
    }
    keys
}

fn has_windows(provider: &Value) -> bool {
    matches!(get(provider, "windows"), Some(Value::Array(list)) if !list.is_empty())
}

fn clone_windows(windows: &Value) -> Value {
    match windows {
        Value::Array(list) => Value::Array(list.clone()),
        _ => Value::Array(vec![]),
    }
}

fn retained_codex_provider(previous: &Value, current: &Value, windows: Value) -> Value {
    let mut out = match previous {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    };
    for (k, v) in jssemantics::spread_entries(current) {
        out.insert(k, v);
    }
    let pick_str = |key: &str| {
        let cur = get(current, key).and_then(Value::as_str).unwrap_or("");
        if !cur.is_empty() {
            Value::String(cur.to_string())
        } else {
            get(previous, key)
                .cloned()
                .unwrap_or(Value::String(String::new()))
        }
    };
    out.insert(String::from("accountKey"), pick_str("accountKey"));
    out.insert(String::from("accountLabel"), pick_str("accountLabel"));
    out.insert(String::from("planLabel"), pick_str("planLabel"));
    out.insert(String::from("accountName"), pick_str("accountName"));
    out.insert(String::from("accountEmail"), pick_str("accountEmail"));
    out.insert(String::from("source"), pick_str("source"));
    out.insert(String::from("sourceDetail"), pick_str("sourceDetail"));
    out.insert(String::from("status"), Value::String(String::from("ok")));
    let prev_updated = get(previous, "updatedAt").cloned().unwrap_or(Value::Null);
    out.insert(
        String::from("updatedAt"),
        if truthy(&prev_updated) {
            prev_updated
        } else {
            get(current, "updatedAt").cloned().unwrap_or(Value::Null)
        },
    );
    out.insert(String::from("windows"), windows);
    let reset = get(current, "resetCredits").cloned().unwrap_or(Value::Null);
    out.insert(
        String::from("resetCredits"),
        if truthy(&reset) {
            reset
        } else {
            get(previous, "resetCredits")
                .cloned()
                .unwrap_or(Value::Null)
        },
    );
    Value::Object(out)
}

fn merge_codex_provider_snapshot(previous: &Value, current: &Value) -> Value {
    let status = get(current, "status").and_then(Value::as_str).unwrap_or("");
    if CODEX_TRANSIENT_STATUSES.contains(&status) {
        return retained_codex_provider(
            previous,
            current,
            clone_windows(
                &get(previous, "windows")
                    .cloned()
                    .unwrap_or(Value::Array(vec![])),
            ),
        );
    }
    if status != "ok" {
        return current.clone();
    }
    if !has_windows(current) {
        return retained_codex_provider(
            previous,
            current,
            clone_windows(
                &get(previous, "windows")
                    .cloned()
                    .unwrap_or(Value::Array(vec![])),
            ),
        );
    }
    current.clone()
}

/// Port of `mergeCodexTransientWindows` (`providers/codex/corePolicy.js`).
pub fn merge_codex_transient_windows(
    previous_input: Value,
    current_input: Value,
    now_ms: Value,
    retention_ms: Value,
) -> Result<Value, String> {
    let current = normalize_limits_summary(current_input)?;
    let retention = jssemantics::to_number(&retention_ms);
    let retention = if retention_ms.is_null() || jssemantics::is_undefined(&retention_ms) {
        600_000.0
    } else {
        retention
    };
    if !truthy(&previous_input) || !retention.is_finite() || retention <= 0.0 {
        return Ok(current);
    }
    let previous = normalize_limits_summary(previous_input)?;
    let current_ms = {
        let n = jssemantics::to_number(&now_ms);
        if n.is_finite() { n } else { js_now() }
    };
    let mut previous_by_identity: Vec<(String, Option<Value>)> = vec![];
    let mut eligible_previous: Vec<Value> = vec![];
    if let Some(Value::Array(list)) = get(&previous, "providers") {
        for provider in list.clone() {
            if get(&provider, "provider").and_then(Value::as_str) != Some("codex")
                || get(&provider, "status").and_then(Value::as_str) != Some("ok")
                || !has_windows(&provider)
            {
                continue;
            }
            let own_updated = get(&provider, "updatedAt").cloned().unwrap_or(Value::Null);
            let effective_updated = if truthy(&own_updated) {
                own_updated.clone()
            } else {
                get(&previous, "updatedAt").cloned().unwrap_or(Value::Null)
            };
            let updated_ms = timestamp_ms(&effective_updated);
            if updated_ms == 0.0
                || current_ms - updated_ms < 0.0
                || current_ms - updated_ms > retention
            {
                continue;
            }
            let eligible = if truthy(&own_updated) {
                provider.clone()
            } else {
                let mut m = match &provider {
                    Value::Object(map) => map.clone(),
                    _ => Map::new(),
                };
                m.insert(String::from("updatedAt"), effective_updated);
                Value::Object(m)
            };
            eligible_previous.push(eligible.clone());
            for key in codex_identity_keys(&eligible) {
                match previous_by_identity.iter().find(|(k, _)| *k == key) {
                    None => previous_by_identity.push((key, Some(eligible.clone()))),
                    Some((_, existing)) => {
                        let ambiguous = match existing {
                            Some(v) => *v != eligible,
                            None => false,
                        };
                        let idx = previous_by_identity
                            .iter()
                            .position(|(k, _)| *k == key)
                            .unwrap();
                        if ambiguous {
                            previous_by_identity[idx].1 = None;
                        }
                    }
                }
            }
        }
    }
    let current_codex_count = match get(&current, "providers") {
        Some(Value::Array(list)) => list
            .iter()
            .filter(|p| get(p, "provider").and_then(Value::as_str) == Some("codex"))
            .count(),
        _ => 0,
    };
    let singleton_fallback = if current_codex_count == 1 && eligible_previous.len() == 1 {
        Some(eligible_previous[0].clone())
    } else {
        None
    };
    let providers = match get(&current, "providers") {
        Some(Value::Array(list)) => list.clone(),
        _ => vec![],
    };
    let mut merged_providers = vec![];
    for provider in providers {
        if get(&provider, "provider").and_then(Value::as_str) != Some("codex") {
            merged_providers.push(provider);
            continue;
        }
        let identity = codex_identity_keys(&provider);
        let mut matches: Vec<Value> = vec![];
        for key in &identity {
            if let Some((_, Some(v))) = previous_by_identity.iter().find(|(k, _)| k == key)
                && !matches.contains(v)
            {
                matches.push(v.clone());
            }
        }
        let identity_match = if matches.len() == 1 {
            Some(matches[0].clone())
        } else {
            None
        };
        let status = get(&provider, "status")
            .and_then(Value::as_str)
            .unwrap_or("");
        let previous_provider = match identity_match {
            Some(m) => Some(m),
            None => {
                if CODEX_TRANSIENT_STATUSES.contains(&status) && identity.is_empty() {
                    singleton_fallback.clone()
                } else {
                    None
                }
            }
        };
        let Some(prev) = previous_provider else {
            merged_providers.push(provider);
            continue;
        };
        let provider_key = get(&provider, "accountKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        let prev_key = get(&prev, "accountKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !provider_key.is_empty() && !prev_key.is_empty() && provider_key != prev_key {
            merged_providers.push(provider);
            continue;
        }
        merged_providers.push(merge_codex_provider_snapshot(&prev, &provider));
    }
    let mut out = match &current {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    };
    out.insert(String::from("providers"), Value::Array(merged_providers));
    Ok(Value::Object(out))
}

/// Port of `publicLimits` (`limits/core.js:764`).
pub fn public_limits(limits: Value) -> Result<Value, String> {
    let normalized = normalize_limits_summary(limits)?;
    let providers = match get(&normalized, "providers") {
        Some(Value::Array(list)) => list.clone(),
        _ => vec![],
    };
    let scrubbed: Vec<Value> = providers
        .iter()
        .map(|provider| {
            let source_map = match provider {
                Value::Object(m) => m.clone(),
                _ => Map::new(),
            };
            const STRIP: [&str; 11] = [
                "accountKey",
                "accountKeyPortable",
                "relatedAccountKey",
                "webAccountKey",
                "accountKeyAliases",
                "accountEmail",
                "accountName",
                "accountLabel",
                "planLabel",
                "workspaceKind",
                "usageSummary",
            ];
            const BALANCE_STRIP: [&str; 4] =
                ["quotaGroup", "tranches", "searchSpend", "fetchSpend"];
            let mut out = Map::new();
            for (key, value) in &source_map {
                if STRIP.contains(&key.as_str()) {
                    continue;
                }
                if key == "balance"
                    && let Value::Object(balance_map) = value
                {
                    let mut public_balance = Map::new();
                    for (bk, bv) in balance_map {
                        if !BALANCE_STRIP.contains(&bk.as_str()) {
                            public_balance.insert(bk.clone(), bv.clone());
                        }
                    }
                    out.insert(key.clone(), Value::Object(public_balance));
                    continue;
                }
                out.insert(key.clone(), value.clone());
            }
            Value::Object(out)
        })
        .collect();
    let mut out = Map::new();
    out.insert(
        String::from("updatedAt"),
        get(&normalized, "updatedAt")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        String::from("refreshMs"),
        get(&normalized, "refreshMs")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(String::from("providers"), Value::Array(scrubbed));
    Ok(Value::Object(out))
}

/// Port of `syncLimits` (`limits/core.js:797`).
pub fn sync_limits(limits: Value) -> Result<Value, String> {
    let normalized = normalize_limits_summary(limits)?;
    let mut out = Map::new();
    if let Some(multi) = get(&normalized, "multiAccountProviders") {
        out.insert(String::from("multiAccountProviders"), multi.clone());
    }
    out.insert(
        String::from("updatedAt"),
        get(&normalized, "updatedAt")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        String::from("refreshMs"),
        get(&normalized, "refreshMs")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        String::from("providers"),
        get(&normalized, "providers")
            .cloned()
            .unwrap_or(Value::Null),
    );
    Ok(Value::Object(out))
}
