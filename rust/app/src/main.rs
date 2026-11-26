mod hub;
mod original;
mod units;

use std::net::SocketAddr;

use axum::serve::ListenerExt;
use original::shutdown_signal;

#[tokio::main]
async fn main() {
    original::report_fallbacks();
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
        let _ = hub::store::persist_now(&mut store, &config.data_file);
    }
    hub::init(hub::Hub {
        shell: hub::shell::Shell {
            baselines: hub::store::UploadBaselines::new(),
            fixed_range_uploads: hub::store::FixedRangeUploads::new(),
            sse: hub::sse::SseState::default(),
        },
        server_titles_enabled,
        store,
        config,
    });
    let original = original::Original::start().await;
    original::install(&original);
    let app = units::router().with_state(original.clone());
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
        // `stop()` ends every SSE stream (server.js:755-758) so open
        // subscriptions cannot hold the process alive while it drains.
        hub::with(hub::sse::close_all);
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .expect("serving");
    original.stop();
}
