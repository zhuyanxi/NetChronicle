use netchronicle_console::client::ConsoleState;
use netchronicle_console::router;

#[tokio::main]
async fn main() {
    let state = ConsoleState::from_env();
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".to_string());
    eprintln!(
        "NetChronicle Console: http://{host}:{port} (backend {})",
        state.api.base_url()
    );

    if let Err(error) = topcoat::start(router(state)).await {
        eprintln!("server error: {error}");
        std::process::exit(1);
    }
}
