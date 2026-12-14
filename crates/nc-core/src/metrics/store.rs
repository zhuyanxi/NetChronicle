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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::RwLock;

use crate::error::{NcError, NcResult};
use crate::graph::store::{IdHighWater, IdKind, ID_RESERVE_BLOCK};
use crate::metrics::gorilla::{self, Point};
use crate::metrics::segment::{self, SegmentMeta};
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
#[derive(Debug, Clone, Copy, PartialEq)]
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
#[derive(Debug, Clone, Copy)]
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
    buffers: HashMap<u64, Vec<Point>>,
    segments: HashMap<u64, SegmentMeta>,
    next_series: u64,
    series_ceiling: u64,
    total_points: u64,
    next_segment: u64,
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

/// Columnar metric store.
pub struct MetricStore {
    dir: PathBuf,
    inner: RwLock<MetricInner>,
    high_water: Option<Arc<dyn IdHighWater>>,
    compress: bool,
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
                buffers: HashMap::new(),
                segments: HashMap::new(),
                next_series: 1,
                series_ceiling: 0,
                total_points: 0,
                next_segment: 1,
            }),
            high_water,
            compress,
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
        let mid = g
            .interner
            .iter()
            .find(|(_, n)| *n == metric)
            .map(|(i, _)| i)?;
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
        Ok(id)
    }

    /// Catalog entry for a series.
    pub fn series_meta(&self, id: u64) -> Option<SeriesMeta> {
        self.inner.read().series.get(&id).cloned()
    }

    /// All series attached to an owner.
    pub fn series_of(&self, owner: Owner) -> Vec<(String, u64)> {
        let g = self.inner.read();
        g.series
            .values()
            .filter(|m| m.key.owner == owner)
            .map(|m| {
                (
                    g.interner.resolve(m.key.metric.0).unwrap_or("").to_string(),
                    m.id,
                )
            })
            .collect()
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

    /// Seals every buffered point into one new segment.
    ///
    /// Returns the new segment metadata, or None when nothing was buffered.
    pub fn flush(&self) -> NcResult<Option<SegmentMeta>> {
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::METRICS_FLUSH_BEFORE)
            .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
        let mut g = self.inner.write();
        if g.buffers.is_empty() {
            return Ok(None);
        }
        let buffers = std::mem::take(&mut g.buffers);
        let mut prepared: Vec<(u64, u32, Vec<Point>)> = Vec::with_capacity(buffers.len());
        let mut start = Tick::MAX;
        let mut end = Tick::MIN;
        for (sid, mut points) in buffers {
            gorilla::normalize(&mut points);
            if points.is_empty() {
                continue;
            }
            start = start.min(points[0].ts);
            end = end.max(points[points.len() - 1].ts);
            let metric = g.series.get(&sid).map(|m| m.key.metric.0).unwrap_or(0);
            prepared.push((sid, metric, points));
        }
        if prepared.is_empty() {
            return Ok(None);
        }
        let segment_id = g.next_segment;
        g.next_segment += 1;
        drop(g);
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::METRICS_FLUSH_BEFORE_WRITE)
            .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;

        let meta =
            segment::write_segment(&self.dir, segment_id, start, end, &prepared, self.compress)?;

        let mut g = self.inner.write();
        for (sid, _, points) in &prepared {
            if let Some(m) = g.series.get_mut(sid) {
                m.blocks.push(BlockRef {
                    segment: meta.id,
                    start: points.first().map(|p| p.ts).unwrap_or(start),
                    end: points.last().map(|p| p.ts).unwrap_or(end),
                });
            }
        }
        g.segments.insert(meta.id, meta.clone());
        drop(g);
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::METRICS_FLUSH_AFTER)
            .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
        Ok(Some(meta))
    }

    /// Registers a segment discovered at startup.
    pub fn register_segment(&self, meta: SegmentMeta, series: Vec<(u64, u32, Tick, Tick, u64)>) {
        let mut g = self.inner.write();
        g.next_segment = g.next_segment.max(meta.id + 1);
        for (sid, metric, s, e, count) in series {
            let entry = g.series.entry(sid).or_insert_with(|| SeriesMeta {
                id: sid,
                key: SeriesKey {
                    owner: Owner::Relation(RelationId(0)),
                    metric: MetricId(metric),
                },
                first_ts: s,
                last_ts: e,
                points: 0,
                blocks: Vec::new(),
            });
            entry.first_ts = entry.first_ts.min(s);
            entry.last_ts = entry.last_ts.max(e);
            entry.points += count;
            entry.blocks.push(BlockRef {
                segment: meta.id,
                start: s,
                end: e,
            });
            g.next_series = g.next_series.max(sid + 1);
        }
        g.segments.insert(meta.id, meta);
    }

    /// Restores the catalog from sqlite at startup and seeds the series id
    /// allocator with the persisted high-water mark.
    pub fn restore_catalog(
        &self,
        symbols: Vec<String>,
        series: Vec<(u64, Owner, u32)>,
        segments: Vec<SegmentMeta>,
        series_high_water: u64,
    ) {
        let mut g = self.inner.write();
        g.interner = Interner::from_names(symbols);
        for (id, owner, metric) in series {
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
            g.next_series = g.next_series.max(id + 1);
        }
        // Reserved-but-unpersisted series ids are burned, matching the graph
        // allocator: never hand out an id at or below the persisted high-water
        // mark, even when its series row never reached SQLite.
        g.next_series = g.next_series.max(series_high_water).max(1);
        g.series_ceiling = g.series_ceiling.max(series_high_water);
        for meta in segments {
            g.next_segment = g.next_segment.max(meta.id + 1);
            let ids: Vec<u64> = meta.series.clone();
            g.segments.insert(meta.id, meta.clone());
            for sid in ids {
                if let Some(m) = g.series.get_mut(&sid) {
                    m.blocks.push(BlockRef {
                        segment: meta.id,
                        start: meta.start,
                        end: meta.end,
                    });
                }
            }
        }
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
        let (blocks, buffered) = {
            let g = self.inner.read();
            let meta = match g.series.get(&series) {
                Some(m) => m.clone(),
                None => return Ok(Vec::new()),
            };
            let blocks: Vec<BlockRef> = meta
                .blocks
                .iter()
                .filter(|b| b.start < to && b.end >= from)
                .copied()
                .collect();
            let buffered = g.buffers.get(&series).cloned().unwrap_or_default();
            let segs: Vec<SegmentMeta> = blocks
                .iter()
                .filter_map(|b| g.segments.get(&b.segment).cloned())
                .collect();
            (segs, buffered)
        };

        // (ts, value, priority). Higher priority wins a duplicate timestamp.
        let mut merged: Vec<(Tick, f64, u32)> = Vec::new();
        for seg in &blocks {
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
        let doomed: Vec<SegmentMeta> = {
            let g = self.inner.read();
            g.segments
                .values()
                .filter(|m| m.end < cutoff)
                .cloned()
                .collect()
        };
        let mut removed = 0usize;
        let mut bytes = 0u64;
        for meta in doomed {
            #[cfg(feature = "test-failpoints")]
            crate::failpoints::hit(crate::failpoints::names::METRICS_GC_REMOVE_BEFORE)
                .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
            segment::remove(&meta)?;
            #[cfg(feature = "test-failpoints")]
            crate::failpoints::hit(crate::failpoints::names::METRICS_GC_REMOVE_AFTER)
                .map_err(|msg| NcError::Unavailable(format!("injected failure: {msg}")))?;
            bytes += meta.bytes;
            removed += 1;
            let mut g = self.inner.write();
            g.segments.remove(&meta.id);
            for m in g.series.values_mut() {
                m.blocks.retain(|b| b.segment != meta.id);
            }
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
}
