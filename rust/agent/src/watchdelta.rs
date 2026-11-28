use serde_json::{Map, Value};

pub const UNATTRIBUTED_USAGE_CLIENT: &str = "__unattributed";

pub fn normalize_clients(clients_csv: &str) -> Result<Vec<String>, String> {
    let normalized =
        clienttracking_rs::port::normalize_clients_csv(Value::String(clients_csv.to_string()))?;
    Ok(normalized
        .as_str()
        .unwrap_or_default()
        .split(',')
        .filter(|client| !client.is_empty())
        .map(str::to_string)
        .collect())
}

pub fn empty_period() -> Result<Value, String> {
    usage_rs::port::empty_period(None)
}

pub fn period_has_usage(period: &Value) -> bool {
    period
        .get("totalTokens")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        > 0.0
        || period.get("costUsd").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
        || period
            .get("sessions")
            .and_then(Value::as_object)
            .is_some_and(|sessions| !sessions.is_empty())
}

fn object_or_empty(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

pub fn complete_today_partitions(partitions: &Value, clients_csv: &str) -> Result<Value, String> {
    let mut completed = object_or_empty(partitions);
    for client in normalize_clients(clients_csv)? {
        completed.entry(client).or_insert(empty_period()?);
    }
    Ok(Value::Object(completed))
}

pub fn replace_today_partitions(
    current: &Value,
    fresh: &Value,
    target_clients: &[String],
) -> Result<Value, String> {
    let mut next = object_or_empty(current);
    for client in target_clients {
        next.insert(client.clone(), empty_period()?);
    }
    for (client, period) in object_or_empty(fresh) {
        next.insert(client, period);
    }
    Ok(Value::Object(next))
}

pub fn merge_today_partitions(partitions: &Value) -> Result<Value, String> {
    let periods = object_or_empty(partitions)
        .into_values()
        .collect::<Vec<_>>();
    usage_rs::port::merge_periods(Some(periods))
}

pub fn can_target_today_partitions(today_partitions: &Value, target_clients: &[String]) -> bool {
    if target_clients.is_empty() {
        return true;
    }
    let Some(partitions) = today_partitions.as_object() else {
        return false;
    };
    if partitions
        .get(UNATTRIBUTED_USAGE_CLIENT)
        .is_some_and(period_has_usage)
    {
        return false;
    }
    target_clients
        .iter()
        .all(|client| partitions.contains_key(client))
}

pub fn apply_period_delta(
    base: &Value,
    fresh_today: &Value,
    anchor_today: &Value,
) -> Result<Value, String> {
    usage_rs::port::apply_period_delta(Some(vec![
        base.clone(),
        fresh_today.clone(),
        anchor_today.clone(),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_partitions_adds_empty_tracked_clients() {
        let completed = complete_today_partitions(
            &serde_json::json!({"claude": {"totalTokens": 2, "costUsd": 0, "sessions": {}}}),
            "claude,codex",
        )
        .unwrap();
        assert_eq!(completed["claude"]["totalTokens"], 2);
        assert!(completed.get("codex").is_some());
        assert!(!period_has_usage(&completed["codex"]));
    }

    #[test]
    fn replace_partitions_clears_targets_before_overlaying_fresh() {
        let current = serde_json::json!({
            "claude": {"totalTokens": 2, "costUsd": 0, "sessions": {}},
            "codex": {"totalTokens": 3, "costUsd": 0, "sessions": {}}
        });
        let fresh = serde_json::json!({"claude": {"totalTokens": 5, "costUsd": 0, "sessions": {}}});
        let replaced =
            replace_today_partitions(&current, &fresh, &[String::from("claude")]).unwrap();
        assert_eq!(replaced["claude"]["totalTokens"], 5);
        assert_eq!(replaced["codex"]["totalTokens"], 3);
        let cleared =
            replace_today_partitions(&current, &serde_json::json!({}), &[String::from("claude")])
                .unwrap();
        assert!(!period_has_usage(&cleared["claude"]));
    }

    #[test]
    fn target_eligibility_rejects_unattributed_or_missing_partitions() {
        let partitions = serde_json::json!({
            "claude": {"totalTokens": 0, "costUsd": 0, "sessions": {}},
            "codex": {"totalTokens": 0, "costUsd": 0, "sessions": {}}
        });
        assert!(can_target_today_partitions(
            &partitions,
            &[String::from("claude")]
        ));
        assert!(!can_target_today_partitions(
            &partitions,
            &[String::from("zed")]
        ));
        let unattributed = serde_json::json!({
            "claude": {"totalTokens": 0, "costUsd": 0, "sessions": {}},
            UNATTRIBUTED_USAGE_CLIENT: {"totalTokens": 1, "costUsd": 0, "sessions": {}}
        });
        assert!(!can_target_today_partitions(
            &unattributed,
            &[String::from("claude")]
        ));
    }

    #[test]
    fn delta_updates_broader_period_exactly() {
        let anchor_today = serde_json::json!({
            "totalTokens": 10, "costUsd": 0, "sessions": {},
            "clients": {"claude": 10}, "models": {}, "modelCosts": {}, "providers": {}
        });
        let fresh_today = serde_json::json!({
            "totalTokens": 15, "costUsd": 0, "sessions": {},
            "clients": {"claude": 15}, "models": {}, "modelCosts": {}, "providers": {}
        });
        let base_month = serde_json::json!({
            "totalTokens": 100, "costUsd": 0, "sessions": {},
            "clients": {"claude": 100}, "models": {}, "modelCosts": {}, "providers": {}
        });
        let month = apply_period_delta(&base_month, &fresh_today, &anchor_today).unwrap();
        assert_eq!(month["totalTokens"], 105);
        assert_eq!(month["clients"]["claude"], 105);
    }
}
