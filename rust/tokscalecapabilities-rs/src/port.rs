//! The Rust port of `rust/shims/tokscaleCapabilities.js` (`src/shared/tokscaleCapabilities.js`).

#![forbid(unsafe_code)]

use serde_json::Value;
use std::collections::HashSet;

fn string_or_empty(value: &Value) -> String {
    if jssemantics::truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

/// `String(value ?? '')` — null/undefined become the empty string.
fn string_coalesce(value: &Value) -> String {
    if value.is_null() || jssemantics::is_undefined(value) {
        String::new()
    } else {
        jssemantics::string_convert(value)
    }
}

fn is_ascii_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn find_client_flag(help: &str) -> Option<usize> {
    for (index, _) in help.match_indices("--client") {
        let after = index + "--client".len();
        if help
            .as_bytes()
            .get(after)
            .is_none_or(|byte| !is_ascii_word_byte(*byte))
        {
            return Some(index);
        }
    }
    None
}

fn consume_js_whitespace(s: &str, mut index: usize) -> usize {
    while index < s.len() {
        let Some(ch) = s.get(index..).and_then(|rest| rest.chars().next()) else {
            break;
        };
        if !jssemantics::is_js_whitespace(ch) {
            break;
        }
        index += ch.len_utf8();
    }
    index
}

fn ascii_case_match(s: &str, index: usize, needle: &str) -> bool {
    s.get(index..index + needle.len())
        .is_some_and(|part| part.eq_ignore_ascii_case(needle))
}

fn is_flag_start(s: &str, mut index: usize) -> bool {
    index = consume_js_whitespace(s, index);
    if s.as_bytes().get(index) != Some(&b'-') {
        return false;
    }
    index += 1;
    if s.as_bytes().get(index) == Some(&b'-') {
        index += 1;
    }
    let start = index;
    while index < s.len() {
        let byte = s.as_bytes()[index];
        if is_ascii_word_byte(byte) || byte == b'-' {
            index += 1;
        } else {
            break;
        }
    }
    index > start
}

fn find_next_flag_end(after_client: &str) -> Option<usize> {
    // The source applies the regex to afterClient.slice(1) and then adds one
    // to the match index. For a match starting at a newline this is exactly
    // the newline's byte index in afterClient, so the newline is excluded.
    let bytes = after_client.as_bytes();
    for (newline, byte) in bytes.iter().enumerate().skip(1) {
        if *byte != b'\n' {
            continue;
        }
        if is_flag_start(after_client, newline + 1) {
            return Some(newline);
        }
    }
    None
}

fn find_possible_values(section: &str) -> Option<&str> {
    let bytes = section.as_bytes();
    for start in 0..bytes.len() {
        if bytes[start] != b'[' {
            continue;
        }
        let mut index = consume_js_whitespace(section, start + 1);
        if !ascii_case_match(section, index, "possible") {
            continue;
        }
        index += "possible".len();
        let whitespace_start = index;
        index = consume_js_whitespace(section, index);
        if index == whitespace_start || !ascii_case_match(section, index, "values") {
            continue;
        }
        index += "values".len();
        index = consume_js_whitespace(section, index);
        if bytes.get(index) != Some(&b':') {
            continue;
        }
        index = consume_js_whitespace(section, index + 1);
        let capture_start = index;
        while index < bytes.len() && bytes[index] != b']' {
            index += 1;
        }
        if index < bytes.len() && index > capture_start {
            return section.get(capture_start..index);
        }
    }
    None
}

/// Port of `parseSupportedClients` (`rust/shims/tokscaleCapabilities.js:3`).
pub fn parse_supported_clients(help_text: serde_json::Value) -> Result<serde_json::Value, String> {
    let help = string_or_empty(&help_text);
    let Some(client_flag_index) = find_client_flag(&help) else {
        return Err(String::from("tokscale --help did not mention --client"));
    };
    let after_client = &help[client_flag_index..];
    let client_section = find_next_flag_end(after_client)
        .map(|end| &after_client[..end])
        .unwrap_or(after_client);
    let Some(possible_values) = find_possible_values(client_section) else {
        return Err(String::from(
            "tokscale --help did not list --client possible values",
        ));
    };
    let mut clients = Vec::new();
    let mut current = String::new();
    for ch in possible_values.chars() {
        if ch == ',' || jssemantics::is_js_whitespace(ch) {
            if !current.is_empty() {
                clients.push(Value::String(std::mem::take(&mut current)));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        clients.push(Value::String(current));
    }
    Ok(Value::Array(clients))
}

fn iterable_values(value: &Value) -> Result<Vec<Value>, String> {
    if !jssemantics::truthy(value) {
        return Ok(Vec::new());
    }
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::String(text) => Ok(text
            .chars()
            .map(|ch| Value::String(ch.to_string()))
            .collect()),
        Value::Object(object) => {
            if let Some(Value::Array(items)) = object.get("$set") {
                return Ok(items.clone());
            }
            if let Some(number) = jssemantics::as_number(value) {
                return Err(format!(
                    "number {} is not iterable (cannot read property Symbol(Symbol.iterator))",
                    jssemantics::number_to_string(number)
                ));
            }
            Err(String::from(
                "object is not iterable (cannot read property Symbol(Symbol.iterator))", // recorded-literal: V8 error text
            ))
        }
        Value::Bool(b) => Err(format!(
            "boolean {b} is not iterable (cannot read property Symbol(Symbol.iterator))"
        )),
        Value::Number(_) => Err(format!(
            "number {} is not iterable (cannot read property Symbol(Symbol.iterator))",
            jssemantics::number_to_string(jssemantics::as_number(value).unwrap_or(f64::NAN))
        )),
        Value::Null => Ok(Vec::new()),
    }
}

/// Port of `filterSupportedClients` (`rust/shims/tokscaleCapabilities.js:4`).
pub fn filter_supported_clients(
    clients: serde_json::Value,
    supported: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let values = iterable_values(&supported)?;
    let allowed: HashSet<String> = values
        .iter()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect();
    let clients = string_coalesce(&clients);
    let filtered: Vec<&str> = clients
        .split(',')
        .map(jssemantics::js_trim)
        .filter(|client| !client.is_empty() && allowed.contains(*client))
        .collect();
    Ok(Value::String(filtered.join(",")))
}
