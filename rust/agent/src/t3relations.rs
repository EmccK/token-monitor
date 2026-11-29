use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::Value;

use crate::t3identity::{native_accounting_id, read_t3_identity_bindings, t3_accounting_client};

const QUERY_CHUNK_SIZE: usize = 400;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct T3RelationFact {
    pub thread_id: String,
    pub parent_thread_id: Option<String>,
    pub parent_client: Option<String>,
    pub parent_native_id: Option<String>,
    /// Clean T3 title evidence for Antigravity. `None` also represents a
    /// present-but-unusable/default title when `title_store` is present.
    pub title: Option<String>,
    pub title_store: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct T3RelationResult {
    pub facts: HashMap<String, T3RelationFact>,
    pub status: String,
    pub ambiguous: HashSet<String>,
    pub incomplete_native_ids: HashSet<String>,
    pub incomplete_parent_threads: HashSet<String>,
    pub ownership_complete: bool,
    /// T3 stores whose ownership schema was read completely enough that the
    /// absence of a prior title store is conclusive evidence.
    pub completed_stores: HashSet<PathBuf>,
}

#[derive(Clone)]
struct StoreRow {
    driver: String,
    instance_id: Option<String>,
    native_id: String,
    thread_id: String,
    historical: bool,
    title: Option<String>,
}

fn clean_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_t3_title(value: Option<String>) -> Option<String> {
    let text = clean_text(&value?);
    if text.is_empty() {
        return None;
    }
    let chars = text.chars().collect::<Vec<_>>();
    let title = if chars.len() > 96 {
        let mut out = chars.into_iter().take(95).collect::<String>();
        out.push('…');
        out
    } else {
        text
    };
    if matches!(
        title.to_lowercase().as_str(),
        "new thread" | "start a new conversation"
    ) {
        None
    } else {
        Some(title)
    }
}

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn instance_id(
    payload_json: &str,
    column_value: Option<String>,
    has_column: bool,
) -> Option<String> {
    let payload_instance = serde_json::from_str::<Value>(payload_json)
        .ok()
        .and_then(|payload| {
            payload
                .get("providerInstanceId")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    if has_column {
        let column = column_value?;
        if payload_instance
            .as_deref()
            .is_none_or(|payload| payload == column)
        {
            Some(column)
        } else {
            None
        }
    } else {
        payload_instance
    }
}

fn json_extract_text(value: Option<String>) -> String {
    value.unwrap_or_default()
}

fn is_retryable_error(error: &rusqlite::Error) -> bool {
    match error {
        rusqlite::Error::SqliteFailure(code, _) => {
            matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) || matches!(code.extended_code & 0xff, 5 | 6)
        }
        rusqlite::Error::SqliteSingleThreadedMode => false,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn add_fact(
    row: StoreRow,
    bindings_unavailable: bool,
    bindings: &HashMap<String, String>,
    requested: &HashSet<String>,
    requested_uuids: &HashSet<String>,
    facts: &mut HashMap<String, T3RelationFact>,
    conflicts: &mut HashSet<String>,
    incomplete_native_ids: &mut HashSet<String>,
    include_antigravity_titles: bool,
    title_store: &Path,
) {
    if bindings_unavailable && row.driver == "acpRegistry" {
        let id = native_accounting_id("", &row.native_id, false);
        if requested.contains(&id) {
            incomplete_native_ids.insert(id.clone());
        }
        let lower = id.to_lowercase();
        if requested_uuids.contains(&lower) {
            incomplete_native_ids.insert(lower);
        }
        return;
    }
    let Some(client) = t3_accounting_client(&row.driver, row.instance_id.as_deref(), bindings)
    else {
        return;
    };
    let id = native_accounting_id(&client, &row.native_id, row.historical);
    let thread_id = clean_text(&row.thread_id);
    if client.is_empty()
        || id.is_empty()
        || thread_id.is_empty()
        || (!requested.contains(&id)
            && !(matches!(client.as_str(), "codex" | "claude") && requested_uuids.contains(&id)))
    {
        return;
    }
    let key = format!("{client}:{id}");
    if conflicts.contains(&key) {
        return;
    }
    if facts
        .get(&key)
        .is_some_and(|existing| existing.thread_id != thread_id)
    {
        facts.remove(&key);
        conflicts.insert(key);
    } else {
        facts
            .entry(key)
            .and_modify(|fact| {
                if include_antigravity_titles
                    && client == "antigravity"
                    && fact.title_store.is_none()
                {
                    fact.title = clean_t3_title(row.title.clone());
                    fact.title_store = Some(title_store.to_path_buf());
                }
            })
            .or_insert(T3RelationFact {
                thread_id,
                title: if include_antigravity_titles && client == "antigravity" {
                    clean_t3_title(row.title.clone())
                } else {
                    None
                },
                title_store: if include_antigravity_titles && client == "antigravity" {
                    Some(title_store.to_path_buf())
                } else {
                    None
                },
                ..T3RelationFact::default()
            });
    }
}

#[allow(clippy::too_many_arguments)]
fn read_direct_rows(
    db: &Connection,
    ids_json: &str,
    uuid_json: &str,
    has_instance_column: bool,
    title_column: &str,
) -> Result<Vec<StoreRow>, rusqlite::Error> {
    let instance_column = if has_instance_column {
        "p.provider_instance_id"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT p.driver, p.payload_json, {instance_column} AS provider_instance_id, \
         json_extract(CASE WHEN json_valid(p.payload_json) THEN p.payload_json ELSE '{{}}' END, '$.nativeThreadRef.nativeId') AS nativeId, p.thread_id AS threadId{title_column} \
         FROM orchestration_v2_projection_provider_threads p \
         CROSS JOIN orchestration_v2_projection_threads t ON t.thread_id = p.thread_id \
         WHERE (json_extract(CASE WHEN json_valid(p.payload_json) THEN p.payload_json ELSE '{{}}' END, '$.nativeThreadRef.nativeId') IN (SELECT value FROM json_each(?1)) \
           OR lower(json_extract(CASE WHEN json_valid(p.payload_json) THEN p.payload_json ELSE '{{}}' END, '$.nativeThreadRef.nativeId')) IN (SELECT value FROM json_each(?2))) \
           AND t.deleted_at IS NULL \
           AND json_extract(CASE WHEN json_valid(p.payload_json) THEN p.payload_json ELSE '{{}}' END, '$.nativeThreadRef.driver') = p.driver \
           AND json_extract(CASE WHEN json_valid(p.payload_json) THEN p.payload_json ELSE '{{}}' END, '$.nativeThreadRef.strength') = 'strong'"
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([ids_json, uuid_json], |row| {
        let payload = row.get::<_, Option<String>>(1)?.unwrap_or_default();
        let column = row.get::<_, Option<String>>(2)?;
        Ok(StoreRow {
            driver: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
            instance_id: instance_id(&payload, column, has_instance_column),
            native_id: json_extract_text(row.get::<_, Option<String>>(3)?),
            thread_id: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            historical: false,
            title: if title_column.is_empty() {
                None
            } else {
                row.get::<_, Option<String>>(5)?
            },
        })
    })?;
    rows.collect()
}

#[allow(clippy::too_many_arguments)]
fn read_historical_rows(
    db: &Connection,
    ids_json: &str,
    uuid_json: &str,
    has_instance_column: bool,
    title_column: &str,
) -> Result<Vec<StoreRow>, rusqlite::Error> {
    let instance_column = if has_instance_column {
        "p.provider_instance_id"
    } else {
        "NULL"
    };
    let pjson = "CASE WHEN json_valid(p.payload_json) THEN p.payload_json ELSE '{}' END";
    let ajson = "CASE WHEN json_valid(a.payload_json) THEN a.payload_json ELSE '{}' END";
    let sql = format!(
        "SELECT p.driver, 1 AS historical, p.payload_json, {instance_column} AS provider_instance_id, \
         json_extract({ajson}, '$.nativeThreadId') AS nativeId, p.thread_id AS threadId{title_column} \
         FROM orchestration_v2_projection_run_attempts a \
         CROSS JOIN orchestration_v2_projection_provider_threads p ON p.provider_thread_id = a.provider_thread_id AND p.thread_id = a.thread_id \
         CROSS JOIN orchestration_v2_projection_threads t ON t.thread_id = p.thread_id \
         CROSS JOIN orchestration_v2_projection_nodes root ON root.node_id = a.root_node_id \
           AND root.thread_id = a.thread_id AND root.provider_thread_id = a.provider_thread_id \
           AND root.kind = 'root_turn' \
         WHERE a.status IN ('running', 'completed', 'failed', 'interrupted', 'cancelled', 'superseded') \
           AND (json_extract({ajson}, '$.nativeThreadId') IN (SELECT value FROM json_each(?1)) \
             OR lower(json_extract({ajson}, '$.nativeThreadId')) IN (SELECT value FROM json_each(?2))) \
           AND t.deleted_at IS NULL \
           AND json_extract({pjson}, '$.nativeThreadRef.driver') = p.driver \
           AND json_extract({pjson}, '$.nativeThreadRef.strength') = 'strong'"
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([ids_json, uuid_json], |row| {
        let payload = row.get::<_, Option<String>>(2)?.unwrap_or_default();
        let column = row.get::<_, Option<String>>(3)?;
        Ok(StoreRow {
            driver: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
            instance_id: instance_id(&payload, column, has_instance_column),
            native_id: json_extract_text(row.get::<_, Option<String>>(4)?),
            thread_id: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            historical: true,
            title: if title_column.is_empty() {
                None
            } else {
                row.get::<_, Option<String>>(6)?
            },
        })
    })?;
    rows.collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParentLink {
    parent_thread_id: String,
    parent_client: String,
    parent_native_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawParentLink {
    parent_thread_id: String,
    parent_driver: String,
    parent_instance_id: Option<String>,
    parent_native_id: String,
}

fn read_parent_links(
    db: &Connection,
    threads: &[String],
    has_tasks: bool,
    has_instance_column: bool,
) -> Result<Vec<(String, RawParentLink)>, rusqlite::Error> {
    let mut rows_out = Vec::new();
    let instance_column = if has_instance_column {
        "pp.provider_instance_id"
    } else {
        "NULL"
    };
    let tjson = "CASE WHEN json_valid(t.payload_json) THEN t.payload_json ELSE '{}' END";
    let cpjson = "CASE WHEN json_valid(cp.payload_json) THEN cp.payload_json ELSE '{}' END";
    let ppjson = "CASE WHEN json_valid(pp.payload_json) THEN pp.payload_json ELSE '{}' END";
    for chunk in threads.chunks(QUERY_CHUNK_SIZE) {
        let placeholders = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let task_join = if has_tasks {
            "LEFT JOIN orchestration_v2_projection_subagents task ON task.subagent_id = n.node_id"
        } else {
            ""
        };
        let task_filter = if has_tasks {
            "AND (task.subagent_id IS NULL OR (task.thread_id = n.thread_id AND task.child_thread_id = cp.thread_id)) \
             AND (initial.provider_thread_id IS NOT NULL OR (n.provider_thread_id IS NULL \
               AND task.origin = 'app_owned' AND task.child_thread_id = cp.thread_id))"
        } else {
            "AND initial.provider_thread_id IS NOT NULL"
        };
        let sql = format!(
            "SELECT cp.thread_id AS childThreadId, pp.thread_id AS parentThreadId, pp.driver AS parentDriver, \
             pp.payload_json AS parentPayload, {instance_column} AS parentInstanceColumn, \
             json_extract({ppjson}, '$.nativeThreadRef.nativeId') AS parentId \
             FROM orchestration_v2_projection_provider_threads cp \
             CROSS JOIN orchestration_v2_projection_threads t ON cp.thread_id = t.thread_id \
             CROSS JOIN orchestration_v2_projection_nodes n ON n.node_id = json_extract({tjson}, '$.forkedFrom.nodeId') \
               AND n.kind = 'subagent' \
               AND n.thread_id = json_extract({tjson}, '$.lineage.parentThreadId') \
             LEFT JOIN orchestration_v2_projection_provider_threads initial ON initial.provider_thread_id = n.provider_thread_id \
               AND initial.thread_id = cp.thread_id \
             {task_join} \
             JOIN orchestration_v2_projection_nodes root ON root.node_id = n.root_node_id \
               AND root.kind = 'root_turn' AND root.thread_id = n.thread_id \
             JOIN orchestration_v2_projection_provider_threads pp ON pp.provider_thread_id = root.provider_thread_id AND pp.thread_id = n.thread_id \
             JOIN orchestration_v2_projection_threads parent ON parent.thread_id = pp.thread_id \
             WHERE t.deleted_at IS NULL AND parent.deleted_at IS NULL \
               {task_filter} \
               AND json_extract({tjson}, '$.lineage.relationshipToParent') = 'subagent' \
               AND json_extract({tjson}, '$.forkedFrom.type') = 'node' \
               AND json_extract({cpjson}, '$.nativeThreadRef.driver') = cp.driver \
               AND json_extract({cpjson}, '$.nativeThreadRef.strength') = 'strong' \
               AND json_extract({ppjson}, '$.nativeThreadRef.driver') = pp.driver \
               AND json_extract({ppjson}, '$.nativeThreadRef.strength') = 'strong' \
               AND cp.thread_id IN ({placeholders})"
        );
        let mut statement = db.prepare(&sql)?;
        let params = chunk.iter().map(|value| value.as_str()).collect::<Vec<_>>();
        let rows = statement.query_map(rusqlite::params_from_iter(params), |row| {
            Ok((
                row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            ))
        })?;
        for row in rows {
            let (child, parent_thread, parent_driver, payload, instance_column, parent_id) = row?;
            let link = RawParentLink {
                parent_thread_id: parent_thread,
                parent_driver,
                parent_instance_id: instance_id(&payload, instance_column, has_instance_column),
                parent_native_id: parent_id,
            };
            rows_out.push((child, link));
        }
    }
    Ok(rows_out)
}

fn sqlite_tables(db: &Connection) -> Result<std::collections::HashSet<String>, rusqlite::Error> {
    let mut statement = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

/// Read T3 v2 native ownership and app-owned delegation evidence. The SQL is
/// deliberately evidence-oriented: malformed rows simply yield no fact, while
/// ambiguous native attribution fails closed instead of guessing.
pub fn read_t3_session_relation_result(
    native_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    t3_db_paths: Option<&[PathBuf]>,
) -> T3RelationResult {
    read_t3_session_relation_result_with_options(native_ids, home, env, t3_db_paths, false)
}

pub fn read_t3_session_relation_result_with_options(
    native_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    t3_db_paths: Option<&[PathBuf]>,
    include_antigravity_titles: bool,
) -> T3RelationResult {
    let mut ids = Vec::new();
    for id in native_ids {
        if !id.is_empty() && !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let mut result = T3RelationResult {
        status: String::from("complete"),
        ..T3RelationResult::default()
    };
    if ids.is_empty() {
        result.ownership_complete = true;
        return result;
    }
    let requested = ids.iter().cloned().collect::<HashSet<_>>();
    let uuid_ids = ids
        .iter()
        .filter(|id| is_uuid(id))
        .map(|id| id.to_lowercase())
        .collect::<HashSet<_>>();
    let ids_json = serde_json::to_string(&ids).unwrap_or_else(|_| String::from("[]"));
    let uuid_json = serde_json::to_string(&uuid_ids.iter().collect::<Vec<_>>())
        .unwrap_or_else(|_| String::from("[]"));
    let paths = t3_db_paths
        .map(|paths| paths.to_vec())
        .unwrap_or_else(|| crate::sessiontitles::discover_t3_db_paths(home, env));
    let mut ambiguous_parents = HashSet::new();
    let mut ownership_read = false;
    let mut ownership_incomplete = false;
    let mut retryable = false;
    let mut unavailable = false;

    for file in paths {
        if !file.is_file() {
            continue;
        }
        let mut complete = false;
        let mut facts = HashMap::<String, T3RelationFact>::new();
        let mut conflicts = HashSet::new();
        let mut parent_conflicts = HashSet::new();
        let store_result = (|| -> Result<(), rusqlite::Error> {
            let db =
                Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            db.busy_timeout(std::time::Duration::from_millis(250))?;
            db.execute_batch("PRAGMA query_only = ON")?;
            let tables = sqlite_tables(&db)?;
            let t_columns =
                crate::sessiontitles::table_columns(&db, "orchestration_v2_projection_threads");
            let p_columns = crate::sessiontitles::table_columns(
                &db,
                "orchestration_v2_projection_provider_threads",
            );
            let unsupported_t = ["thread_id", "deleted_at", "payload_json"]
                .iter()
                .any(|required| !t_columns.contains(*required));
            let unsupported_p = ["provider_thread_id", "thread_id", "driver", "payload_json"]
                .iter()
                .any(|required| !p_columns.contains(*required));
            if unsupported_t || unsupported_p {
                if !tables.is_empty() {
                    ownership_incomplete = true;
                    unavailable = true;
                }
                return Ok(());
            }
            let (bindings, bindings_unavailable) = read_t3_identity_bindings(&file);
            let mut incomplete_native = HashSet::new();
            let has_instance_column = p_columns.contains("provider_instance_id");
            let read_title = include_antigravity_titles && t_columns.contains("title");
            let title_column = if read_title { ", t.title AS title" } else { "" };
            for row in read_direct_rows(
                &db,
                &ids_json,
                &uuid_json,
                has_instance_column,
                title_column,
            )? {
                add_fact(
                    row,
                    bindings_unavailable,
                    &bindings,
                    &requested,
                    &uuid_ids,
                    &mut facts,
                    &mut conflicts,
                    &mut incomplete_native,
                    include_antigravity_titles && read_title,
                    &file,
                );
            }
            result.incomplete_native_ids.extend(incomplete_native);

            let n_columns =
                crate::sessiontitles::table_columns(&db, "orchestration_v2_projection_nodes");
            let a_columns = crate::sessiontitles::table_columns(
                &db,
                "orchestration_v2_projection_run_attempts",
            );
            let has_nodes = [
                "node_id",
                "thread_id",
                "root_node_id",
                "kind",
                "provider_thread_id",
            ]
            .iter()
            .all(|column| n_columns.contains(*column));
            let has_attempts = [
                "thread_id",
                "provider_thread_id",
                "root_node_id",
                "status",
                "payload_json",
            ]
            .iter()
            .all(|column| a_columns.contains(*column));
            let read_historical = has_nodes && (a_columns.is_empty() || has_attempts);
            if include_antigravity_titles && read_historical {
                result.completed_stores.insert(file.clone());
            }
            if !read_historical {
                ownership_incomplete = true;
            }
            if has_attempts && has_nodes {
                let mut incomplete_native = HashSet::new();
                for row in read_historical_rows(
                    &db,
                    &ids_json,
                    &uuid_json,
                    has_instance_column,
                    title_column,
                )? {
                    add_fact(
                        row,
                        bindings_unavailable,
                        &bindings,
                        &requested,
                        &uuid_ids,
                        &mut facts,
                        &mut conflicts,
                        &mut incomplete_native,
                        include_antigravity_titles && read_title,
                        &file,
                    );
                }
                result.incomplete_native_ids.extend(incomplete_native);
            }
            if !has_nodes {
                complete = true;
                return Ok(());
            }
            let mut threads = facts
                .values()
                .map(|fact| fact.thread_id.clone())
                .collect::<Vec<_>>();
            threads.sort();
            threads.dedup();
            let s_columns =
                crate::sessiontitles::table_columns(&db, "orchestration_v2_projection_subagents");
            let has_tasks = ["subagent_id", "thread_id", "child_thread_id", "origin"]
                .iter()
                .all(|column| s_columns.contains(*column));
            let raw_rows = read_parent_links(&db, &threads, has_tasks, has_instance_column)?;
            let mut links = HashMap::new();
            let mut conflicting_threads = HashSet::new();
            for (child, raw) in raw_rows {
                if bindings_unavailable && raw.parent_driver == "acpRegistry" {
                    result.incomplete_parent_threads.insert(child.clone());
                    continue;
                }
                let Some(parent_client) = t3_accounting_client(
                    &raw.parent_driver,
                    raw.parent_instance_id.as_deref(),
                    &bindings,
                ) else {
                    continue;
                };
                let parent_native_id =
                    native_accounting_id(&parent_client, &raw.parent_native_id, false);
                if parent_client.is_empty()
                    || parent_native_id.is_empty()
                    || child == raw.parent_thread_id
                {
                    continue;
                }
                let link = ParentLink {
                    parent_thread_id: raw.parent_thread_id,
                    parent_client,
                    parent_native_id,
                };
                if links.get(&child).is_some_and(|previous| *previous != link) {
                    conflicting_threads.insert(child.clone());
                } else {
                    links.entry(child).or_insert(link);
                }
            }
            for (key, fact) in facts.iter_mut() {
                let link = links.get(&fact.thread_id);
                if conflicting_threads.contains(&fact.thread_id)
                    || (link.is_some()
                        && fact.parent_thread_id.as_ref().is_some_and(|existing| {
                            Some(existing) != link.map(|link| &link.parent_thread_id)
                        }))
                {
                    fact.parent_thread_id = None;
                    fact.parent_client = None;
                    fact.parent_native_id = None;
                    parent_conflicts.insert(key.clone());
                } else if let Some(link) = link {
                    fact.parent_thread_id = Some(link.parent_thread_id.clone());
                    fact.parent_client = Some(link.parent_client.clone());
                    fact.parent_native_id = Some(link.parent_native_id.clone());
                }
            }
            complete = true;
            Ok(())
        })();

        if let Err(error) = store_result {
            if is_retryable_error(&error) {
                retryable = true;
            } else {
                unavailable = true;
                ownership_incomplete = true;
            }
        }
        if complete {
            ownership_read = true;
            for key in conflicts {
                result.facts.remove(&key);
                result.ambiguous.insert(key);
            }
            for key in parent_conflicts {
                ambiguous_parents.insert(key);
            }
            for (key, fact) in facts {
                if result.ambiguous.contains(&key) {
                    continue;
                }
                if let Some(previous) = result.facts.get(&key)
                    && previous.thread_id != fact.thread_id
                {
                    result.facts.remove(&key);
                    result.ambiguous.insert(key);
                    continue;
                }
                let parent_conflict = result.facts.get(&key).is_some_and(|previous| {
                    previous.parent_thread_id.is_some()
                        && fact.parent_thread_id.is_some()
                        && (previous.parent_thread_id != fact.parent_thread_id
                            || previous.parent_client != fact.parent_client
                            || previous.parent_native_id != fact.parent_native_id)
                });
                if parent_conflict {
                    ambiguous_parents.insert(key.clone());
                }
                let mut merged = result.facts.remove(&key).unwrap_or_default();
                let retained_title = merged
                    .title_store
                    .is_some()
                    .then(|| (merged.title.clone(), merged.title_store.clone()));
                merged.thread_id = fact.thread_id;
                merged.title = fact.title.clone();
                merged.title_store = fact.title_store.clone();
                if let Some((title, store)) = retained_title {
                    merged.title = title;
                    merged.title_store = store;
                }
                if fact.parent_thread_id.is_some() {
                    merged.parent_thread_id = fact.parent_thread_id;
                    merged.parent_client = fact.parent_client;
                    merged.parent_native_id = fact.parent_native_id;
                }
                if ambiguous_parents.contains(&key) {
                    merged.parent_thread_id = None;
                    merged.parent_client = None;
                    merged.parent_native_id = None;
                }
                result.facts.insert(key, merged);
            }
        }
    }

    if retryable {
        return T3RelationResult {
            facts: HashMap::new(),
            status: String::from("retryable"),
            ambiguous: result.ambiguous,
            incomplete_native_ids: result.incomplete_native_ids,
            incomplete_parent_threads: result.incomplete_parent_threads,
            ownership_complete: false,
            completed_stores: HashSet::new(),
        };
    }
    if unavailable && result.status == "complete" {
        result.status = String::from("unavailable");
    }
    result.ownership_complete = ownership_read && !ownership_incomplete;
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rusqlite::Connection;

    pub(crate) fn fixture(root: &Path) -> PathBuf {
        let dir = root.join(".t3/userdata");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("statev2.sqlite");
        let db = Connection::open(&file).unwrap();
        db.execute_batch("CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, title TEXT, deleted_at TEXT, payload_json TEXT);CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, driver TEXT, payload_json TEXT);CREATE TABLE orchestration_v2_projection_nodes (node_id TEXT PRIMARY KEY, thread_id TEXT, root_node_id TEXT, kind TEXT, provider_thread_id TEXT);").unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES ('parent','parent',NULL,?)",
            [
                serde_json::json!({"lineage":{"parentThreadId":null,"relationshipToParent":null}})
                    .to_string(),
            ],
        )
        .unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_threads VALUES ('child','child',NULL,?)", [serde_json::json!({"lineage":{"parentThreadId":"parent","relationshipToParent":"subagent"},"forkedFrom":{"type":"node","nodeId":"task"}}).to_string()]).unwrap();
        let provider = |_id: &str, _app: &str, native: &str, driver: &str| {
            serde_json::json!({"nativeThreadRef":{"nativeId":native,"driver":driver,"strength":"strong"}}).to_string()
        };
        db.execute("INSERT INTO orchestration_v2_projection_provider_threads VALUES ('pp','parent','codex',?)", [provider("pp", "parent", "parent-native", "codex")]).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_provider_threads VALUES ('cp','child','claudeAgent',?)", [provider("cp", "child", "child-native", "claudeAgent")]).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_nodes VALUES ('root','parent','root','root_turn','pp')", []).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_nodes VALUES ('task','parent','root','subagent','cp')", []).unwrap();
        drop(db);
        file
    }

    #[test]
    fn reads_native_identity_and_delegation() {
        let root = std::env::temp_dir().join(format!(
            "tm-t3rel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        fixture(&root);
        let env = HashMap::new();
        let result =
            read_t3_session_relation_result(&[String::from("child-native")], &root, &env, None);
        let fact = result.facts.get("claude:child-native").unwrap();
        assert_eq!(fact.thread_id, "child");
        assert_eq!(fact.parent_client.as_deref(), Some("codex"));
        assert_eq!(fact.parent_native_id.as_deref(), Some("parent-native"));
        assert_eq!(result.status, "complete");
    }

    #[test]
    fn antigravity_title_evidence_is_store_scoped_and_first_store_wins() {
        let root = unique_root("anti-title");
        let file = fixture(&root);
        let db = Connection::open(&file).unwrap();
        db.execute("UPDATE orchestration_v2_projection_threads SET title = 'T3 anti title' WHERE thread_id = 'parent'", []).unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('ap','parent','antigravity',?)",
            [serde_json::json!({"nativeThreadRef":{"nativeId":"anti-native","driver":"antigravity","strength":"strong"}}).to_string()],
        ).unwrap();
        drop(db);
        let copy_dir = root.join(".t3/dev/userdata");
        std::fs::create_dir_all(&copy_dir).unwrap();
        let copy = copy_dir.join("statev2.sqlite");
        std::fs::copy(&file, &copy).unwrap();
        let db = Connection::open(&copy).unwrap();
        db.execute("UPDATE orchestration_v2_projection_threads SET title = 'Later store title' WHERE thread_id = 'parent'", []).unwrap();
        drop(db);

        let env = HashMap::new();
        let result = read_t3_session_relation_result_with_options(
            &[String::from("anti-native")],
            &root,
            &env,
            None,
            true,
        );
        let fact = result.facts.get("antigravity:anti-native").unwrap();
        assert_eq!(fact.title.as_deref(), Some("T3 anti title"));
        assert_eq!(fact.title_store.as_ref(), Some(&file));
        assert!(result.completed_stores.contains(&file));
        assert!(result.completed_stores.contains(&copy));

        let without_titles =
            read_t3_session_relation_result(&[String::from("anti-native")], &root, &env, None);
        assert_eq!(
            without_titles
                .facts
                .get("antigravity:anti-native")
                .unwrap()
                .title,
            None
        );
        assert!(without_titles.completed_stores.is_empty());

        let db = Connection::open(&file).unwrap();
        db.execute("UPDATE orchestration_v2_projection_threads SET title = 'New thread' WHERE thread_id = 'parent'", []).unwrap();
        db.execute("DELETE FROM orchestration_v2_projection_provider_threads WHERE provider_thread_id = 'pp'", []).unwrap();
        drop(db);
        std::fs::remove_file(&copy).unwrap();
        let result = read_t3_session_relation_result_with_options(
            &[String::from("anti-native")],
            &root,
            &env,
            None,
            true,
        );
        let fact = result.facts.get("antigravity:anti-native").unwrap();
        assert_eq!(
            fact.title, None,
            "the T3 placeholder is present-but-unusable evidence"
        );
        assert_eq!(fact.title_store.as_ref(), Some(&file));
    }

    fn unique_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "tm-t3rel-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn forks_tombstones_and_conflicting_native_attribution_fail_closed() {
        for (name, mutation, expect_thread) in [
            (
                "fork",
                "UPDATE orchestration_v2_projection_threads SET payload_json = json_set(payload_json, '$.lineage.relationshipToParent', 'fork') WHERE thread_id = 'child'",
                true,
            ),
            (
                "parent-tombstone",
                "UPDATE orchestration_v2_projection_threads SET deleted_at = 'deleted' WHERE thread_id = 'parent'",
                true,
            ),
        ] {
            let root = unique_root(name);
            let file = fixture(&root);
            let db = Connection::open(&file).unwrap();
            db.execute_batch(mutation).unwrap();
            drop(db);
            let env = HashMap::new();
            let result =
                read_t3_session_relation_result(&[String::from("child-native")], &root, &env, None);
            let fact = result.facts.get("claude:child-native").unwrap();
            assert_eq!(fact.thread_id.is_empty(), !expect_thread);
            assert!(fact.parent_native_id.is_none(), "{name}");
        }

        let root = unique_root("conflict");
        let file = fixture(&root);
        let db = Connection::open(&file).unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES ('other','other',NULL,'{}')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('op','other','claudeAgent',?)",
            [serde_json::json!({"nativeThreadRef":{"nativeId":"child-native","driver":"claudeAgent","strength":"strong"}}).to_string()],
        ).unwrap();
        drop(db);
        let env = HashMap::new();
        let result =
            read_t3_session_relation_result(&[String::from("child-native")], &root, &env, None);
        assert!(!result.facts.contains_key("claude:child-native"));
        assert!(result.ambiguous.contains("claude:child-native"));
    }

    #[test]
    fn unsupported_schema_is_unavailable_but_empty_sqlite_is_legal() {
        let root = unique_root("schema-status");
        std::fs::create_dir_all(&root).unwrap();
        let empty = root.join("empty.sqlite");
        Connection::open(&empty).unwrap().close().unwrap();
        let env = HashMap::new();
        let result = read_t3_session_relation_result(
            &[String::from("child-native")],
            &root,
            &env,
            Some(std::slice::from_ref(&empty)),
        );
        assert_eq!(result.status, "complete");
        let db = Connection::open(&empty).unwrap();
        db.execute_batch("CREATE TABLE unrelated (id TEXT)")
            .unwrap();
        drop(db);
        let result = read_t3_session_relation_result(
            &[String::from("child-native")],
            &root,
            &env,
            Some(&[empty]),
        );
        assert_eq!(result.status, "unavailable");
        assert!(result.facts.is_empty());
    }

    #[test]
    fn acp_registry_opaque_identities_are_case_sensitive() {
        let root = unique_root("acp-case");
        let file = fixture(&root);
        std::fs::write(
            file.parent().unwrap().join("settings.json"),
            serde_json::json!({"providerInstances":{"a":{"driver":"acpRegistry","config":{"agentId":"devin"}}}}).to_string(),
        ).unwrap();
        let db = Connection::open(&file).unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('ap','parent','acpRegistry',?)",
            [serde_json::json!({"providerInstanceId":"a","nativeThreadRef":{"nativeId":"BIRD-NOTEBOOK","driver":"acpRegistry","strength":"strong"}}).to_string()],
        ).unwrap();
        drop(db);
        let env = HashMap::new();
        assert!(
            read_t3_session_relation_result(&[String::from("bird-notebook")], &root, &env, None)
                .facts
                .is_empty()
        );
        let result =
            read_t3_session_relation_result(&[String::from("BIRD-NOTEBOOK")], &root, &env, None);
        assert_eq!(result.facts["devin:BIRD-NOTEBOOK"].thread_id, "parent");
    }
}
