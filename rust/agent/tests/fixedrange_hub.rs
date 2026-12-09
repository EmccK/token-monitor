//! Cross-binary fixed-range acceptance: the real agent binary talks to the
//! real Rust hub binary through a passive recording proxy. The proxy never
//! rewrites traffic — every byte is forwarded verbatim, so the hub's staged
//! fixed-range state machine is the only validator. Its log is the evidence
//! that delta/indexDelta/batch wire shapes were not just emitted but accepted:
//! a revision carried by delta-encoded PUTs must become the published one.

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc, Mutex, Once,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

const SECRET: &str = "fixedrange-it-secret";
const DEVICE: &str = "fixedrange-it";

// ---------------------------------------------------------------------------
// fixture layout
// ---------------------------------------------------------------------------

fn fixture_root() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "tm-fixedrange-it-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("creating the fixture root");
    root
}

/// The agent resolves tokscale from `node_modules` in the ancestors of its own
/// executable. Running a copy inside the fixture keeps the real repository
/// (and the real machine's tokscale) out of that ancestor chain, so the only
/// binary ever found is the fixture's fake scanner.
fn install_agent_copy(root: &Path) -> PathBuf {
    let source = Path::new(env!("CARGO_BIN_EXE_token-monitor-agent"));
    let home = root.join("agent-home");
    std::fs::create_dir_all(&home).expect("creating the agent home");
    let target = home.join("token-monitor-agent");
    std::fs::copy(source, &target).expect("copying the agent binary");
    target
}

const FAKE_TOKSCALE: &str = r#"#!/usr/bin/env python3
import datetime
import json
import sys

COUNT_FILE = '__COUNT_FILE__'

def next_scan():
    count = 0
    try:
        with open(COUNT_FILE) as handle:
            count = int(handle.read().strip() or '0')
    except OSError:
        count = 0
    count += 1
    with open(COUNT_FILE, 'w') as handle:
        handle.write(str(count))
    return count

HELP = '''Usage: tokscale [options] [command]

Options:
  --client <clients>  comma separated client filter [possible values: claude, codex, opencode, cursor]
  --json              output JSON
  --window <spec>     scan window
  -h, --help          display help
'''

def rows(scan):
    today = datetime.date.today().isoformat()
    out = []
    for index in range(40):
        tokens = (1000 + scan) if index == 0 else (500 + index)
        out.append({
            'client': 'claude',
            'sessionId': 'sess-%04d-' % index + 'x' * 6000,
            'totalTokens': tokens,
            'inputTokens': tokens // 2,
            'outputTokens': tokens // 4,
            'cacheReadTokens': 0,
            'cacheCreationTokens': 0,
            'costUsd': 0.01,
            'messageCount': 3,
            'model': 'claude-test-model',
            'sessionTitle': 'integration session title %04d' % index,
            'firstUserMessage': 'private first prompt %04d' % index,
            'customTitle': 'private custom title %04d' % index,
            'date': today,
            'startedAt': today + 'T01:00:00.000Z',
            'lastUsedAt': today + 'T02:00:00.000Z',
        })
    return out

def main():
    args = sys.argv[1:]
    if '--help' in args or '-h' in args:
        sys.stdout.write(HELP)
        return
    scan = next_scan()
    entries = rows(scan)
    windows = {}
    index = 0
    while index < len(args):
        if args[index] == '--window' and index + 1 < len(args):
            name = args[index + 1].split(':', 1)[0]
            if name:
                windows[name] = {
                    'entries': entries if name in ('today', 'month', 'allTime') else []
                }
            index += 2
        else:
            index += 1
    if windows:
        print(json.dumps({'schemaVersion': 1, 'windows': windows}))
    else:
        print(json.dumps({'entries': entries}))

main()
"#;

/// The fake scanner lives where `locate_bundled_binary` looks for the real
/// one. All unix package aliases point at the same script so the test does
/// not depend on the host cpu.
fn install_fake_tokscale(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let count_file = root.join("scan-count");
    let script = FAKE_TOKSCALE.replace("__COUNT_FILE__", &count_file.display().to_string());
    for package in [
        "@tokscale/cli-darwin-arm64",
        "@tokscale/cli-darwin-x64",
        "@tokscale/cli-linux-arm64-gnu",
        "@tokscale/cli-linux-arm64-musl",
        "@tokscale/cli-linux-x64-gnu",
        "@tokscale/cli-linux-x64-musl",
    ] {
        let dir = root.join("node_modules").join(package);
        std::fs::create_dir_all(dir.join("bin")).expect("creating the fake package");
        std::fs::write(dir.join("package.json"), "{\"version\":\"9.9.9-test\"}").unwrap();
        let bin = dir.join("bin").join("tokscale");
        std::fs::write(&bin, &script).unwrap();
        let mut permissions = std::fs::metadata(&bin).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&bin, permissions).unwrap();
    }
}

fn install_t3_titles(root: &Path) {
    let dir = root.join("home").join(".t3").join("userdata");
    std::fs::create_dir_all(&dir).unwrap();
    let db = rusqlite::Connection::open(dir.join("statev2.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, title TEXT, deleted_at TEXT, updated_at TEXT);\
         CREATE TABLE orchestration_v2_projection_provider_threads (thread_id TEXT, driver TEXT, provider TEXT, payload_json TEXT);",
    )
    .unwrap();
    for index in 0..40 {
        let native_id = format!("sess-{index:04}-{}", "x".repeat(6000));
        let title = format!("t3 integration title {index:04}");
        let thread = format!("app-{index}");
        db.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?, ?, NULL, '2026-01-01')",
            rusqlite::params![thread, title],
        )
        .unwrap();
        let payload = serde_json::json!({
            "nativeThreadRef": {"driver": "claudeAgent", "nativeId": native_id}
        })
        .to_string();
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?, 'claudeAgent', NULL, ?)",
            rusqlite::params![thread, payload],
        )
        .unwrap();
    }
}

// ---------------------------------------------------------------------------
// hub binary
// ---------------------------------------------------------------------------

fn hub_binary() -> PathBuf {
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../app/Cargo.toml")
            .canonicalize()
            .expect("locating the hub manifest");
        let status = Command::new("cargo")
            .arg("build")
            .arg("--manifest-path")
            .arg(&manifest)
            .status()
            .expect("building the hub workspace");
        assert!(status.success(), "cargo build of rust/app failed");
    });
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/target/debug/server")
}

struct SpawnedHub {
    child: Child,
    port: u16,
}

impl Drop for SpawnedHub {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_hub(root: &Path) -> SpawnedHub {
    let data_file = root.join("hub").join("devices.json");
    std::fs::create_dir_all(data_file.parent().unwrap()).unwrap();
    let mut child = Command::new(hub_binary())
        .args([
            "--port",
            "0",
            "--secret",
            SECRET,
            "--dataFile",
            data_file.to_str().unwrap(),
            "--sync-session-titles",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawning the hub");
    let mut stdout = child.stdout.take().expect("hub stdout pipe");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        let mut line = String::new();
        while stdout.read(&mut byte).ok() == Some(1) {
            if byte[0] == b'\n' {
                if tx.send(line.clone()).is_err() {
                    return;
                }
                line.clear();
            } else {
                line.push(byte[0] as char);
            }
        }
    });
    let first = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("hub startup line");
    assert!(
        first.starts_with("Token Monitor hub listening on http://0.0.0.0:"),
        "hub startup line: {first}"
    );
    let port = first
        .rsplit(':')
        .next()
        .and_then(|tail| tail.parse::<u16>().ok())
        .expect("hub port");
    SpawnedHub { child, port }
}

// ---------------------------------------------------------------------------
// passive recording proxy
// ---------------------------------------------------------------------------

/// The proxy forwards bytes without any HTTP framing logic, so a parser bug
/// can never break the data path; the byte streams are parsed offline when
/// the test inspects the evidence.
struct Exchange {
    method: String,
    path: String,
    request_head: Vec<u8>,
    request_body: Vec<u8>,
    response_status: u16,
    response_body: Vec<u8>,
}

struct Proxy {
    port: u16,
    exchanges: Arc<Mutex<Vec<Exchange>>>,
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn content_length(head: &[u8]) -> usize {
    let text = String::from_utf8_lossy(head);
    for line in text.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            return value.trim().parse::<usize>().unwrap_or(0);
        }
    }
    0
}

/// Split a concatenated HTTP/1.1 byte stream into (head, body) messages by
/// content-length framing. Parsing is best-effort evidence extraction: it
/// runs after the fact and never affects what the hub received.
fn parse_messages(stream: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    let mut rest = stream;
    while !rest.is_empty() {
        let Some(position) = find_subslice(rest, b"\r\n\r\n") else {
            break;
        };
        let head: Vec<u8> = rest[..position + 4].to_vec();
        let body_len = content_length(&head);
        let after = &rest[position + 4..];
        if after.len() < body_len {
            break;
        }
        out.push((head, after[..body_len].to_vec()));
        rest = &after[body_len..];
    }
    out
}

fn copy_tee(reader: &mut TcpStream, writer: &mut TcpStream, sink: &Arc<Mutex<Vec<u8>>>) {
    let mut chunk = [0u8; 65536];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                sink.lock().unwrap().extend_from_slice(&chunk[..read]);
                if writer.write_all(&chunk[..read]).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = writer.shutdown(std::net::Shutdown::Write);
}

fn start_proxy(hub_port: u16) -> Proxy {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("binding the proxy");
    let port = listener.local_addr().unwrap().port();
    let exchanges = Arc::new(Mutex::new(Vec::new()));
    let shared = exchanges.clone();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let Ok(mut client) = connection else { continue };
            let shared = shared.clone();
            std::thread::spawn(move || {
                let mut upstream = match TcpStream::connect(("127.0.0.1", hub_port)) {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                let mut client_reader = match client.try_clone() {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                let mut upstream_writer = match upstream.try_clone() {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                let request_bytes = Arc::new(Mutex::new(Vec::new()));
                let response_bytes = Arc::new(Mutex::new(Vec::new()));
                let requests = request_bytes.clone();
                let uplink = std::thread::spawn(move || {
                    copy_tee(&mut client_reader, &mut upstream_writer, &requests);
                });
                copy_tee(&mut upstream, &mut client, &response_bytes);
                let _ = uplink.join();
                let parsed_requests = parse_messages(&request_bytes.lock().unwrap());
                let parsed_responses = parse_messages(&response_bytes.lock().unwrap());
                for (index, (head, body)) in parsed_requests.iter().enumerate() {
                    let request_line = String::from_utf8_lossy(head)
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_string();
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_string();
                    let path = parts.next().unwrap_or_default().to_string();
                    let (status, response_body) = parsed_responses
                        .get(index)
                        .map(|(response_head, response_body)| {
                            let status = String::from_utf8_lossy(response_head)
                                .split_whitespace()
                                .nth(1)
                                .and_then(|word| word.parse::<u16>().ok())
                                .unwrap_or(0);
                            (status, response_body.clone())
                        })
                        .unwrap_or((0, Vec::new()));
                    shared.lock().unwrap().push(Exchange {
                        method,
                        path,
                        request_head: head.clone(),
                        request_body: body.clone(),
                        response_status: status,
                        response_body,
                    });
                }
            });
        }
    });
    Proxy { port, exchanges }
}

// ---------------------------------------------------------------------------
// agent process
// ---------------------------------------------------------------------------

struct AgentProcess(Child);

impl Drop for AgentProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_agent(root: &Path, binary: &Path, proxy_port: u16) -> AgentProcess {
    let home = root.join("home");
    let shared = root.join("shared");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&shared).unwrap();
    let stdout_log = std::fs::File::create(root.join("agent.stdout.log")).unwrap();
    let stderr_log = std::fs::File::create(root.join("agent.stderr.log")).unwrap();
    let path = std::env::var("PATH").unwrap_or_else(|_| String::from("/usr/bin:/bin"));
    let child = Command::new(binary)
        .current_dir(root)
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("TZ", "UTC")
        .env(
            "TOKEN_MONITOR_HUB_URL",
            format!("http://127.0.0.1:{proxy_port}"),
        )
        .env("TOKEN_MONITOR_SECRET", SECRET)
        .env("TOKEN_MONITOR_DEVICE_ID", DEVICE)
        .env("TOKEN_MONITOR_CLIENTS", "claude")
        .env("TOKEN_MONITOR_INTERVAL_MS", "1000")
        .env("TOKEN_MONITOR_WATCH", "0")
        .env("TOKEN_MONITOR_HISTORY_ENABLED", "0")
        .env("TOKEN_MONITOR_LIMITS_ENABLED", "0")
        .env("TOKEN_MONITOR_SESSION_USAGE_ARCHIVE_ENABLED", "0")
        .env("TOKEN_MONITOR_SYNC_SESSION_TITLES", "1")
        .env("TOKEN_MONITOR_SHARED_DIR", &shared)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_log))
        .stderr(Stdio::from(stderr_log))
        .spawn()
        .expect("spawning the agent");
    AgentProcess(child)
}

// ---------------------------------------------------------------------------
// hub REST helpers (direct, not through the proxy)
// ---------------------------------------------------------------------------

fn hub_get(port: u16, path: &str) -> (u16, serde_json::Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting to the hub");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nauthorization: Bearer {SECRET}\r\nconnection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    let mut chunk = [0u8; 65536];
    let mut framed: Option<(Vec<u8>, Vec<u8>)> = None;
    while framed.is_none() {
        let read = stream.read(&mut chunk).expect("reading the response");
        if read == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_subslice(&raw, b"\r\n\r\n") {
            let body_len = content_length(&raw[..position + 4]);
            if raw.len() >= position + 4 + body_len {
                framed = Some((
                    raw[..position + 4].to_vec(),
                    raw[position + 4..position + 4 + body_len].to_vec(),
                ));
            }
        }
    }
    let (head, body) = framed.expect("a complete content-length framed response");
    let status = String::from_utf8_lossy(&head)
        .split_whitespace()
        .nth(1)
        .and_then(|word| word.parse::<u16>().ok())
        .expect("a numeric status");
    let json = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    (status, json)
}

fn fixed_range_index(port: u16) -> Option<serde_json::Value> {
    let (status, body) = hub_get(
        port,
        &format!("/api/fixed-ranges?deviceId={DEVICE}&daily=1"),
    );
    if status == 200 && body.get("revision").is_some() {
        Some(body)
    } else {
        None
    }
}

fn terminate(child: &mut Child) {
    let _ = Command::new("/bin/kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn log_tail(root: &Path) -> String {
    let tail = |name: &str| {
        let text = std::fs::read_to_string(root.join(name)).unwrap_or_default();
        text.lines()
            .rev()
            .take(15)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "\n--- agent stdout ---\n{}\n--- agent stderr ---\n{}",
        tail("agent.stdout.log"),
        tail("agent.stderr.log")
    )
}

fn json_body(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap_or(serde_json::Value::Null)
}

fn request_header(head: &[u8], wanted: &str) -> Option<String> {
    String::from_utf8_lossy(head)
        .lines()
        .skip(1)
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case(wanted)
                .then(|| value.trim().to_string())
        })
}

/// Every revision string carried by a PUT body, whether the body is one page
/// or a batch envelope.
fn put_revisions(body: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(pages) = body.get("pages").and_then(serde_json::Value::as_array) {
        for page in pages {
            if let Some(revision) = page.get("revision").and_then(serde_json::Value::as_str) {
                out.push(revision.to_string());
            }
        }
    }
    if let Some(revision) = body.get("revision").and_then(serde_json::Value::as_str) {
        out.push(revision.to_string());
    }
    out
}

// ---------------------------------------------------------------------------
// the acceptance test
// ---------------------------------------------------------------------------

#[test]
fn agent_publishes_full_then_delta_fixed_ranges_to_the_real_hub() {
    let root = fixture_root();
    let agent_binary = install_agent_copy(&root);
    install_fake_tokscale(&root);
    install_t3_titles(&root);
    let mut hub = spawn_hub(&root);
    let proxy = start_proxy(hub.port);
    let mut agent = spawn_agent(&root, &agent_binary, proxy.port);

    let deadline = Instant::now() + Duration::from_secs(90);
    let mut first_revision: Option<String> = None;
    let mut second_revision: Option<String> = None;
    while Instant::now() < deadline {
        if let Some(index) = fixed_range_index(hub.port) {
            let revision = index
                .get("revision")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            match (&first_revision, &second_revision) {
                (None, _) => first_revision = Some(revision),
                (Some(first), None) if revision != *first => {
                    second_revision = Some(revision);
                    break;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }

    let first_revision = first_revision.unwrap_or_else(|| {
        panic!(
            "the hub never published a fixed-range snapshot; agent log tail: {}",
            log_tail(&root)
        )
    });
    let second_revision = second_revision.unwrap_or_else(|| {
        panic!(
            "the hub never published a second fixed-range revision (first: {first_revision}); agent log tail: {}",
            log_tail(&root)
        )
    });

    // ---- content evidence ---------------------------------------------------
    // The published snapshot is only readable while its observedAt matches the
    // device's newest ingest: every tick re-ingests and then re-publishes, so a
    // GET can land in the short stale window in between. The agent is still
    // running here, so a coherent index+page+stats triple always exists right
    // after each publish completes; retry until one is captured.
    let mut evidence: Option<(serde_json::Value, serde_json::Value)> = None;
    let evidence_deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < evidence_deadline && evidence.is_none() {
        if let Some(index) = fixed_range_index(hub.port) {
            let revision = index
                .get("revision")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            let (stats_status, stats) = hub_get(hub.port, "/api/stats");
            let stats_revision = stats
                .pointer(&format!("/fixedRangeRevisions/{DEVICE}"))
                .and_then(serde_json::Value::as_str);
            let page_count = index
                .get("ranges")
                .and_then(serde_json::Value::as_object)
                .and_then(|ranges| {
                    ranges
                        .values()
                        .filter_map(|range| {
                            Some(
                                range.get("firstPage").and_then(serde_json::Value::as_u64)?
                                    + range.get("pageCount").and_then(serde_json::Value::as_u64)?,
                            )
                        })
                        .max()
                })
                .unwrap_or(0);
            if stats_status == 200 && stats_revision == Some(revision.as_str()) {
                for page in 0..page_count {
                    let (page_status, page_body) = hub_get(
                        hub.port,
                        &format!(
                            "/api/fixed-ranges?deviceId={DEVICE}&daily=1&page={page}&revision={revision}"
                        ),
                    );
                    let has_fixture_row = page_body
                        .get("rows")
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|rows| {
                            rows.iter().any(|row| {
                                row.get(2)
                                    .and_then(serde_json::Value::as_str)
                                    .is_some_and(|key| key.starts_with("claude:sess-0000-"))
                            })
                        });
                    if page_status == 200 && has_fixture_row {
                        evidence = Some((index, page_body));
                        break;
                    }
                }
            }
        }
        if evidence.is_none() {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let (index, page_body) = evidence.unwrap_or_else(|| {
        panic!(
            "no coherent published index+page+stats triple while the agent was live; agent log tail: {}",
            log_tail(&root)
        )
    });

    // The proxy commits a connection's exchanges when the connection closes;
    // ending the agent closes its keep-alive sessions. Give the proxy threads
    // a moment to finish the offline parse.
    terminate(&mut agent.0);
    std::thread::sleep(Duration::from_millis(1500));

    // ---- wire evidence from the passive proxy log -------------------------
    let exchanges = proxy.exchanges.lock().unwrap();
    let puts: Vec<&Exchange> = exchanges
        .iter()
        .filter(|exchange| {
            exchange.method == "PUT" && exchange.path.starts_with("/api/fixed-ranges")
        })
        .collect();
    assert!(!puts.is_empty(), "no fixed-range PUT crossed the proxy");
    for exchange in &puts {
        assert!(
            (200..300).contains(&exchange.response_status),
            "every fixed-range PUT must be accepted by the real hub; got {} for a body starting with {}",
            exchange.response_status,
            String::from_utf8_lossy(&exchange.request_body)
                .chars()
                .take(160)
                .collect::<String>(),
        );
    }
    for exchange in exchanges
        .iter()
        .filter(|exchange| exchange.method == "POST" && exchange.path.starts_with("/api/ingest"))
    {
        assert!(
            (200..300).contains(&exchange.response_status),
            "ingest must be accepted; got {} with body {}",
            exchange.response_status,
            String::from_utf8_lossy(&exchange.response_body)
                .chars()
                .take(200)
                .collect::<String>(),
        );
    }
    assert!(
        exchanges.iter().any(|exchange| {
            exchange.method == "POST"
                && exchange.path.starts_with("/api/ingest")
                && json_body(&exchange.response_body)
                    .get("fixedRanges")
                    .and_then(serde_json::Value::as_u64)
                    == Some(1)
        }),
        "the ingest acknowledgement must negotiate the fixed-range capability"
    );
    let capability_exchange = exchanges
        .iter()
        .find(|exchange| exchange.method == "GET" && exchange.path == "/api/sync/content")
        .expect("the agent must negotiate the shared-content capability");
    assert_eq!(capability_exchange.response_status, 200);
    let title_puts: Vec<&Exchange> = exchanges
        .iter()
        .filter(|exchange| {
            exchange.method == "PUT" && exchange.path.starts_with("/api/sync/titles/")
        })
        .collect();
    assert!(
        title_puts.iter().any(|exchange| {
            exchange.response_status == 200 && json_body(&exchange.request_body)["enabled"] == true
        }),
        "the real hub must acknowledge enabled title sync; title PUTs: {:?}",
        title_puts
            .iter()
            .map(|exchange| (
                exchange.path.clone(),
                exchange.response_status,
                String::from_utf8_lossy(&exchange.request_body).into_owned()
            ))
            .collect::<Vec<_>>()
    );
    let generation = title_puts
        .iter()
        .find_map(|exchange| {
            json_body(&exchange.response_body)
                .get("generation")
                .and_then(serde_json::Value::as_i64)
        })
        .filter(|generation| *generation > 0)
        .expect("a positive title sync generation acknowledged by the hub");
    let ingest_with_generation = exchanges.iter().find(|exchange| {
        exchange.method == "POST"
            && exchange.path == "/api/ingest"
            && json_body(&exchange.request_body)
                .get("sessionTitleSyncGeneration")
                .and_then(serde_json::Value::as_i64)
                == Some(generation)
    });
    assert!(
        ingest_with_generation.is_some(),
        "ordinary ingest must carry the acknowledged generation"
    );
    let ingest_body = json_body(&ingest_with_generation.unwrap().request_body);
    let ingest_wire = String::from_utf8_lossy(&ingest_with_generation.unwrap().request_body);
    assert!(
        ingest_body
            .pointer("/today/sessions")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|sessions| sessions.values().any(|session| {
                session.get("title").and_then(serde_json::Value::as_str)
                    == Some("t3 integration title 0000")
            })),
        "ordinary ingest must carry the resolver canonical title rather than the scan label"
    );
    assert!(!ingest_wire.contains("firstUserMessage"));
    assert!(!ingest_wire.contains("private first prompt 0000"));
    assert!(!ingest_wire.contains("customTitle"));
    assert!(!ingest_wire.contains("private custom title 0000"));
    assert!(
        puts.iter().any(|exchange| {
            json_body(&exchange.request_body)
                .get("sessionTitleSyncGeneration")
                .and_then(serde_json::Value::as_i64)
                == Some(generation)
        }),
        "fixed-range pages must carry the same generation"
    );

    // The first published revision must have arrived as full rows pages.
    let first_puts: Vec<&&Exchange> = puts
        .iter()
        .filter(|exchange| {
            put_revisions(&json_body(&exchange.request_body)).contains(&first_revision)
        })
        .collect();
    assert!(
        !first_puts.is_empty(),
        "no PUT carrying the first published revision {first_revision} crossed the proxy"
    );
    assert!(
        first_puts.iter().any(|exchange| {
            String::from_utf8_lossy(&exchange.request_body).contains("\"rows\":[")
        }),
        "the first publication must carry full rows pages"
    );

    // The second published revision reached that state only because the hub's
    // staging area accepted its pages exactly as sent. Finding delta,
    // indexDelta and batch envelopes among its PUTs proves those wire shapes
    // passed the real hub state machine — a rejected delta would have been
    // resent as full pages under a fresh revision instead.
    let second_puts: Vec<&&Exchange> = puts
        .iter()
        .filter(|exchange| {
            put_revisions(&json_body(&exchange.request_body)).contains(&second_revision)
        })
        .collect();
    assert!(
        !second_puts.is_empty(),
        "no PUT carrying the second published revision {second_revision} crossed the proxy"
    );
    let second_texts: Vec<String> = second_puts
        .iter()
        .map(|exchange| String::from_utf8_lossy(&exchange.request_body).into_owned())
        .collect();
    assert!(
        second_texts.iter().any(|text| text.contains("\"delta\":{")),
        "the published second revision must have delta-encoded page PUTs; bodies: {}",
        second_texts
            .iter()
            .map(|text| text.chars().take(120).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    assert!(
        second_texts
            .iter()
            .any(|text| text.contains("\"indexDelta\":{")),
        "the published second revision must carry an indexDelta on page 0"
    );
    // fixedRangeClient.js:177-178：headless 无 dailySessionPeriods（widget-only），
    // batch 路径只能是 fixedRangeRequestBodies——多页 `{"pages":[` 或单页坍塌为
    // 原始页面对象（`observedAt` 为首键）；daily envelope 的 firstPage 形状在
    // headless 不可达。此前断言 daily envelope 是把 4489f8b9 修复前的错误行为
    // 当成了契约。
    assert!(
        second_texts.iter().all(|text| {
            text.starts_with("{\"observedAt\":") || text.starts_with("{\"pages\":[")
        }),
        "every second-revision PUT must be a fixedRangeRequestBodies shape (single page or batch); bodies: {}",
        second_texts
            .iter()
            .map(|text| text.chars().take(120).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    assert!(
        !second_texts
            .iter()
            .any(|text| text.contains("\"firstPage\":")),
        "the daily batch envelope is unreachable in headless (dailySessionPeriods is widget-only)"
    );

    let total_pages: u64 = index
        .get("ranges")
        .and_then(serde_json::Value::as_object)
        .map(|ranges| {
            ranges
                .values()
                .filter_map(|range| range.get("pageCount").and_then(serde_json::Value::as_u64))
                .sum()
        })
        .unwrap_or(0);
    assert!(
        total_pages >= 1,
        "the fixture must publish at least one detail page, got {total_pages} pages across the index ranges"
    );
    let rows = page_body
        .get("rows")
        .and_then(serde_json::Value::as_array)
        .expect("page rows");
    let first_session_row = rows
        .iter()
        .find(|row| {
            row.get(2)
                .and_then(serde_json::Value::as_str)
                .is_some_and(|key| key.starts_with("claude:sess-0000-"))
        })
        .unwrap_or_else(|| {
            panic!(
                "the fixture's first session row must be in the selected page; row keys: {:?}",
                rows.iter()
                    .take(5)
                    .filter_map(|row| row.get(2).cloned())
                    .collect::<Vec<_>>()
            )
        });
    let tokens = first_session_row
        .get(3)
        .and_then(|detail| detail.get("totalTokens"))
        .and_then(serde_json::Value::as_i64)
        .expect("a numeric totalTokens on the session row");
    assert!(
        tokens > 1000,
        "the published row must carry the bumped scan value (1000 + scan count), got {tokens}"
    );
    assert_eq!(
        first_session_row
            .get(3)
            .and_then(|detail| detail.get("title"))
            .and_then(serde_json::Value::as_str),
        Some("t3 integration title 0000"),
        "the real hub must retain the acknowledged fixed-range session title"
    );

    // /api/stats evidence was proven inside the coherence triple above: it only
    // accepts a sample whose fixedRangeRevisions entry equals the published
    // revision the page rows were read back with.
    terminate(&mut hub.child);
    let _ = std::fs::remove_dir_all(&root);
}

fn compact_history_fixture() -> serde_json::Value {
    let padding = "x".repeat(20_000);
    let mut month_sessions = serde_json::Map::new();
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

    let mut daily_periods = serde_json::Map::new();
    for day in 1..=31 {
        let date = format!("2026-10-{day:02}");
        let mut sessions = serde_json::Map::new();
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
                "sessions":serde_json::Value::Object(sessions)
            }),
        );
    }

    serde_json::json!({
        "deviceId":DEVICE,
        "updatedAt":"2026-10-31T12:00:00.000Z",
        "periodWindows":{"today":{"key":"2026-10-31","endsAt":"2026-11-01T00:00:00.000Z"},"month":{"key":"2026-10","endsAt":"2026-11-01T00:00:00.000Z"},"timeZone":"UTC"},
        "today":{"totalTokens":1,"sessions":{}},
        "month":{"totalTokens":10_000,"sessions":serde_json::Value::Object(month_sessions)},
        "allTime":{"totalTokens":3000,"sessions":{}},
        "nativeRangeWindows":{"today":{"start":"2026-10-31","end":"2026-10-31"}},
        "nativeRanges":{"today":{"totalTokens":1,"clients":{},"projects":{},"sessions":{}}},
        "dailySessionPeriods":serde_json::Value::Object(daily_periods),
        "history":{
            "daily":[{"date":"2026-10-31","tokens":1,"cost":0,"activeTimeMs":0}],
            "dailyTotals":daily_totals,
            "summary":{"activeDays":3000,"totalTokens":3000,"activeDaysComplete":true}
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_uploader_compact_restores_history_on_the_real_hub() {
    let root = fixture_root();
    let mut hub = spawn_hub(&root);
    let proxy = start_proxy(hub.port);
    let hub_url = format!("http://127.0.0.1:{}", proxy.port);
    let summary = compact_history_fixture();
    let mut uploader = token_monitor_agent::upload::SyncUploader::default();

    let first = uploader
        .post_usage(&hub_url, SECRET, &summary)
        .await
        .expect("first upload");
    let compact_replaced_response = first.get("upload").is_none();
    let second = uploader
        .post_usage(&hub_url, SECRET, &summary)
        .await
        .expect("second upload");
    let retained = second.get("historyCalendarRetained") == Some(&serde_json::Value::Bool(true));

    let (stats_status, stats) = hub_get(hub.port, "/api/stats");
    assert_eq!(stats_status, 200);
    let stats_complete = stats.pointer("/historyPreview/summary/activeDaysComplete")
        == Some(&serde_json::Value::Bool(true));

    tokio::time::sleep(Duration::from_millis(500)).await;
    let exchanges = proxy.exchanges.lock().unwrap();
    let ingest: Vec<&Exchange> = exchanges
        .iter()
        .filter(|exchange| exchange.method == "POST" && exchange.path == "/api/ingest")
        .collect();
    let delta: Vec<&Exchange> = exchanges
        .iter()
        .filter(|exchange| exchange.method == "POST" && exchange.path == "/api/ingest/delta")
        .collect();
    let compact: Vec<&Exchange> = exchanges
        .iter()
        .filter(|exchange| exchange.method == "POST" && exchange.path == "/api/ingest/compact")
        .collect();
    let fixed: Vec<&Exchange> = exchanges
        .iter()
        .filter(|exchange| {
            exchange.method == "PUT" && exchange.path.starts_with("/api/fixed-ranges")
        })
        .collect();
    assert!(
        retained,
        "the next ordinary ingest must acknowledge the retained calendar: {second}"
    );
    assert!(
        stats_complete,
        "compact ingest must restore the complete calendar in hub stats"
    );
    assert!(
        compact_replaced_response,
        "a successful compact response replaces the original ingest response: {first}"
    );
    assert_eq!(
        ingest.len(),
        1,
        "expected one full ingest: {:?}",
        exchanges
            .iter()
            .map(|exchange| (&exchange.method, &exchange.path))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        delta.len(),
        1,
        "the second ordinary upload must use the unchanged ordinary delta baseline"
    );
    assert_eq!(
        fixed.len(),
        1,
        "the confirmed fixed-range key must not be published again"
    );
    assert_eq!(
        request_header(&ingest[0].request_head, "x-token-monitor-upload"),
        Some(String::from("1"))
    );
    assert_eq!(
        request_header(&ingest[0].request_head, "x-token-monitor-fixed-ranges"),
        Some(String::from("1"))
    );
    assert_eq!(
        request_header(&ingest[0].request_head, "x-token-monitor-response"),
        Some(String::from("minimal"))
    );
    for put in &fixed {
        assert_eq!(
            request_header(&put.request_head, "x-token-monitor-response"),
            Some(String::from("minimal")),
            "the fixed-range PUT inherits the agent response negotiation header"
        );
        assert_eq!(
            request_header(&put.request_head, "x-token-monitor-upload"),
            None,
            "the upload baseline header is scoped to ingest requests"
        );
        assert_eq!(
            request_header(&put.request_head, "x-token-monitor-fixed-ranges"),
            None,
            "the fixed-range capability header is scoped to ingest/compact requests"
        );
        assert_eq!(
            request_header(&put.request_head, "authorization"),
            Some(format!("Bearer {SECRET}"))
        );
    }
    assert_eq!(
        compact.len(),
        1,
        "compact ingest must run once and then be suppressed by historyCalendarRetained"
    );
    assert_eq!(
        compact[0].response_status, 200,
        "the real hub must accept compact ingest"
    );

    // Acceptance by the real hub is ordering evidence: /api/ingest/compact is
    // a 409 unless the ordinary ingest has already created the upload baseline
    // and the fixed-range publication containing today's daily range exists.
    let full_body = json_body(&ingest[0].request_body);
    assert_eq!(full_body["history"]["dailyTotalsOmitted"], 3000);
    assert!(full_body["history"].get("dailyTotals").is_none());
    assert!(
        full_body["history"]["dailyTotalsRevision"]
            .as_str()
            .is_some_and(|revision| revision.len() == 64)
    );
    let ingest_ack = json_body(&ingest[0].response_body);
    let ordinary_revision = ingest_ack["upload"]["revision"].as_str().unwrap();
    let compact_body = json_body(&compact[0].request_body);
    assert_eq!(compact_body["deviceId"], DEVICE);
    assert_eq!(compact_body["baseRevision"], ordinary_revision);
    assert_eq!(
        request_header(&compact[0].request_head, "x-token-monitor-fixed-ranges"),
        Some(String::from("1"))
    );
    assert_eq!(
        request_header(&compact[0].request_head, "x-token-monitor-upload"),
        None
    );
    assert_eq!(
        request_header(&compact[0].request_head, "x-token-monitor-response"),
        Some(String::from("minimal"))
    );
    let patch = compact_body["patch"].as_array().unwrap();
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
                .any(|entry| entry["op"] == operation && entry["path"] == path),
            "missing {operation} {path} in compact patch"
        );
    }
    let delta_body = json_body(&delta[0].request_body);
    assert_eq!(delta_body["baseRevision"], ordinary_revision);

    drop(exchanges);
    terminate(&mut hub.child);
    let _ = std::fs::remove_dir_all(&root);
}
