use serde_json::{Map, Value};

use crate::random::uuid_v4;
use crate::titlenegotiator::{MAX_SAFE_INTEGER, TitleSyncOptions};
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

fn strip_session_text(record: Value, preserve_titles: bool) -> Result<Value, String> {
    usage_rs::port::strip_session_text_from_device_record(Some(vec![
        record,
        object(&[("preserveSessionTitles", Value::Bool(preserve_titles))]),
    ]))
}

fn valid_title_generation(options: TitleSyncOptions) -> Option<i64> {
    options.session_title_sync_generation.filter(|generation| {
        options.sync_session_titles && *generation > 0 && *generation <= MAX_SAFE_INTEGER
    })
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
        out.shift_remove(key);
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
        object.shift_remove("dailyTotalsOmitted");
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
                copy.shift_remove(field);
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
        history.shift_remove("dailyTotals");
        return true;
    }
    false
}

#[derive(Clone, Copy, Default)]
struct BuildOptions {
    title_options: TitleSyncOptions,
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
        next.shift_remove(period_name);
    }
    if next.is_empty() {
        payload
            .as_object_mut()
            .unwrap()
            .shift_remove("sessionDetailsOmitted");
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
        next.shift_remove(period_name);
    }
    if next.is_empty() {
        payload
            .as_object_mut()
            .unwrap()
            .shift_remove("periodProjectsOmitted");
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
            period.shift_remove("projects");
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
        source.shift_remove("history");
    }
    let title_generation = valid_title_generation(options.title_options);
    let stripped = strip_session_text(
        Value::Object(source),
        options.title_options.sync_session_titles,
    )?;
    let mut payload = stripped
        .as_object()
        .cloned()
        .ok_or_else(|| String::from("stripSessionText did not return an object"))?;
    payload.shift_remove("sessionTitleSyncGeneration");
    if let Some(generation) = title_generation {
        payload.insert(
            String::from("sessionTitleSyncGeneration"),
            Value::from(generation),
        );
    }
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
        payload.shift_remove(key);
    }
    let projects_enabled = summary.get("projectsEnabled").and_then(Value::as_bool) != Some(false);
    for period_name in ["today", "month"] {
        let Some(period) = payload.get(period_name).and_then(Value::as_object).cloned() else {
            continue;
        };
        let mut next = period;
        next.shift_remove("projects");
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
            next.shift_remove("projects");
            if options.omit_all_time_projects {
                payload.insert(String::from("allTimeProjectsOmitted"), Value::Bool(true));
            }
        }
        payload.insert(String::from("allTime"), Value::Object(next));
    }
    if options.omit_model_throughput {
        for period_name in ["today", "month", "allTime"] {
            if let Some(period) = payload.get_mut(period_name).and_then(Value::as_object_mut) {
                period.shift_remove("modelThroughput");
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

/// Budget-aware upload payload for the current agent shape. Title negotiation
/// remains outside this headless upload slice.
pub fn build_upload_payload(summary: &Value) -> Result<Value, String> {
    Ok(serialize_sync_payload(summary, SYNC_PAYLOAD_BUDGET_BYTES, BuildOptions::default())?.0)
}

fn fetch_redirect_error(status: reqwest::StatusCode) -> bool {
    // `redirect: "error"` rejects only the fetch redirect statuses. Other 3xx
    // responses (notably 300 and 304) remain ordinary HTTP responses.
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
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
    if fetch_redirect_error(status) {
        return Err(String::from("unexpected redirect"));
    }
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

fn history_key(history: &Value) -> String {
    let body = json_stringify(history);
    format!("{:x}", Sha256::digest(body.as_bytes()))
}

fn valid_upload_revision(value: Option<&Value>) -> Option<String> {
    let revision = value?.as_str()?;
    if !revision.is_empty() && revision.encode_utf16().count() <= 128 {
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

fn same_fixed_range_title_generation(left: &Value, right: &Value) -> bool {
    match (
        left.get("sessionTitleSyncGeneration"),
        right.get("sessionTitleSyncGeneration"),
    ) {
        (None, None) => true,
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn fixed_range_delta_pages(previous: &[Value], next: &[Value]) -> Result<Vec<Value>, String> {
    let Some(base) = previous.first() else {
        return Ok(next.to_vec());
    };
    let Some(index) = next.first() else {
        return Ok(next.to_vec());
    };
    if !same_fixed_range_title_generation(base, index) {
        return Ok(next.to_vec());
    }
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
        fields.shift_remove("rows");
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
    if !same_fixed_range_title_generation(base, first) {
        return Ok(pages.to_vec());
    }
    let Some(ranges) = first.get("ranges").cloned() else {
        return Ok(pages.to_vec());
    };
    let patch = hubdelta_rs::port::stats_patch(
        base.get("ranges").cloned().unwrap_or(Value::Null),
        ranges.clone(),
    )?;
    let mut fields = first.as_object().cloned().unwrap_or_default();
    fields.shift_remove("ranges");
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
        entry.shift_remove("page");
        entry.shift_remove("revision");
        entry.shift_remove("observedAt");
        entry.shift_remove("sessionTitleSyncGeneration");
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

fn fixed_range_full_pages(
    record: &Value,
    title_options: TitleSyncOptions,
) -> Result<Option<Vec<Value>>, String> {
    let encoded = match fixedrangesync_rs::port::encode_fixed_range_snapshot(Some(vec![
        record.clone(),
        serde_json::json!({"maxPageBytes":512*1024,"preserveSessionTitles":title_options.sync_session_titles}),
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
        if title_options.sync_session_titles
            && let Some(generation) = title_options.session_title_sync_generation
        {
            body["sessionTitleSyncGeneration"] = Value::from(generation);
        }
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
            .header("x-token-monitor-response", "minimal")
            .body(body);
        if !secret.is_empty() {
            request = request.header("authorization", format!("Bearer {secret}"));
        }
        let response = request.send().await.map_err(|error| error.to_string())?;
        let status = response.status();
        if fetch_redirect_error(status) {
            return Err(String::from("unexpected redirect"));
        }
        if status.is_success() {
            let bytes = response.bytes().await.map_err(|error| error.to_string())?;
            let text = String::from_utf8_lossy(&bytes);
            let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
            if value.is_null() {
                return Err(String::from(
                    "Cannot read properties of null (reading 'complete')",
                ));
            }
            if value.get("complete").and_then(Value::as_bool) == Some(true) {
                return Ok(200);
            }
        } else {
            let status = status.as_u16();
            response.bytes().await.map_err(|error| error.to_string())?;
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
    title_options: TitleSyncOptions,
) -> Result<Option<Vec<Value>>, String> {
    let Some(mut full) = fixed_range_full_pages(record, title_options)? else {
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
    ack.get("ok").is_some_and(jssemantics::truthy)
        && json_one(ack.get("fixedRanges"))
        && ack.get("deviceId") == summary.get("deviceId")
        && summary.get("nativeRanges").is_some_and(Value::is_object)
}

pub(crate) fn url_path_encode(value: &str) -> String {
    // encodeURIComponent: ASCII alphanumerics and ! ~ * ' ( ) - . _ stay
    // literal; every other UTF-8 byte is uppercase percent-escaped.
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')'
            | b'-'
            | b'.'
            | b'_' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub(crate) fn url_search_params_encode(value: &str) -> String {
    // URLSearchParams serialization: space is '+', only ASCII alphanumerics
    // and '*', '-', '.', '_' stay literal, and every other UTF-8 byte is hex
    // escaped (so '~' is '%7E', unlike RFC 3986's unreserved set).
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                (byte as char).to_string()
            }
            b' ' => String::from("+"),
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
    if !original_object
        .get("summary")
        .and_then(|summary| summary.get("activeDaysComplete"))
        .is_some_and(jssemantics::truthy)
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
        period.shift_remove("sessions");
        compact.insert(String::from(period_name), Value::Object(period));
    }
    let mut history = payload
        .get("history")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    history.shift_remove("dailyTotalsOmitted");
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
    if fetch_redirect_error(status) {
        return Err(String::from("unexpected redirect"));
    }
    let text = response.text().await.map_err(|error| error.to_string())?;
    Ok(status.is_success().then_some((status, text)))
}

#[derive(Debug, Clone)]
pub struct PostUsageError {
    pub message: String,
    pub hub_non_2xx: bool,
}

impl PostUsageError {
    fn transport(message: String) -> Self {
        Self {
            message,
            hub_non_2xx: false,
        }
    }

    fn hub_status(message: String) -> Self {
        Self {
            message,
            hub_non_2xx: true,
        }
    }
}

impl std::fmt::Display for PostUsageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PostUsageError {}

impl From<String> for PostUsageError {
    fn from(message: String) -> Self {
        Self::transport(message)
    }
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
        self.post_usage_with_titles(hub_url, secret, summary, TitleSyncOptions::disabled())
            .await
            .map_err(|error| error.message)
    }

    pub async fn post_usage_with_titles(
        &mut self,
        hub_url: &str,
        secret: &str,
        summary: &Value,
        title_options: TitleSyncOptions,
    ) -> Result<Value, PostUsageError> {
        let url = format!("{}/api/ingest", hub_url.trim_end_matches('/'));
        self.bind(&url, secret, summary);
        let result = self
            .post_usage_inner(&url, secret, summary, title_options)
            .await;
        let response_text = match result {
            Ok(text) => text,
            Err(error) => {
                self.clear_ingest_confirmation();
                return Err(error);
            }
        };
        // The final response.json() read belongs to the agent caller, outside
        // the shared uploader's state machine. A malformed compact response can
        // therefore fail the visible post without discarding the baselines that
        // the valid ordinary ACK already established.
        serde_json::from_str(&response_text)
            .map_err(|error| PostUsageError::transport(error.to_string()))
    }

    async fn post_usage_inner(
        &mut self,
        url: &str,
        secret: &str,
        summary: &Value,
        title_options: TitleSyncOptions,
    ) -> Result<String, PostUsageError> {
        let started_at = now_ms();
        let mut options = BuildOptions {
            title_options,
            ..BuildOptions::default()
        };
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
                .upload_fixed_ranges(url, secret, summary, ack.as_ref(), title_options)
                .await
            {
                Ok(ready) => fixed_range_ready = ready,
                Err(error) => eprintln!("fixed range upload deferred: {error}"),
            }
        }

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
                Ok(Some((_, text))) => {
                    response_text = text;
                }
                Ok(None) => {}
                Err(error) => eprintln!("compact ingest deferred: {error}"),
            }
        }

        if !posted.status.is_success() {
            return Err(PostUsageError::hub_status(format!(
                "Hub responded {}: {}",
                posted.status.as_u16(),
                posted.text.chars().take(300).collect::<String>()
            )));
        }
        Ok(response_text)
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
        title_options: TitleSyncOptions,
    ) -> Result<bool, String> {
        let daily = ack.is_some_and(|ack| daily_session_ranges_requested(ack, summary));
        let key = json_stringify(&serde_json::json!([
            summary.get("updatedAt").cloned().unwrap_or(Value::Null),
            title_options
                .session_title_sync_generation
                .map(Value::from)
                .unwrap_or(Value::Null),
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
            object.shift_remove("dailySessionPeriods");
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
            .map(jssemantics::string_convert)
            .unwrap_or_else(|| String::from("undefined"));
        let url = format!(
            "{base}/api/fixed-ranges?deviceId={}",
            url_search_params_encode(&device_id)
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
            title_options,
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
                object.shift_remove("dailySessionPeriods");
            }
            committed = upload_fixed_range_version(
                &client,
                &url,
                secret,
                &legacy,
                &[],
                false,
                false,
                title_options,
            )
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
            ack.get("ok").is_some_and(jssemantics::truthy)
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
    fn fixed_range_titled_rows_sort_paginate_and_enforce_the_page_budget() {
        let session = |session_id: &str, title: &str| {
            serde_json::json!({
                "client":"claude","sessionId":session_id,"totalTokens":1,"costUsd":0,"model":"m","date":"2026-10-31",
                "title":title,"firstUserMessage":"private prompt","padding":"x".repeat(180)
            })
        };
        let mut sessions = serde_json::Map::new();
        sessions.insert(String::from("claude:z"), session("z", "  zed   catalog  "));
        sessions.insert(String::from("claude:a"), session("a", ""));
        sessions.insert(
            String::from("codex:m"),
            serde_json::json!({
                "client":"codex","sessionId":"m","totalTokens":1,"costUsd":0,"model":"m","date":"2026-10-31",
                "title":"codex catalog","firstUserMessage":"private prompt","padding":"x".repeat(180)
            }),
        );
        let encoded = fixedrangesync_rs::port::encode_fixed_range_snapshot(Some(vec![
            serde_json::json!({
                "projectsEnabled": true,
                "nativeRangeWindows":{"week":{"start":"2026-10-26","end":"2026-10-31"}},
                "nativeRanges":{"week":{"totalTokens":3,"clients":{},"projects":{"aaa":{"label":"aaa","tokens":1,"costUsd":0}},"sessions":Value::Object(sessions)}}
            }),
            serde_json::json!({"maxPageBytes":700,"preserveSessionTitles":true}),
        ]))
        .unwrap();
        let pages = encoded["pages"].as_array().unwrap();
        assert!(
            pages.len() > 1,
            "the bounded page budget must paginate titled rows"
        );
        let keys: Vec<(&str, &str)> = pages
            .iter()
            .flat_map(|page| page.as_array().unwrap().iter())
            .map(|row| (row[1].as_str().unwrap(), row[2].as_str().unwrap()))
            .collect();
        assert_eq!(
            keys,
            [
                ("sessions", "claude:a"),
                ("sessions", "claude:z"),
                ("sessions", "codex:m"),
                ("projects", "aaa")
            ]
        );
        let wire = jssemantics::stringify(&encoded);
        assert!(wire.contains("zed catalog"));
        assert!(wire.contains("codex catalog"));
        assert!(!wire.contains("private prompt"));
        let empty_title_row = pages
            .iter()
            .flat_map(|page| page.as_array().unwrap().iter())
            .find(|row| row[2] == "claude:a")
            .unwrap();
        assert_eq!(empty_title_row[3]["title"], "");

        let oversized = fixedrangesync_rs::port::encode_fixed_range_snapshot(Some(vec![
            serde_json::json!({
                "nativeRangeWindows":{"week":{"start":"2026-10-26","end":"2026-10-31"}},
                "nativeRanges":{"week":{"totalTokens":1,"clients":{},"projects":{},"sessions":{"claude:long":{
                    "client":"claude","sessionId":"long","totalTokens":1,"title":"x".repeat(256)
                }}}}
            }),
            serde_json::json!({"maxPageBytes":128,"preserveSessionTitles":true}),
        ]));
        assert_eq!(
            oversized.unwrap_err(),
            "fixed range detail row exceeds page budget"
        );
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
    async fn rejected_delta_resends_full_and_remembers_the_new_baseline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                requests.push((path, body));
                let (status, response) = match index {
                    0 => (
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"upload\":{\"version\":1,\"revision\":\"r1\"}}".to_string(),
                    ),
                    1 => ("409 Conflict", "{\"error\":\"revision_mismatch\"}".to_string()),
                    2 => (
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"upload\":{\"version\":1,\"revision\":\"r2\"}}".to_string(),
                    ),
                    _ => (
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"upload\":{\"version\":1,\"revision\":\"r3\"}}".to_string(),
                    ),
                };
                write_test_response(&mut stream, status, &response);
            }
            requests
        });
        let hub = format!("http://{address}");
        let padding = "x".repeat(4000);
        let summary = |tokens: u64| {
            serde_json::json!({
                "deviceId":"d",
                "updatedAt":"2026-11-28T00:00:00.000Z",
                "padding":padding,
                "today":{"totalTokens":tokens,"sessions":{}},
                "month":{"totalTokens":tokens,"sessions":{}},
                "allTime":{"totalTokens":tokens,"sessions":{}},
                "history":{"daily":[],"summary":{"totalTokens":tokens}}
            })
        };
        let mut uploader = SyncUploader::default();
        uploader.post_usage(&hub, "", &summary(1)).await.unwrap();
        uploader.post_usage(&hub, "", &summary(2)).await.unwrap();
        uploader.post_usage(&hub, "", &summary(3)).await.unwrap();

        let requests = server.join().unwrap();
        let paths: Vec<&str> = requests.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "/api/ingest",
                "/api/ingest/delta",
                "/api/ingest",
                "/api/ingest/delta"
            ]
        );
        let resent_full: Value = serde_json::from_str(&requests[2].1).unwrap();
        assert!(resent_full.get("baseRevision").is_none());
        assert!(resent_full.get("padding").is_some());
        let next_delta: Value = serde_json::from_str(&requests[3].1).unwrap();
        assert_eq!(next_delta["baseRevision"], "r2");
    }

    async fn fixed_range_response(status: &str, body: &str) -> Result<u16, String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let status = status.to_string();
        let body = body.to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_http_request(&mut stream);
            write_test_response(&mut stream, &status, &body);
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let result = send_fixed_range_bodies(
            &client,
            &format!("http://{address}/api/fixed-ranges?deviceId=d"),
            "s",
            vec![String::from("{}")],
        )
        .await;
        server.join().unwrap();
        result
    }

    #[tokio::test]
    async fn fixed_range_non_success_statuses_follow_the_recoverable_boundary() {
        assert_eq!(
            fixed_range_response("200 OK", "{\"complete\":false}").await,
            Ok(0),
            "exhausting every page without complete=true is not a commit"
        );
        for status in [400, 404, 405, 409, 413] {
            assert_eq!(
                fixed_range_response(&format!("{status} Error"), "{}").await,
                Ok(status),
                "status {status} must be returned for fixed-range recovery logic"
            );
        }
        for (status, expected) in [
            (300, "Fixed range upload failed (300)"),
            (304, "Fixed range upload failed (304)"),
            (500, "Fixed range upload failed (500)"),
        ] {
            assert_eq!(
                fixed_range_response(&format!("{status} Error"), "{}").await,
                Err(String::from(expected)),
                "status {status} is outside the recoverable set"
            );
        }
        for status in [301, 302, 303, 307, 308] {
            assert_eq!(
                fixed_range_response(&format!("{status} Redirect"), "").await,
                Err(String::from("unexpected redirect")),
                "fetch redirect:error rejects status {status}"
            );
        }
    }

    #[tokio::test]
    async fn fixed_range_incomplete_success_continues_to_the_next_body() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let (_, body) = read_http_request(&mut stream);
                bodies.push(body);
                let response = if index == 0 {
                    "{\"complete\":false}"
                } else {
                    "{\"complete\":true}"
                };
                write_test_response(&mut stream, "200 OK", response);
            }
            bodies
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let result = send_fixed_range_bodies(
            &client,
            &format!("http://{address}/api/fixed-ranges?deviceId=d"),
            "s",
            vec![String::from("first"), String::from("second")],
        )
        .await;
        assert_eq!(result, Ok(200));
        assert_eq!(server.join().unwrap(), vec!["first", "second"]);
    }

    async fn fixed_range_bad_success_body_result(body: &str) -> Result<u16, String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let body = body.to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_http_request(&mut stream);
            write_test_response(&mut stream, "200 OK", &body);
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let result = send_fixed_range_bodies(
            &client,
            &format!("http://{address}/api/fixed-ranges?deviceId=d"),
            "s",
            vec![String::from("first"), String::from("second")],
        )
        .await;
        server.join().unwrap();
        result
    }

    #[tokio::test]
    async fn fixed_range_success_response_must_be_valid_non_null_json() {
        let malformed_error = fixed_range_bad_success_body_result("not json")
            .await
            .unwrap_err();
        assert!(
            malformed_error.contains("line 1 column"),
            "malformed JSON must abort before the next page, not surface a second-connection error: {malformed_error}"
        );
        assert_eq!(
            fixed_range_bad_success_body_result("null").await,
            Err(String::from(
                "Cannot read properties of null (reading 'complete')"
            ))
        );
    }

    #[tokio::test]
    async fn fixed_range_json_uses_lossy_utf8_before_parsing_like_response_json() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_http_request(&mut stream);
            let mut body = b"{\"complete\":true,\"x\":\"".to_vec();
            body.push(0xff);
            body.extend_from_slice(b"\"}");
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let result = send_fixed_range_bodies(
            &client,
            &format!("http://{address}/api/fixed-ranges?deviceId=d"),
            "s",
            vec![String::from("{}")],
        )
        .await;
        assert_eq!(result, Ok(200));
        server.join().unwrap();
    }

    #[test]
    fn upload_revision_length_uses_js_utf16_units() {
        let revision = "x".repeat(128);
        assert_eq!(
            valid_upload_revision(Some(&Value::String(revision.clone()))).as_deref(),
            Some(revision.as_str())
        );
        assert!(valid_upload_revision(Some(&Value::String("x".repeat(129)))).is_none());
        assert!(
            valid_upload_revision(Some(&Value::String("😀".repeat(64)))).is_some(),
            "64 astral characters are 128 UTF-16 code units in JS"
        );
        assert!(valid_upload_revision(Some(&Value::String("😀".repeat(65)))).is_none());
    }

    #[test]
    fn fixed_range_device_id_uses_urlsearchparams_encoding() {
        assert_eq!(
            url_search_params_encode("d x~*+中文"),
            "d+x%7E*%2B%E4%B8%AD%E6%96%87"
        );
    }

    #[tokio::test]
    async fn truthy_ingest_ack_establishes_the_delta_baseline_like_js() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                requests.push((path, body));
                let response = if index == 0 {
                    "{\"ok\":1,\"deviceId\":\"d\",\"upload\":{\"version\":1,\"revision\":\"r1\"}}"
                } else {
                    "{\"ok\":true,\"deviceId\":\"d\",\"upload\":{\"version\":1,\"revision\":\"r2\"}}"
                };
                write_test_response(&mut stream, "200 OK", response);
            }
            requests
        });
        let hub = format!("http://{address}");
        let padding = "x".repeat(4000);
        let summary = |tokens: u64| {
            serde_json::json!({
                "deviceId":"d",
                "padding":padding,
                "today":{"totalTokens":tokens,"sessions":{}},
                "month":{"totalTokens":tokens,"sessions":{}},
                "allTime":{"totalTokens":tokens,"sessions":{}},
                "history":{"daily":[],"summary":{}}
            })
        };
        let mut uploader = SyncUploader::default();
        uploader.post_usage(&hub, "", &summary(1)).await.unwrap();
        uploader.post_usage(&hub, "", &summary(2)).await.unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests[1].0, "/api/ingest/delta");
        let delta: Value = serde_json::from_str(&requests[1].1).unwrap();
        assert_eq!(delta["baseRevision"], "r1");
    }

    #[tokio::test]
    async fn malformed_successful_ingest_ack_is_an_error_and_clears_delta_state() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                requests.push((path, body));
                let response = if index == 0 {
                    "not json"
                } else {
                    "{\"ok\":true,\"deviceId\":\"d\",\"upload\":{\"version\":1,\"revision\":\"r2\"}}"
                };
                write_test_response(&mut stream, "200 OK", response);
            }
            requests
        });
        let hub = format!("http://{address}");
        let summary = serde_json::json!({
            "deviceId":"d",
            "today":{"totalTokens":1,"sessions":{}},
            "month":{"totalTokens":1,"sessions":{}},
            "allTime":{"totalTokens":1,"sessions":{}},
            "history":{"daily":[],"summary":{}}
        });
        let mut uploader = SyncUploader::default();
        assert!(uploader.post_usage(&hub, "", &summary).await.is_err());
        uploader.post_usage(&hub, "", &summary).await.unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests[0].0, "/api/ingest");
        assert_eq!(requests[1].0, "/api/ingest");
    }

    #[tokio::test]
    async fn redirect_error_is_not_followed_for_ingest() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, _) = read_http_request(&mut stream);
            write_test_response(&mut stream, "301 Moved Permanently", "");
            path
        });
        let hub = format!("http://{address}");
        let summary = serde_json::json!({"deviceId":"d","today":{"sessions":{}}});
        let mut uploader = SyncUploader::default();
        let error = uploader.post_usage(&hub, "", &summary).await.unwrap_err();
        assert_eq!(error, "unexpected redirect");
        assert_eq!(server.join().unwrap(), "/api/ingest");
    }

    #[tokio::test]
    async fn legacy_413_retry_only_happens_when_reduction_changes_the_body() {
        let unchanged_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let unchanged_address = unchanged_listener.local_addr().unwrap();
        let unchanged_server = std::thread::spawn(move || {
            let (mut stream, _) = unchanged_listener.accept().unwrap();
            let request = read_http_request(&mut stream);
            write_test_response(&mut stream, "413 Payload Too Large", "{}");
            request
        });
        let unchanged_summary = serde_json::json!({
            "deviceId":"d",
            "today":{"totalTokens":1,"sessions":{}},
            "month":{"totalTokens":1,"sessions":{}},
            "allTime":{"totalTokens":1,"sessions":{}},
            "history":{"daily":[],"summary":{}}
        });
        let mut unchanged_uploader = SyncUploader::default();
        let unchanged_error = unchanged_uploader
            .post_usage(
                &format!("http://{unchanged_address}"),
                "",
                &unchanged_summary,
            )
            .await
            .unwrap_err();
        assert!(
            unchanged_error.starts_with("Hub responded 413"),
            "an unchanged body must expose the original 413 instead of retrying: {unchanged_error}"
        );
        assert_eq!(unchanged_server.join().unwrap().0, "/api/ingest");

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                requests.push((path, body));
                if index == 0 {
                    write_test_response(&mut stream, "413 Payload Too Large", "{}");
                } else {
                    write_test_response(
                        &mut stream,
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"upload\":{\"version\":1,\"revision\":\"r1\"}}",
                    );
                }
            }
            requests
        });
        let reduced_summary = serde_json::json!({
            "deviceId":"d",
            "periodWindows":{"today":{"key":"2026-11-28"},"timeZone":"UTC"},
            "today":{"totalTokens":1,"sessions":{},"modelThroughput":{"m":{"timedTokens":1,"timedOutputTokens":1,"timedDurationMs":1}}},
            "month":{"totalTokens":1,"sessions":{}},
            "allTime":{"totalTokens":1,"sessions":{},"projects":{"repo":{"tokens":1,"clients":{"claude":1}}}},
            "history":{"daily":[{"date":"2026-11-28","tokens":1,"inputTokens":1,"outputTokens":0,"tokenComponentsAvailable":true}],"summary":{}}
        });
        let mut uploader = SyncUploader::default();
        uploader
            .post_usage(&format!("http://{address}"), "", &reduced_summary)
            .await
            .unwrap();
        let requests = server.join().unwrap();
        assert_eq!(
            requests.len(),
            2,
            "a changed reduced body must be retried once"
        );
        assert_eq!(requests[0].0, "/api/ingest");
        assert_eq!(requests[1].0, "/api/ingest");
        let original: Value = serde_json::from_str(&requests[0].1).unwrap();
        let reduced: Value = serde_json::from_str(&requests[1].1).unwrap();
        assert!(original["history"]["daily"][0].get("inputTokens").is_some());
        assert!(
            reduced["history"]["daily"][0]
                .get("tokenComponentsAvailable")
                .is_none()
        );
        assert!(reduced["history"]["daily"][0].get("outputTokens").is_none());
        assert!(reduced["today"].get("modelThroughput").is_none());
        assert_eq!(reduced["allTimeProjectsOmitted"], true);
    }

    #[tokio::test]
    async fn fixed_range_ack_triggers_page_upload_after_ingest() {
        let device_id = "d x~*+中文";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_http_request_full(&mut stream);
                requests.push(request);
                let response = if index == 0 {
                    format!(
                        "{{\"ok\":true,\"deviceId\":{},\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1}}",
                        serde_json::to_string(device_id).unwrap()
                    )
                } else {
                    "{\"complete\":true}".to_string()
                };
                write_test_response(&mut stream, "200 OK", &response);
            }
            requests
        });
        let hub = format!("http://{address}");
        let summary = serde_json::json!({
            "deviceId":device_id,
            "updatedAt":"2026-11-28T00:00:00.000Z",
            "today":{"totalTokens":2,"sessions":{}},
            "month":{"totalTokens":2,"sessions":{}},
            "allTime":{"totalTokens":2,"sessions":{}},
            "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
            "nativeRanges":{"week":{"totalTokens":2,"clients":{},"projects":{},"sessions":{"claude:s":{"client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28"}}}}
        });
        let mut uploader = SyncUploader::default();
        uploader
            .post_usage(&hub, "fixed-secret", &summary)
            .await
            .unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests[0].path, "/api/ingest");
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        assert_eq!(
            requests[0].header("authorization"),
            Some("Bearer fixed-secret")
        );
        assert_eq!(
            requests[0].header("x-token-monitor-response"),
            Some("minimal")
        );
        assert_eq!(requests[0].header("x-token-monitor-upload"), Some("1"));
        assert_eq!(
            requests[0].header("x-token-monitor-fixed-ranges"),
            Some("1")
        );
        assert_eq!(
            requests[1].path,
            "/api/fixed-ranges?deviceId=d+x%7E*%2B%E4%B8%AD%E6%96%87"
        );
        let put = &requests[1];
        assert_eq!(put.header("content-type"), Some("application/json"));
        assert_eq!(put.header("authorization"), Some("Bearer fixed-secret"));
        assert_eq!(put.header("x-token-monitor-response"), Some("minimal"));
        assert_eq!(put.header("x-token-monitor-upload"), None);
        assert_eq!(put.header("x-token-monitor-fixed-ranges"), None);
        let page: Value = serde_json::from_str(&put.body).unwrap();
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
    async fn rejected_fixed_range_delta_resends_a_new_full_revision() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let mut first_revision = String::new();
            for index in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                if index == 1 {
                    first_revision = serde_json::from_str::<Value>(&body).unwrap()["revision"]
                        .as_str()
                        .unwrap()
                        .to_string();
                }
                requests.push((path, body));
                let (status, response) = match index {
                    0 => (
                        "200 OK",
                        "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1}".to_string(),
                    ),
                    1 => ("200 OK", "{\"complete\":true}".to_string()),
                    2 => (
                        "200 OK",
                        format!("{{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"fixedRangeRevision\":\"{first_revision}\"}}"),
                    ),
                    3 => ("409 Conflict", "{\"error\":\"fixed_range_revision_mismatch\"}".to_string()),
                    _ => ("200 OK", "{\"complete\":true}".to_string()),
                };
                write_test_response(&mut stream, status, &response);
            }
            (requests, first_revision)
        });
        let hub = format!("http://{address}");
        let mut sessions = serde_json::Map::new();
        for index in 0..24 {
            sessions.insert(
                format!("claude:s{index}"),
                serde_json::json!({"client":"claude","sessionId":format!("s{index}"),"totalTokens":100,"costUsd":0,"model":"m","date":"2026-11-28","padding":"xxxxxxxxxxxxxxxxxxxxxxxx"}),
            );
        }
        let range = |updated: &str, tokens: u64| {
            let mut range_sessions = sessions.clone();
            if let Some(first) = range_sessions.get_mut("claude:s0") {
                first["totalTokens"] = Value::from(tokens);
            }
            serde_json::json!({
                "deviceId":"d", "updatedAt":updated,
                "today":{"totalTokens":tokens,"sessions":{}}, "month":{"totalTokens":tokens,"sessions":{}}, "allTime":{"totalTokens":tokens,"sessions":{}},
                "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
                "nativeRanges":{"week":{"totalTokens":tokens*24,"clients":{},"projects":{},"sessions":range_sessions}}
            })
        };
        let mut uploader = SyncUploader::default();
        uploader
            .post_usage(&hub, "", &range("2026-11-28T00:00:00.000Z", 100))
            .await
            .unwrap();
        uploader
            .post_usage(&hub, "", &range("2026-11-28T00:01:00.000Z", 101))
            .await
            .unwrap();
        let (requests, first_revision) = server.join().unwrap();
        let paths: Vec<&str> = requests.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "/api/ingest",
                "/api/fixed-ranges?deviceId=d",
                "/api/ingest",
                "/api/fixed-ranges?deviceId=d",
                "/api/fixed-ranges?deviceId=d"
            ]
        );
        let rejected_delta: Value = serde_json::from_str(&requests[3].1).unwrap();
        assert!(
            rejected_delta.get("delta").is_some() || rejected_delta.get("indexDelta").is_some(),
            "the rejected publication must be incremental: {rejected_delta}"
        );
        let nested_base = rejected_delta
            .pointer("/delta/baseRevision")
            .or_else(|| rejected_delta.pointer("/indexDelta/baseRevision"))
            .and_then(Value::as_str)
            .unwrap();
        assert_eq!(nested_base, first_revision);
        let resent_full: Value = serde_json::from_str(&requests[4].1).unwrap();
        assert!(resent_full.get("firstPage").is_none());
        assert!(resent_full.get("delta").is_none());
        assert!(resent_full.get("indexDelta").is_none());
        assert_ne!(resent_full["revision"].as_str().unwrap(), first_revision);
        assert!(
            resent_full["rows"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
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
        let encoded =
            fixed_range_full_pages(&too_many_pages, TitleSyncOptions::disabled()).unwrap();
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
        assert!(
            fixed_range_full_pages(&oversized, TitleSyncOptions::disabled())
                .unwrap()
                .is_none()
        );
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
            .shift_remove("dailySessionPeriods");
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
    async fn compact_ingest_keeps_consent_titles_without_invalid_generation() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_http_request_full(&mut stream);
                requests.push(request);
                let response = match index {
                    0 => {
                        "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"dailySessionRanges\":1,\"upload\":{\"version\":1,\"revision\":\"ordinary-r1\"}}"
                    }
                    1 => "{\"complete\":true}",
                    _ => "{\"ok\":true,\"deviceId\":\"d\",\"compactAck\":true}",
                };
                write_test_response(&mut stream, "200 OK", response);
            }
            requests
        });
        let mut summary = compact_fixture_summary();
        for section in ["today", "month"] {
            for session in summary[section]["sessions"]
                .as_object_mut()
                .unwrap()
                .values_mut()
            {
                session["title"] = Value::from("compact private title");
                session["firstUserMessage"] = Value::from("compact private prompt");
            }
        }
        let mut uploader = SyncUploader::default();
        uploader
            .post_usage_with_titles(
                &format!("http://{address}"),
                "",
                &summary,
                TitleSyncOptions {
                    sync_session_titles: true,
                    session_title_sync_generation: Some(0),
                },
            )
            .await
            .unwrap();
        let requests = server.join().unwrap();
        assert_eq!(
            requests
                .iter()
                .map(|request| request.path.as_str())
                .collect::<Vec<_>>(),
            vec![
                "/api/ingest",
                "/api/fixed-ranges?deviceId=d",
                "/api/ingest/compact"
            ]
        );
        for request in &requests {
            assert!(!request.body.contains("compact private prompt"));
        }
        assert!(!requests[0].body.contains("sessionTitleSyncGeneration"));
        assert!(!requests[2].body.contains("sessionTitleSyncGeneration"));
        assert!(requests[0].body.contains("compact private title"));
        assert!(!requests[2].body.contains("compact private title"));
        assert!(
            requests[1]
                .body
                .contains("\"sessionTitleSyncGeneration\":0")
        );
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
    async fn malformed_compact_response_is_a_caller_error_without_clearing_baselines() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let mut fixed_revision = String::new();
            for index in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                if index == 1 {
                    fixed_revision = serde_json::from_str::<Value>(&body).unwrap()["revision"]
                        .as_str()
                        .unwrap()
                        .to_string();
                }
                requests.push((path, body));
                let response = match index {
                    0 => "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"dailySessionRanges\":1,\"upload\":{\"version\":1,\"revision\":\"ordinary-r1\"}}".to_string(),
                    1 => "{\"complete\":true}".to_string(),
                    2 => "not json".to_string(),
                    3 => format!("{{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeBatch\":1,\"fixedRangeIndexDelta\":1,\"fixedRangeRevision\":\"{fixed_revision}\",\"dailySessionRanges\":1,\"upload\":{{\"version\":1,\"revision\":\"ordinary-r2\"}}}}"),
                    _ => "{\"ok\":true,\"compactAck\":true}".to_string(),
                };
                write_test_response(&mut stream, "200 OK", &response);
            }
            requests
        });
        let hub = format!("http://{address}");
        let summary = compact_fixture_summary();
        let mut uploader = SyncUploader::default();
        assert!(uploader.post_usage(&hub, "", &summary).await.is_err());
        let second = uploader.post_usage(&hub, "", &summary).await.unwrap();
        assert_eq!(second.get("compactAck"), Some(&Value::Bool(true)));

        let requests = server.join().unwrap();
        let paths: Vec<&str> = requests.iter().map(|(path, _)| path.as_str()).collect();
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
        let second_delta: Value = serde_json::from_str(&requests[3].1).unwrap();
        assert_eq!(
            second_delta["baseRevision"], "ordinary-r1",
            "the malformed final compact body is outside the uploader state machine"
        );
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

    fn title_wire_summary() -> Value {
        serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-11-28T00:00:00.000Z",
            "today":{"totalTokens":2,"sessions":{"claude:s":{
                "client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28",
                "title":"  agreed   title  ","firstUserMessage":"private prompt","customTitle":"private custom"
            }}},
            "month":{"totalTokens":2,"sessions":{"claude:s":{
                "client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28",
                "title":"  agreed   title  ","firstUserMessage":"private prompt","customTitle":"private custom"
            }}},
            "allTime":{"totalTokens":2,"sessions":{"claude:old":{
                "client":"claude","sessionId":"old","totalTokens":1,"title":"must never upload"
            }}}
        })
    }

    #[test]
    fn ordinary_payload_follows_js_consent_and_generation_boundary() {
        let summary = title_wire_summary();
        let enabled = build_sync_payload(
            &summary,
            BuildOptions {
                title_options: TitleSyncOptions::enabled(7),
                ..BuildOptions::default()
            },
        )
        .unwrap();
        assert_eq!(enabled["sessionTitleSyncGeneration"], 7);
        assert_eq!(
            enabled["today"]["sessions"]["claude:s"]["title"],
            "agreed title"
        );
        assert!(
            enabled["today"]["sessions"]["claude:s"]
                .get("firstUserMessage")
                .is_none()
        );
        assert!(
            enabled["today"]["sessions"]["claude:s"]
                .get("customTitle")
                .is_none()
        );
        assert!(!jssemantics::stringify(&enabled).contains("must never upload"));

        for generation in [None, Some(0), Some(MAX_SAFE_INTEGER + 1)] {
            let payload = build_sync_payload(
                &summary,
                BuildOptions {
                    title_options: TitleSyncOptions {
                        sync_session_titles: true,
                        session_title_sync_generation: generation,
                    },
                    ..BuildOptions::default()
                },
            )
            .unwrap();
            let wire = jssemantics::stringify(&payload);
            assert!(payload.get("sessionTitleSyncGeneration").is_none());
            assert_eq!(
                payload["today"]["sessions"]["claude:s"]["title"], "agreed title",
                "generation {generation:?} must not alter title consent"
            );
            assert!(!wire.contains("private prompt"));
            assert!(!wire.contains("private custom"));
        }

        let disabled = build_upload_payload(&summary).unwrap();
        let wire = jssemantics::stringify(&disabled);
        assert!(!wire.contains("agreed title"));
        assert!(!wire.contains("private prompt"));
    }

    #[test]
    fn fixed_range_pages_carry_generation_and_block_cross_generation_delta() {
        let mut record = title_wire_summary();
        record["nativeRangeWindows"] =
            serde_json::json!({"week":{"start":"2026-11-23","end":"2026-11-28"}});
        record["nativeRanges"] = serde_json::json!({"week":{"totalTokens":2,"clients":{},"projects":{},"sessions":{"claude:s":{
            "client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28",
            "title":"fixed title","firstUserMessage":"private prompt"
        }}}});
        let enabled = fixed_range_full_pages(&record, TitleSyncOptions::enabled(7))
            .unwrap()
            .unwrap();
        assert_eq!(enabled[0]["sessionTitleSyncGeneration"], 7);
        let wire = jssemantics::stringify(&Value::Array(enabled.clone()));
        assert!(wire.contains("fixed title"));
        assert!(!wire.contains("private prompt"));
        let disabled = fixed_range_full_pages(&record, TitleSyncOptions::disabled())
            .unwrap()
            .unwrap();
        assert!(disabled[0].get("sessionTitleSyncGeneration").is_none());
        let disabled_wire = jssemantics::stringify(&Value::Array(disabled));
        assert!(!disabled_wire.contains("fixed title"));
        for generation in [None, Some(0), Some(MAX_SAFE_INTEGER + 1)] {
            let invalid = fixed_range_full_pages(
                &record,
                TitleSyncOptions {
                    sync_session_titles: true,
                    session_title_sync_generation: generation,
                },
            )
            .unwrap()
            .unwrap();
            match generation {
                None => assert!(
                    invalid[0].get("sessionTitleSyncGeneration").is_none(),
                    "an absent JS generation serializes as an omitted page property"
                ),
                Some(value) => assert_eq!(invalid[0]["sessionTitleSyncGeneration"], value),
            }
            let invalid_wire = jssemantics::stringify(&Value::Array(invalid.clone()));
            assert!(invalid_wire.contains("fixed title"));
            assert!(!invalid_wire.contains("private prompt"));
        }

        let mut next = enabled.clone();
        next[0]["sessionTitleSyncGeneration"] = Value::from(8);
        let encoded = fixed_range_delta_pages(&enabled, &next).unwrap();
        assert!(
            encoded.iter().all(|page| page.get("delta").is_none()),
            "a generation change must fall back to full pages"
        );
        let same = fixed_range_delta_pages(&enabled, &enabled).unwrap();
        assert!(same[0].get("delta").is_some() || same[0].get("rows").is_some());

        let zero_options = TitleSyncOptions {
            sync_session_titles: true,
            session_title_sync_generation: Some(0),
        };
        let zero = fixed_range_full_pages(&record, zero_options)
            .unwrap()
            .unwrap();
        let zero_delta = fixed_range_delta_pages(&zero, &zero).unwrap();
        assert!(zero_delta[0].get("delta").is_some() || zero_delta[0].get("rows").is_some());
        let mut missing = zero.clone();
        missing[0]
            .as_object_mut()
            .unwrap()
            .shift_remove("sessionTitleSyncGeneration");
        let missing_delta = fixed_range_delta_pages(&zero, &missing).unwrap();
        assert!(missing_delta[0].get("delta").is_none());
    }

    #[tokio::test]
    async fn fixed_range_generation_change_republishes_full_pages() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_http_request_full(&mut stream);
                let response = if request.path.starts_with("/api/fixed-ranges") {
                    "{\"complete\":true}"
                } else {
                    "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1,\"fixedRangeDelta\":1,\"fixedRangeIndexDelta\":1}"
                };
                requests.push(request);
                write_test_response(&mut stream, "200 OK", response);
                assert!(index < 4);
            }
            requests
        });
        let summary = serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-11-28T00:00:00.000Z",
            "today":{"totalTokens":2,"sessions":{}},
            "month":{"totalTokens":2,"sessions":{}},
            "allTime":{"totalTokens":2,"sessions":{}},
            "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
            "nativeRanges":{"week":{"totalTokens":2,"clients":{},"projects":{},"sessions":{"claude:s":{
                "client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28","title":"fixed title"
            }}}}
        });
        let hub = format!("http://{address}");
        let mut uploader = SyncUploader::default();
        uploader
            .post_usage_with_titles(&hub, "", &summary, TitleSyncOptions::enabled(7))
            .await
            .unwrap();
        uploader
            .post_usage_with_titles(&hub, "", &summary, TitleSyncOptions::enabled(8))
            .await
            .unwrap();
        let requests = server.join().unwrap();
        let fixed: Vec<&TestRequest> = requests
            .iter()
            .filter(|request| request.path.starts_with("/api/fixed-ranges"))
            .collect();
        assert_eq!(
            fixed.len(),
            2,
            "paths: {:?}",
            requests
                .iter()
                .map(|request| &request.path)
                .collect::<Vec<_>>()
        );
        let first: Value = serde_json::from_str(&fixed[0].body).unwrap();
        let second: Value = serde_json::from_str(&fixed[1].body).unwrap();
        assert_eq!(first["sessionTitleSyncGeneration"], 7);
        assert_eq!(second["sessionTitleSyncGeneration"], 8);
        assert!(second.get("rows").is_some());
        assert!(second.get("delta").is_none());
        assert!(second.get("indexDelta").is_none());
    }

    #[tokio::test]
    async fn fixed_range_key_uses_the_raw_generation_null_bit_like_js() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_http_request_full(&mut stream);
                let response = if request.path.starts_with("/api/fixed-ranges") {
                    "{\"complete\":true}"
                } else {
                    "{\"ok\":true,\"deviceId\":\"d\",\"fixedRanges\":1}"
                };
                requests.push(request);
                write_test_response(&mut stream, "200 OK", response);
            }
            requests
        });
        let summary = serde_json::json!({
            "deviceId":"d",
            "updatedAt":"2026-11-28T00:00:00.000Z",
            "today":{"totalTokens":2,"sessions":{}},
            "month":{"totalTokens":2,"sessions":{}},
            "allTime":{"totalTokens":2,"sessions":{}},
            "nativeRangeWindows":{"week":{"start":"2026-11-23","end":"2026-11-28"}},
            "nativeRanges":{"week":{"totalTokens":2,"clients":{},"projects":{},"sessions":{"claude:s":{
                "client":"claude","sessionId":"s","totalTokens":2,"costUsd":0,"model":"m","date":"2026-11-28","title":"fixed title"
            }}}}
        });
        let hub = format!("http://{address}");
        let mut uploader = SyncUploader::default();
        uploader
            .post_usage_with_titles(&hub, "", &summary, TitleSyncOptions::disabled())
            .await
            .unwrap();
        uploader
            .post_usage_with_titles(
                &hub,
                "",
                &summary,
                TitleSyncOptions {
                    sync_session_titles: true,
                    session_title_sync_generation: None,
                },
            )
            .await
            .unwrap();
        uploader
            .post_usage_with_titles(
                &hub,
                "",
                &summary,
                TitleSyncOptions {
                    sync_session_titles: true,
                    session_title_sync_generation: Some(0),
                },
            )
            .await
            .unwrap();
        uploader
            .post_usage_with_titles(
                &hub,
                "",
                &summary,
                TitleSyncOptions {
                    sync_session_titles: true,
                    session_title_sync_generation: Some(0),
                },
            )
            .await
            .unwrap();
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
                "/api/ingest",
                "/api/ingest",
                "/api/fixed-ranges?deviceId=d",
                "/api/ingest"
            ]
        );
        assert!(
            !requests[1].body.contains("sessionTitleSyncGeneration"),
            "the missing generation shares the JSON null key bit and must not republish"
        );
        assert!(
            requests[4]
                .body
                .contains("\"sessionTitleSyncGeneration\":0")
        );
    }

    #[tokio::test]
    async fn payload_too_large_retry_retains_generation_and_title() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let (_, body) = read_http_request(&mut stream);
                bodies.push(body);
                if index == 0 {
                    write_test_response(&mut stream, "413 Payload Too Large", "{}");
                } else {
                    write_test_response(&mut stream, "200 OK", "{\"ok\":true,\"deviceId\":\"d\"}");
                }
            }
            bodies
        });
        let mut sessions = Map::new();
        for index in 0..300 {
            sessions.insert(format!("claude:s{index}"), serde_json::json!({
                "client":"claude","sessionId":format!("s{index}"),"totalTokens":1,"costUsd":0,"model":"m","date":"2026-11-28",
                "title":"retained title","firstUserMessage":"private prompt","padding":"x".repeat(5000)
            }));
        }
        let summary = serde_json::json!({
            "deviceId":"d",
            "today":{"totalTokens":300,"sessions":sessions},
            "month":{"totalTokens":300,"sessions":{}},
            "allTime":{"totalTokens":300,"sessions":{}}
        });
        let mut uploader = SyncUploader::default();
        uploader
            .post_usage_with_titles(
                &format!("http://{address}"),
                "",
                &summary,
                TitleSyncOptions::enabled(7),
            )
            .await
            .unwrap();
        let bodies = server.join().unwrap();
        assert_eq!(bodies.len(), 2);
        for body in bodies {
            assert!(body.contains("\"sessionTitleSyncGeneration\":7"));
            assert!(body.contains("retained title"));
            assert!(!body.contains("private prompt"));
        }
    }
}
