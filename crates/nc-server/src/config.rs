//! Process configuration: defaults, environment overrides and CLI flags.
//!
//! Precedence is flag > environment > default. Every knob has a conservative
//! default so \`netchronicle serve\` with no arguments is a working database.

use std::path::PathBuf;
use std::time::Duration;

use nc_core::graph::wal::SyncMode;

/// Everything the process needs to know before it opens the data directory.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Root of the data directory.
    pub data_dir: PathBuf,
    /// Listen address.
    pub bind: String,
    /// Versions between two anchors in a version chain.
    pub anchor_stride: u32,
    /// fsync policy for the graph write-ahead log.
    pub wal_sync: SyncMode,
    /// Change-feed entries kept in memory.
    pub change_ring: usize,
    /// zstd-compress metric segments.
    pub compress_metrics: bool,
    /// Run the background worker runtime.
    pub workers: bool,
    /// Maximum concurrently executing job runs.
    pub worker_concurrency: usize,
    /// Request body ceiling in bytes.
    pub max_body_bytes: usize,
    /// Default page size for list endpoints.
    pub default_limit: usize,
    /// Period of the metric flush job, in seconds.
    pub metrics_flush_secs: i64,
    /// Period of the graph checkpoint job, in seconds.
    pub checkpoint_secs: i64,
    /// Period of the catalog persist job, in seconds.
    pub catalog_persist_secs: i64,
    /// Period of the retention job, in seconds.
    pub retention_secs: i64,
    /// Metric retention horizon in days (0 disables the sweep).
    pub retention_days: i64,
    /// Lease duration the worker runtime holds on the scheduler.
    pub lease_ms: i64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            data_dir: PathBuf::from("./netchronicle-data"),
            bind: "127.0.0.1:8080".to_string(),
            anchor_stride: 8,
            wal_sync: SyncMode::Deferred,
            change_ring: 65_536,
            compress_metrics: true,
            workers: true,
            worker_concurrency: 2,
            max_body_bytes: 32 * 1024 * 1024,
            default_limit: 1_000,
            metrics_flush_secs: 10,
            checkpoint_secs: 60,
            catalog_persist_secs: 30,
            retention_secs: 300,
            retention_days: 7,
            lease_ms: 15_000,
        }
    }
}

fn env_str(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn env_i64(key: &str) -> Option<i64> {
    env_str(key).and_then(|v| v.trim().parse().ok())
}

fn env_u64(key: &str) -> Option<u64> {
    env_str(key).and_then(|v| v.trim().parse().ok())
}

fn env_bool(key: &str) -> Option<bool> {
    env_str(key).map(|v| {
        let v = v.trim().to_ascii_lowercase();
        matches!(v.as_str(), "1" | "true" | "yes" | "on")
    })
}

impl ServerConfig {
    /// Applies environment overrides (\`NC_*\`).
    pub fn from_env() -> Self {
        let mut c = ServerConfig::default();
        if let Some(v) = env_str("NC_DATA_DIR") {
            c.data_dir = PathBuf::from(v);
        }
        if let Some(v) = env_str("NC_BIND") {
            c.bind = v;
        }
        if let Some(v) = env_u64("NC_ANCHOR_STRIDE") {
            c.anchor_stride = v.clamp(1, 1024) as u32;
        }
        if let Some(v) = env_str("NC_WAL_SYNC") {
            c.wal_sync = if v.eq_ignore_ascii_case("always") {
                SyncMode::Always
            } else {
                SyncMode::Deferred
            };
        }
        if let Some(v) = env_u64("NC_CHANGE_RING") {
            c.change_ring = v as usize;
        }
        if let Some(v) = env_bool("NC_COMPRESS_METRICS") {
            c.compress_metrics = v;
        }
        if let Some(v) = env_bool("NC_WORKERS") {
            c.workers = v;
        }
        if let Some(v) = env_u64("NC_WORKER_CONCURRENCY") {
            c.worker_concurrency = (v as usize).max(1);
        }
        if let Some(v) = env_i64("NC_METRICS_FLUSH_SECS") {
            c.metrics_flush_secs = v.max(1);
        }
        if let Some(v) = env_i64("NC_CHECKPOINT_SECS") {
            c.checkpoint_secs = v.max(1);
        }
        if let Some(v) = env_i64("NC_CATALOG_PERSIST_SECS") {
            c.catalog_persist_secs = v.max(1);
        }
        if let Some(v) = env_i64("NC_RETENTION_SECS") {
            c.retention_secs = v.max(1);
        }
        if let Some(v) = env_i64("NC_RETENTION_DAYS") {
            c.retention_days = v.max(0);
        }
        c
    }

    /// Job schedule expressed as (name, kind, period).
    pub fn job_schedule(&self) -> Vec<(&'static str, &'static str, i64)> {
        vec![
            ("metrics.flush", "metrics_flush", self.metrics_flush_secs),
            ("graph.checkpoint", "graph_checkpoint", self.checkpoint_secs),
            (
                "catalog.persist",
                "catalog_persist",
                self.catalog_persist_secs,
            ),
            ("retention.gc", "retention_gc", self.retention_secs),
        ]
    }

    /// Metric retention window as a duration.
    pub fn retention_window(&self) -> Duration {
        Duration::from_secs((self.retention_days.max(0) as u64) * 86_400)
    }
}
