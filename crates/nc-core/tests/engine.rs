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
