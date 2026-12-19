//! In-memory hot buffers, the series catalog and segment-backed reads.
//!
//! # Why metrics live outside the graph
//!
//! The plan is explicit that most traffic is *edge metric churn*, not topology
//! change. Writing a rps sample as a property version on the edge would make
//! every 30 s sweep allocate a version record for every edge, then a delta, then
//! an anchor - the exact amplification failure the VMware in-memory graph hits
//! (its `PropertyStore` decodes and re-encodes the whole series on every
//! write). NetChronicle therefore splits the two planes:
//!
//! * topology -> version chains (small, structural, anchor+delta)
//! * metrics  -> append-only series (large, numeric, columnar)
//!
//! and joins them only at query time, where the join is a dict lookup on the
//! edge id.
//!
//! # Read path
//!
//! A read merges the hot buffer with every segment whose [start, end) overlaps
//! the request. Because segments are immutable and timestamp bounded, the merge
//! is a k-way merge of already-sorted runs, and duplicates (a backfilled point
//! that later reached a segment) are resolved by preferring the newest source.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::{Mutex, MutexGuard, RwLock};

use crate::error::{NcError, NcResult};
use crate::graph::store::{IdHighWater, IdKind, ID_RESERVE_BLOCK};
use crate::metrics::gorilla::{self, Point};
use crate::metrics::segment::{self, SegmentInfo, SegmentMeta};
use crate::metrics::sidecar::{SidecarFile, SidecarSeries, SIDECAR_VERSION};
use crate::model::{now_micros, EntityId, Interner, MetricId, RelationId, Tick};

/// What a series is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Owner {
    /// A vertex.
    Entity(EntityId),
    /// An edge.
    Relation(RelationId),
}

/// A series identity: owner plus metric name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SeriesKey {
    /// Attached object.
    pub owner: Owner,
    /// Interned metric name.
    pub metric: MetricId,
}

/// Per-series catalog entry.
#[derive(Debug, Clone)]
pub struct SeriesMeta {
    /// Dense id.
    pub id: u64,
    /// Owner and metric.
    pub key: SeriesKey,
    /// Earliest timestamp ever written.
    pub first_ts: Tick,
    /// Latest timestamp ever written.
    pub last_ts: Tick,
    /// Total points written.
    pub points: u64,
    /// Segments containing part of this series.
    pub blocks: Vec<BlockRef>,
}

/// Where part of a series lives on disk.
#[derive(Debug, Clone, Copy)]
pub struct BlockRef {
    /// Segment id.
    pub segment: u64,
    /// Earliest timestamp inside that segment.
    pub start: Tick,
    /// Latest timestamp inside that segment.
    pub end: Tick,
}

/// One sample supplied by a client.
#[derive(Debug, Clone)]
pub struct MetricSample {
    /// Attached object.
    pub owner: Owner,
    /// Metric name.
    pub metric: String,
    /// Timestamp in microseconds.
    pub ts: Tick,
    /// Measured value.
    pub value: f64,
}

/// Result of a metric ingest.
#[derive(Debug, Clone, Default)]
pub struct MetricIngestResult {
    /// Samples accepted.
    pub accepted: u64,
    /// Series touched.
    pub series_touched: u64,
    /// Series created.
    pub series_created: u64,
}

/// Aggregation over a time window.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Aggregate {
    /// Number of points.
    pub count: u64,
    /// Sum of values.
    pub sum: f64,
    /// Smallest value.
    pub min: f64,
    /// Largest value.
    pub max: f64,
    /// Arithmetic mean.
    pub avg: f64,
    /// Median.
    pub p50: f64,
    /// 99th percentile (nearest rank).
    pub p99: f64,
}

impl Aggregate {
    /// Aggregates a sorted slice of points.
    pub fn of(points: &[Point]) -> Option<Aggregate> {
        if points.is_empty() {
            return None;
        }
        let mut sorted: Vec<f64> = points.iter().map(|p| p.value).collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = points.len();
        let sum: f64 = points.iter().map(|p| p.value).sum();
        let pick = |q: f64| -> f64 {
            let idx = ((q * n as f64).ceil() as usize).clamp(1, n) - 1;
            sorted[idx]
        };
        Some(Aggregate {
            count: n as u64,
            sum,
            min: sorted[0],
            max: sorted[n - 1],
            avg: sum / n as f64,
            p50: pick(0.50),
            p99: pick(0.99),
        })
    }
}

/// One downsampled bucket.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Bucket {
    /// Bucket start.
    pub ts: Tick,
    /// Points in the bucket.
    pub count: u64,
    /// Mean value.
    pub avg: f64,
    /// Largest value.
    pub max: f64,
    /// Smallest value.
    pub min: f64,
}

/// Which aggregation a metric predicate uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggKind {
    /// Mean.
    Avg,
    /// Sum.
    Sum,
    /// Maximum.
    Max,
    /// Minimum.
    Min,
    /// Count.
    Count,
    /// 99th percentile.
    P99,
}

impl AggKind {
    /// Parses the wire name.
    pub fn parse(s: &str) -> Option<AggKind> {
        Some(match s {
            "avg" | "mean" => AggKind::Avg,
            "sum" => AggKind::Sum,
            "max" => AggKind::Max,
            "min" => AggKind::Min,
            "count" => AggKind::Count,
            "p99" => AggKind::P99,
            other => return AggKind::from_static(other),
        })
    }

    fn from_static(_s: &str) -> Option<AggKind> {
        None
    }

    /// Applies the aggregation to a computed aggregate.
    pub fn apply(self, a: &Aggregate) -> f64 {
        match self {
            AggKind::Avg => a.avg,
            AggKind::Sum => a.sum,
            AggKind::Max => a.max,
            AggKind::Min => a.min,
            AggKind::Count => a.count as f64,
            AggKind::P99 => a.p99,
        }
    }
}

struct MetricInner {
    interner: Interner,
    lookup: HashMap<(Owner, u32), u64>,
    series: HashMap<u64, SeriesMeta>,
    /// Reverse index: owner -> every series attached to it.
    ///
    /// Kept exactly in sync with `series` (including restores) so
    /// `series_of` is O(series of owner) instead of O(all series). Series are
    /// never deleted, so entries only ever get appended (or rebuilt).
    by_owner: HashMap<Owner, Vec<u64>>,
    buffers: HashMap<u64, Vec<Point>>,
    segments: HashMap<u64, SegmentMeta>,
    next_series: u64,
    series_ceiling: u64,
    total_points: u64,
    next_segment: u64,
}

/// Maximum number of decoded segments kept in [`DecodedCache`].
///
/// The full benchmark fixture has 10 segments / 90k points, so the default
/// budget holds a complete window set while bounding retained memory.
const DECODED_CACHE_MAX_SEGMENTS: usize = 32;

/// Maximum total number of decoded points kept in [`DecodedCache`].
///
/// Decoded `Point`s are 16 bytes, so the point vectors are capped at about
/// 16 MiB (plus per-series map/vector overhead). A single segment larger than
/// this budget is served from a one-off decode and not retained.
const DECODED_CACHE_MAX_POINTS: usize = 1_000_000;

/// Bounded cache of fully decoded segment bodies, keyed by segment id.
///
/// A segment is one zstd frame: `segment::read_series` used to read and
/// decompress the whole frame once per requested series. Decoding all blocks
/// once (`segment::read_all`) and sharing the resulting map amortises that
/// work across every series and every query until the segment is evicted.
///
/// Eviction is FIFO by insertion order and bounded both by segment count and
/// by retained point count. Entries are only valid while their segment is
/// registered: every path that adds, removes or replaces a segment drops the
/// affected entry (or all entries on catalog restore) while holding the
/// `MetricInner` write lock. The lock order is always `inner` -> `decoded`.
#[derive(Default)]
struct DecodedCache {
    entries: HashMap<u64, Arc<HashMap<u64, Vec<Point>>>>,
    order: VecDeque<u64>,
    points: usize,
}

impl DecodedCache {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn get(&self, id: u64) -> Option<Arc<HashMap<u64, Vec<Point>>>> {
        self.entries.get(&id).cloned()
    }

    fn point_count(map: &HashMap<u64, Vec<Point>>) -> usize {
        map.values().map(Vec::len).sum()
    }

    fn remove(&mut self, id: u64) {
        if let Some(old) = self.entries.remove(&id) {
            self.points -= Self::point_count(&old);
            self.order.retain(|queued| *queued != id);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.points = 0;
    }

    fn insert(
        &mut self,
        id: u64,
        decoded: Arc<HashMap<u64, Vec<Point>>>,
    ) -> Arc<HashMap<u64, Vec<Point>>> {
        self.insert_with_limits(
            id,
            decoded,
            DECODED_CACHE_MAX_SEGMENTS,
            DECODED_CACHE_MAX_POINTS,
        )
    }

    /// Inserts `decoded` under `id`, evicting oldest entries to stay within the
    /// budgets. A map that alone exceeds `max_points` (or a zero segment
    /// budget) is returned to the caller but not retained.
    fn insert_with_limits(
        &mut self,
        id: u64,
        decoded: Arc<HashMap<u64, Vec<Point>>>,
        max_segments: usize,
        max_points: usize,
    ) -> Arc<HashMap<u64, Vec<Point>>> {
        let count = Self::point_count(&decoded);
        self.remove(id);
        if max_segments == 0 || count > max_points {
            return decoded;
        }
        self.entries.insert(id, Arc::clone(&decoded));
        self.order.push_back(id);
        self.points += count;
        while self.entries.len() > max_segments || self.points > max_points {
            // With `max_segments >= 1` and `count <= max_points`, the entry
            // just inserted can never be the one selected here.
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                self.points -= Self::point_count(&old);
            }
        }
        decoded
    }
}

/// A buffer snapshot prepared for a flush.
///
/// The live buffers are left untouched until the segment file has been
/// written and [`MetricStore::commit_flush`] publishes it. That keeps
/// concurrent readers whole while the file is being written and lets a failed
/// write leave every acknowledged point buffered for retry.
pub(crate) struct PreparedFlush {
    segment_id: u64,
    start: Tick,
    end: Tick,
    pub(crate) series: Vec<(u64, u32, Vec<Point>)>,
    /// (series id, number of leading buffer entries sealed by this flush).
    sealed: Vec<(u64, usize)>,
}

impl PreparedFlush {
    pub(crate) fn segment_id(&self) -> u64 {
        self.segment_id
    }
}

/// Result of writing the segment file for a prepared flush.
pub(crate) enum FlushWrite {
    /// File written and renamed normally.
    Written(SegmentMeta),
    /// File was renamed into place, but a post-publish hook or directory sync
    /// reported an error. The file is durable; a direct store flush publishes
    /// it, while the Database path keeps buffers + sidecar for retry/recovery.
    PublishedThenFailed { meta: SegmentMeta, err: NcError },
}

fn validate_segment_meta(meta: &SegmentMeta, info: &SegmentInfo) -> NcResult<()> {
    if meta.id != info.id {
        return Err(NcError::Unavailable(format!(
            "segment metadata id {} does not match file header {}",
            meta.id, info.id
        )));
    }
    if meta.start != info.start || meta.end != info.end || meta.bytes != info.bytes {
        return Err(NcError::Unavailable(format!(
            "segment {} metadata mismatch: catalog start/end/bytes {}/{}/{} vs file {}/{}/{}",
            meta.id, meta.start, meta.end, meta.bytes, info.start, info.end, info.bytes
        )));
    }
    let mut meta_ids = meta.series.clone();
    meta_ids.sort_unstable();
    let mut info_ids: Vec<u64> = info.series.iter().map(|block| block.series_id).collect();
    info_ids.sort_unstable();
    if info_ids.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(NcError::Unavailable(format!(
            "segment {} contains duplicate series blocks",
            meta.id
        )));
    }
    if meta_ids != info_ids {
        return Err(NcError::Unavailable(format!(
            "segment {} series list mismatch: catalog {meta_ids:?} vs file {info_ids:?}",
            meta.id
        )));
    }
    Ok(())
}

fn alloc_series_id(g: &mut MetricInner, authority: Option<&Arc<dyn IdHighWater>>) -> NcResult<u64> {
    while g.next_series >= g.series_ceiling {
        let proposed = g.series_ceiling.saturating_add(ID_RESERVE_BLOCK);
        if let Some(hw) = authority {
            hw.reserve(IdKind::Series, proposed)?;
        }
        // Commit the ceiling only after the reservation is durable.
        g.series_ceiling = proposed;
    }
    let id = g.next_series;
    g.next_series = g.next_series.saturating_add(1);
    Ok(id)
}

/// Rebuilds the owner -> series index from the series catalog.
///
/// Used by catalog restore, which may merge restored rows with series already
/// in memory. Rebuilding (rather than appending) guarantees every series is
/// indexed exactly once and that the index mirrors `series` exactly.
fn rebuild_owner_index(g: &mut MetricInner) {
    let mut by_owner: HashMap<Owner, Vec<u64>> = HashMap::new();
    for meta in g.series.values() {
        by_owner.entry(meta.key.owner).or_default().push(meta.id);
    }
    for ids in by_owner.values_mut() {
        ids.sort_unstable();
    }
    g.by_owner = by_owner;
}

/// Columnar metric store.
pub struct MetricStore {
    dir: PathBuf,
    inner: RwLock<MetricInner>,
    /// Decoded segment bodies, shared by every `range` call.
    ///
    /// Lock order is always `inner` -> `decoded`; see [`MetricStore::range`]
    /// and [`MetricStore::decoded_segment`].
    decoded: RwLock<DecodedCache>,
    high_water: Option<Arc<dyn IdHighWater>>,
    compress: bool,
    /// Serialises flush/GC operations, including direct `MetricStore::flush`
    /// calls that bypass the `Database` catalog facade.
    flush_lock: Mutex<()>,
}

impl std::fmt::Debug for MetricStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.inner.read();
        f.debug_struct("MetricStore")
            .field("dir", &self.dir)
            .field("series", &g.series.len())
            .field("segments", &g.segments.len())
            .field("buffered_series", &g.buffers.len())
            .field("total_points", &g.total_points)
            .field("decoded_segments", &self.decoded.read().len())
            .finish()
    }
}

impl MetricStore {
    /// Creates a store rooted at `dir`.
    pub fn new(
        dir: impl Into<PathBuf>,
        high_water: Option<Arc<dyn IdHighWater>>,
        compress: bool,
    ) -> Self {
        MetricStore {
            dir: dir.into(),
            inner: RwLock::new(MetricInner {
                interner: Interner::new(),
                lookup: HashMap::new(),
                series: HashMap::new(),
                by_owner: HashMap::new(),
                buffers: HashMap::new(),
                segments: HashMap::new(),
                next_series: 1,
                series_ceiling: 0,
                total_points: 0,
                next_segment: 1,
            }),
            decoded: RwLock::new(DecodedCache::default()),
            high_water,
            compress,
            flush_lock: Mutex::new(()),
        }
    }

    /// Directory holding segment files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Interns a metric name, returning its symbol.
    pub fn intern_metric(&self, name: &str) -> MetricId {
        let mut g = self.inner.write();
        MetricId(g.interner.intern(name))
    }

    /// Resolves a metric symbol.
    pub fn metric_name(&self, id: MetricId) -> String {
        let g = self.inner.read();
        g.interner.resolve(id.0).unwrap_or("").to_string()
    }

    /// Looks up an existing series without creating one.
    pub fn find_series(&self, owner: Owner, metric: &str) -> Option<u64> {
        let g = self.inner.read();
        let mid = g.interner.id_of(metric)?;
        g.lookup.get(&(owner, mid)).copied()
    }

    /// Resolves or creates a series, returning its id.
    pub fn series_id(&self, owner: Owner, metric: &str) -> NcResult<u64> {
        let mut g = self.inner.write();
        let mid = g.interner.intern(metric);
        if let Some(id) = g.lookup.get(&(owner, mid)) {
            return Ok(*id);
        }
        let id = alloc_series_id(&mut g, self.high_water.as_ref())?;
        g.lookup.insert((owner, mid), id);
        g.series.insert(
            id,
            SeriesMeta {
                id,
                key: SeriesKey {
                    owner,
                    metric: MetricId(mid),
                },
                first_ts: Tick::MAX,
                last_ts: Tick::MIN,
                points: 0,
                blocks: Vec::new(),
            },
        );
        g.by_owner.entry(owner).or_default().push(id);
        Ok(id)
    }

    /// Catalog entry for a series.
    pub fn series_meta(&self, id: u64) -> Option<SeriesMeta> {
        self.inner.read().series.get(&id).cloned()
    }

    /// All series attached to an owner.
    pub fn series_of(&self, owner: Owner) -> Vec<(String, u64)> {
        let g = self.inner.read();
        let Some(ids) = g.by_owner.get(&owner) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(meta) = g.series.get(id) {
                out.push((
                    g.interner
                        .resolve(meta.key.metric.0)
                        .unwrap_or("")
                        .to_string(),
                    *id,
                ));
            }
        }
        out
    }

    /// Appends samples. Unknown owners are accepted; the graph layer decides
    /// whether a relation id is real.
    pub fn ingest(&self, samples: &[MetricSample]) -> NcResult<MetricIngestResult> {
        if samples.is_empty() {
            return Ok(MetricIngestResult::default());
        }
        let mut g = self.inner.write();
        let mut result = MetricIngestResult::default();
        let mut touched: HashMap<u64, bool> = HashMap::new();
        for s in samples {
            let mid = g.interner.intern(&s.metric);
            let sid = match g.lookup.get(&(s.owner, mid)) {
                Some(id) => *id,
                None => {
                    let id = alloc_series_id(&mut g, self.high_water.as_ref())?;
                    g.lookup.insert((s.owner, mid), id);
                    g.series.insert(
                        id,
                        SeriesMeta {
                            id,
                            key: SeriesKey {
                                owner: s.owner,
                                metric: MetricId(mid),
                            },
                            first_ts: Tick::MAX,
                            last_ts: Tick::MIN,
                            points: 0,
                            blocks: Vec::new(),
                        },
                    );
                    g.by_owner.entry(s.owner).or_default().push(id);
                    result.series_created += 1;
                    id
                }
            };
            if !*touched.entry(sid).or_insert(false) {
                touched.insert(sid, true);
                result.series_touched += 1;
            }
            g.buffers.entry(sid).or_default().push(Point {
                ts: s.ts,
                value: s.value,
            });
            if let Some(meta) = g.series.get_mut(&sid) {
                meta.first_ts = meta.first_ts.min(s.ts);
                meta.last_ts = meta.last_ts.max(s.ts);
                meta.points += 1;
            }
            g.total_points += 1;
            result.accepted += 1;
        }
        Ok(result)
    }

    /// Number of points currently buffered and not yet sealed.
    pub fn buffered_points(&self) -> usize {
        self.inner.read().buffers.values().map(|v| v.len()).sum()
    }

    /// Returns a guard that serialises flush/GC operations.
    pub(crate) fn flush_guard(&self) -> MutexGuard<'_, ()> {
        self.flush_lock.lock()
    }

    /// Fires the post-flush failpoint hook.
    pub(crate) fn after_flush_hook() -> NcResult<()> {
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::METRICS_FLUSH_AFTER)
            .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
        Ok(())
    }

    /// Snapshots the current buffers without removing them.
    ///
    /// Concurrent readers keep seeing the buffer while the segment file is
    /// written. The returned [`PreparedFlush`] is consumed by
    /// [`Self::write_flush_file`] and [`Self::commit_flush`].
    pub(crate) fn prepare_flush(&self) -> NcResult<Option<PreparedFlush>> {
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::METRICS_FLUSH_BEFORE)
            .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
        let g = self.inner.read();
        if g.buffers.is_empty() {
            return Ok(None);
        }
        let segment_id = g.next_segment;
        let mut prepared: Vec<(u64, u32, Vec<Point>)> = Vec::with_capacity(g.buffers.len());
        let mut sealed: Vec<(u64, usize)> = Vec::with_capacity(g.buffers.len());
        let mut start = Tick::MAX;
        let mut end = Tick::MIN;
        for (sid, buffer) in g.buffers.iter() {
            if buffer.is_empty() {
                continue;
            }
            let mut points = buffer.clone();
            gorilla::normalize(&mut points);
            if points.is_empty() {
                continue;
            }
            let Some(meta) = g.series.get(sid) else {
                return Err(NcError::Unavailable(format!(
                    "buffered series {sid} has no series metadata"
                )));
            };
            start = start.min(points[0].ts);
            end = end.max(points[points.len() - 1].ts);
            prepared.push((*sid, meta.key.metric.0, points));
            sealed.push((*sid, buffer.len()));
        }
        if prepared.is_empty() {
            return Ok(None);
        }
        prepared.sort_by_key(|(sid, _, _)| *sid);
        sealed.sort_by_key(|(sid, _)| *sid);
        Ok(Some(PreparedFlush {
            segment_id,
            start,
            end,
            series: prepared,
            sealed,
        }))
    }

    pub(crate) fn prepare_compaction(&self) -> NcResult<Option<(PreparedFlush, Vec<SegmentMeta>)>> {
        let inner = self.inner.read();
        let mut sources: Vec<_> = inner.segments.values().collect();
        sources.sort_unstable_by_key(|meta| std::cmp::Reverse(meta.id));
        let Some(latest) = sources.first() else {
            return Ok(None);
        };
        const HOUR: Tick = 3_600_000_000;
        let hour = latest.end.div_euclid(HOUR);
        let mut bytes = 0u64;
        let mut sources: Vec<_> = sources
            .into_iter()
            .take(32)
            .take_while(|meta| {
                bytes = bytes.saturating_add(meta.bytes);
                bytes <= 8 * 1024 * 1024
                    && meta.start.div_euclid(HOUR) == hour
                    && meta.end.div_euclid(HOUR) == hour
            })
            .cloned()
            .collect();
        if sources.len() < 2 || segment::segment_path(&self.dir, inner.next_segment).exists() {
            return Ok(None);
        }
        sources.reverse();
        let mut merged = std::collections::BTreeMap::<u64, Vec<Point>>::new();
        for source in &sources {
            for (series_id, points) in segment::read_all(source)? {
                merged.entry(series_id).or_default().extend(points);
            }
        }
        let mut series = Vec::with_capacity(merged.len());
        for (series_id, mut points) in merged {
            gorilla::normalize(&mut points);
            let meta = inner
                .series
                .get(&series_id)
                .ok_or_else(|| NcError::Unavailable(format!("unknown series {series_id}")))?;
            series.push((series_id, meta.key.metric.0, points));
        }
        let prepared = PreparedFlush {
            segment_id: inner.next_segment,
            start: sources.iter().map(|meta| meta.start).min().unwrap(),
            end: sources.iter().map(|meta| meta.end).max().unwrap(),
            series,
            sealed: Vec::new(),
        };
        Ok(Some((prepared, sources)))
    }

    /// Writes the segment file for a prepared flush.
    ///
    /// The live buffers are untouched; a caller that gets an error before the
    /// file is published can simply retry. If the file was renamed but a
    /// post-publish step reported an error, the returned variant carries the
    /// metadata so the caller can choose to publish it or leave it for startup
    /// recovery.
    pub(crate) fn write_flush_file(&self, prepared: &PreparedFlush) -> NcResult<FlushWrite> {
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::METRICS_FLUSH_BEFORE_WRITE)
            .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
        let result = segment::write_segment(
            &self.dir,
            prepared.segment_id,
            prepared.start,
            prepared.end,
            &prepared.series,
            self.compress,
        );
        match result {
            Ok(meta) => Ok(FlushWrite::Written(meta)),
            Err(err) => {
                let path = segment::segment_path(&self.dir, prepared.segment_id);
                match std::fs::metadata(&path) {
                    Ok(metadata) if metadata.is_file() => Ok(FlushWrite::PublishedThenFailed {
                        meta: SegmentMeta {
                            id: prepared.segment_id,
                            path,
                            start: prepared.start,
                            end: prepared.end,
                            series: prepared.series.iter().map(|(sid, _, _)| *sid).collect(),
                            bytes: metadata.len(),
                        },
                        err,
                    }),
                    _ => Err(err),
                }
            }
        }
    }

    /// Publishes a written segment and drops exactly the sealed buffer prefix.
    ///
    /// New points ingested while the file was being written remain buffered;
    /// the segment and the buffer never overlap after this returns.
    pub(crate) fn commit_flush(
        &self,
        prepared: &PreparedFlush,
        meta: &SegmentMeta,
    ) -> NcResult<()> {
        let mut g = self.inner.write();
        for (sid, _, _) in &prepared.series {
            if !g.series.contains_key(sid) {
                return Err(NcError::Unavailable(format!(
                    "series {sid} disappeared while flushing"
                )));
            }
        }
        for (sid, _, points) in &prepared.series {
            let first = points.first().map(|p| p.ts).unwrap_or(meta.start);
            let last = points.last().map(|p| p.ts).unwrap_or(meta.end);
            if let Some(series) = g.series.get_mut(sid) {
                series.blocks.push(BlockRef {
                    segment: meta.id,
                    start: first,
                    end: last,
                });
            }
        }
        for (sid, sealed_len) in &prepared.sealed {
            if let Some(buffer) = g.buffers.get_mut(sid) {
                let drop_n = (*sealed_len).min(buffer.len());
                buffer.drain(0..drop_n);
                if buffer.is_empty() {
                    g.buffers.remove(sid);
                }
            }
        }
        g.segments.insert(meta.id, meta.clone());
        g.next_segment = g.next_segment.max(meta.id.saturating_add(1));
        // Segment ids are not reused, but drop any decoded copy in case a
        // previous attempt ever cached this id; the new file must be decoded.
        self.decoded.write().remove(meta.id);
        Ok(())
    }

    /// Seals every buffered point into one new segment.
    ///
    /// Returns the new segment metadata, or None when nothing was buffered.
    /// Buffers stay readable and intact until the segment file is durable; a
    /// failure before publication leaves them available for a retry.
    pub fn flush(&self) -> NcResult<Option<SegmentMeta>> {
        let _guard = self.flush_lock.lock();
        let Some(prepared) = self.prepare_flush()? else {
            return Ok(None);
        };
        match self.write_flush_file(&prepared)? {
            FlushWrite::Written(meta) => {
                self.commit_flush(&prepared, &meta)?;
                Self::after_flush_hook()?;
                Ok(Some(meta))
            }
            FlushWrite::PublishedThenFailed { meta, err } => {
                self.commit_flush(&prepared, &meta)?;
                Err(err)
            }
        }
    }

    /// Takes a consistent snapshot of the metric symbol and series catalogs.
    pub(crate) fn catalog_snapshot(&self) -> (Vec<String>, Vec<(u64, Owner, u32)>) {
        let g = self.inner.read();
        let symbols = g.interner.names().to_vec();
        let series = g
            .series
            .values()
            .map(|m| (m.id, m.key.owner, m.key.metric.0))
            .collect();
        (symbols, series)
    }

    /// Builds the recovery sidecar for a prepared flush.
    pub(crate) fn sidecar_for(&self, prepared: &PreparedFlush) -> SidecarFile {
        let g = self.inner.read();
        let symbols = g.interner.names().to_vec();
        let mut series = Vec::with_capacity(prepared.series.len());
        for (sid, metric_id, _) in &prepared.series {
            let Some(meta) = g.series.get(sid) else {
                continue;
            };
            let metric = g.interner.resolve(*metric_id).unwrap_or("").to_string();
            series.push(SidecarSeries::new(*sid, meta.key.owner, *metric_id, metric));
        }
        SidecarFile {
            format: SIDECAR_VERSION,
            segment_id: prepared.segment_id,
            symbols,
            series,
        }
    }

    /// Advances the segment allocator past ids observed on disk/catalog.
    pub fn advance_next_segment(&self, next_min: u64) {
        let mut g = self.inner.write();
        g.next_segment = g.next_segment.max(next_min.max(1));
    }

    /// Registers a segment discovered at startup.
    ///
    /// Every series must already exist in the series catalog with the same
    /// metric id; this method never invents a placeholder owner (which would
    /// risk attributing one series' points to `Relation(0)`).
    pub fn register_segment(
        &self,
        meta: SegmentMeta,
        series: Vec<(u64, u32, Tick, Tick, u64)>,
    ) -> NcResult<()> {
        let mut g = self.inner.write();
        if g.segments.contains_key(&meta.id) {
            return Err(NcError::Unavailable(format!(
                "segment {} is already registered",
                meta.id
            )));
        }
        for (sid, metric, _, _, _) in &series {
            let Some(existing) = g.series.get(sid) else {
                return Err(NcError::Unavailable(format!(
                    "segment {} references unknown series {sid}",
                    meta.id
                )));
            };
            if existing.key.metric.0 != *metric {
                return Err(NcError::Unavailable(format!(
                    "segment {} series {sid} metric mismatch: file has {metric}, catalog has {}",
                    meta.id, existing.key.metric.0
                )));
            }
        }
        g.next_segment = g.next_segment.max(meta.id.saturating_add(1));
        for (sid, _, s, e, count) in series {
            if let Some(entry) = g.series.get_mut(&sid) {
                entry.first_ts = entry.first_ts.min(s);
                entry.last_ts = entry.last_ts.max(e);
                entry.points += count;
                entry.blocks.push(BlockRef {
                    segment: meta.id,
                    start: s,
                    end: e,
                });
            }
            g.next_series = g.next_series.max(sid.saturating_add(1));
        }
        self.decoded.write().remove(meta.id);
        g.segments.insert(meta.id, meta);
        Ok(())
    }

    /// Restores the catalog from sqlite at startup and seeds the series id
    /// allocator with the persisted high-water mark.
    ///
    /// Every segment file is re-inspected (header, CRC and payload) and every
    /// series/metric wiring is validated before any in-memory state changes.
    /// Missing, corrupt or unmapped segments are reported as an error instead
    /// of being silently ignored.
    pub fn restore_catalog(
        &self,
        symbols: Vec<String>,
        series: Vec<(u64, Owner, u32)>,
        segments: Vec<SegmentMeta>,
        series_high_water: u64,
    ) -> NcResult<()> {
        let mut inspected = Vec::with_capacity(segments.len());
        for meta in segments {
            let info = segment::inspect(&meta.path).map_err(|err| {
                NcError::Unavailable(format!(
                    "metric segment {} at {} is missing or corrupt: {err}",
                    meta.id,
                    meta.path.display()
                ))
            })?;
            validate_segment_meta(&meta, &info)?;
            inspected.push((meta, info));
        }
        self.restore_validated(symbols, series, inspected, series_high_water)
    }

    /// Restores an already-inspected catalog snapshot.
    pub(crate) fn restore_validated(
        &self,
        symbols: Vec<String>,
        series: Vec<(u64, Owner, u32)>,
        segments: Vec<(SegmentMeta, SegmentInfo)>,
        series_high_water: u64,
    ) -> NcResult<()> {
        let interner = Interner::from_names(symbols);
        let mut series_rows: std::collections::BTreeMap<u64, (Owner, u32)> =
            std::collections::BTreeMap::new();
        let mut owner_metric: HashMap<(Owner, u32), u64> = HashMap::new();
        for (id, owner, metric) in series {
            if interner.resolve(metric).is_none() {
                return Err(NcError::Unavailable(format!(
                    "series {id} references unknown metric symbol {metric}"
                )));
            }
            if let Some(prev) = series_rows.insert(id, (owner, metric)) {
                if prev != (owner, metric) {
                    return Err(NcError::Unavailable(format!(
                        "series {id} has conflicting catalog rows"
                    )));
                }
            }
            if let Some(prev) = owner_metric.insert((owner, metric), id) {
                if prev != id {
                    return Err(NcError::Unavailable(format!(
                        "series identity {owner:?}/{metric} maps to both {prev} and {id}"
                    )));
                }
            }
        }
        let mut segment_ids: std::collections::HashSet<u64> = std::collections::HashSet::new();
        for (meta, info) in &segments {
            validate_segment_meta(meta, info)?;
            if !segment_ids.insert(meta.id) {
                return Err(NcError::Unavailable(format!(
                    "duplicate segment id {} in catalog",
                    meta.id
                )));
            }
            for block in &info.series {
                let Some(&(_, row_metric)) = series_rows.get(&block.series_id) else {
                    return Err(NcError::Unavailable(format!(
                        "segment {} references unknown series {} (missing from metric catalog)",
                        meta.id, block.series_id
                    )));
                };
                if row_metric != block.metric_id {
                    return Err(NcError::Unavailable(format!(
                        "segment {} series {} metric mismatch: file has {}, catalog has {row_metric}",
                        meta.id, block.series_id, block.metric_id
                    )));
                }
                if interner.resolve(block.metric_id).is_none() {
                    return Err(NcError::Unavailable(format!(
                        "segment {} series {} references unknown metric symbol {}",
                        meta.id, block.series_id, block.metric_id
                    )));
                }
            }
        }

        let mut g = self.inner.write();
        // A restore can bring in new segment files or replace catalog rows;
        // no decoded body from before the restore may be served afterwards.
        self.decoded.write().clear();
        g.interner = interner;
        for (id, (owner, metric)) in series_rows {
            g.lookup.insert((owner, metric), id);
            g.series.entry(id).or_insert_with(|| SeriesMeta {
                id,
                key: SeriesKey {
                    owner,
                    metric: MetricId(metric),
                },
                first_ts: Tick::MAX,
                last_ts: Tick::MIN,
                points: 0,
                blocks: Vec::new(),
            });
            g.next_series = g.next_series.max(id.saturating_add(1));
        }
        // Reserved-but-unpersisted series ids are burned, matching the graph
        // allocator: never hand out an id at or below the persisted high-water
        // mark, even when its series row never reached SQLite.
        g.next_series = g.next_series.max(series_high_water).max(1);
        g.series_ceiling = g.series_ceiling.max(series_high_water);
        rebuild_owner_index(&mut g);
        for (meta, info) in segments {
            g.next_segment = g.next_segment.max(meta.id.saturating_add(1));
            for block in &info.series {
                if let Some(series) = g.series.get_mut(&block.series_id) {
                    series.first_ts = series.first_ts.min(block.first_ts);
                    series.last_ts = series.last_ts.max(block.last_ts);
                    series.points += block.count;
                    series.blocks.push(BlockRef {
                        segment: meta.id,
                        start: block.first_ts,
                        end: block.last_ts,
                    });
                }
            }
            g.segments.insert(meta.id, meta);
        }
        Ok(())
    }

    /// All registered segments.
    pub fn segments(&self) -> Vec<SegmentMeta> {
        let mut v: Vec<SegmentMeta> = self.inner.read().segments.values().cloned().collect();
        v.sort_by_key(|m| m.id);
        v
    }

    /// Interner state, used by the catalog persistence worker.
    pub fn symbols(&self) -> Vec<String> {
        self.inner.read().interner.names().to_vec()
    }

    /// Series catalog as persisted tuples.
    pub fn series_catalog(&self) -> Vec<(u64, Owner, u32)> {
        self.inner
            .read()
            .series
            .values()
            .map(|m| (m.id, m.key.owner, m.key.metric.0))
            .collect()
    }

    /// Merged read of a series over [from, to).
    pub fn range(&self, series: u64, from: Tick, to: Tick) -> NcResult<Vec<Point>> {
        // Hold the read lock across segment file reads. GC must acquire the
        // write lock before unlinking a segment and removing its blocks, so a
        // reader can never observe a block whose file was unlinked underneath
        // it; it either sees the file or no block at all. The decoded cache is
        // only read/invalidated while this lock is held (order: inner ->
        // decoded), so a cached body can never outlive its segment.
        let g = self.inner.read();
        let Some(meta) = g.series.get(&series) else {
            return Ok(Vec::new());
        };
        let buffered: &[Point] = g.buffers.get(&series).map(Vec::as_slice).unwrap_or(&[]);
        let segs: Vec<&SegmentMeta> = meta
            .blocks
            .iter()
            .filter(|b| b.start < to && b.end >= from)
            .filter_map(|b| g.segments.get(&b.segment))
            .collect();

        // (ts, value, priority). Higher priority wins a duplicate timestamp.
        let mut merged: Vec<(Tick, f64, u32)> = Vec::new();
        for seg in segs {
            let decoded = self.decoded_segment(seg)?;
            let Some(points) = decoded.get(&series) else {
                continue;
            };
            let prio = (seg.id.min(u32::MAX as u64)) as u32;
            for p in points {
                if p.ts >= from && p.ts < to {
                    merged.push((p.ts, p.value, prio));
                }
            }
        }
        for p in buffered {
            if p.ts >= from && p.ts < to {
                merged.push((p.ts, p.value, u32::MAX));
            }
        }
        merged.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
        let mut out: Vec<Point> = Vec::with_capacity(merged.len());
        for (ts, value, _) in merged {
            match out.last_mut() {
                Some(last) if last.ts == ts => *last = Point { ts, value },
                _ => out.push(Point { ts, value }),
            }
        }
        Ok(out)
    }

    /// Returns the decoded body of `seg`, cached by segment id.
    ///
    /// Callers must hold `self.inner` (read is enough) for the whole call.
    /// That is what keeps `gc`, `commit_flush`, `register_segment` and
    /// `restore_validated` — which take the `inner` write lock before touching
    /// the cache — from invalidating an entry between lookup and decode.
    /// Lock order is always `inner` -> `decoded`; no code takes `inner` while
    /// holding `decoded`, so the two locks cannot deadlock.
    fn decoded_segment(&self, seg: &SegmentMeta) -> NcResult<Arc<HashMap<u64, Vec<Point>>>> {
        let cached = self.decoded.read().get(seg.id);
        if let Some(cached) = cached {
            return Ok(cached);
        }
        // Decode outside the cache lock. A concurrent reader may decode the
        // same segment too; the redundant map is simply replaced on insert.
        // Read/decode errors are never cached: the next call retries the file
        // and reports the error again.
        let decoded = Arc::new(segment::read_all(seg)?);
        let mut cache = self.decoded.write();
        if let Some(hit) = cache.get(seg.id) {
            return Ok(hit);
        }
        Ok(cache.insert(seg.id, decoded))
    }

    /// Aggregate over a window.
    pub fn aggregate(&self, series: u64, from: Tick, to: Tick) -> NcResult<Option<Aggregate>> {
        let points = self.range(series, from, to)?;
        Ok(Aggregate::of(&points))
    }

    /// Downsample a window into fixed width buckets.
    pub fn downsample(
        &self,
        series: u64,
        from: Tick,
        to: Tick,
        step: Tick,
    ) -> NcResult<Vec<Bucket>> {
        if step <= 0 {
            return Err(NcError::Invalid("step must be positive".into()));
        }
        let points = self.range(series, from, to)?;
        Self::bucket_points(&points, from, step)
    }

    /// Aggregates a sorted snapshot without reading a second, possibly newer window.
    pub fn bucket_points(points: &[Point], from: Tick, step: Tick) -> NcResult<Vec<Bucket>> {
        if step <= 0 {
            return Err(NcError::Invalid("step must be positive".into()));
        }
        let mut out: Vec<Bucket> = Vec::new();
        for p in points {
            let bucket_ts = p.ts - (p.ts.abs_diff(from) % step as u64) as i64;
            match out.last_mut() {
                Some(b) if b.ts == bucket_ts => {
                    b.count += 1;
                    b.avg = (b.avg * (b.count - 1) as f64 + p.value) / b.count as f64;
                    b.max = b.max.max(p.value);
                    b.min = b.min.min(p.value);
                }
                _ => out.push(Bucket {
                    ts: bucket_ts,
                    count: 1,
                    avg: p.value,
                    max: p.value,
                    min: p.value,
                }),
            }
        }
        Ok(out)
    }

    /// Total points ever ingested.
    pub fn total_points(&self) -> u64 {
        self.inner.read().total_points
    }

    /// Number of live series.
    pub fn series_count(&self) -> usize {
        self.inner.read().series.len()
    }

    /// Drops segments entirely older than the cutoff.
    ///
    /// Returns the number of segments removed and the bytes reclaimed.
    pub fn gc(&self, cutoff: Tick) -> NcResult<(usize, u64)> {
        let _guard = self.flush_lock.lock();
        let doomed: Vec<SegmentMeta> = {
            let g = self.inner.read();
            let mut v: Vec<SegmentMeta> = g
                .segments
                .values()
                .filter(|m| m.end < cutoff)
                .cloned()
                .collect();
            v.sort_by_key(|m| m.id);
            v
        };
        self.remove_segments_locked(doomed)
    }

    pub(crate) fn remove_segments_locked(
        &self,
        doomed: Vec<SegmentMeta>,
    ) -> NcResult<(usize, u64)> {
        let mut removed = 0usize;
        let mut bytes = 0u64;
        for meta in doomed {
            #[cfg(feature = "test-failpoints")]
            crate::failpoints::hit(crate::failpoints::names::METRICS_GC_REMOVE_BEFORE)
                .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
            {
                // Unlink and remove in-memory references while the write lock
                // is held: readers already inside `range` finish first, and
                // readers that start later see no block pointing at the file.
                let mut g = self.inner.write();
                if !g.segments.contains_key(&meta.id) {
                    continue;
                }
                segment::remove(&meta)?;
                crate::metrics::sidecar::remove(&crate::metrics::sidecar::sidecar_path(&meta.path));
                g.segments.remove(&meta.id);
                for m in g.series.values_mut() {
                    m.blocks.retain(|b| b.segment != meta.id);
                }
                // Drop the decoded body together with the segment while the
                // write lock still excludes readers, so post-GC reads never
                // observe data from the removed file.
                self.decoded.write().remove(meta.id);
            }
            #[cfg(feature = "test-failpoints")]
            crate::failpoints::hit(crate::failpoints::names::METRICS_GC_REMOVE_AFTER)
                .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
            bytes += meta.bytes;
            removed += 1;
        }
        Ok((removed, bytes))
    }

    /// Current wall clock in microseconds, exposed for callers that need it.
    pub fn now() -> Tick {
        now_micros()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, MetricStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = MetricStore::new(dir.path().join("metrics"), None, true);
        (dir, s)
    }

    fn sample(owner: Owner, metric: &str, ts: Tick, v: f64) -> MetricSample {
        MetricSample {
            owner,
            metric: metric.to_string(),
            ts,
            value: v,
        }
    }

    fn point_list(points: &[(Tick, f64)]) -> Vec<Point> {
        points
            .iter()
            .map(|(ts, value)| Point {
                ts: *ts,
                value: *value,
            })
            .collect()
    }

    /// The pre-cache read path (`segment::read_series` per series), kept in
    /// tests as the reference the cached path must match exactly.
    fn uncached_range(s: &MetricStore, series: u64, from: Tick, to: Tick) -> NcResult<Vec<Point>> {
        let g = s.inner.read();
        let meta = match g.series.get(&series) {
            Some(m) => m.clone(),
            None => return Ok(Vec::new()),
        };
        let buffered = g.buffers.get(&series).cloned().unwrap_or_default();
        let segs: Vec<SegmentMeta> = meta
            .blocks
            .iter()
            .filter(|b| b.start < to && b.end >= from)
            .filter_map(|b| g.segments.get(&b.segment).cloned())
            .collect();
        let mut merged: Vec<(Tick, f64, u32)> = Vec::new();
        for seg in &segs {
            if let Some(points) = segment::read_series(seg, series)? {
                let prio = (seg.id.min(u32::MAX as u64)) as u32;
                for p in points {
                    if p.ts >= from && p.ts < to {
                        merged.push((p.ts, p.value, prio));
                    }
                }
            }
        }
        for p in buffered {
            if p.ts >= from && p.ts < to {
                merged.push((p.ts, p.value, u32::MAX));
            }
        }
        merged.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
        let mut out: Vec<Point> = Vec::with_capacity(merged.len());
        for (ts, value, _) in merged {
            match out.last_mut() {
                Some(last) if last.ts == ts => *last = Point { ts, value },
                _ => out.push(Point { ts, value }),
            }
        }
        Ok(out)
    }

    #[test]
    fn ingest_and_read_from_buffer() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(1));
        let mut batch = Vec::new();
        for i in 0..100 {
            batch.push(sample(o, "rps", 1_000 + i * 10, i as f64));
        }
        let r = s.ingest(&batch).unwrap();
        assert_eq!(r.accepted, 100);
        assert_eq!(r.series_created, 1);

        let sid = s.find_series(o, "rps").unwrap();
        let pts = s.range(sid, 1_000, 2_000).unwrap();
        assert_eq!(pts.len(), 100);
        assert_eq!(pts[0].value, 0.0);
    }

    #[test]
    fn flush_then_read_from_segment() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(2));
        let batch: Vec<_> = (0..50)
            .map(|i| sample(o, "latency_p99", 5_000 + i * 10, i as f64))
            .collect();
        s.ingest(&batch).unwrap();
        let meta = s.flush().unwrap().expect("segment written");
        assert_eq!(meta.series.len(), 1);
        assert_eq!(s.buffered_points(), 0);
        assert_eq!(s.segments().len(), 1);

        let sid = s.find_series(o, "latency_p99").unwrap();
        let pts = s.range(sid, 0, 100_000).unwrap();
        assert_eq!(pts.len(), 50);
        assert_eq!(pts[49].value, 49.0);
    }

    #[test]
    fn backfill_after_flush_is_merged() {
        let (_d, s) = store();
        let o = Owner::Entity(EntityId(3));
        s.ingest(&[sample(o, "rps", 100, 1.0), sample(o, "rps", 300, 3.0)])
            .unwrap();
        s.flush().unwrap();
        s.ingest(&[sample(o, "rps", 200, 2.0)]).unwrap();

        let sid = s.find_series(o, "rps").unwrap();
        let pts = s.range(sid, 0, 1000).unwrap();
        assert_eq!(pts.len(), 3);
        assert_eq!(pts[1].ts, 200);
    }

    #[test]
    fn duplicate_timestamp_prefers_newest_ingest() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(4));
        s.ingest(&[sample(o, "rps", 100, 1.0)]).unwrap();
        s.flush().unwrap();
        s.ingest(&[sample(o, "rps", 100, 9.0)]).unwrap();
        let sid = s.find_series(o, "rps").unwrap();
        let pts = s.range(sid, 0, 1000).unwrap();
        assert_eq!(pts.len(), 1);
        assert_eq!(pts[0].value, 9.0);
    }

    #[test]
    fn aggregate_percentiles() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(5));
        let batch: Vec<_> = (1..=100)
            .map(|i| sample(o, "x", i * 10, i as f64))
            .collect();
        s.ingest(&batch).unwrap();
        let sid = s.find_series(o, "x").unwrap();
        let a = s.aggregate(sid, 0, 10_000).unwrap().unwrap();
        assert_eq!(a.count, 100);
        assert_eq!(a.sum, 5050.0);
        assert_eq!(a.min, 1.0);
        assert_eq!(a.max, 100.0);
        assert!((a.avg - 50.5).abs() < 1e-9);
        assert_eq!(a.p99, 99.0);
    }

    #[test]
    fn downsample_buckets() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(6));
        let batch: Vec<_> = (0..60)
            .map(|i| sample(o, "rps", i * 1_000_000, i as f64))
            .collect();
        s.ingest(&batch).unwrap();
        let sid = s.find_series(o, "rps").unwrap();
        let buckets = s.downsample(sid, 0, 60_000_000, 10_000_000).unwrap();
        assert_eq!(buckets.len(), 6);
        assert_eq!(buckets[0].count, 10);
        assert!((buckets[0].avg - 4.5).abs() < 1e-9);
    }

    #[test]
    fn gc_removes_old_segments() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(7));
        s.ingest(&[sample(o, "rps", 100, 1.0)]).unwrap();
        s.flush().unwrap();
        s.ingest(&[sample(o, "rps", 10_000, 2.0)]).unwrap();
        s.flush().unwrap();
        assert_eq!(s.segments().len(), 2);
        let (removed, bytes) = s.gc(5_000).unwrap();
        assert_eq!(removed, 1);
        assert!(bytes > 0);
        assert_eq!(s.segments().len(), 1);
    }

    #[test]
    fn percentile_rank_uses_nearest_rank() {
        let pts: Vec<Point> = (1..=1000)
            .map(|i| Point {
                ts: i,
                value: i as f64,
            })
            .collect();
        let a = Aggregate::of(&pts).unwrap();
        assert_eq!(a.p99, 990.0);
        assert_eq!(a.p50, 500.0);
        assert!(Aggregate::of(&[]).is_none());
    }

    #[test]
    fn restore_catalog_rejects_missing_corrupt_and_unmapped_segments() {
        let dir = tempfile::tempdir().unwrap();
        let metrics_dir = dir.path().join("metrics");
        let store = MetricStore::new(&metrics_dir, None, true);
        let owner = Owner::Relation(RelationId(9));
        let points = vec![
            Point {
                ts: 100,
                value: 1.0,
            },
            Point {
                ts: 200,
                value: 2.0,
            },
        ];
        let meta =
            segment::write_segment(&metrics_dir, 1, 100, 200, &[(7, 0, points)], true).unwrap();

        let mut missing = meta.clone();
        missing.path = metrics_dir.join("seg-0000000099.ncm");
        assert!(
            store
                .restore_catalog(vec!["rps".into()], vec![(7, owner, 0)], vec![missing], 0)
                .is_err(),
            "a missing segment file must not be silently ignored"
        );

        let unmapped = store.restore_catalog(vec!["rps".into()], vec![], vec![meta.clone()], 0);
        assert!(
            unmapped.is_err(),
            "unknown series must be rejected, not guessed"
        );

        let no_symbol = store.restore_catalog(vec![], vec![(7, owner, 0)], vec![meta.clone()], 0);
        assert!(no_symbol.is_err(), "unknown metric symbol must be rejected");

        let corrupt_path = metrics_dir.join("seg-0000000002.ncm");
        let bytes = std::fs::read(&meta.path).unwrap();
        let mut corrupt = bytes.clone();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0xff;
        std::fs::write(&corrupt_path, corrupt).unwrap();
        let mut corrupt_meta = meta.clone();
        corrupt_meta.id = 2;
        corrupt_meta.path = corrupt_path;
        assert!(
            store
                .restore_catalog(
                    vec!["rps".into()],
                    vec![(7, owner, 0)],
                    vec![corrupt_meta],
                    0
                )
                .is_err(),
            "a corrupt segment file must be rejected"
        );

        store
            .restore_catalog(vec!["rps".into()], vec![(7, owner, 0)], vec![meta], 0)
            .unwrap();
        assert_eq!(store.segments().len(), 1);
        assert_eq!(store.series_count(), 1);
        assert_eq!(store.range(7, 0, 1_000).unwrap().len(), 2);
    }

    #[test]
    fn owner_index_tracks_series_creation() {
        let (_d, s) = store();
        let rel = Owner::Relation(RelationId(10));
        let ent = Owner::Entity(EntityId(20));
        s.ingest(&[
            sample(rel, "rps", 100, 1.0),
            sample(rel, "latency", 100, 2.0),
            sample(ent, "rps", 100, 3.0),
        ])
        .unwrap();
        let extra = s.series_id(rel, "error_count").unwrap();

        let mut rows = s.series_of(rel);
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            rows.iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            vec!["error_count", "latency", "rps"]
        );
        assert!(rows.iter().any(|(_, id)| *id == extra));
        let ids: std::collections::HashSet<u64> = rows.iter().map(|(_, id)| *id).collect();
        assert_eq!(ids.len(), 3, "owner index must not contain duplicates");
        let ent_rows = s.series_of(ent);
        assert_eq!(ent_rows.len(), 1);
        assert_eq!(ent_rows[0].0, "rps");
        assert!(s.series_of(Owner::Entity(EntityId(999))).is_empty());
        // The index must not change what a series id lookup returns.
        for (name, id) in &rows {
            assert_eq!(s.find_series(rel, name), Some(*id));
        }

        // `find_series` must not intern unknown names (the old scan did not).
        let before = s.symbols();
        assert_eq!(s.find_series(rel, "never_interned"), None);
        assert_eq!(s.symbols(), before);
    }

    #[test]
    fn owner_index_rebuilt_from_restored_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let metrics_dir = dir.path().join("metrics");
        let a = Owner::Relation(RelationId(31));
        let b = Owner::Entity(EntityId(32));
        let writer = MetricStore::new(&metrics_dir, None, false);
        writer
            .ingest(&[
                sample(a, "rps", 100, 1.0),
                sample(a, "latency", 100, 2.0),
                sample(a, "rps", 200, 3.0),
                sample(b, "rps", 100, 4.0),
            ])
            .unwrap();
        let meta = writer.flush().unwrap().expect("segment");
        let symbols = writer.symbols();
        let series = writer.series_catalog();

        let restored = MetricStore::new(&metrics_dir, None, false);
        restored
            .restore_catalog(symbols.clone(), series.clone(), vec![meta.clone()], 0)
            .unwrap();
        assert_eq!(restored.series_of(a).len(), 2);
        assert_eq!(restored.series_of(b).len(), 1);
        let unique: std::collections::HashSet<u64> =
            restored.series_of(a).iter().map(|(_, id)| *id).collect();
        assert_eq!(unique.len(), 2);
        let sid_a = restored.find_series(a, "rps").unwrap();
        assert_eq!(restored.range(sid_a, 0, 1_000).unwrap().len(), 2);
        assert_eq!(
            restored
                .range(restored.find_series(b, "rps").unwrap(), 0, 1_000)
                .unwrap()
                .len(),
            1
        );

        // Restoring the same catalog again must rebuild the index without
        // duplicating owner rows, and must drop any warm decoded cache.
        assert_eq!(restored.decoded.read().len(), 1);
        restored
            .restore_catalog(symbols.clone(), series.clone(), vec![meta.clone()], 0)
            .unwrap();
        assert_eq!(
            restored.decoded.read().len(),
            0,
            "restore must clear decoded cache"
        );
        assert_eq!(restored.series_of(a).len(), 2);
        assert_eq!(restored.series_of(b).len(), 1);
        let unique: std::collections::HashSet<u64> =
            restored.series_of(a).iter().map(|(_, id)| *id).collect();
        assert_eq!(unique.len(), 2);
        assert_eq!(restored.range(sid_a, 0, 1_000).unwrap().len(), 2);
    }

    #[test]
    fn decoded_cache_matches_uncached_merge_semantics() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(41));
        // Segment 1: duplicate buffer timestamp resolves to the last point;
        // two series share one decoded segment body.
        s.ingest(&[
            sample(o, "rps", 100, 1.0),
            sample(o, "rps", 200, 2.0),
            sample(o, "rps", 200, 2.5),
            sample(o, "rps", 300, 3.0),
            sample(o, "latency", 150, 10.0),
            sample(o, "latency", 350, 20.0),
        ])
        .unwrap();
        s.flush().unwrap().expect("segment 1");
        // Segment 2 overlaps ts=100/150 and adds later points.
        s.ingest(&[
            sample(o, "rps", 100, 1.5),
            sample(o, "rps", 250, 4.0),
            sample(o, "rps", 400, 5.0),
            sample(o, "latency", 150, 11.0),
            sample(o, "latency", 500, 40.0),
        ])
        .unwrap();
        s.flush().unwrap().expect("segment 2");
        // Live buffer: wins over every segment for the same timestamp.
        s.ingest(&[
            sample(o, "rps", 200, 9.0),
            sample(o, "rps", 400, 6.0),
            sample(o, "rps", 500, 7.0),
            sample(o, "latency", 500, 41.0),
            sample(o, "latency", 600, 50.0),
        ])
        .unwrap();

        let rps = s.find_series(o, "rps").unwrap();
        let latency = s.find_series(o, "latency").unwrap();
        let windows = [
            (0, 1_000),
            (100, 300),
            (100, 250),
            (200, 201),
            (0, 101),
            (250, 450),
            (500, Tick::MAX),
            (0, 0),
        ];
        for (from, to) in windows {
            for sid in [rps, latency] {
                let cached = s.range(sid, from, to).unwrap();
                let reference = uncached_range(&s, sid, from, to).unwrap();
                assert_eq!(
                    cached, reference,
                    "cached range differs from read_series path for series {sid} [{from}, {to})"
                );
                assert_eq!(
                    s.aggregate(sid, from, to).unwrap(),
                    Aggregate::of(&reference),
                    "cached aggregate differs for series {sid} [{from}, {to})"
                );
            }
        }

        assert_eq!(
            s.range(rps, 0, 1_000).unwrap(),
            point_list(&[
                (100, 1.5),
                (200, 9.0),
                (250, 4.0),
                (300, 3.0),
                (400, 6.0),
                (500, 7.0),
            ])
        );
        assert_eq!(
            s.range(latency, 0, 1_000).unwrap(),
            point_list(&[(150, 11.0), (350, 20.0), (500, 41.0), (600, 50.0)])
        );

        // Downsampling consumes `range` and must match the uncached path too.
        let cached_buckets = s.downsample(rps, 0, 1_000, 200).unwrap();
        let reference_buckets =
            downsample_reference(&uncached_range(&s, rps, 0, 1_000).unwrap(), 0, 200);
        assert_eq!(cached_buckets.len(), reference_buckets.len());
        for (a, b) in cached_buckets.iter().zip(reference_buckets.iter()) {
            assert_eq!((a.ts, a.count), (b.ts, b.count));
            assert_eq!(a.avg.to_bits(), b.avg.to_bits());
            assert_eq!(a.max.to_bits(), b.max.to_bits());
            assert_eq!(a.min.to_bits(), b.min.to_bits());
        }
        assert_eq!(
            cached_buckets
                .iter()
                .map(|b| (b.ts, b.count))
                .collect::<Vec<_>>(),
            vec![(0, 1), (200, 3), (400, 2)]
        );

        // One shared decoded map per segment, reused by both series.
        assert_eq!(s.decoded.read().len(), 2);
    }

    fn downsample_reference(points: &[Point], from: Tick, step: Tick) -> Vec<Bucket> {
        let mut out: Vec<Bucket> = Vec::new();
        for p in points {
            let bucket_ts = from + ((p.ts - from) / step) * step;
            match out.last_mut() {
                Some(b) if b.ts == bucket_ts => {
                    b.count += 1;
                    b.avg = (b.avg * (b.count - 1) as f64 + p.value) / b.count as f64;
                    b.max = b.max.max(p.value);
                    b.min = b.min.min(p.value);
                }
                _ => out.push(Bucket {
                    ts: bucket_ts,
                    count: 1,
                    avg: p.value,
                    max: p.value,
                    min: p.value,
                }),
            }
        }
        out
    }

    #[test]
    fn decoded_cache_is_bounded_and_evicts_oldest() {
        fn points_map(entries: &[(u64, usize)]) -> Arc<HashMap<u64, Vec<Point>>> {
            let mut map = HashMap::new();
            for (sid, count) in entries {
                map.insert(
                    *sid,
                    (0..*count as Tick)
                        .map(|i| Point {
                            ts: i,
                            value: i as f64,
                        })
                        .collect::<Vec<_>>(),
                );
            }
            Arc::new(map)
        }

        let mut cache = DecodedCache::default();
        cache.insert_with_limits(1, points_map(&[(10, 2)]), 2, 10);
        cache.insert_with_limits(2, points_map(&[(20, 3)]), 2, 10);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.points, 5);
        // Hits do not reorder: eviction is FIFO by insertion.
        assert!(cache.get(1).is_some());
        cache.insert_with_limits(3, points_map(&[(30, 1)]), 2, 10);
        assert!(cache.get(1).is_none());
        assert!(cache.get(2).is_some());
        assert!(cache.get(3).is_some());
        assert_eq!(cache.points, 4);
        // Replacing an existing id leaves one entry and counts its points once.
        cache.insert_with_limits(2, points_map(&[(20, 1)]), 2, 10);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.points, 2);
        cache.insert_with_limits(4, points_map(&[(40, 4)]), 2, 10);
        assert_eq!(cache.points, 5);
        assert!(cache.get(2).is_some());
        assert!(cache.get(4).is_some());
        // Point budget: 5 + 5 = 10 fits, then evict enough oldest entries to
        // stay under the segment count.
        cache.insert_with_limits(5, points_map(&[(50, 5)]), 2, 10);
        assert_eq!(cache.points, 9);
        assert!(cache.get(4).is_some());
        assert!(cache.get(5).is_some());
        // A single segment larger than the whole budget is served but not kept.
        cache.insert_with_limits(6, points_map(&[(60, 11)]), 2, 10);
        assert!(cache.get(6).is_none());
        assert_eq!(cache.len(), 2);
        cache.clear();
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.points, 0);
    }

    #[test]
    fn decoded_cache_evicts_oldest_segment_under_production_limit() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(55));
        let total = DECODED_CACHE_MAX_SEGMENTS + 1;
        for i in 0..total {
            s.ingest(&[sample(o, "rps", (i as Tick + 1) * 100, i as f64)])
                .unwrap();
            s.flush().unwrap().expect("segment");
        }
        let sid = s.find_series(o, "rps").unwrap();
        let all = s.range(sid, 0, Tick::MAX).unwrap();
        assert_eq!(all.len(), total);
        assert_eq!(s.decoded.read().len(), DECODED_CACHE_MAX_SEGMENTS);
        let first_id = s.segments()[0].id;
        assert!(
            s.decoded.read().get(first_id).is_none(),
            "oldest segment must be evicted"
        );
        // The evicted segment is re-decoded from disk on demand.
        let first = s.range(sid, 0, 101).unwrap();
        assert_eq!(first, point_list(&[(100, 0.0)]));
        assert_eq!(s.decoded.read().len(), DECODED_CACHE_MAX_SEGMENTS);
        assert_eq!(s.range(sid, 0, Tick::MAX).unwrap().len(), total);
    }

    #[test]
    fn gc_invalidates_decoded_cache() {
        let (_d, s) = store();
        let o = Owner::Relation(RelationId(71));
        s.ingest(&[sample(o, "rps", 100, 1.0)]).unwrap();
        s.flush().unwrap().expect("old segment");
        s.ingest(&[sample(o, "rps", 10_000, 2.0)]).unwrap();
        s.flush().unwrap().expect("new segment");
        let sid = s.find_series(o, "rps").unwrap();

        let all = s.range(sid, 0, Tick::MAX).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(s.decoded.read().len(), 2);
        let old_id = s.segments()[0].id;

        let (removed, bytes) = s.gc(5_000).unwrap();
        assert_eq!(removed, 1);
        assert!(bytes > 0);
        assert!(
            s.decoded.read().get(old_id).is_none(),
            "GC must drop the decoded body of the removed segment"
        );
        assert_eq!(s.decoded.read().len(), 1);
        let after = s.range(sid, 0, Tick::MAX).unwrap();
        assert_eq!(after, point_list(&[(10_000, 2.0)]));

        // A flush committed after GC must be visible even though other bodies
        // were already cached.
        s.ingest(&[sample(o, "rps", 20_000, 3.0)]).unwrap();
        s.flush().unwrap().expect("post-GC segment");
        let newest = s.range(sid, 0, Tick::MAX).unwrap();
        assert_eq!(
            newest.iter().map(|p| (p.ts, p.value)).collect::<Vec<_>>(),
            vec![(10_000, 2.0), (20_000, 3.0)]
        );
        assert_eq!(s.decoded.read().len(), 2);
    }

    #[test]
    fn corrupt_segment_is_an_error_and_is_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let metrics_dir = dir.path().join("metrics");
        let s = MetricStore::new(&metrics_dir, None, false);
        let o = Owner::Relation(RelationId(81));
        s.ingest(&[sample(o, "rps", 100, 1.0), sample(o, "rps", 200, 2.0)])
            .unwrap();
        let meta = s.flush().unwrap().expect("segment");
        let sid = s.find_series(o, "rps").unwrap();
        // Corrupt the checksum after the segment is registered but before any
        // read has populated the decoded cache.
        let mut bytes = std::fs::read(&meta.path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&meta.path, &bytes).unwrap();

        for _ in 0..2 {
            assert!(s.range(sid, 0, 1_000).is_err());
            assert!(s.aggregate(sid, 0, 1_000).is_err());
            assert!(s.downsample(sid, 0, 1_000, 500).is_err());
            assert_eq!(
                s.decoded.read().len(),
                0,
                "a segment read error must not be cached"
            );
        }
    }
}
