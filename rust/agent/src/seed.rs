use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    serde_json::from_str(&text).ok()
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temp = PathBuf::from(format!("{}.tmp", path.display()));
    let body = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    std::fs::write(&temp, format!("{body}\n")).map_err(|error| error.to_string())?;
    std::fs::rename(&temp, path).map_err(|error| error.to_string())
}

fn string_array(values: &[String]) -> Value {
    Value::Array(values.iter().cloned().map(Value::String).collect())
}

pub fn seed_agent_clients(
    resolved: &str,
    data_dir: &Path,
    persist: bool,
) -> Result<String, String> {
    let marker_path = data_dir.join("seeded-client-splits.json");
    let stored = read_json(&marker_path);
    if let Some(record) = stored.as_ref().filter(|value| value.is_object()) {
        if record.get("sourceCsv").and_then(Value::as_str) == Some(resolved)
            && let Some(clients) = record.get("clients").and_then(Value::as_str)
            && !clients.is_empty()
        {
            return Ok(clients.to_string());
        }
    }
    let applied: Vec<String> = stored
        .as_ref()
        .filter(|value| value.is_object())
        .filter(|record| record.get("sourceCsv").is_some_and(Value::is_string))
        .and_then(|record| record.get("applied").and_then(Value::as_array))
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .map(str::to_lowercase)
                .filter(|value| !value.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut options = Map::new();
    options.insert(String::from("applied"), string_array(&applied));
    let seeded = clientidentitysplits_rs::port::seed_split_clients(
        Value::String(resolved.to_string()),
        Value::Object(options),
    )?;
    let clients = seeded
        .get("clients")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if persist {
        let mut seen = applied;
        if let Some(values) = seeded.get("evaluated").and_then(Value::as_array) {
            for value in values.iter().filter_map(Value::as_str) {
                let normalized = value.trim().to_lowercase();
                if !normalized.is_empty() && !seen.contains(&normalized) {
                    seen.push(normalized);
                }
            }
        }
        let record = json!({
            "version": 1,
            "applied": seen,
            "sourceCsv": resolved,
            "clients": clients,
        });
        if let Err(error) = write_json_atomic(&marker_path, &record) {
            eprintln!("[agent] could not record the client-identity migration: {error}");
        }
    }
    Ok(clients)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("token-monitor-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn seeds_pi_split_once_and_persists_result() {
        let dir = temp_dir("seed");
        assert_eq!(seed_agent_clients("pi", &dir, true).unwrap(), "pi,omp");
        assert_eq!(seed_agent_clients("pi", &dir, true).unwrap(), "pi,omp");
        let raw = std::fs::read_to_string(dir.join("seeded-client-splits.json")).unwrap();
        assert!(raw.contains("\"sourceCsv\": \"pi\""));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dry_run_does_not_consume_seed() {
        let dir = temp_dir("dry");
        assert_eq!(seed_agent_clients("pi", &dir, false).unwrap(), "pi,omp");
        assert!(!dir.join("seeded-client-splits.json").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_split_is_not_duplicated() {
        let dir = temp_dir("explicit");
        assert_eq!(
            seed_agent_clients("pi,omp,codex", &dir, true).unwrap(),
            "pi,omp,codex"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
