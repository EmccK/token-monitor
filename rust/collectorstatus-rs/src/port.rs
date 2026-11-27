//! The Rust port of `rust/shims/collectorStatus.js` (`src/shared/collector.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

fn undefined_value() -> Value {
    let mut object = Map::new();
    object.insert(String::from("$undefined"), Value::Bool(true));
    Value::Object(object)
}

fn prop(value: &Value, key: &str) -> Value {
    value
        .as_object()
        .and_then(|object| object.get(key))
        .cloned()
        .unwrap_or_else(undefined_value)
}

fn object_error(key: &str) -> String {
    format!("Cannot read properties of null (reading '{key}')") // recorded-literal: V8 error text
}

fn clients_slice_error() -> String {
    String::from("clientSourceChecks requires injected sourceChecks in this pure slice")
}

fn presence(clients_csv: &Value, options: &Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(object_error("sourceChecks"));
    }
    let checks_by_client = prop(options, "sourceChecks");
    if !jssemantics::truthy(&checks_by_client) {
        return Err(clients_slice_error());
    }
    let mut out = Map::new();
    if let Some(entries) = checks_by_client.as_object() {
        for (client, checks) in entries {
            let exists = if checks.is_null() {
                return Err(String::from(
                    "Cannot read properties of null (reading 'some')", // recorded-literal: V8 error text
                ));
            } else if let Some(items) = checks.as_array() {
                items
                    .iter()
                    .any(|check| jssemantics::truthy(&prop(check, "exists")))
            } else {
                return Err(String::from(
                    "checks.some is not a function", // recorded-literal: V8 error text
                ));
            };
            out.insert(client.clone(), Value::Bool(exists));
        }
    }
    let _ = clients_csv;
    Ok(Value::Object(out))
}

fn status(clients: &Value, presence: &Value, usage_clients: &Value) -> Result<Value, String> {
    if clients.is_null() || !clients.is_array() {
        return Err(String::from(
            "clients is not iterable", // recorded-literal: V8 error text
        ));
    }
    let Some(items) = clients.as_array() else {
        return Err(String::from(
            "clients is not iterable", // recorded-literal: V8 error text
        ));
    };
    let mut out = Map::new();
    for client_value in items {
        let client = jssemantics::string_convert(client_value);
        let usage = prop(usage_clients, &client);
        let state = if jssemantics::to_number(&usage) > 0.0 {
            "active"
        } else if jssemantics::truthy(&prop(presence, &client)) {
            "waiting"
        } else {
            "missing"
        };
        out.insert(client, Value::String(String::from(state)));
    }
    Ok(Value::Object(out))
}

fn client_list(clients_csv: &Value) -> Vec<String> {
    let text = if jssemantics::truthy(clients_csv) {
        jssemantics::string_convert(clients_csv)
    } else {
        String::new()
    };
    text.split(',')
        .map(|part| jssemantics::js_trim(part).to_lowercase())
        .filter(|part| !part.is_empty())
        .collect()
}

fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = end.min(units.len());
    let start = start.min(end);
    String::from_utf16(&units[start..end]).unwrap_or_default()
}

fn wsl_preview(wsl_anchor: &Value, anchor_key: &Value, today_key: &Value) -> Result<Value, String> {
    let mut out = Map::new();
    if !jssemantics::truthy(wsl_anchor) {
        out.insert(String::from("today"), Value::Null);
        out.insert(String::from("month"), Value::Null);
        return Ok(Value::Object(out));
    }
    let key = if jssemantics::truthy(anchor_key) {
        anchor_key.as_str().map(String::from).ok_or_else(|| {
            String::from("key.slice is not a function") // recorded-literal: V8 error text
        })?
    } else {
        String::new()
    };
    let today = if today_key.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'slice')", // recorded-literal: V8 error text
        ));
    } else if jssemantics::is_undefined(today_key) {
        return Err(String::from(
            "Cannot read properties of undefined (reading 'slice')", // recorded-literal: V8 error text
        ));
    } else {
        today_key.as_str().map(String::from).ok_or_else(|| {
            String::from("todayKey.slice is not a function") // recorded-literal: V8 error text
        })?
    };
    out.insert(
        String::from("today"),
        if key == today {
            prop(wsl_anchor, "today")
        } else {
            Value::Null
        },
    );
    out.insert(
        String::from("month"),
        if utf16_slice(&key, 0, 7) == utf16_slice(&today, 0, 7) {
            prop(wsl_anchor, "month")
        } else {
            Value::Null
        },
    );
    Ok(Value::Object(out))
}

/// Port of `clientDataDirPresence` (`rust/shims/collectorStatus.js:3`).
pub fn client_data_dir_presence(
    clients_csv: serde_json::Value,
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    presence(&clients_csv, &options)
}

/// Port of `statusFromSignals` (`rust/shims/collectorStatus.js:4`).
pub fn status_from_signals(
    clients: serde_json::Value,
    presence: serde_json::Value,
    usage_clients: serde_json::Value,
) -> Result<serde_json::Value, String> {
    status(&clients, &presence, &usage_clients)
}

/// Port of `deriveClientStatus` (`rust/shims/collectorStatus.js:5`).
pub fn derive_client_status(
    clients_csv: serde_json::Value,
    all_time_period: serde_json::Value,
    options: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let clients = client_list(&clients_csv);
    let presence = presence(&clients_csv, &options)?;
    let usage_clients = prop(&all_time_period, "clients");
    status(
        &Value::Array(clients.into_iter().map(Value::String).collect()),
        &presence,
        &usage_clients,
    )
}

/// Port of `wslPeriodsForPreview` (`rust/shims/collectorStatus.js:6`).
pub fn wsl_periods_for_preview(
    wsl_anchor: serde_json::Value,
    anchor_date_key: serde_json::Value,
    today_key: serde_json::Value,
) -> Result<serde_json::Value, String> {
    wsl_preview(&wsl_anchor, &anchor_date_key, &today_key)
}
