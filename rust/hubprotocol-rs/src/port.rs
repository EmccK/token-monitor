//! The Rust port of `src/shared/hubProtocol.js` (createStatsStreamReceiver
//! excluded: it returns a stateful object, not wire data).

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

#[path = "delta.rs"]
mod delta;

fn truthy(v: &Value) -> bool {
    jssemantics::truthy(v)
}

fn obj(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    obj(value).and_then(|o| o.get(key))
}

fn str_or_empty(value: &Value) -> String {
    if truthy(value) {
        jssemantics::string_convert(value)
    } else {
        String::new()
    }
}

/// Port of `headerValue` (`src/shared/hubProtocol.js:16`).
pub fn header_value(source: Value, name: Value) -> Result<Value, String> {
    // The `.get()` Headers path cannot occur for wire values (no functions).
    let headers = match get(&source, "headers") {
        Some(h) if truthy(h) => h.clone(),
        _ => source.clone(),
    };
    let target = jssemantics::string_convert(&name).to_lowercase();
    // Object.entries() semantics: objects yield their keys, strings their
    // UTF-16 code units by index, arrays their dense elements by index;
    // numbers and booleans yield nothing.
    let mut entries: Vec<(String, Value)> = vec![];
    match &headers {
        Value::Object(map) => {
            for key in jssemantics::key_order(map.keys().cloned()) {
                entries.push((key.clone(), map[&key].clone()));
            }
        }
        Value::String(s) => {
            for (index, unit) in s.encode_utf16().enumerate() {
                let ch = String::from_utf16_lossy(&[unit]);
                entries.push((index.to_string(), Value::String(ch)));
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                entries.push((index.to_string(), item.clone()));
            }
        }
        _ => {}
    }
    for (key, value) in entries {
        if key.to_lowercase() == target {
            return Ok(Value::String(
                jssemantics::js_trim(&str_or_empty(&value)).to_string(),
            ));
        }
    }
    Ok(Value::String(String::new()))
}

/// Port of `wantsMinimalResponse` (`src/shared/hubProtocol.js:24`).
pub fn wants_minimal_response(source: Value) -> Result<Value, String> {
    let value = header_value(
        source,
        Value::String(String::from("x-token-monitor-response")),
    )?;
    let result = value.as_str().unwrap_or("").to_lowercase() == "minimal";
    Ok(Value::Bool(result))
}

/// Port of `wantsFreshnessEvents` (`src/shared/hubProtocol.js:28`).
pub fn wants_freshness_events(source: Value) -> Result<Value, String> {
    let value = header_value(
        source,
        Value::String(String::from("x-token-monitor-stream")),
    )?;
    let result = matches!(value.as_str(), Some("3") | Some("4"));
    Ok(Value::Bool(result))
}

/// Port of `wantsDeltaEvents` (`src/shared/hubProtocol.js:32`).
pub fn wants_delta_events(source: Value) -> Result<Value, String> {
    let value = header_value(
        source,
        Value::String(String::from("x-token-monitor-stream")),
    )?;
    Ok(Value::Bool(value.as_str() == Some("4")))
}

/// Port of `acceptsEncoding` (`src/shared/hubProtocol.js:40`).
pub fn accepts_encoding(source: Value, encoding: Value) -> Result<Value, String> {
    let requested = jssemantics::js_trim(&jssemantics::string_convert(&encoding)).to_lowercase();
    if requested.is_empty() {
        return Ok(Value::Bool(false));
    }
    let header = header_value(source, Value::String(String::from("accept-encoding")))?;
    let header = header.as_str().unwrap_or("");
    let mut wildcard_quality: Option<bool> = None;
    for part in header.split(',') {
        let lowered = part.to_lowercase();
        let mut segments = lowered
            .split(';')
            .map(|s| jssemantics::js_trim(s).to_string());
        let encoding_name = segments.next().unwrap_or_default();
        let quality = segments
            .find(|p| p.starts_with("q="))
            .map(|p| jssemantics::string_to_number(&p[2..]))
            .unwrap_or(1.0);
        let accepted = quality.is_finite() && quality > 0.0 && quality <= 1.0;
        if encoding_name == requested {
            return Ok(Value::Bool(accepted));
        }
        if encoding_name == "*" {
            wildcard_quality = Some(accepted);
        }
    }
    Ok(Value::Bool(wildcard_quality == Some(true)))
}

// ---- periods transformation ---------------------------------------------------

fn object_spread(target: &mut Map<String, Value>, source: &Value) {
    for (key, value) in jssemantics::spread_entries(source) {
        target.insert(key, value);
    }
}

fn strip_activity_clocks_in_sessions(sessions: &Value) -> Value {
    let Value::Object(map) = sessions else {
        return sessions.clone();
    };
    let mut out = Map::new();
    for (key, session) in map {
        let live = get(session, "liveActivity");
        let transformed = match live {
            Some(l) if truthy(l) => {
                let mut new_session = Map::new();
                object_spread(&mut new_session, session);
                let mut new_live = Map::new();
                object_spread(&mut new_live, l);
                let observed = get(l, "observedAt");
                new_live.insert(
                    String::from("observedAt"),
                    Value::Bool(observed.is_some_and(truthy)),
                );
                new_session.insert(String::from("liveActivity"), Value::Object(new_live));
                Value::Object(new_session)
            }
            _ => session.clone(),
        };
        out.insert(key.clone(), transformed);
    }
    Value::Object(out)
}

/// `periodsWithoutActivityClocks` (`src/shared/hubProtocol.js:55`).
fn periods_without_activity_clocks(periods: &Value) -> Value {
    if !truthy(periods) {
        return periods.clone();
    }
    let Value::Object(map) = periods else {
        return periods.clone();
    };
    let mut out = Map::new();
    for (name, period) in map {
        let mut new_period = Map::new();
        object_spread(&mut new_period, period);
        if let Some(sessions) = get(period, "sessions")
            && truthy(sessions)
        {
            new_period.insert(
                String::from("sessions"),
                strip_activity_clocks_in_sessions(sessions),
            );
        }
        out.insert(name.clone(), Value::Object(new_period));
    }
    Value::Object(out)
}

/// `activityClocks` (`src/shared/hubProtocol.js:72`).
fn activity_clocks(periods: &Value) -> Value {
    let mut entries = Map::new();
    if let Value::Object(map) = periods {
        for (name, period) in map {
            let mut clocks = Map::new();
            if let Some(Value::Object(sessions)) = get(period, "sessions") {
                for (key, session) in sessions {
                    if let Some(observed) =
                        get(session, "liveActivity").and_then(|l| get(l, "observedAt"))
                        && truthy(observed)
                    {
                        clocks.insert(key.clone(), observed.clone());
                    }
                }
            }
            if !clocks.is_empty() {
                entries.insert(name.clone(), Value::Object(clocks));
            }
        }
    }
    if entries.is_empty() {
        Value::Object(Map::new())
    } else {
        let mut out = Map::new();
        out.insert(
            String::from("sessionActivityObservedAt"),
            Value::Object(entries),
        );
        Value::Object(out)
    }
}

/// `applyActivityClocks` (`src/shared/hubProtocol.js:84`).
fn apply_activity_clocks(periods: &Value, clocks: &Value) -> Value {
    let Value::Object(periods_map) = periods else {
        return periods.clone();
    };
    let mut result: Option<Map<String, Value>> = None;
    for (name, period) in periods_map {
        let clock_entry = get(clocks, name);
        if clock_entry.is_none() || !truthy(clock_entry.unwrap_or(&Value::Null)) {
            continue;
        }
        // INFALLIBLE: is_none() returned false above, so the value exists.
        let clock_entry = clock_entry.expect("checked");
        let Some(Value::Object(sessions_map)) = get(period, "sessions") else {
            continue;
        };
        let mut new_sessions: Option<Map<String, Value>> = None;
        for (key, session) in sessions_map {
            let observed_at = get(clock_entry, key);
            let live = get(session, "liveActivity");
            let skip = live.is_none()
                || !truthy(live.unwrap_or(&Value::Null))
                || observed_at.and_then(Value::as_str).is_none()
                || observed_at
                    .and_then(Value::as_str)
                    .and_then(jssemantics::parse_iso_ms)
                    .is_none()
                || observed_at == live.and_then(|l| get(l, "observedAt"));
            if skip {
                continue;
            }
            // INFALLIBLE: the skip arm returns early when observed_at is not a string.
            let observed_at = observed_at.expect("checked").clone();
            if new_sessions.is_none() {
                new_sessions = Some(sessions_map.clone());
            }
            // INFALLIBLE: new_sessions was filled two lines above.
            let target = new_sessions.as_mut().expect("just set");
            let mut new_session = Map::new();
            object_spread(&mut new_session, session);
            let mut new_live = Map::new();
            object_spread(&mut new_live, live.unwrap_or(&Value::Null));
            new_live.insert(String::from("observedAt"), observed_at);
            new_session.insert(String::from("liveActivity"), Value::Object(new_live));
            target.insert(key.clone(), Value::Object(new_session));
        }
        let Some(sessions) = new_sessions else {
            continue;
        };
        if result.is_none() {
            result = Some(periods_map.clone());
        }
        // INFALLIBLE: result was filled two lines above.
        let target = result.as_mut().expect("just set");
        let mut new_period = Map::new();
        object_spread(&mut new_period, period);
        new_period.insert(String::from("sessions"), Value::Object(sessions));
        target.insert(name.clone(), Value::Object(new_period));
    }
    match result {
        Some(map) => Value::Object(map),
        None => periods.clone(),
    }
}

/// Port of `hubStatsContentKey` (`src/shared/hubProtocol.js:119`).
pub fn hub_stats_content_key(stats: Value) -> Result<Value, String> {
    let empty = Value::Object(Map::new());
    let stats_ref = if stats.is_null() || jssemantics::is_undefined(&stats) {
        &empty
    } else {
        &stats
    };
    // Rest destructuring enumerates own keys even for strings and arrays.
    let mut rest = Map::new();
    for (key, value) in jssemantics::spread_entries(stats_ref) {
        if key != "updatedAt" && key != "limits" && key != "devices" {
            rest.insert(key, value);
        }
    }
    let mut out = rest;
    if let Some(periods) = get(stats_ref, "periods")
        && truthy(periods)
    {
        out.insert(
            String::from("periods"),
            periods_without_activity_clocks(periods),
        );
    }
    // stableLimits: limits minus updatedAt, order preserved.
    let mut stable_limits = Map::new();
    if let Some(Value::Object(limits)) = get(stats_ref, "limits") {
        for (key, value) in limits {
            if key != "updatedAt" {
                stable_limits.insert(key.clone(), value.clone());
            }
        }
    }
    out.insert(String::from("limits"), Value::Object(stable_limits));
    let devices_value = get(stats_ref, "devices").cloned().unwrap_or(Value::Null);
    let devices_list = devices_value.as_array().cloned().unwrap_or_default();
    let mut devices_out = vec![];
    for device in &devices_list {
        let mut stable_device = Map::new();
        for (key, value) in jssemantics::spread_entries(device) {
            if key != "updatedAt" && key != "receivedAt" && key != "ageMs" {
                stable_device.insert(key, value);
            }
        }
        if let Some(health) = stable_device.get("clientHealth").cloned()
            && truthy(&health)
        {
            let mut stable_health = Map::new();
            let mut had_observed = false;
            if let Value::Object(hmap) = &health {
                for (key, value) in hmap {
                    if key == "observedAt" {
                        had_observed = truthy(value);
                    } else {
                        stable_health.insert(key.clone(), value.clone());
                    }
                }
            }
            stable_health.insert(String::from("observedAt"), Value::Bool(had_observed));
            stable_device.insert(String::from("clientHealth"), Value::Object(stable_health));
        }
        if let Some(periods) = stable_device.get("periods").cloned() {
            stable_device.insert(
                String::from("periods"),
                periods_without_activity_clocks(&periods),
            );
        }
        devices_out.push(Value::Object(stable_device));
    }
    out.insert(String::from("devices"), Value::Array(devices_out));
    Ok(Value::String(jssemantics::stringify(&Value::Object(out))))
}

/// Port of `freshnessEvent` (`src/shared/hubProtocol.js:140`).
pub fn freshness_event(stats: Value, reason: Value, at: Value) -> Result<Value, String> {
    // JS default parameters trigger on undefined only; values cross as-is.
    let reason = if jssemantics::is_undefined(&reason) {
        Value::String(String::from("ingest"))
    } else {
        reason
    };
    let at_value = at;
    let mut stats_out = Map::new();
    let updated_at = get(&stats, "updatedAt").filter(|v| truthy(v)).cloned();
    stats_out.insert(
        String::from("updatedAt"),
        updated_at.unwrap_or_else(|| at_value.clone()),
    );
    stats_out.insert(
        String::from("staleAfterMs"),
        get(&stats, "staleAfterMs")
            .cloned()
            .unwrap_or_else(crate::js::undefined),
    );
    object_spread(
        &mut stats_out,
        &activity_clocks(get(&stats, "periods").unwrap_or(&Value::Null)),
    );
    let limits_updated = get(&stats, "limits").and_then(|l| get(l, "updatedAt"));
    if let Some(u) = limits_updated
        && truthy(u)
    {
        let mut limits = Map::new();
        limits.insert(String::from("updatedAt"), u.clone());
        stats_out.insert(String::from("limits"), Value::Object(limits));
    }
    let devices_value = get(&stats, "devices").cloned().unwrap_or(Value::Null);
    let devices_list = devices_value.as_array().cloned().unwrap_or_default();
    let mut devices_out = vec![];
    for device in &devices_list {
        let mut entry = Map::new();
        for key in ["deviceId", "updatedAt", "receivedAt", "ageMs", "stale"] {
            entry.insert(
                String::from(key),
                get(device, key)
                    .cloned()
                    .unwrap_or_else(crate::js::undefined),
            );
        }
        object_spread(
            &mut entry,
            &activity_clocks(get(device, "periods").unwrap_or(&Value::Null)),
        );
        let health_observed = get(device, "clientHealth").and_then(|h| get(h, "observedAt"));
        if let Some(o) = health_observed
            && truthy(o)
        {
            entry.insert(String::from("clientHealthObservedAt"), o.clone());
        }
        devices_out.push(Value::Object(entry));
    }
    stats_out.insert(String::from("devices"), Value::Array(devices_out));
    let mut out = Map::new();
    out.insert(
        String::from("type"),
        Value::String(String::from("freshness")),
    );
    out.insert(String::from("reason"), reason);
    out.insert(String::from("stats"), Value::Object(stats_out));
    out.insert(String::from("at"), at_value);
    Ok(Value::Object(out))
}

/// Port of `applyFreshnessEvent` (`src/shared/hubProtocol.js:163`).
pub fn apply_freshness_event(stats: Value, event: Value) -> Result<Value, String> {
    let event_stats = get(&event, "stats");
    if !truthy(&stats) || event_stats.is_none() || !truthy(event_stats.unwrap_or(&Value::Null)) {
        return Ok(stats);
    }
    // INFALLIBLE: the early return covers the none-or-falsy cases.
    let event_stats = event_stats.expect("checked").clone();
    // JS Map keys compare with SameValueZero, no string coercion: keep raw pairs.
    let mut by_device: Vec<(Value, Value)> = vec![];
    if let Some(devices) = get(&event_stats, "devices").and_then(Value::as_array) {
        for device in devices {
            let id = get(device, "deviceId").cloned().unwrap_or(Value::Null);
            by_device.push((id, device.clone()));
        }
    }
    let mut out = Map::new();
    object_spread(&mut out, &stats);
    if let Some(periods) = get(&stats, "periods")
        && truthy(periods)
    {
        let clocks = get(&event_stats, "sessionActivityObservedAt")
            .cloned()
            .unwrap_or(Value::Null);
        out.insert(
            String::from("periods"),
            apply_activity_clocks(periods, &clocks),
        );
    }
    if let Some(u) = get(&event_stats, "updatedAt")
        && truthy(u)
    {
        out.insert(String::from("updatedAt"), u.clone());
    }
    if let Some(s) = get(&event_stats, "staleAfterMs")
        && jssemantics::as_number(s).is_some_and(f64::is_finite)
    {
        out.insert(String::from("staleAfterMs"), s.clone());
    }
    if let Some(l) = get(&event_stats, "limits")
        && truthy(l)
    {
        let mut merged = Map::new();
        object_spread(
            &mut merged,
            &get(&stats, "limits")
                .cloned()
                .unwrap_or(Value::Object(Map::new())),
        );
        object_spread(&mut merged, l);
        out.insert(String::from("limits"), Value::Object(merged));
    }
    let devices_value = get(&stats, "devices").cloned().unwrap_or(Value::Null);
    let devices_list = devices_value.as_array().cloned().unwrap_or_default();
    let mut devices_out = vec![];
    for device in &devices_list {
        let id = get(device, "deviceId").cloned().unwrap_or(Value::Null);
        let freshness = by_device
            .iter()
            .find(|(key, _)| jssemantics::deep_equal(key, &id))
            .map(|(_, value)| value);
        let Some(freshness) = freshness else {
            devices_out.push(device.clone());
            continue;
        };
        let mut merged = Map::new();
        object_spread(&mut merged, device);
        // timestamps: freshness minus the two special keys, in original order.
        if let Value::Object(fmap) = freshness {
            for (key, value) in fmap {
                if key != "clientHealthObservedAt" && key != "sessionActivityObservedAt" {
                    merged.insert(key.clone(), value.clone());
                }
            }
        }
        if let Some(periods) = get(device, "periods")
            && truthy(periods)
        {
            let clocks = get(freshness, "sessionActivityObservedAt")
                .cloned()
                .unwrap_or(Value::Null);
            merged.insert(
                String::from("periods"),
                apply_activity_clocks(periods, &clocks),
            );
        }
        let health_observed = get(freshness, "clientHealthObservedAt");
        if let Some(o) = health_observed
            && truthy(o)
            && truthy(get(device, "clientHealth").unwrap_or(&Value::Null))
        {
            let mut health = Map::new();
            object_spread(
                &mut health,
                get(device, "clientHealth").unwrap_or(&Value::Null),
            );
            health.insert(String::from("observedAt"), o.clone());
            merged.insert(String::from("clientHealth"), Value::Object(health));
        }
        devices_out.push(Value::Object(merged));
    }
    out.insert(String::from("devices"), Value::Array(devices_out));
    Ok(Value::Object(out))
}

/// Port of `encodeSseEvent` (`src/shared/hubProtocol.js:190`).
pub fn encode_sse_event(event: Value, data: Value) -> Result<Value, String> {
    let name = jssemantics::string_convert(&event);
    let body = jssemantics::stringify(&data);
    Ok(Value::String(format!("event: {name}\ndata: {body}\n\n")))
}

/// Port of `sseClientKinds` (`src/shared/hubProtocol.js:194`).
pub fn sse_client_kinds(clients: Value) -> Result<Value, String> {
    let mut has_freshness = false;
    let mut has_legacy = false;
    let mut has_delta = false;
    if !truthy(&clients) {
        // `(clients || [])` — falsy input means no iteration at all.
    } else if let Value::Array(list) = &clients {
        for client in list {
            if truthy(get(client, "deltaEvents").unwrap_or(&Value::Null)) {
                has_delta = true;
            } else if truthy(get(client, "freshnessEvents").unwrap_or(&Value::Null)) {
                has_freshness = true;
            } else {
                has_legacy = true;
            }
        }
    } else if let Value::String(s) = &clients {
        // Strings are iterable: every char is a legacy-shaped client.
        if !s.is_empty() {
            has_legacy = true;
        }
    } else {
        return Err(String::from("(clients || []) is not iterable"));
    }
    let mut out = Map::new();
    out.insert(
        String::from("hasFreshnessClients"),
        Value::Bool(has_freshness),
    );
    out.insert(String::from("hasLegacyClients"), Value::Bool(has_legacy));
    if has_delta {
        out.insert(String::from("hasDeltaClients"), Value::Bool(true));
    }
    Ok(Value::Object(out))
}

fn utf8_len(s: &str) -> usize {
    s.len()
}

fn opt_bool(options: &Value, key: &str, default: bool) -> bool {
    match get(options, key) {
        Some(v) if !jssemantics::is_undefined(v) => truthy(v),
        _ => default,
    }
}

fn opt_string(options: &Value, key: &str, default: &str) -> String {
    match get(options, key) {
        Some(v) if !jssemantics::is_undefined(v) => jssemantics::string_convert(v),
        _ => String::from(default),
    }
}

/// Port of `prepareSseFanout` (`src/shared/hubProtocol.js:211`).
pub fn prepare_sse_fanout(options: Value) -> Result<Value, String> {
    if options.is_null() {
        return Err(String::from(
            "Cannot destructure property 'reason' of '(intermediate value)(intermediate value)(intermediate value)' as it is null.",
        ));
    }
    let stats = get(&options, "stats")
        .cloned()
        .unwrap_or_else(crate::js::undefined);
    let reason = get(&options, "reason")
        .cloned()
        .unwrap_or_else(crate::js::undefined);
    let at = get(&options, "at")
        .cloned()
        .unwrap_or_else(crate::js::undefined);
    let last_content_key = opt_string(&options, "lastContentKey", "");
    let has_freshness_clients = opt_bool(&options, "hasFreshnessClients", false);
    let has_legacy_clients = opt_bool(&options, "hasLegacyClients", false);
    let allow_freshness = opt_bool(&options, "allowFreshness", true);
    let has_delta_clients = opt_bool(&options, "hasDeltaClients", false);
    let previous_stats = get(&options, "previousStats").cloned();
    let revision = get(&options, "revision")
        .and_then(jssemantics::as_number)
        .unwrap_or(0.0);

    let content_key_value = hub_stats_content_key(stats.clone())?;
    let next_content_key = content_key_value.as_str().unwrap_or("").to_string();
    let unchanged = !last_content_key.is_empty() && next_content_key == last_content_key;
    let use_freshness = allow_freshness && unchanged;

    let mut frames = Map::new();
    frames.insert(
        String::from("contentKey"),
        Value::String(next_content_key.clone()),
    );
    frames.insert(String::from("unchanged"), Value::Bool(use_freshness));
    frames.insert(String::from("stats"), Value::String(String::new()));
    frames.insert(String::from("freshness"), Value::String(String::new()));

    if !use_freshness || has_legacy_clients || has_delta_clients {
        let mut payload = Map::new();
        payload.insert(String::from("type"), Value::String(String::from("stats")));
        payload.insert(String::from("reason"), reason.clone());
        payload.insert(String::from("stats"), stats.clone());
        payload.insert(String::from("at"), at.clone());
        if has_delta_clients {
            payload.insert(String::from("revision"), crate::js::number(revision));
        }
        let encoded =
            encode_sse_event(Value::String(String::from("stats")), Value::Object(payload))?;
        frames.insert(String::from("stats"), encoded);
    }
    if use_freshness && has_freshness_clients {
        let event = freshness_event(stats.clone(), reason.clone(), at.clone())?;
        let encoded = encode_sse_event(Value::String(String::from("freshness")), event)?;
        frames.insert(String::from("freshness"), encoded);
    }
    if has_delta_clients {
        frames.insert(
            String::from("baseRevision"),
            crate::js::number(revision - 1.0),
        );
        frames.insert(String::from("revision"), crate::js::number(revision));
        let has_previous = previous_stats.as_ref().is_some_and(truthy);
        if has_previous && use_freshness {
            let event = freshness_event(stats.clone(), reason.clone(), at.clone())?;
            let mut payload = match event {
                Value::Object(map) => map,
                other => return Err(format!("unexpected freshness event shape: {other:?}")),
            };
            payload.insert(
                String::from("baseRevision"),
                crate::js::number(revision - 1.0),
            );
            payload.insert(String::from("revision"), crate::js::number(revision));
            let encoded = encode_sse_event(
                Value::String(String::from("freshness")),
                Value::Object(payload),
            )?;
            frames.insert(String::from("delta"), encoded);
        } else if has_previous && allow_freshness {
            // INFALLIBLE: has_previous confirmed the value is present and truthy.
            let previous = previous_stats.clone().expect("checked");
            let patch = stats_patch_vendored(previous, stats.clone())?;
            let mut payload = Map::new();
            payload.insert(String::from("type"), Value::String(String::from("delta")));
            payload.insert(String::from("reason"), reason.clone());
            payload.insert(
                String::from("baseRevision"),
                crate::js::number(revision - 1.0),
            );
            payload.insert(String::from("revision"), crate::js::number(revision));
            payload.insert(String::from("patch"), patch);
            payload.insert(String::from("at"), at.clone());
            let delta =
                encode_sse_event(Value::String(String::from("delta")), Value::Object(payload))?;
            let delta_str = delta.as_str().unwrap_or("").to_string();
            let stats_str = frames
                .get("stats")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let smaller = if jssemantics::utf16_len(&delta_str) * 3
                < jssemantics::utf16_len(&stats_str)
            {
                true
            } else if jssemantics::utf16_len(&delta_str) >= jssemantics::utf16_len(&stats_str) * 3 {
                false
            } else {
                utf8_len(&delta_str) < utf8_len(&stats_str)
            };
            if smaller {
                frames.insert(String::from("delta"), Value::String(delta_str));
            }
        }
    }
    Ok(Value::Object(frames))
}

fn stats_patch_vendored(previous: Value, next: Value) -> Result<Value, String> {
    delta::stats_patch(previous, next)
}

/// Port of `sseFrameForClient` (`src/shared/hubProtocol.js:266`).
pub fn sse_frame_for_client(frames: Value, client: Value) -> Result<Value, String> {
    let empty = Value::String(String::new());
    if truthy(get(&client, "deltaEvents").unwrap_or(&Value::Null)) {
        let delta = get(&frames, "delta");
        let base_revision = get(&frames, "baseRevision");
        let stream_revision = get(&client, "streamRevision");
        let revision_matches = match (stream_revision, base_revision) {
            (Some(s), Some(b)) => jssemantics::deep_equal(s, b),
            _ => false,
        };
        if delta.is_some_and(truthy) && revision_matches {
            return Ok(delta.cloned().unwrap_or(empty));
        }
        return Ok(get(&frames, "stats").cloned().unwrap_or(empty));
    }
    if truthy(get(&frames, "unchanged").unwrap_or(&Value::Null))
        && truthy(get(&client, "freshnessEvents").unwrap_or(&Value::Null))
    {
        return Ok(get(&frames, "freshness").cloned().unwrap_or(empty));
    }
    Ok(get(&frames, "stats").cloned().unwrap_or(empty))
}
