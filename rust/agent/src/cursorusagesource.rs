use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};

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
type SyncFn = Arc<dyn Fn(SyncRequest) -> BoxedFuture<Result<SyncOutcome, String>> + Send + Sync>;

/// Publication facts the collector integration needs at the moment a complete
/// offline read is published. Revision numbers are process-local, while the
/// usage key is the restart-stable content fingerprint.
#[derive(Clone, Debug)]
pub struct CursorChangePublication {
    pub revision: u64,
    pub usage_key: Option<String>,
}

type ChangeFn = Arc<dyn Fn(bool, CursorChangePublication) + Send + Sync>;
type ErrorFn = Arc<dyn Fn(String) + Send + Sync>;
pub type FailureCallback = Arc<dyn Fn(&'static str) + Send + Sync>;
type MinIntervalFn = Arc<dyn Fn() -> i64 + Send + Sync>;

/// A sync floor is resolved when the attempt is about to run, not when the
/// request was queued: a failure in between can replace the short source floor
/// with the idle backoff before the queued event is consumed.
#[derive(Clone)]
pub enum MinIntervalMs {
    Fixed(i64),
    Dynamic(MinIntervalFn),
}

impl MinIntervalMs {
    pub fn resolve(&self) -> i64 {
        match self {
            Self::Fixed(value) => *value,
            Self::Dynamic(resolve) => resolve(),
        }
    }
}

impl Default for MinIntervalMs {
    fn default() -> Self {
        Self::Fixed(0)
    }
}

impl From<i64> for MinIntervalMs {
    fn from(value: i64) -> Self {
        Self::Fixed(value)
    }
}

/// `Completed` means the sync invocation consumed its attempt, including an
/// attempt whose subprocess failed and already reported that failure. `NotAttempted`
/// means the throttle or selection refused it before an attempt began. `Cancelled`
/// means aborting the owning iteration cancelled the attempt; its failure
/// callbacks still belong to the later retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncOutcome {
    NotAttempted,
    Completed,
    Cancelled,
}

#[derive(Clone)]
pub struct SyncRequest {
    pub force: bool,
    pub source: bool,
    pub min_interval_ms: i64,
    pub timeout_ms: u64,
    /// Sync implementations must observe this token and return after their
    /// subprocess close path completes. Dropping the future early would bypass
    /// that barrier, so the lane awaits it rather than racing it.
    pub cancel: crate::cancellation::CancellationToken,
    pub on_failure: FailureCallback,
}

impl SyncRequest {
    pub fn notify_failure(&self) {
        (self.on_failure)("cursor");
    }
}

#[derive(Clone)]
pub struct RefreshOptions {
    pub context: Option<CursorSnapshotContext>,
    pub force: bool,
    pub source: bool,
    pub read_only: bool,
    pub min_interval_ms: MinIntervalMs,
    pub timeout_ms: u64,
    pub on_failure: Option<FailureCallback>,
}

impl Default for RefreshOptions {
    fn default() -> Self {
        Self {
            context: None,
            force: false,
            source: false,
            read_only: false,
            min_interval_ms: MinIntervalMs::default(),
            timeout_ms: crate::cursorsync::CURSOR_EXPLICIT_SYNC_TIMEOUT_MS,
            on_failure: None,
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
    failure_callbacks: Vec<FailureCallback>,
    queued_failure_callbacks: Vec<FailureCallback>,
}

struct Shared {
    state: Mutex<LaneState>,
    lifecycle: CursorLifecycle,
    idle_notify: Notify,
    read: ReadFn,
    sync: SyncFn,
    on_change: ChangeFn,
    on_error: ErrorFn,
    shutdown: CancellationToken,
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

const SHUTDOWN_ABORTED: &str = "Cursor usage source aborted";

impl CursorUsageSource {
    pub fn new(
        context: CursorSnapshotContext,
        read: ReadFn,
        sync: SyncFn,
        on_change: ChangeFn,
        on_error: ErrorFn,
    ) -> Self {
        Self::new_with_lifecycle(
            context,
            read,
            sync,
            on_change,
            on_error,
            CursorLifecycle::default(),
        )
    }

    pub fn new_with_lifecycle(
        context: CursorSnapshotContext,
        read: ReadFn,
        sync: SyncFn,
        on_change: ChangeFn,
        on_error: ErrorFn,
        lifecycle: CursorLifecycle,
    ) -> Self {
        Self::new_with_lifecycle_and_shutdown(
            context,
            read,
            sync,
            on_change,
            on_error,
            lifecycle,
            CancellationToken::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_lifecycle_and_shutdown(
        context: CursorSnapshotContext,
        read: ReadFn,
        sync: SyncFn,
        on_change: ChangeFn,
        on_error: ErrorFn,
        lifecycle: CursorLifecycle,
        shutdown: CancellationToken,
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
                    failure_callbacks: Vec::new(),
                    queued_failure_callbacks: Vec::new(),
                }),
                lifecycle,
                idle_notify: Notify::new(),
                read,
                sync,
                on_change,
                on_error,
                shutdown,
            }),
        }
    }

    pub fn snapshot(&self) -> CursorSnapshot {
        self.shared.state.lock().unwrap().snapshot.clone()
    }

    pub fn snapshot_revision(&self) -> u64 {
        self.shared.state.lock().unwrap().snapshot.revision
    }

    pub fn lifecycle_busy(&self) -> bool {
        self.shared.lifecycle.busy()
    }

    pub fn snapshot_usage_key(&self) -> Option<String> {
        crate::cursorsnapshot::snapshot_usage_key(&self.shared.state.lock().unwrap().snapshot)
    }

    fn shutdown_error(&self) -> Option<String> {
        let state = self.shared.state.lock().unwrap();
        if state.stopped {
            Some(String::from("Cursor usage source stopped"))
        } else if self.shared.shutdown.is_cancelled() {
            Some(String::from(SHUTDOWN_ABORTED))
        } else {
            None
        }
    }

    /// Queue a refresh. The returned receiver completes when the active lane
    /// generation that observed this request finishes; callers that only need
    /// publication may drop it, matching the collector's non-blocking watch path.
    pub fn refresh(&self, options: RefreshOptions) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        let mut spawn = false;
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.stopped || self.shared.shutdown.is_cancelled() {
                let error = if state.stopped {
                    String::from("Cursor usage source stopped")
                } else {
                    String::from(SHUTDOWN_ABORTED)
                };
                for waiter in state.context_waiters.drain(..) {
                    let _ = waiter.sender.send(Err(error.clone()));
                }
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
            if let Some(callback) = options.on_failure.clone() {
                let callbacks = if queued_sync {
                    &mut state.queued_failure_callbacks
                } else {
                    &mut state.failure_callbacks
                };
                push_failure_callback(callbacks, callback);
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
    /// A matching published snapshot is not enough: this is always a fresh-read
    /// barrier.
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
            if self.shared.shutdown.is_cancelled() {
                let _ = tx.send(Err(String::from(SHUTDOWN_ABORTED)));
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
        if let Some(error) = self.shutdown_error() {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(Err(error));
            return rx;
        }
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
        for waiter in state.context_waiters.drain(..) {
            let _ = waiter
                .sender
                .send(Err(String::from("Cursor usage source stopped")));
        }
    }
}

fn push_failure_callback(callbacks: &mut Vec<FailureCallback>, callback: FailureCallback) {
    if !callbacks
        .iter()
        .any(|existing| Arc::ptr_eq(existing, &callback))
    {
        callbacks.push(callback);
    }
}

fn merge_queued_failure_callbacks(state: &mut LaneState) {
    let queued = std::mem::take(&mut state.queued_failure_callbacks);
    for callback in queued {
        push_failure_callback(&mut state.failure_callbacks, callback);
    }
}

fn invoke_failure_callbacks(shared: &Shared) {
    let callbacks = {
        let state = shared.state.lock().unwrap();
        state.failure_callbacks.clone()
    };
    for callback in callbacks {
        callback("cursor");
    }
}

fn clear_failure_callbacks(shared: &Shared) {
    shared.state.lock().unwrap().failure_callbacks.clear();
}

fn failure_fanout(shared: &Arc<Shared>) -> FailureCallback {
    let weak = Weak::clone(&Arc::downgrade(shared));
    Arc::new(move |_| {
        if let Some(shared) = weak.upgrade() {
            invoke_failure_callbacks(&shared);
        }
    })
}

struct Iteration {
    current: CursorSnapshotContext,
    cancel: CancellationToken,
    force: bool,
    wants_sync: bool,
    sync_options: RefreshOptions,
    needs_read: bool,
}

fn take_iteration(state: &mut LaneState, shutdown: &CancellationToken) -> Iteration {
    merge_queued_failure_callbacks(state);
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
    let cancel = shutdown.linked_child();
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

fn send_context_waiters(
    waiters: Vec<ContextWaiter>,
    current: &CursorSnapshotContext,
    error: Option<&str>,
) {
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

fn finish_context_waiters(
    state: &mut LaneState,
    current: &CursorSnapshotContext,
    error: Option<&str>,
) {
    let waiters = std::mem::take(&mut state.context_waiters);
    send_context_waiters(waiters, current, error);
}

const ITERATION_CANCELLED: &str = "cursor usage iteration cancelled";

async fn publish_read(
    shared: &Shared,
    current: &CursorSnapshotContext,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if cancel.is_cancelled() {
        return Err(String::from(ITERATION_CANCELLED));
    }
    let read = shared.lifecycle.with_cancellable(
        || {
            let read = shared.read.clone();
            let current = current.clone();
            let cancel = cancel.clone();
            async move { read(current, cancel).await }
        },
        cancel,
    );
    let result = match read.await {
        Ok(result) => result,
        Err(_) => return Err(String::from(ITERATION_CANCELLED)),
    };
    if cancel.is_cancelled() {
        return Err(String::from(ITERATION_CANCELLED));
    }
    let read = result?;
    let (outcome, publication, waiters) = {
        let mut state = shared.state.lock().unwrap();
        let outcome = state.snapshot.publish_read(current, read);
        let publication = if matches!(outcome, PublishOutcome::Published { .. }) {
            Some(CursorChangePublication {
                revision: state.snapshot.revision,
                usage_key: crate::cursorsnapshot::snapshot_usage_key(&state.snapshot),
            })
        } else {
            None
        };
        let waiters = if matches!(outcome, PublishOutcome::Published { .. }) {
            state.initialized = true;
            state.read_pending = false;
            std::mem::take(&mut state.context_waiters)
        } else {
            Vec::new()
        };
        (outcome, publication, waiters)
    };
    match outcome {
        PublishOutcome::Published { changed } => {
            // Resolve waiters only after the publication callback. The JS lane
            // resolves the promise first in source order, but its continuation
            // cannot run until the synchronous onChange callback has finished;
            // Rust oneshot wakeups can run immediately on another worker thread,
            // so the callback must happen before the send to preserve that
            // observable ordering.
            (shared.on_change)(changed, publication.expect("published snapshot metadata"));
            send_context_waiters(waiters, current, None);
        }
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

fn note_cancelled_iteration(shared: &Shared, iteration: &Iteration) {
    let mut state = shared.state.lock().unwrap();
    if shared.shutdown.is_cancelled() {
        finish_context_waiters(&mut state, &iteration.current, Some(SHUTDOWN_ABORTED));
    }
    requeue_cancelled_sync(&mut state, iteration);
}

fn note_read_failure(shared: &Shared, current: &CursorSnapshotContext, error: String) {
    {
        let mut state = shared.state.lock().unwrap();
        state.initialized = false;
        finish_context_waiters(&mut state, current, Some(&error));
    }
    (shared.on_error)(error);
}

fn close_lane_if_finished(shared: &Shared, successful: bool) -> bool {
    let mut state = shared.state.lock().unwrap();
    state.sync_scheduled = false;
    state.active_cancel = None;
    let closing = state.stopped || shared.shutdown.is_cancelled();
    let more = !closing && (state.force_pending || state.sync_pending || state.read_pending);
    if more {
        return false;
    }
    state.active = false;
    state.base_options = None;
    state.pending_sync = None;
    let result = if closing { false } else { successful };
    for waiter in state.completion_waiters.drain(..) {
        let _ = waiter.send(result);
    }
    true
}

fn close_lane_without_start(shared: &Shared) {
    let mut state = shared.state.lock().unwrap();
    state.active = false;
    state.active_cancel = None;
    state.base_options = None;
    state.pending_sync = None;
    for waiter in state.completion_waiters.drain(..) {
        let _ = waiter.send(false);
    }
    let error = if state.stopped {
        String::from("Cursor usage source stopped")
    } else {
        String::from(SHUTDOWN_ABORTED)
    };
    let current = state.snapshot.desired_context().clone();
    finish_context_waiters(&mut state, &current, Some(&error));
}

async fn run_lane(shared: Arc<Shared>) {
    let mut successful = true;
    loop {
        let iteration = {
            let mut state = shared.state.lock().unwrap();
            if state.stopped || shared.shutdown.is_cancelled() {
                drop(state);
                close_lane_without_start(&shared);
                shared.idle_notify.notify_waiters();
                return;
            }
            take_iteration(&mut state, &shared.shutdown)
        };

        let mut cancelled = false;
        let mut failed = false;
        if iteration.needs_read
            && let Err(error) = publish_read(&shared, &iteration.current, &iteration.cancel).await
        {
            if error == ITERATION_CANCELLED {
                cancelled = true;
                note_cancelled_iteration(&shared, &iteration);
            } else {
                failed = true;
                successful = false;
                note_read_failure(&shared, &iteration.current, error);
            }
        }

        if !cancelled && !failed && iteration.wants_sync {
            let min_interval_ms = if iteration.force {
                0
            } else {
                iteration.sync_options.min_interval_ms.resolve()
            };
            let outcome = (shared.sync)(SyncRequest {
                force: iteration.force,
                source: iteration.sync_options.source,
                min_interval_ms,
                timeout_ms: iteration.sync_options.timeout_ms,
                cancel: iteration.cancel.clone(),
                on_failure: failure_fanout(&shared),
            })
            .await;
            match outcome {
                Err(error) => {
                    if iteration.cancel.is_cancelled() {
                        note_cancelled_iteration(&shared, &iteration);
                    } else {
                        successful = false;
                        note_read_failure(&shared, &iteration.current, error);
                    }
                }
                Ok(SyncOutcome::Cancelled) => {
                    note_cancelled_iteration(&shared, &iteration);
                }
                Ok(SyncOutcome::NotAttempted | SyncOutcome::Completed) => {
                    if outcome == Ok(SyncOutcome::NotAttempted) && iteration.sync_options.source {
                        invoke_failure_callbacks(&shared);
                    }
                    clear_failure_callbacks(&shared);
                    if (outcome == Ok(SyncOutcome::Completed) || iteration.force)
                        && let Err(error) =
                            publish_read(&shared, &iteration.current, &iteration.cancel).await
                    {
                        if error == ITERATION_CANCELLED {
                            note_cancelled_iteration(&shared, &iteration);
                        } else {
                            successful = false;
                            note_read_failure(&shared, &iteration.current, error);
                        }
                    }
                }
            }
        }

        if close_lane_if_finished(&shared, successful) {
            shared.idle_notify.notify_waiters();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
        )
    }

    #[derive(Default)]
    struct Gate {
        open: AtomicBool,
        notify: Notify,
    }

    impl Gate {
        fn open(&self) {
            self.open.store(true, Ordering::SeqCst);
            self.notify.notify_waiters();
        }

        async fn wait(&self) {
            loop {
                let notified = self.notify.notified();
                if self.open.load(Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        }
    }

    fn no_changes() -> Arc<Mutex<Vec<bool>>> {
        Arc::new(Mutex::new(Vec::new()))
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
                    Ok(SyncOutcome::Completed)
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
                    Ok(SyncOutcome::Completed)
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
                    Ok(SyncOutcome::Completed)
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
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::Completed) })),
            changes,
        );
        let waiter = source.read_cache(context());
        assert_eq!(waiter.await.unwrap(), Err(String::from("scan failed")));
        assert_eq!(source.snapshot_revision(), 0);
    }
    #[tokio::test]
    async fn unattempted_source_sync_invokes_restore_callback() {
        let restored = Arc::new(AtomicUsize::new(0));
        let restored_callback = restored.clone();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = CursorUsageSource::new(
            context(),
            Arc::new(|_, _| Box::pin(async { Ok(read_result(1)) })),
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
            Arc::new(move |changed, _| changes.lock().unwrap().push(changed)),
            Arc::new(|_| {}),
        );
        assert!(
            source
                .refresh(RefreshOptions {
                    source: true,
                    on_failure: Some(Arc::new(move |_| {
                        restored_callback.fetch_add(1, Ordering::SeqCst);
                    })),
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
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::Completed) })),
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
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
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
        let restored = Arc::new(AtomicUsize::new(0));
        let restored_callback = restored.clone();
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
                        return Ok(SyncOutcome::Cancelled);
                    }
                    Ok(SyncOutcome::Completed)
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
            on_failure: Some(Arc::new(move |_| {
                restored_callback.fetch_add(1, Ordering::SeqCst);
            })),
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
        assert_eq!(restored.load(Ordering::SeqCst), 0);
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
                    Ok(SyncOutcome::Completed)
                })
            }),
            Arc::new(move |changed, _| changes.lock().unwrap().push(changed)),
            Arc::new(move |_| {
                errors_fn.fetch_add(1, Ordering::SeqCst);
            }),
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
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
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

    #[tokio::test]
    async fn failure_restoration_follows_the_attempt_that_consumed_events() {
        let gate = Arc::new(Gate::default());
        let gate_sync = gate.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_sync = calls.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let sync = Arc::new(move |request: SyncRequest| {
            let gate = gate_sync.clone();
            let calls = calls_sync.clone();
            let entered = entered.clone();
            Box::pin(async move {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    if let Some(tx) = entered.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    gate.wait().await;
                }
                request.notify_failure();
                Ok(SyncOutcome::Completed)
            }) as BoxedFuture<Result<SyncOutcome, String>>
        });
        let source = source(
            Arc::new(|_, _| Box::pin(async { Ok(read_result(1)) })),
            sync,
            no_changes(),
        );
        let operation = source.refresh(RefreshOptions::default());
        entered_rx.await.unwrap();
        let restored = Arc::new(Mutex::new(Vec::new()));
        let source_restored = restored.clone();
        let force_restored = restored.clone();
        let source_callback: FailureCallback = Arc::new(move |kind| {
            source_restored
                .lock()
                .unwrap()
                .push(format!("source:{kind}"));
        });
        let force_callback: FailureCallback = Arc::new(move |kind| {
            force_restored.lock().unwrap().push(format!("force:{kind}"));
        });
        drop(source.refresh(RefreshOptions {
            source: true,
            on_failure: Some(source_callback),
            ..RefreshOptions::default()
        }));
        drop(source.refresh(RefreshOptions {
            force: true,
            on_failure: Some(force_callback),
            ..RefreshOptions::default()
        }));
        gate.open();
        assert!(operation.await.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            *restored.lock().unwrap(),
            vec![String::from("source:cursor"), String::from("force:cursor")]
        );
    }

    #[tokio::test]
    async fn idle_cadence_does_not_replace_a_queued_source_floor() {
        let read_gate = Arc::new(Gate::default());
        let read_gate_fn = read_gate.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let floors = Arc::new(Mutex::new(Vec::new()));
        let floors_sync = floors.clone();
        let restored = Arc::new(AtomicUsize::new(0));
        let restored_callback = restored.clone();
        let source = source(
            Arc::new(move |_, _| {
                let gate = read_gate_fn.clone();
                let entered = entered.clone();
                Box::pin(async move {
                    if let Some(tx) = entered.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    gate.wait().await;
                    Ok(read_result(1))
                })
            }),
            Arc::new(move |request: SyncRequest| {
                let floors = floors_sync.clone();
                Box::pin(async move {
                    floors.lock().unwrap().push(request.min_interval_ms);
                    Ok(SyncOutcome::NotAttempted)
                }) as BoxedFuture<Result<SyncOutcome, String>>
            }),
            no_changes(),
        );
        let ready = source.refresh(RefreshOptions {
            read_only: true,
            ..RefreshOptions::default()
        });
        entered_rx.await.unwrap();
        drop(source.refresh(RefreshOptions {
            source: true,
            min_interval_ms: MinIntervalMs::Fixed(10_000),
            on_failure: Some(Arc::new(move |_| {
                restored_callback.fetch_add(1, Ordering::SeqCst);
            })),
            ..RefreshOptions::default()
        }));
        drop(source.refresh(RefreshOptions {
            min_interval_ms: MinIntervalMs::Fixed(300_000),
            ..RefreshOptions::default()
        }));
        read_gate.open();
        assert!(ready.await.unwrap());
        assert_eq!(*floors.lock().unwrap(), vec![10_000]);
        assert_eq!(restored.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn source_events_during_import_coalesce_without_overlap() {
        let gate = Arc::new(Gate::default());
        let gate_sync = gate.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let completed = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let completed_read = completed.clone();
        let sync = {
            let calls = calls.clone();
            let completed = completed.clone();
            let active = active.clone();
            let max_active = max_active.clone();
            Arc::new(move |_request: SyncRequest| {
                let gate = gate_sync.clone();
                let calls = calls.clone();
                let completed = completed.clone();
                let active = active.clone();
                let max_active = max_active.clone();
                let entered = entered.clone();
                Box::pin(async move {
                    let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
                    let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(now_active, Ordering::SeqCst);
                    if call == 1 {
                        if let Some(tx) = entered.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        gate.wait().await;
                    }
                    completed.fetch_add(1, Ordering::SeqCst);
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(SyncOutcome::Completed)
                }) as BoxedFuture<Result<SyncOutcome, String>>
            })
        };
        let source = source(
            Arc::new(move |_, _| {
                let completed = completed_read.clone();
                Box::pin(async move {
                    Ok(read_result(
                        10 + 10 * completed.load(Ordering::SeqCst) as i64,
                    ))
                })
            }),
            sync,
            no_changes(),
        );
        let operation = source.refresh(RefreshOptions::default());
        entered_rx.await.unwrap();
        for _ in 0..3 {
            drop(source.refresh(RefreshOptions {
                source: true,
                min_interval_ms: MinIntervalMs::Fixed(10_000),
                ..RefreshOptions::default()
            }));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        gate.open();
        assert!(operation.await.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        assert_eq!(source.snapshot().today["entries"][0]["tokens"], 30);
    }

    #[tokio::test]
    async fn context_change_waits_for_sync_close_before_reading_and_keeps_network_lane_active() {
        let first_gate = Arc::new(Gate::default());
        let second_gate = Arc::new(Gate::default());
        let first_gate_sync = first_gate.clone();
        let second_gate_sync = second_gate.clone();
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let sync_tokens = Arc::new(Mutex::new(Vec::new()));
        let sync_tokens_fn = sync_tokens.clone();
        let second_started = Arc::new(AtomicUsize::new(0));
        let second_started_fn = second_started.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let source = source(
            Arc::new(move |current, _| {
                let reads = reads_fn.clone();
                Box::pin(async move {
                    reads.fetch_add(1, Ordering::SeqCst);
                    Ok(read_result(if current.day.ends_with("02") { 2 } else { 1 }))
                })
            }),
            Arc::new(move |request: SyncRequest| {
                let first_gate = first_gate_sync.clone();
                let second_gate = second_gate_sync.clone();
                let tokens = sync_tokens_fn.clone();
                let second_started = second_started_fn.clone();
                let entered = entered.clone();
                Box::pin(async move {
                    tokens.lock().unwrap().push(request.cancel.clone());
                    if tokens.lock().unwrap().len() == 1 {
                        if let Some(tx) = entered.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        first_gate.wait().await;
                    } else {
                        second_started.fetch_add(1, Ordering::SeqCst);
                        second_gate.wait().await;
                    }
                    Ok(SyncOutcome::Completed)
                }) as BoxedFuture<Result<SyncOutcome, String>>
            }),
            no_changes(),
        );
        let initial = source.refresh(RefreshOptions::default());
        entered_rx.await.unwrap();
        let next = CursorSnapshotContext {
            day: String::from("2026-11-02"),
            pricing: String::from("pricing-v2"),
            ..context()
        };
        let changed = source.ensure_context(next.clone());
        assert!(sync_tokens.lock().unwrap()[0].is_cancelled());
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(second_started.load(Ordering::SeqCst), 0);
        first_gate.open();
        assert_eq!(changed.await.unwrap(), Ok(()));
        assert_eq!(source.snapshot().context, next);
        assert_eq!(source.snapshot().today["entries"][0]["tokens"], 2);
        assert!(source.is_active());
        assert_eq!(second_started.load(Ordering::SeqCst), 1);
        second_gate.open();
        assert!(initial.await.unwrap());
        assert_eq!(reads.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn failed_context_read_keeps_previous_snapshot_and_retries() {
        for next in [
            CursorSnapshotContext {
                day: String::from("2026-11-02"),
                ..context()
            },
            CursorSnapshotContext {
                pricing: String::from("pricing-v2"),
                ..context()
            },
        ] {
            let reads = Arc::new(AtomicUsize::new(0));
            let reads_fn = reads.clone();
            let syncs = Arc::new(AtomicUsize::new(0));
            let syncs_fn = syncs.clone();
            let errors = Arc::new(Mutex::new(Vec::new()));
            let errors_fn = errors.clone();
            let publications = Arc::new(Mutex::new(Vec::new()));
            let publications_fn = publications.clone();
            let next_read = next.clone();
            let source = CursorUsageSource::new(
                context(),
                Arc::new(move |current, _| {
                    let reads = reads_fn.clone();
                    let next = next_read.clone();
                    Box::pin(async move {
                        if reads.fetch_add(1, Ordering::SeqCst) == 1 {
                            return Err(String::from("month read failed"));
                        }
                        Ok(read_result(if current == next { 20 } else { 10 }))
                    })
                }),
                Arc::new(move |_| {
                    let syncs = syncs_fn.clone();
                    Box::pin(async move {
                        syncs.fetch_add(1, Ordering::SeqCst);
                        Ok(SyncOutcome::Completed)
                    }) as BoxedFuture<Result<SyncOutcome, String>>
                }),
                Arc::new(move |changed, _| {
                    publications_fn.lock().unwrap().push(changed);
                }),
                Arc::new(move |error| {
                    errors_fn.lock().unwrap().push(error);
                }),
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
            let previous = source.snapshot();
            assert_eq!(
                source.ensure_context(next.clone()).await.unwrap(),
                Err(String::from("month read failed"))
            );
            source.when_idle().await;
            assert_eq!(source.snapshot().revision, previous.revision);
            assert_eq!(source.snapshot().context, previous.context);
            assert_eq!(source.ensure_context(next.clone()).await.unwrap(), Ok(()));
            source.when_idle().await;
            assert_eq!(reads.load(Ordering::SeqCst), 3);
            assert_eq!(syncs.load(Ordering::SeqCst), 0);
            assert_eq!(source.snapshot().revision, previous.revision + 1);
            assert_eq!(source.snapshot().context, next);
            assert_eq!(
                *errors.lock().unwrap(),
                vec![String::from("month read failed")]
            );
            assert_eq!(*publications.lock().unwrap(), vec![true, true]);
        }
    }

    #[tokio::test]
    async fn stopping_read_rejects_waiter_but_waits_for_reader_close() {
        let gate = Arc::new(Gate::default());
        let gate_read = gate.clone();
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let cancel_seen = Arc::new(Mutex::new(None));
        let cancel_seen_fn = cancel_seen.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let next = CursorSnapshotContext {
            day: String::from("2026-11-02"),
            ..context()
        };
        let next_read = next.clone();
        let source = source(
            Arc::new(move |current, cancel| {
                let reads = reads_fn.clone();
                let gate = gate_read.clone();
                let entered = entered.clone();
                let cancel_seen = cancel_seen_fn.clone();
                let next = next_read.clone();
                Box::pin(async move {
                    if reads.fetch_add(1, Ordering::SeqCst) == 1 && current == next {
                        *cancel_seen.lock().unwrap() = Some(cancel.clone());
                        if let Some(tx) = entered.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        gate.wait().await;
                    }
                    Ok(read_result(if current == next { 20 } else { 10 }))
                })
            }),
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
            no_changes(),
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
        let previous = source.snapshot();
        let waiter = source.ensure_context(next);
        entered_rx.await.unwrap();
        source.stop();
        assert!(waiter.await.unwrap().is_err());
        assert!(
            cancel_seen
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        );
        let idle_source = source.clone();
        let idle_finished = Arc::new(AtomicBool::new(false));
        let idle_flag = idle_finished.clone();
        let idle = tokio::spawn(async move {
            idle_source.when_idle().await;
            idle_flag.store(true, Ordering::SeqCst);
        });
        tokio::task::yield_now().await;
        assert!(!idle_finished.load(Ordering::SeqCst));
        gate.open();
        idle.await.unwrap();
        assert_eq!(source.snapshot().revision, previous.revision);
        assert_eq!(source.snapshot().context, previous.context);
    }

    #[tokio::test]
    async fn superseded_context_waiter_rejects_instead_of_accepting_latest_snapshot() {
        for use_read_cache in [false, true] {
            let gate = Arc::new(Gate::default());
            let gate_read = gate.clone();
            let next = CursorSnapshotContext {
                day: String::from("2026-11-02"),
                ..context()
            };
            let latest = CursorSnapshotContext {
                pricing: String::from("pricing-v2"),
                ..next.clone()
            };
            let next_read = next.clone();
            let (entered_tx, entered_rx) = oneshot::channel();
            let entered = Arc::new(Mutex::new(Some(entered_tx)));
            let source = source(
                Arc::new(move |current, _| {
                    let gate = gate_read.clone();
                    let entered = entered.clone();
                    let next = next_read.clone();
                    Box::pin(async move {
                        if current == next {
                            if let Some(tx) = entered.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            gate.wait().await;
                        }
                        Ok(read_result(if current == next { 20 } else { 10 }))
                    })
                }),
                Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
                no_changes(),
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
            let superseded = if use_read_cache {
                source.read_cache(next.clone())
            } else {
                source.ensure_context(next.clone())
            };
            entered_rx.await.unwrap();
            let latest_waiter = source.ensure_context(latest.clone());
            gate.open();
            assert_eq!(latest_waiter.await.unwrap(), Ok(()));
            let error = superseded.await.unwrap().unwrap_err();
            assert!(error.contains("superseded"));
            assert_eq!(source.snapshot().context, latest);
        }
    }

    #[tokio::test]
    async fn sync_after_cache_read_is_not_swallowed_at_any_yield_distance() {
        for hops in 0..=8 {
            let syncs = Arc::new(AtomicUsize::new(0));
            let syncs_fn = syncs.clone();
            let source = source(
                Arc::new(|_, _| Box::pin(async { Ok(read_result(1)) })),
                Arc::new(move |_| {
                    let syncs = syncs_fn.clone();
                    Box::pin(async move {
                        syncs.fetch_add(1, Ordering::SeqCst);
                        Ok(SyncOutcome::Completed)
                    }) as BoxedFuture<Result<SyncOutcome, String>>
                }),
                no_changes(),
            );
            assert_eq!(source.read_cache(context()).await.unwrap(), Ok(()));
            for _ in 0..hops {
                tokio::task::yield_now().await;
            }
            assert!(
                source
                    .refresh(RefreshOptions {
                        min_interval_ms: MinIntervalMs::Fixed(0),
                        ..RefreshOptions::default()
                    })
                    .await
                    .unwrap()
            );
            assert_eq!(syncs.load(Ordering::SeqCst), 1, "hops={hops}");
        }
    }

    #[tokio::test]
    async fn unchanged_complete_snapshot_still_publishes_sync_health() {
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let source = source(
            Arc::new(move |_, _| {
                let reads = reads_fn.clone();
                Box::pin(async move {
                    let read = reads.fetch_add(1, Ordering::SeqCst) + 1;
                    let mut value = read_result(10);
                    for report in [&mut value.today, &mut value.month, &mut value.all_time] {
                        report["processingTimeMs"] = json!(read);
                    }
                    value.graph = json!({
                        "meta": { "generatedAt": format!("generated-{read}"), "version": 1 },
                        "contributions": []
                    });
                    Ok(value)
                })
            }),
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::Completed) })),
            changes.clone(),
        );
        assert!(source.refresh(RefreshOptions::default()).await.unwrap());
        assert_eq!(source.snapshot_revision(), 1);
        assert_eq!(source.read_cache(context()).await.unwrap(), Ok(()));
        source.when_idle().await;
        assert!(
            source
                .refresh(RefreshOptions {
                    force: true,
                    ..RefreshOptions::default()
                })
                .await
                .unwrap()
        );
        assert_eq!(source.snapshot_revision(), 1);
        assert_eq!(source.snapshot().today["processingTimeMs"], 1);
        assert_eq!(
            source.snapshot().graph["meta"]["generatedAt"],
            "generated-1"
        );
        assert_eq!(*changes.lock().unwrap(), vec![true, false, false, false]);
    }

    #[tokio::test]
    async fn native_day_movement_republishes_lane_snapshot_and_restart_key() {
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let source = source(
            Arc::new(move |_, _| {
                let reads = reads_fn.clone();
                Box::pin(async move {
                    let first = reads.fetch_add(1, Ordering::SeqCst) == 0;
                    let mut read = read_result(5);
                    read.days = Some(if first {
                        json!({
                            "d2026-10-31": { "entries": [{ "sessionId": "s", "input": 3 }] },
                            "d2026-10-30": { "entries": [{ "sessionId": "s", "input": 2 }] }
                        })
                    } else {
                        json!({
                            "d2026-10-31": { "entries": [{ "sessionId": "s", "input": 2 }] },
                            "d2026-10-30": { "entries": [{ "sessionId": "s", "input": 3 }] }
                        })
                    });
                    Ok(read)
                })
            }),
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
            no_changes(),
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
        let first_revision = source.snapshot_revision();
        let first_key = source.snapshot_usage_key().unwrap();
        assert_eq!(source.read_cache(context()).await.unwrap(), Ok(()));
        source.when_idle().await;
        assert_eq!(source.snapshot_revision(), first_revision + 1);
        assert_ne!(source.snapshot_usage_key().unwrap(), first_key);
    }

    #[tokio::test]
    async fn lifecycle_account_operation_blocks_initial_read_until_close() {
        let lifecycle = CursorLifecycle::default();
        let account_gate = Arc::new(Gate::default());
        let account_gate_op = account_gate.clone();
        let account_lifecycle = lifecycle.clone();
        let account = tokio::spawn(async move {
            account_lifecycle
                .with(|| async move {
                    account_gate_op.wait().await;
                })
                .await;
        });
        tokio::task::yield_now().await;
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let busy_reads = Arc::new(AtomicUsize::new(0));
        let busy_reads_fn = busy_reads.clone();
        let read_lifecycle = lifecycle.clone();
        let source = CursorUsageSource::new_with_lifecycle(
            context(),
            Arc::new(move |_, _| {
                let reads = reads_fn.clone();
                let busy_reads = busy_reads_fn.clone();
                let lifecycle = read_lifecycle.clone();
                Box::pin(async move {
                    reads.fetch_add(1, Ordering::SeqCst);
                    if lifecycle.busy() {
                        busy_reads.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(read_result(1))
                })
            }),
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
            Arc::new(|_, _| {}),
            Arc::new(|_| {}),
            lifecycle,
        );
        let ready = source.refresh(RefreshOptions {
            read_only: true,
            ..RefreshOptions::default()
        });
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert_eq!(source.snapshot_revision(), 0);
        account_gate.open();
        account.await.unwrap();
        assert!(ready.await.unwrap());
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(busy_reads.load(Ordering::SeqCst), 1);
        assert_eq!(source.snapshot_revision(), 1);
    }

    #[tokio::test]
    async fn stopped_or_aborted_source_rejects_even_matching_context_without_new_work() {
        for stop_mode in ["stopped", "aborted"] {
            let shutdown = CancellationToken::default();
            let reads = Arc::new(AtomicUsize::new(0));
            let reads_fn = reads.clone();
            let source = CursorUsageSource::new_with_lifecycle_and_shutdown(
                context(),
                Arc::new(move |_, _| {
                    let reads = reads_fn.clone();
                    Box::pin(async move {
                        reads.fetch_add(1, Ordering::SeqCst);
                        Ok(read_result(1))
                    })
                }),
                Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
                Arc::new(|_, _| {}),
                Arc::new(|_| {}),
                CursorLifecycle::default(),
                shutdown.clone(),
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
            if stop_mode == "stopped" {
                source.stop();
            } else {
                shutdown.cancel();
            }
            for requested in [
                context(),
                CursorSnapshotContext {
                    day: String::from("2026-11-02"),
                    ..context()
                },
            ] {
                assert!(source.ensure_context(requested).await.unwrap().is_err());
            }
            assert!(!source.refresh(RefreshOptions::default()).await.unwrap());
            assert_eq!(reads.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn failed_import_retains_cache_and_force_retry_reads_removed_data() {
        let cached_tokens = Arc::new(AtomicUsize::new(7));
        let cached_read = cached_tokens.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_sync = calls.clone();
        let source = source(
            Arc::new(move |_, _| {
                let cached = cached_read.clone();
                Box::pin(async move { Ok(read_result(cached.load(Ordering::SeqCst) as i64)) })
            }),
            Arc::new(move |request: SyncRequest| {
                let calls = calls_sync.clone();
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    request.notify_failure();
                    if request.force || calls.load(Ordering::SeqCst) == 1 {
                        Ok(SyncOutcome::Completed)
                    } else {
                        Ok(SyncOutcome::NotAttempted)
                    }
                }) as BoxedFuture<Result<SyncOutcome, String>>
            }),
            no_changes(),
        );
        assert!(source.refresh(RefreshOptions::default()).await.unwrap());
        assert_eq!(source.snapshot().today["entries"][0]["tokens"], 7);
        let revision = source.snapshot_revision();
        assert!(source.refresh(RefreshOptions::default()).await.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(source.snapshot_revision(), revision);
        cached_tokens.store(0, Ordering::SeqCst);
        assert!(
            source
                .refresh(RefreshOptions {
                    force: true,
                    ..RefreshOptions::default()
                })
                .await
                .unwrap()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(source.snapshot().today["entries"][0]["tokens"], 0);
    }

    #[tokio::test]
    async fn queued_source_floor_is_evaluated_when_the_later_attempt_runs() {
        let gate = Arc::new(Gate::default());
        let gate_sync = gate.clone();
        let floor = Arc::new(AtomicUsize::new(10_000));
        let floor_options = floor.clone();
        let floors = Arc::new(Mutex::new(Vec::new()));
        let floors_sync = floors.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_sync = calls.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let source = source(
            Arc::new(|_, _| Box::pin(async { Ok(read_result(1)) })),
            Arc::new(move |request: SyncRequest| {
                let gate = gate_sync.clone();
                let floors = floors_sync.clone();
                let calls = calls_sync.clone();
                let entered = entered.clone();
                Box::pin(async move {
                    floors.lock().unwrap().push(request.min_interval_ms);
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        if let Some(tx) = entered.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        gate.wait().await;
                    }
                    Ok(SyncOutcome::Completed)
                }) as BoxedFuture<Result<SyncOutcome, String>>
            }),
            no_changes(),
        );
        let operation = source.refresh(RefreshOptions::default());
        entered_rx.await.unwrap();
        drop(source.refresh(RefreshOptions {
            source: true,
            min_interval_ms: MinIntervalMs::Dynamic(Arc::new(move || {
                floor_options.load(Ordering::SeqCst) as i64
            })),
            ..RefreshOptions::default()
        }));
        floor.store(300_000, Ordering::SeqCst);
        gate.open();
        assert!(operation.await.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(floors.lock().unwrap()[1], 300_000);
    }

    #[tokio::test]
    async fn failed_post_import_read_never_replaces_the_previous_snapshot() {
        let fail = Arc::new(AtomicBool::new(false));
        let fail_read = fail.clone();
        let errors = Arc::new(Mutex::new(Vec::new()));
        let errors_fn = errors.clone();
        let source = CursorUsageSource::new(
            context(),
            Arc::new(move |_, _| {
                let fail = fail_read.clone();
                Box::pin(async move {
                    if fail.load(Ordering::SeqCst) {
                        Err(String::from("month read failed"))
                    } else {
                        Ok(read_result(10))
                    }
                })
            }),
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::Completed) })),
            Arc::new(|_, _| {}),
            Arc::new(move |error| errors_fn.lock().unwrap().push(error)),
        );
        assert!(source.refresh(RefreshOptions::default()).await.unwrap());
        let previous = source.snapshot();
        fail.store(true, Ordering::SeqCst);
        assert!(
            !source
                .refresh(RefreshOptions {
                    force: true,
                    ..RefreshOptions::default()
                })
                .await
                .unwrap()
        );
        assert_eq!(source.snapshot().revision, previous.revision);
        assert_eq!(source.snapshot().today, previous.today);
        assert_eq!(
            *errors.lock().unwrap(),
            vec![String::from("month read failed")]
        );
    }

    #[tokio::test]
    async fn graph_failed_snapshot_triggers_a_complete_reread_without_a_context_change() {
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let source = source(
            Arc::new(move |_, _| {
                let reads = reads_fn.clone();
                Box::pin(async move {
                    let mut read = read_result(10);
                    read.graph_failed = reads.fetch_add(1, Ordering::SeqCst) == 0;
                    Ok(read)
                })
            }),
            Arc::new(|_| Box::pin(async { Ok(SyncOutcome::NotAttempted) })),
            no_changes(),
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
        assert!(source.snapshot().graph_failed);
        assert!(
            source
                .refresh(RefreshOptions {
                    read_only: true,
                    ..RefreshOptions::default()
                })
                .await
                .unwrap()
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert!(!source.snapshot().graph_failed);
        assert_eq!(source.snapshot_revision(), 2);
    }
}
