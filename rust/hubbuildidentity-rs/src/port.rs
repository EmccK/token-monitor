//! The Rust port of `rust/shims/hubBuildIdentity.js` (`src/shared/hubBuildIdentity.js`).

#![forbid(unsafe_code)]

use serde_json::Value;

static REGISTRY: &str = include_str!("hubBuildRegistry.json");

/// ECMAScript `String(x)` for the values JSON can carry.
fn js_string(value: &Value) -> String {
    if crate::js::is_undefined(value) {
        return String::from("undefined");
    }
    match value {
        Value::Null => String::from("null"),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if crate::js::is_undefined(item) || matches!(item, Value::Null) {
                    String::new()
                } else {
                    js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => String::from("[object Object]"),
    }
}

/// JS truthiness for the values JSON+markers can carry.
fn js_falsy(value: &Value) -> bool {
    if crate::js::is_undefined(value) {
        return true;
    }
    if let Some(units) = value
        .as_object()
        .and_then(|o| o.get("$num"))
        .and_then(Value::as_str)
    {
        return units == "NaN" || units == "-0";
    }
    match value {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
    }
}

/// JS `String.prototype.trim`: whitespace per ECMAScript (incl. Unicode spaces).
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| {
        c.is_whitespace() || c == '\u{feff}' || c == '\u{00a0}' || c == '\u{200b}'
    })
}

fn normalize_runtime_str(value: &Value) -> String {
    let input = if js_falsy(value) {
        String::new()
    } else {
        js_string(value)
    };
    let runtime = js_trim(&input).to_lowercase();
    if runtime == "node" || runtime == "hub" {
        return String::from("node-hub");
    }
    if runtime == "worker" {
        return String::from("cloudflare-worker");
    }
    if runtime == "node-hub" || runtime == "cloudflare-worker" {
        return runtime;
    }
    String::new()
}

/// Port of `normalizeRuntime` (`rust/shims/hubBuildIdentity.js:4`).
pub fn normalize_runtime(value: Value) -> Result<Value, String> {
    Ok(Value::String(normalize_runtime_str(&value)))
}

/// Port of `currentHubBuild` (`rust/shims/hubBuildIdentity.js:3`).
pub fn current_hub_build(runtime: Value) -> Result<Value, String> {
    let normalized = normalize_runtime_str(&runtime);
    let registry: Value =
        serde_json::from_str(REGISTRY).map_err(|error| format!("registry parse: {error}"))?;
    let latest = |component: &str| -> Option<Value> {
        registry
            .get("components")?
            .get(component)?
            .as_array()?
            .last()
            .cloned()
    };
    let core = latest("core");
    let adapter = latest(&normalized);
    if normalized.is_empty() || core.is_none() || adapter.is_none() {
        return Ok(Value::Null);
    }
    let core = core.unwrap();
    let adapter = adapter.unwrap();
    let mut out = serde_json::Map::new();
    out.insert(
        String::from("schemaVersion"),
        registry
            .get("schemaVersion")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(String::from("runtime"), Value::String(normalized));
    out.insert(
        String::from("coreRevision"),
        core.get("revision").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        String::from("coreBuildId"),
        core.get("buildId").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        String::from("runtimeRevision"),
        adapter.get("revision").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        String::from("runtimeBuildId"),
        adapter.get("buildId").cloned().unwrap_or(Value::Null),
    );
    Ok(Value::Object(out))
}
