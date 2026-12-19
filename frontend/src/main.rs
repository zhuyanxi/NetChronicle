use netchronicle_console::client::ConsoleState;
use netchronicle_console::{host_is_loopback, router};

#[tokio::main]
async fn main() {
    let oidc = netchronicle_console::oidc::initialize()
        .await
        .unwrap_or_else(|error| {
            eprintln!("login configuration error: {error}");
            std::process::exit(1);
        });
    let state = ConsoleState::from_env();
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".to_string());
    let auth = if state.api.auth_configured() {
        "enabled (NC_API_TOKEN set server-side)"
    } else {
        "disabled"
    };
    eprintln!(
        "NetChronicle Console: http://{host}:{port} (backend {}, bearer auth {})",
        state.api.base_url(),
        auth
    );
    if !oidc && !host_is_loopback(&host) {
        eprintln!(
            "warning: NetChronicle Console is binding to non-loopback host {host:?}. The console has \
             no built-in login: put it behind an authenticated reverse proxy/TLS and keep \
             NC_API_TOKEN only in the console process environment (never in the browser)."
        );
    }

    if let Err(error) = topcoat::start(router(state)).await {
        eprintln!("server error: {error}");
        std::process::exit(1);
    }
}
