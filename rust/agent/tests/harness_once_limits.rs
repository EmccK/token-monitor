//! Matrix entry `--once --dry-run` with limits enabled: the claude lane falls
//! back to the local CLI (no OAuth credentials, so no network), and the fake
//! `claude` binary both agents invoke prints a fixed usage report. Compared:
//! the full summary JSON including the limits snapshot.

mod harness;

use std::path::PathBuf;

use harness::*;
use serde_json::Value;

fn once_args() -> Vec<String> {
    vec![
        String::from("--once"),
        String::from("--dry-run"),
        String::from("--clients"),
        String::from("claude"),
        String::from("--history"),
        String::from("0"),
    ]
}

fn write_fake_claude(fixture: &Fixture) -> PathBuf {
    let bin = fixture.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cli = bin.join("fake-claude");
    fixture.write(
        ".claude/projects/testproj/session1.jsonl",
        r#"{"type":"assistant","timestamp":"2026-12-01T10:00:00.000Z","sessionId":"sess-1","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
"#,
    );
    std::fs::write(
        &cli,
        r#"#!/bin/sh
if [ "$1" = "auth" ]; then
  printf '{"loggedIn":true}\n'
elif printf '%s' " $* " | grep -q -- ' --version '; then
  printf '2.1.309 (Claude Code)\n'
else
  printf 'Current session\n12%% used\nResets 6pm\nCurrent week (all models)\n34%% left\nResets Jun 19 at 6pm\nAccount: owner@example.com\nOrganization: Example Team\nPlan: Max 20x\n'
fi
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    cli
}

fn run_with_limits(fixture: &Fixture, rust: bool, cli: &std::path::Path) -> AgentRun {
    let args = once_args();
    if rust {
        let env = fixture.env(&fixture.shared_rs);
        let mut env = env;
        env.insert(
            String::from("TOKEN_MONITOR_CLAUDE_COMMAND"),
            cli.to_string_lossy().into_owned(),
        );
        env.insert(
            String::from("TOKEN_MONITOR_LIMIT_PROVIDERS"),
            String::from("claude"),
        );
        run_rust_agent_with_env(fixture, &args, env)
    } else {
        let env = fixture.env(&fixture.shared_js);
        let mut env = env;
        env.insert(
            String::from("TOKEN_MONITOR_CLAUDE_COMMAND"),
            cli.to_string_lossy().into_owned(),
        );
        env.insert(
            String::from("TOKEN_MONITOR_LIMIT_PROVIDERS"),
            String::from("claude"),
        );
        run_js_agent_with_env(fixture, &args, env)
    }
}

#[test]
fn once_dry_run_limits_snapshot_matches_node() {
    let fixture = Fixture::new("once-limits");
    let cli = write_fake_claude(&fixture);
    let run_start_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;

    let js_run = run_with_limits(&fixture, false, &cli);
    let rs_run = run_with_limits(&fixture, true, &cli);

    let js_summary = parse_dry_run_summary(&js_run);
    let rs_summary = parse_dry_run_summary(&rs_run);
    let mut js_norm = js_summary.clone();
    let mut rs_norm = rs_summary.clone();
    normalize(&mut js_norm, run_start_ms);
    normalize(&mut rs_norm, run_start_ms);
    let report = diff_json(&js_norm, &rs_norm);
    if !report.is_clean() {
        eprintln!("js stderr: {}", js_run.stderr);
        eprintln!("rust stderr: {}", rs_run.stderr);
        let diffs = report.render();
        fixture.cleanup();
        panic!("limits summary diff:\n{diffs}");
    }
    // Degenerate-coverage guard: the claude CLI lane must have produced a row.
    let providers: Vec<Value> = js_summary
        .get("limits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let claude_ok = providers.iter().any(|row| {
        row.get("provider").and_then(Value::as_str) == Some("claude")
            && row.get("status").and_then(Value::as_str) == Some("ok")
            && row.get("source").and_then(Value::as_str) == Some("cli")
    });
    if !claude_ok {
        fixture.cleanup();
        panic!(
            "vacuous coverage: no successful claude cli row in js limits snapshot: {}",
            serde_json::to_string(&providers).unwrap()
        );
    }
    fixture.cleanup();
}
