//! The Rust port of `src/shared/sessionActivityProviders.js`.

#![forbid(unsafe_code)]

use serde_json::Value;

/// Port of `isSessionActivityClient` (`src/shared/sessionActivityProviders.js:17`).
pub fn is_session_activity_client(client: Value) -> Result<Value, String> {
    // Set.has uses SameValueZero: only the exact strings match.
    let result = matches!(client.as_str(), Some("claude") | Some("codex"));
    Ok(Value::Bool(result))
}
