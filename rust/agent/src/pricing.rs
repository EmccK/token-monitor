use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

use crate::tokscale::{ResolvedTokscaleBinary, resolve_platform_binary};

const CATALOG_FILES: [&str; 3] = [
    "pricing-litellm.json",
    "pricing-openrouter.json",
    "pricing-models-dev.json",
];

fn env_object(env: &[(String, String)]) -> Value {
    let mut object = Map::new();
    for (key, value) in env {
        object.insert(key.clone(), Value::String(value.clone()));
    }
    Value::Object(object)
}

fn config_dir(env: &[(String, String)]) -> Result<String, String> {
    tokscaleconfig_rs::port::tokscale_config_dir(
        json!({ "env": env_object(env), "windowsFolders": crate::sources::windows_folders_json() }),
    )?
    .as_str()
    .map(str::to_string)
    .ok_or_else(|| String::from("tokscaleConfigDir did not return a string"))
}

fn custom_pricing_path(env: &[(String, String)]) -> Result<String, String> {
    tokscaleconfig_rs::port::custom_pricing_path(
        json!({ "env": env_object(env), "windowsFolders": crate::sources::windows_folders_json() }),
    )?
    .as_str()
    .map(str::to_string)
    .ok_or_else(|| String::from("customPricingPath did not return a string"))
}

#[cfg(unix)]
fn millis(seconds: i64, nanoseconds: i64) -> f64 {
    seconds as f64 * 1000.0 + nanoseconds as f64 / 1_000_000.0
}

#[cfg(unix)]
fn stat_identity(path: &Path) -> Value {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata(path) {
        Ok(metadata) => json!([
            path.display().to_string(),
            metadata.len(),
            millis(metadata.mtime(), metadata.mtime_nsec()),
            millis(metadata.ctime(), metadata.ctime_nsec())
        ]),
        Err(_) => json!([path.display().to_string(), "missing"]),
    }
}

#[cfg(not(unix))]
fn stat_identity(path: &Path) -> Value {
    fn system_millis(time: std::io::Result<std::time::SystemTime>) -> f64 {
        time.ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| {
                duration.as_secs() as f64 * 1000.0 + duration.subsec_nanos() as f64 / 1_000_000.0
            })
            .unwrap_or(0.0)
    }
    match std::fs::metadata(path) {
        Ok(metadata) => json!([
            path.display().to_string(),
            metadata.len(),
            system_millis(metadata.modified()),
            system_millis(metadata.created())
        ]),
        Err(_) => json!([path.display().to_string(), "missing"]),
    }
}

fn binary_stat_identity(path: &Path) -> Option<Value> {
    let identity = stat_identity(path);
    let mut values = identity.as_array().cloned().unwrap_or_default();
    if values.len() != 4 {
        return None;
    }
    values.remove(0);
    Some(Value::Array(values))
}

fn catalog_revision(env: &[(String, String)]) -> Result<Value, String> {
    let config = config_dir(env)?;
    Ok(Value::Array(
        CATALOG_FILES
            .iter()
            .map(|name| stat_identity(&Path::new(&config).join("cache").join(name)))
            .collect(),
    ))
}

fn read_tokscale_bundled_build() -> Value {
    let mut candidates = Vec::new();
    for start in [std::env::current_exe().ok(), std::env::current_dir().ok()]
        .into_iter()
        .flatten()
    {
        for ancestor in start.ancestors() {
            let candidate = ancestor
                .join("scripts")
                .join("vendor")
                .join("tokscale.json");
            if candidate.is_file() && !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    let manifest = candidates
        .into_iter()
        .find_map(|path| {
            std::fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        })
        .unwrap_or(Value::Null);
    let mode = manifest.get("mode");
    if !(mode.is_none() || mode == Some(&Value::Null) || mode == Some(&json!("override"))) {
        return Value::Null;
    }
    let Some(commit) = manifest.get("commit").and_then(Value::as_str) else {
        return Value::Null;
    };
    if commit.len() != 40 || !commit.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Value::Null;
    }
    let Some(release_tag) = manifest.get("releaseTag").and_then(Value::as_str) else {
        return Value::Null;
    };
    if release_tag.is_empty() {
        return Value::Null;
    }
    let mut build = Map::new();
    build.insert(
        String::from("releaseTag"),
        Value::String(release_tag.to_string()),
    );
    build.insert(String::from("commit"), Value::String(commit.to_string()));
    Value::Object(build)
}

fn io_error_code(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::NotFound => "ENOENT",
        std::io::ErrorKind::PermissionDenied => "EACCES",
        _ => "unreadable",
    }
}

fn hash_json(hasher: &mut Sha256, value: &Value) {
    hasher.update(serde_json::to_string(value).unwrap_or_else(|_| String::from("null")));
}

pub(crate) fn pricing_fingerprint_for_binary(
    env: Vec<(String, String)>,
    platform: &str,
    binary: &ResolvedTokscaleBinary,
) -> Result<String, String> {
    let env = crate::tokscale::tokscale_env_with_blanks_dropped(env, platform);
    let pricing_path = custom_pricing_path(&env)?;
    let mut hasher = Sha256::new();
    hash_json(&mut hasher, &catalog_revision(&env)?);
    hasher.update(&pricing_path);
    match std::fs::read(&pricing_path) {
        Ok(bytes) => hasher.update(bytes),
        Err(error) => hasher.update(format!("|file:{}", io_error_code(&error))),
    }
    hash_json(
        &mut hasher,
        &json!([
            binary.source,
            binary.path.display().to_string(),
            binary.version,
            read_tokscale_bundled_build()
        ]),
    );
    if let Some(identity) = binary_stat_identity(&binary.path) {
        hash_json(&mut hasher, &identity);
    } else {
        hasher.update("|binary:missing");
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn host_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

pub fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}

pub fn pricing_fingerprint(
    env: Vec<(String, String)>,
    platform: &str,
    arch: &str,
) -> Result<String, String> {
    let binary = resolve_platform_binary(platform, arch)
        .ok_or_else(|| String::from("tokscale binary unavailable"))?;
    pricing_fingerprint_for_binary(env, platform, &binary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binary(root: &Path) -> ResolvedTokscaleBinary {
        let path = root.join("tokscale-fake");
        std::fs::write(&path, "binary").unwrap();
        ResolvedTokscaleBinary {
            source: String::from("bundled"),
            path,
            version: Some(String::from("1.2.3")),
        }
    }

    #[test]
    fn fingerprint_tracks_custom_pricing_catalog_and_binary_identity() {
        let root = std::env::temp_dir().join(format!("tm-pricing-fp-{}", std::process::id()));
        let config = root.join("config");
        std::fs::create_dir_all(config.join("cache")).unwrap();
        let binary = binary(&root);
        let env = || {
            vec![(
                String::from("TOKSCALE_CONFIG_DIR"),
                config.display().to_string(),
            )]
        };
        let first = pricing_fingerprint_for_binary(env(), "darwin", &binary).unwrap();
        assert_eq!(
            first,
            pricing_fingerprint_for_binary(env(), "darwin", &binary).unwrap()
        );

        std::fs::write(config.join("custom-pricing.json"), "{}").unwrap();
        let custom = pricing_fingerprint_for_binary(env(), "darwin", &binary).unwrap();
        assert_ne!(first, custom);

        std::fs::write(config.join("cache").join(CATALOG_FILES[0]), "{}").unwrap();
        let catalog = pricing_fingerprint_for_binary(env(), "darwin", &binary).unwrap();
        assert_ne!(custom, catalog);

        std::fs::write(&binary.path, "replacement-binary").unwrap();
        let replacement = pricing_fingerprint_for_binary(env(), "darwin", &binary).unwrap();
        assert_ne!(catalog, replacement);

        let _ = std::fs::remove_dir_all(root);
    }
}
