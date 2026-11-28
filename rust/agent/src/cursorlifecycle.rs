use std::sync::Arc;
use tokio::sync::Semaphore;

/// Process-local FIFO lane for Cursor credentials mutations and sync
/// subprocesses. Tokio's semaphore grants permits in request order, matching
/// the original lifecycle queue without a hand-rolled waiter list.
#[derive(Clone, Debug)]
pub struct CursorLifecycle {
    semaphore: Arc<Semaphore>,
}

impl Default for CursorLifecycle {
    fn default() -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(1)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleWaitCancelled;

impl CursorLifecycle {
    pub async fn with<F, Fut, T>(&self, operation: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let _permit = self
            .semaphore
            .acquire()
            .await
            .expect("cursor lifecycle semaphore closed");
        operation().await
    }

    /// Cancellation only abandons a queued wait. Once the FIFO permit is
    /// acquired the operation owns the close barrier and runs to completion.
    pub async fn with_cancellable<F, Fut, T>(
        &self,
        operation: F,
        cancel: &crate::cancellation::CancellationToken,
    ) -> Result<T, LifecycleWaitCancelled>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        if cancel.is_cancelled() {
            return Err(LifecycleWaitCancelled);
        }
        let acquire = self.semaphore.acquire();
        tokio::pin!(acquire);
        let _permit = tokio::select! {
            permit = &mut acquire => permit.expect("cursor lifecycle semaphore closed"),
            _ = cancel.cancelled() => return Err(LifecycleWaitCancelled),
        };
        Ok(operation().await)
    }

    pub fn busy(&self) -> bool {
        self.semaphore.available_permits() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn lifecycle_serializes_operations_in_fifo_order() {
        let lifecycle = Arc::new(CursorLifecycle::default());
        let order = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();

        let first = {
            let lifecycle = lifecycle.clone();
            let order = order.clone();
            tokio::spawn(async move {
                lifecycle
                    .with(|| async move {
                        order.lock().unwrap().push(1);
                        let _ = entered_tx.send(());
                        let _ = release_rx.await;
                    })
                    .await;
            })
        };
        entered_rx.await.unwrap();
        for id in [2, 3] {
            let lifecycle = lifecycle.clone();
            let order = order.clone();
            tokio::spawn(async move {
                lifecycle
                    .with(|| async move {
                        order.lock().unwrap().push(id);
                    })
                    .await;
            });
            tokio::task::yield_now().await;
        }
        assert!(lifecycle.busy());
        let _ = release_tx.send(());
        first.await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while order.lock().unwrap().len() < 3 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(*order.lock().unwrap(), vec![1, 2, 3]);
        assert!(!lifecycle.busy());
    }
}
