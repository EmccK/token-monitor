use notify::{
    Config, Event, EventKind, EventKindMask, PollWatcher, RecommendedWatcher, RecursiveMode,
    Watcher,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::watchpolicy::{WatchPolicyEntry, watch_path_ignored};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEventKind {
    Add,
    AddDir,
    Change,
    Unlink,
    UnlinkDir,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub kind: WatchEventKind,
    pub path: String,
    pub unlinked_exporter: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchFailure {
    pub message: String,
    pub descriptor_code: Option<&'static str>,
}

impl WatchFailure {
    fn new(message: String, descriptor_code: Option<&'static str>) -> Self {
        Self {
            message,
            descriptor_code,
        }
    }
}

impl std::fmt::Display for WatchFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn descriptor_code_for_io(error: &std::io::Error) -> Option<&'static str> {
    #[cfg(not(unix))]
    let _ = error;
    #[cfg(unix)]
    match error.raw_os_error() {
        // POSIX descriptor/watch budget failures shared by Linux and macOS.
        Some(23) => return Some("ENFILE"),
        Some(24) => return Some("EMFILE"),
        Some(28) => return Some("ENOSPC"),
        _ => {}
    }
    None
}

pub fn watch_descriptor_error_code(error: &notify::Error) -> Option<&'static str> {
    match &error.kind {
        notify::ErrorKind::MaxFilesWatch => Some("ENOSPC"),
        notify::ErrorKind::Io(error) => descriptor_code_for_io(error),
        _ => None,
    }
}

fn failure_from_notify(error: &notify::Error, context: Option<&Path>) -> WatchFailure {
    let descriptor_code = watch_descriptor_error_code(error);
    let message = match context {
        Some(path) => format!("{}: {error}", path.display()),
        None => error.to_string(),
    };
    WatchFailure::new(message, descriptor_code)
}

enum Backend {
    Native(RecommendedWatcher),
    Poll(PollWatcher),
}

impl Backend {
    fn watch(&mut self, path: &Path, recursive: bool) -> Result<(), notify::Error> {
        let mode = if recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        match self {
            Self::Native(watcher) => watcher.watch(path, mode),
            Self::Poll(watcher) => watcher.watch(path, mode),
        }
    }

    fn unwatch(&mut self, path: &Path) -> Result<(), notify::Error> {
        match self {
            Self::Native(watcher) => watcher.unwatch(path),
            Self::Poll(watcher) => watcher.unwatch(path),
        }
    }
}

/// Filesystem event primitive. It deliberately does not schedule collection:
/// scan debounce, write stability and exact today deltas belong to the
/// collector runtime above it.
pub struct WatchPrimitive {
    backend: Backend,
    receiver: UnboundedReceiver<Result<Event, notify::Error>>,
    entries: Vec<WatchPolicyEntry>,
    watched_dirs: HashSet<String>,
    expanded_dirs: HashSet<PathBuf>,
    manual_registration: bool,
    errors: Vec<WatchFailure>,
}

fn push_event(
    entries: &[WatchPolicyEntry],
    normalized: &mut Vec<WatchEvent>,
    kind: WatchEventKind,
    path: &Path,
) {
    if watch_path_ignored(entries, &path.to_string_lossy()) {
        return;
    }
    let resolved = path.to_string_lossy().into_owned();
    let unlinked_exporter = (kind == WatchEventKind::Unlink)
        .then(|| {
            entries.iter().find_map(|entry| {
                let exporter = entry.copilot_exporter()?;
                exporter
                    .matches(&resolved)
                    .then(|| exporter.canonical_file().to_string())
            })
        })
        .flatten();
    normalized.push(WatchEvent {
        kind,
        path: resolved,
        unlinked_exporter,
    });
}

impl WatchPrimitive {
    pub fn start(
        dirs: &[String],
        entries: Vec<WatchPolicyEntry>,
        use_polling: bool,
    ) -> Result<Self, WatchFailure> {
        let (sender, notify_receiver) = channel();
        let (async_sender, receiver) = unbounded_channel();
        std::thread::spawn(move || {
            while let Ok(event) = notify_receiver.recv() {
                if async_sender.send(event).is_err() {
                    break;
                }
            }
        });
        let config = Config::default().with_event_kinds(EventKindMask::CORE);
        let backend = if use_polling {
            Backend::Poll(
                PollWatcher::new(sender, config.with_poll_interval(Duration::from_secs(2)))
                    .map_err(|error| failure_from_notify(&error, None))?,
            )
        } else {
            Backend::Native(
                RecommendedWatcher::new(sender, config)
                    .map_err(|error| failure_from_notify(&error, None))?,
            )
        };
        let manual_registration =
            use_polling || !(cfg!(target_os = "macos") || cfg!(target_os = "windows"));
        let mut primitive = Self {
            backend,
            receiver,
            entries,
            watched_dirs: HashSet::new(),
            expanded_dirs: HashSet::new(),
            manual_registration,
            errors: Vec::new(),
        };
        for dir in dirs {
            primitive.register_root(Path::new(dir))?;
        }
        Ok(primitive)
    }

    fn ignored(&self, path: &Path) -> bool {
        watch_path_ignored(&self.entries, &path.to_string_lossy())
    }

    fn register_root(&mut self, root: &Path) -> Result<(), WatchFailure> {
        if self.manual_registration {
            return self.register_tree(root);
        }
        let key = root.to_string_lossy().into_owned();
        if self.watched_dirs.insert(key) {
            self.backend
                .watch(root, true)
                .map_err(|error| failure_from_notify(&error, Some(root)))?;
        }
        Ok(())
    }

    fn register_tree(&mut self, root: &Path) -> Result<(), WatchFailure> {
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            if self.ignored(&dir) {
                continue;
            }
            let key = dir.to_string_lossy().into_owned();
            if self.watched_dirs.insert(key) {
                self.backend
                    .watch(&dir, false)
                    .map_err(|error| failure_from_notify(&error, Some(&dir)))?;
            }
            let Ok(canonical) = std::fs::canonicalize(&dir) else {
                continue;
            };
            if !self.expanded_dirs.insert(canonical) {
                continue;
            }
            let Ok(children) = std::fs::read_dir(&dir) else {
                continue;
            };
            for child in children.flatten() {
                let path = child.path();
                let Ok(file_type) = child.file_type() else {
                    continue;
                };
                let descend = file_type.is_dir()
                    || (file_type.is_symlink()
                        && std::fs::metadata(&path)
                            .map(|stat| stat.is_dir())
                            .unwrap_or(false));
                if descend {
                    pending.push(path);
                }
            }
        }
        Ok(())
    }

    fn drop_watched_tree(&mut self, path: &Path) {
        let key = path.to_string_lossy().into_owned();
        let prefix = format!("{key}{}", std::path::MAIN_SEPARATOR);
        let stale = self
            .watched_dirs
            .iter()
            .filter(|dir| *dir == &key || dir.starts_with(&prefix))
            .cloned()
            .collect::<Vec<_>>();
        for dir in stale {
            let _ = self.backend.unwatch(Path::new(&dir));
            self.watched_dirs.remove(&dir);
        }
    }

    fn add_or_change(path: &Path) -> WatchEventKind {
        if std::fs::metadata(path)
            .map(|stat| stat.is_dir())
            .unwrap_or(false)
        {
            WatchEventKind::AddDir
        } else {
            WatchEventKind::Add
        }
    }

    fn normalize_event(&mut self, event: Event) -> Vec<WatchEvent> {
        let mut normalized = Vec::new();
        let entries = self.entries.clone();
        let mut push = |kind, path: &Path| push_event(&entries, &mut normalized, kind, path);
        match event.kind {
            EventKind::Create(kind) => {
                for path in &event.paths {
                    let kind = if matches!(kind, notify::event::CreateKind::Folder) {
                        WatchEventKind::AddDir
                    } else if matches!(kind, notify::event::CreateKind::File) {
                        WatchEventKind::Add
                    } else {
                        Self::add_or_change(path)
                    };
                    if self.manual_registration
                        && kind == WatchEventKind::AddDir
                        && let Err(error) = self.register_tree(path)
                    {
                        self.errors.push(error);
                    }
                    push(kind, path);
                }
            }
            EventKind::Remove(kind) => {
                for path in &event.paths {
                    self.drop_watched_tree(path);
                    let kind = if matches!(kind, notify::event::RemoveKind::Folder) {
                        WatchEventKind::UnlinkDir
                    } else {
                        WatchEventKind::Unlink
                    };
                    push(kind, path);
                }
            }
            EventKind::Modify(notify::event::ModifyKind::Name(mode)) => match mode {
                notify::event::RenameMode::Both if event.paths.len() >= 2 => {
                    let from = &event.paths[0];
                    let to = &event.paths[1];
                    self.drop_watched_tree(from);
                    push(WatchEventKind::Unlink, from);
                    let kind = Self::add_or_change(to);
                    if self.manual_registration
                        && kind == WatchEventKind::AddDir
                        && let Err(error) = self.register_tree(to)
                    {
                        self.errors.push(error);
                    }
                    push(kind, to);
                }
                notify::event::RenameMode::From => {
                    for path in &event.paths {
                        self.drop_watched_tree(path);
                        push(WatchEventKind::Unlink, path);
                    }
                }
                notify::event::RenameMode::To => {
                    for path in &event.paths {
                        let kind = Self::add_or_change(path);
                        if self.manual_registration
                            && kind == WatchEventKind::AddDir
                            && let Err(error) = self.register_tree(path)
                        {
                            self.errors.push(error);
                        }
                        push(kind, path);
                    }
                }
                _ => {
                    for path in &event.paths {
                        if std::fs::metadata(path).is_ok() {
                            let kind = Self::add_or_change(path);
                            if kind == WatchEventKind::AddDir
                                && let Err(error) = self.register_tree(path)
                            {
                                self.errors.push(error);
                            }
                            push(kind, path);
                        } else {
                            self.drop_watched_tree(path);
                            push(WatchEventKind::Unlink, path);
                        }
                    }
                }
            },
            EventKind::Modify(_) => {
                for path in &event.paths {
                    if std::fs::metadata(path)
                        .map(|stat| stat.is_file())
                        .unwrap_or(false)
                    {
                        push(WatchEventKind::Change, path);
                    }
                }
            }
            EventKind::Any => {
                for path in &event.paths {
                    if std::fs::metadata(path)
                        .map(|stat| stat.is_file())
                        .unwrap_or(false)
                    {
                        push(WatchEventKind::Change, path);
                    } else {
                        push(WatchEventKind::Other, path);
                    }
                }
            }
            EventKind::Other => {
                for path in &event.paths {
                    push(WatchEventKind::Other, path);
                }
            }
            EventKind::Access(_) => {}
        }
        normalized
    }

    fn drain_notify_events<I>(&mut self, raw_events: I) -> (Vec<WatchEvent>, Vec<WatchFailure>)
    where
        I: IntoIterator<Item = Result<Event, notify::Error>>,
    {
        let mut events = Vec::new();
        for raw in raw_events {
            match raw {
                Ok(event) => events.extend(self.normalize_event(event)),
                Err(error) => self.errors.push(failure_from_notify(&error, None)),
            }
        }
        (events, std::mem::take(&mut self.errors))
    }

    pub fn drain(&mut self) -> (Vec<WatchEvent>, Vec<WatchFailure>) {
        let mut raw_events = Vec::new();
        while let Ok(event) = self.receiver.try_recv() {
            raw_events.push(event);
        }
        self.drain_notify_events(raw_events)
    }

    /// Wait for the next filesystem event batch without polling the Tokio loop.
    /// Events already queued behind the first one are drained into the same batch.
    pub async fn next_batch(&mut self) -> Option<(Vec<WatchEvent>, Vec<WatchFailure>)> {
        let first = self.receiver.recv().await?;
        let mut raw_events = vec![first];
        while let Ok(event) = self.receiver.try_recv() {
            raw_events.push(event);
        }
        Some(self.drain_notify_events(raw_events))
    }

    #[cfg(test)]
    fn watched_dirs(&self) -> Vec<String> {
        let mut dirs = self.watched_dirs.iter().cloned().collect::<Vec<_>>();
        dirs.sort();
        dirs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_watch_limit_maps_to_descriptor_fallback_code() {
        let error = notify::Error::new(notify::ErrorKind::MaxFilesWatch);
        assert_eq!(watch_descriptor_error_code(&error), Some("ENOSPC"));
    }

    #[cfg(unix)]
    #[test]
    fn posix_descriptor_io_errors_keep_original_codes() {
        let emfile = notify::Error::io(std::io::Error::from_raw_os_error(24));
        let enfile = notify::Error::io(std::io::Error::from_raw_os_error(23));
        let enospc = notify::Error::io(std::io::Error::from_raw_os_error(28));
        assert_eq!(watch_descriptor_error_code(&emfile), Some("EMFILE"));
        assert_eq!(watch_descriptor_error_code(&enfile), Some("ENFILE"));
        assert_eq!(watch_descriptor_error_code(&enospc), Some("ENOSPC"));
    }
    use crate::sources::watch_client_roots;
    use crate::watchpolicy::build_watch_policy;
    use std::collections::HashMap;

    #[test]
    fn registration_prunes_ignored_dependency_trees() {
        let base = std::env::temp_dir().join(format!("tm-watch-primitive-{}", std::process::id()));
        let home = base.join("home");
        let desktop = home.join("Library/Application Support/Claude/local-agent-mode-sessions");
        let projects = desktop.join("session/.claude/projects");
        std::fs::create_dir_all(desktop.join("session/node_modules/pkg")).unwrap();
        std::fs::create_dir_all(projects.join("session")).unwrap();
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let roots = watch_client_roots("claude", &env, &home.to_string_lossy(), platform).unwrap();
        let dirs = roots.get("claude").cloned().unwrap();
        let entries = build_watch_policy("claude", &env, &home.to_string_lossy(), platform)
            .unwrap()
            .entries;
        let watcher = WatchPrimitive::start(&dirs, entries, true).unwrap();
        let watched = watcher.watched_dirs();
        assert!(watched.iter().any(|dir| dir.ends_with("session")));
        assert!(!watched.iter().any(|dir| dir.contains("node_modules")));
        drop(watcher);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn next_batch_waits_for_async_events() {
        let base = std::env::temp_dir().join(format!("tm-watch-async-{}", std::process::id()));
        let home = base.join("home");
        let projects = home.join(".claude/projects");
        std::fs::create_dir_all(&projects).unwrap();
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let roots = watch_client_roots("claude", &env, &home.to_string_lossy(), platform).unwrap();
        let dirs = roots.get("claude").cloned().unwrap();
        let entries = build_watch_policy("claude", &env, &home.to_string_lossy(), platform)
            .unwrap()
            .entries;
        let mut watcher = WatchPrimitive::start(&dirs, entries, true).unwrap();
        let transcript = projects.join("async.jsonl");
        std::fs::write(&transcript, "{}\n").unwrap();
        let transcript = transcript.to_string_lossy().into_owned();
        let batch = tokio::time::timeout(std::time::Duration::from_secs(8), watcher.next_batch())
            .await
            .unwrap()
            .unwrap();
        assert!(
            batch.0.iter().any(|event| event.path == transcript),
            "events: {:?}",
            batch.0
        );
        assert!(batch.1.is_empty(), "errors: {:?}", batch.1);
        drop(watcher);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn polling_events_include_source_files_and_exclude_pruned_trees() {
        let base = std::env::temp_dir().join(format!("tm-watch-events-{}", std::process::id()));
        let home = base.join("home");
        let desktop = home.join("Library/Application Support/Claude/local-agent-mode-sessions");
        let projects = desktop.join("session/.claude/projects");
        std::fs::create_dir_all(&projects).unwrap();
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let roots = watch_client_roots("claude", &env, &home.to_string_lossy(), platform).unwrap();
        let dirs = roots.get("claude").cloned().unwrap();
        let entries = build_watch_policy("claude", &env, &home.to_string_lossy(), platform)
            .unwrap()
            .entries;
        let mut watcher = WatchPrimitive::start(&dirs, entries, true).unwrap();
        std::fs::create_dir_all(desktop.join("session/node_modules/pkg")).unwrap();
        std::fs::write(desktop.join("session/node_modules/pkg/noise.js"), "noise").unwrap();
        let transcript = projects.join("events.jsonl");
        std::fs::write(&transcript, "{}\n").unwrap();
        let transcript = transcript.to_string_lossy().into_owned();
        let mut events = Vec::new();
        for _ in 0..30 {
            let (batch, errors) = watcher.drain();
            assert!(errors.is_empty(), "{errors:?}");
            events.extend(batch);
            if events.iter().any(|event| event.path == transcript) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        assert!(
            events.iter().any(|event| event.path == transcript),
            "events: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| event.path.contains("node_modules"))
        );
        drop(watcher);
        let _ = std::fs::remove_dir_all(base);
    }
}
