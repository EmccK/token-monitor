pub mod hub;
pub mod units;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::serve::ListenerExt;

/// Touches the fallback log so `rust-anything app replay` can tell this build
/// counts its fallbacks — the port answers everything itself, so the file
/// stays empty. (The original-server proxy machinery is gone.)
pub fn report_fallbacks() {
    let Some(path) = std::env::var_os("RUST_ANYTHING_FALLBACK_LOG") else {
        return;
    };
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path);
}

#[cfg(unix)]
pub async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut sigint = signal(SignalKind::interrupt()).expect("installing SIGINT handler");
    let mut sigterm = signal(SignalKind::terminate()).expect("installing SIGTERM handler");
    tokio::select! {
        _ = sigint.recv() => {},
        _ = sigterm.recv() => {},
    }
}

#[cfg(not(unix))]
pub async fn shutdown_signal() {
    tokio::signal::ctrl_c()
        .await
        .expect("installing Ctrl-C handler");
}

/// `server.listen(port, host)`: IP literals bind directly, anything else goes
/// through the resolver like Node's dns.lookup. The first answer wins.
async fn resolve_bind_addr(host: &str, port: u16) -> Result<SocketAddr, String> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let mut addrs = tokio::net::lookup_host(format!("{host}:{port}"))
        .await
        .map_err(|error| error.to_string())?;
    match addrs.next() {
        Some(addr) => Ok(addr),
        None => Err(format!("getaddrinfo ENOTFOUND {host}")),
    }
}

/// libuv's listen-error text for the failures a mistyped or contested bind
/// produces; anything exotic keeps the Rust io error's own words.
fn listen_error_message(error: &std::io::Error, host: &str, port: u16) -> String {
    let translated = match error.kind() {
        std::io::ErrorKind::AddrInUse => Some(("EADDRINUSE", "address already in use")),
        std::io::ErrorKind::AddrNotAvailable => Some(("EADDRNOTAVAIL", "address not available")),
        std::io::ErrorKind::PermissionDenied => Some(("EACCES", "permission denied")),
        _ => None,
    };
    match translated {
        Some((code, text)) => format!("listen {code}: {text} {host}:{port}"),
        None => error.to_string(),
    }
}

/// Runs the hub until `shutdown` resolves, then drains and persists. Startup
/// failures come back as the exact line the standalone binary prints, so a host
/// process can decide what to do instead of the hub exiting underneath it.
/// The hub keeps process-wide state: it can be served once per process.
pub async fn serve(
    config: hub::Config,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    serve_with_ready(config, shutdown, None).await
}

/// `serve`, additionally signalling `ready` once the listener is bound. A host
/// that must not start clients before the hub can take them waits on this
/// instead of probing the port, which any other process could be holding.
pub async fn serve_with_ready(
    config: hub::Config,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    ready: Option<tokio::sync::oneshot::Sender<()>>,
) -> Result<(), String> {
    let port = config.port;
    let bind_host = config.host.clone();
    let mut store = hub::store::load(&config.data_file);
    let server_titles_enabled = config.sync_session_titles;
    if hub::store::startup_cleanup(&mut store, server_titles_enabled) {
        // The startup cleanup persists synchronously, whatever the interval —
        // the debounce timer only exists once requests are being served.
        if let Err(error) = hub::store::persist_now(&mut store, &config.data_file) {
            return Err(format!("Hub failed to start: {error}"));
        }
    }
    let data_file_display = config.data_file.display().to_string();
    let persist_interval_ms = config.persist_interval_ms;
    let secret_required = !config.secret.is_empty();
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
    let addr = match resolve_bind_addr(&bind_host, port).await {
        Ok(addr) => addr,
        Err(message) => return Err(format!("Hub failed to start: {message}")),
    };
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(error) => {
            return Err(format!(
                "Hub failed to start: {}",
                listen_error_message(&error, &bind_host, port)
            ));
        }
    };
    let bound_port = listener
        .local_addr()
        .map(|addr| addr.port())
        .unwrap_or(port);
    println!("Token Monitor hub listening on http://{bind_host}:{bound_port}");
    if let Some(ready) = ready {
        let _ = ready.send(());
    }
    println!("Data file: {data_file_display}");
    println!(
        "Persistence interval: {}ms",
        jssemantics::number_to_string(persist_interval_ms)
    );
    if !secret_required {
        eprintln!(
            "Warning: TOKEN_MONITOR_SECRET is not set, so the hub is bound to {bind_host} (localhost only) to keep account identity off the network. Set a secret to accept connections from other devices."
        );
    }
    let listener = listener.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    // The five-second drain deadline starts when stop() finishes its
    // pre-drain flush, exactly where the original arms `closeAllConnections`.
    let drain_armed = Arc::new(tokio::sync::Notify::new());
    let drain_clock = drain_armed.clone();
    let stop = async move {
        shutdown.await;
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
        drain_clock.notify_one();
    };
    let serve = std::future::IntoFuture::into_future(
        axum::serve(listener, app).with_graceful_shutdown(stop),
    );
    tokio::pin!(serve);
    let deadline = async {
        drain_armed.notified().await;
        tokio::time::sleep(std::time::Duration::from_millis(5000)).await;
    };
    tokio::select! {
        result = &mut serve => {
            result.expect("serving");
        }
        _ = deadline => {
            // SHUTDOWN_DRAIN_TIMEOUT_MS hit: `server.closeAllConnections()` —
            // the drain is abandoned and process teardown drops what is left.
        }
    }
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
        return Err(format!("Hub failed to stop: {error}"));
    }
    Ok(())
}
