//! NetChronicle server binary.
//!
//! ```text
//! netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080
//! netchronicle info  --data-dir ./nc-data
//! netchronicle demo
//! ```
//!
//! Every flag also has an environment variable (see config.rs), so the binary
//! deploys into a container without an entrypoint script.

use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};
use nc_core::graph::wal::SyncMode;
use nc_server::config::ServerConfig;
use nc_server::state::AppState;
use nc_server::{api, demo, workers};

#[derive(Parser, Debug)]
#[command(
    name = "netchronicle",
    version,
    about = "Temporal property graph database for infrastructure observability"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Data directory (overrides NC_DATA_DIR).
    #[arg(long, env = "NC_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the HTTP server and the worker runtime.
    Serve {
        /// Listen address.
        #[arg(long, env = "NC_BIND", default_value = "127.0.0.1:8080")]
        bind: String,
        /// Disable periodic background workers; manual job runs then execute
        /// synchronously inside the HTTP request.
        #[arg(long)]
        no_workers: bool,
        /// fsync every commit batch.
        #[arg(long)]
        sync_wal: bool,
        /// Versions between two anchors.
        #[arg(long, default_value_t = 8)]
        anchor_stride: u32,
    },
    /// Print the resolved configuration and the state of the data directory.
    Info,
    /// Ingest the built-in demo topology, then exit. Useful as a smoke test.
    Demo {
        /// Number of 30 second windows to generate.
        #[arg(long, default_value_t = 20)]
        windows: usize,
    },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("NC_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main())
}

async fn async_main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let mut cfg = ServerConfig::from_env();
    if let Some(d) = cli.data_dir.clone() {
        cfg.data_dir = d;
    }

    match cli.command.unwrap_or(Command::Serve {
        bind: cfg.bind.clone(),
        no_workers: false,
        sync_wal: false,
        anchor_stride: cfg.anchor_stride,
    }) {
        Command::Serve {
            bind,
            no_workers,
            sync_wal,
            anchor_stride,
        } => {
            cfg.bind = bind;
            cfg.anchor_stride = anchor_stride.max(1);
            if sync_wal {
                cfg.wal_sync = SyncMode::Always;
            }
            if no_workers {
                cfg.workers = false;
            }
            serve(cfg).await
        }
        Command::Info => {
            let state = AppState::open(cfg.clone()).context("opening data directory")?;
            let stats = state.db.stats();
            let payload = serde_json::json!({
                "config": {
                    "data_dir": cfg.data_dir,
                    "bind": cfg.bind,
                    "anchor_stride": cfg.anchor_stride,
                    "wal_sync": format!("{:?}", cfg.wal_sync).to_lowercase(),
                    "workers": cfg.workers,
                },
                "stats": {
                    "entities": stats.entities,
                    "relations": stats.relations,
                    "versions": stats.versions,
                    "commit_seq": stats.commit_seq,
                    "series": stats.series,
                    "segments": stats.segments,
                    "points_ingested_since_start": stats.total_points,
                }
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            Ok(())
        }
        Command::Demo { windows } => demo::run(cfg, windows),
    }
}

async fn serve(cfg: ServerConfig) -> anyhow::Result<()> {
    let state = AppState::open(cfg.clone()).context("opening data directory")?;

    let router = api::router(state.clone());
    let addr: std::net::SocketAddr = cfg.bind.parse().context("parsing --bind")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .context("binding")?;
    let actual = listener.local_addr().unwrap_or(addr);

    let worker_handle = if cfg.workers {
        Some(workers::spawn(state.clone()))
    } else {
        tracing::warn!(
            "background workers disabled; manual job runs execute synchronously and metrics stay buffered until a manual flush or graceful shutdown"
        );
        None
    };

    tracing::info!(
        data_dir = %cfg.data_dir.display(),
        addr = %actual,
        workers = cfg.workers,
        "netchronicle listening"
    );
    println!("netchronicle listening on http://{actual}");

    let serve_result = axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    // Stop claiming new jobs and let in-flight runs finish before the final
    // flush/checkpoint, so shutdown never races a running metrics.flush or
    // graph.checkpoint. The scheduler lease is released last.
    state.request_shutdown();
    if let Some(handle) = worker_handle {
        if let Err(err) = handle.await {
            tracing::warn!(error = %err, "worker runtime join failed");
        }
    }

    if let Err(err) = state.db.flush_metrics() {
        tracing::warn!(error = %err, "shutdown metric flush failed");
    }
    if let Err(err) = state.db.checkpoint_graph() {
        tracing::warn!(error = %err, "shutdown graph checkpoint failed");
    }
    if let Err(err) = state.db.sync_wal() {
        tracing::warn!(error = %err, "shutdown WAL sync failed");
    }
    let _ = state.scheduler.release_lease("scheduler", &state.worker_id);
    serve_result.context("serving")?;
    tracing::info!("netchronicle stopped");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut s) = signal(SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
