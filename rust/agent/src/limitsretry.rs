//! Port of `src/shared/limits/retryPolicy.js`: retryable status vocabulary,
//! exponential equal-jitter backoff and Retry-After parsing.
//!
//! `parseRetryAfterHeader` depends on JS `Date.parse` for the HTTP-date form.
//! RFC 7231 defines Retry-After as delay-seconds or HTTP-date (IMF-fixdate,
//! RFC 850, asctime), so those three date shapes plus the ISO form are the
//! contract surface here; V8's additional lenient legacy date forms are not
//! part of any header a server can rely on and are deliberately out of scope.

pub const DEFAULT_LIMITS_RETRY_BASE_MS: f64 = 5_000.0;
pub const DEFAULT_LIMITS_RETRY_MAX_MS: f64 = 300_000.0;
pub const MAX_RETRY_AFTER_MS: f64 = 3_600_000.0;
pub const RETRY_AFTER_JITTER_MAX_MS: f64 = 5_000.0;

const RETRYABLE_LIMIT_STATUSES: [&str; 5] = [
    "timeout",
    "rateLimited",
    "sourceRateLimited",
    "unavailable",
    "error",
];

fn positive_finite(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

/// `unitRandom`: a non-finite draw reads as 0.5, finite draws clamp into
/// `[0, 0.999999999]` so the jitter never reaches the full cap.
pub fn unit_random(draw: f64) -> f64 {
    if !draw.is_finite() {
        return 0.5;
    }
    draw.clamp(0.0, 0.999_999_999)
}

pub fn is_retryable_limit_status(status: &str) -> bool {
    RETRYABLE_LIMIT_STATUSES.contains(&status)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn month_index(word: &str) -> Option<u32> {
    let lower = word.to_ascii_lowercase();
    let names = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    for (index, name) in names.iter().enumerate() {
        if lower == *name || (lower.len() == 3 && name.starts_with(&lower)) {
            return Some(index as u32 + 1);
        }
    }
    None
}

fn pivot_year(n: i64) -> i64 {
    if (0..=49).contains(&n) {
        n + 2000
    } else if (50..=99).contains(&n) {
        n + 1900
    } else {
        n
    }
}

fn days_in_month(year: i64, month: u32) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn http_timestamp_ms(
    year: i64,
    month: u32,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
) -> Option<i64> {
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    if hour > 24 || minute > 59 || second > 60 {
        return None;
    }
    Some(
        days_from_civil(year, month, day as u32) * 86_400_000
            + (hour * 3600 + minute * 60 + second) * 1000,
    )
}

fn parse_hms(text: &str) -> Option<(i64, i64, i64)> {
    let mut parts = text.splitn(4, ':');
    let hour: i64 = parts.next()?.parse().ok()?;
    let minute: i64 = parts.next()?.parse().ok()?;
    let second: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((hour, minute, second))
}

/// Parse the three HTTP-date shapes as UTC millisecond timestamps. RFC 850's
/// two-digit year uses the JS pivot; weekday names are not validated, matching
/// `Date.parse`, which ignores them.
fn parse_http_date_ms(text: &str) -> Option<i64> {
    let lower = text.trim().to_ascii_lowercase();
    let body = lower
        .strip_suffix("gmt")
        .map(str::trim_end)
        .unwrap_or(&lower);
    // IMF-fixdate / RFC 850 carry a weekday prefix followed by a comma.
    if let Some((weekday, rest)) = body.split_once(',') {
        if !weekday.chars().all(|c| c.is_ascii_alphabetic()) || weekday.len() < 3 {
            return None;
        }
        let rest = rest.trim();
        // RFC 850: `22-Jul-26 04:00:10`
        if let Some((date, hms)) = rest.split_once(' ')
            && let Some((day, month, year)) = parse_dashed_date(date)
        {
            let (hour, minute, second) = parse_hms(hms.trim())?;
            return http_timestamp_ms(year, month, day, hour, minute, second);
        }
        // IMF-fixdate: `22 Jul 2026 04:00:10`
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() == 4 {
            let day: i64 = parts[0].parse().ok()?;
            let month = month_index(parts[1])?;
            let year: i64 = parts[2].parse().ok()?;
            if !(1000..=9999).contains(&year) {
                return None;
            }
            let (hour, minute, second) = parse_hms(parts[3])?;
            return http_timestamp_ms(year, month, day, hour, minute, second);
        }
        return None;
    }
    // asctime: `Wed Jul 22 04:00:10 2026`
    let parts: Vec<&str> = body.split_whitespace().collect();
    if parts.len() == 5 && parts[0].chars().all(|c| c.is_ascii_alphabetic()) {
        let month = month_index(parts[1])?;
        let day: i64 = parts[2].parse().ok()?;
        let (hour, minute, second) = parse_hms(parts[3])?;
        let year: i64 = parts[4].parse().ok()?;
        return http_timestamp_ms(year, month, day, hour, minute, second);
    }
    None
}

fn parse_dashed_date(text: &str) -> Option<(i64, u32, i64)> {
    let mut parts = text.splitn(4, '-');
    let day: i64 = parts.next()?.parse().ok()?;
    let month = month_index(parts.next()?)?;
    let year = pivot_year(parts.next()?.parse().ok()?);
    if parts.next().is_some() {
        return None;
    }
    Some((day, month, year))
}

/// `Date.parse` subset covering the Retry-After contract: ISO forms through
/// the shared parser plus the three HTTP-date shapes. Anything else is not a
/// date a server may rely on and reads as invalid, matching `NaN` → null.
fn js_date_parse_for_header(text: &str) -> Option<i64> {
    if let Some(ms) = jssemantics::parse_iso_ms(text) {
        return Some(ms);
    }
    parse_http_date_ms(text)
}

/// Port of `parseRetryAfterHeader`. `value` arrives as the raw header text;
/// non-string inputs never reach here because the transport only forwards
/// header strings, mirroring the JS call site.
pub fn parse_retry_after_header(value: &str, now_ms: f64) -> Option<f64> {
    let raw = value.trim();
    if raw.is_empty() {
        return None;
    }
    let bytes = raw.as_bytes();
    let numeric = bytes[0].is_ascii_digit()
        && bytes.iter().all(|b| b.is_ascii_digit() || *b == b'.')
        && bytes.iter().filter(|b| **b == b'.').count() <= 1
        && !raw.ends_with('.');
    if numeric {
        let parsed: f64 = raw.parse().ok()?;
        return Some(MAX_RETRY_AFTER_MS.min((parsed * 1000.0).max(0.0)));
    }
    let at = js_date_parse_for_header(raw)?;
    let base = if now_ms.is_finite() { now_ms } else { 0.0 };
    Some(MAX_RETRY_AFTER_MS.min((at as f64 - base).max(0.0)))
}

/// Port of `computeRetryDelayMs`: Retry-After wins over the exponential floor,
/// both jittered; the attempt exponent is clamped into `[0, 30]`.
pub fn compute_retry_delay_ms(
    attempt: f64,
    base_ms: f64,
    max_ms: f64,
    retry_after_ms: Option<f64>,
    random_draw: f64,
) -> f64 {
    if let Some(after) = retry_after_ms
        && after.is_finite()
        && after > 0.0
    {
        let bounded = MAX_RETRY_AFTER_MS.min(after);
        let jitter_cap = RETRY_AFTER_JITTER_MAX_MS.min(bounded * 0.1);
        return (bounded + unit_random(random_draw) * jitter_cap).ceil();
    }
    let base = positive_finite(base_ms, DEFAULT_LIMITS_RETRY_BASE_MS);
    let max = positive_finite(max_ms, DEFAULT_LIMITS_RETRY_MAX_MS);
    let exponent = ((attempt.floor() as i64) - 1).clamp(0, 30) as u32;
    let cap = max.min(base * 2f64.powi(exponent as i32));
    (cap / 2.0 + unit_random(random_draw) * (cap / 2.0)).ceil()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_supports_delay_seconds_and_http_dates() {
        assert_eq!(parse_retry_after_header("12", 1_000.0), Some(12_000.0));
        let now = jssemantics::parse_iso_ms("2026-07-22T04:00:00Z").unwrap() as f64;
        assert_eq!(
            parse_retry_after_header("Wed, 22 Jul 2026 04:00:10 GMT", now),
            Some(10_000.0)
        );
        assert_eq!(parse_retry_after_header("invalid", 1_000.0), None);
        let over = (MAX_RETRY_AFTER_MS / 1000.0 + 60.0).to_string();
        assert_eq!(
            parse_retry_after_header(&over, 1_000.0),
            Some(MAX_RETRY_AFTER_MS)
        );
    }

    #[test]
    fn retry_after_covers_rfc850_and_asctime() {
        let now = jssemantics::parse_iso_ms("2026-07-22T04:00:00Z").unwrap() as f64;
        assert_eq!(
            parse_retry_after_header("Wednesday, 22-Jul-26 04:00:10 GMT", now),
            Some(10_000.0)
        );
        assert_eq!(
            parse_retry_after_header("Wed Jul 22 04:00:10 2026", now),
            Some(10_000.0)
        );
        assert_eq!(parse_retry_after_header("", now), None);
        // A past date clamps to zero rather than going negative.
        assert_eq!(
            parse_retry_after_header("Wed, 22 Jul 2026 03:00:00 GMT", now),
            Some(0.0)
        );
    }

    #[test]
    fn backoff_applies_exponential_equal_jitter_with_maximum() {
        assert_eq!(
            compute_retry_delay_ms(1.0, 1_000.0, 4_000.0, None, 0.0),
            500.0
        );
        assert_eq!(
            compute_retry_delay_ms(2.0, 1_000.0, 4_000.0, None, 0.5),
            1_500.0
        );
        assert_eq!(
            compute_retry_delay_ms(9.0, 1_000.0, 4_000.0, None, 0.999),
            3_998.0
        );
    }

    #[test]
    fn retry_after_takes_precedence_with_bounded_positive_jitter() {
        assert_eq!(
            compute_retry_delay_ms(5.0, 1_000.0, 4_000.0, Some(10_000.0), 0.0),
            10_000.0
        );
        assert_eq!(
            compute_retry_delay_ms(1.0, 1_000.0, 4_000.0, Some(10_000.0), 0.5),
            10_500.0
        );
        assert_eq!(
            compute_retry_delay_ms(1.0, 1_000.0, 4_000.0, Some(MAX_RETRY_AFTER_MS * 2.0), 0.0),
            MAX_RETRY_AFTER_MS
        );
    }

    #[test]
    fn retryable_statuses_exclude_terminal_and_configuration_failures() {
        for status in [
            "timeout",
            "rateLimited",
            "sourceRateLimited",
            "unavailable",
            "error",
        ] {
            assert!(is_retryable_limit_status(status));
        }
        for status in ["ok", "disabled", "notConfigured", "unauthorized"] {
            assert!(!is_retryable_limit_status(status));
        }
    }

    #[test]
    fn unit_random_falls_back_for_non_finite_draws() {
        assert_eq!(unit_random(f64::NAN), 0.5);
        assert_eq!(unit_random(f64::INFINITY), 0.5);
        assert_eq!(unit_random(-1.0), 0.0);
        assert_eq!(unit_random(2.0), 0.999_999_999);
    }
}
