use serde_json::{Map, Value};

mod pinned;
use jssemantics::{truthy, utf16_cmp};

fn is_object(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

const LIMIT_PROVIDER_IDS: [&str; 35] = [
    "claude",
    "codex",
    "opencode",
    "cursor",
    "antigravity",
    "cline",
    "factory",
    "kimi",
    "grok",
    "copilot",
    "zed",
    "commandcode",
    "mimo",
    "muse",
    "zai",
    "zaiteam",
    "kiro",
    "workbuddy",
    "qoder",
    "deepseek",
    "devin",
    "minimax",
    "mistral",
    "typesafe",
    "openrouter",
    "volcengine",
    "ollama",
    "trae",
    "alibaba",
    "stepfun",
    "notion",
    "manus",
    "hark",
    "opendesign",
    "thirdparty",
]; // recorded-literal: catalog order exported by limits/providers.js

fn utf16_len_local(s: &str) -> usize {
    s.encode_utf16().count()
}

fn contains_sensitive_account_text(value: &str) -> bool {
    use unicode_normalization::UnicodeNormalization;
    let normalized: String = value.nfkc().collect();
    normalized.contains('@')
        || regex::Regex::new("https?://")
            .expect("static")
            .is_match(&normalized.to_lowercase())
}

/// `normalizeAccountLabel` from limits/core.js, inlined: linking the limitscore
/// unit crate would double-register the napi wire init and break both modules.
fn normalize_account_label_text(value: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let raw = jssemantics::js_trim(value).to_string();
    if raw.is_empty() || utf16_len_local(&raw) > 256 || contains_sensitive_account_text(&raw) {
        return String::new();
    }
    let nfc: String = raw.nfc().collect();
    let strip = regex::Regex::new(r"[^\p{L}\p{M}\p{N} +._-]").expect("static");
    let stripped = strip.replace_all(&nfc, "").to_string();
    let collapse = regex::Regex::new(r"\s+").expect("static");
    let collapsed = collapse.replace_all(&stripped, " ").to_string();
    let clean = jssemantics::js_trim(&collapsed).to_string();
    if !clean.is_empty() && clean.chars().count() <= 32 {
        clean
    } else {
        String::new()
    }
}

fn iso_now() -> String {
    let ms = pinned::now_ms() as i64;
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    let hour = rem / 3_600_000;
    let minute = (rem % 3_600_000) / 60_000;
    let second = (rem % 60_000) / 1000;
    let milli = rem % 1000;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, minute, second, milli
    )
}

const MAX_ENTRIES: usize = 4096;
const MAX_MODEL_LENGTH: usize = 256;
const RATE_KEYS: [&str; 5] = [
    "inputPerM",
    "outputPerM",
    "cacheReadPerM",
    "cacheWritePerM",
    "cacheWrite1hPerM",
];

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    if let Value::Object(map) = value {
        map.get(key)
    } else {
        None
    }
}

fn bad_request(message: &str) -> String {
    String::from(message)
}

fn object_only(value: &Value) -> bool {
    is_object(value)
}

fn only_keys(value: &Value, keys: &[&str]) -> Result<(), String> {
    let present: Vec<String> = match value {
        Value::Object(map) => map.keys().cloned().collect(),
        _ => vec![],
    };
    if !object_only(value) || present.iter().any(|key| !keys.contains(&key.as_str())) {
        return Err(bad_request(&format!(
            "expected an object containing only {}",
            keys.join(", ")
        )));
    }
    Ok(())
}

fn model_text(value: &Value) -> Result<String, String> {
    let text = match value {
        Value::String(s) => s.clone(),
        _ => {
            return Err(bad_request(&format!(
                "model names must be non-empty strings of at most {} characters",
                MAX_MODEL_LENGTH
            )));
        }
    };
    let trimmed = jssemantics::js_trim(&text).to_string();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_MODEL_LENGTH {
        return Err(bad_request(&format!(
            "model names must be non-empty strings of at most {} characters",
            MAX_MODEL_LENGTH
        )));
    }
    Ok(trimmed)
}

fn alias_key(value: &str) -> String {
    let lowered = value.to_lowercase();
    let re1 = regex::Regex::new(r"[._\s]+").expect("static");
    let re2 = regex::Regex::new(r"-+").expect("static");
    let step1 = re1.replace_all(&lowered, "-");
    let step2 = re2.replace_all(&step1, "-");
    step2.trim_matches('-').to_string()
}

fn sort_keys_utf16(entries: &mut [(String, Value)]) {
    entries.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
}

fn normalize_model_aliases(value: &Value) -> Result<Value, String> {
    only_keys(value, &["modelAliases", "modelAliasGrouping"])?;
    let aliases_raw = get(value, "modelAliases").cloned().unwrap_or(Value::Null);
    let grouping = get(value, "modelAliasGrouping")
        .cloned()
        .unwrap_or(Value::Null);
    let grouping_str = match &grouping {
        Value::String(s) => s.clone(),
        _ => String::new(),
    };
    if !matches!(aliases_raw, Value::Object(_))
        || !["off", "duplicates", "prefix"].contains(&grouping_str.as_str())
    {
        return Err(bad_request(
            "modelAliases must be a map and modelAliasGrouping must be off, duplicates or prefix",
        ));
    }
    let entries: Vec<(String, Value)> = match &aliases_raw {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => vec![],
    };
    if entries.len() > MAX_ENTRIES {
        return Err(bad_request("too many model aliases"));
    }
    let mut seen: Vec<String> = vec![];
    let mut pairs: Vec<(String, String)> = vec![];
    for (source, target) in entries {
        let alias = model_text(&Value::String(source))?;
        let canonical = model_text(&target)?;
        let key = alias_key(&alias);
        if key.is_empty() || key == alias_key(&canonical) || seen.contains(&key) {
            return Err(bad_request("duplicate or self-referencing model alias"));
        }
        seen.push(key);
        pairs.push((alias, canonical));
    }
    pairs.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
    let mut alias_map = Map::new();
    for (alias, canonical) in pairs {
        alias_map.insert(alias, Value::String(canonical));
    }
    let mut out = Map::new();
    out.insert(String::from("modelAliases"), Value::Object(alias_map));
    out.insert(
        String::from("modelAliasGrouping"),
        Value::String(grouping_str),
    );
    Ok(Value::Object(out))
}

fn normalize_custom_pricing(value: &Value) -> Result<Value, String> {
    let list = match value {
        Value::Array(items) => items.clone(),
        _ => return Err(bad_request("customPricing must be a bounded array")),
    };
    if list.len() > MAX_ENTRIES {
        return Err(bad_request("customPricing must be a bounded array"));
    }
    let mut seen: Vec<String> = vec![];
    let mut entries: Vec<Map<String, Value>> = vec![];
    for raw in &list {
        let mut keys: Vec<&str> = vec!["modelId"];
        keys.extend(RATE_KEYS.iter());
        only_keys(raw, &keys)?;
        let model_id = model_text(&get(raw, "modelId").cloned().unwrap_or(Value::Null))?;
        if seen.contains(&model_id) {
            return Err(bad_request("duplicate custom pricing model"));
        }
        seen.push(model_id.clone());
        let mut entry = Map::new();
        entry.insert(String::from("modelId"), Value::String(model_id));
        for key in RATE_KEYS {
            let rate = get(raw, key).cloned().unwrap_or(Value::Null);
            let skip = matches!(&rate, Value::String(s) if s.is_empty())
                || rate.is_null()
                || jssemantics::is_undefined(&rate);
            if skip {
                continue;
            }
            let valid = matches!(&rate, Value::Number(n) if n.as_f64().is_some_and(|x| x.is_finite() && x >= 0.0));
            if !valid {
                return Err(bad_request(&format!("invalid {}", key)));
            }
            entry.insert(String::from(key), rate);
        }
        if entry.get("inputPerM").is_none() && entry.get("outputPerM").is_none() {
            return Err(bad_request("custom pricing needs an input or output rate"));
        }
        entries.push(entry);
    }
    entries.sort_by(|a, b| {
        let ka = a.get("modelId").and_then(Value::as_str).unwrap_or("");
        let kb = b.get("modelId").and_then(Value::as_str).unwrap_or("");
        utf16_cmp(ka, kb)
    });
    Ok(Value::Array(
        entries.into_iter().map(Value::Object).collect(),
    ))
}

fn valid_presentation_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 256 && jssemantics::js_trim(key) == key
}

fn normalize_limit_account_presentation(value: &Value) -> Result<Value, String> {
    let provider_count = LIMIT_PROVIDER_IDS.len();
    let entries: Vec<(String, Value)> = match value {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => vec![],
    };
    if !object_only(value) || entries.len() > provider_count {
        return Err(bad_request("invalid account presentation"));
    }
    let mut sorted = entries;
    sort_keys_utf16(&mut sorted);
    let mut out = Map::new();
    for (id, group) in sorted {
        let in_ids = LIMIT_PROVIDER_IDS.contains(&id.as_str());
        if !in_ids {
            return Err(bad_request("unknown provider"));
        }
        only_keys(&group, &["labels", "order"])?;
        let labels_raw = get(&group, "labels").cloned().unwrap_or(Value::Null);
        let order_raw = get(&group, "order").cloned().unwrap_or(Value::Null);
        let order_list: Vec<Value> = match &order_raw {
            Value::Array(list) => list.clone(),
            _ => vec![],
        };
        let labels_count = match &labels_raw {
            Value::Object(map) => map.len(),
            _ => 0,
        };
        let order_valid = matches!(&order_raw, Value::Array(_))
            && order_list.len() <= 200
            && order_list
                .iter()
                .all(|x| x.as_str().is_some_and(valid_presentation_key))
            && {
                let mut unique: Vec<&str> = order_list.iter().filter_map(Value::as_str).collect();
                unique.sort();
                unique.dedup();
                unique.len() == order_list.len()
            };
        if !matches!(&labels_raw, Value::Object(_)) || labels_count > 200 || !order_valid {
            return Err(bad_request("invalid account presentation entries"));
        }
        let mut labels_out = Map::new();
        if let Value::Object(label_map) = &labels_raw {
            for (key, label) in label_map {
                let label_str = label.as_str().unwrap_or("");
                if !valid_presentation_key(key) || !label.is_string() || label_str.len() > 256 {
                    return Err(bad_request("invalid account label"));
                }
                let mut probe = Map::new();
                probe.insert(String::from("provider"), Value::String(id.clone()));
                probe.insert(
                    String::from("accountLabel"),
                    Value::String(String::from(label_str)),
                );
                let clean = normalize_account_label_text(label_str);
                if !jssemantics::js_trim(label_str).is_empty() && clean.is_empty() {
                    return Err(bad_request("invalid account label"));
                }
                labels_out.insert(key.clone(), Value::String(clean));
            }
        }
        let mut group_out = Map::new();
        group_out.insert(String::from("labels"), Value::Object(labels_out));
        group_out.insert(String::from("order"), Value::Array(order_list));
        out.insert(id, Value::Object(group_out));
    }
    Ok(Value::Object(out))
}

pub fn shared_sync_kinds() -> Result<Value, String> {
    Ok(Value::Array(vec![
        Value::String(String::from("modelAliases")),
        Value::String(String::from("customPricing")),
        Value::String(String::from("limitAccountPresentation")),
    ]))
}

pub fn normalize_shared_sync_value(kind: Value, value: Value) -> Result<Value, String> {
    let kind_str = kind.as_str().unwrap_or("").to_string();
    match kind_str.as_str() {
        "limitAccountPresentation" => normalize_limit_account_presentation(&value),
        "modelAliases" => normalize_model_aliases(&value),
        "customPricing" => normalize_custom_pricing(&value),
        _ => Err(bad_request("unknown shared settings kind")),
    }
}

pub fn empty_shared_sync_document() -> Result<Value, String> {
    let mut out = Map::new();
    out.insert(String::from("version"), crate::js::number(1.0));
    out.insert(String::from("revision"), crate::js::number(0.0));
    out.insert(String::from("updatedAt"), Value::String(String::new()));
    out.insert(String::from("value"), Value::Null);
    Ok(Value::Object(out))
}

pub fn next_shared_sync_document(
    kind: Value,
    stored: Value,
    payload: Value,
) -> Result<Value, String> {
    only_keys(&payload, &["baseRevision", "value"])?;
    let base = get(&payload, "baseRevision")
        .cloned()
        .unwrap_or(Value::Null);
    let base_num = jssemantics::to_number(&base);
    let safe_integer = matches!(&base, Value::Number(_))
        && base_num.fract() == 0.0
        && base_num.abs() <= 9_007_199_254_740_991.0;
    if !safe_integer || base_num < 0.0 {
        return Err(bad_request("baseRevision must be a non-negative integer"));
    }
    let value =
        normalize_shared_sync_value(kind, get(&payload, "value").cloned().unwrap_or(Value::Null))?;
    let revision =
        jssemantics::to_number(&get(&stored, "revision").cloned().unwrap_or(Value::Null));
    if base_num != revision {
        return Err(String::from("stale_write"));
    }
    if revision >= 9_007_199_254_740_991.0 {
        return Err(String::from("shared settings revision exhausted"));
    }
    let mut out = Map::new();
    out.insert(String::from("version"), crate::js::number(1.0));
    out.insert(String::from("revision"), crate::js::number(revision + 1.0));
    out.insert(String::from("updatedAt"), Value::String(iso_now()));
    out.insert(String::from("value"), value);
    Ok(Value::Object(out))
}

pub fn sync_content_capability(enabled: Value) -> Result<Value, String> {
    let mut titles = Map::new();
    titles.insert(
        String::from("enabled"),
        Value::Bool(matches!(&enabled, Value::Bool(true))),
    );
    let mut out = Map::new();
    out.insert(String::from("ok"), Value::Bool(true));
    out.insert(String::from("version"), crate::js::number(1.0));
    out.insert(String::from("sessionTitles"), Value::Object(titles));
    out.insert(String::from("sharedSettings"), Value::Bool(true));
    Ok(Value::Object(out))
}

pub fn sync_session_titles_enabled(value: Value) -> Result<Value, String> {
    if matches!(&value, Value::Bool(true)) {
        return Ok(Value::Bool(true));
    }
    let text = jssemantics::string_convert(&value).trim().to_lowercase();
    Ok(Value::Bool(
        ["1", "true", "yes", "on"].contains(&text.as_str()),
    ))
}

pub fn normalize_title_policy(policy: Value) -> Result<Value, String> {
    let enabled = matches!(get(&policy, "enabled"), Some(Value::Bool(true)));
    let generation_raw =
        jssemantics::to_number(&get(&policy, "generation").cloned().unwrap_or(Value::Null));
    let generation = if matches!(get(&policy, "generation"), Some(Value::Number(_)))
        && generation_raw.fract() == 0.0
        && generation_raw >= 0.0
        && generation_raw.abs() <= 9_007_199_254_740_991.0
    {
        generation_raw
    } else {
        0.0
    };
    let mut out = Map::new();
    out.insert(String::from("enabled"), Value::Bool(enabled));
    out.insert(String::from("generation"), crate::js::number(generation));
    Ok(Value::Object(out))
}

pub fn next_title_policy(policy: Value, enabled: Value) -> Result<Value, String> {
    if !matches!(&enabled, Value::Bool(_)) {
        return Err(bad_request("enabled must be a boolean"));
    }
    let enabled_bool = matches!(&enabled, Value::Bool(true));
    let previous = normalize_title_policy(policy)?;
    let prev_enabled = matches!(get(&previous, "enabled"), Some(Value::Bool(true)));
    let prev_generation =
        jssemantics::to_number(&get(&previous, "generation").cloned().unwrap_or(Value::Null));
    if enabled_bool && prev_enabled {
        return Ok(previous);
    }
    if prev_generation >= 9_007_199_254_740_991.0 {
        return Err(String::from("session title generation exhausted"));
    }
    let mut out = Map::new();
    out.insert(String::from("enabled"), Value::Bool(enabled_bool));
    out.insert(
        String::from("generation"),
        crate::js::number(prev_generation + 1.0),
    );
    Ok(Value::Object(out))
}

pub fn accepts_session_titles(
    server_enabled: Value,
    policy: Value,
    generation: Value,
) -> Result<Value, String> {
    let current = normalize_title_policy(policy)?;
    let current_enabled = matches!(get(&current, "enabled"), Some(Value::Bool(true)));
    let current_generation =
        jssemantics::to_number(&get(&current, "generation").cloned().unwrap_or(Value::Null));
    let gen_num = jssemantics::to_number(&generation);
    let gen_safe = matches!(&generation, Value::Number(_))
        && gen_num.fract() == 0.0
        && gen_num.abs() <= 9_007_199_254_740_991.0;
    let accept = matches!(&server_enabled, Value::Bool(true))
        && current_enabled
        && gen_safe
        && gen_num == current_generation;
    let _ = truthy(&server_enabled);
    Ok(Value::Bool(accept))
}
