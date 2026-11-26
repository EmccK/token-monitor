//! The Rust port of `src/shared/history.js`.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

fn truthy(v: &Value) -> bool {
    jssemantics::truthy(v)
}

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_object().and_then(|o| o.get(key))
}

fn own(value: &Value, key: &str) -> bool {
    value.as_object().is_some_and(|o| o.contains_key(key))
}

/// UTF-16 unit slicing, the semantics of JS `String.prototype.slice`.
fn utf16_slice(s: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let stop = end.min(units.len());
    let from = start.min(stop);
    String::from_utf16_lossy(&units[from..stop])
}

/// Port of `num` (`src/shared/history.js:71`): finite numbers pass; strings are
/// stripped of `$` and `,` then parsed strictly; everything else is 0.
pub fn num(value: Value) -> Result<Value, String> {
    Ok(crate::js::number(num_inner(&value)))
}

fn num_inner(value: &Value) -> f64 {
    if let Some(n) = jssemantics::as_number(value)
        && (matches!(value, Value::Number(_))
            || value
                .as_object()
                .is_some_and(|o| o.len() == 1 && o.contains_key("$num")))
    {
        return if n.is_finite() { n } else { 0.0 };
    }
    if let Value::String(s) = value
        && !s.trim().is_empty()
    {
        let stripped: String = s.chars().filter(|c| *c != '$' && *c != ',').collect();
        let parsed = jssemantics::string_to_number(&stripped);
        if parsed.is_finite() {
            return parsed;
        }
    }
    0.0
}

fn alias_client(raw: &str) -> &str {
    match raw {
        "antigravity-cli" | "antigravity-extension" => "antigravity",
        "micode" | "micode-desktop" => "mimo",
        "kilocode" => "kilo",
        "devin-cli" | "devin-desktop" => "devin",
        "vibe" => "mistral",
        other => other,
    }
}

/// Port of `normalizeTokscaleClientName` (`src/shared/history.js:25`).
pub fn normalize_tokscale_client_name(value: Value) -> Result<Value, String> {
    let raw_text = if truthy(&value) {
        jssemantics::string_convert(&value)
    } else {
        String::new()
    };
    let raw = jssemantics::js_trim(&raw_text).to_lowercase();
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    Ok(Value::String(String::from(alias_client(&raw))))
}

/// Port of `normalizeTokscaleModelNameForClient` (`src/shared/history.js:31`).
pub fn normalize_tokscale_model_name_for_client(
    value: Value,
    client: Value,
) -> Result<Value, String> {
    let model_raw = if value.is_null() || jssemantics::is_undefined(&value) {
        String::new()
    } else {
        jssemantics::string_convert(&value)
    };
    let model = jssemantics::js_trim(&model_raw).to_string();
    let canonical_client = normalize_tokscale_client_name(client)?;
    if canonical_client.as_str() == Some("cursor")
        && (model.eq_ignore_ascii_case("auto") || model.eq_ignore_ascii_case("default"))
    {
        return Ok(Value::String(String::from("cursor-auto")));
    }
    Ok(Value::String(model))
}

fn is_object(v: &Value) -> bool {
    v.is_object() && !v.is_array()
}

/// Port of `normalizeTokscaleModelComponentSummary` (`src/shared/history.js:39`).
pub fn normalize_tokscale_model_component_summary(
    summary: Value,
    rows: Value,
) -> Result<Value, String> {
    if get(&summary, "perModel").is_none() {
        return Ok(summary);
    }
    let mut renames: Vec<(String, String)> = vec![];
    if let Value::Array(list) = &rows {
        for row in list {
            let model = {
                let raw = get(row, "modelId")
                    .or_else(|| get(row, "model"))
                    .or_else(|| get(row, "model_id"))
                    .cloned()
                    .unwrap_or(Value::String(String::from("unknown")));
                if raw.is_null() || jssemantics::is_undefined(&raw) {
                    String::from("unknown")
                } else {
                    jssemantics::string_convert(&raw)
                }
            };
            let canonical_value = normalize_tokscale_model_name_for_client(
                Value::String(model.clone()),
                get(row, "client").cloned().unwrap_or(Value::Null),
            )?;
            let canonical = canonical_value.as_str().unwrap_or("").to_string();
            if let Some((_, existing)) = renames.iter().find(|(m, _)| *m == model) {
                if *existing != canonical {
                    return Ok(Value::Null);
                }
            } else {
                renames.push((model, canonical));
            }
        }
    }
    if !renames.iter().any(|(before, after)| before != after) {
        return Ok(summary);
    }
    let mut per_model = Map::new();
    if let Some(Value::Object(map)) = get(&summary, "perModel") {
        for key in jssemantics::key_order(map.keys().cloned()) {
            let components = &map[&key];
            let renamed = renames
                .iter()
                .find(|(m, _)| *m == key)
                .map(|(_, c)| c.clone())
                .unwrap_or_else(|| key.clone());
            if let Some(previous) = per_model.get(&renamed).cloned() {
                let mut merged = Map::new();
                for field in [
                    "cacheReadTokens",
                    "cacheWriteTokens",
                    "outputTokens",
                    "unclassifiedTokens",
                ] {
                    let sum = num_inner(get(&previous, field).unwrap_or(&Value::Null))
                        + num_inner(get(components, field).unwrap_or(&Value::Null));
                    merged.insert(String::from(field), crate::js::number(sum));
                }
                per_model.insert(renamed, Value::Object(merged));
            } else {
                per_model.insert(renamed, components.clone());
            }
        }
    }
    let mut out = Map::new();
    for (k, v) in jssemantics::spread_entries(&summary) {
        out.insert(k, v);
    }
    out.insert(String::from("perModel"), Value::Object(per_model));
    Ok(Value::Object(out))
}

fn disjoint_reasoning(client: &str) -> bool {
    matches!(
        client,
        "reasonix"
            | "antigravity"
            | "codex"
            | "droid"
            | "dsh"
            | "grok"
            | "gemini"
            | "zcode"
            | "opencode"
            | "muse"
            | "codebuddy"
            | "workbuddy"
            | "cherrystudio"
            | "hermes"
            | "jcode"
            | "junie"
            | "qoder"
            | "qodercn"
    )
}

/// Port of `hasDisjointReasoning` (`src/shared/history.js:103`).
pub fn has_disjoint_reasoning(client: Value) -> Result<Value, String> {
    let canonical = normalize_tokscale_client_name(client)?;
    Ok(Value::Bool(
        canonical.as_str().is_some_and(disjoint_reasoning),
    ))
}

fn canonical_client_string(value: &Value) -> String {
    match normalize_tokscale_client_name(value.clone()) {
        Ok(Value::String(s)) => s,
        _ => String::new(),
    }
}

/// Port of `sumTokens` (`src/shared/history.js:107`).
pub fn sum_tokens(breakdown: Value, client: Option<Value>) -> Result<Value, String> {
    if !is_object(&breakdown) {
        return Ok(crate::js::number(0.0));
    }
    let client_name = client
        .as_ref()
        .map(canonical_client_string)
        .unwrap_or_default();
    let total = num_inner(get(&breakdown, "input").unwrap_or(&Value::Null))
        + num_inner(get(&breakdown, "output").unwrap_or(&Value::Null))
        + num_inner(get(&breakdown, "cacheRead").unwrap_or(&Value::Null))
        + num_inner(get(&breakdown, "cacheWrite").unwrap_or(&Value::Null))
        + if disjoint_reasoning(&client_name) {
            num_inner(get(&breakdown, "reasoning").unwrap_or(&Value::Null))
        } else {
            0.0
        };
    Ok(crate::js::number(total))
}

/// Port of `sumOutputTokens` (`src/shared/history.js:114`).
pub fn sum_output_tokens(breakdown: Value, client: Option<Value>) -> Result<Value, String> {
    if !is_object(&breakdown) {
        return Ok(crate::js::number(0.0));
    }
    let client_name = client
        .as_ref()
        .map(canonical_client_string)
        .unwrap_or_default();
    let total = num_inner(get(&breakdown, "output").unwrap_or(&Value::Null))
        + if disjoint_reasoning(&client_name) {
            num_inner(get(&breakdown, "reasoning").unwrap_or(&Value::Null))
        } else {
            0.0
        };
    Ok(crate::js::number(total))
}

// The original takes {tokens, unpricedTokens}; compute properly.
fn unpriced_for(tokens: f64, unpriced_raw: &Value) -> f64 {
    tokens
        .max(0.0)
        .min(crate::js::math_round(num_inner(unpriced_raw).max(0.0)))
}

fn unpriced_row(value: &Value) -> f64 {
    let tokens = num_inner(get(value, "tokens").unwrap_or(&Value::Null));
    tokens.max(0.0).min(crate::js::math_round(
        num_inner(get(value, "unpricedTokens").unwrap_or(&Value::Null)).max(0.0),
    ))
}

fn add_unpriced(target: &mut Map<String, Value>, tokens: f64, unpriced_raw: &Value) {
    let count = unpriced_for(tokens, unpriced_raw);
    if count > 0.0 {
        let current = num_inner(target.get("unpricedTokens").unwrap_or(&Value::Null));
        target.insert(
            String::from("unpricedTokens"),
            crate::js::number(current + count),
        );
    }
}

fn component_values(value: &Value, total_tokens: f64, exact: bool) -> Option<Map<String, Value>> {
    let cache_read = num_inner(get(value, "cacheReadTokens").unwrap_or(&Value::Null)).max(0.0);
    let cache_write = num_inner(get(value, "cacheWriteTokens").unwrap_or(&Value::Null)).max(0.0);
    let output = num_inner(get(value, "outputTokens").unwrap_or(&Value::Null)).max(0.0);
    if cache_read + cache_write + output > total_tokens {
        return None;
    }
    let remainder = total_tokens - cache_read - cache_write - output;
    let explicit = get(value, "unclassifiedTokens");
    let raw_unclassified = if let Some(v) = explicit.filter(|v| !jssemantics::is_undefined(v)) {
        num_inner(v)
    } else if exact {
        0.0
    } else {
        remainder
    };
    let unclassified = remainder.min(raw_unclassified.max(0.0));
    let mut out = Map::new();
    out.insert(
        String::from("cacheReadTokens"),
        crate::js::number(cache_read),
    );
    out.insert(
        String::from("cacheWriteTokens"),
        crate::js::number(cache_write),
    );
    out.insert(String::from("outputTokens"), crate::js::number(output));
    out.insert(
        String::from("unclassifiedTokens"),
        crate::js::number(unclassified),
    );
    Some(out)
}

type ComponentSummaryParts = (Map<String, Value>, Map<String, Value>, Map<String, Value>);

fn apply_component_summary(
    summary: &Value,
    total_tokens: f64,
    per_client: &Map<String, Value>,
    per_model: &Map<String, Value>,
) -> Option<ComponentSummaryParts> {
    if !is_object(summary) {
        return None;
    }
    let exact = get(summary, "tokenComponentsAvailable") == Some(&Value::Bool(true));
    let totals = component_values(summary, total_tokens, exact)?;
    let mut clients = Map::new();
    for key in jssemantics::key_order(per_client.keys().cloned()) {
        let value = &per_client[&key];
        let entry_tokens = num_inner(get(value, "tokens").unwrap_or(&Value::Null));
        let sub = get(summary, "perClient")
            .and_then(|pc| get(pc, &key))
            .cloned()
            .unwrap_or(Value::Null);
        let components = component_values(&sub, entry_tokens, exact)?;
        clients.insert(key, Value::Object(components));
    }
    let mut models = Map::new();
    for key in jssemantics::key_order(per_model.keys().cloned()) {
        let value = &per_model[&key];
        let entry_tokens = num_inner(get(value, "tokens").unwrap_or(&Value::Null));
        let sub = get(summary, "perModel")
            .and_then(|pm| get(pm, &key))
            .cloned()
            .unwrap_or(Value::Null);
        let components = component_values(&sub, entry_tokens, exact)?;
        models.insert(key, Value::Object(components));
    }
    Some((totals, clients, models))
}

fn set_if_positive(target: &mut Map<String, Value>, field: &str, amount: f64) {
    if amount > 0.0 {
        let current = num_inner(target.get(field).unwrap_or(&Value::Null));
        target.insert(String::from(field), crate::js::number(current + amount));
    }
}

fn bump(target: &mut Map<String, Value>, field: &str, amount: f64) {
    let current = num_inner(target.get(field).unwrap_or(&Value::Null));
    target.insert(String::from(field), crate::js::number(current + amount));
}

/// Port of `parseGraphResult` (`src/shared/history.js:159`).
pub fn parse_graph_result(raw: Value) -> Result<Value, String> {
    let mut contributions: Vec<Value> = vec![];
    let rows = match get(&raw, "contributions") {
        Some(Value::Array(list)) => list.clone(),
        _ => vec![],
    };
    for row in &rows {
        if !truthy(row) || !is_object(row) {
            continue;
        }
        let date_raw = get(row, "date").cloned().unwrap_or(Value::Null);
        let date_string = if truthy(&date_raw) {
            jssemantics::string_convert(&date_raw)
        } else {
            String::new()
        };
        let date = utf16_slice(&date_string, 0, 10);
        if date.is_empty() {
            continue;
        }
        let mut per_client: Map<String, Value> = Map::new();
        let mut per_model: Map<String, Value> = Map::new();
        let mut tokens = 0.0;
        let mut cost = 0.0;
        let mut unpriced_tokens = 0.0;
        let mut messages = 0.0;
        let mut cache_read_tokens = 0.0;
        let mut cache_write_tokens = 0.0;
        let mut output_tokens = 0.0;
        let mut unclassified_tokens = 0.0;
        let mut components_available = true;
        let client_rows = match get(row, "clients") {
            Some(Value::Array(list)) => list.clone(),
            _ => vec![],
        };
        for c in &client_rows {
            if !truthy(c) || !is_object(c) {
                continue;
            }
            let client = canonical_client_string(&get(c, "client").cloned().unwrap_or(Value::Null));
            let client = if client.is_empty() {
                String::from("unknown")
            } else {
                client
            };
            let model_raw = get(c, "modelId")
                .or_else(|| get(c, "model"))
                .or_else(|| get(c, "model_id"))
                .cloned()
                .unwrap_or(Value::String(String::from("unknown")));
            let model_value =
                normalize_tokscale_model_name_for_client(model_raw, Value::String(client.clone()))?;
            let model = model_value.as_str().unwrap_or("unknown").to_string();
            let breakdown = get(c, "tokens").cloned().unwrap_or(Value::Null);
            let t = match sum_tokens(breakdown.clone(), Some(Value::String(client.clone())))? {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                _ => 0.0,
            };
            let cst = num_inner(get(c, "cost").unwrap_or(&Value::Null));
            let unpriced =
                unpriced_for(t, &get(c, "unpricedTokens").cloned().unwrap_or(Value::Null));
            let cache_read = {
                let camel = get(&breakdown, "cacheRead");
                let snake = get(&breakdown, "cache_read");
                num_inner(camel.or(snake).unwrap_or(&Value::Null))
            };
            let cache_write = {
                let camel = get(&breakdown, "cacheWrite");
                let snake = get(&breakdown, "cache_write");
                num_inner(camel.or(snake).unwrap_or(&Value::Null))
            };
            let output = match sum_output_tokens(breakdown, Some(Value::String(client.clone())))? {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                _ => 0.0,
            };
            let row_components_available =
                get(c, "tokenComponentsAvailable") != Some(&Value::Bool(false));
            let explicit_unclassified =
                own(c, "unclassifiedTokens") || own(c, "unclassified_tokens");
            let unclassified = {
                let upper = t;
                let candidate = if explicit_unclassified {
                    let camel = get(c, "unclassifiedTokens");
                    let snake = get(c, "unclassified_tokens");
                    num_inner(camel.or(snake).unwrap_or(&Value::Null))
                } else if t > 0.0 && !row_components_available {
                    t
                } else {
                    0.0
                };
                upper.min(candidate.max(0.0))
            };
            let msg = if client.trim().to_lowercase() == "reasonix" {
                0.0
            } else {
                num_inner(get(c, "messages").unwrap_or(&Value::Null))
            };
            tokens += t;
            cost += cst;
            unpriced_tokens += unpriced;
            messages += msg;
            cache_read_tokens += cache_read;
            cache_write_tokens += cache_write;
            output_tokens += output;
            unclassified_tokens += unclassified;
            components_available = components_available
                && (t == 0.0 || (row_components_available && unclassified == 0.0));

            if !per_client.contains_key(&client) {
                let mut fresh = Map::new();
                fresh.insert(String::from("tokens"), crate::js::number(0.0));
                fresh.insert(String::from("cost"), crate::js::number(0.0));
                fresh.insert(String::from("messages"), crate::js::number(0.0));
                fresh.insert(String::from("unclassifiedTokens"), crate::js::number(0.0));
                per_client.insert(client.clone(), Value::Object(fresh));
            }
            if let Some(Value::Object(pc)) = per_client.get_mut(&client) {
                bump(pc, "tokens", t);
                bump(pc, "cost", cst);
                bump(pc, "messages", msg);
                add_unpriced(
                    pc,
                    t,
                    &get(c, "unpricedTokens").cloned().unwrap_or(Value::Null),
                );
                set_if_positive(pc, "cacheReadTokens", cache_read);
                set_if_positive(pc, "cacheWriteTokens", cache_write);
                set_if_positive(pc, "outputTokens", output);
                bump(pc, "unclassifiedTokens", unclassified);
            }
            if !per_model.contains_key(&model) {
                let mut fresh = Map::new();
                fresh.insert(String::from("tokens"), crate::js::number(0.0));
                fresh.insert(String::from("cost"), crate::js::number(0.0));
                fresh.insert(String::from("unclassifiedTokens"), crate::js::number(0.0));
                per_model.insert(model.clone(), Value::Object(fresh));
            }
            if let Some(Value::Object(pm)) = per_model.get_mut(&model) {
                bump(pm, "tokens", t);
                bump(pm, "cost", cst);
                add_unpriced(
                    pm,
                    t,
                    &get(c, "unpricedTokens").cloned().unwrap_or(Value::Null),
                );
                set_if_positive(pm, "cacheReadTokens", cache_read);
                set_if_positive(pm, "cacheWriteTokens", cache_write);
                set_if_positive(pm, "outputTokens", output);
                bump(pm, "unclassifiedTokens", unclassified);
            }
        }
        let normalized_summary = normalize_tokscale_model_component_summary(
            get(row, "tokenComponentSummary")
                .cloned()
                .unwrap_or(Value::Null),
            Value::Array(client_rows),
        )?;
        let component_summary = if normalized_summary.is_null() {
            None
        } else {
            apply_component_summary(&normalized_summary, tokens, &per_client, &per_model)
        };
        if let Some((totals, clients, models)) = component_summary {
            cache_read_tokens = num_inner(totals.get("cacheReadTokens").unwrap_or(&Value::Null));
            cache_write_tokens = num_inner(totals.get("cacheWriteTokens").unwrap_or(&Value::Null));
            output_tokens = num_inner(totals.get("outputTokens").unwrap_or(&Value::Null));
            unclassified_tokens =
                num_inner(totals.get("unclassifiedTokens").unwrap_or(&Value::Null));
            components_available = unclassified_tokens == 0.0;
            for key in jssemantics::key_order(per_client.keys().cloned()) {
                if let Some(client_components) = clients.get(&key)
                    && let Some(Value::Object(value)) = per_client.get_mut(&key)
                {
                    for field in [
                        "cacheReadTokens",
                        "cacheWriteTokens",
                        "outputTokens",
                        "unclassifiedTokens",
                    ] {
                        value.insert(
                            String::from(field),
                            client_components.get(field).cloned().unwrap_or(Value::Null),
                        );
                    }
                    let unclassified_value = num_inner(
                        client_components
                            .get("unclassifiedTokens")
                            .unwrap_or(&Value::Null),
                    );
                    components_available = components_available && unclassified_value == 0.0;
                }
            }
            for key in jssemantics::key_order(per_model.keys().cloned()) {
                if let Some(model_components) = models.get(&key)
                    && let Some(Value::Object(value)) = per_model.get_mut(&key)
                {
                    for field in [
                        "cacheReadTokens",
                        "cacheWriteTokens",
                        "outputTokens",
                        "unclassifiedTokens",
                    ] {
                        value.insert(
                            String::from(field),
                            model_components.get(field).cloned().unwrap_or(Value::Null),
                        );
                    }
                    let unclassified_value = num_inner(
                        model_components
                            .get("unclassifiedTokens")
                            .unwrap_or(&Value::Null),
                    );
                    components_available = components_available && unclassified_value == 0.0;
                }
            }
        }
        let mut entry = Map::new();
        entry.insert(String::from("date"), Value::String(date));
        entry.insert(String::from("tokens"), crate::js::number(tokens));
        entry.insert(String::from("cost"), crate::js::number(cost));
        if unpriced_tokens > 0.0 {
            entry.insert(
                String::from("unpricedTokens"),
                crate::js::number(unpriced_tokens),
            );
        }
        entry.insert(String::from("messages"), crate::js::number(messages));
        entry.insert(
            String::from("cacheReadTokens"),
            crate::js::number(cache_read_tokens),
        );
        entry.insert(
            String::from("cacheWriteTokens"),
            crate::js::number(cache_write_tokens),
        );
        entry.insert(
            String::from("outputTokens"),
            crate::js::number(output_tokens),
        );
        entry.insert(
            String::from("unclassifiedTokens"),
            crate::js::number(unclassified_tokens),
        );
        entry.insert(
            String::from("tokenComponentsAvailable"),
            Value::Bool(components_available),
        );
        let active_time = {
            let camel = get(row, "activeTimeMs");
            let snake = get(row, "active_time_ms");
            num_inner(camel.or(snake).unwrap_or(&Value::Null))
        };
        entry.insert(String::from("activeTimeMs"), crate::js::number(active_time));
        entry.insert(String::from("perClient"), Value::Object(per_client));
        entry.insert(String::from("perModel"), Value::Object(per_model));
        contributions.push(Value::Object(entry));
    }
    let time_metrics = {
        let camel = get(&raw, "timeMetrics");
        let snake = get(&raw, "time_metrics");
        normalize_time_metrics(camel.or(snake).cloned().unwrap_or(Value::Null))
    };
    let mut out = Map::new();
    out.insert(String::from("contributions"), Value::Array(contributions));
    if let Some(metrics) = time_metrics {
        out.insert(String::from("timeMetrics"), metrics);
    }
    Ok(Value::Object(out))
}

fn normalize_time_metrics(value: Value) -> Option<Value> {
    if !truthy(&value) || !is_object(&value) {
        return None;
    }
    let mut out = Map::new();
    let pick = |camel: &str, snake: &str| {
        let camel_value = get(&value, camel);
        let snake_value = get(&value, snake);
        num_inner(camel_value.or(snake_value).unwrap_or(&Value::Null))
    };
    out.insert(
        String::from("totalActiveTimeMs"),
        crate::js::number(pick("totalActiveTimeMs", "total_active_time_ms")),
    );
    out.insert(
        String::from("longestContinuousMs"),
        crate::js::number(pick("longestContinuousMs", "longest_continuous_ms")),
    );
    out.insert(
        String::from("maxConcurrentSessions"),
        crate::js::number(pick("maxConcurrentSessions", "max_concurrent_sessions")),
    );
    out.insert(
        String::from("sessionCount"),
        crate::js::number(pick("sessionCount", "session_count")),
    );
    Some(Value::Object(out))
}

fn intensity_bucket(value: f64, max: f64) -> f64 {
    if max <= 0.0 {
        return 0.0;
    }
    let ratio = value / max;
    if ratio >= 0.75 {
        4.0
    } else if ratio >= 0.5 {
        3.0
    } else if ratio >= 0.25 {
        2.0
    } else if ratio > 0.0 {
        1.0
    } else {
        0.0
    }
}

/// Port of `computeIntensities` (`src/shared/history.js:277`).
pub fn compute_intensities(days: Value) -> Result<Value, String> {
    let Value::Array(list) = days else {
        return Ok(Value::Array(vec![]));
    };
    let mut max_tokens = 0.0f64;
    let mut max_cost = 0.0f64;
    for d in &list {
        if d.is_null() {
            return Err(String::from(
                "Cannot read properties of null (reading 'tokens')",
            ));
        }
        if jssemantics::is_undefined(d) {
            return Err(String::from(
                "Cannot read properties of undefined (reading 'tokens')",
            ));
        }
        max_tokens = max_tokens.max(num_inner(get(d, "tokens").unwrap_or(&Value::Null)));
        max_cost = max_cost.max(num_inner(get(d, "cost").unwrap_or(&Value::Null)));
    }
    let mut out = vec![];
    for d in &list {
        if let Value::Object(map) = d {
            let mut copy = map.clone();
            let token_intensity = intensity_bucket(
                num_inner(get(d, "tokens").unwrap_or(&Value::Null)),
                max_tokens,
            );
            let cost_intensity =
                intensity_bucket(num_inner(get(d, "cost").unwrap_or(&Value::Null)), max_cost);
            copy.insert(
                String::from("tokenIntensity"),
                crate::js::number(token_intensity),
            );
            copy.insert(
                String::from("costIntensity"),
                crate::js::number(cost_intensity),
            );
            copy.insert(String::from("intensity"), crate::js::number(cost_intensity));
            out.push(Value::Object(copy));
        } else {
            let description = match d {
                Value::String(s) => format!("string '{s}'"),
                Value::Number(_) => format!(
                    "number '{}'",
                    jssemantics::number_to_string(jssemantics::to_number(d))
                ),
                Value::Bool(b) => format!("boolean '{}'", if *b { "true" } else { "false" }),
                _ => String::from("value"),
            };
            return Err(format!(
                "Cannot create property 'tokenIntensity' on {description}"
            ));
        }
    }
    Ok(Value::Array(out))
}

fn ms_of_iso_day(key: &str) -> Option<i64> {
    let iso = format!("{key}T00:00:00Z");
    jssemantics::parse_iso_ms(&iso)
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let secs_of_day = ms.rem_euclid(86_400_000) / 1000;
    let millis = ms.rem_euclid(1000);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = secs_of_day % 3600 / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Port of `dayKeyAddDays` (`src/shared/history.js:289`).
pub fn day_key_add_days(key: Value, delta: Value) -> Result<Value, String> {
    let key_string = jssemantics::string_convert(&key);
    let delta_num = jssemantics::to_number(&delta);
    let base = match ms_of_iso_day(&key_string) {
        Some(ms) => ms as f64,
        None => f64::NAN,
    } + delta_num * 86_400_000.0;
    if !base.is_finite() || base.abs() > 8_640_000_000_000_000.0 {
        return Err(String::from("Invalid time value")); // recorded-literal: V8 RangeError text for `new Date(NaN).toISOString()`.
    }
    let ms = base as i64;
    Ok(Value::String(utf16_slice(&iso_from_ms(ms), 0, 10)))
}

fn local_day_key_now() -> String {
    let now = jiff::Zoned::now();
    format!(
        "{:04}-{:02}-{:02}",
        now.year(),
        now.month() as u8,
        now.day() as u8
    )
}

/// Port of `computeStreaks` (`src/shared/history.js:306`).
pub fn compute_streaks(days: Value, today_key: Value) -> Result<Value, String> {
    let mut active: Vec<String> = vec![];
    if let Value::Array(list) = &days {
        for d in list {
            if num_inner(get(d, "tokens").unwrap_or(&Value::Null)) > 0.0 {
                let raw = get(d, "date").cloned().unwrap_or(Value::Null);
                let text = jssemantics::string_convert(&raw);
                let key = utf16_slice(&text, 0, 10);
                if !active.contains(&key) {
                    active.push(key);
                }
            }
        }
    }
    let today_raw = jssemantics::string_convert(&today_key);
    let mut cursor = utf16_slice(&today_raw, 0, 10);
    let mut current_streak: f64 = 0.0;
    while active.contains(&cursor) {
        current_streak += 1.0;
        cursor = match day_key_add_days(Value::String(cursor.clone()), crate::js::number(-1.0))? {
            Value::String(s) => s,
            _ => break,
        };
    }
    let mut sorted = active.clone();
    sorted.sort();
    let mut longest_streak: f64 = 0.0;
    let mut run: f64 = 0.0;
    let mut prev: Option<String> = None;
    for key in &sorted {
        let consecutive = match &prev {
            Some(p) => {
                let next = day_key_add_days(Value::String(p.clone()), crate::js::number(1.0))?;
                matches!(next, Value::String(ref s) if s == key)
            }
            None => false,
        };
        run = if consecutive { run + 1.0 } else { 1.0 };
        longest_streak = longest_streak.max(run);
        prev = Some(key.clone());
    }
    let mut out = Map::new();
    out.insert(
        String::from("currentStreak"),
        crate::js::number(current_streak),
    );
    out.insert(
        String::from("longestStreak"),
        crate::js::number(longest_streak),
    );
    Ok(Value::Object(out))
}

fn unclassified_tokens_for(value: &Value) -> f64 {
    if !truthy(value) || !is_object(value) {
        return 0.0;
    }
    if own(value, "unclassifiedTokens") {
        let tokens = num_inner(get(value, "tokens").unwrap_or(&Value::Null));
        return tokens
            .max(0.0)
            .min(num_inner(get(value, "unclassifiedTokens").unwrap_or(&Value::Null)).max(0.0));
    }
    if get(value, "tokenComponentsAvailable") == Some(&Value::Bool(true)) {
        0.0
    } else {
        num_inner(get(value, "tokens").unwrap_or(&Value::Null)).max(0.0)
    }
}

fn add_unpriced_row(target: &mut Map<String, Value>, source: &Value) {
    let count = unpriced_row(source);
    if count > 0.0 {
        let current = num_inner(target.get("unpricedTokens").unwrap_or(&Value::Null));
        target.insert(
            String::from("unpricedTokens"),
            crate::js::number(current + count),
        );
    }
}

fn add_per_client(target: &mut Map<String, Value>, source: &Value, include_components: bool) {
    if let Some(Value::Object(map)) = if is_object(source) {
        Some(source)
    } else {
        None
    } {
        for raw_client in jssemantics::key_order(map.keys().cloned()) {
            let v = &map[&raw_client];
            let client = {
                let canonical = canonical_client_string(&Value::String(raw_client.clone()));
                if canonical.is_empty() {
                    raw_client.clone()
                } else {
                    canonical
                }
            };
            if !target.contains_key(&client) {
                let mut fresh = Map::new();
                fresh.insert(String::from("tokens"), crate::js::number(0.0));
                fresh.insert(String::from("cost"), crate::js::number(0.0));
                fresh.insert(String::from("messages"), crate::js::number(0.0));
                target.insert(client.clone(), Value::Object(fresh));
            }
            if let Some(Value::Object(t)) = target.get_mut(&client) {
                bump(
                    t,
                    "tokens",
                    num_inner(get(v, "tokens").unwrap_or(&Value::Null)),
                );
                bump(t, "cost", num_inner(get(v, "cost").unwrap_or(&Value::Null)));
                bump(
                    t,
                    "messages",
                    num_inner(get(v, "messages").unwrap_or(&Value::Null)),
                );
                add_unpriced_row(t, v);
                if include_components {
                    let cr = num_inner(get(v, "cacheReadTokens").unwrap_or(&Value::Null));
                    let cw = num_inner(get(v, "cacheWriteTokens").unwrap_or(&Value::Null));
                    let op = num_inner(get(v, "outputTokens").unwrap_or(&Value::Null));
                    if cr > 0.0 {
                        bump(t, "cacheReadTokens", cr);
                    }
                    if cw > 0.0 {
                        bump(t, "cacheWriteTokens", cw);
                    }
                    if op > 0.0 {
                        bump(t, "outputTokens", op);
                    }
                    bump(t, "unclassifiedTokens", unclassified_tokens_for(v));
                }
            }
        }
    }
}

fn add_per_model(target: &mut Map<String, Value>, source: &Value, include_components: bool) {
    if let Some(Value::Object(map)) = if is_object(source) {
        Some(source)
    } else {
        None
    } {
        for model in jssemantics::key_order(map.keys().cloned()) {
            let v = &map[&model];
            if !target.contains_key(&model) {
                let mut fresh = Map::new();
                fresh.insert(String::from("tokens"), crate::js::number(0.0));
                fresh.insert(String::from("cost"), crate::js::number(0.0));
                target.insert(model.clone(), Value::Object(fresh));
            }
            if let Some(Value::Object(t)) = target.get_mut(&model) {
                bump(
                    t,
                    "tokens",
                    num_inner(get(v, "tokens").unwrap_or(&Value::Null)),
                );
                bump(t, "cost", num_inner(get(v, "cost").unwrap_or(&Value::Null)));
                add_unpriced_row(t, v);
                if include_components {
                    let cr = num_inner(get(v, "cacheReadTokens").unwrap_or(&Value::Null));
                    let cw = num_inner(get(v, "cacheWriteTokens").unwrap_or(&Value::Null));
                    let op = num_inner(get(v, "outputTokens").unwrap_or(&Value::Null));
                    if cr > 0.0 {
                        bump(t, "cacheReadTokens", cr);
                    }
                    if cw > 0.0 {
                        bump(t, "cacheWriteTokens", cw);
                    }
                    if op > 0.0 {
                        bump(t, "outputTokens", op);
                    }
                    bump(t, "unclassifiedTokens", unclassified_tokens_for(v));
                }
            }
        }
    }
}

fn compact_daily_totals(days: &[Value]) -> Vec<Value> {
    let mut by_date: Vec<(String, Map<String, Value>)> = vec![];
    for day in days {
        let raw = get(day, "date").cloned().unwrap_or(Value::Null);
        let date_string = if truthy(&raw) {
            jssemantics::string_convert(&raw)
        } else {
            String::new()
        };
        let date = utf16_slice(&date_string, 0, 10);
        if date.is_empty() {
            continue;
        }
        let index = match by_date.iter().position(|(k, _)| *k == date) {
            Some(i) => i,
            None => {
                let mut fresh = Map::new();
                fresh.insert(String::from("date"), Value::String(date.clone()));
                fresh.insert(String::from("tokens"), crate::js::number(0.0));
                fresh.insert(String::from("cost"), crate::js::number(0.0));
                fresh.insert(String::from("activeTimeMs"), crate::js::number(0.0));
                by_date.push((date.clone(), fresh));
                by_date.len() - 1
            }
        };
        let current = &mut by_date[index].1;
        bump(
            current,
            "tokens",
            num_inner(get(day, "tokens").unwrap_or(&Value::Null)),
        );
        bump(
            current,
            "cost",
            num_inner(get(day, "cost").unwrap_or(&Value::Null)),
        );
        bump(
            current,
            "activeTimeMs",
            num_inner(get(day, "activeTimeMs").unwrap_or(&Value::Null)),
        );
    }
    by_date.sort_by(|a, b| a.0.cmp(&b.0));
    by_date.into_iter().map(|(_, v)| Value::Object(v)).collect()
}

/// Port of `monthlyRollup` (`src/shared/history.js:415`).
pub fn monthly_rollup(days: Value) -> Result<Value, String> {
    let list = if let Value::Array(items) = &days {
        items.clone()
    } else {
        vec![]
    };
    let mut by_month: Vec<(String, Map<String, Value>)> = vec![];
    for d in &list {
        if d.is_null() {
            return Err(String::from(
                "Cannot read properties of null (reading 'date')",
            ));
        }
        if jssemantics::is_undefined(d) {
            return Err(String::from(
                "Cannot read properties of undefined (reading 'date')",
            ));
        }
        let raw = match get(d, "date") {
            Some(v) => v.clone(),
            None => crate::js::undefined(),
        };
        let month = utf16_slice(&jssemantics::string_convert(&raw), 0, 7);
        if month.encode_utf16().count() != 7 {
            continue;
        }
        let index = match by_month.iter().position(|(k, _)| *k == month) {
            Some(i) => i,
            None => {
                let mut fresh = Map::new();
                fresh.insert(String::from("month"), Value::String(month.clone()));
                fresh.insert(String::from("tokens"), crate::js::number(0.0));
                fresh.insert(String::from("cost"), crate::js::number(0.0));
                fresh.insert(String::from("activeTimeMs"), crate::js::number(0.0));
                fresh.insert(String::from("perClient"), Value::Object(Map::new()));
                fresh.insert(String::from("perModel"), Value::Object(Map::new()));
                by_month.push((month.clone(), fresh));
                by_month.len() - 1
            }
        };
        let entry = &mut by_month[index].1;
        bump(
            entry,
            "tokens",
            num_inner(get(d, "tokens").unwrap_or(&Value::Null)),
        );
        bump(
            entry,
            "cost",
            num_inner(get(d, "cost").unwrap_or(&Value::Null)),
        );
        bump(
            entry,
            "activeTimeMs",
            num_inner(get(d, "activeTimeMs").unwrap_or(&Value::Null)),
        );
        add_unpriced_row(entry, d);
        let per_client_source = get(d, "perClient").cloned().unwrap_or(Value::Null);
        let per_model_source = get(d, "perModel").cloned().unwrap_or(Value::Null);
        if let Some(Value::Object(pc)) = entry.get_mut("perClient") {
            add_per_client(pc, &per_client_source, false);
        }
        if let Some(Value::Object(pm)) = entry.get_mut("perModel") {
            add_per_model(pm, &per_model_source, false);
        }
    }
    by_month.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(Value::Array(
        by_month
            .into_iter()
            .map(|(_, v)| Value::Object(v))
            .collect(),
    ))
}

const DEFAULT_CAP_DAYS: f64 = 370.0;

fn rolling_daily_window(
    days: &[Value],
    today_key: &str,
    cap_days: f64,
) -> Result<Vec<Value>, String> {
    let count = num_inner(&crate::js::number(cap_days)).floor().max(0.0);
    if count == 0.0 {
        return Ok(vec![]);
    }
    let start_key = match day_key_add_days(
        Value::String(String::from(today_key)),
        crate::js::number(-(count - 1.0)),
    )? {
        Value::String(s) => s,
        _ => return Ok(vec![]),
    };
    Ok(days
        .iter()
        .filter(|d| {
            let raw = get(d, "date").cloned().unwrap_or(Value::Null);
            let date_string = if truthy(&raw) {
                jssemantics::string_convert(&raw)
            } else {
                String::new()
            };
            let key = utf16_slice(&date_string, 0, 10);
            key >= start_key && key.as_str() <= today_key
        })
        .cloned()
        .collect())
}

fn favorite_model_of(contributions: &[Value]) -> String {
    let mut totals: Vec<(String, f64)> = vec![];
    for d in contributions {
        if let Some(Value::Object(per_model)) = get(d, "perModel") {
            for key in jssemantics::key_order(per_model.keys().cloned()) {
                let tokens = num_inner(get(&per_model[&key], "tokens").unwrap_or(&Value::Null));
                match totals.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, v)) => *v += tokens,
                    None => totals.push((key, tokens)),
                }
            }
        }
    }
    let mut best = String::new();
    let mut best_tokens = -1.0;
    for (model, t) in &totals {
        if *t > best_tokens {
            best = model.clone();
            best_tokens = *t;
        }
    }
    best
}

fn sort_by_date(list: &mut [Value]) {
    list.sort_by(|a, b| {
        let da = get(a, "date").and_then(Value::as_str).unwrap_or("");
        let db = get(b, "date").and_then(Value::as_str).unwrap_or("");
        da.cmp(db)
    });
}

fn option_number(options: &Value, key: &str) -> Option<f64> {
    get(options, key).and_then(|v| {
        let n = jssemantics::to_number(v);
        if matches!(v, Value::Number(_)) && n.is_finite() {
            Some(n)
        } else {
            None
        }
    })
}

/// Port of `normalizeHistory` (`src/shared/history.js:454`).
pub fn normalize_history(graph_data: Value, options: Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'capDays')", // recorded-literal: V8 TypeError text for property access on null.
        ));
    }
    let options = if jssemantics::is_undefined(&options) {
        Value::Object(Map::new())
    } else {
        options
    };
    let cap_days = option_number(&options, "capDays").unwrap_or(DEFAULT_CAP_DAYS);
    let today_key = {
        let raw = get(&options, "todayKey").cloned().unwrap_or(Value::Null);
        let text = if truthy(&raw) {
            jssemantics::string_convert(&raw)
        } else {
            local_day_key_now()
        };
        utf16_slice(&text, 0, 10)
    };
    let mut full: Vec<Value> = match get(&graph_data, "contributions") {
        Some(Value::Array(list)) if truthy(&graph_data) => list.clone(),
        _ => vec![],
    };
    sort_by_date(&mut full);
    let daily_totals = compact_daily_totals(&full);
    let window = rolling_daily_window(&full, &today_key, cap_days)?;
    let daily_value = compute_intensities(Value::Array(window))?;
    let daily = if let Value::Array(items) = daily_value {
        items
    } else {
        vec![]
    };
    let monthly_value = monthly_rollup(Value::Array(full.clone()))?;
    let monthly = if let Value::Array(items) = monthly_value {
        items
    } else {
        vec![]
    };
    let total_tokens: f64 = full
        .iter()
        .map(|d| num_inner(get(d, "tokens").unwrap_or(&Value::Null)))
        .fold(0.0f64, |a, b| a + b);
    let total_cost: f64 = full
        .iter()
        .map(|d| num_inner(get(d, "cost").unwrap_or(&Value::Null)))
        .fold(0.0f64, |a, b| a + b);
    let unpriced: f64 = full.iter().map(unpriced_row).fold(0.0f64, |a, b| a + b);
    let messages: f64 = full
        .iter()
        .map(|d| num_inner(get(d, "messages").unwrap_or(&Value::Null)))
        .fold(0.0f64, |a, b| a + b);
    let active_days = daily_totals
        .iter()
        .filter(|d| num_inner(get(d, "tokens").unwrap_or(&Value::Null)) > 0.0)
        .count() as f64;
    let peak_day = daily_totals.iter().fold(0.0f64, |m, d| {
        m.max(num_inner(get(d, "tokens").unwrap_or(&Value::Null)))
    });
    let streaks = compute_streaks(
        Value::Array(daily_totals.clone()),
        Value::String(today_key.clone()),
    )?;
    let time_metrics = normalize_time_metrics(
        get(&graph_data, "timeMetrics")
            .cloned()
            .unwrap_or(Value::Null),
    );
    let active_time = match &time_metrics {
        Some(metrics) => num_inner(get(metrics, "totalActiveTimeMs").unwrap_or(&Value::Null)),
        None => daily_totals
            .iter()
            .map(|d| num_inner(get(d, "activeTimeMs").unwrap_or(&Value::Null)))
            .fold(0.0f64, |a, b| a + b),
    };
    let mut summary = Map::new();
    summary.insert(String::from("totalTokens"), crate::js::number(total_tokens));
    summary.insert(String::from("totalCost"), crate::js::number(total_cost));
    summary.insert(String::from("activeDays"), crate::js::number(active_days));
    summary.insert(String::from("activeDaysComplete"), Value::Bool(true));
    summary.insert(
        String::from("currentStreak"),
        get(&streaks, "currentStreak")
            .cloned()
            .unwrap_or(Value::Null),
    );
    summary.insert(
        String::from("longestStreak"),
        get(&streaks, "longestStreak")
            .cloned()
            .unwrap_or(Value::Null),
    );
    if unpriced > 0.0 {
        summary.insert(String::from("unpricedTokens"), crate::js::number(unpriced));
    }
    summary.insert(String::from("peakDayTokens"), crate::js::number(peak_day));
    summary.insert(
        String::from("favoriteModel"),
        Value::String(favorite_model_of(&full)),
    );
    summary.insert(String::from("messages"), crate::js::number(messages));
    summary.insert(String::from("activeTimeMs"), crate::js::number(active_time));
    if let Some(metrics) = time_metrics {
        summary.insert(String::from("timeMetrics"), metrics);
    }
    let mut out = Map::new();
    out.insert(String::from("daily"), Value::Array(daily));
    out.insert(String::from("dailyTotals"), Value::Array(daily_totals));
    out.insert(String::from("monthly"), Value::Array(monthly));
    out.insert(String::from("summary"), Value::Object(summary));
    Ok(Value::Object(out))
}

fn merge_daily_maps_inner(histories: &[Value]) -> Vec<Value> {
    let mut by_date: Vec<(String, Map<String, Value>)> = vec![];
    for h in histories {
        let daily = match get(h, "daily") {
            Some(Value::Array(list)) => list.clone(),
            _ => vec![],
        };
        for d in &daily {
            let date = get(d, "date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let index = match by_date.iter().position(|(k, _)| *k == date) {
                Some(i) => i,
                None => {
                    let mut fresh = Map::new();
                    fresh.insert(String::from("date"), Value::String(date.clone()));
                    for field in [
                        "tokens",
                        "cost",
                        "messages",
                        "activeTimeMs",
                        "cacheReadTokens",
                        "cacheWriteTokens",
                        "outputTokens",
                        "unclassifiedTokens",
                    ] {
                        fresh.insert(String::from(field), crate::js::number(0.0));
                    }
                    fresh.insert(String::from("tokenComponentsAvailable"), Value::Bool(true));
                    fresh.insert(String::from("perClient"), Value::Object(Map::new()));
                    fresh.insert(String::from("perModel"), Value::Object(Map::new()));
                    by_date.push((date.clone(), fresh));
                    by_date.len() - 1
                }
            };
            let cur = &mut by_date[index].1;
            bump(
                cur,
                "tokens",
                num_inner(get(d, "tokens").unwrap_or(&Value::Null)),
            );
            bump(
                cur,
                "cost",
                num_inner(get(d, "cost").unwrap_or(&Value::Null)),
            );
            bump(
                cur,
                "messages",
                num_inner(get(d, "messages").unwrap_or(&Value::Null)),
            );
            bump(
                cur,
                "activeTimeMs",
                num_inner(get(d, "activeTimeMs").unwrap_or(&Value::Null)),
            );
            add_unpriced_row(cur, d);
            bump(
                cur,
                "cacheReadTokens",
                num_inner(get(d, "cacheReadTokens").unwrap_or(&Value::Null)),
            );
            bump(
                cur,
                "cacheWriteTokens",
                num_inner(get(d, "cacheWriteTokens").unwrap_or(&Value::Null)),
            );
            bump(
                cur,
                "outputTokens",
                num_inner(get(d, "outputTokens").unwrap_or(&Value::Null)),
            );
            bump(cur, "unclassifiedTokens", unclassified_tokens_for(d));
            let available = matches!(cur.get("tokenComponentsAvailable"), Some(Value::Bool(true)))
                && get(d, "tokenComponentsAvailable") == Some(&Value::Bool(true));
            cur.insert(
                String::from("tokenComponentsAvailable"),
                Value::Bool(available),
            );
            let pc_source = get(d, "perClient").cloned().unwrap_or(Value::Null);
            let pm_source = get(d, "perModel").cloned().unwrap_or(Value::Null);
            if let Some(Value::Object(pc)) = cur.get_mut("perClient") {
                add_per_client(pc, &pc_source, true);
            }
            if let Some(Value::Object(pm)) = cur.get_mut("perModel") {
                add_per_model(pm, &pm_source, true);
            }
        }
    }
    by_date.sort_by(|a, b| a.0.cmp(&b.0));
    by_date.into_iter().map(|(_, v)| Value::Object(v)).collect()
}

/// Port of `mergeDailyMaps` (`src/shared/history.js:508`).
pub fn merge_daily_maps(histories: Value) -> Result<Value, String> {
    if !truthy(&histories) || (!histories.is_array() && !histories.is_string()) {
        return Err(String::from("histories is not iterable")); // recorded-literal: V8 TypeError text for a non-iterable for-of operand.
    }
    let list = if let Value::Array(items) = &histories {
        items.clone()
    } else {
        vec![]
    };
    Ok(Value::Array(merge_daily_maps_inner(&list)))
}

fn merge_monthly_maps(histories: &[Value]) -> Vec<Value> {
    let mut by_month: Vec<(String, Map<String, Value>)> = vec![];
    for h in histories {
        let monthly = match get(h, "monthly") {
            Some(Value::Array(list)) => list.clone(),
            _ => vec![],
        };
        for m in &monthly {
            let month = get(m, "month")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let index = match by_month.iter().position(|(k, _)| *k == month) {
                Some(i) => i,
                None => {
                    let mut fresh = Map::new();
                    fresh.insert(String::from("month"), Value::String(month.clone()));
                    fresh.insert(String::from("tokens"), crate::js::number(0.0));
                    fresh.insert(String::from("cost"), crate::js::number(0.0));
                    fresh.insert(String::from("activeTimeMs"), crate::js::number(0.0));
                    fresh.insert(String::from("perClient"), Value::Object(Map::new()));
                    fresh.insert(String::from("perModel"), Value::Object(Map::new()));
                    by_month.push((month.clone(), fresh));
                    by_month.len() - 1
                }
            };
            let cur = &mut by_month[index].1;
            bump(
                cur,
                "tokens",
                num_inner(get(m, "tokens").unwrap_or(&Value::Null)),
            );
            bump(
                cur,
                "cost",
                num_inner(get(m, "cost").unwrap_or(&Value::Null)),
            );
            bump(
                cur,
                "activeTimeMs",
                num_inner(get(m, "activeTimeMs").unwrap_or(&Value::Null)),
            );
            add_unpriced_row(cur, m);
            let pc_source = get(m, "perClient").cloned().unwrap_or(Value::Null);
            let pm_source = get(m, "perModel").cloned().unwrap_or(Value::Null);
            if let Some(Value::Object(pc)) = cur.get_mut("perClient") {
                add_per_client(pc, &pc_source, false);
            }
            if let Some(Value::Object(pm)) = cur.get_mut("perModel") {
                add_per_model(pm, &pm_source, false);
            }
        }
    }
    by_month.sort_by(|a, b| a.0.cmp(&b.0));
    by_month
        .into_iter()
        .map(|(_, v)| Value::Object(v))
        .collect()
}

fn merge_daily_total_maps(histories: &[Value]) -> Vec<Value> {
    let mut days = vec![];
    for history in histories {
        if let Some(Value::Array(list)) = get(history, "dailyTotals") {
            days.extend(list.clone());
        }
    }
    compact_daily_totals(&days)
}

/// Port of `mergeHistories` (`src/shared/history.js:555`).
pub fn merge_histories(histories: Value, options: Value) -> Result<Value, String> {
    let list = if let Value::Array(items) = &histories {
        items.clone()
    } else {
        vec![]
    };
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'todayKey')", // recorded-literal: V8 TypeError text for property access on null.
        ));
    }
    let options = if jssemantics::is_undefined(&options) {
        Value::Object(Map::new())
    } else {
        options
    };
    let cap_days = option_number(&options, "capDays").unwrap_or(DEFAULT_CAP_DAYS);
    let today_key = {
        let raw = get(&options, "todayKey").cloned().unwrap_or(Value::Null);
        let text = if truthy(&raw) {
            jssemantics::string_convert(&raw)
        } else {
            local_day_key_now()
        };
        utf16_slice(&text, 0, 10)
    };
    let merged = merge_daily_maps_inner(&list);
    let window = rolling_daily_window(&merged, &today_key, cap_days)?;
    let daily_value = compute_intensities(Value::Array(window))?;
    let daily = if let Value::Array(items) = daily_value {
        items
    } else {
        vec![]
    };
    let monthly = merge_monthly_maps(&list);
    let complete = !list.is_empty()
        && list.iter().all(|history| {
            matches!(get(history, "dailyTotals"), Some(Value::Array(_)))
                && get(history, "summary").and_then(|s| get(s, "activeDaysComplete"))
                    == Some(&Value::Bool(true))
        });
    let daily_totals = if complete {
        Some(merge_daily_total_maps(&list))
    } else {
        None
    };
    let derived: Vec<Value> = daily_totals.clone().unwrap_or_else(|| daily.clone());
    let total_tokens: f64 = monthly
        .iter()
        .map(|m| num_inner(get(m, "tokens").unwrap_or(&Value::Null)))
        .fold(0.0f64, |a, b| a + b);
    let total_cost: f64 = monthly
        .iter()
        .map(|m| num_inner(get(m, "cost").unwrap_or(&Value::Null)))
        .fold(0.0f64, |a, b| a + b);
    let unpriced: f64 = monthly.iter().map(unpriced_row).fold(0.0f64, |a, b| a + b);
    let messages: f64 = monthly
        .iter()
        .map(|m| {
            if let Some(Value::Object(pc)) = get(m, "perClient") {
                pc.values()
                    .map(|v| num_inner(get(v, "messages").unwrap_or(&Value::Null)))
                    .fold(0.0f64, |a, b| a + b)
            } else {
                0.0
            }
        })
        .fold(0.0f64, |a, b| a + b);
    let active_days = derived
        .iter()
        .filter(|d| num_inner(get(d, "tokens").unwrap_or(&Value::Null)) > 0.0)
        .count() as f64;
    let peak_day = derived.iter().fold(0.0f64, |m, d| {
        m.max(num_inner(get(d, "tokens").unwrap_or(&Value::Null)))
    });
    let streaks = compute_streaks(Value::Array(derived.clone()), Value::String(today_key))?;
    let favorite = favorite_model_of(&daily);
    let active_time: f64 = if monthly.is_empty() {
        daily
            .iter()
            .map(|d| num_inner(get(d, "activeTimeMs").unwrap_or(&Value::Null)))
            .fold(0.0f64, |a, b| a + b)
    } else {
        monthly
            .iter()
            .map(|m| num_inner(get(m, "activeTimeMs").unwrap_or(&Value::Null)))
            .fold(0.0f64, |a, b| a + b)
    };
    let mut summary = Map::new();
    summary.insert(String::from("totalTokens"), crate::js::number(total_tokens));
    summary.insert(String::from("totalCost"), crate::js::number(total_cost));
    summary.insert(String::from("activeDays"), crate::js::number(active_days));
    summary.insert(String::from("activeDaysComplete"), Value::Bool(complete));
    summary.insert(
        String::from("currentStreak"),
        get(&streaks, "currentStreak")
            .cloned()
            .unwrap_or(Value::Null),
    );
    summary.insert(
        String::from("longestStreak"),
        get(&streaks, "longestStreak")
            .cloned()
            .unwrap_or(Value::Null),
    );
    if unpriced > 0.0 {
        summary.insert(String::from("unpricedTokens"), crate::js::number(unpriced));
    }
    summary.insert(String::from("peakDayTokens"), crate::js::number(peak_day));
    summary.insert(String::from("favoriteModel"), Value::String(favorite));
    summary.insert(String::from("messages"), crate::js::number(messages));
    summary.insert(String::from("activeTimeMs"), crate::js::number(active_time));
    let mut out = Map::new();
    out.insert(String::from("daily"), Value::Array(daily));
    if let Some(totals) = daily_totals {
        out.insert(String::from("dailyTotals"), Value::Array(totals));
    }
    out.insert(String::from("monthly"), Value::Array(monthly));
    out.insert(String::from("summary"), Value::Object(summary));
    Ok(Value::Object(out))
}

/// Port of `coerceHistory` (`src/shared/history.js:611`).
pub fn coerce_history(raw: Value) -> Result<Value, String> {
    let src = if truthy(&raw) && is_object(&raw) {
        raw
    } else {
        Value::Object(Map::new())
    };
    let mut history = Map::new();
    history.insert(
        String::from("daily"),
        match get(&src, "daily") {
            Some(Value::Array(list)) => Value::Array(list.clone()),
            _ => Value::Array(vec![]),
        },
    );
    history.insert(
        String::from("monthly"),
        match get(&src, "monthly") {
            Some(Value::Array(list)) => Value::Array(list.clone()),
            _ => Value::Array(vec![]),
        },
    );
    history.insert(
        String::from("summary"),
        match get(&src, "summary") {
            Some(v) if truthy(v) && is_object(v) => v.clone(),
            _ => Value::Object(Map::new()),
        },
    );
    if let Some(Value::Array(list)) = get(&src, "dailyTotals") {
        history.insert(String::from("dailyTotals"), Value::Array(list.clone()));
    }
    if let Some(v) = get(&src, "dailyTotalsOmitted")
        && matches!(v, Value::Number(n) if n.as_f64().is_some_and(f64::is_finite))
    {
        history.insert(String::from("dailyTotalsOmitted"), v.clone());
    }
    if let Some(Value::String(revision)) = get(&src, "dailyTotalsRevision") {
        let bytes = revision.as_bytes();
        if bytes.len() == 64
            && bytes
                .iter()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            history.insert(
                String::from("dailyTotalsRevision"),
                Value::String(revision.clone()),
            );
        }
    }
    Ok(Value::Object(history))
}

/// Port of `historyPreview` (`src/shared/history.js:625`).
pub fn history_preview(history: Value, options: Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'dailyDays')", // recorded-literal: V8 TypeError text for property access on null.
        ));
    }
    let options = if jssemantics::is_undefined(&options) {
        Value::Object(Map::new())
    } else {
        options
    };
    let daily_days = option_number(&options, "dailyDays").unwrap_or(30.0);
    let monthly_months = option_number(&options, "monthlyMonths").unwrap_or(12.0);
    let h = coerce_history(history)?;
    let missing_price = |row: &Value| -> Option<(String, Value)> {
        let unpriced = unpriced_row(row);
        if unpriced > 0.0 {
            Some((String::from("unpricedTokens"), crate::js::number(unpriced)))
        } else {
            None
        }
    };
    let take_last = |list: &Value, count: f64| -> Vec<Value> {
        if let Value::Array(items) = list {
            let count = count.max(0.0) as usize;
            if count >= items.len() {
                items.clone()
            } else {
                items[items.len() - count..].to_vec()
            }
        } else {
            vec![]
        }
    };
    let daily: Vec<Value> = take_last(get(&h, "daily").unwrap_or(&Value::Null), daily_days)
        .iter()
        .map(|d| {
            let mut out = Map::new();
            out.insert(
                String::from("date"),
                get(d, "date").cloned().unwrap_or(Value::Null),
            );
            out.insert(
                String::from("tokens"),
                crate::js::number(num_inner(get(d, "tokens").unwrap_or(&Value::Null))),
            );
            out.insert(
                String::from("cost"),
                crate::js::number(num_inner(get(d, "cost").unwrap_or(&Value::Null))),
            );
            out.insert(
                String::from("activeTimeMs"),
                crate::js::number(num_inner(get(d, "activeTimeMs").unwrap_or(&Value::Null))),
            );
            if let Some((k, v)) = missing_price(d) {
                out.insert(k, v);
            }
            Value::Object(out)
        })
        .collect();
    let monthly: Vec<Value> = take_last(get(&h, "monthly").unwrap_or(&Value::Null), monthly_months)
        .iter()
        .map(|m| {
            let mut out = Map::new();
            out.insert(
                String::from("month"),
                get(m, "month").cloned().unwrap_or(Value::Null),
            );
            out.insert(
                String::from("tokens"),
                crate::js::number(num_inner(get(m, "tokens").unwrap_or(&Value::Null))),
            );
            out.insert(
                String::from("cost"),
                crate::js::number(num_inner(get(m, "cost").unwrap_or(&Value::Null))),
            );
            out.insert(
                String::from("activeTimeMs"),
                crate::js::number(num_inner(get(m, "activeTimeMs").unwrap_or(&Value::Null))),
            );
            if let Some((k, v)) = missing_price(m) {
                out.insert(k, v);
            }
            Value::Object(out)
        })
        .collect();
    let mut out = Map::new();
    out.insert(String::from("daily"), Value::Array(daily));
    out.insert(String::from("monthly"), Value::Array(monthly));
    out.insert(
        String::from("summary"),
        get(&h, "summary").cloned().unwrap_or(Value::Null),
    );
    Ok(Value::Object(out))
}

fn stable_json(value: &Value) -> String {
    if value.is_null() || !is_object(value) && !value.is_array() {
        if jssemantics::is_undefined(value) {
            return String::from("null");
        }
        return jssemantics::stringify(value);
    }
    if let Value::Array(items) = value {
        let parts: Vec<String> = items.iter().map(stable_json).collect();
        return format!("[{}]", parts.join(","));
    }
    if let Value::Object(map) = value {
        let mut keys: Vec<&String> = map
            .keys()
            .filter(|k| !jssemantics::is_undefined(&map[*k]))
            .collect();
        keys.sort();
        let parts: Vec<String> = keys
            .iter()
            .map(|k| {
                format!(
                    "{}:{}",
                    jssemantics::stringify(&Value::String((*k).clone())),
                    stable_json(&map[*k])
                )
            })
            .collect();
        return format!("{{{}}}", parts.join(","));
    }
    String::from("null")
}

fn stable_revision(value: &Value) -> String {
    let source = stable_json(value);
    let mut first: u32 = 0x811c9dc5;
    let mut second: u32 = 0x9e3779b9;
    for unit in source.encode_utf16() {
        first = (first ^ u32::from(unit)).wrapping_mul(0x01000193);
        second = (second ^ u32::from(unit)).wrapping_mul(0x85ebca6b);
    }
    format!("{first:08x}{second:08x}")
}

/// Port of `historyRevision` (`src/shared/history.js:660`).
pub fn history_revision(history: Value) -> Result<Value, String> {
    let coerced = coerce_history(history)?;
    Ok(Value::String(stable_revision(&coerced)))
}

/// Port of `deviceHistoryRevision` (`src/shared/history.js:667`).
pub fn device_history_revision(devices: Value) -> Result<Value, String> {
    let list = if let Value::Array(items) = &devices {
        items.clone()
    } else {
        vec![]
    };
    let mut entries: Vec<Value> = vec![];
    for record in &list {
        let device_id_raw = get(record, "deviceId")
            .or_else(|| get(record, "id"))
            .cloned()
            .unwrap_or(Value::Null);
        let id_text = if truthy(&device_id_raw) {
            jssemantics::string_convert(&device_id_raw)
        } else {
            String::new()
        };
        let device_id = jssemantics::js_trim(&id_text).to_string();
        if device_id.is_empty() {
            continue;
        }
        let has_history = own(record, "history");
        let has_availability = own(record, "historyAvailable");
        let availability: Value = if has_availability {
            Value::Bool(get(record, "historyAvailable") == Some(&Value::Bool(true)))
        } else {
            Value::String(String::from("missing"))
        };
        let history_value: Value = if !has_history {
            Value::String(String::from("missing"))
        } else if get(record, "history") == Some(&Value::Null) {
            Value::String(String::from("unavailable"))
        } else {
            history_revision(get(record, "history").cloned().unwrap_or(Value::Null))?
        };
        let mut entry = Map::new();
        entry.insert(String::from("deviceId"), Value::String(device_id));
        entry.insert(String::from("historyAvailable"), availability);
        entry.insert(String::from("history"), history_value);
        entries.push(Value::Object(entry));
    }
    entries.sort_by(|a, b| {
        let da = get(a, "deviceId").and_then(Value::as_str).unwrap_or("");
        let db = get(b, "deviceId").and_then(Value::as_str).unwrap_or("");
        da.cmp(db)
    });
    Ok(Value::String(stable_revision(&Value::Array(entries))))
}
