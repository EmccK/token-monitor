//! The SSE stream endpoint `/api/stats/stream`: connection lifecycle, fanout,
//! heartbeat and the backpressure state machine. Mirrors server.js:223-314 and
//! 592-640; frame bytes come from the gate-verified hubprotocol-rs port.
//!
//! Concurrency model: every state mutation happens inside the hub mutex, so
//! each fanout is atomic exactly like Node's single-threaded loop. Frames cross
//! to the sockets through one unbounded channel per client; hyper pulls them
//! out of the response body stream as fast as the connection drains.
//!
//! Backpressure has no direct hyper API, so the Node model is reproduced by
//! semantics rather than by API (HUBSPEC 13.2): `pending_bytes` counts frame
//! bytes written to the channel that hyper has not consumed yet — the
//! `writableLength` analog. Reaching the 16 KiB high-water mark is the
//! `write() === false` analog, and the consumer observing the queue empty is
//! the `drain` analog. Hyper stops polling a response body while its own
//! connection buffer is full, so bytes genuinely pile up in the channel only
//! when the client is slow.

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use crate::hub;
use crate::hub::shell::get_stats;
use crate::hub::timeutil::now_iso;

/// `SSE_BACKLOG_LIMIT_BYTES` in hubProtocol.js.
const SSE_BACKLOG_LIMIT_BYTES: usize = 1024 * 1024;
/// The default stream highWaterMark behind Node's `write() === false`.
const WRITE_HIGH_WATER_MARK_BYTES: usize = 16 * 1024;
const HEARTBEAT_INTERVAL_MS: u64 = 30_000;
/// `createHub`'s default broadcastDelayMs; the standalone binary exposes no
/// flag or env var for it, so it is a constant here.
const BROADCAST_DELAY_MS: u64 = 100;

pub struct SseClient {
    pub id: u64,
    sender: mpsc::UnboundedSender<Bytes>,
    pub freshness_events: bool,
    pub delta_events: bool,
    /// `streamRevision`: JS null until the first successful fanout write.
    pub stream_revision: Option<f64>,
    pub blocked: bool,
    pub backlog_limit: usize,
    pub needs_snapshot: bool,
    /// Bytes queued in the channel that hyper has not pulled yet.
    pub pending_bytes: usize,
}

#[derive(Default)]
pub struct SseState {
    /// Insertion ordered — the fanout iterates in join order like the JS Set.
    pub clients: Vec<SseClient>,
    pub next_client_id: u64,
    pub last_content_key: String,
    /// The delta/freshness baseline object (`lastSseStats`).
    pub last_stats: Option<Value>,
    pub stream_revision: f64,
    /// `Some(generation)` while a debounce timer is live; the generation
    /// distinguishes the current timer from a cleared one's late wakeup.
    pub timer_armed: Option<u64>,
    pub timer_generation: u64,
}

fn position(hub: &hub::Hub, id: u64) -> Option<usize> {
    hub.shell
        .sse
        .clients
        .iter()
        .position(|client| client.id == id)
}

/// `client.cleanup()` — detach the client; the last one out resets the shared
/// baseline and drops any pending debounce broadcast.
pub fn cleanup_client(hub: &mut hub::Hub, id: u64) {
    let Some(pos) = position(hub, id) else {
        return;
    };
    hub.shell.sse.clients.remove(pos);
    if hub.shell.sse.clients.is_empty() {
        hub.shell.sse.last_content_key = String::new();
        hub.shell.sse.last_stats = None;
        hub.shell.sse.timer_armed = None;
    }
}

/// `writeSseFrame`: queue in order inside the backlog budget, coalesce past it.
/// Returns true when the frame was accepted into the connection's queue.
fn write_sse_frame(hub: &mut hub::Hub, id: u64, frame: &[u8]) -> bool {
    if frame.is_empty() {
        return false;
    }
    let Some(pos) = position(hub, id) else {
        return false;
    };
    {
        let client = &mut hub.shell.sse.clients[pos];
        if client.blocked
            && (client.needs_snapshot || client.pending_bytes + frame.len() > client.backlog_limit)
        {
            client.needs_snapshot = true;
            return false;
        }
    }
    let send = {
        let client = &mut hub.shell.sse.clients[pos];
        client.pending_bytes += frame.len();
        client.sender.send(Bytes::copy_from_slice(frame))
    };
    if send.is_err() {
        // A dead receiver is the write() throw: the connection is gone.
        cleanup_client(hub, id);
        return false;
    }
    let client = &mut hub.shell.sse.clients[pos];
    if !client.blocked && client.pending_bytes >= WRITE_HIGH_WATER_MARK_BYTES {
        client.blocked = true;
        client.backlog_limit = client.pending_bytes + SSE_BACKLOG_LIMIT_BYTES;
    }
    true
}

/// `client.onDrain` — the resync frame is a `stats` event (not `snapshot`)
/// built from the shared baseline and the global revision.
fn on_drain(hub: &mut hub::Hub, id: u64) {
    let Some(pos) = position(hub, id) else {
        return;
    };
    hub.shell.sse.clients[pos].blocked = false;
    if !hub.shell.sse.clients[pos].needs_snapshot {
        return;
    }
    hub.shell.sse.clients[pos].needs_snapshot = false;
    hub.shell.sse.clients[pos].stream_revision = None;
    let stats = hub.shell.sse.last_stats.clone().unwrap_or(Value::Null);
    let at = now_iso();
    let delta_events = hub.shell.sse.clients[pos].delta_events;
    let revision = hub.shell.sse.stream_revision;
    let mut data = Map::new();
    data.insert(String::from("type"), Value::String(String::from("stats")));
    data.insert(
        String::from("reason"),
        Value::String(String::from("snapshot")),
    );
    data.insert(String::from("stats"), stats);
    data.insert(String::from("at"), Value::String(at));
    if delta_events {
        data.insert(String::from("revision"), number_value(revision));
    }
    let frame = encode_sse_event("stats", Value::Object(data));
    if write_sse_frame(hub, id, frame.as_bytes())
        && delta_events
        && let Some(pos) = position(hub, id)
    {
        hub.shell.sse.clients[pos].stream_revision = Some(revision);
    }
}

/// The consumer pulled one frame out of the channel: bytes leave the queue,
/// and a fully drained queue behind a blocked client fires the resync.
fn note_frame_consumed(hub: &mut hub::Hub, id: u64, len: usize) {
    let Some(pos) = position(hub, id) else {
        return;
    };
    // Exact by construction: every byte in the channel was counted at write.
    hub.shell.sse.clients[pos].pending_bytes -= len;
    if hub.shell.sse.clients[pos].blocked && hub.shell.sse.clients[pos].pending_bytes == 0 {
        on_drain(hub, id);
    }
}

fn number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        Value::from(number as i64)
    } else {
        Value::from(number)
    }
}

fn encode_sse_event(event: &str, data: Value) -> String {
    hubprotocol_rs::port::encode_sse_event(Value::String(String::from(event)), data)
        .ok()
        .and_then(|value| value.as_str().map(String::from))
        .unwrap_or_default()
}

/// The `{ deltaEvents, freshnessEvents, streamRevision }` wire shape
/// `sseFrameForClient` inspects.
fn client_wire_value(client: &SseClient) -> Value {
    let mut map = Map::new();
    map.insert(
        String::from("deltaEvents"),
        Value::Bool(client.delta_events),
    );
    map.insert(
        String::from("freshnessEvents"),
        Value::Bool(client.freshness_events),
    );
    map.insert(
        String::from("streamRevision"),
        match client.stream_revision {
            Some(revision) => number_value(revision),
            None => Value::Null,
        },
    );
    Value::Object(map)
}

/// `fanoutSseFrames` — insertion order, per-client frame selection, and the
/// delta chain advance on successful writes only.
fn fanout_sse_frames(hub: &mut hub::Hub, frames: &Value) {
    let revision = frames
        .get("revision")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(f64::NAN);
    let ids: Vec<u64> = hub
        .shell
        .sse
        .clients
        .iter()
        .map(|client| client.id)
        .collect();
    for id in ids {
        let Some(pos) = position(hub, id) else {
            continue;
        };
        let frame = hubprotocol_rs::port::sse_frame_for_client(
            frames.clone(),
            client_wire_value(&hub.shell.sse.clients[pos]),
        )
        .ok()
        .and_then(|value| value.as_str().map(String::from))
        .unwrap_or_default();
        let wrote = write_sse_frame(hub, id, frame.as_bytes());
        if wrote
            && let Some(pos) = position(hub, id)
            && hub.shell.sse.clients[pos].delta_events
        {
            hub.shell.sse.clients[pos].stream_revision = Some(revision);
        }
    }
}

/// The shared tail of both broadcast paths: `++streamRevision`, one
/// `prepareSseFanout`, baseline update, distribution.
fn fanout(hub: &mut hub::Hub, reason: &str, stats: Value, at: String, allow_freshness: bool) {
    hub.shell.sse.stream_revision += 1.0;
    let revision = hub.shell.sse.stream_revision;
    let client_kinds: Vec<Value> = hub
        .shell
        .sse
        .clients
        .iter()
        .map(|client| {
            let mut entry = Map::new();
            entry.insert(
                String::from("deltaEvents"),
                Value::Bool(client.delta_events),
            );
            entry.insert(
                String::from("freshnessEvents"),
                Value::Bool(client.freshness_events),
            );
            Value::Object(entry)
        })
        .collect();
    let kinds =
        hubprotocol_rs::port::sse_client_kinds(Value::Array(client_kinds)).unwrap_or(Value::Null);
    let mut options = Map::new();
    options.insert(String::from("reason"), Value::String(String::from(reason)));
    options.insert(String::from("stats"), stats.clone());
    options.insert(String::from("at"), Value::String(at));
    options.insert(
        String::from("lastContentKey"),
        Value::String(hub.shell.sse.last_content_key.clone()),
    );
    options.insert(
        String::from("previousStats"),
        hub.shell.sse.last_stats.clone().unwrap_or(Value::Null),
    );
    options.insert(String::from("revision"), number_value(revision));
    for key in ["hasFreshnessClients", "hasLegacyClients", "hasDeltaClients"] {
        if let Some(value) = kinds.get(key) {
            options.insert(String::from(key), value.clone());
        }
    }
    options.insert(String::from("allowFreshness"), Value::Bool(allow_freshness));
    // Infallible for hub-generated stats: every input key is present and shaped.
    let frames = hubprotocol_rs::port::prepare_sse_fanout(Value::Object(options))
        .expect("prepareSseFanout inputs are well-formed by construction");
    let content_key = frames
        .get("contentKey")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    hub.shell.sse.last_content_key = content_key;
    hub.shell.sse.last_stats = Some(stats);
    fanout_sse_frames(hub, &frames);
}

/// `broadcastStats(reason)` — the immediate path: swallows any pending debounce
/// broadcast and never negotiates freshness, so every client gets full frames.
/// `statsListeners` is always empty in the standalone Rust hub (ADR-001): the
/// listener half of the original's guard and the notify call are unobservable.
pub fn broadcast_stats(hub: &mut hub::Hub, reason: &str) {
    hub.shell.sse.timer_armed = None;
    if hub.shell.sse.clients.is_empty() {
        return;
    }
    let stats = get_stats(hub);
    let at = now_iso();
    fanout(hub, reason, stats, at, false);
}

/// `flushQueuedStatsBroadcast` — the debounce flush, reason hardwired to
/// 'ingest' even for fixed-range publishes, freshness allowed.
fn flush_queued_stats_broadcast(hub: &mut hub::Hub, generation: u64) {
    if hub.shell.sse.timer_armed != Some(generation) {
        // Cleared before it fired — clearTimeout in the original.
        return;
    }
    hub.shell.sse.timer_armed = None;
    if hub.shell.sse.clients.is_empty() {
        return;
    }
    let stats = get_stats(hub);
    let at = now_iso();
    fanout(hub, "ingest", stats, at, true);
}

/// `queueStatsBroadcast` — keeps the first deadline: a burst of ingests
/// coalesces into a single fanout 100ms after its first write.
pub fn queue_stats_broadcast(hub: &mut hub::Hub) {
    if hub.shell.sse.clients.is_empty() || hub.shell.sse.timer_armed.is_some() {
        return;
    }
    hub.shell.sse.timer_generation += 1;
    let generation = hub.shell.sse.timer_generation;
    hub.shell.sse.timer_armed = Some(generation);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(BROADCAST_DELAY_MS)).await;
        hub::with(|hub| flush_queued_stats_broadcast(hub, generation));
    });
}

/// Node joins duplicate header values with ', '; a single value is the rule.
fn header_joined(headers: &HeaderMap, name: &str) -> String {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join(", ")
}

// ---- the connection lifecycle ------------------------------------------------

/// The response body stream: yields channel frames, accounts consumed bytes
/// for the backpressure model, and cleans the client up when hyper drops it
/// (close, error and shutdown all funnel here).
struct SseBodyStream {
    client_id: u64,
    rx: mpsc::UnboundedReceiver<Bytes>,
}

impl futures_core::Stream for SseBodyStream {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(bytes)) => {
                let len = bytes.len();
                hub::with(|hub| note_frame_consumed(hub, self.client_id, len));
                Poll::Ready(Some(Ok(bytes)))
            }
            other => other.map(|opt| opt.map(Ok)),
        }
    }
}

impl Drop for SseBodyStream {
    fn drop(&mut self) {
        hub::with(|hub| cleanup_client(hub, self.client_id));
    }
}

fn spawn_heartbeat(client_id: u64) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(HEARTBEAT_INTERVAL_MS)).await;
            let alive = hub::with(|hub| {
                let Some(pos) = position(hub, client_id) else {
                    return false;
                };
                if !hub.shell.sse.clients[pos].blocked {
                    write_sse_frame(hub, client_id, b": hb\n\n");
                }
                true
            });
            if !alive {
                break;
            }
        }
    });
}

/// `GET /api/stats/stream` — register the client, then answer with the stream.
/// Headers deliberately bypass `send_json`: no CORS fields on this route.
pub fn handle_stream(headers: &HeaderMap) -> Response {
    let stream_header = header_joined(headers, "x-token-monitor-stream");
    let trimmed = jssemantics::js_trim(&stream_header);
    let freshness_events = trimmed == "3" || trimmed == "4";
    let delta_events = trimmed == "4";
    let (rx, client_id) = hub::with(|hub| {
        let stats = get_stats(hub);
        let at = now_iso();
        let (sender, rx) = mpsc::unbounded_channel();
        let id = hub.shell.sse.next_client_id;
        hub.shell.sse.next_client_id += 1;
        let mut stream_revision = None;
        if hub.shell.sse.clients.is_empty() {
            // The first connection establishes the shared baseline: later
            // fanouts compare against what this snapshot already carries.
            let key = hubprotocol_rs::port::hub_stats_content_key(stats.clone())
                .ok()
                .and_then(|value| value.as_str().map(String::from))
                .unwrap_or_default();
            hub.shell.sse.last_content_key = key;
            hub.shell.sse.last_stats = Some(stats.clone());
            if delta_events {
                stream_revision = Some(hub.shell.sse.stream_revision);
            }
        }
        hub.shell.sse.clients.push(SseClient {
            id,
            sender,
            freshness_events,
            delta_events,
            stream_revision,
            blocked: false,
            backlog_limit: 0,
            needs_snapshot: false,
            pending_bytes: 0,
        });
        spawn_heartbeat(id);
        let mut data = Map::new();
        data.insert(String::from("type"), Value::String(String::from("stats")));
        data.insert(
            String::from("reason"),
            Value::String(String::from("snapshot")),
        );
        data.insert(String::from("stats"), stats);
        data.insert(String::from("at"), Value::String(at));
        // Number.isSafeInteger(streamRevision): only the first connection of a
        // baseline seeds it, and only for delta clients.
        if let Some(revision) = stream_revision {
            data.insert(String::from("revision"), number_value(revision));
        }
        let frame = encode_sse_event("snapshot", Value::Object(data));
        write_sse_frame(hub, id, frame.as_bytes());
        (rx, id)
    });
    let stream = SseBodyStream { client_id, rx };
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    let map = response.headers_mut();
    map.insert(
        "content-type",
        HeaderValue::from_static("text/event-stream"),
    );
    map.insert(
        "cache-control",
        HeaderValue::from_static("no-cache, no-transform"),
    );
    map.insert("connection", HeaderValue::from_static("keep-alive"));
    map.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// `stop()` ends every stream so the process can drain and exit: dropping the
/// senders closes each channel, and the body streams end gracefully.
pub fn close_all(hub: &mut hub::Hub) {
    // stop() clears broadcastTimer alongside ending the streams; with the
    // generation guard, disarming here turns a late timer fire into a no-op.
    hub.shell.sse.timer_armed = None;
    let ids: Vec<u64> = hub
        .shell
        .sse
        .clients
        .iter()
        .map(|client| client.id)
        .collect();
    for id in ids {
        cleanup_client(hub, id);
    }
}
