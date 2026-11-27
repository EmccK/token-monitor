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
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => {
            std::ptr::eq(a, b)
        }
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
        out.insert(
            String::from("syncSettings"),
            Value::Object(self.sync_settings.clone()),
        );
        out.insert(
            String::from("fixedRanges"),
            Value::Object(self.fixed_ranges.clone()),
        );
        out.insert(String::from("savedAt"), self.saved_at.clone());
        Value::Object(out)
    }
}

fn empty_subscriptions() -> Value {
    subscriptiondisplay_rs::port::empty_subscription_document().unwrap_or_else(
        |_| serde_json::json!({ "version": 1, "updatedAt": "", "subscriptions": [] }),
    )
}

/// libuv's fs error text for the read failures `readJson` warns about;
/// anything exotic keeps the Rust io error's own words.
fn read_error_message(error: &std::io::Error, path: &Path) -> String {
    let display = path.display();
    match error.kind() {
        std::io::ErrorKind::IsADirectory => {
            String::from("EISDIR: illegal operation on a directory, read")
        }
        std::io::ErrorKind::NotADirectory => {
            format!("ENOTDIR: not a directory, open '{display}'")
        }
        std::io::ErrorKind::PermissionDenied => {
            format!("EACCES: permission denied, open '{display}'")
        }
        _ => error.to_string(),
    }
}

/// `readJson(dataFile, {version:1,devices:{}})` plus the repairs in createHub.
/// A missing file is the normal first run; anything unreadable or unparseable
/// warns exactly like the original and falls back to an empty store.
pub fn load(path: &Path) -> Store {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "Could not read {}: {}",
                    path.display(),
                    read_error_message(&error, path)
                );
            }
            None
        }
    };
    let parsed = text.and_then(|text| {
        if jssemantics::js_trim(&text).is_empty() {
            return None;
        }
        match crate::hub::v8json::parse(&text) {
            Ok(value) => Some(value),
            Err(message) => {
                eprintln!("Could not parse JSON in {}: {message}", path.display());
                None
            }
        }
    });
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

/// `writeJsonAtomic(filePath, store, 0)`: compact JSON plus a single trailing
/// newline, written to `<file>.tmp` (appended, not a replaced extension) and
/// renamed over the target; the parent directory is created recursively.
pub fn write_atomic(path: &Path, store: &Store) -> Result<(), String> {
    let mut text = json::stringify(&store.serialize());
    text.push('\n');
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_file_name(format!(
        "{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("devices")
    ));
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

/// `rememberFixedRangeObservation(record, previous)`: when an ingest moves the
/// usage clock backwards, carry the newest observed clock as a hidden watermark.
pub fn remember_fixed_range_observation(record: &mut Value, previous: Option<&Value>) {
    let Some(previous) = previous else { return };
    let shadow = prop(previous, "fixedRangeObservedAt");
    // JS `previous?.fixedRangeObservedAt ?? previous?.updatedAt`: only nullish
    // shadows fall back to the ordinary usage timestamp.
    let latest = if is_undefined(&shadow) || matches!(shadow, Value::Null) {
        prop(previous, "updatedAt")
    } else {
        shadow
    };
    let latest_time = date_parse_ms(&latest);
    let incoming_time = date_parse_ms(&prop(record, "updatedAt"));
    if latest_time.is_finite()
        && (!incoming_time.is_finite() || latest_time > incoming_time)
        && let Value::Object(map) = record
    {
        map.insert(String::from("fixedRangeObservedAt"), latest);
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

// ---- staged fixed-range uploads (fixedRangeUploads.js) ----------------------

const MAX_STAGED_UPLOADS: usize = 4;
const STAGE_IDLE_MS: f64 = 5.0 * 60_000.0;
const MAX_REPLACEMENTS_PER_OBSERVATION: usize = 32;
const MAX_DAILY_RANGE_PAGES: f64 = 64.0;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

pub struct FixedRangeAccept {
    pub status: u16,
    pub complete: bool,
    pub snapshot: Option<Value>,
}

impl FixedRangeAccept {
    fn new(status: u16, complete: bool) -> Self {
        FixedRangeAccept {
            status,
            complete,
            snapshot: None,
        }
    }

    fn published(snapshot: Value) -> Self {
        FixedRangeAccept {
            status: 200,
            complete: true,
            snapshot: Some(snapshot),
        }
    }
}

#[derive(Clone)]
struct FixedRangeStage {
    observed_at: Value,
    revision: String,
    ranges: Value,
    total_pages: f64,
    pages: Vec<Value>,
    title_generation: Value,
    projects_enabled: bool,
    expires_at: f64,
}

pub struct FixedRangeUploads {
    stages: HashMap<String, FixedRangeStage>,
}

impl Default for FixedRangeUploads {
    fn default() -> Self {
        Self::new()
    }
}

fn numeric(value: &Value) -> Option<f64> {
    jssemantics::as_number(value)
}

fn is_integer(value: &Value) -> bool {
    numeric(value).is_some_and(|n| n.is_finite() && n.fract() == 0.0)
}

fn is_safe_integer(value: &Value) -> bool {
    numeric(value).is_some_and(|n| n.is_finite() && n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER)
}

fn js_strict_eq(left: &Value, right: &Value) -> bool {
    if is_undefined(left) || is_undefined(right) {
        return is_undefined(left) && is_undefined(right);
    }
    if let (Some(a), Some(b)) = (numeric(left), numeric(right)) {
        return a == b;
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        _ => false,
    }
}

fn primitive(value: &Value) -> bool {
    is_undefined(value)
        || numeric(value).is_some()
        || matches!(value, Value::Null | Value::Bool(_) | Value::String(_))
}

/// `sameJson`: structural equality with JavaScript primitive `===` at the leaves.
fn same_json(left: &Value, right: &Value) -> bool {
    if js_strict_eq(left, right) {
        return true;
    }
    if primitive(left) || primitive(right) {
        return false;
    }
    match (left, right) {
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_json(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| same_json(value, other)))
        }
        _ => false,
    }
}

fn object_with(entries: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(String::from(key), value);
    }
    Value::Object(map)
}

fn spread_object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        Value::from(number as i64)
    } else {
        Value::from(number)
    }
}

/// `fixedRangeRequestPages` — expand the three accepted request shapes into
/// the per-page messages the staging state machine consumes.
pub fn fixed_range_request_pages(payload: &Value) -> Option<Vec<Value>> {
    let pages_value = prop(payload, "pages");
    if is_undefined(&pages_value) {
        return Some(vec![payload.clone()]);
    }
    let first_page_value = prop(payload, "firstPage");
    if !is_undefined(&first_page_value) {
        let Value::Array(entries) = &pages_value else {
            return None;
        };
        let first_page = numeric(&first_page_value)?;
        if entries.is_empty()
            || !is_safe_integer(&first_page_value)
            || first_page < 0.0
            || first_page + entries.len() as f64 > MAX_DAILY_RANGE_PAGES
        {
            return None;
        }
        let revision = prop(payload, "revision");
        let observed_at = prop(payload, "observedAt");
        let generation = prop(payload, "sessionTitleSyncGeneration");
        let base_revision = prop(payload, "baseRevision");
        let mut expanded = Vec::with_capacity(entries.len());
        for (offset, original) in entries.iter().enumerate() {
            let mut entry = original.clone();
            if is_safe_integer(&entry)
                && numeric(&entry).is_some_and(|n| n >= 0.0)
                && matches!(base_revision, Value::String(_))
            {
                let delta = object_with(vec![
                    ("baseRevision", base_revision.clone()),
                    ("basePage", entry),
                    ("upsert", Value::Array(Vec::new())),
                    ("remove", Value::Array(Vec::new())),
                ]);
                entry = object_with(vec![("delta", delta)]);
            }
            if !matches!(entry, Value::Object(_)) {
                return None;
            }
            let mut page = spread_object(&entry);
            page.insert(
                String::from("page"),
                number_value(first_page + offset as f64),
            );
            page.insert(String::from("revision"), revision.clone());
            page.insert(String::from("observedAt"), observed_at.clone());
            page.insert(
                String::from("sessionTitleSyncGeneration"),
                generation.clone(),
            );
            expanded.push(Value::Object(page));
        }
        return Some(expanded);
    }
    let Value::Array(pages) = &pages_value else {
        return None;
    };
    if pages.len() < 2 || pages.len() as f64 > MAX_DAILY_RANGE_PAGES {
        return None;
    }
    let first = &pages[0];
    let first_page = prop(first, "page");
    let first_number = numeric(&first_page)?;
    if !is_safe_integer(&first_page)
        || first_number < 0.0
        || first_number + pages.len() as f64 > MAX_DAILY_RANGE_PAGES
    {
        return None;
    }
    for (offset, page) in pages.iter().enumerate() {
        if !js_strict_eq(
            &prop(page, "page"),
            &number_value(first_number + offset as f64),
        ) || !js_strict_eq(&prop(page, "revision"), &prop(first, "revision"))
            || !js_strict_eq(&prop(page, "observedAt"), &prop(first, "observedAt"))
            || !js_strict_eq(
                &prop(page, "sessionTitleSyncGeneration"),
                &prop(first, "sessionTitleSyncGeneration"),
            )
        {
            return None;
        }
    }
    Some(pages.clone())
}

fn array_index(value: &Value, index: f64) -> Value {
    if !index.is_finite() || index.fract() != 0.0 || index < 0.0 || index > usize::MAX as f64 {
        return undefined();
    }
    value
        .as_array()
        .and_then(|items| items.get(index as usize))
        .cloned()
        .unwrap_or_else(undefined)
}

fn row_index(row: &Value, index: usize) -> Value {
    row.as_array()
        .and_then(|items| items.get(index))
        .cloned()
        .unwrap_or_else(undefined)
}

fn row_key(row: &Value) -> String {
    json::stringify(&Value::Array(vec![
        row_index(row, 0),
        row_index(row, 1),
        row_index(row, 2),
    ]))
}

fn row_string(row: &Value, index: usize) -> &str {
    row.as_array()
        .and_then(|items| items.get(index))
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn compare_detail_rows(left: &Value, right: &Value) -> std::cmp::Ordering {
    jssemantics::utf16_cmp(row_string(left, 0), row_string(right, 0))
        .then_with(|| jssemantics::utf16_cmp(row_string(right, 1), row_string(left, 1)))
        .then_with(|| jssemantics::utf16_cmp(row_string(left, 2), row_string(right, 2)))
}

/// `applyFixedRangePageDelta` — removals must exist, duplicate upserts in one
/// patch are invalid, and existing keys keep their original Map position until
/// the final detail-row sort.
fn apply_fixed_range_page_delta(delta: &Value, base_rows: &[Value]) -> Option<Vec<Value>> {
    let upsert = get(delta, "upsert")?.as_array()?;
    let remove = get(delta, "remove")?.as_array()?;
    let mut rows: Vec<(String, Value)> = Vec::new();
    for row in base_rows {
        let key = row_key(row);
        if let Some((_, existing)) = rows.iter_mut().find(|(known, _)| *known == key) {
            *existing = row.clone();
        } else {
            rows.push((key, row.clone()));
        }
    }
    for key in remove {
        let Value::String(key) = key else {
            return None;
        };
        let position = rows.iter().position(|(known, _)| known == key)?;
        rows.remove(position);
    }
    let mut added = std::collections::HashSet::new();
    for row in upsert {
        let valid = row.as_array().is_some_and(|fields| {
            fields.len() == 4
                && fields
                    .iter()
                    .take(3)
                    .all(|field| matches!(field, Value::String(_)))
        });
        if !valid {
            return None;
        }
        let key = row_key(row);
        if !added.insert(key.clone()) {
            return None;
        }
        if let Some((_, existing)) = rows.iter_mut().find(|(known, _)| *known == key) {
            *existing = row.clone();
        } else {
            rows.push((key, row.clone()));
        }
    }
    let mut values: Vec<Value> = rows.into_iter().map(|(_, row)| row).collect();
    values.sort_by(compare_detail_rows);
    Some(values)
}

fn date_parse_ms(value: &Value) -> f64 {
    jssemantics::parse_lenient_date_ms(&js_string(value))
        .map(|ms| ms as f64)
        .unwrap_or(f64::NAN)
}

fn system_now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or(0.0)
}

fn admit_page(
    rows_input: &Value,
    total_pages: f64,
    projects_enabled: bool,
    preserve_session_titles: bool,
) -> Result<Option<Value>, String> {
    if total_pages == 0.0 {
        return Ok(match rows_input {
            Value::Array(rows) if rows.is_empty() => Some(Value::Array(Vec::new())),
            _ => None,
        });
    }
    let admitted = fixedrangesync_rs::port::admit_fixed_range_page(Some(vec![
        rows_input.clone(),
        serde_json::json!({
            "projectsEnabled": projects_enabled,
            "preserveSessionTitles": preserve_session_titles,
        }),
    ]))?;
    Ok(if matches!(admitted, Value::Null) {
        None
    } else {
        Some(admitted)
    })
}

fn admit_index(ranges_input: &Value, total_pages: &Value) -> Result<Value, String> {
    fixedrangesync_rs::port::admit_fixed_range_index(Some(vec![
        ranges_input.clone(),
        total_pages.clone(),
    ]))
}

fn index_matches(
    payload: &Value,
    ranges_input: &Value,
    ranges: &Value,
    total_pages: f64,
) -> Result<bool, String> {
    let page = numeric(&prop(payload, "page")).unwrap_or(f64::NAN);
    if page != 0.0 {
        return Ok(true);
    }
    let payload_total = prop(payload, "totalPages");
    if numeric(&payload_total) != Some(total_pages) {
        return Ok(false);
    }
    let admitted = admit_index(ranges_input, &payload_total)?;
    Ok(same_json(&admitted, ranges))
}

impl FixedRangeUploads {
    pub fn new() -> Self {
        FixedRangeUploads {
            stages: HashMap::new(),
        }
    }

    pub fn discard(&mut self, device_id: &str) {
        self.stages.remove(device_id);
    }

    /// `createFixedRangeUploads().accept` — validate one page against the device,
    /// the published revision and the in-memory staging area.
    pub fn accept(
        &mut self,
        device_id: &str,
        payload: &Value,
        device: Option<&Value>,
        preserve_session_titles: bool,
        published: Option<&Value>,
    ) -> FixedRangeAccept {
        let revision_value = prop(payload, "revision");
        let valid_revision = revision_value.as_str().is_some_and(|revision| {
            (16..=64).contains(&revision.len())
                && revision.bytes().all(|byte| {
                    byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase() || byte == b'-'
                })
        });
        let page_value = prop(payload, "page");
        let page_number = numeric(&page_value).unwrap_or(f64::NAN);
        if !valid_revision || !is_integer(&page_value) || page_number < 0.0 {
            return FixedRangeAccept::new(400, false);
        }
        let revision = revision_value.as_str().unwrap_or("").to_string();
        let today = prop(
            &prop(device.unwrap_or(&Value::Null), "periodWindows"),
            "today",
        );
        if device.is_none()
            || !has_current_fixed_range_observation(device)
            || !truthy(&today)
            || !js_strict_eq(
                &prop(device.unwrap_or(&Value::Null), "updatedAt"),
                &prop(payload, "observedAt"),
            )
        {
            return FixedRangeAccept::new(409, false);
        }
        let device = device.expect("device checked");
        let observed_at = prop(payload, "observedAt");
        let observation_time = date_parse_ms(&observed_at);
        let published_observed = published
            .map(|snapshot| prop(snapshot, "observedAt"))
            .unwrap_or_else(undefined);
        let published_time = date_parse_ms(&published_observed);
        if !observation_time.is_finite() {
            return FixedRangeAccept::new(400, false);
        }
        if published_time > observation_time {
            return FixedRangeAccept::new(409, false);
        }
        let title_generation = if preserve_session_titles {
            prop(payload, "sessionTitleSyncGeneration")
        } else {
            Value::Null
        };
        let projects_enabled = !js_strict_eq(&prop(device, "projectsEnabled"), &Value::Bool(false));

        let mut ranges_input = prop(payload, "ranges");
        let index_delta = prop(payload, "indexDelta");
        if !is_undefined(&index_delta) {
            let patch = prop(&index_delta, "patch");
            if page_number != 0.0
                || !is_undefined(&ranges_input)
                || !truthy(&index_delta)
                || !matches!(patch, Value::Array(_))
                || patch
                    .as_array()
                    .is_some_and(|ops| ops.len() > MAX_PATCH_OPS)
            {
                return FixedRangeAccept::new(400, false);
            }
            let published_revision = published
                .map(|snapshot| prop(snapshot, "revision"))
                .unwrap_or_else(undefined);
            if !truthy(&published_revision)
                || !js_strict_eq(&published_revision, &prop(&index_delta, "baseRevision"))
                || !js_strict_eq(
                    &published
                        .map(|snapshot| prop(snapshot, "titleGeneration"))
                        .unwrap_or_else(undefined),
                    &title_generation,
                )
            {
                return FixedRangeAccept::new(409, false);
            }
            let base_ranges = published
                .map(|snapshot| prop(snapshot, "ranges"))
                .unwrap_or_else(undefined);
            match hubdelta_rs::port::apply_stats_patch(base_ranges, patch) {
                Ok(patched) => ranges_input = patched,
                Err(_) => return FixedRangeAccept::new(400, false),
            }
        }

        let mut rows_input = prop(payload, "rows");
        let delta = prop(payload, "delta");
        if !is_undefined(&delta) {
            let delta_object = matches!(delta, Value::Object(_) | Value::Array(_) | Value::Null);
            let base_page = prop(&delta, "basePage");
            if !truthy(&delta)
                || !delta_object
                || !is_undefined(&rows_input)
                || !matches!(prop(&delta, "baseRevision"), Value::String(_))
                || !is_safe_integer(&base_page)
                || numeric(&base_page).is_some_and(|n| n < 0.0)
            {
                return FixedRangeAccept::new(400, false);
            }
            let published_revision = published
                .map(|snapshot| prop(snapshot, "revision"))
                .unwrap_or_else(undefined);
            if !truthy(&published_revision)
                || !js_strict_eq(&published_revision, &prop(&delta, "baseRevision"))
                || !js_strict_eq(
                    &published
                        .map(|snapshot| prop(snapshot, "titleGeneration"))
                        .unwrap_or_else(undefined),
                    &title_generation,
                )
            {
                return FixedRangeAccept::new(409, false);
            }
            let base_page_number = numeric(&base_page).unwrap_or(f64::NAN);
            let pages_value = published
                .map(|snapshot| prop(snapshot, "pages"))
                .unwrap_or_else(undefined);
            let indexed = array_index(&pages_value, base_page_number);
            let base_rows = if is_undefined(&indexed) || matches!(indexed, Value::Null) {
                published
                    .map(|snapshot| prop(snapshot, "baseRows"))
                    .unwrap_or_else(undefined)
            } else {
                indexed
            };
            let Some(base_rows) = base_rows.as_array() else {
                return FixedRangeAccept::new(409, false);
            };
            let Some(rows) = apply_fixed_range_page_delta(&delta, base_rows) else {
                return FixedRangeAccept::new(400, false);
            };
            rows_input = Value::Array(rows);
        }

        let admit_current = |total_pages: f64| -> Result<Option<Value>, String> {
            admit_page(
                &rows_input,
                total_pages,
                projects_enabled,
                preserve_session_titles,
            )
        };

        if let Some(published_snapshot) = published
            && js_strict_eq(&prop(published_snapshot, "revision"), &revision_value)
        {
            let page_count = numeric(&prop(published_snapshot, "pageCount")).unwrap_or(f64::NAN);
            let page = match admit_current(page_count) {
                Ok(page) => page,
                Err(_) => return FixedRangeAccept::new(400, false),
            };
            let matches = match index_matches(
                payload,
                &ranges_input,
                &prop(published_snapshot, "ranges"),
                page_count,
            ) {
                Ok(matches) => matches,
                Err(_) => return FixedRangeAccept::new(400, false),
            };
            if !js_strict_eq(&prop(published_snapshot, "observedAt"), &observed_at)
                || !js_strict_eq(
                    &prop(published_snapshot, "titleGeneration"),
                    &title_generation,
                )
                || !matches
                || page.as_ref().is_none()
                || !same_json(
                    &page.clone().unwrap_or(Value::Null),
                    &prop(published_snapshot, "rows"),
                )
            {
                return FixedRangeAccept::new(409, false);
            }
            return FixedRangeAccept::new(200, true);
        }

        let mut retired_revisions = Vec::new();
        if let Some(published_snapshot) = published
            && published_time == observation_time
        {
            if let Some(Value::Array(retired)) = get(published_snapshot, "retiredRevisions") {
                retired_revisions.extend(retired.iter().cloned());
            }
            let published_revision = prop(published_snapshot, "revision");
            if truthy(&published_revision) {
                retired_revisions.push(published_revision);
            }
        }
        if retired_revisions
            .iter()
            .any(|retired| js_strict_eq(retired, &revision_value))
            || retired_revisions.len() > MAX_REPLACEMENTS_PER_OBSERVATION
        {
            return FixedRangeAccept::new(409, false);
        }

        let now = system_now_ms();
        self.stages.retain(|_, staged| staged.expires_at > now);
        let mut stage = self.stages.get(device_id).cloned();
        if page_number == 0.0
            && stage
                .as_ref()
                .is_none_or(|staged| staged.revision != revision)
        {
            let total_pages_value = prop(payload, "totalPages");
            let ranges = match admit_index(&ranges_input, &total_pages_value) {
                Ok(ranges) => ranges,
                Err(_) => return FixedRangeAccept::new(400, false),
            };
            let day = get(device, "periodWindows")
                .and_then(|windows| get(windows, "today"))
                .and_then(|window| get(window, "key"))
                .cloned()
                .unwrap_or_else(undefined);
            let matches_day =
                fixedrangesync_rs::port::ranges_match_device_day(Some(vec![ranges.clone(), day]))
                    .map(|matches| truthy(&matches))
                    .unwrap_or(false);
            if matches!(ranges, Value::Null) || !matches_day {
                return FixedRangeAccept::new(400, false);
            }
            if stage.is_none() && self.stages.len() >= MAX_STAGED_UPLOADS {
                return FixedRangeAccept::new(429, false);
            }
            stage = Some(FixedRangeStage {
                observed_at: observed_at.clone(),
                revision: revision.clone(),
                ranges,
                total_pages: numeric(&total_pages_value).unwrap_or(f64::NAN),
                pages: Vec::new(),
                title_generation: title_generation.clone(),
                projects_enabled,
                expires_at: now + STAGE_IDLE_MS,
            });
        }

        let Some(mut stage) = stage else {
            return FixedRangeAccept::new(409, false);
        };
        if stage.revision != revision
            || !js_strict_eq(&stage.observed_at, &observed_at)
            || page_number > stage.pages.len() as f64
            || !js_strict_eq(&stage.title_generation, &title_generation)
            || stage.projects_enabled != projects_enabled
        {
            return FixedRangeAccept::new(409, false);
        }
        let page = match admit_current(stage.total_pages) {
            Ok(page) => page,
            Err(_) => return FixedRangeAccept::new(400, false),
        };
        if page_number < stage.pages.len() as f64 {
            let matches =
                match index_matches(payload, &ranges_input, &stage.ranges, stage.total_pages) {
                    Ok(matches) => matches,
                    Err(_) => return FixedRangeAccept::new(400, false),
                };
            let existing = array_index(&Value::Array(stage.pages.clone()), page_number);
            if !matches
                || page.as_ref().is_none()
                || !same_json(&page.clone().unwrap_or(Value::Null), &existing)
            {
                return FixedRangeAccept::new(409, false);
            }
            return FixedRangeAccept::new(200, false);
        }
        let Some(page) = page else {
            return FixedRangeAccept::new(400, false);
        };
        let mut pages = stage.pages.clone();
        if stage.total_pages != 0.0 {
            pages.push(page);
        }
        if pages.len() as f64 != stage.total_pages {
            stage.pages = pages;
            stage.expires_at = now + STAGE_IDLE_MS;
            self.stages.insert(device_id.to_string(), stage);
            return FixedRangeAccept::new(200, false);
        }

        if let Value::Object(ranges) = &stage.ranges {
            for (name, entry) in ranges {
                let first_page = numeric(&prop(entry, "firstPage")).unwrap_or(f64::NAN);
                let page_count = numeric(&prop(entry, "pageCount")).unwrap_or(f64::NAN);
                let start = if first_page >= 0.0 && first_page <= usize::MAX as f64 {
                    first_page as usize
                } else {
                    usize::MAX
                };
                let end = if page_count >= 0.0 && page_count <= usize::MAX as f64 {
                    start.saturating_add(page_count as usize)
                } else {
                    usize::MAX
                };
                let range_pages = if start >= pages.len() {
                    Vec::new()
                } else {
                    pages[start..end.min(pages.len())].to_vec()
                };
                let decoded = fixedrangesync_rs::port::decode_fixed_range_period(Some(vec![
                    stage.ranges.clone(),
                    Value::Array(range_pages),
                    Value::String(name.clone()),
                ]));
                match decoded {
                    Ok(value) if !matches!(value, Value::Null) => {}
                    Ok(_) => return FixedRangeAccept::new(400, false),
                    Err(_) => return FixedRangeAccept::new(400, false),
                }
            }
        }
        self.stages.remove(device_id);
        let mut snapshot = Map::new();
        snapshot.insert(String::from("observedAt"), observed_at);
        snapshot.insert(String::from("revision"), Value::String(revision));
        snapshot.insert(String::from("ranges"), stage.ranges);
        snapshot.insert(String::from("pages"), Value::Array(pages));
        snapshot.insert(String::from("titleGeneration"), stage.title_generation);
        snapshot.insert(
            String::from("retiredRevisions"),
            Value::Array(retired_revisions),
        );
        FixedRangeAccept::published(Value::Object(snapshot))
    }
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
            let Some(oldest) = self.order.first().cloned() else {
                break;
            };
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
            if truthy(&first) {
                first
            } else {
                prop(&next, "id")
            }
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
            Baseline {
                revision: revision.clone(),
                body,
                bytes,
            },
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
    if truthy(&first) {
        first
    } else {
        prop(value, b)
    }
}

fn uuid_v4() -> String {
    // crypto.randomUUID(): 122 bits of randomness in the RFC 4122 layout.
    // getrandom is the OS entropy source on every supported platform
    // (getrandom/getentropy/BCryptGenRandom); it only fails when the OS has
    // no entropy at all, which the original does not survive either.
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS entropy for randomUUID");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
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
            // The original applies the cleanup bare: a throw here is an
            // uncaught exception at startup, so the Rust hub panics instead
            // of silently skipping the record.
            let next = synccontent_rs::port::next_title_policy(policy, Value::Bool(false))
                .expect("startup cleanup nextTitlePolicy");
            store.sync_title_policies.insert(id, next);
        }
    }
    let devices: Vec<(String, Value)> = store
        .devices
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (id, record) in devices {
        // Original: `stripSessionTextFromDeviceRecord` is applied bare, so a
        // throw crashes startup; the Rust hub panics instead of skipping.
        let normalized = synccontent_rs::port::normalize_title_policy(
            store
                .sync_title_policies
                .get(&id)
                .cloned()
                .unwrap_or_else(undefined),
        )
        .expect("startup cleanup normalizeTitlePolicy");
        let preserve = server_titles_enabled && truthy(&prop(&normalized, "enabled"));
        let stripped = usage_rs::port::strip_session_text_from_device_record(Some(vec![
            record,
            serde_json::json!({ "preserveSessionTitles": preserve }),
        ]))
        .expect("startup cleanup stripSessionTextFromDeviceRecord");
        store.devices.insert(id, stripped);
    }
    let ranges: Vec<(String, Value)> = store
        .fixed_ranges
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (id, snapshot) in ranges {
        let generation = prop(&snapshot, "titleGeneration");
        if truthy(&generation) {
            let accepted = synccontent_rs::port::accepts_session_titles(
                Value::Bool(server_titles_enabled),
                store
                    .sync_title_policies
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(undefined),
                generation,
            )
            .map(|v| truthy(&v))
            .expect("startup cleanup acceptsSessionTitles");
            if !accepted {
                let day = store
                    .devices
                    .get(&id)
                    .and_then(|d| get(d, "periodWindows"))
                    .and_then(|w| get(w, "today"))
                    .and_then(|t| get(t, "key"))
                    .cloned()
                    .unwrap_or_else(undefined);
                // The falsy fallback is `redact(...) || retire(...)` in the
                // original — a null return, not a throw. A throw (Err here)
                // crashes startup, so the Rust hub panics.
                let redacted = fixedrangesync_rs::port::redact_daily_range_snapshot(Some(vec![
                    snapshot.clone(),
                    day,
                ]))
                .expect("startup cleanup redactDailyRangeSnapshot");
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
