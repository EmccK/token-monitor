mod hub;
mod units;

use std::net::SocketAddr;

use axum::serve::ListenerExt;

/// Touches the fallback log so `rust-anything app replay` can tell this build
/// counts its fallbacks — the port answers everything itself, so the file
/// stays empty. (The original-server proxy machinery is gone.)
fn report_fallbacks() {
    let Some(path) = std::env::var_os("RUST_ANYTHING_FALLBACK_LOG") else {
        return;
    };
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path);
}

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut sigint = signal(SignalKind::interrupt()).expect("installing SIGINT handler");
    let mut sigterm = signal(SignalKind::terminate()).expect("installing SIGTERM handler");
    tokio::select! {
        _ = sigint.recv() => {},
        _ = sigterm.recv() => {},
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    tokio::signal::ctrl_c()
        .await
        .expect("installing Ctrl-C handler");
}

#[tokio::main]
async fn main() {
    report_fallbacks();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let config = hub::config_from_argv(&argv);
    let port = if config.port != 17321 {
        config.port
    } else {
        std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(config.port)
    };
    let bind_host = config.host.clone();
    let mut store = hub::store::load(&config.data_file);
    let server_titles_enabled = config.sync_session_titles;
    if hub::store::startup_cleanup(&mut store, server_titles_enabled) {
        // The startup cleanup persists synchronously, whatever the interval —
        // the debounce timer only exists once requests are being served.
        if let Err(error) = hub::store::persist_now(&mut store, &config.data_file) {
            eprintln!("Hub failed to start: {error}");
            std::process::exit(1);
        }
    }
    hub::init(hub::Hub {
        shell: hub::shell::Shell {
            baselines: hub::store::UploadBaselines::new(),
            fixed_range_uploads: hub::store::FixedRangeUploads::new(),
            sse: hub::sse::SseState::default(),
            persist_pending: false,
            persist_timer_armed: None,
            persist_timer_generation: 0,
            stopping: false,
        },
        server_titles_enabled,
        store,
        config,
    });
    let app = units::router();
    let addr: SocketAddr = format!("{bind_host}:{port}")
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], port)));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("binding the port");
    let listener = listener.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    let shutdown = async {
        shutdown_signal().await;
        hub::with(|hub| {
            // `stop()`: cancel the debounce timer, end every SSE stream so open
            // subscriptions cannot hold the process alive, then save
            // acknowledged uploads even if another request never finishes.
            hub.shell.stopping = true;
            hub.shell.persist_timer_armed = None;
            hub::sse::close_all(hub);
            if hub.shell.persist_pending
                && let Err(error) = hub::shell::persist(hub)
            {
                eprintln!("Hub failed to save before draining requests: {error}");
            }
        });
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .expect("serving");
    // Connections have drained: flush uploads whose bodies completed while
    // draining. This one failing rejects `stop()` in the original, so the
    // process exits non-zero here.
    let failed = hub::with(|hub| {
        if !hub.shell.persist_pending {
            return None;
        }
        hub::shell::persist(hub).err()
    });
    if let Some(error) = failed {
        eprintln!("Hub failed to stop: {error}");
        std::process::exit(1);
    }
}
