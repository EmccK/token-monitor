//! End-to-end smoke tests of the product binary's startup and shutdown
//! contract (HUBSPEC 11). They spawn the real binary with no node anywhere
//! in sight: the binary is the whole product.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_server");

struct Spawned {
    child: Child,
    lines: mpsc::Receiver<String>,
}

fn spawn_hub(args: &[&str]) -> Spawned {
    let mut child = Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawning the hub binary");
    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    Spawned { child, lines: rx }
}

fn next_line(spawned: &Spawned) -> String {
    spawned
        .lines
        .recv_timeout(Duration::from_secs(5))
        .expect("a startup log line within five seconds")
}

/// The port the hub reports in its first log line, parsed out of the
/// byte-exact `Token Monitor hub listening on http://<host>:<port>` shape.
fn listening_port(line: &str) -> u16 {
    line.rsplit(':')
        .next()
        .expect("a host:port tail")
        .parse()
        .expect("a numeric port")
}

fn get(port: u16, path: &str, secret: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let auth = match secret {
        Some(secret) => format!("authorization: Bearer {secret}\r\n"),
        None => String::new(),
    };
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth}connection: close\r\n\r\n"
    )
    .expect("writing the request");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .expect("reading the response");
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|word| word.parse::<u16>().ok())
        .expect("a numeric status");
    let body = response
        .split("\r\n\r\n")
        .nth(1)
        .unwrap_or_default()
        .to_string();
    (status, body)
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("tm-app-test-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("creating the test directory");
    dir
}

/// A hub that starts, logs, answers and stops — the whole product contract
/// in one round trip, no node involved anywhere.
#[test]
fn startup_logs_health_and_sigterm() {
    let dir = temp_dir("smoke");
    let data_file = dir.join("devices.json");
    let data_file_arg = data_file.to_str().expect("utf-8 path").to_string();
    let mut spawned = spawn_hub(&[
        "--port",
        "0",
        "--secret",
        "smoke",
        "--dataFile",
        &data_file_arg,
    ]);
    let listening = next_line(&spawned);
    assert!(
        listening.starts_with("Token Monitor hub listening on http://0.0.0.0:"),
        "first log line byte shape: {listening}"
    );
    let port = listening_port(&listening);
    assert_ne!(port, 0, "port 0 must print the actual bound port");
    assert_eq!(next_line(&spawned), format!("Data file: {data_file_arg}"));
    assert_eq!(next_line(&spawned), "Persistence interval: 0ms");

    let (status, body) = get(port, "/api/health", None);
    assert_eq!(status, 200);
    assert!(
        body.starts_with("{\"ok\":true,\"role\":\"hub\""),
        "health body: {body}"
    );

    let (status, body) = get(port, "/api/stats", None);
    assert_eq!(status, 401);
    assert_eq!(body, "{\"error\":\"unauthorized\"}");

    let (status, _) = get(port, "/api/stats", Some("smoke"));
    assert_eq!(status, 200);

    terminate(&mut spawned, "TERM");
    assert!(
        wait_exit(&mut spawned, Duration::from_secs(5)),
        "the hub must exit within five seconds of SIGTERM"
    );
    let code = spawned.child.wait().expect("exit status").code();
    assert_eq!(code, Some(0), "graceful shutdown exits zero, got {code:?}");
}

/// The data-file write behind the debounce must still land when the process
/// is signalled: `stop()` flushes pending uploads.
#[cfg(unix)]
#[test]
fn sigterm_flushes_pending_persist() {
    let dir = temp_dir("flush");
    let data_file = dir.join("devices.json");
    let data_file_arg = data_file.to_str().expect("utf-8 path").to_string();
    let mut spawned = spawn_hub(&[
        "--port",
        "0",
        "--secret",
        "smoke",
        "--dataFile",
        &data_file_arg,
        "--persistIntervalMs",
        "60000",
    ]);
    let listening = next_line(&spawned);
    assert_eq!(next_line(&spawned), format!("Data file: {data_file_arg}"));
    assert_eq!(next_line(&spawned), "Persistence interval: 60000ms");
    let port = listening_port(&listening);

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let payload = "{\"deviceId\":\"flush-dev\",\"updatedAt\":\"2026-11-27T00:00:00.000Z\"}";
    write!(
        stream,
        "POST /api/ingest HTTP/1.1\r\nHost: localhost\r\nauthorization: Bearer smoke\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        payload.len(),
        payload
    )
    .expect("writing the ingest");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .expect("reading the ingest response");
    assert!(response.starts_with("HTTP/1.1 200"), "ingest: {response}");
    assert!(
        !data_file.exists(),
        "the debounce window must not have written yet"
    );

    terminate(&mut spawned, "TERM");
    assert!(
        wait_exit(&mut spawned, Duration::from_secs(5)),
        "the hub must exit within five seconds of SIGTERM"
    );
    let written = std::fs::read_to_string(&data_file).expect("the flushed data file");
    assert!(
        written.contains("\"flush-dev\""),
        "the pending record must be in the flushed file: {written}"
    );
}

/// `stop()` gives up draining after five seconds — a request whose body never
/// finishes cannot hold the process hostage.
#[cfg(unix)]
#[test]
fn drain_deadline_force_closes() {
    let dir = temp_dir("drain");
    let data_file = dir.join("devices.json");
    let data_file_arg = data_file.to_str().expect("utf-8 path").to_string();
    let mut spawned = spawn_hub(&[
        "--port",
        "0",
        "--secret",
        "smoke",
        "--dataFile",
        &data_file_arg,
    ]);
    let port = listening_port(&next_line(&spawned));

    // Headers promise a body that never arrives: the request stays in flight
    // through the whole drain.
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting");
    write!(
        stream,
        "POST /api/ingest HTTP/1.1\r\nHost: localhost\r\nauthorization: Bearer smoke\r\ncontent-type: application/json\r\ncontent-length: 99999\r\n\r\n{{\"deviceId\":"
    )
    .expect("writing a partial body");
    let started = Instant::now();
    terminate(&mut spawned, "TERM");
    assert!(
        wait_exit(&mut spawned, Duration::from_secs(8)),
        "the drain deadline must end the process even with a stuck body"
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(4500) && elapsed < Duration::from_secs(8),
        "exit should land at the five-second deadline, took {elapsed:?}"
    );
}

fn terminate(spawned: &mut Spawned, signal: &str) {
    #[cfg(unix)]
    {
        let status = Command::new("/bin/kill")
            .arg(format!("-{signal}"))
            .arg(spawned.child.id().to_string())
            .status()
            .expect("running kill");
        assert!(status.success(), "kill -{signal} must succeed");
    }
    #[cfg(not(unix))]
    {
        let _ = signal;
        spawned.child.kill().expect("killing the child");
    }
}

fn wait_exit(spawned: &mut Spawned, timeout: Duration) -> bool {
    let started = Instant::now();
    loop {
        if spawned
            .child
            .try_wait()
            .expect("querying the child")
            .is_some()
        {
            return true;
        }
        if started.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---- the startup failure matrix: exact stderr lines, exit 1 -------------------

fn run_failure(args: &[&str]) -> (String, i32) {
    let output = Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("running the hub binary");
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    (stderr, output.status.code().unwrap_or(-1))
}

#[test]
fn missing_data_file_fails_fast() {
    let (stderr, code) = run_failure(&["--port", "0", "--secret", "x"]);
    assert_eq!(
        stderr,
        "Hub failed to start: --dataFile or TOKEN_MONITOR_DATA_FILE must name the data file"
    );
    assert_eq!(code, 1);
}

#[test]
fn bare_persist_interval_fails_fast() {
    let (stderr, code) = run_failure(&["--persistIntervalMs", "--dataFile", "/tmp/x.json"]);
    assert_eq!(
        stderr,
        "Hub failed to start: --persistIntervalMs requires a numeric value"
    );
    assert_eq!(code, 1);
}

#[test]
fn blank_persist_interval_fails_fast() {
    let (stderr, code) = run_failure(&["--persistIntervalMs=", "--dataFile", "/tmp/x.json"]);
    assert_eq!(
        stderr,
        "Hub failed to start: --persistIntervalMs requires a numeric value"
    );
    assert_eq!(code, 1);
}

#[test]
fn out_of_range_persist_interval_is_a_range_error() {
    let (stderr, code) = run_failure(&["--persistIntervalMs", "abc", "--dataFile", "/tmp/x.json"]);
    assert_eq!(
        stderr,
        "persistIntervalMs must be a finite number between 0 and 2147483647 milliseconds"
    );
    assert_eq!(code, 1);
}

#[test]
fn bad_ports_fail_with_the_node_message() {
    for (port, printed) in [("70000", "70000"), ("17321.5", "17321.5"), ("abc", "NaN")] {
        let (stderr, code) = run_failure(&["--port", port, "--dataFile", "/tmp/x.json"]);
        assert_eq!(
            stderr,
            format!(
                "Hub failed to start: options.port should be >= 0 and < 65536. Received type number ({printed})."
            ),
            "port {port}"
        );
        assert_eq!(code, 1, "port {port}");
    }
}
