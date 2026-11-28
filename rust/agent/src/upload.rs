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
    serde_json::to_string(value).map_or(0, |body| body.len())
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
    let mut body = serde_json::to_string(&payload).unwrap_or_default();
    if body.len() > max_bytes
        && payload
            .get("history")
            .and_then(|history| history.get("dailyTotals"))
            .and_then(Value::as_array)
            .is_some()
    {
        options.omit_daily_totals = true;
        payload = build_sync_payload(summary, options)?;
        body = serde_json::to_string(&payload).unwrap_or_default();
    }
    if body.len() > max_bytes && any_model_throughput(&payload) {
        options.omit_model_throughput = true;
        payload = build_sync_payload(summary, options)?;
        body = serde_json::to_string(&payload).unwrap_or_default();
    }
    if body.len() > max_bytes
        && payload.get("history").is_some_and(Value::is_object)
        && !options.omit_history_token_components
    {
        options.omit_history_token_components = true;
        payload = build_sync_payload(summary, options)?;
        body = serde_json::to_string(&payload).unwrap_or_default();
    }
    if !options.omit_all_time_projects
        && body.len() > max_bytes
        && project_entries(payload.get("allTime").unwrap_or(&Value::Null)) > 0
    {
        options.omit_all_time_projects = true;
        payload = build_sync_payload(summary, options)?;
        body = serde_json::to_string(&payload).unwrap_or_default();
    }
    if body.len() > max_bytes {
        for period_name in ["month", "today"] {
            fit_period_sessions(&mut payload, summary, period_name, max_bytes);
            body = serde_json::to_string(&payload).unwrap_or_default();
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
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn history_key(history: &Value) -> String {
    let body = serde_json::to_string(history).unwrap_or_default();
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

impl SyncUploader {
    fn reset(&mut self) {
        self.acknowledged_history = None;
        self.delta_baseline = None;
        self.fixed_range_key = None;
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
            self.reset();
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
            && summary.get("history").is_some_and(Value::is_object)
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
        if posted.status.is_success()
            && ack
                .as_ref()
                .is_some_and(|ack| ack.get("fixedRanges").and_then(Value::as_u64) == Some(1))
            && summary.get("nativeRanges").is_some_and(Value::is_object)
        {
            if let Err(error) = self.upload_fixed_ranges(url, secret, summary).await {
                eprintln!("fixed range upload deferred: {error}");
            }
        }
        if !posted.status.is_success() {
            return Err(format!(
                "Hub responded {}: {}",
                posted.status.as_u16(),
                posted.text.chars().take(300).collect::<String>()
            ));
        }
        Ok(ack.unwrap_or(Value::Null))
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
            let delta_body = serde_json::to_string(&serde_json::json!({
                "deviceId": device_id,
                "baseRevision": baseline.revision,
                "patch": patch,
            }))
            .map_err(|error| error.to_string())?;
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
    ) -> Result<(), String> {
        let key = serde_json::to_string(&serde_json::json!([
            summary.get("updatedAt").cloned().unwrap_or(Value::Null),
            summary.get("projectsEnabled").and_then(Value::as_bool) != Some(false),
            summary
                .get("nativeRangeWindows")
                .cloned()
                .unwrap_or(Value::Null),
        ]))
        .map_err(|error| error.to_string())?;
        if self.fixed_range_key.as_deref() == Some(key.as_str()) {
            return Ok(());
        }
        let encoded = fixedrangesync_rs::port::encode_fixed_range_snapshot(Some(vec![
            summary.clone(),
            serde_json::json!({"maxPageBytes": 512 * 1024, "preserveSessionTitles": false}),
        ]))?;
        let ranges = encoded
            .get("ranges")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let pages = encoded
            .get("pages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if ranges.is_empty() || pages.len() > 32 {
            return Ok(());
        }
        static REVISION_COUNTER: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let revision = format!(
            "{}-{}",
            now_ms(),
            REVISION_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let base = ingest_url
            .trim_end_matches("/api/ingest")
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
        let total_pages =
            if pages.len() == 1 && pages[0].as_array().is_some_and(|rows| rows.is_empty()) {
                0
            } else {
                pages.len()
            };
        for (page, rows) in pages.iter().enumerate() {
            let mut body = serde_json::json!({
                "observedAt": summary.get("updatedAt").cloned().unwrap_or(Value::Null),
                "revision": revision,
                "page": page,
                "rows": rows,
            });
            if page == 0 {
                body["ranges"] = Value::Object(ranges.clone());
                body["totalPages"] = serde_json::json!(total_pages);
            }
            let mut request = client
                .put(&url)
                .header("content-type", "application/json")
                .body(serde_json::to_string(&body).map_err(|error| error.to_string())?);
            if !secret.is_empty() {
                request = request.header("authorization", format!("Bearer {secret}"));
            }
            let response = request.send().await.map_err(|error| error.to_string())?;
            if !response.status().is_success() {
                return Err(format!(
                    "Fixed range upload failed ({})",
                    response.status().as_u16()
                ));
            }
        }
        self.fixed_range_key = Some(key);
        Ok(())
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
            self.reset();
            return;
        }
        self.delta_baseline = ack
            .and_then(|ack| ack.get("upload"))
            .filter(|upload| upload.get("version").and_then(Value::as_u64) == Some(1))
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

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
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
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        while bytes.len() < header_end + length {
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0, "connection closed before body");
            bytes.extend_from_slice(&chunk[..read]);
        }
        (
            path,
            String::from_utf8(bytes[header_end..header_end + length].to_vec()).unwrap(),
        )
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
