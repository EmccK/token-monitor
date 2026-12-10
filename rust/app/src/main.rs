#[tokio::main]
async fn main() {
    server::report_fallbacks();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let config = server::hub::config_from_argv(&argv);
    if let Err(message) = server::serve(config, server::shutdown_signal()).await {
        eprintln!("{message}");
        std::process::exit(1);
    }
}
