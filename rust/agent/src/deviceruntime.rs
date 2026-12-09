//! Headless wiring equivalent to `src/shared/usage/deviceRuntime.js`:
//! limits updates are written into the same DeviceState as usage updates, and
//! every publication enters one ordered serial sink. Usage scanning itself
//! remains in the continuous tick worker / once collection path.

use crate::devicestate::{
    DevicePublication, DeviceState, DeviceStateOptions, DeviceUpdate, UpdateMeta,
};
use crate::hostmeta;
use crate::limitsdriver::{self, LimitsFetcherRegistry, LimitsUpdateObserver};
use crate::limitsruntime::LimitsRuntimeConfig;
use crate::ordered_sink::OrderedSink;
use serde_json::{Map, Value};
use std::sync::{Arc, Mutex};

pub struct DevicePublisher {
    state: Arc<Mutex<DeviceState>>,
    sink: Option<OrderedSink>,
}

impl Clone for DevicePublisher {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
            sink: self.sink.clone(),
        }
    }
}

impl DevicePublisher {
    pub fn new(epoch: u64, envelope: Map<String, Value>, sink: Option<OrderedSink>) -> Self {
        Self {
            state: Arc::new(Mutex::new(DeviceState::new(DeviceStateOptions {
                epoch,
                envelope,
                initial_limits: None,
            }))),
            sink,
        }
    }

    fn dispatch(&self, update: DeviceUpdate) -> Option<DevicePublication> {
        let publication = update.publication?;
        if let Some(sink) = &self.sink {
            sink.enqueue(publication.record.clone(), Some(publication.meta.revision));
        }
        Some(publication)
    }

    pub fn update_usage(
        &self,
        summary: Value,
        reason: &str,
    ) -> Result<Option<DevicePublication>, String> {
        let update = self
            .state
            .lock()
            .expect("device state mutex poisoned")
            .update_usage(summary, reason, UpdateMeta::default())?;
        Ok(self.dispatch(update))
    }

    pub fn update_limits(&self, limits: Value, reason: &str) -> Option<DevicePublication> {
        let update = self
            .state
            .lock()
            .expect("device state mutex poisoned")
            .update_limits(limits, reason, UpdateMeta::default());
        self.dispatch(update)
    }

    pub fn snapshot(&self) -> Option<Value> {
        self.state
            .lock()
            .expect("device state mutex poisoned")
            .snapshot()
    }

    pub async fn flush(&self) {
        if let Some(sink) = &self.sink {
            sink.flush().await;
        }
    }

    pub fn stop_state(&self) {
        self.state
            .lock()
            .expect("device state mutex poisoned")
            .stop();
    }

    pub fn stop_sink(&self) {
        if let Some(sink) = &self.sink {
            sink.stop();
        }
    }
}

#[derive(Clone)]
pub struct DeviceRuntime {
    publisher: DevicePublisher,
    limits: Option<limitsdriver::LimitsRuntimeHandle>,
}

impl DeviceRuntime {
    pub fn start(
        envelope: Map<String, Value>,
        limits_config: Option<LimitsRuntimeConfig>,
        sink: Option<OrderedSink>,
    ) -> Self {
        let fetchers = limits_config
            .as_ref()
            .map(|_| crate::limitsproviders::production_registry());
        Self::start_with_fetcher_registry(envelope, limits_config, sink, fetchers)
    }

    /// Production entry: threads the process env into the limits runtime like
    /// JS `deps.env`, so account-slot job counts and multiAccountProviders work.
    pub fn start_with_env(
        envelope: Map<String, Value>,
        limits_config: Option<LimitsRuntimeConfig>,
        sink: Option<OrderedSink>,
        env: std::collections::HashMap<String, String>,
    ) -> Self {
        let fetchers = limits_config
            .as_ref()
            .map(|_| crate::limitsproviders::production_registry());
        let publisher = DevicePublisher::new(1, envelope, sink);
        let limits = limits_config.map(|config| {
            let observed = publisher.clone();
            let observer: LimitsUpdateObserver = Arc::new(move |snapshot| {
                observed.update_limits(snapshot, "limits");
            });
            limitsdriver::spawn_limits_runtime_with_env(
                config,
                fetchers.clone(),
                Some(observer),
                env,
            )
        });
        Self { publisher, limits }
    }

    pub fn start_with_fetcher_registry(
        envelope: Map<String, Value>,
        limits_config: Option<LimitsRuntimeConfig>,
        sink: Option<OrderedSink>,
        fetchers: Option<LimitsFetcherRegistry>,
    ) -> Self {
        let publisher = DevicePublisher::new(1, envelope, sink);
        let limits = limits_config.map(|config| {
            let observed = publisher.clone();
            let observer: LimitsUpdateObserver = Arc::new(move |snapshot| {
                observed.update_limits(snapshot, "limits");
            });
            limitsdriver::spawn_limits_runtime_with_observer(
                config,
                fetchers.clone(),
                Some(observer),
            )
        });
        Self { publisher, limits }
    }

    pub fn publisher(&self) -> DevicePublisher {
        self.publisher.clone()
    }

    pub fn queue_startup_once_refresh(&self) -> Option<tokio::sync::oneshot::Receiver<()>> {
        self.limits
            .as_ref()
            .map(|limits| limits.queue_refresh(serde_json::json!({}), "startup-once"))
    }

    pub fn stop(&self) {
        self.publisher.stop_state();
        if let Some(limits) = &self.limits {
            limits.stop();
        }
        self.publisher.stop_sink();
    }
}

/// Headless production envelope. Its key insertion order mirrors
/// `{ deviceId, agentVersion, agentRuntime }` in src/agent.js.
pub fn headless_envelope(config: &crate::config::AgentConfig) -> Map<String, Value> {
    let mut envelope = Map::new();
    envelope.insert(
        String::from("deviceId"),
        Value::String(config.device_id.clone()),
    );
    envelope.insert(
        String::from("agentVersion"),
        Value::String(hostmeta::app_version().to_string()),
    );
    envelope.insert(
        String::from("agentRuntime"),
        Value::String(String::from("headless-agent")),
    );
    envelope
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limitsdriver::LimitsFetcher;
    use crate::limitsruntime::ProbeOutcome;
    use crate::ordered_sink::{OrderedSink, SendFn};
    use serde_json::json;
    use std::sync::Mutex as StdMutex;
    use tokio::sync::Notify;

    fn envelope() -> Map<String, Value> {
        let mut envelope = Map::new();
        envelope.insert(String::from("deviceId"), json!("dev"));
        envelope.insert(String::from("agentVersion"), json!("test"));
        envelope.insert(String::from("agentRuntime"), json!("headless-agent"));
        envelope
    }

    fn complete_usage() -> Value {
        json!({
            "today": { "totalTokens": 1 },
            "month": { "totalTokens": 2 },
            "allTime": { "totalTokens": 3 },
            "updatedAt": "2026-07-21T00:00:00.000Z"
        })
    }

    type RecordedPosts = Arc<StdMutex<Vec<(u64, Value)>>>;

    fn recording_sink() -> (OrderedSink, RecordedPosts, Arc<Notify>) {
        let posts = Arc::new(StdMutex::new(Vec::new()));
        let notify = Arc::new(Notify::new());
        let send: SendFn = {
            let posts = posts.clone();
            let notify = notify.clone();
            Arc::new(move |record, revision| {
                let posts = posts.clone();
                let notify = notify.clone();
                Box::pin(async move {
                    posts.lock().unwrap().push((revision, record));
                    notify.notify_one();
                    Ok(())
                })
            })
        };
        (OrderedSink::new(send, None), posts, notify)
    }

    async fn wait_for_posts(posts: &RecordedPosts, notify: &Notify, count: usize) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if posts.lock().unwrap().len() >= count {
                    return;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("timed out waiting for ordered posts");
    }

    fn limits_config() -> LimitsRuntimeConfig {
        crate::limitsdriver::config_from_agent(true, "claude", "fixed", 300_000.0)
            .expect("limits config")
    }

    fn blocking_fetcher(
        started: tokio::sync::mpsc::UnboundedSender<String>,
        release: Arc<Notify>,
        calls: Arc<StdMutex<Vec<String>>>,
    ) -> LimitsFetcher {
        Arc::new(move |request, _context| {
            let started = started.clone();
            let release = release.clone();
            let calls = calls.clone();
            Box::pin(async move {
                calls.lock().unwrap().push(request.reason.clone());
                let _ = started.send(request.reason.clone());
                release.notified().await;
                ProbeOutcome::Rows(vec![json!({
                    "provider": "claude",
                    "status": "ok",
                    "updatedAt": "2026-07-21T00:01:00.000Z",
                    "windows": []
                })])
            })
        })
    }

    #[tokio::test]
    async fn continuous_startup_limits_landing_triggers_an_independent_ordered_post() {
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(Notify::new());
        let calls = Arc::new(StdMutex::new(Vec::new()));
        let fetcher = blocking_fetcher(started_tx, release.clone(), calls.clone());
        let (sink, posts, notify) = recording_sink();
        let runtime = DeviceRuntime::start_with_fetcher_registry(
            envelope(),
            Some(limits_config()),
            Some(sink),
            Some(limitsdriver::registry_from_fetchers(vec![(
                "claude", fetcher,
            )])),
        );
        let publisher = runtime.publisher();

        assert_eq!(started_rx.recv().await.as_deref(), Some("startup"));
        publisher
            .update_usage(complete_usage(), "interval")
            .unwrap();
        publisher.flush().await;
        assert_eq!(posts.lock().unwrap().len(), 1);
        assert_eq!(posts.lock().unwrap()[0].1["limits"]["providers"], json!([]));

        release.notify_one();
        wait_for_posts(&posts, &notify, 2).await;
        publisher.flush().await;
        let posts = posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].0, 1);
        assert_eq!(posts[1].0, 2);
        assert_eq!(posts[1].1["limits"]["providers"][0]["status"], json!("ok"));
        let usage = complete_usage();
        for key in ["today", "month", "allTime", "updatedAt"] {
            assert_eq!(
                posts[1].1.get(key),
                usage.get(key),
                "limits-only post must carry the prior usage part unchanged"
            );
        }
        assert_eq!(
            posts[1]
                .1
                .as_object()
                .unwrap()
                .keys()
                .next_back()
                .map(String::as_str),
            Some("limits")
        );
        drop(posts);
        runtime.stop();
        assert_eq!(calls.lock().unwrap().as_slice(), &[String::from("startup")]);
    }

    #[tokio::test]
    async fn once_usage_posts_first_and_startup_once_landing_posts_a_second_record() {
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(Notify::new());
        let calls = Arc::new(StdMutex::new(Vec::new()));
        let fetcher = blocking_fetcher(started_tx, release.clone(), calls.clone());
        let (sink, posts, notify) = recording_sink();
        let runtime = DeviceRuntime::start_with_fetcher_registry(
            envelope(),
            Some(limits_config()),
            Some(sink),
            Some(limitsdriver::registry_from_fetchers(vec![(
                "claude", fetcher,
            )])),
        );
        // This synchronous queueing is the Rust equivalent of runAgentOnce
        // calling refreshLimits before the runtime's first microtask pump.
        let startup_once = runtime
            .queue_startup_once_refresh()
            .expect("limits runtime");
        let publisher = runtime.publisher();

        assert_eq!(started_rx.recv().await.as_deref(), Some("startup-once"));
        publisher
            .update_usage(complete_usage(), "interval")
            .unwrap();
        publisher.flush().await;
        assert_eq!(posts.lock().unwrap().len(), 1);

        release.notify_one();
        startup_once.await.expect("startup-once settles");
        publisher.flush().await;
        wait_for_posts(&posts, &notify, 2).await;
        let posts = posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1].1["limits"]["providers"][0]["status"], json!("ok"));
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[String::from("startup-once")],
            "startup-once supersedes startup before either becomes a physical probe"
        );
        drop(posts);
        runtime.stop();
    }

    #[tokio::test]
    async fn when_limits_settle_before_usage_once_publishes_only_the_final_first_record() {
        let config = limits_config();
        let (sink, posts, _notify) = recording_sink();
        let runtime =
            DeviceRuntime::start_with_fetcher_registry(envelope(), Some(config), Some(sink), None);
        let startup_once = runtime
            .queue_startup_once_refresh()
            .expect("limits runtime");
        startup_once.await.expect("startup-once settles");
        runtime
            .publisher()
            .update_usage(complete_usage(), "interval")
            .unwrap();
        runtime.publisher().flush().await;
        let posts = posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(
            posts[0].1["limits"]["providers"][0]["status"],
            json!("notConfigured")
        );
        drop(posts);
        runtime.stop();
    }
}
