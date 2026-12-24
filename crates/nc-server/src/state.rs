//! Shared application state handed to every request handler.

use std::sync::Arc;

use nc_analysis::store::Store;
use nc_core::{DataDirLock, Database, DbConfig};
use nc_meta::{MetaStore, Scheduler};
use tokio::sync::{watch, Semaphore};

use crate::config::ServerConfig;
use crate::observe::RuntimeObservability;

/// Sealed runs and reports, relative to the data directory.
pub const ANALYSIS_DIR: &str = "analysis";

/// Imports and comparisons that may run at once.
pub const ANALYSIS_CONCURRENCY: usize = 2;

/// Everything a handler needs.
pub struct AppState {
    pub tenant_auth: bool,
    /// The temporal engine.
    pub db: Arc<Database>,
    /// SQLite metadata.
    pub meta: Arc<MetaStore>,
    /// Job scheduler facade.
    pub scheduler: Arc<Scheduler>,
    /// Effective configuration.
    pub config: Arc<ServerConfig>,
    /// Runtime metrics, rate limiter and concurrency limiter.
    pub observe: Arc<RuntimeObservability>,
    /// Slots for memory-heavy analysis writes.
    pub analysis_permits: Arc<Semaphore>,
    /// Identity of this process inside the lease table.
    pub worker_id: String,
    /// Start time in epoch microseconds.
    pub started_at: i64,
    /// Signals background workers to stop claiming and drain in-flight jobs.
    shutdown_tx: watch::Sender<bool>,
    /// Exclusive single-writer lock for the data directory root.
    _data_lock: DataDirLock,
}

impl AppState {
    /// Opens the data directory and wires the three stores together.
    pub fn open(config: ServerConfig) -> anyhow::Result<Arc<AppState>> {
        Self::open_with_tenant_auth(config, false)
    }

    pub fn open_with_tenant_auth(
        config: ServerConfig,
        tenant_auth: bool,
    ) -> anyhow::Result<Arc<AppState>> {
        let data_dir = config.data_dir.clone();
        let data_lock = DataDirLock::acquire(&data_dir, "server")?;
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);

        let meta = Arc::new(MetaStore::open(data_dir.join("meta.db"))?);
        let catalog = nc_meta::as_catalog(meta.clone());

        let db_config = DbConfig {
            anchor_stride: config.anchor_stride,
            change_ring: config.change_ring,
            compress_metrics: config.compress_metrics,
            wal_sync: config.wal_sync,
        };
        let db = Arc::new(Database::open(
            data_dir.join("engine"),
            db_config,
            Some(catalog),
        )?);
        let scheduler = Arc::new(Scheduler::new(meta.clone()));

        for (name, kind, secs) in config.job_schedule() {
            scheduler.ensure_job(name, kind, secs)?;
        }
        // We hold the exclusive data-directory lock, so any lease or running
        // row left behind belongs to a dead predecessor. Make them immediately
        // reclaimable instead of waiting for the old lease deadline.
        let (stale_leases, orphaned_runs) =
            scheduler.recover_after_restart(nc_meta::now_millis())?;
        if stale_leases > 0 || orphaned_runs > 0 {
            tracing::info!(
                stale_leases,
                orphaned_runs,
                "recovered orphaned scheduler state after restart"
            );
        }

        let worker_id = format!(
            "{}-{}",
            std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "host".into()),
            std::process::id()
        );

        let observe = Arc::new(RuntimeObservability::new(&config));
        Ok(Arc::new(AppState {
            tenant_auth,
            db,
            meta,
            scheduler,
            config: Arc::new(config),
            observe,
            analysis_permits: Arc::new(Semaphore::new(ANALYSIS_CONCURRENCY)),
            worker_id,
            started_at: nc_meta::now_millis() * 1000,
            shutdown_tx,
            _data_lock: data_lock,
        }))
    }

    /// Signals background workers to stop claiming and drain in-flight jobs.
    pub fn request_shutdown(&self) {
        self.shutdown_tx.send_replace(true);
    }

    /// True once [`Self::request_shutdown`] has been called.
    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown_tx.borrow()
    }

    /// A receiver that wakes when shutdown is requested.
    pub(crate) fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Store of sealed runs and reports inside this data directory.
    pub fn analysis_store(&self) -> Store {
        Store::new(self.config.data_dir.join(ANALYSIS_DIR))
    }

    /// Path of the exclusive data-directory lock file.
    pub fn lock_path(&self) -> &std::path::Path {
        self._data_lock.path()
    }

    /// Current wall clock in microseconds.
    pub fn now_micros(&self) -> i64 {
        nc_meta::now_millis() * 1000
    }

    /// Whole seconds elapsed since this process opened the data directory.
    pub fn uptime_seconds(&self) -> u64 {
        let now = nc_meta::now_millis() * 1000;
        ((now - self.started_at).max(0) as u64) / 1_000_000
    }

    /// Default page size bounded by the configured maximum.
    pub fn limit(&self, requested: Option<usize>) -> usize {
        requested
            .unwrap_or(self.config.default_limit)
            .clamp(1, 100_000)
    }
}
