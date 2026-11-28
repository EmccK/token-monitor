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

fn sync_status_for(client: &str, sync_statuses: &Value) -> Option<Value> {
    if client != "cursor" && client != "antigravity" {
        return None;
    }
    if let Some(status) = sync_statuses.get(client).filter(|value| value.is_object()) {
        return Some(status.clone());
    }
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

/// Port-shaped shell assembly of `deriveClientHealth`. Antigravity sync state is
/// live; Cursor remains idle until its account-aware lifecycle lane is ported.
pub fn derive_client_health(
    clients_csv: &str,
    all_time_period: &Value,
    source_checks: &Value,
    last_activity_days: &Value,
    sync_statuses: &Value,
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
        let sync = sync_status_for(&client, sync_statuses);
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
        if let Some(sync) = sync.as_ref() {
            for (field, wire) in [
                ("lastAttemptAt", "lastAttemptAt"),
                ("lastSuccessAt", "lastSuccessAt"),
            ] {
                if let Some(ms) = sync.get(field).and_then(Value::as_i64).filter(|ms| *ms > 0) {
                    entry["collection"][wire] = Value::String(crate::runtime::iso_from_ms(ms));
                }
            }
            if sync.get("state").and_then(Value::as_str) == Some("failed") {
                for (field, wire) in [
                    ("failureStage", "syncFailureStage"),
                    ("detailCode", "syncDetailCode"),
                ] {
                    if let Some(value) = sync
                        .get(field)
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                    {
                        entry["collection"][wire] = Value::String(value.to_string());
                    }
                }
                if let Some(exit) = sync.get("exitCode").filter(|value| !value.is_null()) {
                    entry["collection"]["syncExitCode"] = exit.clone();
                }
            }
        }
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
            if let Some(sync) = sync.as_ref() {
                if sync.get("detailCode").and_then(Value::as_str) == Some("sync-lock-present") {
                    codes.push("sync-lock-present");
                } else if let Some(code) = sync
                    .get("failureCode")
                    .and_then(Value::as_str)
                    .filter(|code| !code.is_empty())
                {
                    codes.push(code);
                }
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
            &json!({}),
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

    #[test]
    fn failed_self_sync_exposes_collection_failure_details() {
        let health = derive_client_health(
            "antigravity",
            &json!({"clients":{"antigravity":10}}),
            &json!({"antigravity":[{"id":"tokscale-antigravity-cache","exists":true}]}),
            &json!({}),
            &json!({"antigravity":{"state":"failed","lastAttemptAt":1767225276000i64,"lastSuccessAt":0,"failureCode":"sync-exit-error","failureStage":"process-exit","detailCode":"rpc-failed","exitCode":7}}),
            "2026-01-02T03:04:05.000Z",
        )
        .unwrap();
        assert_eq!(
            health.pointer("/clients/antigravity/collection/state"),
            Some(&json!("failed"))
        );
        assert_eq!(
            health.pointer("/clients/antigravity/collection/lastAttemptAt"),
            Some(&json!("2025-12-31T23:54:36.000Z"))
        );
        assert_eq!(
            health.pointer("/clients/antigravity/collection/syncFailureStage"),
            Some(&json!("process-exit"))
        );
        assert_eq!(
            health.pointer("/clients/antigravity/collection/syncDetailCode"),
            Some(&json!("rpc-failed"))
        );
        assert_eq!(
            health.pointer("/clients/antigravity/collection/syncExitCode"),
            Some(&json!(7))
        );
        assert_eq!(
            health.pointer("/clients/antigravity/diagnostics/0/code"),
            Some(&json!("sync-exit-error"))
        );
    }
}
