use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_HEADER_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
struct NativeIdentityCacheEntry {
    fingerprint: String,
    id: String,
}

fn native_identity_cache() -> &'static std::sync::Mutex<HashMap<PathBuf, NativeIdentityCacheEntry>>
{
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<HashMap<PathBuf, NativeIdentityCacheEntry>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

#[cfg(unix)]
fn native_identity_fingerprint(metadata: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        metadata.dev(),
        metadata.ino(),
        metadata.size(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec()
    )
}

#[cfg(windows)]
fn native_identity_fingerprint(metadata: &std::fs::Metadata) -> String {
    use std::os::windows::fs::MetadataExt;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "{}:{}:{}:{}",
        metadata.volume_serial_number().unwrap_or(0),
        metadata.file_index().unwrap_or(0),
        metadata.len(),
        modified
    )
}

#[cfg(not(any(unix, windows)))]
fn native_identity_fingerprint(metadata: &std::fs::Metadata) -> String {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}:{}", metadata.len(), modified)
}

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
    if crate::codextranscript::is_compressed_codex_transcript(path) {
        let bytes = crate::codextranscript::read_compressed_codex_transcript(path).ok()?;
        let end = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap_or(bytes.len());
        return (end <= MAX_HEADER_BYTES).then(|| bytes[..end].to_vec());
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
    let Some(metadata) = metadata.filter(|metadata| metadata.is_file()) else {
        return String::new();
    };
    let fingerprint = native_identity_fingerprint(&metadata);
    if let Some(cached) = native_identity_cache()
        .lock()
        .expect("native identity cache mutex poisoned")
        .get(path)
        && cached.fingerprint == fingerprint
    {
        return cached.id.clone();
    }
    let Some(first) = read_first_line(path) else {
        return String::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&first) else {
        return String::new();
    };
    let id = if value.get("type").and_then(Value::as_str) == Some("session_meta") {
        value
            .get("payload")
            .and_then(|payload| payload.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    native_identity_cache()
        .lock()
        .expect("native identity cache mutex poisoned")
        .insert(
            path.to_path_buf(),
            NativeIdentityCacheEntry {
                fingerprint,
                id: id.clone(),
            },
        );
    id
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

    fn zstd(bytes: &[u8]) -> Vec<u8> {
        zstd::stream::encode_all(bytes, 1).unwrap()
    }

    fn compressed_identity_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "tm-codex-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn compressed_identity_reads_verified_header_across_frames() {
        let root = compressed_identity_root("zst-positive");
        let dir = root.join(".codex/sessions/2026/10/11");
        std::fs::create_dir_all(&dir).unwrap();
        let id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let session = "rollout-2026-10-11T10-00-00-zst";
        let header = serde_json::json!({"type":"session_meta","payload":{"id":id}}).to_string();
        let first = zstd(format!("{header}\n").as_bytes());
        let second = zstd(b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n");
        let mut bytes = first;
        bytes.extend_from_slice(&second);
        std::fs::write(dir.join(format!("{session}.jsonl.zst")), bytes).unwrap();
        let env = HashMap::new();
        assert_eq!(
            resolve_session_identities(&[session.to_string()], &root, &env).get(session),
            Some(&id.to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn compressed_identity_keeps_exact_8mib_header_and_rejects_one_byte_beyond() {
        let root = compressed_identity_root("zst-header-boundary");
        let file = root.join("session.jsonl.zst");
        let id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let header = |padding: &str| {
            serde_json::json!({"type":"session_meta","payload":{"id":id,"padding":padding}})
                .to_string()
        };
        let padding_len = MAX_HEADER_BYTES - header("").len();
        let exact = header(&"x".repeat(padding_len));
        assert_eq!(exact.len(), MAX_HEADER_BYTES);
        std::fs::write(&file, zstd(exact.as_bytes())).unwrap();
        assert_eq!(native_id_for_file(&file), id);
        let beyond = header(&"x".repeat(padding_len + 1));
        assert_eq!(beyond.len(), MAX_HEADER_BYTES + 1);
        std::fs::write(&file, zstd(beyond.as_bytes())).unwrap();
        assert_eq!(native_id_for_file(&file), "");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn plain_archived_transcript_outranks_compressed_live_candidate() {
        let root = compressed_identity_root("zst-priority");
        let codex_home = root.join(".codex");
        let live = codex_home.join("sessions/2026/10/11");
        let archived = codex_home.join("archived_sessions/2026/10/11");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::create_dir_all(&archived).unwrap();
        let session = "rollout-2026-10-11T10-00-00-priority";
        let compressed_live = live.join(format!("{session}.jsonl.zst"));
        let plain_archived = archived.join(format!("{session}.jsonl"));
        std::fs::write(&compressed_live, zstd(b"{}\n")).unwrap();
        assert_eq!(
            codex_session_file(&codex_home, session),
            Some(compressed_live.clone())
        );
        std::fs::write(&plain_archived, "{}\n").unwrap();
        assert_eq!(
            codex_session_file(&codex_home, session),
            Some(plain_archived.clone())
        );
        let wanted = std::collections::HashSet::from([session.to_string()]);
        assert_eq!(
            find_session_files(&codex_home, &wanted).get(session),
            Some(&plain_archived)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn compressed_identity_cache_revalidates_replacement_delete_and_directory_substitution() {
        let root = compressed_identity_root("zst-cache-invalidation");
        let file = root.join("session.jsonl.zst");
        let first_id = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
        let second_id = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
        let write = |id: &str| {
            let header = serde_json::json!({"type":"session_meta","payload":{"id":id}}).to_string();
            std::fs::write(&file, zstd(format!("{header}\n").as_bytes())).unwrap();
        };
        write(first_id);
        assert_eq!(native_id_for_file(&file), first_id);
        assert_eq!(native_id_for_file(&file), first_id);
        write(second_id);
        assert_eq!(native_id_for_file(&file), second_id);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(native_id_for_file(&file), "");
        std::fs::create_dir(&file).unwrap();
        assert_eq!(native_id_for_file(&file), "");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn compressed_identity_does_not_follow_symlinks() {
        let root = compressed_identity_root("zst-symlink");
        let id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        let target = root.join("target.jsonl.zst");
        let link = root.join("link.jsonl.zst");
        let header = serde_json::json!({"type":"session_meta","payload":{"id":id}}).to_string();
        std::fs::write(&target, zstd(format!("{header}\n").as_bytes())).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(native_id_for_file(&link), "");
        let _ = std::fs::remove_dir_all(root);
    }
}
