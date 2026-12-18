//! A self-contained demo topology, used by \`netchronicle demo\` and by the
//! integration tests.

use anyhow::Context;
use nc_core::graph::store::{Direction, EntityEvent, RelationEvent};
use nc_core::metrics::store::{AggKind, MetricSample, Owner};
use nc_core::model::{EntityRef, PropValue, Props};
use nc_core::query::{CmpOp, MetricPredicate, PathWeight, TimeContext};

use crate::config::ServerConfig;
use crate::state::AppState;

/// Base valid time of the generated trace.
pub const BASE: i64 = 1_700_000_000_000_000;
/// One observation window (the 30 second cadence from the design).
pub const STEP: i64 = 30_000_000;

/// Seeds a Kubernetes-like topology: five containers, five call edges, a
/// container death and restart, and three metrics per edge sampled every 30s.
///
/// Returns the state so callers can query it.
pub fn seed(cfg: ServerConfig, windows: usize) -> anyhow::Result<std::sync::Arc<AppState>> {
    let state = AppState::open(cfg).context("opening data directory")?;
    let db = state.db.clone();
    let base = BASE;
    let step = STEP;

    let containers = ["api-1", "api-2", "db-1", "cache-1", "worker-1"];
    let events: Vec<EntityEvent> = containers
        .iter()
        .map(|c| {
            let mut p = Props::new();
            p.insert(
                "pod".into(),
                PropValue::Str((*c).split('-').next().unwrap_or(c).to_string()),
            );
            p.insert("namespace".into(), PropValue::Str("prod".into()));
            EntityEvent {
                entity: EntityRef::new("container", *c),
                vt_from: base,
                vt_to: None,
                props: Some(p),
                ingest_ts: base,
            }
        })
        .collect();
    db.ingest_graph(&events, &[])?;

    let link = |src: &str, dst: &str, ty: &str, vt: i64| RelationEvent {
        src: EntityRef::new("container", src),
        dst: EntityRef::new("container", dst),
        rel_type: ty.to_string(),
        vt_from: vt,
        vt_to: None,
        props: Some(Props::new()),
        ingest_ts: vt,
        auto_create_entities: true,
    };
    let relations = vec![
        link("api-1", "db-1", "calls", base),
        link("api-2", "db-1", "calls", base),
        link("api-1", "cache-1", "calls", base),
        link("api-2", "cache-1", "calls", base),
        link("worker-1", "db-1", "calls", base),
    ];
    db.ingest_graph(&[], &relations)?;

    // api-1 dies at window 10: the commit closes its incident edges.
    db.ingest_graph(
        &[EntityEvent {
            entity: EntityRef::new("container", "api-1"),
            vt_from: base + 10 * step,
            vt_to: None,
            props: None,
            ingest_ts: base + 10 * step,
        }],
        &[],
    )?;

    // It comes back four windows later under the same business key. Its old
    // edges stay closed: a restarted container does not inherit traffic.
    db.ingest_graph(
        &[EntityEvent {
            entity: EntityRef::new("container", "api-1"),
            vt_from: base + 14 * step,
            vt_to: None,
            props: Some({
                let mut p = Props::new();
                p.insert("pod".into(), PropValue::Str("api".into()));
                p.insert("restarted".into(), PropValue::Bool(true));
                p
            }),
            ingest_ts: base + 14 * step,
        }],
        &[],
    )?;

    // Property churn: api-2 reports a restart counter every window. This is the
    // dominant write shape in the real product, and it is what exercises the
    // anchor/delta encoding.
    for w in 1..windows {
        let mut p = Props::new();
        p.insert("pod".into(), PropValue::Str("api".into()));
        p.insert("namespace".into(), PropValue::Str("prod".into()));
        p.insert("restarts".into(), PropValue::Int((w % 5) as i64));
        db.ingest_graph(
            &[EntityEvent {
                entity: EntityRef::new("container", "api-2"),
                vt_from: base + w as i64 * step,
                vt_to: None,
                props: Some(p),
                ingest_ts: base + w as i64 * step,
            }],
            &[],
        )?;
    }

    let mut samples = Vec::new();
    let mut rel_ids = Vec::new();
    {
        let graph = db.graph();
        for r in &relations {
            let src = graph.entity_id(&r.src).unwrap();
            let dst = graph.entity_id(&r.dst).unwrap();
            rel_ids.push(graph.relation_id(src, dst, &r.rel_type).unwrap());
        }
    }
    for w in 0..windows {
        let ts = base + w as i64 * step;
        for (i, rid) in rel_ids.iter().enumerate() {
            samples.push(MetricSample {
                owner: Owner::Relation(*rid),
                metric: "rps".into(),
                ts,
                value: 100.0 + (w as f64) * 12.5 + (i as f64) * 40.0,
            });
            samples.push(MetricSample {
                owner: Owner::Relation(*rid),
                metric: "latency_p99".into(),
                ts,
                value: 5.0 + (i as f64) * 2.0,
            });
            samples.push(MetricSample {
                owner: Owner::Relation(*rid),
                metric: "error_count".into(),
                ts,
                value: if w > 12 && i == 0 { 7.0 } else { 0.0 },
            });
        }
    }
    db.ingest_metrics(&samples)?;
    db.flush_metrics()?;
    db.checkpoint_graph()?;
    Ok(state)
}

/// Runs the demo workflow and prints a readable transcript.
pub fn run(cfg: ServerConfig, windows: usize) -> anyhow::Result<()> {
    let state = seed(cfg, windows)?;
    let db = state.db.clone();
    let engine = db.query();
    let base = BASE;
    let step = STEP;

    let g = engine.as_of(TimeContext::at(base + 5 * step), &[], &[], 100, false)?;
    println!(
        "AS OF +5min : {} nodes, {} edges",
        g.nodes.len(),
        g.edges.len()
    );

    let g = engine.as_of(TimeContext::at(base + 12 * step), &[], &[], 100, false)?;
    println!(
        "AS OF +12min: {} nodes, {} edges (api-1 gone, its edges closed)",
        g.nodes.len(),
        g.edges.len()
    );

    let g = engine.as_of(TimeContext::at(base + 16 * step), &[], &[], 100, false)?;
    println!(
        "AS OF +16min: {} nodes, {} edges (api-1 back, old edges stay dead)",
        g.nodes.len(),
        g.edges.len()
    );

    let d = engine.diff(base + 5 * step, base + 16 * step, &[], &[])?;
    println!(
        "DIFF +5 -> +16min: nodes +{}/-{}/~{}  edges +{}/-{}/~{}",
        d.nodes_added,
        d.nodes_removed,
        d.nodes_changed,
        d.edges_added,
        d.edges_removed,
        d.edges_changed
    );

    let api1 = db
        .graph()
        .entity_id(&EntityRef::new("container", "api-1"))
        .unwrap();
    let db1 = db
        .graph()
        .entity_id(&EntityRef::new("container", "db-1"))
        .unwrap();
    let p = engine.path(
        api1.0,
        db1.0,
        TimeContext::at(base + 5 * step),
        4,
        Direction::Out,
        &[],
        &PathWeight::Hops,
    )?;
    println!(
        "PATH api-1 -> db-1 at +5min: found={} hops={} nodes={:?}",
        p.found, p.hops, p.nodes
    );

    let pred = MetricPredicate {
        metric: "rps".into(),
        agg: AggKind::Avg,
        op: CmpOp::Gte,
        value: 180.0,
    };
    let t = engine.traverse(
        &[api1.0],
        TimeContext {
            at: Some(base + 8 * step),
            window: Some((base, base + 10 * step)),
            tx: None,
        },
        2,
        Direction::Out,
        &[],
        Some(&pred),
        100,
    )?;
    println!(
        "TRAVERSE api-1 at +8min where avg(rps) >= 180: {} nodes",
        t.nodes.len()
    );

    let all = engine.traverse(
        &[api1.0],
        TimeContext::at(base + 8 * step),
        2,
        Direction::Out,
        &[],
        None,
        100,
    )?;
    println!(
        "TRAVERSE api-1 at +8min without a metric filter: {} nodes",
        all.nodes.len()
    );

    let stats = db.stats();
    println!(
        "storage: {} versions ({} anchors = {:.0}% full snapshots, {} delta versions, {} absent markers), {} series, {} segments, {} points ingested",
        stats.versions,
        stats.anchors,
        100.0 * stats.anchors as f64 / stats.versions.max(1) as f64,
        stats.delta_versions,
        stats.absent_markers,
        stats.series,
        stats.segments,
        stats.total_points
    );
    Ok(())
}
