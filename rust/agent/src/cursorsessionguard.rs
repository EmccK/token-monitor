use serde_json::Value;

use crate::cursorusageevents::CursorUsageEventSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyCursorLookup {
    pub time: i64,
    pub total_tokens: i64,
}

fn falsy_empty_string(value: Option<&Value>) -> String {
    match value {
        Some(value) if jssemantics::truthy(value) => jssemantics::string_convert(value),
        _ => String::new(),
    }
}

fn ascii_digits(text: &str, start: usize, len: usize) -> Option<i64> {
    let part = text.get(start..start + len)?;
    if part.bytes().all(|byte| byte.is_ascii_digit()) {
        part.parse().ok()
    } else {
        None
    }
}

fn legacy_timestamp_capture(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.len() < 19
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || bytes[4] != b'-'
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || bytes[7] != b'-'
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
        || !matches!(bytes[10], b'T' | b't')
        || !bytes[11..13].iter().all(u8::is_ascii_digit)
        || bytes[13] != b':'
        || !bytes[14..16].iter().all(u8::is_ascii_digit)
        || bytes[16] != b':'
        || !bytes[17..19].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let mut end = 19;
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        let digits = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == digits {
            return None;
        }
    }
    let mut capture_end = end;
    if matches!(bytes.get(end), Some(b'Z' | b'z')) {
        end += 1;
    } else {
        capture_end = end;
    }
    if end != bytes.len() {
        return None;
    }
    Some(&text[..capture_end])
}

fn legacy_capture(session_id: &str) -> Option<&str> {
    if !session_id
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("cursor-"))
    {
        return None;
    }
    for (index, ch) in session_id
        .char_indices()
        .skip_while(|(index, _)| *index < 7)
    {
        if ch != '-' || index == 7 {
            continue;
        }
        let account = &session_id[7..index];
        if account.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            continue;
        }
        if let Some(capture) = legacy_timestamp_capture(&session_id[index + 1..]) {
            return Some(capture);
        }
    }
    None
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_legacy_time_ms(capture: &str) -> Option<i64> {
    let year = ascii_digits(capture, 0, 4)?;
    let month = ascii_digits(capture, 5, 2)?;
    let day = ascii_digits(capture, 8, 2)?;
    let hour = ascii_digits(capture, 11, 2)?;
    let minute = ascii_digits(capture, 14, 2)?;
    let second = ascii_digits(capture, 17, 2)?;
    let mut millis = 0i64;
    if capture.as_bytes().get(19) == Some(&b'.') {
        let digits = capture[20..].bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let padded = format!("{:0<3}", &capture[20..20 + digits.min(3)]);
        millis = padded[..3].parse().ok()?;
    }
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || minute > 59
        || second > 59
        || hour > 24
        || (hour == 24 && (minute != 0 || second != 0 || millis != 0))
    {
        return None;
    }
    Some(
        days_from_civil(year, month, day) * 86_400_000
            + (hour * 3600 + minute * 60 + second) * 1000
            + millis,
    )
}

pub fn legacy_cursor_event_time(session: &Value) -> Option<i64> {
    if falsy_empty_string(session.get("client"))
        .trim()
        .to_lowercase()
        != "cursor"
    {
        return None;
    }
    let session_id = falsy_empty_string(session.get("sessionId"));
    let capture = legacy_capture(session_id.trim())?;
    parse_legacy_time_ms(capture)
}

pub fn is_legacy_cursor_entry(entry: &Value) -> bool {
    legacy_cursor_event_time(&serde_json::json!({
        "client": entry.get("client").cloned().unwrap_or(Value::Null),
        "sessionId": entry.get("sessionId").cloned().unwrap_or(Value::Null),
    }))
    .is_some()
}

fn number_value(value: Option<&Value>) -> f64 {
    let parsed = match value {
        Some(value) if jssemantics::truthy(value) => jssemantics::to_number(value),
        _ => 0.0,
    };
    if parsed.is_finite() { parsed } else { 0.0 }
}

fn js_round_positive(value: f64) -> f64 {
    if value >= 0.0 {
        value.round()
    } else {
        (value + 0.5).floor()
    }
}

/// The lookup key for a legacy event row. Periods normally agree; when a
/// progressive snapshot has refreshed only one, the largest token count is the
/// shape the cache must answer for.
pub fn legacy_cursor_lookup(entry: &Value) -> Option<LegacyCursorLookup> {
    let sessions: Vec<&Value> = entry
        .get("periods")
        .and_then(Value::as_object)
        .map(|periods| periods.values().collect())
        .unwrap_or_default();
    let time = legacy_cursor_event_time(sessions.first().copied()?)?;
    let total_tokens = sessions
        .iter()
        .map(|session| js_round_positive(number_value(session.get("totalTokens"))))
        .fold(f64::NEG_INFINITY, f64::max);
    if total_tokens > 0.0 {
        Some(LegacyCursorLookup {
            time,
            total_tokens: total_tokens as i64,
        })
    } else {
        None
    }
}

pub fn superseding_cursor_session_id(
    lookup: LegacyCursorLookup,
    usage_events: &CursorUsageEventSnapshot,
) -> Option<String> {
    let session_ids = usage_events.sessions_at(lookup.time, lookup.total_tokens);
    (session_ids.len() == 1).then(|| session_ids[0].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(client: &str, session_id: &str, tokens: i64) -> Value {
        serde_json::json!({
            "client": client,
            "sessionId": session_id,
            "totalTokens": tokens,
        })
    }

    #[test]
    fn legacy_csv_timestamps_parse_as_utc_with_or_without_z_or_fraction() {
        let expected = 1_786_588_959_000i64;
        for session_id in [
            "cursor-active-2026-08-13T02:42:39Z",
            "cursor-active-2026-08-13T02:42:39",
            "cursor-team-a-2026-08-13T02:42:39.000",
            "cursor-team-a-2026-08-13T02:42:39.000Z",
            "cursor-team-a-2026-08-13t02:42:39z",
        ] {
            assert_eq!(
                legacy_cursor_event_time(&session("cursor", session_id, 1)),
                Some(expected),
                "{session_id}"
            );
        }
        assert_eq!(
            legacy_cursor_event_time(&session(
                "cursor",
                "cursor-active-2026-08-13T02:42:39.510Z",
                1
            )),
            Some(expected + 510)
        );
        for session_id in [
            "cursor-active-2026-08-13",
            "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "cursor-active-2026-08-13T99:42:39Z",
            "cursor--2026-08-13T02:42:39Z",
        ] {
            assert_eq!(
                legacy_cursor_event_time(&session("cursor", session_id, 1)),
                None,
                "{session_id}"
            );
        }
        assert_eq!(
            legacy_cursor_event_time(&session("claude", "cursor-active-2026-08-13T02:42:39Z", 1)),
            None
        );
    }

    #[test]
    fn lookup_uses_the_first_period_time_and_largest_rounded_tokens() {
        let entry = serde_json::json!({
            "periods": {
                "today": session("cursor", "cursor-active-2026-08-13T02:42:39.510Z", 600),
                "allTime": session("cursor", "cursor-active-2026-08-13T02:42:39.510Z", 700),
            }
        });
        assert_eq!(
            legacy_cursor_lookup(&entry),
            Some(LegacyCursorLookup {
                time: 1_786_588_959_510,
                total_tokens: 700,
            })
        );
        assert_eq!(
            legacy_cursor_lookup(&serde_json::json!({"periods": {}})),
            None
        );
    }

    #[test]
    fn superseding_session_requires_exactly_one_match() {
        let lookup = LegacyCursorLookup {
            time: 1000,
            total_tokens: 10,
        };
        let one = CursorUsageEventSnapshot::from_events_for_test(&[(1000, "one", 10)]);
        assert_eq!(
            superseding_cursor_session_id(lookup, &one),
            Some(String::from("one"))
        );
        let ambiguous = CursorUsageEventSnapshot::from_events_for_test(&[
            (1000, "one", 10),
            (1000, "two", 10),
            (1000, "two", 20),
        ]);
        assert_eq!(superseding_cursor_session_id(lookup, &ambiguous), None);
        let missing = CursorUsageEventSnapshot::from_events_for_test(&[(1000, "one", 11)]);
        assert_eq!(superseding_cursor_session_id(lookup, &missing), None);
    }
}
