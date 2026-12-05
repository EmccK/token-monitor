//! Serial publication lane ported from `src/shared/usage/orderedSink.js`.
//! One send is active at a time and at most one newer record is pending;
//! enqueueing another record supersedes that pending entry. The active send is
//! never cancelled, while `stop()` discards pending work and lets active work
//! settle naturally.

use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

pub type SendFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
pub type SendFn = Arc<dyn Fn(Value, u64) -> SendFuture + Send + Sync>;
pub type ErrorFn = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SinkOutcome {
    pub sent: bool,
    pub superseded: bool,
    pub stopped: bool,
    pub revision: Option<u64>,
}

impl SinkOutcome {
    fn sent() -> Self {
        Self {
            sent: true,
            superseded: false,
            stopped: false,
            revision: None,
        }
    }

    fn superseded(revision: u64) -> Self {
        Self {
            sent: false,
            superseded: true,
            stopped: false,
            revision: Some(revision),
        }
    }

    fn stopped(revision: Option<u64>) -> Self {
        Self {
            sent: false,
            superseded: false,
            stopped: true,
            revision,
        }
    }
}

struct PendingEntry {
    value: Value,
    revision: u64,
    settle: oneshot::Sender<SinkOutcome>,
}

struct ActiveEntry {
    send_id: u64,
    revision: u64,
    settle: oneshot::Sender<SinkOutcome>,
}

enum Command {
    Enqueue {
        value: Value,
        revision: Option<u64>,
        settle: oneshot::Sender<SinkOutcome>,
    },
    Flush {
        settle: oneshot::Sender<()>,
    },
    Stop,
    SendComplete {
        send_id: u64,
        result: Result<(), String>,
    },
}

#[derive(Clone)]
pub struct OrderedSink {
    commands: mpsc::UnboundedSender<Command>,
}

fn settle_entry(entry: PendingEntry, outcome: SinkOutcome) {
    let _ = entry.settle.send(outcome);
}

fn start_send(
    entry: PendingEntry,
    active: &mut Option<ActiveEntry>,
    next_send_id: &mut u64,
    send: &SendFn,
    commands: &mpsc::UnboundedSender<Command>,
) {
    let send_id = *next_send_id;
    *next_send_id += 1;
    *active = Some(ActiveEntry {
        send_id,
        revision: entry.revision,
        settle: entry.settle,
    });
    let send = Arc::clone(send);
    let commands = commands.clone();
    tokio::spawn(async move {
        let result = (send)(entry.value, entry.revision).await;
        let _ = commands.send(Command::SendComplete { send_id, result });
    });
}

fn resolve_flush_if_idle(
    active: &Option<ActiveEntry>,
    pending: &Option<PendingEntry>,
    flush_waiters: &mut Vec<oneshot::Sender<()>>,
) {
    if active.is_some() || pending.is_some() {
        return;
    }
    for waiter in flush_waiters.drain(..) {
        let _ = waiter.send(());
    }
}

impl OrderedSink {
    pub fn new(send: SendFn, on_error: Option<ErrorFn>) -> Self {
        let (commands, mut inbox) = mpsc::unbounded_channel::<Command>();
        let actor_commands = commands.clone();
        tokio::spawn(async move {
            let mut active: Option<ActiveEntry> = None;
            let mut pending: Option<PendingEntry> = None;
            let mut flush_waiters = Vec::new();
            let mut highest_revision = 0_u64;
            let mut next_revision = 0_u64;
            let mut next_send_id = 0_u64;
            let mut stopped = false;

            while let Some(command) = inbox.recv().await {
                match command {
                    Command::Enqueue {
                        value,
                        revision,
                        settle,
                    } => {
                        let revision = revision.unwrap_or_else(|| {
                            next_revision += 1;
                            next_revision
                        });
                        next_revision = next_revision.max(revision);
                        if stopped {
                            let _ = settle.send(SinkOutcome::stopped(None));
                            continue;
                        }
                        if revision < highest_revision {
                            let _ = settle.send(SinkOutcome::superseded(revision));
                            continue;
                        }
                        highest_revision = highest_revision.max(revision);
                        let entry = PendingEntry {
                            value,
                            revision,
                            settle,
                        };
                        if active.is_none() {
                            start_send(
                                entry,
                                &mut active,
                                &mut next_send_id,
                                &send,
                                &actor_commands,
                            );
                        } else if let Some(old) = pending.replace(entry) {
                            let revision = old.revision;
                            settle_entry(old, SinkOutcome::superseded(revision));
                        }
                    }
                    Command::Flush { settle } => {
                        if stopped || (active.is_none() && pending.is_none()) {
                            let _ = settle.send(());
                        } else {
                            flush_waiters.push(settle);
                        }
                    }
                    Command::Stop => {
                        if stopped {
                            continue;
                        }
                        stopped = true;
                        if let Some(entry) = pending.take() {
                            let revision = entry.revision;
                            settle_entry(entry, SinkOutcome::stopped(Some(revision)));
                        }
                        for waiter in flush_waiters.drain(..) {
                            let _ = waiter.send(());
                        }
                    }
                    Command::SendComplete { send_id, result } => {
                        let Some(finished) = active.take() else {
                            continue;
                        };
                        assert_eq!(
                            finished.send_id, send_id,
                            "ordered sink completed a send that is not active"
                        );
                        let mut outcome = SinkOutcome::sent();
                        outcome.revision = Some(finished.revision);
                        let send_error = if let Err(error) = &result {
                            outcome.sent = false;
                            Some(error.clone())
                        } else {
                            None
                        };
                        let _ = finished.settle.send(outcome);
                        if let (Some(on_error), Some(error)) = (&on_error, send_error) {
                            on_error(&error);
                        }
                        if !stopped && let Some(next) = pending.take() {
                            start_send(
                                next,
                                &mut active,
                                &mut next_send_id,
                                &send,
                                &actor_commands,
                            );
                        }
                        resolve_flush_if_idle(&active, &pending, &mut flush_waiters);
                    }
                }
            }
        });
        Self { commands }
    }

    pub fn enqueue(&self, value: Value, revision: Option<u64>) -> oneshot::Receiver<SinkOutcome> {
        let (settle, done) = oneshot::channel();
        self.commands
            .send(Command::Enqueue {
                value,
                revision,
                settle,
            })
            .expect("ordered sink actor is unavailable");
        done
    }

    pub async fn flush(&self) {
        let (settle, done) = oneshot::channel();
        if self.commands.send(Command::Flush { settle }).is_ok() {
            let _ = done.await;
        }
    }

    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    #[tokio::test]
    async fn latest_wins_supersedes_pending_without_cancelling_active() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let first_started = Arc::new(Notify::new());
        let release_first = Arc::new(Notify::new());
        let send: SendFn = {
            let sent = sent.clone();
            let active = active.clone();
            let max_active = max_active.clone();
            let first_started = first_started.clone();
            let release_first = release_first.clone();
            Arc::new(move |_value, revision| {
                let sent = sent.clone();
                let active = active.clone();
                let max_active = max_active.clone();
                let first_started = first_started.clone();
                let release_first = release_first.clone();
                Box::pin(async move {
                    let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(current, Ordering::SeqCst);
                    if revision == 1 {
                        first_started.notify_one();
                        release_first.notified().await;
                    }
                    sent.lock().unwrap().push(revision);
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                })
            })
        };
        let sink = OrderedSink::new(send, None);
        let first = sink.enqueue(json!({"n": 1}), Some(1));
        first_started.notified().await;
        let second = sink.enqueue(json!({"n": 2}), Some(2));
        let third = sink.enqueue(json!({"n": 3}), Some(3));

        let second_outcome = second.await.expect("second settles");
        assert_eq!(
            second_outcome,
            SinkOutcome {
                sent: false,
                superseded: true,
                stopped: false,
                revision: Some(2),
            }
        );
        release_first.notify_one();
        assert!(first.await.expect("first settles").sent);
        assert!(third.await.expect("third settles").sent);
        sink.flush().await;
        assert_eq!(*sent.lock().unwrap(), vec![1, 3]);
        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        sink.stop();
    }

    #[tokio::test]
    async fn older_revision_is_immediately_superseded_but_equal_revision_is_not_stale() {
        let sent = Arc::new(AtomicUsize::new(0));
        let send: SendFn = {
            let sent = sent.clone();
            Arc::new(move |_value, _revision| {
                let sent = sent.clone();
                Box::pin(async move {
                    sent.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            })
        };
        let sink = OrderedSink::new(send, None);
        assert!(sink.enqueue(json!(5), Some(5)).await.unwrap().sent);
        let stale = sink.enqueue(json!(4), Some(4)).await.unwrap();
        assert!(stale.superseded);
        assert!(!stale.sent);
        assert!(sink.enqueue(json!(5), Some(5)).await.unwrap().sent);
        assert_eq!(sent.load(Ordering::SeqCst), 2);

        assert!(sink.enqueue(json!(10), Some(10)).await.unwrap().sent);
        let automatic = sink.enqueue(json!(0), None).await.unwrap();
        assert!(automatic.sent);
        assert_eq!(automatic.revision, Some(11));
        sink.stop();
    }

    #[tokio::test]
    async fn send_failure_reports_once_and_still_drains_the_latest_pending() {
        let errors = Arc::new(std::sync::Mutex::new(Vec::new()));
        let on_error: ErrorFn = {
            let errors = errors.clone();
            Arc::new(move |error| errors.lock().unwrap().push(error.to_string()))
        };
        let send: SendFn = Arc::new(move |_value, revision| {
            Box::pin(async move {
                if revision == 1 {
                    Err(String::from("hub unavailable"))
                } else {
                    Ok(())
                }
            })
        });
        let sink = OrderedSink::new(send, Some(on_error));
        let first = sink.enqueue(json!(1), Some(1));
        let second = sink.enqueue(json!(2), Some(2));
        let first_outcome = first.await.unwrap();
        assert!(!first_outcome.sent);
        assert!(!first_outcome.superseded);
        assert!(second.await.unwrap().sent);
        sink.flush().await;
        assert_eq!(
            *errors.lock().unwrap(),
            vec![String::from("hub unavailable")]
        );
        sink.stop();
    }

    #[tokio::test]
    async fn stop_discards_pending_but_lets_active_settle_and_unblocks_flush() {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let send: SendFn = {
            let started = started.clone();
            let release = release.clone();
            Arc::new(move |_value, revision| {
                let started = started.clone();
                let release = release.clone();
                Box::pin(async move {
                    if revision == 1 {
                        started.notify_one();
                        release.notified().await;
                    }
                    Ok(())
                })
            })
        };
        let sink = OrderedSink::new(send, None);
        let first = sink.enqueue(json!(1), Some(1));
        started.notified().await;
        let second = sink.enqueue(json!(2), Some(2));
        let flushing = tokio::spawn({
            let sink = sink.clone();
            async move {
                sink.flush().await;
            }
        });
        tokio::task::yield_now().await;
        sink.stop();
        let stopped = second.await.unwrap();
        assert!(stopped.stopped);
        assert_eq!(stopped.revision, Some(2));
        release.notify_one();
        assert!(first.await.unwrap().sent);
        flushing.await.unwrap();
    }
}
