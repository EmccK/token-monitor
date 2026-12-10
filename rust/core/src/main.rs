//! Hub and headless agent in one process. A UI shell (Electron, Tauri, native)
//! only has to spawn this binary, wait for the hub port and kill it on quit.
//!
//! Settings come from the desktop app's `settings.json` / `credentials.json`,
//! translated into the argv and environment the standalone hub and agent take,
//! so both keep their own configuration code. Changing settings takes effect on
//! the next start. Nothing here restarts a failed part silently: if the hub or
//! the agent ends, the process ends with a non-zero status and the shell decides.

mod settings;

use std::collections::HashMap;
use std::process::ExitCode;

use token_monitor_agent::cancellation::CancellationToken;

fn stop_signal() -> impl std::future::Future<Output = ()> + Send + 'static {
    #[cfg(unix)]
    async fn wait() {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigint = signal(SignalKind::interrupt()).expect("installing SIGINT handler");
        let mut sigterm = signal(SignalKind::terminate()).expect("installing SIGTERM handler");
        let mut sighup = signal(SignalKind::hangup()).expect("installing SIGHUP handler");
        tokio::select! {
            _ = sigint.recv() => {}
            _ = sigterm.recv() => {}
            _ = sighup.recv() => {}
        }
    }
    #[cfg(not(unix))]
    async fn wait() {
        tokio::signal::ctrl_c()
            .await
            .expect("installing Ctrl-C handler");
    }
    wait()
}

#[tokio::main]
async fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    // The agent re-executes the running binary as its filesystem watcher.
    if argv.first().map(String::as_str) == Some(token_monitor_agent::watchhost::WATCH_WORKER_ARG) {
        return match token_monitor_agent::watchhost::run_worker().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Token Monitor watch worker failed: {error}");
                ExitCode::FAILURE
            }
        };
    }
    match run(&argv).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// Resolves when the process that spawned us is gone. A shell that crashes
/// cannot send SIGTERM, and a core left behind would hold the hub port against
/// the next launch. Off unless the shell asks for it: under launchd or a
/// terminal the parent is not the owner of our lifetime.
#[cfg(unix)]
async fn parent_gone() {
    // SAFETY: getppid has no preconditions.
    let original = unsafe { libc_getppid() };
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // SAFETY: as above.
        if unsafe { libc_getppid() } != original {
            return;
        }
    }
}

#[cfg(not(unix))]
async fn parent_gone() {
    std::future::pending::<()>().await
}

#[cfg(unix)]
unsafe extern "C" {
    #[link_name = "getppid"]
    fn libc_getppid() -> i32;
}

async fn run(argv: &[String]) -> Result<(), String> {
    let exit_with_parent = argv.iter().any(|arg| arg == "--exit-with-parent");
    token_monitor_agent::dotenv::load_dotenv();
    let process_env: HashMap<String, String> = std::env::vars().collect();
    let plan = settings::plan(argv, &process_env)?;

    // The hub and the agent get their own stop triggers so the agent can drain
    // its last upload into a hub that is still serving.
    let agent_stop = CancellationToken::default();
    let hub_stop = CancellationToken::default();
    let hub_config = server::hub::config_from_argv(&plan.hub_argv);
    let port = hub_config.port;
    let hub_gate = hub_stop.clone();
    let (hub_ready, hub_bound) = tokio::sync::oneshot::channel();
    let mut hub = tokio::spawn(server::serve_with_ready(
        hub_config,
        async move { hub_gate.cancelled().await },
        Some(hub_ready),
    ));
    // The agent starts only once this process owns the port; a dropped sender
    // means the hub failed to start, and its own message says why.
    if hub_bound.await.is_err() {
        return Err(match hub.await {
            Ok(Err(message)) => message,
            other => format!("hub did not start: {other:?}"),
        });
    }

    let agent_config =
        token_monitor_agent::config::config_from(&plan.agent_argv, &plan.agent_env, &plan.hostname);
    let _pid_guard = token_monitor_agent::pid::PidFileGuard::register(
        &token_monitor_agent::paths::pid_file_path(&plan.data_dir),
    )
    .map_err(|error| format!("Token Monitor core failed to write pid file: {error}"))?;
    let agent_cancel = agent_stop.clone();
    let mut agent = tokio::spawn({
        let env = plan.agent_env.clone();
        let data_dir = plan.data_dir.clone();
        let hostname = plan.hostname.clone();
        let home = plan.home.clone();
        let platform = plan.platform;
        async move {
            token_monitor_agent::continuous::run_continuous_until(
                &agent_config,
                &env,
                &data_dir,
                &hostname,
                &home,
                platform,
                &agent_cancel,
            )
            .await
        }
    });

    println!(
        "Token Monitor core ready: hub 127.0.0.1:{port}, device {}",
        plan.device_id
    );
    let mut failure = None;
    tokio::select! {
        _ = stop_signal() => {}
        _ = async {
            if exit_with_parent { parent_gone().await } else { std::future::pending::<()>().await }
        } => {}
        result = &mut hub => {
            failure = Some(format!("hub stopped unexpectedly: {}", describe(result)));
        }
        result = &mut agent => {
            failure = Some(format!("agent stopped unexpectedly: {}", describe(result)));
        }
    }
    agent_stop.cancel();
    if (failure.is_none() || !agent.is_finished())
        && let Err(error) = agent
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result)
    {
        failure.get_or_insert(format!("agent failed while stopping: {error}"));
    }
    hub_stop.cancel();
    if !hub.is_finished()
        && let Err(error) = hub
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result)
    {
        failure.get_or_insert(format!("hub failed while stopping: {error}"));
    }
    failure.map_or(Ok(()), Err)
}

fn describe(result: Result<Result<(), String>, tokio::task::JoinError>) -> String {
    match result {
        Ok(Ok(())) => String::from("exited"),
        Ok(Err(message)) => message,
        Err(error) => error.to_string(),
    }
}
