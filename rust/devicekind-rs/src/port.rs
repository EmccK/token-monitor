//! The Rust port of `rust/shims/deviceKind.js` (`src/shared/deviceKind.js`).

#![forbid(unsafe_code)]

const DEVICE_KINDS: [&str; 8] = [
    "computer",
    "server",
    "cloud",
    "linux",
    "desktop",
    "laptop",
    "mini",
    "workstation",
];

/// Port of `normalizeDeviceKind` (`rust/shims/deviceKind.js:3`).
pub fn normalize_device_kind(value: serde_json::Value) -> Result<serde_json::Value, String> {
    let kind = match &value {
        serde_json::Value::String(s) if DEVICE_KINDS.contains(&s.as_str()) => s.clone(),
        _ => String::from("computer"),
    };
    Ok(serde_json::Value::String(kind))
}
