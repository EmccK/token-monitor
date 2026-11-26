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
    hub::init(hub::Hub {
        config,
        version: 1,
        devices: std::collections::HashMap::new(),
        subscriptions: serde_json::Value::Null,
        sync_settings: std::collections::HashMap::new(),
        sync_title_policies: std::collections::HashMap::new(),
        fixed_ranges: std::collections::HashMap::new(),
        saved_at: None,
    });
    let original = original::Original::start().await;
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
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("serving");
    original.stop();
}
