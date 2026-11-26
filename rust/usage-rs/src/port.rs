//! The Rust port of `rust/shims/usage.js`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

/// Port of `addPeriodInto` (`rust/shims/usage.js:3`).
pub fn add_period_into(args: Option<Vec<serde_json::Value>>) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `addPeriodInto` from rust/shims/usage.js")
}

/// Port of `isPeriodExpired` (`rust/shims/usage.js:4`).
pub fn is_period_expired(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `isPeriodExpired` from rust/shims/usage.js")
}

/// Port of `aggregateDevices` (`rust/shims/usage.js:5`).
pub fn aggregate_devices(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `aggregateDevices` from rust/shims/usage.js")
}

/// Port of `aggregateHistory` (`rust/shims/usage.js:6`).
pub fn aggregate_history(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `aggregateHistory` from rust/shims/usage.js")
}

/// Port of `applyPeriodDelta` (`rust/shims/usage.js:7`).
pub fn apply_period_delta(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `applyPeriodDelta` from rust/shims/usage.js")
}

/// Port of `applyProjectRollups` (`rust/shims/usage.js:8`).
pub fn apply_project_rollups(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `applyProjectRollups` from rust/shims/usage.js")
}

/// Port of `canonicalProjectKey` (`rust/shims/usage.js:9`).
pub fn canonical_project_key(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `canonicalProjectKey` from rust/shims/usage.js")
}

/// Port of `carryDeviceHistory` (`rust/shims/usage.js:10`).
pub fn carry_device_history(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `carryDeviceHistory` from rust/shims/usage.js")
}

/// Port of `restoreDeviceHistory` (`rust/shims/usage.js:11`).
pub fn restore_device_history(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `restoreDeviceHistory` from rust/shims/usage.js")
}

/// Port of `emptyPeriod` (`rust/shims/usage.js:12`).
pub fn empty_period(args: Option<Vec<serde_json::Value>>) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `emptyPeriod` from rust/shims/usage.js")
}

/// Port of `extractUsageBundleFromTokscale` (`rust/shims/usage.js:13`).
pub fn extract_usage_bundle_from_tokscale(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `extractUsageBundleFromTokscale` from rust/shims/usage.js")
}

/// Port of `extractUsageFromTokscale` (`rust/shims/usage.js:14`).
pub fn extract_usage_from_tokscale(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `extractUsageFromTokscale` from rust/shims/usage.js")
}

/// Port of `mergeDeviceRecord` (`rust/shims/usage.js:15`).
pub fn merge_device_record(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `mergeDeviceRecord` from rust/shims/usage.js")
}

/// Port of `mergeNormalizedPeriods` (`rust/shims/usage.js:16`).
pub fn merge_normalized_periods(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `mergeNormalizedPeriods` from rust/shims/usage.js")
}

/// Port of `mergeSyncDeviceRecord` (`rust/shims/usage.js:17`).
pub fn merge_sync_device_record(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `mergeSyncDeviceRecord` from rust/shims/usage.js")
}

/// Port of `mergePeriods` (`rust/shims/usage.js:18`).
pub fn merge_periods(args: Option<Vec<serde_json::Value>>) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `mergePeriods` from rust/shims/usage.js")
}

/// Port of `normalizeClientName` (`rust/shims/usage.js:19`).
pub fn normalize_client_name(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `normalizeClientName` from rust/shims/usage.js")
}

/// Port of `normalizeModelName` (`rust/shims/usage.js:20`).
pub fn normalize_model_name(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `normalizeModelName` from rust/shims/usage.js")
}

/// Port of `normalizeModelNameForClient` (`rust/shims/usage.js:21`).
pub fn normalize_model_name_for_client(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `normalizeModelNameForClient` from rust/shims/usage.js")
}

/// Port of `normalizeLatestModel` (`rust/shims/usage.js:22`).
pub fn normalize_latest_model(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `normalizeLatestModel` from rust/shims/usage.js")
}

/// Port of `normalizeDeviceRecord` (`rust/shims/usage.js:23`).
pub fn normalize_device_record(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `normalizeDeviceRecord` from rust/shims/usage.js")
}

/// Port of `normalizePeriod` (`rust/shims/usage.js:24`).
pub fn normalize_period(args: Option<Vec<serde_json::Value>>) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `normalizePeriod` from rust/shims/usage.js")
}

/// Port of `projectRollupFromSessions` (`rust/shims/usage.js:25`).
pub fn project_rollup_from_sessions(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `projectRollupFromSessions` from rust/shims/usage.js")
}

/// Port of `stripSessionTextFromDeviceRecord` (`rust/shims/usage.js:26`).
pub fn strip_session_text_from_device_record(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `stripSessionTextFromDeviceRecord` from rust/shims/usage.js")
}

/// Port of `stripSessionTextFromPeriod` (`rust/shims/usage.js:27`).
pub fn strip_session_text_from_period(
    args: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let _ = &args;
    unimplemented!("port `stripSessionTextFromPeriod` from rust/shims/usage.js")
}
