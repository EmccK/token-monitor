use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const MAX_JSON_BODY_BYTES: usize = 2 * 1024 * 1024;
const SYNC_PAYLOAD_MARGIN_BYTES: usize = 16 * 1024;
const SYNC_PAYLOAD_BUDGET_BYTES: usize = MAX_JSON_BODY_BYTES - SYNC_PAYLOAD_MARGIN_BYTES;
const LEGACY_SYNC_PAYLOAD_BUDGET_BYTES: usize = 1024 * 1024 - SYNC_PAYLOAD_MARGIN_BYTES;
const SYNC_HISTORY_COMPONENT_DAYS: i64 = 30;
const HISTORY_RECONCILE_MS: i64 = 15 * 60 * 1000;
const UPLOAD_HEADER: &str = "x-token-monitor-upload";
const UPLOAD_VERSION: &str = "1";
const FIXED_RANGE_HEADER: &str = "x-token-monitor-fixed-ranges";
const FIXED_RANGE_VERSION: &str = "1";

fn object(entries: &[(&str, Value)]) -> Value {
    let mut out = Map::new();
    for (key, value) in entries {
        out.insert((*key).to_string(), value.clone());
    }
    Value::Object(out)
}

fn without_key(value: &Value, omitted: &str) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let mut out = Map::new();
    for (key, item) in object {
        if key != omitted {
            out.insert(key.clone(), item.clone());
        }
    }
    Value::Object(out)
}

fn json_bytes(value: &Value) -> usize {
    jssemantics::stringify(value).len()
}

fn json_stringify(value: &Value) -> String {
    jssemantics::stringify(value)
}

fn strip_session_text(record: Value) -> Result<Value, String> {
    usage_rs::port::strip_session_text_from_device_record(Some(vec![
        record,
        object(&[("preserveSessionTitles", Value::Bool(false))]),
    ]))
}

fn strip_token_components(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let mut out = object.clone();
    for key in [
        "cacheReadTokens",
        "cacheWriteTokens",
        "outputTokens",
        "unclassifiedTokens",
        "tokenComponentsAvailable",
    ] {
        out.remove(key);
    }
    Value::Object(out)
}

fn strip_history_row_components(row: &Value) -> Value {
    let mut stripped = strip_token_components(row);
    if row.is_object() {
        for nested in ["perClient", "perModel"] {
            let mapped = row
                .get(nested)
                .and_then(Value::as_object)
                .map(|entries| {
                    entries
                        .iter()
                        .map(|(key, value)| (key.clone(), strip_token_components(value)))
                        .collect::<Map<_, _>>()
                })
                .unwrap_or_default();
            stripped[nested] = Value::Object(mapped);
        }
    }
    stripped
}

fn day_key_add_days(key: &str, delta: i64) -> String {
    let key = key.get(..10).unwrap_or(key);
    let Ok(date) = jiff::civil::Date::strptime("%Y-%m-%d", key) else {
        return String::new();
    };
    date.checked_add(jiff::Span::new().days(delta))
        .map(|date| date.to_string())
        .unwrap_or_default()
}

fn history_for_sync(history: &Value, period_windows: &Value) -> Value {
    let Some(daily) = history.get("daily").and_then(Value::as_array) else {
        return history.clone();
    };
    let latest_daily_key = daily.iter().fold(String::new(), |latest, row| {
        let key = row
            .get("date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .get(..10)
            .unwrap_or("")
            .to_string();
        if key > latest { key } else { latest }
    });
    let today_key = period_windows
        .get("today")
        .and_then(|today| today.get("key"))
        .and_then(Value::as_str)
        .unwrap_or(&latest_daily_key)
        .get(..10)
        .unwrap_or("")
        .to_string();
    let component_start = day_key_add_days(&today_key, -(SYNC_HISTORY_COMPONENT_DAYS - 1));
    if component_start.is_empty() {
        return history.clone();
    }
    let mut out = history.as_object().cloned().unwrap_or_default();
    out.insert(
        String::from("daily"),
        Value::Array(
            daily
                .iter()
                .map(|row| {
                    let date = row
                        .get("date")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .get(..10)
                        .unwrap_or("");
                    if date >= component_start.as_str() && date <= today_key.as_str() {
                        row.clone()
                    } else {
                        strip_history_row_components(row)
                    }
                })
                .collect(),
        ),
    );
    Value::Object(out)
}

fn history_without_token_components(history: &Value) -> Value {
    let Some(daily) = history.get("daily").and_then(Value::as_array) else {
        return history.clone();
    };
    let mut out = history.as_object().cloned().unwrap_or_default();
    out.insert(
        String::from("daily"),
        Value::Array(daily.iter().map(strip_history_row_components).collect()),
    );
    Value::Object(out)
}

fn history_for_upload(summary: &Value, strip_components: bool) -> Value {
    let mut history = history_for_sync(
        summary.get("history").unwrap_or(&Value::Null),
        summary.get("periodWindows").unwrap_or(&Value::Null),
    );
    if strip_components {
        history = history_without_token_components(&history);
    }
    if history
        .get("dailyTotals")
        .and_then(Value::as_array)
        .is_some()
        && let Some(object) = history.as_object_mut()
    {
        object.remove("dailyTotalsOmitted");
        if summary
            .get("dailySessionPeriods")
            .is_some_and(jssemantics::truthy)
            && object
                .get("summary")
                .and_then(|summary| summary.get("activeDaysComplete"))
                == Some(&Value::Bool(true))
        {
            let revision = history_key(object.get("dailyTotals").unwrap_or(&Value::Null));
            object.insert(String::from("dailyTotalsRevision"), Value::String(revision));
        }
    }
    history
}

fn sessions_without_project_metadata(sessions: &Value) -> Value {
    let Some(entries) = sessions.as_object() else {
        return sessions.clone();
    };
    let mut out = Map::new();
    for (key, session) in entries {
        if let Some(object) = session.as_object() {
            let mut copy = object.clone();
            for field in ["projectId", "project_id", "projectLabel", "project_label"] {
                copy.remove(field);
            }
            out.insert(key.clone(), Value::Object(copy));
        } else {
            out.insert(key.clone(), session.clone());
        }
    }
    Value::Object(out)
}

fn sessions_without_reasonix(sessions: &Value) -> Result<Value, String> {
    reasonixsessionguard_rs::port::filter_reasonix_synthetic_sessions(sessions.clone())
}

fn omit_history_daily_totals(payload: &mut Value) -> bool {
    let Some(count) = payload
        .get("history")
        .and_then(|history| history.get("dailyTotals"))
        .and_then(Value::as_array)
        .map(Vec::len)
    else {
        return false;
    };
    if let Some(history) = payload.get_mut("history").and_then(Value::as_object_mut) {
        let mut summary = history
            .get("summary")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        summary.insert(String::from("activeDaysComplete"), Value::Bool(false));
        history.insert(String::from("summary"), Value::Object(summary));
        history.insert(String::from("dailyTotalsOmitted"), Value::from(count));
        history.remove("dailyTotals");
        return true;
    }
    false
}

#[derive(Clone, Copy, Default)]
struct BuildOptions {
    omit_history: bool,
    omit_daily_totals: bool,
    omit_all_time_projects: bool,
    omit_history_token_components: bool,
    omit_model_throughput: bool,
}

fn set_session_omission(payload: &mut Value, period_name: &str, omitted: usize) {
    let mut next = payload
        .get("sessionDetailsOmitted")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if omitted > 0 {
        next.insert(period_name.to_string(), Value::from(omitted));
    } else {
        next.remove(period_name);
    }
    if next.is_empty() {
        payload
            .as_object_mut()
            .unwrap()
            .remove("sessionDetailsOmitted");
    } else {
        payload
            .as_object_mut()
            .unwrap()
            .insert(String::from("sessionDetailsOmitted"), Value::Object(next));
    }
}

fn set_period_project_omission(payload: &mut Value, period_name: &str, omitted: usize) {
    let mut next = payload
        .get("periodProjectsOmitted")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if omitted > 0 {
        next.insert(period_name.to_string(), Value::from(omitted));
    } else {
        next.remove(period_name);
    }
    if next.is_empty() {
        payload
            .as_object_mut()
            .unwrap()
            .remove("periodProjectsOmitted");
    } else {
        payload
            .as_object_mut()
            .unwrap()
            .insert(String::from("periodProjectsOmitted"), Value::Object(next));
    }
}

fn timestamp_ms(value: &Value) -> i64 {
    value
        .as_str()
        .and_then(|text| jssemantics::date_constructor_ms(&Value::String(text.to_string())))
        .unwrap_or(0)
}

fn session_timestamp(session: &Value) -> i64 {
    let value = session
        .get("lastUsedAt")
        .or_else(|| session.get("startedAt"))
        .cloned()
        .unwrap_or(Value::Null);
    timestamp_ms(&value)
}

fn recent_session_entries(sessions: &Value) -> Vec<(String, Value)> {
    let Some(entries) = sessions.as_object() else {
        return Vec::new();
    };
    let mut rows = entries
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Vec<_>>();
    rows.sort_by(|(left_key, left), (right_key, right)| {
        session_timestamp(right)
            .cmp(&session_timestamp(left))
            .then_with(|| {
                let right_tokens = right
                    .get("totalTokens")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let left_tokens = left
                    .get("totalTokens")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                right_tokens
                    .partial_cmp(&left_tokens)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| left_key.cmp(right_key))
    });
    rows
}

fn sessions_object(entries: &[(String, Value)], count: usize) -> Value {
    Value::Object(
        entries
            .iter()
            .take(count)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

fn project_entries(period: &Value) -> usize {
    period
        .get("projects")
        .and_then(Value::as_object)
        .map_or(0, Map::len)
}

fn fit_recent_session_entries(
    payload: &mut Value,
    period_name: &str,
    entries: &[(String, Value)],
    max_bytes: usize,
) {
    let mut low = 0;
    let mut high = entries.len();
    while low < high {
        let count = (low + high).div_ceil(2);
        if let Some(period) = payload.get_mut(period_name).and_then(Value::as_object_mut) {
            period.insert(String::from("sessions"), sessions_object(entries, count));
        }
        set_session_omission(payload, period_name, entries.len() - count);
        if json_bytes(payload) <= max_bytes {
            low = count;
        } else {
            high = count - 1;
        }
    }
    if let Some(period) = payload.get_mut(period_name).and_then(Value::as_object_mut) {
        period.insert(String::from("sessions"), sessions_object(entries, low));
    }
    set_session_omission(payload, period_name, entries.len() - low);
}

fn fit_period_sessions(payload: &mut Value, summary: &Value, period_name: &str, max_bytes: usize) {
    let entries = recent_session_entries(
        payload
            .get(period_name)
            .and_then(|period| period.get("sessions"))
            .unwrap_or(&Value::Null),
    );
    if entries.is_empty() {
        return;
    }
    if summary.get("projectsEnabled").and_then(Value::as_bool) != Some(false)
        && let Some(projects) = summary
            .get(period_name)
            .and_then(|period| period.get("projects"))
            .filter(|projects| projects.is_object())
        && let Some(period) = payload.get_mut(period_name).and_then(Value::as_object_mut)
    {
        period.insert(String::from("projects"), projects.clone());
    }
    fit_recent_session_entries(payload, period_name, &entries, max_bytes);
    if json_bytes(payload) > max_bytes
        && project_entries(payload.get(period_name).unwrap_or(&Value::Null)) > 0
    {
        let omitted = project_entries(payload.get(period_name).unwrap_or(&Value::Null));
        if let Some(period) = payload.get_mut(period_name).and_then(Value::as_object_mut) {
            period.remove("projects");
        }
        set_period_project_omission(payload, period_name, omitted);
        fit_recent_session_entries(payload, period_name, &entries, max_bytes);
    }
}

fn build_sync_payload(summary: &Value, options: BuildOptions) -> Result<Value, String> {
    if !summary.is_object() {
        return Ok(summary.clone());
    }
    let mut source = summary.as_object().cloned().unwrap_or_default();
    let limits =
        limitscore_rs::port::sync_limits(source.get("limits").cloned().unwrap_or(Value::Null))?;
    source.insert(String::from("limits"), limits);
    if let Some(all_time) = source.get("allTime").cloned() {
        source.insert(String::from("allTime"), without_key(&all_time, "sessions"));
    }
    if let Some(periods) = source.get("periods").cloned() {
        let mut periods_object = periods.as_object().cloned().unwrap_or_default();
        if let Some(all_time) = periods_object.get("allTime").cloned() {
            periods_object.insert(String::from("allTime"), without_key(&all_time, "sessions"));
        }
        source.insert(String::from("periods"), Value::Object(periods_object));
    }
    if options.omit_history {
        source.remove("history");
    }
    let stripped = strip_session_text(Value::Object(source))?;
    let mut payload = stripped
        .as_object()
        .cloned()
        .ok_or_else(|| String::from("stripSessionText did not return an object"))?;
    payload.remove("sessionTitleSyncGeneration");
    if !options.omit_history && summary.get("history").is_some_and(Value::is_object) {
        payload.insert(
            String::from("history"),
            history_for_upload(summary, options.omit_history_token_components),
        );
    }
    for key in [
        "nativeSessions",
        "nativeProjects",
        "nativeRanges",
        "nativeRangeWindows",
        "nativeRangeDays",
        "dailySessionPeriods",
        "allTimeProjectsOmitted",
        "allTimeProjectsIncomplete",
        "sessionDetailsOmitted",
        "periodProjectsOmitted",
        "codexLocalSessionKeys",
    ] {
        payload.remove(key);
    }
    let projects_enabled = summary.get("projectsEnabled").and_then(Value::as_bool) != Some(false);
    for period_name in ["today", "month"] {
        let Some(period) = payload.get(period_name).and_then(Value::as_object).cloned() else {
            continue;
        };
        let mut next = period;
        next.remove("projects");
        if let Some(sessions) = next.get("sessions").cloned() {
            let sessions = sessions_without_reasonix(&sessions)?;
            if !projects_enabled {
                next.insert(
                    String::from("sessions"),
                    sessions_without_project_metadata(&sessions),
                );
            } else {
                next.insert(String::from("sessions"), sessions);
            }
        }
        payload.insert(period_name.to_string(), Value::Object(next));
    }
    if let Some(all_time) = payload.get("allTime").and_then(Value::as_object).cloned() {
        let mut next = all_time;
        if !projects_enabled || (options.omit_all_time_projects && next.contains_key("projects")) {
            next.remove("projects");
            if options.omit_all_time_projects {
                payload.insert(String::from("allTimeProjectsOmitted"), Value::Bool(true));
            }
        }
        payload.insert(String::from("allTime"), Value::Object(next));
    }
    if options.omit_model_throughput {
        for period_name in ["today", "month", "allTime"] {
            if let Some(period) = payload.get_mut(period_name).and_then(Value::as_object_mut) {
                period.remove("modelThroughput");
            }
        }
    }
    let mut result = Value::Object(payload);
    if options.omit_daily_totals {
        omit_history_daily_totals(&mut result);
    }
    Ok(result)
}

fn any_model_throughput(payload: &Value) -> bool {
    ["today", "month", "allTime"].iter().any(|period| {
        payload
            .get(*period)
            .and_then(|period| period.get("modelThroughput"))
            .is_some_and(Value::is_object)
    })
}

fn serialize_sync_payload(
    summary: &Value,
    max_bytes: usize,
    mut options: BuildOptions,
) -> Result<(Value, String), String> {
    let mut payload = build_sync_payload(summary, options)?;
    let mut body = json_stringify(&payload);
    if body.len() > max_bytes
        && payload
            .get("history")
            .and_then(|history| history.get("dailyTotals"))
            .and_then(Value::as_array)
            .is_some()
    {
        options.omit_daily_totals = true;
        payload = build_sync_payload(summary, options)?;
        body = json_stringify(&payload);
    }
    if body.len() > max_bytes && any_model_throughput(&payload) {
        options.omit_model_throughput = true;
        payload = build_sync_payload(summary, options)?;
        body = json_stringify(&payload);
    }
    if body.len() > max_bytes
        && payload.get("history").is_some_and(Value::is_object)
        && !options.omit_history_token_components
    {
        options.omit_history_token_components = true;
        payload = build_sync_payload(summary, options)?;
        body = json_stringify(&payload);
    }
    if !options.omit_all_time_projects
        && body.len() > max_bytes
        && project_entries(payload.get("allTime").unwrap_or(&Value::Null)) > 0
    {
        options.omit_all_time_projects = true;
        payload = build_sync_payload(summary, options)?;
        body = json_stringify(&payload);
    }
    if body.len() > max_bytes {
        for period_name in ["month", "today"] {
            fit_period_sessions(&mut payload, summary, period_name, max_bytes);
            body = json_stringify(&payload);
            if body.len() <= max_bytes {
                break;
            }
        }
    }
    Ok((payload, body))
}

/// Budget-aware upload payload for the current agent shape. History ACK
/// reconciliation and delta ingest are implemented for the current shape;
/// fixed ranges and title negotiation remain upload-shell work ahead.
pub fn build_upload_payload(summary: &Value) -> Result<Value, String> {
    Ok(serialize_sync_payload(summary, SYNC_PAYLOAD_BUDGET_BYTES, BuildOptions::default())?.0)
}

async fn post_body(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    body: String,
    fixed_ranges: bool,
) -> Result<(reqwest::StatusCode, String), String> {
    let mut request = client
        .post(url)
        .header("content-type", "application/json")
        .header("x-token-monitor-response", "minimal")
        .header(UPLOAD_HEADER, UPLOAD_VERSION)
        .body(body);
    if fixed_ranges {
        request = request.header(FIXED_RANGE_HEADER, FIXED_RANGE_VERSION);
    }
    if !secret.is_empty() {
        request = request.header("authorization", format!("Bearer {secret}"));
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    let status = response.status();
    let text = response.text().await.map_err(|error| error.to_string())?;
    Ok((status, text))
}

#[derive(Clone)]
struct DeltaBaseline {
    revision: String,
    payload: Value,
}

#[derive(Default)]
pub struct SyncUploader {
    identity: Option<Vec<String>>,
    acknowledged_history: Option<(String, i64)>,
    delta_baseline: Option<DeltaBaseline>,
    fixed_range_key: Option<String>,
    fixed_range_revision: Option<String>,
    fixed_range_baseline: Option<Vec<Value>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// `crypto.randomUUID()`: 122 bits of randomness in the RFC 4122 layout, the
/// revision shape the hub accepts (`^[a-f0-9-]{16,64}$`). Same implementation
/// as the hub's own upload baselines.
fn uuid_v4() -> String {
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

fn history_key(history: &Value) -> String {
    let body = json_stringify(history);
    format!("{:x}", Sha256::digest(body.as_bytes()))
}

fn valid_upload_revision(value: Option<&Value>) -> Option<String> {
    let revision = value?.as_str()?;
    if !revision.is_empty() && revision.len() <= 128 {
        Some(revision.to_string())
    } else {
        None
    }
}

struct PostedUpload {
    payload: Value,
    status: reqwest::StatusCode,
    text: String,
}

fn row_key(row: &Value) -> Result<String, String> {
    fixedrangesync_rs::port::fixed_range_row_key(Some(vec![row.clone()]))?
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| String::from("fixed range row key is not a string"))
}

fn fixed_range_delta_pages(previous: &[Value], next: &[Value]) -> Result<Vec<Value>, String> {
    let Some(base) = previous.first() else {
        return Ok(next.to_vec());
    };
    let Some(index) = next.first() else {
        return Ok(next.to_vec());
    };
    let mut out = Vec::new();
    for page in next {
        let rows = page
            .get("rows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if rows.is_empty() {
            out.push(page.clone());
            continue;
        }
        let Some(name) = rows[0].get(0).and_then(Value::as_str) else {
            out.push(page.clone());
            continue;
        };
        let Some(old) = base.get("ranges").and_then(|ranges| ranges.get(name)) else {
            out.push(page.clone());
            continue;
        };
        let first_page = index
            .get("ranges")
            .and_then(|ranges| ranges.get(name))
            .and_then(|range| range.get("firstPage"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let page_number = page.get("page").and_then(Value::as_u64).unwrap_or(0);
        let offset = page_number.saturating_sub(first_page);
        if offset >= old.get("pageCount").and_then(Value::as_u64).unwrap_or(0) {
            out.push(page.clone());
            continue;
        }
        let base_page = old.get("firstPage").and_then(Value::as_u64).unwrap_or(0) + offset;
        let Some(base_rows) = previous
            .get(base_page as usize)
            .and_then(|entry| entry.get("rows"))
            .and_then(Value::as_array)
        else {
            out.push(page.clone());
            continue;
        };
        let mut old_rows = Vec::new();
        for row in base_rows {
            old_rows.push((row_key(row)?, json_stringify(row)));
        }
        let mut upsert = Vec::new();
        for row in &rows {
            let key = row_key(row)?;
            let serialized = json_stringify(row);
            if let Some(position) = old_rows.iter().position(|(old_key, _)| *old_key == key) {
                if old_rows[position].1 != serialized {
                    upsert.push(row.clone());
                }
                old_rows.remove(position);
            } else {
                upsert.push(row.clone());
            }
        }
        let mut fields = page.as_object().cloned().unwrap_or_default();
        fields.remove("rows");
        fields.insert(
            String::from("delta"),
            serde_json::json!({
                "baseRevision": base.get("revision").cloned().unwrap_or(Value::Null),
                "basePage": base_page,
                "upsert": upsert,
                "remove": old_rows.into_iter().map(|(key, _)| key).collect::<Vec<_>>(),
            }),
        );
        let candidate = Value::Object(fields);
        out.push(if json_bytes(&candidate) < json_bytes(page) {
            candidate
        } else {
            page.clone()
        });
    }
    Ok(out)
}

fn fixed_range_index_delta(pages: &[Value], previous: &[Value]) -> Result<Vec<Value>, String> {
    let (Some(base), Some(first)) = (previous.first(), pages.first()) else {
        return Ok(pages.to_vec());
    };
    let Some(ranges) = first.get("ranges").cloned() else {
        return Ok(pages.to_vec());
    };
    let patch = hubdelta_rs::port::stats_patch(
        base.get("ranges").cloned().unwrap_or(Value::Null),
        ranges.clone(),
    )?;
    let mut fields = first.as_object().cloned().unwrap_or_default();
    fields.remove("ranges");
    fields.insert(String::from("indexDelta"), serde_json::json!({"baseRevision": base.get("revision").cloned().unwrap_or(Value::Null),"patch": patch}));
    let candidate = Value::Object(fields);
    let result = if patch.as_array().map_or(0, Vec::len) <= 20000
        && json_bytes(&candidate) < json_bytes(first)
    {
        let mut out = vec![candidate];
        out.extend(pages.iter().skip(1).cloned());
        out
    } else {
        pages.to_vec()
    };
    Ok(result)
}

fn fixed_range_batches(pages: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    let mut batch: Vec<String> = Vec::new();
    let mut bytes = "{\"pages\":[]}".len();
    for page in pages {
        let body = json_stringify(page);
        let size = body.len();
        if !batch.is_empty() && bytes + 1 + size > MAX_JSON_BODY_BYTES {
            out.push(if batch.len() == 1 {
                batch[0].clone()
            } else {
                format!("{{\"pages\":[{}]}}", batch.join(","))
            });
            batch.clear();
            bytes = "{\"pages\":[]}".len();
        }
        bytes += size + usize::from(!batch.is_empty());
        batch.push(body);
    }
    if !batch.is_empty() {
        out.push(if batch.len() == 1 {
            batch[0].clone()
        } else {
            format!("{{\"pages\":[{}]}}", batch.join(","))
        });
    }
    out
}

fn daily_range_batches(pages: &[Value]) -> Vec<String> {
    let Some(first_page) = pages.first() else {
        return Vec::new();
    };
    let revision = first_page.get("revision").cloned().unwrap_or(Value::Null);
    let observed_at = first_page.get("observedAt").cloned().unwrap_or(Value::Null);
    let title_generation = first_page.get("sessionTitleSyncGeneration").cloned();
    let base_revision = pages
        .iter()
        .find_map(|page| page.get("delta"))
        .and_then(|delta| delta.get("baseRevision"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut out = Vec::new();
    let mut first = 0u64;
    let mut bodies: Vec<String> = Vec::new();
    let prefix = |first: u64| {
        let mut object = serde_json::Map::new();
        object.insert(String::from("revision"), revision.clone());
        object.insert(String::from("observedAt"), observed_at.clone());
        if let Some(title) = &title_generation {
            object.insert(String::from("sessionTitleSyncGeneration"), title.clone());
        }
        object.insert(String::from("firstPage"), Value::from(first));
        if let Some(base) = &base_revision {
            object.insert(String::from("baseRevision"), Value::String(base.clone()));
        }
        let mut text = json_stringify(&Value::Object(object));
        text.pop();
        text.push_str(",\"pages\":[");
        text
    };
    let mut bytes = prefix(first).len() + "]}".len();
    for page in pages {
        let page_number = page.get("page").and_then(Value::as_u64).unwrap_or(0);
        let mut entry = page.as_object().cloned().unwrap_or_default();
        entry.remove("page");
        entry.remove("revision");
        entry.remove("observedAt");
        entry.remove("sessionTitleSyncGeneration");
        let unchanged = !entry.contains_key("ranges")
            && !entry.contains_key("indexDelta")
            && entry
                .get("delta")
                .and_then(Value::as_object)
                .is_some_and(|delta| {
                    delta.get("baseRevision").and_then(Value::as_str) == base_revision.as_deref()
                        && delta
                            .get("upsert")
                            .and_then(Value::as_array)
                            .is_some_and(Vec::is_empty)
                        && delta
                            .get("remove")
                            .and_then(Value::as_array)
                            .is_some_and(Vec::is_empty)
                });
        let body_value = if unchanged {
            entry
                .get("delta")
                .and_then(|delta| delta.get("basePage"))
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            Value::Object(entry)
        };
        let body = json_stringify(&body_value);
        let size = body.len();
        if !bodies.is_empty() && bytes + 1 + size > MAX_JSON_BODY_BYTES {
            out.push(format!("{}{}]}}", prefix(first), bodies.join(",")));
            first = page_number;
            bodies.clear();
            bytes = prefix(first).len() + "]}".len();
        }
        bytes += size + usize::from(!bodies.is_empty());
        bodies.push(body);
    }
    if !bodies.is_empty() {
        out.push(format!("{}{}]}}", prefix(first), bodies.join(",")));
    }
    out
}

const FIXED_RANGE_ROW_BUDGET_ERROR: &str = "fixed range detail row exceeds page budget";

fn fixed_range_full_pages(record: &Value) -> Result<Option<Vec<Value>>, String> {
    let encoded = match fixedrangesync_rs::port::encode_fixed_range_snapshot(Some(vec![
        record.clone(),
        serde_json::json!({"maxPageBytes":512*1024,"preserveSessionTitles":false}),
    ])) {
        Ok(encoded) => encoded,
        Err(error)
            if error == FIXED_RANGE_ROW_BUDGET_ERROR
                && record
                    .get("dailySessionPeriods")
                    .is_some_and(Value::is_object) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let ranges = encoded
        .get("ranges")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let encoded_pages = encoded
        .get("pages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let daily = record
        .get("dailySessionPeriods")
        .is_some_and(Value::is_object);
    if ranges.is_empty() || encoded_pages.len() > if daily { 64 } else { 32 } {
        return Ok(None);
    }
    let rows_pages = if encoded_pages.is_empty() {
        vec![Value::Array(vec![])]
    } else {
        encoded_pages
    };
    let revision = uuid_v4();
    let total_pages =
        if rows_pages.len() == 1 && rows_pages[0].as_array().is_some_and(|rows| rows.is_empty()) {
            0
        } else {
            rows_pages.len()
        };
    let mut full = Vec::new();
    for (page, rows) in rows_pages.iter().enumerate() {
        let mut body = serde_json::json!({
            "observedAt": record.get("updatedAt").cloned().unwrap_or(Value::Null),
            "revision": revision,
            "page": page,
            "rows": rows,
        });
        if page == 0 {
            body["ranges"] = Value::Object(ranges.clone());
            body["totalPages"] = serde_json::json!(total_pages);
        }
        full.push(body);
    }
    Ok(Some(full))
}

async fn send_fixed_range_bodies(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    bodies: Vec<String>,
) -> Result<u16, String> {
    for body in bodies {
        let mut request = client
            .put(url)
            .header("content-type", "application/json")
            .body(body);
        if !secret.is_empty() {
            request = request.header("authorization", format!("Bearer {secret}"));
        }
        let response = request.send().await.map_err(|error| error.to_string())?;
        if response.status().is_success() {
            let text = response.text().await.map_err(|error| error.to_string())?;
            if serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| value.get("complete").and_then(Value::as_bool))
                == Some(true)
            {
                return Ok(200);
            }
        } else {
            let status = response.status().as_u16();
            let _ = response.text().await;
            if [400, 404, 405, 409, 413].contains(&status) {
                return Ok(status);
            }
            return Err(format!("Fixed range upload failed ({status})"));
        }
    }
    Ok(0)
}

#[allow(clippy::too_many_arguments)]
async fn upload_fixed_range_version(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    record: &Value,
    previous: &[Value],
    batch_supported: bool,
    index_delta_supported: bool,
) -> Result<Option<Vec<Value>>, String> {
    let Some(mut full) = fixed_range_full_pages(record)? else {
        return Ok(None);
    };
    let row_pages = fixed_range_delta_pages(previous, &full)?;
    let pages = if index_delta_supported {
        fixed_range_index_delta(&row_pages, previous)?
    } else {
        row_pages
    };
    let has_delta = pages
        .iter()
        .any(|page| page.get("delta").is_some() || page.get("indexDelta").is_some());
    let daily = record
        .get("dailySessionPeriods")
        .is_some_and(Value::is_object);
    let bodies = if batch_supported && daily {
        daily_range_batches(&pages)
    } else if batch_supported && has_delta {
        fixed_range_batches(&pages)
    } else {
        pages.iter().map(json_stringify).collect::<Vec<_>>()
    };
    let mut status = send_fixed_range_bodies(client, url, secret, bodies).await?;
    if [400, 409, 413].contains(&status) && has_delta {
        // A new revision abandons any pages staged before the baseline was rejected.
        let revision = uuid_v4();
        for page in &mut full {
            page["revision"] = Value::String(revision.clone());
        }
        let bodies = full.iter().map(json_stringify).collect::<Vec<_>>();
        status = send_fixed_range_bodies(client, url, secret, bodies).await?;
    }
    Ok((status == 200).then_some(full))
}

fn json_one(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64) == Some(1.0)
}

fn daily_session_ranges_requested(ack: &Value, summary: &Value) -> bool {
    json_one(ack.get("dailySessionRanges"))
        && summary
            .get("dailySessionPeriods")
            .is_some_and(jssemantics::truthy)
}

fn fixed_ranges_acknowledged(ack: &Value, summary: &Value) -> bool {
    ack.get("ok") == Some(&Value::Bool(true))
        && json_one(ack.get("fixedRanges"))
        && ack.get("deviceId") == summary.get("deviceId")
        && summary.get("nativeRanges").is_some_and(Value::is_object)
}

fn urlencoding_simple(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

async fn post_compact_ingest(
    ingest_url: &str,
    secret: &str,
    summary: &Value,
    payload: &Value,
    baseline: &DeltaBaseline,
) -> Result<Option<(reqwest::StatusCode, String)>, String> {
    let original = history_for_sync(
        summary.get("history").unwrap_or(&Value::Null),
        summary.get("periodWindows").unwrap_or(&Value::Null),
    );
    let Some(original_object) = original.as_object() else {
        return Ok(None);
    };
    if original_object
        .get("summary")
        .and_then(|summary| summary.get("activeDaysComplete"))
        != Some(&Value::Bool(true))
        || !original_object
            .get("dailyTotals")
            .is_some_and(Value::is_array)
    {
        return Ok(None);
    }

    let mut compact = payload.as_object().cloned().unwrap_or_default();
    for period_name in ["today", "month"] {
        let mut period = compact
            .get(period_name)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        period.remove("sessions");
        compact.insert(String::from(period_name), Value::Object(period));
    }
    let mut history = payload
        .get("history")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    history.remove("dailyTotalsOmitted");
    history.insert(
        String::from("dailyTotals"),
        original_object
            .get("dailyTotals")
            .cloned()
            .unwrap_or(Value::Null),
    );
    let mut history_summary = history
        .get("summary")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    history_summary.insert(String::from("activeDaysComplete"), Value::Bool(true));
    history.insert(String::from("summary"), Value::Object(history_summary));
    compact.insert(String::from("history"), Value::Object(history));

    let patch = hubdelta_rs::port::stats_patch(baseline.payload.clone(), Value::Object(compact))?;
    let mut envelope = Map::new();
    if let Some(device_id) = summary.get("deviceId") {
        envelope.insert(String::from("deviceId"), device_id.clone());
    }
    envelope.insert(
        String::from("baseRevision"),
        Value::String(baseline.revision.clone()),
    );
    envelope.insert(String::from("patch"), patch);
    let body = json_stringify(&Value::Object(envelope));
    if body.len() > MAX_JSON_BODY_BYTES {
        return Ok(None);
    }

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| error.to_string())?;
    let mut request = client
        .post(format!("{ingest_url}/compact"))
        .header("content-type", "application/json")
        .header("x-token-monitor-response", "minimal")
        .header(FIXED_RANGE_HEADER, FIXED_RANGE_VERSION)
        .body(body);
    if !secret.is_empty() {
        request = request.header("authorization", format!("Bearer {secret}"));
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    let status = response.status();
    let text = response.text().await.map_err(|error| error.to_string())?;
    Ok(status.is_success().then_some((status, text)))
}

impl SyncUploader {
    fn reset(&mut self) {
        self.clear_ingest_confirmation();
        self.fixed_range_key = None;
        self.fixed_range_revision = None;
        self.fixed_range_baseline = None;
    }

    fn clear_ingest_confirmation(&mut self) {
        self.acknowledged_history = None;
        self.delta_baseline = None;
    }

    fn bind(&mut self, url: &str, secret: &str, summary: &Value) {
        let authorization = if secret.is_empty() {
            String::new()
        } else {
            format!("Bearer {secret}")
        };
        let identity = vec![
            url.to_string(),
            summary
                .get("deviceId")
                .or_else(|| summary.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            authorization,
            String::new(),
        ];
        if self.identity.as_ref() != Some(&identity) {
            self.reset();
            self.identity = Some(identity);
        }
    }

    pub async fn post_usage(
        &mut self,
        hub_url: &str,
        secret: &str,
        summary: &Value,
    ) -> Result<Value, String> {
        let url = format!("{}/api/ingest", hub_url.trim_end_matches('/'));
        self.bind(&url, secret, summary);
        let result = self.post_usage_inner(&url, secret, summary).await;
        if result.is_err() {
            self.clear_ingest_confirmation();
        }
        result
    }

    async fn post_usage_inner(
        &mut self,
        url: &str,
        secret: &str,
        summary: &Value,
    ) -> Result<Value, String> {
        let started_at = now_ms();
        let mut options = BuildOptions::default();
        if self.delta_baseline.is_none()
            && let Some((key, at)) = &self.acknowledged_history
            && started_at >= *at
            && started_at - *at < HISTORY_RECONCILE_MS
            && summary
                .as_object()
                .is_some_and(|object| object.contains_key("history"))
            && history_key(&history_for_upload(summary, false)) == *key
        {
            options.omit_history = true;
        }
        let posted = self
            .post_serialized(url, secret, summary, options, SYNC_PAYLOAD_BUDGET_BYTES)
            .await?;
        let ack = if posted.status.is_success() {
            serde_json::from_str::<Value>(&posted.text).ok()
        } else {
            None
        };
        self.remember(&posted, ack.as_ref(), summary, started_at);
        let mut fixed_range_ready = false;
        if posted.status.is_success()
            && ack
                .as_ref()
                .is_some_and(|ack| fixed_ranges_acknowledged(ack, summary))
        {
            match self
                .upload_fixed_ranges(url, secret, summary, ack.as_ref())
                .await
            {
                Ok(ready) => fixed_range_ready = ready,
                Err(error) => eprintln!("fixed range upload deferred: {error}"),
            }
        }

        let mut response_status = posted.status;
        let mut response_text = posted.text.clone();
        let daily = ack
            .as_ref()
            .is_some_and(|ack| daily_session_ranges_requested(ack, summary));
        let history_retained = ack
            .as_ref()
            .and_then(|ack| ack.get("historyCalendarRetained"))
            == Some(&Value::Bool(true));
        let daily_totals_omitted = posted
            .payload
            .get("history")
            .and_then(|history| history.get("dailyTotalsOmitted"))
            .map(jssemantics::to_number)
            .is_some_and(|count| count > 0.0);
        if daily
            && fixed_range_ready
            && !history_retained
            && daily_totals_omitted
            && let Some(baseline) = self.delta_baseline.clone()
        {
            match post_compact_ingest(url, secret, summary, &posted.payload, &baseline).await {
                Ok(Some((status, text))) => {
                    response_status = status;
                    response_text = text;
                }
                Ok(None) => {}
                Err(error) => eprintln!("compact ingest deferred: {error}"),
            }
        }

        if !posted.status.is_success() {
            return Err(format!(
                "Hub responded {}: {}",
                posted.status.as_u16(),
                posted.text.chars().take(300).collect::<String>()
            ));
        }
        if response_status.is_success() {
            Ok(serde_json::from_str(&response_text).unwrap_or(Value::Null))
        } else {
            Ok(ack.unwrap_or(Value::Null))
        }
    }

    async fn post_serialized(
        &mut self,
        url: &str,
        secret: &str,
        summary: &Value,
        options: BuildOptions,
        max_bytes: usize,
    ) -> Result<PostedUpload, String> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        let (payload, body) = serialize_sync_payload(summary, max_bytes, options)?;
        let fixed_ranges = summary.get("nativeRanges").is_some_and(Value::is_object);
        let (mut status, mut text) = self
            .send_body(&client, url, secret, &body, fixed_ranges)
            .await?;
        let mut final_payload = payload;
        if status == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
            let (reduced_payload, reduced) = serialize_sync_payload(
                summary,
                LEGACY_SYNC_PAYLOAD_BUDGET_BYTES,
                BuildOptions {
                    omit_history_token_components: true,
                    omit_all_time_projects: true,
                    omit_model_throughput: true,
                    ..options
                },
            )?;
            if reduced != body {
                (status, text) = self
                    .send_body(&client, url, secret, &reduced, fixed_ranges)
                    .await?;
                final_payload = reduced_payload;
            }
        }
        Ok(PostedUpload {
            payload: final_payload,
            status,
            text,
        })
    }

    async fn send_body(
        &mut self,
        client: &reqwest::Client,
        url: &str,
        secret: &str,
        body: &str,
        fixed_ranges: bool,
    ) -> Result<(reqwest::StatusCode, String), String> {
        if let Some(baseline) = self.delta_baseline.clone() {
            let next: Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
            let patch = hubdelta_rs::port::stats_patch(baseline.payload.clone(), next)?;
            let device_id = baseline
                .payload
                .get("deviceId")
                .or_else(|| baseline.payload.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let delta_body = json_stringify(&serde_json::json!({
                "deviceId": device_id,
                "baseRevision": baseline.revision,
                "patch": patch,
            }));
            if delta_body.len() < body.len() {
                let (status, text) = post_body(
                    client,
                    &format!("{url}/delta"),
                    secret,
                    delta_body,
                    fixed_ranges,
                )
                .await?;
                if ![400, 404, 405, 409, 413].contains(&status.as_u16()) {
                    return Ok((status, text));
                }
                self.delta_baseline = None;
            }
        }
        post_body(client, url, secret, body.to_string(), fixed_ranges).await
    }

    async fn upload_fixed_ranges(
        &mut self,
        ingest_url: &str,
        secret: &str,
        summary: &Value,
        ack: Option<&Value>,
    ) -> Result<bool, String> {
        let daily = ack.is_some_and(|ack| daily_session_ranges_requested(ack, summary));
        let key = json_stringify(&serde_json::json!([
            summary.get("updatedAt").cloned().unwrap_or(Value::Null),
            // Title negotiation is not part of the current headless slice; JS
            // JSON.stringify turns its absent generation into null here.
            Value::Null,
            summary.get("projectsEnabled").and_then(Value::as_bool) != Some(false),
            summary
                .get("nativeRangeWindows")
                .cloned()
                .unwrap_or(Value::Null),
            daily,
        ]));
        let ack_has_revision = ack
            .and_then(Value::as_object)
            .is_some_and(|object| object.contains_key("fixedRangeRevision"));
        let ack_revision = ack
            .and_then(|ack| ack.get("fixedRangeRevision"))
            .and_then(Value::as_str);
        let revision_confirmed = !ack_has_revision
            || match (ack_revision, self.fixed_range_revision.as_deref()) {
                (Some(ack), Some(committed)) => ack == committed,
                _ => false,
            };
        if self.fixed_range_key.as_deref() == Some(key.as_str()) && revision_confirmed {
            return Ok(true);
        }
        let mut record = summary.clone();
        if !daily && let Value::Object(object) = &mut record {
            object.remove("dailySessionPeriods");
        }
        let previous = if json_one(ack.and_then(|ack| ack.get("fixedRangeDelta"))) {
            self.fixed_range_baseline.clone().unwrap_or_default()
        } else {
            Vec::new()
        };
        let batch_supported = json_one(ack.and_then(|ack| ack.get("fixedRangeBatch")));
        let index_delta_supported = json_one(ack.and_then(|ack| ack.get("fixedRangeIndexDelta")));
        let base = ingest_url
            .strip_suffix("/api/ingest")
            .unwrap_or(ingest_url)
            .trim_end_matches('/');
        let device_id = summary
            .get("deviceId")
            .or_else(|| summary.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let url = format!(
            "{base}/api/fixed-ranges?deviceId={}",
            urlencoding_simple(device_id)
        );
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        let mut committed = upload_fixed_range_version(
            &client,
            &url,
            secret,
            &record,
            &previous,
            batch_supported,
            index_delta_supported,
        )
        .await?;
        let mut ready = committed.is_some();
        if committed.is_none() && daily {
            // The compatibility retry intentionally starts from an empty
            // baseline and uses individual legacy pages. Reusing daily deltas,
            // an index delta, or a daily batch envelope here would mix formats.
            ready = false;
            let mut legacy = summary.clone();
            if let Value::Object(object) = &mut legacy {
                object.remove("dailySessionPeriods");
            }
            committed =
                upload_fixed_range_version(&client, &url, secret, &legacy, &[], false, false)
                    .await?;
        }
        if let Some(full) = committed {
            self.fixed_range_baseline = if json_one(ack.and_then(|ack| ack.get("fixedRangeDelta")))
            {
                Some(full.clone())
            } else {
                None
            };
            if ready {
                self.fixed_range_key = Some(key);
                self.fixed_range_revision = if self.fixed_range_baseline.is_some() {
                    full.first()
                        .and_then(|page| page.get("revision"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                } else {
                    // Without a delta-capable Hub the client retains no page
                    // baseline. JS therefore cannot confirm an acknowledged
                    // revision and must publish again when the Hub reports one.
                    None
                };
            } else {
                // A legacy compatibility commit is useful as the Hub's actual
                // baseline, but it is not confirmation of the daily key. The
                // next ingest retries the daily publication, exactly as the
                // shared JS uploader does by leaving acknowledgedFixedRangeAt
                // null.
                self.fixed_range_key = None;
                self.fixed_range_revision = None;
            }
        }
        Ok(ready)
    }

    fn remember(
        &mut self,
        posted: &PostedUpload,
        ack: Option<&Value>,
        summary: &Value,
        started_at: i64,
    ) {
        let device_id = summary
            .get("deviceId")
            .or_else(|| summary.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let valid = ack.is_some_and(|ack| {
            ack.get("ok").and_then(Value::as_bool) == Some(true)
                && ack.get("deviceId").and_then(Value::as_str) == Some(device_id)
        });
        if !valid {
            self.clear_ingest_confirmation();
            return;
        }
        self.delta_baseline = ack
            .and_then(|ack| ack.get("upload"))
            .filter(|upload| json_one(upload.get("version")))
            .and_then(|upload| valid_upload_revision(upload.get("revision")))
            .map(|revision| DeltaBaseline {
                revision,
                payload: posted.payload.clone(),
            });
        if posted
            .payload
            .as_object()
            .is_some_and(|payload| payload.contains_key("history"))
        {
            self.acknowledged_history = Some((history_key(&posted.payload["history"]), started_at));
        }
    }
}

pub async fn post_usage(hub_url: &str, secret: &str, summary: &Value) -> Result<Value, String> {
    let mut uploader = SyncUploader::default();
    uploader.post_usage(hub_url, secret, summary).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn upload_payload_removes_all_time_sessions_and_local_fields() {
        let summary = serde_json::json!({
            "deviceId": "d",
            "nativeRanges": {"x": 1},
            "nativeRangeDays": {"2026-11-27": {"sessions": {}}},
            "dailySessionPeriods": {"2026-11-27": {"sessions": {}}},
            "allTime": {"totalTokens": 2, "sessions": {"a": {"title": "secret"}}, "projects": {"repo": {"tokens": 2}}},
            "today": {"sessions": {"a": {"title": "secret", "totalTokens": 1}}, "projects": {"repo": {"tokens": 1}}},
            "month": {"sessions": {}, "projects": {"repo": {"tokens": 1}}}
        });
        let payload = build_upload_payload(&summary).unwrap();
        assert!(payload["allTime"].get("sessions").is_none());
        assert!(payload["allTime"].get("projects").is_some());
        assert!(payload["today"].get("projects").is_none());
        assert!(payload["month"].get("projects").is_none());
        assert!(payload.get("nativeRanges").is_none());
        assert!(payload.get("nativeRangeDays").is_none());
        assert!(payload.get("dailySessionPeriods").is_none());
        assert!(payload["today"]["sessions"]["a"].get("title").is_none());
    }

    #[test]
    fn fixed_range_snapshot_encoder_emits_page_rows() {
        let summary = serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-11-28T00:00:00.000Z",
            "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
            "nativeRanges":{"week":{"totalTokens":2,"sessions":{"claude:s":{"client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28"}},"projects":{},"clients":{}}}
        });
        let encoded = fixedrangesync_rs::port::encode_fixed_range_snapshot(Some(vec![
            summary,
            serde_json::json!({"maxPageBytes":512*1024,"preserveSessionTitles":false}),
        ]))
        .unwrap();
        assert!(encoded["ranges"]["week"]["firstPage"].is_number());
        assert!(
            encoded["pages"]
                .as_array()
                .is_some_and(|pages| !pages.is_empty())
        );
    }

    #[test]
    fn fixed_range_wire_indexes_and_page_rows_use_deterministic_range_order() {
        let period = |name: &str| {
            serde_json::json!({
                "totalTokens": 1,
                "clients": {},
                "projects": {},
                "sessions": {format!("claude:s-{name}"): {"client":"claude","sessionId":format!("s-{name}"),"totalTokens":1,"costUsd":0,"model":"m","date":"2026-10-31"}}
            })
        };
        let mut daily_periods = serde_json::Map::new();
        daily_periods.insert(String::from("2026-10-31"), period("2026-10-31"));
        daily_periods.insert(String::from("2026-10-29"), period("2026-10-29"));
        daily_periods.insert(String::from("2026-10-30"), period("2026-10-30"));
        let encoded_daily = fixedrangesync_rs::port::encode_fixed_range_snapshot(Some(vec![
            serde_json::json!({
                "projectsEnabled": false,
                "dailySessionPeriods": Value::Object(daily_periods)
            }),
            serde_json::json!({"maxPageBytes":512*1024,"preserveSessionTitles":false}),
        ]))
        .unwrap();
        assert_eq!(
            encoded_daily["ranges"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>(),
            vec!["2026-10-29", "2026-10-30", "2026-10-31"]
        );
        let daily_row_order: Vec<_> = encoded_daily["pages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|page| page.as_array().unwrap().iter())
            .map(|row| row[0].as_str().unwrap().to_string())
            .collect();
        assert_eq!(daily_row_order, ["2026-10-29", "2026-10-30", "2026-10-31"]);

        let mut ranges = serde_json::Map::new();
        let mut windows = serde_json::Map::new();
        for (name, start, end) in [
            ("week", "2026-10-26", "2026-10-31"),
            ("yesterday", "2026-10-30", "2026-10-30"),
            ("last30", "2026-10-02", "2026-10-31"),
            ("last7", "2026-10-25", "2026-10-31"),
        ] {
            windows.insert(name.into(), serde_json::json!({"start":start,"end":end}));
            ranges.insert(name.into(), period(name));
        }
        let encoded_legacy = fixedrangesync_rs::port::encode_fixed_range_snapshot(Some(vec![
            serde_json::json!({
                "projectsEnabled": false,
                "nativeRangeWindows": Value::Object(windows),
                "nativeRanges": Value::Object(ranges)
            }),
            serde_json::json!({"maxPageBytes":512*1024,"preserveSessionTitles":false}),
        ]))
        .unwrap();
        assert_eq!(
            encoded_legacy["ranges"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>(),
            vec!["yesterday", "week", "last7", "last30"]
        );
        let legacy_row_order: Vec<_> = encoded_legacy["pages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|page| page.as_array().unwrap().iter())
            .map(|row| row[0].as_str().unwrap().to_string())
            .collect();
        assert_eq!(legacy_row_order, ["yesterday", "week", "last7", "last30"]);
    }

    #[test]
    fn fixed_range_delta_pages_report_changed_and_removed_rows_in_order() {
        let row = |key: String, tokens| serde_json::json!(["week", "claude", key, {"totalTokens": tokens, "padding": "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}]);
        let mut base_rows = vec![row("a".into(), 1)];
        let mut next_rows = vec![row("a".to_string(), 3)];
        for index in 0..20 {
            base_rows.push(row(format!("keep{index}"), 2));
            next_rows.push(row(format!("keep{index}"), 2));
        }
        for index in 0..20 {
            base_rows.push(row(format!("gone{index}"), 2));
        }
        let previous = vec![
            serde_json::json!({"revision":"base-rev","ranges":{"week":{"firstPage":0,"pageCount":1}},"rows":base_rows}),
        ];
        let next = vec![
            serde_json::json!({"revision":"next-rev","page":0,"ranges":{"week":{"firstPage":0,"pageCount":1}},"rows":next_rows}),
        ];
        let delta = fixed_range_delta_pages(&previous, &next).unwrap();
        assert_eq!(delta[0]["delta"]["baseRevision"], "base-rev");
        assert_eq!(delta[0]["delta"]["upsert"].as_array().unwrap().len(), 1);
        assert_eq!(delta[0]["delta"]["remove"].as_array().unwrap().len(), 20);
        assert_eq!(
            delta[0]["delta"]["remove"][0],
            serde_json::json!("[\"week\",\"claude\",\"gone0\"]")
        );
    }

    #[test]
    fn fixed_range_index_delta_uses_stats_patch_when_smaller() {
        let mut base_ranges = serde_json::Map::new();
        let mut next_ranges = serde_json::Map::new();
        for index in 0..80 {
            let name = if index == 0 {
                "week".to_string()
            } else {
                format!("2026-10-{:02}", index % 28 + 1)
            };
            base_ranges.insert(name.clone(), serde_json::json!({"start":"2026-10-01","end":"2026-10-01","firstPage":index,"pageCount":1}));
            next_ranges.insert(name, serde_json::json!({"start":"2026-10-01","end":"2026-10-01","firstPage":index,"pageCount":1}));
        }
        next_ranges.insert("week".into(), serde_json::json!({"start":"2026-10-01","end":"2026-10-01","firstPage":0,"pageCount":2}));
        let previous = vec![serde_json::json!({"revision":"base","ranges":base_ranges})];
        let pages = vec![serde_json::json!({"revision":"next","ranges":next_ranges,"rows":[]})];
        let out = fixed_range_index_delta(&pages, &previous).unwrap();
        assert_eq!(out[0]["indexDelta"]["baseRevision"], "base");
        assert!(out[0].get("ranges").is_none());
    }

    #[test]
    fn old_history_rows_strip_token_components() {
        let summary = serde_json::json!({
            "periodWindows": {"today": {"key": "2026-11-28"}},
            "history": {"daily": [
                {"date":"2026-11-28","tokens":1,"cacheReadTokens":2,"perClient":{"a":{"tokens":1,"cacheReadTokens":2}}},
                {"date":"2026-10-01","tokens":1,"cacheReadTokens":2,"perClient":{"a":{"tokens":1,"cacheReadTokens":2}}}
            ]}
        });
        let payload = build_upload_payload(&summary).unwrap();
        assert_eq!(payload["history"]["daily"][0]["cacheReadTokens"], 2);
        assert!(
            payload["history"]["daily"][1]
                .get("cacheReadTokens")
                .is_none()
        );
        assert!(
            payload["history"]["daily"][1]["perClient"]["a"]
                .get("cacheReadTokens")
                .is_none()
        );
    }

    struct TestRequest {
        path: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl TestRequest {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        }
    }

    fn read_http_request_full(stream: &mut std::net::TcpStream) -> TestRequest {
        use std::io::Read;
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0, "connection closed before headers");
            bytes.extend_from_slice(&chunk[..read]);
        };
        let head = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
        let path = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .to_string();
        let mut length = None;
        let mut headers = Vec::new();
        for line in head.lines().skip(1) {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            if name == "content-length" {
                length = Some(value.parse::<usize>().unwrap());
            }
            headers.push((name, value));
        }
        let length = length.unwrap();
        while bytes.len() < header_end + length {
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0, "connection closed before body");
            bytes.extend_from_slice(&chunk[..read]);
        }
        TestRequest {
            path,
            headers,
            body: String::from_utf8(bytes[header_end..header_end + length].to_vec()).unwrap(),
        }
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
        let request = read_http_request_full(stream);
        (request.path, request.body)
    }

    fn write_test_response(stream: &mut std::net::TcpStream, status: &str, body: &str) {
        write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    }

    #[tokio::test]
    async fn second_upload_uses_delta_when_smaller() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for revision in ["r1", "r2"] {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                requests.push((path, body));
                let response = format!(
                    "{{\"ok\":true,\"deviceId\":\"d\",\"upload\":{{\"version\":1,\"revision\":\"{revision}\"}}}}"
                );
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    response.len(),
                    response
                )
                .unwrap();
            }
            requests
        });
        let hub = format!("http://{address}");
        let padding = "x".repeat(4000);
        let mut uploader = SyncUploader::default();
        for tokens in [1, 2] {
            let summary = serde_json::json!({
                "deviceId":"d",
                "updatedAt":"2026-11-28T00:00:00.000Z",
                "padding":padding,
                "today":{"totalTokens":tokens,"sessions":{}},
                "month":{"totalTokens":tokens,"sessions":{}},
                "allTime":{"totalTokens":tokens,"sessions":{}},
                "history":{"daily":[],"summary":{"totalTokens":tokens}}
            });
            uploader.post_usage(&hub, "", &summary).await.unwrap();
        }
        let requests = server.join().unwrap();
        assert_eq!(requests[0].0, "/api/ingest");
        assert_eq!(requests[1].0, "/api/ingest/delta");
        let delta: Value = serde_json::from_str(&requests[1].1).unwrap();
        assert_eq!(delta["baseRevision"], "r1");
        assert!(delta["patch"].as_array().unwrap().iter().any(|entry| {
            entry["op"] == "replace" && entry["path"] == "/today/totalTokens" && entry["value"] == 2
        }));
    }

    #[tokio::test]
    async fn fixed_range_ack_triggers_page_upload_after_ingest() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                requests.push((path, body));
                let response = if index == 0 {
                    "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1}".to_string()
                } else {
                    "{\"complete\":true}".to_string()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    response.len(),
                    response
                )
                .unwrap();
            }
            requests
        });
        let hub = format!("http://{address}");
        let summary = serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-11-28T00:00:00.000Z",
            "today":{"totalTokens":2,"sessions":{}},
            "month":{"totalTokens":2,"sessions":{}},
            "allTime":{"totalTokens":2,"sessions":{}},
            "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
            "nativeRanges":{"week":{"totalTokens":2,"clients":{},"projects":{},"sessions":{"claude:s":{"client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28"}}}}
        });
        let mut uploader = SyncUploader::default();
        uploader.post_usage(&hub, "", &summary).await.unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests[0].0, "/api/ingest");
        assert_eq!(requests[1].0, "/api/fixed-ranges?deviceId=d");
        let page: Value = serde_json::from_str(&requests[1].1).unwrap();
        assert!(page.get("revision").is_some());
        assert_eq!(page["totalPages"], 1);
        assert!(page["ranges"]["week"].is_object());
    }

    #[tokio::test]
    async fn second_fixed_range_upload_uses_delta_after_confirmed_baseline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let mut first_revision = String::new();
            for index in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                if index == 1 {
                    first_revision = serde_json::from_str::<Value>(&body).unwrap()["revision"]
                        .as_str()
                        .unwrap()
                        .to_string();
                }
                requests.push((path, body));
                let response = match index {
                    0 => "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1}".to_string(),
                    1 => "{\"complete\":true}".to_string(),
                    2 => format!("{{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"fixedRangeRevision\":\"{first_revision}\"}}"),
                    _ => "{\"complete\":true}".to_string(),
                };
                write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", response.len(), response).unwrap();
            }
            requests
        });
        let hub = format!("http://{address}");
        let mut sessions = serde_json::Map::new();
        for index in 0..24 {
            sessions.insert(format!("claude:s{index}"), serde_json::json!({"client":"claude","sessionId":format!("s{index}"),"totalTokens":100,"costUsd":0,"model":"m","date":"2026-11-28","padding":"xxxxxxxxxxxxxxxxxxxxxxxx"}));
        }
        let range = |updated: &str| {
            serde_json::json!({
                "deviceId":"d", "updatedAt":updated,
                "today":{"totalTokens":2,"sessions":{}}, "month":{"totalTokens":2,"sessions":{}}, "allTime":{"totalTokens":2,"sessions":{}},
                "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
                "nativeRanges":{"week":{"totalTokens":2400,"clients":{},"projects":{},"sessions":sessions}}
            })
        };
        let mut uploader = SyncUploader::default();
        uploader
            .post_usage(&hub, "", &range("2026-11-28T00:00:00.000Z"))
            .await
            .unwrap();
        uploader
            .post_usage(&hub, "", &range("2026-11-28T00:01:00.000Z"))
            .await
            .unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests[2].0, "/api/ingest");
        assert_eq!(requests[3].0, "/api/fixed-ranges?deviceId=d");
        let second: Value = serde_json::from_str(&requests[3].1).unwrap();
        assert!(
            second.get("delta").is_some() || second.get("indexDelta").is_some(),
            "expected an incremental fixed-range body: {second}"
        );
    }

    #[tokio::test]
    async fn explicit_null_fixed_range_revision_does_not_confirm_the_key() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                requests.push((path.clone(), body));
                let response = if path == "/api/ingest" {
                    "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeRevision\":null}".to_string()
                } else {
                    "{\"complete\":true}".to_string()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    response.len(),
                    response
                )
                .unwrap();
                assert!(index < 3 || path.starts_with("/api/fixed-ranges"));
            }
            requests
        });
        let hub = format!("http://{address}");
        let summary = serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-11-28T00:00:00.000Z",
            "today":{"totalTokens":2,"sessions":{}},
            "month":{"totalTokens":2,"sessions":{}},
            "allTime":{"totalTokens":2,"sessions":{}},
            "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
            "nativeRanges":{"week":{"totalTokens":2,"clients":{},"projects":{},"sessions":{"claude:s":{"client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28"}}}}
        });
        let mut uploader = SyncUploader::default();
        uploader.post_usage(&hub, "", &summary).await.unwrap();
        uploader.post_usage(&hub, "", &summary).await.unwrap();
        let requests = server.join().unwrap();
        let puts = requests
            .iter()
            .filter(|(path, _)| path.starts_with("/api/fixed-ranges"))
            .count();
        assert_eq!(
            puts, 2,
            "explicit null is not a missing revision: {requests:?}"
        );
    }

    #[test]
    fn invalid_daily_fixed_range_encoding_is_a_fallback_candidate() {
        let mut days = serde_json::Map::new();
        for index in 0..65 {
            let day = jiff::civil::date(2026, 11, 1)
                .checked_add(jiff::Span::new().days(index))
                .unwrap()
                .to_string();
            days.insert(
                day.clone(),
                serde_json::json!({
                    "totalTokens":1,
                    "clients":{},
                    "projects":{},
                    "sessions":{format!("claude:s{index}"):{"client":"claude","sessionId":format!("s{index}"),"totalTokens":1,"costUsd":0,"model":"m","date":day}}
                }),
            );
        }
        let too_many_pages = serde_json::json!({
            "updatedAt":"2026-11-30T00:00:00.000Z",
            "dailySessionPeriods": Value::Object(days)
        });
        let encoded = fixed_range_full_pages(&too_many_pages).unwrap();
        assert!(
            encoded.is_none(),
            "65 non-empty daily ranges must exceed the daily page cap: {encoded:?}"
        );

        let mut one_day = serde_json::Map::new();
        one_day.insert(String::from("2026-11-30"), serde_json::json!({
            "totalTokens":1,
            "clients":{},
            "projects":{},
            "sessions":{"claude:s":{"client":"claude","sessionId":"x".repeat(520*1024),"totalTokens":1,"costUsd":0,"model":"m","date":"2026-11-30","padding":"x".repeat(520*1024)}}
        }));
        let oversized = serde_json::json!({
            "updatedAt":"2026-11-30T00:00:00.000Z",
            "dailySessionPeriods": Value::Object(one_day)
        });
        assert!(fixed_range_full_pages(&oversized).unwrap().is_none());
    }

    #[tokio::test]
    async fn rejected_daily_fixed_ranges_fall_back_to_legacy_then_recover_daily_ack() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let mut current_revision = String::new();
            let mut daily_attempts = 0usize;
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                requests.push((path.clone(), body.clone()));
                let (status, response) = if path == "/api/ingest" {
                    let revision = if current_revision.is_empty() {
                        "null".to_string()
                    } else {
                        serde_json::to_string(&current_revision).unwrap()
                    };
                    (
                        "200 OK",
                        format!(
                            "{{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"dailySessionRanges\":1,\"fixedRangeRevision\":{revision}}}"
                        ),
                    )
                } else if path.starts_with("/api/fixed-ranges") {
                    let json: Value = serde_json::from_str(&body).unwrap();
                    if json.get("firstPage").is_some() {
                        daily_attempts += 1;
                        if daily_attempts == 1 {
                            (
                                "413 Payload Too Large",
                                "{\"error\":\"payload_too_large\"}".to_string(),
                            )
                        } else {
                            current_revision = json["revision"].as_str().unwrap().to_string();
                            ("200 OK", "{\"complete\":true}".to_string())
                        }
                    } else {
                        current_revision = json["revision"].as_str().unwrap().to_string();
                        ("200 OK", "{\"complete\":true}".to_string())
                    }
                } else {
                    ("404 Not Found", "{}".to_string())
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    response.len(),
                    response
                )
                .unwrap();
            }
            requests
        });

        let mut daily = serde_json::Map::new();
        let day = |offset: i64| {
            jiff::civil::date(2026, 10, 31)
                .checked_add(jiff::Span::new().days(-offset))
                .unwrap()
                .to_string()
        };
        for offset in (1..=30).rev() {
            let key = day(offset);
            daily.insert(key, serde_json::json!({
                "totalTokens": 1,
                "clients": {"claude": 1},
                "projects": {},
                "sessions": {"claude:s": {"client":"claude","sessionId":"s","totalTokens":1,"costUsd":0,"model":"m","date":"2026-10-31"}}
            }));
        }
        let summary = serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-10-31T12:00:00.000Z",
            "periodWindows":{"today":{"key":"2026-10-31"}},
            "today":{"totalTokens":1,"sessions":{}},
            "month":{"totalTokens":1,"sessions":{}},
            "allTime":{"totalTokens":1,"sessions":{}},
            "nativeRangeWindows":{"yesterday":{"start":"2026-10-30","end":"2026-10-30"}},
            "nativeRanges":{"yesterday":{"totalTokens":1,"clients":{},"projects":{},"sessions":{"claude:s":{"client":"claude","sessionId":"s","totalTokens":1,"costUsd":0,"model":"m","date":"2026-10-30"}}}},
            "dailySessionPeriods": Value::Object(daily)
        });
        let hub = format!("http://{address}");
        let mut uploader = SyncUploader::default();
        for _ in 0..3 {
            uploader.post_usage(&hub, "", &summary).await.unwrap();
        }
        let requests = server.join().unwrap();
        let puts: Vec<&String> = requests
            .iter()
            .filter(|(path, _)| path.starts_with("/api/fixed-ranges"))
            .map(|(_, body)| body)
            .collect();
        assert_eq!(
            puts.len(),
            3,
            "third confirmed ack must not reupload: {requests:?}"
        );
        let first_daily: Value = serde_json::from_str(puts[0]).unwrap();
        let legacy: Value = serde_json::from_str(puts[1]).unwrap();
        let recovered_daily: Value = serde_json::from_str(puts[2]).unwrap();
        assert!(first_daily.get("firstPage").is_some());
        assert!(legacy.get("firstPage").is_none());
        assert!(legacy.get("delta").is_none());
        assert!(legacy.get("indexDelta").is_none());
        assert!(legacy["ranges"].get("yesterday").is_some());
        assert!(legacy["ranges"].get("2026-10-30").is_none());
        assert!(recovered_daily.get("firstPage").is_some());
        assert_ne!(
            first_daily["revision"].as_str().unwrap(),
            legacy["revision"].as_str().unwrap(),
            "the fallback legacy publication must be its own revision"
        );
    }

    #[test]
    fn daily_totals_revision_uses_json_stringify_bytes_and_capability_gate() {
        let summary = serde_json::json!({
            "dailySessionPeriods": {},
            "history": {
                "dailyTotals": [{"date":"2026-01-01","tokens":1,"cost":1.0,"activeTimeMs":0}],
                "summary": {"activeDaysComplete": true}
            }
        });
        let history = history_for_upload(&summary, false);
        assert_eq!(
            history["dailyTotalsRevision"],
            "754b23d306f663f2f1d7ccfd3138975bb1e64c4a1d0e992eb7465f0176e75307"
        );

        let mut incomplete = summary.clone();
        incomplete["history"]["summary"]["activeDaysComplete"] = Value::Bool(false);
        assert!(
            history_for_upload(&incomplete, false)
                .get("dailyTotalsRevision")
                .is_none()
        );
        let mut without_daily_sync = summary.clone();
        without_daily_sync
            .as_object_mut()
            .unwrap()
            .remove("dailySessionPeriods");
        assert!(
            history_for_upload(&without_daily_sync, false)
                .get("dailyTotalsRevision")
                .is_none()
        );
    }

    #[tokio::test]
    async fn acknowledged_history_is_omitted_for_objects_and_explicit_null() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let (_, body) = read_http_request(&mut stream);
                bodies.push(body);
                write_test_response(&mut stream, "200 OK", "{\"ok\":true,\"deviceId\":\"d\"}");
            }
            bodies
        });
        let hub = format!("http://{address}");
        let object_summary = serde_json::json!({
            "deviceId":"d",
            "today":{"sessions":{}},
            "month":{"sessions":{}},
            "allTime":{"sessions":{}},
            "history":{"daily":[{"date":"2026-01-01","tokens":1}],"summary":{}}
        });
        let mut object_uploader = SyncUploader::default();
        object_uploader
            .post_usage(&hub, "", &object_summary)
            .await
            .unwrap();
        object_uploader
            .post_usage(&hub, "", &object_summary)
            .await
            .unwrap();

        let null_summary = serde_json::json!({
            "deviceId":"d",
            "today":{"sessions":{}},
            "month":{"sessions":{}},
            "allTime":{"sessions":{}},
            "history":null
        });
        let mut null_uploader = SyncUploader::default();
        null_uploader
            .post_usage(&hub, "", &null_summary)
            .await
            .unwrap();
        null_uploader
            .post_usage(&hub, "", &null_summary)
            .await
            .unwrap();

        let bodies = server.join().unwrap();
        let first_object: Value = serde_json::from_str(&bodies[0]).unwrap();
        let second_object: Value = serde_json::from_str(&bodies[1]).unwrap();
        let first_null: Value = serde_json::from_str(&bodies[2]).unwrap();
        let second_null: Value = serde_json::from_str(&bodies[3]).unwrap();
        assert!(first_object.as_object().unwrap().contains_key("history"));
        assert!(!second_object.as_object().unwrap().contains_key("history"));
        assert_eq!(first_null["history"], Value::Null);
        assert!(!second_null.as_object().unwrap().contains_key("history"));
    }

    #[tokio::test]
    async fn invalid_ingest_ack_does_not_clear_fixed_range_confirmation() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            let mut fixed_revision = String::new();
            for index in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                if index == 1 {
                    fixed_revision = serde_json::from_str::<Value>(&body).unwrap()["revision"]
                        .as_str()
                        .unwrap()
                        .to_string();
                }
                paths.push(path);
                let response = match index {
                    0 => "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1}"
                        .to_string(),
                    1 => "{\"complete\":true}".to_string(),
                    2 => "{\"ok\":true,\"deviceId\":\"other\"}".to_string(),
                    _ => format!(
                        "{{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeRevision\":\"{fixed_revision}\"}}"
                    ),
                };
                write_test_response(&mut stream, "200 OK", &response);
            }
            paths
        });
        let hub = format!("http://{address}");
        let summary = serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-11-28T00:00:00.000Z",
            "today":{"totalTokens":2,"sessions":{}},
            "month":{"totalTokens":2,"sessions":{}},
            "allTime":{"totalTokens":2,"sessions":{}},
            "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
            "nativeRanges":{"week":{"totalTokens":2,"clients":{},"projects":{},"sessions":{"claude:s":{"client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28"}}}}
        });
        let mut uploader = SyncUploader::default();
        for _ in 0..3 {
            uploader.post_usage(&hub, "", &summary).await.unwrap();
        }
        let paths = server.join().unwrap();
        assert_eq!(
            paths,
            vec![
                "/api/ingest",
                "/api/fixed-ranges?deviceId=d",
                "/api/ingest",
                "/api/ingest"
            ]
        );
    }

    fn compact_fixture_summary() -> Value {
        let padding = "x".repeat(20_000);
        let mut month_sessions = Map::new();
        for index in 0..100 {
            month_sessions.insert(
                format!("claude:m{index}"),
                serde_json::json!({
                    "client":"claude",
                    "sessionId":format!("m{index}"),
                    "totalTokens":100,
                    "costUsd":0,
                    "model":"m",
                    "date":"2026-10-31",
                    "padding":padding.clone()
                }),
            );
        }

        let mut daily_totals = Vec::new();
        let end = jiff::civil::date(2026, 10, 31);
        for index in 0..3000i64 {
            let date = end
                .checked_add(jiff::Span::new().days(index - 2999))
                .unwrap()
                .to_string();
            daily_totals.push(serde_json::json!({
                "date":date,
                "tokens":1,
                "cost":0,
                "activeTimeMs":0
            }));
        }

        let mut daily_periods = Map::new();
        for day in 1..=31 {
            let date = format!("2026-10-{day:02}");
            let mut sessions = Map::new();
            sessions.insert(
                format!("claude:d{day}"),
                serde_json::json!({
                    "client":"claude",
                    "sessionId":format!("d{day}"),
                    "totalTokens":1,
                    "costUsd":0,
                    "model":"m",
                    "date":date
                }),
            );
            daily_periods.insert(
                date,
                serde_json::json!({
                    "totalTokens":1,
                    "clients":{"claude":1},
                    "projects":{},
                    "sessions":Value::Object(sessions)
                }),
            );
        }

        serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-10-31T12:00:00.000Z",
            "periodWindows":{"today":{"key":"2026-10-31","endsAt":"2026-11-01T00:00:00.000Z"},"month":{"key":"2026-10","endsAt":"2026-11-01T00:00:00.000Z"},"timeZone":"UTC"},
            "today":{"totalTokens":1,"sessions":{}},
            "month":{"totalTokens":10_000,"sessions":Value::Object(month_sessions)},
            "allTime":{"totalTokens":3000,"sessions":{}},
            "nativeRangeWindows":{"today":{"start":"2026-10-31","end":"2026-10-31"}},
            "nativeRanges":{"today":{"totalTokens":1,"clients":{},"projects":{},"sessions":{}}},
            "dailySessionPeriods":Value::Object(daily_periods),
            "history":{
                "daily":[{"date":"2026-10-31","tokens":1,"cost":0,"activeTimeMs":0}],
                "dailyTotals":daily_totals,
                "summary":{"activeDays":3000,"totalTokens":3000,"activeDaysComplete":true}
            }
        })
    }

    #[tokio::test]
    async fn failed_compact_ingest_is_retried_without_mixing_baselines() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let mut fixed_revision = String::new();
            for index in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_http_request_full(&mut stream);
                if index == 1 {
                    let fixed: Value = serde_json::from_str(&request.body).unwrap();
                    fixed_revision = fixed
                        .get("revision")
                        .or_else(|| fixed["pages"][0].get("revision"))
                        .and_then(Value::as_str)
                        .unwrap()
                        .to_string();
                }
                let (status, response) = match index {
                    0 => (
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"dailySessionRanges\":1,\"upload\":{\"version\":1,\"revision\":\"ordinary-r1\"}}".to_string(),
                    ),
                    1 => ("200 OK", "{\"complete\":true}".to_string()),
                    2 => (
                        "409 Conflict",
                        "{\"error\":\"fixed_range_revision_mismatch\"}".to_string(),
                    ),
                    3 => (
                        "200 OK",
                        format!("{{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"fixedRangeRevision\":\"{fixed_revision}\",\"dailySessionRanges\":1,\"upload\":{{\"version\":1,\"revision\":\"ordinary-r2\"}}}}"),
                    ),
                    _ => (
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"compactAck\":true}".to_string(),
                    ),
                };
                requests.push(request);
                write_test_response(&mut stream, status, &response);
            }
            requests
        });

        let hub = format!("http://{address}");
        let summary = compact_fixture_summary();
        let mut uploader = SyncUploader::default();
        let first = uploader.post_usage(&hub, "", &summary).await.unwrap();
        assert!(first.get("compactAck").is_none());
        let second = uploader.post_usage(&hub, "", &summary).await.unwrap();
        assert_eq!(second.get("compactAck"), Some(&Value::Bool(true)));

        let requests = server.join().unwrap();
        let paths: Vec<&str> = requests
            .iter()
            .map(|request| request.path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![
                "/api/ingest",
                "/api/fixed-ranges?deviceId=d",
                "/api/ingest/compact",
                "/api/ingest/delta",
                "/api/ingest/compact"
            ]
        );

        let initial: Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(initial["history"]["dailyTotalsOmitted"], 3000);
        assert!(initial["history"].get("dailyTotals").is_none());
        assert_eq!(
            initial["history"]["dailyTotalsRevision"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
        assert_eq!(
            initial["history"]["summary"]["activeDaysComplete"],
            Value::Bool(false)
        );

        let first_compact: Value = serde_json::from_str(&requests[2].body).unwrap();
        let retry_compact: Value = serde_json::from_str(&requests[4].body).unwrap();
        assert_eq!(first_compact["baseRevision"], "ordinary-r1");
        assert_eq!(retry_compact["baseRevision"], "ordinary-r2");
        for request in [&requests[2], &requests[4]] {
            assert_eq!(request.header("x-token-monitor-fixed-ranges"), Some("1"));
            assert_eq!(request.header("x-token-monitor-upload"), None);
            assert_eq!(request.header("x-token-monitor-response"), Some("minimal"));
        }
        let patch = first_compact["patch"].as_array().unwrap();
        for (operation, path) in [
            ("add", "/history/dailyTotals"),
            ("remove", "/history/dailyTotalsOmitted"),
            ("remove", "/today/sessions"),
            ("remove", "/month/sessions"),
            ("replace", "/history/summary/activeDaysComplete"),
        ] {
            assert!(
                patch
                    .iter()
                    .any(|entry| { entry["op"] == operation && entry["path"] == path }),
                "missing {operation} {path} in {patch:?}"
            );
        }
        assert_eq!(first_compact["deviceId"], "d");

        let second_delta: Value = serde_json::from_str(&requests[3].body).unwrap();
        assert_eq!(second_delta["baseRevision"], "ordinary-r1");
    }

    #[tokio::test]
    async fn compact_ingest_waits_for_a_ready_daily_fixed_range_publication() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for index in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_http_request_full(&mut stream);
                paths.push(request.path.clone());
                let (status, response) = match index {
                    0 => (
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"dailySessionRanges\":1,\"upload\":{\"version\":1,\"revision\":\"ordinary-r1\"}}",
                    ),
                    1 => (
                        "409 Conflict",
                        "{\"error\":\"fixed_range_revision_mismatch\"}",
                    ),
                    _ => (
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"fixedRangeRevision\":null,\"dailySessionRanges\":1,\"upload\":{\"version\":1,\"revision\":\"ordinary-r2\"}}",
                    ),
                };
                write_test_response(&mut stream, status, response);
            }
            paths
        });
        let hub = format!("http://{address}");
        let summary = compact_fixture_summary();
        let mut uploader = SyncUploader::default();
        uploader.post_usage(&hub, "", &summary).await.unwrap();
        uploader.post_usage(&hub, "", &summary).await.unwrap();
        let paths = server.join().unwrap();
        assert_eq!(
            paths,
            vec![
                "/api/ingest",
                "/api/fixed-ranges?deviceId=d",
                "/api/ingest/delta"
            ],
            "a rejected daily publication is not readiness for compact ingest"
        );
    }

    #[test]
    fn over_budget_all_time_projects_are_omitted() {
        let long = "x".repeat(SYNC_PAYLOAD_BUDGET_BYTES + 1024);
        let summary = serde_json::json!({
            "deviceId": long,
            "allTime": {"projects": {"repo": {"tokens": 1}}},
            "history": {"daily": []}
        });
        let payload = build_upload_payload(&summary).unwrap();
        assert_eq!(
            payload.get("allTimeProjectsOmitted"),
            Some(&Value::Bool(true))
        );
        assert!(payload["allTime"].get("projects").is_none());
    }
}
