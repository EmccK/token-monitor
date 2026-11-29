use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

const FIRST_READ_BYTES: usize = 64 * 1024;
const MAX_SCAN_LINES: usize = 8;

pub fn resolve_omp_sessions_dir(home_dir: &str) -> PathBuf {
    PathBuf::from(home_dir)
        .join(".omp")
        .join("agent")
        .join("sessions")
}

fn is_safe_session_id(session_id: &str) -> bool {
    if session_id.is_empty()
        || session_id == "."
        || session_id == ".."
        || session_id.contains('\0')
        || session_id.contains(['/', '\\'])
    {
        return false;
    }
    Path::new(session_id)
        .file_name()
        .is_some_and(|name| name == session_id)
}

fn find_timestamped_session_files(root: &Path, session_ids: &[String]) -> HashMap<String, PathBuf> {
    let wanted: Vec<(String, String)> = session_ids
        .iter()
        .filter(|id| is_safe_session_id(id))
        .map(|id| (format!("{id}.jsonl"), id.clone()))
        .collect();
    let mut found = HashMap::new();
    if wanted.is_empty() {
        return found;
    }

    fn walk(dir: &Path, wanted: &[(String, String)], found: &mut HashMap<String, PathBuf>) {
        if found.len() >= wanted.len() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if found.len() >= wanted.len() {
                return;
            }
            let next_path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(&next_path, wanted, found);
            } else if file_type.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                for (filename, session_id) in wanted {
                    if name == *filename || name.ends_with(&format!("_{filename}")) {
                        found.insert(session_id.clone(), next_path.clone());
                        break;
                    }
                }
            }
        }
    }

    walk(root, &wanted, &mut found);
    found
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OmpSessionHeader {
    pub id: String,
    pub parent_session: Option<String>,
}

/// Read the session header from the first 64 KiB and at most eight non-empty
/// lines. `title` records may precede the session record; malformed JSON before
/// it means the file has no usable header.
pub fn read_omp_session_header(path: &Path) -> Option<OmpSessionHeader> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buffer = vec![0u8; FIRST_READ_BYTES];
    use std::io::Read;
    let bytes_read = file.read(&mut buffer).ok()?;
    if bytes_read == 0 {
        return None;
    }
    let text = String::from_utf8_lossy(&buffer[..bytes_read]);
    let mut lines = 0usize;
    for raw in text.split('\n') {
        if raw.is_empty() {
            continue;
        }
        lines += 1;
        if lines > MAX_SCAN_LINES {
            break;
        }
        let record: Value = serde_json::from_str(raw).ok()?;
        match record.get("type").and_then(Value::as_str) {
            Some("title") => continue,
            Some("session") => {
                let id = record.get("id").and_then(Value::as_str)?;
                return Some(OmpSessionHeader {
                    id: String::from(id),
                    parent_session: record
                        .get("parentSession")
                        .and_then(Value::as_str)
                        .map(String::from),
                });
            }
            _ => {}
        }
    }
    None
}

fn find_omp_subagent_session_files(
    root: &Path,
    session_ids: &[String],
) -> HashMap<String, PathBuf> {
    let wanted: HashSet<&str> = session_ids.iter().map(String::as_str).collect();
    let mut found = HashMap::new();
    if wanted.is_empty() {
        return found;
    }

    fn walk(
        dir: &Path,
        depth: usize,
        wanted: &HashSet<&str>,
        found: &mut HashMap<String, PathBuf>,
    ) {
        if found.len() >= wanted.len() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if found.len() >= wanted.len() {
                return;
            }
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(&path, depth + 1, wanted, found);
            } else if depth >= 2
                && file_type.is_file()
                && entry.file_name().to_string_lossy().ends_with(".jsonl")
            {
                let Some(header) = read_omp_session_header(&path) else {
                    continue;
                };
                if wanted.contains(header.id.as_str()) && !found.contains_key(&header.id) {
                    found.insert(header.id, path.clone());
                }
            }
        }
    }

    walk(root, 0, &wanted, &mut found);
    found
}

fn find_omp_session_files(root: &Path, session_ids: &[String]) -> HashMap<String, PathBuf> {
    let mut files = find_timestamped_session_files(root, session_ids);
    let unnamed: Vec<String> = session_ids
        .iter()
        .filter(|id| !files.contains_key(*id))
        .cloned()
        .collect();
    for (id, file) in find_omp_subagent_session_files(root, &unnamed) {
        files.insert(id, file);
    }
    files
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !path.is_absolute() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn absolute_lexical(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_lexical(path)
    } else {
        normalize_lexical(
            &std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("/"))
                .join(path),
        )
    }
}

fn resolve_lexical(base: &Path, value: &str) -> PathBuf {
    let raw = Path::new(value);
    if raw.is_absolute() {
        absolute_lexical(raw)
    } else {
        absolute_lexical(&base.join(raw))
    }
}

fn inside_root(root: &Path, candidate: &Path) -> bool {
    let root = absolute_lexical(root);
    let candidate = absolute_lexical(candidate);
    candidate
        .strip_prefix(root)
        .is_ok_and(|relative| !relative.as_os_str().is_empty())
}

fn live_session_present(live_sessions: &serde_json::Map<String, Value>, key: &str) -> bool {
    live_sessions.get(key).is_some_and(jssemantics::truthy)
}

/// Resolve archived pre-split Pi fork ids to the live OMP parent session that
/// already owns their usage. The parent reference can be either the parent's id
/// or a transcript path, but paths are never followed outside the OMP root.
pub fn resolve_omp_fork_parents(
    session_ids: &[String],
    live_sessions: &serde_json::Map<String, Value>,
    home_dir: &str,
) -> Vec<(String, String)> {
    let root = resolve_omp_sessions_dir(home_dir);
    let files = find_omp_session_files(&root, session_ids);
    let mut headers: HashMap<String, OmpSessionHeader> = HashMap::new();
    let mut parent_ids = HashSet::new();
    for (id, file) in &files {
        let Some(header) = read_omp_session_header(file) else {
            continue;
        };
        if header.id != *id {
            continue;
        }
        if let Some(parent_session) = &header.parent_session
            && is_safe_session_id(parent_session)
            && live_session_present(live_sessions, &format!("omp:{parent_session}"))
        {
            parent_ids.insert(parent_session.clone());
        }
        headers.insert(id.clone(), header);
    }
    let parent_ids: Vec<String> = parent_ids.into_iter().collect();
    let parent_files = find_omp_session_files(&root, &parent_ids);

    let mut parents = HashMap::new();
    for (id, header) in &headers {
        let Some(parent_reference) = &header.parent_session else {
            continue;
        };
        let Some(child_file) = files.get(id) else {
            continue;
        };
        let parent_file = parent_files
            .get(parent_reference)
            .cloned()
            .unwrap_or_else(|| {
                resolve_lexical(
                    child_file.parent().unwrap_or_else(|| Path::new("")),
                    parent_reference,
                )
            });
        if !inside_root(&root, &parent_file) {
            continue;
        }
        let Some(parent) = read_omp_session_header(&parent_file) else {
            continue;
        };
        if parent.id != *id && live_session_present(live_sessions, &format!("omp:{}", parent.id)) {
            parents.insert(id.clone(), format!("omp:{}", parent.id));
        }
    }

    session_ids
        .iter()
        .filter_map(|id| parents.get(id).map(|parent| (id.clone(), parent.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_home(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "tm-omp-reconcile-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    struct Fixture {
        home: PathBuf,
        parent: PathBuf,
        fork: PathBuf,
    }

    fn fixture(name: &str, parent_reference: &str) -> Fixture {
        let home = temp_home(name);
        let root = home.join(".omp/agent/sessions/bucket");
        let parent = if parent_reference == "task-parent" {
            root.join("2026-11-02T09-00-00_main/Tan-parent.jsonl")
        } else {
            root.join("2026-11-02T10-00-00_parent.jsonl")
        };
        let fork = if parent_reference == "task" {
            root.join("2026-11-02T10-00-00_parent/Tan-test.jsonl")
        } else if parent_reference == "task-parent" {
            root.join("2026-11-02T09-00-00_main/Tan-parent/Tan-fork.jsonl")
        } else {
            root.join("2026-11-02T11-00-00_fork.jsonl")
        };
        std::fs::create_dir_all(parent.parent().unwrap()).unwrap();
        std::fs::create_dir_all(fork.parent().unwrap()).unwrap();
        std::fs::write(
            &parent,
            serde_json::to_string(&serde_json::json!({"type":"session","id":"parent"})).unwrap()
                + "\n",
        )
        .unwrap();
        let parent_session = if parent_reference == "path" {
            parent.to_string_lossy().into_owned()
        } else {
            String::from("parent")
        };
        std::fs::write(
            &fork,
            concat!(
                "{\"type\":\"title\",\"title\":\"synthetic\"}\n",
                "{\"type\":\"session\",\"id\":\"fork\",\"parentSession\":\"",
            )
            .to_string()
                + &parent_session
                + "\"}\n",
        )
        .unwrap();
        Fixture { home, parent, fork }
    }

    fn live_parent() -> serde_json::Map<String, Value> {
        serde_json::Map::from_iter([(
            String::from("omp:parent"),
            serde_json::json!({"sessionId":"parent"}),
        )])
    }

    fn ids() -> Vec<String> {
        vec![String::from("fork")]
    }

    #[test]
    fn resolves_id_path_and_task_named_parent_references() {
        for reference in ["parent", "path", "task", "task-parent"] {
            let fixture = fixture(reference, reference);
            let resolved =
                resolve_omp_fork_parents(&ids(), &live_parent(), fixture.home.to_str().unwrap());
            assert_eq!(
                resolved,
                vec![(String::from("fork"), String::from("omp:parent"))],
                "{reference}"
            );
            let _ = std::fs::remove_dir_all(fixture.home);
        }
    }

    #[test]
    fn unsupported_or_unsafe_reconciliation_is_empty() {
        for scenario in [
            "missing-parent-file",
            "missing-fork",
            "wrong-header",
            "outside-root",
            "no-live-parent",
            "falsy-live-parent",
        ] {
            let fixture = &fixture("unsupported", "parent");
            if scenario == "missing-parent-file" {
                std::fs::remove_file(&fixture.parent).unwrap();
            }
            if scenario == "missing-fork" {
                std::fs::remove_file(&fixture.fork).unwrap();
            }
            if scenario == "wrong-header" {
                std::fs::write(
                    &fixture.fork,
                    "{\"type\":\"session\",\"id\":\"other\",\"parentSession\":\"parent\"}\n",
                )
                .unwrap();
            }
            if scenario == "outside-root" {
                let outside = fixture.home.join("parent.jsonl");
                std::fs::copy(&fixture.parent, &outside).unwrap();
                std::fs::write(
                    &fixture.fork,
                    format!(
                        "{{\"type\":\"session\",\"id\":\"fork\",\"parentSession\":\"{}\"}}\n",
                        outside.to_string_lossy()
                    ),
                )
                .unwrap();
            }
            let live = if scenario == "no-live-parent" {
                serde_json::Map::new()
            } else if scenario == "falsy-live-parent" {
                serde_json::Map::from_iter([(String::from("omp:parent"), Value::Null)])
            } else {
                live_parent()
            };
            assert!(
                resolve_omp_fork_parents(&ids(), &live, fixture.home.to_str().unwrap()).is_empty(),
                "{scenario}"
            );
            let _ = std::fs::remove_dir_all(&fixture.home);
        }
    }

    #[test]
    fn header_reader_skips_title_and_stops_on_malformed_json() {
        let home = temp_home("header");
        let file = home.join("session.jsonl");
        std::fs::write(
            &file,
            "{\"type\":\"title\",\"title\":\"x\"}\n{\"type\":\"session\",\"id\":\"s\",\"parentSession\":\"p\"}\n",
        )
        .unwrap();
        assert_eq!(
            read_omp_session_header(&file),
            Some(OmpSessionHeader {
                id: String::from("s"),
                parent_session: Some(String::from("p")),
            })
        );
        std::fs::write(&file, "not json\n{\"type\":\"session\",\"id\":\"s\"}\n").unwrap();
        assert_eq!(read_omp_session_header(&file), None);
        let _ = std::fs::remove_dir_all(home);
    }
}
