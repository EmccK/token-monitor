use std::io::Read;
use std::net::TcpListener;
use std::process::{Command, Stdio};

fn core() -> Command {
    Command::new(env!("CARGO_BIN_EXE_token-monitor-core"))
}

fn data_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("tm-core-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The agent carries the hub secret, so it must never start against a port some
/// other process is holding: the hub's own bind has to be what gates it.
#[test]
fn a_port_held_by_someone_else_fails_the_hub_and_never_starts_the_agent() {
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let dir = data_dir("port-held");
    let mut child = core()
        .args([
            "--data-dir",
            dir.to_str().unwrap(),
            "--port",
            &port.to_string(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let status = child.wait().unwrap();
    let (mut stdout, mut stderr) = (String::new(), String::new());
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(!status.success(), "stdout: {stdout}\nstderr: {stderr}");
    assert!(stderr.contains("EADDRINUSE"), "stderr: {stderr}");
    assert!(
        !stdout.contains("agent") && !stdout.contains("ready"),
        "the agent must not start when the hub could not bind: {stdout}"
    );
    assert!(!dir.join("agent.pid").exists());
    let _ = std::fs::remove_dir_all(dir);
}
