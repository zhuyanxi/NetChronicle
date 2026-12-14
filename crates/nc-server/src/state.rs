//! Shared application state handed to every request handler.

use std::sync::Arc;

use nc_core::{Database, DbConfig};
use nc_meta::{MetaStore, Scheduler};

use crate::config::ServerConfig;

/// Everything a handler needs.
pub struct AppState {
    /// The temporal engine.
    pub db: Arc<Database>,
    /// SQLite metadata.
    pub meta: Arc<MetaStore>,
    /// Job scheduler facade.
    pub scheduler: Arc<Scheduler>,
    /// Effective configuration.
    pub config: Arc<ServerConfig>,
    /// Identity of this process inside the lease table.
    pub worker_id: String,
    /// Start time in epoch microseconds.
    pub started_at: i64,
}

impl AppState {
    /// Opens the data directory and wires the three stores together.
    pub fn open(config: ServerConfig) -> anyhow::Result<Arc<AppState>> {
        let data_dir = config.data_dir.clone();
        std::fs::create_dir_all(&data_dir)?;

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

        let worker_id = format!(
            "{}-{}",
            std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "host".into()),
            std::process::id()
        );

        Ok(Arc::new(AppState {
            db,
            meta,
            scheduler,
            config: Arc::new(config),
            worker_id,
            started_at: nc_meta::now_millis() * 1000,
        }))
    }

    /// Current wall clock in microseconds.
    pub fn now_micros(&self) -> i64 {
        nc_meta::now_millis() * 1000
    }

    /// Default page size bounded by the configured maximum.
    pub fn limit(&self, requested: Option<usize>) -> usize {
        requested
            .unwrap_or(self.config.default_limit)
            .clamp(1, 100_000)
    }
}
