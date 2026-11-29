use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value};

use crate::codexidentity::resolve_session_identities;
use crate::t3identity::{
    native_accounting_id, revoke_t3_session_links, supports_t3_session_client,
};
use crate::t3relations::{T3RelationFact, T3RelationResult, read_t3_session_relation_result};

#[derive(Default, Debug)]
pub struct T3ParentState {
    pub revoked_t3_thread_keys: HashSet<String>,
    pub changed_t3_thread_keys: HashSet<String>,
    pub complete_t3_parent_rows: HashSet<String>,
}

#[derive(Clone, Debug)]
struct RowDesc {
    period: String,
    key: String,
    client: String,
    session_id: String,
    native_session_id: String,
    t3_thread_id: String,
    t3_parent_link: bool,
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

fn text(row: &Map<String, Value>, field: &str) -> String {
    row.get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn sessions(period: &Value) -> Option<&Map<String, Value>> {
    period.get("sessions").and_then(Value::as_object)
}

fn rows_in_periods(periods: &Map<String, Value>) -> Vec<RowDesc> {
    let mut rows = Vec::new();
    for (period_name, period) in periods {
        let Some(period_sessions) = sessions(period) else {
            continue;
        };
        for (_key, row) in period_sessions {
            let Some(row) = row.as_object() else {
                continue;
            };
            let client = text(row, "client");
            let session_id = text(row, "sessionId");
            if client.is_empty() || session_id.is_empty() {
                continue;
            }
            rows.push(RowDesc {
                period: period_name.clone(),
                key: format!("{client}:{session_id}"),
                client,
                session_id,
                native_session_id: text(row, "nativeSessionId"),
                t3_thread_id: text(row, "t3ThreadId"),
                t3_parent_link: truthy(row.get("t3ParentLink")),
            });
        }
    }
    rows
}

fn mutate_session(
    periods: &mut Map<String, Value>,
    period: &str,
    key: &str,
    mutate: impl FnOnce(&mut Map<String, Value>),
) {
    if let Some(row) = periods
        .get_mut(period)
        .and_then(|period| period.get_mut("sessions"))
        .and_then(Value::as_object_mut)
        .and_then(|sessions| sessions.get_mut(key))
        .and_then(Value::as_object_mut)
    {
        mutate(row);
    }
}

fn native_keys(client: &str, session_id: &str, native_session_id: &str) -> Vec<String> {
    if !supports_t3_session_client(client) || session_id.is_empty() {
        return Vec::new();
    }
    if client != "codex" {
        let id = native_accounting_id(client, session_id, false);
        return if id.is_empty() {
            Vec::new()
        } else {
            vec![format!("{client}:{id}")]
        };
    }
    if !native_session_id.is_empty() {
        let id = native_accounting_id(client, native_session_id, false);
        return if id.is_empty() {
            Vec::new()
        } else {
            vec![format!("{client}:{id}")]
        };
    }
    // Multiple distinct UUIDs in one rollout filename are contradictory hints;
    // only the verified transcript header may disambiguate those.
    let candidates = crate::sessiontitles::thread_id_candidates(session_id);
    let uuids = candidates
        .iter()
        .skip(1)
        .map(|id| id.to_lowercase())
        .collect::<HashSet<_>>();
    if uuids.len() > 1 {
        return Vec::new();
    }
    candidates
        .iter()
        .filter_map(|candidate| {
            let id = native_accounting_id(client, candidate, false);
            (!id.is_empty()).then(|| format!("{client}:{id}"))
        })
        .collect()
}

fn relation_matches<'a>(
    native_keys: &'a [String],
    result: &'a T3RelationResult,
) -> Vec<(&'a str, &'a T3RelationFact)> {
    native_keys
        .iter()
        .filter_map(|key| result.facts.get(key).map(|fact| (key.as_str(), fact)))
        .collect()
}

fn session_has_parent(row: Option<&Value>) -> bool {
    row.and_then(Value::as_object)
        .is_some_and(|row| !text(row, "parentSessionId").is_empty())
}

fn parent_order(row: &Map<String, Value>) -> (String, String) {
    let session_id = text(row, "sessionId");
    let started = text(row, "startedAt");
    (
        if started.is_empty() {
            session_id.clone()
        } else {
            started
        },
        session_id,
    )
}

fn parent_is_earlier(candidate: &(String, String), existing: &(String, String)) -> bool {
    match jssemantics::utf16_cmp(&candidate.0, &existing.0) {
        Ordering::Less => true,
        Ordering::Greater => false,
        Ordering::Equal => jssemantics::utf16_cmp(&candidate.1, &existing.1) == Ordering::Less,
    }
}

fn index_period(
    period: &Value,
    parent_keys: &HashSet<String>,
    parent_threads: &HashSet<String>,
    parent_clients: &HashSet<String>,
    native_index: &mut HashMap<String, (Value, (String, String))>,
    app_index: &mut HashMap<String, Value>,
) {
    let Some(period_sessions) = sessions(period) else {
        return;
    };
    for row in period_sessions.values() {
        let Some(row_object) = row.as_object() else {
            continue;
        };
        let client = text(row_object, "client");
        let session_id = text(row_object, "sessionId");
        if !supports_t3_session_client(&client) || session_id.is_empty() {
            continue;
        }
        let thread_id = text(row_object, "t3ThreadId");
        if !thread_id.is_empty() && parent_threads.contains(&thread_id) {
            // JS's app-thread index is identity evidence already present on the
            // row, not another relationship lookup target. Later visible rows
            // for the same app thread replace earlier provider rows.
            app_index.insert(thread_id, row.clone());
        }
        if !parent_clients.contains(&client) {
            continue;
        }
        let keys = native_keys(&client, &session_id, &text(row_object, "nativeSessionId"));
        let order = parent_order(row_object);
        for key in keys {
            if !parent_keys.contains(&key) {
                continue;
            }
            match native_index.get(&key) {
                Some((_, existing)) if !parent_is_earlier(&order, existing) => {}
                _ => {
                    native_index.insert(key, (row.clone(), order.clone()));
                }
            }
        }
    }
}

/// Add the Codex accounting-native identity only where a transcript header
/// verifies it. This pass never infers an identity from prompts or filename
/// text alone.
pub fn apply_codex_session_identities(
    periods: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
) {
    let mut ids = Vec::new();
    for row in rows_in_periods(periods) {
        if row.client == "codex"
            && row.native_session_id.is_empty()
            && !ids.contains(&row.session_id)
        {
            ids.push(row.session_id.clone());
        }
    }
    if ids.is_empty() {
        return;
    }
    let resolved = resolve_session_identities(&ids, home, env);
    let row_refs = rows_in_periods(periods);
    for row in row_refs {
        if row.client != "codex" || !row.native_session_id.is_empty() {
            continue;
        }
        if let Some(native) = resolved.get(&row.session_id) {
            let native = native.clone();
            mutate_session(periods, &row.period, &row.key, |target| {
                target.insert(String::from("nativeSessionId"), Value::String(native));
            });
        }
    }
}

fn parent_read_complete(
    row: &RowDesc,
    link: Option<&T3RelationFact>,
    result: &T3RelationResult,
) -> bool {
    if !result.ownership_complete {
        return false;
    }
    let keys = native_keys(&row.client, &row.session_id, &row.native_session_id);
    if keys.iter().any(|key| {
        key.split_once(':')
            .is_some_and(|(_, id)| result.incomplete_native_ids.contains(id))
    }) {
        return false;
    }
    !link.is_some_and(|link| result.incomplete_parent_threads.contains(&link.thread_id))
}

/// Apply verified T3 thread ownership and app-owned delegation links to the
/// requested accounting rows. `targets` is expressed as `(period, canonical
/// session key)` because Rust period snapshots do not share object identity;
/// omitting it means every visible row is a target, as on a full scan.
pub fn apply_t3_session_parents(
    periods: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut T3ParentState,
    targets: Option<&HashSet<(String, String)>>,
) -> bool {
    apply_t3_session_parents_with_evidence(periods, None, home, env, state, targets)
}

/// Evidence periods are read-only parent evidence. They are never used to
/// choose lookup targets: only rows selected from `periods` contribute native
/// ids to the T3 relation query.
pub fn apply_t3_session_parents_with_evidence(
    periods: &mut Map<String, Value>,
    evidence_periods: Option<&Map<String, Value>>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut T3ParentState,
    targets: Option<&HashSet<(String, String)>>,
) -> bool {
    let mut rows = rows_in_periods(periods);
    if let Some(targets) = targets {
        rows.retain(|row| targets.contains(&(row.period.clone(), row.key.clone())));
    }
    rows.retain(|row| supports_t3_session_client(&row.client));
    let mut native_ids = Vec::new();
    for row in &rows {
        for key in native_keys(&row.client, &row.session_id, &row.native_session_id) {
            if let Some((_, id)) = key.split_once(':')
                && !native_ids.contains(&id.to_string())
            {
                native_ids.push(id.to_string());
            }
        }
    }
    let result = read_t3_session_relation_result(&native_ids, home, env, None);

    struct Pending {
        row: RowDesc,
        link: Option<T3RelationFact>,
        complete_parent_read: bool,
    }
    let mut pending = Vec::new();
    for row in rows {
        let keys = native_keys(&row.client, &row.session_id, &row.native_session_id);
        let matches = relation_matches(&keys, &result);
        let conflict = keys.iter().any(|key| result.ambiguous.contains(key))
            || matches
                .windows(2)
                .any(|pair| pair[0].1.thread_id != pair[1].1.thread_id);
        let link = matches.first().map(|(_, fact)| (*fact).clone());
        let has_t3_link = !row.t3_thread_id.is_empty() || row.t3_parent_link;
        if has_t3_link
            && (conflict
                || (row.client != "antigravity"
                    && !keys.is_empty()
                    && link.is_none()
                    && result.ownership_complete))
        {
            let key = row.key.clone();
            let period = row.period.clone();
            mutate_session(periods, &period, &key, |target| {
                revoke_t3_session_links(target)
            });
            state.revoked_t3_thread_keys.insert(key);
            continue;
        }
        if conflict {
            continue;
        }
        let complete_parent_read = parent_read_complete(&row, link.as_ref(), &result);
        if let Some(fact) = &link {
            let links_agree = relation_matches(
                &native_keys(&row.client, &row.session_id, &row.native_session_id),
                &result,
            )
            .iter()
            .all(|(_, other)| other.thread_id == fact.thread_id);
            if links_agree {
                if complete_parent_read {
                    state.complete_t3_parent_rows.insert(row.key.clone());
                }
                let clear_parent_link = row.t3_parent_link
                    && (row.t3_thread_id != fact.thread_id
                        || (fact.parent_thread_id.is_none() && complete_parent_read));
                let period = row.period.clone();
                let key = row.key.clone();
                let thread = fact.thread_id.clone();
                mutate_session(periods, &period, &key, |target| {
                    if clear_parent_link {
                        target.remove("parentSessionId");
                        target.remove("parentClient");
                        target.remove("t3ParentLink");
                    }
                    target.insert(String::from("t3ThreadId"), Value::String(thread));
                });
            }
        }
        let parent_key_list = native_keys(&row.client, &row.session_id, &row.native_session_id);
        let parent_matches = relation_matches(&parent_key_list, &result);
        let parent_agrees = link.as_ref().is_some_and(|fact| {
            fact.parent_thread_id.is_some()
                && parent_matches
                    .iter()
                    .all(|(_, other)| other.parent_thread_id == fact.parent_thread_id)
        });
        let needs_parent = parent_agrees
            && (!session_has_parent(
                periods
                    .get(&row.period)
                    .and_then(sessions)
                    .and_then(|sessions| sessions.get(&row.key)),
            ) || row.t3_parent_link);
        if needs_parent {
            pending.push(Pending {
                row,
                link,
                complete_parent_read,
            });
        }
    }

    if result.status == "retryable" {
        return false;
    }
    if pending.is_empty() {
        return true;
    }

    let snapshot = evidence_periods.cloned().unwrap_or_else(|| periods.clone());
    let parent_keys = pending
        .iter()
        .filter_map(|item| item.link.as_ref())
        .map(|fact| {
            format!(
                "{}:{}",
                fact.parent_client.clone().unwrap_or_default(),
                fact.parent_native_id.clone().unwrap_or_default()
            )
        })
        .collect::<HashSet<_>>();
    let parent_threads = pending
        .iter()
        .filter_map(|item| item.link.as_ref()?.parent_thread_id.clone())
        .collect::<HashSet<_>>();
    let parent_clients = pending
        .iter()
        .filter_map(|item| item.link.as_ref()?.parent_client.clone())
        .collect::<HashSet<_>>();
    for (period_name, period) in periods.clone() {
        let Some(period_sessions) = sessions(&period).cloned() else {
            continue;
        };
        let mut native_index = HashMap::new();
        let mut app_index = HashMap::new();
        index_period(
            &period,
            &parent_keys,
            &parent_threads,
            &parent_clients,
            &mut native_index,
            &mut app_index,
        );
        let mut fallback_native = HashMap::new();
        let mut fallback_app = HashMap::new();
        for source in snapshot.values() {
            index_period(
                source,
                &parent_keys,
                &parent_threads,
                &parent_clients,
                &mut fallback_native,
                &mut fallback_app,
            );
        }

        for item in &pending {
            if item.row.period != period_name || item.link.is_none() {
                continue;
            }
            let Some(row_value) = period_sessions.get(&item.row.key) else {
                continue;
            };
            let Some(row_object) = row_value.as_object() else {
                continue;
            };
            let fact = item.link.clone().expect("checked above");
            let Some(parent_thread) = fact.parent_thread_id.clone() else {
                continue;
            };
            let parent_key = format!(
                "{}:{}",
                fact.parent_client.clone().unwrap_or_default(),
                fact.parent_native_id.clone().unwrap_or_default()
            );
            let mut parent = native_index.get(&parent_key).map(|(row, _)| row.clone());
            if parent.is_none() {
                parent = app_index.get(&parent_thread).cloned();
            }
            if parent.is_none() {
                parent = fallback_native.get(&parent_key).map(|(row, _)| row.clone());
            }
            if parent.is_none() {
                parent = fallback_app.get(&parent_thread).cloned();
            }
            let retained_parent = row_object
                .get("parentSessionId")
                .and_then(Value::as_str)
                .and_then(|parent_session| {
                    let client = row_object
                        .get("parentClient")
                        .and_then(Value::as_str)
                        .unwrap_or(&item.row.client);
                    period_sessions.get(&format!("{client}:{parent_session}"))
                })
                .and_then(Value::as_object)
                .is_some_and(|parent_row| {
                    row_object.get("t3ParentLink").is_some_and(truthy_value)
                        && text(parent_row, "t3ThreadId") == parent_thread
                });
            if retained_parent {
                continue;
            }
            let same_row = parent
                .as_ref()
                .and_then(Value::as_object)
                .is_some_and(|parent_row| {
                    text(parent_row, "client") == item.row.client
                        && text(parent_row, "sessionId") == item.row.session_id
                });
            if (parent.is_none() || same_row)
                && row_object.get("t3ParentLink").is_some_and(truthy_value)
            {
                if item.complete_parent_read {
                    mutate_session(periods, &period_name, &item.row.key, |target| {
                        target.remove("parentSessionId");
                        target.remove("parentClient");
                        target.remove("t3ParentLink");
                    });
                }
                continue;
            }
            let Some(parent) = parent else {
                continue;
            };
            let Some(parent_object) = parent.as_object() else {
                continue;
            };
            if same_row {
                continue;
            }
            let parent_session = text(parent_object, "sessionId");
            let parent_client = text(parent_object, "client");
            if parent_session.is_empty() {
                continue;
            }
            mutate_session(periods, &period_name, &item.row.key, |target| {
                target.insert(
                    String::from("parentSessionId"),
                    Value::String(parent_session),
                );
                if parent_client != item.row.client {
                    target.insert(String::from("parentClient"), Value::String(parent_client));
                } else {
                    target.remove("parentClient");
                }
                target.insert(String::from("t3ParentLink"), Value::Bool(true));
            });
        }
    }
    true
}

/// Decorate pre-token native activity rows with verified T3 ownership and
/// parent links. The accounting summary is only evidence for finding a visible
/// parent row: it is cloned, never mutated, and never contributes lookup
/// targets. Private transcript text is not read or copied here.
pub fn enrich_native_sessions_with_t3_parents(
    summary: &mut Map<String, Value>,
    home: &Path,
    env: &HashMap<String, String>,
    state: &mut T3ParentState,
) -> bool {
    let Some(native_sessions) = summary
        .get("nativeSessions")
        .and_then(Value::as_object)
        .cloned()
    else {
        return true;
    };
    let mut target_periods = Map::new();
    let mut targets = HashSet::new();
    for (period_name, rows) in &native_sessions {
        let Some(rows) = rows.as_object() else {
            continue;
        };
        if rows.is_empty() {
            continue;
        }
        let mut period = Map::new();
        period.insert(String::from("sessions"), Value::Object(rows.clone()));
        for key in rows.keys() {
            targets.insert((period_name.clone(), key.clone()));
        }
        target_periods.insert(period_name.clone(), Value::Object(period));
    }
    if target_periods.is_empty() {
        return true;
    }
    let evidence = summary
        .get("periods")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(|| summary.clone());
    let complete = apply_t3_session_parents_with_evidence(
        &mut target_periods,
        Some(&evidence),
        home,
        env,
        state,
        Some(&targets),
    );
    let mut changed = Map::new();
    let mut any_changed = false;
    for (period_name, rows) in native_sessions {
        let Some(rows) = rows.as_object().cloned() else {
            continue;
        };
        let enriched = target_periods
            .get(&period_name)
            .and_then(|period| period.get("sessions"))
            .and_then(Value::as_object)
            .cloned();
        if let Some(enriched) = enriched
            && Value::Object(enriched.clone()) != Value::Object(rows.clone())
        {
            any_changed = true;
            changed.insert(period_name, Value::Object(enriched));
        } else {
            changed.insert(period_name, Value::Object(rows));
        }
    }
    if any_changed {
        summary.insert(String::from("nativeSessions"), Value::Object(changed));
    }
    complete
}

pub fn copy_session_links(source: &Value, target: &mut Value, preserve_range_parents: bool) {
    let Some(source_sessions) = sessions(source).cloned() else {
        return;
    };
    let Some(target_sessions) = target.get_mut("sessions").and_then(Value::as_object_mut) else {
        return;
    };
    let target_snapshot = target_sessions.clone();
    for (key, source_row) in source_sessions {
        let Some(target_row) = target_sessions.get_mut(&key).and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(source_row) = source_row.as_object() else {
            continue;
        };
        if let Some(value) = source_row.get("nativeSessionId") {
            target_row.insert(String::from("nativeSessionId"), value.clone());
        }
        if let Some(value) = source_row.get("t3ThreadId") {
            target_row.insert(String::from("t3ThreadId"), value.clone());
        }
        let Some(parent_session) = source_row.get("parentSessionId") else {
            continue;
        };
        if preserve_range_parents
            && target_snapshot
                .get(&key)
                .and_then(Value::as_object)
                .is_some_and(|existing| {
                    let client = existing
                        .get("parentClient")
                        .and_then(Value::as_str)
                        .or_else(|| existing.get("client").and_then(Value::as_str))
                        .unwrap_or("");
                    let parent = existing
                        .get("parentSessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    !parent.is_empty()
                        && target_snapshot
                            .get(&format!("{client}:{parent}"))
                            .and_then(Value::as_object)
                            .is_some_and(|parent_row| {
                                parent_row
                                    .get("totalTokens")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0)
                                    > 0.0
                            })
                })
        {
            continue;
        }
        target_row.insert(String::from("parentSessionId"), parent_session.clone());
        if let Some(value) = source_row.get("parentClient") {
            target_row.insert(String::from("parentClient"), value.clone());
        } else {
            target_row.remove("parentClient");
        }
        if truthy(source_row.get("t3ParentLink")) {
            target_row.insert(String::from("t3ParentLink"), Value::Bool(true));
        } else {
            target_row.remove("t3ParentLink");
        }
    }
}

fn truthy_value(value: &Value) -> bool {
    truthy(Some(value))
}

pub fn t3_session_links_changed(session: &Value, resolved: &Value) -> bool {
    let Some(session) = session.as_object() else {
        return false;
    };
    let Some(resolved) = resolved.as_object() else {
        return false;
    };
    if text(resolved, "t3ThreadId").is_empty() {
        return false;
    }
    text(session, "t3ThreadId") != text(resolved, "t3ThreadId")
        || ((truthy(session.get("t3ParentLink")) || truthy(resolved.get("t3ParentLink")))
            && (text(session, "parentSessionId") != text(resolved, "parentSessionId")
                || text(session, "parentClient") != text(resolved, "parentClient")
                || truthy(session.get("t3ParentLink")) != truthy(resolved.get("t3ParentLink"))))
}

/// Refresh an already retained row after T3 evidence changed. Native parent
/// lineage remains authoritative; only parent edges previously established by
/// T3 are revoked wholesale.
pub fn refresh_t3_session_links(
    session: &mut Value,
    resolved: Option<&Value>,
    revoked: bool,
) -> bool {
    let empty = Value::Object(Map::new());
    let resolved = resolved.unwrap_or(&empty);
    if !revoked && !t3_session_links_changed(session, resolved) {
        return false;
    }
    let Some(resolved_object) = resolved.as_object().cloned() else {
        return false;
    };
    let Some(row) = session.as_object_mut() else {
        return false;
    };
    let had_t3_parent = truthy(row.get("t3ParentLink"));
    revoke_t3_session_links(row);
    if !revoked {
        row.insert(
            String::from("t3ThreadId"),
            Value::String(text(&resolved_object, "t3ThreadId")),
        );
    }
    if truthy(row.get("parentSessionId"))
        || text(&resolved_object, "parentSessionId").is_empty()
        || (revoked && (!had_t3_parent || truthy(resolved_object.get("t3ParentLink"))))
    {
        return true;
    }
    row.insert(
        String::from("parentSessionId"),
        Value::String(text(&resolved_object, "parentSessionId")),
    );
    if truthy(resolved_object.get("parentClient")) {
        row.insert(
            String::from("parentClient"),
            Value::String(text(&resolved_object, "parentClient")),
        );
    }
    if truthy(resolved_object.get("t3ParentLink")) {
        row.insert(String::from("t3ParentLink"), Value::Bool(true));
    }
    true
}

/// Redirect a broader-period T3 edge to the local usage row for the same
/// verified app thread when that row exists inside the native range.
pub fn range_t3_parent(
    resolved: &Value,
    session: &Value,
    period: &Value,
    all_time: &Value,
) -> Value {
    let Some(resolved_object) = resolved.as_object() else {
        return resolved.clone();
    };
    if !truthy(resolved_object.get("t3ParentLink"))
        || text(resolved_object, "parentSessionId").is_empty()
    {
        return resolved.clone();
    }
    let parent_key = format!(
        "{}:{}",
        if text(resolved_object, "parentClient").is_empty() {
            text(resolved_object, "client")
        } else {
            text(resolved_object, "parentClient")
        },
        text(resolved_object, "parentSessionId")
    );
    let parent_thread = all_time
        .get("sessions")
        .and_then(Value::as_object)
        .and_then(|sessions| sessions.get(&parent_key))
        .and_then(Value::as_object)
        .map(|row| text(row, "t3ThreadId"))
        .unwrap_or_default();
    if parent_thread.is_empty() {
        return resolved.clone();
    }
    let Some(period_sessions) = sessions(period) else {
        return resolved.clone();
    };
    let Some(all_sessions) = sessions(all_time) else {
        return resolved.clone();
    };
    let Some(session_object) = session.as_object() else {
        return resolved.clone();
    };
    let session_key = format!(
        "{}:{}",
        text(session_object, "client"),
        text(session_object, "sessionId")
    );
    let is_local_parent = |key: &str| {
        key != session_key
            && period_sessions
                .get(key)
                .and_then(Value::as_object)
                .is_some_and(|row| {
                    row.get("totalTokens")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        > 0.0
                })
            && all_sessions
                .get(key)
                .and_then(Value::as_object)
                .is_some_and(|row| text(row, "t3ThreadId") == parent_thread)
    };
    let retained_key = format!(
        "{}:{}",
        if text(session_object, "parentClient").is_empty() {
            text(session_object, "client")
        } else {
            text(session_object, "parentClient")
        },
        text(session_object, "parentSessionId")
    );
    let mut local_key = String::new();
    if truthy(session_object.get("t3ParentLink")) && is_local_parent(&retained_key) {
        local_key = retained_key;
    } else if is_local_parent(&parent_key) {
        local_key = parent_key.clone();
    } else if let Some((key, _)) = period_sessions.iter().find(|(key, _)| is_local_parent(key)) {
        local_key = key.clone();
    }
    if local_key.is_empty() || local_key == parent_key {
        return resolved.clone();
    }
    let Some(parent) = period_sessions.get(&local_key).and_then(Value::as_object) else {
        return resolved.clone();
    };
    let mut out = resolved_object.clone();
    out.insert(
        String::from("parentSessionId"),
        Value::String(text(parent, "sessionId")),
    );
    if text(parent, "client") == text(resolved_object, "client") {
        out.remove("parentClient");
    } else {
        out.insert(
            String::from("parentClient"),
            Value::String(text(parent, "client")),
        );
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture_periods(name: &str) -> (std::path::PathBuf, Map<String, Value>) {
        let root = std::env::temp_dir().join(format!(
            "tm-t3parents-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        crate::t3relations::tests::fixture(&root);
        let periods = json!({
            "today": {"sessions": {"claude:child-native": {"client":"claude","sessionId":"child-native","totalTokens":20}}},
            "month": {"sessions": {"codex:parent-native": {"client":"codex","sessionId":"parent-native","totalTokens":30}}}
        });
        (root, periods.as_object().unwrap().clone())
    }

    #[test]
    fn broader_period_parent_supplies_safe_cross_client_link() {
        let (root, mut periods) = fixture_periods("link");
        let env = HashMap::new();
        let mut state = T3ParentState::default();
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            None
        ));
        let child = &periods["today"]["sessions"]["claude:child-native"];
        assert_eq!(child["t3ThreadId"], "child");
        assert_eq!(child["parentSessionId"], "parent-native");
        assert_eq!(child["parentClient"], "codex");
        assert_eq!(child["t3ParentLink"], true);
        assert!(
            periods["today"]["sessions"]
                .as_object()
                .unwrap()
                .get("codex:parent-native")
                .is_none()
        );
    }

    #[test]
    fn targeted_lookup_leaves_broader_evidence_read_only() {
        let (root, mut periods) = fixture_periods("targeted");
        let env = HashMap::new();
        let mut state = T3ParentState::default();
        let targets = HashSet::from([(String::from("today"), String::from("claude:child-native"))]);
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            Some(&targets)
        ));
        assert_eq!(
            periods["today"]["sessions"]["claude:child-native"]["parentSessionId"],
            "parent-native"
        );
        assert!(
            periods["month"]["sessions"]["codex:parent-native"]
                .get("t3ThreadId")
                .is_none()
        );
    }

    #[test]
    fn pre_token_native_rows_are_enriched_without_mutating_accounting_evidence() {
        let (root, _) = fixture_periods("pretoken");
        let mut summary = json!({
            "today": {"sessions": {
                "claude:child-native": {"client":"claude","sessionId":"child-native","totalTokens":20}
            }},
            "month": {"sessions": {
                "codex:parent-native": {"client":"codex","sessionId":"parent-native","totalTokens":30}
            }},
            "nativeSessions": {"today": {
                "claude:child-native": {"client":"claude","sessionId":"child-native","totalTokens":0,"tokenDataUnavailable":true,"native":true}
            }}
        })
        .as_object()
        .unwrap()
        .clone();
        let accounting_before = json!({
            "today": summary["today"].clone(),
            "month": summary["month"].clone()
        });
        let env = HashMap::new();
        let mut state = T3ParentState::default();
        assert!(enrich_native_sessions_with_t3_parents(
            &mut summary,
            &root,
            &env,
            &mut state
        ));
        let native = &summary["nativeSessions"]["today"]["claude:child-native"];
        assert_eq!(native["t3ThreadId"], "child");
        assert_eq!(native["parentSessionId"], "parent-native");
        assert_eq!(native["parentClient"], "codex");
        assert_eq!(native["t3ParentLink"], true);
        assert_eq!(native["totalTokens"], 0);
        assert_eq!(
            json!({
                "today": summary["today"].clone(),
                "month": summary["month"].clone()
            }),
            accounting_before,
            "accounting rows with the same key are evidence only and stay untouched"
        );
    }

    #[test]
    fn multi_uuid_codex_filename_does_not_guess_native_identity() {
        let (root, mut periods) = fixture_periods("multiuuid");
        let session = "rollout-2026-10-11T00-00-00-aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa_bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
        periods["today"]["sessions"]
            .as_object_mut()
            .unwrap()
            .insert(
                format!("codex:{session}"),
                json!({"client":"codex","sessionId":session,"totalTokens":2}),
            );
        let env = HashMap::new();
        let mut state = T3ParentState::default();
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            None
        ));
        assert!(
            periods["today"]["sessions"][format!("codex:{session}")]
                .get("parentSessionId")
                .is_none()
        );
    }

    #[test]
    fn app_thread_identity_spans_provider_switch() {
        let (root, _) = fixture_periods("providerswitch");
        let db_file = root.join(".t3/userdata/statev2.sqlite");
        let db = rusqlite::Connection::open(&db_file).unwrap();
        let provider = |id: &str, thread: &str, native: &str, driver: &str| {
            db.execute(
                "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?, ?, ?, ?)",
                rusqlite::params![
                    id,
                    thread,
                    driver,
                    serde_json::json!({"nativeThreadRef":{"nativeId":native,"driver":driver,"strength":"strong"}}).to_string()
                ],
            )
            .unwrap();
        };
        provider("main-claude", "parent", "main-claude-native", "claudeAgent");
        provider("child-codex", "child", "child-codex-native", "codex");
        drop(db);
        let mut periods = json!({"month": {"sessions": {
            "codex:parent-native": {"client":"codex","sessionId":"parent-native","totalTokens":10},
            "claude:main-claude-native": {"client":"claude","sessionId":"main-claude-native","totalTokens":20},
            "claude:child-native": {"client":"claude","sessionId":"child-native","totalTokens":30},
            "codex:child-codex-native": {"client":"codex","sessionId":"child-codex-native","totalTokens":40}
        }}})
        .as_object()
        .unwrap()
        .clone();
        let env = HashMap::new();
        let mut state = T3ParentState::default();
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            None
        ));
        let sessions = periods["month"]["sessions"].as_object_mut().unwrap();
        assert_eq!(
            sessions["codex:child-codex-native"]["parentSessionId"],
            "parent-native"
        );
        sessions.shift_remove("codex:parent-native");
        sessions["codex:child-codex-native"]
            .as_object_mut()
            .unwrap()
            .remove("parentSessionId");
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            None
        ));
        let child = &periods["month"]["sessions"]["codex:child-codex-native"];
        assert_eq!(child["parentSessionId"], "main-claude-native");
        assert_eq!(child["parentClient"], "claude");
    }

    #[test]
    fn verified_codex_header_identity_links_to_rollout_usage_row() {
        let (root, mut periods) = fixture_periods("codexheader");
        let db_file = root.join(".t3/userdata/statev2.sqlite");
        let db = rusqlite::Connection::open(&db_file).unwrap();
        let uuid = "AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA";
        db.execute(
            "UPDATE orchestration_v2_projection_provider_threads SET payload_json = ? WHERE provider_thread_id = 'pp'",
            [serde_json::json!({"nativeThreadRef":{"nativeId":uuid,"driver":"codex","strength":"strong"}}).to_string()],
        )
        .unwrap();
        drop(db);
        let session_id = "rollout-2026-10-11T10-00-00-name";
        let transcript_dir = root.join(".codex/sessions/2026/10/11");
        std::fs::create_dir_all(&transcript_dir).unwrap();
        std::fs::write(
            transcript_dir.join(format!("{session_id}.jsonl")),
            format!(
                "{}\n",
                serde_json::json!({"type":"session_meta","payload":{"id":uuid}})
            ),
        )
        .unwrap();
        periods["month"]["sessions"]
            .as_object_mut()
            .unwrap()
            .clear();
        periods["month"]["sessions"]
            .as_object_mut()
            .unwrap()
            .insert(
                format!("codex:{session_id}"),
                json!({"client":"codex","sessionId":session_id,"totalTokens":30}),
            );
        let env = HashMap::new();
        apply_codex_session_identities(&mut periods, &root, &env);
        assert_eq!(
            periods["month"]["sessions"][format!("codex:{session_id}")]["nativeSessionId"],
            uuid
        );
        let mut state = T3ParentState::default();
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            None
        ));
        let child = &periods["today"]["sessions"]["claude:child-native"];
        assert_eq!(child["parentSessionId"], session_id);
        assert_eq!(child["parentClient"], "codex");
    }

    #[test]
    fn verified_child_tombstone_revokes_only_complete_t3_edge() {
        let (root, mut periods) = fixture_periods("revoke");
        let db = rusqlite::Connection::open(root.join(".t3/userdata/statev2.sqlite")).unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_threads SET deleted_at = 'deleted' WHERE thread_id = 'child'",
            [],
        )
        .unwrap();
        drop(db);
        {
            let row = periods["today"]["sessions"]["claude:child-native"]
                .as_object_mut()
                .unwrap();
            row.insert(String::from("t3ThreadId"), json!("child"));
            row.insert(String::from("parentSessionId"), json!("parent-native"));
            row.insert(String::from("t3ParentLink"), json!(true));
        }
        let env = HashMap::new();
        let mut state = T3ParentState::default();
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            None
        ));
        let row = &periods["today"]["sessions"]["claude:child-native"];
        assert!(row.get("t3ThreadId").is_none());
        assert!(row.get("parentSessionId").is_none());
        assert!(state.revoked_t3_thread_keys.contains("claude:child-native"));
    }

    #[test]
    fn incomplete_delegation_schema_retains_unproven_edge() {
        let (root, mut periods) = fixture_periods("incomplete");
        let db = rusqlite::Connection::open(root.join(".t3/userdata/statev2.sqlite")).unwrap();
        db.execute_batch("DROP TABLE orchestration_v2_projection_nodes")
            .unwrap();
        drop(db);
        {
            let row = periods["today"]["sessions"]["claude:child-native"]
                .as_object_mut()
                .unwrap();
            row.insert(String::from("t3ThreadId"), json!("child"));
            row.insert(String::from("parentSessionId"), json!("parent-native"));
            row.insert(String::from("t3ParentLink"), json!(true));
        }
        let env = HashMap::new();
        let mut state = T3ParentState::default();
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            None
        ));
        let row = &periods["today"]["sessions"]["claude:child-native"];
        assert_eq!(row["parentSessionId"], "parent-native");
        assert!(!state.revoked_t3_thread_keys.contains("claude:child-native"));
    }

    #[test]
    fn native_authoritative_parent_is_not_replaced_by_t3() {
        let (root, mut periods) = fixture_periods("nativeparent");
        periods["today"]["sessions"]["claude:child-native"]["parentSessionId"] =
            json!("native-parent");
        let env = HashMap::new();
        let mut state = T3ParentState::default();
        assert!(apply_t3_session_parents(
            &mut periods,
            &root,
            &env,
            &mut state,
            None
        ));
        let child = &periods["today"]["sessions"]["claude:child-native"];
        assert_eq!(child["parentSessionId"], "native-parent");
        assert!(child.get("parentClient").is_none());
    }
}
