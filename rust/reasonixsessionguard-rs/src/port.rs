use serde_json::{Map, Value};

fn normalized(value: &Value) -> String {
    let text = if jssemantics::truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    };
    jssemantics::js_trim(&text).to_lowercase()
}

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    if let Value::Object(map) = value {
        map.get(key)
    } else {
        None
    }
}

const REASONIX_CLIENT: &str = "reasonix"; // recorded-literal: client id shared with providers/reasonix/paths.js
const REASONIX_STATS_CLIENT: &str = "reasonix-stats"; // recorded-literal: client id shared with clientHealth.js
const REASONIX_NAMESPACE: &str = "reasonix:"; // recorded-literal: session id namespace prefix
const REASONIX_STATS_NAMESPACE: &str = "reasonix-stats:"; // recorded-literal: stats session id namespace prefix

pub fn is_reasonix_synthetic_session(session: Value, key: Value) -> Result<Value, String> {
    let client = normalized(&get(&session, "client").cloned().unwrap_or(Value::Null));
    let direct = get(&session, "sessionId").cloned().unwrap_or(Value::Null);
    let session_id_value = if jssemantics::truthy(&direct) {
        direct
    } else {
        get(&session, "session_id").cloned().unwrap_or(Value::Null)
    };
    let session_id = normalized(&session_id_value);
    let key_text = if jssemantics::is_undefined(&key) {
        String::new()
    } else {
        normalized(&key)
    };
    let synthetic = client == REASONIX_CLIENT
        || client == REASONIX_STATS_CLIENT
        || session_id.starts_with(REASONIX_STATS_NAMESPACE)
        || session_id.starts_with(REASONIX_NAMESPACE)
        || key_text.starts_with(REASONIX_NAMESPACE)
        || key_text.contains(REASONIX_STATS_NAMESPACE);
    Ok(Value::Bool(synthetic))
}

pub fn filter_reasonix_synthetic_sessions(sessions: Value) -> Result<Value, String> {
    if !jssemantics::truthy(&sessions) || !matches!(sessions, Value::Object(_) | Value::Array(_)) {
        return Ok(sessions);
    }
    let entries: Vec<(String, Value)> = match &sessions {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(list) => list
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        _ => vec![],
    };
    let any_synthetic = entries.iter().any(|(key, session)| {
        matches!(
            is_reasonix_synthetic_session(session.clone(), Value::String(key.clone())),
            Ok(Value::Bool(true))
        )
    });
    if !any_synthetic {
        return Ok(sessions);
    }
    let mut out = Map::new();
    for (key, session) in entries {
        if matches!(
            is_reasonix_synthetic_session(session.clone(), Value::String(key.clone())),
            Ok(Value::Bool(true))
        ) {
            continue;
        }
        out.insert(key, session);
    }
    Ok(Value::Object(out))
}
