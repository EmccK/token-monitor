use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_HEADER_BYTES: usize = 8 * 1024 * 1024;

pub(crate) fn is_safe_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id != "."
        && session_id != ".."
        && !session_id.contains(['/', '\\'])
        && !session_id.contains('\0')
        && Path::new(session_id)
            .file_name()
            .and_then(|name| name.to_str())
            == Some(session_id)
}

fn inside(root: &Path, candidate: &Path) -> bool {
    candidate.strip_prefix(root).is_ok()
}

fn codex_home(home: &Path, env: &HashMap<String, String>) -> PathBuf {
    let configured = env
        .get("CODEX_HOME")
        .map(|value| value.trim())
        .unwrap_or("");
    if configured.is_empty() {
        home.join(".codex")
    } else {
        PathBuf::from(configured)
    }
}

fn codex_homes(home: &Path, _env: &HashMap<String, String>) -> Vec<PathBuf> {
    // Collector metadata is scoped to the device home. Like the JS
    // `scopedHome: true` path, neither CODEX_HOME nor inherited extra dirs are
    // consulted here; those belong to the scanner's own input contract.
    vec![codex_home(home, &HashMap::new())]
}

fn existing_file(path: &Path) -> bool {
    if path.extension().is_some_and(|extension| extension == "zst") {
        std::fs::symlink_metadata(path)
            .map(|metadata| metadata.is_file())
            .unwrap_or(false)
    } else {
        path.is_file()
    }
}

pub(crate) fn codex_session_file(codex_home: &Path, session_id: &str) -> Option<PathBuf> {
    if !is_safe_session_id(session_id) || !session_id.starts_with("rollout-") {
        return None;
    }
    let rest = session_id.strip_prefix("rollout-")?;
    if rest.len() < 11
        || rest.as_bytes()[4] != b'-'
        || rest.as_bytes()[7] != b'-'
        || rest.as_bytes()[10] != b'T'
    {
        return None;
    }
    let year = &rest[0..4];
    let month = &rest[5..7];
    let day = &rest[8..10];
    if !year.bytes().all(|byte| byte.is_ascii_digit())
        || !month.bytes().all(|byte| byte.is_ascii_digit())
        || !day.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let sessions_root = codex_home.join("sessions");
    let archived_root = codex_home.join("archived_sessions");
    let file = sessions_root
        .join(year)
        .join(month)
        .join(day)
        .join(format!("{session_id}.jsonl"));
    if !inside(&sessions_root, &file) {
        return None;
    }
    let archived = archived_root
        .join(year)
        .join(month)
        .join(day)
        .join(format!("{session_id}.jsonl"));
    let flat_archived = archived_root.join(format!("{session_id}.jsonl"));
    for suffix in ["", ".zst"] {
        for candidate in [&file, &archived, &flat_archived] {
            let path = if suffix.is_empty() {
                candidate.clone()
            } else {
                PathBuf::from(format!("{}{suffix}", candidate.display()))
            };
            if existing_file(&path) {
                return Some(path);
            }
        }
    }
    None
}

pub(crate) fn find_session_files(
    codex_home: &Path,
    wanted: &std::collections::HashSet<String>,
) -> HashMap<String, PathBuf> {
    fn walk(
        dir: &Path,
        root_rank: usize,
        depth: usize,
        wanted: &std::collections::HashSet<String>,
        found: &mut HashMap<String, (PathBuf, usize)>,
        entries_left: &mut usize,
    ) {
        if depth > 32 || *entries_left == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if *entries_left == 0 {
                return;
            }
            *entries_left -= 1;
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(&path, root_rank, depth + 1, wanted, found, entries_left);
            } else if file_type.is_file()
                && let Some(name) = path.file_name().and_then(|name| name.to_str())
            {
                let compressed = name.ends_with(".jsonl.zst");
                let plain = name.ends_with(".jsonl");
                if !compressed && !plain {
                    continue;
                }
                let id = name
                    .strip_suffix(".jsonl.zst")
                    .or_else(|| name.strip_suffix(".jsonl"))
                    .unwrap_or("");
                if !wanted.contains(id) {
                    continue;
                }
                let rank = usize::from(compressed) * 2 + root_rank;
                if found.get(id).is_none_or(|(_, existing)| rank < *existing) {
                    found.insert(id.to_string(), (path, rank));
                }
            }
        }
    }

    let mut found = HashMap::new();
    let mut entries_left = 100_000usize;
    walk(
        &codex_home.join("sessions"),
        0,
        0,
        wanted,
        &mut found,
        &mut entries_left,
    );
    walk(
        &codex_home.join("archived_sessions"),
        1,
        0,
        wanted,
        &mut found,
        &mut entries_left,
    );
    found
        .into_iter()
        .map(|(id, (path, _))| (id, path))
        .collect()
}

fn read_first_line(path: &Path) -> Option<Vec<u8>> {
    if path.extension().and_then(|extension| extension.to_str()) == Some("zst") {
        // zstd decoding is intentionally absent from this no-new-dependency
        // slice. The identity must fail closed rather than guessing.
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path).ok()?;
    let size = file.metadata().ok()?.len() as usize;
    let mut bytes = Vec::new();
    let mut position = 0usize;
    while position < MAX_HEADER_BYTES {
        let width = (64 * 1024).min(MAX_HEADER_BYTES - position);
        let mut chunk = vec![0u8; width];
        let read = file.read(&mut chunk).ok()?;
        if read == 0 {
            return Some(bytes);
        }
        if let Some(newline) = chunk[..read].iter().position(|byte| *byte == b'\n') {
            bytes.extend_from_slice(&chunk[..newline]);
            return Some(bytes);
        }
        bytes.extend_from_slice(&chunk[..read]);
        position += read;
        if position >= size {
            return Some(bytes);
        }
    }
    None
}

pub fn native_id_for_file(path: &Path) -> String {
    let metadata = std::fs::symlink_metadata(path).ok();
    if !metadata.is_some_and(|metadata| metadata.is_file()) {
        return String::new();
    }
    let Some(first) = read_first_line(path) else {
        return String::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&first) else {
        return String::new();
    };
    if value.get("type").and_then(Value::as_str) != Some("session_meta") {
        return String::new();
    }
    value
        .get("payload")
        .and_then(|payload| payload.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Resolve the accounting-native Codex conversation id only from a verified
/// transcript header. A rollout filename remains a hint, never an identity.
pub fn resolve_session_identities(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
) -> HashMap<String, String> {
    let wanted = session_ids
        .iter()
        .filter(|id| is_safe_session_id(id))
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let mut files = HashMap::new();
    let mut missing = wanted.clone();
    for codex_home in codex_homes(home, env) {
        if missing.is_empty() {
            break;
        }
        for id in missing.clone() {
            if let Some(file) = codex_session_file(&codex_home, &id) {
                files.insert(id.clone(), file);
                missing.remove(&id);
            }
        }
        for (id, file) in find_session_files(&codex_home, &missing) {
            files.insert(id.clone(), file);
            missing.remove(&id);
        }
    }
    files
        .into_iter()
        .filter_map(|(id, file)| {
            let native = native_id_for_file(&file);
            (!native.is_empty()).then_some((id, native))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_header_identity_is_retained_verbatim() {
        let root = std::env::temp_dir().join(format!(
            "tm-codex-id-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join(".codex/sessions/2026/10/11");
        std::fs::create_dir_all(&dir).unwrap();
        let id = "AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA";
        let session = "rollout-2026-10-11T10-00-00-name";
        std::fs::write(
            dir.join(format!("{session}.jsonl")),
            format!(
                "{}\n",
                serde_json::json!({"type":"session_meta","payload":{"id":id}})
            ),
        )
        .unwrap();
        let env = HashMap::new();
        let resolved = resolve_session_identities(&[session.to_string()], &root, &env);
        assert_eq!(resolved.get(session), Some(&id.to_string()));
    }

    #[test]
    fn compressed_transcript_fails_closed_without_guessing() {
        let root = std::env::temp_dir().join(format!(
            "tm-codex-zst-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join(".codex/sessions/2026/10/11");
        std::fs::create_dir_all(&dir).unwrap();
        let session = "rollout-2026-10-11T10-00-00-zst";
        std::fs::write(
            dir.join(format!("{session}.jsonl.zst")),
            b"not decoded here",
        )
        .unwrap();
        let env = HashMap::new();
        assert!(resolve_session_identities(&[session.to_string()], &root, &env).is_empty());
    }
}
