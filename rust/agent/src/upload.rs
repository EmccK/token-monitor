use serde_json::{Map, Value};

fn object(entries: &[(&str, Value)]) -> Value {
    let mut out = Map::new();
    for (key, value) in entries {
        out.insert((*key).to_string(), value.clone());
    }
    Value::Object(out)
}

fn without_key(value: &Value, omitted: &str) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let mut out = Map::new();
    for (key, item) in object {
        if key != omitted {
            out.insert(key.clone(), item.clone());
        }
    }
    Value::Object(out)
}

fn strip_session_text(record: Value) -> Result<Value, String> {
    usage_rs::port::strip_session_text_from_device_record(Some(vec![
        record,
        object(&[("preserveSessionTitles", Value::Bool(false))]),
    ]))
}

/// Minimal upload payload for the raw-usage vertical slice. This follows the
/// wire's privacy and allTime-session rules, but it is not yet the complete
/// syncPayload reducer with size fitting, history reconciliation or delta ACKs.
pub fn build_upload_payload(summary: &Value) -> Result<Value, String> {
    let mut source = summary.as_object().cloned().unwrap_or_default();
    if let Some(all_time) = source.get("allTime").cloned() {
        source.insert(String::from("allTime"), without_key(&all_time, "sessions"));
    }
    for key in [
        "nativeSessions",
        "nativeProjects",
        "nativeRanges",
        "nativeRangeWindows",
        "nativeRangeDays",
        "dailySessionPeriods",
        "codexLocalSessionKeys",
        "sessionTitleSyncGeneration",
        "allTimeProjectsOmitted",
        "allTimeProjectsIncomplete",
        "sessionDetailsOmitted",
        "periodProjectsOmitted",
    ] {
        source.remove(key);
    }
    strip_session_text(Value::Object(source))
}

pub async fn post_usage(hub_url: &str, secret: &str, summary: &Value) -> Result<Value, String> {
    let payload = build_upload_payload(summary)?;
    let body = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
    let client = reqwest::Client::new();
    let mut request = client
        .post(format!("{}/api/ingest", hub_url.trim_end_matches('/')))
        .header("content-type", "application/json")
        .header("x-token-monitor-response", "minimal")
        .body(body);
    if !secret.is_empty() {
        request = request.header("authorization", format!("Bearer {secret}"));
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    let status = response.status();
    let text = response.text().await.map_err(|error| error.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "Hub responded {}: {}",
            status.as_u16(),
            text.chars().take(300).collect::<String>()
        ));
    }
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_payload_removes_all_time_sessions_and_local_fields() {
        let summary = serde_json::json!({
            "deviceId": "d",
            "nativeRanges": {"x": 1},
            "allTime": {"totalTokens": 2, "sessions": {"a": {"title": "secret"}}},
            "today": {"sessions": {"a": {"title": "secret", "totalTokens": 1}}}
        });
        let payload = build_upload_payload(&summary).unwrap();
        assert!(payload["allTime"].get("sessions").is_none());
        assert!(payload.get("nativeRanges").is_none());
        assert!(payload["today"]["sessions"]["a"].get("title").is_none());
    }
}
