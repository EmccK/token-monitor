use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

const ARCHIVE_VERSION: i64 = 1;
const CLIENT_IDENTITY_GENERATION: f64 = 2.0;

fn object() -> Map<String, Value> {
    Map::new()
}

fn prop<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| object.get(key))
}

/// JS `a ?? b` over object properties: the fallback is read when the first
/// key is absent or null, matching the `??` chains in the reference source.
fn prop_nullish<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for key in keys {
        if let Some(found) = prop(value, key)
            && !found.is_null()
        {
            return Some(found);
        }
    }
    None
}

/// JS `a || b || ...` over JSON values: falsy (absent/null/false/0/"") falls through.
fn js_falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Bool(flag)) => !flag,
        Some(Value::Number(number)) => number.as_f64().is_none_or(|n| n == 0.0),
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => false,
    }
}

fn prop_or_falsy<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for key in keys {
        let found = prop(value, key);
        if !js_falsy(found) {
            return found;
        }
    }
    None
}

fn number(value: f64) -> Value {
    if value.is_finite()
        && value.fract() == 0.0
        && value >= i64::MIN as f64
        && value <= i64::MAX as f64
    {
        return Value::from(value as i64);
    }
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

fn num(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .unwrap_or(0.0),
        Some(Value::String(text)) if !text.trim().is_empty() => {
            let cleaned = text.replace(['$', ','], "");
            let parsed = jssemantics::string_to_number(&cleaned);
            if parsed.is_finite() { parsed } else { 0.0 }
        }
        _ => 0.0,
    }
}

fn string_value(value: &Value) -> String {
    jssemantics::string_convert(value)
}

fn normalize_client(value: &Value) -> Option<String> {
    history_rs::port::normalize_tokscale_client_name(value.clone())
        .ok()?
        .as_str()
        .map(str::to_string)
}

fn normalize_model(value: &Value, client: &Value) -> String {
    history_rs::port::normalize_tokscale_model_name_for_client(value.clone(), client.clone())
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn model_input(value: &Value) -> Value {
    prop_or_falsy(value, &["modelId", "model", "model_id"])
        .cloned()
        .unwrap_or_else(|| Value::String(String::from("unknown")))
}

pub fn observation_key(value: &Value) -> String {
    let client = normalize_client(prop(value, "client").unwrap_or(&Value::Null))
        .unwrap_or_else(|| String::from("unknown"));
    let model = normalize_model(
        &model_input(value),
        prop(value, "client").unwrap_or(&Value::Null),
    );
    serde_json::to_string(&Value::Array(vec![
        Value::String(client),
        Value::String(model),
    ]))
    .unwrap_or_else(|_| String::from("[\"unknown\",\"unknown\"]"))
}

fn round_clamped(value: Option<&Value>) -> f64 {
    num(value).round().max(0.0)
}

fn normalize_observation(value: &Value) -> Option<Value> {
    if !value.is_object() {
        return None;
    }
    let client_value = prop(value, "client").cloned().unwrap_or(Value::Null);
    let client = normalize_client(&client_value).unwrap_or_else(|| String::from("unknown"));
    let model_id = normalize_model(&model_input(value), &Value::String(client.clone()));
    let tokens = round_clamped(prop(value, "tokens"));
    let cost = num(prop(value, "cost")).max(0.0);
    let messages = round_clamped(prop(value, "messages"));
    let reasoning_tokens = round_clamped(prop_nullish(
        value,
        &["reasoningTokens", "reasoning_tokens"],
    ));
    let raw_cache_read = round_clamped(prop_nullish(
        value,
        &["cacheReadTokens", "cache_read_tokens"],
    ));
    let raw_cache_write = round_clamped(prop_nullish(
        value,
        &["cacheWriteTokens", "cache_write_tokens"],
    ));
    let raw_output = round_clamped(prop_nullish(value, &["outputTokens", "output_tokens"]));
    let raw_component_tokens = raw_cache_read + raw_cache_write + raw_output;
    let components_fit = raw_component_tokens <= tokens;
    let cache_read = if components_fit { raw_cache_read } else { 0.0 };
    let cache_write = if components_fit { raw_cache_write } else { 0.0 };
    let output = if components_fit { raw_output } else { 0.0 };
    let component_tokens = cache_read + cache_write + output;
    let has_explicit_unclassified =
        prop(value, "unclassifiedTokens").is_some() || prop(value, "unclassified_tokens").is_some();
    let implicit_unclassified = if has_explicit_unclassified {
        num(prop_nullish(
            value,
            &["unclassifiedTokens", "unclassified_tokens"],
        ))
    } else if prop(value, "tokenComponentsAvailable") == Some(&Value::Bool(true)) && components_fit
    {
        0.0
    } else {
        tokens
    };
    let unclassified = implicit_unclassified
        .round()
        .max(0.0)
        .min((tokens - component_tokens).max(0.0));
    let components_available = components_fit
        && component_tokens + unclassified <= tokens
        && unclassified == 0.0
        && (tokens == 0.0 || prop(value, "tokenComponentsAvailable") == Some(&Value::Bool(true)));
    if tokens == 0.0 && cost == 0.0 && messages == 0.0 {
        return None;
    }
    let mut out = object();
    out.insert(String::from("client"), Value::String(client));
    out.insert(String::from("modelId"), Value::String(model_id));
    let provider = prop_or_falsy(value, &["providerId", "provider_id"])
        .map(string_value)
        .unwrap_or_default();
    if !provider.trim().is_empty() {
        out.insert(
            String::from("providerId"),
            Value::String(provider.trim().to_string()),
        );
    }
    out.insert(String::from("tokens"), number(tokens));
    out.insert(String::from("cost"), number(cost));
    out.insert(String::from("messages"), number(messages));
    if let Some(revision) = prop(value, "pricingRevision").and_then(Value::as_str) {
        out.insert(
            String::from("pricingRevision"),
            Value::String(revision.to_string()),
        );
    }
    if unclassified > 0.0 {
        out.insert(String::from("unclassifiedTokens"), number(unclassified));
    }
    if components_available {
        out.insert(String::from("tokenComponentsAvailable"), Value::Bool(true));
        if cache_read > 0.0 {
            out.insert(String::from("cacheReadTokens"), number(cache_read));
        }
        if cache_write > 0.0 {
            out.insert(String::from("cacheWriteTokens"), number(cache_write));
        }
        if output > 0.0 {
            out.insert(String::from("outputTokens"), number(output));
        }
    }
    if reasoning_tokens > 0.0 {
        out.insert(String::from("reasoningTokens"), number(reasoning_tokens));
    }
    Some(Value::Object(out))
}

fn add_observation(previous: Option<&Value>, candidate: &Value) -> Option<Value> {
    let Some(previous) = previous else {
        return Some(candidate.clone());
    };
    let mut merged = candidate.clone();
    if let Value::Object(object) = &mut merged {
        if prop(candidate, "providerId").is_none()
            && let Some(provider) = prop(previous, "providerId")
        {
            object.insert(String::from("providerId"), provider.clone());
        }
        object.insert(
            String::from("tokens"),
            number(num(prop(previous, "tokens")) + num(prop(candidate, "tokens"))),
        );
        object.insert(
            String::from("cost"),
            number(num(prop(previous, "cost")) + num(prop(candidate, "cost"))),
        );
        object.insert(
            String::from("messages"),
            number(num(prop(previous, "messages")) + num(prop(candidate, "messages"))),
        );
        object.insert(
            String::from("reasoningTokens"),
            number(
                num(prop(previous, "reasoningTokens")) + num(prop(candidate, "reasoningTokens")),
            ),
        );
        object.insert(
            String::from("tokenComponentsAvailable"),
            Value::Bool(
                prop(previous, "tokenComponentsAvailable") == Some(&Value::Bool(true))
                    && prop(candidate, "tokenComponentsAvailable") == Some(&Value::Bool(true)),
            ),
        );
        for key in [
            "cacheReadTokens",
            "cacheWriteTokens",
            "outputTokens",
            "unclassifiedTokens",
        ] {
            object.insert(
                String::from(key),
                number(num(prop(previous, key)) + num(prop(candidate, key))),
            );
        }
    }
    normalize_observation(&merged)
}

fn normalize_component_values(
    value: Option<&Value>,
    total_tokens: f64,
    exact: bool,
) -> Option<Map<String, Value>> {
    let cache_read = round_clamped(value.and_then(|value| prop(value, "cacheReadTokens")));
    let cache_write = round_clamped(value.and_then(|value| prop(value, "cacheWriteTokens")));
    let output = round_clamped(value.and_then(|value| prop(value, "outputTokens")));
    if cache_read + cache_write + output > total_tokens {
        return None;
    }
    let remainder = total_tokens - cache_read - cache_write - output;
    let explicit = value.and_then(|value| prop(value, "unclassifiedTokens"));
    let unclassified = num(explicit).round().max(0.0).min(remainder.max(0.0));
    let unclassified = if explicit.is_some() {
        unclassified
    } else if exact {
        0.0
    } else {
        remainder.max(0.0)
    };
    let mut out = object();
    if cache_read > 0.0 {
        out.insert(String::from("cacheReadTokens"), number(cache_read));
    }
    if cache_write > 0.0 {
        out.insert(String::from("cacheWriteTokens"), number(cache_write));
    }
    if output > 0.0 {
        out.insert(String::from("outputTokens"), number(output));
    }
    if unclassified > 0.0 {
        out.insert(String::from("unclassifiedTokens"), number(unclassified));
    }
    Some(out)
}

fn observation_token_maps(
    observations: &Map<String, Value>,
) -> (f64, Map<String, Value>, Map<String, Value>) {
    let mut per_client = object();
    let mut per_model = object();
    let mut total = 0.0;
    for observation in observations.values() {
        let tokens = round_clamped(prop(observation, "tokens"));
        total += tokens;
        let client = prop(observation, "client")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let model = prop(observation, "modelId")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        per_client.insert(
            client.to_string(),
            number(num(per_client.get(client)) + tokens),
        );
        per_model.insert(
            model.to_string(),
            number(num(per_model.get(model)) + tokens),
        );
    }
    (total, per_client, per_model)
}

fn fold_component_map_by_client(map: Option<&Value>) -> Option<Map<String, Value>> {
    let Value::Object(entries) = map? else {
        return None;
    };
    let mut folded = object();
    for (raw_client, components) in entries {
        let client = normalize_client(&Value::String(raw_client.clone()))
            .unwrap_or_else(|| raw_client.clone());
        if let Some(existing) = folded.get(&client).cloned() {
            let mut merged = object();
            for field in [
                "cacheReadTokens",
                "cacheWriteTokens",
                "outputTokens",
                "unclassifiedTokens",
            ] {
                merged.insert(
                    String::from(field),
                    number(num(prop(&existing, field)) + num(prop(components, field))),
                );
            }
            folded.insert(client, Value::Object(merged));
        } else {
            folded.insert(client, components.clone());
        }
    }
    Some(folded)
}

fn normalize_component_summary(
    value: Option<&Value>,
    observations: &Map<String, Value>,
) -> Option<Value> {
    let summary = value?;
    if !summary.is_object() {
        return None;
    }
    let exact = prop(summary, "tokenComponentsAvailable") == Some(&Value::Bool(true));
    let (total_tokens, per_client_tokens, per_model_tokens) = observation_token_maps(observations);
    let totals = normalize_component_values(Some(summary), total_tokens, exact)?;
    let normalize_map = |source: Option<&Value>,
                         tokens_by_key: &Map<String, Value>|
     -> Option<Map<String, Value>> {
        let mut result = object();
        for (key, tokens) in tokens_by_key {
            let token_count = num(Some(tokens));
            let normalized = normalize_component_values(
                source.and_then(|source| prop(source, key)),
                token_count,
                exact,
            )?;
            if !normalized.is_empty() {
                result.insert(key.clone(), Value::Object(normalized));
            }
        }
        Some(result)
    };
    let folded_clients = fold_component_map_by_client(prop(summary, "perClient"));
    let folded_clients_value = folded_clients.map(Value::Object);
    let per_client = normalize_map(folded_clients_value.as_ref(), &per_client_tokens)?;
    let per_model = normalize_map(prop(summary, "perModel"), &per_model_tokens)?;
    let client_values_available = per_client
        .values()
        .all(|entry| num(prop(entry, "unclassifiedTokens")) == 0.0);
    let model_values_available = per_model
        .values()
        .all(|entry| num(prop(entry, "unclassifiedTokens")) == 0.0);
    let mut out = object();
    out.insert(
        String::from("tokenComponentsAvailable"),
        Value::Bool(
            exact
                && num(totals.get("unclassifiedTokens")) == 0.0
                && client_values_available
                && model_values_available,
        ),
    );
    for (key, value) in totals {
        out.insert(key, value);
    }
    out.insert(String::from("perClient"), Value::Object(per_client));
    out.insert(String::from("perModel"), Value::Object(per_model));
    Some(Value::Object(out))
}

fn valid_day_key(date: &str) -> bool {
    let bytes = date.as_bytes();
    bytes.len() == 10
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4] == b'-'
        && bytes[5].is_ascii_digit()
        && bytes[6].is_ascii_digit()
        && bytes[7] == b'-'
        && bytes[8].is_ascii_digit()
        && bytes[9].is_ascii_digit()
}

fn day_key(value: Option<&Value>, fallback: &str) -> Option<String> {
    // `String(value?.date || fallbackDate).slice(0, 10)`: the fallback fires for
    // every falsy input, not just a missing key.
    let raw = if js_falsy(value) {
        fallback.to_string()
    } else {
        string_value(value.unwrap_or(&Value::Null))
    };
    let date = raw.get(..10).unwrap_or(raw.as_str()).to_string();
    valid_day_key(&date).then_some(date)
}

fn normalize_day(value: Option<&Value>, fallback_date: &str) -> Option<Value> {
    let date = day_key(value.and_then(|value| prop(value, "date")), fallback_date)?;
    let mut observations = object();
    let source_values: Vec<Value> = match value.and_then(|value| prop(value, "observations")) {
        Some(Value::Array(rows)) => rows.clone(),
        Some(Value::Object(rows)) => rows.values().cloned().collect(),
        _ => Vec::new(),
    };
    for raw in &source_values {
        let Some(observation) = normalize_observation(raw) else {
            continue;
        };
        let key = observation_key(&observation);
        let combined = add_observation(observations.get(&key), &observation);
        if let Some(combined) = combined {
            observations.insert(key, combined);
        }
    }
    if observations.is_empty() && num(value.and_then(|value| prop(value, "activeTimeMs"))) <= 0.0 {
        return None;
    }
    let normalized_summary_input = history_rs::port::normalize_tokscale_model_component_summary(
        value
            .and_then(|value| prop(value, "componentSummary"))
            .cloned()
            .unwrap_or(Value::Null),
        Value::Array(source_values),
    )
    .unwrap_or(Value::Null);
    let component_summary =
        normalize_component_summary(Some(&normalized_summary_input), &observations);
    let mut out = object();
    out.insert(String::from("date"), Value::String(date));
    out.insert(
        String::from("activeTimeMs"),
        number(
            num(value.and_then(|value| prop(value, "activeTimeMs")))
                .round()
                .max(0.0),
        ),
    );
    if let Some(generation) = value.and_then(|value| prop(value, "clientIdentityGeneration")) {
        out.insert(
            String::from("clientIdentityGeneration"),
            number(num(Some(generation))),
        );
    }
    out.insert(String::from("observations"), Value::Object(observations));
    if let Some(summary) = component_summary {
        out.insert(String::from("componentSummary"), summary);
    }
    Some(Value::Object(out))
}

pub fn normalize_daily_history_archive(value: &Value, include_calendars: bool) -> Value {
    // Key order mirrors the reference object construction: `version` and `days`
    // are literal keys, the rest are appended in assignment order.
    let mut normalized = object();
    normalized.insert(String::from("version"), Value::from(ARCHIVE_VERSION));
    let mut days = object();
    if let Some(Value::Object(source)) = prop(value, "days") {
        for (date, raw_day) in source {
            if let Some(day) = normalize_day(Some(raw_day), date)
                && let Some(day_date) = prop(&day, "date").and_then(Value::as_str)
            {
                days.insert(day_date.to_string(), day);
            }
        }
    }
    normalized.insert(String::from("days"), Value::Object(days));
    if let Some(revision) = prop(value, "pricingRevision").and_then(Value::as_str) {
        normalized.insert(
            String::from("pricingRevision"),
            Value::String(revision.to_string()),
        );
    }
    if include_calendars && let Some(active) = prop(value, "activeCalendar").and_then(Value::as_str)
    {
        normalized.insert(
            String::from("activeCalendar"),
            Value::String(active.to_string()),
        );
    }
    if include_calendars && let Some(selected) = prop(value, "selectedCalendars") {
        normalized.insert(String::from("selectedCalendars"), selected.clone());
    }
    let mut live_days = object();
    if let Some(Value::Object(source)) = prop(value, "liveDays") {
        for (date, raw_day) in source {
            if let Some(day) = normalize_day(Some(raw_day), date)
                && let Some(day_date) = prop(&day, "date").and_then(Value::as_str)
            {
                live_days.insert(day_date.to_string(), day);
            }
        }
    }
    if !live_days.is_empty() {
        normalized.insert(String::from("liveDays"), Value::Object(live_days));
    }
    if include_calendars && let Some(Value::Object(calendars)) = prop(value, "calendars") {
        let mut normalized_calendars = object();
        for (zone, scope) in calendars {
            let mut normalized_scope = normalize_daily_history_archive(scope, false)
                .as_object()
                .cloned()
                .unwrap_or_default();
            if let Some(since) = prop(scope, "since") {
                normalized_scope.insert(String::from("since"), since.clone());
            }
            normalized_calendars.insert(zone.clone(), Value::Object(normalized_scope));
        }
        normalized.insert(
            String::from("calendars"),
            Value::Object(normalized_calendars),
        );
    }
    Value::Object(normalized)
}

fn is_pre_split_day(day: &Value) -> bool {
    clientidentitysplits_rs::port::is_pre_split_entry(day.clone())
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

fn fold_client_for_date(client: Option<String>, date: &str, archive: &Value) -> Option<String> {
    let client = client?;
    let Some(day) = prop(archive, "days").and_then(|days| prop(days, date)) else {
        return Some(client);
    };
    if !is_pre_split_day(day) {
        return Some(client);
    }
    if client == "omp" {
        Some(String::from("pi"))
    } else {
        Some(client)
    }
}

fn sum_tokens_value(breakdown: Option<&Value>, client: &str) -> f64 {
    history_rs::port::sum_tokens(
        breakdown.cloned().unwrap_or(Value::Null),
        Some(Value::String(client.to_string())),
    )
    .ok()
    .and_then(|value| value.as_f64())
    .unwrap_or(0.0)
}

fn sum_output_tokens_value(breakdown: Option<&Value>, client: &str) -> f64 {
    history_rs::port::sum_output_tokens(
        breakdown.cloned().unwrap_or(Value::Null),
        Some(Value::String(client.to_string())),
    )
    .ok()
    .and_then(|value| value.as_f64())
    .unwrap_or(0.0)
}

fn graphs_array(graphs: &Value) -> Vec<Value> {
    match graphs {
        Value::Array(items) => items
            .iter()
            .filter(|graph| graph.is_object())
            .cloned()
            .collect(),
        graph if graph.is_object() => vec![graph.clone()],
        _ => Vec::new(),
    }
}

fn observations_from_graphs(graphs: &Value, archive: &Value) -> Map<String, Value> {
    // The reference Map iterates in first-appearance order; new archive days
    // inherit it, so insertion order is part of the written file.
    let mut days = Map::<String, Value>::new();
    for graph in graphs_array(graphs) {
        let Some(rows) = prop(&graph, "contributions").and_then(Value::as_array) else {
            continue;
        };
        for row in rows {
            let Some(date) = day_key(prop(row, "date"), "") else {
                continue;
            };
            if !days.contains_key(&date) {
                let mut day = object();
                day.insert(String::from("date"), Value::String(date.clone()));
                day.insert(String::from("activeTimeMs"), number(0.0));
                day.insert(String::from("observations"), Value::Object(object()));
                days.insert(date.clone(), Value::Object(day));
            }
            let day_value = days.get(&date).cloned().unwrap_or(Value::Null);
            let active = num(prop(&day_value, "activeTimeMs"))
                + round_clamped(prop_nullish(row, &["activeTimeMs", "active_time_ms"]));
            let mut observations = prop(&day_value, "observations")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(clients) = prop(row, "clients").and_then(Value::as_array) {
                for raw in clients {
                    let normalized_client =
                        normalize_client(prop(raw, "client").unwrap_or(&Value::Null));
                    let folded = fold_client_for_date(normalized_client, &date, archive)
                        .unwrap_or_else(|| String::from("unknown"));
                    let mut candidate_input = raw.clone();
                    if let Value::Object(object) = &mut candidate_input {
                        object.insert(String::from("client"), Value::String(folded.clone()));
                        object.insert(
                            String::from("tokens"),
                            number(sum_tokens_value(prop(raw, "tokens"), &folded)),
                        );
                        object.insert(
                            String::from("reasoningTokens"),
                            prop(raw, "tokens")
                                .and_then(|tokens| prop(tokens, "reasoning"))
                                .cloned()
                                .unwrap_or(Value::Null),
                        );
                        object.insert(
                            String::from("tokenComponentsAvailable"),
                            Value::Bool(
                                prop(raw, "tokenComponentsAvailable") != Some(&Value::Bool(false)),
                            ),
                        );
                        let raw_tokens = prop(raw, "tokens").cloned().unwrap_or(Value::Null);
                        object.insert(
                            String::from("cacheReadTokens"),
                            prop_nullish(&raw_tokens, &["cacheRead", "cache_read"])
                                .cloned()
                                .unwrap_or(Value::Null),
                        );
                        object.insert(
                            String::from("cacheWriteTokens"),
                            prop_nullish(&raw_tokens, &["cacheWrite", "cache_write"])
                                .cloned()
                                .unwrap_or(Value::Null),
                        );
                        object.insert(
                            String::from("outputTokens"),
                            number(sum_output_tokens_value(prop(raw, "tokens"), &folded)),
                        );
                    }
                    let Some(candidate) = normalize_observation(&candidate_input) else {
                        continue;
                    };
                    let key = observation_key(&candidate);
                    if let Some(combined) = add_observation(observations.get(&key), &candidate) {
                        observations.insert(key, combined);
                    }
                }
            }
            let mut day = object();
            day.insert(String::from("date"), Value::String(date.clone()));
            day.insert(String::from("activeTimeMs"), number(active));
            day.insert(String::from("observations"), Value::Object(observations));
            days.insert(date, Value::Object(day));
        }
    }
    days
}

pub fn should_replace_observation(previous: Option<&Value>, incoming: &Value) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    if prop(incoming, "tokens") != prop(previous, "tokens") {
        return num(prop(incoming, "tokens")) > num(prop(previous, "tokens"));
    }
    if prop(incoming, "messages") != prop(previous, "messages") {
        return num(prop(incoming, "messages")) > num(prop(previous, "messages"));
    }
    true
}

#[derive(Clone, Debug, Default)]
pub struct CaptureOptions {
    pub today_key: Option<String>,
    pub time_zone: Option<String>,
    pub pricing_revision: Option<String>,
    pub reprice: bool,
    pub live_days: Option<Value>,
}

fn day_map_keys(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_object)
        .map(|days| days.keys().cloned().collect())
        .unwrap_or_default()
}

pub fn merge_live_days_into_archive(existing_archive: &Value, live_days: Option<&Value>) -> Value {
    let mut archive = normalize_daily_history_archive(existing_archive, true);
    let live_input = normalize_daily_history_archive(
        &serde_json::json!({ "liveDays": live_days.cloned().unwrap_or_else(|| Value::Object(object())) }),
        true,
    );
    let Some(incoming) = prop(&live_input, "liveDays").and_then(Value::as_object) else {
        return archive;
    };
    for (date, live_day) in incoming {
        let previous = prop(&archive, "liveDays").and_then(|days| prop(days, date));
        if previous.is_none() || live_day_is_greater(live_day, previous.unwrap()) {
            let mut merged = prop(&archive, "liveDays")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            merged.insert(date.clone(), live_day.clone());
            archive[String::from("liveDays")] = Value::Object(merged);
        }
    }
    archive
}

fn capture_calendar<F>(existing_archive: &Value, options: &CaptureOptions, capture: F) -> Value
where
    F: FnOnce(&Value, &str, &Value) -> Value,
{
    let time_zone = options.time_zone.as_deref().unwrap_or("");
    let mut archive = normalize_daily_history_archive(existing_archive, true);
    let saved_scope = prop(&archive, "calendars")
        .and_then(|calendars| prop(calendars, time_zone))
        .cloned();
    let first_calendar = prop(&archive, "calendars")
        .and_then(Value::as_object)
        .is_none_or(Map::is_empty);
    let date = options.today_key.clone().unwrap_or_default();
    let mut scope = object();
    if first_calendar {
        if let Some(day) = prop(&archive, "days").and_then(|days| prop(days, &date)) {
            scope.insert(
                String::from("days"),
                serde_json::json!({ date.clone(): day.clone() }),
            );
        }
        if let Some(day) = prop(&archive, "liveDays").and_then(|days| prop(days, &date)) {
            scope.insert(
                String::from("liveDays"),
                serde_json::json!({ date.clone(): day.clone() }),
            );
        }
        if let Some(revision) = prop(&archive, "pricingRevision") {
            scope.insert(String::from("pricingRevision"), revision.clone());
        }
    }
    if let Some(Value::Object(saved)) = &saved_scope {
        for (key, value) in saved {
            scope.insert(key.clone(), value.clone());
        }
    }
    if !scope.contains_key("days") {
        scope.insert(String::from("days"), Value::Object(object()));
    }
    let active_same = prop(&archive, "activeCalendar").and_then(Value::as_str) == Some(time_zone);
    let since = if active_same {
        saved_scope
            .as_ref()
            .and_then(|scope| prop(scope, "since"))
            .and_then(Value::as_str)
            .unwrap_or(&date)
            .to_string()
    } else {
        date.clone()
    };
    scope.insert(String::from("since"), Value::String(since.clone()));
    archive[String::from("activeCalendar")] = Value::String(time_zone.to_string());
    let scope_value =
        merge_live_days_into_archive(&Value::Object(scope), options.live_days.as_ref());
    let next = capture(&scope_value, &since, &archive);
    let mut next_object = next.as_object().cloned().unwrap_or_default();
    next_object.insert(String::from("since"), Value::String(since.clone()));
    let mut calendars = prop(&archive, "calendars")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    calendars.insert(time_zone.to_string(), Value::Object(next_object.clone()));
    archive[String::from("calendars")] = Value::Object(calendars);
    let mut selected = prop(&archive, "selectedCalendars")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // `new Set([...days, ...liveDays])` iterates in first-appearance order:
    // day keys first, then live-only dates.
    let mut dates = Vec::<String>::new();
    let mut seen = HashSet::new();
    for date in day_map_keys(next_object.get("days"))
        .into_iter()
        .chain(day_map_keys(next_object.get("liveDays")))
    {
        if seen.insert(date.clone()) {
            dates.push(date);
        }
    }
    for date in dates {
        if date >= since || !selected.contains_key(&date) {
            selected.insert(date, Value::String(time_zone.to_string()));
        }
    }
    archive[String::from("selectedCalendars")] = Value::Object(selected);
    archive
}

fn with_reconciled_graph_costs(
    day: &Value,
    graph_day: &Value,
    live_day: &Value,
    reprice: bool,
    pricing_revision: Option<&str>,
) -> Value {
    let mut changed = false;
    let mut observations = object();
    let empty = object();
    let day_observations = prop(day, "observations")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    for (key, observation) in day_observations {
        let graph_observation = prop(graph_day, "observations").and_then(|rows| prop(rows, key));
        let live_observation = prop(live_day, "observations").and_then(|rows| prop(rows, key));
        let revision_changed = pricing_revision.is_some_and(|revision| {
            live_observation
                .and_then(|observation| prop(observation, "pricingRevision"))
                .and_then(Value::as_str)
                != Some(revision)
        });
        let use_graph_price = reprice || revision_changed;
        let is_cursor = normalize_client(prop(observation, "client").unwrap_or(&Value::Null))
            .as_deref()
            == Some("cursor");
        if (!use_graph_price && pricing_revision.is_none() && !is_cursor)
            || graph_observation.is_none()
            || live_observation.is_none()
            || num(graph_observation.and_then(|value| prop(value, "tokens")))
                != num(live_observation.and_then(|value| prop(value, "tokens")))
        {
            observations.insert(key.clone(), observation.clone());
            continue;
        }
        let graph_observation = graph_observation.expect("checked above");
        let live_observation = live_observation.expect("checked above");
        // The reference copies the raw cost value, not a num()-coerced one.
        let cost = if use_graph_price || (is_cursor && num(prop(graph_observation, "cost")) > 0.0) {
            prop(graph_observation, "cost")
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            prop(live_observation, "cost")
                .cloned()
                .unwrap_or(Value::Null)
        };
        let revision_matches = pricing_revision.is_none_or(|revision| {
            prop(observation, "pricingRevision").and_then(Value::as_str) == Some(revision)
        });
        if num(Some(&cost)) == num(prop(observation, "cost")) && revision_matches {
            observations.insert(key.clone(), observation.clone());
            continue;
        }
        changed = true;
        let mut updated = observation.as_object().cloned().unwrap_or_default();
        updated.insert(String::from("cost"), cost);
        if let Some(revision) = pricing_revision {
            updated.insert(
                String::from("pricingRevision"),
                Value::String(revision.to_string()),
            );
        }
        observations.insert(key.clone(), Value::Object(updated));
    }
    if !changed {
        return day.clone();
    }
    let mut out = day.as_object().cloned().unwrap_or_default();
    out.insert(String::from("observations"), Value::Object(observations));
    Value::Object(out)
}

pub fn capture_daily_history_archive(
    existing_archive: &Value,
    graphs: &Value,
    options: &CaptureOptions,
) -> Value {
    if options.time_zone.is_some() {
        return capture_calendar(existing_archive, options, |scope, since, archive| {
            let mut retained_dates = HashSet::new();
            for date in day_map_keys(prop(archive, "days")) {
                retained_dates.insert(date);
            }
            for date in day_map_keys(prop(archive, "liveDays")) {
                retained_dates.insert(date);
            }
            if let Some(calendars) = prop(archive, "calendars").and_then(Value::as_object) {
                for calendar in calendars.values() {
                    for date in day_map_keys(prop(calendar, "days")) {
                        retained_dates.insert(date);
                    }
                    for date in day_map_keys(prop(calendar, "liveDays")) {
                        retained_dates.insert(date);
                    }
                }
            }
            let incoming_graphs = graphs_array(graphs)
                .into_iter()
                .map(|graph| {
                    let mut graph_object = graph.as_object().cloned().unwrap_or_default();
                    let rows = prop(&graph, "contributions")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|row| {
                            let date = prop(row, "date").and_then(Value::as_str).unwrap_or("");
                            date >= since
                                || prop(scope, "days")
                                    .and_then(|days| prop(days, date))
                                    .is_some()
                                || prop(scope, "liveDays")
                                    .and_then(|days| prop(days, date))
                                    .is_some()
                                || !retained_dates.contains(date)
                        })
                        .collect::<Vec<_>>();
                    graph_object.insert(String::from("contributions"), Value::Array(rows));
                    Value::Object(graph_object)
                })
                .collect::<Vec<_>>();
            let mut plain = options.clone();
            plain.time_zone = None;
            capture_daily_history_archive(scope, &Value::Array(incoming_graphs), &plain)
        });
    }
    let mut archive = normalize_daily_history_archive(existing_archive, true);
    let reprice = options.reprice;
    if let Some(revision) = options.pricing_revision.as_deref() {
        let previous_revision = prop(&archive, "pricingRevision")
            .and_then(Value::as_str)
            .unwrap_or("legacy")
            .to_string();
        if let Some(live_days) = prop(&archive, "liveDays")
            .and_then(Value::as_object)
            .cloned()
        {
            let mut stamped_days = object();
            for (date, live_day) in live_days {
                let mut day_object = live_day.as_object().cloned().unwrap_or_default();
                let mut stamped = object();
                if let Some(observations) =
                    prop(&live_day, "observations").and_then(Value::as_object)
                {
                    for (key, observation) in observations {
                        let mut item = observation.as_object().cloned().unwrap_or_default();
                        if !item.contains_key("pricingRevision") {
                            item.insert(
                                String::from("pricingRevision"),
                                Value::String(previous_revision.clone()),
                            );
                        }
                        stamped.insert(key.clone(), Value::Object(item));
                    }
                }
                day_object.insert(String::from("observations"), Value::Object(stamped));
                stamped_days.insert(date, Value::Object(day_object));
            }
            archive[String::from("liveDays")] = Value::Object(stamped_days);
        }
        let _ = revision;
    }
    let today_key = options.today_key.clone().unwrap_or_default();
    let today_key = today_key.get(..10).unwrap_or(&today_key).to_string();
    let has_today_key = valid_day_key(&today_key);
    let incoming_days = observations_from_graphs(graphs, &archive);
    if !incoming_days.is_empty()
        && let Some(revision) = options.pricing_revision.as_deref()
    {
        archive[String::from("pricingRevision")] = Value::String(revision.to_string());
    }
    for (date, incoming) in incoming_days {
        if has_today_key && date > today_key {
            continue;
        }
        let existing = prop(&archive, "days")
            .and_then(|days| prop(days, &date))
            .cloned();
        let previous = existing.clone().unwrap_or_else(
            || serde_json::json!({"date": date, "activeTimeMs": 0, "observations": {}}),
        );
        let legacy = existing.as_ref().is_some_and(is_pre_split_day);
        let mut next = object();
        next.insert(String::from("date"), Value::String(date.clone()));
        next.insert(
            String::from("activeTimeMs"),
            number(num(prop(&previous, "activeTimeMs")).max(num(prop(&incoming, "activeTimeMs")))),
        );
        if !legacy {
            next.insert(
                String::from("clientIdentityGeneration"),
                number(CLIENT_IDENTITY_GENERATION),
            );
        }
        let mut next_observations = prop(&previous, "observations")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(incoming_observations) =
            prop(&incoming, "observations").and_then(Value::as_object)
        {
            for (key, observation) in incoming_observations {
                if should_replace_observation(
                    prop(&previous, "observations").and_then(|rows| prop(rows, key)),
                    observation,
                ) {
                    next_observations.insert(key.clone(), observation.clone());
                }
            }
        }
        next.insert(
            String::from("observations"),
            Value::Object(next_observations),
        );
        if let Some(normalized) = normalize_day(Some(&Value::Object(next)), &date) {
            archive["days"][&date] = normalized;
        }
        if let Some(live_day) = prop(&archive, "liveDays")
            .and_then(|days| prop(days, &date))
            .cloned()
            && (reprice || options.pricing_revision.is_some())
        {
            let reconciled = with_reconciled_graph_costs(
                &live_day,
                &incoming,
                &live_day,
                reprice,
                options.pricing_revision.as_deref(),
            );
            archive["liveDays"][&date] = reconciled;
        }
    }
    if has_today_key && let Some(days) = prop(&archive, "days").and_then(Value::as_object).cloned()
    {
        let mut retained = object();
        for (date, day) in days {
            if date <= today_key {
                retained.insert(date, day);
            }
        }
        archive[String::from("days")] = Value::Object(retained);
    }
    archive
}

fn day_tokens(day: &Value) -> f64 {
    prop(day, "observations")
        .and_then(Value::as_object)
        .map(|rows| {
            rows.values()
                .map(|observation| num(prop(observation, "tokens")))
                .fold(0.0, |total, tokens| total + tokens)
        })
        .unwrap_or(0.0)
}

fn day_cost(day: &Value) -> f64 {
    prop(day, "observations")
        .and_then(Value::as_object)
        .map(|rows| {
            rows.values()
                .map(|observation| num(prop(observation, "cost")))
                .fold(0.0, |total, cost| total + cost)
        })
        .unwrap_or(0.0)
}

fn day_component_quality(day: &Value) -> i32 {
    if prop(day, "componentSummary").and_then(|summary| prop(summary, "tokenComponentsAvailable"))
        == Some(&Value::Bool(true))
    {
        return 2;
    }
    if prop(day, "componentSummary").is_some() {
        return 1;
    }
    let empty = object();
    let rows = prop(day, "observations")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let usage = rows
        .values()
        .filter(|observation| num(prop(observation, "tokens")) > 0.0)
        .collect::<Vec<_>>();
    if usage.is_empty()
        || usage.iter().all(|observation| {
            prop(observation, "tokenComponentsAvailable") == Some(&Value::Bool(true))
        })
    {
        return 2;
    }
    if usage.iter().any(|observation| {
        num(prop(observation, "cacheReadTokens")) > 0.0
            || num(prop(observation, "cacheWriteTokens")) > 0.0
            || num(prop(observation, "outputTokens")) > 0.0
    }) {
        1
    } else {
        0
    }
}

pub fn live_day_is_greater(incoming: &Value, previous: &Value) -> bool {
    let incoming_tokens = day_tokens(incoming);
    let previous_tokens = day_tokens(previous);
    if incoming_tokens != previous_tokens {
        return incoming_tokens > previous_tokens;
    }
    let quality_difference = day_component_quality(incoming) - day_component_quality(previous);
    if quality_difference != 0 {
        return quality_difference > 0;
    }
    day_cost(incoming) != day_cost(previous)
}

fn max_reasoning_value(incoming: &Value, previous: &Value) -> Option<Value> {
    let value = num(prop(incoming, "reasoningTokens")).max(num(prop(previous, "reasoningTokens")));
    (value > 0.0).then(|| number(value))
}

fn merge_live_day_metadata(live_day: &Value, previous_day: &Value) -> Value {
    let mut observations = object();
    let empty = object();
    let live_rows = prop(live_day, "observations")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    for (key, observation) in live_rows {
        let Some(previous) = prop(previous_day, "observations").and_then(|rows| rows.get(key))
        else {
            observations.insert(key.clone(), observation.clone());
            continue;
        };
        let mut next = observation.as_object().cloned().unwrap_or_default();
        next.insert(
            String::from("messages"),
            number(num(prop(observation, "messages")).max(num(prop(previous, "messages")))),
        );
        if prop(live_day, "componentSummary").is_some() {
            if let Some(reasoning) = max_reasoning_value(observation, previous) {
                next.insert(String::from("reasoningTokens"), reasoning);
            }
            observations.insert(key.clone(), Value::Object(next));
            continue;
        }
        let incoming_tokens = num(prop(observation, "tokens"));
        let previous_tokens = num(prop(previous, "tokens"));
        let can_retain_previous_components = incoming_tokens >= previous_tokens;
        let previous_unclassified = previous_tokens.min(num(prop(previous, "unclassifiedTokens")));
        let unclassified_tokens = if can_retain_previous_components {
            previous_unclassified + (incoming_tokens - previous_tokens)
        } else {
            incoming_tokens
        };
        if can_retain_previous_components && previous_tokens - previous_unclassified > 0.0 {
            for field in ["cacheReadTokens", "cacheWriteTokens", "outputTokens"] {
                next.insert(String::from(field), number(num(prop(previous, field))));
            }
        }
        next.insert(
            String::from("unclassifiedTokens"),
            number(unclassified_tokens),
        );
        next.insert(
            String::from("tokenComponentsAvailable"),
            Value::Bool(unclassified_tokens == 0.0),
        );
        if let Some(reasoning) = max_reasoning_value(observation, previous) {
            next.insert(String::from("reasoningTokens"), reasoning);
        }
        observations.insert(key.clone(), Value::Object(next));
    }
    let mut merged = live_day.as_object().cloned().unwrap_or_default();
    merged.insert(
        String::from("activeTimeMs"),
        number(num(prop(live_day, "activeTimeMs")).max(num(prop(previous_day, "activeTimeMs")))),
    );
    merged.insert(String::from("observations"), Value::Object(observations));
    Value::Object(merged)
}

fn period_add_observation(
    observations: &mut Map<String, Value>,
    observation_order: &mut Vec<String>,
    client: &str,
    model_id: &str,
    tokens: f64,
    cost: f64,
) {
    let raw = serde_json::json!({
        "client": client,
        "modelId": model_id,
        "tokens": tokens.max(0.0).round(),
        "cost": cost.max(0.0),
        "messages": 0
    });
    let key = observation_key(&raw);
    if let Some(previous) = observations.get(&key).cloned() {
        let mut next = previous.as_object().cloned().unwrap_or_default();
        next.insert(
            String::from("tokens"),
            number(num(prop(&previous, "tokens")) + num(prop(&raw, "tokens"))),
        );
        next.insert(
            String::from("cost"),
            number(num(prop(&previous, "cost")) + num(prop(&raw, "cost"))),
        );
        observations.insert(key, Value::Object(next));
    } else {
        observation_order.push(key.clone());
        observations.insert(key, raw);
    }
}

fn period_live_day(period: &Value, date: &str) -> Option<Value> {
    if !valid_day_key(date) || !period.is_object() {
        return None;
    }
    let client_models = prop(period, "clientModels").and_then(Value::as_object);
    let client_model_costs = prop(period, "clientModelCosts").and_then(Value::as_object);
    let clients = prop(period, "clients").and_then(Value::as_object);
    let client_costs = prop(period, "clientCosts").and_then(Value::as_object);
    let mut client_ids = Vec::<String>::new();
    let mut seen = HashSet::<String>::new();
    for source in [client_models, clients, client_costs].into_iter().flatten() {
        for client in source.keys() {
            if seen.insert(client.clone()) {
                client_ids.push(client.clone());
            }
        }
    }
    let mut observation_order = Vec::<String>::new();
    let mut observations = object();
    for client in &client_ids {
        let models = client_models
            .and_then(|rows| rows.get(client))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut modeled_tokens = 0.0;
        let mut modeled_cost = 0.0;
        for (model_id, value) in &models {
            let model_tokens = num(Some(value)).max(0.0).round();
            let model_cost = num(client_model_costs
                .and_then(|rows| rows.get(client))
                .and_then(|costs| prop(costs, model_id)))
            .max(0.0);
            period_add_observation(
                &mut observations,
                &mut observation_order,
                client,
                model_id,
                model_tokens,
                model_cost,
            );
            modeled_tokens += model_tokens;
            modeled_cost += model_cost;
        }
        let client_tokens = num(clients.and_then(|rows| rows.get(client)))
            .max(0.0)
            .round();
        let client_cost = num(client_costs.and_then(|rows| rows.get(client))).max(0.0);
        let remainder_tokens = (client_tokens - modeled_tokens).max(0.0);
        let remainder_cost = (client_cost - modeled_cost).max(0.0);
        if models.is_empty() || remainder_tokens > 0.0 || remainder_cost > 0.0 {
            period_add_observation(
                &mut observations,
                &mut observation_order,
                client,
                "unknown",
                remainder_tokens,
                remainder_cost,
            );
        }
    }
    let total_tokens = num(prop(period, "totalTokens")).max(0.0).round();
    let total_cost = num(prop(period, "costUsd")).max(0.0);
    let observed_tokens = observations
        .values()
        .map(|observation| num(prop(observation, "tokens")))
        .fold(0.0, |total, tokens| total + tokens);
    let observed_cost = observations
        .values()
        .map(|observation| num(prop(observation, "cost")))
        .fold(0.0, |total, cost| total + cost);
    if total_tokens > observed_tokens || total_cost > observed_cost {
        period_add_observation(
            &mut observations,
            &mut observation_order,
            "unknown",
            "unknown",
            (total_tokens - observed_tokens).max(0.0),
            (total_cost - observed_cost).max(0.0),
        );
    }
    let has_known_components = num(prop(period, "cacheReadTokens"))
        + num(prop(period, "cacheWriteTokens"))
        + num(prop(period, "outputTokens"))
        > 0.0;
    let components_enabled = prop(period, "capabilities")
        .and_then(|value| prop(value, "tokenComponents"))
        == Some(&Value::Bool(true));
    let component_summary = if total_tokens > 0.0 && (components_enabled || has_known_components) {
        let mut per_client = object();
        for client in &client_ids {
            per_client.insert(client.clone(), serde_json::json!({
                "cacheReadTokens": num(prop(period, "clientCacheReads").and_then(|rows| prop(rows, client))),
                "cacheWriteTokens": num(prop(period, "clientCacheWrites").and_then(|rows| prop(rows, client))),
                "outputTokens": num(prop(period, "clientOutputs").and_then(|rows| prop(rows, client))),
                "unclassifiedTokens": num(prop(period, "clientUnclassifiedTokens").and_then(|rows| prop(rows, client)))
            }));
        }
        let mut per_model = object();
        if let Some(models) = prop(period, "models").and_then(Value::as_object) {
            for model in models.keys() {
                per_model.insert(model.clone(), serde_json::json!({
                    "cacheReadTokens": num(prop(period, "modelCacheReads").and_then(|rows| prop(rows, model))),
                    "cacheWriteTokens": num(prop(period, "modelCacheWrites").and_then(|rows| prop(rows, model))),
                    "outputTokens": num(prop(period, "modelOutputs").and_then(|rows| prop(rows, model))),
                    "unclassifiedTokens": num(prop(period, "modelUnclassifiedTokens").and_then(|rows| prop(rows, model)))
                }));
            }
        }
        Some(serde_json::json!({
            "tokenComponentsAvailable": components_enabled,
            "cacheReadTokens": num(prop(period, "cacheReadTokens")),
            "cacheWriteTokens": num(prop(period, "cacheWriteTokens")),
            "outputTokens": num(prop(period, "outputTokens")),
            "unclassifiedTokens": num(prop(period, "unclassifiedTokens")),
            "perClient": per_client,
            "perModel": per_model
        }))
    } else {
        None
    };
    let mut raw = object();
    raw.insert(String::from("date"), Value::String(date.to_string()));
    raw.insert(String::from("activeTimeMs"), number(0.0));
    raw.insert(
        String::from("observations"),
        Value::Array(
            observation_order
                .iter()
                .filter_map(|key| observations.get(key).cloned())
                .collect(),
        ),
    );
    if let Some(summary) = component_summary {
        raw.insert(String::from("componentSummary"), summary);
    }
    let day = normalize_day(Some(&Value::Object(raw)), date)?;
    if prop(&day, "observations")
        .and_then(Value::as_object)
        .is_some_and(|rows| !rows.is_empty())
    {
        Some(day)
    } else {
        None
    }
}

fn capture_live_day(
    previous: Option<&Value>,
    period: &Value,
    options: &CaptureOptions,
) -> Option<Value> {
    let date = options
        .today_key
        .as_deref()
        .and_then(|value| value.get(..10))
        .unwrap_or_default();
    let incoming = period_live_day(period, date);
    let Some(mut incoming) = incoming else {
        return previous.cloned();
    };
    if let Some(revision) = options.pricing_revision.as_deref()
        && let Some(rows) = prop(&incoming, "observations")
            .and_then(Value::as_object)
            .cloned()
    {
        let mut stamped = object();
        for (key, observation) in rows {
            let mut item = observation.as_object().cloned().unwrap_or_default();
            item.insert(
                String::from("pricingRevision"),
                Value::String(revision.to_string()),
            );
            stamped.insert(key, Value::Object(item));
        }
        incoming["observations"] = Value::Object(stamped);
    }
    let Some(previous) = previous else {
        return Some(incoming);
    };
    let equal_usage = day_tokens(&incoming) == day_tokens(previous);
    let revision_changed = equal_usage
        && options.pricing_revision.is_some()
        && prop(previous, "observations")
            .and_then(Value::as_object)
            .is_some_and(|rows| {
                rows.values().any(|observation| {
                    prop(observation, "pricingRevision").and_then(Value::as_str)
                        != options.pricing_revision.as_deref()
                })
            });
    let attribution_changed = equal_usage && {
        let empty = object();
        let incoming_rows = prop(&incoming, "observations")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let previous_rows = prop(previous, "observations")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        incoming_rows.len() != previous_rows.len()
            || incoming_rows.iter().any(|(key, observation)| {
                prop(observation, "tokens")
                    != previous_rows
                        .get(key)
                        .and_then(|previous| prop(previous, "tokens"))
            })
    };
    if !live_day_is_greater(&incoming, previous) && !revision_changed && !attribution_changed {
        return Some(previous.clone());
    }
    let mut selected = incoming;
    if equal_usage && day_component_quality(&selected) < day_component_quality(previous) {
        selected = merge_live_day_metadata(&selected, previous);
        if !attribution_changed && prop(previous, "componentSummary").is_some() {
            selected["componentSummary"] = prop(previous, "componentSummary")
                .cloned()
                .unwrap_or(Value::Null);
        }
    }
    Some(selected)
}

fn today_slice(options: &CaptureOptions) -> String {
    let raw = options.today_key.as_deref().unwrap_or_default();
    raw.get(..10).unwrap_or(raw).to_string()
}

/// The pure liveDays-map half of the live capture. Write-disabled ticks merge
/// into the in-memory maximum only; the archive itself is neither read nor
/// re-normalized on that path.
fn capture_live_days(live_days: Option<&Value>, period: &Value, options: &CaptureOptions) -> Value {
    let date = today_slice(options);
    let mut next = live_days
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if valid_day_key(&date) {
        let keys = next.keys().cloned().collect::<Vec<_>>();
        for live_date in keys {
            if live_date.as_str() > date.as_str() {
                next.shift_remove(&live_date);
            }
        }
    }
    let selected = capture_live_day(next.get(&date), period, options);
    if let Some(selected) = selected {
        next.insert(date, selected);
    }
    Value::Object(next)
}

pub fn capture_live_daily_history(
    existing_archive: &Value,
    period: &Value,
    options: &CaptureOptions,
) -> Value {
    if options.time_zone.is_some() {
        return capture_calendar(existing_archive, options, |scope, _since, _archive| {
            let mut plain = options.clone();
            plain.time_zone = None;
            capture_live_daily_history(scope, period, &plain)
        });
    }
    let mut archive = normalize_daily_history_archive(existing_archive, true);
    let date = options
        .today_key
        .as_deref()
        .and_then(|value| value.get(..10))
        .unwrap_or_default();
    if valid_day_key(date)
        && let Some(days) = prop(&archive, "liveDays")
            .and_then(Value::as_object)
            .cloned()
    {
        let mut retained = object();
        for (live_date, day) in days {
            if live_date.as_str() <= date {
                retained.insert(live_date, day);
            }
        }
        archive[String::from("liveDays")] = Value::Object(retained);
    }
    let previous = prop(&archive, "liveDays")
        .and_then(|days| prop(days, date))
        .cloned();
    let selected = capture_live_day(previous.as_ref(), period, options);
    if let Some(selected) = selected
        && previous.as_ref() != Some(&selected)
    {
        let mut days = prop(&archive, "liveDays")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        days.insert(date.to_string(), selected);
        archive[String::from("liveDays")] = Value::Object(days);
    }
    archive
}

fn graph_time_metrics(graphs: &Value, active_time_ms: f64) -> Option<Value> {
    let graph_values = graphs_array(graphs);
    let source = graph_values
        .iter()
        .find_map(|graph| prop(graph, "timeMetrics").or_else(|| prop(graph, "time_metrics")))
        .filter(|value| value.is_object())?;
    let mut out = source.as_object().cloned().unwrap_or_default();
    let total =
        num(prop(source, "totalActiveTimeMs").or_else(|| prop(source, "total_active_time_ms")));
    out.insert(
        String::from("totalActiveTimeMs"),
        number(total.max(active_time_ms)),
    );
    Some(Value::Object(out))
}

fn graph_contribution(day: &Value) -> Value {
    let mut observations = prop(day, "observations")
        .and_then(Value::as_object)
        .map(|rows| rows.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    observations.sort_by(|left, right| {
        jssemantics::utf16_cmp(&observation_key(left), &observation_key(right))
    });
    let clients = observations
        .iter()
        .map(|observation| {
            let total = num(prop(observation, "tokens"));
            let output = num(prop(observation, "outputTokens"));
            let cache_read = num(prop(observation, "cacheReadTokens"));
            let cache_write = num(prop(observation, "cacheWriteTokens"));
            let mut row = object();
            row.insert(
                String::from("client"),
                prop(observation, "client").cloned().unwrap_or(Value::Null),
            );
            row.insert(
                String::from("modelId"),
                prop(observation, "modelId").cloned().unwrap_or(Value::Null),
            );
            if let Some(provider) = prop(observation, "providerId") {
                row.insert(String::from("providerId"), provider.clone());
            }
            row.insert(
                String::from("tokens"),
                serde_json::json!({
                    "input": (total - output - cache_read - cache_write).max(0.0),
                    "output": output,
                    "cacheRead": cache_read,
                    "cacheWrite": cache_write,
                    "reasoning": 0
                }),
            );
            row.insert(
                String::from("tokenComponentsAvailable"),
                Value::Bool(
                    prop(observation, "tokenComponentsAvailable") == Some(&Value::Bool(true)),
                ),
            );
            if num(prop(observation, "unclassifiedTokens")) > 0.0 {
                row.insert(
                    String::from("unclassifiedTokens"),
                    prop(observation, "unclassifiedTokens")
                        .cloned()
                        .unwrap_or(Value::Null),
                );
            }
            row.insert(
                String::from("cost"),
                prop(observation, "cost").cloned().unwrap_or(Value::Null),
            );
            row.insert(
                String::from("messages"),
                prop(observation, "messages")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            Value::Object(row)
        })
        .collect::<Vec<_>>();
    let mut out = object();
    out.insert(
        String::from("date"),
        prop(day, "date").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        String::from("activeTimeMs"),
        prop(day, "activeTimeMs").cloned().unwrap_or(Value::Null),
    );
    if let Some(summary) = prop(day, "componentSummary") {
        out.insert(String::from("tokenComponentSummary"), summary.clone());
    }
    out.insert(String::from("clients"), Value::Array(clients));
    Value::Object(out)
}

pub fn graph_from_daily_history_archive(
    graphs: &Value,
    archive_input: &Value,
    options: &CaptureOptions,
) -> Value {
    if let Some(time_zone) = options.time_zone.as_deref() {
        let normalized = normalize_daily_history_archive(archive_input, true);
        let scope = prop(&normalized, "calendars")
            .and_then(|calendars| prop(calendars, time_zone))
            .cloned()
            .unwrap_or_else(|| Value::Object(object()));
        let since = prop(&scope, "since")
            .and_then(Value::as_str)
            .unwrap_or(options.today_key.as_deref().unwrap_or(""));
        let mut plain_options = options.clone();
        plain_options.time_zone = None;
        let visible = graph_from_daily_history_archive(graphs, &scope, &plain_options);
        let mut days = BTreeMap::<String, Value>::new();
        if let Some(rows) = prop(&visible, "contributions").and_then(Value::as_array) {
            for row in rows {
                if let Some(date) = prop(row, "date").and_then(Value::as_str) {
                    days.insert(date.to_string(), row.clone());
                }
            }
        }
        let legacy_rows =
            graph_from_daily_history_archive(&Value::Null, &normalized, &plain_options);
        if let Some(rows) = prop(&legacy_rows, "contributions").and_then(Value::as_array) {
            for row in rows {
                if prop(row, "date")
                    .and_then(Value::as_str)
                    .is_some_and(|date| date < since)
                    && let Some(date) = prop(row, "date").and_then(Value::as_str)
                {
                    days.insert(date.to_string(), row.clone());
                }
            }
        }
        if let Some(calendars) = prop(&normalized, "calendars").and_then(Value::as_object) {
            for (zone, retained) in calendars {
                let rows_graph =
                    graph_from_daily_history_archive(&Value::Null, retained, &plain_options);
                if let Some(rows) = prop(&rows_graph, "contributions").and_then(Value::as_array) {
                    for row in rows {
                        let Some(date) = prop(row, "date").and_then(Value::as_str) else {
                            continue;
                        };
                        let selected_zone = prop(&normalized, "selectedCalendars")
                            .and_then(|selected| prop(selected, date))
                            .and_then(Value::as_str);
                        if date < since && selected_zone == Some(zone.as_str()) {
                            days.insert(date.to_string(), row.clone());
                        }
                    }
                }
            }
        }
        let contributions = days.into_values().collect::<Vec<_>>();
        let active_time = contributions
            .iter()
            .map(|row| num(prop(row, "activeTimeMs")))
            .fold(0.0, |total, active| total + active);
        let mut out = visible.as_object().cloned().unwrap_or_default();
        out.insert(String::from("contributions"), Value::Array(contributions));
        if let Some(metrics) = graph_time_metrics(graphs, active_time) {
            out.insert(String::from("timeMetrics"), metrics);
        }
        return Value::Object(out);
    }
    let normalized_archive = normalize_daily_history_archive(archive_input, true);
    let mut current_days = observations_from_graphs(graphs, &normalized_archive);
    let today_key = options
        .today_key
        .as_deref()
        .and_then(|value| value.get(..10))
        .unwrap_or_default();
    let has_today_key = valid_day_key(today_key);
    if let Some(days) = prop(&normalized_archive, "days").and_then(Value::as_object) {
        for (date, day) in days {
            if has_today_key && date.as_str() > today_key {
                continue;
            }
            current_days.insert(date.clone(), day.clone());
        }
    }
    if let Some(days) = prop(&normalized_archive, "liveDays").and_then(Value::as_object) {
        for (date, live_day) in days {
            if has_today_key && date.as_str() > today_key {
                continue;
            }
            let previous = current_days.get(date).cloned();
            let selected = match previous.as_ref() {
                None => live_day.clone(),
                Some(previous) if live_day_is_greater(live_day, previous) => {
                    merge_live_day_metadata(live_day, previous)
                }
                Some(previous) => previous.clone(),
            };
            let previous_graph = previous.unwrap_or_else(|| serde_json::json!({"observations":{}}));
            current_days.insert(
                date.clone(),
                with_reconciled_graph_costs(
                    &selected,
                    &previous_graph,
                    live_day,
                    options.reprice,
                    None,
                ),
            );
        }
    }
    let mut ordered = current_days.into_values().collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        prop(left, "date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(prop(right, "date").and_then(Value::as_str).unwrap_or(""))
    });
    let contributions = ordered.iter().map(graph_contribution).collect::<Vec<_>>();
    let active_time = contributions
        .iter()
        .map(|row| num(prop(row, "activeTimeMs")))
        .fold(0.0, |total, active| total + active);
    let mut out = object();
    out.insert(String::from("contributions"), Value::Array(contributions));
    if let Some(metrics) = graph_time_metrics(graphs, active_time) {
        out.insert(String::from("timeMetrics"), metrics);
    }
    Value::Object(out)
}

fn validate_archive_at(
    value: &Value,
    file_path: &Path,
    calendar_scope: bool,
) -> Result<Value, String> {
    let display = file_path.display();
    if !value.is_object() || value.is_array() {
        return Err(format!(
            "Could not parse JSON in {display}: archive root must be an object"
        ));
    }
    for key in ["days", "liveDays", "calendars", "selectedCalendars"] {
        if let Some(field) = prop(value, key)
            && (!field.is_object() || field.is_array())
        {
            return Err(format!(
                "Could not parse JSON in {display}: {key} must be an object"
            ));
        }
    }
    if let Some(active) = prop(value, "activeCalendar") {
        let exists = active.as_str().is_some_and(|zone| {
            prop(value, "calendars")
                .and_then(|rows| prop(rows, zone))
                .is_some()
        });
        if !exists {
            return Err(format!(
                "Could not parse JSON in {display}: active calendar is missing"
            ));
        }
    }
    if let Some(selected) = prop(value, "selectedCalendars").and_then(Value::as_object) {
        for (date, zone) in selected {
            let valid = valid_day_key(date)
                && zone.as_str().is_some_and(|zone| {
                    prop(value, "calendars")
                        .and_then(|rows| prop(rows, zone))
                        .is_some()
                });
            if !valid {
                return Err(format!(
                    "Could not parse JSON in {display}: invalid calendar selection {date}"
                ));
            }
        }
    }
    if let Some(calendars) = prop(value, "calendars").and_then(Value::as_object) {
        for (zone, scope) in calendars {
            if !scope.is_object()
                || prop(scope, "since")
                    .and_then(Value::as_str)
                    .is_none_or(|since| !valid_day_key(since))
                || prop(scope, "calendars").is_some()
            {
                return Err(format!(
                    "Could not parse JSON in {display}: invalid calendar scope {zone}"
                ));
            }
            validate_archive_at(scope, file_path, true)?;
            if jiff::tz::TimeZone::get(zone).is_err() {
                return Err(format!(
                    "Could not parse JSON in {display}: invalid calendar timezone {zone}"
                ));
            }
        }
    }
    let _ = calendar_scope;
    Ok(value.clone())
}

fn validate_archive(value: &Value, file_path: &Path) -> Result<Value, String> {
    validate_archive_at(value, file_path, false)
}

pub fn daily_history_archive_path(data_dir: &Path, time_zone: Option<&str>) -> PathBuf {
    if time_zone.is_some() {
        data_dir.join("daily-history-calendars.json")
    } else {
        data_dir.join("daily-history-archive.json")
    }
}

fn read_json_document(path: &Path) -> Result<Option<Value>, String> {
    let display = path.display();
    let content = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Could not read daily history archive {display}: {error}"
            ));
        }
    };
    if content.trim().is_empty() {
        return Err(format!(
            "Could not parse JSON in {display}: archive is empty"
        ));
    }
    serde_json::from_str(&content).map(Some).map_err(|error| {
        // V8 reports truncated input as "Unexpected end of JSON input"; other
        // malformations keep the serde wording (documented approximation).
        let message = if error.to_string().starts_with("EOF while parsing") {
            String::from("Unexpected end of JSON input")
        } else {
            error.to_string()
        };
        format!("Could not parse JSON in {display}: {message}")
    })
}

fn empty_archive() -> Value {
    Value::Object(object())
}

fn default_read_json(path: &Path) -> Result<Value, String> {
    Ok(read_json_document(path)?.unwrap_or_else(empty_archive))
}

/// `JSON.stringify(value, null, 2)` byte semantics: insertion-order keys,
/// ECMAScript number formatting, JSON string escapes, `": "` object separator.
fn js_json_string(value: &Value, indent: usize, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                out.push_str(&int.to_string());
            } else if let Some(uint) = number.as_u64() {
                out.push_str(&uint.to_string());
            } else {
                out.push_str(&jssemantics::number_to_string(
                    number.as_f64().unwrap_or(0.0),
                ));
            }
        }
        Value::String(text) => {
            out.push('"');
            for ch in text.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\u{8}' => out.push_str("\\b"),
                    '\u{c}' => out.push_str("\\f"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    ch if (ch as u32) < 0x20 => {
                        out.push_str(&format!("\\u{:04x}", ch as u32));
                    }
                    ch => out.push(ch),
                }
            }
            out.push('"');
        }
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(indent + 2));
                js_json_string(item, indent + 2, out);
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        Value::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(indent + 2));
                js_json_string(&Value::String(key.clone()), indent + 2, out);
                out.push_str(": ");
                js_json_string(item, indent + 2, out);
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
    }
}

#[cfg(test)]
fn archive_write_counts() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, usize>> {
    static COUNTS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, usize>>,
    > = std::sync::OnceLock::new();
    COUNTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(test)]
pub(crate) fn archive_write_count(path: &Path) -> usize {
    archive_write_counts()
        .lock()
        .unwrap()
        .get(path)
        .copied()
        .unwrap_or(0)
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<(), String> {
    #[cfg(test)]
    {
        *archive_write_counts()
            .lock()
            .unwrap()
            .entry(path.to_path_buf())
            .or_insert(0) += 1;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create {}: {error}", parent.display()))?;
    }
    let mut temp_name = path.as_os_str().to_owned();
    temp_name.push(".tmp");
    let temp = PathBuf::from(temp_name);
    let mut text = String::new();
    js_json_string(value, 0, &mut text);
    text.push('\n');
    std::fs::write(&temp, text)
        .map_err(|error| format!("Failed to write {}: {error}", temp.display()))?;
    std::fs::rename(&temp, path)
        .map_err(|error| format!("Failed to replace {}: {error}", path.display()))
}

pub fn read_daily_history_archive(path: &Path) -> Result<Value, String> {
    let raw = default_read_json(path)?;
    let valid = validate_archive(&raw, path)?;
    Ok(normalize_daily_history_archive(&valid, true))
}

pub fn write_daily_history_archive(path: &Path, archive: &Value) -> Result<(), String> {
    write_json_atomic(path, archive)
}

/// The path selection part of the reference options object. `Derived` is the
/// shared-data location (and is therefore eligible for the one-time legacy
/// calendar import); `Explicit` is the caller's exact file and never falls back.
#[derive(Clone, Debug)]
pub enum ArchivePath {
    Derived { data_dir: PathBuf },
    Explicit(PathBuf),
}

impl ArchivePath {
    pub fn derived(data_dir: impl Into<PathBuf>) -> Self {
        Self::Derived {
            data_dir: data_dir.into(),
        }
    }

    pub fn explicit(path: impl Into<PathBuf>) -> Self {
        Self::Explicit(path.into())
    }

    fn resolve(&self, time_zone: Option<&str>) -> PathBuf {
        match self {
            Self::Derived { data_dir } => daily_history_archive_path(data_dir, time_zone),
            Self::Explicit(path) => path.clone(),
        }
    }

    fn legacy_fallback(&self, time_zone: Option<&str>) -> Option<PathBuf> {
        match self {
            Self::Derived { data_dir } if time_zone.is_some() => {
                Some(daily_history_archive_path(data_dir, None))
            }
            _ => None,
        }
    }
}

fn remove_archive_file(path: &Path) -> Result<bool, String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Failed to remove {}: {error}", path.display())),
    }
}

/// `clearDailyHistoryArchive`: an explicit path removes only that file; the
/// derived shared-data location clears both the legacy and calendar archives.
pub fn clear_daily_history_archive(path: &ArchivePath) -> Result<bool, String> {
    match path {
        ArchivePath::Explicit(path) => remove_archive_file(path),
        ArchivePath::Derived { data_dir } => {
            let legacy = remove_archive_file(&daily_history_archive_path(data_dir, None))?;
            let calendars =
                remove_archive_file(&daily_history_archive_path(data_dir, Some("UTC")))?;
            Ok(legacy || calendars)
        }
    }
}

fn number_deep_equal(left: &serde_json::Number, right: &serde_json::Number) -> bool {
    let Some(left) = left.as_f64() else {
        return false;
    };
    let Some(right) = right.as_f64() else {
        return false;
    };
    // `isDeepStrictEqual` compares numeric values as IEEE doubles: the JSON
    // spellings 1 and 1.0 are one value, while +0 and -0 stay distinct.
    left == right && (left != 0.0 || left.is_sign_negative() == right.is_sign_negative())
}

fn json_deep_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right
                        .get(key)
                        .is_some_and(|other| json_deep_equal(value, other))
                })
        }
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| json_deep_equal(left, right))
        }
        (Value::Number(left), Value::Number(right)) => number_deep_equal(left, right),
        _ => left == right,
    }
}

pub type ReadJsonCallback<'a> = &'a dyn Fn(&Path) -> Result<Value, String>;
pub type WriteJsonCallback<'a> = &'a dyn Fn(&Path, &Value) -> Result<(), String>;

pub enum WriteEnabled<'a> {
    Bool(bool),
    Callback(&'a dyn Fn() -> bool),
}

impl WriteEnabled<'_> {
    fn enabled(&self) -> bool {
        match self {
            Self::Bool(value) => *value,
            Self::Callback(callback) => callback(),
        }
    }
}

pub struct RetainOptions<'a> {
    pub path: ArchivePath,
    pub capture: CaptureOptions,
    pub write_enabled: WriteEnabled<'a>,
    pub read_json: Option<ReadJsonCallback<'a>>,
    pub write_json_atomic: Option<WriteJsonCallback<'a>>,
}

fn read_with_options<'a>(options: &RetainOptions<'a>) -> Result<Value, String> {
    let time_zone = options.capture.time_zone.as_deref();
    let mut read_path = options.path.resolve(time_zone);
    let raw = if let Some(read_json) = options.read_json {
        // Injected readers replace the filesystem branch wholesale in the
        // reference implementation; they do not participate in legacy import.
        read_json(&read_path)?
    } else {
        match read_json_document(&read_path)? {
            Some(raw) => raw,
            None => {
                if let Some(legacy) = options.path.legacy_fallback(time_zone) {
                    read_path = legacy;
                    read_json_document(&read_path)?.unwrap_or_else(empty_archive)
                } else {
                    empty_archive()
                }
            }
        }
    };
    let valid = validate_archive(&raw, &read_path)?;
    Ok(normalize_daily_history_archive(&valid, true))
}

fn write_with_options<'a>(options: &RetainOptions<'a>, archive: &Value) -> Result<(), String> {
    // The reference re-normalizes at the write boundary, so reconciled live
    // rows reach disk in canonical shape even when the in-memory capture was not.
    let normalized = normalize_daily_history_archive(archive, true);
    let path = options.path.resolve(options.capture.time_zone.as_deref());
    if let Some(write) = options.write_json_atomic {
        write(&path, &normalized)
    } else {
        write_json_atomic(&path, &normalized)
    }
}

fn capture_archive_with_live(existing: &Value, graphs: &Value, options: &CaptureOptions) -> Value {
    if options.time_zone.is_some() {
        capture_daily_history_archive(existing, graphs, options)
    } else {
        let merged = merge_live_days_into_archive(existing, options.live_days.as_ref());
        capture_daily_history_archive(&merged, graphs, options)
    }
}

pub fn retain_daily_history<'a>(
    graphs: &Value,
    options: &RetainOptions<'a>,
) -> Result<(Value, Value), String> {
    let initial = read_with_options(options)?;
    let write_enabled = options.write_enabled.enabled();
    let next = capture_archive_with_live(&initial, graphs, &options.capture);
    let final_archive = if write_enabled && !json_deep_equal(&next, &initial) {
        let latest = read_with_options(options)?;
        let rebased = capture_archive_with_live(&latest, graphs, &options.capture);
        if options.write_enabled.enabled() && !json_deep_equal(&rebased, &latest) {
            write_with_options(options, &rebased)?;
        }
        rebased
    } else {
        next
    };
    Ok((
        graph_from_daily_history_archive(graphs, &final_archive, &options.capture),
        final_archive,
    ))
}

pub fn retain_live_daily_history<'a>(
    period: &Value,
    options: &RetainOptions<'a>,
) -> Result<Value, String> {
    let has_memory_live_days = options
        .capture
        .live_days
        .as_ref()
        .and_then(|days| days.as_object())
        .is_some_and(|days| !days.is_empty());
    let write_enabled = options.write_enabled.enabled();
    if !write_enabled && has_memory_live_days {
        // Write-disabled callers must read only liveDays from this result; it
        // is not a complete archive. The next writing tick rebases on disk.
        let live_days =
            capture_live_days(options.capture.live_days.as_ref(), period, &options.capture);
        return Ok(if let Some(zone) = options.capture.time_zone.as_deref() {
            serde_json::json!({ "calendars": { zone: { "liveDays": live_days } } })
        } else {
            serde_json::json!({ "liveDays": live_days })
        });
    }
    let initial = read_with_options(options)?;
    let capture = |archive: &Value| {
        if options.capture.time_zone.is_some() {
            capture_live_daily_history(archive, period, &options.capture)
        } else {
            let merged = merge_live_days_into_archive(archive, options.capture.live_days.as_ref());
            capture_live_daily_history(&merged, period, &options.capture)
        }
    };
    let next = capture(&initial);
    if write_enabled && !json_deep_equal(&next, &initial) {
        let latest = read_with_options(options)?;
        let rebased = capture(&latest);
        if options.write_enabled.enabled() && !json_deep_equal(&rebased, &latest) {
            write_with_options(options, &rebased)?;
        }
        Ok(rebased)
    } else {
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_root(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "tm-daily-history-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn graph(date: &str, tokens: i64) -> Value {
        json!({"contributions":[{"date":date,"activeTimeMs":10,"clients":[{"client":"claude","modelId":"m","tokens":{"input":tokens},"cost":0.1,"messages":1}]}]})
    }

    fn options<'a>(path: PathBuf, capture: CaptureOptions, write: bool) -> RetainOptions<'a> {
        RetainOptions {
            path: ArchivePath::explicit(path),
            capture,
            write_enabled: WriteEnabled::Bool(write),
            read_json: None,
            write_json_atomic: None,
        }
    }

    #[test]
    fn observation_normalization_clamps_invalid_component_split() {
        let archive = normalize_daily_history_archive(
            &json!({"days":{"2026-01-02":{
                "date":"2026-01-02","activeTimeMs":1,"observations":[{"client":"claude","modelId":"m","tokens":10,"cost":1,"messages":1,"cacheReadTokens":6,"cacheWriteTokens":5,"outputTokens":4,"tokenComponentsAvailable":true}]
            }}}),
            true,
        );
        let observation =
            archive["days"]["2026-01-02"]["observations"]["[\"claude\",\"m\"]"].clone();
        assert_eq!(observation["tokens"], json!(10));
        assert!(observation.get("cacheReadTokens").is_none());
        assert!(observation.get("cacheWriteTokens").is_none());
        assert!(observation.get("outputTokens").is_none());
        assert_eq!(observation["unclassifiedTokens"], json!(10));
        assert!(observation.get("tokenComponentsAvailable").is_none());
    }

    #[test]
    fn retain_daily_history_preserves_rows_when_new_graph_is_empty() {
        let root = temp_root("retain");
        let path = root.join("daily-history-calendars.json");
        let capture = CaptureOptions {
            today_key: Some("2026-06-07".into()),
            time_zone: Some("UTC".into()),
            pricing_revision: Some("p1".into()),
            reprice: false,
            live_days: None,
        };
        let first = retain_daily_history(
            &graph("2026-06-07", 30),
            &options(path.clone(), capture.clone(), true),
        )
        .unwrap();
        assert!(
            first.0["contributions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["date"] == "2026-06-07")
        );
        let empty = json!({"contributions":[]});
        let second = retain_daily_history(&empty, &options(path.clone(), capture, true)).unwrap();
        assert!(
            second.0["contributions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["date"] == "2026-06-07")
        );
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn live_capture_keeps_monotonic_maximum_across_rollover() {
        let period_high = json!({"totalTokens":100,"costUsd":1,"clients":{"claude":100},"clientCosts":{"claude":1},"clientModels":{"claude":{"m":100}}});
        let period_low = json!({"totalTokens":20,"costUsd":0.2,"clients":{"claude":20},"clientCosts":{"claude":0.2},"clientModels":{"claude":{"m":20}}});
        let mut archive = capture_live_daily_history(
            &json!({}),
            &period_high,
            &CaptureOptions {
                today_key: Some("2026-08-05".into()),
                time_zone: None,
                pricing_revision: Some("p".into()),
                reprice: false,
                live_days: None,
            },
        );
        archive = capture_live_daily_history(
            &archive,
            &period_low,
            &CaptureOptions {
                today_key: Some("2026-08-05".into()),
                time_zone: None,
                pricing_revision: Some("p".into()),
                reprice: false,
                live_days: None,
            },
        );
        let rows = archive["liveDays"]["2026-08-05"]["observations"]
            .as_object()
            .unwrap();
        assert_eq!(
            rows.values()
                .map(|row| row["tokens"].as_i64().unwrap())
                .sum::<i64>(),
            100
        );
        let next = capture_live_daily_history(
            &archive,
            &period_low,
            &CaptureOptions {
                today_key: Some("2026-08-06".into()),
                time_zone: None,
                pricing_revision: Some("p".into()),
                reprice: false,
                live_days: None,
            },
        );
        assert!(next["liveDays"].get("2026-08-05").is_some());
        assert!(next["liveDays"].get("2026-08-06").is_some());
    }

    #[test]
    fn disabled_write_uses_memory_without_creating_files() {
        let root = temp_root("dry");
        let path = root.join("daily-history-calendars.json");
        let memory = capture_live_daily_history(
            &json!({}),
            &json!({"totalTokens":50,"clients":{"claude":50},"clientModels":{"claude":{"m":50}}}),
            &CaptureOptions {
                today_key: Some("2026-01-01".into()),
                time_zone: Some("UTC".into()),
                pricing_revision: None,
                reprice: false,
                live_days: None,
            },
        )["calendars"]["UTC"]["liveDays"]
            .clone();
        let capture = CaptureOptions {
            today_key: Some("2026-01-01".into()),
            time_zone: Some("UTC".into()),
            pricing_revision: None,
            reprice: false,
            live_days: Some(memory),
        };
        let out = retain_live_daily_history(
            &json!({"totalTokens":20,"clients":{"claude":20},"clientModels":{"claude":{"m":20}}}),
            &options(path.clone(), capture, false),
        )
        .unwrap();
        let rows = out["calendars"]["UTC"]["liveDays"]["2026-01-01"]["observations"]
            .as_object()
            .unwrap();
        assert_eq!(
            rows.values()
                .map(|row| row["tokens"].as_i64().unwrap())
                .sum::<i64>(),
            50
        );
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    fn counting_write(counter: &AtomicUsize) -> impl Fn(&Path, &Value) -> Result<(), String> + '_ {
        move |path, value| {
            counter.fetch_add(1, Ordering::SeqCst);
            write_json_atomic(path, value)
        }
    }

    fn utc_capture(today: &str) -> CaptureOptions {
        CaptureOptions {
            today_key: Some(today.into()),
            time_zone: Some("UTC".into()),
            pricing_revision: Some("p1".into()),
            reprice: false,
            live_days: None,
        }
    }

    #[test]
    fn write_is_suppressed_when_capture_changes_nothing() {
        let root = temp_root("suppression");
        let path = root.join("daily-history-calendars.json");
        let writes = AtomicUsize::new(0);
        let writer = counting_write(&writes);
        let graphs = graph("2026-06-07", 30);
        let mut retain = options(path.clone(), utc_capture("2026-06-07"), true);
        retain.write_json_atomic = Some(&writer);
        retain_daily_history(&graphs, &retain).unwrap();
        assert_eq!(
            writes.load(Ordering::SeqCst),
            1,
            "first capture writes once"
        );
        retain_daily_history(&graphs, &retain).unwrap();
        assert_eq!(
            writes.load(Ordering::SeqCst),
            1,
            "an identical capture must not write again"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn writing_tick_rebases_onto_external_writer_changes() {
        let root = temp_root("rebase");
        let path = root.join("daily-history-calendars.json");
        let writes = AtomicUsize::new(0);
        let writer = counting_write(&writes);
        // First capture settles one day on disk.
        let mut retain = options(path.clone(), utc_capture("2026-06-07"), true);
        retain.write_json_atomic = Some(&writer);
        retain_daily_history(&graph("2026-06-07", 30), &retain).unwrap();
        // A second collector (or an earlier tick) appends another day directly.
        let mut on_disk: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        on_disk["calendars"]["UTC"]["days"]["2026-06-06"] = json!({
            "date": "2026-06-06", "activeTimeMs": 5,
            "clientIdentityGeneration": 2,
            "observations": { "[\"claude\",\"m\"]": {
                "client": "claude", "modelId": "m", "tokens": 7, "cost": 0.05, "messages": 0,
                "unclassifiedTokens": 7, "pricingRevision": "p1" } }
        });
        std::fs::write(&path, serde_json::to_string(&on_disk).unwrap()).unwrap();
        // The next capture must re-read and keep the external day.
        let (graph_out, _) = retain_daily_history(&graph("2026-06-07", 30), &retain).unwrap();
        let dates: Vec<String> = graph_out["contributions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["date"].as_str().unwrap().to_string())
            .collect();
        assert!(
            dates.contains(&"2026-06-06".to_string()),
            "external day survives: {dates:?}"
        );
        assert!(dates.contains(&"2026-06-07".to_string()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn write_enabled_callback_is_rechecked_at_the_write_boundary() {
        let root = temp_root("lazy");
        let path = root.join("daily-history-calendars.json");
        let gate = std::sync::atomic::AtomicBool::new(false);
        let lazy = || gate.load(Ordering::SeqCst);
        let mut retain = options(path.clone(), utc_capture("2026-06-07"), true);
        retain.write_enabled = WriteEnabled::Callback(&lazy);
        retain_daily_history(&graph("2026-06-07", 30), &retain).unwrap();
        assert!(!path.exists(), "disabled write must not create the file");
        gate.store(true, Ordering::SeqCst);
        retain_daily_history(&graph("2026-06-07", 30), &retain).unwrap();
        assert!(
            path.exists(),
            "enabling the gate must persist on the next tick"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_file_error_carries_exact_prefix_and_path() {
        let root = temp_root("corrupt");
        let path = root.join("daily-history-calendars.json");
        std::fs::write(&path, "{\"days\":").unwrap();
        let error = retain_daily_history(
            &graph("2026-06-07", 30),
            &options(path.clone(), utc_capture("2026-06-07"), true),
        )
        .unwrap_err();
        assert!(
            error.starts_with(&format!("Could not parse JSON in {}: ", path.display())),
            "unexpected error: {error}"
        );
        assert!(
            error.contains("Unexpected end of JSON input"),
            "unexpected error: {error}"
        );
        let empty = root.join("empty.json");
        std::fs::write(&empty, "   ").unwrap();
        let error = read_daily_history_archive(&empty).unwrap_err();
        assert!(
            error.starts_with(&format!(
                "Could not parse JSON in {}: archive is empty",
                empty.display()
            )),
            "unexpected error: {error}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pre_split_day_folds_omp_into_pi_without_double_counting() {
        // The merged-era archive held pi rows whose numbers already include Oh
        // My Pi. Replaying a post-split scan (pi + omp) over a day with no
        // generation stamp must fold omp back into pi and preserve the merged
        // total instead of doubling it.
        let archive = capture_daily_history_archive(
            &json!({"version":1,"days":{"2026-09-01":{
                "date":"2026-09-01","activeTimeMs":0,
                "observations":{"[\"pi\",\"gpt\"]":{
                    "client":"pi","modelId":"gpt","tokens":100,"cost":1,"messages":3,
                    "unclassifiedTokens":100}}
            }}}),
            &json!({"contributions":[{"date":"2026-09-01","activeTimeMs":0,
            "clients":[
                {"client":"pi","modelId":"gpt","tokens":{"input":60},"cost":0.6,"messages":2},
                {"client":"omp","modelId":"gpt","tokens":{"input":40},"cost":0.4,"messages":1}
            ]}]}),
            &CaptureOptions {
                today_key: Some("2026-09-16".into()),
                time_zone: None,
                pricing_revision: None,
                reprice: false,
                live_days: None,
            },
        );
        let observations = archive["days"]["2026-09-01"]["observations"]
            .as_object()
            .unwrap();
        assert_eq!(observations.len(), 1, "the merged day must stay one row");
        let row = observations.values().next().unwrap();
        assert_eq!(row["client"], json!("pi"));
        assert_eq!(
            row["tokens"],
            json!(100),
            "the merged total must be preserved, not doubled"
        );
        assert!(
            archive["days"]["2026-09-01"]
                .get("clientIdentityGeneration")
                .is_none(),
            "folding a legacy day must not promote it to a post-split day"
        );
    }

    #[test]
    fn post_split_generation_two_day_keeps_omp_separate() {
        // A day written by this version carries generation 2: the scan's real
        // split is taken at face value even when Pi was captured first.
        let morning = capture_daily_history_archive(
            &json!({"version":1,"days":{}}),
            &json!({"contributions":[{"date":"2026-09-20","activeTimeMs":0,
                "clients":[{"client":"pi","modelId":"gpt","tokens":{"input":10},"cost":1,"messages":1}]}]}),
            &CaptureOptions {
                today_key: Some("2026-09-20".into()),
                time_zone: None,
                pricing_revision: None,
                reprice: false,
                live_days: None,
            },
        );
        assert_eq!(
            morning["days"]["2026-09-20"]["clientIdentityGeneration"],
            json!(2)
        );
        let archive = capture_daily_history_archive(
            &morning,
            &json!({"contributions":[{"date":"2026-09-20","activeTimeMs":0,
            "clients":[
                {"client":"pi","modelId":"gpt","tokens":{"input":10},"cost":1,"messages":1},
                {"client":"omp","modelId":"gpt","tokens":{"input":20},"cost":2,"messages":1}
            ]}]}),
            &CaptureOptions {
                today_key: Some("2026-09-20".into()),
                time_zone: None,
                pricing_revision: None,
                reprice: false,
                live_days: None,
            },
        );
        let observations = archive["days"]["2026-09-20"]["observations"]
            .as_object()
            .unwrap();
        assert_eq!(observations.len(), 2, "post-split rows stay separate");
    }

    #[test]
    fn equal_live_snapshot_persists_its_current_pricing_revision() {
        // Mirrors "an equal live snapshot persists its current pricing
        // revision": recapturing the same period under a new revision re-stamps
        // the rows even when nothing else changed.
        let period = json!({"totalTokens":100,"costUsd":2,"clients":{"claude":100},
            "clientCosts":{"claude":2},"clientModels":{"claude":{"m":100}}});
        let capture = |revision: &str, live_days| CaptureOptions {
            today_key: Some("2026-08-18".into()),
            time_zone: None,
            pricing_revision: Some(revision.into()),
            reprice: false,
            live_days,
        };
        let old = capture_live_daily_history(&json!({}), &period, &capture("old", None));
        let next = capture_live_daily_history(
            &old,
            &period,
            &capture("new", Some(old["liveDays"].clone())),
        );
        let normalized = normalize_daily_history_archive(&next, true);
        let rows = normalized["liveDays"]["2026-08-18"]["observations"]
            .as_object()
            .unwrap();
        assert!(
            rows.values().all(|row| row["pricingRevision"] == "new"),
            "rows re-stamp the current revision: {rows:?}"
        );
    }

    #[test]
    fn reprice_replaces_stale_live_costs_when_graph_tokens_match() {
        // With reprice active and matching token totals the graph cost wins and
        // the row carries the new revision.
        let previous = json!({"pricingRevision":"old","liveDays":{"2026-08-18":{
            "date":"2026-08-18","observations":{"[\"claude\",\"opus\"]":{
                "client":"claude","modelId":"opus","tokens":100,"cost":2,"messages":0,
                "unclassifiedTokens":100,"pricingRevision":"old"}}
        }}});
        let next = capture_daily_history_archive(
            &previous,
            &json!({"contributions":[{"date":"2026-08-18","activeTimeMs":0,
                "clients":[{"client":"claude","modelId":"opus","tokens":{"input":100},"cost":1,"messages":1}]}]}),
            &CaptureOptions {
                today_key: Some("2026-08-18".into()),
                time_zone: None,
                pricing_revision: Some("new".into()),
                reprice: true,
                live_days: None,
            },
        );
        let rows = next["liveDays"]["2026-08-18"]["observations"]
            .as_object()
            .unwrap();
        let row = rows.values().next().unwrap();
        assert_eq!(row["cost"], json!(1));
        assert_eq!(row["pricingRevision"], json!("new"));
    }

    #[test]
    fn serializer_matches_json_stringify_pretty_two() {
        let value =
            json!({"days":{"2026-06-07":{"date":"2026-06-07","tokens":30,"cost":0.1}},"version":1});
        let mut out = String::new();
        js_json_string(&value, 0, &mut out);
        let node_like = "{
  \"days\": {
    \"2026-06-07\": {
      \"date\": \"2026-06-07\",
      \"tokens\": 30,
      \"cost\": 0.1
    }
  },
  \"version\": 1
}";
        assert_eq!(out, node_like);
    }

    fn capture_opts(today: &str, zone: Option<&str>) -> CaptureOptions {
        CaptureOptions {
            today_key: Some(today.into()),
            time_zone: zone.map(str::to_string),
            pricing_revision: None,
            reprice: false,
            live_days: None,
        }
    }

    fn graph_client(client: &str, model: &str, tokens: i64, cost: f64, reasoning: i64) -> Value {
        json!({
            "client": client,
            "modelId": model,
            "tokens": {"input": tokens, "output": 0, "cacheRead": 0, "cacheWrite": 0, "reasoning": reasoning},
            "cost": cost,
            "messages": 1
        })
    }

    fn graph_row(date: &str, clients: Vec<Value>) -> Value {
        json!({"contributions":[{"date":date,"activeTimeMs":0,"clients":clients}]})
    }

    #[test]
    fn strict_validation_rejects_nested_scope_and_reports_exact_causes() {
        let file = Path::new("archive.json");
        let nested = json!({"calendars":{"UTC":{"since":"2026-01-01","calendars":{"X":{"since":"2026-01-01"}}}}});
        assert_eq!(
            validate_archive(&nested, file).unwrap_err(),
            "Could not parse JSON in archive.json: invalid calendar scope UTC"
        );
        let nested_active =
            json!({"calendars":{"UTC":{"since":"2026-01-01","activeCalendar":"UTC"}}});
        assert_eq!(
            validate_archive(&nested_active, file).unwrap_err(),
            "Could not parse JSON in archive.json: active calendar is missing"
        );
        let bad_since = json!({"calendars":{"UTC":{"since":"2026-01"}}});
        assert_eq!(
            validate_archive(&bad_since, file).unwrap_err(),
            "Could not parse JSON in archive.json: invalid calendar scope UTC"
        );
        let bad_selection = json!({
            "calendars":{"UTC":{"since":"2026-01-01"}},
            "selectedCalendars":{"2026-01-01":"Missing/Zone"}
        });
        assert_eq!(
            validate_archive(&bad_selection, file).unwrap_err(),
            "Could not parse JSON in archive.json: invalid calendar selection 2026-01-01"
        );
        let bad_zone = json!({"calendars":{"Invalid/Zone":{"since":"2026-01-01"}}});
        assert_eq!(
            validate_archive(&bad_zone, file).unwrap_err(),
            "Could not parse JSON in archive.json: invalid calendar timezone Invalid/Zone"
        );
    }

    #[test]
    fn derived_timezone_read_imports_legacy_but_explicit_path_does_not() {
        let root = temp_root("legacy-import");
        let date = "2026-11-07";
        let legacy =
            capture_daily_history_archive(&json!({}), &graph(date, 100), &capture_opts(date, None));
        std::fs::write(
            root.join("daily-history-archive.json"),
            serde_json::to_string(&legacy).unwrap(),
        )
        .unwrap();
        let derived = RetainOptions {
            path: ArchivePath::derived(&root),
            capture: capture_opts(date, Some("UTC")),
            write_enabled: WriteEnabled::Bool(true),
            read_json: None,
            write_json_atomic: None,
        };
        let (visible, _) = retain_daily_history(&json!({"contributions":[]}), &derived).unwrap();
        assert_eq!(visible["contributions"][0]["date"], json!(date));
        assert!(root.join("daily-history-calendars.json").exists());
        assert!(
            root.join("daily-history-archive.json").exists(),
            "the legacy file is imported but never overwritten or removed"
        );

        let explicit_path = root.join("explicit-calendars.json");
        let explicit = RetainOptions {
            path: ArchivePath::explicit(&explicit_path),
            capture: capture_opts(date, Some("UTC")),
            write_enabled: WriteEnabled::Bool(true),
            read_json: None,
            write_json_atomic: None,
        };
        let (empty_visible, _) =
            retain_daily_history(&json!({"contributions":[]}), &explicit).unwrap();
        assert_eq!(empty_visible["contributions"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn selected_calendar_first_assignment_is_not_rewritten_by_later_activation() {
        let root = temp_root("calendar-selection");
        let file = root.join("history.json");
        let capture_live = |zone: &str, today: &str, tokens: i64| {
            let options = RetainOptions {
                path: ArchivePath::explicit(&file),
                capture: CaptureOptions {
                    today_key: Some(today.into()),
                    time_zone: Some(zone.into()),
                    pricing_revision: None,
                    reprice: false,
                    live_days: None,
                },
                write_enabled: WriteEnabled::Bool(true),
                read_json: None,
                write_json_atomic: None,
            };
            retain_live_daily_history(
                &json!({"totalTokens":tokens,"clients":{"claude":tokens},"clientModels":{"claude":{"m":tokens}}}),
                &options,
            )
            .unwrap();
        };
        capture_live("Asia/Taipei", "2026-11-07", 100);
        capture_live("America/Los_Angeles", "2026-11-07", 200);
        capture_live("Asia/Taipei", "2026-11-09", 300);
        let stored: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            stored["selectedCalendars"]["2026-11-07"],
            json!("America/Los_Angeles")
        );
        let options = RetainOptions {
            path: ArchivePath::explicit(&file),
            capture: capture_opts("2026-11-09", Some("Asia/Taipei")),
            write_enabled: WriteEnabled::Bool(true),
            read_json: None,
            write_json_atomic: None,
        };
        let (visible, _) = retain_daily_history(&json!({"contributions":[]}), &options).unwrap();
        let row = visible["contributions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["date"] == "2026-11-07")
            .unwrap();
        assert_eq!(
            row["clients"][0]["tokens"]["input"].as_f64().unwrap(),
            200.0
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn capture_drops_future_days_and_keeps_old_days_beyond_cap_window() {
        let seeded = json!({"days":{
            "2024-01-01":{"date":"2024-01-01","observations":[{"client":"claude","modelId":"m","tokens":10,"cost":1,"messages":1}]},
            "2026-07-19":{"date":"2026-07-19","observations":[{"client":"claude","modelId":"m","tokens":40,"cost":4,"messages":1}]}
        }});
        let archive = capture_daily_history_archive(
            &seeded,
            &json!([
                {"contributions":[{"date":"2026-07-17","activeTimeMs":0,"clients":[graph_client("claude","m",20,2.0,0)]}]},
                {"contributions":[{"date":"2026-07-20","activeTimeMs":0,"clients":[graph_client("claude","m",50,5.0,0)]}]}
            ]),
            &capture_opts("2026-07-18", None),
        );
        let mut dates = archive["days"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        dates.sort();
        assert_eq!(dates, ["2024-01-01", "2026-07-17"]);
    }

    #[test]
    fn cursor_auto_antigravity_and_reasoning_reconstruction_match_reference_rules() {
        let cursor_archive = capture_daily_history_archive(
            &json!({"days":{"2026-09-27":{"observations":[
                {"client":"cursor","modelId":"default","tokens":5,"cost":0.01},
                {"client":"claude","modelId":"default","tokens":11,"cost":0.03}
            ]}}}),
            &graph_row(
                "2026-09-27",
                vec![graph_client("cursor", "default", 5, 0.01, 0)],
            ),
            &capture_opts("2026-09-28", None),
        );
        let visible = graph_from_daily_history_archive(
            &Value::Null,
            &cursor_archive,
            &capture_opts("2026-09-28", None),
        );
        let rows = visible["contributions"][0]["clients"].as_array().unwrap();
        assert_eq!(
            rows.iter().find(|row| row["client"] == "cursor").unwrap()["modelId"],
            json!("cursor-auto")
        );
        assert_eq!(
            rows.iter().find(|row| row["client"] == "claude").unwrap()["modelId"],
            json!("default")
        );

        let merged = capture_daily_history_archive(
            &json!({}),
            &graph_row(
                "2026-07-18",
                vec![
                    graph_client("antigravity", "gemini-3.8-flash", 10, 1.0, 0),
                    graph_client("antigravity-cli", "gemini-3.8-flash", 20, 2.0, 0),
                ],
            ),
            &capture_opts("2026-07-18", None),
        );
        let observations = merged["days"]["2026-07-18"]["observations"]
            .as_object()
            .unwrap();
        assert_eq!(observations.len(), 1);
        assert_eq!(
            observations.values().next().unwrap()["client"],
            json!("antigravity")
        );
        assert_eq!(observations.values().next().unwrap()["tokens"], json!(30));

        let reasoning = capture_daily_history_archive(
            &json!({}),
            &graph_row(
                "2026-07-18",
                vec![
                    graph_client("codex", "gpt", 100, 1.0, 30),
                    graph_client("dsh", "deepseek", 50, 1.0, 20),
                    graph_client("claude", "opus", 100, 1.0, 30),
                ],
            ),
            &capture_opts("2026-07-18", None),
        );
        let reconstructed = graph_from_daily_history_archive(
            &Value::Null,
            &reasoning,
            &capture_opts("2026-07-18", None),
        );
        let rows = reconstructed["contributions"][0]["clients"]
            .as_array()
            .unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row["tokens"]["reasoning"].as_f64().unwrap() as i64)
                .sum::<i64>(),
            0
        );
        let total_input_output: i64 = rows
            .iter()
            .map(|row| {
                row["tokens"]["input"].as_f64().unwrap() as i64
                    + row["tokens"]["output"].as_f64().unwrap() as i64
                    + row["tokens"]["cacheRead"].as_f64().unwrap() as i64
                    + row["tokens"]["cacheWrite"].as_f64().unwrap() as i64
            })
            .sum();
        assert_eq!(
            total_input_output, 300,
            "archived output-family rows must not recount reasoning"
        );
    }

    #[test]
    fn graph_rows_merge_in_graph_order_and_contribution_shape_is_exact() {
        let first = json!({"contributions":[{"date":"2026-01-02","activeTimeMs":3,"clients":[graph_client("claude","m",10,1.0,0)]}]});
        let second = json!({"contributions":[{"date":"2026-01-02","activeTimeMs":4,"clients":[graph_client("claude","m",20,2.0,0)]}]});
        let archive = capture_daily_history_archive(
            &json!({}),
            &json!([first, second]),
            &capture_opts("2026-01-03", None),
        );
        let visible = graph_from_daily_history_archive(
            &Value::Null,
            &archive,
            &capture_opts("2026-01-03", None),
        );
        let row = &visible["contributions"][0];
        assert_eq!(row["activeTimeMs"], json!(7));
        let client = &row["clients"][0];
        assert_eq!(
            client.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "client",
                "modelId",
                "tokens",
                "tokenComponentsAvailable",
                "cost",
                "messages"
            ]
        );
        assert_eq!(
            client["tokens"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["input", "output", "cacheRead", "cacheWrite", "reasoning"]
        );
        assert_eq!(client["tokens"]["input"].as_f64().unwrap(), 30.0);
        assert_eq!(client["cost"].as_f64().unwrap(), 3.0);
    }

    #[test]
    fn json_deep_equality_follows_js_numeric_identity() {
        assert!(json_deep_equal(&json!(1), &json!(1.0)));
        assert!(json_deep_equal(&json!({"x":1}), &json!({"x":1.0})));
        assert!(!json_deep_equal(&json!(0.0), &json!(-0.0)));
    }

    #[test]
    fn clear_removes_both_derived_archives_but_only_one_explicit_file() {
        let root = temp_root("clear");
        let legacy = root.join("daily-history-archive.json");
        let calendars = root.join("daily-history-calendars.json");
        std::fs::write(&legacy, "{}").unwrap();
        std::fs::write(&calendars, "{}").unwrap();
        assert!(clear_daily_history_archive(&ArchivePath::derived(&root)).unwrap());
        assert!(!legacy.exists());
        assert!(!calendars.exists());
        assert!(!clear_daily_history_archive(&ArchivePath::derived(&root)).unwrap());

        std::fs::write(&legacy, "{}").unwrap();
        let explicit = root.join("explicit.json");
        std::fs::write(&explicit, "{}").unwrap();
        assert!(clear_daily_history_archive(&ArchivePath::explicit(&explicit)).unwrap());
        assert!(!explicit.exists());
        assert!(legacy.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
