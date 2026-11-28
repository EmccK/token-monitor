use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn hash_key(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    format!("sha256:{:x}", hash.finalize())
}

fn normalize_project_path(value: &str) -> String {
    let mut normalized = value.trim().replace('\\', "/");
    if normalized.is_empty() {
        return normalized;
    }
    let bytes = normalized.as_bytes();
    let windows = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'/')
        || normalized.starts_with("//");
    let root = normalized == "/"
        || (normalized.len() == 3
            && normalized.as_bytes()[1] == b':'
            && normalized.as_bytes()[2] == b'/'
            && normalized.as_bytes()[0].is_ascii_alphabetic());
    if !root {
        while normalized.ends_with('/') {
            normalized.pop();
        }
    }
    if windows {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

fn spell_project_path(value: &str) -> (String, String, bool) {
    let spelled = value.trim().replace('\\', "/");
    let normalized = normalize_project_path(&spelled);
    let root = normalized == "/"
        || (normalized.len() == 3
            && normalized.as_bytes()[1] == b':'
            && normalized.as_bytes()[2] == b'/'
            && normalized.as_bytes()[0].is_ascii_alphabetic());
    let spelled = if root {
        spelled
    } else {
        spelled.trim_end_matches('/').to_string()
    };
    (spelled, normalized, root)
}

fn read_json_object(path: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn write_json_atomic(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&temporary, serde_json::to_string_pretty(value)? + "\n")?;
    std::fs::rename(temporary, path)
}

fn resolve_lexical(base: &Path, target: &str) -> PathBuf {
    let target_path = Path::new(target);
    let mut resolved = if target_path.is_absolute() {
        PathBuf::new()
    } else {
        base.to_path_buf()
    };
    for component in target_path.components() {
        match component {
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                resolved.push(component.as_os_str())
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::Normal(part) => resolved.push(part),
        }
    }
    resolved
}

fn linked_worktree_root(dir: &Path) -> Option<PathBuf> {
    let git_file = dir.join(".git");
    match std::fs::symlink_metadata(&git_file) {
        Ok(metadata) if !metadata.file_type().is_file() => return Some(dir.to_path_buf()),
        Ok(_) => {}
        Err(_) => return None,
    }
    let text = std::fs::read_to_string(&git_file).ok()?;
    let Some(pointer) = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:").map(str::trim))
    else {
        return Some(dir.to_path_buf());
    };
    let git_dir = resolve_lexical(dir, pointer);
    let common_text = std::fs::read_to_string(git_dir.join("commondir")).ok()?;
    let common_raw = common_text.trim();
    let common = resolve_lexical(&git_dir, common_raw);
    if common.file_name().and_then(|name| name.to_str()) == Some(".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        Some(common)
    }
}

fn project_roots_cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("project-roots.json")
}

fn remember_project_root(data_dir: &Path, key: &str, root: &str) {
    let cache_path = project_roots_cache_path(data_dir);
    let mut remembered = read_json_object(&cache_path);
    remembered.remove(key);
    remembered.insert(key.to_string(), Value::String(root.to_string()));
    while remembered.len() > 2000 {
        let Some(first) = remembered.keys().next().cloned() else {
            break;
        };
        remembered.remove(&first);
    }
    let _ = write_json_atomic(&cache_path, &Value::Object(remembered));
}

fn remembered_project_root(data_dir: &Path, key: &str) -> Option<String> {
    read_json_object(&project_roots_cache_path(data_dir))
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn resolve_project_root(dir: &str, key: &str, data_dir: &Path) -> String {
    if dir.is_empty() {
        return String::new();
    }
    match linked_worktree_root(Path::new(dir)) {
        Some(root) => {
            let root_text = root.to_string_lossy().to_string();
            if root_text != dir {
                remember_project_root(data_dir, key, &root_text);
            }
            root_text
        }
        None => remembered_project_root(data_dir, key).unwrap_or_else(|| dir.to_string()),
    }
}

pub fn project_identity(value: &str, data_dir: &Path) -> Map<String, Value> {
    let mut out = Map::new();
    let (typed, normalized, _) = spell_project_path(value);
    if normalized.is_empty() {
        return out;
    }
    let resolved = resolve_project_root(&typed, &normalized, data_dir);
    let (spelled, normalized, root) = spell_project_path(&resolved);
    let label = if root {
        if normalized == "/" {
            String::from("/")
        } else {
            format!(
                "{}:\\",
                normalized.chars().next().unwrap_or_default().to_uppercase()
            )
        }
    } else {
        spelled.rsplit('/').next().unwrap_or_default().to_string()
    };
    out.insert(
        String::from("projectId"),
        Value::String(hash_key(&["project", &normalized])),
    );
    out.insert(String::from("projectLabel"), Value::String(label));
    out
}

fn string_field(value: &Value, camel: &str, snake: &str) -> String {
    value
        .get(camel)
        .or_else(|| value.get(snake))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn number_field(value: &Value, camel: &str, snake: &str) -> Option<f64> {
    value
        .get(camel)
        .or_else(|| value.get(snake))
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number > 0.0)
}

fn iso_from_ms(ms: f64) -> String {
    let Ok(timestamp) = jiff::Timestamp::from_millisecond(ms as i64) else {
        return String::new();
    };
    let zoned = timestamp.to_zoned(jiff::tz::TimeZone::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        zoned.year(),
        zoned.month(),
        zoned.day(),
        zoned.hour(),
        zoned.minute(),
        zoned.second(),
        zoned.millisecond()
    )
}

fn set_if_empty(row: &mut Map<String, Value>, key: &str, value: String) {
    if !value.is_empty()
        && row
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
    {
        row.insert(key.to_string(), Value::String(value));
    }
}

/// Fold tokscale's sidecar session/workspace arrays onto entries before the
/// shared usage extractor reads them. Returns the source's `{sessions,projects}` counts.
pub fn apply_tokscale_session_metadata(
    json: &mut Value,
    resolve_projects: bool,
    data_dir: &Path,
) -> Map<String, Value> {
    let mut result = Map::new();
    result.insert(String::from("sessions"), Value::from(0));
    result.insert(String::from("projects"), Value::from(0));
    let rows_len = json
        .get("entries")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if rows_len == 0 {
        return result;
    }

    let mut session_meta = Map::new();
    if let Some(entries) = json.get("sessions").and_then(Value::as_array) {
        for entry in entries {
            let client = entry
                .get("client")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let session_id = string_field(entry, "sessionId", "session_id");
            if !client.is_empty() && !session_id.is_empty() {
                session_meta.insert(format!("{client}:{session_id}"), entry.clone());
            }
        }
    }

    let mut identities = Map::new();
    if let Some(entries) = json.get("workspaces").and_then(Value::as_array) {
        for entry in entries {
            let key = string_field(entry, "workspaceKey", "workspace_key");
            if key.is_empty() || identities.contains_key(&key) {
                continue;
            }
            let path = entry
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let identity = if path.is_empty() {
                Value::Null
            } else {
                let identity = project_identity(path, data_dir);
                if identity.get("projectId").and_then(Value::as_str).is_some() {
                    let mut projected = identity;
                    if projected
                        .get("projectLabel")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .is_empty()
                    {
                        projected.insert(
                            String::from("projectLabel"),
                            Value::String(
                                entry
                                    .get("label")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim()
                                    .to_string(),
                            ),
                        );
                    }
                    Value::Object(projected)
                } else {
                    Value::Null
                }
            };
            identities.insert(key, identity);
        }
    }
    if session_meta.is_empty() && identities.is_empty() {
        return result;
    }

    let mut sessions = 0;
    let mut projects = 0;
    if let Some(rows) = json.get_mut("entries").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            let client = row
                .get("client")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let session_id = row
                .get("sessionId")
                .or_else(|| row.get("session_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if let Some(meta) = session_meta.get(&format!("{client}:{session_id}")) {
                if let Some(ms) = number_field(meta, "firstActiveMs", "first_active_ms") {
                    set_if_empty(row, "startedAt", iso_from_ms(ms));
                }
                if let Some(ms) = number_field(meta, "lastActiveMs", "last_active_ms") {
                    set_if_empty(row, "lastUsedAt", iso_from_ms(ms));
                }
                let title = meta
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                set_if_empty(row, "sessionTitle", title);
                let parent = string_field(meta, "parentSessionId", "parent_session_id");
                if !parent.is_empty() && parent != session_id {
                    set_if_empty(row, "parentSessionId", parent);
                }
                sessions += 1;
            }
            if !resolve_projects {
                continue;
            }
            let workspace_key = row
                .get("workspaceKey")
                .or_else(|| row.get("workspace_key"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if workspace_key.is_empty()
                || row
                    .get("projectId")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty())
            {
                continue;
            }
            if let Some(identity) = identities.get(&workspace_key).and_then(Value::as_object) {
                if let Some(project_id) = identity.get("projectId").and_then(Value::as_str) {
                    row.insert(
                        String::from("projectId"),
                        Value::String(project_id.to_string()),
                    );
                    row.insert(
                        String::from("projectLabel"),
                        Value::String(
                            identity
                                .get("projectLabel")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        ),
                    );
                    projects += 1;
                }
            }
        }
    }
    result.insert(String::from("sessions"), Value::from(sessions));
    result.insert(String::from("projects"), Value::from(projects));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_identity_hashes_normalized_path() {
        let dir = std::env::temp_dir().join(format!("tm-proj-meta-{}", std::process::id()));
        let identity = project_identity("/tmp/ExampleRepo/", &dir);
        assert_eq!(identity["projectLabel"], "ExampleRepo");
        assert!(
            identity["projectId"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
    }

    #[test]
    fn project_identity_resolves_linked_worktree_to_repository() {
        let root = std::env::temp_dir().join(format!("tm-worktree-meta-{}", std::process::id()));
        let repo = root.join("repo");
        let worktree = root.join("wt");
        let git_dir = repo.join(".git/worktrees/wt");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(git_dir.join("commondir"), "../..").unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: ../repo/.git/worktrees/wt").unwrap();
        let identity = project_identity(&worktree.to_string_lossy(), &root.join("data"));
        assert_eq!(identity["projectLabel"], "repo");
    }

    #[test]
    fn deleted_worktree_uses_remembered_repository_root() {
        let root = std::env::temp_dir().join(format!("tm-worktree-cache-{}", std::process::id()));
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let missing = root.join("deleted-wt");
        let key = missing.to_string_lossy().replace('\\', "/");
        std::fs::write(
            data.join("project-roots.json"),
            serde_json::json!({ key: root.join("repo").to_string_lossy() }).to_string(),
        )
        .unwrap();
        let identity = project_identity(&missing.to_string_lossy(), &data);
        assert_eq!(identity["projectLabel"], "repo");
    }

    #[test]
    fn folds_sessions_and_workspace_identity() {
        let dir = std::env::temp_dir().join(format!("tm-proj-meta-fold-{}", std::process::id()));
        let mut scan = serde_json::json!({
            "entries": [{"client":"claude","sessionId":"s1","workspaceKey":"w"}],
            "sessions": [{"client":"claude","sessionId":"s1","firstActiveMs":1700000000000.0,"lastActiveMs":1700000001000.0,"title":"Title"}],
            "workspaces": [{"workspaceKey":"w","path":"/tmp/ExampleRepo","label":"ExampleRepo"}]
        });
        let result = apply_tokscale_session_metadata(&mut scan, true, &dir);
        assert_eq!(result["sessions"], 1);
        assert_eq!(result["projects"], 1);
        assert_eq!(scan["entries"][0]["sessionTitle"], "Title");
        assert_eq!(scan["entries"][0]["projectLabel"], "ExampleRepo");
        assert!(!scan["entries"][0]["startedAt"].as_str().unwrap().is_empty());
    }
}
