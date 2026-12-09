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
                    diff_values(&format!("{path}.{key}"), av, bv, diffs, depth + 1);
                }
            }
            // Key insertion order is part of the byte-level contract.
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
                diff_values(&format!("{path}[{index}]"), av, bv, diffs, depth + 1);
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

pub fn parse_dry_run_summary(run: &AgentRun) -> Value {
    serde_json::from_str(&run.stdout).unwrap_or_else(|error| {
        panic!(
            "agent stdout is not JSON ({error}): {}",
            run.stdout.chars().take(400).collect::<String>()
        )
    })
}
