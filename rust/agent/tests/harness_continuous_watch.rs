//! Matrix entry continuous+watch: both agents run in continuous mode against
//! fake hub sinks. After the first ingest lands, the fixture session file is
//! appended to trigger a watch event; the comparison covers the request
//! sequence through the watch-driven ingest.

mod harness;

use harness::*;

fn claude_fixture(fixture: &Fixture) {
    fixture.write(
        ".claude/projects/testproj/session1.jsonl",
        r#"{"type":"assistant","timestamp":"2026-12-01T10:00:00.000Z","sessionId":"sess-1","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
"#,
    );
}

fn append_usage(fixture: &Fixture) {
    let path = fixture
        .home
        .join(".claude/projects/testproj/session1.jsonl");
    let mut content = std::fs::read_to_string(&path).unwrap();
    content.push_str(
        r#"{"type":"assistant","timestamp":"2026-12-01T10:05:00.000Z","sessionId":"sess-1","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":200,"output_tokens":80,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
"#,
    );
    std::fs::write(path, content).unwrap();
}

fn continuous_args(hub: &str) -> Vec<String> {
    vec![
        String::from("--hub"),
        String::from(hub),
        String::from("--clients"),
        String::from("claude"),
        String::from("--history"),
        String::from("0"),
        String::from("--limits=0"),
        // Long interval: every ingest after the first must be watch-driven,
        // never a coincidental interval tick.
        String::from("--interval"),
        String::from("3600000"),
        String::from("--watch-debounce"),
        String::from("400"),
    ]
}

/// Drives one agent through startup ingest -> fixture append -> watch ingest,
/// returning the captured request sequence up to the second ingest.
fn drive_continuous(fixture: &Fixture, rust: bool, run_start_ms: i64) -> Vec<CapturedRequest> {
    let hub = HubRecorder::start();
    let mut agent = if rust {
        spawn_rust_agent(fixture, &continuous_args(&hub.url))
    } else {
        spawn_js_agent(fixture, &continuous_args(&hub.url))
    };
    if !wait_for_requests(&hub, 1, 30_000) {
        agent.terminate();
        panic!(
            "{} agent never posted the startup ingest",
            if rust { "rust" } else { "js" }
        );
    }
    // The first ingest hitting the hub does not mean the startup tick has
    // settled: native-range uploads, fixed-range PUTs and title negotiation
    // trail it. A watch event landing mid-tick interleaves with pipeline state
    // in timing-dependent ways — for both agents — which no comparison can
    // align. Wait for a request-quiet window so the append always meets a
    // settled pipeline.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(30_000);
    loop {
        let before = hub.captured_count();
        std::thread::sleep(std::time::Duration::from_millis(800));
        if hub.captured_count() == before {
            break;
        }
        if std::time::Instant::now() > deadline {
            agent.terminate();
            panic!(
                "{} agent startup pipeline never settled",
                if rust { "rust" } else { "js" }
            );
        }
    }
    let startup_count = hub.captured_count();
    append_usage(fixture);
    // Wait for the watch-driven ingest: the hub must see at least one more
    // request beyond the startup burst.
    if !wait_for_requests(&hub, startup_count + 1, 30_000) {
        agent.terminate();
        panic!(
            "{} agent never posted the watch-driven ingest",
            if rust { "rust" } else { "js" }
        );
    }
    // Let the watch burst settle: fixed-range PUTs and title negotiation trail
    // the ingest. A fixed quiet window is simpler than request-shape analysis
    // and identical for both sides.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    agent.terminate();
    let _ = run_start_ms;
    hub.finish()
}

#[test]
fn continuous_watch_request_sequence_matches_node() {
    let fixture = Fixture::new("continuous-watch");
    claude_fixture(&fixture);
    let run_start_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;

    // The agents run sequentially against the same fixture: the append must
    // not accumulate, so the fixture is reset before the rust run.
    let js_requests = drive_continuous(&fixture, false, run_start_ms);
    claude_fixture(&fixture);
    let rs_requests = drive_continuous(&fixture, true, run_start_ms);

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
        panic!("continuous watch diff:\n{diffs}\njs={js_shape:?}\nrust={rs_shape:?}");
    }
    fixture.cleanup();
}
