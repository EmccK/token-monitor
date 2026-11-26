//! The Rust port of `src/shared/clientHealth.js`.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

const MAX_CHECKS_PER_CLIENT: f64 = 12.0;
const MAX_DIAGNOSTICS_PER_CLIENT: usize = 4;
const MAX_TRACKED_CLIENTS: usize = 64;
const MAX_TIMESTAMP_LENGTH: usize = 32;
const MAX_CLIENT_ID_LENGTH: usize = 40;
const MAX_SYNC_EXIT_CODE: f64 = 2_147_483_647.0;
const MAX_SYNC_DETAIL_INPUT_LENGTH: usize = 8 * 1024;

const COLLECTION_STATES: [&str; 6] = ["direct", "idle", "pending", "ok", "failed", "unknown"];
const OVERALL_STATES: [&str; 5] = ["healthy", "waiting", "attention", "unavailable", "unknown"];
const FAILURE_STAGES: [&str; 4] = ["spawn", "timeout", "process-exit", "unknown"];
const DETAIL_CODES: [&str; 10] = [
    "language-server-not-found",
    "rpc-failed",
    "permission-denied",
    "cache-write-failed",
    "invalid-response",
    "network-timeout",
    "network-failed",
    "authentication-failed",
    "sync-lock-present",
    "unknown",
];
const DIAGNOSTIC_CODES: [&str; 8] = [
    "source-missing",
    "sync-failed",
    "sync-timeout",
    "sync-spawn-failed",
    "sync-exit-error",
    "sync-lock-present",
    "no-usage-observed",
    "wsl-detected-no-data",
];
const CHECK_IDS: [&str; 78] = [
    "wsl-home",
    "amp-threads",
    "antigravity-cli-data",
    "antigravity-extension-data",
    "antigravity-ide-source",
    "catpaw-data",
    "catpaw-db",
    "cherrystudio-db",
    "cherrystudio-transcripts",
    "claude-desktop-cache",
    "claude-desktop-transcripts",
    "claude-projects",
    "claude-transcripts",
    "cline-cli-sessions",
    "cline-tasks",
    "codebuddy-extension-logs",
    "codebuddy-projects",
    "codex-sessions",
    "commandcode-projects",
    "custom-scan-path",
    "copilot-data",
    "copilot-otel",
    "copilot-otel-exporter",
    "copilot-session-store",
    "copilot-session-state",
    "devin-cli-db",
    "devin-desktop-acp",
    "droid-sessions",
    "dsh-sessions",
    "fx-sessions",
    "gemini-sessions",
    "goose-db",
    "grok-sessions",
    "grok-unified-log",
    "hermes-home",
    "hermes-profile",
    "jcode-sessions",
    "junie-sessions",
    "kilo-db",
    "kilocode-tasks",
    "kimi-code-sessions",
    "kimi-sessions",
    "kiro-cli-data",
    "kiro-ide-globalstorage",
    "kiro-sessions",
    "lmstudio-server-logs",
    "mcode-sessions",
    "mimocode-data",
    "mimocode-orca-data",
    "mistral-sessions",
    "muse-sessions",
    "omp-sessions",
    "opencode-data",
    "opencodereview-sessions",
    "openclaw-agents",
    "pi-sessions",
    "prime-agent-artifacts",
    "prime-agent-sessions",
    "proma-sessions",
    "qoder-projects",
    "qodercn-db",
    "qodercn-projects",
    "reasonix-stats",
    "qwen-projects",
    "senpi-omo-memory",
    "senpi-omo-sessions",
    "senpi-sessions",
    "senpi-task-children",
    "tokscale-antigravity-cache",
    "t3-antigravity-acp",
    "tokscale-cursor-cache",
    "unsloth-db",
    "vscode-empty-window-sessions",
    "vscode-workspace-storage",
    "workbuddy-projects",
    "zcode-cli-db",
    "zcode-projects",
    "zed-threads",
];

fn truthy(v: &Value) -> bool {
    jssemantics::truthy(v)
}

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_object().and_then(|o| o.get(key))
}

fn string_or_empty(value: &Value) -> String {
    if truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

/// `String(value ?? '')` — null/undefined become the empty string.
fn string_coalesce(value: &Value) -> String {
    if value.is_null() || jssemantics::is_undefined(value) {
        String::new()
    } else {
        jssemantics::string_convert(value)
    }
}

/// Port of `normalizeClientSyncFailureStage` (`src/shared/clientHealth.js:80`).
pub fn normalize_client_sync_failure_stage(value: Value) -> Result<Value, String> {
    let stage = jssemantics::js_trim(&string_coalesce(&value)).to_lowercase();
    if stage.is_empty() {
        return Ok(Value::Null);
    }
    if FAILURE_STAGES.contains(&stage.as_str()) {
        Ok(Value::String(stage))
    } else {
        Ok(Value::String(String::from("unknown")))
    }
}

/// Port of `normalizeClientSyncExitCode` (`src/shared/clientHealth.js:86`).
pub fn normalize_client_sync_exit_code(value: Value) -> Result<Value, String> {
    let is_num_or_str = matches!(value, Value::Number(_) | Value::String(_))
        || value
            .as_object()
            .is_some_and(|o| o.len() == 1 && o.contains_key("$num"));
    if !is_num_or_str {
        return Ok(Value::Null);
    }
    let raw = jssemantics::js_trim(&jssemantics::string_convert(&value)).to_string();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(Value::Null);
    }
    let code = jssemantics::string_to_number(&raw);
    if code.is_finite()
        && code.fract() == 0.0
        && code.abs() < 9_007_199_254_740_992.0
        && (0.0..=MAX_SYNC_EXIT_CODE).contains(&code)
    {
        return Ok(crate::js::number(code));
    }
    Ok(Value::Null)
}

/// Port of `normalizeClientSyncDetailCode` (`src/shared/clientHealth.js:94`).
pub fn normalize_client_sync_detail_code(value: Value) -> Result<Value, String> {
    let code = jssemantics::js_trim(&string_coalesce(&value)).to_lowercase();
    if code.is_empty() {
        return Ok(Value::Null);
    }
    if DETAIL_CODES.contains(&code.as_str()) {
        Ok(Value::String(code))
    } else {
        Ok(Value::String(String::from("unknown")))
    }
}

/// `boundedSyncDetailText` — cap by code POINTS after measuring UTF-16 length.
fn bounded_sync_detail_text(value: &Value) -> String {
    let raw = string_coalesce(value);
    if raw.encode_utf16().count() <= MAX_SYNC_DETAIL_INPUT_LENGTH {
        return raw;
    }
    raw.chars().take(MAX_SYNC_DETAIL_INPUT_LENGTH).collect()
}

fn ascii_regex(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("static pattern compiles")
}

fn regex_test(pattern: &str, text: &str) -> bool {
    ascii_regex(pattern).is_match(text)
}

/// Port of `classifyClientSyncDetailCode` (`src/shared/clientHealth.js:116`).
pub fn classify_client_sync_detail_code(value: Value) -> Result<Value, String> {
    if value.is_null() {
        return Err(String::from(
            "Cannot read properties of null (reading 'client')",
        ));
    }
    let client = get(&value, "client")
        .map(string_or_empty)
        .unwrap_or_default();
    let text = get(&value, "text").cloned().unwrap_or(Value::Null);
    let bounded = bounded_sync_detail_text(&text);
    let message = jssemantics::js_trim(&bounded).to_lowercase();
    if message.is_empty() {
        return Ok(Value::Null);
    }
    let m = message.as_str();
    let result = if regex_test(
        r"permission denied|access is denied|operation not permitted|(?-u:\b)eacces(?-u:\b)|(?-u:\b)eperm(?-u:\b)",
        m,
    ) {
        Some("permission-denied")
    } else if regex_test(r"no space left on device|read-only file system", m)
        || regex_test(
            r"failed to (?:create|persist|write|save).*(?:cache|artifact|manifest)",
            m,
        )
        || regex_test(
            r"(?:cache|artifact|manifest).*(?:write|persist|save).*(?:failed|error)",
            m,
        )
    {
        Some("cache-write-failed")
    } else if regex_test(
        r"session (?:token )?(?:expired|invalid)|invalid (?:api )?token|not authenticated|re-authenticate|unauthorized|forbidden|status\s+(?:401|403)(?-u:\b)",
        m,
    ) {
        Some("authentication-failed")
    } else if regex_test(
        r"(?-u:\b)(?:etimedout|network|https?|request|connect(?:ion)?|socket|tcp|tls|dns)(?-u:\b)",
        m,
    ) && regex_test(
        r"(?-u:\b)(?:etimedout|timed out|timeout|deadline exceeded|deadline has elapsed)(?-u:\b)",
        m,
    ) {
        Some("network-timeout")
    } else if regex_test(
        r"malformed.*response|invalid response|expected csv format|failed to parse response|invalid json",
        m,
    ) {
        Some("invalid-response")
    } else if client == "antigravity"
        && regex_test(
            r"cannot discover .*language servers?|language server.*(?:not found|unavailable)|no .*language servers?",
            m,
        )
    {
        Some("language-server-not-found")
    } else if client == "antigravity"
        && regex_test(
            r"(?-u:\b)rpc(?-u:\b).*(?:fail|error)|(?:fail|error).*(?-u:\b)rpc(?-u:\b)|failed to connect to antigravity rpc",
            m,
        )
    {
        Some("rpc-failed")
    } else if client == "antigravity"
        && regex_test(r"antigravity sync lock at .* already exists", m)
    {
        Some("sync-lock-present")
    } else if regex_test(
        r"failed to connect|connection refused|connection reset|could not resolve|(?-u:\b)dns(?-u:\b)|(?-u:\b)network(?-u:\b)",
        m,
    ) {
        Some("network-failed")
    } else {
        None
    };
    Ok(match result {
        Some(code) => Value::String(String::from(code)),
        None => Value::Null,
    })
}

fn bounded_count(value: &Value) -> f64 {
    let parsed = jssemantics::to_number(value);
    if !parsed.is_finite() || parsed <= 0.0 {
        return 0.0;
    }
    parsed.floor().min(MAX_CHECKS_PER_CLIENT)
}

fn bounded_tokens(value: &Value) -> f64 {
    let parsed = jssemantics::to_number(value);
    if parsed.is_finite() && parsed > 0.0 {
        parsed
    } else {
        0.0
    }
}

fn normalize_timestamp(value: &Value) -> String {
    let raw_full = string_or_empty(value);
    let trimmed = jssemantics::js_trim(&raw_full);
    let units: Vec<u16> = trimmed.encode_utf16().take(MAX_TIMESTAMP_LENGTH).collect();
    let raw = String::from_utf16_lossy(&units);
    if raw.is_empty() {
        return String::new();
    }
    match jssemantics::parse_iso_ms(&raw) {
        Some(ms) => iso_from_ms(ms),
        None => String::new(),
    }
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let secs_of_day = ms.rem_euclid(86_400_000) / 1000;
    let millis = ms.rem_euclid(1000);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = secs_of_day % 3600 / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// `normalizeDay` — shape, then calendar-validity by UTC round-trip.
fn normalize_day(value: &Value) -> String {
    let raw_full = string_or_empty(value);
    let trimmed = jssemantics::js_trim(&raw_full);
    let units: Vec<u16> = trimmed.encode_utf16().take(10).collect();
    let raw = String::from_utf16_lossy(&units);
    let bytes = raw.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !raw.bytes().all(|b| b.is_ascii_digit() || b == b'-')
    {
        return String::new();
    }
    let digits_only = raw.replace('-', "");
    if !digits_only.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    let year: i64 = raw[0..4].parse().unwrap_or(0);
    let month: u32 = raw[5..7].parse().unwrap_or(0);
    let day: u32 = raw[8..10].parse().unwrap_or(0);
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return String::new();
    }
    raw
}

/// Port of `deriveClientOverall` (`src/shared/clientHealth.js:340`).
pub fn derive_client_overall(health: Value) -> Result<Value, String> {
    let source_state = get(&health, "source")
        .and_then(|s| get(s, "state"))
        .and_then(Value::as_str);
    let collection_state = get(&health, "collection")
        .and_then(|c| get(c, "state"))
        .and_then(Value::as_str);
    let source_known = matches!(source_state, Some("detected") | Some("missing"));
    let collection_known = matches!(
        collection_state,
        Some("direct") | Some("idle") | Some("pending") | Some("ok") | Some("failed")
    );
    if !source_known || !collection_known {
        return Ok(Value::String(String::from("unknown")));
    }
    if collection_state == Some("failed") {
        return Ok(Value::String(String::from("attention")));
    }
    if source_state == Some("missing") {
        return Ok(Value::String(String::from("unavailable")));
    }
    let live = get(&health, "data")
        .and_then(|d| get(d, "liveTokens"))
        .cloned()
        .unwrap_or(Value::Null);
    if bounded_tokens(&live) > 0.0 {
        return Ok(Value::String(String::from("healthy")));
    }
    Ok(Value::String(String::from("waiting")))
}

/// Port of `deriveLegacyClientStatus` (`src/shared/clientHealth.js:358`).
pub fn derive_legacy_client_status(health: Value) -> Result<Value, String> {
    let live = get(&health, "data")
        .and_then(|d| get(d, "liveTokens"))
        .cloned()
        .unwrap_or(Value::Null);
    if bounded_tokens(&live) > 0.0 {
        return Ok(Value::String(String::from("active")));
    }
    let source_state = get(&health, "source")
        .and_then(|s| get(s, "state"))
        .and_then(Value::as_str);
    Ok(Value::String(String::from(
        if source_state == Some("detected") {
            "waiting"
        } else {
            "missing"
        },
    )))
}

fn normalize_checks(value: &Value) -> Vec<Value> {
    let Value::Array(items) = value else {
        return vec![];
    };
    let mut checks: Vec<Value> = vec![];
    let mut seen: Vec<String> = vec![];
    for entry in items {
        if checks.len() as f64 >= MAX_CHECKS_PER_CLIENT {
            break;
        }
        let id = jssemantics::js_trim(&string_or_empty(
            &get(entry, "id").cloned().unwrap_or(Value::Null),
        ))
        .to_string();
        if !CHECK_IDS.contains(&id.as_str()) || seen.contains(&id) {
            continue;
        }
        seen.push(id.clone());
        let mut check = Map::new();
        check.insert(String::from("id"), Value::String(id));
        check.insert(
            String::from("exists"),
            Value::Bool(get(entry, "exists") == Some(&Value::Bool(true))),
        );
        checks.push(Value::Object(check));
    }
    checks
}

fn diagnostic_agrees(code: &str, entry: &Value) -> bool {
    if code.starts_with("sync-") {
        return get(entry, "collection")
            .and_then(|c| get(c, "state"))
            .and_then(Value::as_str)
            == Some("failed");
    }
    if code == "source-missing" {
        return get(entry, "source")
            .and_then(|s| get(s, "state"))
            .and_then(Value::as_str)
            == Some("missing");
    }
    if code == "no-usage-observed" {
        let detected = get(entry, "source")
            .and_then(|s| get(s, "state"))
            .and_then(Value::as_str)
            == Some("detected");
        let live = get(entry, "data")
            .and_then(|d| get(d, "liveTokens"))
            .cloned()
            .unwrap_or(Value::Null);
        return detected && live == 0;
    }
    true
}

fn normalize_diagnostics(value: &Value, entry: &Value) -> Vec<Value> {
    let Value::Array(items) = value else {
        return vec![];
    };
    let mut out: Vec<Value> = vec![];
    let mut seen: Vec<String> = vec![];
    for item in items {
        if out.len() >= MAX_DIAGNOSTICS_PER_CLIENT {
            break;
        }
        let code = jssemantics::js_trim(&string_or_empty(
            &get(item, "code").cloned().unwrap_or(Value::Null),
        ))
        .to_string();
        if !DIAGNOSTIC_CODES.contains(&code.as_str()) || seen.contains(&code) {
            continue;
        }
        if !diagnostic_agrees(&code, entry) {
            continue;
        }
        seen.push(code.clone());
        let mut diag = Map::new();
        diag.insert(String::from("code"), Value::String(code));
        out.push(Value::Object(diag));
    }
    out
}

fn normalize_entry(value: &Value) -> Value {
    let collection_state_raw = get(value, "collection")
        .and_then(|c| get(c, "state"))
        .cloned()
        .unwrap_or(Value::Null);
    let collection_state =
        jssemantics::js_trim(&string_or_empty(&collection_state_raw)).to_string();
    let checked_count = bounded_count(
        &get(value, "source")
            .and_then(|s| get(s, "checkedCount"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    let detected_raw = bounded_count(
        &get(value, "source")
            .and_then(|s| get(s, "detectedCount"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    let detected_count = detected_raw.min(checked_count);
    let state = if checked_count == 0.0 {
        "unknown"
    } else if detected_count > 0.0 {
        "detected"
    } else {
        "missing"
    };
    let mut source = Map::new();
    source.insert(String::from("state"), Value::String(String::from(state)));
    source.insert(
        String::from("detectedCount"),
        crate::js::number(detected_count),
    );
    source.insert(
        String::from("checkedCount"),
        crate::js::number(checked_count),
    );
    let mut collection = Map::new();
    collection.insert(
        String::from("state"),
        Value::String(if COLLECTION_STATES.contains(&collection_state.as_str()) {
            collection_state.clone()
        } else {
            String::from("unknown")
        }),
    );
    let mut data = Map::new();
    let live = bounded_tokens(
        &get(value, "data")
            .and_then(|d| get(d, "liveTokens"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    data.insert(String::from("liveTokens"), crate::js::number(live));
    let mut entry = Map::new();
    entry.insert(String::from("source"), Value::Object(source.clone()));
    entry.insert(
        String::from("collection"),
        Value::Object(collection.clone()),
    );
    entry.insert(String::from("data"), Value::Object(data.clone()));

    let checks = normalize_checks(
        &get(value, "source")
            .and_then(|s| get(s, "checks"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    let exists_count = checks
        .iter()
        .filter(|c| get(c, "exists") == Some(&Value::Bool(true)))
        .count();
    let checks_agree =
        checks.len() as f64 == checked_count && exists_count as f64 == detected_count;
    if !checks.is_empty() && checks_agree {
        source.insert(String::from("checks"), Value::Array(checks));
    }
    let last_attempt = normalize_timestamp(
        &get(value, "collection")
            .and_then(|c| get(c, "lastAttemptAt"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    if !last_attempt.is_empty() {
        collection.insert(String::from("lastAttemptAt"), Value::String(last_attempt));
    }
    let last_success = normalize_timestamp(
        &get(value, "collection")
            .and_then(|c| get(c, "lastSuccessAt"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    if !last_success.is_empty() {
        collection.insert(String::from("lastSuccessAt"), Value::String(last_success));
    }
    if collection.get("state").and_then(Value::as_str) == Some("failed") {
        let stage = normalize_client_sync_failure_stage(
            get(value, "collection")
                .and_then(|c| get(c, "syncFailureStage"))
                .cloned()
                .unwrap_or(Value::Null),
        )
        .unwrap_or(Value::Null);
        if !stage.is_null() {
            collection.insert(String::from("syncFailureStage"), stage);
        }
        let exit = normalize_client_sync_exit_code(
            get(value, "collection")
                .and_then(|c| get(c, "syncExitCode"))
                .cloned()
                .unwrap_or(Value::Null),
        )
        .unwrap_or(Value::Null);
        if !exit.is_null() {
            collection.insert(String::from("syncExitCode"), exit);
        }
        let detail = normalize_client_sync_detail_code(
            get(value, "collection")
                .and_then(|c| get(c, "syncDetailCode"))
                .cloned()
                .unwrap_or(Value::Null),
        )
        .unwrap_or(Value::Null);
        if !detail.is_null() {
            collection.insert(String::from("syncDetailCode"), detail);
        }
    }
    let last_day = normalize_day(
        &get(value, "data")
            .and_then(|d| get(d, "lastActivityDay"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    if !last_day.is_empty() {
        data.insert(String::from("lastActivityDay"), Value::String(last_day));
    }
    entry.insert(String::from("source"), Value::Object(source));
    entry.insert(String::from("collection"), Value::Object(collection));
    entry.insert(String::from("data"), Value::Object(data));

    let diagnostics = normalize_diagnostics(
        &get(value, "diagnostics").cloned().unwrap_or(Value::Null),
        &Value::Object(entry.clone()),
    );
    if !diagnostics.is_empty() {
        entry.insert(String::from("diagnostics"), Value::Array(diagnostics));
    }
    let overall = derive_client_overall(Value::Object(entry.clone())).unwrap_or(Value::Null);
    entry.insert(String::from("overall"), overall);
    Value::Object(entry)
}

fn is_prototype_key(key: &str) -> bool {
    matches!(key, "__proto__" | "constructor" | "prototype")
}

/// Port of `normalizeClientHealth` (`src/shared/clientHealth.js:465`).
/// The injected normalizer cannot cross the wire, so this is the default-id form.
pub fn normalize_client_health(value: Value) -> Result<Value, String> {
    if !truthy(&value) || !value.is_object() || value.is_array() {
        return Ok(Value::Null);
    }
    let Some(source) = get(&value, "clients") else {
        return Ok(Value::Null);
    };
    if !truthy(source) || !source.is_object() || source.is_array() {
        return Ok(Value::Null);
    }
    let mut clients = Map::new();
    let mut count = 0usize;
    if let Value::Object(map) = source {
        for (raw_id, entry) in jssemantics::key_order(map.keys().cloned())
            .into_iter()
            .map(|k| (k.clone(), map[&k].clone()))
        {
            if count >= MAX_TRACKED_CLIENTS {
                break;
            }
            if raw_id.encode_utf16().count() > MAX_CLIENT_ID_LENGTH || is_prototype_key(&raw_id) {
                continue;
            }
            let id = jssemantics::js_trim(&string_or_empty(&Value::String(raw_id.clone())))
                .to_lowercase();
            if id.is_empty()
                || id.encode_utf16().count() > MAX_CLIENT_ID_LENGTH
                || is_prototype_key(&id)
            {
                continue;
            }
            if clients.contains_key(&id) {
                continue;
            }
            if !truthy(&entry) || !entry.is_object() || entry.is_array() {
                continue;
            }
            clients.insert(id, normalize_entry(&entry));
            count += 1;
        }
    }
    if count == 0 {
        return Ok(Value::Null);
    }
    let mut health = Map::new();
    health.insert(String::from("version"), crate::js::number(1.0));
    health.insert(String::from("clients"), Value::Object(clients));
    let observed = normalize_timestamp(&get(&value, "observedAt").cloned().unwrap_or(Value::Null));
    if !observed.is_empty() {
        health.insert(String::from("observedAt"), Value::String(observed));
    }
    Ok(Value::Object(health))
}

/// Port of `countOverall` (`src/shared/clientHealth.js:499`).
pub fn count_overall(health: Value) -> Result<Value, String> {
    let mut counts = Map::new();
    for state in OVERALL_STATES {
        counts.insert(String::from(state), crate::js::number(0.0));
    }
    if let Some(Value::Object(clients)) = get(&health, "clients") {
        for key in jssemantics::key_order(clients.keys().cloned()) {
            let entry = &clients[&key];
            let state = get(entry, "overall").and_then(Value::as_str).unwrap_or("");
            let canonical = if OVERALL_STATES.contains(&state) {
                state
            } else {
                "unknown"
            };
            let current = jssemantics::as_number(counts.get(canonical).unwrap_or(&Value::Null))
                .unwrap_or(0.0);
            counts.insert(String::from(canonical), crate::js::number(current + 1.0));
        }
    }
    Ok(Value::Object(counts))
}
