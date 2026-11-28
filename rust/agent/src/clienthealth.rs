use serde_json::{Map, Value, json};

const CLIENT_HEALTH_VERSION: i64 = 1;
const MAX_DIAGNOSTICS_PER_CLIENT: usize = 4;
const ANTIGRAVITY_ACP_SOURCE_ID: &str = "t3-antigravity-acp";

fn clients_from_csv(clients_csv: &str) -> Vec<String> {
    clients_csv
        .split(',')
        .map(|client| client.trim().to_ascii_lowercase())
        .filter(|client| !client.is_empty())
        .collect()
}

fn check_list<'a>(source_checks: &'a Value, client: &str) -> Vec<&'a Value> {
    source_checks
        .get(client)
        .and_then(Value::as_array)
        .map(|checks| checks.iter().collect())
        .unwrap_or_default()
}

fn check_exists(check: &Value) -> bool {
    check.get("exists").and_then(Value::as_bool) == Some(true)
}

fn sync_status_for(client: &str) -> Option<Value> {
    if client != "cursor" && client != "antigravity" {
        return None;
    }
    // The Rust self-sync lifecycle is not wired yet. This is the same state the
    // original global throttle reports before its first completed attempt.
    Some(json!({
        "state": "idle",
        "lastAttemptAt": 0,
        "lastSuccessAt": 0,
        "failureCode": "",
        "failureStage": "",
        "detailCode": "",
        "exitCode": Value::Null
    }))
}

/// Port-shaped shell assembly of `deriveClientHealth` for the states the Rust
/// runtime can currently observe. Self-sync timestamps/failures remain absent
/// until the Cursor/Antigravity lifecycle is ported.
pub fn derive_client_health(
    clients_csv: &str,
    all_time_period: &Value,
    source_checks: &Value,
    last_activity_days: &Value,
    observed_at: &str,
) -> Result<Value, String> {
    let clients = clients_from_csv(clients_csv);
    if clients.is_empty() {
        return Ok(Value::Null);
    }
    let usage_clients = all_time_period
        .get("clients")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut result = Map::new();
    for client in clients {
        let checks = check_list(source_checks, &client);
        let detected = checks
            .iter()
            .filter(|check| check_exists(check))
            .copied()
            .collect::<Vec<_>>();
        let live_tokens = usage_clients
            .get(&client)
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let sync = sync_status_for(&client);
        let collection_state = sync
            .as_ref()
            .and_then(|value| value.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("direct");
        let source_state = if checks.is_empty() {
            "unknown"
        } else if detected.is_empty() {
            "missing"
        } else {
            "detected"
        };
        let mut entry = json!({
            "source": {
                "state": source_state,
                "detectedCount": detected.len(),
                "checkedCount": checks.len()
            },
            "collection": { "state": collection_state },
            "data": { "liveTokens": if live_tokens > 0.0 { live_tokens } else { 0.0 } }
        });
        if let Some(activity_day) = last_activity_days.get(&client).and_then(Value::as_str) {
            entry["data"]["lastActivityDay"] = Value::String(activity_day.to_string());
        }
        let overall = clienthealth_rs::port::derive_client_overall(entry.clone())?
            .as_str()
            .ok_or_else(|| String::from("deriveClientOverall did not return a string"))?
            .to_string();
        let has_acp_check = checks.iter().any(|check| {
            check.get("id").and_then(Value::as_str) == Some(ANTIGRAVITY_ACP_SOURCE_ID)
        });
        if (overall != "healthy" && detected.len() < checks.len()) || has_acp_check {
            entry["source"]["checks"] = Value::Array(
                checks
                    .iter()
                    .map(|check| {
                        json!({
                            "id": check.get("id").and_then(Value::as_str).unwrap_or_default(),
                            "exists": check_exists(check)
                        })
                    })
                    .collect(),
            );
        }
        if overall != "healthy" {
            let mut codes = Vec::new();
            if !checks.is_empty() && detected.is_empty() {
                codes.push("source-missing");
            }
            if !detected.is_empty() && live_tokens <= 0.0 {
                codes.push("no-usage-observed");
            }
            if !codes.is_empty() {
                entry["diagnostics"] = Value::Array(
                    codes
                        .into_iter()
                        .take(MAX_DIAGNOSTICS_PER_CLIENT)
                        .map(|code| json!({"code": code}))
                        .collect(),
                );
            }
        }
        entry["overall"] = Value::String(overall);
        result.insert(client, entry);
    }
    let mut health = json!({
        "version": CLIENT_HEALTH_VERSION,
        "clients": Value::Object(result)
    });
    if !observed_at.is_empty() {
        health["observedAt"] = Value::String(observed_at.to_string());
    }
    Ok(health)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_source_has_diagnostics_and_check_breakdown() {
        let health = derive_client_health(
            "claude",
            &json!({"clients":{}}),
            &json!({"claude":[{"id":"claude-projects","exists":false},{"id":"claude-transcripts","exists":false}]}),
            &json!({}),
            "2026-01-02T03:04:05.000Z",
        )
        .unwrap();
        assert_eq!(
            health.pointer("/clients/claude/overall"),
            Some(&json!("unavailable"))
        );
        assert_eq!(
            health.pointer("/clients/claude/diagnostics/0/code"),
            Some(&json!("source-missing"))
        );
        assert_eq!(
            health.pointer("/clients/claude/source/checkedCount"),
            Some(&json!(2))
        );
    }

    #[test]
    fn healthy_client_omits_sparse_detail() {
        let health = derive_client_health(
            "claude",
            &json!({"clients":{"claude":12}}),
            &json!({"claude":[{"id":"claude-projects","exists":true},{"id":"claude-transcripts","exists":false}]}),
            &json!({"claude":"2026-01-02"}),
            "2026-01-02T03:04:05.000Z",
        )
        .unwrap();
        assert_eq!(
            health.pointer("/clients/claude/overall"),
            Some(&json!("healthy"))
        );
        assert!(health.pointer("/clients/claude/source/checks").is_none());
        assert!(health.pointer("/clients/claude/diagnostics").is_none());
        assert_eq!(
            health.pointer("/clients/claude/data/lastActivityDay"),
            Some(&json!("2026-01-02"))
        );
    }
}
