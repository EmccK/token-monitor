use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::credentialstore::CredentialStore;
use crate::random::uuid_v4;
use crate::titlenegotiator::{
    TitleDestination, TitleNegotiationHooks, TitleNegotiator, TitleSyncOptions,
    positive_safe_integer,
};

fn disabled() -> TitleSyncOptions {
    TitleSyncOptions::disabled()
}

fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object()?.get(key)
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(jssemantics::truthy)
}

fn initial_state() -> Value {
    serde_json::json!({"version":1,"active":Value::Null,"pending":[]})
}

fn state_with(state: &Value, active: Value, pending: Vec<Value>) -> Value {
    let mut object = state.as_object().cloned().unwrap_or_default();
    object.insert(String::from("active"), active);
    object.insert(String::from("pending"), Value::Array(pending));
    Value::Object(object)
}

fn pending_rows(state: &Value) -> Vec<Value> {
    get(state, "pending")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn active_row(state: &Value) -> Option<Value> {
    let active = get(state, "active")?;
    jssemantics::truthy(active).then(|| active.clone())
}

fn row_id(row: &Value) -> Option<&str> {
    row.get("id").and_then(Value::as_str)
}

fn valid_uuid_id(id: &str) -> bool {
    id.len() == 36
        && id
            .chars()
            .all(|ch| ch == '-' || ch.is_ascii_digit() || ('a'..='f').contains(&ch))
}

fn row_authorization(row: &Value) -> Option<&str> {
    row.get("headers")
        .and_then(|headers| headers.get("authorization"))
        .and_then(Value::as_str)
}

fn row_same(row: &Value, destination: &TitleDestination) -> bool {
    row.get("hubUrl").and_then(Value::as_str) == Some(destination.hub_url.as_str())
        && row.get("deviceId").and_then(Value::as_str) == Some(destination.device_id.as_str())
        && row_authorization(row) == destination.authorization.as_deref()
}

fn row_same_target(row: &Value, destination: &TitleDestination) -> bool {
    row.get("hubUrl").and_then(Value::as_str) == Some(destination.hub_url.as_str())
        && row.get("deviceId").and_then(Value::as_str) == Some(destination.device_id.as_str())
}

fn validate_row(row: &Value) -> Result<(), String> {
    let Some(id) = row_id(row) else {
        return Err(String::from("invalid_journal"));
    };
    if !valid_uuid_id(id) {
        return Err(String::from("invalid_journal"));
    }
    let hub_url = row
        .get("hubUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| String::from("invalid_journal"))?;
    let device_id = row
        .get("deviceId")
        .and_then(Value::as_str)
        .ok_or_else(|| String::from("invalid_journal"))?;
    let Some(headers) = row.get("headers") else {
        return Err(String::from("invalid_journal"));
    };
    if !headers.is_object() {
        return Err(String::from("invalid_journal"));
    }
    let auth_value = headers.get("authorization");
    if let Some(auth) = auth_value
        && auth.as_str().is_none_or(str::is_empty)
    {
        return Err(String::from("invalid_journal"));
    }
    let destination = TitleDestination::new(hub_url, device_id, auth_value.and_then(Value::as_str))
        .map_err(|_| String::from("invalid_journal"))?;
    if !row_same(row, &destination) {
        return Err(String::from("invalid_journal"));
    }
    Ok(())
}

fn validate_state(state: &Value) -> Result<(), String> {
    if get(state, "version").and_then(Value::as_f64) != Some(1.0) {
        return Err(String::from("invalid_journal"));
    }
    let Some(pending) = get(state, "pending").and_then(Value::as_array) else {
        return Err(String::from("invalid_journal"));
    };
    if pending.len() > 1000 {
        return Err(String::from("invalid_journal"));
    }
    let active = get(state, "active").filter(|row| jssemantics::truthy(row));
    if let Some(active) = active {
        validate_row(active)?;
    }
    for row in pending {
        validate_row(row)?;
    }
    let mut ids = HashSet::new();
    if let Some(active) = active
        && let Some(id) = row_id(active)
    {
        ids.insert(id.to_string());
    }
    for row in pending {
        if let Some(id) = row_id(row) {
            ids.insert(id.to_string());
        }
    }
    if ids.len() != pending.len() + usize::from(active.is_some()) {
        return Err(String::from("invalid_journal"));
    }
    Ok(())
}

fn row_for_destination(destination: &TitleDestination) -> Value {
    let mut headers = Map::new();
    if let Some(authorization) = &destination.authorization {
        headers.insert(
            String::from("authorization"),
            Value::String(authorization.clone()),
        );
    }
    let mut row = Map::new();
    row.insert(
        String::from("hubUrl"),
        Value::String(destination.hub_url.clone()),
    );
    row.insert(
        String::from("deviceId"),
        Value::String(destination.device_id.clone()),
    );
    row.insert(String::from("headers"), Value::Object(headers));
    row.insert(String::from("id"), Value::String(uuid_v4()));
    Value::Object(row)
}

fn save(operation: &mut Operation, state: Value) -> Result<(), String> {
    let document_object = operation
        .document
        .as_object_mut()
        .ok_or_else(|| String::from("invalid_journal"))?;
    if !document_object
        .get("credentials")
        .is_some_and(Value::is_object)
    {
        document_object.insert(String::from("credentials"), Value::Object(Map::new()));
    }
    let credentials = document_object
        .get_mut("credentials")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| String::from("invalid_journal"))?;
    let hub_needs_new = !truthy(credentials.get("hub"));
    if hub_needs_new {
        credentials.insert(String::from("hub"), Value::Object(Map::new()));
    }
    let hub = credentials
        .get_mut("hub")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| String::from("invalid_journal"))?;
    hub.insert(String::from("titleSync"), state.clone());
    operation.store.write_document(&operation.document)?;
    operation.state = state;
    Ok(())
}

fn queue_active(operation: &mut Operation) -> Result<(), String> {
    let Some(active) = active_row(&operation.state) else {
        return Ok(());
    };
    let mut pending = pending_rows(&operation.state);
    pending.push(active);
    let next = state_with(&operation.state, Value::Null, pending);
    save(operation, next)
}

struct Operation {
    store: CredentialStore,
    document: Value,
    state: Value,
    context: Option<TitleDestination>,
    admission: Option<Value>,
}

fn valid_policy(body: &str, enabled: bool) -> bool {
    let Ok(policy) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    policy.get("ok") == Some(&Value::Bool(true))
        && policy.get("enabled") == Some(&Value::Bool(enabled))
        && positive_safe_integer(policy.get("generation")).is_some()
}

struct AgentHooks<'a> {
    operation: &'a mut Operation,
}

impl TitleNegotiationHooks for AgentHooks<'_> {
    fn before_title_put(&mut self, enabled: bool) -> Result<(), String> {
        let Some(context) = self.operation.context.clone() else {
            return Err(String::from("invalid_destination"));
        };
        if enabled {
            let active_matches =
                active_row(&self.operation.state).is_some_and(|row| row_same(&row, &context));
            if !active_matches {
                if pending_rows(&self.operation.state).len() >= 1000 {
                    return Err(String::from("journal_full"));
                }
                let row = row_for_destination(&context);
                let mut pending = pending_rows(&self.operation.state);
                pending.push(row.clone());
                let next = state_with(
                    &self.operation.state,
                    active_row(&self.operation.state).unwrap_or(Value::Null),
                    pending,
                );
                save(self.operation, next)?;
                self.operation.admission = Some(row);
            }
        } else {
            queue_active(self.operation)?;
        }
        Ok(())
    }

    fn after_title_put(&mut self, enabled: bool, status: u16, body: &str) -> Result<(), String> {
        if enabled || !(200..300).contains(&status) || !valid_policy(body, false) {
            return Ok(());
        }
        let Some(context) = self.operation.context.clone() else {
            return Ok(());
        };
        let before = pending_rows(&self.operation.state);
        let pending: Vec<Value> = before
            .iter()
            .filter(|row| !row_same(row, &context))
            .cloned()
            .collect();
        if pending.len() != before.len() {
            let next = state_with(
                &self.operation.state,
                active_row(&self.operation.state).unwrap_or(Value::Null),
                pending,
            );
            save(self.operation, next)?;
        }
        Ok(())
    }
}

fn held_claims() -> &'static Mutex<HashSet<PathBuf>> {
    static CLAIMS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    CLAIMS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn default_is_alive(pid: i32) -> bool {
    #[cfg(unix)]
    {
        let result = unsafe { libc::kill(pid, 0) };
        if result == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

struct ClaimGuard {
    path: PathBuf,
    logger: Arc<dyn Fn(&str) + Send + Sync>,
}

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        held_claims().lock().unwrap().remove(&self.path);
        if std::fs::remove_file(&self.path).is_err() {
            (self.logger)(
                "[title-sync] Could not release cleanup journal lock; title uploads disabled until recovery.",
            );
        }
    }
}

fn parse_lock_name(name: &str) -> Option<i64> {
    let stem = name.strip_suffix(".json")?;
    let (pid_text, uuid) = stem.split_once('-')?;
    if pid_text.is_empty() || !pid_text.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    if uuid.len() != 36
        || !uuid
            .chars()
            .all(|ch| ch == '-' || ch.is_ascii_digit() || ('a'..='f').contains(&ch))
    {
        return None;
    }
    pid_text.parse::<i64>().ok()
}

fn acquire_lock(
    store_path: &Path,
    is_alive: &Arc<dyn Fn(i32) -> bool + Send + Sync>,
    logger: &Arc<dyn Fn(&str) + Send + Sync>,
) -> Result<ClaimGuard, String> {
    let directory = PathBuf::from(format!("{}.locks", store_path.display()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)
            .map_err(|error| error.to_string())?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let own_path = directory.join(format!("{}-{}.json", std::process::id(), uuid_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&own_path).map_err(|error| error.to_string())?;
    held_claims().lock().unwrap().insert(own_path.clone());
    let cleanup_own = |held: bool| {
        if held {
            held_claims().lock().unwrap().remove(&own_path);
        }
        let _ = std::fs::remove_file(&own_path);
    };
    let written = (|| -> Result<(), String> {
        write!(file, "{{\"pid\":{}}}", std::process::id()).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        drop(file);
        for entry in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let claim = entry.path();
            if claim == own_path {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                return Err(String::from("journal_busy"));
            };
            let Some(pid64) = parse_lock_name(&name) else {
                return Err(String::from("journal_busy"));
            };
            if pid64 <= 0 {
                return Err(String::from("journal_busy"));
            }
            let alive = if pid64 == i64::from(std::process::id()) {
                held_claims().lock().unwrap().contains(&claim)
            } else if pid64 > i64::from(i32::MAX) {
                true
            } else {
                is_alive(pid64 as i32)
            };
            if alive {
                return Err(String::from("journal_busy"));
            }
            let metadata = std::fs::symlink_metadata(&claim).map_err(|error| error.to_string())?;
            if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
                return Err(String::from("journal_busy"));
            }
            match std::fs::remove_file(&claim) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    })();
    if let Err(error) = written {
        cleanup_own(true);
        return Err(error);
    }
    Ok(ClaimGuard {
        path: own_path,
        logger: logger.clone(),
    })
}

type Logger = Arc<dyn Fn(&str) + Send + Sync>;
type AliveProbe = Arc<dyn Fn(i32) -> bool + Send + Sync>;

struct AgentControl {
    epoch: u64,
    requested: Option<TitleDestination>,
    requested_enabled: bool,
    cached_admission_id: Option<String>,
}

pub struct AgentTitleSync {
    store: CredentialStore,
    negotiator: TitleNegotiator,
    lane: tokio::sync::Mutex<()>,
    control: Mutex<AgentControl>,
    is_alive: AliveProbe,
    logger: Logger,
}

impl AgentTitleSync {
    pub fn new(data_dir: &Path) -> Self {
        Self::with_parts(
            data_dir,
            5000,
            60000,
            Arc::new(default_is_alive),
            Arc::new(|message| eprintln!("{message}")),
        )
    }

    pub(crate) fn with_parts(
        data_dir: &Path,
        timeout_ms: u64,
        refresh_ms: i64,
        is_alive: AliveProbe,
        logger: Logger,
    ) -> Self {
        Self::from_parts(
            CredentialStore::new(data_dir.join("agent-sync-credentials.json")),
            timeout_ms,
            refresh_ms,
            is_alive,
            logger,
        )
    }

    fn from_parts(
        store: CredentialStore,
        timeout_ms: u64,
        refresh_ms: i64,
        is_alive: AliveProbe,
        logger: Logger,
    ) -> Self {
        Self {
            store,
            negotiator: TitleNegotiator::new(timeout_ms, refresh_ms),
            lane: tokio::sync::Mutex::new(()),
            control: Mutex::new(AgentControl {
                epoch: 0,
                requested: None,
                requested_enabled: false,
                cached_admission_id: None,
            }),
            is_alive,
            logger,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_store_parts(
        store: CredentialStore,
        timeout_ms: u64,
        refresh_ms: i64,
        is_alive: AliveProbe,
        logger: Logger,
    ) -> Self {
        Self::from_parts(store, timeout_ms, refresh_ms, is_alive, logger)
    }

    pub fn invalidate(&self) {
        self.control.lock().unwrap().epoch += 1;
        self.negotiator.invalidate();
    }

    fn current_epoch(&self) -> u64 {
        self.control.lock().unwrap().epoch
    }

    pub async fn negotiate(
        &self,
        hub_url: &str,
        device_id: &str,
        authorization: Option<&str>,
        enabled_input: bool,
    ) -> TitleSyncOptions {
        let context = TitleDestination::new(hub_url, device_id, authorization).ok();
        let enabled = context.is_some() && enabled_input;
        let version = {
            let mut control = self.control.lock().unwrap();
            if control.requested != context || control.requested_enabled != enabled {
                control.epoch += 1;
                self.negotiator.invalidate();
                control.requested = context.clone();
                control.requested_enabled = enabled;
            }
            control.epoch
        };
        let _lane = self.lane.lock().await;
        if version != self.current_epoch() {
            return disabled();
        }
        let _claim = match acquire_lock(&self.store.file_path, &self.is_alive, &self.logger) {
            Ok(claim) => claim,
            Err(_) => {
                self.negotiator.invalidate();
                (self.logger)(
                    "[title-sync] Private cleanup journal unavailable; title uploads disabled. Will retry.",
                );
                return disabled();
            }
        };
        match self.negotiate_locked(context, enabled, version).await {
            Ok(result) => result,
            Err(_) => {
                self.negotiator.invalidate();
                (self.logger)(
                    "[title-sync] Private cleanup journal unavailable; title uploads disabled. Will retry.",
                );
                disabled()
            }
        }
    }

    async fn negotiate_locked(
        &self,
        context: Option<TitleDestination>,
        enabled: bool,
        version: u64,
    ) -> Result<TitleSyncOptions, String> {
        let document = self.store.read_document()?;
        let stored_state = document
            .get("credentials")
            .and_then(|credentials| credentials.get("hub"))
            .and_then(|hub| hub.get("titleSync"))
            .cloned();
        let state = if let Some(stored) = stored_state.filter(jssemantics::truthy) {
            validate_state(&stored)?;
            stored
        } else {
            initial_state()
        };
        let mut operation = Operation {
            store: self.store.clone(),
            document,
            state,
            context: context.clone(),
            admission: None,
        };

        let active_id =
            active_row(&operation.state).and_then(|row| row_id(&row).map(str::to_string));
        let cached_id = self.control.lock().unwrap().cached_admission_id.clone();
        if active_id != cached_id {
            self.negotiator.invalidate();
        }
        let active_matches = context.as_ref().is_some_and(|context| {
            active_row(&operation.state).is_some_and(|row| row_same(&row, context))
        });
        if !enabled || !active_matches {
            queue_active(&mut operation)?;
            if enabled {
                self.negotiator.invalidate();
            }
        }
        self.cleanup(&mut operation).await?;
        if version != self.current_epoch() {
            return Ok(disabled());
        }
        let Some(context) = context else {
            return Ok(disabled());
        };
        if pending_rows(&operation.state)
            .iter()
            .any(|row| row_same_target(row, &context))
        {
            return Ok(disabled());
        }
        let result = {
            let mut hooks = AgentHooks {
                operation: &mut operation,
            };
            self.negotiator
                .negotiate_with_hooks(&context, enabled, &mut hooks)
                .await
        };
        if version != self.current_epoch() {
            return Ok(disabled());
        }
        if result.sync_session_titles
            && let Some(admission) = operation.admission.clone()
        {
            let admission_id = row_id(&admission).unwrap_or_default().to_string();
            let pending: Vec<Value> = pending_rows(&operation.state)
                .into_iter()
                .filter(|row| row_id(row) != Some(admission_id.as_str()))
                .collect();
            let next = state_with(&operation.state, admission, pending);
            save(&mut operation, next)?;
        }
        let active_id =
            active_row(&operation.state).and_then(|row| row_id(&row).map(str::to_string));
        self.control.lock().unwrap().cached_admission_id = active_id;
        Ok(result)
    }

    async fn cleanup(&self, operation: &mut Operation) -> Result<(), String> {
        for row in pending_rows(&operation.state).into_iter().take(4) {
            let mut acknowledged = false;
            if let (Some(hub), Some(device)) = (
                row.get("hubUrl").and_then(Value::as_str),
                row.get("deviceId").and_then(Value::as_str),
            ) && let Ok(destination) =
                TitleDestination::new(hub, device, row_authorization(&row))
                && let Ok((status, body)) =
                    self.negotiator.put_title_policy(&destination, false).await
            {
                acknowledged = (200..300).contains(&status) && valid_policy(&body, false);
            }
            let id = row_id(&row).unwrap_or_default().to_string();
            let mut remaining: Vec<Value> = pending_rows(&operation.state)
                .into_iter()
                .filter(|item| row_id(item) != Some(id.as_str()))
                .collect();
            if !acknowledged {
                remaining.push(row);
            }
            let next = state_with(
                &operation.state,
                active_row(&operation.state).unwrap_or(Value::Null),
                remaining,
            );
            save(operation, next)?;
        }
        let pending = pending_rows(&operation.state).len();
        if pending > 0 {
            (self.logger)(&format!(
                "[title-sync] {pending} cleanup request(s) pending; retrying on later uploads."
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    fn tempdir(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "tm-title-sync-{name}-{}-{}",
            std::process::id(),
            uuid_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn read_request(stream: &mut std::net::TcpStream) -> (String, String, String) {
        let mut raw = Vec::new();
        let mut byte = [0u8; 1];
        while !raw.windows(4).any(|tail| tail == b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            raw.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&raw).into_owned();
        let length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap_or(0))
            })
            .unwrap_or(0);
        let mut body = vec![0u8; length];
        stream.read_exact(&mut body).unwrap();
        (
            head.lines().next().unwrap_or_default().to_string(),
            head,
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    struct Hub {
        url: String,
        requests: Receiver<(String, String, String)>,
    }

    fn hub_with_status(responses: Vec<(&str, &str)>) -> Hub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = channel();
        let bodies: Vec<(String, String)> = responses
            .into_iter()
            .map(|(status, body)| (status.to_string(), body.to_string()))
            .collect();
        std::thread::spawn(move || {
            for (status, body) in bodies {
                let (mut stream, _) = listener.accept().unwrap();
                sender.send(read_request(&mut stream)).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        Hub {
            url: format!("http://{address}"),
            requests: receiver,
        }
    }

    fn hub(responses: Vec<&str>) -> Hub {
        hub_with_status(responses.into_iter().map(|body| ("200 OK", body)).collect())
    }

    const CAPABILITY: &str =
        "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":true}}";

    fn recv(hub: &Hub) -> (String, String, String) {
        hub.requests.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    fn controller(root: &Path) -> AgentTitleSync {
        AgentTitleSync::with_parts(root, 500, 60_000, Arc::new(|_| false), Arc::new(|_| {}))
    }

    fn journal(root: &Path) -> Value {
        let raw = std::fs::read_to_string(root.join("agent-sync-credentials.json")).unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    fn journal_state(root: &Path) -> Value {
        journal(root)["credentials"]["hub"]["titleSync"].clone()
    }

    fn write_title_state(root: &Path, state: Value) {
        let store = CredentialStore::new(root.join("agent-sync-credentials.json"));
        store
            .write_document(&serde_json::json!({
                "version":1,
                "credentials":{"hub":{"titleSync":state}},
                "migrations":{}
            }))
            .unwrap();
    }

    fn pending_row(
        hub_url: &str,
        device_id: &str,
        authorization: Option<&str>,
        index: usize,
    ) -> Value {
        let mut headers = Map::new();
        if let Some(authorization) = authorization {
            headers.insert(
                String::from("authorization"),
                Value::String(authorization.to_string()),
            );
        }
        serde_json::json!({
            "hubUrl":hub_url,
            "deviceId":device_id,
            "headers":Value::Object(headers),
            "id":format!("00000000-0000-4000-8000-{index:012x}")
        })
    }

    fn controller_with_store(_root: &Path, store: CredentialStore) -> AgentTitleSync {
        AgentTitleSync::with_store_parts(store, 500, 60_000, Arc::new(|_| false), Arc::new(|_| {}))
    }

    fn store_with_failure(
        root: &Path,
        failure: impl Fn(&Value) -> bool + Send + Sync + 'static,
    ) -> CredentialStore {
        CredentialStore::with_write_failure(root.join("agent-sync-credentials.json"), failure)
    }

    #[tokio::test]
    async fn credential_rotation_revokes_old_binding_before_admitting_replacement() {
        let root = tempdir("rotation");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
            "{\"ok\":true,\"enabled\":false,\"generation\":9}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":10}",
        ]);
        let first = controller(&root);
        let result = first
            .negotiate(&server.url, "device", Some("Bearer old"), true)
            .await;
        assert_eq!(result, TitleSyncOptions::enabled(8));
        let capability_get = recv(&server);
        assert!(capability_get.1.contains("authorization: Bearer old"));
        let on = recv(&server);
        assert_eq!(on.2, "{\"enabled\":true}");
        assert!(on.1.contains("authorization: Bearer old"));
        let initial = journal(&root);
        let active = &initial["credentials"]["hub"]["titleSync"]["active"];
        assert_eq!(active["headers"]["authorization"], "Bearer old");

        drop(first);
        let replacement = controller(&root);
        let result = replacement
            .negotiate(&server.url, "device", Some("Bearer new"), true)
            .await;
        assert_eq!(result, TitleSyncOptions::enabled(10));
        let off = recv(&server);
        assert_eq!(off.2, "{\"enabled\":false}");
        assert!(off.1.contains("authorization: Bearer old"));
        let capability_get = recv(&server);
        assert!(capability_get.1.contains("authorization: Bearer new"));
        let on = recv(&server);
        assert_eq!(on.2, "{\"enabled\":true}");
        assert!(on.1.contains("authorization: Bearer new"));
        let saved = journal(&root);
        let state = &saved["credentials"]["hub"]["titleSync"];
        assert_eq!(state["active"]["headers"]["authorization"], "Bearer new");
        assert_eq!(state["active"]["id"].as_str().unwrap().len(), 36);
        assert_eq!(state["pending"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn unchanged_restart_resumes_active_consent_without_rewriting_or_revoking() {
        let root = tempdir("unchanged-restart");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
        ]);
        let first = controller(&root);
        assert_eq!(
            first
                .negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        recv(&server);
        recv(&server);
        let file = std::fs::read_to_string(root.join("agent-sync-credentials.json")).unwrap();
        drop(first);

        let resumed = controller(&root);
        assert_eq!(
            resumed
                .negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        recv(&server);
        let second_on = recv(&server);
        assert_eq!(second_on.2, "{\"enabled\":true}");
        assert_eq!(
            std::fs::read_to_string(root.join("agent-sync-credentials.json")).unwrap(),
            file
        );
        assert!(
            server
                .requests
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "an unchanged active admission must not queue a revocation"
        );
        assert_eq!(
            resumed
                .negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        assert!(
            server
                .requests
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "the resumed controller must reuse its acknowledged cache inside the TTL"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn invalid_replacement_still_revokes_the_saved_destination() {
        let root = tempdir("invalid-replacement");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
            "{\"ok\":true,\"enabled\":false,\"generation\":9}",
        ]);
        let first = controller(&root);
        assert_eq!(
            first
                .negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        recv(&server);
        recv(&server);
        drop(first);

        let replacement = controller(&root);
        assert_eq!(
            replacement
                .negotiate("not a URL", "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::disabled()
        );
        let off = recv(&server);
        assert!(off.0.starts_with("PUT /api/sync/titles/device"));
        assert_eq!(off.2, "{\"enabled\":false}");
        let state = journal_state(&root);
        assert!(state["active"].is_null());
        assert_eq!(state["pending"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn server_off_on_renews_generation_after_cleanup_acknowledgement() {
        let root = tempdir("server-renewal");
        let server_disabled_capability = "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":false}}";
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
            server_disabled_capability,
            "{\"ok\":true,\"enabled\":false,\"generation\":9}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":10}",
        ]);
        let sync = controller(&root);
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        recv(&server);
        recv(&server);

        sync.invalidate();
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::disabled()
        );
        recv(&server);
        let off = recv(&server);
        assert_eq!(off.2, "{\"enabled\":false}");
        assert!(journal_state(&root)["active"].is_null());

        sync.invalidate();
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::enabled(10)
        );
        recv(&server);
        let on = recv(&server);
        assert_eq!(on.2, "{\"enabled\":true}");
        assert_eq!(journal_state(&root)["active"]["deviceId"], "device");
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn offline_revocation_blocks_same_target_admission_and_preserves_the_old_secret() {
        let root = tempdir("offline");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
        ]);
        let first = controller(&root);
        assert_eq!(
            first
                .negotiate(&server.url, "device", Some("Bearer old"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        recv(&server);
        recv(&server);
        drop(first);
        // The mock listener closes after its scripted responses, so the same
        // URL is now offline. Rotation must not use the replacement credential.
        let replacement = controller(&root);
        assert_eq!(
            replacement
                .negotiate(&server.url, "device", Some("Bearer new"), true)
                .await,
            TitleSyncOptions::disabled()
        );
        assert!(
            !replacement
                .negotiate(&server.url, "device", Some("Bearer new"), true)
                .await
                .sync_session_titles
        );
        let state = journal(&root)["credentials"]["hub"]["titleSync"].clone();
        assert!(state["active"].is_null());
        let pending = state["pending"].as_array().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["headers"]["authorization"], "Bearer old");
        let raw = std::fs::read_to_string(root.join("agent-sync-credentials.json")).unwrap();
        assert!(!raw.contains("Bearer new"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn admission_write_failure_never_sends_on_and_recovers_when_writable() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempdir("admission-write-failure");
        let server = hub(vec![
            CAPABILITY,
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
        ]);
        let failing = Arc::new(AtomicBool::new(true));
        let failure_flag = failing.clone();
        let store = store_with_failure(&root, move |_| failure_flag.load(Ordering::SeqCst));
        let sync = controller_with_store(&root, store);
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::disabled()
        );
        let first = recv(&server);
        assert!(first.0.starts_with("GET /api/sync/content"));
        assert!(
            server
                .requests
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "a failed admission write must stop before the ON PUT"
        );
        failing.store(false, Ordering::SeqCst);
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        recv(&server);
        let on = recv(&server);
        assert_eq!(on.2, "{\"enabled\":true}");
        assert_eq!(journal_state(&root)["active"]["deviceId"], "device");
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn active_commit_write_failure_leaves_restart_revocable_pending_row() {
        let root = tempdir("commit-write-failure");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
            "{\"ok\":true,\"enabled\":false,\"generation\":9}",
        ]);
        let store = store_with_failure(&root, |document| {
            !document["credentials"]["hub"]["titleSync"]["active"].is_null()
        });
        let sync = controller_with_store(&root, store);
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::disabled()
        );
        recv(&server);
        let on = recv(&server);
        assert_eq!(on.2, "{\"enabled\":true}");
        let state = journal_state(&root);
        assert!(state["active"].is_null());
        assert_eq!(state["pending"].as_array().unwrap().len(), 1);
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), false)
                .await,
            TitleSyncOptions::disabled()
        );
        let off = recv(&server);
        assert_eq!(off.2, "{\"enabled\":false}");
        assert_eq!(journal_state(&root)["pending"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn off_row_removal_write_failure_is_retried_until_durable() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempdir("off-removal-failure");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
            "{\"ok\":true,\"enabled\":false,\"generation\":9}",
            "{\"ok\":true,\"enabled\":false,\"generation\":10}",
        ]);
        let failing = Arc::new(AtomicBool::new(false));
        let failure_flag = failing.clone();
        let store = store_with_failure(&root, move |document| {
            let state = &document["credentials"]["hub"]["titleSync"];
            failure_flag.load(Ordering::SeqCst)
                && state["active"].is_null()
                && state["pending"].as_array().is_some_and(Vec::is_empty)
        });
        let sync = controller_with_store(&root, store);
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        recv(&server);
        recv(&server);
        failing.store(true, Ordering::SeqCst);
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), false)
                .await,
            TitleSyncOptions::disabled()
        );
        assert_eq!(recv(&server).2, "{\"enabled\":false}");
        assert_eq!(journal_state(&root)["pending"].as_array().unwrap().len(), 1);
        failing.store(false, Ordering::SeqCst);
        assert_eq!(
            sync.negotiate(&server.url, "device", Some("Bearer secret"), false)
                .await,
            TitleSyncOptions::disabled()
        );
        assert_eq!(recv(&server).2, "{\"enabled\":false}");
        assert_eq!(journal_state(&root)["pending"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn cleanup_write_failure_blocks_unrelated_new_admission() {
        let root = tempdir("cleanup-write-failure");
        let server = hub(vec![
            "{\"ok\":true,\"enabled\":false,\"generation\":4}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":5}",
        ]);
        write_title_state(
            &root,
            serde_json::json!({
                "version":1,
                "active":null,
                "pending":[pending_row(&server.url, "old", None, 1)]
            }),
        );
        let store = store_with_failure(&root, |document| {
            let state = &document["credentials"]["hub"]["titleSync"];
            state["pending"].as_array().is_some_and(Vec::is_empty)
        });
        let sync = controller_with_store(&root, store);
        assert_eq!(
            sync.negotiate(&server.url, "new-device", None, true).await,
            TitleSyncOptions::disabled()
        );
        assert_eq!(recv(&server).2, "{\"enabled\":false}");
        assert!(
            server
                .requests
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "a failed cleanup commit must fail closed before capability negotiation"
        );
        let state = journal_state(&root);
        assert_eq!(state["pending"].as_array().unwrap().len(), 1);
        assert!(state["active"].is_null());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn bounded_cleanup_processes_four_rows_per_round_and_rotates_failures() {
        let root = tempdir("bounded-cleanup");
        let rows: Vec<Value> = (0..5)
            .map(|index| {
                pending_row(
                    "http://cleanup.example",
                    &format!("old-{index}"),
                    None,
                    index + 1,
                )
            })
            .collect();
        // Replace the placeholder host after allocating the live hub, without
        // hand-writing five rows in the test body.
        let server = hub_with_status(vec![
            ("500 Error", "{}"),
            ("500 Error", "{}"),
            ("500 Error", "{}"),
            ("500 Error", "{}"),
            ("200 OK", CAPABILITY),
            ("200 OK", "{\"ok\":true,\"enabled\":true,\"generation\":5}"),
            ("200 OK", "{\"ok\":true,\"enabled\":false,\"generation\":6}"),
            ("200 OK", "{\"ok\":true,\"enabled\":false,\"generation\":7}"),
            ("200 OK", "{\"ok\":true,\"enabled\":false,\"generation\":8}"),
            ("200 OK", "{\"ok\":true,\"enabled\":false,\"generation\":9}"),
        ]);
        let rows: Vec<Value> = rows
            .iter()
            .map(|row| {
                let mut row = row.clone();
                row["hubUrl"] = Value::String(server.url.clone());
                row
            })
            .collect();
        write_title_state(
            &root,
            serde_json::json!({"version":1,"active":null,"pending":rows}),
        );
        let sync = controller(&root);
        assert_eq!(
            sync.negotiate(&server.url, "new-device", None, true).await,
            TitleSyncOptions::enabled(5)
        );
        let state = journal_state(&root);
        let pending = state["pending"].as_array().unwrap();
        assert_eq!(pending[0]["deviceId"], "old-4");
        assert_eq!(pending.len(), 5);
        assert_eq!(
            sync.negotiate(&server.url, "new-device", None, true).await,
            TitleSyncOptions::enabled(5)
        );
        let mut requests = Vec::new();
        for _ in 0..10 {
            requests.push(recv(&server).0);
        }
        let cleanup_order: Vec<String> = requests
            .iter()
            .filter(|line| line.contains("/api/sync/titles/old-"))
            .map(|line| {
                line.split_whitespace()
                    .nth(1)
                    .unwrap()
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            cleanup_order,
            vec![
                "old-0", "old-1", "old-2", "old-3", "old-4", "old-0", "old-1", "old-2"
            ]
        );
        let pending = journal_state(&root)["pending"].as_array().unwrap().clone();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["deviceId"], "old-3");
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn full_pending_journal_never_admits_a_thousand_first_row() {
        let root = tempdir("journal-full");
        let live = hub(vec![CAPABILITY]);
        let dead_port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);
            port
        };
        let rows: Vec<Value> = (0..1000)
            .map(|index| {
                pending_row(
                    &format!("http://127.0.0.1:{dead_port}"),
                    &format!("old-{index}"),
                    None,
                    index + 1,
                )
            })
            .collect();
        write_title_state(
            &root,
            serde_json::json!({"version":1,"active":null,"pending":rows}),
        );
        let sync = controller(&root);
        assert_eq!(
            sync.negotiate(&live.url, "new-device", None, true).await,
            TitleSyncOptions::disabled()
        );
        let capability = recv(&live);
        assert!(capability.0.starts_with("GET /api/sync/content"));
        assert!(
            live.requests
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "journal_full must stop before the admission PUT"
        );
        assert_eq!(
            journal_state(&root)["pending"].as_array().unwrap().len(),
            1000
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn device_rotation_revokes_old_device_before_admitting_replacement() {
        let root = tempdir("device-rotation");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
            "{\"ok\":true,\"enabled\":false,\"generation\":9}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":10}",
        ]);
        let first = controller(&root);
        assert_eq!(
            first.negotiate(&server.url, "one", None, true).await,
            TitleSyncOptions::enabled(8)
        );
        drop(first);
        let replacement = controller(&root);
        assert_eq!(
            replacement.negotiate(&server.url, "two", None, true).await,
            TitleSyncOptions::enabled(10)
        );
        let requests: Vec<String> = (0..5).map(|_| recv(&server).0).collect();
        assert!(requests[2].starts_with("PUT /api/sync/titles/one"));
        assert!(requests[3].starts_with("GET /api/sync/content"));
        assert!(requests[4].starts_with("PUT /api/sync/titles/two"));
        let state = journal_state(&root);
        assert_eq!(state["active"]["deviceId"], "two");
        assert_eq!(state["pending"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn failed_old_hub_cleanup_does_not_block_new_hub_and_recovers_later() {
        let root = tempdir("offline-new-hub");
        let old = hub_with_status(vec![
            ("200 OK", CAPABILITY),
            ("200 OK", "{\"ok\":true,\"enabled\":true,\"generation\":8}"),
            ("500 Error", "{}"),
            ("200 OK", "{\"ok\":true,\"enabled\":false,\"generation\":9}"),
        ]);
        let new = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":3}",
        ]);
        assert_eq!(
            controller(&root)
                .negotiate(&old.url, "device", Some("Bearer old"), true)
                .await,
            TitleSyncOptions::enabled(8)
        );
        recv(&old);
        recv(&old);
        let replacement = controller(&root);
        assert_eq!(
            replacement
                .negotiate(&new.url, "device", Some("Bearer new"), true)
                .await,
            TitleSyncOptions::enabled(3)
        );
        assert_eq!(recv(&old).2, "{\"enabled\":false}");
        recv(&new);
        recv(&new);
        assert_eq!(journal_state(&root)["pending"].as_array().unwrap().len(), 1);
        assert_eq!(
            replacement
                .negotiate(&new.url, "device", Some("Bearer new"), true)
                .await,
            TitleSyncOptions::enabled(3)
        );
        assert_eq!(recv(&old).2, "{\"enabled\":false}");
        assert_eq!(journal_state(&root)["pending"].as_array().unwrap().len(), 0);
        assert_eq!(
            journal_state(&root)["active"]["headers"]["authorization"],
            "Bearer new"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn acknowledged_local_off_is_fresh_forever_at_the_agent_boundary() {
        let root = tempdir("agent-off-cache");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":8}",
            "{\"ok\":true,\"enabled\":false,\"generation\":9}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":false,\"generation\":10}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":false,\"generation\":11}",
        ]);
        let sync = controller(&root);
        assert_eq!(
            sync.negotiate(&server.url, "device", None, true).await,
            TitleSyncOptions::enabled(8)
        );
        assert_eq!(
            sync.negotiate(&server.url, "device", None, false).await,
            TitleSyncOptions::disabled()
        );
        for _ in 0..5 {
            recv(&server);
        }
        assert_eq!(
            sync.negotiate(&server.url, "device", None, false).await,
            TitleSyncOptions::disabled()
        );
        assert!(
            server
                .requests
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "an acknowledged local OFF must not revalidate on a TTL"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn cross_controller_replacement_invalidates_the_cached_generation() {
        let root = tempdir("cross-controller-generation");
        let server = hub(vec![
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":1}",
            "{\"ok\":true,\"enabled\":false,\"generation\":2}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":false,\"generation\":3}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":4}",
            CAPABILITY,
            "{\"ok\":true,\"enabled\":true,\"generation\":4}",
        ]);
        let first = controller(&root);
        assert_eq!(
            first.negotiate(&server.url, "device", None, true).await,
            TitleSyncOptions::enabled(1)
        );
        let replacement = controller(&root);
        assert_eq!(
            replacement
                .negotiate(&server.url, "device", None, false)
                .await,
            TitleSyncOptions::disabled()
        );
        assert_eq!(
            replacement
                .negotiate(&server.url, "device", None, true)
                .await,
            TitleSyncOptions::enabled(4)
        );
        assert_eq!(
            first.negotiate(&server.url, "device", None, true).await,
            TitleSyncOptions::enabled(4),
            "the first controller must not reuse its stale cached generation"
        );
        for _ in 0..9 {
            recv(&server);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn malformed_title_journal_shapes_are_rejected_without_rewriting() {
        let good = pending_row("http://hub.example", "device", None, 1);
        let mut missing_headers = good.clone();
        missing_headers.as_object_mut().unwrap().remove("headers");
        let mut null_headers = good.clone();
        null_headers["headers"] = Value::Null;
        let mut bad_device = good.clone();
        bad_device["deviceId"] = Value::from("");
        let mut bad_hub = good.clone();
        bad_hub["hubUrl"] = Value::from("http://hub.example/#fragment");
        let mut bad_id = good.clone();
        bad_id["id"] = Value::from("not-a-uuid");
        for row in [missing_headers, null_headers, bad_device, bad_hub, bad_id] {
            assert!(
                validate_state(&serde_json::json!({
                    "version":1,
                    "active":null,
                    "pending":[row]
                }))
                .is_err()
            );
        }
        assert!(
            validate_state(&serde_json::json!({
                "version":1,
                "active":null,
                "pending":[good.clone(),good]
            }))
            .is_err(),
            "duplicate admission ids must invalidate the journal"
        );
    }

    #[tokio::test]
    async fn malformed_journal_disables_titles_without_rewriting_or_networking() {
        let root = tempdir("malformed");
        let file = root.join("agent-sync-credentials.json");
        let original = "{\"version\":1,\"credentials\":{\"hub\":{\"titleSync\":{\"version\":2,\"active\":null,\"pending\":[]}}},\"migrations\":{}}\n";
        std::fs::write(&file, original).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let sync = controller(&root);
        assert_eq!(
            sync.negotiate(
                &format!("http://{address}"),
                "device",
                Some("Bearer secret"),
                true
            )
            .await,
            TitleSyncOptions::disabled()
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        drop(listener);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn stale_and_same_pid_claims_are_reclaimed_but_live_claims_busy() {
        let root = tempdir("locks");
        let store = root.join("agent-sync-credentials.json");
        let locks = PathBuf::from(format!("{}.locks", store.display()));
        std::fs::create_dir_all(&locks).unwrap();
        let stale = locks.join("999999999-aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.json");
        std::fs::write(&stale, "{\"pid\":999999999}").unwrap();
        let logger: Logger = Arc::new(|_| {});
        let dead: AliveProbe = Arc::new(|_| false);
        let guard = acquire_lock(&store, &dead, &logger).unwrap();
        assert!(!stale.exists());
        drop(guard);
        let same_pid_stale = locks.join(format!(
            "{}-bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.json",
            std::process::id()
        ));
        std::fs::write(
            &same_pid_stale,
            format!("{{\"pid\":{}}}", std::process::id()),
        )
        .unwrap();
        let guard = acquire_lock(&store, &dead, &logger).unwrap();
        assert!(!same_pid_stale.exists());
        drop(guard);
        let live = locks.join("424242-cccccccc-cccc-cccc-cccc-cccccccccccc.json");
        std::fs::write(&live, "{\"pid\":424242}").unwrap();
        let alive: AliveProbe = Arc::new(|pid| pid == 424242);
        assert!(acquire_lock(&store, &alive, &logger).is_err());
        assert!(live.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
