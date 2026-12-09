//! Matrix entry title sync: `--once --hub --sync-session-titles` against a
//! hub that admits title sync. Compared: the negotiation sequence (journal
//! lock side effects included), the ingest payload carrying
//! sessionTitleSyncGeneration and preserved titles, and the persistent state
//! trees — the cleanup journal is a wire-visible file contract.

mod harness;

use harness::*;

fn claude_fixture(fixture: &Fixture) {
    fixture.write(
        ".claude/projects/testproj/session1.jsonl",
        r#"{"type":"user","timestamp":"2026-12-01T09:59:00.000Z","sessionId":"sess-1","message":{"role":"user","content":"Fix the flaky watch test"}}
{"type":"assistant","timestamp":"2026-12-01T10:00:00.000Z","sessionId":"sess-1","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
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
        String::from("--sync-session-titles"),
    ]
}

#[test]
fn title_sync_negotiation_and_payload_match_node() {
    let fixture = Fixture::new("title-sync");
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
        let js_shape: Vec<String> = js_requests
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect();
        let rs_shape: Vec<String> = rs_requests
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect();
        fixture.cleanup();
        panic!(
            "title sync wire diff:
{diffs}
js={js_shape:?}
rust={rs_shape:?}"
        );
    }
    // Degenerate-coverage guard: the admission PUT must have happened and the
    // ingest must carry the negotiated generation.
    let admitted = js_requests
        .iter()
        .any(|request| request.method == "PUT" && request.path.starts_with("/api/sync/titles/"));
    let generation_uploaded = js_requests.iter().any(|request| {
        request.path.starts_with("/api/ingest")
            && request.body.contains("sessionTitleSyncGeneration")
    });
    if !admitted || !generation_uploaded {
        fixture.cleanup();
        panic!(
            "vacuous coverage: admission PUT seen={admitted} generation uploaded={generation_uploaded}"
        );
    }
    let state_report = diff_state_trees(&fixture.shared_js, &fixture.shared_rs, run_start_ms);
    if !state_report.is_clean() {
        let diffs = state_report.render();
        fixture.cleanup();
        panic!(
            "persistent state tree diff:
{diffs}"
        );
    }
    fixture.cleanup();
}
