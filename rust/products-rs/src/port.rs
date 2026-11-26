//! The Rust port of `src/shared/limits/products.js`.

#![forbid(unsafe_code)]

use serde_json::Value;

/// Port of `normalizeLimitProductId` (`src/shared/limits/products.js:7`).
pub fn normalize_limit_product_id(value: Value) -> Result<Value, String> {
    let Value::String(raw) = &value else {
        return Ok(Value::String(String::new()));
    };
    let id = raw
        .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .to_lowercase();
    let valid = !id.is_empty()
        && id.len() <= 64
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    Ok(Value::String(if valid { id } else { String::new() }))
}
