use serde_json::{Map, Value};

use crate::sessionpropagation::{
    PropagationMetadata, propagate_identity, propagate_today_projects,
};

const RANGE_NAMES: [&str; 4] = ["yesterday", "week", "last7", "last30"];

fn period_object<'a>(past_ranges: &'a Value, name: &str) -> Result<&'a Value, String> {
    let period = past_ranges
        .get("periods")
        .and_then(|periods| periods.get(name))
        .filter(|period| period.is_object())
        .ok_or_else(|| format!("native past range {name} is missing"))?;
    Ok(period)
}

/// Build closed past-day ranges from one full scan, then decorate them from
/// All Time. Day scans do not own the fully resolved project/title/parent
/// metadata; the full scan's All Time rows are the authoritative donor here.
pub fn native_past_ranges_from_days_with_identity(
    native_days: &Value,
    today_key: &str,
    week_starts_on: i64,
    all_time: &Value,
    metadata: &mut PropagationMetadata,
) -> Result<Value, String> {
    let mut ranges =
        crate::scan::native_past_ranges_from_days(native_days, today_key, week_starts_on)?;
    let Some(periods) = ranges.get_mut("periods").and_then(Value::as_object_mut) else {
        return Err(String::from("native past range periods are missing"));
    };
    // JS passes a fresh metadata object here: `projectsFromToday` is true and
    // the Pi scan-clear set is not part of this construction call.
    let mut construction_metadata = metadata.clone();
    construction_metadata.projects_from_today = true;
    construction_metadata.scan_title_clears.clear();
    let metadata = &mut construction_metadata;
    let mut current = Map::new();
    for name in ["week", "last7", "last30"] {
        if let Some(period) = periods.get(name).cloned() {
            current.insert(name.to_string(), period);
        }
    }
    propagate_today_projects(all_time, &mut current, metadata);
    for (name, period) in current {
        periods.insert(name, period);
    }
    if let Some(yesterday) = periods.get("yesterday").cloned() {
        let mut closed = Map::new();
        closed.insert(String::from("yesterday"), yesterday);
        propagate_identity(all_time, &mut closed, metadata);
        if let Some(yesterday) = closed.shift_remove("yesterday") {
            periods.insert(String::from("yesterday"), yesterday);
        }
    }
    Ok(ranges)
}

/// Compose renderer-facing native ranges from closed past-day ranges plus the
/// live today period. WSL and Codex Dots have no day windows, so any usage from
/// those sources suppresses native ranges rather than publishing incomplete rows.
pub fn compose_native_ranges(
    past_ranges: &Value,
    today: &Value,
    all_time_since: &str,
    wsl_all_time: &Value,
    codex_dots_usage: bool,
    metadata: &mut PropagationMetadata,
) -> Result<Option<Value>, String> {
    if !past_ranges.is_object() {
        return Ok(None);
    }
    let last30_start = past_ranges
        .get("starts")
        .and_then(|starts| starts.get("last30"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if last30_start.is_empty()
        || all_time_since > last30_start
        || crate::watchdelta::period_has_usage(wsl_all_time)
        || codex_dots_usage
    {
        return Ok(None);
    }
    let today_key = past_ranges
        .get("todayKey")
        .and_then(Value::as_str)
        .ok_or_else(|| String::from("native past ranges todayKey is missing"))?;

    let mut native_ranges = Map::new();
    let mut native_range_windows = Map::new();
    for name in RANGE_NAMES {
        let start = past_ranges
            .get("starts")
            .and_then(|starts| starts.get(name))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("native past range start {name} is missing"))?;
        let past = period_object(past_ranges, name)?;
        let end = if name == "yesterday" {
            start
        } else {
            today_key
        };
        let range = if name == "yesterday" {
            past.clone()
        } else {
            usage_rs::port::merge_normalized_periods(Some(vec![past.clone(), today.clone()]))?
        };
        native_ranges.insert(name.to_string(), range);
        native_range_windows.insert(
            name.to_string(),
            serde_json::json!({ "start": start, "end": end }),
        );
    }

    let mut current = Map::new();
    for name in ["week", "last7", "last30"] {
        if let Some(range) = native_ranges.get(name).cloned() {
            current.insert(name.to_string(), range);
        }
    }
    propagate_today_projects(today, &mut current, metadata);
    for (name, range) in current {
        native_ranges.insert(name, range);
    }

    if let Some(yesterday) = native_ranges.get("yesterday").cloned() {
        let mut closed = Map::new();
        closed.insert(String::from("yesterday"), yesterday);
        propagate_identity(today, &mut closed, metadata);
        if let Some(yesterday) = closed.shift_remove("yesterday") {
            native_ranges.insert(String::from("yesterday"), yesterday);
        }
    }

    Ok(Some(serde_json::json!({
        "nativeRanges": native_ranges,
        "nativeRangeWindows": native_range_windows,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn period(tokens: i64, title: &str) -> Value {
        json!({
            "totalTokens": tokens,
            "clients": {},
            "sessions": {
                "claude:s": {
                    "client": "claude", "sessionId": "s", "totalTokens": tokens,
                    "title": title, "contextWindow": 1000,
                    "lastUsedAt": "2026-11-26T01:00:00.000Z"
                }
            },
            "projects": {}
        })
    }

    fn past_ranges() -> Value {
        json!({
            "todayKey": "2026-11-27",
            "weekStartsOn": 1,
            "starts": {
                "yesterday": "2026-11-26",
                "week": "2026-11-23",
                "last7": "2026-11-21",
                "last30": "2026-10-29"
            },
            "periods": {
                "yesterday": period(10, "Past title"),
                "week": period(20, "Past title"),
                "last7": period(30, "Past title"),
                "last30": period(40, "Past title")
            }
        })
    }

    #[test]
    fn composes_ranges_and_refreshes_identity() {
        let today = period(5, "Fresh title");
        let mut metadata = PropagationMetadata::default();
        let composed = compose_native_ranges(
            &past_ranges(),
            &today,
            "2024-01-01",
            &Value::Null,
            false,
            &mut metadata,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            composed["nativeRangeWindows"]["week"]["start"],
            "2026-11-23"
        );
        assert_eq!(
            composed["nativeRangeWindows"]["yesterday"]["end"],
            "2026-11-26"
        );
        assert_eq!(
            composed["nativeRanges"]["week"]["sessions"]["claude:s"]["title"],
            "Fresh title"
        );
        assert_eq!(
            composed["nativeRanges"]["yesterday"]["sessions"]["claude:s"]["contextWindow"],
            1000
        );
    }

    #[test]
    fn full_scan_past_ranges_take_identity_from_all_time() {
        let days = json!({
            "d2026-11-26": period(10, "Day title")
        });
        let all_time = period(100, "Resolved title");
        let mut metadata = PropagationMetadata::default();
        let ranges = native_past_ranges_from_days_with_identity(
            &days,
            "2026-11-27",
            1,
            &all_time,
            &mut metadata,
        )
        .unwrap();
        assert!(crate::scan::matching_native_past_ranges(&ranges, "2026-11-27", 1).is_some());
        assert_eq!(
            ranges["periods"]["yesterday"]["sessions"]["claude:s"]["title"],
            "Resolved title"
        );
    }

    #[test]
    fn suppresses_ranges_when_sources_lack_day_windows_or_coverage() {
        let today = period(5, "Fresh title");
        let mut metadata = PropagationMetadata::default();
        let wsl = json!({"totalTokens": 1});
        assert!(
            compose_native_ranges(
                &past_ranges(),
                &today,
                "2024-01-01",
                &wsl,
                false,
                &mut metadata
            )
            .unwrap()
            .is_none()
        );
        assert!(
            compose_native_ranges(
                &past_ranges(),
                &today,
                "2026-11-01",
                &Value::Null,
                false,
                &mut metadata
            )
            .unwrap()
            .is_none()
        );
        assert!(
            compose_native_ranges(
                &past_ranges(),
                &today,
                "2024-01-01",
                &Value::Null,
                true,
                &mut metadata
            )
            .unwrap()
            .is_none()
        );
    }
}
