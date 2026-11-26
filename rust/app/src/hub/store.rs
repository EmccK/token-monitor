//! The hub store: load/repair, persist, atomic write, startup cleanup, plus the
//! in-memory upload-baseline table (`src/shared/uploadDelta.js`) and the small
//! fixed-range shadow helpers from `fixedRangeUploads.js`.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{Map, Value};

use crate::hub::json;
use crate::hub::timeutil::now_iso;

pub const MAX_UPLOAD_BYTES: usize = 2 * 1024 * 1024;
const MAX_BASELINE_BYTES: usize = 32 * 1024 * 1024;
const MAX_BASELINE_DEVICES: usize = 32;
const MAX_PATCH_OPS: usize = 20000;

pub fn undefined() -> Value {
    serde_json::json!({ "$undefined": true })
}

pub fn is_undefined(value: &Value) -> bool {
    jssemantics::is_undefined(value)
}

pub fn truthy(value: &Value) -> bool {
    jssemantics::truthy(value)
}

/// JS `typeof value === 'object' && value !== null` — arrays included.
pub fn is_object(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

pub fn as_object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

pub fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|m| m.get(key))
}

/// Property access yielding the undefined marker when absent, like JS.
pub fn prop(value: &Value, key: &str) -> Value {
    get(value, key).cloned().unwrap_or_else(undefined)
}

pub fn number(value: &Value) -> f64 {
    jssemantics::as_number(value).unwrap_or(f64::NAN)
}

/// JS String() conversion for the scalar cases the hub meets.
pub fn js_string(value: &Value) -> String {
    jssemantics::string_convert(value)
}

/// JS strict equality for the store's comparisons (no object identity cases
/// here — two objects are only strictly equal when identical, which the store
/// never relies on across serialization boundaries).
pub fn strict_eq(a: &Value, b: &Value) -> bool {
    if is_undefined(a) && is_undefined(b) {
        return true;
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(_), Value::Number(_)) => number(a) == number(b),
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => std::ptr::eq(a, b),
        _ => false,
    }
}

// ---- the store itself -------------------------------------------------------

pub struct Store {
    pub version: Value,
    pub devices: Map<String, Value>,
    pub subscriptions: Value,
    pub sync_title_policies: Map<String, Value>,
    pub sync_settings: Map<String, Value>,
    pub fixed_ranges: Map<String, Value>,
    pub saved_at: Value,
}

impl Store {
    pub fn serialize(&self) -> Value {
        let mut out = Map::new();
        out.insert(String::from("version"), self.version.clone());
        out.insert(String::from("devices"), Value::Object(self.devices.clone()));
        out.insert(String::from("subscriptions"), self.subscriptions.clone());
        out.insert(
            String::from("syncTitlePolicies"),
            Value::Object(self.sync_title_policies.clone()),
        );
        out.insert(String::from("syncSettings"), Value::Object(self.sync_settings.clone()));
        out.insert(String::from("fixedRanges"), Value::Object(self.fixed_ranges.clone()));
        out.insert(String::from("savedAt"), self.saved_at.clone());
        Value::Object(out)
    }
}

fn empty_subscriptions() -> Value {
    subscriptiondisplay_rs::port::empty_subscription_document().unwrap_or_else(|_| {
        serde_json::json!({ "version": 1, "updatedAt": "", "subscriptions": [] })
    })
}

/// `readJson(dataFile, {version:1,devices:{}})` plus the repairs in createHub.
pub fn load(path: &Path) -> Store {
    let parsed = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| crate::hub::v8json::parse(&text).ok());
    let mut devices = Map::new();
    let mut subscriptions = empty_subscriptions();
    let mut sync_title_policies = Map::new();
    let mut sync_settings = Map::new();
    let mut fixed_ranges = Map::new();
    let mut version = Value::from(1);
    let mut saved_at = Value::Null;
    if let Some(Value::Object(map)) = parsed {
        if let Some(Value::Object(found)) = map.get("devices") {
            devices = found.clone();
        }
        if let Some(found) = map.get("subscriptions")
            && is_object(found)
        {
            subscriptions = found.clone();
        }
        if let Some(Value::Object(found)) = map.get("syncTitlePolicies") {
            sync_title_policies = found.clone();
        }
        if let Some(Value::Object(found)) = map.get("syncSettings") {
            sync_settings = found.clone();
        }
        if let Some(Value::Object(found)) = map.get("fixedRanges") {
            fixed_ranges = found.clone();
        }
        if let Some(found) = map.get("version") {
            version = found.clone();
        }
        if let Some(found) = map.get("savedAt") {
            saved_at = found.clone();
        }
    }
    Store {
        version,
        devices,
        subscriptions,
        sync_title_policies,
        sync_settings,
        fixed_ranges,
        saved_at,
    }
}

/// `writeJsonAtomic(dataFile, store, 0)` — compact JSON, tmp file + rename.
pub fn write_atomic(path: &Path, store: &Store) -> Result<(), String> {
    let text = json::stringify(&store.serialize());
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

// ---- fixed-range shadow helpers (fixedRangeUploads.js) ----------------------

/// `retireFixedRangeSnapshot` — revoked snapshots keep a tombstone.
pub fn retire_fixed_range_snapshot(snapshot: &Value) -> Value {
    let mut retired = Map::new();
    let observed = prop(snapshot, "observedAt");
    retired.insert(String::from("observedAt"), observed);
    retired.insert(String::from("revision"), Value::Null);
    retired.insert(String::from("pageCount"), Value::from(0));
    retired.insert(String::from("pages"), Value::Array(Vec::new()));
    let mut revisions: Vec<Value> = match get(snapshot, "retiredRevisions") {
        Some(Value::Array(list)) => list.clone(),
        _ => Vec::new(),
    };
    let current = prop(snapshot, "revision");
    if truthy(&current) {
        revisions.push(current);
    }
    retired.insert(String::from("retiredRevisions"), Value::Array(revisions));
    Value::Object(retired)
}

/// `rememberFixedRangeObservation(record, previous)`: copies the upload-time
/// shadow forward while the device's `updatedAt` is unchanged.
pub fn remember_fixed_range_observation(record: &mut Value, previous: Option<&Value>) {
    let Some(previous) = previous else { return };
    let shadow = prop(previous, "fixedRangeObservedAt");
    if !truthy(&shadow) {
        return;
    }
    let updated_at = prop(record, "updatedAt");
    let previous_updated = prop(previous, "updatedAt");
    if !strict_eq(&updated_at, &previous_updated) {
        return;
    }
    if let Value::Object(map) = record {
        map.insert(String::from("fixedRangeObservedAt"), shadow);
    }
}

/// `hasCurrentFixedRangeObservation(device)` — device present, no shadow.
pub fn has_current_fixed_range_observation(device: Option<&Value>) -> bool {
    match device {
        None => false,
        Some(record) => !truthy(&prop(record, "fixedRangeObservedAt")),
    }
}

/// `withoutFixedRangeObservation` — strip the shadow key from a copy.
pub fn without_fixed_range_observation(record: &Value) -> Value {
    if !truthy(&prop(record, "fixedRangeObservedAt")) {
        return record.clone();
    }
    let mut copy = record.clone();
    if let Value::Object(map) = &mut copy {
        map.shift_remove("fixedRangeObservedAt");
    }
    copy
}

// ---- upload baselines (uploadDelta.js) --------------------------------------

struct Baseline {
    revision: String,
    body: String,
    bytes: usize,
}

pub struct UploadBaselines {
    entries: HashMap<String, Baseline>,
    order: Vec<String>,
    total_bytes: usize,
}

impl Default for UploadBaselines {
    fn default() -> Self {
        Self::new()
    }
}

impl UploadBaselines {
    pub fn new() -> Self {
        UploadBaselines {
            entries: HashMap::new(),
            order: Vec::new(),
            total_bytes: 0,
        }
    }

    pub fn forget(&mut self, device_id: &str) {
        if let Some(baseline) = self.entries.remove(device_id) {
            self.total_bytes = self.total_bytes.saturating_sub(baseline.bytes);
        }
        self.order.retain(|id| id != device_id);
    }

    fn touch(&mut self, device_id: &str) {
        self.order.retain(|id| id != device_id);
        self.order.push(device_id.to_string());
    }

    fn evict(&mut self) {
        while self.entries.len() > MAX_BASELINE_DEVICES || self.total_bytes > MAX_BASELINE_BYTES {
            let Some(oldest) = self.order.first().cloned() else { break };
            self.forget(&oldest);
        }
    }

    /// `prepare(incoming)` — validate the delta envelope, apply the patch onto
    /// the stored baseline, return the reconstructed payload. Errors carry the
    /// `(status, code)` pair the catch in server.js maps onto the wire.
    pub fn prepare(&mut self, incoming: &Value) -> Result<Value, (u16, &'static str)> {
        let invalid = || (400u16, "invalid_upload_delta");
        let too_large = || (413u16, "payload_too_large");
        let mismatch = || (409u16, "upload_baseline_mismatch");
        let device_id = prop(incoming, "deviceId");
        if !matches!(device_id, Value::String(_)) || js_string(&device_id).is_empty() {
            return Err(invalid());
        }
        let base_revision = prop(incoming, "baseRevision");
        if !matches!(base_revision, Value::String(_)) {
            return Err(invalid());
        }
        let patch = prop(incoming, "patch");
        let Value::Array(ops) = &patch else {
            return Err(invalid());
        };
        if ops.len() > MAX_PATCH_OPS {
            return Err(invalid());
        }
        if json::stringify(incoming).len() > MAX_UPLOAD_BYTES {
            return Err(too_large());
        }
        let device_id_string = js_string(&device_id);
        let Some(baseline) = self.entries.get(&device_id_string) else {
            return Err(mismatch());
        };
        if js_string(&base_revision) != baseline.revision {
            return Err(mismatch());
        }
        let stats = crate::hub::v8json::parse(&baseline.body).map_err(|_| invalid())?;
        let next = match hubdelta_rs::port::apply_stats_patch(stats, patch.clone()) {
            Ok(value) => value,
            Err(_) => return Err(invalid()),
        };
        let next_id = {
            let first = prop(&next, "deviceId");
            if truthy(&first) { first } else { prop(&next, "id") }
        };
        let next_id_string = if is_undefined(&next_id) || matches!(next_id, Value::Null) {
            String::new()
        } else {
            js_string(&next_id)
        };
        // JS: String(next.deviceId || next.id || '') !== deviceId
        let expected = if truthy(&first_or(&next, "deviceId", "id")) {
            js_string(&first_or(&next, "deviceId", "id"))
        } else {
            String::new()
        };
        let _ = next_id_string;
        if expected != device_id_string {
            return Err(invalid());
        }
        if json::stringify(&next).len() > MAX_UPLOAD_BYTES {
            return Err(too_large());
        }
        Ok(next)
    }

    /// `commit(deviceId, strippedPayload)` — remember the acknowledged body,
    /// returning `{version, revision}` or None when the body is oversized.
    pub fn commit(&mut self, device_id: &str, stripped: &Value) -> Option<Value> {
        let body = json::stringify(stripped);
        let bytes = body.len();
        if bytes > MAX_UPLOAD_BYTES {
            return None;
        }
        self.forget(device_id);
        let revision = uuid_v4();
        self.entries.insert(
            device_id.to_string(),
            Baseline { revision: revision.clone(), body, bytes },
        );
        self.total_bytes += bytes;
        self.touch(device_id);
        self.evict();
        let mut out = Map::new();
        out.insert(String::from("version"), Value::from(1));
        out.insert(String::from("revision"), Value::String(revision));
        Some(Value::Object(out))
    }
}

fn first_or(value: &Value, a: &str, b: &str) -> Value {
    let first = prop(value, a);
    if truthy(&first) { first } else { prop(value, b) }
}

fn uuid_v4() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    // crypto.randomUUID(): 122 bits of randomness in the RFC 4122 layout.
    // /dev/urandom is the system entropy source on every supported platform.
    let mut bytes = [0u8; 16];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = file.read_exact(&mut bytes);
    } else {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = ((nanos >> ((index % 16) * 8)) & 0xff) as u8;
        }
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

/// The startup title-permission cleanup plus its dirty check. Returns true when
/// anything changed (the caller then persists).
pub fn startup_cleanup(store: &mut Store, server_titles_enabled: bool) -> bool {
    let before = json::stringify(&Value::Array(vec![
        Value::Object(store.devices.clone()),
        Value::Object(store.sync_title_policies.clone()),
        Value::Object(store.fixed_ranges.clone()),
    ]));
    let policies: Vec<(String, Value)> = store
        .sync_title_policies
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (id, policy) in policies {
        let enabled = matches!(get(&policy, "enabled"), Some(Value::Bool(true)));
        if !server_titles_enabled && enabled {
            if let Ok(next) = synccontent_rs::port::next_title_policy(policy, Value::Bool(false)) {
                store.sync_title_policies.insert(id, next);
            }
        }
    }
    let devices: Vec<(String, Value)> = store.devices.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (id, record) in devices {
        let preserve = server_titles_enabled
            && truthy(&prop(
                &synccontent_rs::port::normalize_title_policy(
                    store.sync_title_policies.get(&id).cloned().unwrap_or_else(undefined),
                )
                .unwrap_or_else(|_| serde_json::json!({})),
                "enabled",
            ));
        if let Ok(stripped) = usage_rs::port::strip_session_text_from_device_record(Some(vec![
            record,
            serde_json::json!({ "preserveSessionTitles": preserve }),
        ])) {
            store.devices.insert(id, stripped);
        }
    }
    let ranges: Vec<(String, Value)> = store.fixed_ranges.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (id, snapshot) in ranges {
        let generation = prop(&snapshot, "titleGeneration");
        if truthy(&generation) {
            let accepted = synccontent_rs::port::accepts_session_titles(
                Value::Bool(server_titles_enabled),
                store.sync_title_policies.get(&id).cloned().unwrap_or_else(undefined),
                generation,
            )
            .map(|v| truthy(&v))
            .unwrap_or(false);
            if !accepted {
                let day = store
                    .devices
                    .get(&id)
                    .and_then(|d| get(d, "periodWindows"))
                    .and_then(|w| get(w, "today"))
                    .and_then(|t| get(t, "key"))
                    .cloned()
                    .unwrap_or_else(undefined);
                let redacted = fixedrangesync_rs::port::redact_daily_range_snapshot(Some(vec![
                    snapshot.clone(),
                    day,
                ]))
                .unwrap_or(Value::Null);
                let replacement = if truthy(&redacted) && is_object(&redacted) {
                    redacted
                } else {
                    retire_fixed_range_snapshot(&snapshot)
                };
                store.fixed_ranges.insert(id, replacement);
            }
        }
    }
    let after = json::stringify(&Value::Array(vec![
        Value::Object(store.devices.clone()),
        Value::Object(store.sync_title_policies.clone()),
        Value::Object(store.fixed_ranges.clone()),
    ]));
    before != after
}

pub fn persist_now(store: &mut Store, data_file: &Path) -> Result<(), String> {
    store.version = Value::from(1);
    store.saved_at = Value::String(now_iso());
    write_atomic(data_file, store)
}
