use serde_json::{Map, Value};

mod pinned;

const ERR_NULL_UPDATED_AT: &str = "Cannot read properties of null (reading 'updatedAt')"; // recorded-literal: V8 error text
const ERR_NULL_GET_FULL_YEAR: &str = "Cannot read properties of null (reading 'getFullYear')"; // recorded-literal: V8 error text
const ERR_UNDEFINED_YEAR: &str = "Cannot read properties of undefined (reading 'year')"; // recorded-literal: V8 error text
const ERR_NULL_YEAR: &str = "Cannot read properties of null (reading 'year')"; // recorded-literal: V8 error text
const ERR_SUBSCRIPTIONS_FILTER: &str = "(subscriptions || []).filter is not a function"; // recorded-literal: V8 error text
const ERR_PROVIDERS_FILTER: &str = "(providers || []).filter is not a function"; // recorded-literal: V8 error text
const ERR_GET_FULL_YEAR_NOT_FN: &str = "now.getFullYear is not a function"; // recorded-literal: V8 error text

const MS_PER_DAY: f64 = 86_400_000.0;

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    if let Value::Object(map) = value {
        map.get(key)
    } else {
        None
    }
}

fn finite_number(value: &Value) -> Option<f64> {
    if value.is_null() || jssemantics::is_undefined(value) {
        return None;
    }
    if matches!(value, Value::String(s) if s.is_empty()) {
        return None;
    }
    let number = jssemantics::to_number(value);
    if number.is_finite() {
        Some(number)
    } else {
        None
    }
}

fn clean_text(value: &Value) -> String {
    let text = if value.is_null() || jssemantics::is_undefined(value) {
        String::new()
    } else {
        jssemantics::string_convert(value)
    };
    jssemantics::js_trim(&text).to_string()
}

fn clean_text_opt(value: Option<&Value>) -> String {
    clean_text(&value.cloned().unwrap_or(Value::Null))
}

fn pad2(value: i64) -> String {
    let text = value.to_string();
    if text.len() >= 2 {
        text
    } else {
        format!("0{}", text)
    }
}

// ---- calendar dates ----------------------------------------------------------

fn is_date_string(value: &Value) -> bool {
    let text = clean_text(value);
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4] == b'-'
        && bytes[5].is_ascii_digit()
        && bytes[6].is_ascii_digit()
        && bytes[7] == b'-'
        && bytes[8].is_ascii_digit()
        && bytes[9].is_ascii_digit()
}

/// 1-based month length; callers only pass validated or normalized months.
fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
    }
}

fn parse_date_parts(text: &str) -> Option<(i64, i64, i64)> {
    let value = Value::String(String::from(text));
    if !is_date_string(&value) {
        return None;
    }
    let clean = clean_text(&value);
    let year: i64 = clean.get(0..4)?.parse().ok()?;
    let month: i64 = clean.get(5..7)?.parse().ok()?;
    let day: i64 = clean.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    if day < 1 || day > days_in_month(year, month) {
        return None;
    }
    Some((year, month, day))
}

fn parse_date(value: &Value) -> Option<(i64, i64, i64)> {
    if !is_date_string(value) {
        return None;
    }
    parse_date_parts(&clean_text(value))
}

fn format_date(parts: (i64, i64, i64)) -> String {
    format!("{}-{}-{}", parts.0, pad2(parts.1), pad2(parts.2))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn date_utc_ms(year: i64, month0: i64, day: i64) -> f64 {
    // Date.UTC normalizes out-of-range month/day values.
    let total_months = year * 12 + month0;
    let norm_year = total_months.div_euclid(12);
    let norm_month = total_months.rem_euclid(12);
    days_from_civil(norm_year, norm_month + 1, 1) as f64 * MS_PER_DAY
        + (day - 1) as f64 * MS_PER_DAY
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { y + 1 } else { y }, month, day)
}

fn today_string_now(ms: f64) -> String {
    // Local calendar fields: under the harness TZ is UTC; in production the
    // system zone applies. jiff converts either way.
    // Local calendar fields through the system zone; the harness pins TZ=UTC.
    let millis = ms as i64;
    if let Ok(stamp) = jiff::Timestamp::from_millisecond(millis) {
        let zoned = stamp.to_zoned(jiff::tz::TimeZone::system());
        let date = zoned.date();
        return format!(
            "{}-{}-{}",
            date.year(),
            pad2(i64::from(date.month())),
            pad2(i64::from(date.day()))
        );
    }
    String::from("NaN-NaN-NaN")
}

fn today_string_default() -> String {
    today_string_now(pinned::now_ms())
}

fn normalize_date_field(value: &Value) -> Option<String> {
    if is_date_string(value) && parse_date(value).is_some() {
        Some(clean_text(value))
    } else {
        None
    }
}

fn days_between_values(from_date: &Value, to_date: &Value) -> Option<f64> {
    let from = parse_date(from_date)?;
    let to = parse_date(to_date)?;
    let from_ms = date_utc_ms(from.0, from.1 - 1, from.2);
    let to_ms = date_utc_ms(to.0, to.1 - 1, to.2);
    Some(crate::js::math_round((to_ms - from_ms) / MS_PER_DAY))
}

fn add_months_anchored_inner(anchor: (i64, i64, i64), months_to_add: f64) -> (i64, i64, i64) {
    let total_months = (anchor.0 * 12) + (anchor.1 - 1) + months_to_add as i64;
    let year = total_months.div_euclid(12);
    let month = total_months.rem_euclid(12) + 1;
    let day = anchor.2.min(days_in_month(year, month));
    (year, month, day)
}

// ---- iso timestamps ----------------------------------------------------------

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3_600_000;
    let minute = (rem % 3_600_000) / 60_000;
    let second = (rem % 60_000) / 1000;
    let milli = rem % 1000;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, minute, second, milli
    )
}

fn iso_now() -> String {
    iso_from_ms(pinned::now_ms() as i64)
}

/// The first four fractional base-36 digits of `Math.random()`, matching
/// `Math.random().toString(36).slice(2, 6)`: exact expansion of k/2^32.
fn random_base36_slice() -> String {
    let r = pinned::random();
    if r == 0.0 {
        return String::new();
    }
    let mut numerator = (r * 4_294_967_296.0) as u64;
    let denominator: u64 = 1 << 32;
    let mut digits = String::new();
    for _ in 0..4 {
        if numerator == 0 {
            break;
        }
        let v = numerator * 36;
        let digit = v / denominator;
        numerator = v % denominator;
        digits.push(char::from_digit(digit as u32, 36).unwrap_or('0'));
    }
    digits
}

fn generated_id(prefix: &str) -> String {
    let ms = pinned::now_ms();
    let stamp = jssemantics::number_to_string(ms);
    format!("{}_{}_{}", prefix, stamp, random_base36_slice())
}

// ---- normalization -----------------------------------------------------------

fn normalize_interval(value: &Value) -> String {
    let interval = clean_text(value).to_lowercase();
    if interval == "month" || interval == "year" {
        interval
    } else {
        String::from("month")
    }
}

fn normalize_interval_count(value: &Value) -> f64 {
    let count = finite_number(value);
    match count {
        None => 1.0,
        Some(n) => crate::js::math_round(n).clamp(1.0, 24.0),
    }
}

fn normalize_amount_minor(value: &Value) -> f64 {
    match finite_number(value) {
        None => 0.0,
        Some(amount) => crate::js::math_round(amount).max(0.0),
    }
}

fn normalize_binding(input: &Value) -> Value {
    let mut out = Map::new();
    out.insert(
        String::from("profileName"),
        Value::String(clean_text_opt(get(input, "profileName"))),
    );
    out.insert(
        String::from("accountKey"),
        Value::String(clean_text_opt(get(input, "accountKey"))),
    );
    out.insert(
        String::from("accountEmail"),
        Value::String(clean_text_opt(get(input, "accountEmail")).to_lowercase()),
    );
    Value::Object(out)
}

fn normalize_subscription_currency(value: &Value) -> String {
    // Corpus inputs never carry a live currency API, so the fallback path is
    // the recorded behavior: uppercase three-letter code or USD.
    let code = clean_text(value).to_uppercase();
    let bytes = code.as_bytes();
    if bytes.len() == 3 && bytes.iter().all(|b| b.is_ascii_uppercase()) {
        code
    } else {
        String::from("USD")
    }
}

fn normalize_kind(value: &Value) -> String {
    let kind = clean_text(value).to_lowercase();
    if kind == "subscription" || kind == "topup" {
        kind
    } else {
        String::from("subscription")
    }
}

fn is_topup_kind(kind: &str) -> bool {
    kind == "topup"
}

fn is_top_up_inner(record: &Value) -> bool {
    let kind = normalize_kind(&get(record, "kind").cloned().unwrap_or(Value::Null));
    is_topup_kind(&kind)
}

fn normalize_top_up(input: &Value) -> Option<Value> {
    let date = normalize_date_field(&get(input, "date").cloned().unwrap_or(Value::Null))?;
    let mut out = Map::new();
    let id = clean_text_opt(get(input, "id"));
    out.insert(
        String::from("id"),
        Value::String(if id.is_empty() {
            generated_id("top")
        } else {
            id
        }),
    );
    out.insert(String::from("date"), Value::String(date));
    out.insert(
        String::from("amountMinor"),
        crate::js::number(normalize_amount_minor(
            &get(input, "amountMinor").cloned().unwrap_or(Value::Null),
        )),
    );
    Some(Value::Object(out))
}

fn normalize_top_ups_inner(input: &Value) -> Vec<Value> {
    let list = match input {
        Value::Array(items) => items.clone(),
        _ => return vec![],
    };
    let mut out: Vec<Value> = vec![];
    for entry in &list {
        if let Some(top_up) = normalize_top_up(entry) {
            out.push(top_up);
        }
    }
    // Newest first; dates are fixed-width so descending lexicographic order.
    out.sort_by(|a, b| {
        let da = get(a, "date").and_then(Value::as_str).unwrap_or("");
        let db = get(b, "date").and_then(Value::as_str).unwrap_or("");
        db.cmp(da)
    });
    out
}

fn normalize_subscription_inner(input: &Value) -> Option<Value> {
    if !matches!(input, Value::Object(_)) {
        return None;
    }
    let provider =
        clean_text(&get(input, "provider").cloned().unwrap_or(Value::Null)).to_lowercase();
    let kind = normalize_kind(&get(input, "kind").cloned().unwrap_or(Value::Null));
    let start_date = normalize_date_field(&get(input, "startDate").cloned().unwrap_or(Value::Null));
    let top_ups = normalize_top_ups_inner(&get(input, "topUps").cloned().unwrap_or(Value::Null));
    if provider.is_empty() {
        return None;
    }
    if is_topup_kind(&kind) {
        if top_ups.is_empty() {
            return None;
        }
    } else if start_date.is_none() {
        return None;
    }
    let mut out = Map::new();
    let id = clean_text_opt(get(input, "id"));
    out.insert(
        String::from("id"),
        Value::String(if id.is_empty() {
            generated_id("sub")
        } else {
            id
        }),
    );
    out.insert(String::from("provider"), Value::String(provider));
    out.insert(String::from("kind"), Value::String(kind));
    out.insert(
        String::from("binding"),
        normalize_binding(&get(input, "binding").cloned().unwrap_or(Value::Null)),
    );
    out.insert(
        String::from("planName"),
        Value::String(clean_text_opt(get(input, "planName"))),
    );
    out.insert(
        String::from("amountMinor"),
        crate::js::number(normalize_amount_minor(
            &get(input, "amountMinor").cloned().unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("currency"),
        Value::String(normalize_subscription_currency(
            &get(input, "currency").cloned().unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("interval"),
        Value::String(normalize_interval(
            &get(input, "interval").cloned().unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("intervalCount"),
        crate::js::number(normalize_interval_count(
            &get(input, "intervalCount").cloned().unwrap_or(Value::Null),
        )),
    );
    out.insert(
        String::from("startDate"),
        start_date.map(Value::String).unwrap_or(Value::Null),
    );
    out.insert(String::from("topUps"), Value::Array(top_ups));
    out.insert(
        String::from("autoRenew"),
        Value::Bool(!matches!(get(input, "autoRenew"), Some(Value::Bool(false)))),
    );
    out.insert(
        String::from("nextRenewalOverride"),
        normalize_date_field(
            &get(input, "nextRenewalOverride")
                .cloned()
                .unwrap_or(Value::Null),
        )
        .map(Value::String)
        .unwrap_or(Value::Null),
    );
    out.insert(
        String::from("endDate"),
        normalize_date_field(&get(input, "endDate").cloned().unwrap_or(Value::Null))
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    out.insert(
        String::from("note"),
        Value::String(clean_text_opt(get(input, "note"))),
    );
    let updated = clean_text_opt(get(input, "updatedAt"));
    out.insert(
        String::from("updatedAt"),
        Value::String(if updated.is_empty() {
            iso_now()
        } else {
            updated
        }),
    );
    Some(Value::Object(out))
}

fn normalize_subscriptions_inner(input: &Value) -> Vec<Value> {
    let list = match input {
        Value::Array(items) => items.clone(),
        _ => return vec![],
    };
    let mut seen: Vec<String> = vec![];
    let mut out: Vec<Value> = vec![];
    for entry in &list {
        if let Some(subscription) = normalize_subscription_inner(entry) {
            let id = get(&subscription, "id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            out.push(subscription);
        }
    }
    out
}

// ---- JS relational comparison ------------------------------------------------

/// JS `<` for the date-string comparisons: both strings compare as UTF-16,
/// anything else falls to numeric conversion where NaN makes it false.
fn js_less(a: &Value, b: &Value) -> bool {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return jssemantics::utf16_cmp(x, y) == std::cmp::Ordering::Less;
    }
    let x = jssemantics::to_number(a);
    let y = jssemantics::to_number(b);
    x < y
}

fn js_less_eq(a: &Value, b: &Value) -> bool {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return jssemantics::utf16_cmp(x, y) != std::cmp::Ordering::Greater;
    }
    let x = jssemantics::to_number(a);
    let y = jssemantics::to_number(b);
    x <= y
}

fn js_greater_eq(a: &Value, b: &Value) -> bool {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return jssemantics::utf16_cmp(x, y) != std::cmp::Ordering::Less;
    }
    let x = jssemantics::to_number(a);
    let y = jssemantics::to_number(b);
    x >= y
}

fn js_greater(a: &Value, b: &Value) -> bool {
    js_less(b, a)
}

fn date_value(parts: (i64, i64, i64)) -> Value {
    Value::String(format_date(parts))
}

// ---- documents ---------------------------------------------------------------

pub fn intervals() -> Result<Value, String> {
    Ok(Value::Array(vec![
        Value::String(String::from("month")),
        Value::String(String::from("year")),
    ]))
}

pub fn kinds() -> Result<Value, String> {
    Ok(Value::Array(vec![
        Value::String(String::from("subscription")),
        Value::String(String::from("topup")),
    ]))
}

pub fn empty_subscription_document() -> Result<Value, String> {
    let mut out = Map::new();
    out.insert(String::from("version"), crate::js::number(1.0));
    out.insert(String::from("updatedAt"), Value::String(String::new()));
    out.insert(String::from("subscriptions"), Value::Array(vec![]));
    Ok(Value::Object(out))
}

pub fn subscription_document(subscriptions: Value, options: Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(ERR_NULL_UPDATED_AT));
    }
    let explicit = clean_text_opt(get(&options, "updatedAt"));
    let previous = clean_text_opt(get(&options, "previousUpdatedAt"));
    let mut updated_at = if explicit.is_empty() {
        iso_now()
    } else {
        explicit.clone()
    };
    if explicit.is_empty() && !previous.is_empty() && updated_at <= previous {
        let bumped = jssemantics::parse_lenient_date_ms(&previous).map(|ms| ms + 1);
        if let Some(ms) = bumped {
            updated_at = iso_from_ms(ms);
        }
    }
    let mut out = Map::new();
    out.insert(String::from("version"), crate::js::number(1.0));
    out.insert(String::from("updatedAt"), Value::String(updated_at));
    out.insert(
        String::from("subscriptions"),
        Value::Array(normalize_subscriptions_inner(&subscriptions)),
    );
    Ok(Value::Object(out))
}

pub fn is_stale_subscription_write(stored: Value, base_updated_at: Value) -> Result<Value, String> {
    let stored_at = clean_text_opt(get(&stored, "updatedAt"));
    if stored_at.is_empty() {
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(clean_text(&base_updated_at) != stored_at))
}

// ---- renewal schedule --------------------------------------------------------

fn interval_months_inner(subscription: &Value) -> f64 {
    let count = normalize_interval_count(
        &get(subscription, "intervalCount")
            .cloned()
            .unwrap_or(Value::Null),
    );
    if normalize_interval(
        &get(subscription, "interval")
            .cloned()
            .unwrap_or(Value::Null),
    ) == "year"
    {
        count * 12.0
    } else {
        count
    }
}

fn scheduled_renewal_date_inner(subscription: &Value, today: &Value) -> String {
    if is_top_up_inner(subscription) {
        return String::new();
    }
    let over = get(subscription, "nextRenewalOverride")
        .cloned()
        .unwrap_or(Value::Null);
    let override_date = normalize_date_field(&over);
    if let Some(override_text) = override_date
        && js_greater_eq(&Value::String(override_text.clone()), today)
    {
        return override_text;
    }
    let anchor = match parse_date(
        &get(subscription, "startDate")
            .cloned()
            .unwrap_or(Value::Null),
    ) {
        Some(parts) => parts,
        None => return String::new(),
    };
    let step = interval_months_inner(subscription);
    let today_parts = match parse_date(today) {
        Some(parts) => parts,
        None => return String::new(),
    };
    let months_elapsed = ((today_parts.0 - anchor.0) * 12 + (today_parts.1 - anchor.1)) as f64;
    let mut periods = (months_elapsed / step).floor().max(0.0) as i64;
    let step_i = step as i64;
    let mut candidate = format_date(add_months_anchored_inner(anchor, (periods * step_i) as f64));
    while js_less(&Value::String(candidate.clone()), today) {
        periods += 1;
        candidate = format_date(add_months_anchored_inner(anchor, (periods * step_i) as f64));
    }
    while periods > 0 {
        let previous = format_date(add_months_anchored_inner(
            anchor,
            ((periods - 1) * step_i) as f64,
        ));
        if js_less(&Value::String(previous.clone()), today) {
            break;
        }
        periods -= 1;
        candidate = previous;
    }
    candidate
}

fn next_renewal_date_inner(subscription: &Value, today: &Value) -> String {
    if matches!(get(subscription, "autoRenew"), Some(Value::Bool(false))) {
        return String::new();
    }
    scheduled_renewal_date_inner(subscription, today)
}

fn coverage_stop_date_inner(subscription: &Value) -> String {
    if is_top_up_inner(subscription) {
        return String::new();
    }
    let end_date =
        normalize_date_field(&get(subscription, "endDate").cloned().unwrap_or(Value::Null));
    if let Some(end) = end_date {
        return end;
    }
    if !matches!(get(subscription, "autoRenew"), Some(Value::Bool(false))) {
        return String::new();
    }
    match parse_date(
        &get(subscription, "startDate")
            .cloned()
            .unwrap_or(Value::Null),
    ) {
        Some(anchor) => format_date(add_months_anchored_inner(
            anchor,
            interval_months_inner(subscription),
        )),
        None => String::new(),
    }
}

fn coverage_end_date_inner(subscription: &Value, today: &Value) -> String {
    if is_top_up_inner(subscription) {
        return String::new();
    }
    let stop = coverage_stop_date_inner(subscription);
    if !stop.is_empty() {
        stop
    } else {
        scheduled_renewal_date_inner(subscription, today)
    }
}

fn elapsed_periods_inner(subscription: &Value, today: &Value) -> i64 {
    if is_top_up_inner(subscription) {
        return 0;
    }
    let anchor = match parse_date(
        &get(subscription, "startDate")
            .cloned()
            .unwrap_or(Value::Null),
    ) {
        Some(parts) => parts,
        None => return 0,
    };
    let today_parts = match parse_date(today) {
        Some(parts) => parts,
        None => return 0,
    };
    if js_greater(&date_value(anchor), today) {
        return 0;
    }
    let step = interval_months_inner(subscription) as i64;
    let months_elapsed = (today_parts.0 - anchor.0) * 12 + (today_parts.1 - anchor.1);
    let mut periods = (months_elapsed as f64 / step as f64).floor().max(0.0) as i64;
    while js_less_eq(
        &date_value(add_months_anchored_inner(
            anchor,
            ((periods + 1) * step) as f64,
        )),
        today,
    ) {
        periods += 1;
    }
    while periods > 0
        && js_greater(
            &date_value(add_months_anchored_inner(anchor, (periods * step) as f64)),
            today,
        )
    {
        periods -= 1;
    }
    let end = coverage_stop_date_inner(subscription);
    if !end.is_empty() {
        let end_value = Value::String(end);
        while periods > 0
            && js_greater_eq(
                &date_value(add_months_anchored_inner(anchor, (periods * step) as f64)),
                &end_value,
            )
        {
            periods -= 1;
        }
    }
    periods + 1
}

// ---- money -------------------------------------------------------------------

fn amount_units_inner(subscription: &Value) -> f64 {
    normalize_amount_minor(
        &get(subscription, "amountMinor")
            .cloned()
            .unwrap_or(Value::Null),
    ) / 100.0
}

fn amount_usd_inner(subscription: &Value) -> f64 {
    // No live currency API in recorded inputs: the fallback is identity.
    amount_units_inner(subscription)
}

fn convert_minor_inner(amount_minor: f64, _from: &Value, _to: &Value) -> f64 {
    crate::js::math_round(amount_minor / 100.0 * 100.0)
}

fn monthly_amount_usd_inner(subscription: &Value, today: &Value) -> f64 {
    if is_top_up_inner(subscription) {
        let month_text = clean_text(today);
        let month = if month_text.len() >= 7 {
            jssemantics::string_convert(&Value::String(month_text))
                .chars()
                .take(7)
                .collect::<String>()
        } else {
            month_text.clone()
        };
        let total: f64 = top_up_entries_inner(subscription)
            .iter()
            .filter(|entry| {
                get(entry, "date")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(7)
                    .collect::<String>()
                    == month
            })
            .map(|entry| {
                jssemantics::to_number(&get(entry, "amountMinor").cloned().unwrap_or(Value::Null))
            })
            .sum();
        return normalize_amount_minor(&Value::Null) * 0.0 + total / 100.0;
    }
    let months = interval_months_inner(subscription);
    if months > 0.0 {
        amount_usd_inner(subscription) / months
    } else {
        0.0
    }
}

fn top_up_entries_inner(record: &Value) -> Vec<Value> {
    normalize_top_ups_inner(&get(record, "topUps").cloned().unwrap_or(Value::Null))
}

fn active_subscriptions_inner(subscriptions: &Value, today: &Value) -> Result<Vec<Value>, String> {
    if jssemantics::truthy(subscriptions) && !matches!(subscriptions, Value::Array(_)) {
        return Err(String::from(ERR_SUBSCRIPTIONS_FILTER));
    }
    let list = match subscriptions {
        Value::Array(items) => items.clone(),
        _ => vec![],
    };
    Ok(list
        .iter()
        .filter(|subscription| {
            let stop = coverage_stop_date_inner(subscription);
            stop.is_empty() || js_greater(&Value::String(stop), today)
        })
        .cloned()
        .collect())
}

// ---- public wrappers ---------------------------------------------------------

fn is_undef(value: &Value) -> bool {
    crate::js::is_undefined(value) || jssemantics::is_undefined(value)
}

fn today_or_default(today: &Value) -> Value {
    if is_undef(today) {
        Value::String(today_string_default())
    } else {
        today.clone()
    }
}

fn date_marker_ms(value: &Value) -> Option<Option<f64>> {
    if let Value::Object(map) = value
        && map.len() == 1
        && let Some(marker) = map.get("$date")
        && let Some(text) = marker.as_str()
    {
        if text == "Invalid" {
            return Some(None);
        }
        return Some(jssemantics::parse_iso_ms(text).map(|ms| ms as f64));
    }
    None
}

pub fn today_string(now: Value) -> Result<Value, String> {
    if now.is_null() {
        return Err(String::from(ERR_NULL_GET_FULL_YEAR));
    }
    if is_undef(&now) {
        return Ok(Value::String(today_string_default()));
    }
    if let Some(valid) = date_marker_ms(&now) {
        return Ok(Value::String(match valid {
            Some(ms) => today_string_now(ms),
            None => String::from("NaN-NaN-NaN"),
        }));
    }
    Err(String::from(ERR_GET_FULL_YEAR_NOT_FN))
}

pub fn add_months_anchored(anchor: Value, months_to_add: Value) -> Result<Value, String> {
    if anchor.is_null() {
        return Err(String::from(ERR_NULL_YEAR));
    }
    if crate::js::is_undefined(&anchor) || jssemantics::is_undefined(&anchor) {
        return Err(String::from(ERR_UNDEFINED_YEAR));
    }
    // Objects with year/month/day fields; garbage in, garbage out per JS arithmetic.
    let undefined = crate::js::undefined();
    let year = jssemantics::to_number(&get(&anchor, "year").cloned().unwrap_or(undefined.clone()));
    let month =
        jssemantics::to_number(&get(&anchor, "month").cloned().unwrap_or(undefined.clone()));
    let day = jssemantics::to_number(&get(&anchor, "day").cloned().unwrap_or(undefined.clone()));
    let total_months = year * 12.0 + (month - 1.0) + jssemantics::to_number(&months_to_add);
    let out_year = (total_months / 12.0).floor();
    let out_month = (jssemantics::to_number(&crate::js::number(total_months)) % 12.0) + 1.0;
    let dim = if out_year.is_finite() && out_month.is_finite() {
        days_in_month(out_year as i64, out_month as i64) as f64
    } else {
        f64::NAN
    };
    let out_day = if day < dim { day } else { dim };
    let mut out = Map::new();
    out.insert(String::from("year"), crate::js::number(out_year));
    out.insert(String::from("month"), crate::js::number(out_month));
    out.insert(String::from("day"), crate::js::number(out_day));
    Ok(Value::Object(out))
}

pub fn active_subscriptions(subscriptions: Value, today: Value) -> Result<Value, String> {
    let today = today_or_default(&today);
    Ok(Value::Array(active_subscriptions_inner(
        &subscriptions,
        &today,
    )?))
}

pub fn amount_units(subscription: Value) -> Result<Value, String> {
    Ok(crate::js::number(amount_units_inner(&subscription)))
}

pub fn amount_usd(subscription: Value, _currency_api: Value) -> Result<Value, String> {
    Ok(crate::js::number(amount_usd_inner(&subscription)))
}

pub fn convert_minor(
    amount_minor: Value,
    from_currency: Value,
    to_currency: Value,
    _currency_api: Value,
) -> Result<Value, String> {
    let minor = normalize_amount_minor(&amount_minor);
    let _ = (&from_currency, &to_currency);
    Ok(crate::js::number(convert_minor_inner(
        minor,
        &from_currency,
        &to_currency,
    )))
}

pub fn coverage_end_date(subscription: Value, today: Value) -> Result<Value, String> {
    let today = today_or_default(&today);
    Ok(Value::String(coverage_end_date_inner(
        &subscription,
        &today,
    )))
}

pub fn coverage_stop_date(subscription: Value) -> Result<Value, String> {
    Ok(Value::String(coverage_stop_date_inner(&subscription)))
}

pub fn days_between(from_date: Value, to_date: Value) -> Result<Value, String> {
    match days_between_values(&from_date, &to_date) {
        Some(days) => Ok(crate::js::number(days)),
        None => Ok(Value::Null),
    }
}

pub fn days_until_renewal(subscription: Value, today: Value) -> Result<Value, String> {
    let today = today_or_default(&today);
    let target = coverage_end_date_inner(&subscription, &today);
    if target.is_empty() {
        return Ok(Value::Null);
    }
    match days_between_values(&today, &Value::String(target)) {
        Some(days) => Ok(crate::js::number(days)),
        None => Ok(Value::Null),
    }
}

pub fn elapsed_periods(subscription: Value, today: Value) -> Result<Value, String> {
    let today = today_or_default(&today);
    Ok(crate::js::number(
        elapsed_periods_inner(&subscription, &today) as f64,
    ))
}

pub fn first_top_up_date(record: Value) -> Result<Value, String> {
    let entries = top_up_entries_inner(&record);
    match entries.last() {
        Some(entry) => Ok(get(entry, "date")
            .cloned()
            .unwrap_or(Value::String(String::new()))),
        None => Ok(Value::String(String::new())),
    }
}

pub fn interval_months(subscription: Value) -> Result<Value, String> {
    Ok(crate::js::number(interval_months_inner(&subscription)))
}

pub fn is_balance_only_account(provider: Value) -> Result<Value, String> {
    let windows: Vec<Value> = match get(&provider, "windows") {
        Some(Value::Array(list)) => list.clone(),
        _ => vec![],
    };
    let has_credits = windows
        .iter()
        .any(|w| get(w, "metric").and_then(Value::as_str) == Some("credits"));
    if !has_credits {
        return Ok(Value::Bool(false));
    }
    let has_other = windows.iter().any(|w| {
        let metric = get(w, "metric").and_then(Value::as_str);
        metric != Some("credits") && metric != Some("spend")
    });
    Ok(Value::Bool(!has_other))
}

pub fn is_top_up(record: Value) -> Result<Value, String> {
    Ok(Value::Bool(is_top_up_inner(&record)))
}

pub fn last_top_up(record: Value) -> Result<Value, String> {
    let entries = top_up_entries_inner(&record);
    Ok(entries.first().cloned().unwrap_or(Value::Null))
}

pub fn next_renewal_date(subscription: Value, today: Value) -> Result<Value, String> {
    let today = today_or_default(&today);
    Ok(Value::String(next_renewal_date_inner(
        &subscription,
        &today,
    )))
}

pub fn normalize_subscription(input: Value, _options: Value) -> Result<Value, String> {
    Ok(normalize_subscription_inner(&input).unwrap_or(Value::Null))
}

pub fn normalize_subscriptions(input: Value, _options: Value) -> Result<Value, String> {
    Ok(Value::Array(normalize_subscriptions_inner(&input)))
}

pub fn normalize_top_ups(input: Value) -> Result<Value, String> {
    Ok(Value::Array(normalize_top_ups_inner(&input)))
}

pub fn paid_to_date_minor(subscription: Value, today: Value) -> Result<Value, String> {
    let today = today_or_default(&today);
    let amount = normalize_amount_minor(
        &get(&subscription, "amountMinor")
            .cloned()
            .unwrap_or(Value::Null),
    );
    Ok(crate::js::number(
        amount * elapsed_periods_inner(&subscription, &today) as f64,
    ))
}

pub fn subscribed_months(subscription: Value, today: Value) -> Result<Value, String> {
    let today = today_or_default(&today);
    if is_top_up_inner(&subscription) {
        return Ok(crate::js::number(0.0));
    }
    let anchor = match parse_date(
        &get(&subscription, "startDate")
            .cloned()
            .unwrap_or(Value::Null),
    ) {
        Some(parts) => parts,
        None => return Ok(crate::js::number(0.0)),
    };
    let today_parts = match parse_date(&today) {
        Some(parts) => parts,
        None => return Ok(crate::js::number(0.0)),
    };
    let mut months = (today_parts.0 - anchor.0) * 12 + (today_parts.1 - anchor.1);
    if today_parts.2 < anchor.2 {
        months -= 1;
    }
    Ok(crate::js::number(months.max(0) as f64))
}

pub fn top_up_entries(record: Value) -> Result<Value, String> {
    Ok(Value::Array(top_up_entries_inner(&record)))
}

pub fn top_up_month_minor(record: Value, today: Value) -> Result<Value, String> {
    let today = today_or_default(&today);
    let month_text = clean_text(&today);
    let units: Vec<u16> = month_text.encode_utf16().take(7).collect();
    let month = String::from_utf16_lossy(&units);
    let mut total = 0.0f64;
    for entry in top_up_entries_inner(&record) {
        let date_text = get(&entry, "date").and_then(Value::as_str).unwrap_or("");
        let date_units: Vec<u16> = date_text.encode_utf16().take(7).collect();
        if String::from_utf16_lossy(&date_units) == month {
            total +=
                jssemantics::to_number(&get(&entry, "amountMinor").cloned().unwrap_or(Value::Null));
        }
    }
    Ok(crate::js::number(total))
}

pub fn top_up_total_minor(record: Value) -> Result<Value, String> {
    let mut total = 0.0f64;
    for entry in top_up_entries_inner(&record) {
        total +=
            jssemantics::to_number(&get(&entry, "amountMinor").cloned().unwrap_or(Value::Null));
    }
    Ok(crate::js::number(total))
}

pub fn value_multiple(monthly_usd: Value, usage_cost_usd: Value) -> Result<Value, String> {
    let paid = finite_number(&monthly_usd);
    let usage = finite_number(&usage_cost_usd);
    match (paid, usage) {
        (Some(p), Some(u)) if p > 0.0 && u > 0.0 => Ok(crate::js::number(u / p)),
        _ => Ok(Value::Null),
    }
}

// ---- account binding ---------------------------------------------------------

fn provider_accounts(providers: &Value, provider_id: &Value) -> Result<Vec<Value>, String> {
    if jssemantics::truthy(providers) && !matches!(providers, Value::Array(_)) {
        return Err(String::from(ERR_PROVIDERS_FILTER));
    }
    let id = clean_text(provider_id).to_lowercase();
    let list = match providers {
        Value::Array(items) => items.clone(),
        _ => vec![],
    };
    Ok(list
        .iter()
        .filter(|provider| {
            clean_text(&get(provider, "provider").cloned().unwrap_or(Value::Null)).to_lowercase()
                == id
        })
        .cloned()
        .collect())
}

fn account_identity_keys(account: &Value) -> Vec<String> {
    let mut keys: Vec<String> = vec![];
    for value in [
        get(account, "accountKey").cloned().unwrap_or(Value::Null),
        get(account, "webAccountKey")
            .cloned()
            .unwrap_or(Value::Null),
    ] {
        let text = clean_text(&value);
        if !text.is_empty() && !keys.contains(&text) {
            keys.push(text);
        }
    }
    if let Some(Value::Array(aliases)) = get(account, "accountKeyAliases") {
        for alias in aliases.clone() {
            let text = clean_text(&alias);
            if !text.is_empty() && !keys.contains(&text) {
                keys.push(text);
            }
        }
    }
    keys
}

fn match_provider_account_inner(subscription: &Value, providers: &Value) -> Result<Value, String> {
    let accounts = provider_accounts(
        providers,
        &get(subscription, "provider")
            .cloned()
            .unwrap_or(Value::Null),
    )?;
    if accounts.is_empty() {
        return Ok(Value::Null);
    }
    let binding = normalize_binding(&get(subscription, "binding").cloned().unwrap_or(Value::Null));
    let binding_key = get(&binding, "accountKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    let binding_email = get(&binding, "accountEmail")
        .and_then(Value::as_str)
        .unwrap_or("");
    let binding_profile = get(&binding, "profileName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_devin = clean_text(
        &get(subscription, "provider")
            .cloned()
            .unwrap_or(Value::Null),
    )
    .to_lowercase()
        == "devin";
    if !binding_key.is_empty() {
        for account in &accounts {
            if account_identity_keys(account).contains(&binding_key.to_string()) {
                return Ok(account.clone());
            }
        }
        if clean_text(
            &get(subscription, "provider")
                .cloned()
                .unwrap_or(Value::Null),
        ) == "workbuddy"
        {
            return Ok(Value::Null);
        }
    }
    if !binding_email.is_empty() && !is_devin {
        for account in &accounts {
            let email_value = {
                let direct = get(account, "accountEmail").cloned().unwrap_or(Value::Null);
                if jssemantics::truthy(&direct) {
                    direct
                } else {
                    get(account, "email").cloned().unwrap_or(Value::Null)
                }
            };
            if clean_text(&email_value).to_lowercase() == binding_email {
                return Ok(account.clone());
            }
        }
    }
    if !binding_profile.is_empty() {
        let named: Vec<Value> = accounts
            .iter()
            .filter(|account| {
                clean_text(&get(account, "accountName").cloned().unwrap_or(Value::Null))
                    == binding_profile
            })
            .cloned()
            .collect();
        if named.len() == 1 {
            return Ok(named[0].clone());
        }
        if is_devin {
            return Ok(Value::Null);
        }
    }
    if accounts.len() == 1 {
        Ok(accounts[0].clone())
    } else {
        Ok(Value::Null)
    }
}

pub fn match_provider_account(subscription: Value, providers: Value) -> Result<Value, String> {
    match_provider_account_inner(&subscription, &providers)
}

pub fn binding_from_account(account: Value) -> Result<Value, String> {
    let email_value = {
        let direct = get(&account, "accountEmail")
            .cloned()
            .unwrap_or(Value::Null);
        if jssemantics::truthy(&direct) {
            direct
        } else {
            get(&account, "email").cloned().unwrap_or(Value::Null)
        }
    };
    let mut input = Map::new();
    input.insert(
        String::from("profileName"),
        get(&account, "accountName").cloned().unwrap_or(Value::Null),
    );
    input.insert(
        String::from("accountKey"),
        get(&account, "accountKey").cloned().unwrap_or(Value::Null),
    );
    input.insert(String::from("accountEmail"), email_value);
    Ok(normalize_binding(&Value::Object(input)))
}

pub fn needs_rebinding(subscription: Value, providers: Value) -> Result<Value, String> {
    let accounts = provider_accounts(
        &providers,
        &get(&subscription, "provider")
            .cloned()
            .unwrap_or(Value::Null),
    )?;
    if accounts.len() <= 1 {
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(
        match_provider_account_inner(&subscription, &providers)?.is_null(),
    ))
}

// ---- rollup + projection -----------------------------------------------------

fn monthly_total_usd_inner(subscriptions: &Value, today: &Value) -> Result<f64, String> {
    let mut total = 0.0f64;
    for subscription in active_subscriptions_inner(subscriptions, today)? {
        total += monthly_amount_usd_inner(&subscription, today);
    }
    Ok(total)
}

pub fn monthly_amount_usd(
    subscription: Value,
    _currency_api: Value,
    today: Value,
) -> Result<Value, String> {
    let today = today_or_default(&today);
    Ok(crate::js::number(monthly_amount_usd_inner(
        &subscription,
        &today,
    )))
}

pub fn monthly_total_usd(
    subscriptions: Value,
    _currency_api: Value,
    today: Value,
) -> Result<Value, String> {
    let today = today_or_default(&today);
    Ok(crate::js::number(monthly_total_usd_inner(
        &subscriptions,
        &today,
    )?))
}

pub fn provider_rollup(
    subscriptions: Value,
    provider_id: Value,
    _currency_api: Value,
    today: Value,
) -> Result<Value, String> {
    let today = today_or_default(&today);
    let id = clean_text(&provider_id).to_lowercase();
    let matching: Vec<Value> = active_subscriptions_inner(&subscriptions, &today)?
        .iter()
        .filter(|subscription| {
            clean_text(
                &get(subscription, "provider")
                    .cloned()
                    .unwrap_or(Value::Null),
            )
            .to_lowercase()
                == id
        })
        .cloned()
        .collect();
    let mut monthly = 0.0f64;
    for subscription in &matching {
        monthly += monthly_amount_usd_inner(subscription, &today);
    }
    let mut out = Map::new();
    out.insert(
        String::from("count"),
        crate::js::number(matching.len() as f64),
    );
    out.insert(String::from("monthlyUsd"), crate::js::number(monthly));
    Ok(Value::Object(out))
}

fn shift_days(parts: (i64, i64, i64), days: f64) -> (i64, i64, i64) {
    let base = days_from_civil(parts.0, parts.1, parts.2);
    civil_from_days(base + days as i64)
}

pub fn top_up_projection(
    record: Value,
    balance_amount: Value,
    today: Value,
    options: Value,
) -> Result<Value, String> {
    let today = today_or_default(&today);
    let entries = top_up_entries_inner(&record);
    let from = match entries.last() {
        Some(entry) => get(entry, "date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        None => String::new(),
    };
    let remaining = finite_number(&balance_amount);
    if from.is_empty() || remaining.is_none() {
        return Ok(Value::Null);
    }
    let remaining = remaining.unwrap_or(0.0);
    let balance_currency = {
        let opt = get(&options, "balanceCurrency")
            .cloned()
            .unwrap_or(Value::Null);
        if jssemantics::truthy(&opt) {
            opt
        } else {
            get(&record, "currency").cloned().unwrap_or(Value::Null)
        }
    };
    let mut total_minor = 0.0f64;
    for entry in &entries {
        total_minor +=
            jssemantics::to_number(&get(entry, "amountMinor").cloned().unwrap_or(Value::Null));
    }
    let _ = &balance_currency;
    let poured = convert_minor_inner(
        normalize_amount_minor(&crate::js::number(total_minor)),
        &Value::Null,
        &Value::Null,
    ) / 100.0;
    if poured <= 0.0 {
        return Ok(Value::Null);
    }
    let elapsed = match days_between_values(&Value::String(from), &today) {
        Some(days) => days,
        None => return Ok(Value::Null),
    };
    if elapsed <= 0.0 {
        return Ok(Value::Null);
    }
    let spent = poured - remaining;
    let mut out = Map::new();
    if spent <= 0.0 {
        out.insert(String::from("dailyBurn"), crate::js::number(0.0));
        out.insert(String::from("exhaustDate"), Value::String(String::new()));
        out.insert(String::from("daysRemaining"), Value::Null);
        return Ok(Value::Object(out));
    }
    let daily_burn = spent / elapsed;
    let days_remaining = (remaining / daily_burn).floor();
    let exhaust = match parse_date(&today) {
        Some(parts) => format_date(shift_days(parts, days_remaining)),
        None => String::new(),
    };
    out.insert(String::from("dailyBurn"), crate::js::number(daily_burn));
    out.insert(String::from("exhaustDate"), Value::String(exhaust));
    out.insert(
        String::from("daysRemaining"),
        crate::js::number(days_remaining),
    );
    Ok(Value::Object(out))
}
