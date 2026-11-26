//! The Rust port of `src/shared/syncUploadInterval.js`.

#![forbid(unsafe_code)]

use crate::js;
use serde_json::Value;

const OPTIONS: [f64; 4] = [0.0, 600_000.0, 1_200_000.0, 1_800_000.0];

/// Port of `normalizeSyncUploadIntervalMs` (`src/shared/syncUploadInterval.js:14`).
pub fn normalize_sync_upload_interval_ms(
    value: Value,
    fallback: Option<Value>,
) -> Result<Value, String> {
    let numeric = jssemantics::to_number(&value);
    if OPTIONS.contains(&numeric) {
        return Ok(js::number(numeric));
    }
    let fallback_numeric = fallback.as_ref().map_or(0.0, jssemantics::to_number);
    let result = if OPTIONS.contains(&fallback_numeric) {
        fallback_numeric
    } else {
        0.0
    };
    Ok(js::number(result))
}

/// Port of `staleAfterMsForSyncUpload` (`src/shared/syncUploadInterval.js:23`).
pub fn stale_after_ms_for_sync_upload(
    value: Value,
    stale_after_ms: Option<Value>,
) -> Result<Value, String> {
    let numeric_stale = stale_after_ms.as_ref().map_or(0.0, jssemantics::to_number);
    let base = if numeric_stale.is_finite() && numeric_stale > 0.0 {
        numeric_stale
    } else {
        0.0
    };
    if base <= 0.0 {
        return Ok(js::number(0.0));
    }
    let normalized = normalize_sync_upload_interval_ms(value, None)?;
    let interval_ms = js::as_number(&normalized).unwrap_or(0.0);
    let result = if interval_ms > 0.0 {
        base.max(interval_ms * 2.0)
    } else {
        base
    };
    Ok(js::number(result))
}
