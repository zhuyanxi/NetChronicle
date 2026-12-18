//! End-to-end engine tests: ingest, temporal queries, crash recovery.
//!
//! The scenario mirrors the motivating product question: a Kubernetes service
//! graph observed every 30 seconds, where containers come and go, the call
//! edges between them appear and disappear, and rps/latency ride along as
//! metrics.

use std::collections::HashMap;
use std::sync::Arc;

use nc_core::db::{Catalog, DbConfig, SegmentRow, SeriesRow};
use nc_core::graph::store::{Direction, EntityEvent, RelationEvent};
use nc_core::graph::wal::SyncMode;
use nc_core::metrics::store::{AggKind, MetricSample, Owner};
use nc_core::model::{EntityRef, PropValue, Props};
use nc_core::query::{CmpOp, MetricPredicate, PathWeight, TimeContext};
use nc_core::{Database, IdKind, NcResult};
use parking_lot::Mutex;

/// Minimal in-memory stand-in for the sqlite catalog.
#[derive(Default)]
struct MemCatalog {
    watermarks: Mutex<HashMap<&'static str, u64>>,
    segments: Mutex<Vec<SegmentRow>>,
    series: Mutex<Vec<SeriesRow>>,
    symbols: Mutex<Vec<String>>,
    entities: Mutex<Vec<(u64, String, String)>>,
    relations: Mutex<Vec<(u64, u64, u64, String)>>,
}

impl Catalog for MemCatalog {
    fn reserve_id(&self, kind: IdKind, high_water: u64) -> NcResult<()> {
        self.watermarks.lock().insert(kind.as_str(), high_water);
        Ok(())
    }
    fn id_high_water(&self, kind: IdKind) -> NcResult<u64> {
        Ok(*self.watermarks.lock().get(kind.as_str()).unwrap_or(&0))
    }
    fn save_segment(&self, row: &SegmentRow) -> NcResult<()> {
        let mut g = self.segments.lock();
        g.retain(|s| s.id != row.id);
        g.push(row.clone());
        Ok(())
    }
    fn load_segments(&self) -> NcResult<Vec<SegmentRow>> {
        Ok(self.segments.lock().clone())
    }
    fn delete_segment(&self, id: u64) -> NcResult<()> {
        self.segments.lock().retain(|s| s.id != id);
        Ok(())
    }
    fn save_series(&self, rows: &[SeriesRow]) -> NcResult<()> {
        let mut g = self.series.lock();
        for r in rows {
            g.retain(|s| s.id != r.id);
            g.push(r.clone());
        }
        Ok(())
    }
    fn load_series(&self) -> NcResult<Vec<SeriesRow>> {
        Ok(self.series.lock().clone())
    }
    fn save_symbols(&self, names: &[String]) -> NcResult<()> {
        *self.symbols.lock() = names.to_vec();
        Ok(())
    }
    fn load_symbols(&self) -> NcResult<Vec<String>> {
        Ok(self.symbols.lock().clone())
    }
    fn save_entities(&self, rows: &[(u64, String, String)]) -> NcResult<()> {
        let mut g = self.entities.lock();
        for r in rows {
            g.retain(|e| e.0 != r.0);
            g.push(r.clone());
        }
        Ok(())
    }
    fn save_relations(&self, rows: &[(u64, u64, u64, String)]) -> NcResult<()> {
        let mut g = self.relations.lock();
        for r in rows {
            g.retain(|e| e.0 != r.0);
            g.push(r.clone());
        }
        Ok(())
    }
}

fn cfg() -> DbConfig {
    DbConfig {
        anchor_stride: 4,
        change_ring: 1024,
        compress_metrics: true,
        wal_sync: SyncMode::Always,
    }
}

fn ent(kind: &str, key: &str, vt: i64, props: &[(&str, &str)]) -> EntityEvent {
    let mut p = Props::new();
    for (k, v) in props {
        p.insert(k.to_string(), PropValue::Str(v.to_string()));
    }
    EntityEvent {
        entity: EntityRef::new(kind, key),
        vt_from: vt,
        vt_to: None,
        props: Some(p),
        ingest_ts: vt,
    }
}

fn gone(kind: &str, key: &str, vt: i64) -> EntityEvent {
    EntityEvent {
        entity: EntityRef::new(kind, key),
        vt_from: vt,
        vt_to: None,
        props: None,
        ingest_ts: vt,
    }
}

fn rel(src: &str, dst: &str, ty: &str, vt: i64, props: &[(&str, &str)]) -> RelationEvent {
    let mut p = Props::new();
    for (k, v) in props {
        p.insert(k.to_string(), PropValue::Str(v.to_string()));
    }
    RelationEvent {
        src: EntityRef::new("container", src),
        dst: EntityRef::new("container", dst),
        rel_type: ty.to_string(),
        vt_from: vt,
        vt_to: None,
        props: Some(p),
        ingest_ts: vt,
        auto_create_entities: true,
    }
}

fn rel_gone(src: &str, dst: &str, ty: &str, vt: i64) -> RelationEvent {
    RelationEvent {
        src: EntityRef::new("container", src),
        dst: EntityRef::new("container", dst),
        rel_type: ty.to_string(),
        vt_from: vt,
        vt_to: None,
        props: None,
        ingest_ts: vt,
        auto_create_entities: true,
    }
}

fn open(dir: &std::path::Path) -> (Database, Arc<MemCatalog>) {
    let cat = Arc::new(MemCatalog::default());
    let db = Database::open(dir, cfg(), Some(cat.clone() as Arc<dyn Catalog>)).unwrap();
    (db, cat)
}

#[test]
fn as_of_during_and_diff() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());

    db.ingest_graph(
        &[
            ent("container", "a", 1_000, &[("pod", "api-1")]),
            ent("container", "b", 1_000, &[("pod", "api-1")]),
        ],
        &[rel("a", "b", "calls", 1_000, &[("protocol", "TCP")])],
    )
    .unwrap();

    db.ingest_graph(
        &[ent("container", "c", 2_000, &[("pod", "api-2")])],
        &[rel("b", "c", "calls", 2_000, &[])],
    )
    .unwrap();
    db.ingest_graph(&[gone("container", "b", 3_000)], &[])
        .unwrap();

    let engine = db.query();

    let g1 = engine
        .as_of(TimeContext::at(1_500), &[], &[], 100, false)
        .unwrap();
    assert_eq!(g1.nodes.len(), 2, "a and b exist at 1500");
    assert_eq!(g1.edges.len(), 1);

    let g2 = engine
        .as_of(TimeContext::at(2_500), &[], &[], 100, false)
        .unwrap();
    assert_eq!(g2.nodes.len(), 3);
    assert_eq!(g2.edges.len(), 2);

    let g3 = engine
        .as_of(TimeContext::at(3_500), &[], &[], 100, false)
        .unwrap();
    assert_eq!(g3.nodes.len(), 2, "b is gone");
    assert_eq!(g3.edges.len(), 0, "edges touching b are gone");

    let window = engine.during(2_000, 3_000, &[], &[], 100).unwrap();
    assert_eq!(window.nodes.len(), 3, "c existed inside the window");
    // Both a->b (still open at 2000) and b->c overlap the window.
    assert_eq!(window.edges.len(), 2);

    let diff = engine.diff(1_500, 3_500, &[], &[]).unwrap();
    assert_eq!(diff.nodes_added, 1, "c appeared");
    assert_eq!(diff.nodes_removed, 1, "b disappeared");
    assert_eq!(diff.edges_removed, 1, "a->b ended together with b");
    assert_eq!(diff.edges_added, 0);
}

#[test]
fn during_and_diff_follow_the_belief_tx() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    // Commit 1: A/B exist from 500, C exists from 1000, A->B exists from 1000.
    db.ingest_graph(
        &[
            ent("container", "A", 500, &[]),
            ent("container", "B", 500, &[]),
            ent("container", "C", 1_000, &[("phase", "old")]),
        ],
        &[rel("A", "B", "calls", 1_000, &[("state", "old")])],
    )
    .unwrap();
    // Commit 2: C and the edge change at valid time 2000.
    db.ingest_graph(
        &[ent("container", "C", 2_000, &[("phase", "new")])],
        &[rel("A", "B", "calls", 2_000, &[("state", "new")])],
    )
    .unwrap();
    // Commit 3: B disappears at 3000; the incident edge ends with it.
    db.ingest_graph(&[gone("container", "B", 3_000)], &[])
        .unwrap();
    assert_eq!(db.stats().commit_seq, 3);

    let eid = |key: &str| {
        db.graph()
            .entity_id(&EntityRef::new("container", key))
            .unwrap()
    };
    let a = eid("A");
    let b = eid("B");
    let c = eid("C");
    let rel_id = db.graph().relation_id(a, b, "calls").unwrap();
    let engine = db.query();

    // DURING [2200, 2600) at three belief commits. tx=1 predates both the
    // 2000 update and the 3000 deletion; tx=2 hides only the deletion; tx=3
    // bounds the edge by B's lifetime.
    let d1 = engine
        .during_with_tx(2_200, 2_600, Some(1), &[], &[], 100)
        .unwrap();
    let c1 = d1.nodes.iter().find(|n| n.id == c.0).expect("C at tx1");
    assert_eq!(c1.props["phase"], PropValue::Str("old".into()));
    assert_eq!((c1.vt_from, c1.vt_to), (1_000, None));
    let e1 = d1
        .edges
        .iter()
        .find(|e| e.id == rel_id.0)
        .expect("edge at tx1");
    assert_eq!(e1.props["state"], PropValue::Str("old".into()));
    assert_eq!((e1.vt_from, e1.vt_to), (1_000, None));
    assert_eq!(d1.edges.len(), 1);
    assert_eq!(d1.nodes.len(), 3);

    let d2 = engine
        .during_with_tx(2_200, 2_600, Some(2), &[], &[], 100)
        .unwrap();
    let c2 = d2.nodes.iter().find(|n| n.id == c.0).expect("C at tx2");
    assert_eq!(c2.props["phase"], PropValue::Str("new".into()));
    assert_eq!((c2.vt_from, c2.vt_to), (2_000, None));
    let e2 = d2
        .edges
        .iter()
        .find(|e| e.id == rel_id.0)
        .expect("edge at tx2");
    assert_eq!(e2.props["state"], PropValue::Str("new".into()));
    assert_eq!((e2.vt_from, e2.vt_to), (2_000, None));
    assert_eq!(d2.edges.len(), 1);

    let d3 = engine
        .during_with_tx(2_200, 2_600, Some(3), &[], &[], 100)
        .unwrap();
    let e3 = d3
        .edges
        .iter()
        .find(|e| e.id == rel_id.0)
        .expect("edge at tx3");
    assert_eq!(e3.props["state"], PropValue::Str("new".into()));
    assert_eq!(
        (e3.vt_from, e3.vt_to),
        (2_000, Some(3_000)),
        "B's deletion at commit 3 bounds the effective edge interval"
    );
    assert_eq!(d3.nodes.len(), 3);
    // tx=0 is before any commit: nothing existed in that belief.
    let d0 = engine
        .during_with_tx(2_200, 2_600, Some(0), &[], &[], 100)
        .unwrap();
    assert!(d0.nodes.is_empty());
    assert!(d0.edges.is_empty());
    // The legacy wrapper is exactly latest belief.
    let latest = engine.during(2_200, 2_600, &[], &[], 100).unwrap();
    assert_eq!(latest.nodes.len(), d3.nodes.len());
    assert_eq!(latest.edges.len(), d3.edges.len());
    assert_eq!(
        (latest.edges[0].vt_from, latest.edges[0].vt_to),
        (2_000, Some(3_000))
    );

    // DIFF 1500 -> 3500 at the same belief commits.
    let df1 = engine
        .diff_with_tx(1_500, 3_500, Some(1), &[], &[])
        .unwrap();
    assert_eq!(df1.nodes_added + df1.nodes_removed + df1.nodes_changed, 0);
    assert_eq!(df1.edges_added + df1.edges_removed + df1.edges_changed, 0);

    let df2 = engine
        .diff_with_tx(1_500, 3_500, Some(2), &[], &[])
        .unwrap();
    assert_eq!(df2.nodes_changed, 1, "C changed at t2 under tx2");
    assert_eq!(df2.nodes_removed, 0, "B's deletion is invisible at tx2");
    assert_eq!(df2.edges_changed, 1, "A->B changed props");
    assert_eq!(df2.edges_removed, 0);
    assert_eq!(df2.edges_added, 0);

    let df3 = engine
        .diff_with_tx(1_500, 3_500, Some(3), &[], &[])
        .unwrap();
    assert_eq!(df3.nodes_removed, 1, "B is gone at t2 under tx3");
    assert_eq!(df3.nodes_changed, 1, "C changed between t1 and t2");
    assert_eq!(df3.edges_removed, 1, "A->B ends with B at tx3");
    assert_eq!(df3.edges_changed, 0, "removed is not also changed");
    let removed_node = df3
        .nodes
        .iter()
        .find(|n| n.id == b.0)
        .expect("B reported removed");
    assert!(removed_node.present_before && !removed_node.present_after);
    let removed_edge = df3
        .edges
        .iter()
        .find(|e| e.id == rel_id.0)
        .expect("edge reported removed");
    assert!(removed_edge.present_before && !removed_edge.present_after);

    // tx=0 predates all commits: the diff is empty.
    let df0 = engine
        .diff_with_tx(1_500, 3_500, Some(0), &[], &[])
        .unwrap();
    assert_eq!(df0.nodes_added + df0.nodes_removed + df0.nodes_changed, 0);
    assert_eq!(df0.edges_added + df0.edges_removed + df0.edges_changed, 0);
    // The legacy wrapper is latest belief == tx3 here.
    let latest_diff = engine.diff(1_500, 3_500, &[], &[]).unwrap();
    assert_eq!(latest_diff.nodes_removed, df3.nodes_removed);
    assert_eq!(latest_diff.edges_removed, df3.edges_removed);
}

#[test]
fn property_change_is_reported_by_diff() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    db.ingest_graph(
        &[ent(
            "pod",
            "p1",
            1_000,
            &[("phase", "Pending"), ("node", "k8s-1")],
        )],
        &[],
    )
    .unwrap();
    db.ingest_graph(
        &[ent(
            "pod",
            "p1",
            2_000,
            &[("phase", "Running"), ("node", "k8s-1")],
        )],
        &[],
    )
    .unwrap();

    let engine = db.query();
    let diff = engine.diff(1_500, 2_500, &[], &[]).unwrap();
    assert_eq!(diff.nodes_changed, 1);
    assert_eq!(diff.nodes_added, 0);
    assert_eq!(diff.nodes_removed, 0);
    let change = &diff.nodes[0].changes[0];
    assert_eq!(change.key, "phase");
    assert_eq!(change.before, Some(PropValue::Str("Pending".into())));
    assert_eq!(change.after, Some(PropValue::Str("Running".into())));
}

#[test]
fn traversal_can_cross_edges_that_no_longer_exist() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());

    db.ingest_graph(
        &[
            ent("container", "a", 1_000, &[]),
            ent("container", "b", 1_000, &[]),
            ent("container", "c", 1_000, &[]),
        ],
        &[
            rel("a", "b", "calls", 1_000, &[]),
            rel("b", "c", "calls", 1_000, &[]),
        ],
    )
    .unwrap();
    db.ingest_graph(
        &[gone("container", "b", 2_000)],
        &[rel_gone("a", "b", "calls", 2_000)],
    )
    .unwrap();

    let engine = db.query();
    let a = db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .unwrap();

    let now = engine
        .traverse(
            &[a.0],
            TimeContext::at(2_500),
            3,
            Direction::Out,
            &[],
            None,
            100,
        )
        .unwrap();
    assert_eq!(now.nodes.len(), 1, "only the start vertex is reachable");

    let past = engine
        .traverse(
            &[a.0],
            TimeContext::at(1_500),
            3,
            Direction::Out,
            &[],
            None,
            100,
        )
        .unwrap();
    assert_eq!(past.nodes.len(), 3, "historical adjacency is preserved");
}

#[test]
fn metric_predicate_filters_hops() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());

    db.ingest_graph(
        &[
            ent("container", "a", 1_000, &[]),
            ent("container", "b", 1_000, &[]),
            ent("container", "c", 1_000, &[]),
        ],
        &[
            rel("a", "b", "calls", 1_000, &[]),
            rel("a", "c", "calls", 1_000, &[]),
        ],
    )
    .unwrap();

    let a = db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .unwrap();
    let b = db
        .graph()
        .entity_id(&EntityRef::new("container", "b"))
        .unwrap();
    let c = db
        .graph()
        .entity_id(&EntityRef::new("container", "c"))
        .unwrap();
    let ab = db.graph().relation_id(a, b, "calls").unwrap();
    let ac = db.graph().relation_id(a, c, "calls").unwrap();

    let mut samples = Vec::new();
    for i in 0..10 {
        samples.push(MetricSample {
            owner: Owner::Relation(ab),
            metric: "rps".into(),
            ts: 1_000 + i * 30,
            value: 900.0,
        });
        samples.push(MetricSample {
            owner: Owner::Relation(ac),
            metric: "rps".into(),
            ts: 1_000 + i * 30,
            value: 10.0,
        });
    }
    db.ingest_metrics(&samples).unwrap();

    let engine = db.query();
    let pred = MetricPredicate {
        metric: "rps".into(),
        agg: AggKind::Avg,
        op: CmpOp::Gte,
        value: 100.0,
    };
    let ctx = TimeContext {
        at: Some(1_500),
        window: Some((1_000, 1_400)),
        tx: None,
    };
    let r = engine
        .traverse(&[a.0], ctx, 2, Direction::Out, &[], Some(&pred), 100)
        .unwrap();
    let reached: Vec<u64> = r.nodes.iter().map(|n| n.id).collect();
    assert_eq!(reached.len(), 2);
    assert!(
        reached.contains(&b.0),
        "only the high rps edge is traversable"
    );
}

#[test]
fn path_finds_shortest_route() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    db.ingest_graph(
        &[
            ent("container", "a", 1_000, &[]),
            ent("container", "b", 1_000, &[]),
            ent("container", "c", 1_000, &[]),
            ent("container", "d", 1_000, &[]),
        ],
        &[
            rel("a", "b", "calls", 1_000, &[]),
            rel("b", "d", "calls", 1_000, &[]),
            rel("a", "c", "calls", 1_000, &[]),
            rel("c", "d", "calls", 1_000, &[]),
        ],
    )
    .unwrap();

    let a = db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .unwrap();
    let d = db
        .graph()
        .entity_id(&EntityRef::new("container", "d"))
        .unwrap();
    let engine = db.query();
    let r = engine
        .path(
            a.0,
            d.0,
            TimeContext::at(1_500),
            5,
            Direction::Out,
            &[],
            &PathWeight::Hops,
        )
        .unwrap();
    assert!(r.found);
    assert_eq!(r.hops, 2);
    assert_eq!(r.nodes.len(), 3);
    assert_eq!(r.edges.len(), 2);
    assert_eq!(r.cost, 2.0);
    assert_eq!(r.hops, r.edges.len());
    assert_eq!(r.nodes.len(), r.hops + 1);
    assert_eq!(r.nodes.first(), Some(&a.0));
    assert_eq!(r.nodes.last(), Some(&d.0));
}

#[test]
fn metric_path_respects_max_depth_with_consistent_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    let keys = ["S", "A", "B", "X", "D"];
    let entities: Vec<EntityEvent> = keys
        .iter()
        .map(|key| ent("container", key, 1_000, &[]))
        .collect();
    db.ingest_graph(
        &entities,
        &[
            rel("S", "A", "e", 1_000, &[]),
            rel("A", "B", "e", 1_000, &[]),
            rel("B", "X", "e", 1_000, &[]),
            rel("S", "X", "e", 1_000, &[]),
            rel("X", "D", "e", 1_000, &[]),
        ],
    )
    .unwrap();
    let eid = |key: &str| {
        db.graph()
            .entity_id(&EntityRef::new("container", key))
            .unwrap()
            .0
    };
    let rid = |src: &str, dst: &str| {
        db.graph()
            .relation_id(
                db.graph()
                    .entity_id(&EntityRef::new("container", src))
                    .unwrap(),
                db.graph()
                    .entity_id(&EntityRef::new("container", dst))
                    .unwrap(),
                "e",
            )
            .unwrap()
            .0
    };
    let ids: HashMap<&str, u64> = keys.iter().map(|key| (*key, eid(key))).collect();
    let edges = [
        ("S", "A", 1.0),
        ("A", "B", 1.0),
        ("B", "X", 1.0),
        ("S", "X", 10.0),
        ("X", "D", 1.0),
    ];
    let samples: Vec<MetricSample> = edges
        .iter()
        .map(|(src, dst, value)| MetricSample {
            owner: Owner::Relation(nc_core::RelationId(rid(src, dst))),
            metric: "w".into(),
            ts: 1_000,
            value: *value,
        })
        .collect();
    db.ingest_metrics(&samples).unwrap();

    let engine = db.query();
    let weight = PathWeight::Metric {
        metric: "w".into(),
        agg: AggKind::Avg,
    };
    let ctx = TimeContext {
        at: Some(5_000),
        window: Some((0, 10_000)),
        tx: None,
    };
    let bounded = engine
        .path(ids["S"], ids["D"], ctx, 3, Direction::Out, &[], &weight)
        .unwrap();
    assert!(bounded.found);
    assert_eq!(bounded.hops, 2);
    assert_eq!(bounded.cost, 11.0);
    assert_eq!(
        bounded.nodes,
        vec![ids["S"], ids["X"], ids["D"]],
        "the depth-limited route must be S->X->D"
    );
    assert_eq!(bounded.edges, vec![rid("S", "X"), rid("X", "D")]);
    assert_eq!(bounded.hops, bounded.edges.len());
    assert_eq!(bounded.nodes.len(), bounded.hops + 1);

    // Without the binding depth limit the cheaper 4-hop chain wins.
    let wider = engine
        .path(ids["S"], ids["D"], ctx, 5, Direction::Out, &[], &weight)
        .unwrap();
    assert!(wider.found);
    assert_eq!(wider.hops, 4);
    assert_eq!(wider.cost, 4.0);
    assert_eq!(
        wider.nodes,
        vec![ids["S"], ids["A"], ids["B"], ids["X"], ids["D"]]
    );
    assert_eq!(
        wider.edges,
        vec![rid("S", "A"), rid("A", "B"), rid("B", "X"), rid("X", "D")]
    );
    assert_eq!(wider.hops, wider.edges.len());
    assert_eq!(wider.nodes.len(), wider.hops + 1);
}

#[test]
fn metric_path_missing_samples_cost_one_and_negative_weights_clamp_to_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    db.ingest_graph(
        &[
            ent("container", "S", 1_000, &[]),
            ent("container", "A", 1_000, &[]),
            ent("container", "B", 1_000, &[]),
            ent("container", "C", 1_000, &[]),
        ],
        &[
            rel("S", "A", "e", 1_000, &[]),
            rel("A", "B", "e", 1_000, &[]),
            rel("S", "C", "e", 1_000, &[]),
            rel("C", "B", "e", 1_000, &[]),
            rel("S", "B", "e", 1_000, &[]),
        ],
    )
    .unwrap();
    let eid = |key: &str| {
        db.graph()
            .entity_id(&EntityRef::new("container", key))
            .unwrap()
            .0
    };
    let rid = |src: &str, dst: &str| {
        db.graph()
            .relation_id(
                db.graph()
                    .entity_id(&EntityRef::new("container", src))
                    .unwrap(),
                db.graph()
                    .entity_id(&EntityRef::new("container", dst))
                    .unwrap(),
                "e",
            )
            .unwrap()
            .0
    };
    db.ingest_metrics(&[
        // Negative aggregate: clamped to 0.0.
        MetricSample {
            owner: Owner::Relation(nc_core::RelationId(rid("S", "A"))),
            metric: "w".into(),
            ts: 1_000,
            value: -5.0,
        },
        // Series with no samples inside the query window [0, 10_000): cost 1.0.
        MetricSample {
            owner: Owner::Relation(nc_core::RelationId(rid("A", "B"))),
            metric: "w".into(),
            ts: 50_000,
            value: 7.0,
        },
        MetricSample {
            owner: Owner::Relation(nc_core::RelationId(rid("S", "C"))),
            metric: "w".into(),
            ts: 1_000,
            value: 2.0,
        },
        MetricSample {
            owner: Owner::Relation(nc_core::RelationId(rid("S", "B"))),
            metric: "w".into(),
            ts: 1_000,
            value: 10.0,
        },
    ])
    .unwrap();

    let engine = db.query();
    let weight = PathWeight::Metric {
        metric: "w".into(),
        agg: AggKind::Avg,
    };
    let ctx = TimeContext {
        at: Some(5_000),
        window: Some((0, 10_000)),
        tx: None,
    };
    let r = engine
        .path(eid("S"), eid("B"), ctx, 5, Direction::Out, &[], &weight)
        .unwrap();
    assert!(r.found);
    assert_eq!(r.hops, 2);
    // S->A costs max(-5, 0) = 0; A->B has no samples in the window so costs 1;
    // C->B has no series at all so S->C->B costs 2 + 1 = 3; direct costs 10.
    assert_eq!(r.cost, 1.0);
    assert_eq!(r.nodes, vec![eid("S"), eid("A"), eid("B")]);
    assert_eq!(r.edges, vec![rid("S", "A"), rid("A", "B")]);
    assert_eq!(r.hops, r.edges.len());
    assert_eq!(r.nodes.len(), r.hops + 1);
}

#[test]
fn metric_queries_require_a_non_empty_window() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    db.ingest_graph(
        &[
            ent("container", "a", 1_000, &[]),
            ent("container", "b", 1_000, &[]),
        ],
        &[rel("a", "b", "calls", 1_000, &[])],
    )
    .unwrap();
    let a = db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .unwrap();
    let b = db
        .graph()
        .entity_id(&EntityRef::new("container", "b"))
        .unwrap();
    let engine = db.query();
    let weight = PathWeight::Metric {
        metric: "w".into(),
        agg: AggKind::Avg,
    };

    let err = engine
        .path(
            a.0,
            b.0,
            TimeContext::at(1_500),
            3,
            Direction::Out,
            &[],
            &weight,
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("weight=metric requires a non-empty window"),
        "{err}"
    );
    let empty = TimeContext {
        at: Some(1_500),
        window: Some((1_000, 1_000)),
        tx: None,
    };
    let err = engine
        .path(a.0, b.0, empty, 3, Direction::Out, &[], &weight)
        .unwrap_err();
    assert!(
        err.to_string().contains("window must be non-empty"),
        "{err}"
    );

    let pred = MetricPredicate {
        metric: "w".into(),
        agg: AggKind::Avg,
        op: CmpOp::Gte,
        value: 0.0,
    };
    let err = engine
        .traverse(
            &[a.0],
            TimeContext::at(1_500),
            2,
            Direction::Out,
            &[],
            Some(&pred),
            100,
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("metric predicate requires a non-empty window"),
        "{err}"
    );
    let err = engine
        .traverse(&[a.0], empty, 2, Direction::Out, &[], Some(&pred), 100)
        .unwrap_err();
    assert!(
        err.to_string().contains("window must be non-empty"),
        "{err}"
    );

    // Hop-weighted paths and non-metric traversals still work without a window.
    let hops = engine
        .path(
            a.0,
            b.0,
            TimeContext::at(1_500),
            3,
            Direction::Out,
            &[],
            &PathWeight::Hops,
        )
        .unwrap();
    assert!(hops.found);
    assert_eq!(hops.hops, 1);
    let walked = engine
        .traverse(
            &[a.0],
            TimeContext::at(1_500),
            2,
            Direction::Out,
            &[],
            None,
            100,
        )
        .unwrap();
    assert_eq!(walked.nodes.len(), 2);
}

#[test]
fn restart_recovers_graph_and_metrics() {
    let tmp = tempfile::tempdir().unwrap();
    let cat = Arc::new(MemCatalog::default());
    let dir = tmp.path().to_path_buf();
    {
        let db = Database::open(&dir, cfg(), Some(cat.clone() as Arc<dyn Catalog>)).unwrap();
        db.ingest_graph(
            &[
                ent("container", "a", 1_000, &[("pod", "p")]),
                ent("container", "b", 1_000, &[]),
            ],
            &[rel("a", "b", "calls", 1_000, &[])],
        )
        .unwrap();
        let a = db
            .graph()
            .entity_id(&EntityRef::new("container", "a"))
            .unwrap();
        let b = db
            .graph()
            .entity_id(&EntityRef::new("container", "b"))
            .unwrap();
        let ab = db.graph().relation_id(a, b, "calls").unwrap();
        db.ingest_metrics(&[MetricSample {
            owner: Owner::Relation(ab),
            metric: "rps".into(),
            ts: 1_000,
            value: 42.0,
        }])
        .unwrap();
        db.flush_metrics().unwrap();
        db.checkpoint_graph().unwrap();
    }

    let db = Database::open(&dir, cfg(), Some(cat as Arc<dyn Catalog>)).unwrap();
    let stats = db.stats();
    assert_eq!(stats.entities, 2);
    assert_eq!(stats.relations, 1);
    assert_eq!(stats.commit_seq, 1);
    assert_eq!(stats.series, 1);

    let a = db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .unwrap();
    let b = db
        .graph()
        .entity_id(&EntityRef::new("container", "b"))
        .unwrap();
    let ab = db.graph().relation_id(a, b, "calls").unwrap();
    let sid = db
        .metrics()
        .find_series(Owner::Relation(ab), "rps")
        .unwrap();
    let agg = db.metrics().aggregate(sid, 0, 5_000).unwrap().unwrap();
    assert_eq!(agg.avg, 42.0);
}

#[test]
fn wal_replay_without_snapshot_rebuilds_history() {
    let tmp = tempfile::tempdir().unwrap();
    let cat = Arc::new(MemCatalog::default());
    let dir = tmp.path().to_path_buf();
    {
        let db = Database::open(&dir, cfg(), Some(cat.clone() as Arc<dyn Catalog>)).unwrap();
        db.ingest_graph(
            &[
                ent("container", "a", 1_000, &[("v", "1")]),
                ent("container", "b", 1_000, &[]),
            ],
            &[],
        )
        .unwrap();
        db.ingest_graph(&[], &[rel("a", "b", "calls", 1_000, &[])])
            .unwrap();
        db.ingest_graph(&[ent("container", "a", 2_000, &[("v", "2")])], &[])
            .unwrap();
    }
    let db = Database::open(&dir, cfg(), Some(cat as Arc<dyn Catalog>)).unwrap();
    let at1 = db
        .query()
        .as_of(TimeContext::at(1_500), &[], &[], 10, false)
        .unwrap();
    assert_eq!(at1.nodes.len(), 2);
    assert!(
        at1.nodes.iter().all(|n| n.kind == "container"),
        "WAL replay must restore kind symbols: {at1:?}"
    );
    let a1 = at1.nodes.iter().find(|n| n.key == "a").unwrap();
    assert_eq!(a1.props["v"], PropValue::Str("1".into()));
    assert_eq!(at1.edges.len(), 1);
    assert_eq!(at1.edges[0].rel_type, "calls");
    assert!(db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .is_some());
    let at2 = db
        .query()
        .as_of(TimeContext::at(2_500), &[], &[], 10, false)
        .unwrap();
    let a2 = at2.nodes.iter().find(|n| n.key == "a").unwrap();
    assert_eq!(a2.props["v"], PropValue::Str("2".into()));
    assert_eq!(at2.edges.len(), 1);
    assert_eq!(at2.edges[0].rel_type, "calls");
}

#[test]
fn transaction_time_reveals_what_was_known() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    db.ingest_graph(&[ent("container", "a", 1_000, &[("state", "before")])], &[])
        .unwrap();
    db.ingest_graph(
        &[ent("container", "a", 1_000, &[("state", "correction")])],
        &[],
    )
    .unwrap();

    let engine = db.query();
    let latest = engine
        .as_of(TimeContext::at(1_000), &[], &[], 10, false)
        .unwrap();
    assert_eq!(
        latest.nodes[0].props["state"],
        PropValue::Str("correction".into())
    );

    let historical = engine
        .as_of(
            TimeContext {
                at: Some(1_000),
                window: None,
                tx: Some(1),
            },
            &[],
            &[],
            10,
            false,
        )
        .unwrap();
    assert_eq!(
        historical.nodes[0].props["state"],
        PropValue::Str("before".into())
    );
}

#[test]
fn limits_are_respected() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    let mut events = Vec::new();
    for i in 0..50 {
        events.push(ent("container", &format!("c{i}"), 1_000, &[]));
    }
    db.ingest_graph(&events, &[]).unwrap();

    let engine = db.query();
    let g = engine
        .as_of(TimeContext::at(1_500), &[], &[], 7, false)
        .unwrap();
    assert_eq!(g.nodes.len(), 7);
    assert!(g.truncated);
}

#[test]
fn query_limits_are_sorted_combined_and_exact_fit() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    // ids: A=1, B=2, C=3; edges B->C=1, A->B=2.
    db.ingest_graph(
        &[
            ent("container", "A", 1_000, &[]),
            ent("container", "B", 1_000, &[]),
            ent("container", "C", 1_000, &[]),
        ],
        &[
            rel("B", "C", "calls", 1_000, &[]),
            rel("A", "B", "calls", 1_000, &[]),
        ],
    )
    .unwrap();
    let engine = db.query();
    let at = TimeContext::at(1_500);

    // AS OF: one combined row limit over sorted nodes then sorted edges.
    let g2 = engine.as_of(at, &[], &[], 2, false).unwrap();
    assert_eq!(
        g2.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(g2.edges.is_empty());
    assert!(g2.truncated);
    let g3 = engine.as_of(at, &[], &[], 3, false).unwrap();
    assert_eq!(g3.nodes.len(), 3);
    assert!(g3.edges.is_empty(), "nodes fill the combined limit first");
    assert!(g3.truncated);
    let g4 = engine.as_of(at, &[], &[], 4, false).unwrap();
    assert_eq!(g4.nodes.len(), 3);
    assert_eq!(g4.edges.iter().map(|e| e.id).collect::<Vec<_>>(), vec![1]);
    assert!(g4.truncated);
    let g5 = engine.as_of(at, &[], &[], 5, false).unwrap();
    assert_eq!(
        g5.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(
        g5.edges.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(!g5.truncated, "exact fit is not truncated");
    // Repeated reads are stable regardless of HashMap iteration order.
    for _ in 0..3 {
        let again = engine.as_of(at, &[], &[], 5, false).unwrap();
        assert_eq!(
            again.edges.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    // DURING uses the same combined limit and ordering.
    let d2 = engine.during(900, 2_000, &[], &[], 2).unwrap();
    assert_eq!(
        d2.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(d2.edges.is_empty());
    assert!(d2.truncated);
    let d5 = engine.during(900, 2_000, &[], &[], 5).unwrap();
    assert_eq!(
        d5.edges.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(!d5.truncated);

    // TRAVERSE: max_nodes caps visited nodes; BFS order is deterministic;
    // exact fit is not truncated; more starts than the limit is an error.
    let a = db
        .graph()
        .entity_id(&EntityRef::new("container", "A"))
        .unwrap()
        .0;
    let b = db
        .graph()
        .entity_id(&EntityRef::new("container", "B"))
        .unwrap()
        .0;
    let t1 = engine
        .traverse(&[a], at, 3, Direction::Out, &[], None, 1)
        .unwrap();
    assert_eq!(t1.nodes.iter().map(|n| n.id).collect::<Vec<_>>(), vec![a]);
    assert!(t1.edges.is_empty());
    assert!(t1.truncated, "B exists beyond the single-node page");
    let t2 = engine
        .traverse(&[a], at, 3, Direction::Out, &[], None, 2)
        .unwrap();
    assert_eq!(
        t2.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![a, b]
    );
    assert_eq!(t2.edges, vec![2], "A->B via edge id 2");
    assert!(t2.truncated, "C exists beyond the two-node page");
    let t3 = engine
        .traverse(&[a], at, 3, Direction::Out, &[], None, 3)
        .unwrap();
    assert_eq!(
        t3.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![a, b, 3]
    );
    assert_eq!(t3.edges, vec![2, 1], "via edges in discovery order");
    assert!(!t3.truncated, "exact fit is not truncated");
    let starts_err = engine
        .traverse(&[a, b], at, 3, Direction::Out, &[], None, 1)
        .unwrap_err();
    assert!(
        starts_err
            .to_string()
            .contains("start count 2 exceeds limit 1"),
        "{starts_err}"
    );

    // An absent src == dst must not fabricate found=true at the engine layer.
    let absent = engine
        .path(999, 999, at, 4, Direction::Out, &[], &PathWeight::Hops)
        .unwrap();
    assert!(!absent.found);
    let live_self = engine
        .path(a, a, at, 4, Direction::Out, &[], &PathWeight::Hops)
        .unwrap();
    assert!(live_self.found);
    assert_eq!(live_self.hops, 0);
    assert_eq!(live_self.nodes, vec![a]);
    assert!(live_self.edges.is_empty());
}

#[test]
fn metrics_gc_drops_old_segments() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, cat) = open(tmp.path());
    db.ingest_graph(
        &[
            ent("container", "a", 1_000, &[]),
            ent("container", "b", 1_000, &[]),
        ],
        &[rel("a", "b", "calls", 1_000, &[])],
    )
    .unwrap();
    let a = db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .unwrap();
    let b = db
        .graph()
        .entity_id(&EntityRef::new("container", "b"))
        .unwrap();
    let ab = db.graph().relation_id(a, b, "calls").unwrap();

    db.ingest_metrics(&[MetricSample {
        owner: Owner::Relation(ab),
        metric: "rps".into(),
        ts: 100,
        value: 1.0,
    }])
    .unwrap();
    db.flush_metrics().unwrap();
    db.ingest_metrics(&[MetricSample {
        owner: Owner::Relation(ab),
        metric: "rps".into(),
        ts: 10_000,
        value: 2.0,
    }])
    .unwrap();
    db.flush_metrics().unwrap();
    assert_eq!(db.stats().segments, 2);

    let (removed, _bytes) = db.gc_metrics(5_000).unwrap();
    assert_eq!(removed, 1);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(cat.load_segments().unwrap().len(), 1);
}

#[test]
fn database_directory_lock_rejects_a_second_engine() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let cat = Arc::new(MemCatalog::default());
    let first = Database::open(&dir, cfg(), Some(cat.clone() as Arc<dyn Catalog>)).unwrap();
    let err = match Database::open(&dir, cfg(), Some(cat.clone() as Arc<dyn Catalog>)) {
        Ok(_) => panic!("a second Database must not open a locked engine directory"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("locked by process"), "{err}");
    assert!(err.contains("single-writer"), "{err}");
    assert!(dir.join("data.lock").is_file());

    drop(first);
    assert!(!dir.join("data.lock").exists());
    let _second = Database::open(&dir, cfg(), Some(cat as Arc<dyn Catalog>)).unwrap();
}

#[test]
fn during_uses_effective_edge_intervals_and_half_open_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    // A exists [1000,2000), is absent [2000,3000), then exists from 3000 on.
    db.ingest_graph(
        &[
            ent("container", "A", 1_000, &[("v", "a1")]),
            ent("container", "B", 1_000, &[]),
            ent("container", "C", 1_000, &[]),
        ],
        &[],
    )
    .unwrap();
    db.ingest_graph(&[gone("container", "A", 2_000)], &[])
        .unwrap();
    db.ingest_graph(&[ent("container", "A", 3_000, &[("v", "a2")])], &[])
        .unwrap();
    // Late-written relation: recorded after A's deletion was already known, for
    // valid_from 1500. Its relation chain stays open-ended, so only endpoint
    // liveness bounds it to [1500,2000) and [3000,∞).
    db.ingest_graph(&[], &[rel("A", "B", "e", 1_500, &[("late", "yes")])])
        .unwrap();

    let eid = |key: &str| {
        db.graph()
            .entity_id(&EntityRef::new("container", key))
            .unwrap()
            .0
    };
    let a = eid("A");
    let b = eid("B");
    let c = eid("C");
    let engine = db.query();
    let during = |from, to| engine.during(from, to, &[], &[], 100).unwrap();

    // [1900, 2100): A is live for 1900..2000, so both A and the edge existed
    // in the window. The effective interval is not clipped to the window.
    let d = during(1_900, 2_100);
    let node_a = d.nodes.iter().find(|n| n.id == a).expect("A overlaps");
    assert_eq!((node_a.vt_from, node_a.vt_to), (1_000, Some(2_000)));
    assert_eq!(node_a.props["v"], PropValue::Str("a1".into()));
    assert_eq!(
        d.edges.len(),
        1,
        "edge exists while A is live: {:?}",
        d.edges
    );
    let edge = &d.edges[0];
    assert_eq!(
        (edge.vt_from, edge.vt_to),
        (1_500, Some(2_000)),
        "edge interval must be bounded by A's death"
    );
    assert_eq!(edge.props["late"], PropValue::Str("yes".into()));

    // [2000, 3000): A is absent throughout and the relation's effective
    // intervals end at 2000 / start at 3000, so neither A nor the edge appear.
    for (from, to) in [(2_000, 3_000), (2_100, 2_500), (2_900, 3_000)] {
        let d = during(from, to);
        assert!(
            d.nodes.iter().all(|n| n.id != a),
            "A must be absent in [{from}, {to}): {:?}",
            d.nodes
        );
        assert!(
            d.edges.is_empty(),
            "edge must be absent in [{from}, {to}): {:?}",
            d.edges
        );
        let ids: Vec<u64> = d.nodes.iter().map(|n| n.id).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&b) && ids.contains(&c));
    }

    // [3100, 3500): A restarted at 3000; the edge's second effective interval
    // starts there with open end.
    let d = during(3_100, 3_500);
    let node_a = d.nodes.iter().find(|n| n.id == a).expect("A restarted");
    assert_eq!((node_a.vt_from, node_a.vt_to), (3_000, None));
    assert_eq!(node_a.props["v"], PropValue::Str("a2".into()));
    assert_eq!(d.edges.len(), 1);
    assert_eq!((d.edges[0].vt_from, d.edges[0].vt_to), (3_000, None));

    // Half-open boundary: [1500, 2000) touches the effective interval at both
    // ends but still overlaps it; [2000, 2001) starts exactly at its end.
    let d = during(1_500, 2_000);
    assert_eq!((d.edges[0].vt_from, d.edges[0].vt_to), (1_500, Some(2_000)));
    let d = during(2_000, 2_001);
    assert!(d.edges.is_empty());
    assert!(d.nodes.iter().all(|n| n.id != a));
}

#[test]
fn during_and_as_of_agree_on_same_vt_from_corrections() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    // Commit 1: A/B exist, C and A->B start at 1000 with old props.
    db.ingest_graph(
        &[
            ent("container", "A", 500, &[]),
            ent("container", "B", 500, &[]),
            ent("container", "C", 1_000, &[("v", "old")]),
        ],
        &[rel("A", "B", "e", 1_000, &[("v", "old")])],
    )
    .unwrap();
    // Commit 2: same-valid_from corrections; the predecessors become [t,t).
    db.ingest_graph(
        &[ent("container", "C", 1_000, &[("v", "new")])],
        &[rel("A", "B", "e", 1_000, &[("v", "new")])],
    )
    .unwrap();

    let eid = |key: &str| {
        db.graph()
            .entity_id(&EntityRef::new("container", key))
            .unwrap()
    };
    let a = eid("A");
    let b = eid("B");
    let c = eid("C");
    let rel_id = db.graph().relation_id(a, b, "e").unwrap();
    let engine = db.query();

    let d = engine.during(900, 2_000, &[], &[], 100).unwrap();
    let node_c = d.nodes.iter().find(|n| n.id == c.0).expect("C exists");
    assert_eq!(node_c.props["v"], PropValue::Str("new".into()));
    assert_eq!(
        (node_c.vt_from, node_c.vt_to),
        (1_000, None),
        "only the corrected positive-length version is returned"
    );
    let edge = d
        .edges
        .iter()
        .find(|e| e.id == rel_id.0)
        .expect("A->B exists");
    assert_eq!(edge.props["v"], PropValue::Str("new".into()));
    assert_eq!((edge.vt_from, edge.vt_to), (1_000, None));

    // AS OF resolves the corrected version at the same instant.
    let at = engine
        .as_of(TimeContext::at(1_500), &[], &[], 100, false)
        .unwrap();
    assert_eq!(
        at.nodes.iter().find(|n| n.id == c.0).unwrap().props["v"],
        PropValue::Str("new".into())
    );
    assert_eq!(
        at.edges.iter().find(|e| e.id == rel_id.0).unwrap().props["v"],
        PropValue::Str("new".into())
    );

    // History omits the zero-length stale predecessors: one positive interval
    // per element at latest belief, with the corrected props.
    let (c_versions, rel_versions) = db.graph().read(|g| {
        (
            g.entities
                .get(&c)
                .unwrap()
                .chain
                .intervals_in(900, 2_000, None),
            g.relations
                .get(&rel_id)
                .unwrap()
                .chain
                .intervals_in(900, 2_000, None),
        )
    });
    assert_eq!(c_versions.len(), 1);
    assert_eq!(c_versions[0].props["v"], PropValue::Str("new".into()));
    assert!(c_versions[0]
        .vt_to
        .is_none_or(|to| to > c_versions[0].vt_from));
    assert_eq!(rel_versions.len(), 1);
    assert_eq!(rel_versions[0].props["v"], PropValue::Str("new".into()));

    // An older belief (tx=1) still sees the pre-correction open-ended versions.
    let old = db.graph().read(|g| {
        g.entities
            .get(&c)
            .unwrap()
            .chain
            .intervals_in(900, 2_000, Some(1))
    });
    assert_eq!(old.len(), 1);
    assert_eq!(old[0].props["v"], PropValue::Str("old".into()));
    assert!(old[0].vt_to.is_none());
}

#[test]
fn adjacency_index_survives_snapshot_restart_and_wal_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let cat = Arc::new(MemCatalog::default());
    let dir = tmp.path().to_path_buf();

    // Exercises the public adjacency entry point against the node→type index
    // for Out/In/Both filters, self-loop duplication and unknown type names.
    let check_initial = |db: &Database| {
        let a = db
            .graph()
            .entity_id(&EntityRef::new("container", "a"))
            .unwrap();
        let b = db
            .graph()
            .entity_id(&EntityRef::new("container", "b"))
            .unwrap();
        let c = db
            .graph()
            .entity_id(&EntityRef::new("container", "c"))
            .unwrap();
        let calls = db.graph().rel_type_ids(&["calls".to_string()]);
        let replies = db.graph().rel_type_ids(&["replies".to_string()]);
        assert_eq!(calls.len(), 1);
        assert_eq!(replies.len(), 1);
        let ab = db.graph().relation_id(a, b, "calls").unwrap();
        let ac = db.graph().relation_id(a, c, "replies").unwrap();
        let ba = db.graph().relation_id(b, a, "calls").unwrap();
        let aa = db.graph().relation_id(a, a, "calls").unwrap();

        assert_eq!(
            db.graph().adjacency(a, Direction::Out, None),
            vec![(ab, calls[0]), (ac, replies[0]), (aa, calls[0])]
        );
        assert_eq!(
            db.graph().adjacency(a, Direction::Out, Some(&calls)),
            vec![(ab, calls[0]), (aa, calls[0])]
        );
        assert_eq!(
            db.graph().adjacency(a, Direction::In, None),
            vec![(ba, calls[0]), (aa, calls[0])]
        );
        assert_eq!(
            db.graph().adjacency(a, Direction::Both, None),
            vec![
                (ab, calls[0]),
                (ac, replies[0]),
                (ba, calls[0]),
                (aa, calls[0]),
                (aa, calls[0])
            ],
            "Both lists a self-loop once per direction"
        );
        assert_eq!(
            db.graph().adjacency(c, Direction::In, Some(&replies)),
            vec![(ac, replies[0])]
        );
        let unknown = db.graph().rel_type_ids(&["ghost".to_string()]);
        assert!(unknown.is_empty());
        assert!(db
            .graph()
            .adjacency(a, Direction::Both, Some(&unknown))
            .is_empty());
        (a, b, c)
    };

    {
        let db = Database::open(&dir, cfg(), Some(cat.clone() as Arc<dyn Catalog>)).unwrap();
        db.ingest_graph(
            &[
                ent("container", "a", 1_000, &[]),
                ent("container", "b", 1_000, &[]),
                ent("container", "c", 1_000, &[]),
            ],
            &[
                rel("a", "b", "calls", 1_000, &[]),
                rel("a", "c", "replies", 1_000, &[]),
                rel("b", "a", "calls", 1_000, &[]),
                rel("a", "a", "calls", 1_000, &[]),
            ],
        )
        .unwrap();
        let (_, _, c) = check_initial(&db);
        assert!(db.graph().adjacency(c, Direction::Out, None).is_empty());
        db.checkpoint_graph().unwrap();
    }

    // Snapshot reopen: the index is rebuilt from the restored relation records.
    let (a, b, c) = {
        let db = Database::open(&dir, cfg(), Some(cat.clone() as Arc<dyn Catalog>)).unwrap();
        let (a, b, c) = check_initial(&db);
        assert!(db.graph().adjacency(c, Direction::Out, None).is_empty());
        assert_eq!(db.graph().stats().adjacency_entries, 4);

        // A new relation type after snapshot restore must enter the rebuilt
        // index and then be recovered through WAL replay.
        db.ingest_graph(&[], &[rel("c", "b", "owns", 2_000, &[])])
            .unwrap();
        let owns = db.graph().rel_type_ids(&["owns".to_string()]);
        assert_eq!(owns.len(), 1);
        let cb = db.graph().relation_id(c, b, "owns").unwrap();
        assert_eq!(
            db.graph().adjacency(c, Direction::Out, None),
            vec![(cb, owns[0])]
        );
        assert_eq!(
            db.graph().adjacency(b, Direction::In, Some(&owns)),
            vec![(cb, owns[0])]
        );
        assert_eq!(
            db.graph().adjacency(a, Direction::Out, None).len(),
            3,
            "adding a new bucket must not disturb existing node buckets"
        );
        (a, b, c)
    };

    // No snapshot after the new relation: recovery replays it from the WAL and
    // rebuilds both adjacency maps and their secondary index exactly.
    let db = Database::open(&dir, cfg(), Some(cat as Arc<dyn Catalog>)).unwrap();
    let (a2, b2, c2) = check_initial(&db);
    assert_eq!((a, b, c), (a2, b2, c2));
    assert_eq!(db.graph().stats().adjacency_entries, 5);
    let owns = db.graph().rel_type_ids(&["owns".to_string()])[0];
    let cb = db.graph().relation_id(c, b, "owns").unwrap();
    assert_eq!(
        db.graph().adjacency(c, Direction::Out, None),
        vec![(cb, owns)]
    );
    assert_eq!(
        db.graph().adjacency(c, Direction::Out, Some(&[owns])),
        vec![(cb, owns)]
    );

    // Traversal/path filters built through `Interner::id_of` after recovery:
    // unknown names are ignored, and "all unknown" filters nothing in.
    let at = TimeContext::at(1_500);
    let engine = db.query();
    let walked = engine
        .traverse(
            &[a2.0],
            at,
            3,
            Direction::Out,
            &["calls".to_string(), "ghost".to_string()],
            None,
            100,
        )
        .unwrap();
    let reached: Vec<u64> = walked.nodes.iter().map(|node| node.id).collect();
    assert_eq!(reached, vec![a2.0, b2.0]);
    assert_eq!(walked.edges.len(), 1);

    let path = engine
        .path(
            c2.0,
            b2.0,
            TimeContext::at(2_500),
            2,
            Direction::Out,
            &["owns".to_string(), "ghost".to_string()],
            &PathWeight::Hops,
        )
        .unwrap();
    assert!(path.found);
    assert_eq!(path.edges, vec![cb.0]);

    let blocked = engine
        .path(
            a2.0,
            c2.0,
            at,
            2,
            Direction::Out,
            &["calls".to_string(), "ghost".to_string()],
            &PathWeight::Hops,
        )
        .unwrap();
    assert!(
        !blocked.found,
        "replies is excluded by the calls+ghost filter"
    );
}

#[test]
fn kind_and_rel_type_filters_ignore_unknown_names() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _cat) = open(tmp.path());
    db.ingest_graph(
        &[
            ent("container", "a", 1_000, &[]),
            ent("container", "b", 1_000, &[]),
            ent("container", "c", 1_000, &[]),
            ent("service", "s", 1_000, &[]),
        ],
        &[
            rel("a", "b", "calls", 1_000, &[]),
            rel("b", "c", "replies", 1_000, &[]),
            rel("a", "c", "owns", 1_000, &[]),
        ],
    )
    .unwrap();
    let a = db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .unwrap();
    let c = db
        .graph()
        .entity_id(&EntityRef::new("container", "c"))
        .unwrap();
    let ab = db
        .graph()
        .relation_id(
            a,
            db.graph()
                .entity_id(&EntityRef::new("container", "b"))
                .unwrap(),
            "calls",
        )
        .unwrap();
    let ac = db.graph().relation_id(a, c, "owns").unwrap();

    let engine = db.query();
    let at = TimeContext::at(1_500);

    // Requested names are resolved with id_of; unknown ones are ignored the
    // same way the former interner scan ignored them.
    let filtered = engine
        .as_of(
            at,
            &["container".to_string(), "ghost".to_string()],
            &["calls".to_string(), "ghost".to_string()],
            100,
            false,
        )
        .unwrap();
    assert_eq!(filtered.nodes.len(), 3);
    assert_eq!(filtered.edges.len(), 1);
    assert_eq!(filtered.edges[0].id, ab.0);

    // An all-unknown kind filter is an empty set (matches no node), not "no
    // filter"; edges are unaffected by the kind filter, as before.
    let no_kinds = engine
        .as_of(at, &["ghost".to_string()], &[], 100, false)
        .unwrap();
    assert!(no_kinds.nodes.is_empty());
    assert_eq!(no_kinds.edges.len(), 3);
    // An all-unknown relation-type filter matches no edge.
    let no_types = engine
        .as_of(at, &[], &["ghost".to_string()], 100, false)
        .unwrap();
    assert_eq!(no_types.nodes.len(), 4);
    assert!(no_types.edges.is_empty());

    let walked = engine
        .traverse(
            &[a.0],
            at,
            2,
            Direction::Out,
            &["calls".to_string(), "ghost".to_string()],
            None,
            100,
        )
        .unwrap();
    let reached: Vec<u64> = walked.nodes.iter().map(|node| node.id).collect();
    assert_eq!(reached.len(), 2);
    assert!(reached.contains(&a.0));
    let none = engine
        .traverse(
            &[a.0],
            at,
            2,
            Direction::Out,
            &["ghost".to_string()],
            None,
            100,
        )
        .unwrap();
    assert_eq!(none.nodes.len(), 1, "only the start node survives");
    assert!(none.edges.is_empty());

    let blocked = engine
        .path(
            a.0,
            c.0,
            at,
            2,
            Direction::Out,
            &["calls".to_string(), "ghost".to_string()],
            &PathWeight::Hops,
        )
        .unwrap();
    assert!(!blocked.found);
    let allowed = engine
        .path(
            a.0,
            c.0,
            at,
            2,
            Direction::Out,
            &["owns".to_string(), "ghost".to_string()],
            &PathWeight::Hops,
        )
        .unwrap();
    assert!(allowed.found);
    assert_eq!(allowed.edges, vec![ac.0]);
    let unknown_only = engine
        .path(
            a.0,
            c.0,
            at,
            2,
            Direction::Out,
            &["ghost".to_string()],
            &PathWeight::Hops,
        )
        .unwrap();
    assert!(!unknown_only.found);

    // `metric_snapshot` is public and returns the same overlay that
    // `as_of(..., with_metrics = true)` embeds for the edge.
    let samples = vec![
        MetricSample {
            owner: Owner::Relation(ab),
            metric: "rps".into(),
            ts: 1_000,
            value: 10.0,
        },
        MetricSample {
            owner: Owner::Relation(ab),
            metric: "rps".into(),
            ts: 1_030,
            value: 20.0,
        },
    ];
    db.ingest_metrics(&samples).unwrap();
    let snap = engine.metric_snapshot(ab.0, 1_000, 1_100);
    assert_eq!(snap.len(), 3);
    assert!((snap["rps.avg"] - 15.0).abs() < 1e-9);
    assert!((snap["rps.max"] - 20.0).abs() < 1e-9);
    assert!(snap.contains_key("rps.p99"));
    assert!(engine.metric_snapshot(ac.0, 1_000, 1_100).is_empty());

    let overlay = engine
        .as_of(
            TimeContext {
                at: Some(1_500),
                window: Some((1_000, 1_100)),
                tx: None,
            },
            &[],
            &[],
            100,
            true,
        )
        .unwrap();
    let edge = overlay.edges.iter().find(|e| e.id == ab.0).unwrap();
    assert_eq!(edge.metrics.as_ref(), Some(&snap));
}
