//! Codex local usage write-side observer (localUsageSource.js parity): a
//! WebSocket JSON-RPC subscription to the codex app-server recording live
//! per-turn token usage into the shared local usage store. Opt-in via
//! `TOKEN_MONITOR_CODEX_LOCAL_USAGE=1`.
//!
//! Architecture: one actor task owns all mutable state, mirroring the JS
//! single-threaded event loop — while the actor awaits inside a handler the
//! notification queue parks, exactly like the JS event loop. A connection
//! driver task per socket only moves bytes: RPC responses complete pending
//! oneshots, notifications queue onto the actor channel, open/close surface
//! as events.

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

use crate::codexlocalusage::LocalUsageStore;

pub const APP_SERVER_URL: &str = "wss://codex-cloud-backend.chatgpt.com/";

const DEFAULT_POLL_MS: u64 = 5000;
const DEFAULT_IDLE_POLL_MS: u64 = 30000;
const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 15000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthContext {
    pub access_token: String,
    pub account_id: String,
    pub is_fedramp_account: bool,
}

pub fn hash_account_key(seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let raw = seed.trim();
    if raw.is_empty() {
        return String::new();
    }
    if raw.starts_with("sha256:") {
        return raw.to_string();
    }
    let mut hasher = Sha256::new();
    hasher.update(b"codex");
    hasher.update(b"\0");
    hasher.update(raw.as_bytes());
    hasher.update(b"\0");
    format!("sha256:{:x}", hasher.finalize())
}

type ExecutorProbe = Box<
    dyn Fn()
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<BTreeSet<String>>> + Send>>
        + Send,
>;

pub struct SourceDeps {
    pub read_auth: Box<dyn Fn() -> Option<AuthContext> + Send>,
    pub find_executors: ExecutorProbe,
    pub should_yield: Box<dyn Fn() -> bool + Send>,
    pub pid_alive: Box<dyn Fn(i64) -> bool + Send>,
    pub now_ms: Box<dyn Fn() -> i64 + Send>,
    pub poll_ms: u64,
    pub idle_poll_ms: u64,
    pub request_timeout_ms: u64,
    /// Socket target seam: production uses APP_SERVER_URL, tests a loopback fixture.
    pub connect_url: String,
    /// Extra headers+subprotocols are built inside; the version string is injected.
    pub app_version: String,
}

impl Default for SourceDeps {
    fn default() -> Self {
        Self {
            read_auth: Box::new(|| None),
            find_executors: Box::new(|| Box::pin(async { Some(BTreeSet::new()) })),
            should_yield: Box::new(|| false),
            pid_alive: Box::new(|_| true),
            now_ms: Box::new(now_ms_wall),
            poll_ms: DEFAULT_POLL_MS,
            idle_poll_ms: DEFAULT_IDLE_POLL_MS,
            request_timeout_ms: DEFAULT_REQUEST_TIMEOUT_MS,
            connect_url: String::from(APP_SERVER_URL),
            app_version: String::from("0"),
        }
    }
}

pub struct LocalUsageSource {
    control: mpsc::UnboundedSender<Control>,
    actor: tokio::task::JoinHandle<()>,
}

impl LocalUsageSource {
    pub async fn stop(self) {
        let _ = self.control.send(Control::Stop);
        let _ = self.actor.await;
    }
}

enum Control {
    Stop,
}

pub type OnChange = Arc<dyn Fn() + Send + Sync>;

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

enum ActorEvent {
    Open { generation: u64 },
    Notification { generation: u64, message: Value },
    Closed { generation: u64, code: &'static str },
}

pub fn start(
    store: Arc<Mutex<LocalUsageStore>>,
    is_agent: bool,
    on_change: OnChange,
    deps: SourceDeps,
) -> LocalUsageSource {
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    let actor = tokio::spawn(async move {
        let mut actor = Actor::new(store, is_agent, on_change, deps);
        actor.run(control_rx).await;
    });
    LocalUsageSource {
        control: control_tx,
        actor,
    }
}

fn unique_owner_id() -> String {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_be_bytes());
    hasher.update(nanos.to_be_bytes());
    hasher.update(COUNTER.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    format!("{:x}", hasher.finalize())
}

/// Production `readAuth` (localUsageSource.js:18): read auth.json from the
/// codex home and project the OAuth request context without a requested
/// workspace override — accountId falls through stored then claimed.
pub fn production_read_auth(
    env: &std::collections::HashMap<String, String>,
) -> Option<AuthContext> {
    let home = crate::limitsproviders::codex_home(env);
    let text = std::fs::read_to_string(home.join("auth.json")).ok()?;
    let auth: Value = serde_json::from_str(&text).ok()?;
    let (_tokens, _payload, claimed_account, fedramp) =
        crate::limitsproviders::codex_auth_claims(&auth);
    let access_token = crate::limitsproviders::codex_access_token(&auth);
    let stored = crate::limitsproviders::codex_stored_account_id(Some(&auth));
    let account_id = if !stored.is_empty() {
        stored
    } else {
        claimed_account.clone()
    };
    let is_fedramp_account = !account_id.is_empty()
        && !claimed_account.is_empty()
        && account_id == claimed_account
        && fedramp == Some(true);
    Some(AuthContext {
        access_token,
        account_id,
        is_fedramp_account,
    })
}

/// Production pid-liveness for the observer lease, mirroring the JS default
/// `process.kill(pid, 0)` contract: any error (ESRCH or EPERM) reads as dead.
#[cfg(unix)]
pub fn production_pid_alive(pid: i64) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// win32 uv_kill(sig=0) shape: the process must open and still be running —
/// a reaped-but-openable handle does not count as alive.
#[cfg(windows)]
pub fn production_pid_alive(pid: i64) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

pub fn now_ms_wall() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct ThreadEntry {
    thread: Value,
    environment_id: String,
    cwd: String,
    baseline_pending: bool,
    /// turnId → (insertion order, model): JS Map evicts the oldest insert at
    /// capacity 32, which bare HashMap iteration order cannot reproduce.
    turn_models: HashMap<String, (u64, String)>,
    turn_model_counter: u64,
    resumed: bool,
    disconnected: bool,
    retiring: bool,
}

struct RetryDeadline {
    attempts: u32,
    at_ms: i64,
}

struct Connection {
    sink: mpsc::UnboundedSender<String>,
    generation: u64,
}

struct Actor {
    store: Arc<Mutex<LocalUsageStore>>,
    is_agent: bool,
    on_change: OnChange,
    deps: SourceDeps,
    owner: String,
    threads: HashMap<String, ThreadEntry>,
    pending: PendingMap,
    subscribing: HashSet<String>,
    resume_retries: HashMap<String, RetryDeadline>,
    executor_ids: BTreeSet<String>,
    connection: Option<Connection>,
    context: Option<AuthContext>,
    state: &'static str,
    counter: u64,
    retry_at_ms: i64,
    failures: u32,
    busy: bool,
    stopped: bool,
    generation_counter: u64,
    connecting_since_ms: Option<i64>,
    last_failure_code: Option<String>,
    last_usage_at: Option<String>,
    event_tx: mpsc::UnboundedSender<ActorEvent>,
}

impl Actor {
    fn new(
        store: Arc<Mutex<LocalUsageStore>>,
        is_agent: bool,
        on_change: OnChange,
        deps: SourceDeps,
    ) -> Self {
        let (event_tx, _rx) = mpsc::unbounded_channel();
        Self {
            store,
            is_agent,
            on_change,
            deps,
            owner: unique_owner_id(),
            threads: HashMap::new(),
            pending: Arc::new(Mutex::new(HashMap::new())),
            subscribing: HashSet::new(),
            resume_retries: HashMap::new(),
            executor_ids: BTreeSet::new(),
            connection: None,
            context: None,
            state: "waiting",
            counter: 0,
            retry_at_ms: 0,
            failures: 0,
            busy: false,
            stopped: false,
            generation_counter: 0,
            connecting_since_ms: None,
            last_failure_code: None,
            last_usage_at: None,
            event_tx,
        }
    }

    fn now(&self) -> i64 {
        (self.deps.now_ms)()
    }

    fn changed(&self) {
        if !self.stopped {
            (self.on_change)();
        }
    }

    fn disconnect(&mut self, code: Option<&'static str>) {
        if let Some(conn) = self.connection.take() {
            // Closing the sink channel ends the writer; the driver closes the socket.
            drop(conn.sink);
        }
        for (_, tx) in self.pending.lock().unwrap().drain() {
            let _ = tx.send(Err(String::from("Codex local usage connection closed")));
        }
        self.threads.clear();
        self.subscribing.clear();
        if let Some(code) = code {
            self.state = "retrying";
            self.last_failure_code = Some(String::from(code));
            let poll_ms = self.deps.poll_ms.max(1) as i64;
            let backoff = poll_ms * 2i64.pow(self.failures.min(4));
            self.retry_at_ms = self.now() + backoff.min(60000);
            self.failures = self.failures.saturating_add(1);
        } else {
            self.state = if self.stopped { "stopped" } else { "waiting" };
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let Some(conn) = self.connection.as_ref() else {
            return Err(String::from("Codex local usage disconnected"));
        };
        self.counter += 1;
        let id = self.counter;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let payload = json!({ "id": id, "method": method, "params": params }).to_string();
        if conn.sink.send(payload).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(String::from("Codex local usage request failed"));
        }
        let timeout = Duration::from_millis(self.deps.request_timeout_ms.max(1));
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(String::from("Codex local usage request failed")),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(String::from("Codex local usage request timed out"))
            }
        }
    }

    async fn run(&mut self, mut control_rx: mpsc::UnboundedReceiver<Control>) {
        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<ActorEvent>();
        self.event_tx = event_tx;
        let poll_ms = self.deps.poll_ms.max(1);
        let mut poll_interval = tokio::time::interval(Duration::from_millis(poll_ms));
        poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                control = control_rx.recv() => {
                    match control {
                        Some(Control::Stop) | None => {
                            self.stopped = true;
                            self.disconnect(None);
                            self.state = "stopped";
                            {
                                let mut guard = self.store.lock().unwrap();
                                guard.release_observer(&self.owner);
                                if self.is_agent {
                                    guard.release_agent_observer(std::process::id() as i64);
                                }
                            }
                            break;
                        }
                    }
                }
                Some(event) = event_rx.recv() => {
                    self.handle_event(event).await;
                }
                _ = poll_interval.tick(), if !self.stopped => {
                    self.poll_tick().await;
                    let fast = self.state == "standby" || !self.executor_ids.is_empty();
                    let target = if fast { poll_ms } else { self.deps.idle_poll_ms.max(poll_ms) };
                    poll_interval.reset_after(Duration::from_millis(target));
                }
            }
        }
    }

    async fn handle_event(&mut self, event: ActorEvent) {
        match event {
            ActorEvent::Open { generation } => {
                if self
                    .connection
                    .as_ref()
                    .is_none_or(|c| c.generation != generation)
                {
                    return;
                }
                let initialize = self.request("initialize", json!({
                    "clientInfo": { "name": "token_monitor", "version": self.deps.app_version },
                    "capabilities": { "experimentalApi": true }
                })).await;
                if initialize.is_err() {
                    self.disconnect(Some("local-usage-discovery-failed"));
                    return;
                }
                if self
                    .connection
                    .as_ref()
                    .is_none_or(|c| c.generation != generation)
                {
                    return;
                }
                if let Some(conn) = self.connection.as_ref() {
                    let _ = conn
                        .sink
                        .send(json!({ "method": "initialized", "params": {} }).to_string());
                }
                self.state = "connected";
                self.last_failure_code = None;
                self.failures = 0;
                self.busy = true;
                self.discover(generation).await;
                self.busy = false;
            }
            ActorEvent::Notification {
                generation,
                message,
            } => {
                if self
                    .connection
                    .as_ref()
                    .is_none_or(|c| c.generation != generation)
                {
                    return;
                }
                self.notification(&message, generation).await;
            }
            ActorEvent::Closed { generation, code } => {
                if self
                    .connection
                    .as_ref()
                    .is_some_and(|c| c.generation == generation)
                {
                    self.disconnect(Some(code));
                }
            }
        }
    }

    async fn poll_tick(&mut self) {
        if self.stopped {
            return;
        }
        if self.is_agent {
            let pid = std::process::id() as i64;
            let at = self.now();
            let mut guard = self.store.lock().unwrap();
            guard.request_agent_observer(pid, at);
        }
        let claimed = {
            let mut guard = self.store.lock().unwrap();
            guard.claim_observer(&self.owner, std::process::id() as i64, self.now(), |pid| {
                (self.deps.pid_alive)(pid)
            })
        };
        if (self.deps.should_yield)() || !claimed {
            self.disconnect(None);
            {
                let mut guard = self.store.lock().unwrap();
                guard.release_observer(&self.owner);
            }
            self.state = "standby";
            return;
        }
        let next = (self.deps.read_auth)();
        let can_probe = next.as_ref().is_some_and(|n| {
            !n.access_token.is_empty() && !n.account_id.is_empty() && !n.is_fedramp_account
        });
        let probed = if can_probe {
            (self.deps.find_executors)().await
        } else {
            Some(BTreeSet::new())
        };
        if self.stopped {
            return;
        }
        // A failed OS process probe is inconclusive: keep the last owner set.
        let ids = probed.unwrap_or_else(|| self.executor_ids.clone());
        let owner_changed = self.executor_ids != ids;
        self.executor_ids = ids;
        let usable = next.as_ref().is_some_and(|n| {
            !n.access_token.is_empty()
                && !n.account_id.is_empty()
                && !self.executor_ids.is_empty()
                && !n.is_fedramp_account
        });
        if !usable {
            self.disconnect(None);
        } else if self.connection.is_some() {
            let stale = owner_changed
                || self.context.as_ref().map(|c| &c.access_token)
                    != next.as_ref().map(|n| &n.access_token)
                || self.context.as_ref().map(|c| &c.account_id)
                    != next.as_ref().map(|n| &n.account_id);
            if stale {
                self.disconnect(None);
            }
        }
        // JS handshakeTimer: the initialize handshake must complete within the
        // request timeout; a wedged socket is recycled rather than parked in
        // `connecting` forever. Checked at poll granularity (<= pollMs late).
        if self.state == "connecting"
            && let Some(since) = self.connecting_since_ms
            && self.now() - since > self.deps.request_timeout_ms.max(1) as i64
        {
            self.disconnect(Some("local-usage-connect-timeout"));
        }
        if self.state != "connecting" {
            self.connecting_since_ms = None;
        }
        if usable {
            if self.connection.is_none() && self.now() >= self.retry_at_ms {
                if self.context.as_ref().map(|c| &c.account_id)
                    != next.as_ref().map(|n| &n.account_id)
                {
                    self.resume_retries.clear();
                }
                self.context = next.clone();
                self.state = "connecting";
                self.generation_counter += 1;
                let generation = self.generation_counter;
                let sink = spawn_connection_driver(
                    &self.deps,
                    next.as_ref().unwrap(),
                    generation,
                    self.event_tx.clone(),
                    self.pending.clone(),
                );
                self.connecting_since_ms = Some(self.now());
                self.connection = Some(Connection { sink, generation });
            } else if self.state == "connected" && !self.busy {
                self.busy = true;
                let generation = self.connection.as_ref().map(|c| c.generation).unwrap_or(0);
                self.discover(generation).await;
                self.busy = false;
            }
        }
    }

    async fn discover(&mut self, generation: u64) {
        let existing: Vec<String> = self.threads.keys().cloned().collect();
        let mut seen: HashSet<String> = HashSet::new();
        let mut cursor: Option<String> = None;
        let mut cursors: HashSet<String> = HashSet::new();
        loop {
            let mut params = json!({
                "archived": false, "limit": 100, "sortKey": "updated_at", "sortDirection": "desc",
                "originators": crate::codexlocalexec::dots_originators(),
            });
            if let Some(c) = cursor.as_ref() {
                params["cursor"] = json!(c);
            }
            let page = match self.request("thread/list", params).await {
                Ok(page) => page,
                Err(_) => {
                    if self
                        .connection
                        .as_ref()
                        .is_some_and(|c| c.generation == generation)
                    {
                        self.disconnect(Some("local-usage-discovery-failed"));
                    }
                    return;
                }
            };
            if self.stopped
                || self
                    .connection
                    .as_ref()
                    .is_none_or(|c| c.generation != generation)
            {
                return;
            }
            let candidates = page
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for thread in &candidates {
                let Some(id) = thread.get("id").and_then(Value::as_str) else {
                    continue;
                };
                seen.insert(id.to_string());
                if let Some(entry) = self.threads.get_mut(id)
                    && crate::codexlocalexec::local_thread_environment(thread, &self.executor_ids)
                        .is_none()
                {
                    entry.thread = thread.clone();
                }
            }
            for thread in &candidates {
                if self.stopped
                    || self
                        .connection
                        .as_ref()
                        .is_none_or(|c| c.generation != generation)
                {
                    return;
                }
                self.subscribe(thread.clone(), generation).await;
            }
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(String::from)
                .filter(|c| !c.is_empty());
            if let Some(c) = cursor.as_ref() {
                if cursors.contains(c) {
                    self.disconnect(Some("local-usage-discovery-failed"));
                    return;
                }
                cursors.insert(c.clone());
            }
            if cursor.is_none() {
                break;
            }
        }
        for id in existing {
            if !seen.contains(&id) {
                self.unsubscribe(&id, generation).await;
            }
        }
        if self
            .connection
            .as_ref()
            .is_some_and(|c| c.generation == generation)
        {
            let stale: Vec<String> = self
                .resume_retries
                .keys()
                .filter(|id| !seen.contains(*id) && !self.threads.contains_key(*id))
                .cloned()
                .collect();
            for id in stale {
                self.resume_retries.remove(&id);
            }
        }
    }

    async fn unsubscribe(&mut self, thread_id: &str, generation: u64) {
        let Some(entry) = self.threads.get_mut(thread_id) else {
            return;
        };
        if entry.retiring
            || self.stopped
            || self
                .connection
                .as_ref()
                .is_none_or(|c| c.generation == generation)
        {
            return;
        }
        entry.retiring = true;
        let result = self
            .request("thread/unsubscribe", json!({ "threadId": thread_id }))
            .await;
        if result.is_ok() {
            if self
                .connection
                .as_ref()
                .is_some_and(|c| c.generation == generation)
            {
                self.threads.remove(thread_id);
            }
        } else if self
            .connection
            .as_ref()
            .is_some_and(|c| c.generation == generation)
        {
            self.disconnect(Some("local-usage-unsubscribe-failed"));
        }
    }

    async fn subscribe(&mut self, thread: Value, generation: u64) {
        if self.stopped
            || self
                .connection
                .as_ref()
                .is_none_or(|c| c.generation != generation)
        {
            return;
        }
        let thread_id = thread
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let local = crate::codexlocalexec::local_thread_environment(&thread, &self.executor_ids);
        let Some((environment_id, cwd)) = local else {
            if !thread_id.is_empty() && self.threads.contains_key(&thread_id) {
                let native_backed = crate::codexlocalexec::js_truthy(thread.get("path"));
                if let Some(ctx) = self.context.as_ref() {
                    let key = hash_account_key(&ctx.account_id);
                    let mut guard = self.store.lock().unwrap();
                    if guard.update_thread(
                        &key,
                        &thread_id,
                        &json!({ "nativeBacked": native_backed }),
                    ) {
                        drop(guard);
                        self.changed();
                    }
                }
                self.unsubscribe(&thread_id, generation).await;
            }
            return;
        };
        if thread_id.is_empty() {
            return;
        }
        if let Some(previous) = self.threads.get_mut(&thread_id) {
            previous.thread = thread.clone();
            previous.environment_id = environment_id;
            previous.cwd = cwd;
            let title = thread
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let turn_ended = thread
                .get("status")
                .and_then(|s| s.get("type"))
                .and_then(Value::as_str)
                == Some("idle");
            if let Some(ctx) = self.context.as_ref() {
                let key = hash_account_key(&ctx.account_id);
                let changed = {
                    let mut guard = self.store.lock().unwrap();
                    guard.update_thread(
                        &key,
                        &thread_id,
                        &json!({ "title": title, "turnEnded": turn_ended }),
                    )
                };
                if changed {
                    self.changed();
                }
            }
            let entry = self.threads.get(&thread_id).unwrap();
            if turn_ended && entry.resumed && !entry.disconnected {
                self.resume_retries.remove(&thread_id);
            }
            let active = thread
                .get("status")
                .and_then(|s| s.get("type"))
                .and_then(Value::as_str)
                == Some("active");
            if !active || entry.disconnected {
                self.unsubscribe(&thread_id, generation).await;
            }
            return;
        }
        let active = thread
            .get("status")
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str)
            == Some("active");
        if !active {
            return;
        }
        if self.subscribing.contains(&thread_id) {
            return;
        }
        let now = self.now();
        if let Some(retry) = self.resume_retries.get(&thread_id)
            && now < retry.at_ms
        {
            return;
        }
        let attempts = (self
            .resume_retries
            .get(&thread_id)
            .map_or(0, |r| r.attempts)
            + 1)
        .min(5);
        let attempt_retry = RetryDeadline {
            attempts,
            at_ms: now + (30000i64 * 2i64.pow(attempts.saturating_sub(1))).min(300000),
        };
        self.resume_retries.insert(
            thread_id.clone(),
            RetryDeadline {
                attempts: attempt_retry.attempts,
                at_ms: attempt_retry.at_ms,
            },
        );
        self.subscribing.insert(thread_id.clone());
        self.threads.insert(
            thread_id.clone(),
            ThreadEntry {
                thread: thread.clone(),
                environment_id,
                cwd,
                baseline_pending: true,
                turn_models: HashMap::new(),
                turn_model_counter: 0,
                resumed: false,
                disconnected: false,
                retiring: false,
            },
        );
        let result = self
            .request(
                "thread/resume",
                json!({ "threadId": thread_id, "excludeTurns": true }),
            )
            .await;
        if result.is_ok() {
            if self
                .connection
                .as_ref()
                .is_some_and(|c| c.generation == generation)
                && let Some(entry) = self.threads.get_mut(&thread_id)
            {
                entry.resumed = true;
            }
        } else if self
            .connection
            .as_ref()
            .is_some_and(|c| c.generation == generation)
        {
            if !self.resume_retries.contains_key(&thread_id) {
                self.resume_retries.insert(thread_id.clone(), attempt_retry);
            }
            self.unsubscribe(&thread_id, generation).await;
        }
        if self
            .connection
            .as_ref()
            .is_some_and(|c| c.generation == generation)
        {
            self.subscribing.remove(&thread_id);
        }
    }

    async fn notification(&mut self, message: &Value, generation: u64) {
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "thread/started" {
            let thread = params.get("thread").cloned().unwrap_or(Value::Null);
            self.subscribe(thread, generation).await;
            return;
        }
        let thread_id = params
            .get("threadId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some(entry) = self.threads.get_mut(&thread_id) else {
            return;
        };
        if entry.retiring
            || entry.disconnected
            || crate::codexlocalexec::local_thread_environment(&entry.thread, &self.executor_ids)
                .is_none()
        {
            return;
        }
        let Some(ctx) = self.context.clone() else {
            return;
        };
        let account_key = hash_account_key(&ctx.account_id);
        let turn_id = params
            .get("turnId")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| {
                params
                    .get("turn")
                    .and_then(|t| t.get("id"))
                    .and_then(Value::as_str)
                    .map(String::from)
            });
        let reported_model = if method == "model/rerouted" {
            params
                .get("toModel")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(String::from)
        } else {
            None
        };
        if let (Some(turn), Some(model)) = (turn_id.clone(), reported_model) {
            let entry = self.threads.get_mut(&thread_id).unwrap();
            entry.turn_model_counter += 1;
            let order = entry.turn_model_counter;
            entry.turn_models.insert(turn, (order, model));
            if entry.turn_models.len() > 32 {
                let oldest = entry
                    .turn_models
                    .iter()
                    .min_by_key(|(_, (order, _))| *order)
                    .map(|(key, _)| key.clone())
                    .unwrap();
                entry.turn_models.remove(&oldest);
            }
        }
        match method {
            "thread/tokenUsage/updated" => {
                let total = params
                    .get("tokenUsage")
                    .and_then(|u| u.get("total"))
                    .and_then(crate::codexlocalusage::usage_counters);
                let last = params
                    .get("tokenUsage")
                    .and_then(|u| u.get("last"))
                    .and_then(crate::codexlocalusage::usage_counters);
                let (Some(total), Some(last), Some(turn_id)) = (total, last, turn_id) else {
                    return;
                };
                let consistent = last.as_object().is_none_or(|last_map| {
                    let total_map = total.as_object();
                    last_map.iter().all(|(key, value)| {
                        let lhs = value.as_i64().unwrap_or(0);
                        let rhs = total_map
                            .and_then(|m| m.get(key))
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        lhs <= rhs
                    })
                });
                if !consistent {
                    return;
                }
                if (self.deps.should_yield)()
                    || !{
                        let mut guard = self.store.lock().unwrap();
                        guard.claim_observer(
                            &self.owner,
                            std::process::id() as i64,
                            self.now(),
                            |pid| (self.deps.pid_alive)(pid),
                        )
                    }
                {
                    self.disconnect(None);
                    let mut guard = self.store.lock().unwrap();
                    guard.release_observer(&self.owner);
                    return;
                }
                let entry = self.threads.get(&thread_id).unwrap();
                let mut thread = entry.thread.clone();
                let model = entry
                    .turn_models
                    .get(&turn_id)
                    .map(|(_, m)| m.clone())
                    .unwrap_or_else(|| String::from("unknown"));
                thread["model"] = json!(model);
                let usage = params.get("tokenUsage").cloned().unwrap_or(Value::Null);
                let last = usage.get("last").cloned().unwrap_or(Value::Null);
                let total_v = usage.get("total").cloned().unwrap_or(Value::Null);
                let observed = {
                    let baseline_only = entry.baseline_pending;
                    let observed_at = iso_now(self.now());
                    let mut guard = self.store.lock().unwrap();
                    guard.observe(
                        &account_key,
                        &thread_id,
                        &thread,
                        &last,
                        &total_v,
                        &turn_id,
                        &model,
                        &entry.cwd.clone(),
                        baseline_only,
                        &observed_at,
                    )
                };
                if observed {
                    self.resume_retries.remove(&thread_id);
                    self.last_usage_at = Some(iso_now(self.now()));
                    self.changed();
                }
                if let Some(entry) = self.threads.get_mut(&thread_id) {
                    entry.baseline_pending = false;
                }
            }
            "turn/started" | "turn/completed" => {
                let ended = method == "turn/completed";
                let entry = self.threads.get_mut(&thread_id).unwrap();
                entry.thread["status"] = json!({ "type": if ended { "idle" } else { "active" } });
                if ended {
                    self.resume_retries.remove(&thread_id);
                }
                let changed = {
                    let mut guard = self.store.lock().unwrap();
                    guard.update_thread(&account_key, &thread_id, &json!({ "turnEnded": ended }))
                };
                if changed {
                    self.changed();
                }
            }
            "thread/name/updated" => {
                let name = params
                    .get("threadName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let entry = self.threads.get_mut(&thread_id).unwrap();
                entry.thread["name"] = json!(name);
                let changed = {
                    let mut guard = self.store.lock().unwrap();
                    guard.update_thread(&account_key, &thread_id, &json!({ "title": name }))
                };
                if changed {
                    self.changed();
                }
            }
            "thread/environment/disconnected" => {
                let environment_id = params
                    .get("environmentId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let entry = self.threads.get_mut(&thread_id).unwrap();
                if environment_id == entry.environment_id {
                    entry.disconnected = true;
                    let existing = self.resume_retries.get(&thread_id);
                    let attempts = existing.map_or(0, |r| r.attempts);
                    let floor = existing.map_or(0, |r| r.at_ms);
                    self.resume_retries.insert(
                        thread_id.clone(),
                        RetryDeadline {
                            attempts,
                            at_ms: floor.max(self.now() + 30000),
                        },
                    );
                }
            }
            _ => {}
        }
    }
}

fn iso_now(ms: i64) -> String {
    crate::archivehelpers::iso_string(ms)
}

fn spawn_connection_driver(
    deps: &SourceDeps,
    context: &AuthContext,
    generation: u64,
    event_tx: mpsc::UnboundedSender<ActorEvent>,
    pending: PendingMap,
) -> mpsc::UnboundedSender<String> {
    let (sink_tx, mut sink_rx) = mpsc::unbounded_channel::<String>();
    let url = deps.connect_url.clone();
    let access_token = context.access_token.clone();
    let account_id = context.account_id.clone();
    let app_version = deps.app_version.clone();
    let sink_handle = sink_tx.clone();
    tokio::spawn(async move {
        let protocols =
            format!("codex-app-server, codex-client.desktop, openai-bearer.{access_token}");
        let request = http::Request::builder()
            .uri(&url)
            .header("Sec-WebSocket-Protocol", protocols)
            .header("X-OpenAI-Product-Sku", "codex")
            .header("originator", "token-monitor")
            .header("User-Agent", format!("Token-Monitor/{app_version}"))
            .header("ChatGPT-Account-Id", &account_id)
            .header("Host", url_host(&url))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header(
                "Sec-WebSocket-Key",
                tokio_tungstenite::tungstenite::handshake::client::generate_key(),
            )
            .body(())
            .expect("websocket request builds");
        let connected = tokio_tungstenite::connect_async(request).await;
        let (stream, _response) = match connected {
            Ok(pair) => pair,
            Err(_) => {
                let _ = event_tx.send(ActorEvent::Closed {
                    generation,
                    code: "local-usage-connect-failed",
                });
                return;
            }
        };
        let _ = event_tx.send(ActorEvent::Open { generation });
        let (mut sink, mut stream) = stream.split();
        let mut write_open = true;
        loop {
            tokio::select! {
                outbound = sink_rx.recv(), if write_open => {
                    match outbound {
                        Some(text) => {
                            if sink.send(tokio_tungstenite::tungstenite::Message::Text(text.into())).await.is_err() {
                                let _ = event_tx.send(ActorEvent::Closed { generation, code: "local-usage-disconnected" });
                                return;
                            }
                        }
                        None => {
                            // JS close: half-close the socket and drain.
                            write_open = false;
                            let _ = sink.close().await;
                        }
                    }
                }
                inbound = stream.next() => {
                    let Some(frame) = inbound else {
                        let _ = event_tx.send(ActorEvent::Closed { generation, code: "local-usage-disconnected" });
                        return;
                    };
                    match frame {
                        Ok(tokio_tungstenite::tungstenite::Message::Text(text)) => {
                            let Ok(message) = serde_json::from_str::<Value>(&text) else { continue; };
                            // Requests (id+method) and approvals are ignored outright.
                            if message.get("id").is_some_and(|id| !id.is_null()) {
                                if message.get("method").is_some() {
                                    continue;
                                }
                                let id = message.get("id").and_then(Value::as_u64);
                                if let Some(id) = id {
                                    let tx = pending.lock().unwrap().remove(&id);
                                    if let Some(tx) = tx {
                                        if message.get("error").is_some_and(|e| !e.is_null()) {
                                            let _ = tx.send(Err(String::from("Codex local usage RPC rejected")));
                                        } else {
                                            let _ = tx.send(Ok(message.get("result").cloned().unwrap_or(Value::Null)));
                                        }
                                    }
                                }
                                continue;
                            }
                            if message.get("method").is_some() {
                                let _ = event_tx.send(ActorEvent::Notification { generation, message });
                            }
                        }
                        Ok(tokio_tungstenite::tungstenite::Message::Close(_)) => {
                            let _ = event_tx.send(ActorEvent::Closed { generation, code: "local-usage-disconnected" });
                            return;
                        }
                        Ok(_) => {}
                        Err(_) => {
                            let _ = event_tx.send(ActorEvent::Closed { generation, code: "local-usage-connect-failed" });
                            return;
                        }
                    }
                }
            }
        }
    });
    sink_handle
}

fn url_host(url: &str) -> String {
    url.trim_start_matches("wss://")
        .trim_start_matches("ws://")
        .split('/')
        .next()
        .unwrap_or("")
        .to_string()
}
