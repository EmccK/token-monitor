//! Matrix entry error paths: `--once --hub` against a hub that rejects every
//! request with HTTP 500. Compared: exit codes, request sequences (attempt
//! counts are wire-visible behavior) and the persistent state trees — which
//! files each side writes despite delivery failure.

mod harness;

use harness::*;

fn once_args(hub: &str) -> Vec<String> {
    vec![
        String::from("--once"),
        String::from("--hub"),
        String::from(hub),
        String::from("--clients"),
        String::from("claude"),
        String::from("--history"),
        String::from("0"),
        String::from("--limits=0"),
    ]
}

fn claude_fixture(fixture: &Fixture) {
    fixture.write(
        ".claude/projects/testproj/session1.jsonl",
        r#"{"type":"assistant","timestamp":"2026-12-01T10:00:00.000Z","sessionId":"sess-1","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
"#,
    );
}

#[test]
fn hub_rejection_behavior_matches_node() {
    let fixture = Fixture::new("error-hub500");
    claude_fixture(&fixture);
    let run_start_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;

    let js_hub = HubRecorder::start_with_status(500);
    let js_run = run_js_agent(&fixture, &once_args(&js_hub.url));
    let js_requests = js_hub.finish();

    let rs_hub = HubRecorder::start_with_status(500);
    let rs_run = run_rust_agent(&fixture, &once_args(&rs_hub.url));
    let rs_requests = rs_hub.finish();

    let mut failures = Vec::new();
    // Degenerate-coverage guard: the comparison is only meaningful if both
    // sides actually attempted delivery against the rejecting hub.
    if js_requests.is_empty() || rs_requests.is_empty() {
        failures.push(format!(
            "vacuous coverage: js attempts={} rust attempts={}",
            js_requests.len(),
            rs_requests.len()
        ));
    }
    if js_run.exit_code != rs_run.exit_code {
        failures.push(format!(
            "exit code: js={:?} rust={:?}",
            js_run.exit_code, rs_run.exit_code
        ));
    }
    let report = diff_request_sequences(&js_requests, &rs_requests, run_start_ms);
    failures.extend(report.diffs.iter().map(|line| format!("wire: {line}")));
    let state_report = diff_state_trees(&fixture.shared_js, &fixture.shared_rs, run_start_ms);
    failures.extend(
        state_report
            .diffs
            .iter()
            .map(|line| format!("state: {line}")),
    );
    if !failures.is_empty() {
        let js_shape: Vec<String> = js_requests
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect();
        let rs_shape: Vec<String> = rs_requests
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect();
        eprintln!("js exit={:?} stderr: {}", js_run.exit_code, js_run.stderr);
        eprintln!("rust exit={:?} stderr: {}", rs_run.exit_code, rs_run.stderr);
        fixture.cleanup();
        panic!(
            "error path diff:\n{}\njs={js_shape:?}\nrust={rs_shape:?}",
            failures.join("\n")
        );
    }
    fixture.cleanup();
}
