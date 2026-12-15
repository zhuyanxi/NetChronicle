//! End-to-end crash/shutdown recovery and catalog failure reproductions.
//!
//! ```text
//! cargo test -p nc-server --features test-failpoints --test crash_recovery -- --ignored
//! ```

mod support;

use std::time::Duration;

use nc_core::failpoints::{self, names, session};
use nc_core::graph::store::{EntityEvent, RelationEvent};
use nc_core::metrics::store::{MetricSample, Owner};
use nc_core::model::{EntityRef, PropValue, Props};
use nc_core::RelationId;
use nc_server::config::ServerConfig;
use nc_server::state::AppState;
use serde_json::json;
use support::{http_get, http_post_json, ServerProcess};

fn seed_metric(state: &AppState) -> u64 {
    let mut props = Props::new();
    props.insert("pod".into(), PropValue::Str("api".into()));
    let entity = |key: &str| EntityEvent {
        entity: EntityRef::new("container", key),
        vt_from: 1_000,
        vt_to: None,
        props: Some(props.clone()),
        ingest_ts: 1_000,
    };
    let relation = RelationEvent {
        src: EntityRef::new("container", "a"),
        dst: EntityRef::new("container", "b"),
        rel_type: "calls".into(),
        vt_from: 1_000,
        vt_to: None,
        props: Some(Props::new()),
        ingest_ts: 1_000,
        auto_create_entities: true,
    };
    state
        .db
        .ingest_graph(&[entity("a"), entity("b")], &[relation])
        .expect("seed graph");

    let a = state
        .db
        .graph()
        .entity_id(&EntityRef::new("container", "a"))
        .expect("entity a");
    let b = state
        .db
        .graph()
        .entity_id(&EntityRef::new("container", "b"))
        .expect("entity b");
    let rel_id = state
        .db
        .graph()
        .relation_id(a, b, "calls")
        .expect("relation")
        .0;
    state
        .db
        .ingest_metrics(&[MetricSample {
            owner: Owner::Relation(RelationId(rel_id)),
            metric: "rps".into(),
            ts: 1_000,
            value: 42.0,
        }])
        .expect("seed metric");
    rel_id
}

#[test]
fn server_restart_then_write_recovers_without_corrupting_wal() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");

    let mut server = ServerProcess::start(&data_dir, true).expect("start server #1");
    let (status, body) = http_post_json(
        server.addr(),
        "/v1/entities",
        &json!({ "entities": [
            { "kind": "container", "key": "first", "valid_from": 100, "props": {} }
        ] }),
    )
    .unwrap();
    assert_eq!(status, 200, "first write failed: {body}");
    server.kill_hard();

    let mut server = ServerProcess::start(&data_dir, true).expect("server #2 should replay WAL");
    let (status, body) = http_post_json(
        server.addr(),
        "/v1/entities",
        &json!({ "entities": [
            { "kind": "container", "key": "second", "valid_from": 200, "props": {} }
        ] }),
    )
    .unwrap();
    assert_eq!(status, 200, "second write failed: {body}");
    server.kill_hard();

    let mut server = match ServerProcess::start(&data_dir, true) {
        Ok(server) => server,
        Err(err) => panic!("server must recover after restart + write: {err}"),
    };
    let (status, stats) = http_get(server.addr(), "/v1/stats").unwrap();
    assert_eq!(status, 200);
    assert_eq!(stats["graph"]["entities"], 2);
    let (status, graph) = http_get(server.addr(), "/v1/graph/as-of?t=300").unwrap();
    assert_eq!(status, 200);
    assert_eq!(graph["node_count"], 2);
    server.kill_hard();
}

#[test]
fn server_graceful_shutdown_flushes_metrics_and_recovers() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mut server = ServerProcess::start(&data_dir, true).expect("start server");
    let addr = server.addr();

    let (status, body) = http_post_json(
        addr,
        "/v1/entities",
        &json!({ "entities": [
            { "kind": "container", "key": "a", "valid_from": 1000, "props": {} },
            { "kind": "container", "key": "b", "valid_from": 1000, "props": {} }
        ] }),
    )
    .unwrap();
    assert_eq!(status, 200, "entities failed: {body}");
    let (status, body) = http_post_json(
        addr,
        "/v1/relations",
        &json!({ "relations": [{
            "src": { "kind": "container", "key": "a" },
            "dst": { "kind": "container", "key": "b" },
            "type": "calls",
            "valid_from": 1000,
            "props": {}
        }] }),
    )
    .unwrap();
    assert_eq!(status, 200, "relations failed: {body}");
    let rel_id = body["relation_ids"][0]
        .as_u64()
        .expect("relation id in response");
    let (status, body) = http_post_json(
        addr,
        "/v1/metrics",
        &json!({ "samples": [{
            "src": { "kind": "container", "key": "a" },
            "dst": { "kind": "container", "key": "b" },
            "type": "calls",
            "ts": 1000,
            "metrics": { "rps": 42.0 }
        }] }),
    )
    .unwrap();
    assert_eq!(status, 200, "metrics failed: {body}");
    assert_eq!(body["accepted"], 1);

    let status = server
        .terminate_gracefully(Duration::from_secs(10))
        .expect("graceful shutdown");
    assert!(status.success(), "graceful shutdown exited with {status}");

    let mut server =
        ServerProcess::start(&data_dir, true).expect("restart after graceful shutdown");
    let (status, stats) = http_get(server.addr(), "/v1/stats").unwrap();
    assert_eq!(status, 200);
    assert_eq!(stats["graph"]["commit_seq"], 2);
    assert_eq!(
        stats["graph"]["wal_bytes"], 8,
        "graceful shutdown checkpoint must truncate the WAL: {stats}"
    );
    let (status, graph) = http_get(server.addr(), "/v1/graph/as-of?t=1500").unwrap();
    assert_eq!(status, 200);
    assert_eq!(graph["node_count"], 2);
    assert_eq!(graph["edge_count"], 1);
    assert!(
        data_dir
            .join("engine")
            .join("graph")
            .join("snapshot.ncs")
            .is_file(),
        "graceful shutdown must write a graph snapshot"
    );
    assert!(
        stats["metrics"]["segments"].as_u64().unwrap_or(0) >= 1,
        "graceful shutdown must flush buffered metrics: {stats}"
    );
    assert!(
        stats["metrics"]["series"].as_u64().unwrap_or(0) >= 1,
        "graceful shutdown must persist series catalog: {stats}"
    );
    let (status, metrics) = http_get(
        server.addr(),
        &format!("/v1/relations/{rel_id}/metrics?name=rps&from=0&to=9999"),
    )
    .unwrap();
    assert_eq!(status, 200, "metrics query failed: {metrics}");
    assert_eq!(metrics["summary"]["count"], 1);
    assert_eq!(metrics["summary"]["avg"], 42.0);
    server.kill_hard();
}

#[test]
fn checkpoint_job_reports_actual_snapshot_commit_seq() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mut server =
        ServerProcess::start(&data_dir, false).expect("start server with background workers");
    let addr = server.addr();

    for (key, vt) in [("a", 100), ("b", 200)] {
        let (status, body) = http_post_json(
            addr,
            "/v1/entities",
            &json!({ "entities": [
                { "kind": "container", "key": key, "valid_from": vt, "props": {} }
            ] }),
        )
        .unwrap();
        assert_eq!(status, 200, "write {key} failed: {body}");
    }
    let (status, stats) = http_get(addr, "/v1/stats").unwrap();
    assert_eq!(status, 200);
    assert_eq!(stats["graph"]["commit_seq"], 2);

    let (status, body) = http_post_json(addr, "/v1/jobs/graph.checkpoint/run", &json!({})).unwrap();
    assert_eq!(status, 200, "queueing checkpoint failed: {body}");
    let run_id = body["run_id"].as_i64().expect("run_id in response");

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let detail = loop {
        let (status, job) = http_get(addr, "/v1/jobs/graph.checkpoint").unwrap();
        assert_eq!(status, 200);
        if let Some(run) = job["runs"]
            .as_array()
            .and_then(|runs| runs.iter().find(|run| run["id"].as_i64() == Some(run_id)))
        {
            match run["status"].as_str() {
                Some("succeeded") => {
                    break run["detail"].as_str().unwrap_or_default().to_string();
                }
                Some("failed") => panic!("checkpoint job failed: {run}"),
                _ => {}
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "checkpoint job did not finish in time: {job}"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        detail.contains("commit_seq 2"),
        "job detail must report the snapshot commit_seq, got {detail:?}"
    );
    assert!(data_dir
        .join("engine")
        .join("graph")
        .join("snapshot.ncs")
        .is_file());
    server.kill_hard();
}

#[test]
#[ignore = "blocked by NC-007: a segment whose catalog row failed is never re-registered"]
fn catalog_segment_failure_is_recoverable() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let cfg = ServerConfig {
        data_dir,
        workers: false,
        ..ServerConfig::default()
    };

    let rel_id = {
        let state = AppState::open(cfg.clone()).expect("open state");
        let rel_id = seed_metric(&state);
        failpoints::fail(names::META_SAVE_SEGMENT_BEFORE);
        assert!(
            state.db.flush_metrics().is_err(),
            "injected catalog failure must surface"
        );
        // A retry or startup reconciliation must be able to finish the flush.
        let _ = state.db.flush_metrics();
        rel_id
    };

    let state = AppState::open(cfg).expect("reopen after catalog failure");
    let stats = state.db.stats();
    assert!(
        stats.segments >= 1,
        "segment must survive a failed catalog write: {stats:?}"
    );
    assert!(
        stats.series >= 1,
        "series must survive a failed catalog write: {stats:?}"
    );
    let owner = Owner::Relation(RelationId(rel_id));
    let sid = state
        .db
        .metrics()
        .find_series(owner, "rps")
        .expect("series must be restored");
    let aggregate = state
        .db
        .metrics()
        .aggregate(sid, 0, 5_000)
        .expect("aggregate")
        .expect("point must be retained");
    assert_eq!(aggregate.count, 1);
}

#[test]
#[ignore = "blocked by NC-007: segment and series rows are written in separate transactions"]
fn catalog_series_failure_is_recoverable() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let cfg = ServerConfig {
        data_dir,
        workers: false,
        ..ServerConfig::default()
    };

    let rel_id = {
        let state = AppState::open(cfg.clone()).expect("open state");
        let rel_id = seed_metric(&state);
        failpoints::fail(names::META_SAVE_SERIES_BEFORE);
        assert!(
            state.db.flush_metrics().is_err(),
            "injected catalog failure must surface"
        );
        // A retry or startup reconciliation must be able to repair the catalog.
        let _ = state.db.flush_metrics();
        rel_id
    };

    let state = AppState::open(cfg).expect("reopen after catalog failure");
    let stats = state.db.stats();
    assert!(
        stats.segments >= 1 && stats.series >= 1,
        "segment and series catalog must stay consistent: {stats:?}"
    );
    let owner = Owner::Relation(RelationId(rel_id));
    let sid = state
        .db
        .metrics()
        .find_series(owner, "rps")
        .expect("series must be restored");
    let aggregate = state
        .db
        .metrics()
        .aggregate(sid, 0, 5_000)
        .expect("aggregate")
        .expect("point must be retained");
    assert_eq!(aggregate.count, 1);
}
