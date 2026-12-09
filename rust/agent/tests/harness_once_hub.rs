//! Matrix entry `--once --hub`: one claude session fixture, both agents post
//! to a local fake hub sink. The comparison covers the HTTP request sequence
//! (method/path/whitelisted headers/body) in addition to exit behavior.

mod harness;

use harness::*;

fn claude_fixture(fixture: &Fixture) {
    fixture.write(
        ".claude/projects/testproj/session1.jsonl",
        r#"{"type":"assistant","timestamp":"2026-12-01T10:00:00.000Z","sessionId":"sess-1","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
"#,
    );
}

fn once_hub_args(hub: &str) -> Vec<String> {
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

#[test]
fn once_hub_request_sequence_matches_node() {
    let fixture = Fixture::new("once-hub");
    claude_fixture(&fixture);
    let run_start_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;

    let js_hub = HubRecorder::start();
    let js = run_js_agent(&fixture, &once_hub_args(&js_hub.url));
    let js_requests = js_hub.finish();

    let rs_hub = HubRecorder::start();
    let rs = run_rust_agent(&fixture, &once_hub_args(&rs_hub.url));
    let rs_requests = rs_hub.finish();

    assert_eq!(js.exit_code, Some(0), "js agent failed: {}", js.stderr);
    assert_eq!(rs.exit_code, Some(0), "rust agent failed: {}", rs.stderr);
    let report = diff_request_sequences(&js_requests, &rs_requests, run_start_ms);
    if !report.is_clean() {
        let diffs = report.render();
        fixture.cleanup();
        panic!("request sequence diff:\n{diffs}");
    }
    let state_report = diff_state_trees(&fixture.shared_js, &fixture.shared_rs, run_start_ms);
    if !state_report.is_clean() {
        let diffs = state_report.render();
        fixture.cleanup();
        panic!("persistent state tree diff:\n{diffs}");
    }
    fixture.cleanup();
}
