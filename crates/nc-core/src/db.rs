//! The database facade: data directory layout, recovery and worker entry points.
//!
//! ```text
//! <data-dir>/
//!   graph/
//!     snapshot.ncs        atomically replaced graph snapshot
//!     graph.wal           append-only commit log since the snapshot
//!   metrics/
//!     seg-0000000001.ncm  immutable columnar segments
//!   meta.db               sqlite: catalog, id watermarks, jobs  (owned by nc-meta)
//! ```
//!
//! Recovery is deliberately boring: load the snapshot, replay the log, rebuild
//! the metric catalog, serve. There is no "repair" mode and no partial state -
//! if the snapshot fails its checksum the process refuses to start rather than
//! silently returning an empty graph, because an empty answer during an incident
//! is worse than an error.
//!
//! # What this type is *not*
//!
//! It is not the HTTP server and it is not the job scheduler. Both of those live
//! in `nc-server`; the facade only exposes the operations those layers need, so a
//! binary embedding NetChronicle can drive it directly.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{NcError, NcResult};
use crate::graph::snapshot::GraphSnapshot;
use crate::graph::store::{
    CommitLog, CommitResult, EntityEvent, GraphOp, GraphStore, IdHighWater, IdKind, RelationEvent,
};
use crate::graph::wal::{self, SyncMode, WalWriter};
use crate::metrics::reconcile::{self, ReconciledMetrics};
use crate::metrics::segment::{self, SegmentMeta};
use crate::metrics::sidecar;
use crate::metrics::store::{FlushWrite, MetricIngestResult, MetricSample, MetricStore, Owner};
use crate::model::{now_micros, Tick};
use crate::query::QueryEngine;

/// Catalog row describing one metric segment.
#[derive(Debug, Clone)]
pub struct SegmentRow {
    /// Segment id.
    pub id: u64,
    /// Path relative to the data directory.
    pub path: String,
    /// Earliest timestamp.
    pub start: Tick,
    /// Latest timestamp.
    pub end: Tick,
    /// Series ids contained.
    pub series: Vec<u64>,
    /// File size.
    pub bytes: u64,
}

/// Catalog row describing one series.
#[derive(Debug, Clone)]
pub struct SeriesRow {
    /// Series id.
    pub id: u64,
    /// Owner.
    pub owner: Owner,
    /// Interned metric id.
    pub metric: u32,
}

/// Metadata authority implemented by `nc-meta` (sqlite).
///
/// The engine treats it as the durable home for everything that is *about* the
/// data rather than *the* data: id watermarks, the segment catalog and the
/// metric symbol table.
pub trait Catalog: Send + Sync {
    /// Persists a first-id-that-must-never-be-reused watermark.
    fn reserve_id(&self, kind: IdKind, high_water: u64) -> NcResult<()>;
    /// Reads the persisted watermark (0 when unset).
    fn id_high_water(&self, kind: IdKind) -> NcResult<u64>;
    /// Inserts or replaces a segment row.
    fn save_segment(&self, row: &SegmentRow) -> NcResult<()>;
    /// Publishes new revisions or transfers their ownership during compaction.
    fn publish_segment(
        &self,
        row: &SegmentRow,
        _samples: &[(u64, u32, Vec<crate::metrics::Point>)],
        _sources: &[SegmentMeta],
    ) -> NcResult<Option<u64>> {
        self.save_segment(row)?;
        Ok(None)
    }
    /// Lists every segment row.
    fn load_segments(&self) -> NcResult<Vec<SegmentRow>>;
    /// Deletes a segment row.
    fn delete_segment(&self, id: u64) -> NcResult<()>;
    /// Inserts or replaces series rows.
    fn save_series(&self, rows: &[SeriesRow]) -> NcResult<()>;
    /// Lists every series row.
    fn load_series(&self) -> NcResult<Vec<SeriesRow>>;
    /// Persists the metric name table.
    fn save_symbols(&self, names: &[String]) -> NcResult<()>;
    /// Loads the metric name table.
    fn load_symbols(&self) -> NcResult<Vec<String>>;
    /// Mirrors vertex identities for operational inspection.
    fn save_entities(&self, rows: &[(u64, String, String)]) -> NcResult<()>;
    /// Mirrors edge identities for operational inspection.
    fn save_relations(&self, rows: &[(u64, u64, u64, String)]) -> NcResult<()>;
}

/// Tunables that affect durability and layout.
#[derive(Debug, Clone)]
pub struct DbConfig {
    /// Versions between two anchors inside a chain.
    pub anchor_stride: u32,
    /// How many change-feed entries to retain in memory.
    pub change_ring: usize,
    /// zstd-compress metric segments.
    pub compress_metrics: bool,
    /// fsync policy for the graph write-ahead log.
    pub wal_sync: SyncMode,
}

impl Default for DbConfig {
    fn default() -> Self {
        DbConfig {
            anchor_stride: 8,
            change_ring: 65536,
            compress_metrics: true,
            wal_sync: SyncMode::Deferred,
        }
    }
}

/// Coarse engine counters surfaced by `/v1/stats`.
#[derive(Debug, Clone, Default)]
pub struct DbStats {
    /// Vertices.
    pub entities: usize,
    /// Edges.
    pub relations: usize,
    /// Versions across all chains.
    pub versions: u64,
    /// True Anchor versions (full snapshots); absence markers are excluded.
    pub anchors: u64,
    /// Explicit alias of `anchors`: true full-snapshot versions only.
    pub full_snapshots: u64,
    /// Incremental patch versions.
    pub delta_versions: u64,
    /// Explicit disappearance markers (not full snapshots).
    pub absent_markers: u64,
    /// Current commit sequence.
    pub commit_seq: u64,
    /// Interned graph symbols.
    pub graph_symbols: usize,
    /// Live metric series.
    pub series: usize,
    /// Metric segments on disk.
    pub segments: usize,
    /// Metric points buffered and not yet sealed.
    pub buffered_points: usize,
    /// Metric points accepted by this process (sealed points are counted here too).
    pub total_points: u64,
    /// Bytes held by the graph write-ahead log.
    pub wal_bytes: u64,
    /// Bytes held by metric segments.
    pub segment_bytes: u64,
}

/// Outcome of one graph checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointReport {
    /// Size of the written snapshot in bytes.
    pub bytes: u64,
    /// Commit sequence actually covered by the snapshot.
    pub commit_seq: u64,
    /// Whether the WAL was truncated to its header.
    ///
    /// False when a commit landed after the snapshot was captured; the WAL is
    /// then retained so recovery can replay that commit.
    pub wal_truncated: bool,
}

/// Outcome of the startup metric-store reconciliation.
///
/// The reconciler scans `metrics/*.ncm` and the SQLite segment/series/symbol
/// catalog in both directions. Recoverable orphans are imported; missing,
/// corrupt or unmappable files/rows are quarantined/removed and recorded as
/// issues instead of being silently ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricRecovery {
    /// Segment-looking files inspected in the metrics directory.
    pub scanned_files: usize,
    /// Segment rows present in the catalog before reconciliation.
    pub catalog_segments: usize,
    /// Segments loaded into memory after reconciliation.
    pub valid_segments: usize,
    /// Valid orphan files imported into the catalog and memory.
    pub imported_orphans: usize,
    /// Existing catalog rows whose metadata disagreed with a valid file and were repaired.
    pub repaired_segment_rows: usize,
    /// Dangling catalog rows removed because their segment file was missing.
    pub removed_missing_rows: usize,
    /// Catalog rows removed because the corresponding file was corrupt/unmappable.
    pub removed_corrupt_rows: usize,
    /// Corrupt/unmappable segment files moved aside with a `.corrupt` suffix.
    pub quarantined_files: usize,
    /// Sidecars whose owner/metric metadata was used to rebuild missing rows.
    pub sidecars_recovered: usize,
    /// Orphan sidecars (no segment file) removed at startup.
    pub orphan_sidecars_removed: usize,
    /// Stale `.tmp` files left by an interrupted write and removed at startup.
    pub stale_temps_removed: usize,
    /// Human-readable reconciliation problems. Empty means healthy.
    pub issues: Vec<String>,
}

impl MetricRecovery {
    /// True when reconciliation found no unrecoverable or suspicious state.
    pub fn healthy(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Result of the read-only storage readiness probe.
///
/// [`Database::storage_check`] loads the graph snapshot (an absent snapshot is
/// normal), scans the graph WAL for a torn tail and verifies that every metric
/// segment in the live catalog still has a readable file. The probe is not
/// cached: readiness checks re-read the snapshot and WAL so corruption that
/// appears after startup is still reported. Snapshot/WAL reads are blocking
/// file I/O and scale with the size of those files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageCheck {
    /// True when no issue was found.
    pub ok: bool,
    /// Whether a graph snapshot file is present.
    ///
    /// True for a cleanly loaded snapshot and also for a file that exists but
    /// failed to load (the failure is then listed in [`Self::issues`]).
    pub snapshot_present: bool,
    /// Commit sequence covered by the snapshot when it loaded cleanly.
    pub snapshot_commit_seq: Option<u64>,
    /// Current size of `graph/graph.wal` in bytes.
    pub wal_bytes: u64,
    /// Offset of the end of the last intact WAL frame (`0` if missing/torn header).
    pub wal_valid_bytes: u64,
    /// Number of intact records found in the WAL.
    pub wal_records: usize,
    /// True when the WAL ends with a partial or corrupt frame/header.
    pub wal_truncated_tail: bool,
    /// Number of metric segments listed in the live catalog.
    pub segments: usize,
    /// Segment ids whose file is missing or unreadable.
    pub missing_segments: Vec<u64>,
    /// Human-readable problems; empty when [`Self::ok`].
    pub issues: Vec<String>,
}

struct MetricDirtyState {
    epoch: u64,
    dirty: bool,
}

/// The engine instance.
pub struct Database {
    dir: PathBuf,
    config: DbConfig,
    graph: Arc<GraphStore>,
    metrics: Arc<MetricStore>,
    catalog: Option<Arc<dyn Catalog>>,
    wal: Option<Arc<WalWriter>>,
    /// Set after a metric flush so the catalog worker knows to persist rows.
    dirty_metrics: parking_lot::Mutex<MetricDirtyState>,
    /// Serialises metric flush/catalog/GC operations.
    metric_maintenance: parking_lot::Mutex<()>,
    /// Startup reconciliation result, exposed through `/v1/health`.
    metric_recovery: MetricRecovery,
    /// Serialises in-process checkpoints (worker, manual job, shutdown).
    checkpoint_lock: parking_lot::Mutex<()>,
    /// Exclusive single-writer lock for this engine directory.
    _dir_lock: crate::dir_lock::DataDirLock,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database").field("dir", &self.dir).finish()
    }
}

struct CatalogHighWater(Arc<dyn Catalog>);

impl IdHighWater for CatalogHighWater {
    fn reserve(&self, kind: IdKind, high_water: u64) -> NcResult<()> {
        self.0.reserve_id(kind, high_water)
    }
}

impl Database {
    /// Opens (or creates) a database rooted at `dir`.
    pub fn open(
        dir: impl Into<PathBuf>,
        config: DbConfig,
        catalog: Option<Arc<dyn Catalog>>,
    ) -> NcResult<Self> {
        let dir = dir.into();
        let dir_lock = crate::dir_lock::DataDirLock::acquire(&dir, "engine")?;
        let graph_dir = dir.join("graph");
        let metrics_dir = dir.join("metrics");
        std::fs::create_dir_all(&graph_dir)
            .map_err(|e| NcError::io(graph_dir.display().to_string(), e))?;
        std::fs::create_dir_all(&metrics_dir)
            .map_err(|e| NcError::io(metrics_dir.display().to_string(), e))?;

        let snapshot_path = graph_dir.join("snapshot.ncs");
        let wal_path = graph_dir.join("graph.wal");

        // 1. Snapshot.
        let snapshot = GraphSnapshot::load(&snapshot_path)?;
        let snapshot_seq = snapshot.as_ref().map(|s| s.commit_seq).unwrap_or(0);
        let mut inner = match snapshot {
            Some(s) => s.into_inner(config.anchor_stride),
            None => crate::graph::store::GraphInner::new(),
        };

        // 2. Scan the log, repair a torn tail, then replay it on top of the snapshot.
        let scan = wal::scan(&wal_path)?;
        if scan.truncated_tail {
            let file_bytes = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
            tracing::warn!(
                path = %wal_path.display(),
                valid_bytes = scan.valid_bytes,
                file_bytes,
                "write-ahead log has a torn tail or incomplete header; truncating to the last intact record before replay"
            );
            wal::truncate_valid_prefix(&wal_path, scan.valid_bytes)?;
        }
        let mut replayed = 0u64;
        for record in &scan.records {
            if record.seq <= snapshot_seq {
                continue;
            }
            for (id, name) in &record.symbols {
                inner
                    .restore_symbol(*id, name)
                    .map_err(|err| NcError::Wal {
                        seq: record.seq,
                        msg: err.to_string(),
                    })?;
            }
            for op in &record.ops {
                crate::graph::store::apply_op(
                    &mut inner,
                    op,
                    // The change feed is an in-memory ring for live commits;
                    // WAL replay restores graph state, not the feed. A client
                    // reconnecting after a restart gets `gap: true` for any
                    // cursor before the latest commit boundary.
                    0,
                    config.anchor_stride,
                )?;
            }
            replayed += 1;
        }
        inner.validate_symbols()?;

        // 3. Id watermarks. Derive next ids from the snapshot + replayed graph,
        //    then raise them to the catalog high-water marks when those are
        //    ahead. Ceilings are reset to the resulting next ids so a failed
        //    reservation can never leave a silently advanced ceiling.
        inner.reconcile_id_counters();
        let mut series_high_water = 0u64;
        if let Some(cat) = catalog.as_ref() {
            let e = cat.id_high_water(IdKind::Entity)?;
            let r = cat.id_high_water(IdKind::Relation)?;
            series_high_water = cat.id_high_water(IdKind::Series)?;
            if e > inner.next_entity {
                inner.next_entity = e;
                inner.entity_ceiling = e;
            }
            if r > inner.next_relation {
                inner.next_relation = r;
                inner.relation_ceiling = r;
            }
        }

        let high_water: Option<Arc<dyn IdHighWater>> = catalog
            .as_ref()
            .map(|c| Arc::new(CatalogHighWater(c.clone())) as Arc<dyn IdHighWater>);
        let graph = Arc::new(GraphStore::from_inner(
            inner,
            config.anchor_stride,
            config.change_ring,
            high_water.clone(),
        ));

        // 4. Metric catalog + bidirectional startup reconciliation.
        let metrics = Arc::new(MetricStore::new(
            metrics_dir.clone(),
            high_water,
            config.compress_metrics,
        ));
        let metric_recovery = if let Some(cat) = catalog.as_ref() {
            let symbols = cat.load_symbols()?;
            let series_rows = cat.load_series()?;
            let segment_rows = cat.load_segments()?;
            let reconciled = reconcile::reconcile(
                &dir,
                &metrics_dir,
                cat.as_ref(),
                symbols,
                series_rows,
                segment_rows,
            )?;
            let ReconciledMetrics {
                symbols,
                series,
                segments,
                next_segment_min,
                report,
            } = reconciled;
            metrics.restore_validated(
                symbols,
                series.iter().map(|s| (s.id, s.owner, s.metric)).collect(),
                segments,
                series_high_water,
            )?;
            metrics.advance_next_segment(next_segment_min);
            report
        } else {
            let (report, next_segment_min) = reconcile::reconcile_without_catalog(&metrics_dir)?;
            metrics.advance_next_segment(next_segment_min);
            report
        };
        if metric_recovery.healthy() {
            tracing::info!(
                scanned_files = metric_recovery.scanned_files,
                valid_segments = metric_recovery.valid_segments,
                imported_orphans = metric_recovery.imported_orphans,
                repaired_segment_rows = metric_recovery.repaired_segment_rows,
                removed_missing_rows = metric_recovery.removed_missing_rows,
                removed_corrupt_rows = metric_recovery.removed_corrupt_rows,
                quarantined_files = metric_recovery.quarantined_files,
                sidecars_recovered = metric_recovery.sidecars_recovered,
                orphan_sidecars_removed = metric_recovery.orphan_sidecars_removed,
                stale_temps_removed = metric_recovery.stale_temps_removed,
                "metric store reconciled"
            );
        } else {
            for issue in &metric_recovery.issues {
                tracing::warn!(issue = %issue, "metric store reconciliation issue");
            }
            tracing::warn!(
                scanned_files = metric_recovery.scanned_files,
                valid_segments = metric_recovery.valid_segments,
                imported_orphans = metric_recovery.imported_orphans,
                removed_missing_rows = metric_recovery.removed_missing_rows,
                removed_corrupt_rows = metric_recovery.removed_corrupt_rows,
                quarantined_files = metric_recovery.quarantined_files,
                sidecars_recovered = metric_recovery.sidecars_recovered,
                orphan_sidecars_removed = metric_recovery.orphan_sidecars_removed,
                "metric store reconciled with issues"
            );
        }

        // 5. Write-ahead log.
        let wal = Arc::new(WalWriter::open(&wal_path, config.wal_sync)?);
        graph.attach_log(wal.clone() as Arc<dyn CommitLog>);

        tracing::info!(
            dir = %dir.display(),
            snapshot_seq,
            replayed_batches = replayed,
            entities = graph.stats().entities,
            relations = graph.stats().relations,
            series = metrics.series_count(),
            "netchronicle engine recovered"
        );

        Ok(Database {
            dir,
            config,
            graph,
            metrics,
            catalog,
            wal: Some(wal),
            dirty_metrics: parking_lot::Mutex::new(MetricDirtyState {
                epoch: 0,
                dirty: false,
            }),
            metric_maintenance: parking_lot::Mutex::new(()),
            metric_recovery,
            checkpoint_lock: parking_lot::Mutex::new(()),
            _dir_lock: dir_lock,
        })
    }

    /// Data directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Effective configuration.
    pub fn config(&self) -> &DbConfig {
        &self.config
    }

    /// The topology plane.
    pub fn graph(&self) -> &GraphStore {
        &self.graph
    }

    /// The metric plane.
    pub fn metrics(&self) -> &MetricStore {
        &self.metrics
    }

    /// Startup metric-store reconciliation report.
    pub fn metrics_recovery(&self) -> &MetricRecovery {
        &self.metric_recovery
    }

    /// Read-only storage readiness probe: snapshot, WAL and metric segments.
    ///
    /// * loads `graph/snapshot.ncs` with [`GraphSnapshot::load`] (absent is
    ///   fine; a load error becomes an issue and leaves the commit sequence
    ///   unknown);
    /// * scans `graph/graph.wal` with [`wal::scan`] (a scan error is an issue;
    ///   a torn tail is an issue that includes the valid and file byte counts);
    /// * checks every metric segment in the live catalog has a readable regular
    ///   file, reporting missing ids.
    ///
    /// The WAL is scanned while holding the graph read lock, so a concurrent
    /// commit (which appends under the write lock) is never observed
    /// mid-frame. Segment files are checked while holding the metric
    /// maintenance lock, so a concurrent flush or GC cannot produce a false
    /// "missing segment" result. The method performs blocking file I/O.
    pub fn storage_check(&self) -> StorageCheck {
        let graph_dir = self.dir.join("graph");
        let snapshot_path = graph_dir.join("snapshot.ncs");
        let wal_path = graph_dir.join("graph.wal");
        let mut issues: Vec<String> = Vec::new();

        // Snapshot: an absent file is the normal first-run state. A file that
        // exists but fails to load is reported and leaves the sequence unknown.
        let snapshot_present;
        let mut snapshot_commit_seq = None;
        match GraphSnapshot::load(&snapshot_path) {
            Ok(Some(snapshot)) => {
                snapshot_present = true;
                snapshot_commit_seq = Some(snapshot.commit_seq);
            }
            Ok(None) => snapshot_present = false,
            Err(err) => {
                snapshot_present = snapshot_path.exists();
                issues.push(format!("snapshot check failed: {err}"));
            }
        }

        // WAL: hold the graph read lock across the scan so an in-progress
        // commit (WAL append under the write lock) cannot look like a torn tail.
        let (scan_result, metadata_result) = self.graph.read(|_| {
            (
                wal::scan(&wal_path),
                std::fs::metadata(&wal_path).map(|meta| meta.len()),
            )
        });
        let mut wal_bytes = 0u64;
        match metadata_result {
            Ok(bytes) => wal_bytes = bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => issues.push(format!("WAL metadata check failed: {err}")),
        }
        let mut wal_valid_bytes = 0u64;
        let mut wal_records = 0usize;
        let mut wal_truncated_tail = false;
        match scan_result {
            Ok(scan) => {
                wal_valid_bytes = scan.valid_bytes;
                wal_records = scan.records.len();
                wal_truncated_tail = scan.truncated_tail;
                if scan.truncated_tail {
                    issues.push(format!(
                        "WAL has a torn tail: {} valid bytes of {} file bytes; recovery truncates to the last intact record",
                        scan.valid_bytes, wal_bytes
                    ));
                }
            }
            Err(err) => issues.push(format!("WAL check failed: {err}")),
        }

        // Metric segments: check every segment the live catalog believes in.
        let mut missing_segments = Vec::new();
        let segments;
        {
            let _maintenance = self.metric_maintenance.lock();
            let metas = self.metrics.segments();
            segments = metas.len();
            for meta in &metas {
                match std::fs::metadata(&meta.path) {
                    Ok(metadata) if metadata.is_file() => {}
                    Ok(_) => {
                        missing_segments.push(meta.id);
                        issues.push(format!(
                            "metric segment {} at {} is not a regular file",
                            meta.id,
                            meta.path.display()
                        ));
                    }
                    Err(err) => {
                        missing_segments.push(meta.id);
                        issues.push(format!(
                            "metric segment {} at {} is missing or unreadable: {err}",
                            meta.id,
                            meta.path.display()
                        ));
                    }
                }
            }
        }

        StorageCheck {
            ok: issues.is_empty(),
            snapshot_present,
            snapshot_commit_seq,
            wal_bytes,
            wal_valid_bytes,
            wal_records,
            wal_truncated_tail,
            segments,
            missing_segments,
            issues,
        }
    }

    /// Builds a read-only query engine over this database.
    pub fn query(&self) -> QueryEngine<'_> {
        QueryEngine::new(&self.graph, &self.metrics)
    }

    /// Commits a topology batch.
    pub fn ingest_graph(
        &self,
        entities: &[EntityEvent],
        relations: &[RelationEvent],
    ) -> NcResult<CommitResult> {
        self.graph.commit(entities, relations)
    }

    /// Appends metric samples.
    pub fn ingest_metrics(&self, samples: &[MetricSample]) -> NcResult<MetricIngestResult> {
        let r = self.metrics.ingest(samples)?;
        if r.accepted > 0 {
            let mut state = self.dirty_metrics.lock();
            state.epoch = state.epoch.wrapping_add(1);
            state.dirty = true;
        }
        Ok(r)
    }

    /// Writes a graph snapshot and truncates the log when no newer commit exists.
    ///
    /// Returns the number of bytes the snapshot occupies, or None when there
    /// was nothing to checkpoint. Use [`Self::checkpoint_graph_report`] when
    /// the exact commit sequence covered by the snapshot is needed.
    pub fn checkpoint_graph(&self) -> NcResult<Option<u64>> {
        Ok(self.checkpoint_graph_report()?.map(|report| report.bytes))
    }

    /// Writes a graph snapshot and reports exactly what it covered.
    ///
    /// Checkpoints are single-flight in-process. The snapshot is first written
    /// to a unique temp file, fsynced, renamed into place and the parent
    /// directory is fsynced. Only then is the graph write lock reacquired: if
    /// `commit_seq` still equals the snapshot sequence the WAL is truncated
    /// under that lock; if any commit landed while the snapshot was written,
    /// the WAL is retained for the next checkpoint and for recovery.
    pub fn checkpoint_graph_report(&self) -> NcResult<Option<CheckpointReport>> {
        let _guard = self.checkpoint_lock.lock();
        let snapshot = self.graph.read(GraphSnapshot::capture);
        let commit_seq = snapshot.commit_seq;
        let path = self.dir.join("graph").join("snapshot.ncs");
        let bytes = snapshot.save(&path)?;
        let wal_truncated = self.truncate_wal_after_snapshot(commit_seq)?;
        Ok(Some(CheckpointReport {
            bytes,
            commit_seq,
            wal_truncated,
        }))
    }

    /// Truncates the WAL only if no commit landed after `covered_seq`.
    ///
    /// Detach, truncate and re-attach all happen while the graph write lock is
    /// held, so a concurrent commit either precedes the check (and is in the
    /// snapshot) or waits until the log is attached again. Every failure path
    /// re-attaches the log before returning.
    fn truncate_wal_after_snapshot(&self, covered_seq: u64) -> NcResult<bool> {
        self.graph.write(|g| {
            if g.commit_seq != covered_seq {
                return Ok(false);
            }
            let Some(wal) = self.wal.as_ref() else {
                return Ok(false);
            };
            #[cfg(feature = "test-failpoints")]
            crate::failpoints::hit(crate::failpoints::names::WAL_DETACH_BEFORE)
                .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
            let Some(log) = self.graph.detach_log() else {
                tracing::warn!("commit log was not attached; skipping checkpoint truncation");
                return Ok(false);
            };
            #[cfg(feature = "test-failpoints")]
            if let Err(msg) = crate::failpoints::hit(crate::failpoints::names::WAL_DETACH_AFTER) {
                self.graph.attach_log(log);
                return Err(NcError::Unavailable(format!("injected failure: {msg}")));
            }
            let truncate_result = wal.truncate();
            #[cfg(feature = "test-failpoints")]
            let attach_before = crate::failpoints::hit(crate::failpoints::names::WAL_ATTACH_BEFORE);
            #[cfg(not(feature = "test-failpoints"))]
            let attach_before: Result<(), String> = Ok(());
            self.graph.attach_log(log);
            #[cfg(feature = "test-failpoints")]
            let attach_after = crate::failpoints::hit(crate::failpoints::names::WAL_ATTACH_AFTER);
            #[cfg(not(feature = "test-failpoints"))]
            let attach_after: Result<(), String> = Ok(());
            truncate_result?;
            if let Err(msg) = attach_before {
                return Err(NcError::Unavailable(format!("injected failure: {msg}")));
            }
            if let Err(msg) = attach_after {
                return Err(NcError::Unavailable(format!("injected failure: {msg}")));
            }
            Ok(true)
        })
    }

    /// Seals buffered metric points into a new segment and records it.
    ///
    /// Buffers stay readable and intact until the segment file, its recovery
    /// sidecar, the metric symbols/series rows and the segment row are all
    /// durable. Write order: sidecar → segment file → symbols → series →
    /// segment row → publish in memory → remove sidecar. Any failure before
    /// publication leaves the buffers available for a retry with the same
    /// segment id; a crash after the file exists is recovered from the sidecar
    /// and/or catalog at startup.
    pub fn flush_metrics(&self) -> NcResult<Option<SegmentMeta>> {
        let _maintenance = self.metric_maintenance.lock();
        self.flush_locked().map(|(meta, _)| meta)
    }

    /// Serializes a durable batch with maintenance and returns the catalog revision.
    pub fn ingest_metrics_durable(
        &self,
        samples: &[MetricSample],
    ) -> NcResult<(MetricIngestResult, Option<u64>)> {
        let _maintenance = self.metric_maintenance.lock();
        let result = self.ingest_metrics(samples)?;
        let (_, revision) = self.flush_locked()?;
        Ok((result, revision))
    }

    fn flush_locked(&self) -> NcResult<(Option<SegmentMeta>, Option<u64>)> {
        let _flush_guard = self.metrics.flush_guard();
        let epoch = self.dirty_metrics.lock().epoch;
        let Some(prepared) = self.metrics.prepare_flush()? else {
            self.finish_metric_dirty(epoch);
            return Ok((None, None));
        };

        let segment_id = prepared.segment_id();
        let final_path = segment::segment_path(self.metrics.dir(), segment_id);
        let sidecar_path = sidecar::sidecar_path(&final_path);
        let sidecar_file = self.metrics.sidecar_for(&prepared);
        if let Err(err) = sidecar::write(&sidecar_path, &sidecar_file) {
            sidecar::remove(&sidecar_path);
            return Err(err);
        }

        let meta = match self.metrics.write_flush_file(&prepared) {
            Ok(FlushWrite::Written(meta)) => meta,
            Ok(FlushWrite::PublishedThenFailed { err, .. }) => {
                // The file (and sidecar) are on disk; keep buffers intact so a
                // retry rewrites the same id without duplicating points, and
                // startup can import the file if the process crashes.
                return Err(err);
            }
            Err(err) => {
                if !final_path.is_file() {
                    sidecar::remove(&sidecar_path);
                }
                return Err(err);
            }
        };

        let mut revision = None;
        if let Some(cat) = self.catalog.as_deref() {
            self.persist_metric_metadata(cat)?;
            let row = self.segment_row(&meta);
            revision = cat.publish_segment(&row, &prepared.series, &[])?;
        }

        self.metrics.commit_flush(&prepared, &meta)?;
        sidecar::remove(&sidecar_path);
        self.finish_metric_dirty(epoch);
        MetricStore::after_flush_hook()?;
        Ok((Some(meta), revision))
    }

    fn finish_metric_dirty(&self, epoch: u64) {
        let mut state = self.dirty_metrics.lock();
        if state.epoch == epoch {
            state.dirty = false;
        }
    }

    fn segment_row(&self, meta: &SegmentMeta) -> SegmentRow {
        let rel = meta
            .path
            .strip_prefix(&self.dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| meta.path.to_string_lossy().replace('\\', "/"));
        SegmentRow {
            id: meta.id,
            path: rel,
            start: meta.start,
            end: meta.end,
            series: meta.series.clone(),
            bytes: meta.bytes,
        }
    }

    fn persist_metric_metadata(&self, cat: &dyn Catalog) -> NcResult<()> {
        let (symbols, series) = self.metrics.catalog_snapshot();
        cat.save_symbols(&symbols)?;
        let rows: Vec<SeriesRow> = series
            .into_iter()
            .map(|(id, owner, metric)| SeriesRow { id, owner, metric })
            .collect();
        cat.save_series(&rows)?;
        Ok(())
    }

    /// True when metric catalog rows are waiting to be persisted.
    pub fn metrics_dirty(&self) -> bool {
        self.dirty_metrics.lock().dirty
    }

    /// Persists the metric catalog without sealing a new segment.
    pub fn persist_metric_catalog(&self) -> NcResult<()> {
        let _maintenance = self.metric_maintenance.lock();
        let _flush_guard = self.metrics.flush_guard();
        let epoch = self.dirty_metrics.lock().epoch;
        if let Some(cat) = self.catalog.as_deref() {
            self.persist_metric_metadata(cat)?;
        }
        self.finish_metric_dirty(epoch);
        Ok(())
    }

    /// Replaces a bounded suffix of same-hour segments and returns the source count.
    pub fn compact_metrics(&self) -> NcResult<usize> {
        let _maintenance = self.metric_maintenance.lock();
        let _flush_guard = self.metrics.flush_guard();
        let Some((prepared, sources)) = self.metrics.prepare_compaction()? else {
            return Ok(0);
        };
        let meta = match self.metrics.write_flush_file(&prepared)? {
            FlushWrite::Written(meta) => meta,
            FlushWrite::PublishedThenFailed { err, .. } => return Err(err),
        };
        if let Some(catalog) = self.catalog.as_deref() {
            catalog.publish_segment(&self.segment_row(&meta), &[], &sources)?;
        }
        self.metrics.commit_flush(&prepared, &meta)?;
        let removal = self.metrics.remove_segments_locked(sources);
        self.cleanup_removed_segment_catalog()?;
        Ok(removal?.0)
    }

    /// Drops metric segments entirely older than `cutoff`.
    pub fn gc_metrics(&self, cutoff: Tick) -> NcResult<(usize, u64)> {
        let _maintenance = self.metric_maintenance.lock();
        let gc_result = self.metrics.gc(cutoff);
        // Always sweep catalog rows whose segment was removed, even if a
        // failpoint interrupted the GC after the file unlink (or a previous
        // attempt failed while deleting the row).
        let cleanup_result = self.cleanup_removed_segment_catalog();
        match gc_result {
            Ok(v) => {
                cleanup_result?;
                Ok(v)
            }
            Err(err) => {
                if let Err(cleanup) = cleanup_result {
                    tracing::warn!(
                        error = %cleanup,
                        "metric catalog cleanup failed after GC error"
                    );
                }
                Err(err)
            }
        }
    }

    fn cleanup_removed_segment_catalog(&self) -> NcResult<()> {
        let Some(cat) = self.catalog.as_deref() else {
            return Ok(());
        };
        let live: HashSet<u64> = self.metrics.segments().into_iter().map(|m| m.id).collect();
        let rows = cat.load_segments()?;
        let mut first_err = None;
        for row in rows {
            if live.contains(&row.id) {
                continue;
            }
            let path = self.dir.join(&row.path);
            if path.exists() {
                // The segment file still exists; leave the catalog row for
                // startup reconciliation rather than deleting durable data.
                continue;
            }
            if let Err(err) = cat.delete_segment(row.id) {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Mirrors vertex and edge identities into the catalog.
    pub fn mirror_registry(&self, limit: usize) -> NcResult<(usize, usize)> {
        let Some(cat) = self.catalog.as_ref() else {
            return Ok((0, 0));
        };
        let (entities, relations) = self.graph.read(|g| {
            let mut e = Vec::with_capacity(g.entities.len().min(limit));
            for (id, rec) in g.entities.iter().take(limit) {
                e.push((id.0, g.name_of(rec.kind.0).to_string(), rec.key.clone()));
            }
            let mut r = Vec::with_capacity(g.relations.len().min(limit));
            for (id, rec) in g.relations.iter().take(limit) {
                r.push((
                    id.0,
                    rec.src.0,
                    rec.dst.0,
                    g.name_of(rec.rel_type.0).to_string(),
                ));
            }
            (e, r)
        });
        if entities.len() < limit || relations.len() < limit {
            cat.save_entities(&entities)?;
            cat.save_relations(&relations)?;
        }
        Ok((entities.len(), relations.len()))
    }

    /// Aggregated counters for the stats endpoint.
    pub fn stats(&self) -> DbStats {
        let g = self.graph.stats();
        let segs = self.metrics.segments();
        DbStats {
            entities: g.entities,
            relations: g.relations,
            versions: g.versions,
            anchors: g.anchors,
            full_snapshots: g.full_snapshots,
            delta_versions: g.delta_versions,
            absent_markers: g.absent_markers,
            commit_seq: g.commit_seq,
            graph_symbols: g.interned_symbols,
            series: self.metrics.series_count(),
            segments: segs.len(),
            buffered_points: self.metrics.buffered_points(),
            total_points: self.metrics.total_points(),
            wal_bytes: self.wal.as_ref().map(|w| w.bytes()).unwrap_or(0),
            segment_bytes: segs.iter().map(|s| s.bytes).sum(),
        }
    }

    /// Forces the write-ahead log to fsync.
    pub fn sync_wal(&self) -> NcResult<()> {
        if let Some(w) = self.wal.as_ref() {
            w.sync()?;
        }
        Ok(())
    }

    /// Replays ops directly without publishing change-feed events, matching
    /// startup WAL replay (used by tests and recovery tooling).
    pub fn apply_ops(&self, ops: &[GraphOp]) -> NcResult<()> {
        self.graph.write(|g| {
            for op in ops {
                crate::graph::store::apply_op(g, op, 0, self.config.anchor_stride)?;
            }
            Ok::<(), NcError>(())
        })?;
        Ok(())
    }

    /// Wall clock used for ingest timestamps.
    pub fn now(&self) -> Tick {
        now_micros()
    }

    /// High-water marks currently in force, for the stats endpoint.
    pub fn watermarks(&self) -> HashMap<&'static str, u64> {
        self.graph.read(|g| {
            let mut m = HashMap::new();
            m.insert("entities", g.next_entity);
            m.insert("relations", g.next_relation);
            m
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::store::EntityEvent;
    use crate::model::{EntityRef, PropValue, Props, RelationId};

    fn props(pairs: &[(&str, &str)]) -> Props {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), PropValue::Str(v.to_string())))
            .collect()
    }

    fn entity(key: &str, vt_from: Tick, props: Option<Props>) -> EntityEvent {
        EntityEvent {
            entity: EntityRef::new("pod", key),
            vt_from,
            vt_to: None,
            props,
            ingest_ts: vt_from,
        }
    }

    fn counters(stats: &DbStats) -> (u64, u64, u64, u64, u64) {
        (
            stats.versions,
            stats.anchors,
            stats.full_snapshots,
            stats.delta_versions,
            stats.absent_markers,
        )
    }

    fn storage_db(dir: &Path) -> Database {
        Database::open(dir.join("engine"), DbConfig::default(), None).unwrap()
    }

    fn metric_sample(ts: Tick) -> MetricSample {
        MetricSample {
            owner: Owner::Relation(RelationId(1)),
            metric: "rps".into(),
            ts,
            value: 42.0,
        }
    }

    #[test]
    fn compaction_preserves_latest_values_and_pending_samples() {
        let dir = tempfile::tempdir().unwrap();
        let db = storage_db(dir.path());
        let mut sample = metric_sample(1000);
        for value in [1.0, 2.0] {
            sample.value = value;
            db.ingest_metrics(std::slice::from_ref(&sample)).unwrap();
            db.flush_metrics().unwrap();
        }
        db.ingest_metrics(&[metric_sample(2000)]).unwrap();
        let series = db
            .metrics()
            .find_series(sample.owner, &sample.metric)
            .unwrap();
        assert_eq!(db.compact_metrics().unwrap(), 2);
        assert_eq!(db.metrics().segments().len(), 1);
        assert_eq!(db.metrics().buffered_points(), 1);
        let points = db.metrics().range(series, 0, 3000).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].value, 2.0);
        assert_eq!(db.compact_metrics().unwrap(), 0);
    }

    #[test]
    fn storage_check_is_clean_for_a_healthy_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = storage_db(dir.path());

        // A freshly opened database has no snapshot and only the WAL header.
        let fresh = db.storage_check();
        assert!(fresh.ok, "{fresh:?}");
        assert!(fresh.issues.is_empty());
        assert!(!fresh.snapshot_present);
        assert_eq!(fresh.snapshot_commit_seq, None);
        assert_eq!(fresh.wal_bytes, 8);
        assert_eq!(fresh.wal_valid_bytes, 8);
        assert_eq!(fresh.wal_records, 0);
        assert!(!fresh.wal_truncated_tail);
        assert_eq!(fresh.segments, 0);
        assert!(fresh.missing_segments.is_empty());

        // One commit plus one sealed metric segment must not look unhealthy.
        db.ingest_graph(&[entity("A", 100, Some(props(&[("v", "1")])))], &[])
            .unwrap();
        db.ingest_metrics(&[metric_sample(1_000)]).unwrap();
        db.flush_metrics().unwrap().expect("segment");
        let live = db.storage_check();
        assert!(live.ok, "{live:?}");
        assert!(live.issues.is_empty());
        assert_eq!(live.wal_records, 1);
        assert_eq!(live.wal_valid_bytes, live.wal_bytes);
        assert!(live.wal_bytes > 8);
        assert_eq!(live.segments, 1);
        assert!(live.missing_segments.is_empty());

        // After a checkpoint the snapshot is readable and the WAL is empty.
        db.checkpoint_graph().unwrap().expect("snapshot");
        let checkpointed = db.storage_check();
        assert!(checkpointed.ok, "{checkpointed:?}");
        assert!(checkpointed.issues.is_empty());
        assert!(checkpointed.snapshot_present);
        assert_eq!(
            checkpointed.snapshot_commit_seq,
            Some(db.stats().commit_seq)
        );
        assert_eq!(checkpointed.wal_records, 0);
        assert_eq!(checkpointed.wal_valid_bytes, checkpointed.wal_bytes);
        assert_eq!(checkpointed.segments, 1);
    }

    #[test]
    fn storage_check_detects_a_corrupt_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let db = storage_db(dir.path());
        db.ingest_graph(&[entity("A", 100, Some(props(&[("v", "1")])))], &[])
            .unwrap();
        db.checkpoint_graph().unwrap().expect("snapshot");
        assert!(db.storage_check().ok);

        let snapshot_path = dir.path().join("engine").join("graph").join("snapshot.ncs");
        std::fs::write(&snapshot_path, b"this is not a valid snapshot").unwrap();

        let check = db.storage_check();
        assert!(!check.ok, "{check:?}");
        assert!(check.snapshot_present);
        assert_eq!(check.snapshot_commit_seq, None);
        assert!(
            check
                .issues
                .iter()
                .any(|issue| issue.contains("snapshot check failed")),
            "{:?}",
            check.issues
        );
        // The WAL and segments remain healthy: only the snapshot is damaged.
        assert!(!check.wal_truncated_tail);
        assert!(check.missing_segments.is_empty());
    }

    #[test]
    fn storage_check_detects_a_torn_wal_tail() {
        let dir = tempfile::tempdir().unwrap();
        let db = storage_db(dir.path());
        db.ingest_graph(&[entity("A", 100, Some(props(&[("v", "1")])))], &[])
            .unwrap();
        let healthy = db.storage_check();
        assert!(healthy.ok, "{healthy:?}");
        assert_eq!(healthy.wal_records, 1);

        let wal_path = dir.path().join("engine").join("graph").join("graph.wal");
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&wal_path)
                .unwrap();
            file.write_all(&[0xde, 0xad, 0xbe, 0xef, 0x00]).unwrap();
            file.sync_all().unwrap();
        }
        let check = db.storage_check();
        assert!(!check.ok, "{check:?}");
        assert!(check.wal_truncated_tail);
        assert_eq!(check.wal_records, 1);
        assert_eq!(check.wal_bytes, healthy.wal_bytes + 5);
        assert!(check.wal_valid_bytes < check.wal_bytes);
        let issue = check
            .issues
            .iter()
            .find(|issue| issue.contains("WAL has a torn tail"))
            .expect("torn-tail issue");
        assert!(
            issue.contains(&check.wal_valid_bytes.to_string()),
            "issue must include the valid byte count: {issue}"
        );
        assert!(
            issue.contains(&check.wal_bytes.to_string()),
            "issue must include the file byte count: {issue}"
        );
    }

    #[test]
    fn storage_check_detects_a_corrupt_wal_header() {
        let dir = tempfile::tempdir().unwrap();
        let db = storage_db(dir.path());
        db.ingest_graph(&[entity("A", 100, Some(props(&[("v", "1")])))], &[])
            .unwrap();
        let healthy = db.storage_check();
        assert!(healthy.ok, "{healthy:?}");

        let wal_path = dir.path().join("engine").join("graph").join("graph.wal");
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .open(&wal_path)
                .unwrap();
            file.seek(SeekFrom::Start(0)).unwrap();
            file.write_all(b"BADMAGIC").unwrap();
            file.sync_all().unwrap();
        }

        let check = db.storage_check();
        assert!(!check.ok, "{check:?}");
        assert!(!check.wal_truncated_tail);
        assert_eq!(check.wal_records, 0);
        assert_eq!(check.wal_valid_bytes, 0);
        assert_eq!(check.wal_bytes, healthy.wal_bytes);
        assert!(
            check
                .issues
                .iter()
                .any(|issue| issue.contains("WAL check failed")),
            "{:?}",
            check.issues
        );
    }

    #[test]
    fn storage_check_detects_missing_metric_segments() {
        let dir = tempfile::tempdir().unwrap();
        let db = storage_db(dir.path());
        db.ingest_metrics(&[metric_sample(1_000)]).unwrap();
        db.flush_metrics().unwrap().expect("segment");
        let meta = db.metrics().segments()[0].clone();
        assert!(db.storage_check().ok);

        std::fs::remove_file(&meta.path).unwrap();

        let check = db.storage_check();
        assert!(!check.ok, "{check:?}");
        assert_eq!(check.segments, 1);
        assert_eq!(check.missing_segments, vec![meta.id]);
        assert!(
            check
                .issues
                .iter()
                .any(|issue| issue.contains("metric segment")),
            "{:?}",
            check.issues
        );
        // Snapshot and WAL are unaffected by a missing segment file.
        assert!(!check.wal_truncated_tail);
        assert!(!check.snapshot_present || check.snapshot_commit_seq.is_some());
    }

    #[test]
    fn storage_check_is_clean_after_reopen_with_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let engine_dir = dir.path().join("engine");
        let expected_seq;
        {
            let db = Database::open(&engine_dir, DbConfig::default(), None).unwrap();
            db.ingest_graph(&[entity("A", 100, Some(props(&[("v", "1")])))], &[])
                .unwrap();
            db.checkpoint_graph().unwrap().expect("snapshot");
            expected_seq = db.stats().commit_seq;
        }

        let reopened = Database::open(&engine_dir, DbConfig::default(), None).unwrap();
        let check = reopened.storage_check();
        assert!(check.ok, "{check:?}");
        assert!(check.issues.is_empty());
        assert!(check.snapshot_present);
        assert_eq!(check.snapshot_commit_seq, Some(expected_seq));
        assert_eq!(check.segments, 0);
        assert!(check.missing_segments.is_empty());
        assert_eq!(check.wal_valid_bytes, check.wal_bytes);
        assert!(!check.wal_truncated_tail);
    }

    #[test]
    fn graph_stats_survive_snapshot_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("engine");
        let config = DbConfig {
            anchor_stride: 2,
            ..DbConfig::default()
        };

        let expected = {
            let db = Database::open(&db_dir, config.clone(), None).unwrap();
            db.ingest_graph(
                &[
                    entity("A", 100, Some(props(&[("v", "1")]))),
                    entity("A", 200, Some(props(&[("v", "2")]))),
                    entity("A", 300, None),
                    entity("A", 400, Some(props(&[("v", "3")]))),
                    entity("A", 500, Some(props(&[("v", "4")]))),
                ],
                &[],
            )
            .unwrap();

            let live = db.stats();
            assert_eq!(
                counters(&live),
                (5, 2, 2, 2, 1),
                "anchor=2, patch=2, absence marker=1"
            );
            assert_eq!(live.anchors, live.full_snapshots);
            assert_eq!(
                live.anchors + live.delta_versions + live.absent_markers,
                live.versions
            );

            // Persist a snapshot covering every version, then drop the engine
            // so reopening must read the counters back from the snapshot.
            let report = db.checkpoint_graph_report().unwrap().expect("snapshot");
            assert_eq!(report.commit_seq, live.commit_seq);
            counters(&live)
        };

        let reopened = Database::open(&db_dir, config, None).unwrap();
        assert_eq!(counters(&reopened.stats()), expected);
    }
}
