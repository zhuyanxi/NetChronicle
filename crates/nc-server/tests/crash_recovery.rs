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
use nc_server::workers;
use serde_json::json;
use support::{http_get, http_post_json, serialize_server_processes, AppHarness, ServerProcess};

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
    let _serial = serialize_server_processes();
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
    let _serial = serialize_server_processes();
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

    server.kill_hard();
    let mut server = ServerProcess::start(&data_dir, true).expect("restart after metric ACK");
    let (status, recovered) = http_get(
        server.addr(),
        &format!("/v1/relations/{rel_id}/metrics?name=rps&from=0&to=9999"),
    )
    .unwrap();
    assert_eq!(status, 200, "{recovered}");
    assert_eq!(recovered["summary"]["count"], 1);
    assert_eq!(recovered["summary"]["avg"], 42.0);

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
    let _serial = serialize_server_processes();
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

#[tokio::test]
async fn no_workers_manual_flush_is_synchronous_and_records_failures() {
    let _session = session();
    let h = AppHarness::new();
    h.state()
        .db
        .ingest_metrics(&[MetricSample {
            owner: Owner::Relation(RelationId(1)),
            metric: "rps".into(),
            ts: 1_000,
            value: 42.0,
        }])
        .unwrap();

    failpoints::fail(names::SEGMENT_WRITE_BEFORE);
    let (status, body) = h.post_json("/v1/jobs/metrics.flush/run", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["queued"], false, "{body}");
    assert_eq!(body["status"], "failed", "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap_or_default()
        .contains("injected"));
    let run_id = body["run_id"].as_i64().expect("run id");
    let (status, detail) = h.get("/v1/jobs/metrics.flush").await;
    assert_eq!(status, 200);
    let run = detail["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"].as_i64() == Some(run_id))
        .expect("failed synchronous run in history");
    assert_eq!(run["status"], "failed");
    assert!(run["error"]
        .as_str()
        .unwrap_or_default()
        .contains("injected"));
    assert_eq!(h.state().db.stats().segments, 0);
    assert_eq!(h.state().db.metrics().buffered_points(), 1);

    // The acknowledged point survived the failed run and a synchronous retry
    // seals it.
    let (status, body) = h.post_json("/v1/jobs/metrics.flush/run", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["queued"], false);
    assert_eq!(body["status"], "succeeded", "{body}");
    assert!(body["detail"]
        .as_str()
        .unwrap_or_default()
        .contains("sealed segment"));
    assert_eq!(h.state().db.stats().segments, 1);
    assert_eq!(h.state().db.metrics().buffered_points(), 0);
}

#[test]
fn directory_lock_rejects_second_server_and_reclaims_after_sigkill() {
    let _serial = serialize_server_processes();
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mut first = ServerProcess::start(&data_dir, true).expect("first server");
    assert!(data_dir.join("data.lock").is_file());
    assert!(data_dir.join("engine").join("data.lock").is_file());

    let err = match ServerProcess::start(&data_dir, true) {
        Ok(_) => panic!("second server must not open the same data directory"),
        Err(err) => err,
    };
    assert!(err.contains("locked by process"), "{err}");
    assert!(err.contains("single-writer"), "{err}");
    let (status, _) = http_get(first.addr(), "/v1/health").unwrap();
    assert_eq!(status, 200, "first server must remain healthy");

    first.kill_hard();
    assert!(
        data_dir.join("data.lock").is_file(),
        "SIGKILL leaves a stale lock file for the next process to reclaim"
    );
    let mut second = match ServerProcess::start(&data_dir, true) {
        Ok(server) => server,
        Err(err) => panic!("restart after SIGKILL must reclaim the stale lock: {err}"),
    };
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data_dir.join("data.lock")).unwrap()).unwrap();
    assert_eq!(
        record["pid"].as_u64(),
        Some(second.pid() as u64),
        "the lock file must record the new owner's PID: {record}"
    );
    let status = second
        .terminate_gracefully(Duration::from_secs(10))
        .expect("graceful shutdown");
    assert!(status.success());
    assert!(!data_dir.join("data.lock").exists());
    assert!(!data_dir.join("engine").join("data.lock").exists());
}

#[test]
fn server_no_workers_manual_run_reports_terminal_result() {
    let _serial = serialize_server_processes();
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mut server = ServerProcess::start(&data_dir, true).expect("server without workers");
    let (status, body) =
        http_post_json(server.addr(), "/v1/jobs/metrics.flush/run", &json!({})).unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["queued"], false, "{body}");
    assert_eq!(body["status"], "succeeded", "{body}");
    assert_eq!(body["detail"], "nothing buffered", "{body}");
    let run_id = body["run_id"].as_i64().expect("run id");
    let (status, detail) = http_get(server.addr(), "/v1/jobs/metrics.flush").unwrap();
    assert_eq!(status, 200);
    let run = detail["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"].as_i64() == Some(run_id))
        .expect("run history");
    assert_eq!(run["status"], "succeeded");
    assert_eq!(run["job"], "metrics.flush");
    assert!(run["worker"]
        .as_str()
        .unwrap_or_default()
        .contains("inline"));
    server.kill_hard();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_heartbeat_prevents_reentrant_long_job() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        data_dir: tmp.path().join("data"),
        workers: true,
        lease_ms: 100,
        worker_concurrency: 1,
        ..ServerConfig::default()
    };
    let state = AppState::open(cfg).unwrap();
    state
        .db
        .ingest_metrics(&[MetricSample {
            owner: Owner::Relation(RelationId(1)),
            metric: "rps".into(),
            ts: 1_000,
            value: 42.0,
        }])
        .unwrap();

    let pause = failpoints::pause(names::METRICS_FLUSH_BEFORE_WRITE);
    let run_id = state.scheduler.enqueue("metrics.flush", "manual").unwrap();
    let mut worker = workers::spawn(state.clone());
    if !pause.wait_reached(Duration::from_secs(5)) {
        pause.release();
        state.request_shutdown();
        let _ = worker.await;
        panic!("worker did not claim the paused job");
    }

    // The lease is 100 ms; wait past it and past a worker tick (1 s). With a
    // working heartbeat the run stays running at attempt 1 and is not
    // re-claimed by the same or another worker.
    tokio::time::sleep(Duration::from_millis(1_300)).await;
    let runs = state.scheduler.recent_runs(20).unwrap();
    let matching: Vec<_> = runs
        .iter()
        .filter(|run| run.job_name == "metrics.flush")
        .collect();
    assert_eq!(matching.len(), 1, "long job was re-claimed: {runs:?}");
    assert_eq!(matching[0].id, run_id);
    assert_eq!(matching[0].attempt, 1);
    assert_eq!(matching[0].status, "running");

    pause.release();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let run = state
            .scheduler
            .recent_runs(20)
            .unwrap()
            .into_iter()
            .find(|run| run.id == run_id)
            .unwrap();
        if run.status == "succeeded" {
            break;
        }
        assert_ne!(run.status, "failed", "flushed job failed: {run:?}");
        assert!(
            tokio::time::Instant::now() < deadline,
            "job did not finish: {run:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    state.request_shutdown();
    tokio::time::timeout(Duration::from_secs(5), &mut worker)
        .await
        .expect("worker did not stop")
        .expect("worker join");
    assert_eq!(state.db.stats().segments, 1);
    assert_eq!(state.db.stats().buffered_points, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_drains_inflight_job_and_stops_claiming() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        data_dir: tmp.path().join("data"),
        workers: true,
        lease_ms: 1_000,
        worker_concurrency: 1,
        ..ServerConfig::default()
    };
    let state = AppState::open(cfg).unwrap();
    state
        .db
        .ingest_metrics(&[MetricSample {
            owner: Owner::Relation(RelationId(1)),
            metric: "rps".into(),
            ts: 1_000,
            value: 42.0,
        }])
        .unwrap();

    let pause = failpoints::pause(names::METRICS_FLUSH_BEFORE_WRITE);
    let first_run = state.scheduler.enqueue("metrics.flush", "manual").unwrap();
    let second_run = state.scheduler.enqueue("metrics.flush", "manual").unwrap();
    let mut worker = workers::spawn(state.clone());
    if !pause.wait_reached(Duration::from_secs(5)) {
        pause.release();
        state.request_shutdown();
        let _ = worker.await;
        panic!("worker did not claim the paused job");
    }

    state.request_shutdown();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut worker)
            .await
            .is_err(),
        "worker exited before its in-flight job drained"
    );
    let runs = state.scheduler.recent_runs(20).unwrap();
    let first = runs.iter().find(|run| run.id == first_run).unwrap();
    assert_eq!(first.status, "running");
    let second = runs.iter().find(|run| run.id == second_run).unwrap();
    assert_eq!(
        second.status, "pending",
        "shutdown must stop claiming queued runs"
    );

    pause.release();
    tokio::time::timeout(Duration::from_secs(5), &mut worker)
        .await
        .expect("worker did not drain")
        .expect("worker join");
    let runs = state.scheduler.recent_runs(20).unwrap();
    assert_eq!(
        runs.iter().find(|run| run.id == first_run).unwrap().status,
        "succeeded"
    );
    assert_eq!(
        runs.iter().find(|run| run.id == second_run).unwrap().status,
        "pending",
        "a drained worker must not claim another run during shutdown"
    );
    assert_eq!(state.db.stats().segments, 1);
    assert_eq!(state.db.stats().buffered_points, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_expires_orphaned_runs_and_fences_stale_worker() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        data_dir: tmp.path().join("data"),
        workers: true,
        lease_ms: 1_000,
        worker_concurrency: 1,
        ..ServerConfig::default()
    };
    let run_id = {
        let state = AppState::open(cfg.clone()).unwrap();
        state
            .db
            .ingest_graph(
                &[EntityEvent {
                    entity: EntityRef::new("container", "orphan-run"),
                    vt_from: 1_000,
                    vt_to: None,
                    props: Some(Props::new()),
                    ingest_ts: 1_000,
                }],
                &[],
            )
            .unwrap();
        state
            .scheduler
            .acquire_lease("scheduler", "dead-process", 60_000)
            .unwrap();
        let run_id = state
            .scheduler
            .enqueue("graph.checkpoint", "manual")
            .unwrap();
        let claimed = state
            .scheduler
            .claim("dead-worker", 60_000)
            .unwrap()
            .expect("claim by dead worker");
        assert_eq!(claimed.attempt, 1);
        assert_eq!(claimed.id, run_id);
        run_id
    };

    let state = AppState::open(cfg).expect("reopen after crash");
    assert!(
        state.scheduler.lease("scheduler").unwrap().is_none(),
        "startup must clear the dead predecessor's scheduler lease"
    );
    let mut worker = workers::spawn(state.clone());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let run = loop {
        let run = state
            .scheduler
            .recent_runs(20)
            .unwrap()
            .into_iter()
            .find(|run| run.id == run_id)
            .unwrap();
        if run.status == "succeeded" {
            break run;
        }
        assert_ne!(run.status, "failed", "orphan retry failed: {run:?}");
        assert!(
            tokio::time::Instant::now() < deadline,
            "orphaned run was not reclaimed promptly: {run:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(run.attempt, 2, "reclaim must increment the attempt token");
    assert_eq!(run.worker.as_deref(), Some(state.worker_id.as_str()));

    // A stale completion/failure from the crashed attempt is fenced out.
    assert!(!state
        .scheduler
        .complete_owned(run_id, "dead-worker", 1, Some("stale"))
        .unwrap());
    assert!(!state
        .scheduler
        .fail_owned(run_id, "dead-worker", 1, "stale")
        .unwrap());
    assert_eq!(
        state
            .scheduler
            .recent_runs(20)
            .unwrap()
            .into_iter()
            .find(|run| run.id == run_id)
            .unwrap()
            .status,
        "succeeded"
    );
    state.request_shutdown();
    tokio::time::timeout(Duration::from_secs(5), &mut worker)
        .await
        .expect("worker did not stop")
        .expect("worker join");
    assert!(
        state.db.dir().join("graph").join("snapshot.ncs").is_file(),
        "reclaimed checkpoint run must have written a snapshot"
    );
}
