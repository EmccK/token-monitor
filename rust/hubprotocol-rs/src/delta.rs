//! Vendored copy of the hubdelta-rs port (`src/shared/hubDelta.js`).
//!
//! napi crates cannot depend on each other inside one cdylib: both crates
//! register a `rustAnythingWireInit` export and the buffers land in the wrong
//! thread-local. `pieces` merge is the toolchain answer for interdependent
//! units; until then this copy tracks `hubdelta-rs/src/port.rs` — any fix
//! there must be mirrored here.

#![allow(clippy::all)]
#![allow(dead_code)]

use serde_json::{Map, Value};

fn is_object(value: &Value) -> bool {
    // Transport markers ($num/$undefined/$utf16) are primitives in JS:
    // never containers for the diff walk.
    if value.is_array() {
        return true;
    }
    if let Value::Object(o) = value {
        if o.len() == 1
            && (o.contains_key("$num") || o.contains_key("$undefined") || o.contains_key("$utf16"))
        {
            return false;
        }
        return true;
    }
    false
}

fn escape_pointer(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn patch_entry(op: &str, path: &str, value: Option<&Value>) -> Value {
    let mut entry = Map::new();
    entry.insert(String::from("op"), Value::String(String::from(op)));
    entry.insert(String::from("path"), Value::String(String::from(path)));
    if let Some(v) = value {
        entry.insert(String::from("value"), v.clone());
    }
    Value::Object(entry)
}

fn nullish_or_null(value: Option<&Value>) -> Value {
    match value {
        Some(v) if !jssemantics::is_undefined(v) => v.clone(),
        _ => Value::Null,
    }
}

/// Port of `statsPatch` (`src/shared/hubDelta.js:9`).
pub fn stats_patch(previous: Value, next: Value) -> Result<Value, String> {
    let mut patch: Vec<Value> = vec![];
    visit(&previous, &next, "", &mut patch);
    Ok(Value::Array(patch))
}

fn visit(before: &Value, after: &Value, path: &str, patch: &mut Vec<Value>) {
    // The original's `before === after` reference fast-path is deep equality
    // for tree-shaped wire data — same outcome either way.
    if jssemantics::deep_equal(before, after) {
        return;
    }
    if is_object(before) && is_object(after) && before.is_array() == after.is_array() {
        if after.is_array() {
            let b = before.as_array().expect("checked array");
            let a = after.as_array().expect("checked array");
            if b.len() != a.len() {
                patch.push(patch_entry("replace", path, Some(after)));
                return;
            }
            for i in 0..a.len() {
                let child_path = format!("{path}/{i}");
                visit(
                    &nullish_or_null(b.get(i)),
                    &nullish_or_null(a.get(i)),
                    &child_path,
                    patch,
                );
            }
        } else {
            let b = before.as_object().expect("checked object");
            let a = after.as_object().expect("checked object");
            for key in jssemantics::key_order(b.keys().cloned()) {
                let before_value = &b[&key];
                if !jssemantics::is_undefined(before_value)
                    && (!a.contains_key(&key) || jssemantics::is_undefined(&a[&key]))
                {
                    patch.push(patch_entry(
                        "remove",
                        &format!("{path}/{}", escape_pointer(&key)),
                        None,
                    ));
                }
            }
            let rows = path.ends_with("/sessions") || path.ends_with("/projects");
            for key in jssemantics::key_order(a.keys().cloned()) {
                let after_value = &a[&key];
                if jssemantics::is_undefined(after_value) {
                    continue;
                }
                if b.contains_key(&key) && jssemantics::deep_equal(&b[&key], after_value) {
                    continue;
                }
                let child = format!("{path}/{}", escape_pointer(&key));
                if !b.contains_key(&key) || jssemantics::is_undefined(&b[&key]) {
                    patch.push(patch_entry("add", &child, Some(after_value)));
                } else if rows {
                    if jssemantics::stringify(&b[&key]) != jssemantics::stringify(after_value) {
                        patch.push(patch_entry("replace", &child, Some(after_value)));
                    }
                } else {
                    visit(&b[&key], after_value, &child, patch);
                }
            }
        }
    } else {
        patch.push(patch_entry("replace", path, Some(after)));
    }
}

fn err<T>(message: &str) -> Result<T, String> {
    Err(String::from(message))
}

/// Array descent keys must be canonical indices — JS `own(arr, key)` is a
/// string-keyed lookup, so "01" or "+1" never match even when arr[1] exists.
fn canonical_index(key: &str) -> Option<usize> {
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    key.parse::<usize>().ok()
}

fn unescape_pointer(key: &str) -> String {
    // Order matters: ~1 first, then ~0 — mirroring the original.
    key.replace("~1", "/").replace("~0", "~")
}

/// Port of `applyStatsPatch` (`src/shared/hubDelta.js:38`).
pub fn apply_stats_patch(stats: Value, patch: Value) -> Result<Value, String> {
    let Value::Array(entries) = &patch else {
        return err("invalid_stats_patch");
    };
    let mut result = stats;
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            return err("invalid_stats_patch");
        };
        let op = obj.get("op").and_then(Value::as_str).unwrap_or("");
        if !matches!(op, "add" | "remove" | "replace") {
            return err("invalid_stats_patch");
        }
        let Some(path) = obj.get("path").and_then(Value::as_str) else {
            return err("invalid_stats_patch");
        };
        if op != "remove" && !obj.contains_key("value") {
            return err("invalid_stats_patch");
        }
        if path.is_empty() {
            if op == "remove" {
                return err("invalid_stats_patch_root");
            }
            result = obj.get("value").cloned().unwrap_or(Value::Null);
            continue;
        }
        if !path.starts_with('/') || has_bad_tilde(path) {
            return err("invalid_stats_pointer");
        }
        let keys: Vec<String> = path[1..].split('/').map(unescape_pointer).collect();
        if !is_object(&result) {
            return err("invalid_stats_patch_parent");
        }
        // Descend to the parent container, copying on write is moot for values.
        let mut parent_path: Vec<&str> = vec![];
        let mut parent = &result;
        for key in &keys[..keys.len() - 1] {
            let child = match parent {
                Value::Object(map) => map.get(key.as_str()),
                Value::Array(items) => canonical_index(key).and_then(|i| items.get(i)),
                _ => None,
            };
            let Some(child) = child else {
                return err("missing_stats_patch_parent");
            };
            if !is_object(child) {
                return err("invalid_stats_patch_parent");
            }
            parent_path.push(key.as_str());
            parent = child;
        }
        // Rebuild the value tree with the edit applied at the located parent.
        // INFALLIBLE: the pointer starts with '/', so splitting the rest always
        // yields at least one segment (possibly the empty key).
        let last_key = keys.last().expect("non-empty keys").clone();
        let op_string = String::from(op);
        let value = obj.get("value").cloned();
        result = rewrite(&result, &parent_path, &last_key, &op_string, value.as_ref())?;
    }
    Ok(result)
}

/// Whether the pointer has a `~` not followed by 0 or 1 (`/~(?![01])/`).
fn has_bad_tilde(path: &str) -> bool {
    let bytes = path.as_bytes();
    for (index, b) in bytes.iter().enumerate() {
        if *b == b'~' {
            match bytes.get(index + 1) {
                Some(b'0') | Some(b'1') => {}
                _ => return true,
            }
        }
    }
    false
}

/// Apply one op at `parent_path` + `key` inside `root`, rebuilding ancestors.
fn rewrite(
    node: &Value,
    parent_path: &[&str],
    key: &str,
    op: &str,
    value: Option<&Value>,
) -> Result<Value, String> {
    if parent_path.is_empty() {
        return apply_op(node, key, op, value);
    }
    let head = parent_path[0];
    match node {
        Value::Object(map) => {
            let mut out = map.clone();
            // INFALLIBLE: the descent loop just walked this exact key in the same
            // immutable tree, so the key is present here.
            let child = map
                .get(head)
                .expect("descent validated the key exists")
                .clone();
            out.insert(
                String::from(head),
                rewrite(&child, &parent_path[1..], key, op, value)?,
            );
            Ok(Value::Object(out))
        }
        Value::Array(items) => {
            let mut out = items.clone();
            // INFALLIBLE: the descent validated a canonical in-bounds index.
            let index: usize = canonical_index(head).expect("descent validated numeric index");
            out[index] = rewrite(&items[index], &parent_path[1..], key, op, value)?;
            Ok(Value::Array(out))
        }
        _ => err("invalid_stats_patch_parent"),
    }
}

fn apply_op(parent: &Value, key: &str, op: &str, value: Option<&Value>) -> Result<Value, String> {
    match parent {
        Value::Array(items) => {
            let index: i64 = if key == "-" {
                items.len() as i64
            } else if key.bytes().all(|b| b.is_ascii_digit())
                && !key.is_empty()
                && (key.len() == 1 || !key.starts_with('0'))
            {
                key.parse::<i64>().unwrap_or(-1)
            } else {
                -1
            };
            // Number.isSafeInteger(index) — all parsed values are small; -1 is the NaN sentinel.
            let valid = index >= 0
                && index <= items.len() as i64
                && !(op != "add" && index == items.len() as i64);
            if !valid {
                return err("invalid_stats_patch_index");
            }
            let index = index as usize;
            let mut out = items.clone();
            match op {
                "add" => out.insert(index, value.cloned().unwrap_or(Value::Null)),
                "remove" => {
                    out.remove(index);
                }
                _ => out[index] = value.cloned().unwrap_or(Value::Null),
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            if op != "add" && !map.contains_key(key) {
                return err("missing_stats_patch_target");
            }
            let mut out = map.clone();
            match op {
                "remove" => {
                    out.remove(key);
                }
                _ => {
                    out.insert(String::from(key), value.cloned().unwrap_or(Value::Null));
                }
            }
            Ok(Value::Object(out))
        }
        _ => err("invalid_stats_patch_parent"),
    }
}
