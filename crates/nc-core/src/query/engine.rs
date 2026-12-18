//! The five temporal query shapes: AS OF, DURING, DIFF, TRAVERSE, PATH.
//!
//! Every query takes a [`TimeContext`]: an optional valid-time instant (point
//! read), an optional valid-time window (range read) and an optional transaction
//! time (what did we believe). That is the whole temporal surface - there is no
//! second query language to keep in sync.
//!
//! # Metric-aware traversal
//!
//! [`MetricPredicate`] is what makes this a *temporal property graph for
//! observability* rather than a temporal graph: a hop is only allowed if the
//! edge existed at the queried instant **and** its aggregated metric over the
//! window satisfied the predicate. This is the join the plan calls out as the
//! thing general graph databases plus a TSDB force onto the application layer.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use crate::error::{NcError, NcResult};
use crate::graph::store::{Direction, GraphInner, RelationRecord};
use crate::graph::{GraphStore, VersionChain};
use crate::metrics::store::{AggKind, MetricStore, Owner};
use crate::model::{EntityId, PropValue, Props, Tick};

/// Temporal coordinates shared by every query.
#[derive(Debug, Clone, Copy, Default)]
pub struct TimeContext {
    /// Valid-time instant. Mutually exclusive with `window` in point reads.
    pub at: Option<Tick>,
    /// Valid-time window `[from, to)`.
    pub window: Option<(Tick, Tick)>,
    /// Transaction-time belief; None means "now".
    pub tx: Option<u64>,
}

impl TimeContext {
    /// A point-in-time read.
    pub fn at(t: Tick) -> Self {
        TimeContext {
            at: Some(t),
            window: None,
            tx: None,
        }
    }

    /// A windowed read.
    pub fn during(from: Tick, to: Tick) -> Self {
        TimeContext {
            at: None,
            window: Some((from, to)),
            tx: None,
        }
    }
}

/// A comparison operator in a metric predicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    /// Greater than.
    Gt,
    /// Greater or equal.
    Gte,
    /// Less than.
    Lt,
    /// Less or equal.
    Lte,
}

impl CmpOp {
    /// Evaluates the operator.
    pub fn test(self, lhs: f64, rhs: f64) -> bool {
        match self {
            CmpOp::Gt => lhs > rhs,
            CmpOp::Gte => lhs >= rhs,
            CmpOp::Lt => lhs < rhs,
            CmpOp::Lte => lhs <= rhs,
        }
    }

    /// Parses the wire name.
    pub fn parse(s: &str) -> Option<CmpOp> {
        Some(match s {
            ">" | "gt" => CmpOp::Gt,
            ">=" | "gte" | "ge" => CmpOp::Gte,
            "<" | "lt" => CmpOp::Lt,
            "<=" | "lte" | "le" => CmpOp::Lte,
            _ => return None,
        })
    }
}

/// A filter applied to an edge's metric series.
#[derive(Debug, Clone)]
pub struct MetricPredicate {
    /// Metric name, e.g. "rps".
    pub metric: String,
    /// Which aggregate to test.
    pub agg: AggKind,
    /// Comparison to apply.
    pub op: CmpOp,
    /// Threshold.
    pub value: f64,
}

/// A vertex row in a result set.
#[derive(Debug, Clone)]
pub struct NodeRow {
    /// Dense id.
    pub id: u64,
    /// Kind.
    pub kind: String,
    /// Business key.
    pub key: String,
    /// Interval start.
    pub vt_from: Tick,
    /// Interval end.
    pub vt_to: Option<Tick>,
    /// Properties at the queried time.
    pub props: Props,
}

/// An edge row in a result set.
#[derive(Debug, Clone)]
pub struct EdgeRow {
    /// Dense id.
    pub id: u64,
    /// Source vertex id.
    pub src: u64,
    /// Destination vertex id.
    pub dst: u64,
    /// Relation type.
    pub rel_type: String,
    /// Interval start.
    pub vt_from: Tick,
    /// Interval end.
    pub vt_to: Option<Tick>,
    /// Properties at the queried time.
    pub props: Props,
    /// Aggregated metrics over the query window, when requested.
    pub metrics: Option<HashMap<String, f64>>,
}

/// A materialised subgraph.
#[derive(Debug, Clone, Default)]
pub struct Subgraph {
    /// Vertices.
    pub nodes: Vec<NodeRow>,
    /// Edges.
    pub edges: Vec<EdgeRow>,
    /// True when a limit cut the result short.
    pub truncated: bool,
    /// Resolved valid time the read used.
    pub resolved_at: Tick,
}

/// A changed property.
#[derive(Debug, Clone)]
pub struct PropChange {
    /// Key.
    pub key: String,
    /// Value at t1 (None when absent).
    pub before: Option<PropValue>,
    /// Value at t2 (None when absent).
    pub after: Option<PropValue>,
}

/// One vertex that differs between two instants.
#[derive(Debug, Clone)]
pub struct NodeDelta {
    /// Dense id.
    pub id: u64,
    /// Kind.
    pub kind: String,
    /// Business key.
    pub key: String,
    /// Presence at t1.
    pub present_before: bool,
    /// Presence at t2.
    pub present_after: bool,
    /// Property level differences.
    pub changes: Vec<PropChange>,
}

/// One edge that differs between two instants.
#[derive(Debug, Clone)]
pub struct EdgeDelta {
    /// Dense id.
    pub id: u64,
    /// Source vertex.
    pub src: u64,
    /// Destination vertex.
    pub dst: u64,
    /// Relation type.
    pub rel_type: String,
    /// Presence at t1.
    pub present_before: bool,
    /// Presence at t2.
    pub present_after: bool,
    /// Property level differences.
    pub changes: Vec<PropChange>,
}

/// Result of DIFF.
#[derive(Debug, Clone, Default)]
pub struct DiffResult {
    /// Vertices added, removed or changed.
    pub nodes: Vec<NodeDelta>,
    /// Edges added, removed or changed.
    pub edges: Vec<EdgeDelta>,
    /// Count of vertices only present at t2.
    pub nodes_added: usize,
    /// Count of vertices only present at t1.
    pub nodes_removed: usize,
    /// Count of vertices present at both with different properties.
    pub nodes_changed: usize,
    /// Count of edges only present at t2.
    pub edges_added: usize,
    /// Count of edges only present at t1.
    pub edges_removed: usize,
    /// Count of edges present at both with different properties.
    pub edges_changed: usize,
}

/// One reached vertex.
#[derive(Debug, Clone)]
pub struct VisitedNode {
    /// Dense id.
    pub id: u64,
    /// Hops from the nearest start vertex.
    pub depth: u8,
    /// Edge used to reach it (None for start vertices).
    pub via: Option<u64>,
    /// Vertex ids along the path.
    pub path: Vec<u64>,
}

/// Result of TRAVERSE.
#[derive(Debug, Clone, Default)]
pub struct TraversalResult {
    /// Reached vertices in BFS order.
    pub nodes: Vec<VisitedNode>,
    /// Edges traversed.
    pub edges: Vec<u64>,
    /// Number of adjacency entries examined.
    pub examined: usize,
    /// True when a bound cut the walk short.
    pub truncated: bool,
}

/// What PATH minimises.
#[derive(Debug, Clone)]
pub enum PathWeight {
    /// Fewest hops.
    Hops,
    /// Lowest sum of an aggregated metric across the path.
    ///
    /// Requires a non-empty [`TimeContext::window`]. An edge whose series is
    /// absent, has no samples in the window, or aggregates to a non-finite
    /// value costs 1.0; negative aggregates are clamped to 0.0 so a path cost
    /// is never negative.
    Metric {
        /// Metric name.
        metric: String,
        /// Aggregation applied per edge.
        agg: AggKind,
    },
}

/// Result of PATH.
#[derive(Debug, Clone, Default)]
pub struct PathResult {
    /// True when a path exists.
    pub found: bool,
    /// Number of edges on the path (`edges.len()`, `nodes.len() - 1`).
    pub hops: usize,
    /// Total cost under the chosen weight, the sum of the returned edges' steps.
    pub cost: f64,
    /// Vertex ids from source to destination (`hops + 1` entries).
    pub nodes: Vec<u64>,
    /// Edge ids along the path (`hops` entries), from the same route as `nodes`.
    pub edges: Vec<u64>,
}

/// Read-only query engine over a graph store and a metric store.
pub struct QueryEngine<'a> {
    /// Topology plane.
    pub graph: &'a GraphStore,
    /// Metric plane.
    pub metrics: &'a MetricStore,
}

impl<'a> QueryEngine<'a> {
    /// Builds an engine over a graph and metric store.
    pub fn new(graph: &'a GraphStore, metrics: &'a MetricStore) -> Self {
        QueryEngine { graph, metrics }
    }

    /// Materialises the subgraph visible at a single valid-time instant.
    pub fn as_of(
        &self,
        ctx: TimeContext,
        kinds: &[String],
        rel_types: &[String],
        limit: usize,
        with_metrics: bool,
    ) -> NcResult<Subgraph> {
        let at = ctx
            .at
            .or_else(|| ctx.window.map(|(_, to)| to))
            .ok_or_else(|| NcError::Invalid("as_of requires a timestamp".into()))?;
        let tx = ctx.tx;
        let mut out = Subgraph {
            resolved_at: at,
            ..Default::default()
        };

        self.graph.read(|g| {
            let kind_set: Option<HashSet<u32>> = if kinds.is_empty() {
                None
            } else {
                Some(kinds.iter().filter_map(|k| g.interner.id_of(k)).collect())
            };
            let rel_set: Option<HashSet<u32>> = if rel_types.is_empty() {
                None
            } else {
                Some(
                    rel_types
                        .iter()
                        .filter_map(|k| g.interner.id_of(k))
                        .collect(),
                )
            };
            let mut nodes: Vec<NodeRow> = Vec::new();
            for (id, rec) in g.entities.iter() {
                if let Some(set) = &kind_set {
                    if !set.contains(&rec.kind.0) {
                        continue;
                    }
                }
                if let Some(view) = rec.chain.as_of(at, tx) {
                    nodes.push(NodeRow {
                        id: id.0,
                        kind: g.name_of(rec.kind.0).to_string(),
                        key: rec.key.clone(),
                        vt_from: view.vt_from,
                        vt_to: view.vt_to,
                        props: view.props,
                    });
                }
            }
            // Stable output: dense ids ascending, independent of HashMap order.
            nodes.sort_by_key(|node| node.id);
            let mut edges: Vec<EdgeRow> = Vec::new();
            for (id, rec) in g.relations.iter() {
                if let Some(set) = &rel_set {
                    if !set.contains(&rec.rel_type.0) {
                        continue;
                    }
                }
                if let Some(view) = rec.chain.as_of(at, tx) {
                    if !endpoints_present(g, rec, at, tx) {
                        continue;
                    }
                    edges.push(EdgeRow {
                        id: id.0,
                        src: rec.src.0,
                        dst: rec.dst.0,
                        rel_type: g.name_of(rec.rel_type.0).to_string(),
                        vt_from: view.vt_from,
                        vt_to: view.vt_to,
                        props: view.props,
                        metrics: None,
                    });
                }
            }
            edges.sort_by_key(|edge| edge.id);
            // `limit` is one cap over the combined row stream: nodes first
            // (ascending id), then edges (ascending id). When nodes are cut,
            // no edge is returned, so a page never carries a dangling edge.
            out.truncated = apply_row_limit(&mut nodes, &mut edges, limit);
            out.nodes = nodes;
            out.edges = edges;
        });

        if with_metrics {
            if let Some((from, to)) = ctx.window {
                for e in out.edges.iter_mut() {
                    // Metric samples carry valid time only (no commit dimension)
                    // and are latest-wins: `tx` filtered topology above; the
                    // overlay always aggregates the samples currently stored in
                    // the window, regardless of the belief commit.
                    e.metrics = Some(self.metric_snapshot(e.id, from, to));
                }
            }
        }
        Ok(out)
    }

    /// Aggregated metric overlay for one relation over the window `[from, to)`.
    ///
    /// Returns `<name>.avg`, `<name>.max` and `<name>.p99` for every series
    /// owned by `relation` that has samples in the window; an empty map means
    /// the relation has no series or no samples there. This is the same map
    /// embedded in `as_of(..., with_metrics = true)` edge rows, exposed so HTTP
    /// handlers can resolve metrics only for the edges on the returned page.
    pub fn metric_snapshot(&self, relation: u64, from: Tick, to: Tick) -> HashMap<String, f64> {
        let mut out = HashMap::new();
        let owner = Owner::Relation(crate::model::RelationId(relation));
        for (name, sid) in self.metrics.series_of(owner) {
            if let Ok(Some(agg)) = self.metrics.aggregate(sid, from, to) {
                out.insert(format!("{name}.avg"), agg.avg);
                out.insert(format!("{name}.max"), agg.max);
                out.insert(format!("{name}.p99"), agg.p99);
            }
        }
        out
    }

    /// Every vertex/edge that existed at any point inside a window.
    ///
    /// Each row describes the earliest positive-length interval overlapping
    /// `[from, to)`; bounds are not clipped to the query window:
    ///
    /// * nodes return a resolved version interval (`vt_from`/`vt_to` from the
    ///   chain at latest belief);
    /// * relations return the **effective existence interval**: the relation
    ///   version interval intersected with both endpoints' positive-length
    ///   present intervals (adjacent endpoint versions are merged). Edges whose
    ///   endpoints are dead throughout the window are therefore omitted, and a
    ///   late-written edge is bounded by the endpoint's lifetime rather than
    ///   claiming to exist after the endpoint died.
    ///
    /// Zero-length versions (same-`vt_from` corrections or explicit empty
    /// intervals) and absence markers are never returned as rows.
    pub fn during(
        &self,
        from: Tick,
        to: Tick,
        kinds: &[String],
        rel_types: &[String],
        limit: usize,
    ) -> NcResult<Subgraph> {
        self.during_with_tx(from, to, None, kinds, rel_types, limit)
    }

    /// DURING as believed at transaction time `tx` (`None` = latest belief).
    ///
    /// `tx` filters every topology decision: which versions exist, how their
    /// valid intervals resolve, both endpoints' lifetimes for effective edge
    /// intervals, and the properties returned for the earliest overlapping
    /// version. A same-`valid_from` correction is invisible at an older `tx`,
    /// so the predecessor interval is positive again and its props are shown.
    /// Metrics have no transaction time; DURING never returns metric values.
    pub fn during_with_tx(
        &self,
        from: Tick,
        to: Tick,
        tx: Option<u64>,
        kinds: &[String],
        rel_types: &[String],
        limit: usize,
    ) -> NcResult<Subgraph> {
        if from >= to {
            return Err(NcError::Invalid("window must be non-empty".into()));
        }
        let mut out = Subgraph {
            resolved_at: from,
            ..Default::default()
        };
        self.graph.read(|g| {
            // Endpoint lifetimes, merged across adjacent versions, are shared
            // by every relation that touches the entity.
            let live: HashMap<EntityId, Vec<(Tick, Option<Tick>)>> = g
                .entities
                .keys()
                .map(|id| (*id, entity_present_intervals(g, *id, tx)))
                .collect();
            let mut nodes: Vec<NodeRow> = Vec::new();
            for (id, rec) in g.entities.iter() {
                if !kinds.is_empty() && !kinds.iter().any(|k| k == g.name_of(rec.kind.0)) {
                    continue;
                }
                // Do not pre-filter with the latest-belief `intersects` span:
                // at an older tx a version hidden from the latest chain may
                // still overlap the window (and a later correction may hide
                // an interval that was positive then).
                if let Some(view) = rec
                    .chain
                    .intervals_in(from, to, tx)
                    .into_iter()
                    .find(|v| v.present)
                {
                    nodes.push(NodeRow {
                        id: id.0,
                        kind: g.name_of(rec.kind.0).to_string(),
                        key: rec.key.clone(),
                        vt_from: view.vt_from,
                        vt_to: view.vt_to,
                        props: view.props,
                    });
                }
            }
            nodes.sort_by_key(|node| node.id);
            let mut edges: Vec<EdgeRow> = Vec::new();
            for (id, rec) in g.relations.iter() {
                if !rel_types.is_empty()
                    && !rel_types.iter().any(|k| k == g.name_of(rec.rel_type.0))
                {
                    continue;
                }
                let src_live = live.get(&rec.src).map(Vec::as_slice).unwrap_or(&[]);
                let dst_live = live.get(&rec.dst).map(Vec::as_slice).unwrap_or(&[]);
                let chosen = rec
                    .chain
                    .intervals_in(from, to, tx)
                    .into_iter()
                    .filter(|view| view.present)
                    .find_map(|view| {
                        edge_effective_intervals(view.vt_from, view.vt_to, src_live, dst_live)
                            .into_iter()
                            .find(|(start, end)| *start < to && end.is_none_or(|e| e > from))
                            .map(|interval| (view, interval))
                    });
                if let Some((view, (vt_from, vt_to))) = chosen {
                    edges.push(EdgeRow {
                        id: id.0,
                        src: rec.src.0,
                        dst: rec.dst.0,
                        rel_type: g.name_of(rec.rel_type.0).to_string(),
                        vt_from,
                        vt_to,
                        props: view.props,
                        metrics: None,
                    });
                }
            }
            edges.sort_by_key(|edge| edge.id);
            out.truncated = apply_row_limit(&mut nodes, &mut edges, limit);
            out.nodes = nodes;
            out.edges = edges;
        });
        Ok(out)
    }

    /// Structural and property differences between two instants.
    pub fn diff(
        &self,
        t1: Tick,
        t2: Tick,
        kinds: &[String],
        rel_types: &[String],
    ) -> NcResult<DiffResult> {
        self.diff_with_tx(t1, t2, None, kinds, rel_types)
    }

    /// DIFF as believed at transaction time `tx` (`None` = latest belief).
    ///
    /// The same `tx` is applied to both snapshots and to endpoint liveness at
    /// t1/t2, so before/after and the resulting delta describe one consistent
    /// historical belief. Metrics are not part of DIFF and have no transaction
    /// time.
    pub fn diff_with_tx(
        &self,
        t1: Tick,
        t2: Tick,
        tx: Option<u64>,
        kinds: &[String],
        rel_types: &[String],
    ) -> NcResult<DiffResult> {
        if t1 == t2 {
            return Err(NcError::Invalid(
                "diff requires two distinct instants".into(),
            ));
        }
        let mut out = DiffResult::default();
        self.graph.read(|g| {
            for (id, rec) in g.entities.iter() {
                if !kinds.is_empty() && !kinds.iter().any(|k| k == g.name_of(rec.kind.0)) {
                    continue;
                }
                let a = rec.chain.as_of(t1, tx);
                let b = rec.chain.as_of(t2, tx);
                match (a, b) {
                    (None, None) => {}
                    (None, Some(_)) => {
                        out.nodes_added += 1;
                        out.nodes.push(NodeDelta {
                            id: id.0,
                            kind: g.name_of(rec.kind.0).to_string(),
                            key: rec.key.clone(),
                            present_before: false,
                            present_after: true,
                            changes: Vec::new(),
                        });
                    }
                    (Some(_), None) => {
                        out.nodes_removed += 1;
                        out.nodes.push(NodeDelta {
                            id: id.0,
                            kind: g.name_of(rec.kind.0).to_string(),
                            key: rec.key.clone(),
                            present_before: true,
                            present_after: false,
                            changes: Vec::new(),
                        });
                    }
                    (Some(a), Some(b)) => {
                        let changes = diff_props(&a.props, &b.props);
                        if !changes.is_empty() {
                            out.nodes_changed += 1;
                            out.nodes.push(NodeDelta {
                                id: id.0,
                                kind: g.name_of(rec.kind.0).to_string(),
                                key: rec.key.clone(),
                                present_before: true,
                                present_after: true,
                                changes,
                            });
                        }
                    }
                }
            }
            for (id, rec) in g.relations.iter() {
                if !rel_types.is_empty()
                    && !rel_types.iter().any(|k| k == g.name_of(rec.rel_type.0))
                {
                    continue;
                }
                let a = rec
                    .chain
                    .as_of(t1, tx)
                    .filter(|_| endpoints_present(g, rec, t1, tx));
                let b = rec
                    .chain
                    .as_of(t2, tx)
                    .filter(|_| endpoints_present(g, rec, t2, tx));
                let base = |present_before, present_after, changes| EdgeDelta {
                    id: id.0,
                    src: rec.src.0,
                    dst: rec.dst.0,
                    rel_type: g.name_of(rec.rel_type.0).to_string(),
                    present_before,
                    present_after,
                    changes,
                };
                match (a, b) {
                    (None, None) => {}
                    (None, Some(_)) => {
                        out.edges_added += 1;
                        out.edges.push(base(false, true, Vec::new()));
                    }
                    (Some(_), None) => {
                        out.edges_removed += 1;
                        out.edges.push(base(true, false, Vec::new()));
                    }
                    (Some(a), Some(b)) => {
                        let changes = diff_props(&a.props, &b.props);
                        if !changes.is_empty() {
                            out.edges_changed += 1;
                            out.edges.push(base(true, true, changes));
                        }
                    }
                }
            }
            // Stable delta order: dense ids ascending for both lists.
            out.nodes.sort_by_key(|node| node.id);
            out.edges.sort_by_key(|edge| edge.id);
        });
        Ok(out)
    }

    /// Breadth-first walk restricted to a temporal instant and optional metric
    /// predicate. A metric predicate requires a non-empty window; an edge with
    /// no samples in that window never passes the predicate.
    #[allow(clippy::too_many_arguments)]
    pub fn traverse(
        &self,
        starts: &[u64],
        ctx: TimeContext,
        max_depth: u8,
        direction: Direction,
        rel_types: &[String],
        metric_filter: Option<&MetricPredicate>,
        max_nodes: usize,
    ) -> NcResult<TraversalResult> {
        let at = ctx
            .at
            .or_else(|| ctx.window.map(|(_, to)| to))
            .ok_or_else(|| NcError::Invalid("traverse requires a timestamp".into()))?;
        let window = metric_window(ctx.window, metric_filter.is_some(), "metric predicate")?
            .unwrap_or((at, at));
        let mut out = TraversalResult::default();
        let mut metric_cache: HashMap<u64, Option<f64>> = HashMap::new();
        // Starts are seeds in request order; duplicates collapse to their first
        // occurrence. Returning a subset of starts for a page is not a valid
        // traversal, so more seeds than the node limit is an explicit error
        // rather than a silently truncated walk.
        let mut seen_starts: HashSet<u64> = HashSet::new();
        let mut unique_starts: Vec<u64> = Vec::new();
        for start in starts {
            if seen_starts.insert(*start) {
                unique_starts.push(*start);
            }
        }
        if unique_starts.len() > max_nodes {
            return Err(NcError::Invalid(format!(
                "start count {} exceeds limit {max_nodes}; raise limit or split the request",
                unique_starts.len()
            )));
        }

        self.graph.read(|g| {
            let rel_ids: Option<HashSet<u32>> = if rel_types.is_empty() {
                None
            } else {
                Some(
                    rel_types
                        .iter()
                        .filter_map(|t| g.interner.id_of(t))
                        .collect(),
                )
            };
            let mut seen: HashSet<u64> = HashSet::new();
            let mut queue: VecDeque<(u64, u8, Vec<u64>)> = VecDeque::new();
            for s in unique_starts {
                // A start absent at the queried instant cannot seed a walk.
                // HTTP resolves and validates starts first (404); this guard
                // keeps direct engine callers from receiving ghost vertices.
                let present = g
                    .entities
                    .get(&crate::model::EntityId(s))
                    .and_then(|rec| rec.chain.as_of(at, ctx.tx))
                    .is_some();
                if !present || !seen.insert(s) {
                    continue;
                }
                queue.push_back((s, 0, vec![s]));
                out.nodes.push(VisitedNode {
                    id: s,
                    depth: 0,
                    via: None,
                    path: vec![s],
                });
            }
            'bfs: while let Some((cur, depth, path)) = queue.pop_front() {
                if depth >= max_depth {
                    continue;
                }
                for (rel_id, _rel_type) in adjacency(g, cur, direction, rel_ids.as_ref()) {
                    out.examined += 1;
                    let rec = match g.relations.get(&crate::model::RelationId(rel_id)) {
                        Some(r) => r,
                        None => continue,
                    };
                    if !chain_exists_at(&rec.chain, at, ctx.tx)
                        || !endpoints_present(g, rec, at, ctx.tx)
                    {
                        continue;
                    }
                    if let Some(pred) = metric_filter {
                        let value = match metric_cache.get(&rel_id) {
                            Some(v) => *v,
                            None => {
                                let v = self.metric_value(rel_id, pred, window);
                                metric_cache.insert(rel_id, v);
                                v
                            }
                        };
                        match value {
                            Some(v) if pred.op.test(v, pred.value) => {}
                            _ => continue,
                        }
                    }
                    let next = if rec.src.0 == cur {
                        rec.dst.0
                    } else {
                        rec.src.0
                    };
                    if !seen.insert(next) {
                        continue;
                    }
                    let mut new_path = path.clone();
                    new_path.push(next);
                    out.nodes.push(VisitedNode {
                        id: next,
                        depth: depth + 1,
                        via: Some(rel_id),
                        path: new_path.clone(),
                    });
                    out.edges.push(rel_id);
                    queue.push_back((next, depth + 1, new_path));
                    // Discover one row past the limit: only that proves there
                    // is more to visit (an exact fit is never marked truncated).
                    if out.nodes.len() > max_nodes {
                        out.truncated = true;
                        out.nodes.truncate(max_nodes);
                        out.edges = out.nodes.iter().filter_map(|node| node.via).collect();
                        break 'bfs;
                    }
                }
            }
        });
        Ok(out)
    }

    fn metric_value(
        &self,
        relation: u64,
        pred: &MetricPredicate,
        window: (Tick, Tick),
    ) -> Option<f64> {
        let owner = Owner::Relation(crate::model::RelationId(relation));
        let sid = self.metrics.find_series(owner, &pred.metric)?;
        let agg = self.metrics.aggregate(sid, window.0, window.1).ok()??;
        Some(pred.agg.apply(&agg))
    }

    /// Per-edge step cost used by metric-weighted PATH.
    ///
    /// Missing series, no samples in the window and non-finite aggregates cost
    /// 1.0 ("missing telemetry"); negative aggregates clamp to 0.0.
    fn metric_weight(
        &self,
        relation: u64,
        metric: &str,
        agg: AggKind,
        window: (Tick, Tick),
    ) -> f64 {
        let owner = Owner::Relation(crate::model::RelationId(relation));
        let value = self
            .metrics
            .find_series(owner, metric)
            .and_then(|sid| {
                self.metrics
                    .aggregate(sid, window.0, window.1)
                    .ok()
                    .flatten()
            })
            .map(|a| agg.apply(&a))
            .filter(|v| v.is_finite())
            .map(|v| v.max(0.0));
        value.unwrap_or(1.0)
    }

    /// Shortest path between two vertices under a temporal context.
    ///
    /// The search state is `(node, hops)`: within `max_depth`, reaching the same
    /// node with more hops at a lower cost can be the only way to reach the
    /// destination at all, so states are not collapsed by node alone. Stale
    /// heap entries are skipped, and reconstruction follows the predecessor
    /// chain keyed by `(node, hops)`, guaranteeing that `cost`, `hops`, `nodes`
    /// and `edges` describe one actual route.
    ///
    /// `weight=metric` requires a non-empty window and never silently falls
    /// back to hop weighting. Hop weighting ignores the window.
    #[allow(clippy::too_many_arguments)]
    pub fn path(
        &self,
        src: u64,
        dst: u64,
        ctx: TimeContext,
        max_depth: u8,
        direction: Direction,
        rel_types: &[String],
        weight: &PathWeight,
    ) -> NcResult<PathResult> {
        let at = ctx
            .at
            .or_else(|| ctx.window.map(|(_, to)| to))
            .ok_or_else(|| NcError::Invalid("path requires a timestamp".into()))?;
        let window = metric_window(
            ctx.window,
            matches!(weight, PathWeight::Metric { .. }),
            "weight=metric",
        )?
        .unwrap_or((at, at));
        let mut result = PathResult::default();
        let mut metric_cache: HashMap<u64, f64> = HashMap::new();

        self.graph.read(|g| {
            let rel_ids: Option<HashSet<u32>> = if rel_types.is_empty() {
                None
            } else {
                Some(
                    rel_types
                        .iter()
                        .filter_map(|t| g.interner.id_of(t))
                        .collect(),
                )
            };

            #[derive(PartialEq)]
            struct Entry {
                cost: f64,
                node: u64,
                hops: u8,
            }
            impl Eq for Entry {}
            impl Ord for Entry {
                fn cmp(&self, other: &Self) -> Ordering {
                    other
                        .cost
                        .partial_cmp(&self.cost)
                        .unwrap_or(Ordering::Equal)
                        .then(other.hops.cmp(&self.hops))
                        .then(other.node.cmp(&self.node))
                }
            }
            impl PartialOrd for Entry {
                fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                    Some(self.cmp(other))
                }
            }

            // A path needs both endpoints to exist at the queried instant and
            // belief. In particular src == dst must not report found=true when
            // that entity is absent at `at`/`tx`.
            let present = |id: u64| {
                g.entities
                    .get(&EntityId(id))
                    .and_then(|rec| rec.chain.as_of(at, ctx.tx))
                    .is_some()
            };
            if !present(src) || !present(dst) {
                return;
            }

            // State is (node, hops); each entry stores the cheapest known cost
            // for that state and the predecessor state plus edge that achieved
            // it. Keeping hops in the key preserves routes that reach a node
            // more expensively but within a tighter hop budget.
            type StateKey = (u64, u8);
            type Link = (StateKey, u64);
            let mut heap: BinaryHeap<Entry> = BinaryHeap::new();
            let mut best: HashMap<StateKey, (f64, Option<Link>)> = HashMap::new();
            let start = (src, 0u8);
            heap.push(Entry {
                cost: 0.0,
                node: src,
                hops: 0,
            });
            best.insert(start, (0.0, None));

            while let Some(Entry { cost, node, hops }) = heap.pop() {
                let state = (node, hops);
                match best.get(&state) {
                    Some((known, _)) if *known < cost => continue,
                    Some(_) => {}
                    None => continue,
                }
                if node == dst {
                    let mut nodes = vec![dst];
                    let mut edges: Vec<u64> = Vec::new();
                    let mut cur = state;
                    while let Some((prev, edge)) = best.get(&cur).and_then(|(_, link)| *link) {
                        edges.push(edge);
                        nodes.push(prev.0);
                        cur = prev;
                    }
                    debug_assert_eq!(cur, start, "predecessor chain must reach the source");
                    nodes.reverse();
                    edges.reverse();
                    debug_assert_eq!(nodes.len(), hops as usize + 1);
                    debug_assert_eq!(edges.len(), hops as usize);
                    result.found = true;
                    result.cost = cost;
                    result.hops = hops as usize;
                    result.nodes = nodes;
                    result.edges = edges;
                    break;
                }
                if hops >= max_depth {
                    continue;
                }
                for (rel_id, _rel_type) in adjacency(g, node, direction, rel_ids.as_ref()) {
                    let rec = match g.relations.get(&crate::model::RelationId(rel_id)) {
                        Some(r) => r,
                        None => continue,
                    };
                    if !chain_exists_at(&rec.chain, at, ctx.tx)
                        || !endpoints_present(g, rec, at, ctx.tx)
                    {
                        continue;
                    }
                    let step = match weight {
                        PathWeight::Hops => 1.0,
                        PathWeight::Metric { metric, agg } => *metric_cache
                            .entry(rel_id)
                            .or_insert_with(|| self.metric_weight(rel_id, metric, *agg, window)),
                    };
                    let next = if rec.src.0 == node {
                        rec.dst.0
                    } else {
                        rec.src.0
                    };
                    let next_hops = hops + 1;
                    let new_cost = cost + step;
                    let next_state = (next, next_hops);
                    let better = match best.get(&next_state) {
                        Some((known, _)) => new_cost < *known,
                        None => true,
                    };
                    if better {
                        best.insert(next_state, (new_cost, Some((state, rel_id))));
                        heap.push(Entry {
                            cost: new_cost,
                            node: next,
                            hops: next_hops,
                        });
                    }
                }
            }
        });
        Ok(result)
    }
}

/// Validates a query window for metric aggregation.
///
/// A provided window must be half-open and non-empty. `required` is true when
/// the query's metric semantics would otherwise silently degrade (metric PATH
/// weight or a TRAVERSE metric predicate); omitting it then returns an error
/// instead of using an empty `[at, at)` window.
fn metric_window(
    window: Option<(Tick, Tick)>,
    required: bool,
    required_by: &str,
) -> NcResult<Option<(Tick, Tick)>> {
    match window {
        Some((from, to)) if from >= to => Err(NcError::Invalid(
            "window must be non-empty: from < to".into(),
        )),
        Some(window) => Ok(Some(window)),
        None if required => Err(NcError::Invalid(format!(
            "{required_by} requires a non-empty window"
        ))),
        None => Ok(None),
    }
}

/// Applies the unified row limit to a graph-shaped result.
///
/// Rows are ordered nodes first (by dense id), then edges (by dense id), and
/// `limit` caps the combined stream. Cutting inside the node section returns no
/// edges at all, so a response can never carry an edge whose endpoint node was
/// truncated away. Returns true only when rows were actually dropped.
fn apply_row_limit<T, U>(nodes: &mut Vec<T>, edges: &mut Vec<U>, limit: usize) -> bool {
    let total = nodes.len().saturating_add(edges.len());
    if total <= limit {
        return false;
    }
    if nodes.len() >= limit {
        nodes.truncate(limit);
        edges.clear();
    } else {
        let remaining = limit - nodes.len();
        edges.truncate(remaining);
    }
    true
}

/// Latest end of two half-open interval ends (`None` means +infinity).
fn min_end(a: Option<Tick>, b: Option<Tick>) -> Option<Tick> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    }
}

/// Sorts positive-length intervals and merges overlapping or adjacent ones.
///
/// Adjacent versions of the same entity (for example props updates at K3 and
/// K6) describe one continuous lifetime; merging them keeps an edge interval
/// from being cut at a property-version boundary.
fn merge_intervals(mut intervals: Vec<(Tick, Option<Tick>)>) -> Vec<(Tick, Option<Tick>)> {
    intervals.sort_by_key(|(start, _)| *start);
    let mut merged: Vec<(Tick, Option<Tick>)> = Vec::new();
    for (start, end) in intervals {
        if end.is_some_and(|end| end <= start) {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if last.1.is_none_or(|last_end| start <= last_end) {
                last.1 = match (last.1, end) {
                    (None, _) | (_, None) => None,
                    (Some(a), Some(b)) => Some(a.max(b)),
                };
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// Merged positive-length lifetimes of one entity at transaction time `tx`.
fn entity_present_intervals(
    g: &GraphInner,
    id: EntityId,
    tx: Option<u64>,
) -> Vec<(Tick, Option<Tick>)> {
    let Some(rec) = g.entities.get(&id) else {
        return Vec::new();
    };
    merge_intervals(
        rec.chain
            .present_intervals(tx)
            .into_iter()
            .map(|view| (view.vt_from, view.vt_to))
            .collect(),
    )
}

/// Effective existence intervals of one relation version:
/// `relation interval ∩ source lifetime ∩ destination lifetime`.
fn edge_effective_intervals(
    rel_start: Tick,
    rel_end: Option<Tick>,
    src: &[(Tick, Option<Tick>)],
    dst: &[(Tick, Option<Tick>)],
) -> Vec<(Tick, Option<Tick>)> {
    let mut out = Vec::new();
    for (src_start, src_end) in src {
        for (dst_start, dst_end) in dst {
            let start = rel_start.max(*src_start).max(*dst_start);
            let end = min_end(rel_end, min_end(*src_end, *dst_end));
            if end.is_none_or(|end| end > start) {
                out.push((start, end));
            }
        }
    }
    merge_intervals(out)
}

/// True when the chain has a visible, present version at `(vt, tx)`.
///
/// This is the liveness-only equivalent of `chain.as_of(vt, tx).is_some()`:
/// the same version/commit selection and effective-end boundary check, but
/// without materialising the version's properties (anchor clone + patch
/// replay). Traverse and path only ask whether a relation and its endpoints
/// exist, so avoiding that reconstruction is most of their edge-expansion
/// cost.
fn chain_exists_at(chain: &VersionChain, vt: Tick, tx: Option<u64>) -> bool {
    let tx = tx.unwrap_or(u64::MAX);
    let versions = chain.versions();
    let upper = versions.partition_point(|v| v.vt_from <= vt);
    if upper == 0 {
        return false;
    }
    let Some(idx) = (0..upper).rev().find(|&i| versions[i].commit_seq <= tx) else {
        return false;
    };
    if let Some(end) = chain.effective_end(idx, tx) {
        if end <= vt {
            return false;
        }
    }
    !versions[idx].body.is_absent()
}

/// True when both endpoints of an edge exist at the queried instant.
///
/// An edge is a channel between two live things. The write path closes incident
/// edges when a vertex disappears, but a collector can still deliver an edge
/// *after* it reported the vertex gone (out of order batches, replays, clock
/// skew). Enforcing the invariant on read as well means such a batch can never
/// resurrect a channel between a live vertex and a dead one.
pub(crate) fn endpoints_present(
    g: &GraphInner,
    rec: &RelationRecord,
    at: Tick,
    tx: Option<u64>,
) -> bool {
    let src_ok = g
        .entities
        .get(&rec.src)
        .is_some_and(|e| chain_exists_at(&e.chain, at, tx));
    let dst_ok = g
        .entities
        .get(&rec.dst)
        .is_some_and(|e| chain_exists_at(&e.chain, at, tx));
    src_ok && dst_ok
}

/// Adjacency filtered by relation type, shared by traverse and path.
fn adjacency(
    g: &GraphInner,
    node: u64,
    dir: Direction,
    rel_ids: Option<&HashSet<u32>>,
) -> Vec<(u64, u32)> {
    let mut out = Vec::new();
    if matches!(dir, Direction::Out | Direction::Both) {
        if let Some(types) = g.out_adj_by_node.get(&node) {
            for rel_type in types {
                if rel_ids.is_some_and(|s| !s.contains(rel_type)) {
                    continue;
                }
                if let Some(list) = g.out_adj.get(&(node, *rel_type)) {
                    out.extend(list.iter().map(|r| (r.0, *rel_type)));
                }
            }
        }
    }
    if matches!(dir, Direction::In | Direction::Both) {
        if let Some(types) = g.in_adj_by_node.get(&node) {
            for rel_type in types {
                if rel_ids.is_some_and(|s| !s.contains(rel_type)) {
                    continue;
                }
                if let Some(list) = g.in_adj.get(&(node, *rel_type)) {
                    out.extend(list.iter().map(|r| (r.0, *rel_type)));
                }
            }
        }
    }
    // HashMap iteration order must never leak into query results: BFS order
    // and Dijkstra predecessor ties are both defined by relation id ascending.
    out.sort_unstable_by_key(|(relation_id, rel_type)| (*relation_id, *rel_type));
    out
}

/// Property level differences between two maps.
pub fn diff_props(a: &Props, b: &Props) -> Vec<PropChange> {
    let mut out = Vec::new();
    for (k, v) in b {
        match a.get(k) {
            Some(prev) if prev == v => {}
            Some(prev) => out.push(PropChange {
                key: k.clone(),
                before: Some(prev.clone()),
                after: Some(v.clone()),
            }),
            None => out.push(PropChange {
                key: k.clone(),
                before: None,
                after: Some(v.clone()),
            }),
        }
    }
    for (k, v) in a {
        if !b.contains_key(k) {
            out.push(PropChange {
                key: k.clone(),
                before: Some(v.clone()),
                after: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::store::{apply_op, GraphOp};
    use crate::model::Props;

    /// The previous full-scan adjacency implementation, kept as the reference
    /// oracle for the indexed version.
    fn reference_adjacency(
        g: &GraphInner,
        node: u64,
        dir: Direction,
        rel_ids: Option<&HashSet<u32>>,
    ) -> Vec<(u64, u32)> {
        let mut out = Vec::new();
        if matches!(dir, Direction::Out | Direction::Both) {
            for (k, v) in g.out_adj.iter() {
                if k.0 == node && rel_ids.is_none_or(|s| s.contains(&k.1)) {
                    out.extend(v.iter().map(|r| (r.0, k.1)));
                }
            }
        }
        if matches!(dir, Direction::In | Direction::Both) {
            for (k, v) in g.in_adj.iter() {
                if k.0 == node && rel_ids.is_none_or(|s| s.contains(&k.1)) {
                    out.extend(v.iter().map(|r| (r.0, k.1)));
                }
            }
        }
        out.sort_unstable_by_key(|(relation_id, rel_type)| (*relation_id, *rel_type));
        out
    }

    #[test]
    fn indexed_adjacency_matches_full_scan_semantics() {
        let mut g = GraphInner::new();
        let kind = g.intern_kind("pod").0;
        let calls = g.intern_rel("calls").0;
        let replies = g.intern_rel("replies").0;
        let owns = g.intern_rel("owns").0;
        for id in 0..4u64 {
            let op = GraphOp::EntityVersion {
                id,
                kind,
                key: format!("e{id}"),
                vt_from: 100,
                vt_to: None,
                commit_seq: 1,
                ingest_ts: 100,
                props: Some(Props::new()),
            };
            apply_op(&mut g, &op, 64, 4).unwrap();
        }
        let relations = [
            (0u64, 0u64, 1u64, calls),
            (1, 0, 2, replies),
            (2, 2, 0, calls),
            (3, 0, 0, calls),
            (4, 0, 1, replies),
            (5, 1, 2, owns),
            (6, 2, 1, owns),
        ];
        for (id, src, dst, rel_type) in relations {
            let op = GraphOp::RelationVersion {
                id,
                src,
                dst,
                rel_type,
                vt_from: 100,
                vt_to: None,
                commit_seq: 1,
                ingest_ts: 100,
                props: Some(Props::new()),
            };
            apply_op(&mut g, &op, 64, 4).unwrap();
        }

        let filters: Vec<Option<HashSet<u32>>> = vec![
            None,
            Some([calls].into_iter().collect()),
            Some([replies, owns].into_iter().collect()),
            Some(HashSet::new()),
            Some([999].into_iter().collect()),
        ];
        for node in 0..5u64 {
            for dir in [Direction::Out, Direction::In, Direction::Both] {
                for filter in &filters {
                    let got = adjacency(&g, node, dir, filter.as_ref());
                    let want = reference_adjacency(&g, node, dir, filter.as_ref());
                    assert_eq!(got, want, "node={node} dir={dir:?} filter={filter:?}");
                    assert!(got.windows(2).all(|w| w[0] <= w[1]));
                }
            }
        }

        // Both keeps a self-loop twice; Out and In each see it once.
        let both = adjacency(&g, 0, Direction::Both, None);
        assert_eq!(both.iter().filter(|(r, _)| *r == 3).count(), 2);
        assert_eq!(
            adjacency(&g, 0, Direction::Out, None)
                .iter()
                .filter(|(r, _)| *r == 3)
                .count(),
            1
        );
        assert_eq!(
            adjacency(&g, 0, Direction::In, None)
                .iter()
                .filter(|(r, _)| *r == 3)
                .count(),
            1
        );

        // The id_of-built filter ignores unknown names; an all-unknown filter
        // is an empty set (matches nothing), never "no filter".
        let ids: HashSet<u32> = ["calls", "not-a-type"]
            .iter()
            .filter_map(|n| g.interner.id_of(n))
            .collect();
        assert_eq!(ids, [calls].into_iter().collect());
        assert_eq!(
            adjacency(&g, 0, Direction::Out, Some(&ids)),
            reference_adjacency(&g, 0, Direction::Out, Some(&ids))
        );
        let unknown: HashSet<u32> = ["not-a-type"]
            .iter()
            .filter_map(|n| g.interner.id_of(n))
            .collect();
        assert!(unknown.is_empty());
        assert!(adjacency(&g, 0, Direction::Both, Some(&unknown)).is_empty());
    }

    #[test]
    fn chain_exists_at_matches_as_of_liveness() {
        let empty = VersionChain::new(2);
        assert!(!chain_exists_at(&empty, 100, None));

        // Anchor, patch, absence marker, same-vt correction, explicit end and a
        // zero-length explicit interval: every resolution corner the liveness
        // helper must mirror from VersionChain::as_of.
        let mut chain = VersionChain::new(2);
        chain.insert(100, None, 1, 100, Some(Props::new())).unwrap();
        chain.insert(150, None, 2, 150, Some(Props::new())).unwrap();
        chain.insert(200, None, 3, 200, None).unwrap();
        chain.insert(300, None, 4, 300, Some(Props::new())).unwrap();
        chain.insert(300, None, 5, 300, Some(Props::new())).unwrap();
        chain
            .insert(400, Some(500), 6, 400, Some(Props::new()))
            .unwrap();
        chain
            .insert(600, Some(600), 7, 600, Some(Props::new()))
            .unwrap();

        let vts = [
            0, 50, 99, 100, 149, 150, 199, 200, 250, 299, 300, 350, 399, 400, 499, 500, 550, 599,
            600, 601,
        ];
        let txs = [
            None,
            Some(0),
            Some(1),
            Some(2),
            Some(3),
            Some(4),
            Some(5),
            Some(6),
            Some(7),
            Some(8),
        ];
        for tx in txs {
            for vt in vts {
                assert_eq!(
                    chain_exists_at(&chain, vt, tx),
                    chain.as_of(vt, tx).is_some(),
                    "liveness disagreed with as_of at vt={vt} tx={tx:?}"
                );
            }
        }
    }
}
