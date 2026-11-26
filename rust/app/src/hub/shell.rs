//! The hub request shell: routing, auth and every endpoint. The SSE stream
//! lives in `sse.rs`; the broadcast triggers of the write paths are wired here.
//! Mirrors `handleRequest` in src/hub/server.js byte for byte.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value};

use crate::hub;
use crate::hub::store::{
    UploadBaselines, fixed_range_request_pages, get, has_current_fixed_range_observation,
    is_object, js_string, number, prop, retire_fixed_range_snapshot, strict_eq, truthy, undefined,
    without_fixed_range_observation,
};
use crate::hub::timeutil::now_iso;

const UPLOAD_HEADER: &str = "x-token-monitor-upload";
const UPLOAD_VERSION: &str = "1";
const FIXED_RANGE_HEADER: &str = "x-token-monitor-fixed-ranges";
const FIXED_RANGE_VERSION: &str = "1";
const MAX_JSON_BODY_BYTES: usize = 2 * 1024 * 1024;
const CURRENCY_CODES: [&str; 14] = [
    "USD", "AUD", "BRL", "CAD", "CHF", "CNY", "EUR", "GBP", "HKD", "INR", "JPY", "KRW", "SGD",
    "TWD",
];
const SHARED_SYNC_KINDS: [&str; 3] = ["modelAliases", "customPricing", "limitAccountPresentation"];

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert(String::from(key), value);
    }
    Value::Object(map)
}

fn spread_into(mut base: Map<String, Value>, extra: &Value) -> Map<String, Value> {
    if let Some(map) = extra.as_object() {
        for (key, value) in map {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

// ---- query strings (WHATWG URLSearchParams subset) ---------------------------

fn form_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hi = (bytes[index + 1] as char).to_digit(16);
                let lo = (bytes[index + 2] as char).to_digit(16);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi * 16 + lo) as u8);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_pairs(query: &str) -> Vec<(String, String)> {
    if query.is_empty() {
        return Vec::new();
    }
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.find('=') {
            Some(eq) => (form_decode(&part[..eq]), form_decode(&part[eq + 1..])),
            None => (form_decode(part), String::new()),
        })
        .collect()
}

fn query_get(query: &str, name: &str) -> Option<String> {
    query_pairs(query)
        .into_iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn query_has(query: &str, name: &str) -> bool {
    query_pairs(query).iter().any(|(key, _)| key == name)
}

/// decodeURIComponent — percent-decoded UTF-8; malformed input yields the
/// URIError message V8 uses.
fn decode_uri_component(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(String::from("URI malformed"));
            }
            let hi = (bytes[index + 1] as char).to_digit(16);
            let lo = (bytes[index + 2] as char).to_digit(16);
            match (hi, lo) {
                (Some(hi), Some(lo)) => {
                    out.push((hi * 16 + lo) as u8);
                    index += 3;
                }
                _ => return Err(String::from("URI malformed")),
            }
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).map_err(|_| String::from("URI malformed"))
}

// ---- body reading ------------------------------------------------------------

pub enum BodyError {
    TooLarge,
    Invalid(String),
}

pub async fn read_json_body(req: &mut Request) -> Result<Value, BodyError> {
    let body = std::mem::replace(req.body_mut(), Body::empty());
    // axum errors the collection once the limit is exceeded; the streaming
    // server only ever fails a body that way, so the error means too large.
    let bytes = match axum::body::to_bytes(body, MAX_JSON_BODY_BYTES + 1).await {
        Ok(bytes) => bytes,
        Err(_) => return Err(BodyError::TooLarge),
    };
    if bytes.len() > MAX_JSON_BODY_BYTES {
        return Err(BodyError::TooLarge);
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.trim().is_empty() {
        return Ok(obj(Vec::new()));
    }
    crate::hub::v8json::parse(&text)
        .map_err(|message| BodyError::Invalid(format!("Invalid JSON body: {message}")))
}

// ---- auth --------------------------------------------------------------------

fn sha256(text: &str) -> [u8; 32] {
    let digest = md5less_sha256(text.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn md5less_sha256(data: &[u8]) -> Vec<u8> {
    // Minimal SHA-256 (FIPS 180-4) — the crate graph intentionally stays empty.
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = Vec::with_capacity(32);
    for word in h {
        out.extend_from_slice(&word.to_be_bytes());
    }
    out
}

fn request_secret(headers: &HeaderMap) -> String {
    let auth = header(headers, "authorization").unwrap_or("");
    if auth.to_lowercase().starts_with("bearer ") {
        return auth[7..].trim().to_string();
    }
    header(headers, "x-token-monitor-secret")
        .unwrap_or("")
        .trim()
        .to_string()
}

fn is_authorized(headers: &HeaderMap, secret: &str) -> bool {
    if secret.is_empty() {
        return true;
    }
    sha256(&request_secret(headers)) == sha256(secret)
}

// ---- the store-backed operations ---------------------------------------------

pub struct Shell {
    pub baselines: UploadBaselines,
    pub fixed_range_uploads: crate::hub::store::FixedRangeUploads,
    pub sse: crate::hub::sse::SseState,
    /// `persistPending`: a debounced write still owes the data file a flush.
    pub persist_pending: bool,
    /// The armed debounce timer's generation, if any (`persistTimer` non-null).
    pub persist_timer_armed: Option<u64>,
    pub persist_timer_generation: u64,
    /// `stopping` gates new debounce timers during shutdown.
    pub stopping: bool,
}

/// `persist()`: write the data file, and only then clear the debounce state —
/// exactly the original's ordering, where a failed write keeps `persistPending`.
pub fn persist(hub: &mut hub::Hub) -> Result<(), String> {
    crate::hub::store::persist_now(&mut hub.store, &hub.config.data_file)?;
    hub.shell.persist_timer_armed = None;
    hub.shell.persist_pending = false;
    Ok(())
}

/// `queuePersist()`: interval zero writes synchronously; otherwise the first
/// deadline wins — continuous uploads must not postpone saving.
pub fn queue_persist(hub: &mut hub::Hub) -> Result<(), String> {
    if hub.config.persist_interval_ms == 0.0 {
        return persist(hub);
    }
    hub.shell.persist_pending = true;
    if hub.shell.stopping {
        return Ok(());
    }
    if hub.shell.persist_timer_armed.is_some() {
        return Ok(());
    }
    hub.shell.persist_timer_generation += 1;
    let generation = hub.shell.persist_timer_generation;
    hub.shell.persist_timer_armed = Some(generation);
    let delay = std::time::Duration::from_secs_f64(hub.config.persist_interval_ms / 1000.0);
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        hub::with(|hub| {
            if hub.shell.persist_timer_armed != Some(generation) {
                return;
            }
            hub.shell.persist_timer_armed = None;
            if let Err(error) = persist(hub) {
                eprintln!("Hub failed to save pending device records: {error}");
            }
        });
    });
    Ok(())
}

fn get_fixed_ranges(hub: &hub::Hub, device_id: &str) -> Option<Value> {
    let snapshot = hub.store.fixed_ranges.get(device_id)?.clone();
    let device = hub.store.devices.get(device_id);
    if !truthy(&prop(&snapshot, "revision")) {
        return None;
    }
    if !has_current_fixed_range_observation(device) {
        return None;
    }
    let device = device?;
    if !strict_eq(&prop(&snapshot, "observedAt"), &prop(device, "updatedAt")) {
        return None;
    }
    let day = get(device, "periodWindows")
        .and_then(|w| get(w, "today"))
        .and_then(|t| get(t, "key"))
        .cloned()
        .unwrap_or_else(undefined);
    let matches = fixedrangesync_rs::port::ranges_match_device_day(Some(vec![
        prop(&snapshot, "ranges"),
        day,
    ]))
    .map(|v| truthy(&v))
    .unwrap_or(false);
    if matches { Some(snapshot) } else { None }
}

fn array_at(value: &Value, index: f64) -> Value {
    if !index.is_finite() || index.fract() != 0.0 || index < 0.0 || index > usize::MAX as f64 {
        return undefined();
    }
    value
        .as_array()
        .and_then(|items| items.get(index as usize))
        .cloned()
        .unwrap_or_else(undefined)
}

/// `publishFixedRanges`: the fixed-ranges write is the one ingest-adjacent
/// write with rollback on a persistence failure.
fn publish_fixed_ranges(
    hub: &mut hub::Hub,
    device_id: &str,
    snapshot: Value,
) -> Result<(), String> {
    let previous = hub.store.fixed_ranges.get(device_id).cloned();
    hub.store
        .fixed_ranges
        .insert(device_id.to_string(), snapshot);
    // queuePersist can only fail here when the interval is zero, so the
    // rollback branch matches the original's reachability exactly.
    if let Err(error) = queue_persist(hub) {
        match previous {
            Some(snapshot) => {
                hub.store
                    .fixed_ranges
                    .insert(device_id.to_string(), snapshot);
            }
            None => {
                hub.store.fixed_ranges.shift_remove(device_id);
            }
        }
        return Err(error);
    }
    crate::hub::sse::queue_stats_broadcast(hub);
    Ok(())
}

/// `acceptFixedRange` in server.js: expand batches, replay every page through
/// the staging machine, then publish only when the final page completes it.
fn accept_fixed_range(
    hub: &mut hub::Hub,
    device_id: &str,
    payload: &Value,
) -> Result<(u16, bool), String> {
    let Some(pages) = fixed_range_request_pages(payload) else {
        return Ok((400, false));
    };
    let generation = pages
        .first()
        .map(|page| prop(page, "sessionTitleSyncGeneration"))
        .unwrap_or_else(undefined);
    let preserve_titles = synccontent_rs::port::accepts_session_titles(
        Value::Bool(hub.server_titles_enabled),
        hub.store
            .sync_title_policies
            .get(device_id)
            .cloned()
            .unwrap_or_else(undefined),
        generation,
    )
    .map(|accepted| truthy(&accepted))
    .unwrap_or(false);
    let previous = hub.store.fixed_ranges.get(device_id).cloned();
    let device = hub.store.devices.get(device_id).cloned();
    let mut result_status = 400;
    let mut result_complete = false;
    let mut completed_snapshot = None;
    for page in &pages {
        let published = previous.as_ref().and_then(|snapshot| {
            if !truthy(snapshot) || !strict_eq(&prop(snapshot, "revision"), &prop(page, "revision"))
            {
                return None;
            }
            let mut expanded = snapshot.as_object().cloned().unwrap_or_default();
            let pages_value = prop(snapshot, "pages");
            let page_count = pages_value.as_array().map(|items| items.len());
            expanded.insert(
                String::from("pageCount"),
                page_count
                    .map(|count| Value::from(count as u64))
                    .unwrap_or_else(undefined),
            );
            let page_number = number(&prop(page, "page"));
            let rows = if page_count == Some(0) && page_number == 0.0 {
                Value::Array(Vec::new())
            } else {
                array_at(&pages_value, page_number)
            };
            expanded.insert(String::from("rows"), rows);
            Some(Value::Object(expanded))
        });
        let published = published.or_else(|| previous.clone());
        let result = hub.shell.fixed_range_uploads.accept(
            device_id,
            page,
            device.as_ref(),
            preserve_titles,
            published.as_ref(),
        );
        if result.status != 200 {
            return Ok((result.status, false));
        }
        result_status = result.status;
        result_complete = result.complete;
        if result.snapshot.is_some() {
            completed_snapshot = result.snapshot;
        }
    }
    if let Some(snapshot) = completed_snapshot {
        publish_fixed_ranges(hub, device_id, snapshot)?;
    }
    Ok((result_status, result_complete))
}

fn valid_page_query(page: &str) -> bool {
    page == "0"
        || (!page.is_empty()
            && !page.starts_with('0')
            && page.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The GET projection. The legacy view is recomputed rather than cached: it is
/// a pure function of the immutable snapshot and device day, so recomputation
/// is indistinguishable from the original WeakMap cache.
fn fixed_ranges_get(hub: &mut hub::Hub, device_id: &str, query: &str) -> (u16, Value) {
    let Some(snapshot) = get_fixed_ranges(hub, device_id) else {
        return (
            404,
            obj(vec![("error", Value::String(String::from("not_found")))]),
        );
    };
    let mut view = snapshot.clone();
    let day = hub
        .store
        .devices
        .get(device_id)
        .and_then(|device| get(device, "periodWindows"))
        .and_then(|windows| get(windows, "today"))
        .and_then(|today| get(today, "key"))
        .cloned()
        .unwrap_or_else(undefined);
    let daily = query_get(query, "daily").is_some_and(|value| value == "1");
    let has_daily_day = match (&prop(&snapshot, "ranges"), &day) {
        (Value::Object(ranges), Value::String(key)) => ranges.contains_key(key),
        _ => false,
    };
    if !daily && has_daily_day {
        match fixedrangesync_rs::port::legacy_fixed_range_view(Some(vec![
            prop(&snapshot, "ranges"),
            prop(&snapshot, "pages"),
            day.clone(),
        ])) {
            Ok(Value::Object(legacy)) => {
                if let Value::Object(view_map) = &mut view {
                    if let Some(ranges) = legacy.get("ranges") {
                        view_map.insert(String::from("ranges"), ranges.clone());
                    }
                    if let Some(pages) = legacy.get("pages") {
                        view_map.insert(String::from("pages"), pages.clone());
                    }
                }
            }
            Ok(_) => {}
            Err(message) => {
                return (
                    500,
                    obj(vec![
                        ("error", Value::String(String::from("internal_error"))),
                        ("message", Value::String(message)),
                    ]),
                );
            }
        }
    }
    if !query_has(query, "page") {
        if let Value::Object(map) = &mut view {
            map.shift_remove("pages");
            map.shift_remove("retiredRevisions");
        }
        return (200, view);
    }
    let revision_matches = match (query_get(query, "revision"), &prop(&snapshot, "revision")) {
        (Some(revision), Value::String(published)) => revision == *published,
        _ => false,
    };
    if !revision_matches {
        return (
            409,
            obj(vec![(
                "error",
                Value::String(String::from("fixed_range_revision_mismatch")),
            )]),
        );
    }
    let page = query_get(query, "page").unwrap_or_default();
    let rows = if valid_page_query(&page) {
        page.parse::<f64>()
            .map(|index| array_at(&prop(&view, "pages"), index))
            .unwrap_or_else(|_| Value::Null)
    } else {
        Value::Null
    };
    if truthy(&rows) {
        (200, obj(vec![("rows", rows)]))
    } else {
        (
            404,
            obj(vec![("error", Value::String(String::from("not_found")))]),
        )
    }
}

fn device_values(hub: &hub::Hub) -> Value {
    Value::Array(hub.store.devices.values().cloned().collect())
}

fn variadic2(
    f: fn(Option<Vec<Value>>) -> Result<Value, String>,
    a: Value,
    b: Value,
) -> Result<Value, String> {
    f(Some(vec![a, b]))
}

pub fn get_stats(hub: &mut hub::Hub) -> Value {
    let devices = device_values(hub);
    let stale = Value::from(hub.config.stale_after_ms);
    let mut stats = match variadic2(usage_rs::port::aggregate_devices, devices.clone(), stale) {
        Ok(value) => value,
        Err(_) => return Value::Null,
    };
    let history = match usage_rs::port::aggregate_history(Some(vec![devices.clone()])) {
        Ok(value) => value,
        Err(_) => Value::Null,
    };
    if let Value::Object(map) = &mut stats {
        map.insert(
            String::from("staleAfterMs"),
            Value::from(hub.config.stale_after_ms),
        );
        let preview =
            history_rs::port::history_preview(history.clone(), undefined()).unwrap_or(Value::Null);
        map.insert(String::from("historyPreview"), preview);
        let revision = history_rs::port::history_revision(history.clone()).unwrap_or(Value::Null);
        map.insert(String::from("historyRevision"), revision);
        let device_revision =
            history_rs::port::device_history_revision(devices).unwrap_or(Value::Null);
        map.insert(String::from("deviceHistoryRevision"), device_revision);
        let mut fixed = Map::new();
        let ids: Vec<String> = hub.store.fixed_ranges.keys().cloned().collect();
        for id in ids {
            if let Some(snapshot) = get_fixed_ranges(hub, &id) {
                fixed.insert(id, prop(&snapshot, "revision"));
            }
        }
        map.insert(String::from("fixedRangeRevisions"), Value::Object(fixed));
        let updated = prop(&hub.store.subscriptions, "updatedAt");
        map.insert(
            String::from("subscriptionsUpdatedAt"),
            if truthy(&updated) {
                updated
            } else {
                Value::String(String::new())
            },
        );
        let mut revisions = Map::new();
        for kind in SHARED_SYNC_KINDS {
            let doc = get_sync_settings(hub, kind);
            revisions.insert(String::from(kind), prop(&doc, "revision"));
        }
        map.insert(
            String::from("syncSettingsRevisions"),
            Value::Object(revisions),
        );
    }
    stats
}

fn get_sync_settings(hub: &hub::Hub, kind: &str) -> Value {
    hub.store
        .sync_settings
        .get(kind)
        .cloned()
        .unwrap_or_else(|| {
            synccontent_rs::port::empty_shared_sync_document().unwrap_or(Value::Null)
        })
}

pub enum IngestError {
    DeviceIdRequired,
    BadRequest(String),
}

/// `ingestRecord(payload, {historyOnly})` — the merge, persist and broadcast.
pub fn ingest_record(
    hub: &mut hub::Hub,
    payload: &Value,
    history_only: bool,
) -> Result<Value, IngestError> {
    let device_id_value = {
        let first = prop(payload, "deviceId");
        if truthy(&first) {
            first
        } else {
            prop(payload, "id")
        }
    };
    if !truthy(payload) || !truthy(&device_id_value) {
        return Err(IngestError::DeviceIdRequired);
    }
    let device_id = js_string(&device_id_value);
    if !history_only {
        hub.shell.baselines.forget(&device_id);
    }
    let previous = hub.store.devices.get(&device_id).cloned();
    let removed = fixedrangesync_rs::port::removed_paged_clients(Some(vec![
        previous.clone().unwrap_or_else(undefined),
        payload.clone(),
    ]))
    .unwrap_or(Value::Array(Vec::new()));
    let removed_len = removed.as_array().map(|a| a.len()).unwrap_or(0);
    let published = if removed_len > 0 {
        get_fixed_ranges(hub, &device_id)
    } else {
        None
    };
    let previous_with_sessions = if let Some(published) = &published {
        fixedrangesync_rs::port::restore_paged_client_sessions(Some(vec![
            previous.clone().unwrap_or_else(undefined),
            prop(published, "ranges"),
            prop(published, "pages"),
            removed.clone(),
        ]))
        .unwrap_or_else(|_| previous.clone().unwrap_or_else(undefined))
    } else {
        previous.clone().unwrap_or_else(undefined)
    };
    let record = if history_only {
        usage_rs::port::restore_device_history(Some(vec![
            previous.clone().unwrap_or_else(undefined),
            payload.clone(),
        ]))
        .map_err(IngestError::BadRequest)?
    } else {
        // { ...payload, receivedAt: now }
        let mut spread = Map::new();
        for (key, value) in jssemantics::spread_entries(payload) {
            spread.insert(key, value);
        }
        spread.insert(String::from("receivedAt"), Value::String(now_iso()));
        let accepts = synccontent_rs::port::accepts_session_titles(
            Value::Bool(hub.server_titles_enabled),
            hub.store
                .sync_title_policies
                .get(&device_id)
                .cloned()
                .unwrap_or_else(undefined),
            prop(payload, "sessionTitleSyncGeneration"),
        )
        .unwrap_or(Value::Bool(false));
        usage_rs::port::merge_sync_device_record(Some(vec![
            previous_with_sessions,
            Value::Object(spread),
            serde_json::json!({ "preserveSessionTitles": truthy(&accepts) }),
        ]))
        .map_err(IngestError::BadRequest)?
    };
    let mut record = record;
    crate::hub::store::remember_fixed_range_observation(&mut record, previous.as_ref());
    let projects_changed = !strict_eq(
        &prop_opt(previous.as_ref(), "projectsEnabled"),
        &Value::Bool(false),
    ) != !strict_eq(&prop(&record, "projectsEnabled"), &Value::Bool(false));
    let day_before = {
        let windows = prop_opt(previous.as_ref(), "periodWindows");
        prop(&prop(&windows, "today"), "key")
    };
    let day_after = get(&record, "periodWindows")
        .and_then(|w| get(w, "today"))
        .and_then(|t| get(t, "key"))
        .cloned()
        .unwrap_or_else(undefined);
    let day_changed = !strict_eq(&day_before, &day_after);
    let updated_changed = !strict_eq(
        &prop_opt(previous.as_ref(), "updatedAt"),
        &prop(&record, "updatedAt"),
    );
    if updated_changed || day_changed || projects_changed {
        hub.shell.fixed_range_uploads.discard(&device_id);
    }
    if projects_changed
        && let Some(snapshot) = hub.store.fixed_ranges.get(&device_id).cloned()
        && truthy(&prop(&snapshot, "revision"))
    {
        hub.store
            .fixed_ranges
            .insert(device_id.clone(), retire_fixed_range_snapshot(&snapshot));
    }
    let record_key = js_string(&prop(&record, "deviceId"));
    hub.store.devices.insert(record_key, record.clone());
    // ingest is one of the two queuePersist callers; a synchronous persist
    // failure surfaces to the caller without rolling the record back.
    queue_persist(hub).map_err(IngestError::BadRequest)?;
    // server.js calls `notifyStatsListeners('ingest')` here when host-mode
    // listeners exist; the set is always empty in the standalone hub (ADR-001).
    crate::hub::sse::queue_stats_broadcast(hub);
    Ok(without_fixed_range_observation(&record))
}

fn prop_opt(value: Option<&Value>, key: &str) -> Value {
    value.map(|v| prop(v, key)).unwrap_or_else(undefined)
}

// ---- the request entry point --------------------------------------------------

pub async fn handle(mut req: Request) -> Response {
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let req_headers = req.headers().clone();

    // Existing sockets can finish their headers after the stop has begun. In
    // particular, do not admit a new SSE stream after ending the old streams.
    if hub::with(|hub| hub.shell.stopping) {
        return hub::send_json(
            StatusCode::SERVICE_UNAVAILABLE,
            &obj(vec![("error", Value::String(String::from("hub_stopping")))]),
            &req_headers,
            &[("connection", "close")],
        );
    }

    if method == "OPTIONS" {
        return hub::send_text(StatusCode::NO_CONTENT, "");
    }

    // /api/health — unauthenticated, every method.
    if path == "/api/health" {
        let body = hub::with(|hub| {
            let build = hubbuildidentity_rs::port::current_hub_build(Value::String(String::from(
                "node-hub",
            )))
            .unwrap_or(Value::Null);
            let version = if truthy(&hub.store.version) {
                hub.store.version.clone()
            } else {
                Value::from(1)
            };
            let mut out = Map::new();
            out.insert(String::from("ok"), Value::Bool(true));
            out.insert(String::from("role"), Value::String(String::from("hub")));
            out.insert(
                String::from("runtime"),
                Value::String(String::from("node-hub")),
            );
            if let Some(deployment) = &hub.config.deployment {
                out.insert(
                    String::from("deployment"),
                    Value::String(deployment.clone()),
                );
            }
            out.insert(String::from("version"), version);
            out.insert(String::from("hubBuild"), build);
            out.insert(
                String::from("deviceCount"),
                Value::from(hub.store.devices.len() as u64),
            );
            out.insert(
                String::from("secretRequired"),
                Value::Bool(!hub.config.secret.is_empty()),
            );
            out.insert(String::from("now"), Value::String(now_iso()));
            Value::Object(out)
        });
        return hub::send_json(StatusCode::OK, &body, &req_headers, &[]);
    }

    let authorized = hub::with(|hub| is_authorized(&req_headers, &hub.config.secret));
    if !authorized {
        return hub::send_json(
            StatusCode::UNAUTHORIZED,
            &obj(vec![("error", Value::String(String::from("unauthorized")))]),
            &req_headers,
            &[],
        );
    }

    if path == "/api/fixed-ranges" {
        let device_id = query_get(&query, "deviceId").unwrap_or_default();
        if device_id.is_empty() {
            return hub::send_json(
                StatusCode::BAD_REQUEST,
                &obj(vec![(
                    "error",
                    Value::String(String::from("deviceId_required")),
                )]),
                &req_headers,
                &[],
            );
        }
        if method == "PUT" {
            return handle_fixed_range_put(&mut req, &req_headers, &device_id).await;
        }
        if method == "GET" {
            let (status, body) = hub::with(|hub| fixed_ranges_get(hub, &device_id, &query));
            return hub::send_json(
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                &body,
                &req_headers,
                &[],
            );
        }
        // Other methods with a deviceId fall through to the shared 404, exactly
        // like the pathname block in server.js.
    }

    if method == "GET" && path == "/api/stats/stream" {
        return crate::hub::sse::handle_stream(&req_headers);
    }

    if method == "GET" && path == "/api/sync/content" {
        let body = hub::with(|hub| {
            synccontent_rs::port::sync_content_capability(Value::Bool(hub.server_titles_enabled))
                .unwrap_or(Value::Null)
        });
        return hub::send_json(StatusCode::OK, &body, &req_headers, &[]);
    }

    let settings_kind = path
        .strip_prefix("/api/sync/settings/")
        .filter(|rest| SHARED_SYNC_KINDS.contains(rest));
    let titles_device = path
        .strip_prefix("/api/sync/titles/")
        .filter(|rest| !rest.is_empty() && !rest.contains('/'));

    if let (Some(kind), "GET") = (settings_kind, method.as_str()) {
        let body = hub::with(|hub| {
            let mut out = Map::new();
            out.insert(String::from("ok"), Value::Bool(true));
            spread_into(out, &get_sync_settings(hub, kind))
        });
        let body = Value::Object(body);
        return hub::send_json(StatusCode::OK, &body, &req_headers, &[]);
    }

    if method == "PUT" && (settings_kind.is_some() || titles_device.is_some()) {
        return handle_sync_write(&mut req, &req_headers, settings_kind, titles_device).await;
    }

    if method == "GET" && path == "/api/stats" {
        let body = hub::with(get_stats);
        return hub::send_json(StatusCode::OK, &body, &req_headers, &[]);
    }
    if method == "GET" && path == "/api/devices" {
        let body = hub::with(|hub| {
            let devices: Vec<Value> = hub
                .store
                .devices
                .values()
                .map(without_fixed_range_observation)
                .collect();
            obj(vec![("devices", Value::Array(devices))])
        });
        return hub::send_json(StatusCode::OK, &body, &req_headers, &[]);
    }
    if method == "GET" && path == "/api/history" {
        let body = hub::with(|hub| {
            usage_rs::port::aggregate_history(Some(vec![device_values(hub)])).unwrap_or(Value::Null)
        });
        return hub::send_json(StatusCode::OK, &body, &req_headers, &[]);
    }

    if method == "POST"
        && matches!(
            path.as_str(),
            "/api/ingest" | "/api/ingest/delta" | "/api/ingest/compact"
        )
    {
        return handle_ingest(&mut req, &req_headers, &path).await;
    }

    if method == "GET" && path == "/api/subscriptions" {
        let body = hub::with(|hub| {
            let mut out = Map::new();
            out.insert(String::from("ok"), Value::Bool(true));
            Value::Object(spread_into(out, &hub.store.subscriptions))
        });
        return hub::send_json(StatusCode::OK, &body, &req_headers, &[]);
    }

    if method == "PUT" && path == "/api/subscriptions" {
        return handle_subscriptions_write(&mut req, &req_headers).await;
    }

    if method == "DELETE" && path.starts_with("/api/devices/") {
        let encoded = &path["/api/devices/".len()..];
        // decodeURIComponent and deleteDevice both throw bare in the original;
        // the server-level catch answers 500 internal_error with the message.
        let internal_error = |message: String| {
            hub::send_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                &obj(vec![
                    ("error", Value::String(String::from("internal_error"))),
                    ("message", Value::String(message)),
                ]),
                &req_headers,
                &[],
            )
        };
        let device_id = match decode_uri_component(encoded) {
            Ok(id) => id,
            Err(message) => return internal_error(message),
        };
        let outcome = hub::with(|hub| {
            hub.shell.baselines.forget(&device_id);
            delete_device(hub, &device_id)
        });
        if let Err(message) = outcome {
            return internal_error(message);
        }
        let body = obj(vec![
            ("ok", Value::Bool(true)),
            ("deviceId", Value::String(device_id)),
        ]);
        return hub::send_json(StatusCode::OK, &body, &req_headers, &[]);
    }

    hub::send_json(
        StatusCode::NOT_FOUND,
        &obj(vec![("error", Value::String(String::from("not_found")))]),
        &req_headers,
        &[],
    )
}

async fn handle_fixed_range_put(
    req: &mut Request,
    req_headers: &HeaderMap,
    device_id: &str,
) -> Response {
    let payload = match read_json_body(req).await {
        Ok(value) => value,
        Err(BodyError::TooLarge) => {
            return hub::send_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                &obj(vec![(
                    "error",
                    Value::String(String::from("payload_too_large")),
                )]),
                req_headers,
                &[],
            );
        }
        Err(BodyError::Invalid(_)) => {
            return hub::send_json(
                StatusCode::BAD_REQUEST,
                &obj(vec![(
                    "error",
                    Value::String(String::from("bad_fixed_range_page")),
                )]),
                req_headers,
                &[],
            );
        }
    };
    let outcome = hub::with(|hub| accept_fixed_range(hub, device_id, &payload));
    match outcome {
        Ok((200, complete)) => hub::send_json(
            StatusCode::OK,
            &obj(vec![("complete", Value::Bool(complete))]),
            req_headers,
            &[],
        ),
        Ok((status, _)) => {
            let error = if status == 409 {
                "fixed_range_revision_mismatch"
            } else {
                "bad_fixed_range_page"
            };
            hub::send_json(
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
                &obj(vec![("error", Value::String(String::from(error)))]),
                req_headers,
                &[],
            )
        }
        Err(_) => hub::send_json(
            StatusCode::BAD_REQUEST,
            &obj(vec![(
                "error",
                Value::String(String::from("bad_fixed_range_page")),
            )]),
            req_headers,
            &[],
        ),
    }
}

fn delete_device(hub: &mut hub::Hub, device_id: &str) -> Result<(), String> {
    let previous_policy = hub.store.sync_title_policies.get(device_id).cloned();
    let previous_device = hub.store.devices.get(device_id).cloned();
    let previous_ranges = hub.store.fixed_ranges.get(device_id).cloned();
    let previous_saved_at = hub.store.saved_at.clone();
    let tombstone = synccontent_rs::port::next_title_policy(
        previous_policy.clone().unwrap_or_else(undefined),
        Value::Bool(false),
    )
    .unwrap_or(Value::Null);
    hub.store
        .sync_title_policies
        .insert(device_id.to_string(), tombstone);
    hub.store.devices.shift_remove(device_id);
    hub.store.fixed_ranges.shift_remove(device_id);
    if let Err(error) = persist(hub) {
        match previous_policy {
            Some(policy) => {
                hub.store
                    .sync_title_policies
                    .insert(device_id.to_string(), policy);
            }
            None => {
                hub.store.sync_title_policies.shift_remove(device_id);
            }
        }
        if let Some(device) = previous_device {
            hub.store.devices.insert(device_id.to_string(), device);
        }
        if let Some(ranges) = previous_ranges {
            hub.store.fixed_ranges.insert(device_id.to_string(), ranges);
        }
        hub.store.saved_at = previous_saved_at;
        // The original rethrows after the rollback; the route's catch-all
        // turns it into a 500 internal_error.
        return Err(error);
    }
    hub.shell.fixed_range_uploads.discard(device_id);
    crate::hub::sse::broadcast_stats(hub, "delete");
    Ok(())
}

// ---- sync settings / titles ---------------------------------------------------

async fn handle_sync_write(
    req: &mut Request,
    req_headers: &HeaderMap,
    settings_kind: Option<&str>,
    titles_device: Option<&str>,
) -> Response {
    let payload = match read_json_body(req).await {
        Ok(value) => value,
        Err(BodyError::TooLarge) => {
            return hub::send_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                &obj(vec![(
                    "error",
                    Value::String(String::from("payload_too_large")),
                )]),
                req_headers,
                &[("connection", "close")],
            );
        }
        Err(BodyError::Invalid(message)) => {
            return hub::send_json(
                StatusCode::BAD_REQUEST,
                &obj(vec![
                    ("error", Value::String(String::from("bad_request"))),
                    ("message", Value::String(message)),
                ]),
                req_headers,
                &[],
            );
        }
    };

    if let Some(kind) = settings_kind {
        let outcome = hub::with(|hub| set_sync_settings(hub, kind, &payload));
        return match outcome {
            Ok(doc) => {
                let mut out = Map::new();
                out.insert(String::from("ok"), Value::Bool(true));
                let body = Value::Object(spread_into(out, &doc));
                hub::send_json(StatusCode::OK, &body, req_headers, &[])
            }
            Err(SyncWriteError::Stale(current)) => {
                let mut out = Map::new();
                out.insert(
                    String::from("error"),
                    Value::String(String::from("stale_write")),
                );
                let body = Value::Object(spread_into(out, &current));
                hub::send_json(StatusCode::CONFLICT, &body, req_headers, &[])
            }
            Err(SyncWriteError::BadRequest(message)) => hub::send_json(
                StatusCode::BAD_REQUEST,
                &obj(vec![
                    ("error", Value::String(String::from("bad_request"))),
                    ("message", Value::String(message)),
                ]),
                req_headers,
                &[],
            ),
            Err(SyncWriteError::Forbidden(message)) => hub::send_json(
                StatusCode::FORBIDDEN,
                &obj(vec![
                    ("error", Value::String(String::from("forbidden"))),
                    ("message", Value::String(message)),
                ]),
                req_headers,
                &[],
            ),
        };
    }

    // titles write
    let valid_shape = match &payload {
        Value::Object(map) => {
            map.keys().all(|key| key == "enabled")
                && matches!(map.get("enabled"), Some(Value::Bool(_)))
        }
        _ => false,
    };
    if !valid_shape {
        return hub::send_json(
            StatusCode::BAD_REQUEST,
            &obj(vec![
                ("error", Value::String(String::from("bad_request"))),
                (
                    "message",
                    Value::String(String::from("enabled must be a boolean")),
                ),
            ]),
            req_headers,
            &[],
        );
    }
    let enabled = matches!(
        payload.as_object().and_then(|m| m.get("enabled")),
        Some(Value::Bool(true))
    );
    let device_id = match titles_device {
        Some(encoded) => match decode_uri_component(encoded) {
            Ok(decoded) => decoded,
            Err(message) => {
                return hub::send_json(
                    StatusCode::BAD_REQUEST,
                    &obj(vec![
                        ("error", Value::String(String::from("bad_request"))),
                        ("message", Value::String(message)),
                    ]),
                    req_headers,
                    &[],
                );
            }
        },
        None => unreachable!(),
    };
    let outcome = hub::with(|hub| set_sync_title_policy(hub, &device_id, enabled));
    match outcome {
        Ok(policy) => {
            let mut out = Map::new();
            out.insert(String::from("ok"), Value::Bool(true));
            let body = Value::Object(spread_into(out, &policy));
            hub::send_json(StatusCode::OK, &body, req_headers, &[])
        }
        Err(SyncWriteError::Forbidden(message)) => hub::send_json(
            StatusCode::FORBIDDEN,
            &obj(vec![
                ("error", Value::String(String::from("forbidden"))),
                ("message", Value::String(message)),
            ]),
            req_headers,
            &[],
        ),
        Err(SyncWriteError::Stale(current)) => {
            let mut out = Map::new();
            out.insert(
                String::from("error"),
                Value::String(String::from("stale_write")),
            );
            let body = Value::Object(spread_into(out, &current));
            hub::send_json(StatusCode::CONFLICT, &body, req_headers, &[])
        }
        Err(SyncWriteError::BadRequest(message)) => hub::send_json(
            StatusCode::BAD_REQUEST,
            &obj(vec![
                ("error", Value::String(String::from("bad_request"))),
                ("message", Value::String(message)),
            ]),
            req_headers,
            &[],
        ),
    }
}

pub enum SyncWriteError {
    Stale(Value),
    BadRequest(String),
    Forbidden(String),
}

fn set_sync_settings(
    hub: &mut hub::Hub,
    kind: &str,
    payload: &Value,
) -> Result<Value, SyncWriteError> {
    let stored = get_sync_settings(hub, kind);
    let next = match synccontent_rs::port::next_shared_sync_document(
        Value::String(String::from(kind)),
        stored.clone(),
        payload.clone(),
    ) {
        Ok(value) => value,
        Err(message) if message == "stale_write" => return Err(SyncWriteError::Stale(stored)),
        Err(message) => return Err(SyncWriteError::BadRequest(message)),
    };
    let previous = hub.store.sync_settings.get(kind).cloned();
    let previous_saved_at = hub.store.saved_at.clone();
    hub.store
        .sync_settings
        .insert(kind.to_string(), next.clone());
    // The original rethrows the persist failure itself after rolling back;
    // the route answers 400 bad_request with that error's message.
    if let Err(error) = persist(hub) {
        match previous {
            Some(doc) => {
                hub.store.sync_settings.insert(kind.to_string(), doc);
            }
            None => {
                hub.store.sync_settings.shift_remove(kind);
            }
        }
        hub.store.saved_at = previous_saved_at;
        return Err(SyncWriteError::BadRequest(error));
    }
    crate::hub::sse::broadcast_stats(hub, "sync-settings");
    Ok(next)
}

fn set_sync_title_policy(
    hub: &mut hub::Hub,
    device_id: &str,
    enabled: bool,
) -> Result<Value, SyncWriteError> {
    if enabled && !hub.server_titles_enabled {
        return Err(SyncWriteError::Forbidden(String::from(
            "session title sync is disabled on the server",
        )));
    }
    let previous = hub.store.sync_title_policies.get(device_id).cloned();
    let next = synccontent_rs::port::next_title_policy(
        previous.clone().unwrap_or_else(undefined),
        Value::Bool(enabled),
    )
    .map_err(SyncWriteError::BadRequest)?;
    let normalized_enabled = {
        let normalized = synccontent_rs::port::normalize_title_policy(
            previous.clone().unwrap_or_else(undefined),
        )
        .unwrap_or(Value::Null);
        truthy(&prop(&normalized, "enabled"))
    };
    if enabled && normalized_enabled {
        return Ok(next);
    }
    hub.shell.baselines.forget(device_id);
    let previous_device = hub.store.devices.get(device_id).cloned();
    let previous_ranges = hub.store.fixed_ranges.get(device_id).cloned();
    let previous_saved_at = hub.store.saved_at.clone();
    hub.store
        .sync_title_policies
        .insert(device_id.to_string(), next.clone());
    if !enabled {
        if let Some(device) = &previous_device
            && let Ok(stripped) = usage_rs::port::strip_session_text_from_device_record(Some(vec![
                device.clone(),
                serde_json::json!({}),
            ]))
        {
            hub.store.devices.insert(device_id.to_string(), stripped);
        }
        if truthy(&prop_opt(previous_ranges.as_ref(), "titleGeneration")) {
            let ranges = previous_ranges.clone().unwrap();
            let day = previous_device
                .as_ref()
                .and_then(|d| get(d, "periodWindows"))
                .and_then(|w| get(w, "today"))
                .and_then(|t| get(t, "key"))
                .cloned()
                .unwrap_or_else(undefined);
            let redacted = fixedrangesync_rs::port::redact_daily_range_snapshot(Some(vec![
                ranges.clone(),
                day,
            ]))
            .unwrap_or(Value::Null);
            let replacement = if is_object(&redacted) && !matches!(redacted, Value::Null) {
                redacted
            } else {
                retire_fixed_range_snapshot(&ranges)
            };
            hub.store
                .fixed_ranges
                .insert(device_id.to_string(), replacement);
        }
    }
    if let Err(error) = persist(hub) {
        match &previous {
            Some(policy) => {
                hub.store
                    .sync_title_policies
                    .insert(device_id.to_string(), policy.clone());
            }
            None => {
                hub.store.sync_title_policies.shift_remove(device_id);
            }
        }
        if let Some(device) = previous_device {
            hub.store.devices.insert(device_id.to_string(), device);
        }
        if let Some(ranges) = previous_ranges {
            hub.store.fixed_ranges.insert(device_id.to_string(), ranges);
        }
        hub.store.saved_at = previous_saved_at;
        return Err(SyncWriteError::BadRequest(error));
    }
    hub.shell.fixed_range_uploads.discard(device_id);
    crate::hub::sse::broadcast_stats(hub, "sync-titles");
    Ok(next)
}

// ---- subscriptions --------------------------------------------------------------

async fn handle_subscriptions_write(req: &mut Request, req_headers: &HeaderMap) -> Response {
    let payload = match read_json_body(req).await {
        Ok(value) => value,
        Err(BodyError::TooLarge) => {
            return hub::send_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                &obj(vec![
                    ("error", Value::String(String::from("payload_too_large"))),
                    (
                        "message",
                        Value::String(String::from("Request body too large")),
                    ),
                ]),
                req_headers,
                &[("connection", "close")],
            );
        }
        Err(BodyError::Invalid(message)) => {
            return hub::send_json(
                StatusCode::BAD_REQUEST,
                &obj(vec![
                    ("error", Value::String(String::from("bad_request"))),
                    ("message", Value::String(message)),
                ]),
                req_headers,
                &[],
            );
        }
    };
    enum SubsError {
        Stale(Value),
        Bad(String),
    }
    let outcome = hub::with(|hub| -> Result<Value, SubsError> {
        let subscriptions = prop(&payload, "subscriptions");
        if !matches!(subscriptions, Value::Array(_)) {
            return Err(SubsError::Bad(String::from(
                "subscriptions must be an array",
            )));
        }
        let base_updated_at = prop(&payload, "baseUpdatedAt");
        let stale = subscriptiondisplay_rs::port::is_stale_subscription_write(
            hub.store.subscriptions.clone(),
            base_updated_at,
        )
        .map(|v| truthy(&v))
        .unwrap_or(false);
        if stale {
            return Err(SubsError::Stale(hub.store.subscriptions.clone()));
        }
        let unsupported = subscriptions.as_array().and_then(|list| {
            list.iter().find(|entry| {
                let currency = prop(entry, "currency");
                truthy(&currency)
                    && !CURRENCY_CODES
                        .contains(&js_string(&currency).trim().to_uppercase().as_str())
            })
        });
        if let Some(entry) = unsupported {
            let currency = js_string(&prop(entry, "currency"));
            return Err(SubsError::Bad(format!(
                "unsupported currency: {}",
                currency.trim().to_uppercase()
            )));
        }
        let previous_updated = prop(&hub.store.subscriptions, "updatedAt");
        let next = subscriptiondisplay_rs::port::subscription_document(
            subscriptions,
            serde_json::json!({ "previousUpdatedAt": previous_updated }),
        )
        .map_err(SubsError::Bad)?;
        let previous = hub.store.subscriptions.clone();
        let previous_saved_at = hub.store.saved_at.clone();
        hub.store.subscriptions = next.clone();
        // The original rethrows the persist failure itself after rolling
        // back; the route answers 400 bad_request with that error's message.
        if let Err(error) = persist(hub) {
            hub.store.subscriptions = previous;
            hub.store.saved_at = previous_saved_at;
            return Err(SubsError::Bad(error));
        }
        crate::hub::sse::broadcast_stats(hub, "subscriptions");
        Ok(next)
    });
    match outcome {
        Ok(doc) => {
            let mut out = Map::new();
            out.insert(String::from("ok"), Value::Bool(true));
            let body = Value::Object(spread_into(out, &doc));
            hub::send_json(StatusCode::OK, &body, req_headers, &[])
        }
        Err(SubsError::Stale(current)) => {
            let mut out = Map::new();
            out.insert(
                String::from("error"),
                Value::String(String::from("stale_write")),
            );
            let body = Value::Object(spread_into(out, &current));
            hub::send_json(StatusCode::CONFLICT, &body, req_headers, &[])
        }
        Err(SubsError::Bad(message)) => hub::send_json(
            StatusCode::BAD_REQUEST,
            &obj(vec![
                ("error", Value::String(String::from("bad_request"))),
                ("message", Value::String(message)),
            ]),
            req_headers,
            &[],
        ),
    }
}

// ---- ingest ---------------------------------------------------------------------

async fn handle_ingest(req: &mut Request, req_headers: &HeaderMap, path: &str) -> Response {
    let compact = path == "/api/ingest/compact";
    let delta = compact || path == "/api/ingest/delta";
    let upload_header_present = header(req_headers, UPLOAD_HEADER) == Some(UPLOAD_VERSION);
    let fixed_range_header = header(req_headers, FIXED_RANGE_HEADER) == Some(FIXED_RANGE_VERSION);
    let minimal = header(req_headers, "x-token-monitor-response")
        .map(|v| v.trim().to_lowercase() == "minimal")
        .unwrap_or(false);

    let incoming = match read_json_body(req).await {
        Ok(value) => value,
        Err(BodyError::TooLarge) => {
            return hub::send_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                &obj(vec![
                    ("error", Value::String(String::from("payload_too_large"))),
                    (
                        "message",
                        Value::String(String::from("Request body too large")),
                    ),
                ]),
                req_headers,
                &[("connection", "close")],
            );
        }
        Err(BodyError::Invalid(message)) => {
            return hub::send_json(
                StatusCode::BAD_REQUEST,
                &obj(vec![
                    ("error", Value::String(String::from("bad_request"))),
                    ("message", Value::String(message)),
                ]),
                req_headers,
                &[],
            );
        }
    };

    enum IngestFailure {
        Status(u16, String),
        DeviceIdRequired,
        BadRequest(String),
    }

    let result = hub::with(|hub| -> Result<(Value, Value), IngestFailure> {
        let payload = if delta {
            match hub.shell.baselines.prepare(&incoming) {
                Ok(value) => value,
                Err((status, code)) => {
                    return Err(IngestFailure::Status(status, String::from(code)));
                }
            }
        } else {
            incoming.clone()
        };
        if compact {
            let device_key = match &prop(&payload, "deviceId") {
                Value::String(s) => Some(s.clone()),
                _ => None,
            };
            let published = device_key
                .as_deref()
                .and_then(|id| get_fixed_ranges(hub, id));
            let day = get(&payload, "periodWindows")
                .and_then(|w| get(w, "today"))
                .and_then(|t| get(t, "key"))
                .cloned()
                .unwrap_or_else(undefined);
            let valid = match &published {
                Some(p) => {
                    strict_eq(&prop(p, "observedAt"), &prop(&payload, "updatedAt"))
                        && prop(p, "ranges")
                            .as_object()
                            .is_some_and(|r| r.contains_key(js_string(&day).as_str()))
                }
                None => false,
            };
            if !valid {
                return Err(IngestFailure::Status(
                    409,
                    String::from("fixed_range_revision_mismatch"),
                ));
            }
        }
        let record = ingest_record(hub, &payload, compact).map_err(|error| match error {
            IngestError::DeviceIdRequired => IngestFailure::DeviceIdRequired,
            IngestError::BadRequest(message) => IngestFailure::BadRequest(message),
        })?;
        let device_id = js_string(&prop(&record, "deviceId"));
        let upload = if !compact && (delta || upload_header_present) {
            let accepts = synccontent_rs::port::accepts_session_titles(
                Value::Bool(hub.server_titles_enabled),
                hub.store
                    .sync_title_policies
                    .get(&device_id)
                    .cloned()
                    .unwrap_or_else(undefined),
                prop(&payload, "sessionTitleSyncGeneration"),
            )
            .unwrap_or(Value::Bool(false));
            let stripped = usage_rs::port::strip_session_text_from_device_record(Some(vec![
                payload.clone(),
                serde_json::json!({ "preserveSessionTitles": truthy(&accepts) }),
            ]))
            .unwrap_or_else(|_| payload.clone());
            hub.shell.baselines.commit(&device_id, &stripped)
        } else {
            None
        };
        let mut response = Map::new();
        response.insert(String::from("ok"), Value::Bool(true));
        response.insert(String::from("deviceId"), prop(&record, "deviceId"));
        if fixed_range_header {
            response.insert(String::from("fixedRanges"), Value::from(1));
            response.insert(String::from("fixedRangeDelta"), Value::from(1));
            response.insert(String::from("fixedRangeBatch"), Value::from(1));
            response.insert(String::from("fixedRangeIndexDelta"), Value::from(1));
            response.insert(String::from("dailySessionRanges"), Value::from(1));
            let revision = get_fixed_ranges(hub, &device_id)
                .map(|snapshot| prop(&snapshot, "revision"))
                .unwrap_or(Value::Null);
            response.insert(String::from("fixedRangeRevision"), revision);
        }
        if let Some(upload) = upload {
            response.insert(String::from("upload"), upload);
        }
        let history = prop(&payload, "history");
        let omitted = number(&prop(&history, "dailyTotalsOmitted"));
        // JS `>` comparison: both sides ToNumber; NaN comparisons are false.
        let omitted_positive = omitted > 0.0;
        let daily_revision = prop(&history, "dailyTotalsRevision");
        let record_history = prop(&record, "history");
        let same_revision = strict_eq(
            &daily_revision,
            &prop(&record_history, "dailyTotalsRevision"),
        );
        let complete = strict_eq(
            &prop(&prop(&record_history, "summary"), "activeDaysComplete"),
            &Value::Bool(true),
        );
        if !compact && omitted_positive && truthy(&daily_revision) && same_revision && complete {
            response.insert(String::from("historyCalendarRetained"), Value::Bool(true));
        }
        let body = if minimal {
            Value::Object(response)
        } else {
            let stats = get_stats(hub);
            let mut full = response;
            full.insert(String::from("stats"), stats);
            Value::Object(full)
        };
        Ok((body, Value::Null))
    });

    match result {
        Ok((body, _)) => hub::send_json(StatusCode::OK, &body, req_headers, &[]),
        Err(IngestFailure::Status(status, code)) => hub::send_json(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            &obj(vec![("error", Value::String(code))]),
            req_headers,
            &[],
        ),
        Err(IngestFailure::DeviceIdRequired) => hub::send_json(
            StatusCode::BAD_REQUEST,
            &obj(vec![(
                "error",
                Value::String(String::from("deviceId_required")),
            )]),
            req_headers,
            &[],
        ),
        Err(IngestFailure::BadRequest(message)) => hub::send_json(
            StatusCode::BAD_REQUEST,
            &obj(vec![
                ("error", Value::String(String::from("bad_request"))),
                ("message", Value::String(message)),
            ]),
            req_headers,
            &[],
        ),
    }
}
