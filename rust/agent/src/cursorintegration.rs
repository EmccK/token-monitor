use std::sync::{Arc, Mutex};

/// Cursor startup/publication integration state shared by the lane callback,
/// the serial tick worker, the event actor and collector input invalidation.
/// `None` for `published_revision` is the JS collector's `-1` sentinel: this
/// process has not yet successfully posted a summary built from any Cursor
/// snapshot.
#[derive(Debug, Default)]
pub struct CursorIntegrationState {
    inner: Mutex<CursorIntegrationInner>,
}

#[derive(Debug, Default)]
struct CursorIntegrationInner {
    published_revision: Option<u64>,
    trusted_snapshot_key: Option<String>,
    restart_read_active: bool,
}

pub struct CursorRestartReadGuard {
    state: Arc<CursorIntegrationState>,
}

impl Drop for CursorRestartReadGuard {
    fn drop(&mut self) {
        self.state.finish_restart_read();
    }
}

impl CursorIntegrationState {
    pub fn new(trusted_snapshot_key: Option<String>) -> Self {
        Self {
            inner: Mutex::new(CursorIntegrationInner {
                trusted_snapshot_key,
                ..CursorIntegrationInner::default()
            }),
        }
    }

    pub fn published_revision(&self) -> Option<u64> {
        self.inner.lock().unwrap().published_revision
    }

    pub fn trusted_snapshot_key(&self) -> Option<String> {
        self.inner.lock().unwrap().trusted_snapshot_key.clone()
    }

    pub fn set_trusted_snapshot_key(&self, key: Option<String>) {
        self.inner.lock().unwrap().trusted_snapshot_key = key;
    }

    pub fn clear_trusted_snapshot_key(&self) {
        self.set_trusted_snapshot_key(None);
    }

    pub fn restart_read_active(&self) -> bool {
        self.inner.lock().unwrap().restart_read_active
    }

    pub fn is_unpublished(&self, revision: u64) -> bool {
        Some(revision) != self.published_revision()
    }

    /// A successful collector post consumes the snapshot revision used by that
    /// post. This is intentionally unconditional, including revision zero and
    /// ticks whose target selection did not name Cursor.
    pub fn publish(&self, revision: u64) {
        self.inner.lock().unwrap().published_revision = Some(revision);
    }

    /// Adopt the first post-restart cache read when it is byte-identical to the
    /// usage a trusted anchor was built from. The trusted key is not consumed:
    /// the JS anchor keeps it until a full scan or input invalidation replaces
    /// the anchor, and the publication sentinel is what makes adoption one-shot.
    pub fn adopt_trusted_snapshot(&self, revision: u64, usage_key: Option<&str>) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.published_revision.is_some() {
            return false;
        }
        let Some(trusted) = inner.trusted_snapshot_key.as_deref() else {
            return false;
        };
        if Some(trusted) != usage_key {
            return false;
        }
        inner.published_revision = Some(revision);
        true
    }

    /// Start the restart read barrier when the JS gate applies: unpublished,
    /// a trusted anchor key exists, and the lane still has only the empty
    /// revision-zero snapshot. There is deliberately no one-shot boolean; a
    /// failed read leaves those inputs true and the next tick retries naturally.
    pub fn begin_restart_read(
        state: &Arc<Self>,
        snapshot_revision: u64,
    ) -> Option<CursorRestartReadGuard> {
        let mut inner = state.inner.lock().unwrap();
        if inner.published_revision.is_some()
            || inner.trusted_snapshot_key.is_none()
            || snapshot_revision != 0
            || inner.restart_read_active
        {
            return None;
        }
        inner.restart_read_active = true;
        drop(inner);
        Some(CursorRestartReadGuard {
            state: state.clone(),
        })
    }

    fn finish_restart_read(&self) {
        self.inner.lock().unwrap().restart_read_active = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adoption_requires_unpublished_matching_trusted_key() {
        let state = CursorIntegrationState::new(Some(String::from("key")));
        assert!(!state.adopt_trusted_snapshot(1, Some("other")));
        assert_eq!(state.published_revision(), None);
        assert!(state.adopt_trusted_snapshot(1, Some("key")));
        assert_eq!(state.published_revision(), Some(1));
        assert!(!state.adopt_trusted_snapshot(2, Some("key")));
        assert_eq!(state.published_revision(), Some(1));
    }

    #[test]
    fn restart_read_gate_retries_after_failure_shape() {
        let state = Arc::new(CursorIntegrationState::new(Some(String::from("key"))));
        assert!(CursorIntegrationState::begin_restart_read(&state, 1).is_none());
        let guard = CursorIntegrationState::begin_restart_read(&state, 0).unwrap();
        assert!(state.restart_read_active());
        assert!(CursorIntegrationState::begin_restart_read(&state, 0).is_none());
        drop(guard);
        assert!(!state.restart_read_active());
        assert!(CursorIntegrationState::begin_restart_read(&state, 0).is_some());
    }
}
