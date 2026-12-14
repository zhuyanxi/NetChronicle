//! Scheduler and catalog tests.

use std::sync::Arc;

use nc_core::db::Catalog;
use nc_core::graph::store::IdKind;
use nc_core::metrics::store::Owner;
use nc_core::{EntityId, RelationId};
use nc_meta::store::now_millis;
use nc_meta::{MetaStore, Scheduler};

fn setup() -> (tempfile::TempDir, Arc<MetaStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MetaStore::open(dir.path().join("meta.db")).unwrap());
    (dir, store)
}

#[test]
fn schema_is_created_and_versioned() {
    let (_d, store) = setup();
    assert_eq!(store.schema_version().unwrap(), nc_meta::SCHEMA_VERSION);
    assert!(store.integrity_ok());
}

#[test]
fn due_jobs_advance_with_schedule() {
    let (_d, store) = setup();
    let sched = Scheduler::new(store.clone());
    sched.ensure_job("metrics.flush", "flush", 5).unwrap();
    sched
        .ensure_job("graph.checkpoint", "checkpoint", 60)
        .unwrap();

    // Nothing is due immediately: the first fire is one interval out.
    let now = now_millis();
    assert!(sched.due_jobs(now).unwrap().is_empty());

    let all = sched.list_jobs().unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|j| j.enabled));

    sched.reschedule("metrics.flush", now - 1).unwrap();
    let due = sched.due_jobs(now).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].name, "metrics.flush");

    sched.set_enabled("metrics.flush", false).unwrap();
    assert!(sched.due_jobs(now).unwrap().is_empty());
}

#[test]
fn only_one_worker_can_claim_a_run() {
    let (_d, store) = setup();
    let sched = Scheduler::new(store.clone());
    sched.ensure_job("metrics.flush", "flush", 5).unwrap();
    let run_id = sched.enqueue("metrics.flush", "manual").unwrap();

    let a = sched.claim("worker-a", 30_000).unwrap();
    assert!(a.is_some());
    assert_eq!(a.unwrap().id, run_id);

    let b = sched.claim("worker-b", 30_000).unwrap();
    assert!(b.is_none(), "the lease must exclude a second claimant");

    sched.complete(run_id, Some("ok")).unwrap();
    let runs = sched.recent_runs(10).unwrap();
    assert_eq!(runs[0].status, "succeeded");
    assert_eq!(runs[0].detail.as_deref(), Some("ok"));

    let jobs = sched.list_jobs().unwrap();
    assert_eq!(jobs[0].last_status.as_deref(), Some("succeeded"));
}

#[test]
fn expired_lease_is_reclaimable() {
    let (_d, store) = setup();
    let sched = Scheduler::new(store.clone());
    sched.ensure_job("x", "flush", 5).unwrap();
    let run_id = sched.enqueue("x", "manual").unwrap();

    let first = sched.claim("worker-a", 1).unwrap().unwrap();
    assert_eq!(first.attempt, 1);
    std::thread::sleep(std::time::Duration::from_millis(20));

    let second = sched.claim("worker-b", 30_000).unwrap().unwrap();
    assert_eq!(second.id, run_id);
    assert_eq!(
        second.attempt, 2,
        "a stolen lease bumps the attempt counter"
    );
    assert_eq!(second.worker.as_deref(), Some("worker-b"));
}

#[test]
fn exhausted_runs_are_failed_by_the_reaper() {
    let (_d, store) = setup();
    let sched = Scheduler::new(store.clone());
    sched.ensure_job("x", "flush", 5).unwrap();
    let run_id = sched.enqueue("x", "manual").unwrap();
    sched.claim("worker-a", 1).unwrap().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));

    let reaped = sched.reap_exhausted(now_millis(), 1).unwrap();
    assert_eq!(reaped, 1);
    let runs = sched.recent_runs(1).unwrap();
    assert_eq!(runs[0].status, "failed");
    assert!(runs[0].error.as_deref().unwrap().contains("lease expired"));
    let _ = run_id;
}

#[test]
fn failure_is_recorded_on_the_job() {
    let (_d, store) = setup();
    let sched = Scheduler::new(store.clone());
    sched.ensure_job("x", "flush", 5).unwrap();
    let run_id = sched.enqueue("x", "manual").unwrap();
    sched.claim("w", 30_000).unwrap();
    sched.fail(run_id, "boom").unwrap();
    let jobs = sched.list_jobs().unwrap();
    assert_eq!(jobs[0].last_status.as_deref(), Some("failed"));
    assert_eq!(jobs[0].last_error.as_deref(), Some("boom"));
}

#[test]
fn scheduler_lease_is_exclusive_then_expires() {
    let (_d, store) = setup();
    let sched = Scheduler::new(store.clone());
    assert!(sched.acquire_lease("scheduler", "pid-1", 50).unwrap());
    assert!(
        sched.acquire_lease("scheduler", "pid-1", 50).unwrap(),
        "renewal by the owner"
    );
    assert!(
        !sched.acquire_lease("scheduler", "pid-2", 50).unwrap(),
        "another process is excluded"
    );

    let lease = sched.lease("scheduler").unwrap().unwrap();
    assert_eq!(lease.owner, "pid-1");

    std::thread::sleep(std::time::Duration::from_millis(80));
    assert!(
        sched.acquire_lease("scheduler", "pid-2", 50).unwrap(),
        "expired leases are free"
    );

    sched.release_lease("scheduler", "pid-2").unwrap();
    assert!(sched.lease("scheduler").unwrap().is_none());
}

#[test]
fn catalog_roundtrip() {
    let (_d, store) = setup();
    store.reserve_id(IdKind::Entity, 4096).unwrap();
    store.reserve_id(IdKind::Relation, 8192).unwrap();
    store.reserve_id(IdKind::Entity, 1024).unwrap();
    assert_eq!(
        store.id_high_water(IdKind::Entity).unwrap(),
        4096,
        "watermarks only advance"
    );
    assert_eq!(store.id_high_water(IdKind::Relation).unwrap(), 8192);

    store
        .save_series(&[
            nc_core::SeriesRow {
                id: 1,
                owner: Owner::Relation(RelationId(7)),
                metric: 0,
            },
            nc_core::SeriesRow {
                id: 2,
                owner: Owner::Entity(EntityId(3)),
                metric: 1,
            },
        ])
        .unwrap();
    let series = store.load_series().unwrap();
    assert_eq!(series.len(), 2);
    assert_eq!(series[0].owner, Owner::Relation(RelationId(7)));

    store
        .save_segment(&nc_core::SegmentRow {
            id: 5,
            path: "metrics/seg-5.ncm".into(),
            start: 100,
            end: 200,
            series: vec![1, 2],
            bytes: 4096,
        })
        .unwrap();
    let segs = store.load_segments().unwrap();
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].series, vec![1, 2]);

    store.delete_segment(5).unwrap();
    assert!(store.load_segments().unwrap().is_empty());

    store
        .save_symbols(&["rps".to_string(), "latency_p99".to_string()])
        .unwrap();
    assert_eq!(store.load_symbols().unwrap(), vec!["rps", "latency_p99"]);

    store
        .save_entities(&[
            (1, "container".into(), "a".into()),
            (2, "container".into(), "b".into()),
        ])
        .unwrap();
    assert_eq!(store.entity_count().unwrap(), 2);

    store.save_relations(&[(1, 1, 2, "calls".into())]).unwrap();
    store.set_setting("retention_days", "7").unwrap();
    assert_eq!(
        store.setting("retention_days").unwrap().as_deref(),
        Some("7")
    );
}
