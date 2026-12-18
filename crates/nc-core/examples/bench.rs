//! NC-015 performance benchmark harness for the NetChronicle storage engine.
//!
//! This is a deliberately dependency-light, single-run wall-clock benchmark:
//! no Criterion, no sampling statistics. It builds a deterministic synthetic
//! fixture, times every NC-015 work item once with [`std::time::Instant`],
//! samples the process RSS with `ps` (falling back to `/proc/self/status`), and
//! emits a reproducible JSON report plus a summary table on stdout.
//!
//! Run it through `scripts/bench.sh` (which adds host/toolchain metadata):
//!
//! ```text
//! ./scripts/bench.sh --profile smoke
//! ./scripts/bench.sh --profile full --out docs/performance-baseline.json
//! ```
//!
//! Direct invocation:
//!
//! ```text
//! cargo run --release -p nc-core --example bench -- --profile full --out /tmp/perf.json
//! ```
//!
//! Options:
//!
//! * `--profile smoke|full` (default `smoke`) - fixture size; see [`PROFILES`].
//! * `--out PATH` - JSON report path (default `target/bench/performance-<profile>.json`).
//! * `--keep-dir PATH` - keep the benchmark data directory for follow-up console
//!   validation (`PATH` is a server `--data-dir`; the engine lives in
//!   `PATH/engine`). The directory must not already exist.
//!
//! The fixture and every checksum are deterministic: the same profile must
//! produce the same counts and `sanity.checksums` values on every run (only
//! timings and RSS vary). See `docs/performance.md` for the baseline, the
//! worst paths this harness is designed to expose and the NC-016 targets.

#![recursion_limit = "256"]
// `is_multiple_of` is newer than the workspace MSRV (1.82); keep `% n == 0`.
#![allow(clippy::manual_is_multiple_of)]

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use nc_core::graph::snapshot::GraphSnapshot;
use nc_core::graph::store::{Direction, EntityEvent, RelationEvent};
use nc_core::graph::wal::SyncMode;
use nc_core::metrics::store::{AggKind, MetricSample, Owner};
use nc_core::metrics::{Aggregate, Bucket, Point};
use nc_core::model::{EntityId, EntityRef, PropValue, Props, RelationId};
use nc_core::query::{CmpOp, DiffResult, MetricPredicate, PathWeight, Subgraph, TimeContext};
use nc_core::{Database, DbConfig};

/// Identifies the JSON report layout.
const SCHEMA: &str = "netchronicle.performance.v1";

/// Base valid time (microseconds since the Unix epoch, 2023-11-14T22:13:20Z).
const BASE: i64 = 1_700_000_000_000_000;
/// One observation window: 30 seconds, the product's metric cadence.
const STEP: i64 = 30_000_000;
/// Entity kind interned for the whole fixture.
const KIND: &str = "svc";
/// Relation type of the unmonitored bulk graph.
const CALLS: &str = "calls";
/// Relation type of the monitored subgraph (every edge has metric series).
const ROUTES: &str = "routes_to";
/// Metric series attached to every monitored edge.
const METRICS: [&str; 3] = ["rps", "latency_p99", "error_count"];
/// Route offsets used for the monitored ring topology.
const ROUTE_OFFSETS: [u64; 3] = [1, 2, 5];
/// `as_of` / `during` / `diff` limit that means "no limit" for this fixture.
const LIMIT_ALL: usize = 1_000_000;
/// Destination of the hop-weighted PATH benchmark (dense entity id).
const PATH_HOPS_DST: u64 = 36;
/// Destination of the metric-weighted PATH benchmark (1 -> 6 -> 11).
const PATH_METRIC_DST: u64 = 11;
/// Start vertex for both TRAVERSE benchmarks. Its outgoing routes have ids
/// whose `avg(rps)` straddle the metric predicate threshold.
const TRAVERSE_START: u64 = 10;
/// `traverse` node limit; deliberately above the reachable set so no walk is
/// truncated and counts are deterministic.
const TRAVERSE_MAX_NODES: usize = 100_000;

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Cli {
    profile: String,
    out: Option<PathBuf>,
    keep_dir: Option<PathBuf>,
}

fn usage() -> &'static str {
    "NetChronicle NC-015 benchmark\n\
     \n\
     Usage: bench [--profile smoke|full] [--out PATH] [--keep-dir PATH]\n\
     \n\
     Options:\n\
       --profile NAME   fixture profile: smoke (default) or full\n\
       --out PATH       write the JSON report here (default target/bench/performance-<profile>.json)\n\
       --keep-dir PATH  keep the server-compatible data directory at PATH (must not exist)\n\
       -h, --help       show this help\n"
}

fn parse_cli() -> Result<Cli, String> {
    let mut profile = "smoke".to_string();
    let mut out: Option<PathBuf> = None;
    let mut keep_dir: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--profile" | "-p" => {
                profile = args
                    .next()
                    .ok_or_else(|| "--profile needs a value".to_string())?;
            }
            "--out" | "-o" => {
                out = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--out needs a value".to_string())?,
                ));
            }
            "--keep-dir" => {
                keep_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--keep-dir needs a value".to_string())?,
                ));
            }
            "--help" | "-h" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}; try --help")),
        }
    }
    Ok(Cli {
        profile,
        out,
        keep_dir,
    })
}

// ---------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------

/// Shape of one benchmark fixture. Every dimension is derived from these
/// numbers in [`Fixture::new`] and printed in the report.
#[derive(Debug, Clone, Copy)]
struct Profile {
    id: &'static str,
    summary: &'static str,
    /// Persistent vertices created in the initial batch; dense ids `1..=base_entities`.
    base_entities: u64,
    /// Vertices added at `late_entity_window` (one `calls` edge each).
    late_entities: u64,
    /// Window index at which the late entities and edges appear.
    late_entity_window: usize,
    /// Relations present at the last window, including the late edges.
    total_relations: u64,
    /// Monitored `routes_to` edges (inserted first, so their ids are `0..route_edges`).
    route_edges: u64,
    /// Out-degree of the deterministic hash-seeded `calls` graph.
    calls_out_degree: u64,
    /// Calls edges that receive a property version on every window after 0.
    churned_relations: u64,
    /// Number of 30s observation windows.
    windows: usize,
    /// Relation events per bulk ingest commit.
    relation_batch: usize,
    /// Route edges that the metric overlay actually materialises (limit).
    overlay_edges: u64,
    /// Series sampled by the range micro-benchmark.
    range_series: u64,
    /// Series sampled by the aggregate micro-benchmark.
    aggregate_series: u64,
    /// Series sampled by the downsample micro-benchmark.
    downsample_series: u64,
    /// Lookups per identity micro-benchmark.
    identity_entity_lookups: u64,
    identity_relation_lookups: u64,
    identity_series_lookups: u64,
    identity_series_of_calls: u64,
    identity_adjacency_calls: u64,
    /// `traverse` depth for the plain walk.
    traverse_plain_depth: u8,
    /// `traverse` depth for the metric-filtered walk.
    traverse_metric_depth: u8,
    /// Metric predicate threshold: `avg(rps) >= 100 + 10*mean_w + threshold_offset`.
    metric_threshold_offset: f64,
}

const PROFILES: [Profile; 2] = [
    Profile {
        id: "smoke",
        summary: "small CI/manual gate: 1k entities, 5k relations, 6 metric windows",
        base_entities: 1_000,
        late_entities: 10,
        late_entity_window: 4,
        total_relations: 5_000,
        route_edges: 300,
        calls_out_degree: 4,
        churned_relations: 250,
        windows: 6,
        relation_batch: 1_000,
        overlay_edges: 50,
        range_series: 50,
        aggregate_series: 50,
        downsample_series: 10,
        identity_entity_lookups: 2_000,
        identity_relation_lookups: 1_000,
        identity_series_lookups: 1_000,
        identity_series_of_calls: 50,
        identity_adjacency_calls: 200,
        traverse_plain_depth: 3,
        traverse_metric_depth: 2,
        metric_threshold_offset: 20.0,
    },
    Profile {
        id: "full",
        summary: "scale baseline: 10k entities, 100k relations, 10 metric windows",
        base_entities: 10_000,
        late_entities: 50,
        late_entity_window: 4,
        total_relations: 100_000,
        route_edges: 3_000,
        calls_out_degree: 9,
        churned_relations: 2_000,
        windows: 10,
        relation_batch: 10_000,
        overlay_edges: 200,
        range_series: 100,
        aggregate_series: 100,
        downsample_series: 10,
        identity_entity_lookups: 10_000,
        identity_relation_lookups: 5_000,
        identity_series_lookups: 5_000,
        identity_series_of_calls: 200,
        identity_adjacency_calls: 500,
        traverse_plain_depth: 3,
        traverse_metric_depth: 2,
        metric_threshold_offset: 20.0,
    },
];

fn profile_by_id(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == id)
}

// ---------------------------------------------------------------------------
// Fixture topology
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EdgeKind {
    /// Monitored `routes_to` edge: it has three metric series.
    Route,
    /// Bulk `calls` edge.
    Calls,
    /// `calls` edge introduced together with a late entity.
    LateCalls,
}

impl EdgeKind {
    fn rel_type(self) -> &'static str {
        match self {
            EdgeKind::Route => ROUTES,
            EdgeKind::Calls | EdgeKind::LateCalls => CALLS,
        }
    }

    fn tag(self) -> u64 {
        match self {
            EdgeKind::Route => 1,
            EdgeKind::Calls => 2,
            EdgeKind::LateCalls => 3,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    src: u64,
    dst: u64,
    kind: EdgeKind,
}

/// Deterministic topology plus the derived dimensions used by both the
/// assertion model and the report.
struct Fixture {
    profile: &'static Profile,
    total_entities: u64,
    route_nodes: u64,
    initial_relations: u64,
    calls_initial: u64,
    extra_calls: u64,
    edges: Vec<Edge>,
    /// Global relation ids of the churned `calls` edges, ascending.
    churned_edges: Vec<u64>,
    expected_versions: u64,
    expected_commits: u64,
    expected_anchors: u64,
}

/// SplitMix64-style hash used to pick `calls` targets deterministically.
fn mix_target(i: u64, attempt: u64, n: u64) -> u64 {
    let mut x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ attempt.wrapping_add(1).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ 0x94D0_49BB_1331_11EB;
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    x % n
}

fn entity_key(id: u64) -> String {
    format!("svc-{id:05}")
}

fn entity_ref(id: u64) -> EntityRef {
    EntityRef::new(KIND, entity_key(id))
}

impl Fixture {
    fn new(profile: &'static Profile) -> Fixture {
        let total_entities = profile.base_entities + profile.late_entities;
        let route_nodes = profile.route_edges / ROUTE_OFFSETS.len() as u64;
        assert_eq!(
            route_nodes * ROUTE_OFFSETS.len() as u64,
            profile.route_edges
        );
        let late_edges = profile.late_entities;
        let initial_relations = profile.total_relations - late_edges;
        let calls_initial = initial_relations - profile.route_edges;
        let extra_calls = calls_initial - profile.calls_out_degree * profile.base_entities;
        assert!(
            extra_calls <= profile.base_entities,
            "profile shape does not fit the calls graph"
        );
        assert!(profile.churned_relations <= calls_initial);
        assert!(profile.late_entities > 0 && profile.late_entity_window < profile.windows);
        assert!(profile.overlay_edges <= profile.route_edges);
        assert_eq!(
            profile.windows % 2,
            0,
            "downsample size assumes an even window count"
        );

        let mut edges = Vec::with_capacity(profile.total_relations as usize);
        // Dense ids are 1-based (the engine's allocator starts at 1).
        // 1. Monitored routes first: relation ids 1..=route_edges. Their metric
        //    series are allocated in this exact order later.
        for i in 0..route_nodes {
            for &off in &ROUTE_OFFSETS {
                edges.push(Edge {
                    src: i + 1,
                    dst: (i + off) % route_nodes + 1,
                    kind: EdgeKind::Route,
                });
            }
        }
        assert_eq!(edges.len() as u64, profile.route_edges);

        // 2. Bulk calls graph: per-node unique targets from a deterministic
        //    hash; nodes before `extra_calls` get one extra out-edge. This
        //    gives good fan-out for a depth-3 traversal without any randomness.
        let calls_start = edges.len() as u64;
        let mut churned_edges = Vec::with_capacity(profile.churned_relations as usize);
        for i in 0..profile.base_entities {
            let degree = profile.calls_out_degree + u64::from(i < extra_calls);
            let mut targets: Vec<u64> = Vec::with_capacity(degree as usize);
            let mut attempt = 0u64;
            while targets.len() < degree as usize {
                let target = mix_target(i, attempt, profile.base_entities);
                attempt += 1;
                if target != i && !targets.contains(&target) {
                    targets.push(target);
                }
            }
            for target in targets {
                let index = edges.len() as u64;
                if index - calls_start < profile.churned_relations {
                    churned_edges.push(index + 1);
                }
                edges.push(Edge {
                    src: i + 1,
                    dst: target + 1,
                    kind: EdgeKind::Calls,
                });
            }
        }
        assert_eq!(edges.len() as u64, profile.route_edges + calls_initial);
        assert_eq!(churned_edges.len() as u64, profile.churned_relations);

        // 3. Late entities (ids base_entities+1..=total_entities) each get one
        //    calls edge to an early base node. These are the DIFF additions.
        for i in 0..profile.late_entities {
            edges.push(Edge {
                src: profile.base_entities + i + 1,
                dst: i % profile.base_entities + 1,
                kind: EdgeKind::LateCalls,
            });
        }
        assert_eq!(edges.len() as u64, profile.total_relations);

        let updates = (profile.windows - 1) as u64;
        let expected_versions = profile.base_entities
            + initial_relations
            + profile.base_entities * updates
            + profile.churned_relations * updates
            + profile.late_entities
            + late_edges;
        let commits =
            1 + initial_relations.div_ceil(profile.relation_batch as u64) + 2 * updates + 2;
        // anchor_stride = 8: an anchor at version 0 plus one at every multiple
        // of the stride. All base entities and all churned relations get a
        // `windows`-long chain; every other relation and the late entities get
        // a single version.
        let chain_anchors = anchor_count(profile.windows as u64);
        let expected_anchors = profile.base_entities * chain_anchors
            + profile.churned_relations * chain_anchors
            + (profile.route_edges + calls_initial - profile.churned_relations
                + profile.late_entities
                + late_edges);

        Fixture {
            profile,
            total_entities,
            route_nodes,
            initial_relations,
            calls_initial,
            extra_calls,
            edges,
            churned_edges,
            expected_versions,
            expected_commits: commits,
            expected_anchors,
        }
    }

    fn windows(&self) -> usize {
        self.profile.windows
    }

    fn route_edges(&self) -> u64 {
        self.profile.route_edges
    }

    fn total_relations(&self) -> u64 {
        self.profile.total_relations
    }

    /// Relations whose `rel_type` is `calls`, in id order.
    fn calls_adjacency(&self) -> Adj {
        let mut adj: Adj = vec![Vec::new(); self.total_entities as usize + 1];
        for (id, edge) in self.edges.iter().enumerate() {
            if edge.kind != EdgeKind::Route {
                adj[edge.src as usize].push((edge.dst, id as u64 + 1));
            }
        }
        adj
    }

    /// All relations, in id order.
    fn all_adjacency(&self) -> Adj {
        let mut adj: Adj = vec![Vec::new(); self.total_entities as usize + 1];
        for (id, edge) in self.edges.iter().enumerate() {
            adj[edge.src as usize].push((edge.dst, id as u64 + 1));
        }
        adj
    }

    /// Outgoing `routes_to` edges whose `avg(rps)` passes the metric predicate.
    fn passing_route_adjacency(&self, threshold: f64) -> Adj {
        let mut adj: Adj = vec![Vec::new(); self.total_entities as usize + 1];
        for (id, edge) in self.edges.iter().enumerate() {
            if edge.kind == EdgeKind::Route
                && rps_average(id as u64 + 1, self.windows()) >= threshold
            {
                adj[edge.src as usize].push((edge.dst, id as u64 + 1));
            }
        }
        adj
    }

    fn topology_checksum(&self) -> String {
        let mut h = Fnv1a::new();
        h.str(SCHEMA);
        h.u64(self.total_entities);
        h.u64(self.total_relations());
        h.u64(self.route_edges());
        for (id, edge) in self.edges.iter().enumerate() {
            h.u64(id as u64 + 1);
            h.u64(edge.src);
            h.u64(edge.dst);
            h.u64(edge.kind.tag());
        }
        h.hex()
    }
}

/// Number of anchors in a chain of `versions` vertices appended at windows
/// 0..versions with `anchor_stride` 8: every 8th version is a full snapshot.
fn anchor_count(versions: u64) -> u64 {
    if versions == 0 {
        0
    } else {
        1 + (versions - 1) / 8
    }
}

// ---------------------------------------------------------------------------
// Deterministic fixture formulas
// ---------------------------------------------------------------------------

fn window_time(w: usize) -> i64 {
    BASE + w as i64 * STEP
}

fn mean_window(windows: usize) -> f64 {
    (windows.saturating_sub(1)) as f64 / 2.0
}

/// `avg(rps)` over all `windows` samples of a monitored edge.
fn rps_average(edge_id: u64, windows: usize) -> f64 {
    100.0 + (edge_id % 50) as f64 + 10.0 * mean_window(windows)
}

/// `max(rps)` over all `windows` samples of a monitored edge.
fn rps_max(edge_id: u64, windows: usize) -> f64 {
    100.0 + (edge_id % 50) as f64 + 10.0 * (windows.saturating_sub(1)) as f64
}

/// `avg(latency_p99)` over all `windows` samples of a monitored edge.
fn latency_average(edge_id: u64, windows: usize) -> f64 {
    5.0 + (edge_id % 20) as f64 + 0.5 * mean_window(windows)
}

fn entity_props(node: u64, w: usize) -> Props {
    let mut props = Props::new();
    props.insert("zone".into(), PropValue::Str(format!("zone-{}", node % 3)));
    props.insert("restarts".into(), PropValue::Int(w as i64));
    props.insert(
        "state".into(),
        PropValue::Str(if w % 3 == 0 { "Degraded" } else { "Running" }.into()),
    );
    props
}

fn relation_props(w: usize) -> Props {
    let mut props = Props::new();
    props.insert("gen".into(), PropValue::Int(w as i64));
    props.insert("rate".into(), PropValue::Float(1.0 + (w % 4) as f64 / 4.0));
    props
}

fn metric_value(metric_idx: usize, edge_id: u64, w: usize) -> f64 {
    match metric_idx {
        0 => 100.0 + (edge_id % 50) as f64 + 10.0 * w as f64,
        1 => 5.0 + (edge_id % 20) as f64 + 0.5 * w as f64,
        _ => {
            if (edge_id + w as u64) % 7 == 0 {
                1.0
            } else {
                0.0
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Reference model: independent BFS/Dijkstra over the *generated* topology.
// ---------------------------------------------------------------------------

/// Adjacency list of `(dst, edge_id)` pairs, per source node.
type Adj = Vec<Vec<(u64, u64)>>;

/// Reference BFS matching `QueryEngine::traverse` for an all-alive graph.
///
/// Returns the visited ids in BFS order plus the number of adjacency entries
/// `traverse` reports as `examined` (only expanded nodes contribute). This
/// mirrors the engine's counting so the benchmark asserts both the node set
/// and the amount of adjacency work.
fn reference_bfs(adj: &Adj, start: u64, max_depth: u8) -> (Vec<u64>, usize) {
    let mut seen = vec![false; adj.len()];
    let mut queue: VecDeque<(u64, u8)> = VecDeque::new();
    seen[start as usize] = true;
    queue.push_back((start, 0));
    let mut order = vec![start];
    let mut examined = 0usize;
    while let Some((cur, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }
        for &(next, _edge) in &adj[cur as usize] {
            examined += 1;
            if !seen[next as usize] {
                seen[next as usize] = true;
                order.push(next);
                queue.push_back((next, depth + 1));
            }
        }
    }
    (order, examined)
}

/// Reference hop-weighted Dijkstra matching `QueryEngine::path` tie-breaking
/// (cost, then hops, then node id ascending; relaxation in adjacency order).
fn reference_hops_path(
    adj: &Adj,
    start: u64,
    dst: u64,
    max_depth: u8,
) -> Option<(u8, Vec<u64>, Vec<u64>)> {
    type State = (u64, u8);
    let mut heap: BinaryHeap<Reverse<(u64, u64)>> = BinaryHeap::new();
    let mut best: HashMap<State, (u64, Option<(State, u64)>)> = HashMap::new();
    heap.push(Reverse((0, start)));
    best.insert((start, 0), (0, None));
    let mut found: Option<State> = None;
    while let Some(Reverse((hops, node))) = heap.pop() {
        let state: State = (node, hops as u8);
        match best.get(&state) {
            Some((known, _)) if *known < hops => continue,
            Some(_) => {}
            None => continue,
        }
        if node == dst {
            found = Some(state);
            break;
        }
        if hops as u8 >= max_depth {
            continue;
        }
        for &(next, edge_id) in &adj[node as usize] {
            let next_hops = hops + 1;
            let next_state: State = (next, next_hops as u8);
            let better = match best.get(&next_state) {
                Some((known, _)) => next_hops < *known,
                None => true,
            };
            if better {
                best.insert(next_state, (next_hops, Some((state, edge_id))));
                heap.push(Reverse((next_hops, next)));
            }
        }
    }
    let state = found?;
    let hops = state.1;
    let mut nodes = vec![state.0];
    let mut edges = Vec::new();
    let mut cur = state;
    while let Some((prev, edge_id)) = best.get(&cur).and_then(|(_, link)| *link) {
        edges.push(edge_id);
        nodes.push(prev.0);
        cur = prev;
    }
    assert_eq!(cur, (start, 0));
    nodes.reverse();
    edges.reverse();
    Some((hops, nodes, edges))
}

// ---------------------------------------------------------------------------
// FNV-1a 64-bit checksums
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Fnv1a(u64);

impl Fnv1a {
    fn new() -> Self {
        Fnv1a(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= byte as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    fn i64(&mut self, value: i64) {
        self.bytes(&value.to_le_bytes());
    }

    fn f64(&mut self, value: f64) {
        self.u64(value.to_bits());
    }

    fn str(&mut self, value: &str) {
        self.u64(value.len() as u64);
        self.bytes(value.as_bytes());
    }

    fn hex(&self) -> String {
        format!("{:016x}", self.0)
    }
}

// ---------------------------------------------------------------------------
// Measurement, sanity, memory bookkeeping
// ---------------------------------------------------------------------------

struct Measurement {
    id: &'static str,
    group: &'static str,
    ms: f64,
    ops: Option<u64>,
    unit: &'static str,
    detail: String,
}

struct Check {
    name: String,
    expected: String,
    actual: String,
    ok: bool,
}

struct Bench {
    fixture: Fixture,
    measurements: Vec<Measurement>,
    checks: Vec<Check>,
    checksums: BTreeMap<String, String>,
    rss_samples: Vec<(String, u64)>,
    rss_failures: usize,
    started: Instant,
}

impl Bench {
    fn new(fixture: Fixture) -> Bench {
        Bench {
            fixture,
            measurements: Vec::new(),
            checks: Vec::new(),
            checksums: BTreeMap::new(),
            rss_samples: Vec::new(),
            rss_failures: 0,
            started: Instant::now(),
        }
    }

    fn record(
        &mut self,
        id: &'static str,
        group: &'static str,
        ms: f64,
        ops: Option<u64>,
        unit: &'static str,
        detail: impl Into<String>,
    ) {
        self.measurements.push(Measurement {
            id,
            group,
            ms,
            ops,
            unit,
            detail: detail.into(),
        });
    }

    fn check_eq<T: PartialEq + std::fmt::Debug>(&mut self, name: &str, expected: T, actual: T) {
        let ok = expected == actual;
        self.checks.push(Check {
            name: name.to_string(),
            expected: format!("{expected:?}"),
            actual: format!("{actual:?}"),
            ok,
        });
    }

    fn check(
        &mut self,
        name: &str,
        ok: bool,
        expected: impl Into<String>,
        actual: impl Into<String>,
    ) {
        self.checks.push(Check {
            name: name.to_string(),
            expected: expected.into(),
            actual: actual.into(),
            ok,
        });
    }

    fn check_close(&mut self, name: &str, expected: f64, actual: f64, tolerance: f64) {
        let ok = (expected - actual).abs() <= tolerance;
        self.checks.push(Check {
            name: name.to_string(),
            expected: format!("{expected:.6}"),
            actual: format!("{actual:.6}"),
            ok,
        });
    }

    fn checksum(&mut self, name: &str, value: String) {
        self.checksums.insert(name.to_string(), value);
    }

    /// Samples the current process RSS. Returns `None` only when both `ps` and
    /// `/proc/self/status` are unavailable; the report records that as a
    /// memory-availability failure rather than silently omitting memory.
    fn sample_rss(&mut self, phase: &str) {
        match read_rss_kib() {
            Some(kib) => self.rss_samples.push((phase.to_string(), kib)),
            None => self.rss_failures += 1,
        }
    }

    fn elapsed_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// Current resident set size of this process, in KiB.
fn read_rss_kib() -> Option<u64> {
    let pid = std::process::id();
    if let Ok(output) = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
    {
        if output.status.success() {
            if let Ok(text) = String::from_utf8(output.stdout) {
                if let Some(value) = text.split_whitespace().next() {
                    if let Ok(kib) = value.parse::<u64>() {
                        return Some(kib);
                    }
                }
            }
        }
    }
    // Linux fallback when `ps` is missing or blocked.
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                if let Some(value) = rest.split_whitespace().next() {
                    if let Ok(kib) = value.parse::<u64>() {
                        return Some(kib);
                    }
                }
            }
        }
    }
    None
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// Converts Unix seconds to `YYYY-MM-DDTHH:MM:SSZ` without a date dependency.
fn iso8601_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

/// Wall-clock UTC timestamp of this run.
fn now_iso8601() -> String {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => iso8601_utc(d.as_secs() as i64),
        Err(_) => "1970-01-01T00:00:00Z".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Time + checksum helpers
// ---------------------------------------------------------------------------

fn timed<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let started = Instant::now();
    let value = f();
    (value, started.elapsed().as_secs_f64() * 1000.0)
}

fn checksum_subgraph(sub: &Subgraph) -> String {
    let mut h = Fnv1a::new();
    h.u64(sub.nodes.len() as u64);
    h.u64(sub.edges.len() as u64);
    h.u64(u64::from(sub.truncated));
    h.i64(sub.resolved_at);
    for n in &sub.nodes {
        h.u64(n.id);
        h.str(&n.kind);
        h.str(&n.key);
        h.i64(n.vt_from);
        h.i64(n.vt_to.unwrap_or(i64::MIN));
    }
    for e in &sub.edges {
        h.u64(e.id);
        h.u64(e.src);
        h.u64(e.dst);
        h.str(&e.rel_type);
        h.i64(e.vt_from);
    }
    h.hex()
}

fn checksum_diff(diff: &DiffResult) -> String {
    let mut h = Fnv1a::new();
    h.u64(diff.nodes_added as u64);
    h.u64(diff.nodes_removed as u64);
    h.u64(diff.nodes_changed as u64);
    h.u64(diff.edges_added as u64);
    h.u64(diff.edges_removed as u64);
    h.u64(diff.edges_changed as u64);
    let mut node_ids: Vec<u64> = diff.nodes.iter().map(|n| n.id).collect();
    node_ids.sort_unstable();
    for id in node_ids {
        h.u64(id);
    }
    let mut edge_ids: Vec<u64> = diff.edges.iter().map(|e| e.id).collect();
    edge_ids.sort_unstable();
    for id in edge_ids {
        h.u64(id);
    }
    h.hex()
}

/// Logical checksum of a snapshot. The encoded `.ncs` bytes are *not*
/// byte-stable across processes because chains are serialised in HashMap
/// iteration order, so the report hashes the sorted logical content instead.
fn checksum_snapshot(snapshot: &GraphSnapshot) -> String {
    let mut h = Fnv1a::new();
    h.u64(snapshot.commit_seq);
    h.u64(snapshot.next_entity);
    h.u64(snapshot.next_relation);
    h.u64(snapshot.total_versions);
    h.u64(snapshot.total_anchors);
    let mut entities: Vec<_> = snapshot.entities.iter().collect();
    entities.sort_by_key(|entity| entity.id);
    h.u64(entities.len() as u64);
    for entity in entities {
        h.u64(entity.id);
        h.u64(entity.kind as u64);
        h.str(&entity.key);
        h.u64(entity.versions.len() as u64);
        for version in &entity.versions {
            h.i64(version.vt_from);
            h.i64(version.vt_to_explicit.unwrap_or(i64::MIN));
            h.u64(version.commit_seq);
            h.i64(version.ingest_ts);
            // anchor_idx is derived on restore and not serialised; exclude it.
            h.str(&format!("{:?}", version.body));
        }
    }
    let mut relations: Vec<_> = snapshot.relations.iter().collect();
    relations.sort_by_key(|relation| relation.id);
    h.u64(relations.len() as u64);
    for relation in relations {
        h.u64(relation.id);
        h.u64(relation.src);
        h.u64(relation.dst);
        h.u64(relation.rel_type as u64);
        h.u64(relation.versions.len() as u64);
        for version in &relation.versions {
            h.i64(version.vt_from);
            h.i64(version.vt_to_explicit.unwrap_or(i64::MIN));
            h.u64(version.commit_seq);
            h.i64(version.ingest_ts);
            h.str(&format!("{:?}", version.body));
        }
    }
    h.hex()
}

/// Writes a crash-recovery style sidecar next to every remaining metric
/// segment. The engine normally removes these once the SQLite catalog rows are
/// durable; the benchmark runs *without* a catalog (nc-core only), so this
/// handoff lets a catalog-backed server import the fixture on first open.
/// Only called for `--keep-dir`, and only after all timed measurements.
fn write_recovery_sidecars(db: &Database) -> Result<usize, String> {
    let metrics = db.metrics();
    let symbols = metrics.symbols();
    let by_id: HashMap<u64, (Owner, u32)> = metrics
        .series_catalog()
        .into_iter()
        .map(|(id, owner, metric)| (id, (owner, metric)))
        .collect();
    let segments = metrics.segments();
    let mut written = 0usize;
    for seg in &segments {
        let mut series = Vec::with_capacity(seg.series.len());
        for sid in &seg.series {
            let Some((owner, metric_id)) = by_id.get(sid).copied() else {
                return Err(format!(
                    "segment {} references series {sid} missing from the series catalog",
                    seg.id
                ));
            };
            let (owner_kind, owner_id) = match owner {
                Owner::Entity(entity) => ("entity", entity.0),
                Owner::Relation(relation) => ("relation", relation.0),
            };
            let metric = symbols.get(metric_id as usize).cloned().unwrap_or_default();
            series.push(serde_json::json!({
                "id": sid,
                "owner_kind": owner_kind,
                "owner_id": owner_id,
                "metric_id": metric_id,
                "metric": metric,
            }));
        }
        let doc = serde_json::json!({
            "format": 1u32,
            "segment_id": seg.id,
            "symbols": &symbols,
            "series": series,
        });
        let bytes = serde_json::to_vec(&doc)
            .map_err(|err| format!("encode sidecar for segment {}: {err}", seg.id))?;
        let mut name = seg.path.as_os_str().to_os_string();
        name.push(".sidecar");
        let path = PathBuf::from(name);
        std::fs::write(&path, bytes)
            .map_err(|err| format!("write sidecar {}: {err}", path.display()))?;
        written += 1;
    }
    Ok(written)
}

// ---------------------------------------------------------------------------
// The benchmark run
// ---------------------------------------------------------------------------

fn run(profile: &'static Profile, cli: &Cli, out: &Path) -> Result<bool, String> {
    let config = DbConfig {
        anchor_stride: 8,
        change_ring: 65_536,
        compress_metrics: true,
        wal_sync: SyncMode::Deferred,
    };

    // ---- fixture plan (in-memory, deterministic) ---------------------------
    let (fixture, plan_ms) = timed(|| Fixture::new(profile));
    let fixture_checksum = fixture.topology_checksum();

    let base_entities = profile.base_entities;
    let late_entities = profile.late_entities;
    let total_entities = fixture.total_entities;
    let initial_relations = fixture.initial_relations;
    let total_relations = fixture.total_relations();
    let route_edges = fixture.route_edges();
    let route_nodes = fixture.route_nodes;
    let calls_initial = fixture.calls_initial;
    let extra_calls = fixture.extra_calls;
    let churned_relations = profile.churned_relations;
    let windows = profile.windows;
    let expected_versions = fixture.expected_versions;
    let expected_commits = fixture.expected_commits;
    let expected_anchors = fixture.expected_anchors;
    let churned_edges = fixture.churned_edges.clone();
    let metric_points = route_edges * METRICS.len() as u64 * windows as u64;
    let route_series = route_edges * METRICS.len() as u64;

    // ---- data directory -----------------------------------------------------
    let (engine_dir, temp_guard) = match &cli.keep_dir {
        Some(path) => {
            if path.exists() {
                return Err(format!(
                    "--keep-dir {} already exists; choose a fresh path",
                    path.display()
                ));
            }
            std::fs::create_dir_all(path)
                .map_err(|err| format!("create {}: {err}", path.display()))?;
            (path.join("engine"), None)
        }
        None => {
            let tmp = tempfile::Builder::new()
                .prefix("nc-bench-")
                .tempdir()
                .map_err(|err| format!("create temp dir: {err}"))?;
            let dir = tmp.path().join("engine");
            (dir, Some(tmp))
        }
    };

    let mut bench = Bench::new(fixture);
    bench.record(
        "build.plan_topology",
        "build",
        plan_ms,
        Some(total_relations),
        "edges (generated)",
        format!(
            "{} nodes; hash-seeded calls graph + routes ring + late additions; reference model input",
            total_entities
        ),
    );
    bench.checksum("fixture.topology", fixture_checksum);
    bench.sample_rss("start");

    // ---- open empty database ------------------------------------------------
    let (opened, _open_ms) = timed(|| Database::open(&engine_dir, config.clone(), None));
    let db = opened.map_err(|err| format!("open {}: {err}", engine_dir.display()))?;
    bench.check_eq("startup.empty_entities", 0u64, db.stats().entities as u64);
    bench.sample_rss("after_open");

    // ---- graph build: initial entities -------------------------------------
    let t0 = window_time(0);
    let entity_events: Vec<EntityEvent> = (1..=base_entities)
        .map(|id| EntityEvent {
            entity: entity_ref(id),
            vt_from: t0,
            vt_to: None,
            props: Some(entity_props(id, 0)),
            ingest_ts: t0,
        })
        .collect();
    let (committed, ms) = timed(|| db.ingest_graph(&entity_events, &[]));
    let committed = committed.map_err(|err| format!("ingest initial entities: {err}"))?;
    bench.check_eq(
        "build.ingest_entities.new",
        base_entities,
        committed.new_entities,
    );
    bench.check_eq(
        "build.ingest_entities.ops",
        base_entities,
        committed.entity_ops,
    );
    bench.check_eq(
        "build.ingest_entities.entities_after",
        base_entities,
        db.stats().entities as u64,
    );
    bench.record(
        "build.ingest_entities",
        "build",
        ms,
        Some(base_entities),
        "entity events",
        format!("one commit (seq {})", committed.commit_seq),
    );
    bench.sample_rss("after_initial_entities");

    // ---- graph build: initial relations in bulk batches --------------------
    let mut initial_rel_ms = 0.0;
    let mut batches = 0usize;
    let mut start = 0usize;
    while start < initial_relations as usize {
        let end = (start + profile.relation_batch).min(initial_relations as usize);
        let events: Vec<RelationEvent> = bench.fixture.edges[start..end]
            .iter()
            .map(|edge| RelationEvent {
                src: entity_ref(edge.src),
                dst: entity_ref(edge.dst),
                rel_type: edge.kind.rel_type().to_string(),
                vt_from: t0,
                vt_to: None,
                props: Some(Props::new()),
                ingest_ts: t0,
                auto_create_entities: false,
            })
            .collect();
        let (result, batch_ms) = timed(|| db.ingest_graph(&[], &events));
        result.map_err(|err| format!("ingest relations [{start},{end}): {err}"))?;
        initial_rel_ms += batch_ms;
        batches += 1;
        start = end;
    }
    bench.check_eq(
        "build.ingest_relations.batches",
        initial_relations.div_ceil(profile.relation_batch as u64),
        batches as u64,
    );
    bench.check_eq(
        "build.ingest_relations.relations_after",
        initial_relations,
        db.stats().relations as u64,
    );
    bench.record(
        "build.ingest_relations",
        "build",
        initial_rel_ms,
        Some(initial_relations),
        "relation events",
        format!(
            "{batches} commits of <= {} relations each",
            profile.relation_batch
        ),
    );
    bench.sample_rss("after_initial_relations");

    // ---- graph build: version churn (every window after 0) -----------------
    let updates = windows - 1;
    let mut churn_entity_ms = 0.0;
    let mut churn_relation_ms = 0.0;
    for w in 1..windows {
        let ts = window_time(w);
        let entity_events: Vec<EntityEvent> = (1..=base_entities)
            .map(|id| EntityEvent {
                entity: entity_ref(id),
                vt_from: ts,
                vt_to: None,
                props: Some(entity_props(id, w)),
                ingest_ts: ts,
            })
            .collect();
        let (result, phase_ms) = timed(|| db.ingest_graph(&entity_events, &[]));
        result.map_err(|err| format!("churn entities window {w}: {err}"))?;
        churn_entity_ms += phase_ms;

        let relations: Vec<RelationEvent> = churned_edges
            .iter()
            .map(|&id| {
                let edge = bench.fixture.edges[id as usize];
                RelationEvent {
                    src: entity_ref(edge.src),
                    dst: entity_ref(edge.dst),
                    rel_type: CALLS.to_string(),
                    vt_from: ts,
                    vt_to: None,
                    props: Some(relation_props(w)),
                    ingest_ts: ts,
                    auto_create_entities: false,
                }
            })
            .collect();
        let (result, phase_ms) = timed(|| db.ingest_graph(&[], &relations));
        result.map_err(|err| format!("churn relations window {w}: {err}"))?;
        churn_relation_ms += phase_ms;
    }
    let churn_entity_ops = base_entities * updates as u64;
    let churn_relation_ops = churned_relations * updates as u64;
    bench.record(
        "build.version_churn_entities",
        "build",
        churn_entity_ms,
        Some(churn_entity_ops),
        "entity versions",
        format!(
            "{updates} windows x {base_entities} entities, 1 commit/window; chain length {windows}"
        ),
    );
    bench.record(
        "build.version_churn_relations",
        "build",
        churn_relation_ms,
        Some(churn_relation_ops),
        "relation versions",
        format!(
            "{updates} windows x {churned_relations} calls edges, 1 commit/window; chain length {windows}"
        ),
    );

    // ---- graph build: late entity + edge additions at window 4 --------------
    let late_w = profile.late_entity_window;
    let late_ts = window_time(late_w);
    let late_entity_events: Vec<EntityEvent> = (0..late_entities)
        .map(|i| {
            let id = base_entities + 1 + i;
            EntityEvent {
                entity: entity_ref(id),
                vt_from: late_ts,
                vt_to: None,
                props: Some(entity_props(id, late_w)),
                ingest_ts: late_ts,
            }
        })
        .collect();
    let (late_entity_result, late_entity_ms) = timed(|| db.ingest_graph(&late_entity_events, &[]));
    late_entity_result.map_err(|err| format!("ingest late entities: {err}"))?;
    bench.record(
        "build.add_late_entities",
        "build",
        late_entity_ms,
        Some(late_entities),
        "entity events",
        format!("added at window {late_w}; target of DIFF nodes_added"),
    );
    let late_edge_events: Vec<RelationEvent> = bench.fixture.edges
        [initial_relations as usize..initial_relations as usize + late_entities as usize]
        .iter()
        .map(|edge| RelationEvent {
            src: entity_ref(edge.src),
            dst: entity_ref(edge.dst),
            rel_type: edge.kind.rel_type().to_string(),
            vt_from: late_ts,
            vt_to: None,
            props: Some(Props::new()),
            ingest_ts: late_ts,
            auto_create_entities: false,
        })
        .collect();
    let (late_edge_result, late_edge_ms) = timed(|| db.ingest_graph(&[], &late_edge_events));
    late_edge_result.map_err(|err| format!("ingest late edges: {err}"))?;
    bench.record(
        "build.add_late_edges",
        "build",
        late_edge_ms,
        Some(late_entities),
        "relation events",
        format!("one calls edge per late entity at window {late_w}"),
    );

    let graph_stats = db.stats();
    bench.check_eq(
        "graph.entities",
        total_entities,
        graph_stats.entities as u64,
    );
    bench.check_eq(
        "graph.relations",
        total_relations,
        graph_stats.relations as u64,
    );
    bench.check_eq("graph.versions", expected_versions, graph_stats.versions);
    bench.check_eq("graph.commits", expected_commits, graph_stats.commit_seq);
    bench.check_eq("graph.anchors", expected_anchors, graph_stats.anchors);
    bench.check_eq(
        "graph.adjacency_entries",
        total_relations,
        db.graph().stats().adjacency_entries as u64,
    );
    bench.check(
        "graph.wal_bytes",
        graph_stats.wal_bytes > 0,
        "> 0",
        graph_stats.wal_bytes.to_string(),
    );
    let wal_bytes_before_checkpoint = graph_stats.wal_bytes;
    bench.sample_rss("after_graph_build");

    // ---- WAL replay: close + reopen BEFORE any checkpoint -------------------
    drop(db);
    let (reopened, replay_ms) = timed(|| Database::open(&engine_dir, config.clone(), None));
    let db = reopened.map_err(|err| format!("reopen for WAL replay: {err}"))?;
    let replayed = db.stats();
    bench.check_eq(
        "wal_replay.entities",
        total_entities,
        replayed.entities as u64,
    );
    bench.check_eq(
        "wal_replay.relations",
        total_relations,
        replayed.relations as u64,
    );
    bench.check_eq("wal_replay.versions", expected_versions, replayed.versions);
    bench.check_eq(
        "wal_replay.commit_seq",
        expected_commits,
        replayed.commit_seq,
    );
    bench.check_eq("wal_replay.anchors", expected_anchors, replayed.anchors);
    bench.record(
        "reopen.wal_replay",
        "reopen",
        replay_ms,
        Some(expected_versions),
        "graph versions replayed",
        format!(
            "WAL {:.2} MiB, {} commits; reopen before checkpoint (no snapshot yet)",
            wal_bytes_before_checkpoint as f64 / 1_048_576.0,
            expected_commits
        ),
    );
    bench.sample_rss("after_wal_replay_reopen");

    // ---- metrics build: ingest + flush per window ---------------------------
    let mut metrics_ingest_ms = 0.0;
    let mut metrics_flush_ms = 0.0;
    let mut accepted_total = 0u64;
    let mut series_created_total = 0u64;
    let mut metric_hash = Fnv1a::new();
    for w in 0..windows {
        let ts = window_time(w);
        let mut samples = Vec::with_capacity(route_edges as usize * METRICS.len());
        for edge in 0..route_edges {
            for (midx, name) in METRICS.iter().enumerate() {
                let value = metric_value(midx, edge, w);
                metric_hash.u64(edge + 1);
                metric_hash.u64(w as u64);
                metric_hash.u64(midx as u64);
                metric_hash.f64(value);
                samples.push(MetricSample {
                    owner: Owner::Relation(RelationId(edge + 1)),
                    metric: (*name).to_string(),
                    ts,
                    value,
                });
            }
        }
        let (result, phase_ms) = timed(|| db.ingest_metrics(&samples));
        let result = result.map_err(|err| format!("ingest metrics window {w}: {err}"))?;
        accepted_total += result.accepted;
        series_created_total += result.series_created;
        metrics_ingest_ms += phase_ms;
        let (flushed, phase_ms) = timed(|| db.flush_metrics());
        let meta = flushed.map_err(|err| format!("flush metrics window {w}: {err}"))?;
        if meta.is_none() {
            return Err(format!("flush metrics window {w} returned no segment"));
        }
        metrics_flush_ms += phase_ms;
    }
    bench.checksum("fixture.metrics", metric_hash.hex());
    let after_metrics = db.stats();
    bench.check_eq("metrics.accepted_total", metric_points, accepted_total);
    bench.check_eq("metrics.series", route_series, after_metrics.series as u64);
    bench.check_eq(
        "metrics.total_points",
        metric_points,
        after_metrics.total_points,
    );
    bench.check_eq(
        "metrics.segments_after_flush",
        windows as u64,
        after_metrics.segments as u64,
    );
    bench.check_eq(
        "metrics.buffered_points",
        0usize,
        after_metrics.buffered_points,
    );
    bench.check(
        "metrics.segment_bytes",
        after_metrics.segment_bytes > 0,
        "> 0",
        after_metrics.segment_bytes.to_string(),
    );
    bench.check_eq(
        "metrics.series_created_total",
        route_series,
        series_created_total,
    );
    let rps_series_0 = db
        .metrics()
        .find_series(Owner::Relation(RelationId(1)), "rps");
    let rps_series_1 = db
        .metrics()
        .find_series(Owner::Relation(RelationId(2)), "rps");
    bench.check_eq("metrics.series_id.edge0_rps", Some(1u64), rps_series_0);
    bench.check_eq("metrics.series_id.edge1_rps", Some(4u64), rps_series_1);
    let series_of_edge0 = db.metrics().series_of(Owner::Relation(RelationId(1)));
    bench.check_eq("metrics.series_of.edge0_len", 3usize, series_of_edge0.len());
    bench.record(
        "build.metrics_ingest",
        "build",
        metrics_ingest_ms,
        Some(metric_points),
        "samples",
        format!(
            "{windows} windows x {route_edges} route edges x {} metrics = {metric_points} samples",
            METRICS.len()
        ),
    );
    bench.record(
        "build.metrics_flush",
        "build",
        metrics_flush_ms,
        Some(windows as u64),
        "flushes",
        format!(
            "one zstd-compressed segment per window; {} bytes on disk",
            after_metrics.segment_bytes
        ),
    );
    let segment_bytes_after_flush = after_metrics.segment_bytes;
    bench.sample_rss("after_metrics_ingest");

    let t_last = window_time(windows - 1);
    let t_end = window_time(windows);
    let query_window = (window_time(0), t_end);
    let route_types = vec![ROUTES.to_string()];

    // ---- AS OF (plain, early instant) --------------------------------------
    let (early, ms) = timed(|| {
        db.query()
            .as_of(TimeContext::at(window_time(2)), &[], &[], LIMIT_ALL, false)
    });
    let early = early.map_err(|err| format!("as_of early: {err}"))?;
    bench.check_eq("as_of.early.nodes", base_entities, early.nodes.len() as u64);
    bench.check_eq(
        "as_of.early.edges",
        initial_relations,
        early.edges.len() as u64,
    );
    bench.check(
        "as_of.early.not_truncated",
        !early.truncated,
        "false",
        early.truncated.to_string(),
    );
    bench.check_eq(
        "as_of.early.node0_key",
        Some(entity_key(1)),
        early.nodes.first().map(|n| n.key.clone()),
    );
    bench.check_eq(
        "as_of.early.node0_restarts",
        Some(PropValue::Int(2)),
        early
            .nodes
            .first()
            .and_then(|n| n.props.get("restarts").cloned()),
    );
    bench.checksum("query.as_of_plain_early", checksum_subgraph(&early));
    bench.record(
        "query.as_of_plain_early",
        "query",
        ms,
        Some((early.nodes.len() + early.edges.len()) as u64),
        "rows",
        format!(
            "{} nodes + {} edges at window 2 (all kinds, no metrics)",
            early.nodes.len(),
            early.edges.len()
        ),
    );

    // ---- AS OF (plain, last window) ----------------------------------------
    let (late, ms) = timed(|| {
        db.query()
            .as_of(TimeContext::at(t_last), &[], &[], LIMIT_ALL, false)
    });
    let late = late.map_err(|err| format!("as_of late: {err}"))?;
    bench.check_eq("as_of.late.nodes", total_entities, late.nodes.len() as u64);
    bench.check_eq("as_of.late.edges", total_relations, late.edges.len() as u64);
    bench.check(
        "as_of.late.not_truncated",
        !late.truncated,
        "false",
        late.truncated.to_string(),
    );
    bench.check_eq(
        "as_of.late.late_nodes",
        late_entities,
        late.nodes.iter().filter(|n| n.id > base_entities).count() as u64,
    );
    bench.check_eq(
        "as_of.late.node0_restarts",
        Some(PropValue::Int((windows - 1) as i64)),
        late.nodes
            .first()
            .and_then(|n| n.props.get("restarts").cloned()),
    );
    bench.checksum("query.as_of_plain_late", checksum_subgraph(&late));
    bench.record(
        "query.as_of_plain_late",
        "query",
        ms,
        Some((late.nodes.len() + late.edges.len()) as u64),
        "rows",
        format!(
            "{} nodes + {} edges at window {} (all kinds, no metrics)",
            late.nodes.len(),
            late.edges.len(),
            windows - 1
        ),
    );

    // ---- AS OF with metrics overlay (routes_to subgraph, truncated by limit)
    let overlay_limit = (total_entities + profile.overlay_edges) as usize;
    let overlay_ctx = TimeContext {
        at: Some(t_last),
        window: Some(query_window),
        tx: None,
    };
    let (overlay, ms) = timed(|| {
        db.query()
            .as_of(overlay_ctx, &[], &route_types, overlay_limit, true)
    });
    let overlay = overlay.map_err(|err| format!("as_of metrics overlay: {err}"))?;
    bench.check_eq(
        "as_of.metrics_overlay.nodes",
        total_entities,
        overlay.nodes.len() as u64,
    );
    bench.check_eq(
        "as_of.metrics_overlay.edges",
        profile.overlay_edges,
        overlay.edges.len() as u64,
    );
    bench.check(
        "as_of.metrics_overlay.truncated",
        overlay.truncated,
        "true",
        overlay.truncated.to_string(),
    );
    bench.check_eq(
        "as_of.metrics_overlay.first_edge_id",
        Some(1u64),
        overlay.edges.first().map(|e| e.id),
    );
    let overlay_ok =
        overlay.edges.len() == profile.overlay_edges as usize
            && overlay.edges.iter().enumerate().all(|(i, e)| {
                e.id == i as u64 + 1 && e.metrics.as_ref().is_some_and(|m| m.len() == 9)
            });
    bench.check(
        "as_of.metrics_overlay.per_edge_metric_map",
        overlay_ok,
        "9 entries (avg/max/p99 x 3 metrics) on every returned edge",
        format!(
            "first edge metrics: {:?}",
            overlay
                .edges
                .first()
                .and_then(|e| e.metrics.as_ref())
                .map(|m| m.len())
        ),
    );
    let edge0_metrics = overlay
        .edges
        .first()
        .and_then(|e| e.metrics.as_ref())
        .cloned()
        .unwrap_or_default();
    let expect_rps_avg = rps_average(0, windows);
    let expect_rps_max = rps_max(0, windows);
    let expect_latency_avg = latency_average(0, windows);
    bench.check_close(
        "as_of.metrics_overlay.edge0_rps_avg",
        expect_rps_avg,
        edge0_metrics.get("rps.avg").copied().unwrap_or(f64::NAN),
        1e-9,
    );
    bench.check_close(
        "as_of.metrics_overlay.edge0_rps_max",
        expect_rps_max,
        edge0_metrics.get("rps.max").copied().unwrap_or(f64::NAN),
        1e-9,
    );
    bench.check_close(
        "as_of.metrics_overlay.edge0_latency_avg",
        expect_latency_avg,
        edge0_metrics
            .get("latency_p99.avg")
            .copied()
            .unwrap_or(f64::NAN),
        1e-9,
    );
    {
        let mut h = Fnv1a::new();
        for e in &overlay.edges {
            h.u64(e.id);
            if let Some(map) = &e.metrics {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                for key in keys {
                    h.str(key);
                    h.f64(map[key]);
                }
            }
        }
        bench.checksum("query.as_of_metrics_overlay", h.hex());
    }
    bench.record(
        "query.as_of_metrics_overlay",
        "query",
        ms,
        Some(overlay.edges.len() as u64),
        "overlay edges",
        format!(
            "all {} nodes + first {} routes_to edges (limit {}); 9 aggregate entries/edge over windows 0..{}",
            overlay.nodes.len(),
            overlay.edges.len(),
            overlay_limit,
            windows
        ),
    );

    // ---- DURING -------------------------------------------------------------
    let (during, ms) = timed(|| {
        db.query()
            .during(window_time(4), t_end, &[], &[], LIMIT_ALL)
    });
    let during = during.map_err(|err| format!("during: {err}"))?;
    bench.check_eq("during.nodes", total_entities, during.nodes.len() as u64);
    bench.check_eq("during.edges", total_relations, during.edges.len() as u64);
    bench.check(
        "during.not_truncated",
        !during.truncated,
        "false",
        during.truncated.to_string(),
    );
    bench.checksum("query.during", checksum_subgraph(&during));
    bench.record(
        "query.during",
        "query",
        ms,
        Some((during.nodes.len() + during.edges.len()) as u64),
        "rows",
        format!(
            "window [t4, t{}): {} nodes + {} edges (includes late additions)",
            windows,
            during.nodes.len(),
            during.edges.len()
        ),
    );

    // ---- DIFF ---------------------------------------------------------------
    let (diff, ms) = timed(|| db.query().diff(window_time(1), t_last, &[], &[]));
    let diff = diff.map_err(|err| format!("diff: {err}"))?;
    bench.check_eq("diff.nodes_added", late_entities, diff.nodes_added as u64);
    bench.check_eq("diff.nodes_removed", 0u64, diff.nodes_removed as u64);
    bench.check_eq(
        "diff.nodes_changed",
        base_entities,
        diff.nodes_changed as u64,
    );
    bench.check_eq("diff.edges_added", late_entities, diff.edges_added as u64);
    bench.check_eq("diff.edges_removed", 0u64, diff.edges_removed as u64);
    bench.check_eq(
        "diff.edges_changed",
        churned_relations,
        diff.edges_changed as u64,
    );
    bench.check_eq(
        "diff.node_deltas_len",
        base_entities + late_entities,
        diff.nodes.len() as u64,
    );
    bench.check_eq(
        "diff.edge_deltas_len",
        churned_relations + late_entities,
        diff.edges.len() as u64,
    );
    bench.checksum("query.diff", checksum_diff(&diff));
    bench.record(
        "query.diff",
        "query",
        ms,
        Some((diff.nodes.len() + diff.edges.len()) as u64),
        "deltas",
        format!(
            "t1 -> t{}: nodes +{}/-{}/~{}; edges +{}/-{}/~{}",
            windows - 1,
            diff.nodes_added,
            diff.nodes_removed,
            diff.nodes_changed,
            diff.edges_added,
            diff.edges_removed,
            diff.edges_changed
        ),
    );

    // ---- TRAVERSE (plain) ---------------------------------------------------
    let plain_depth = profile.traverse_plain_depth;
    let plain_adj = bench.fixture.all_adjacency();
    let (plain_expected, plain_examined) = reference_bfs(&plain_adj, TRAVERSE_START, plain_depth);
    let (traverse_plain, ms) = timed(|| {
        db.query().traverse(
            &[TRAVERSE_START],
            TimeContext::at(t_last),
            plain_depth,
            Direction::Out,
            &[],
            None,
            TRAVERSE_MAX_NODES,
        )
    });
    let traverse_plain = traverse_plain.map_err(|err| format!("traverse plain: {err}"))?;
    bench.check_eq(
        "traverse.plain.nodes",
        plain_expected.len() as u64,
        traverse_plain.nodes.len() as u64,
    );
    bench.check_eq(
        "traverse.plain.examined",
        plain_examined as u64,
        traverse_plain.examined as u64,
    );
    bench.check(
        "traverse.plain.not_truncated",
        !traverse_plain.truncated,
        "false",
        traverse_plain.truncated.to_string(),
    );
    bench.check_eq(
        "traverse.plain.start",
        Some((TRAVERSE_START, 0u8)),
        traverse_plain.nodes.first().map(|n| (n.id, n.depth)),
    );
    bench.check(
        "traverse.plain.depth_bound",
        traverse_plain.nodes.iter().all(|n| n.depth <= plain_depth),
        format!("all depths <= {plain_depth}"),
        format!(
            "max depth {:?}",
            traverse_plain.nodes.iter().map(|n| n.depth).max()
        ),
    );
    {
        let mut ids: Vec<u64> = traverse_plain.nodes.iter().map(|n| n.id).collect();
        ids.sort_unstable();
        let mut h = Fnv1a::new();
        h.u64(traverse_plain.examined as u64);
        for id in ids {
            h.u64(id);
        }
        bench.checksum("query.traverse_plain", h.hex());
    }
    bench.record(
        "query.traverse_plain",
        "query",
        ms,
        Some(traverse_plain.nodes.len() as u64),
        "nodes visited",
        format!(
            "start {TRAVERSE_START}, depth {plain_depth}, out, all rel types: {} nodes, {} adjacency entries examined",
            traverse_plain.nodes.len(),
            traverse_plain.examined
        ),
    );

    // ---- TRAVERSE (metric predicate) ---------------------------------------
    let threshold = 100.0 + 10.0 * mean_window(windows) + profile.metric_threshold_offset;
    let passing_adj = bench.fixture.passing_route_adjacency(threshold);
    let metric_depth = profile.traverse_metric_depth;
    let (metric_expected, metric_examined) =
        reference_bfs(&passing_adj, TRAVERSE_START, metric_depth);
    let predicate = MetricPredicate {
        metric: "rps".to_string(),
        agg: AggKind::Avg,
        op: CmpOp::Gte,
        value: threshold,
    };
    let metric_ctx = TimeContext {
        at: Some(t_last),
        window: Some(query_window),
        tx: None,
    };
    let (traverse_metric, ms) = timed(|| {
        db.query().traverse(
            &[TRAVERSE_START],
            metric_ctx,
            metric_depth,
            Direction::Out,
            &route_types,
            Some(&predicate),
            TRAVERSE_MAX_NODES,
        )
    });
    let traverse_metric = traverse_metric.map_err(|err| format!("traverse metric: {err}"))?;
    bench.check_eq(
        "traverse.metric.nodes",
        metric_expected.len() as u64,
        traverse_metric.nodes.len() as u64,
    );
    bench.check_eq(
        "traverse.metric.examined",
        metric_examined as u64,
        traverse_metric.examined as u64,
    );
    let metric_order: Vec<u64> = traverse_metric.nodes.iter().map(|n| n.id).collect();
    bench.check(
        "traverse.metric.order",
        metric_order == metric_expected,
        "reference BFS order",
        format!("{} nodes in engine order", metric_order.len()),
    );
    bench.check(
        "traverse.metric.not_truncated",
        !traverse_metric.truncated,
        "false",
        traverse_metric.truncated.to_string(),
    );
    {
        let mut h = Fnv1a::new();
        h.u64(traverse_metric.examined as u64);
        for node in &traverse_metric.nodes {
            h.u64(node.id);
            h.u64(node.depth as u64);
        }
        bench.checksum("query.traverse_metric", h.hex());
    }
    bench.record(
        "query.traverse_metric",
        "query",
        ms,
        Some(traverse_metric.nodes.len() as u64),
        "nodes visited",
        format!(
            "start {TRAVERSE_START}, depth {metric_depth}, routes_to, avg(rps) >= {threshold:.1} over windows 0..{windows}: {} nodes, {} examined",
            traverse_metric.nodes.len(),
            traverse_metric.examined
        ),
    );

    // ---- PATH (hops) --------------------------------------------------------
    let calls_types = vec![CALLS.to_string()];
    let calls_adj = bench.fixture.calls_adjacency();
    let (hop_expected, hop_nodes, hop_edges) =
        reference_hops_path(&calls_adj, 1, PATH_HOPS_DST, 16)
            .ok_or_else(|| "reference model: no hop path to PATH_HOPS_DST".to_string())?;
    let (path_hops, ms) = timed(|| {
        db.query().path(
            1,
            PATH_HOPS_DST,
            TimeContext::at(t_last),
            16,
            Direction::Out,
            &calls_types,
            &PathWeight::Hops,
        )
    });
    let path_hops = path_hops.map_err(|err| format!("path hops: {err}"))?;
    bench.check(
        "path.hops.found",
        path_hops.found,
        "true",
        path_hops.found.to_string(),
    );
    bench.check_eq("path.hops.hops", hop_expected as usize, path_hops.hops);
    bench.check_eq(
        "path.hops.nodes",
        hop_nodes.clone(),
        path_hops.nodes.clone(),
    );
    bench.check_eq(
        "path.hops.edges",
        hop_edges.clone(),
        path_hops.edges.clone(),
    );
    bench.check_close("path.hops.cost", hop_expected as f64, path_hops.cost, 1e-9);
    {
        let mut h = Fnv1a::new();
        h.u64(path_hops.hops as u64);
        for id in &path_hops.nodes {
            h.u64(*id);
        }
        for id in &path_hops.edges {
            h.u64(*id);
        }
        h.f64(path_hops.cost);
        bench.checksum("query.path_hops", h.hex());
    }
    bench.record(
        "query.path_hops",
        "query",
        ms,
        Some(path_hops.hops as u64),
        "hops",
        format!(
            "1 -> {} on calls graph: found, {} hops, {} edges; max_depth 16",
            PATH_HOPS_DST,
            path_hops.hops,
            path_hops.edges.len()
        ),
    );

    // ---- PATH (metric weight) ----------------------------------------------
    let metric_weight = PathWeight::Metric {
        metric: "rps".to_string(),
        agg: AggKind::Avg,
    };
    let (path_metric, ms) = timed(|| {
        db.query().path(
            1,
            PATH_METRIC_DST,
            metric_ctx,
            8,
            Direction::Out,
            &route_types,
            &metric_weight,
        )
    });
    let path_metric = path_metric.map_err(|err| format!("path metric: {err}"))?;
    let expected_metric_cost = rps_average(2, windows) + rps_average(17, windows);
    bench.check(
        "path.metric.found",
        path_metric.found,
        "true",
        path_metric.found.to_string(),
    );
    bench.check_eq("path.metric.hops", 2usize, path_metric.hops);
    bench.check_eq(
        "path.metric.nodes",
        vec![1u64, 6, 11],
        path_metric.nodes.clone(),
    );
    bench.check_eq(
        "path.metric.edges",
        vec![3u64, 18],
        path_metric.edges.clone(),
    );
    bench.check_close(
        "path.metric.cost",
        expected_metric_cost,
        path_metric.cost,
        1e-9,
    );
    {
        let mut h = Fnv1a::new();
        for id in &path_metric.nodes {
            h.u64(*id);
        }
        for id in &path_metric.edges {
            h.u64(*id);
        }
        h.i64((path_metric.cost * 1000.0).round() as i64);
        bench.checksum("query.path_metric", h.hex());
    }
    bench.record(
        "query.path_metric",
        "query",
        ms,
        Some(path_metric.hops as u64),
        "hops",
        format!(
            "1 -> {} on routes_to, weight=avg(rps): found, {} hops, cost {:.1}; window 0..{windows}",
            PATH_METRIC_DST, path_metric.hops, path_metric.cost
        ),
    );
    bench.sample_rss("after_queries");

    // ---- identity / index micro-benchmarks ---------------------------------
    let entity_lookups = profile.identity_entity_lookups;
    let mut entity_hits = 0u64;
    let ((), ms) = timed(|| {
        for k in 0..entity_lookups {
            let id = base_entities - (k % base_entities);
            let got = db.graph().entity_id(&entity_ref(id));
            if got == Some(EntityId(id)) {
                entity_hits += 1;
            }
            std::hint::black_box(got);
        }
    });
    bench.check_eq("identity.entity_id.hits", entity_lookups, entity_hits);
    bench.record(
        "identity.entity_id",
        "identity",
        ms,
        Some(entity_lookups),
        "lookups",
        "entity_id(kind,key) reverse lookup via Interner::id_of + nested kind→key map; key descending",
    );

    let relation_lookups = profile.identity_relation_lookups;
    let mut relation_hits = 0u64;
    let ((), ms) = timed(|| {
        for k in 0..relation_lookups {
            let idx = route_edges as usize + (k as usize % calls_initial as usize);
            let edge = bench.fixture.edges[idx];
            let got = db
                .graph()
                .relation_id(EntityId(edge.src), EntityId(edge.dst), CALLS);
            if got == Some(RelationId(idx as u64 + 1)) {
                relation_hits += 1;
            }
            std::hint::black_box(got);
        }
    });
    bench.check_eq("identity.relation_id.hits", relation_lookups, relation_hits);
    bench.record(
        "identity.relation_id",
        "identity",
        ms,
        Some(relation_lookups),
        "lookups",
        "relation_id(src,dst,type) over calls edges via Interner::id_of + relation_lookup",
    );

    let series_lookups = profile.identity_series_lookups;
    let mut series_hits = 0u64;
    let ((), ms) = timed(|| {
        for k in 0..series_lookups {
            let edge = k % route_edges;
            let got = db
                .metrics()
                .find_series(Owner::Relation(RelationId(edge + 1)), "rps");
            if got == Some(edge * 3 + 1) {
                series_hits += 1;
            }
            std::hint::black_box(got);
        }
    });
    bench.check_eq("identity.find_series.hits", series_lookups, series_hits);
    bench.record(
        "identity.find_series",
        "identity",
        ms,
        Some(series_lookups),
        "lookups",
        format!(
            "owner+metric -> series id via Interner::id_of + lookup map (no interner scan; {} metric names)",
            METRICS.len()
        ),
    );

    let series_of_calls = profile.identity_series_of_calls;
    let mut series_of_ok = 0u64;
    let mut series_of_seen = 0u64;
    let ((), ms) = timed(|| {
        for k in 0..series_of_calls {
            let edge = k % route_edges;
            let got = db
                .metrics()
                .series_of(Owner::Relation(RelationId(edge + 1)));
            series_of_seen += got.len() as u64;
            if got.len() == METRICS.len() {
                series_of_ok += 1;
            }
            std::hint::black_box(got);
        }
    });
    bench.check_eq("identity.series_of.ok", series_of_calls, series_of_ok);
    bench.check_eq(
        "identity.series_of.returned",
        series_of_calls * METRICS.len() as u64,
        series_of_seen,
    );
    bench.record(
        "identity.series_of",
        "identity",
        ms,
        Some(series_of_calls),
        "calls",
        format!(
            "series_of(owner) via owner→series index ({series_of_calls} calls; average degree {})",
            METRICS.len()
        ),
    );

    let adjacency_calls = profile.identity_adjacency_calls;
    let mut adjacency_ok = 0u64;
    let mut adjacency_seen = 0u64;
    let ((), ms) = timed(|| {
        for k in 0..adjacency_calls {
            let node = 1 + k % base_entities;
            let got = db.graph().adjacency(EntityId(node), Direction::Out, None);
            adjacency_seen += got.len() as u64;
            let index = node - 1;
            let expected = profile.calls_out_degree
                + u64::from(index < extra_calls)
                + if index < route_nodes { 3 } else { 0 };
            if got.len() as u64 == expected {
                adjacency_ok += 1;
            }
            std::hint::black_box(got);
        }
    });
    bench.check_eq("identity.adjacency.ok", adjacency_calls, adjacency_ok);
    bench.record(
        "identity.adjacency",
        "identity",
        ms,
        Some(adjacency_calls),
        "calls",
        format!(
            "adjacency(node, Out, all types) via node→rel_type index ({} calls; {adjacency_seen} entries returned)",
            adjacency_calls
        ),
    );
    bench.sample_rss("after_identity");

    // ---- metric reads: range / aggregate / downsample ----------------------
    let range_series = profile.range_series.min(route_edges) as usize;
    let (range_points, ms) = timed(|| -> Vec<Vec<Point>> {
        (0..range_series)
            .map(|edge| {
                db.metrics()
                    .range(edge as u64 * 3 + 1, window_time(0), t_end)
                    .expect("range query")
            })
            .collect()
    });
    let mut range_ok = true;
    let mut range_count = 0u64;
    let mut range_hash = Fnv1a::new();
    for (edge, points) in range_points.iter().enumerate() {
        range_count += points.len() as u64;
        if points.len() != windows {
            range_ok = false;
            continue;
        }
        for (w, point) in points.iter().enumerate() {
            let expected = metric_value(0, edge as u64, w);
            if point.ts != window_time(w) || (point.value - expected).abs() > 1e-9 {
                range_ok = false;
            }
            range_hash.u64(edge as u64);
            range_hash.u64(w as u64);
            range_hash.i64(point.ts);
            range_hash.f64(point.value);
        }
    }
    bench.check(
        "metrics.range.points",
        range_ok,
        format!(
            "[{}] series x {windows} points, ts/value match fixture formula",
            range_series
        ),
        format!("{} points", range_count),
    );
    bench.check_eq(
        "metrics.range.total_points",
        (range_series * windows) as u64,
        range_count,
    );
    bench.checksum("metrics.range", range_hash.hex());
    bench.record(
        "metrics.range",
        "metrics",
        ms,
        Some(range_count),
        "points",
        format!("{range_series} rps series x {windows} windows (decoded segment cache; merges {windows} segments/series)"),
    );

    let aggregate_series = profile.aggregate_series.min(route_edges) as usize;
    let (aggregates, ms) = timed(|| -> Vec<Option<Aggregate>> {
        (0..aggregate_series)
            .map(|edge| {
                db.metrics()
                    .aggregate(edge as u64 * 3 + 1, window_time(0), t_end)
                    .expect("aggregate query")
            })
            .collect()
    });
    let mut aggregate_ok = true;
    let mut aggregate_hash = Fnv1a::new();
    for (edge, aggregate) in aggregates.iter().enumerate() {
        let Some(aggregate) = aggregate else {
            aggregate_ok = false;
            continue;
        };
        let expected_avg = rps_average(edge as u64, windows);
        let expected_max = rps_max(edge as u64, windows);
        let expected_min = 100.0 + (edge % 50) as f64;
        if aggregate.count != windows as u64
            || (aggregate.avg - expected_avg).abs() > 1e-9
            || (aggregate.max - expected_max).abs() > 1e-9
            || (aggregate.min - expected_min).abs() > 1e-9
            || (aggregate.p99 - expected_max).abs() > 1e-9
        {
            aggregate_ok = false;
        }
        aggregate_hash.u64(edge as u64);
        aggregate_hash.u64(aggregate.count);
        aggregate_hash.f64(aggregate.avg);
        aggregate_hash.f64(aggregate.max);
        aggregate_hash.f64(aggregate.p99);
    }
    bench.check(
        "metrics.aggregate.values",
        aggregate_ok,
        format!(
            "[{aggregate_series}] aggregates: count={windows}, avg/max/min/p99 match fixture formula"
        ),
        format!("{} aggregates", aggregates.len()),
    );
    bench.checksum("metrics.aggregate", aggregate_hash.hex());
    bench.record(
        "metrics.aggregate",
        "metrics",
        ms,
        Some(aggregates.len() as u64),
        "aggregates",
        format!(
            "{aggregate_series} rps series, window 0..{windows}: every aggregate (count={windows}) verified (decoded segment cache)"
        ),
    );

    let ds_series = profile.downsample_series.min(route_edges) as usize;
    let ds_step = 2 * STEP;
    let (buckets, ms) = timed(|| -> Vec<Vec<Bucket>> {
        (0..ds_series)
            .map(|edge| {
                db.metrics()
                    .downsample(edge as u64 * 3 + 1, window_time(0), t_end, ds_step)
                    .expect("downsample query")
            })
            .collect()
    });
    let expected_buckets = windows / 2;
    let mut downsample_ok = true;
    let mut bucket_count = 0u64;
    let mut downsample_hash = Fnv1a::new();
    for (edge, series_buckets) in buckets.iter().enumerate() {
        if series_buckets.len() != expected_buckets {
            downsample_ok = false;
        }
        for (i, bucket) in series_buckets.iter().enumerate() {
            let w0 = i * 2;
            let v0 = metric_value(0, edge as u64, w0);
            let v1 = metric_value(0, edge as u64, w0 + 1);
            if bucket.ts != window_time(w0)
                || bucket.count != 2
                || (bucket.avg - (v0 + v1) / 2.0).abs() > 1e-9
                || (bucket.max - v1).abs() > 1e-9
                || (bucket.min - v0).abs() > 1e-9
            {
                downsample_ok = false;
            }
            bucket_count += 1;
            downsample_hash.u64(edge as u64);
            downsample_hash.u64(i as u64);
            downsample_hash.i64(bucket.ts);
            downsample_hash.u64(bucket.count);
            downsample_hash.f64(bucket.avg);
        }
    }
    bench.check(
        "metrics.downsample.values",
        downsample_ok,
        format!(
            "[{ds_series}] series -> {expected_buckets} buckets of 2 points (step 60s), ts/min/max/avg verified"
        ),
        format!("{bucket_count} buckets"),
    );
    bench.checksum("metrics.downsample", downsample_hash.hex());
    bench.record(
        "metrics.downsample",
        "metrics",
        ms,
        Some(bucket_count),
        "buckets",
        format!(
            "{ds_series} rps series, window 0..{windows}, step {} us -> {expected_buckets} buckets each",
            ds_step
        ),
    );
    bench.sample_rss("after_metric_queries");

    // ---- GC -----------------------------------------------------------------
    let cutoff = window_time(4);
    let (gc_result, ms) = timed(|| db.gc_metrics(cutoff));
    let (gc_removed, gc_bytes) = gc_result.map_err(|err| format!("gc_metrics: {err}"))?;
    bench.check_eq("metrics.gc.removed_segments", 4usize, gc_removed);
    bench.check(
        "metrics.gc.reclaimed_bytes",
        gc_bytes > 0,
        "> 0",
        gc_bytes.to_string(),
    );
    let after_gc = db.stats();
    bench.check_eq(
        "metrics.gc.segments_after",
        (windows - 4) as u64,
        after_gc.segments as u64,
    );
    bench.check_eq(
        "metrics.gc.series_after",
        route_series,
        after_gc.series as u64,
    );
    let post_gc_points = db
        .metrics()
        .range(1, window_time(0), t_end)
        .map_err(|err| format!("post-GC range: {err}"))?;
    bench.check_eq(
        "metrics.gc.remaining_points_series0",
        (windows - 4) as u64,
        post_gc_points.len() as u64,
    );
    bench.check_eq(
        "metrics.gc.remaining_first_ts",
        Some(window_time(4)),
        post_gc_points.first().map(|p| p.ts),
    );
    bench.record(
        "metrics.gc",
        "metrics",
        ms,
        Some(gc_removed as u64),
        "segments removed",
        format!(
            "cutoff=t4 removed {gc_removed} segments ({gc_bytes} bytes); {} left; series 1 now returns {} points",
            after_gc.segments,
            post_gc_points.len()
        ),
    );

    // ---- optional catalog handoff for --keep-dir (untimed) -----------------
    let mut sidecars_written = 0usize;
    if cli.keep_dir.is_some() {
        sidecars_written = write_recovery_sidecars(&db)?;
    }

    // ---- snapshot capture / encode / decode / save / load -------------------
    let snapshot_commit_seq = db.stats().commit_seq;
    let (snapshot, capture_ms) = timed(|| db.graph().read(GraphSnapshot::capture));
    bench.check_eq(
        "snapshot.capture.commit_seq",
        snapshot_commit_seq,
        snapshot.commit_seq,
    );
    bench.check_eq(
        "snapshot.capture.entities",
        total_entities,
        snapshot.entities.len() as u64,
    );
    bench.check_eq(
        "snapshot.capture.relations",
        total_relations,
        snapshot.relations.len() as u64,
    );
    bench.check_eq(
        "snapshot.capture.total_versions",
        expected_versions,
        snapshot.total_versions,
    );
    let snapshot_logical = checksum_snapshot(&snapshot);
    bench.checksum("snapshot.logical", snapshot_logical.clone());
    let (encoded, encode_ms) = timed(|| snapshot.encode());
    let encoded_len = encoded.len() as u64;
    bench.check(
        "snapshot.encode.bytes",
        encoded_len > 0,
        "> 0",
        encoded_len.to_string(),
    );
    let (decoded, decode_ms) = timed(|| GraphSnapshot::decode(&encoded));
    let decoded = decoded.map_err(|err| format!("snapshot decode: {err}"))?;
    bench.check_eq(
        "snapshot.decode.commit_seq",
        snapshot_commit_seq,
        decoded.commit_seq,
    );
    bench.check_eq(
        "snapshot.decode.entities",
        total_entities,
        decoded.entities.len() as u64,
    );
    bench.check_eq(
        "snapshot.decode.relations",
        total_relations,
        decoded.relations.len() as u64,
    );
    bench.check(
        "snapshot.decode.logical_checksum",
        checksum_snapshot(&decoded) == snapshot_logical,
        "same sorted logical content as captured snapshot",
        "compare snapshot.logical",
    );
    let snap_path = engine_dir.join("bench-snapshot.ncs");
    let (saved_bytes, save_ms) = timed(|| snapshot.save(&snap_path));
    let saved_bytes = saved_bytes.map_err(|err| format!("snapshot save: {err}"))?;
    bench.check_eq("snapshot.save.file_bytes", encoded_len + 20, saved_bytes);
    let (loaded, load_ms) = timed(|| GraphSnapshot::load(&snap_path));
    let loaded = loaded
        .map_err(|err| format!("snapshot load: {err}"))?
        .ok_or_else(|| "snapshot load returned None".to_string())?;
    bench.check_eq(
        "snapshot.load.commit_seq",
        snapshot_commit_seq,
        loaded.commit_seq,
    );
    bench.check_eq(
        "snapshot.load.entities",
        total_entities,
        loaded.entities.len() as u64,
    );
    bench.check_eq(
        "snapshot.load.relations",
        total_relations,
        loaded.relations.len() as u64,
    );
    bench.check(
        "snapshot.load.logical_checksum",
        checksum_snapshot(&loaded) == snapshot_logical,
        "same sorted logical content as captured snapshot",
        "compare snapshot.logical",
    );
    let _ = std::fs::remove_file(&snap_path);
    bench.record(
        "snapshot.capture",
        "snapshot",
        capture_ms,
        Some(total_entities + total_relations),
        "chains",
        format!("in-memory capture of {total_entities} entity + {total_relations} relation chains"),
    );
    bench.record(
        "snapshot.encode",
        "snapshot",
        encode_ms,
        Some(encoded_len),
        "bytes",
        format!(
            "binary snapshot payload ({} MiB)",
            encoded_len as f64 / 1_048_576.0
        ),
    );
    bench.record(
        "snapshot.decode",
        "snapshot",
        decode_ms,
        Some(encoded_len),
        "bytes",
        "decode encoded payload back into GraphSnapshot (.ncs body without header/CRC)",
    );
    bench.record(
        "snapshot.save",
        "snapshot",
        save_ms,
        Some(saved_bytes),
        "bytes",
        format!("encode + magic/len/CRC + fsync + atomic rename: {saved_bytes} bytes"),
    );
    bench.record(
        "snapshot.load",
        "snapshot",
        load_ms,
        Some(saved_bytes),
        "bytes",
        format!("read + CRC check + decode: {saved_bytes} bytes"),
    );
    bench.sample_rss("after_snapshot");

    // ---- checkpoint ---------------------------------------------------------
    let (checkpoint_result, checkpoint_ms) = timed(|| db.checkpoint_graph_report());
    let checkpoint = checkpoint_result
        .map_err(|err| format!("checkpoint_graph_report: {err}"))?
        .ok_or_else(|| "checkpoint returned None".to_string())?;
    bench.check(
        "checkpoint.wal_truncated",
        checkpoint.wal_truncated,
        "true",
        checkpoint.wal_truncated.to_string(),
    );
    bench.check_eq(
        "checkpoint.commit_seq",
        snapshot_commit_seq,
        checkpoint.commit_seq,
    );
    let after_checkpoint = db.stats();
    bench.check(
        "checkpoint.wal_bytes_after",
        after_checkpoint.wal_bytes <= 1024,
        "<= 1024",
        after_checkpoint.wal_bytes.to_string(),
    );
    bench.check_eq(
        "checkpoint.entities_after",
        total_entities,
        after_checkpoint.entities as u64,
    );
    bench.record(
        "checkpoint.write",
        "checkpoint",
        checkpoint_ms,
        Some(checkpoint.bytes),
        "bytes",
        format!(
            "capture + atomic save + WAL truncate at commit {}; WAL now {} bytes",
            checkpoint.commit_seq, after_checkpoint.wal_bytes
        ),
    );

    // ---- reopen after checkpoint (snapshot load, no WAL replay) -------------
    bench.sample_rss("before_checkpoint_reopen");
    drop(db);
    let (reopened, after_cp_ms) = timed(|| Database::open(&engine_dir, config.clone(), None));
    let db = reopened.map_err(|err| format!("reopen after checkpoint: {err}"))?;
    let after_reopen = db.stats();
    bench.check_eq(
        "reopen_after_checkpoint.entities",
        total_entities,
        after_reopen.entities as u64,
    );
    bench.check_eq(
        "reopen_after_checkpoint.relations",
        total_relations,
        after_reopen.relations as u64,
    );
    bench.check_eq(
        "reopen_after_checkpoint.versions",
        expected_versions,
        after_reopen.versions,
    );
    bench.check_eq(
        "reopen_after_checkpoint.commit_seq",
        expected_commits,
        after_reopen.commit_seq,
    );
    bench.check(
        "reopen_after_checkpoint.wal_empty",
        after_reopen.wal_bytes <= 1024,
        "<= 1024",
        after_reopen.wal_bytes.to_string(),
    );
    bench.record(
        "reopen.after_checkpoint",
        "reopen",
        after_cp_ms,
        Some(expected_versions),
        "graph versions loaded",
        format!(
            "snapshot load (checkpoint {:.2} MiB) + empty WAL; no catalog, so the metric store is not rehydrated",
            checkpoint.bytes as f64 / 1_048_576.0
        ),
    );
    let recovery = db.metrics_recovery();
    let reopen_metrics = serde_json::json!({
        "catalog": "none (nc-core only; Database::open(..., None))",
        "series_in_memory": after_reopen.series,
        "segments_in_memory": after_reopen.segments,
        "recovery_scanned_files": recovery.scanned_files,
        "recovery_valid_segments": recovery.valid_segments,
        "recovery_healthy": recovery.healthy(),
        "recovery_issues": recovery.issues.len(),
        "note": "Without a catalog the metric segment files are left untouched on disk; the graph is fully restored. A catalog-backed server (or --keep-dir + recovery sidecars) imports them on first open.",
    });
    bench.sample_rss("after_checkpoint_reopen");

    // ---- final bookkeeping --------------------------------------------------
    let rss_ok = bench.rss_failures == 0 && !bench.rss_samples.is_empty();
    bench.check(
        "memory.rss_sampled",
        rss_ok,
        "ps -o rss= or /proc/self/status available",
        format!(
            "{} samples, {} failures",
            bench.rss_samples.len(),
            bench.rss_failures
        ),
    );
    let checks_total = bench.checks.len();
    let checks_passed = bench.checks.iter().filter(|c| c.ok).count();
    let passed = checks_passed == checks_total;

    let rss_peak = bench
        .rss_samples
        .iter()
        .map(|(_, kib)| *kib)
        .max()
        .unwrap_or(0);
    let sum_group = |group: &str| -> f64 {
        bench
            .measurements
            .iter()
            .filter(|m| m.group == group)
            .map(|m| m.ms)
            .sum()
    };
    let build_fixture_ms = sum_group("build");
    let query_ms = sum_group("query");
    let metrics_query_ms = sum_group("metrics");
    let identity_ms = sum_group("identity");
    let snapshot_ms = sum_group("snapshot");
    let checkpoint_ms = sum_group("checkpoint");
    let reopen_ms = sum_group("reopen");
    let total_measured_ms = build_fixture_ms
        + query_ms
        + metrics_query_ms
        + identity_ms
        + snapshot_ms
        + checkpoint_ms
        + reopen_ms;

    let measurement_json: Vec<serde_json::Value> = bench
        .measurements
        .iter()
        .map(|m| {
            serde_json::json!({
                "id": m.id,
                "group": m.group,
                "ms": round3(m.ms),
                "ops": m.ops,
                "unit": m.unit,
                "detail": m.detail,
            })
        })
        .collect();
    let check_json: Vec<serde_json::Value> = bench
        .checks
        .iter()
        .map(|c| {
            serde_json::json!({
                "name": c.name,
                "expected": c.expected,
                "actual": c.actual,
                "ok": c.ok,
            })
        })
        .collect();
    let rss_json: Vec<serde_json::Value> = bench
        .rss_samples
        .iter()
        .map(|(phase, kib)| serde_json::json!({"phase": phase, "rss_kib": kib}))
        .collect();

    let environment = serde_json::json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "logical_cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        "host": env_or("NC_BENCH_HOST", "unknown"),
        "cpu": env_or("NC_BENCH_CPU", "unknown"),
        "os_version": env_or("NC_BENCH_OS_VERSION", "unknown"),
        "rustc": env_or("NC_BENCH_RUSTC", "unknown"),
        "cargo": env_or("NC_BENCH_CARGO", "unknown"),
        "git_revision": env_or("NC_BENCH_GIT", "unknown"),
        "git_dirty_tracked": env_or("NC_BENCH_GIT_DIRTY", "unknown"),
        "build_profile": "release",
        "profile_lto": "thin",
        "profile_codegen_units": 4,
    });

    let fixture_json = serde_json::json!({
        "base_entities": base_entities,
        "late_entities": late_entities,
        "total_entities": total_entities,
        "late_entity_window": profile.late_entity_window,
        "initial_relations": initial_relations,
        "total_relations": total_relations,
        "route_edges": route_edges,
        "route_nodes": route_nodes,
        "route_offsets": ROUTE_OFFSETS,
        "calls_edges_initial": calls_initial,
        "calls_out_degree": profile.calls_out_degree,
        "extra_calls": extra_calls,
        "churned_relations": churned_relations,
        "relation_batches": initial_relations.div_ceil(profile.relation_batch as u64),
        "relation_batch_size": profile.relation_batch,
        "metric_windows": windows,
        "metric_window_step_us": STEP,
        "metrics_per_route_edge": METRICS.len(),
        "metric_names": METRICS,
        "route_metric_series": route_series,
        "metric_points": metric_points,
        "entity_chain_len": windows,
        "churned_relation_chain_len": windows,
        "anchor_stride": config.anchor_stride,
        "change_ring": config.change_ring,
        "compress_metrics": config.compress_metrics,
        "wal_sync": "deferred",
        "base_valid_time_us": BASE,
        "graph_versions": expected_versions,
        "graph_commits": expected_commits,
        "graph_anchors": expected_anchors,
        "wal_bytes_before_checkpoint": wal_bytes_before_checkpoint,
        "segments_after_flush": windows as u64,
        "segment_bytes_after_flush": segment_bytes_after_flush,
        "segments_after_gc": windows as u64 - 4,
        "gc_cutoff_us": cutoff,
        "gc_removed_segments": gc_removed as u64,
        "gc_reclaimed_bytes": gc_bytes,
        "snapshot_encoded_bytes": encoded_len,
        "snapshot_file_bytes": saved_bytes,
        "checkpoint_bytes": checkpoint.bytes,
        "checkpoint_commit_seq": checkpoint.commit_seq,
        "traverse_plain_depth": plain_depth,
        "traverse_plain_max_nodes": TRAVERSE_MAX_NODES,
        "traverse_metric_depth": metric_depth,
        "traverse_metric_threshold": threshold,
        "traverse_start": TRAVERSE_START,
        "path_hops_src": 1,
        "path_hops_dst": PATH_HOPS_DST,
        "path_hops_max_depth": 16,
        "path_metric_src": 1,
        "path_metric_dst": PATH_METRIC_DST,
        "path_metric_max_depth": 8,
        "overlay_edges": profile.overlay_edges,
        "overlay_limit": overlay_limit,
        "range_series": range_series,
        "aggregate_series": aggregate_series,
        "downsample_series": ds_series,
        "identity_entity_lookups": entity_lookups,
        "identity_relation_lookups": relation_lookups,
        "identity_series_lookups": series_lookups,
        "identity_series_of_calls": series_of_calls,
        "identity_adjacency_calls": adjacency_calls,
        "recovery_sidecars": sidecars_written,
        "kept_data_dir": cli.keep_dir.as_ref().map(|p| p.display().to_string()),
    });

    let notes = vec![
        "Single-run wall-clock measurement with std::time::Instant: one timed call per query routine (micro loops repeat their operation count), no warmup and no statistical sampling. Treat differences below ~10-20% as noise.",
        "RSS is sampled at phase boundaries via `ps -o rss= -p <pid>` (fallback: /proc/self/status); rss_sampled_peak_kib is the maximum of those samples, not a high-water mark. It includes benchmark-harness copies (reference adjacency, the captured snapshot) and allocator retention, so treat it as a process-level upper bound rather than the engine's steady-state footprint.",
        "Metric series are attached to the monitored routes_to subgraph (3,000 edges in full, 3 per edge); the other calls edges carry no series. Giving all 100,000 relations series would multiply the O(edges x series x windows) overlay path beyond a practical single-run baseline. The overlay measurement materialises 200 of the 3,000 monitored edges; the decoded segment cache and per-page HTTP overlay keep the full-fixture overlay ~12 ms in the engine (see docs/performance.md NC-016).",
        "The database is opened with no SQLite catalog (Database::open(..., None)): nc-core alone. After the WAL-replay reopen the metric segment files are left untouched on disk but the in-memory metric store is empty; see reopen_metrics. Metric timings run on the handle that ingested the metrics.",
        "WAL replay is measured by closing and reopening the database before any checkpoint (the WAL still holds all graph commits). reopen.after_checkpoint measures loading the snapshot with an empty WAL.",
        "With --keep-dir, recovery-style metric sidecars are written after all timings so a catalog-backed `netchronicle serve --data-dir PATH` can import the remaining metric segments on first open.",
        "Checksums are FNV-1a 64-bit over deterministic fixture/result data. Counts and checksums must match across runs of the same profile; only timings and RSS vary.",
        "snapshot.logical is a checksum of sorted snapshot content. The raw encoded .ncs bytes are NOT byte-stable across processes (chains serialise in HashMap iteration order), so no checksum is taken over the encoded buffer.",
    ];

    let report = serde_json::json!({
        "schema": SCHEMA,
        "profile": profile.id,
        "profile_summary": profile.summary,
        "generated_at_utc": now_iso8601(),
        "command": env_or("NC_BENCH_COMMAND", &format!("cargo run --release -p nc-core --example bench -- --profile {}", profile.id)),
        "environment": environment,
        "fixture": fixture_json,
        "measurements": measurement_json,
        "phases": {
            "build_fixture_ms": round3(build_fixture_ms),
            "query_ms": round3(query_ms),
            "metrics_query_ms": round3(metrics_query_ms),
            "identity_ms": round3(identity_ms),
            "snapshot_ms": round3(snapshot_ms),
            "checkpoint_ms": round3(checkpoint_ms),
            "reopen_ms": round3(reopen_ms),
            "total_measured_ms": round3(total_measured_ms),
            "benchmark_wall_ms": round3(bench.elapsed_ms()),
            "build_fixture_note": "sum of the `build` measurements only: topology plan, graph ingest, version churn, late additions, metric ingest and metric flushes; excludes event construction and all queries",
        },
        "memory": {
            "unit": "KiB",
            "rss_sampled_peak_kib": rss_peak,
            "rss_sampled_peak_mib": round3(rss_peak as f64 / 1024.0),
            "rss_samples": rss_json,
        },
        "sanity": {
            "passed": passed,
            "checks_total": checks_total,
            "checks_passed": checks_passed,
            "checks": check_json,
            "checksums": bench.checksums,
        },
        "reopen_metrics": reopen_metrics,
        "notes": notes,
    });

    // ---- stdout summary -----------------------------------------------------
    println!(
        "NetChronicle NC-015 benchmark — profile {} ({})",
        profile.id, profile.summary
    );
    println!(
        "fixture: {} base + {} late entities; {} relations ({} routes_to + {} calls) + {} late calls; {} windows; {} series; {} points",
        base_entities,
        late_entities,
        total_relations,
        route_edges,
        calls_initial,
        late_entities,
        windows,
        route_series,
        metric_points
    );
    println!(
        "environment: {}/{} | {} | {} | {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        env_or("NC_BENCH_CPU", "unknown cpu"),
        env_or("NC_BENCH_RUSTC", "unknown rustc"),
        env_or("NC_BENCH_GIT", "unknown git"),
    );
    println!();
    println!(
        "{:<31} {:>11} {:>10}  {:<18} detail",
        "measurement", "ms", "ops", "unit"
    );
    println!("{}", "-".repeat(120));
    for m in &bench.measurements {
        let ops = m.ops.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
        println!(
            "{:<31} {:>11.2} {:>10}  {:<18} {}",
            m.id, m.ms, ops, m.unit, m.detail
        );
    }
    println!("{}", "-".repeat(120));
    println!(
        "build fixture {:.1} ms | queries {:.1} ms | metric reads {:.1} ms | identity {:.1} ms | snapshot {:.1} ms | checkpoint {:.1} ms | reopen {:.1} ms | total {:.1} ms",
        build_fixture_ms,
        query_ms,
        metrics_query_ms,
        identity_ms,
        snapshot_ms,
        checkpoint_ms,
        reopen_ms,
        total_measured_ms
    );
    println!(
        "sanity: {}/{} checks passed | checksums: {} | RSS sampled peak: {} KiB ({:.1} MiB) over {} samples",
        checks_passed,
        checks_total,
        bench.checksums.len(),
        rss_peak,
        rss_peak as f64 / 1024.0,
        bench.rss_samples.len()
    );
    if !passed {
        for check in bench.checks.iter().filter(|c| !c.ok) {
            println!(
                "FAIL {}: expected {} | actual {}",
                check.name, check.expected, check.actual
            );
        }
        println!("RESULT: FAIL");
    } else {
        println!("RESULT: PASS");
    }

    // ---- JSON report --------------------------------------------------------
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("create report dir {}: {err}", parent.display()))?;
        }
    }
    let mut json =
        serde_json::to_string_pretty(&report).map_err(|err| format!("serialize report: {err}"))?;
    json.push('\n');
    std::fs::write(out, json).map_err(|err| format!("write report {}: {err}", out.display()))?;
    println!("report: {}", out.display());
    if let Some(keep) = &cli.keep_dir {
        println!(
            "kept server data dir: {} (engine at {}/engine; {} recovery sidecars)",
            keep.display(),
            keep.display(),
            sidecars_written
        );
    }

    if let Some(tmp) = &temp_guard {
        let _ = tmp.path();
    }
    Ok(passed)
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn main() {
    let cli = match parse_cli() {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("bench: {err}");
            std::process::exit(2);
        }
    };
    let Some(profile) = profile_by_id(&cli.profile) else {
        eprintln!(
            "bench: unknown profile {:?}; available profiles: smoke, full",
            cli.profile
        );
        std::process::exit(2);
    };
    let out = cli
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("target/bench/performance-{}.json", profile.id)));
    match run(profile, &cli, &out) {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(err) => {
            eprintln!("bench: {err}");
            std::process::exit(2);
        }
    }
}
