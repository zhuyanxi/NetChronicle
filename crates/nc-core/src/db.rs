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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::{NcError, NcResult};
use crate::graph::snapshot::GraphSnapshot;
use crate::graph::store::{
    CommitLog, CommitResult, EntityEvent, GraphOp, GraphStore, IdHighWater, IdKind, RelationEvent,
};
use crate::graph::wal::{self, SyncMode, WalWriter};
use crate::metrics::segment::SegmentMeta;
use crate::metrics::store::{MetricIngestResult, MetricSample, MetricStore, Owner};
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
    /// Anchor versions.
    pub anchors: u64,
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

/// The engine instance.
pub struct Database {
    dir: PathBuf,
    config: DbConfig,
    graph: Arc<GraphStore>,
    metrics: Arc<MetricStore>,
    catalog: Option<Arc<dyn Catalog>>,
    wal: Option<Arc<WalWriter>>,
    /// Set after a metric flush so the catalog worker knows to persist rows.
    dirty_metrics: parking_lot::Mutex<bool>,
    /// Serialises in-process checkpoints (worker, manual job, shutdown).
    checkpoint_lock: parking_lot::Mutex<()>,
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
                    config.change_ring,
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

        // 4. Metric catalog.
        let metrics = Arc::new(MetricStore::new(
            metrics_dir.clone(),
            high_water,
            config.compress_metrics,
        ));
        if let Some(cat) = catalog.as_ref() {
            let symbols = cat.load_symbols()?;
            let series = cat.load_series()?;
            let segments = cat.load_segments()?;
            let seg_metas: Vec<SegmentMeta> = segments
                .iter()
                .map(|s| SegmentMeta {
                    id: s.id,
                    path: dir.join(&s.path),
                    start: s.start,
                    end: s.end,
                    series: s.series.clone(),
                    bytes: s.bytes,
                })
                .collect();
            metrics.restore_catalog(
                symbols,
                series.iter().map(|s| (s.id, s.owner, s.metric)).collect(),
                seg_metas,
                series_high_water,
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
            dirty_metrics: parking_lot::Mutex::new(false),
            checkpoint_lock: parking_lot::Mutex::new(()),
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
            *self.dirty_metrics.lock() = true;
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
    pub fn flush_metrics(&self) -> NcResult<Option<SegmentMeta>> {
        let meta = self.metrics.flush()?;
        if let Some(m) = meta.as_ref() {
            if let Some(cat) = self.catalog.as_ref() {
                let rel = m
                    .path
                    .strip_prefix(&self.dir)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| m.path.to_string_lossy().to_string());
                cat.save_segment(&SegmentRow {
                    id: m.id,
                    path: rel,
                    start: m.start,
                    end: m.end,
                    series: m.series.clone(),
                    bytes: m.bytes,
                })?;
                let rows: Vec<SeriesRow> = self
                    .metrics
                    .series_catalog()
                    .into_iter()
                    .map(|(id, owner, metric)| SeriesRow { id, owner, metric })
                    .collect();
                cat.save_series(&rows)?;
                cat.save_symbols(&self.metrics.symbols())?;
            }
            *self.dirty_metrics.lock() = false;
        }
        Ok(meta)
    }

    /// True when metric catalog rows are waiting to be persisted.
    pub fn metrics_dirty(&self) -> bool {
        *self.dirty_metrics.lock()
    }

    /// Persists the metric catalog without sealing a new segment.
    pub fn persist_metric_catalog(&self) -> NcResult<()> {
        if let Some(cat) = self.catalog.as_ref() {
            let rows: Vec<SeriesRow> = self
                .metrics
                .series_catalog()
                .into_iter()
                .map(|(id, owner, metric)| SeriesRow { id, owner, metric })
                .collect();
            cat.save_series(&rows)?;
            cat.save_symbols(&self.metrics.symbols())?;
        }
        *self.dirty_metrics.lock() = false;
        Ok(())
    }

    /// Drops metric segments entirely older than `cutoff`.
    pub fn gc_metrics(&self, cutoff: Tick) -> NcResult<(usize, u64)> {
        let (removed, bytes) = self.metrics.gc(cutoff)?;
        if removed > 0 {
            if let Some(cat) = self.catalog.as_ref() {
                for seg in self.metrics.segments() {
                    let _ = seg;
                }
                for row in cat.load_segments()? {
                    let still = self.metrics.segments().iter().any(|s| s.id == row.id);
                    if !still {
                        cat.delete_segment(row.id)?;
                    }
                }
            }
        }
        Ok((removed, bytes))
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

    /// Replays ops directly (used by tests and by the change-feed replay tool).
    pub fn apply_ops(&self, ops: &[GraphOp]) -> NcResult<()> {
        self.graph.write(|g| {
            for op in ops {
                crate::graph::store::apply_op(
                    g,
                    op,
                    self.config.change_ring,
                    self.config.anchor_stride,
                )?;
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
