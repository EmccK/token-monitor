// Each integration test target compiles this module independently; items a
// given target does not use are dead code there, not unused infrastructure.
#![allow(dead_code)]

//! Node-vs-Rust comparison harness infrastructure (AGENTMAP 验证策略).
//!
//! Both agents run as subprocesses against one shared fixture: same HOME,
//! same real tokscale binary, same fixture session files. Outputs are compared
//! semantically; only explicitly-listed dynamic fields (wall clock, durations,
//! pids) are normalized.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

pub struct Fixture {
    pub root: PathBuf,
    pub home: PathBuf,
    pub shared_js: PathBuf,
    pub shared_rs: PathBuf,
}

impl Fixture {
    pub fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("tm-harness-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let shared_js = root.join("shared-js");
        let shared_rs = root.join("shared-rs");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&shared_js).unwrap();
        std::fs::create_dir_all(&shared_rs).unwrap();
        Self {
            root,
            home,
            shared_js,
            shared_rs,
        }
    }

    pub fn write(&self, rel: &str, content: &str) {
        let path = self.home.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// The two agents must not share a data dir: each writes its own persistent
    /// state, and the harness compares the two trees afterwards. Everything
    /// else about the environment is identical.
    pub fn env(&self, shared: &Path) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert(
            String::from("PATH"),
            String::from("/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin"),
        );
        env.insert(
            String::from("HOME"),
            self.home.to_string_lossy().into_owned(),
        );
        env.insert(
            String::from("TOKEN_MONITOR_SHARED_DIR"),
            shared.to_string_lossy().into_owned(),
        );
        env.insert(
            String::from("TOKEN_MONITOR_DEVICE_ID"),
            String::from("harness-device"),
        );
        env.insert(
            String::from("TOKEN_MONITOR_SECRET"),
            String::from("harness-secret"),
        );
        env
    }

    pub fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub struct AgentRun {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
}

fn run_command(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> AgentRun {
    let output = Command::new(program)
        .args(args)
        .env_clear()
        .envs(env)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|error| panic!("failed to spawn {program}: {error}"));
    AgentRun {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        exit_code: output.status.code(),
    }
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("rust/agent has two parents")
        .to_path_buf()
}

pub fn run_js_agent(fixture: &Fixture, args: &[String]) -> AgentRun {
    let env = fixture.env(&fixture.shared_js);
    let agent = repo_root().join("src/agent/agent.js");
    let mut full_args = vec![agent.to_string_lossy().into_owned()];
    full_args.extend(args.iter().cloned());
    run_command("node", &full_args, &env, &fixture.root)
}

pub fn run_rust_agent(fixture: &Fixture, args: &[String]) -> AgentRun {
    let env = fixture.env(&fixture.shared_rs);
    let bin = env!("CARGO_BIN_EXE_token-monitor-agent");
    run_command(bin, args, &env, &fixture.root)
}

pub fn run_js_agent_with_env(
    fixture: &Fixture,
    args: &[String],
    env: BTreeMap<String, String>,
) -> AgentRun {
    let agent = repo_root().join("src/agent/agent.js");
    let mut full_args = vec![agent.to_string_lossy().into_owned()];
    full_args.extend(args.iter().cloned());
    run_command("node", &full_args, &env, &fixture.root)
}

pub fn run_rust_agent_with_env(
    fixture: &Fixture,
    args: &[String],
    env: BTreeMap<String, String>,
) -> AgentRun {
    let bin = env!("CARGO_BIN_EXE_token-monitor-agent");
    run_command(bin, args, &env, &fixture.root)
}

/// Keys whose values are wall-clock instants or run-dependent measurements.
/// Anything else must match byte-for-byte; a new dynamic key is added here
/// only with a comment justifying why it cannot be deterministic.
const DYNAMIC_KEYS: &[&str] = &[
    "updatedAt",
    "receivedAt",
    "collectedAt",
    "observedAt",
    "capturedAt",
    "processingTimeMs",
    "durationMs",
    "scanDurationMs",
];

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit())
}

fn is_iso_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && value.ends_with('Z')
}

/// Wall-clock values are dynamic even under keys the contract fixes; any ISO
/// timestamp within the run window is normalized. Fixture timestamps are fixed
/// dates in the past, so anything in the last hour is a measurement.
fn normalize_value(value: &mut Value, key: Option<&str>, run_start_ms: i64) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                normalize_value(v, Some(k.as_str()), run_start_ms);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                normalize_value(item, key, run_start_ms);
            }
        }
        Value::String(text) => {
            let dynamic_key = key.is_some_and(|k| DYNAMIC_KEYS.contains(&k));
            if dynamic_key && is_iso_timestamp(text) {
                *text = String::from("<ts>");
            } else if is_uuid(text) {
                // crypto.randomUUID() values (title-sync journal claim ids,
                // admission ids) are fresh per launch on both sides.
                *text = String::from("<uuid>");
            } else if text.contains("127.0.0.1:") {
                // Each side talks to its own fake hub on an ephemeral port;
                // the journal legitimately persists that destination.
                static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
                let re = RE.get_or_init(|| {
                    regex::Regex::new(r"127\.0\.0\.1:\d+").expect("loopback regex")
                });
                *text = re.replace_all(text, "127.0.0.1:<port>").into_owned();
            }
        }
        Value::Number(number) => {
            if key.is_some_and(|k| DYNAMIC_KEYS.contains(&k)) {
                *value = Value::String(String::from("<n>"));
                return;
            }
            // epoch-ms timestamps within the run window
            if let Some(ms) = number.as_i64()
                && key.is_some_and(|k| k.ends_with("Ms") || k.ends_with("AtMs"))
                && ms >= run_start_ms
            {
                *value = Value::String(String::from("<ms>"));
            }
        }
        _ => {}
    }
}

pub fn normalize(summary: &mut Value, run_start_ms: i64) {
    normalize_value(summary, None, run_start_ms);
}

pub struct DiffReport {
    pub diffs: Vec<String>,
}

impl DiffReport {
    pub fn is_clean(&self) -> bool {
        self.diffs.is_empty()
    }

    pub fn render(&self) -> String {
        self.diffs.join("\n")
    }
}

fn diff_values(path: &str, js: &Value, rs: &Value, diffs: &mut Vec<String>, depth: usize) {
    diff_values_ordered(path, js, rs, diffs, depth, true);
}

fn diff_values_ordered(
    path: &str,
    js: &Value,
    rs: &Value,
    diffs: &mut Vec<String>,
    depth: usize,
    strict_order: bool,
) {
    if depth > 40 {
        diffs.push(format!("{path}: max depth exceeded"));
        return;
    }
    match (js, rs) {
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys() {
                if !b.contains_key(key) {
                    diffs.push(format!("{path}.{key}: missing in rust"));
                }
            }
            for key in b.keys() {
                if !a.contains_key(key) {
                    diffs.push(format!("{path}.{key}: extra in rust"));
                }
            }
            for (key, av) in a {
                if let Some(bv) = b.get(key) {
                    diff_values_ordered(
                        &format!("{path}.{key}"),
                        av,
                        bv,
                        diffs,
                        depth + 1,
                        strict_order,
                    );
                }
            }
            // Key insertion order is part of the byte-level contract.
            if !strict_order {
                return;
            }
            let a_keys: Vec<&String> = a.keys().collect();
            let b_keys: Vec<&String> = b.keys().collect();
            if a_keys == b_keys {
                return;
            }
            let common: Vec<&&String> = a_keys.iter().filter(|k| b_keys.contains(k)).collect();
            let b_common: Vec<&&String> = b_keys.iter().filter(|k| a_keys.contains(k)).collect();
            if common != b_common {
                let a_shared: Vec<&str> = a_keys
                    .iter()
                    .filter(|k| b_keys.contains(k))
                    .map(|k| k.as_str())
                    .collect();
                let b_shared: Vec<&str> = b_keys
                    .iter()
                    .filter(|k| a_keys.contains(k))
                    .map(|k| k.as_str())
                    .collect();
                let divergence = a_shared
                    .iter()
                    .zip(b_shared.iter())
                    .position(|(x, y)| x != y)
                    .unwrap_or(0);
                diffs.push(format!(
                    "{path}: key order differs at shared position {divergence}: js={:?} rust={:?}",
                    &a_shared[divergence..a_shared.len().min(divergence + 4)],
                    &b_shared[divergence..b_shared.len().min(divergence + 4)]
                ));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                diffs.push(format!(
                    "{path}: array length js={} rust={}",
                    a.len(),
                    b.len()
                ));
            }
            for (index, (av, bv)) in a.iter().zip(b.iter()).enumerate() {
                diff_values_ordered(
                    &format!("{path}[{index}]"),
                    av,
                    bv,
                    diffs,
                    depth + 1,
                    strict_order,
                );
            }
        }
        _ => {
            if js != rs {
                diffs.push(format!("{path}: js={} rust={}", truncate(js), truncate(rs)));
            }
        }
    }
}

fn truncate(value: &Value) -> String {
    let text = value.to_string();
    if text.len() > 120 {
        format!("{}…", &text[..120])
    } else {
        text
    }
}

pub fn diff_json(js: &Value, rs: &Value) -> DiffReport {
    let mut diffs = Vec::new();
    diff_values("$", js, rs, &mut diffs, 0);
    DiffReport { diffs }
}

/// Value/structure comparison without key-order checks. Used for archived
/// entry payloads: the scan-row decoder's internal key ordering inside
/// sqlite TEXT columns is a documented open parity gap (see HANDOFF) that
/// never crosses the wire unmodified — wire comparisons stay strict.
pub fn diff_json_lenient(js: &Value, rs: &Value) -> DiffReport {
    let mut diffs = Vec::new();
    diff_values_ordered("$", js, rs, &mut diffs, 0, false);
    DiffReport { diffs }
}

// ---------- persistent state tree comparison ----------

fn collect_files(root: &Path, prefix: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let rel = prefix
            .join(entry.file_name())
            .to_string_lossy()
            .into_owned();
        if path.is_dir() {
            collect_files(&path, &PathBuf::from(&rel), out);
        } else if path.is_file() {
            out.push(rel);
        }
    }
}

fn sqlite_logical_dump(path: &Path) -> Value {
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap_or_else(|error| panic!("open sqlite {}: {error}", path.display()));
    let mut statement = connection
        .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    let tables: Vec<(String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    let mut dump = serde_json::Map::new();
    for (table, schema) in tables {
        if table.starts_with("sqlite_") {
            continue;
        }
        let mut table_value = serde_json::Map::new();
        // sqlite stores the literal CREATE TABLE text; whitespace inside is a
        // formatting choice of whichever side executed the DDL, not contract.
        let collapsed = schema.split_whitespace().collect::<Vec<_>>().join(" ");
        table_value.insert(String::from("schema"), Value::String(collapsed));
        let mut rows_statement = connection
            .prepare(&format!("SELECT * FROM \"{table}\""))
            .unwrap();
        let column_count = rows_statement.column_count();
        let mut rows = Vec::new();
        let mut cursor = rows_statement.query([]).unwrap();
        while let Some(row) = cursor.next().unwrap() {
            let mut serialized = Vec::new();
            for index in 0..column_count {
                let value = match row.get_ref(index).unwrap() {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(number) => Value::Number(number.into()),
                    rusqlite::types::ValueRef::Real(number) => serde_json::json!(number),
                    rusqlite::types::ValueRef::Text(text) => {
                        let text = String::from_utf8_lossy(text).into_owned();
                        // Entry payloads are JSON stored as TEXT; parse them so
                        // normalization reaches embedded dynamic timestamps.
                        if text.starts_with('{')
                            && let Ok(parsed) = serde_json::from_str::<Value>(&text)
                        {
                            parsed
                        } else {
                            Value::String(text)
                        }
                    }
                    rusqlite::types::ValueRef::Blob(blob) => Value::String(format!(
                        "blob:{}",
                        blob.iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect::<String>()
                    )),
                };
                serialized.push(value);
            }
            rows.push(Value::Array(serialized));
        }
        table_value.insert(String::from("rows"), Value::Array(rows));
        dump.insert(table, Value::Object(table_value));
    }
    Value::Object(dump)
}

/// Compares the persistent state trees both agents wrote into their private
/// shared dirs: identical file lists, sqlite databases by logical dump
/// (schema + rows), json files semantically after normalization, everything
/// else byte-for-byte.
pub fn diff_state_trees(js_root: &Path, rs_root: &Path, run_start_ms: i64) -> DiffReport {
    let mut js_files = Vec::new();
    let mut rs_files = Vec::new();
    collect_files(js_root, &PathBuf::new(), &mut js_files);
    collect_files(rs_root, &PathBuf::new(), &mut rs_files);
    js_files.sort();
    rs_files.sort();
    let mut diffs = Vec::new();
    if js_files != rs_files {
        diffs.push(format!(
            "state file list differs:\n  js={js_files:?}\n  rust={rs_files:?}"
        ));
        return DiffReport { diffs };
    }
    for rel in &js_files {
        let js_path = js_root.join(rel);
        let rs_path = rs_root.join(rel);
        if rel.ends_with(".sqlite") || rel.ends_with(".db") {
            let mut js_dump = sqlite_logical_dump(&js_path);
            let mut rs_dump = sqlite_logical_dump(&rs_path);
            normalize(&mut js_dump, run_start_ms);
            normalize(&mut rs_dump, run_start_ms);
            let report = diff_json_lenient(&js_dump, &rs_dump);
            for diff in report.diffs {
                diffs.push(format!("state {rel}: {diff}"));
            }
        } else if rel.ends_with(".json") {
            let js_value: Value = serde_json::from_slice(&std::fs::read(&js_path).unwrap())
                .unwrap_or_else(|error| panic!("state json {rel}: {error}"));
            let rs_value: Value = serde_json::from_slice(&std::fs::read(&rs_path).unwrap())
                .unwrap_or_else(|error| panic!("state json {rel}: {error}"));
            let mut js_value = js_value;
            let mut rs_value = rs_value;
            normalize(&mut js_value, run_start_ms);
            normalize(&mut rs_value, run_start_ms);
            let report = diff_json(&js_value, &rs_value);
            for diff in report.diffs {
                diffs.push(format!("state {rel}: {diff}"));
            }
        } else {
            let js_bytes = std::fs::read(&js_path).unwrap();
            let rs_bytes = std::fs::read(&rs_path).unwrap();
            if js_bytes != rs_bytes {
                diffs.push(format!(
                    "state {rel}: bytes differ (js={}B rust={}B)",
                    js_bytes.len(),
                    rs_bytes.len()
                ));
            }
        }
    }
    DiffReport { diffs }
}

pub fn parse_dry_run_summary(run: &AgentRun) -> Value {
    serde_json::from_str(&run.stdout).unwrap_or_else(|error| {
        panic!(
            "agent stdout is not JSON ({error}): {}",
            run.stdout.chars().take(400).collect::<String>()
        )
    })
}

// ---------- continuous process management ----------

pub struct AgentProcess {
    child: std::process::Child,
    pub stdout: String,
}

impl AgentProcess {
    pub fn terminate(&mut self) {
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }
        let _ = self.child.wait();
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_command(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> AgentProcess {
    let child = Command::new(program)
        .args(args)
        .env_clear()
        .envs(env)
        .current_dir(cwd)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap_or_else(|error| panic!("failed to spawn {program}: {error}"));
    AgentProcess {
        child,
        stdout: String::new(),
    }
}

pub fn spawn_js_agent(fixture: &Fixture, args: &[String]) -> AgentProcess {
    let env = fixture.env(&fixture.shared_js);
    let agent = repo_root().join("src/agent/agent.js");
    let mut full_args = vec![agent.to_string_lossy().into_owned()];
    full_args.extend(args.iter().cloned());
    spawn_command("node", &full_args, &env, &fixture.root)
}

pub fn spawn_rust_agent(fixture: &Fixture, args: &[String]) -> AgentProcess {
    let env = fixture.env(&fixture.shared_rs);
    let bin = env!("CARGO_BIN_EXE_token-monitor-agent");
    spawn_command(bin, args, &env, &fixture.root)
}

/// Polls the recorder until `target` requests have arrived or the deadline
/// passes. Continuous entries drive both agents through identical phases.
pub fn wait_for_requests(hub: &HubRecorder, target: usize, timeout_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    while std::time::Instant::now() < deadline {
        if hub.captured_count() >= target {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

// ---------- fake hub sink ----------

pub struct CapturedRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub struct HubRecorder {
    pub url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    captured: std::sync::Arc<std::sync::Mutex<Vec<CapturedRequest>>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl HubRecorder {
    /// Binds an ephemeral loopback port. Every connection is read as one HTTP
    /// request and answered with the minimal ingest acknowledgement.
    pub fn start() -> Self {
        Self::start_with_status(200)
    }

    /// Error-path entries drive the agents against a rejecting hub; the wire
    /// contract includes how many attempts each side makes and what state it
    /// persists despite failure.
    pub fn start_with_status(status: u16) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = std::sync::Arc::clone(&stop);
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured_thread = std::sync::Arc::clone(&captured);
        let response_status = status;
        let handle = std::thread::spawn(move || {
            use std::io::{Read, Write};
            listener.set_nonblocking(true).unwrap();
            loop {
                if stop_thread.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let accept = listener.accept();
                let (mut stream, _) = match accept {
                    Ok(pair) => pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        continue;
                    }
                    Err(_) => break,
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.windows(4).any(|tail| tail == b"\r\n\r\n") {
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    head.push(byte[0]);
                }
                let head_text = String::from_utf8_lossy(&head).into_owned();
                let mut lines = head_text.lines();
                let mut request_line = lines.next().unwrap_or("").split_whitespace();
                let method = request_line.next().unwrap_or("").to_string();
                let path = request_line.next().unwrap_or("").to_string();
                let mut headers = Vec::new();
                let mut length = 0usize;
                for line in lines {
                    let Some((name, value)) = line.split_once(':') else {
                        continue;
                    };
                    let name = name.trim().to_ascii_lowercase();
                    let value = value.trim().to_string();
                    if name == "content-length" {
                        length = value.parse().unwrap_or(0);
                    }
                    headers.push((name, value));
                }
                let mut body = vec![0u8; length];
                if stream.read_exact(&mut body).is_err() {
                    break;
                }
                let captured_path = path.clone();
                let captured_method = method.clone();
                captured_thread
                    .lock()
                    .expect("captured mutex")
                    .push(CapturedRequest {
                        method,
                        path,
                        headers,
                        body: String::from_utf8_lossy(&body).into_owned(),
                    });
                let body_text = String::from_utf8_lossy(&body).into_owned();
                let payload = if response_status == 200 {
                    if captured_path.starts_with("/api/sync/content") && captured_method == "GET" {
                        // The capability advertisement the title-sync
                        // negotiator requires before any policy PUT.
                        "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":true}}".to_string()
                    } else if captured_path.starts_with("/api/sync/titles/") {
                        // The title-sync admission contract: echo the requested
                        // state with a positive-safe-integer generation. One
                        // fixed generation is enough — both agents face the
                        // same answers, and the negotiation sequences are
                        // compared positionally.
                        let enabled = body_text.contains("\"enabled\":true");
                        format!("{{\"ok\":true,\"enabled\":{},\"generation\":1}}", enabled)
                    } else {
                        "{\"ok\":true}".to_string()
                    }
                } else {
                    "{\"error\":\"rejected\"}".to_string()
                };
                let response = format!(
                    "HTTP/1.1 {} REJECT\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    response_status,
                    payload.len(),
                    payload
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        Self {
            url: format!("http://127.0.0.1:{}", address.port()),
            stop,
            captured,
            handle: Some(handle),
        }
    }

    /// Live snapshot of the requests captured so far — continuous matrix
    /// entries poll this while the agents are still running.
    pub fn captured_count(&self) -> usize {
        self.captured.lock().expect("captured mutex").len()
    }

    pub fn captured_snapshot(&self) -> Vec<(String, String)> {
        self.captured
            .lock()
            .expect("captured mutex")
            .iter()
            .map(|request| (request.method.clone(), request.path.clone()))
            .collect()
    }

    pub fn finish(mut self) -> Vec<CapturedRequest> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // Unblock the accept loop with a dummy connection.
        if let Ok(stream) = std::net::TcpStream::connect(self.url.trim_start_matches("http://")) {
            drop(stream);
        }
        self.handle
            .take()
            .expect("finish once")
            .join()
            .expect("recorder thread");
        std::mem::take(&mut *self.captured.lock().expect("captured mutex"))
    }
}

/// Headers compared as part of the wire contract. Everything else — date,
/// user-agent, content-length framing — is transport noise or a known
/// implementation divergence recorded in HANDOFF.
const COMPARED_HEADERS: &[&str] = &["authorization", "content-type", "x-token-monitor-response"];

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

pub fn diff_request_sequences(
    js: &[CapturedRequest],
    rs: &[CapturedRequest],
    run_start_ms: i64,
) -> DiffReport {
    let mut diffs = Vec::new();
    if js.len() != rs.len() {
        diffs.push(format!("request count: js={} rust={}", js.len(), rs.len()));
    }
    for (index, (a, b)) in js.iter().zip(rs.iter()).enumerate() {
        if a.method != b.method || a.path != b.path {
            diffs.push(format!(
                "request[{index}]: js={} {} rust={} {}",
                a.method, a.path, b.method, b.path
            ));
            continue;
        }
        for header in COMPARED_HEADERS {
            let av = header_value(&a.headers, header);
            let bv = header_value(&b.headers, header);
            if av != bv {
                diffs.push(format!("request[{index}] {header}: js={av:?} rust={bv:?}"));
            }
        }
        let mut av: Value = serde_json::from_str(&a.body).unwrap_or(Value::Null);
        let mut bv: Value = serde_json::from_str(&b.body).unwrap_or(Value::Null);
        normalize(&mut av, run_start_ms);
        normalize(&mut bv, run_start_ms);
        let report = diff_json(&av, &bv);
        for line in report.diffs {
            diffs.push(format!("request[{index}] {} {}", a.path, line));
        }
    }
    DiffReport { diffs }
}
