use crate::watchruntime::{WatchEvent, WatchEventKind};
use std::collections::HashMap;

pub const WRITE_STABILITY_THRESHOLD_MS: i64 = 500;
pub const WRITE_STABILITY_POLL_INTERVAL_MS: i64 = 200;

#[derive(Debug, Clone)]
struct PendingWrite {
    event: WatchEvent,
    last_change_ms: i64,
    next_poll_ms: i64,
    previous_size: Option<u64>,
}

fn path_within(root: &str, path: &str) -> bool {
    root == path || path.starts_with(&format!("{root}{}", std::path::MAIN_SEPARATOR))
}

fn clone_with_kind(event: &WatchEvent, kind: WatchEventKind) -> WatchEvent {
    WatchEvent {
        kind,
        path: event.path.clone(),
        unlinked_exporter: event.unlinked_exporter.clone(),
    }
}

/// Chokidar-compatible awaitWriteFinish state for file add/change events.
/// Timer ownership stays outside; callers ask for the next due poll and feed
/// file sizes back through `process_due`.
pub struct WriteStability {
    threshold_ms: i64,
    poll_interval_ms: i64,
    pending: HashMap<String, PendingWrite>,
}

impl WriteStability {
    pub fn new(threshold_ms: i64, poll_interval_ms: i64) -> Self {
        Self {
            threshold_ms: threshold_ms.max(0),
            poll_interval_ms: poll_interval_ms.max(1),
            pending: HashMap::new(),
        }
    }

    fn cancel_pending(&mut self, path: &str, include_descendants: bool) -> (bool, Vec<WatchEvent>) {
        let paths = self
            .pending
            .keys()
            .filter(|pending| {
                if include_descendants {
                    path_within(path, pending)
                } else {
                    *pending == path
                }
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut emitted = Vec::new();
        let mut cancelled = false;
        for pending_path in paths {
            let Some(pending) = self.pending.remove(&pending_path) else {
                continue;
            };
            cancelled = true;
            if pending.event.kind == WatchEventKind::Change {
                emitted.push(clone_with_kind(&pending.event, WatchEventKind::Unlink));
            }
        }
        (cancelled, emitted)
    }

    /// Observe one normalized watcher event. Add/change file events are held;
    /// all other events either pass through or cancel matching held writes.
    pub fn observe(&mut self, event: WatchEvent, now_ms: i64) -> Vec<WatchEvent> {
        match event.kind {
            WatchEventKind::Add | WatchEventKind::Change => {
                if self.pending.contains_key(&event.path) {
                    return Vec::new();
                }
                self.pending.insert(
                    event.path.clone(),
                    PendingWrite {
                        event,
                        last_change_ms: now_ms,
                        next_poll_ms: now_ms + self.poll_interval_ms,
                        previous_size: None,
                    },
                );
                Vec::new()
            }
            WatchEventKind::Unlink => {
                let (cancelled, mut emitted) = self.cancel_pending(&event.path, false);
                if !cancelled {
                    emitted.push(event);
                }
                emitted
            }
            WatchEventKind::UnlinkDir => {
                let (_, mut emitted) = self.cancel_pending(&event.path, true);
                emitted.push(event);
                emitted
            }
            WatchEventKind::AddDir | WatchEventKind::Other => vec![event],
        }
    }

    pub fn next_delay_ms(&self, now_ms: i64) -> Option<i64> {
        self.pending
            .values()
            .map(|pending| (pending.next_poll_ms - now_ms).max(1))
            .min()
    }

    /// Poll due files. `size_of` must return the current file size, or `None`
    /// when the path is missing. Missing pending writes follow unlink rules;
    /// other stat failures are reported and the wait is dropped.
    pub fn process_due<F>(&mut self, now_ms: i64, mut size_of: F) -> (Vec<WatchEvent>, Vec<String>)
    where
        F: FnMut(&str) -> Result<Option<u64>, String>,
    {
        let due = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.next_poll_ms <= now_ms)
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        let mut emitted = Vec::new();
        let mut errors = Vec::new();
        for path in due {
            let size = match size_of(&path) {
                Ok(size) => size,
                Err(error) => {
                    self.pending.remove(&path);
                    errors.push(format!("{path}: {error}"));
                    continue;
                }
            };
            let Some(size) = size else {
                emitted.extend(self.cancel_pending(&path, false).1);
                continue;
            };
            let Some(pending) = self.pending.get_mut(&path) else {
                continue;
            };
            if pending
                .previous_size
                .is_some_and(|previous| previous != size)
            {
                pending.last_change_ms = now_ms;
            }
            if now_ms - pending.last_change_ms >= self.threshold_ms {
                let pending = self
                    .pending
                    .remove(&path)
                    .expect("pending write checked above");
                emitted.push(pending.event);
            } else if let Some(pending) = self.pending.get_mut(&path) {
                pending.previous_size = Some(size);
                pending.next_poll_ms = now_ms + self.poll_interval_ms;
            }
        }
        (emitted, errors)
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

impl Default for WriteStability {
    fn default() -> Self {
        Self::new(
            WRITE_STABILITY_THRESHOLD_MS,
            WRITE_STABILITY_POLL_INTERVAL_MS,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: WatchEventKind, path: &str) -> WatchEvent {
        WatchEvent {
            kind,
            path: path.into(),
            unlinked_exporter: None,
        }
    }

    #[test]
    fn add_is_emitted_after_size_stays_constant_for_threshold() {
        let mut stability = WriteStability::default();
        assert!(
            stability
                .observe(event(WatchEventKind::Add, "/tmp/a"), 0)
                .is_empty()
        );
        assert_eq!(stability.next_delay_ms(0), Some(200));
        let (events, errors) = stability.process_due(200, |_| Ok(Some(10)));
        assert!(events.is_empty() && errors.is_empty());
        let (events, _) = stability.process_due(400, |_| Ok(Some(10)));
        assert!(events.is_empty());
        let (events, _) = stability.process_due(600, |_| Ok(Some(10)));
        assert_eq!(events, vec![event(WatchEventKind::Add, "/tmp/a")]);
        assert_eq!(stability.pending_len(), 0);
    }

    #[test]
    fn size_change_resets_stability_clock_but_duplicate_events_do_not() {
        let mut stability = WriteStability::default();
        stability.observe(event(WatchEventKind::Change, "/tmp/a"), 0);
        assert!(
            stability
                .observe(event(WatchEventKind::Change, "/tmp/a"), 100)
                .is_empty()
        );
        stability.process_due(200, |_| Ok(Some(10)));
        stability.process_due(400, |_| Ok(Some(20)));
        let (events, _) = stability.process_due(600, |_| Ok(Some(20)));
        assert!(events.is_empty());
        let (events, _) = stability.process_due(800, |_| Ok(Some(20)));
        assert!(events.is_empty());
        let (events, _) = stability.process_due(1000, |_| Ok(Some(20)));
        assert_eq!(events, vec![event(WatchEventKind::Change, "/tmp/a")]);
    }

    #[test]
    fn unlink_suppresses_pending_add_but_not_pending_change() {
        let mut added = WriteStability::default();
        added.observe(event(WatchEventKind::Add, "/tmp/a"), 0);
        assert!(
            added
                .observe(event(WatchEventKind::Unlink, "/tmp/a"), 10)
                .is_empty()
        );
        assert_eq!(added.pending_len(), 0);

        let mut changed = WriteStability::default();
        changed.observe(event(WatchEventKind::Change, "/tmp/a"), 0);
        assert_eq!(
            changed.observe(event(WatchEventKind::Unlink, "/tmp/a"), 10),
            vec![event(WatchEventKind::Unlink, "/tmp/a")]
        );
    }

    #[test]
    fn missing_file_during_poll_follows_unlink_rules() {
        let mut stability = WriteStability::default();
        stability.observe(event(WatchEventKind::Change, "/tmp/a"), 0);
        let (events, _) = stability.process_due(200, |_| Ok(None));
        assert_eq!(events, vec![event(WatchEventKind::Unlink, "/tmp/a")]);
        assert_eq!(stability.pending_len(), 0);
    }

    #[test]
    fn directory_unlink_cancels_pending_descendants() {
        let mut stability = WriteStability::default();
        stability.observe(event(WatchEventKind::Add, "/tmp/dir/a"), 0);
        stability.observe(event(WatchEventKind::Change, "/tmp/dir/b"), 0);
        let events = stability.observe(event(WatchEventKind::UnlinkDir, "/tmp/dir"), 10);
        assert_eq!(
            events,
            vec![
                event(WatchEventKind::Unlink, "/tmp/dir/b"),
                event(WatchEventKind::UnlinkDir, "/tmp/dir")
            ]
        );
        assert_eq!(stability.pending_len(), 0);
    }
}
