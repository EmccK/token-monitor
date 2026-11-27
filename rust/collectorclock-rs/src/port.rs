//! The Rust port of `rust/shims/collectorClock.js` (`src/shared/collector.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn input_ms(value: &Value) -> Option<i64> {
    if jssemantics::is_undefined(value) {
        return Some(now_ms());
    }
    jssemantics::date_constructor_ms(value)
}

fn zoned(ms: i64) -> Option<jiff::Zoned> {
    let stamp = jiff::Timestamp::from_millisecond(ms).ok()?;
    Some(stamp.to_zoned(jiff::tz::TimeZone::system()))
}

fn local_key(ms: i64) -> String {
    let Some(zoned) = zoned(ms) else {
        return String::from("NaN-NaN-NaN");
    };
    let date = zoned.date();
    format!("{}-{:02}-{:02}", date.year(), date.month(), date.day())
}

fn timezone_name() -> String {
    jiff::tz::TimeZone::system()
        .iana_name()
        .unwrap_or("")
        .to_string()
}

fn timezone_offset_minutes(ms: i64) -> f64 {
    zoned(ms).map_or(f64::NAN, |zoned| {
        -f64::from(zoned.offset().seconds()) / 60.0
    })
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = (month + 9).rem_euclid(12);
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn local_midnight_ms(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(-9999..=9999).contains(&year) {
        return None;
    }
    let date = jiff::civil::date(year as i16, month as i8, day as i8);
    let zoned = date
        .at(0, 0, 0, 0)
        .to_zoned(jiff::tz::TimeZone::system())
        .ok()?;
    Some(zoned.timestamp().as_millisecond())
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let year_text = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{:06}", year)
    };
    format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year_text,
        month,
        day,
        rem / 3_600_000,
        (rem % 3_600_000) / 60_000,
        (rem % 60_000) / 1000,
        rem % 1000
    )
}

fn period_windows(ms: i64) -> Result<Value, String> {
    let Some(now) = zoned(ms) else {
        return Err(String::from("Invalid time value")); // recorded-literal: V8 RangeError text
    };
    let date = now.date();
    let year = i64::from(date.year());
    let month = i64::from(date.month());
    let day = i64::from(date.day());
    let (next_year, next_month, next_day) = civil_from_days(days_from_civil(year, month, day) + 1);
    let next_month_index = if month == 12 { 1 } else { month + 1 };
    let next_month_year = if month == 12 { year + 1 } else { year };
    let Some(day_end) = local_midnight_ms(next_year, next_month, next_day) else {
        return Err(String::from("Invalid time value")); // recorded-literal: V8 RangeError text
    };
    let Some(month_end) = local_midnight_ms(next_month_year, next_month_index, 1) else {
        return Err(String::from("Invalid time value")); // recorded-literal: V8 RangeError text
    };
    let zone = timezone_name();
    let mut out = Map::new();
    if !zone.is_empty() {
        out.insert(String::from("timeZone"), Value::String(zone));
    }
    let mut today = Map::new();
    today.insert(String::from("key"), Value::String(local_key(ms)));
    today.insert(String::from("endsAt"), Value::String(iso_from_ms(day_end)));
    out.insert(String::from("today"), Value::Object(today));
    let mut month_object = Map::new();
    month_object.insert(
        String::from("key"),
        Value::String(format!("{}-{:02}", date.year(), date.month())),
    );
    month_object.insert(
        String::from("endsAt"),
        Value::String(iso_from_ms(month_end)),
    );
    out.insert(String::from("month"), Value::Object(month_object));
    Ok(Value::Object(out))
}

/// Port of `localTodayKey` (`rust/shims/collectorClock.js:6`).
pub fn local_today_key(ms: serde_json::Value) -> Result<serde_json::Value, String> {
    let Some(ms) = input_ms(&ms) else {
        return Ok(Value::String(String::from("NaN-NaN-NaN")));
    };
    Ok(Value::String(local_key(ms)))
}

/// Port of `collectionCalendarKey` (`rust/shims/collectorClock.js:7`).
pub fn collection_calendar_key(ms: serde_json::Value) -> Result<serde_json::Value, String> {
    let offset = input_ms(&ms).map_or(f64::NAN, timezone_offset_minutes);
    Ok(Value::String(format!(
        "{}|{}",
        timezone_name(),
        jssemantics::number_to_string(offset)
    )))
}

/// Port of `computePeriodWindows` (`rust/shims/collectorClock.js:8`).
pub fn compute_period_windows(ms: serde_json::Value) -> Result<serde_json::Value, String> {
    let Some(ms) = input_ms(&ms) else {
        return Err(String::from("Invalid time value")); // recorded-literal: V8 RangeError text
    };
    period_windows(ms)
}
