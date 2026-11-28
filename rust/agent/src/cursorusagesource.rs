use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, oneshot};

use crate::cancellation::CancellationToken;
use crate::cursorlifecycle::CursorLifecycle;
use crate::cursorsnapshot::{
    CursorSnapshot, CursorSnapshotContext, CursorSnapshotRead, PublishOutcome,
};

pub type BoxedFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
type ReadFn = Arc<
    dyn Fn(
            CursorSnapshotContext,
            CancellationToken,
        ) -> BoxedFuture<Result<CursorSnapshotRead, String>>
        + Send
        + Sync,
>;
type SyncFn = Arc<dyn Fn(SyncRequest) -> BoxedFuture<bool> + Send + Sync>;
type ChangeFn = Arc<dyn Fn(bool, Option<String>) + Send + Sync>;
type ErrorFn = Arc<dyn Fn(String) + Send + Sync>;
type SourceRestoreFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Debug)]
pub struct SyncRequest {
    pub force: bool,
    pub source: bool,
    pub min_interval_ms: i64,
    pub timeout_ms: u64,
    /// Sync implementations must observe this token and return after their
    /// subprocess close path completes. Dropping the future early would bypass
    /// that barrier, so the lane awaits it rather than racing it.
    pub cancel: crate::cancellation::CancellationToken,
}

#[derive(Clone, Debug)]
pub struct RefreshOptions {
    pub context: Option<CursorSnapshotContext>,
    pub force: bool,
    pub source: bool,
    pub read_only: bool,
    pub min_interval_ms: i64,
    pub timeout_ms: u64,
}

impl Default for RefreshOptions {
    fn default() -> Self {
        Self {
            context: None,
            force: false,
            source: false,
            read_only: false,
            min_interval_ms: 0,
            timeout_ms: crate::cursorsync::CURSOR_EXPLICIT_SYNC_TIMEOUT_MS,
        }
    }
}

struct ContextWaiter {
    context: CursorSnapshotContext,
    sender: oneshot::Sender<Result<(), String>>,
}

struct LaneState {
    snapshot: CursorSnapshot,
    initialized: bool,
    active: bool,
    stopped: bool,
    read_pending: bool,
    force_pending: bool,
    sync_pending: bool,
    bootstrap_sync: bool,
    base_options: Option<RefreshOptions>,
    pending_sync: Option<RefreshOptions>,
    sync_scheduled: bool,
    completion_waiters: Vec<oneshot::Sender<bool>>,
    context_waiters: Vec<ContextWaiter>,
    active_cancel: Option<CancellationToken>,
}

struct Shared {
    state: Mutex<LaneState>,
    lifecycle: CursorLifecycle,
    idle_notify: Notify,
    read: ReadFn,
    sync: SyncFn,
    on_change: ChangeFn,
    on_error: ErrorFn,
    on_source_not_attempted: SourceRestoreFn,
}

pub struct CursorUsageSource {
    shared: Arc<Shared>,
}

impl Clone for CursorUsageSource {
    fn clone(&self) -> Self {
        Self {
            shared: self.shared.clone(),
        }
    }
}

impl CursorUsageSource {
    pub fn new(
        context: CursorSnapshotContext,
        read: ReadFn,
        sync: SyncFn,
        on_change: ChangeFn,
        on_error: ErrorFn,
        on_source_not_attempted: SourceRestoreFn,
    ) -> Self {
        Self::new_with_lifecycle(
            context,
            read,
            sync,
            on_change,
            on_error,
            on_source_not_attempted,
            CursorLifecycle::default(),
        )
    }

    pub fn new_with_lifecycle(
        context: CursorSnapshotContext,
        read: ReadFn,
        sync: SyncFn,
        on_change: ChangeFn,
        on_error: ErrorFn,
        on_source_not_attempted: SourceRestoreFn,
        lifecycle: CursorLifecycle,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(LaneState {
                    snapshot: CursorSnapshot::empty(context),
                    initialized: false,
                    active: false,
                    stopped: false,
                    read_pending: false,
                    force_pending: false,
                    sync_pending: false,
                    bootstrap_sync: false,
                    base_options: None,
                    pending_sync: None,
                    sync_scheduled: false,
                    completion_waiters: Vec::new(),
                    context_waiters: Vec::new(),
                    active_cancel: None,
                }),
                lifecycle,
                idle_notify: Notify::new(),
                read,
                sync,
                on_change,
                on_error,
                on_source_not_attempted,
            }),
        }
    }

    pub fn snapshot(&self) -> CursorSnapshot {
        self.shared.state.lock().unwrap().snapshot.clone()
    }

    pub fn snapshot_revision(&self) -> u64 {
        self.shared.state.lock().unwrap().snapshot.revision
    }

    pub fn snapshot_usage_key(&self) -> Option<String> {
        crate::cursorsnapshot::snapshot_usage_key(&self.shared.state.lock().unwrap().snapshot)
    }

    /// Queue a refresh. The returned receiver completes when the active lane
    /// generation that observed this request finishes; callers that only need
    /// publication may drop it, matching the collector's non-blocking watch path.
    pub fn refresh(&self, options: RefreshOptions) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        let mut spawn = false;
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.stopped {
                drop(state);
                let _ = tx.send(false);
                return rx;
            }
            if let Some(context) = options.context.clone()
                && state.snapshot.request_context(context)
            {
                state.read_pending = true;
                if let Some(cancel) = &state.active_cancel {
                    cancel.cancel();
                }
            }
            state.force_pending |= options.force;
            let queued_sync = state.active
                && (options.force
                    || options.source
                    || (!options.read_only && !state.sync_scheduled));
            if queued_sync {
                state.sync_pending = true;
                state.pending_sync = Some(options.clone());
                state.sync_scheduled = true;
            }
            state.completion_waiters.push(tx);
            if !state.active {
                state.active = true;
                state.bootstrap_sync = !options.read_only;
                state.base_options = Some(options.clone());
                state.sync_scheduled = !options.read_only;
                spawn = true;
            }
        }
        if spawn {
            tokio::spawn(run_lane(self.shared.clone()));
        }
        rx
    }

    /// Wait until the offline cache has a complete read for this exact context.
    pub fn read_cache(
        &self,
        context: CursorSnapshotContext,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.stopped {
                let _ = tx.send(Err(String::from("Cursor usage source stopped")));
                return rx;
            }
            state.context_waiters.push(ContextWaiter {
                context: context.clone(),
                sender: tx,
            });
            state.read_pending = true;
        }
        drop(self.refresh(RefreshOptions {
            context: Some(context),
            read_only: true,
            ..RefreshOptions::default()
        }));
        rx
    }

    pub fn context_matches(&self, context: &CursorSnapshotContext) -> bool {
        self.shared.state.lock().unwrap().snapshot.context == *context
    }

    /// Wait only when the published snapshot belongs to another context. Unlike
    /// read_cache, a matching snapshot is already sufficient and does not cause
    /// another offline scan.
    pub fn ensure_context(
        &self,
        context: CursorSnapshotContext,
    ) -> oneshot::Receiver<Result<(), String>> {
        if self.context_matches(&context) {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(Ok(()));
            return rx;
        }
        self.read_cache(context)
    }

    pub fn is_active(&self) -> bool {
        self.shared.state.lock().unwrap().active
    }

    /// Wait until no refresh/import generation is active. Context waiters are
    /// not part of this barrier unless they caused lane work.
    pub async fn when_idle(&self) {
        loop {
            let notified = self.shared.idle_notify.notified();
            if !self.is_active() {
                return;
            }
            notified.await;
        }
    }

    pub fn stop(&self) {
        let mut state = self.shared.state.lock().unwrap();
        state.stopped = true;
        if let Some(cancel) = &state.active_cancel {
            cancel.cancel();
        }
        for waiter in state.completion_waiters.drain(..) {
            let _ = waiter.send(false);
        }
        for waiter in state.context_waiters.drain(..) {
            let _ = waiter
                .sender
                .send(Err(String::from("Cursor usage source stopped")));
        }
    }
}

struct Iteration {
    current: CursorSnapshotContext,
    cancel: CancellationToken,
    force: bool,
    wants_sync: bool,
    sync_options: RefreshOptions,
    needs_read: bool,
}

fn take_iteration(state: &mut LaneState) -> Iteration {
    let force = state.force_pending;
    state.force_pending = false;
    let wants_sync = force || state.sync_pending || state.bootstrap_sync;
    state.sync_pending = false;
    state.sync_scheduled = wants_sync;
    state.bootstrap_sync = false;
    let sync_options = state
        .pending_sync
        .take()
        .or_else(|| state.base_options.clone())
        .unwrap_or_default();
    let needs_read = !state.initialized || state.read_pending || state.snapshot.graph_failed;
    state.read_pending = false;
    let cancel = CancellationToken::default();
    state.active_cancel = Some(cancel.clone());
    Iteration {
        current: state.snapshot.desired_context().clone(),
        cancel,
        force,
        wants_sync,
        sync_options,
        needs_read,
    }
}

fn finish_context_waiters(
    state: &mut LaneState,
    current: &CursorSnapshotContext,
    error: Option<&str>,
) {
    let waiters = std::mem::take(&mut state.context_waiters);
    for waiter in waiters {
        if let Some(error) = error {
            let _ = waiter.sender.send(Err(error.to_string()));
        } else if waiter.context == *current {
            let _ = waiter.sender.send(Ok(()));
        } else {
            let _ = waiter
                .sender
                .send(Err(String::from("Cursor snapshot context superseded")));
        }
    }
}

const ITERATION_CANCELLED: &str = "cursor usage iteration cancelled";

async fn publish_read(
    shared: &Shared,
    current: &CursorSnapshotContext,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let read = shared.lifecycle.with(|| {
        let read = shared.read.clone();
        let current = current.clone();
        let cancel = cancel.clone();
        async move { read(current, cancel).await }
    });
    let result = read.await;
    if cancel.is_cancelled() {
        return Err(String::from(ITERATION_CANCELLED));
    }
    let read = result?;
    let (outcome, usage_key) = {
        let mut state = shared.state.lock().unwrap();
        let outcome = state.snapshot.publish_read(current, read);
        let usage_key = if matches!(outcome, PublishOutcome::Published { .. }) {
            crate::cursorsnapshot::snapshot_usage_key(&state.snapshot)
        } else {
            None
        };
        if matches!(outcome, PublishOutcome::Published { .. }) {
            state.initialized = true;
            finish_context_waiters(&mut state, current, None);
        }
        (outcome, usage_key)
    };
    match outcome {
        PublishOutcome::Published { changed } => (shared.on_change)(changed, usage_key),
        PublishOutcome::ContextSuperseded => {}
    }
    Ok(())
}

fn requeue_cancelled_sync(state: &mut LaneState, iteration: &Iteration) {
    if iteration.wants_sync {
        state.sync_pending = true;
        if state.pending_sync.is_none() {
            state.pending_sync = Some(iteration.sync_options.clone());
        }
    }
}

async fn run_lane(shared: Arc<Shared>) {
    let mut successful = true;
    loop {
        let iteration = {
            let mut state = shared.state.lock().unwrap();
            if state.stopped {
                state.active = false;
                state.active_cancel = None;
                state.base_options = None;
                state.pending_sync = None;
                for waiter in state.completion_waiters.drain(..) {
                    let _ = waiter.send(false);
                }
                drop(state);
                shared.idle_notify.notify_waiters();
                return;
            }
            take_iteration(&mut state)
        };

        let mut cancelled = false;
        let mut failed = false;
        if iteration.needs_read
            && let Err(error) = publish_read(&shared, &iteration.current, &iteration.cancel).await
        {
            if error == ITERATION_CANCELLED {
                cancelled = true;
                let mut state = shared.state.lock().unwrap();
                requeue_cancelled_sync(&mut state, &iteration);
            } else {
                failed = true;
                successful = false;
                {
                    let mut state = shared.state.lock().unwrap();
                    state.initialized = false;
                    finish_context_waiters(&mut state, &iteration.current, Some(&error));
                }
                (shared.on_error)(error);
            }
        }

        if !cancelled && !failed && iteration.wants_sync {
            let sync = (shared.sync)(SyncRequest {
                force: iteration.force,
                source: iteration.sync_options.source,
                min_interval_ms: if iteration.force {
                    0
                } else {
                    iteration.sync_options.min_interval_ms
                },
                timeout_ms: iteration.sync_options.timeout_ms,
                cancel: iteration.cancel.clone(),
            });
            let attempted = sync.await;
            if iteration.cancel.is_cancelled() {
                let mut state = shared.state.lock().unwrap();
                requeue_cancelled_sync(&mut state, &iteration);
            } else {
                if !attempted && iteration.sync_options.source {
                    (shared.on_source_not_attempted)();
                }
                if (attempted || iteration.force)
                    && let Err(error) =
                        publish_read(&shared, &iteration.current, &iteration.cancel).await
                {
                    if error == ITERATION_CANCELLED {
                        let mut state = shared.state.lock().unwrap();
                        requeue_cancelled_sync(&mut state, &iteration);
                    } else {
                        successful = false;
                        {
                            let mut state = shared.state.lock().unwrap();
                            state.initialized = false;
                            finish_context_waiters(&mut state, &iteration.current, Some(&error));
                        }
                        (shared.on_error)(error);
                    }
                }
            }
        }

        let finished = {
            let mut state = shared.state.lock().unwrap();
            state.sync_scheduled = false;
            state.active_cancel = None;
            let more =
                !state.stopped && (state.force_pending || state.sync_pending || state.read_pending);
            if more {
                false
            } else {
                state.active = false;
                state.base_options = None;
                state.pending_sync = None;
                let result = if state.stopped { false } else { successful };
                for waiter in state.completion_waiters.drain(..) {
                    let _ = waiter.send(result);
                }
                true
            }
        };
        if finished {
            shared.idle_notify.notify_waiters();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn context() -> CursorSnapshotContext {
        CursorSnapshotContext {
            day: String::from("2026-11-28"),
            pricing: String::from("pricing-v1"),
            calendar: String::from("UTC|gregory"),
        }
    }

    fn read_result(tokens: i64) -> CursorSnapshotRead {
        CursorSnapshotRead {
            today: json!({ "entries": [{ "tokens": tokens }] }),
            month: json!({ "entries": [] }),
            all_time: json!({ "entries": [] }),
            graph: serde_json::Value::Null,
            days: None,
            graph_failed: false,
        }
    }

    fn source(read: ReadFn, sync: SyncFn, changes: Arc<Mutex<Vec<bool>>>) -> CursorUsageSource {
        CursorUsageSource::new(
            context(),
            read,
            sync,
            Arc::new(move |changed, _| changes.lock().unwrap().push(changed)),
            Arc::new(|_| {}),
            Arc::new(|| {}),
        )
    }

    #[tokio::test]
    async fn initial_refresh_reads_syncs_and_rereads() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let read_calls = calls.clone();
        let sync_calls = calls.clone();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(move |_, _| {
                let calls = read_calls.clone();
                Box::pin(async move {
                    calls.lock().unwrap().push("read");
                    Ok(read_result(1))
                })
            }),
            Arc::new(move |_| {
                let calls = sync_calls.clone();
                Box::pin(async move {
                    calls.lock().unwrap().push("sync");
                    true
                })
            }),
            changes.clone(),
        );
        assert!(source.refresh(RefreshOptions::default()).await.unwrap());
        assert_eq!(*calls.lock().unwrap(), vec!["read", "sync", "read"]);
        assert_eq!(*changes.lock().unwrap(), vec![true, false]);
        assert_eq!(source.snapshot_revision(), 1);
        assert!(source.snapshot_usage_key().is_some());
    }

    #[tokio::test]
    async fn read_only_refresh_does_not_sync_but_satisfies_context_waiter() {
        let syncs = Arc::new(AtomicUsize::new(0));
        let syncs_fn = syncs.clone();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(|_, _| Box::pin(async { Ok(read_result(1)) })),
            Arc::new(move |_| {
                let syncs = syncs_fn.clone();
                Box::pin(async move {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    true
                })
            }),
            changes,
        );
        let waiter = source.read_cache(context());
        assert_eq!(waiter.await.unwrap(), Ok(()));
        assert_eq!(syncs.load(Ordering::SeqCst), 0);
        assert_eq!(source.snapshot_revision(), 1);
    }

    #[tokio::test]
    async fn ordinary_refresh_during_scheduled_sync_does_not_duplicate_it() {
        let syncs = Arc::new(AtomicUsize::new(0));
        let syncs_fn = syncs.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let release = Arc::new(Mutex::new(Some(release_rx)));
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(|_, _| Box::pin(async { Ok(read_result(1)) })),
            Arc::new(move |_| {
                let syncs = syncs_fn.clone();
                let entered = entered.clone();
                let release = release.clone();
                Box::pin(async move {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    let entered_tx = entered.lock().unwrap().take();
                    if let Some(tx) = entered_tx {
                        let _ = tx.send(());
                        let release_rx = release.lock().unwrap().take();
                        if let Some(rx) = release_rx {
                            let _ = rx.await;
                        }
                    }
                    true
                })
            }),
            changes,
        );
        let first = source.refresh(RefreshOptions::default());
        entered_rx.await.unwrap();
        drop(source.refresh(RefreshOptions::default()));
        let _ = release_tx.send(());
        assert!(first.await.unwrap());
        assert_eq!(syncs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn read_failure_marks_lane_unsuccessful_and_rejects_waiter() {
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(|_, _| Box::pin(async { Err(String::from("scan failed")) })),
            Arc::new(|_| Box::pin(async { true })),
            changes,
        );
        let waiter = source.read_cache(context());
        assert_eq!(waiter.await.unwrap(), Err(String::from("scan failed")));
        assert_eq!(source.snapshot_revision(), 0);
    }
    #[tokio::test]
    async fn unattempted_source_sync_invokes_restore_callback() {
        let restored = Arc::new(AtomicUsize::new(0));
        let restored_fn = restored.clone();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = CursorUsageSource::new(
            context(),
            Arc::new(|_, _| Box::pin(async { Ok(read_result(1)) })),
            Arc::new(|_| Box::pin(async { false })),
            Arc::new(move |changed, _| changes.lock().unwrap().push(changed)),
            Arc::new(|_| {}),
            Arc::new(move || {
                restored_fn.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert!(
            source
                .refresh(RefreshOptions {
                    source: true,
                    ..RefreshOptions::default()
                })
                .await
                .unwrap()
        );
        assert_eq!(restored.load(Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn ensure_context_reuses_matching_snapshot() {
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(move |_, _| {
                let reads = reads_fn.clone();
                Box::pin(async move {
                    reads.fetch_add(1, Ordering::SeqCst);
                    Ok(read_result(1))
                })
            }),
            Arc::new(|_| Box::pin(async { true })),
            changes,
        );
        assert!(source.refresh(RefreshOptions::default()).await.unwrap());
        let before = reads.load(Ordering::SeqCst);
        assert_eq!(source.ensure_context(context()).await.unwrap(), Ok(()));
        assert_eq!(reads.load(Ordering::SeqCst), before);
    }
    #[tokio::test]
    async fn context_change_cancellation_drops_obsolete_read() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_fn = calls.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(move |_, _cancel| {
                let calls = calls_fn.clone();
                let entered = entered.clone();
                Box::pin(async move {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        if let Some(tx) = entered.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        _cancel.cancelled().await;
                        Err(String::from("obsolete read cancelled"))
                    } else {
                        Ok(read_result(1))
                    }
                })
            }),
            Arc::new(|_| Box::pin(async { false })),
            changes,
        );
        drop(source.read_cache(context()));
        entered_rx.await.unwrap();
        let next = CursorSnapshotContext {
            pricing: String::from("pricing-v2"),
            ..context()
        };
        assert_eq!(source.ensure_context(next).await.unwrap(), Ok(()));
        assert!(calls.load(Ordering::SeqCst) >= 2);
        assert_eq!(source.snapshot_revision(), 1);
    }
    #[tokio::test]
    async fn cancelled_source_sync_is_requeued_for_new_context() {
        let syncs = Arc::new(AtomicUsize::new(0));
        let syncs_fn = syncs.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(|_, _| Box::pin(async { Ok(read_result(1)) })),
            Arc::new(move |request| {
                let syncs = syncs_fn.clone();
                let entered = entered.clone();
                Box::pin(async move {
                    if syncs.fetch_add(1, Ordering::SeqCst) == 0 {
                        let entered_tx = entered.lock().unwrap().take();
                        if let Some(tx) = entered_tx {
                            let _ = tx.send(());
                        }
                        request.cancel.cancelled().await;
                        return false;
                    }
                    true
                })
            }),
            changes,
        );
        assert!(
            source
                .refresh(RefreshOptions {
                    read_only: true,
                    ..RefreshOptions::default()
                })
                .await
                .unwrap()
        );
        drop(source.refresh(RefreshOptions {
            source: true,
            ..RefreshOptions::default()
        }));
        entered_rx.await.unwrap();
        let next = CursorSnapshotContext {
            pricing: String::from("pricing-v2"),
            ..context()
        };
        let completed = source.refresh(RefreshOptions {
            context: Some(next),
            read_only: true,
            ..RefreshOptions::default()
        });
        assert!(completed.await.unwrap());
        assert_eq!(syncs.load(Ordering::SeqCst), 2);
    }
    #[tokio::test]
    async fn cancelled_post_sync_read_requeues_sync_without_error() {
        let reads = Arc::new(AtomicUsize::new(0));
        let syncs = Arc::new(AtomicUsize::new(0));
        let errors = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let syncs_fn = syncs.clone();
        let errors_fn = errors.clone();
        let (post_entered_tx, post_entered_rx) = oneshot::channel();
        let post_entered = Arc::new(Mutex::new(Some(post_entered_tx)));
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = CursorUsageSource::new(
            context(),
            Arc::new(move |_, cancel| {
                let reads = reads_fn.clone();
                let post_entered = post_entered.clone();
                Box::pin(async move {
                    if reads.fetch_add(1, Ordering::SeqCst) == 1 {
                        if let Some(tx) = post_entered.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        cancel.cancelled().await;
                        Err(String::from("obsolete post-sync read"))
                    } else {
                        Ok(read_result(1))
                    }
                })
            }),
            Arc::new(move |_| {
                let syncs = syncs_fn.clone();
                Box::pin(async move {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    true
                })
            }),
            Arc::new(move |changed, _| changes.lock().unwrap().push(changed)),
            Arc::new(move |_| {
                errors_fn.fetch_add(1, Ordering::SeqCst);
            }),
            Arc::new(|| {}),
        );
        assert!(
            source
                .refresh(RefreshOptions {
                    read_only: true,
                    ..RefreshOptions::default()
                })
                .await
                .unwrap()
        );
        drop(source.refresh(RefreshOptions {
            source: true,
            ..RefreshOptions::default()
        }));
        post_entered_rx.await.unwrap();
        let next = CursorSnapshotContext {
            pricing: String::from("pricing-v2"),
            ..context()
        };
        let completed = source.refresh(RefreshOptions {
            context: Some(next),
            read_only: true,
            ..RefreshOptions::default()
        });
        assert!(completed.await.unwrap());
        assert_eq!(syncs.load(Ordering::SeqCst), 2);
        assert_eq!(errors.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn when_idle_waits_for_active_lane_generation() {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let release = Arc::new(Mutex::new(Some(release_rx)));
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(move |_, _| {
                let entered = entered.clone();
                let release = release.clone();
                Box::pin(async move {
                    let entered_tx = entered.lock().unwrap().take();
                    if let Some(tx) = entered_tx {
                        let _ = tx.send(());
                        let release_rx = release.lock().unwrap().take().unwrap();
                        let _ = release_rx.await;
                    }
                    Ok(read_result(1))
                })
            }),
            Arc::new(|_| Box::pin(async { false })),
            changes,
        );
        drop(source.refresh(RefreshOptions {
            read_only: true,
            ..RefreshOptions::default()
        }));
        entered_rx.await.unwrap();
        assert!(source.is_active());
        let idle_source = source.clone();
        let idle = tokio::spawn(async move {
            idle_source.when_idle().await;
        });
        tokio::task::yield_now().await;
        let _ = release_tx.send(());
        tokio::time::timeout(std::time::Duration::from_secs(1), idle)
            .await
            .unwrap()
            .unwrap();
        assert!(!source.is_active());
    }
}
