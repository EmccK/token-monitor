use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Map, Value};

use crate::cursorusageevents::CursorUsageEventSnapshot;
use crate::sessionarchive::{
    SessionArchiveUpdateOptions, normalize_session_usage_archive, update_session_usage_archive,
};

pub const SESSION_ARCHIVE_DATABASE_VERSION: i64 = 1;

pub type CursorUsageEventsReader = Box<dyn FnMut() -> Option<CursorUsageEventSnapshot> + Send>;
type ErrorCallback = Box<dyn FnMut(&str, &'static str) + Send>;

pub fn session_usage_archive_database_path(shared_dir: &Path) -> PathBuf {
    shared_dir.join("session-usage-archive.sqlite")
}

pub fn session_usage_archive_path(shared_dir: &Path) -> PathBuf {
    shared_dir.join("session-usage-archive.json")
}

fn empty_archive() -> Value {
    normalize_session_usage_archive(&Value::Object(Map::new()))
        .expect("empty session archive normalization cannot fail")
}

fn archive_file_exists(path: &Path, strict: bool) -> Result<bool, String> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) if strict => Err(error.to_string()),
        Err(_) => Ok(false),
    }
}

fn js_number(value: &str) -> f64 {
    jssemantics::string_to_number(value)
}

fn parse_archive_row(session_key: &str, entry_json: &str) -> Option<Value> {
    let entry = serde_json::from_str::<Value>(entry_json).ok()?;
    let mut sessions = Map::new();
    sessions.insert(session_key.to_string(), entry);
    let mut wrapped = Map::new();
    wrapped.insert(String::from("sessions"), Value::Object(sessions));
    let normalized = normalize_session_usage_archive(&Value::Object(wrapped)).ok()?;
    let sessions = normalized.get("sessions")?.as_object()?;
    sessions
        .get(session_key)
        .cloned()
        .or_else(|| sessions.values().next().cloned())
}

fn read_migrated_archive_snapshot_impl(
    database_path: &Path,
    strict: bool,
) -> Result<Option<Value>, String> {
    if !archive_file_exists(database_path, strict)? {
        return Ok(None);
    }
    let database = Connection::open_with_flags(database_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| error.to_string())?;
    let metadata = {
        let mut statement = database
            .prepare(
                "SELECT key, value
                 FROM metadata
                 WHERE key IN ('schema-version', 'legacy-migrated', 'pruned-day', 'pruned-month')",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| error.to_string())?;
        let mut metadata = Map::new();
        for row in rows {
            let (key, value) = row.map_err(|error| error.to_string())?;
            metadata.insert(key, Value::String(value));
        }
        metadata
    };
    let version = metadata
        .get("schema-version")
        .and_then(Value::as_str)
        .map(js_number);
    if strict && version.is_some_and(|version| version != SESSION_ARCHIVE_DATABASE_VERSION as f64) {
        return Err(String::from("unsupported session archive database version"));
    }
    if version != Some(SESSION_ARCHIVE_DATABASE_VERSION as f64)
        || metadata.get("legacy-migrated").and_then(Value::as_str) != Some("1")
    {
        return Ok(None);
    }

    let mut archive = empty_archive();
    if let Some(pruned_day) = metadata.get("pruned-day").and_then(Value::as_str)
        && let Value::Object(object) = &mut archive
    {
        object.insert(
            String::from("prunedDay"),
            Value::String(pruned_day.to_string()),
        );
    }
    if let Some(pruned_month) = metadata.get("pruned-month").and_then(Value::as_str)
        && let Value::Object(object) = &mut archive
    {
        object.insert(
            String::from("prunedMonth"),
            Value::String(pruned_month.to_string()),
        );
    }

    let mut statement = database
        .prepare("SELECT session_key, entry_json FROM sessions")
        .map_err(|error| error.to_string())?;
    let mut rows = statement.query([]).map_err(|error| error.to_string())?;
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let session_key = row.get::<_, String>(0).map_err(|error| error.to_string())?;
        let entry_json = row.get::<_, String>(1).map_err(|error| error.to_string())?;
        if let Some(entry) = parse_archive_row(&session_key, &entry_json)
            && let Some(Value::Object(sessions)) = archive.get_mut("sessions")
        {
            sessions.insert(session_key, entry);
        }
    }
    Ok(Some(archive))
}

fn read_migrated_archive_snapshot(
    database_path: &Path,
    strict: bool,
) -> Result<Option<Value>, String> {
    match read_migrated_archive_snapshot_impl(database_path, strict) {
        Ok(snapshot) => Ok(snapshot),
        Err(error) if strict => Err(error),
        Err(_) => Ok(None),
    }
}

fn valid_strict_legacy_shape(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if object.contains_key("version")
        && object.get("version").and_then(Value::as_f64)
            != Some(SESSION_ARCHIVE_DATABASE_VERSION as f64)
    {
        return false;
    }
    if let Some(sessions) = object.get("sessions")
        && !sessions.is_object()
    {
        return false;
    }
    true
}

fn read_legacy_best_effort(legacy_path: &Path) -> Result<Value, String> {
    let Ok(content) = std::fs::read_to_string(legacy_path) else {
        return Ok(empty_archive());
    };
    if content.trim().is_empty() {
        return Ok(empty_archive());
    }
    let Ok(value) = serde_json::from_str::<Value>(&content) else {
        return Ok(empty_archive());
    };
    normalize_session_usage_archive(&value)
}

/// Best-effort/strict snapshot read used by dry runs and read-only previews.
/// It never creates the SQLite database and never migrates legacy JSON.
pub fn read_session_usage_archive_snapshot(
    database_path: &Path,
    legacy_path: &Path,
    strict: bool,
) -> Result<Value, String> {
    if let Some(migrated) = read_migrated_archive_snapshot(database_path, strict)? {
        return Ok(migrated);
    }

    if !archive_file_exists(legacy_path, strict)? {
        if let Some(snapshot) = read_migrated_archive_snapshot(database_path, strict)? {
            return Ok(snapshot);
        }
        if strict && archive_file_exists(database_path, true)? {
            return Err(String::from("session archive database is not ready"));
        }
        return Ok(empty_archive());
    }

    let legacy = if strict {
        let content = std::fs::read_to_string(legacy_path).map_err(|error| error.to_string())?;
        let value = serde_json::from_str::<Value>(&content).map_err(|error| error.to_string())?;
        if !valid_strict_legacy_shape(&value) {
            return Err(String::from("invalid session archive snapshot"));
        }
        normalize_session_usage_archive(&value)?
    } else {
        read_legacy_best_effort(legacy_path)?
    };
    if let Some(migrated) = read_migrated_archive_snapshot(database_path, strict)? {
        Ok(migrated)
    } else {
        Ok(legacy)
    }
}

#[derive(Default)]
pub struct SessionUsageArchiveStoreOptions {
    pub home_dir: Option<String>,
    pub cursor_usage_events: Option<CursorUsageEventsReader>,
    pub on_error: Option<ErrorCallback>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArchiveSource {
    Legacy,
    Database,
}

#[derive(Debug)]
pub struct SessionArchiveCaptureResult {
    pub archive: Value,
    pub changed_keys: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug)]
struct MutationError {
    message: String,
    changed_keys: Vec<String>,
}

impl MutationError {
    fn new(message: String) -> Self {
        Self {
            message,
            changed_keys: Vec::new(),
        }
    }

    fn with_keys(message: String, changed_keys: Vec<String>) -> Self {
        Self {
            message,
            changed_keys,
        }
    }
}

pub struct SessionUsageArchiveStore {
    pub database_path: PathBuf,
    pub legacy_path: PathBuf,
    home_dir: String,
    cursor_usage_events: Option<CursorUsageEventsReader>,
    on_error: Option<ErrorCallback>,
    database: Option<Connection>,
    archive: Option<Value>,
    archive_source: Option<ArchiveSource>,
    revision: i64,
    reload_required: bool,
    #[cfg(test)]
    fail_next_commit: bool,
    #[cfg(test)]
    fail_next_migration_commit: bool,
}

fn metadata_value(database: &Connection, key: &str) -> Result<Option<String>, String> {
    database
        .prepare("SELECT value FROM metadata WHERE key = ?1")
        .and_then(|mut statement| {
            statement
                .query_row(params![key], |row| row.get::<_, String>(0))
                .optional()
        })
        .map_err(|error| error.to_string())
}

fn set_metadata_value(
    database: &Connection,
    key: &str,
    value: impl ToString,
) -> Result<(), String> {
    database
        .execute(
            "INSERT INTO metadata (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value.to_string()],
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn load_revised_rows(
    database: &Connection,
    archive: &mut Value,
    since_revision: i64,
) -> Result<(), String> {
    let mut statement = database
        .prepare(
            "SELECT session_key, entry_json
             FROM sessions
             WHERE revision > ?1
             ORDER BY revision, session_key",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query(params![since_revision])
        .map_err(|error| error.to_string())?;
    let mut changes = Vec::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let session_key = row.get::<_, String>(0).map_err(|error| error.to_string())?;
        let entry_json = row.get::<_, String>(1).map_err(|error| error.to_string())?;
        changes.push((
            session_key.clone(),
            parse_archive_row(&session_key, &entry_json),
        ));
    }
    drop(rows);
    drop(statement);
    if let Some(Value::Object(sessions)) = archive.get_mut("sessions") {
        for (key, entry) in changes {
            if let Some(entry) = entry {
                sessions.insert(key, entry);
            } else {
                sessions.remove(&key);
            }
        }
    }
    Ok(())
}

fn upsert_entries(
    database: &Connection,
    archive: &Value,
    keys: &[String],
    next_revision: i64,
) -> Result<(), String> {
    let mut upsert = database
        .prepare(
            "INSERT INTO sessions (session_key, entry_json, revision)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_key) DO UPDATE SET
               entry_json = excluded.entry_json,
               revision = excluded.revision",
        )
        .map_err(|error| error.to_string())?;
    for key in keys {
        let entry = archive
            .get("sessions")
            .and_then(|sessions| sessions.get(key))
            .cloned()
            .unwrap_or(Value::Null);
        let body = serde_json::to_string(&entry).map_err(|error| error.to_string())?;
        upsert
            .execute(params![key, body, next_revision])
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn remove_if_present(path: &Path) -> Result<bool, String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

fn union_keys(first: &[String], second: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for key in first.iter().chain(second) {
        if seen.insert(key.clone()) {
            out.push(key.clone());
        }
    }
    out
}

fn dedupe_keys(keys: Vec<String>) -> Vec<String> {
    union_keys(&keys, &[])
}

impl SessionUsageArchiveStore {
    pub fn new(shared_dir: &Path, options: SessionUsageArchiveStoreOptions) -> Self {
        Self::with_paths(
            session_usage_archive_database_path(shared_dir),
            session_usage_archive_path(shared_dir),
            options,
        )
    }

    pub fn with_paths(
        database_path: PathBuf,
        legacy_path: PathBuf,
        options: SessionUsageArchiveStoreOptions,
    ) -> Self {
        Self {
            database_path,
            legacy_path,
            home_dir: options.home_dir.unwrap_or_default(),
            cursor_usage_events: options.cursor_usage_events,
            on_error: options.on_error,
            database: None,
            archive: None,
            archive_source: None,
            revision: 0,
            reload_required: false,
            #[cfg(test)]
            fail_next_commit: false,
            #[cfg(test)]
            fail_next_migration_commit: false,
        }
    }

    fn database_is_migrated(&self) -> bool {
        let Ok(database) =
            Connection::open_with_flags(&self.database_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        else {
            return false;
        };
        let rows = (|| -> Result<Vec<(String, String)>, rusqlite::Error> {
            let mut statement = database.prepare(
                "SELECT key, value
                 FROM metadata
                 WHERE key IN ('schema-version', 'legacy-migrated')",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.collect()
        })();
        let Ok(rows) = rows else {
            return false;
        };
        let mut version = None;
        let mut migrated = None;
        for (key, value) in rows {
            if key == "schema-version" {
                version = Some(value);
            } else if key == "legacy-migrated" {
                migrated = Some(value);
            }
        }
        version.as_deref().map(js_number) == Some(SESSION_ARCHIVE_DATABASE_VERSION as f64)
            && migrated.as_deref() == Some("1")
    }

    fn migrate_legacy_archive(&mut self) -> Result<(), String> {
        let Some(database) = self.database.take() else {
            return Err(String::from("session archive database is not open"));
        };
        let result = self.migrate_legacy_archive_with_connection(&database);
        self.database = Some(database);
        result
    }

    fn migrate_legacy_archive_with_connection(
        &mut self,
        database: &Connection,
    ) -> Result<(), String> {
        if metadata_value(database, "legacy-migrated")?.as_deref() == Some("1") {
            return Ok(());
        }
        database
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(|error| error.to_string())?;
        let migration = (|| -> Result<bool, String> {
            if metadata_value(database, "legacy-migrated")?.as_deref() == Some("1") {
                database
                    .execute_batch("COMMIT")
                    .map_err(|error| error.to_string())?;
                return Ok(false);
            }
            let legacy = if archive_file_exists(&self.legacy_path, false)? {
                let content = std::fs::read_to_string(&self.legacy_path)
                    .map_err(|error| error.to_string())?;
                let value =
                    serde_json::from_str::<Value>(&content).map_err(|error| error.to_string())?;
                normalize_session_usage_archive(&value)?
            } else {
                empty_archive()
            };
            let keys = legacy
                .get("sessions")
                .and_then(Value::as_object)
                .map(|sessions| sessions.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            {
                let mut upsert = database
                    .prepare(
                        "INSERT INTO sessions (session_key, entry_json, revision)
                         VALUES (?1, ?2, 1)
                         ON CONFLICT(session_key) DO UPDATE SET
                           entry_json = excluded.entry_json,
                           revision = 1",
                    )
                    .map_err(|error| error.to_string())?;
                for key in &keys {
                    let entry = legacy
                        .get("sessions")
                        .and_then(|sessions| sessions.get(key))
                        .cloned()
                        .unwrap_or(Value::Null);
                    let body = serde_json::to_string(&entry).map_err(|error| error.to_string())?;
                    upsert
                        .execute(params![key, body])
                        .map_err(|error| error.to_string())?;
                }
            }
            let revision = if keys.is_empty() { 0 } else { 1 };
            set_metadata_value(database, "revision", revision)?;
            set_metadata_value(database, "legacy-migrated", 1)?;
            let count = database
                .query_row("SELECT COUNT(*) AS count FROM sessions", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(|error| error.to_string())?;
            if count != keys.len() as i64 {
                return Err(format!(
                    "session archive migration count mismatch ({count}/{})",
                    keys.len()
                ));
            }
            #[cfg(test)]
            if self.fail_next_migration_commit {
                self.fail_next_migration_commit = false;
                return Err(String::from("injected migration commit failure"));
            }
            database
                .execute_batch("COMMIT")
                .map_err(|error| error.to_string())?;
            self.archive = Some(legacy);
            self.archive_source = Some(ArchiveSource::Database);
            self.revision = revision;
            Ok(true)
        })();
        let cleanup_legacy = match migration {
            Ok(cleanup) => cleanup,
            Err(error) => {
                let _ = database.execute_batch("ROLLBACK");
                self.archive = None;
                self.archive_source = None;
                return Err(error);
            }
        };
        if cleanup_legacy
            && archive_file_exists(&self.legacy_path, false)?
            && let Err(error) = remove_if_present(&self.legacy_path)
            && let Some(on_error) = self.on_error.as_mut()
        {
            on_error(&error, "legacy-cleanup");
        }
        Ok(())
    }

    fn ensure_database(&mut self) -> Result<(), String> {
        if self.database.is_some() {
            return Ok(());
        }
        if let Some(parent) = self.database_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let database = Connection::open(&self.database_path).map_err(|error| error.to_string())?;
        let initialization = (|| -> Result<(), String> {
            database
                .execute_batch("PRAGMA journal_mode = WAL")
                .map_err(|error| error.to_string())?;
            database
                .execute_batch("PRAGMA synchronous = FULL")
                .map_err(|error| error.to_string())?;
            database
                .execute_batch("PRAGMA busy_timeout = 5000")
                .map_err(|error| error.to_string())?;
            database
                .execute_batch(
                    "CREATE TABLE IF NOT EXISTS metadata (
                       key TEXT PRIMARY KEY,
                       value TEXT NOT NULL
                     );
                     CREATE TABLE IF NOT EXISTS sessions (
                       session_key TEXT PRIMARY KEY,
                       entry_json TEXT NOT NULL,
                       revision INTEGER NOT NULL
                     );
                     CREATE INDEX IF NOT EXISTS sessions_revision_idx
                       ON sessions(revision, session_key);",
                )
                .map_err(|error| error.to_string())?;
            let stored_version = metadata_value(&database, "schema-version")?;
            if let Some(version) = stored_version.as_deref()
                && js_number(version) != SESSION_ARCHIVE_DATABASE_VERSION as f64
            {
                return Err(format!(
                    "unsupported session archive database version: {version}"
                ));
            }
            if stored_version.is_none() {
                set_metadata_value(
                    &database,
                    "schema-version",
                    SESSION_ARCHIVE_DATABASE_VERSION,
                )?;
            }
            Ok(())
        })();
        if let Err(error) = initialization {
            let _ = database.close();
            return Err(error);
        }
        self.database = Some(database);
        if let Err(error) = self.migrate_legacy_archive() {
            if let Some(database) = self.database.take() {
                let _ = database.close();
            }
            return Err(error);
        }
        let Some(database) = self.database.take() else {
            return Err(String::from("session archive database is not open"));
        };
        let normal = database.execute_batch("PRAGMA synchronous = NORMAL");
        match normal {
            Ok(()) => {
                self.database = Some(database);
                Ok(())
            }
            Err(error) => {
                let _ = database.close();
                Err(error.to_string())
            }
        }
    }

    fn load_rows(&mut self) -> Result<(), String> {
        self.ensure_database()?;
        if self.archive_source == Some(ArchiveSource::Database) && !self.reload_required {
            return Ok(());
        }
        let Some(database) = self.database.take() else {
            return Err(String::from("session archive database is not open"));
        };
        let loaded = (|| -> Result<(i64, Option<String>, Option<String>, Value), String> {
            let loaded_revision = metadata_value(&database, "revision")?
                .as_deref()
                .map(js_number)
                .unwrap_or(0.0) as i64;
            let pruned_day = metadata_value(&database, "pruned-day")?;
            let pruned_month = metadata_value(&database, "pruned-month")?;
            let mut loaded_archive = empty_archive();
            let mut statement = database
                .prepare("SELECT session_key, entry_json FROM sessions")
                .map_err(|error| error.to_string())?;
            let mut rows = statement.query([]).map_err(|error| error.to_string())?;
            while let Some(row) = rows.next().map_err(|error| error.to_string())? {
                let session_key = row.get::<_, String>(0).map_err(|error| error.to_string())?;
                let entry_json = row.get::<_, String>(1).map_err(|error| error.to_string())?;
                if let Some(entry) = parse_archive_row(&session_key, &entry_json)
                    && let Some(Value::Object(sessions)) = loaded_archive.get_mut("sessions")
                {
                    sessions.insert(session_key, entry);
                }
            }
            Ok((loaded_revision, pruned_day, pruned_month, loaded_archive))
        })();
        self.database = Some(database);
        let (loaded_revision, pruned_day, pruned_month, mut loaded_archive) = loaded?;
        if let Some(pruned_day) = pruned_day
            && let Value::Object(object) = &mut loaded_archive
        {
            object.insert(String::from("prunedDay"), Value::String(pruned_day));
        }
        if let Some(pruned_month) = pruned_month
            && let Value::Object(object) = &mut loaded_archive
        {
            object.insert(String::from("prunedMonth"), Value::String(pruned_month));
        }
        self.archive = Some(loaded_archive);
        self.revision = loaded_revision;
        self.archive_source = Some(ArchiveSource::Database);
        self.reload_required = false;
        Ok(())
    }

    fn mutate_archive<F>(&mut self, mutate: F) -> Result<Vec<String>, MutationError>
    where
        F: FnOnce(&mut Value) -> Result<Vec<String>, String>,
    {
        let Some(database) = self.database.take() else {
            return Err(MutationError::new(String::from(
                "session archive database is not open",
            )));
        };
        if let Err(error) = database.execute_batch("BEGIN IMMEDIATE") {
            self.database = Some(database);
            return Err(MutationError::new(error.to_string()));
        }
        let result = self.mutate_archive_transaction(&database, mutate);
        self.database = Some(database);
        result
    }

    fn mutate_archive_transaction<F>(
        &mut self,
        database: &Connection,
        mutate: F,
    ) -> Result<Vec<String>, MutationError>
    where
        F: FnOnce(&mut Value) -> Result<Vec<String>, String>,
    {
        let body = (|| -> Result<(Vec<String>, i64), String> {
            let stored_revision = metadata_value(database, "revision")?
                .as_deref()
                .map(js_number)
                .unwrap_or(0.0) as i64;
            if stored_revision > self.revision {
                let archive = self
                    .archive
                    .as_mut()
                    .ok_or_else(|| String::from("session archive is not loaded"))?;
                load_revised_rows(database, archive, self.revision)?;
            }
            let stored_pruned_day = metadata_value(database, "pruned-day")?;
            let stored_pruned_month = metadata_value(database, "pruned-month")?;
            let archive = self
                .archive
                .as_mut()
                .ok_or_else(|| String::from("session archive is not loaded"))?;
            if let Some(stored) = stored_pruned_day.as_deref() {
                let current = archive.get("prunedDay").and_then(Value::as_str);
                if current.is_none_or(|current| current < stored)
                    && let Value::Object(object) = archive
                {
                    object.insert(String::from("prunedDay"), Value::String(stored.to_string()));
                }
            }
            if let Some(stored) = stored_pruned_month.as_deref() {
                let current = archive.get("prunedMonth").and_then(Value::as_str);
                if current.is_none_or(|current| current < stored)
                    && let Value::Object(object) = archive
                {
                    object.insert(
                        String::from("prunedMonth"),
                        Value::String(stored.to_string()),
                    );
                }
            }
            let changed_keys = mutate(archive)?;
            let keys = dedupe_keys(changed_keys)
                .into_iter()
                .filter(|key| {
                    archive
                        .get("sessions")
                        .and_then(|sessions| sessions.get(key))
                        .is_some()
                })
                .collect::<Vec<_>>();
            let mut next_revision = stored_revision;
            if !keys.is_empty() {
                next_revision = stored_revision + 1;
                upsert_entries(database, archive, &keys, next_revision)?;
                set_metadata_value(database, "revision", next_revision)?;
            }
            if let Some(pruned_day) = archive.get("prunedDay").and_then(Value::as_str)
                && stored_pruned_day.as_deref() != Some(pruned_day)
            {
                set_metadata_value(database, "pruned-day", pruned_day)?;
            }
            if let Some(pruned_month) = archive.get("prunedMonth").and_then(Value::as_str)
                && stored_pruned_month.as_deref() != Some(pruned_month)
            {
                set_metadata_value(database, "pruned-month", pruned_month)?;
            }
            Ok((keys, next_revision))
        })();

        match body {
            Ok((keys, next_revision)) => {
                #[cfg(test)]
                if self.fail_next_commit {
                    self.fail_next_commit = false;
                    let _ = database.execute_batch("ROLLBACK");
                    self.reload_required = true;
                    return Err(MutationError::with_keys(
                        String::from("injected commit failure"),
                        keys,
                    ));
                }
                match database.execute_batch("COMMIT") {
                    Ok(()) => {
                        self.revision = next_revision;
                        Ok(keys)
                    }
                    Err(error) => {
                        let _ = database.execute_batch("ROLLBACK");
                        self.reload_required = true;
                        Err(MutationError::with_keys(error.to_string(), keys))
                    }
                }
            }
            Err(error) => {
                let _ = database.execute_batch("ROLLBACK");
                self.reload_required = true;
                Err(MutationError::new(error))
            }
        }
    }

    pub fn read(&mut self, now_ms: i64) -> Result<Value, String> {
        self.load_rows()?;
        let result = self.mutate_archive(|archive| {
            let mut options = SessionArchiveUpdateOptions::default();
            update_session_usage_archive(archive, None, now_ms, &mut options)
        });
        match result {
            Ok(_) => Ok(self.archive.clone().unwrap_or_else(empty_archive)),
            Err(error) => Err(error.message),
        }
    }

    pub fn refresh(&mut self) -> Result<Value, String> {
        if self.database.is_none() && (!self.database_path.exists() || !self.database_is_migrated())
        {
            let snapshot =
                read_session_usage_archive_snapshot(&self.database_path, &self.legacy_path, false)?;
            if !self.database_path.exists() || !self.database_is_migrated() {
                self.archive = Some(snapshot.clone());
                self.archive_source = Some(ArchiveSource::Legacy);
                return Ok(snapshot);
            }
        }
        self.ensure_database()?;
        self.load_rows()?;
        let Some(database) = self.database.take() else {
            return Err(String::from("session archive database is not open"));
        };
        let stored_revision = metadata_value(&database, "revision");
        let catchup = match stored_revision {
            Ok(value) => {
                let stored = value.as_deref().map(js_number).unwrap_or(0.0) as i64;
                if stored > self.revision {
                    let archive = self
                        .archive
                        .as_mut()
                        .ok_or_else(|| String::from("session archive is not loaded"));
                    match archive {
                        Ok(archive) => load_revised_rows(&database, archive, self.revision)
                            .map(|()| Some(stored)),
                        Err(error) => Err(error),
                    }
                } else {
                    Ok(None)
                }
            }
            Err(error) => Err(error),
        };
        self.database = Some(database);
        if let Some(stored) = catchup? {
            self.revision = stored;
        }
        Ok(self.archive.clone().unwrap_or_else(empty_archive))
    }

    pub fn snapshot(&mut self) -> Result<Value, String> {
        if self.database.is_some() {
            return self.refresh();
        }
        read_session_usage_archive_snapshot(&self.database_path, &self.legacy_path, false)
    }

    pub fn capture(
        &mut self,
        device_record: &Value,
        captured_at_ms: i64,
    ) -> SessionArchiveCaptureResult {
        if let Err(error) = self.load_rows() {
            return SessionArchiveCaptureResult {
                archive: self.archive.clone().unwrap_or_else(empty_archive),
                changed_keys: Vec::new(),
                error: Some(error),
            };
        }
        let home_dir = self.home_dir.clone();
        let had_cursor_events = self.cursor_usage_events.is_some();
        let mut reader = self.cursor_usage_events.take();
        let mut closure_keys = Vec::new();
        let result = {
            let mut cursor_bridge = || match reader.as_mut() {
                Some(reader) => reader(),
                None => None,
            };
            let mut update_options = SessionArchiveUpdateOptions {
                canonical_summary: true,
                home_dir: Some(home_dir.as_str()),
                cursor_usage_events: if had_cursor_events {
                    Some(&mut cursor_bridge)
                } else {
                    None
                },
            };
            self.mutate_archive(|archive| {
                let pruned = update_session_usage_archive(
                    archive,
                    None,
                    captured_at_ms,
                    &mut update_options,
                )?;
                closure_keys = union_keys(&closure_keys, &pruned);
                let changed = update_session_usage_archive(
                    archive,
                    Some(device_record),
                    captured_at_ms,
                    &mut update_options,
                )?;
                closure_keys = union_keys(&closure_keys, &changed);
                Ok(union_keys(&pruned, &changed))
            })
        };
        self.cursor_usage_events = reader;
        let archive = self.archive.clone().unwrap_or_else(empty_archive);
        match result {
            Ok(keys) => SessionArchiveCaptureResult {
                archive,
                changed_keys: union_keys(&closure_keys, &keys),
                error: None,
            },
            Err(error) => SessionArchiveCaptureResult {
                archive,
                changed_keys: union_keys(&closure_keys, &error.changed_keys),
                error: Some(error.message),
            },
        }
    }

    pub fn close(&mut self) -> Result<(), String> {
        let Some(database) = self.database.take() else {
            return Ok(());
        };
        match database.close() {
            Ok(()) => Ok(()),
            Err((database, error)) => {
                self.database = Some(database);
                Err(error.to_string())
            }
        }
    }

    pub fn release(&mut self) -> Result<(), String> {
        let close_result = self.close();
        self.archive = None;
        self.archive_source = None;
        self.revision = 0;
        self.reload_required = false;
        close_result
    }

    pub fn clear(&mut self) -> Result<bool, String> {
        self.close()?;
        self.archive = Some(empty_archive());
        self.archive_source = None;
        self.revision = 0;
        self.reload_required = false;
        let mut removed = false;
        let mut wal = self.database_path.clone().into_os_string();
        wal.push("-wal");
        let mut shm = self.database_path.clone().into_os_string();
        shm.push("-shm");
        for path in [
            self.database_path.clone(),
            PathBuf::from(wal),
            PathBuf::from(shm),
            self.legacy_path.clone(),
        ] {
            removed = remove_if_present(&path)? || removed;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_root(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "tm-session-archive-store-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn summary(total_tokens: i64, session_id: &str, periods: &[&str]) -> Value {
        let session = json!({
            "client": "codex",
            "sessionId": session_id,
            "totalTokens": total_tokens,
            "costUsd": total_tokens as f64 / 100.0,
            "models": {"gpt-5": total_tokens},
            "modelCosts": {"gpt-5": total_tokens as f64 / 100.0}
        });
        let mut out = Map::new();
        for period in periods {
            out.insert(
                (*period).to_string(),
                json!({"sessions": {format!("codex:{session_id}"): session.clone()}}),
            );
        }
        Value::Object(out)
    }

    fn fixed_ms(text: &str) -> i64 {
        jssemantics::parse_iso_ms(text).unwrap()
    }

    fn local_ms(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> i64 {
        jiff::civil::date(year, month, day)
            .at(hour, minute, 0, 0)
            .to_zoned(jiff::tz::TimeZone::system())
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    fn metadata(root: &Path, key: &str) -> Option<String> {
        let database = Connection::open_with_flags(
            session_usage_archive_database_path(root),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()?;
        database
            .prepare("SELECT value FROM metadata WHERE key = ?1")
            .ok()?
            .query_row(params![key], |row| row.get::<_, String>(0))
            .optional()
            .ok()?
    }

    fn write_legacy(root: &Path, archive: &Value) {
        std::fs::write(
            session_usage_archive_path(root),
            format!("{}\n", serde_json::to_string_pretty(archive).unwrap()),
        )
        .unwrap();
    }

    #[test]
    fn migrates_legacy_once_and_preserves_schema_and_round_trip() {
        let root = temp_root("migration");
        let seeded = crate::sessionarchive::capture_session_usage_archive(
            &json!({}),
            Some(&summary(100, "one", &["today", "month", "allTime"])),
            fixed_ms("2026-09-15T08:00:00.000Z"),
            &mut SessionArchiveUpdateOptions::default(),
        )
        .unwrap();
        write_legacy(&root, &seeded);
        let database_path = session_usage_archive_database_path(&root);
        let legacy_path = session_usage_archive_path(&root);
        let mut store =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let loaded = store.read(fixed_ms("2026-09-15T08:01:00.000Z")).unwrap();
        assert_eq!(
            loaded.pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(100))
        );
        assert!(!legacy_path.exists());
        assert!(database_path.exists());

        let database =
            Connection::open_with_flags(&database_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let count: i64 = database
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        for (table, expected) in [
            (
                "metadata",
                vec![
                    (String::from("key"), String::from("TEXT"), 1),
                    (String::from("value"), String::from("TEXT"), 0),
                ],
            ),
            (
                "sessions",
                vec![
                    (String::from("session_key"), String::from("TEXT"), 1),
                    (String::from("entry_json"), String::from("TEXT"), 0),
                    (String::from("revision"), String::from("INTEGER"), 0),
                ],
            ),
        ] {
            let mut statement = database
                .prepare(&format!("PRAGMA table_info('{table}')"))
                .unwrap();
            let columns = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(5)?,
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(columns, expected);
        }
        assert_eq!(metadata(&root, "schema-version").as_deref(), Some("1"));
        let mut index_statement = database
            .prepare("PRAGMA index_info('sessions_revision_idx')")
            .unwrap();
        let columns = index_statement
            .query_map([], |row| row.get::<_, String>(2))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(columns, ["revision", "session_key"]);
        assert_eq!(metadata(&root, "revision").as_deref(), Some("1"));
        assert_eq!(metadata(&root, "legacy-migrated").as_deref(), Some("1"));
        drop(index_statement);
        database.close().unwrap();

        let snapshot =
            read_session_usage_archive_snapshot(&database_path, &legacy_path, true).unwrap();
        assert_eq!(
            crate::sessionarchive::normalize_session_usage_archive(&snapshot).unwrap(),
            crate::sessionarchive::normalize_session_usage_archive(&loaded).unwrap()
        );

        write_legacy(
            &root,
            &json!({"version":1,"sessions":{"stale":{"client":"codex","sessionId":"stale"}}}),
        );
        let mut reopened =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let reread = reopened.read(fixed_ms("2026-09-15T08:02:00.000Z")).unwrap();
        assert!(!reread.pointer("/sessions/stale").is_some());
        let snapshot =
            read_session_usage_archive_snapshot(&database_path, &legacy_path, true).unwrap();
        assert!(!snapshot.pointer("/sessions/stale").is_some());
        assert_eq!(
            snapshot.pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(100))
        );
        assert!(
            legacy_path.exists(),
            "an already migrated database never reprocesses legacy JSON"
        );
        store.close().unwrap();
        reopened.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn malformed_legacy_is_not_marked_or_removed_and_capture_reports_error() {
        let root = temp_root("malformed");
        let legacy_path = session_usage_archive_path(&root);
        std::fs::write(&legacy_path, "{\"version\":1,\"sessions\":").unwrap();
        let mut store =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        assert!(store.read(fixed_ms("2026-09-15T08:00:00.000Z")).is_err());
        assert!(legacy_path.exists());
        assert_eq!(metadata(&root, "legacy-migrated"), None);
        let result = store.capture(
            &summary(100, "one", &["allTime"]),
            fixed_ms("2026-09-15T08:00:00.000Z"),
        );
        assert!(result.error.is_some());
        assert!(result.changed_keys.is_empty());
        assert_eq!(
            result
                .archive
                .get("sessions")
                .and_then(Value::as_object)
                .unwrap()
                .len(),
            0
        );
        assert!(legacy_path.exists());
        store.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn revisions_advance_only_for_materialized_session_rows() {
        let root = temp_root("revision");
        let database_path = session_usage_archive_database_path(&root);
        let legacy_path = session_usage_archive_path(&root);
        let mut writer =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let at = fixed_ms("2026-09-15T08:00:00.000Z");
        writer.read(at).unwrap();
        assert_eq!(metadata(&root, "revision").as_deref(), Some("0"));
        let first = writer.capture(&summary(100, "one", &["today", "month", "allTime"]), at);
        assert_eq!(first.error, None);
        assert_eq!(first.changed_keys, ["codex:one"]);
        assert_eq!(metadata(&root, "revision").as_deref(), Some("1"));

        let unchanged = writer.capture(&summary(100, "one", &["today", "month", "allTime"]), at);
        assert_eq!(unchanged.error, None);
        assert!(unchanged.changed_keys.is_empty());
        assert_eq!(metadata(&root, "revision").as_deref(), Some("1"));

        let changed = writer.capture(
            &summary(125, "one", &["allTime"]),
            fixed_ms("2026-09-15T08:01:00.000Z"),
        );
        assert_eq!(changed.changed_keys, ["codex:one"]);
        assert_eq!(metadata(&root, "revision").as_deref(), Some("2"));
        writer.close().unwrap();

        let snapshot =
            read_session_usage_archive_snapshot(&database_path, &legacy_path, true).unwrap();
        assert_eq!(
            snapshot.pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(125))
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn separate_writers_rebase_and_allocate_global_revisions() {
        let root = temp_root("writers");
        let at = fixed_ms("2026-09-15T08:00:00.000Z");
        let mut first =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let mut second =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        first.capture(&summary(100, "one", &["today", "month", "allTime"]), at);
        second.read(fixed_ms("2026-09-15T08:00:30.000Z")).unwrap();
        first.capture(
            &summary(125, "one", &["allTime"]),
            fixed_ms("2026-09-15T08:01:00.000Z"),
        );
        second.capture(
            &summary(50, "two", &["today"]),
            fixed_ms("2026-09-15T08:01:30.000Z"),
        );
        assert_eq!(metadata(&root, "revision").as_deref(), Some("3"));
        assert_eq!(
            second
                .refresh()
                .unwrap()
                .pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(125))
        );
        assert_eq!(
            first
                .refresh()
                .unwrap()
                .pointer("/sessions/codex:two/periods/today/totalTokens"),
            Some(&Value::from(50))
        );
        first.close().unwrap();
        second.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn read_only_snapshot_is_side_effect_free_for_absent_and_unmigrated_databases() {
        let root = temp_root("snapshot");
        let database_path = session_usage_archive_database_path(&root);
        let legacy_path = session_usage_archive_path(&root);
        let snapshot =
            read_session_usage_archive_snapshot(&database_path, &legacy_path, true).unwrap();
        assert_eq!(
            snapshot
                .get("sessions")
                .and_then(Value::as_object)
                .unwrap()
                .len(),
            0
        );
        assert!(!database_path.exists());

        std::fs::write(&legacy_path, "{\"version\":1,\"sessions\":{}}").unwrap();
        let snapshot =
            read_session_usage_archive_snapshot(&database_path, &legacy_path, true).unwrap();
        assert_eq!(
            snapshot
                .get("sessions")
                .and_then(Value::as_object)
                .unwrap()
                .len(),
            0
        );
        assert!(!database_path.exists());
        assert!(legacy_path.exists());

        Connection::open(&database_path).unwrap().close().unwrap();
        std::fs::remove_file(&legacy_path).unwrap();
        assert!(read_session_usage_archive_snapshot(&database_path, &legacy_path, true).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn release_drops_identity_and_fallback_reloads_writes_and_prune_frontiers() {
        let root = temp_root("release");
        let before = local_ms(2026, 9, 30, 23, 59);
        let after = local_ms(2026, 10, 1, 0, 1);
        let mut main =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let mut worker =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let prime = main
            .capture(&summary(100, "one", &["today", "month", "allTime"]), before)
            .archive;
        main.close().unwrap();
        assert_eq!(
            main.refresh().unwrap(),
            prime,
            "close alone retains the complete archive"
        );
        main.release().unwrap();
        main.release().unwrap();
        assert!(session_usage_archive_database_path(&root).exists());
        assert_eq!(
            worker
                .capture(&summary(200, "one", &["today", "month", "allTime"]), after)
                .error,
            None
        );
        assert_eq!(
            worker
                .capture(&summary(300, "two", &["today", "month", "allTime"]), after)
                .error,
            None
        );
        worker.close().unwrap();

        let fallback = main.read(after).unwrap();
        assert_ne!(fallback, prime);
        assert_eq!(
            fallback.pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(200))
        );
        assert_eq!(
            fallback.pointer("/sessions/codex:two/periods/allTime/totalTokens"),
            Some(&Value::from(300))
        );
        assert_eq!(
            fallback.get("prunedDay").and_then(Value::as_str),
            Some("2026-10-01")
        );
        assert_eq!(
            fallback.get("prunedMonth").and_then(Value::as_str),
            Some("2026-10")
        );
        assert_eq!(
            main.capture(
                &summary(400, "three", &["today", "month", "allTime"]),
                after
            )
            .error,
            None
        );
        main.release().unwrap();
        let persisted = read_session_usage_archive_snapshot(
            &session_usage_archive_database_path(&root),
            &session_usage_archive_path(&root),
            false,
        )
        .unwrap();
        assert_eq!(
            persisted.pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(200))
        );
        assert_eq!(
            persisted.pointer("/sessions/codex:three/periods/allTime/totalTokens"),
            Some(&Value::from(400))
        );
        worker.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn release_of_read_only_legacy_snapshot_neither_migrates_nor_deletes_it() {
        let root = temp_root("release-legacy");
        let seeded = crate::sessionarchive::capture_session_usage_archive(
            &json!({}),
            Some(&summary(100, "one", &["today", "month", "allTime"])),
            fixed_ms("2026-09-15T08:00:00.000Z"),
            &mut SessionArchiveUpdateOptions::default(),
        )
        .unwrap();
        write_legacy(&root, &seeded);
        let legacy_path = session_usage_archive_path(&root);
        let bytes = std::fs::read(&legacy_path).unwrap();
        let mut store =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let prime = store.refresh().unwrap();
        store.release().unwrap();
        assert_eq!(std::fs::read(&legacy_path).unwrap(), bytes);
        assert!(!session_usage_archive_database_path(&root).exists());
        let reloaded = store.refresh().unwrap();
        assert_eq!(reloaded, prime);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn prunes_expired_day_and_month_payloads_while_retaining_all_time() {
        let root = temp_root("prune");
        let mut store =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        assert_eq!(
            store
                .capture(
                    &summary(100, "one", &["today", "month", "allTime"]),
                    local_ms(2026, 8, 31, 23, 59),
                )
                .error,
            None
        );
        let next_month = store.read(local_ms(2026, 9, 1, 0, 1)).unwrap();
        let periods = next_month
            .get("sessions")
            .and_then(|sessions| sessions.get("codex:one"))
            .and_then(|entry| entry.get("periods"))
            .and_then(Value::as_object)
            .unwrap();
        assert!(!periods.contains_key("today"));
        assert!(!periods.contains_key("month"));
        assert_eq!(periods["allTime"]["totalTokens"], Value::from(100));
        store.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn persisted_prune_frontiers_stop_stale_writers_restoring_expired_periods() {
        let root = temp_root("prune-frontier");
        let old_date = local_ms(2026, 9, 30, 8, 0);
        let new_date = local_ms(2026, 10, 1, 8, 0);
        let mut current =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let mut stale =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        assert_eq!(
            current
                .capture(
                    &summary(100, "one", &["today", "month", "allTime"]),
                    old_date
                )
                .error,
            None
        );
        stale.read(local_ms(2026, 9, 30, 8, 1)).unwrap();
        let pruned = current.read(new_date).unwrap();
        let periods = pruned["sessions"]["codex:one"]["periods"]
            .as_object()
            .unwrap();
        assert!(!periods.contains_key("today"));
        assert!(!periods.contains_key("month"));

        assert_eq!(
            stale
                .capture(
                    &summary(125, "one", &["today", "month", "allTime"]),
                    local_ms(2026, 9, 30, 9, 0),
                )
                .error,
            None
        );
        let retained = current.refresh().unwrap();
        let periods = retained["sessions"]["codex:one"]["periods"]
            .as_object()
            .unwrap();
        assert!(!periods.contains_key("today"));
        assert!(!periods.contains_key("month"));
        assert_eq!(periods["allTime"]["totalTokens"], Value::from(125));
        current.close().unwrap();
        stale.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn incremental_replay_treats_fully_pruned_rows_as_tombstones() {
        let root = temp_root("prune-tombstone");
        let old_date = local_ms(2026, 9, 15, 8, 0);
        let new_date = local_ms(2026, 10, 20, 8, 0);
        let mut current =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let mut refreshed =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let mut rebased =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        assert_eq!(
            current
                .capture(&summary(100, "one", &["today"]), old_date)
                .error,
            None
        );
        refreshed.read(local_ms(2026, 9, 15, 8, 1)).unwrap();
        rebased.read(local_ms(2026, 9, 15, 8, 2)).unwrap();

        current.read(new_date).unwrap();
        let refreshed_archive = refreshed.refresh().unwrap();
        assert!(
            refreshed_archive["sessions"]
                .as_object()
                .unwrap()
                .get("codex:one")
                .is_none()
        );

        assert_eq!(
            rebased
                .capture(
                    &summary(125, "one", &["allTime"]),
                    local_ms(2026, 10, 20, 8, 1),
                )
                .error,
            None
        );
        let retained = current.refresh().unwrap();
        let periods = retained["sessions"]["codex:one"]["periods"]
            .as_object()
            .unwrap();
        assert!(!periods.contains_key("today"));
        assert_eq!(periods["allTime"]["totalTokens"], Value::from(125));
        current.close().unwrap();
        refreshed.close().unwrap();
        rebased.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn commit_failure_forces_the_next_capture_to_reload_before_rebasing() {
        let root = temp_root("commit-failure");
        let at = fixed_ms("2026-09-15T08:00:00.000Z");
        let mut writer =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        assert_eq!(
            writer.capture(&summary(100, "one", &["allTime"]), at).error,
            None
        );
        writer.fail_next_commit = true;
        let failed = writer.capture(
            &summary(125, "one", &["allTime"]),
            fixed_ms("2026-09-15T08:01:00.000Z"),
        );
        assert_eq!(failed.error.as_deref(), Some("injected commit failure"));
        assert!(writer.reload_required);
        assert_eq!(metadata(&root, "revision").as_deref(), Some("1"));

        let recovered = writer.capture(
            &summary(150, "one", &["allTime"]),
            fixed_ms("2026-09-15T08:02:00.000Z"),
        );
        assert_eq!(recovered.error, None);
        assert!(!writer.reload_required);
        assert_eq!(
            recovered
                .archive
                .pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(150))
        );
        writer.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn next_capture_rebases_on_sqlite_after_failed_mutation_and_other_writer_update() {
        let root = temp_root("failed-rebase");
        let seed_time = fixed_ms("2026-09-15T08:00:00.000Z");
        let mut seed =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        assert_eq!(
            seed.capture(
                &summary(100, "one", &["today", "month", "allTime"]),
                seed_time
            )
            .error,
            None
        );
        seed.close().unwrap();
        let mut first =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        let mut second =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        first.read(fixed_ms("2026-09-15T08:00:10.000Z")).unwrap();
        second.read(fixed_ms("2026-09-15T08:00:10.000Z")).unwrap();

        first.fail_next_commit = true;
        let failed = first.capture(
            &summary(125, "one", &["allTime"]),
            fixed_ms("2026-09-15T08:01:00.000Z"),
        );
        assert_eq!(failed.error.as_deref(), Some("injected commit failure"));
        assert_eq!(failed.changed_keys, ["codex:one"]);
        assert_eq!(
            second
                .capture(
                    &summary(150, "one", &["today"]),
                    fixed_ms("2026-09-15T08:02:00.000Z"),
                )
                .error,
            None
        );

        let recovered = first.capture(&json!({}), fixed_ms("2026-09-15T08:03:00.000Z"));
        assert_eq!(recovered.error, None);
        assert_eq!(
            recovered
                .archive
                .pointer("/sessions/codex:one/periods/today/totalTokens"),
            Some(&Value::from(150))
        );
        assert_eq!(
            recovered
                .archive
                .pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(100))
        );
        first.close().unwrap();
        second.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clear_remains_available_after_a_failed_archive_mutation() {
        let root = temp_root("clear-after-failure");
        let mut store =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        assert_eq!(
            store
                .capture(
                    &summary(100, "one", &["today", "month", "allTime"]),
                    fixed_ms("2026-09-15T08:00:00.000Z"),
                )
                .error,
            None
        );
        store.fail_next_commit = true;
        let failed = store.capture(
            &summary(125, "one", &["today", "month", "allTime"]),
            fixed_ms("2026-09-15T08:01:00.000Z"),
        );
        assert_eq!(failed.error.as_deref(), Some("injected commit failure"));
        assert_eq!(failed.changed_keys, ["codex:one"]);
        assert!(store.clear().unwrap());
        assert!(!session_usage_archive_database_path(&root).exists());
        assert!(!session_usage_archive_path(&root).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn migration_commit_failure_rolls_back_and_can_be_retried() {
        let root = temp_root("migration-failure");
        let seeded = crate::sessionarchive::capture_session_usage_archive(
            &json!({}),
            Some(&summary(100, "one", &["allTime"])),
            fixed_ms("2026-09-15T08:00:00.000Z"),
            &mut SessionArchiveUpdateOptions::default(),
        )
        .unwrap();
        write_legacy(&root, &seeded);
        let legacy_path = session_usage_archive_path(&root);
        let mut store =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        store.fail_next_migration_commit = true;
        assert!(store.read(fixed_ms("2026-09-15T08:01:00.000Z")).is_err());
        assert!(legacy_path.exists());
        assert_eq!(metadata(&root, "legacy-migrated"), None);

        let migrated = store.read(fixed_ms("2026-09-15T08:02:00.000Z")).unwrap();
        assert_eq!(
            migrated.pointer("/sessions/codex:one/periods/allTime/totalTokens"),
            Some(&Value::from(100))
        );
        assert!(!legacy_path.exists());
        assert_eq!(metadata(&root, "legacy-migrated").as_deref(), Some("1"));
        store.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn strict_legacy_version_must_be_the_json_number_one() {
        let root = temp_root("strict-version");
        let database_path = session_usage_archive_database_path(&root);
        let legacy_path = session_usage_archive_path(&root);
        std::fs::write(&legacy_path, "{\"version\":\"1\",\"sessions\":{}}").unwrap();
        assert!(read_session_usage_archive_snapshot(&database_path, &legacy_path, true).is_err());
        std::fs::write(&legacy_path, "{\"version\":1,\"sessions\":{}}").unwrap();
        assert!(read_session_usage_archive_snapshot(&database_path, &legacy_path, true).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cursor_usage_event_reader_is_committed_and_not_requeried_after_reopen() {
        let root = temp_root("cursor-events");
        let event_ms = fixed_ms("2026-08-13T02:42:39.510Z");
        let captured_at = fixed_ms("2026-08-13T08:00:00.000Z");
        let legacy_id = "cursor-active-2026-08-13T02:42:39.510Z";
        let snapshot =
            crate::cursorusageevents::CursorUsageEventSnapshot::from_events_for_test(&[(
                event_ms, "real-id", 100,
            )]);
        let reads = std::sync::Arc::new(AtomicUsize::new(0));
        let reader_reads = std::sync::Arc::clone(&reads);
        let reader: CursorUsageEventsReader = Box::new(move || {
            reader_reads.fetch_add(1, Ordering::SeqCst);
            Some(snapshot.clone())
        });
        let cursor_row = json!({
            "client": "cursor",
            "sessionId": legacy_id,
            "totalTokens": 100,
            "costUsd": 1,
            "models": {"default": 100},
            "modelCosts": {"default": 1}
        });
        let device = json!({
            "today": {"sessions": {format!("cursor:{legacy_id}"): cursor_row.clone()}},
            "month": {"sessions": {format!("cursor:{legacy_id}"): cursor_row.clone()}},
            "allTime": {"sessions": {format!("cursor:{legacy_id}"): cursor_row}}
        });
        let mut store = SessionUsageArchiveStore::new(
            &root,
            SessionUsageArchiveStoreOptions {
                cursor_usage_events: Some(reader),
                ..SessionUsageArchiveStoreOptions::default()
            },
        );
        let captured = store.capture(&device, captured_at);
        assert_eq!(captured.error, None);
        assert_eq!(
            captured.archive["sessions"][format!("cursor:{legacy_id}")]["supersededBy"],
            json!("cursor:real-id")
        );
        store.close().unwrap();

        let persisted = read_session_usage_archive_snapshot(
            &session_usage_archive_database_path(&root),
            &session_usage_archive_path(&root),
            true,
        )
        .unwrap();
        assert_eq!(
            persisted["sessions"][format!("cursor:{legacy_id}")]["supersededBy"],
            json!("cursor:real-id")
        );
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        let snapshot =
            crate::cursorusageevents::CursorUsageEventSnapshot::from_events_for_test(&[(
                event_ms, "real-id", 100,
            )]);
        let reader_reads = std::sync::Arc::clone(&reads);
        let reopened_reader: CursorUsageEventsReader = Box::new(move || {
            reader_reads.fetch_add(1, Ordering::SeqCst);
            Some(snapshot.clone())
        });
        let mut reopened = SessionUsageArchiveStore::new(
            &root,
            SessionUsageArchiveStoreOptions {
                cursor_usage_events: Some(reopened_reader),
                ..SessionUsageArchiveStoreOptions::default()
            },
        );
        let recaptured = reopened.capture(&device, captured_at);
        assert_eq!(recaptured.error, None);
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "an already linked legacy Cursor row is never re-queried"
        );
        reopened.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn malformed_rows_stream_as_tombstones_on_revision_replay() {
        let root = temp_root("tombstones");
        let database_path = session_usage_archive_database_path(&root);
        let at = fixed_ms("2026-09-15T08:00:00.000Z");
        let mut writer =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        writer.capture(&summary(100, "one", &["allTime"]), at);
        writer.capture(&summary(200, "two", &["allTime"]), at);
        writer.close().unwrap();

        let mut reader =
            SessionUsageArchiveStore::new(&root, SessionUsageArchiveStoreOptions::default());
        reader.refresh().unwrap();
        let database = Connection::open(&database_path).unwrap();
        database
            .execute_batch(
                "BEGIN IMMEDIATE;
                 UPDATE sessions SET entry_json = '{', revision = 3 WHERE session_key = 'codex:one';
                 INSERT INTO sessions VALUES ('codex:bad', '{}', 3);
                 UPDATE metadata SET value = '3' WHERE key = 'revision';
                 COMMIT;",
            )
            .unwrap();
        database.close().unwrap();
        let revised = reader.refresh().unwrap();
        assert!(
            revised
                .get("sessions")
                .and_then(Value::as_object)
                .unwrap()
                .get("codex:one")
                .is_none()
        );
        assert!(
            revised
                .get("sessions")
                .and_then(Value::as_object)
                .unwrap()
                .get("codex:bad")
                .is_none()
        );
        assert_eq!(
            revised.pointer("/sessions/codex:two/periods/allTime/totalTokens"),
            Some(&Value::from(200))
        );
        reader.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}
