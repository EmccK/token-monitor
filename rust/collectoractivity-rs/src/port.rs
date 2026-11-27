//! The Rust port of `rust/shims/collectorActivity.js` (`src/shared/collector.js`).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

fn js_whitespace(c: char) -> bool {
    jssemantics::is_js_whitespace(c)
}

fn normalize_tokscale_client(value: &Value) -> Result<Value, String> {
    crate::history_port::normalize_tokscale_client_name(value.clone())
}

fn separated_middle(raw: &str, prefix: &str, suffix: &str) -> bool {
    let Some(rest) = raw.strip_prefix(prefix) else {
        return false;
    };
    let Some(middle) = rest.strip_suffix(suffix) else {
        return false;
    };
    middle
        .chars()
        .all(|c| js_whitespace(c) || c == '_' || c == '-')
}

fn skip_separators(text: &str) -> &str {
    let mut index = 0;
    for (offset, c) in text.char_indices() {
        if js_whitespace(c) || c == '_' || c == '-' {
            index = offset + c.len_utf8();
        } else {
            break;
        }
    }
    &text[index..]
}

fn oh_my_pi_match(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("oh") else {
        return false;
    };
    let Some(rest) = skip_separators(rest).strip_prefix("my") else {
        return false;
    };
    skip_separators(rest) == "pi"
}

fn optional_paren_suffix(raw: &str, prefix: &str) -> bool {
    if raw == prefix {
        return true;
    }
    let Some(rest) = raw.strip_prefix(prefix) else {
        return false;
    };
    let chars: Vec<char> = rest.chars().collect();
    let mut index = 0;
    while index < chars.len()
        && (js_whitespace(chars[index]) || chars[index] == '_' || chars[index] == '-')
    {
        index += 1;
    }
    if index >= chars.len() || chars[index] != '(' || chars[chars.len() - 1] != ')' {
        return false;
    }
    !rest[..rest.len() - 1].contains(')')
}

fn word_present(raw: &str, needle: &str) -> bool {
    let word_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
    for (start, _) in raw.match_indices(needle) {
        let before = raw[..start].chars().next_back();
        let after = raw[start + needle.len()..].chars().next();
        if before.is_none_or(|c| !word_char(c)) && after.is_none_or(|c| !word_char(c)) {
            return true;
        }
    }
    false
}

fn normalize_client_name_inner(value: &Value) -> Result<Option<String>, String> {
    let normalized = normalize_tokscale_client(value)?;
    let raw = match normalized {
        Value::String(s) => s,
        _ => return Ok(None),
    };
    if raw.is_empty() {
        return Ok(None);
    }
    let result: Option<&str> = if raw.contains("claude") {
        Some("claude")
    } else if raw.contains("codex") {
        Some("codex")
    } else if raw.contains("hermes") {
        Some("hermes")
    } else if raw == "goose" {
        Some("goose")
    } else if raw.contains("gemini") {
        Some("gemini")
    } else if raw.contains("cursor") {
        Some("cursor")
    } else if raw.contains("antigravity") {
        Some("antigravity")
    } else if raw == "amp" {
        Some("amp")
    } else if raw.contains("kimi") {
        Some("kimi")
    } else if raw.contains("qwen") {
        Some("qwen")
    } else if raw.contains("grok") {
        Some("grok")
    } else if raw == "droid" {
        Some("droid")
    } else if raw.contains("copilot") {
        Some("copilot")
    } else if raw == "senpi"
        || separated_middle(&raw, "omo", "native")
        || optional_paren_suffix(&raw, "senpi")
    {
        Some("senpi")
    } else if raw == "omp" || oh_my_pi_match(&raw) {
        Some("omp")
    } else if word_present(&raw, "pi") {
        Some("pi")
    } else if raw.contains("zed") {
        Some("zed")
    } else if separated_middle(&raw, "kilo", "code") {
        Some("kilo")
    } else if command_code_match(&raw) {
        Some("commandcode")
    } else if raw.contains("micode") || raw.contains("mimo") {
        Some("mimo")
    } else if raw == "muse" || separated_middle(&raw, "muse", "code") {
        Some("muse")
    } else if raw.contains("zcode") {
        Some("zcode")
    } else if raw.contains("kiro") {
        Some("kiro")
    } else if raw.contains("codebuddy") {
        Some("codebuddy")
    } else if raw.contains("workbuddy") {
        Some("workbuddy")
    } else if raw.contains("proma") {
        Some("proma")
    } else if raw == "catpaw" {
        Some("catpaw")
    } else if raw == "qoder" {
        Some("qoder")
    } else if raw.contains("qodercn") || raw == "qoder-cn" || raw == "qoder cn" {
        Some("qodercn")
    } else if raw.contains("reasonix") {
        Some("reasonix")
    } else if separated_middle(&raw, "cherry", "studio") {
        Some("cherrystudio")
    } else if separated_middle(&raw, "lm", "studio") {
        Some("lmstudio")
    } else if unsloth_match(&raw) {
        Some("unsloth")
    } else if raw.contains("dsh") {
        Some("dsh")
    } else if raw.contains("devin") {
        Some("devin")
    } else if separated_middle(&raw, "prime", "agent") {
        Some("prime-agent")
    } else if separated_middle(&raw, "j", "code") {
        Some("jcode")
    } else if raw == "fx" {
        Some("fx")
    } else if raw == "mistral" || separated_middle(&raw, "mistral", "vibe") {
        Some("mistral")
    } else if raw == "mcode" || separated_middle(&raw, "minimax", "code") {
        Some("mcode")
    } else if separated_middle(&raw, "open", "code") && raw.ends_with("review") {
        Some("opencodereview")
    } else if raw.contains("opencode") {
        Some("opencode")
    } else if raw.contains("openclaw")
        || raw.contains("clawd")
        || raw.contains("moltbot")
        || raw.contains("moldbot")
    {
        Some("openclaw")
    } else {
        None
    };
    if let Some(name) = result {
        return Ok(Some(String::from(name)));
    }
    let mut slug = String::new();
    let mut in_bad = false;
    for c in raw.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            slug.push(c);
            in_bad = false;
        } else if !in_bad {
            slug.push('-');
            in_bad = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(String::from(trimmed)))
    }
}

fn command_code_match(raw: &str) -> bool {
    raw.match_indices("command").any(|(start, _)| {
        let rest = &raw[start + "command".len()..];
        let mut index = 0;
        for c in rest.chars() {
            if js_whitespace(c) || c == '_' || c == '-' {
                index += c.len_utf8();
            } else {
                break;
            }
        }
        rest[index..].starts_with("code")
    })
}

fn unsloth_match(raw: &str) -> bool {
    if raw == "unsloth" {
        return true;
    }
    for suffix in ["studio", "api"] {
        if let Some(middle) = raw
            .strip_prefix("unsloth")
            .and_then(|s| s.strip_suffix(suffix))
            && !middle.is_empty()
            && middle
                .chars()
                .all(|c| js_whitespace(c) || c == '_' || c == '-')
        {
            return true;
        }
    }
    false
}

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

fn utf16_slice(text: &str, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16(&units[..end.min(units.len())]).unwrap_or_default()
}

fn string_or_empty_when_falsy(value: &Value) -> String {
    if jssemantics::truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

fn positive_number(value: &Value) -> bool {
    jssemantics::to_number(value) > 0.0
}

fn canonical_client(raw: &str) -> Result<Option<String>, String> {
    normalize_client_name_inner(&Value::String(String::from(raw)))
}

fn activity_days(history: &Value) -> Result<Value, String> {
    let mut days = Map::new();
    let daily = prop(history, "daily");
    if jssemantics::truthy(&daily) && !daily.is_array() {
        return Err(String::from(
            "object is not iterable (cannot read property Symbol(Symbol.iterator))", // recorded-literal: V8 error text
        ));
    }
    if let Some(buckets) = daily.as_array() {
        for bucket in buckets {
            let date = prop(bucket, "date");
            let key = utf16_slice(&string_or_empty_when_falsy(&date), 10);
            if key.is_empty() {
                continue;
            }
            let per_client = prop(bucket, "perClient");
            if let Some(entries) = per_client.as_object() {
                for (raw_client, usage) in entries {
                    if !positive_number(&prop(usage, "tokens")) {
                        continue;
                    }
                    let Some(client) = canonical_client(raw_client)? else {
                        continue;
                    };
                    let replace = match days.get(&client).and_then(Value::as_str) {
                        Some(existing) => key.as_str() > existing,
                        None => true,
                    };
                    if replace {
                        days.insert(client, Value::String(key.clone()));
                    }
                }
            }
        }
    }
    Ok(Value::Object(days))
}

fn copy_own_object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn merged_activity(
    previous: &Value,
    history: &Value,
    today_period: &Value,
    today_key: &Value,
) -> Result<Value, String> {
    let mut merged = if jssemantics::truthy(previous) {
        copy_own_object(previous)
    } else {
        Map::new()
    };
    let candidates_value = activity_days(history)?;
    let mut candidates = candidates_value.as_object().cloned().unwrap_or_default();
    let current_day = utf16_slice(&string_or_empty_when_falsy(today_key), 10);
    if !current_day.is_empty() {
        let clients = prop(today_period, "clients");
        if let Some(entries) = clients.as_object() {
            for (raw_client, tokens) in entries {
                if !positive_number(tokens) {
                    continue;
                }
                let Some(client) = canonical_client(raw_client)? else {
                    continue;
                };
                let replace = match candidates.get(&client).and_then(Value::as_str) {
                    Some(existing) => current_day.as_str() > existing,
                    None => true,
                };
                if replace {
                    candidates.insert(client, Value::String(current_day.clone()));
                }
            }
        }
    }
    for (client, day_value) in candidates {
        let Some(day) = day_value.as_str() else {
            continue;
        };
        let replace = match merged.get(&client).and_then(Value::as_str) {
            Some(existing) => day > existing,
            None => true,
        };
        if replace {
            merged.insert(client, day_value.clone());
        }
    }
    Ok(Value::Object(merged))
}

/// Port of `clientActivityDaysFromHistory` (`rust/shims/collectorActivity.js:3`).
pub fn client_activity_days_from_history(
    history: serde_json::Value,
) -> Result<serde_json::Value, String> {
    activity_days(&history)
}

/// Port of `mergeClientActivityDays` (`rust/shims/collectorActivity.js:4`).
pub fn merge_client_activity_days(
    previous: serde_json::Value,
    history: serde_json::Value,
    today_period: serde_json::Value,
    today_key: serde_json::Value,
) -> Result<serde_json::Value, String> {
    merged_activity(&previous, &history, &today_period, &today_key)
}
