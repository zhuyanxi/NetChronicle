//! NetChronicle server binary.
//!
//! ```text
//! netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080
//! netchronicle info  --data-dir ./nc-data
//! netchronicle demo
//! ```
//!
//! Every configuration flag also has an environment variable (see
//! [`nc_server::config`]), so the binary deploys into a container without an
//! entrypoint script. Flags beat environment variables, which beat defaults.
//! Invalid `NC_*` configuration is rejected with a non-zero exit and a message
//! naming the offending variable instead of silently falling back.

mod analyze;
mod tenancy;

use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Parser, Subcommand};
use nc_core::graph::wal::SyncMode;
use nc_server::config::{ConfigError, ServerConfig};
use nc_server::state::AppState;
use nc_server::{demo, workers};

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
    #[arg(long, global = true, value_parser = parse_data_dir_arg, value_name = "PATH")]
    data_dir: Option<PathBuf>,

    /// Listen address (overrides NC_BIND).
    #[arg(long, global = true, value_parser = parse_bind_arg, value_name = "ADDR")]
    bind: Option<String>,

    /// Versions between two anchors, 1..=1024 (overrides NC_ANCHOR_STRIDE).
    #[arg(
        long,
        global = true,
        value_parser = clap::value_parser!(u32).range(1..=1024),
        value_name = "N"
    )]
    anchor_stride: Option<u32>,

    /// fsync every commit batch (overrides NC_WAL_SYNC=deferred).
    #[arg(long, global = true)]
    sync_wal: bool,

    /// Disable periodic background workers; manual job runs then execute
    /// synchronously inside the HTTP request (overrides NC_WORKERS=true).
    #[arg(long, global = true)]
    no_workers: bool,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the HTTP server and the worker runtime.
    Serve,
    /// Print the resolved configuration and data-directory state (read-only).
    ///
    /// Read-only by default: `info` reports whether the data directory exists
    /// and is initialized without creating it, opening SQLite, taking the
    /// data-directory lock or writing job rows.
    ///
    /// Pass `--create` to explicitly open the data directory (creating it if
    /// missing), ensure the job rows and print database stats. That writes
    /// `meta.db` / `engine/` and takes the data-directory lock while the
    /// command runs.
    Info {
        /// Open (creating if missing) the data directory and print database
        /// stats. Without this flag `info` is read-only and never touches the
        /// data directory.
        #[arg(long)]
        create: bool,
    },
    /// Ingest the built-in demo topology, then exit. Useful as a smoke test.
    ///
    /// Seeds a fresh data directory only: an existing non-empty directory is
    /// rejected because the demo seed is not idempotent (re-running appends
    /// duplicate versions and history). An empty (or not yet existing)
    /// directory is accepted without `--force`.
    ///
    /// `--force` explicitly opts into appending to a non-empty directory;
    /// re-running with it is not idempotent.
    Demo {
        /// Number of 30 second windows to generate, 1..=1000.
        #[arg(
            long,
            default_value_t = 20,
            value_parser = clap::value_parser!(u64).range(1..=1000),
            value_name = "N"
        )]
        windows: u64,
        /// Append to a non-empty data directory. The demo seed is NOT
        /// idempotent: re-running it duplicates demo data.
        #[arg(long)]
        force: bool,
    },
    /// Seal load-test runs and compare two of them offline.
    ///
    /// Works on files only: it never opens the database or takes its lock.
    Analyze(analyze::AnalyzeArgs),
}

fn main() {
    // NC_LOG is not a ServerConfig field: an invalid tracing filter must not
    // abort startup, but it should be visible instead of silently ignored.
    let (filter, log_warning) = log_filter_from_env();
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        // Keep stdout reserved for machine-readable output (`info` JSON and
        // the demo transcript); operational logs go to stderr.
        .with_writer(std::io::stderr)
        .init();
    if let Some(warning) = log_warning {
        eprintln!("warning: {warning}");
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    if let Err(err) = runtime.block_on(async_main()) {
        // Exit code 2 marks an invalid configuration/usage error; 1 is a
        // runtime failure (I/O, lock, bind, ...).
        let code = if err.downcast_ref::<ConfigError>().is_some() {
            2
        } else {
            1
        };
        eprintln!("error: {err:#}");
        std::process::exit(code);
    }
}

async fn async_main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cfg = resolve_config(&cli, |key| std::env::var(key).ok())?;

    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve(cfg).await,
        Command::Info { create } => info(cfg, create),
        Command::Demo { windows, force } => run_demo(cfg, windows as usize, force),
        Command::Analyze(args) => analyze::run(args, &cfg.data_dir),
    }
}

/// Applies CLI flags over the environment/default configuration.
///
/// Precedence is flag > env > default for every knob. The `lookup` parameter
/// makes the environment source injectable, so unit tests can cover
/// precedence without mutating process-global environment variables. Values
/// from any source are validated; an invalid value is never silently clamped.
fn resolve_config<F>(cli: &Cli, lookup: F) -> Result<ServerConfig, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut cfg = ServerConfig::from_lookup(lookup)?;
    if let Some(data_dir) = &cli.data_dir {
        cfg.data_dir = data_dir.clone();
    }
    if let Some(bind) = &cli.bind {
        cfg.bind = bind.clone();
    }
    if let Some(anchor_stride) = cli.anchor_stride {
        cfg.anchor_stride = anchor_stride;
    }
    if cli.sync_wal {
        cfg.wal_sync = SyncMode::Always;
    }
    if cli.no_workers {
        cfg.workers = false;
    }
    cfg.validate()?;
    Ok(cfg)
}

/// Validates a `--data-dir` flag value before it reaches the config.
fn parse_data_dir_arg(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err("data directory path must not be empty".to_string());
    }
    if raw.contains('\0') {
        return Err("data directory path must not contain a NUL byte".to_string());
    }
    Ok(PathBuf::from(raw))
}

/// Validates a `--bind` flag value; mirrors the env-side `NC_BIND` check.
fn parse_bind_arg(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    trimmed
        .parse::<std::net::SocketAddr>()
        .map(|_| trimmed.to_string())
        .map_err(|err| format!("expected a socket address like 127.0.0.1:8080 ({err})"))
}

/// Parses an `NC_LOG` tracing filter.
///
/// Returns the filter and an optional warning. `NC_LOG` is not part of
/// [`ServerConfig`]: an invalid filter is not fatal, but it is reported on
/// stderr and replaced by the `info` default instead of being ignored.
fn parse_log_filter(raw: Option<&str>) -> (tracing_subscriber::EnvFilter, Option<String>) {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return (tracing_subscriber::EnvFilter::new("info"), None);
    };
    match tracing_subscriber::EnvFilter::try_new(raw) {
        Ok(filter) => (filter, None),
        Err(err) => (
            tracing_subscriber::EnvFilter::new("info"),
            Some(format!(
                "ignoring invalid NC_LOG={raw:?} ({err}); using the default \"info\" filter"
            )),
        ),
    }
}

fn log_filter_from_env() -> (tracing_subscriber::EnvFilter, Option<String>) {
    parse_log_filter(std::env::var("NC_LOG").ok().as_deref())
}

/// True when `data_dir` contains the metadata database written by `open`.
fn data_dir_initialized(data_dir: &Path) -> bool {
    data_dir.is_dir() && data_dir.join("meta.db").is_file()
}

/// Read-only description of the data directory; never creates or locks it.
fn data_dir_indicator(data_dir: &Path) -> serde_json::Value {
    serde_json::json!({
        "path": data_dir.display().to_string(),
        "exists": data_dir.exists(),
        "initialized": data_dir_initialized(data_dir),
    })
}

fn sync_mode_name(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Always => "always",
        SyncMode::Deferred => "deferred",
    }
}

/// All [`ServerConfig`] fields with stable snake_case names.
fn config_json(cfg: &ServerConfig) -> serde_json::Value {
    serde_json::json!({
        "data_dir": cfg.data_dir.display().to_string(),
        "bind": cfg.bind.as_str(),
        "anchor_stride": cfg.anchor_stride,
        "wal_sync": sync_mode_name(cfg.wal_sync),
        "change_ring": cfg.change_ring,
        "compress_metrics": cfg.compress_metrics,
        "workers": cfg.workers,
        "worker_concurrency": cfg.worker_concurrency,
        "max_body_bytes": cfg.max_body_bytes,
        "default_limit": cfg.default_limit,
        "metrics_flush_secs": cfg.metrics_flush_secs,
        "checkpoint_secs": cfg.checkpoint_secs,
        "catalog_persist_secs": cfg.catalog_persist_secs,
        "retention_secs": cfg.retention_secs,
        "retention_days": cfg.retention_days,
        "lease_ms": cfg.lease_ms,
        "auth_enabled": cfg.api_token.is_some(),
        "cors_origins": cfg.cors_origins.clone(),
        "request_timeout_ms": cfg.request_timeout_ms,
        "rate_limit_rps": cfg.rate_limit_rps,
        "rate_limit_burst": cfg.rate_limit_burst,
        "max_in_flight": cfg.max_in_flight,
    })
}

/// Stats printed by `info --create`; field names match the previous `info`.
fn stats_json(stats: &nc_core::DbStats) -> serde_json::Value {
    serde_json::json!({
        "entities": stats.entities,
        "relations": stats.relations,
        "versions": stats.versions,
        "commit_seq": stats.commit_seq,
        "series": stats.series,
        "segments": stats.segments,
        "points_ingested_since_start": stats.total_points,
    })
}

/// Prints resolved configuration and data-directory state.
///
/// Read-only unless `create` is true: the read-only path only calls
/// `exists`/`is_file` on the path and never opens [`AppState`], SQLite or the
/// data-directory lock.
fn info(cfg: ServerConfig, create: bool) -> anyhow::Result<()> {
    if create {
        let state = AppState::open(cfg.clone()).context("opening data directory")?;
        let stats = state.db.stats();
        let payload = serde_json::json!({
            "config": config_json(&cfg),
            "data_dir": data_dir_indicator(&cfg.data_dir),
            "read_only": false,
            "stats": stats_json(&stats),
            "note": "state opened (--create): the data directory, meta.db and job rows were created or updated; the data-directory lock was held for the duration of the command",
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    let payload = serde_json::json!({
        "config": config_json(&cfg),
        "data_dir": data_dir_indicator(&cfg.data_dir),
        "read_only": true,
        "stats": serde_json::Value::Null,
        "note": "read-only: the data directory was not created or opened and no lock was taken; pass --create to open/initialize it and print database stats",
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

/// Rejects a non-empty data directory for `demo` unless `--force` is passed.
///
/// `demo::seed` appends a deterministic topology. Running it against a
/// directory that already holds state is not idempotent (versions, metrics and
/// job history are duplicated), so the default is to refuse; a missing or
/// empty directory is fine. `--force` is the explicit opt-in to append.
fn check_demo_data_dir(data_dir: &Path, force: bool) -> anyhow::Result<()> {
    match std::fs::metadata(data_dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("inspecting data directory {}", data_dir.display()))
        }
        Ok(meta) if !meta.is_dir() => {
            anyhow::bail!(
                "data directory {} exists but is not a directory",
                data_dir.display()
            )
        }
        Ok(_) => {}
    }

    let mut entries = std::fs::read_dir(data_dir)
        .with_context(|| format!("reading data directory {}", data_dir.display()))?;
    let non_empty = match entries.next() {
        Some(Ok(_)) => true,
        Some(Err(err)) => {
            return Err(err)
                .with_context(|| format!("reading data directory {}", data_dir.display()))
        }
        None => false,
    };
    if non_empty && !force {
        anyhow::bail!(
            "data directory {} is not empty: `netchronicle demo` seeds a fresh topology and is not idempotent; pass --force to append to the existing directory (duplicate demo data will be appended)",
            data_dir.display()
        );
    }
    Ok(())
}

fn run_demo(cfg: ServerConfig, windows: usize, force: bool) -> anyhow::Result<()> {
    check_demo_data_dir(&cfg.data_dir, force)?;
    demo::run(cfg, windows)
}

async fn serve(cfg: ServerConfig) -> anyhow::Result<()> {
    let (router, states) = tenancy::open(&cfg)?;
    let addr: std::net::SocketAddr = cfg.bind.parse().context("parsing --bind")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .context("binding")?;
    let actual = listener.local_addr().unwrap_or(addr);

    let worker_handles: Vec<_> = if cfg.workers {
        states.iter().cloned().map(workers::spawn).collect()
    } else {
        tracing::warn!("background workers disabled; manual job runs execute synchronously");
        Vec::new()
    };

    tracing::info!(
        data_dir = %cfg.data_dir.display(),
        addr = %actual,
        workers = cfg.workers,
        auth_enabled = cfg.api_token.is_some() || std::env::var_os("NC_TENANTS_FILE").is_some(),
        cors_enabled = !cfg.cors_origins.is_empty(),
        request_timeout_ms = cfg.request_timeout_ms,
        rate_limit_rps = cfg.rate_limit_rps,
        max_in_flight = cfg.max_in_flight,
        "netchronicle listening"
    );
    println!("netchronicle listening on http://{actual}");

    // ConnectInfo gives the guard middleware the real peer address for the
    // per-IP rate limiter (oneshot tests have no ConnectInfo and use "unknown").
    // The shutdown signal first flips `shutting_down` so readiness probes still
    // in flight observe graceful shutdown; the later call below is idempotent.
    let shutdown_states = states.clone();
    let serve_result = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        for state in shutdown_states {
            state.request_shutdown();
        }
    })
    .await;

    // Stop claiming new jobs and let in-flight runs finish before the final
    // flush/checkpoint, so shutdown never races a running metrics.flush or
    // graph.checkpoint. The scheduler lease is released last.
    for state in &states {
        state.request_shutdown();
    }
    for handle in worker_handles {
        if let Err(err) = handle.await {
            tracing::warn!(error = %err, "worker runtime join failed");
        }
    }

    for state in states {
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
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cli_from(args: &[&str]) -> Cli {
        let mut argv = vec!["netchronicle"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv).expect("CLI should parse")
    }

    /// Runs the pure flag/env/default resolver against an in-memory env.
    fn resolve(args: &[&str], env: &[(&str, &str)]) -> Result<ServerConfig, ConfigError> {
        let cli = cli_from(args);
        resolve_config(&cli, |key| {
            env.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        })
    }

    fn resolved(args: &[&str], env: &[(&str, &str)]) -> ServerConfig {
        resolve(args, env).expect("configuration should resolve")
    }

    #[test]
    fn serve_without_flags_or_env_matches_defaults() {
        assert_eq!(resolved(&["serve"], &[]), ServerConfig::default());
        assert_eq!(resolved(&[], &[]), ServerConfig::default());
    }

    #[test]
    fn config_json_reports_security_fields_without_exposing_the_token() {
        let defaults = config_json(&ServerConfig::default());
        assert_eq!(defaults["auth_enabled"], false);
        assert_eq!(defaults["cors_origins"], json!([]));
        assert_eq!(defaults["request_timeout_ms"], 30_000);
        assert_eq!(defaults["rate_limit_rps"], 0);
        assert_eq!(defaults["rate_limit_burst"], 0);
        assert_eq!(defaults["max_in_flight"], 0);
        assert!(defaults.get("api_token").is_none());

        let cfg = ServerConfig {
            api_token: Some("top-secret-token-value".to_string()),
            cors_origins: vec!["https://console.example".to_string()],
            request_timeout_ms: 1_500,
            rate_limit_rps: 5,
            rate_limit_burst: 10,
            max_in_flight: 3,
            ..ServerConfig::default()
        };
        let value = config_json(&cfg);
        assert_eq!(value["auth_enabled"], true);
        assert_eq!(value["cors_origins"], json!(["https://console.example"]));
        assert_eq!(value["request_timeout_ms"], 1_500);
        assert_eq!(value["rate_limit_rps"], 5);
        assert_eq!(value["rate_limit_burst"], 10);
        assert_eq!(value["max_in_flight"], 3);
        let text = value.to_string();
        assert!(text.contains("\"auth_enabled\":true"), "{text}");
        assert!(!text.contains("top-secret-token-value"), "{text}");
        assert!(!text.contains("api_token"), "{text}");
    }

    #[test]
    fn security_env_values_reach_the_resolved_config() {
        let cfg = resolved(
            &["serve"],
            &[
                ("NC_CORS_ORIGINS", "https://console.example/"),
                ("NC_REQUEST_TIMEOUT_MS", "250"),
                ("NC_RATE_LIMIT_RPS", "3"),
                ("NC_RATE_LIMIT_BURST", "7"),
                ("NC_MAX_IN_FLIGHT", "2"),
            ],
        );
        assert_eq!(cfg.cors_origins, ["https://console.example"]);
        assert_eq!(cfg.request_timeout_ms, 250);
        assert_eq!(cfg.rate_limit_rps, 3);
        assert_eq!(cfg.rate_limit_burst, 7);
        assert_eq!(cfg.max_in_flight, 2);
        assert_eq!(cfg.effective_rate_limit_burst(), 7);
    }

    #[test]
    fn api_token_is_env_only_and_never_echoed_on_invalid_input() {
        let cfg = resolved(&["serve"], &[("NC_API_TOKEN", "  secret-token  ")]);
        assert_eq!(cfg.api_token.as_deref(), Some("secret-token"));
        assert!(
            Cli::try_parse_from(["netchronicle", "serve", "--api-token", "secret-token"]).is_err(),
            "the token is environment-only; no --api-token flag exists"
        );

        let err = resolve(&["serve"], &[("NC_API_TOKEN", "secret with space")])
            .expect_err("a token containing whitespace must be rejected");
        assert_eq!(err.key(), "NC_API_TOKEN");
        let text = err.to_string();
        assert!(!text.contains("secret"), "token must not leak: {text}");
        assert!(text.contains("<redacted>"), "{text}");
    }

    #[test]
    fn no_subcommand_means_serve() {
        let cli = cli_from(&[]);
        assert!(cli.command.is_none());
        let cfg = resolve_config(&cli, |_| None).expect("defaults resolve");
        assert_eq!(cfg, ServerConfig::default());
    }

    #[test]
    fn anchor_stride_precedence_is_flag_then_env_then_default() {
        assert_eq!(resolved(&["serve"], &[]).anchor_stride, 8);
        assert_eq!(
            resolved(&["serve"], &[("NC_ANCHOR_STRIDE", "16")]).anchor_stride,
            16
        );
        assert_eq!(
            resolved(
                &["serve", "--anchor-stride", "32"],
                &[("NC_ANCHOR_STRIDE", "16")]
            )
            .anchor_stride,
            32
        );
        // The configuration flags are global: they work before the subcommand
        // and are echoed by `info` too.
        assert_eq!(
            resolved(
                &["--anchor-stride", "32", "serve"],
                &[("NC_ANCHOR_STRIDE", "16")]
            )
            .anchor_stride,
            32
        );
        assert_eq!(
            resolved(
                &["info", "--anchor-stride", "32"],
                &[("NC_ANCHOR_STRIDE", "16")]
            )
            .anchor_stride,
            32
        );
    }

    #[test]
    fn flags_override_environment_for_every_cli_knob() {
        let env = [
            ("NC_DATA_DIR", "/env/data"),
            ("NC_BIND", "127.0.0.1:1111"),
            ("NC_ANCHOR_STRIDE", "16"),
            ("NC_WAL_SYNC", "deferred"),
            ("NC_WORKERS", "true"),
        ];
        let cfg = resolved(
            &[
                "serve",
                "--data-dir",
                "/flag/data",
                "--bind",
                "127.0.0.1:2222",
                "--anchor-stride",
                "32",
                "--sync-wal",
                "--no-workers",
            ],
            &env,
        );
        assert_eq!(cfg.data_dir, PathBuf::from("/flag/data"));
        assert_eq!(cfg.bind, "127.0.0.1:2222");
        assert_eq!(cfg.anchor_stride, 32);
        assert_eq!(cfg.wal_sync, SyncMode::Always);
        assert!(!cfg.workers);
    }

    #[test]
    fn environment_applies_when_flags_are_absent() {
        let env = [
            ("NC_DATA_DIR", "/env/data"),
            ("NC_BIND", "127.0.0.1:1111"),
            ("NC_ANCHOR_STRIDE", "16"),
            ("NC_WAL_SYNC", "always"),
            ("NC_WORKERS", "false"),
        ];
        let cfg = resolved(&["serve"], &env);
        assert_eq!(cfg.data_dir, PathBuf::from("/env/data"));
        assert_eq!(cfg.bind, "127.0.0.1:1111");
        assert_eq!(cfg.anchor_stride, 16);
        assert_eq!(cfg.wal_sync, SyncMode::Always);
        assert!(!cfg.workers);
        // --no-workers / --sync-wal are one-way switches: without them the
        // environment value wins.
        let cfg = resolved(&["serve"], &[("NC_WORKERS", "true")]);
        assert!(cfg.workers);
        let cfg = resolved(&["serve"], &[("NC_WAL_SYNC", "deferred")]);
        assert_eq!(cfg.wal_sync, SyncMode::Deferred);
    }

    #[test]
    fn invalid_environment_values_fail_resolution() {
        for (key, raw) in [
            ("NC_ANCHOR_STRIDE", "0"),
            ("NC_ANCHOR_STRIDE", "wat"),
            ("NC_WORKERS", "maybe"),
            ("NC_WAL_SYNC", "bogus"),
            ("NC_LEASE_MS", "49"),
        ] {
            let err = resolve(&["serve"], &[(key, raw)]).expect_err("invalid env must fail");
            assert_eq!(err.key(), key);
            assert!(
                err.to_string().contains(raw),
                "error names the value: {err}"
            );
        }
    }

    #[test]
    fn anchor_stride_flag_is_bounded() {
        for bad in ["0", "1025", "nope"] {
            assert!(
                Cli::try_parse_from(["netchronicle", "serve", "--anchor-stride", bad]).is_err(),
                "--anchor-stride {bad} must be rejected"
            );
        }
        for ok in ["1", "8", "1024"] {
            assert!(
                Cli::try_parse_from(["netchronicle", "serve", "--anchor-stride", ok]).is_ok(),
                "--anchor-stride {ok} should parse"
            );
        }
    }

    #[test]
    fn demo_windows_default_is_20_and_force_is_opt_in() {
        let cli = cli_from(&["demo"]);
        match cli.command {
            Some(Command::Demo { windows, force }) => {
                assert_eq!(windows, 20);
                assert!(!force);
            }
            other => panic!("expected demo command, got {other:?}"),
        }
        let cli = cli_from(&["demo", "--windows", "2", "--force"]);
        assert!(matches!(
            cli.command,
            Some(Command::Demo {
                windows: 2,
                force: true
            })
        ));
    }

    #[test]
    fn demo_windows_are_bounded_by_clap() {
        for bad in ["0", "1001", "nope"] {
            let err = Cli::try_parse_from(["netchronicle", "demo", "--windows", bad])
                .expect_err("out-of-range --windows must be rejected");
            assert!(
                err.to_string().contains("--windows"),
                "error should name the flag: {err}"
            );
        }
        // A leading minus is parsed as a flag, but is rejected as well.
        assert!(Cli::try_parse_from(["netchronicle", "demo", "--windows", "-1"]).is_err());
        for ok in ["1", "20", "1000"] {
            assert!(
                Cli::try_parse_from(["netchronicle", "demo", "--windows", ok]).is_ok(),
                "--windows {ok} should parse"
            );
        }
    }

    #[test]
    fn info_create_flag_is_opt_in() {
        let cli = cli_from(&["info"]);
        assert!(matches!(cli.command, Some(Command::Info { create: false })));
        let cli = cli_from(&["info", "--create"]);
        assert!(matches!(cli.command, Some(Command::Info { create: true })));
    }

    #[test]
    fn data_dir_and_bind_flags_are_validated_by_clap() {
        assert!(Cli::try_parse_from(["netchronicle", "info", "--data-dir", "  "]).is_err());
        assert!(
            Cli::try_parse_from(["netchronicle", "serve", "--bind", "localhost:8080"]).is_err()
        );
        assert!(Cli::try_parse_from(["netchronicle", "serve", "--bind", "127.0.0.1:0"]).is_ok());
    }

    #[test]
    fn nc_log_invalid_value_warns_and_falls_back_to_info() {
        let (_, warning) = parse_log_filter(None);
        assert!(warning.is_none());
        let (_, warning) = parse_log_filter(Some("   "));
        assert!(warning.is_none());
        let (_, warning) = parse_log_filter(Some("info,netchronicle=debug"));
        assert!(warning.is_none());

        let (_, warning) = parse_log_filter(Some("bogus=notalevel"));
        let warning = warning.expect("invalid NC_LOG should warn");
        assert!(warning.contains("NC_LOG"), "{warning}");
        assert!(warning.contains("\"info\""), "{warning}");
    }

    #[test]
    fn demo_rejects_non_empty_dirs_unless_forced() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let missing = tmp.path().join("missing");
        assert!(check_demo_data_dir(&missing, false).is_ok());
        assert!(!missing.exists(), "the guard is read-only");

        std::fs::create_dir(&missing).expect("create empty dir");
        assert!(check_demo_data_dir(&missing, false).is_ok());

        std::fs::write(missing.join("state"), b"occupied").expect("write marker");
        let err = check_demo_data_dir(&missing, false)
            .expect_err("non-empty dir must be rejected")
            .to_string();
        assert!(err.contains("not empty"), "{err}");
        assert!(err.contains("--force"), "{err}");
        assert!(check_demo_data_dir(&missing, true).is_ok());

        let file = tmp.path().join("plain-file");
        std::fs::write(&file, b"x").expect("write file");
        assert!(check_demo_data_dir(&file, false).is_err());
        assert!(check_demo_data_dir(&file, true).is_err());
    }
}
