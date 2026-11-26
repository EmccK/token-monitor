//! UTC timestamps in the exact shape of `new Date().toISOString()`:
//! `2026-11-26T00:44:27.920Z` — milliseconds always three digits.

/// Milliseconds since the Unix epoch → ISO string.
pub fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let secs_of_day = ms.rem_euclid(86_400_000) / 1000;
    let millis = ms.rem_euclid(1000);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = secs_of_day % 3600 / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// `new Date().toISOString()`.
pub fn now_iso() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    iso_from_ms(ms)
}

/// Days since epoch → (year, month, day), proleptic Gregorian.
/// Howard Hinnant's civil_from_days.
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

/// Parse an ISO-8601 timestamp to epoch milliseconds, the way `Date.parse`
/// accepts it: `YYYY-MM-DDTHH:MM:SS.sssZ` and offset variants. Returns None
/// for anything outside that shape (the wire uses ISO strings throughout).
#[allow(dead_code)]
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<i64> { text.get(from..from + len)?.parse().ok() };
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let year = num(0, 4)?;
    let month = num(5, 2)?;
    let day = num(8, 2)?;
    if bytes.get(10) != Some(&b'T') && bytes.get(10) != Some(&b' ') {
        return None;
    }
    let hour = num(11, 2)?;
    if bytes.get(13) != Some(&b':') {
        return None;
    }
    let minute = num(14, 2)?;
    if bytes.get(16) != Some(&b':') {
        return None;
    }
    let second = num(17, 2)?;
    let mut index = 19;
    let mut millis = 0i64;
    if bytes.get(index) == Some(&b'.') {
        let start = index + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let digits = &text[start..end];
        if digits.is_empty() {
            return None;
        }
        let padded = format!("{:0<3}", &digits[..digits.len().min(3)]);
        millis = padded[..3].parse().ok()?;
        index = end;
    }
    let offset_ms: i64 = match bytes.get(index) {
        Some(b'Z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let oh = num(index + 1, 2)?;
            let colon = if bytes.get(index + 3) == Some(&b':') {
                1
            } else {
                0
            };
            let om = num(index + 3 + colon, 2)?;
            let total = (oh * 60 + om) * 60_000;
            if *sign == b'+' { -total } else { total }
        }
        _ => return None,
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month as u32, day as u32);
    Some(days * 86_400_000 + (hour * 3600 + minute * 60 + second) * 1000 + millis + offset_ms)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_zero() {
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn roundtrip() {
        let iso = "2026-11-26T00:44:27.920Z";
        let ms = parse_iso_ms(iso).unwrap();
        assert_eq!(iso_from_ms(ms), iso);
    }

    #[test]
    fn negative_millis() {
        assert_eq!(iso_from_ms(-1), "1969-12-31T23:59:59.999Z");
    }
}
