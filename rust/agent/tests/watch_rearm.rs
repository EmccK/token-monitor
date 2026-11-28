//! Continuous-runtime watch acceptance: a stable write that becomes due behind
//! a blocked scan must already have re-armed its debounce. If the runtime only
//! observes watcher input after the scan completes, the next scan starts a full
//! stability+debounce cycle later; the timing gap is large enough to make that
//! regression unambiguous.

#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn fixture_root() -> PathBuf {
    let root = std::env::temp_dir().join(format!("tm-watch-rearm-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("creating the fixture root");
    root.canonicalize().expect("canonical fixture root")
}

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
import os
import sys
import time

LOG_FILE = '__LOG_FILE__'
RELEASE_FILE = '__RELEASE_FILE__'

def now_ms():
    return int(time.time() * 1000)

def log(record):
    with open(LOG_FILE, 'a') as handle:
        handle.write(json.dumps(record) + '\n')

HELP = '''Usage: tokscale [options] [command]

Options:
  --client <clients>  comma separated client filter [possible values: claude]
  --json              output JSON
  --window <spec>     scan window
  -h, --help          display help
'''

def rows():
    today = datetime.date.today().isoformat()
    return [{
        'client': 'claude',
        'sessionId': 'watch-rearm-session',
        'totalTokens': 1000,
        'inputTokens': 500,
        'outputTokens': 250,
        'cacheReadTokens': 0,
        'cacheCreationTokens': 0,
        'costUsd': 0.01,
        'messageCount': 3,
        'model': 'claude-test-model',
        'date': today,
        'startedAt': today + 'T01:00:00.000Z',
        'lastUsedAt': today + 'T02:00:00.000Z',
    }]

def main():
    args = sys.argv[1:]
    if '--help' in args or '-h' in args:
        sys.stdout.write(HELP)
        return
    started = now_ms()
    windowed = '--window' in args
    log({'type': 'start', 'time': started, 'args': args})
    if windowed and not os.path.exists(RELEASE_FILE):
        deadline = time.time() + 20
        while not os.path.exists(RELEASE_FILE) and time.time() < deadline:
            time.sleep(0.02)
    entries = rows()
    if windowed:
        windows = {}
        index = 0
        while index < len(args):
            if args[index] == '--window' and index + 1 < len(args):
                name = args[index + 1].split(':', 1)[0]
                if name:
                    windows[name] = {'entries': entries if name in ('today', 'month', 'allTime') else []}
                index += 2
            else:
                index += 1
        print(json.dumps({'schemaVersion': 1, 'windows': windows}))
    else:
        print(json.dumps({'entries': entries}))
    sys.stdout.flush()
    log({'type': 'end', 'time': now_ms(), 'args': args})

main()
"#;

fn install_fake_tokscale(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = FAKE_TOKSCALE
        .replace(
            "__LOG_FILE__",
            &root.join("scan-log.jsonl").display().to_string(),
        )
        .replace(
            "__RELEASE_FILE__",
            &root.join("release-first-scan").display().to_string(),
        );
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

struct AgentProcess(Child);

impl Drop for AgentProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_scans(log_file: &Path, count: usize, timeout: Duration) -> Vec<serde_json::Value> {
    let started = Instant::now();
    loop {
        let scans = std::fs::read_to_string(log_file)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|record| record.get("type").and_then(|v| v.as_str()) == Some("start"))
            .collect::<Vec<_>>();
        if scans.len() >= count {
            return scans;
        }
        assert!(
            started.elapsed() < timeout,
            "timed out waiting for {count} scan starts; log: {scans:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn end_records(log_file: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(log_file)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|record| record.get("type").and_then(|v| v.as_str()) == Some("end"))
        .collect()
}

#[test]
fn watch_due_during_a_tick_rearms_before_the_tick_finishes() {
    let root = fixture_root();
    install_fake_tokscale(&root);
    let agent = install_agent_copy(&root);
    let home = root.join("agent-home");
    let projects = home.join(".claude").join("projects");
    std::fs::create_dir_all(&projects).unwrap();
    let transcript = projects.join("session.jsonl");
    std::fs::write(&transcript, "{\"type\":\"seed\"}\n").unwrap();

    let child = Command::new(&agent)
        .args([
            "--dry-run",
            "--clients",
            "claude",
            "--history",
            "0",
            "--intervalMs",
            "60000",
            "--watchDebounceMs",
            "600",
        ])
        .current_dir(&home)
        .env("HOME", &home)
        .env("TOKEN_MONITOR_TELEMETRY", "0")
        .env("TOKEN_MONITOR_WATCH_POLLING", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(
            std::fs::File::create(root.join("agent-stdout.log")).unwrap(),
        ))
        .stderr(Stdio::from(
            std::fs::File::create(root.join("agent-stderr.log")).unwrap(),
        ))
        .spawn()
        .expect("spawning the agent");
    let _agent = AgentProcess(child);

    let log_file = root.join("scan-log.jsonl");
    let first = wait_for_scans(&log_file, 1, Duration::from_secs(8)).remove(0);
    let first_start = first.get("time").and_then(|v| v.as_i64()).unwrap();
    assert!(
        first
            .get("args")
            .and_then(|v| v.as_array())
            .is_some_and(|args| args.iter().any(|arg| arg == "--window")),
        "startup scan should be a full window scan: {first:?}"
    );

    while now_ms() < first_start + 100 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap();
    writeln!(file, "{{\"type\":\"change\"}}").unwrap();
    file.sync_all().unwrap();

    while now_ms() < first_start + 4600 {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::write(root.join("release-first-scan"), "release").unwrap();

    let starts = wait_for_scans(&log_file, 2, Duration::from_secs(12));
    let ends = end_records(&log_file);
    assert!(!ends.is_empty(), "the startup scan should have ended");
    let first_end = ends[0].get("time").and_then(|v| v.as_i64()).unwrap();
    let second_start = starts[1].get("time").and_then(|v| v.as_i64()).unwrap();
    let gap = second_start - first_end;
    assert!(
        gap < 1200,
        "watch scan started {gap}ms after the in-flight scan; the debounce was not re-armed while the tick was busy"
    );
    assert!(
        starts[1]
            .get("args")
            .and_then(|v| v.as_array())
            .is_some_and(|args| args.iter().any(|arg| arg == "--today")),
        "watch scan must stay on the today-only exact-delta path: {:?}",
        starts[1]
    );
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
