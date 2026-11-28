use std::collections::HashMap;
use std::path::Path;

use token_monitor_agent::watchhost::WatchHost;
use token_monitor_agent::watchsetup::{
    WATCH_POLLING_ENTRY_LIMIT, WatchSetupOutcome, plan_watch_setup,
};

fn setup_for(home: &Path) -> Box<token_monitor_agent::watchsetup::WatchSetup> {
    let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
    let outcome = plan_watch_setup(
        "claude",
        &env,
        &home.to_string_lossy(),
        if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        },
        false,
        false,
        WATCH_POLLING_ENTRY_LIMIT,
    )
    .unwrap();
    let WatchSetupOutcome::Ready(setup) = outcome else {
        panic!("expected ready watch setup");
    };
    setup
}

#[tokio::test]
async fn process_host_forwards_events_and_confirms_termination() {
    let base = std::env::temp_dir().join(format!("tm-watchhost-it-{}", std::process::id()));
    let home = base.join("home");
    let projects = home.join(".claude/projects");
    std::fs::create_dir_all(&projects).unwrap();
    let setup = setup_for(&home);
    eprintln!(
        "setup dirs={:?} entries={}",
        setup.dirs,
        setup.policy.entries.len()
    );
    eprintln!(
        "config={}",
        serde_json::json!({
            "dirs": setup.dirs,
            "entries": token_monitor_agent::watchpolicy::watch_policy_entries_to_wire(&setup.policy.entries),
            "usePolling": setup.use_polling,
        })
    );
    let executable = Path::new(env!("CARGO_BIN_EXE_token-monitor-agent"));
    let mut host = WatchHost::start_with_executable(&setup, executable)
        .await
        .unwrap();

    let transcript = projects.join("session.jsonl");
    std::fs::write(&transcript, "{}\n").unwrap();
    let expected = transcript.to_string_lossy().into_owned();
    let mut saw_event = false;
    for _ in 0..4 {
        let (events, errors) =
            tokio::time::timeout(std::time::Duration::from_secs(5), host.next_batch())
                .await
                .expect("watch worker event timeout")
                .expect("watch worker closed");
        assert!(errors.is_empty(), "unexpected worker errors: {errors:?}");
        if events.iter().any(|event| event.path == expected) {
            saw_event = true;
            break;
        }
    }
    assert!(saw_event, "worker did not forward transcript event");
    assert!(host.terminate().await);
    let _ = std::fs::remove_dir_all(base);
}

fn copilot_setup_for(
    home: &Path,
    exporter: &Path,
) -> Box<token_monitor_agent::watchsetup::WatchSetup> {
    let env = HashMap::from([
        (String::from("HOME"), home.to_string_lossy().into_owned()),
        (
            String::from("COPILOT_OTEL_FILE_EXPORTER_PATH"),
            exporter.to_string_lossy().into_owned(),
        ),
    ]);
    let outcome = plan_watch_setup(
        "copilot",
        &env,
        &home.to_string_lossy(),
        if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        },
        false,
        false,
        WATCH_POLLING_ENTRY_LIMIT,
    )
    .unwrap();
    let WatchSetupOutcome::Ready(setup) = outcome else {
        panic!("expected ready watch setup");
    };
    setup
}

#[tokio::test]
async fn process_host_forwards_unlinked_copilot_exporter_identity() {
    let base = std::env::temp_dir().join(format!("tm-watchhost-export-{}", std::process::id()));
    let home = base.join("home");
    let export_dir = home.join("exports");
    std::fs::create_dir_all(&export_dir).unwrap();
    let exporter = export_dir.join("otel.jsonl");
    let setup = copilot_setup_for(&home, &exporter);
    let canonical = setup
        .policy
        .copilot_exporter
        .as_ref()
        .expect("copilot exporter matcher")
        .canonical_file()
        .to_string();
    let executable = Path::new(env!("CARGO_BIN_EXE_token-monitor-agent"));
    let mut host = WatchHost::start_with_executable(&setup, executable)
        .await
        .unwrap();

    std::fs::write(
        &exporter, "{}
",
    )
    .unwrap();
    let mut saw_add = false;
    for _ in 0..4 {
        let (events, errors) =
            tokio::time::timeout(std::time::Duration::from_secs(5), host.next_batch())
                .await
                .expect("exporter add timeout")
                .expect("watch worker closed");
        assert!(errors.is_empty(), "unexpected worker errors: {errors:?}");
        if events
            .iter()
            .any(|event| event.path == exporter.to_string_lossy() || event.path == canonical)
        {
            saw_add = true;
            break;
        }
    }
    assert!(saw_add, "worker did not observe exporter creation");

    std::fs::remove_file(&exporter).unwrap();
    let mut unlink_identity = None;
    for _ in 0..4 {
        let (events, errors) =
            tokio::time::timeout(std::time::Duration::from_secs(5), host.next_batch())
                .await
                .expect("exporter unlink timeout")
                .expect("watch worker closed");
        assert!(errors.is_empty(), "unexpected worker errors: {errors:?}");
        if let Some(event) = events
            .iter()
            .find(|event| event.kind == token_monitor_agent::watchruntime::WatchEventKind::Unlink)
        {
            unlink_identity = event.unlinked_exporter.clone();
            break;
        }
    }
    assert_eq!(unlink_identity, Some(canonical));
    assert!(host.terminate().await);
    let _ = std::fs::remove_dir_all(base);
}
