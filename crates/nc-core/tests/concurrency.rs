//! Concurrency and visibility reproductions for checkpoint, metric flush and GC.
//!
//! Run the currently failing reproductions with:
//!
//! ```text
//! cargo test -p nc-core --features test-failpoints --test concurrency -- --ignored
//! ```

mod support;

use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use nc_core::db::Database;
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

#[test]
#[ignore = "blocked by NC-005: commits after snapshot capture are truncated with the WAL"]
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
#[ignore = "blocked by NC-005: commits while the log is detached skip WAL and are lost"]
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
#[ignore = "blocked by NC-006: flush removes buffers before the segment is published"]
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
#[ignore = "blocked by NC-006: readers see neither the buffer nor the segment during flush"]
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
#[ignore = "blocked by NC-007: GC unlinks a segment before removing its catalog entry"]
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
