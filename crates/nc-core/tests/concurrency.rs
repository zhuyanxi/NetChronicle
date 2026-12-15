//! Concurrency and visibility reproductions for checkpoint, metric flush and GC.
//!
//! Run the currently failing reproductions with:
//!
//! ```text
//! cargo test -p nc-core --features test-failpoints --test concurrency -- --ignored
//! ```

mod support;

use std::sync::mpsc;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use nc_core::db::{Catalog, CheckpointReport, Database};
use nc_core::failpoints::{self, names, session, PauseHandle};
use nc_core::graph::store::CommitResult;
use nc_core::metrics::store::Owner;
use nc_core::model::RelationId;
use nc_core::query::TimeContext;
use nc_core::{NcError, NcResult};
use support::{entity, open_db, sample, try_open_db, MemCatalog};

fn point_count(db: &Database, rel_id: u64) -> NcResult<usize> {
    let owner = Owner::Relation(RelationId(rel_id));
    let Some(series) = db.metrics().find_series(owner, "rps") else {
        return Ok(0);
    };
    db.metrics()
        .range(series, 0, 10_000)
        .map(|points| points.len())
}

/// Starts a checkpoint, pauses it at `hook`, then runs a concurrent commit.
///
/// The writer is allowed a bounded window to complete while the checkpoint is
/// paused. If a future fix makes the commit block on the checkpoint lock, the
/// pause is released and the writer is joined, so the test works for both the
/// current racy implementation and a lock-based fix.
fn commit_while_checkpoint_paused(
    db: &Arc<Database>,
    hook: &'static str,
    key: &str,
) -> (NcResult<Option<u64>>, NcResult<CommitResult>) {
    let pause: PauseHandle = failpoints::pause(hook);
    let db_ckpt = Arc::clone(db);
    let ckpt = thread::spawn(move || db_ckpt.checkpoint_graph());
    if !pause.wait_reached(Duration::from_secs(5)) {
        pause.release();
        let _ = ckpt.join();
        panic!("checkpoint did not reach failpoint {hook}");
    }

    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let db_writer = Arc::clone(db);
    let key = key.to_string();
    let writer = thread::spawn(move || {
        let _ = started_tx.send(());
        let result = db_writer.ingest_graph(&[entity("c", &key, 200, &[])], &[]);
        let _ = done_tx.send(result);
    });
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("writer thread did not start");
    let early = done_rx.recv_timeout(Duration::from_millis(300));

    pause.release();
    let checkpoint_result = ckpt.join().expect("checkpoint thread panicked");
    let commit_result = match early {
        Ok(result) => result,
        Err(_) => done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("writer did not report a result"),
    };
    writer.join().expect("writer thread panicked");
    (checkpoint_result, commit_result)
}

/// Pauses a checkpoint at snapshot save, runs a commit to completion, then
/// releases the checkpoint. Snapshot writing does not hold the graph write
/// lock, so the commit must not block.
fn commit_while_snapshot_paused(
    db: &Arc<Database>,
    key: &str,
) -> (NcResult<Option<CheckpointReport>>, NcResult<CommitResult>) {
    let pause: PauseHandle = failpoints::pause(names::SNAPSHOT_SAVE_AFTER);
    let db_ckpt = Arc::clone(db);
    let ckpt = thread::spawn(move || db_ckpt.checkpoint_graph_report());
    if !pause.wait_reached(Duration::from_secs(5)) {
        pause.release();
        let _ = ckpt.join();
        panic!("checkpoint did not reach snapshot save");
    }

    let db_writer = Arc::clone(db);
    let key = key.to_string();
    let (done_tx, done_rx) = mpsc::channel();
    let writer = thread::spawn(move || {
        let result = db_writer.ingest_graph(&[entity("c", &key, 200, &[])], &[]);
        let _ = done_tx.send(result);
    });
    let commit_result = match done_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(result) => {
            writer.join().expect("writer thread panicked");
            result
        }
        Err(_) => {
            pause.release();
            let _ = writer.join();
            let _ = ckpt.join();
            panic!("commit blocked while the snapshot was being written");
        }
    };
    pause.release();
    let checkpoint_result = ckpt.join().expect("checkpoint thread panicked");
    (checkpoint_result, commit_result)
}

#[test]
fn commit_during_checkpoint_snapshot_save_is_not_lost() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = Arc::new(open_db(&dir, Arc::clone(&catalog)));
    db.ingest_graph(&[entity("c", "base", 100, &[])], &[])
        .unwrap();

    let (checkpoint_result, commit_result) =
        commit_while_checkpoint_paused(&db, names::SNAPSHOT_SAVE_AFTER, "late-after-snapshot");
    assert!(
        checkpoint_result.is_ok(),
        "checkpoint failed: {checkpoint_result:?}"
    );
    assert!(commit_result.is_ok(), "commit failed: {commit_result:?}");
    drop(db);

    let db = try_open_db(&dir, catalog).expect("reopen after concurrent checkpoint");
    let graph = db
        .query()
        .as_of(TimeContext::at(300), &[], &[], 10, false)
        .unwrap();
    assert_eq!(
        graph.nodes.len(),
        2,
        "commit acknowledged during snapshot save must survive recovery"
    );
}

#[test]
fn commit_during_wal_truncate_is_not_lost() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = Arc::new(open_db(&dir, Arc::clone(&catalog)));
    db.ingest_graph(&[entity("c", "base", 100, &[])], &[])
        .unwrap();

    let (checkpoint_result, commit_result) =
        commit_while_checkpoint_paused(&db, names::WAL_TRUNCATE_BEFORE, "late-before-truncate");
    assert!(
        checkpoint_result.is_ok(),
        "checkpoint failed: {checkpoint_result:?}"
    );
    assert!(commit_result.is_ok(), "commit failed: {commit_result:?}");
    drop(db);

    let db = try_open_db(&dir, catalog).expect("reopen after concurrent truncate");
    let graph = db
        .query()
        .as_of(TimeContext::at(300), &[], &[], 10, false)
        .unwrap();
    assert_eq!(
        graph.nodes.len(),
        2,
        "commit acknowledged in the WAL truncate window must survive recovery"
    );
}

#[test]
fn checkpoint_report_uses_snapshot_seq_and_retains_wal() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = Arc::new(open_db(&dir, Arc::clone(&catalog)));
    db.ingest_graph(&[entity("c", "base", 100, &[])], &[])
        .unwrap();

    let (checkpoint_result, commit_result) =
        commit_while_snapshot_paused(&db, "late-after-snapshot");
    assert!(commit_result.is_ok(), "commit failed: {commit_result:?}");
    let report = checkpoint_result
        .expect("checkpoint failed")
        .expect("checkpoint report");
    assert_eq!(
        report.commit_seq, 1,
        "report must describe the snapshot, not the latest commit"
    );
    assert!(
        !report.wal_truncated,
        "a commit after capture must keep the WAL"
    );
    assert_eq!(db.stats().commit_seq, 2);
    assert!(
        db.stats().wal_bytes > 8,
        "retained WAL must hold the late commit"
    );

    // The next checkpoint sees the newer commit and can clean the log.
    let second = db
        .checkpoint_graph_report()
        .unwrap()
        .expect("second report");
    assert_eq!(second.commit_seq, 2);
    assert!(second.wal_truncated);
    assert_eq!(db.stats().wal_bytes, 8);
    drop(db);

    let db = try_open_db(&dir, catalog).expect("reopen after deferred WAL cleanup");
    let graph = db
        .query()
        .as_of(TimeContext::at(300), &[], &[], 10, false)
        .unwrap();
    assert_eq!(graph.nodes.len(), 2);
}

#[test]
fn metrics_flush_write_failure_keeps_buffered_points() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let db = open_db(&dir, Arc::new(MemCatalog::default()));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    assert_eq!(db.metrics().buffered_points(), 1);

    failpoints::fail(names::SEGMENT_WRITE_BEFORE);
    assert!(
        db.flush_metrics().is_err(),
        "injected segment write failure must surface"
    );

    assert_eq!(
        db.metrics().buffered_points(),
        1,
        "a failed flush must not discard acknowledged points"
    );
    assert_eq!(point_count(&db, 1).unwrap(), 1);
}

#[test]
fn metrics_flush_inflight_points_remain_readable() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let db = Arc::new(open_db(&dir, Arc::new(MemCatalog::default())));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();

    let pause = failpoints::pause(names::METRICS_FLUSH_BEFORE_WRITE);
    let db_flush = Arc::clone(&db);
    let flush = thread::spawn(move || db_flush.flush_metrics());
    if !pause.wait_reached(Duration::from_secs(5)) {
        pause.release();
        let _ = flush.join();
        panic!("flush did not reach failpoint");
    }

    let (tx, rx) = mpsc::channel();
    let db_reader = Arc::clone(&db);
    let reader = thread::spawn(move || {
        let result = point_count(&db_reader, 1);
        let _ = tx.send(result);
    });
    let early = rx.recv_timeout(Duration::from_millis(300));
    pause.release();
    let flush_result = flush.join().expect("flush thread panicked");
    let read_result = match early {
        Ok(result) => result,
        Err(_) => rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader did not report a result"),
    };
    reader.join().expect("reader thread panicked");

    assert!(flush_result.is_ok(), "flush failed: {flush_result:?}");
    assert_eq!(
        read_result.unwrap_or_else(|e| panic!("concurrent read failed: {e}")),
        1,
        "a concurrent read must observe buffered points while flush is in flight"
    );
    assert_eq!(point_count(&db, 1).unwrap(), 1);
}

#[test]
fn metrics_gc_remove_does_not_break_concurrent_reads() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let db = Arc::new(open_db(&dir, Arc::new(MemCatalog::default())));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    db.flush_metrics().unwrap();
    assert_eq!(db.stats().segments, 1);

    let pause = failpoints::pause(names::METRICS_GC_REMOVE_AFTER);
    let db_gc = Arc::clone(&db);
    let gc = thread::spawn(move || db_gc.gc_metrics(2_000));
    if !pause.wait_reached(Duration::from_secs(5)) {
        pause.release();
        let _ = gc.join();
        panic!("gc did not reach failpoint");
    }

    let (tx, rx) = mpsc::channel();
    let db_reader = Arc::clone(&db);
    let reader = thread::spawn(move || {
        let result = point_count(&db_reader, 1);
        let _ = tx.send(result);
    });
    let early = rx.recv_timeout(Duration::from_millis(300));
    pause.release();
    let gc_result = gc.join().expect("gc thread panicked");
    let read_result = match early {
        Ok(result) => result,
        Err(_) => rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader did not report a result"),
    };
    reader.join().expect("reader thread panicked");

    assert!(gc_result.is_ok(), "gc failed: {gc_result:?}");
    if let Err(err) = read_result {
        assert!(
            !matches!(err, NcError::Io { .. }),
            "concurrent read surfaced an IO error after GC unlink: {err}"
        );
        panic!("concurrent read must stay healthy during GC: {err}");
    }
}

#[test]
fn metrics_flush_inflight_reads_and_ingests_are_whole() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = Arc::new(open_db(&dir, Arc::clone(&catalog)));
    db.ingest_metrics(&[
        sample(1, "rps", 1_000, 1.0),
        sample(1, "rps", 2_000, 2.0),
        sample(1, "rps", 3_000, 3.0),
    ])
    .unwrap();

    let pause = failpoints::pause(names::METRICS_FLUSH_BEFORE_WRITE);
    let db_flush = Arc::clone(&db);
    let flush = thread::spawn(move || db_flush.flush_metrics());
    if !pause.wait_reached(Duration::from_secs(5)) {
        pause.release();
        let _ = flush.join();
        panic!("flush did not reach failpoint");
    }

    // Reads must see the whole buffered set while the segment write is paused.
    assert_eq!(point_count(&db, 1).unwrap(), 3);
    // A point ingested during the flush must survive and stay buffered.
    db.ingest_metrics(&[sample(1, "rps", 4_000, 4.0)]).unwrap();
    assert_eq!(point_count(&db, 1).unwrap(), 4);
    pause.release();

    let flush_result = flush.join().expect("flush thread panicked");
    assert!(flush_result.is_ok(), "flush failed: {flush_result:?}");
    assert_eq!(db.stats().segments, 1);
    assert_eq!(
        db.stats().buffered_points,
        1,
        "only the point ingested during the flush remains buffered"
    );
    assert_eq!(
        point_count(&db, 1).unwrap(),
        4,
        "no gap or duplicate after publish"
    );
    let series = db
        .metrics()
        .find_series(Owner::Relation(RelationId(1)), "rps")
        .unwrap();
    let points = db.metrics().range(series, 0, 10_000).unwrap();
    assert_eq!(
        points.iter().map(|p| p.value).collect::<Vec<_>>(),
        vec![1.0, 2.0, 3.0, 4.0]
    );

    db.flush_metrics().unwrap().expect("second segment");
    assert_eq!(db.stats().segments, 2);
    assert_eq!(
        point_count(&db, 1).unwrap(),
        4,
        "second flush must not duplicate"
    );
    assert_eq!(catalog.load_segments().unwrap().len(), 2);
}

#[test]
fn concurrent_metric_flushes_are_serialized() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = Arc::new(open_db(&dir, Arc::clone(&catalog)));
    let batch: Vec<_> = (0..100)
        .map(|i| sample(1, "rps", 1_000 + i * 30, i as f64))
        .collect();
    db.ingest_metrics(&batch).unwrap();

    let barrier = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let db = Arc::clone(&db);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            db.flush_metrics()
        }));
    }
    barrier.wait();
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("flush thread panicked"))
        .collect();
    let sealed = results
        .iter()
        .filter(|result| matches!(result, Ok(Some(_))))
        .count();
    let empty = results
        .iter()
        .filter(|result| matches!(result, Ok(None)))
        .count();
    assert_eq!(
        sealed, 1,
        "exactly one concurrent flush must seal: {results:?}"
    );
    assert_eq!(
        empty, 1,
        "the second flush must observe empty buffers: {results:?}"
    );
    assert_eq!(db.stats().segments, 1);
    assert_eq!(db.metrics().buffered_points(), 0);
    assert_eq!(point_count(&db, 1).unwrap(), 100);
    assert_eq!(catalog.load_segments().unwrap().len(), 1);
    drop(db);

    let db = try_open_db(&dir, Arc::clone(&catalog)).expect("reopen");
    assert_eq!(db.stats().segments, 1);
    assert_eq!(point_count(&db, 1).unwrap(), 100);
}

#[test]
fn concurrent_checkpoints_are_serialized() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = Arc::new(open_db(&dir, Arc::clone(&catalog)));
    db.ingest_graph(&[entity("c", "base", 100, &[])], &[])
        .unwrap();

    let pause = failpoints::pause(names::SNAPSHOT_SAVE_AFTER);
    let db_first = Arc::clone(&db);
    let first = thread::spawn(move || db_first.checkpoint_graph_report());
    assert!(
        pause.wait_reached(Duration::from_secs(5)),
        "first checkpoint did not reach snapshot save"
    );

    let (done_tx, done_rx) = mpsc::channel();
    let db_second = Arc::clone(&db);
    let second = thread::spawn(move || {
        let result = db_second.checkpoint_graph_report();
        let _ = done_tx.send(());
        result
    });
    assert!(
        done_rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "a second checkpoint must wait for the first (single-flight lock)"
    );

    pause.release();
    let first_report = first
        .join()
        .expect("first checkpoint panicked")
        .expect("first checkpoint failed")
        .expect("first checkpoint report");
    assert!(
        done_rx.recv_timeout(Duration::from_secs(5)).is_ok(),
        "second checkpoint did not finish after the first released"
    );
    let second_report = second
        .join()
        .expect("second checkpoint panicked")
        .expect("second checkpoint failed")
        .expect("second checkpoint report");

    assert_eq!(first_report.commit_seq, 1);
    assert_eq!(second_report.commit_seq, 1);
    assert!(first_report.wal_truncated);
    assert!(second_report.wal_truncated);
    assert_eq!(db.stats().wal_bytes, 8);
    drop(db);

    let graph_dir = dir.join("graph");
    let leftovers: Vec<String> = std::fs::read_dir(&graph_dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "checkpoint temp files leaked: {leftovers:?}"
    );
    let db = try_open_db(&dir, catalog).expect("reopen after concurrent checkpoints");
    assert_eq!(db.stats().entities, 1);
}
