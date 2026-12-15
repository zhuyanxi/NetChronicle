//! Storage durability and recovery reproductions.
//!
//! The `#[ignore]` tests track the remediation tasks named in their ignore
//! reason and currently fail until those tasks land. Run them with:
//!
//! ```text
//! cargo test -p nc-core --features test-failpoints --test durability -- --ignored
//! ```
//!
//! Once the corresponding task is fixed, remove `#[ignore]` and keep the test
//! in the normal feature-gated suite.

mod support;

use std::sync::Arc;

use nc_core::db::{Catalog, Database};
use nc_core::failpoints::{self, names, session};
use nc_core::graph::store::{CommitLog, Direction, GraphOp};
use nc_core::graph::wal::{SyncMode, WalWriter};
use nc_core::metrics::store::Owner;
use nc_core::model::{EntityRef, Props};
use nc_core::query::TimeContext;
use nc_core::{IdKind, RelationId};
use support::{
    entity, open_db, open_db_without_catalog, relation, relation_no_autocreate, sample,
    try_open_db, MemCatalog,
};

fn keys_at(db: &Database, at: i64) -> Vec<String> {
    let mut keys: Vec<String> = db
        .query()
        .as_of(TimeContext::at(at), &[], &[], 10, false)
        .unwrap()
        .nodes
        .into_iter()
        .map(|node| node.key)
        .collect();
    keys.sort();
    keys
}

fn metric_points(db: &Database, rel_id: u64, metric: &str, from: i64, to: i64) -> usize {
    let owner = Owner::Relation(RelationId(rel_id));
    let Some(sid) = db.metrics().find_series(owner, metric) else {
        return 0;
    };
    db.metrics().range(sid, from, to).unwrap().len()
}

fn corrupt_files(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.contains(".corrupt"))
        .collect()
}

fn segment_files(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".ncm"))
        .collect()
}

fn sidecar_files(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".sidecar"))
        .collect()
}

#[test]
fn restart_then_write_recovers_without_corrupting_wal() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());

    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_graph(&[entity("container", "first", 100, &[])], &[])
            .unwrap();
    }
    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_graph(&[entity("container", "second", 200, &[])], &[])
            .unwrap();
    }

    let db = match try_open_db(&dir, Arc::clone(&catalog)) {
        Ok(db) => db,
        Err(err) => panic!("database must recover after restart + write: {err}"),
    };
    let graph = db
        .query()
        .as_of(TimeContext::at(300), &[], &[], 10, false)
        .unwrap();
    assert_eq!(graph.nodes.len(), 2);
}

#[test]
fn torn_wal_tail_is_truncated_before_next_append() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());

    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_graph(&[entity("c", "A", 100, &[])], &[]).unwrap();
        db.ingest_graph(&[entity("c", "B", 200, &[])], &[]).unwrap();
    }

    // Corrupt the trailing frame's checksum: A is intact, B is a torn tail.
    let wal_path = dir.join("graph").join("graph.wal");
    let mut bytes = std::fs::read(&wal_path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&wal_path, &bytes).unwrap();

    {
        let db = open_db(&dir, Arc::clone(&catalog));
        assert_eq!(
            keys_at(&db, 300),
            vec!["A"],
            "recovery must replay the intact prefix and drop the torn frame"
        );
        // Appending after recovery must remain readable on the next reopen.
        db.ingest_graph(&[entity("c", "C", 300, &[])], &[]).unwrap();
    }

    let db = open_db(&dir, catalog);
    assert_eq!(keys_at(&db, 400), vec!["A", "C"]);
}

#[test]
fn short_wal_header_is_reinitialized_on_open() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    std::fs::create_dir_all(dir.join("graph")).unwrap();
    let wal_path = dir.join("graph").join("graph.wal");
    std::fs::write(&wal_path, b"NCWA").unwrap();
    let catalog = Arc::new(MemCatalog::default());

    {
        let db = open_db(&dir, Arc::clone(&catalog));
        assert_eq!(db.stats().entities, 0);
        db.ingest_graph(&[entity("c", "A", 100, &[])], &[]).unwrap();
    }
    assert_eq!(&std::fs::read(&wal_path).unwrap()[..8], b"NCWAL001");

    let db = open_db(&dir, catalog);
    assert_eq!(keys_at(&db, 300), vec!["A"]);
}

#[test]
fn bad_magic_wal_aborts_startup() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_graph(&[entity("c", "A", 100, &[])], &[]).unwrap();
    }

    let wal_path = dir.join("graph").join("graph.wal");
    let mut bytes = std::fs::read(&wal_path).unwrap();
    bytes[..8].copy_from_slice(b"BADMAGIC");
    std::fs::write(&wal_path, &bytes).unwrap();

    let err = try_open_db(&dir, catalog).expect_err("bad magic must abort startup");
    assert!(
        err.to_string().contains("bad magic header"),
        "startup error must identify the corrupt header: {err}"
    );
    assert_eq!(
        &std::fs::read(&wal_path).unwrap()[..8],
        b"BADMAGIC",
        "recovery must not overwrite a corrupt WAL header"
    );
}

#[test]
fn wal_only_recovery_preserves_symbols_and_identity() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());

    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_graph(
            &[
                entity("pod", "p", 100, &[]),
                entity("service", "s", 100, &[]),
            ],
            &[],
        )
        .unwrap();
        db.ingest_graph(&[], &[relation("pod", "p", "service", "s", "calls", 100)])
            .unwrap();
    }

    let db = try_open_db(&dir, Arc::clone(&catalog)).expect("WAL-only reopen must succeed");
    let graph = db
        .query()
        .as_of(TimeContext::at(150), &[], &[], 10, false)
        .unwrap();
    let mut nodes: Vec<(String, String)> = graph
        .nodes
        .iter()
        .map(|n| (n.kind.clone(), n.key.clone()))
        .collect();
    nodes.sort();
    assert_eq!(
        nodes,
        vec![
            ("pod".to_string(), "p".to_string()),
            ("service".to_string(), "s".to_string()),
        ],
        "WAL-only recovery must restore kind names"
    );
    assert_eq!(graph.edges.len(), 1);
    assert_eq!(graph.edges[0].rel_type, "calls");
    assert!(
        db.graph().entity_id(&EntityRef::new("pod", "p")).is_some(),
        "identity lookup by kind+key must work after WAL replay"
    );

    // Re-sending an existing identity must append a version, not create a
    // duplicate entity. Before the fix this can split identity because the old
    // entity's kind id is no longer interned.
    db.ingest_graph(&[entity("service", "s", 200, &[])], &[])
        .unwrap();
    assert_eq!(
        db.stats().entities,
        2,
        "same external identity must not be duplicated after recovery"
    );
}

#[test]
fn wal_replay_after_snapshot_restores_new_symbols() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());

    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_graph(&[entity("pod", "p", 100, &[])], &[])
            .unwrap();
        db.checkpoint_graph().unwrap();

        db.ingest_graph(&[entity("service", "s", 150, &[])], &[])
            .unwrap();
        db.ingest_graph(&[], &[relation("pod", "p", "service", "s", "calls", 150)])
            .unwrap();
    }

    let db = try_open_db(&dir, Arc::clone(&catalog)).expect("snapshot + WAL reopen must succeed");
    let graph = db
        .query()
        .as_of(TimeContext::at(200), &[], &[], 10, false)
        .unwrap();
    let mut nodes: Vec<(String, String)> = graph
        .nodes
        .iter()
        .map(|n| (n.kind.clone(), n.key.clone()))
        .collect();
    nodes.sort();
    assert_eq!(
        nodes,
        vec![
            ("pod".to_string(), "p".to_string()),
            ("service".to_string(), "s".to_string()),
        ],
        "post-snapshot kinds must survive WAL replay"
    );
    assert_eq!(graph.edges.len(), 1);
    assert_eq!(graph.edges[0].rel_type, "calls");
}

#[test]
fn wal_only_recovery_derives_next_ids_without_catalog() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");

    {
        let db = open_db_without_catalog(&dir);
        db.ingest_graph(
            &[entity("c", "A", 100, &[]), entity("c", "B", 100, &[])],
            &[relation("c", "A", "c", "B", "calls", 100)],
        )
        .unwrap();
    }
    let db = open_db_without_catalog(&dir);
    assert_eq!(db.stats().entities, 2);
    assert_eq!(db.stats().relations, 1);

    db.ingest_graph(
        &[entity("c", "C", 200, &[])],
        &[relation("c", "A", "c", "C", "calls", 200)],
    )
    .unwrap();
    assert_eq!(db.stats().entities, 3);
    assert_eq!(db.stats().relations, 2);
    assert_eq!(keys_at(&db, 300), vec!["A", "B", "C"]);
    assert!(db.graph().entity_id(&EntityRef::new("c", "C")).is_some());
}

#[test]
fn snapshot_plus_wal_ids_not_reused_with_behind_catalog() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let first_catalog = Arc::new(MemCatalog::default());

    {
        let db = open_db(&dir, Arc::clone(&first_catalog));
        db.ingest_graph(&[entity("c", "A", 100, &[])], &[]).unwrap();
        db.checkpoint_graph().unwrap();
        db.ingest_graph(&[entity("c", "B", 200, &[])], &[]).unwrap();
        db.ingest_graph(&[], &[relation("c", "A", "c", "B", "calls", 200)])
            .unwrap();
    }

    // A catalog that knows nothing about earlier reservations must not let
    // recovery hand out ids that the snapshot/WAL already used.
    let behind_catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&behind_catalog));
    assert_eq!(db.stats().entities, 2);
    assert_eq!(db.stats().relations, 1);

    db.ingest_graph(
        &[entity("c", "C", 300, &[])],
        &[relation("c", "A", "c", "C", "calls", 300)],
    )
    .unwrap();
    assert_eq!(db.stats().entities, 3);
    assert_eq!(db.stats().relations, 2);
    assert_eq!(keys_at(&db, 400), vec!["A", "B", "C"]);
}

#[test]
fn reserve_failure_does_not_advance_ceiling() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));

    catalog.fail_next_reserve(IdKind::Entity);
    assert!(db.ingest_graph(&[entity("c", "A", 100, &[])], &[]).is_err());
    assert_eq!(db.stats().entities, 0);
    assert_eq!(catalog.high_water(IdKind::Entity), 0);

    db.ingest_graph(&[entity("c", "B", 200, &[])], &[]).unwrap();
    assert_eq!(db.stats().entities, 1);
    assert!(
        catalog.high_water(IdKind::Entity) > 0,
        "a successful retry must persist the id reservation"
    );
}

#[test]
fn series_reserve_failure_does_not_advance_ceiling() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));

    catalog.fail_next_reserve(IdKind::Series);
    assert!(db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).is_err());
    assert_eq!(db.stats().series, 0);
    assert_eq!(catalog.high_water(IdKind::Series), 0);

    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    assert_eq!(db.stats().series, 1);
    assert!(
        catalog.high_water(IdKind::Series) > 0,
        "a successful retry must persist the series reservation"
    );
}

#[test]
fn series_high_water_is_loaded_on_restart() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let owner = Owner::Relation(RelationId(1));

    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
        assert_eq!(db.metrics().find_series(owner, "rps"), Some(1));
        // Drop without flushing: the series row is not persisted, but the
        // reservation high-water mark (4096) is.
    }
    assert_eq!(catalog.high_water(IdKind::Series), 4096);

    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "latency", 1_000, 7.0)])
        .unwrap();
    let second = db
        .metrics()
        .find_series(owner, "latency")
        .expect("new series after restart");
    assert!(
        second >= 4096,
        "restart must not reuse reserved series ids, got {second}"
    );
    assert!(catalog.high_water(IdKind::Series) > 4096);
}

#[test]
fn unresolved_symbols_abort_startup() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    std::fs::create_dir_all(dir.join("graph")).unwrap();
    let wal_path = dir.join("graph").join("graph.wal");
    let w = WalWriter::open(&wal_path, SyncMode::Always).unwrap();
    // A frame with no symbol table cannot name kind id 0.
    w.append(&[GraphOp::EntityVersion {
        id: 1,
        kind: 0,
        key: "A".into(),
        vt_from: 100,
        vt_to: None,
        commit_seq: 1,
        ingest_ts: 100,
        props: Some(Props::new()),
    }])
    .unwrap();
    drop(w);

    let err = try_open_db(&dir, Arc::new(MemCatalog::default()))
        .expect_err("unresolved symbols must abort startup");
    assert!(
        err.to_string().contains("unresolved"),
        "startup error must identify the unresolved symbol: {err}"
    );
}

#[test]
fn invalid_batch_leaves_no_partial_state() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, catalog);

    let mut bad = entity("c", "bad", 200, &[]);
    bad.vt_to = Some(100);
    let result = db.ingest_graph(&[entity("c", "ok", 100, &[]), bad], &[]);
    assert!(result.is_err(), "invalid interval must be rejected");

    let stats = db.stats();
    assert_eq!(
        stats.entities, 0,
        "failed batch must not leave entity records"
    );
    assert_eq!(stats.versions, 0, "failed batch must not leave versions");
    assert_eq!(
        stats.commit_seq, 0,
        "failed batch must not advance commit_seq"
    );
    assert_eq!(stats.graph_symbols, 0);
    assert_eq!(stats.anchors, 0);
    assert_eq!(db.graph().stats().adjacency_entries, 0);
    let graph = db
        .query()
        .as_of(TimeContext::at(150), &[], &[], 10, false)
        .unwrap();
    assert!(graph.nodes.is_empty());
    assert!(
        db.graph().changes_since(0, 100).is_empty(),
        "failed batch must not emit change events"
    );
    assert!(
        db.graph().entity_id(&EntityRef::new("c", "ok")).is_none(),
        "missing entity lookup must not resolve a ghost entity"
    );
}

#[test]
fn failed_batch_does_not_poison_recovery() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());

    {
        let db = open_db(&dir, Arc::clone(&catalog));
        let mut bad = entity("c", "bad", 200, &[]);
        bad.vt_to = Some(100);
        assert!(db
            .ingest_graph(
                &[
                    entity("c", "ok1", 100, &[]),
                    entity("c", "ok2", 100, &[]),
                    bad,
                ],
                &[],
            )
            .is_err());

        // Before the fix this succeeds against the ghost entities and writes a
        // relation to the WAL without the corresponding entity creation ops.
        let _ = db.ingest_graph(
            &[],
            &[relation_no_autocreate("c", "ok1", "c", "ok2", "calls", 100)],
        );
    }

    let db = match try_open_db(&dir, Arc::clone(&catalog)) {
        Ok(db) => db,
        Err(err) => panic!("recovery must not fail after a rejected batch: {err}"),
    };
    let graph = db
        .query()
        .as_of(TimeContext::at(150), &[], &[], 10, false)
        .unwrap();
    for edge in &graph.edges {
        assert!(
            graph.nodes.iter().any(|n| n.id == edge.src)
                && graph.nodes.iter().any(|n| n.id == edge.dst),
            "recovered graph must not contain dangling edges"
        );
    }
}

#[test]
fn wal_append_failure_does_not_apply_batch() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, catalog);

    failpoints::fail(names::WAL_APPEND_BEFORE);
    let result = db.ingest_graph(&[entity("c", "a", 100, &[])], &[]);
    assert!(result.is_err(), "injected WAL append failure must surface");

    let stats = db.stats();
    assert_eq!(stats.entities, 0, "append failure must not expose entities");
    assert_eq!(stats.versions, 0);
    assert_eq!(stats.commit_seq, 0);
    assert_eq!(stats.graph_symbols, 0);
    assert_eq!(stats.anchors, 0);
    assert_eq!(db.graph().stats().adjacency_entries, 0);
    let graph = db
        .query()
        .as_of(TimeContext::at(150), &[], &[], 10, false)
        .unwrap();
    assert!(graph.nodes.is_empty());
}

#[test]
fn snapshot_save_failure_keeps_wal_attached() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));

    db.ingest_graph(&[entity("c", "first", 100, &[])], &[])
        .unwrap();
    failpoints::fail(names::SNAPSHOT_SAVE_BEFORE);
    assert!(
        db.checkpoint_graph().is_err(),
        "injected snapshot failure must surface"
    );

    // The WAL must still be attached: this write has to reach disk.
    db.ingest_graph(&[entity("c", "second", 200, &[])], &[])
        .unwrap();
    drop(db);

    let db = open_db(&dir, catalog);
    let graph = db
        .query()
        .as_of(TimeContext::at(300), &[], &[], 10, false)
        .unwrap();
    assert_eq!(graph.nodes.len(), 2);
}

#[test]
fn wal_truncate_failure_reattaches_log() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));

    db.ingest_graph(&[entity("c", "first", 100, &[])], &[])
        .unwrap();
    failpoints::fail(names::WAL_TRUNCATE_BEFORE);
    assert!(
        db.checkpoint_graph().is_err(),
        "injected truncate failure must surface"
    );

    db.ingest_graph(&[entity("c", "second", 200, &[])], &[])
        .unwrap();
    drop(db);

    let db = match try_open_db(&dir, catalog) {
        Ok(db) => db,
        Err(err) => panic!("recovery after failed truncate must succeed: {err}"),
    };
    let graph = db
        .query()
        .as_of(TimeContext::at(300), &[], &[], 10, false)
        .unwrap();
    assert_eq!(
        graph.nodes.len(),
        2,
        "a commit after failed truncate must still be durable"
    );
}

#[test]
fn missing_endpoint_batch_leaves_no_partial_state() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    let wal_path = dir.join("graph").join("graph.wal");
    let before = std::fs::metadata(&wal_path).unwrap().len();

    // The first relation would auto-create A and B, but the second explicitly
    // refuses auto-create for the still-missing C. The whole batch must fail.
    let result = db.ingest_graph(
        &[],
        &[
            relation("c", "A", "c", "B", "calls", 100),
            relation_no_autocreate("c", "B", "c", "C", "calls", 100),
        ],
    );
    assert!(result.is_err(), "missing endpoint must reject the batch");
    let stats = db.stats();
    assert_eq!(stats.entities, 0);
    assert_eq!(stats.relations, 0);
    assert_eq!(stats.versions, 0);
    assert_eq!(stats.commit_seq, 0);
    assert_eq!(stats.graph_symbols, 0);
    assert_eq!(stats.anchors, 0);
    assert_eq!(db.graph().stats().adjacency_entries, 0);
    assert!(db.graph().changes_since(0, 10).is_empty());
    assert_eq!(std::fs::metadata(&wal_path).unwrap().len(), before);
    assert_eq!(catalog.high_water(IdKind::Entity), 0);
    assert_eq!(catalog.high_water(IdKind::Relation), 0);
    assert!(db.graph().entity_id(&EntityRef::new("c", "A")).is_none());
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().entities, 0);
}

#[test]
fn relation_validation_respects_earlier_auto_created_endpoints() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));

    db.ingest_graph(
        &[],
        &[
            relation("c", "A", "c", "B", "calls", 100),
            relation_no_autocreate("c", "A", "c", "B", "calls", 100),
        ],
    )
    .unwrap();
    let stats = db.stats();
    assert_eq!(stats.entities, 2);
    assert_eq!(stats.relations, 1);
    assert_eq!(stats.versions, 4);
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    let rel = db.graph().relation_id(a, b, "calls").unwrap();
    let snapshot = db
        .graph()
        .relation_at(rel, 150, None)
        .expect("relation exists");
    assert_eq!(snapshot.rel_type, "calls");
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().entities, 2);
    assert_eq!(db.stats().relations, 1);
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    let rel = db.graph().relation_id(a, b, "calls").unwrap();
    assert!(db.graph().relation_at(rel, 150, None).is_some());
}

#[test]
fn wal_append_after_failure_rolls_back_frame_and_state() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    let wal_path = dir.join("graph").join("graph.wal");
    let before = std::fs::metadata(&wal_path).unwrap().len();

    failpoints::fail(names::WAL_APPEND_AFTER);
    assert!(db.ingest_graph(&[entity("c", "A", 100, &[])], &[]).is_err());
    let stats = db.stats();
    assert_eq!(stats.entities, 0);
    assert_eq!(stats.versions, 0);
    assert_eq!(stats.commit_seq, 0);
    assert_eq!(stats.graph_symbols, 0);
    assert_eq!(stats.anchors, 0);
    assert_eq!(db.graph().stats().adjacency_entries, 0);
    assert!(db.graph().changes_since(0, 10).is_empty());
    assert_eq!(
        std::fs::metadata(&wal_path).unwrap().len(),
        before,
        "a failed append must remove its frame"
    );

    // The writer must still append cleanly after the rolled-back frame.
    db.ingest_graph(&[entity("c", "B", 200, &[])], &[]).unwrap();
    assert!(std::fs::metadata(&wal_path).unwrap().len() > before);
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().entities, 1);
    assert_eq!(keys_at(&db, 300), vec!["B"]);
}

#[test]
fn reserve_failure_mid_batch_leaves_no_graph_state() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    let wal_path = dir.join("graph").join("graph.wal");
    let before = std::fs::metadata(&wal_path).unwrap().len();

    catalog.fail_next_reserve(IdKind::Relation);
    let result = db.ingest_graph(
        &[entity("c", "A", 100, &[]), entity("c", "B", 100, &[])],
        &[relation("c", "A", "c", "B", "calls", 100)],
    );
    assert!(result.is_err());
    let stats = db.stats();
    assert_eq!(stats.entities, 0);
    assert_eq!(stats.relations, 0);
    assert_eq!(stats.versions, 0);
    assert_eq!(stats.commit_seq, 0);
    assert_eq!(stats.graph_symbols, 0);
    assert_eq!(stats.anchors, 0);
    assert_eq!(db.graph().stats().adjacency_entries, 0);
    assert!(db.graph().changes_since(0, 10).is_empty());
    assert_eq!(std::fs::metadata(&wal_path).unwrap().len(), before);
    assert_eq!(catalog.high_water(IdKind::Relation), 0);
    assert!(db.graph().entity_id(&EntityRef::new("c", "A")).is_none());

    // Retrying the same batch after reservations recover must commit cleanly.
    db.ingest_graph(
        &[entity("c", "A", 100, &[]), entity("c", "B", 100, &[])],
        &[relation("c", "A", "c", "B", "calls", 100)],
    )
    .unwrap();
    assert_eq!(db.stats().entities, 2);
    assert_eq!(db.stats().relations, 1);
}

#[test]
fn same_batch_delete_cascades_new_relation() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));

    db.ingest_graph(
        &[entity("c", "A", 1_000, &[]), entity("c", "B", 1_000, &[])],
        &[],
    )
    .unwrap();
    let mut delete_a = entity("c", "A", 2_000, &[]);
    delete_a.props = None;
    db.ingest_graph(&[delete_a], &[relation("c", "A", "c", "B", "calls", 1_500)])
        .unwrap();

    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    let rel = db.graph().relation_id(a, b, "calls").unwrap();
    assert!(
        db.graph().relation_at(rel, 1_500, None).is_some(),
        "edge must exist before the endpoint deletion"
    );
    assert!(
        db.graph().relation_at(rel, 2_500, None).is_none(),
        "same-batch delete must cascade-close the new edge"
    );
    let graph = db
        .query()
        .as_of(TimeContext::at(2_500), &[], &[], 10, false)
        .unwrap();
    assert_eq!(graph.edges.len(), 0);
    drop(db);

    let db = open_db(&dir, catalog);
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    let rel = db.graph().relation_id(a, b, "calls").unwrap();
    assert!(db.graph().relation_at(rel, 2_500, None).is_none());
}

#[test]
fn cascade_dedup_for_both_endpoint_deletes() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));

    db.ingest_graph(
        &[entity("c", "A", 1_000, &[]), entity("c", "B", 1_000, &[])],
        &[relation("c", "A", "c", "B", "calls", 1_000)],
    )
    .unwrap();
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    let rel = db.graph().relation_id(a, b, "calls").unwrap();

    let mut delete_a = entity("c", "A", 2_000, &[]);
    delete_a.props = None;
    let mut delete_b = entity("c", "B", 2_000, &[]);
    delete_b.props = None;
    db.ingest_graph(&[delete_a, delete_b], &[]).unwrap();

    assert!(db.graph().relation_at(rel, 1_500, None).is_some());
    assert!(db.graph().relation_at(rel, 2_500, None).is_none());
    assert_eq!(
        db.stats().versions,
        6,
        "one cascade marker for a relation shared by two deletes"
    );
}

#[test]
fn duplicate_events_and_self_loops_commit_atomically() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));

    let result = db
        .ingest_graph(
            &[
                entity("c", "A", 100, &[("v", "1")]),
                entity("c", "A", 200, &[("v", "2")]),
                entity("c", "B", 100, &[]),
            ],
            &[
                relation("c", "A", "c", "A", "loop", 100),
                relation("c", "A", "c", "A", "loop", 100),
            ],
        )
        .unwrap();
    assert_eq!(result.new_entities, 2);
    assert_eq!(result.new_relations, 1);
    let stats = db.stats();
    assert_eq!(stats.entities, 2);
    assert_eq!(stats.relations, 1);
    assert_eq!(stats.versions, 5);
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let rel = db.graph().relation_id(a, a, "loop").unwrap();
    assert!(db.graph().relation_at(rel, 300, None).is_some());
    assert_eq!(
        db.graph().entity_at(a, 150, None).unwrap().props["v"],
        nc_core::PropValue::Str("1".into())
    );
    assert_eq!(
        db.graph().entity_at(a, 250, None).unwrap().props["v"],
        nc_core::PropValue::Str("2".into())
    );
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().entities, 2);
    assert_eq!(db.stats().relations, 1);
    assert_eq!(db.stats().versions, 5);
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let rel = db.graph().relation_id(a, a, "loop").unwrap();
    assert!(db.graph().relation_at(rel, 300, None).is_some());
}

#[test]
fn wal_append_failure_rolls_back_new_relation_and_cascade() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_graph(
        &[entity("c", "A", 1_000, &[]), entity("c", "B", 1_000, &[])],
        &[],
    )
    .unwrap();
    let baseline = db.stats();
    let baseline_adjacency = db.graph().stats().adjacency_entries;
    let wal_path = dir.join("graph").join("graph.wal");
    let before = std::fs::metadata(&wal_path).unwrap().len();

    let mut delete_b = entity("c", "B", 2_000, &[]);
    delete_b.props = None;
    failpoints::fail(names::WAL_APPEND_BEFORE);
    assert!(db
        .ingest_graph(&[delete_b], &[relation("c", "A", "c", "B", "calls", 1_500)],)
        .is_err());

    let after = db.stats();
    assert_eq!(after.entities, baseline.entities);
    assert_eq!(after.relations, baseline.relations);
    assert_eq!(after.versions, baseline.versions);
    assert_eq!(after.anchors, baseline.anchors);
    assert_eq!(after.commit_seq, baseline.commit_seq);
    assert_eq!(after.graph_symbols, baseline.graph_symbols);
    assert_eq!(db.graph().stats().adjacency_entries, baseline_adjacency);
    assert!(db
        .graph()
        .changes_since(baseline.commit_seq, 100)
        .is_empty());
    assert_eq!(std::fs::metadata(&wal_path).unwrap().len(), before);
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    assert!(db.graph().relation_id(a, b, "calls").is_none());
    assert!(db.graph().adjacency(a, Direction::Out, None).is_empty());
    assert!(
        db.graph().entity_at(b, 2_500, None).is_some(),
        "the rolled-back delete must leave B alive"
    );
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().entities, 2);
    assert_eq!(db.stats().relations, 0);
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    assert!(db.graph().entity_at(b, 2_500, None).is_some());
}

#[test]
fn wal_append_after_failure_restores_existing_relation_chain() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_graph(
        &[entity("c", "A", 1_000, &[]), entity("c", "B", 1_000, &[])],
        &[relation("c", "A", "c", "B", "calls", 1_000)],
    )
    .unwrap();
    let baseline = db.stats();
    let baseline_adjacency = db.graph().stats().adjacency_entries;
    let wal_path = dir.join("graph").join("graph.wal");
    let before = std::fs::metadata(&wal_path).unwrap().len();
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    let rel = db.graph().relation_id(a, b, "calls").unwrap();

    let mut update = relation("c", "A", "c", "B", "calls", 1_500);
    let mut props = Props::new();
    props.insert("v".into(), nc_core::PropValue::Str("2".into()));
    update.props = Some(props);
    let mut delete_b = entity("c", "B", 2_000, &[]);
    delete_b.props = None;
    failpoints::fail(names::WAL_APPEND_AFTER);
    assert!(db.ingest_graph(&[delete_b], &[update]).is_err());

    let after = db.stats();
    assert_eq!(after.entities, baseline.entities);
    assert_eq!(after.relations, baseline.relations);
    assert_eq!(after.versions, baseline.versions);
    assert_eq!(after.anchors, baseline.anchors);
    assert_eq!(after.commit_seq, baseline.commit_seq);
    assert_eq!(after.graph_symbols, baseline.graph_symbols);
    assert_eq!(db.graph().stats().adjacency_entries, baseline_adjacency);
    assert!(db
        .graph()
        .changes_since(baseline.commit_seq, 100)
        .is_empty());
    assert_eq!(std::fs::metadata(&wal_path).unwrap().len(), before);
    let snapshot = db
        .graph()
        .relation_at(rel, 2_500, None)
        .expect("relation must still exist");
    assert!(
        snapshot.props.is_empty(),
        "failed update must roll back props"
    );
    assert!(db.graph().entity_at(b, 2_500, None).is_some());
    drop(db);

    let db = open_db(&dir, catalog);
    let a = db.graph().entity_id(&EntityRef::new("c", "A")).unwrap();
    let b = db.graph().entity_id(&EntityRef::new("c", "B")).unwrap();
    let rel = db.graph().relation_id(a, b, "calls").unwrap();
    let snapshot = db
        .graph()
        .relation_at(rel, 2_500, None)
        .expect("relation must survive recovery");
    assert!(snapshot.props.is_empty());
    assert!(db.graph().entity_at(b, 2_500, None).is_some());
}

#[test]
fn checkpoint_truncates_wal_and_reports_snapshot_seq() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    let wal_path = dir.join("graph").join("graph.wal");

    db.ingest_graph(&[entity("c", "first", 100, &[])], &[])
        .unwrap();
    let report = db
        .checkpoint_graph_report()
        .unwrap()
        .expect("checkpoint report");
    assert_eq!(report.commit_seq, 1);
    assert!(report.wal_truncated);
    assert!(report.bytes > 0);
    assert_eq!(
        std::fs::metadata(&wal_path).unwrap().len(),
        8,
        "idle checkpoint must truncate the WAL to its header"
    );

    db.ingest_graph(&[entity("c", "second", 200, &[])], &[])
        .unwrap();
    let report = db
        .checkpoint_graph_report()
        .unwrap()
        .expect("checkpoint report");
    assert_eq!(report.commit_seq, 2);
    assert!(report.wal_truncated);
    assert_eq!(std::fs::metadata(&wal_path).unwrap().len(), 8);
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().entities, 2);
    assert_eq!(db.stats().commit_seq, 2);
    assert_eq!(keys_at(&db, 300), vec!["first", "second"]);
}

#[test]
fn checkpoint_failures_keep_log_attached_and_are_retryable() {
    let hooks = [
        names::SNAPSHOT_SAVE_BEFORE,
        names::SNAPSHOT_SAVE_AFTER,
        names::WAL_DETACH_BEFORE,
        names::WAL_DETACH_AFTER,
        names::WAL_ATTACH_BEFORE,
        names::WAL_ATTACH_AFTER,
        names::WAL_TRUNCATE_BEFORE,
        names::WAL_TRUNCATE_AFTER,
    ];
    for hook in hooks {
        let _session = session();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        let catalog = Arc::new(MemCatalog::default());
        {
            let db = open_db(&dir, Arc::clone(&catalog));
            db.ingest_graph(&[entity("c", "first", 100, &[])], &[])
                .unwrap();
            failpoints::fail(hook);
            assert!(
                db.checkpoint_graph().is_err(),
                "checkpoint must surface failure at {hook}"
            );

            // The log must still be attached: this write has to reach the WAL.
            db.ingest_graph(&[entity("c", "second", 200, &[])], &[])
                .unwrap();
            assert!(
                db.stats().wal_bytes > 8,
                "log must stay attached after {hook}"
            );

            // A retry with no newer commit must snapshot and truncate cleanly.
            let report = db
                .checkpoint_graph_report()
                .unwrap()
                .expect("retry checkpoint report");
            assert_eq!(report.commit_seq, 2, "retry after {hook}");
            assert!(
                report.wal_truncated,
                "retry after {hook} should truncate the WAL"
            );
        }
        let db = try_open_db(&dir, catalog).unwrap_or_else(|err| {
            panic!("recovery after failed checkpoint at {hook} must succeed: {err}")
        });
        assert_eq!(db.stats().commit_seq, 2, "commit_seq after {hook}");
        assert_eq!(
            keys_at(&db, 300),
            vec!["first", "second"],
            "durability after {hook}"
        );
        let leftovers: Vec<String> = std::fs::read_dir(dir.join("graph"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left after checkpoint failure at {hook}: {leftovers:?}"
        );
    }
}

#[test]
fn metrics_flush_write_failure_retains_buffer_and_retries() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[
        sample(1, "rps", 1_000, 1.0),
        sample(1, "rps", 2_000, 2.0),
        sample(1, "rps", 3_000, 3.0),
    ])
    .unwrap();
    assert_eq!(db.metrics().buffered_points(), 3);

    failpoints::fail(names::SEGMENT_WRITE_BEFORE);
    assert!(
        db.flush_metrics().is_err(),
        "injected write failure must surface"
    );
    assert_eq!(
        db.metrics().buffered_points(),
        3,
        "a failed segment write must keep every acknowledged point buffered"
    );
    assert_eq!(metric_points(&db, 1, "rps", 0, 10_000), 3);
    assert_eq!(db.stats().segments, 0);
    assert!(catalog.load_segments().unwrap().is_empty());

    let meta = db
        .flush_metrics()
        .unwrap()
        .expect("retry must seal the buffer");
    assert_eq!(
        meta.id, 1,
        "a pre-file failure must not burn the segment id"
    );
    assert_eq!(db.stats().segments, 1);
    assert_eq!(db.metrics().buffered_points(), 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 10_000), 3);
    assert!(
        db.flush_metrics().unwrap().is_none(),
        "second flush has nothing to do"
    );
    assert_eq!(
        metric_points(&db, 1, "rps", 0, 10_000),
        3,
        "repeated flush must not duplicate points"
    );
    assert_eq!(catalog.load_segments().unwrap().len(), 1);
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 10_000), 3);
}

#[test]
fn metrics_metadata_write_failures_keep_buffers_and_retry() {
    for hook in [
        names::META_SAVE_SYMBOLS_BEFORE,
        names::META_SAVE_SERIES_BEFORE,
    ] {
        let _session = session();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        let catalog = Arc::new(MemCatalog::default());
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();

        failpoints::fail(hook);
        assert!(
            db.flush_metrics().is_err(),
            "metadata failure at {hook} must surface"
        );
        assert_eq!(
            db.metrics().buffered_points(),
            1,
            "buffer retained at {hook}"
        );
        assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
        assert_eq!(db.stats().segments, 0);

        let meta = db
            .flush_metrics()
            .unwrap()
            .unwrap_or_else(|| panic!("retry after {hook} should seal"));
        assert_eq!(meta.id, 1, "retry after {hook} should keep segment id 1");
        assert_eq!(db.stats().segments, 1);
        assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
        drop(db);

        let db = open_db(&dir, catalog);
        assert_eq!(db.stats().segments, 1, "reopen after {hook}");
        assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    }
}

#[test]
fn metrics_flush_after_hook_failure_keeps_durable_state() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 1.0), sample(1, "rps", 2_000, 2.0)])
        .unwrap();
    failpoints::fail(names::METRICS_FLUSH_AFTER);
    assert!(db.flush_metrics().is_err());
    assert_eq!(db.stats().segments, 1);
    assert_eq!(db.metrics().buffered_points(), 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 2);
    assert!(
        db.flush_metrics().unwrap().is_none(),
        "no duplicate on retry"
    );
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 2);
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 2);
}

#[test]
fn metrics_restart_after_flush_is_stable() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_metrics(&[
            sample(1, "rps", 1_000, 1.0),
            sample(1, "rps", 2_000, 2.0),
            sample(2, "rps", 1_000, 9.0),
        ])
        .unwrap();
        db.flush_metrics().unwrap().expect("segment");
        assert_eq!(db.metrics().buffered_points(), 0);
        let metrics_dir = dir.join("metrics");
        assert!(
            sidecar_files(&metrics_dir).is_empty(),
            "a completed flush must remove its sidecar"
        );
        assert!(
            std::fs::read_dir(&metrics_dir)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .all(|entry| !entry.file_name().to_string_lossy().ends_with(".tmp")),
            "a completed flush must not leave temp files"
        );
    }
    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(
        rec.healthy(),
        "normal flush + restart must be healthy: {rec:?}"
    );
    assert_eq!(rec.valid_segments, 1);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(db.stats().series, 2);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 2);
    assert_eq!(metric_points(&db, 2, "rps", 0, 5_000), 1);
    assert!(db.flush_metrics().unwrap().is_none());

    db.ingest_metrics(&[sample(1, "rps", 3_000, 3.0)]).unwrap();
    let meta = db.flush_metrics().unwrap().expect("second segment");
    assert_eq!(meta.id, 2);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 3);
    drop(db);

    let db = open_db(&dir, catalog);
    assert_eq!(db.stats().segments, 2);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 3);
    assert_eq!(metric_points(&db, 2, "rps", 0, 5_000), 1);
}

#[test]
fn segment_post_publish_failure_recovers_without_retry() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    failpoints::fail(names::SEGMENT_WRITE_AFTER);
    assert!(db.flush_metrics().is_err());
    assert_eq!(
        db.metrics().buffered_points(),
        1,
        "buffers stay intact until the catalog row is durable"
    );
    assert_eq!(db.stats().segments, 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    assert!(
        catalog.load_segments().unwrap().is_empty(),
        "segment row is written only after the file is published"
    );
    let metrics_dir = dir.join("metrics");
    let seg_path = metrics_dir.join(&segment_files(&metrics_dir)[0]);
    assert!(seg_path.is_file());
    assert_eq!(
        sidecar_files(&metrics_dir).len(),
        1,
        "the recovery sidecar must accompany an in-flight segment file"
    );
    drop(db);

    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(
        rec.healthy(),
        "orphan import should heal the store: {rec:?}"
    );
    assert_eq!(rec.imported_orphans, 1);
    assert_eq!(rec.sidecars_recovered, 1);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    assert_eq!(catalog.load_segments().unwrap().len(), 1);
    assert!(sidecar_files(&metrics_dir).is_empty());
}

#[test]
fn segment_post_publish_failure_retry_is_idempotent() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    failpoints::fail(names::SEGMENT_WRITE_AFTER);
    assert!(db.flush_metrics().is_err());
    assert_eq!(db.metrics().buffered_points(), 1);

    let meta = db
        .flush_metrics()
        .unwrap()
        .expect("retry must reuse segment id 1");
    assert_eq!(meta.id, 1);
    assert_eq!(db.metrics().buffered_points(), 0);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    assert_eq!(catalog.load_segments().unwrap().len(), 1);
    assert!(sidecar_files(&dir.join("metrics")).is_empty());
    assert!(db.flush_metrics().unwrap().is_none());
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    drop(db);

    let db = open_db(&dir, catalog);
    assert!(db.metrics_recovery().healthy());
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
}

#[test]
fn catalog_segment_failure_recovers_from_orphan_without_retry() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    failpoints::fail(names::META_SAVE_SEGMENT_BEFORE);
    assert!(db.flush_metrics().is_err());
    assert_eq!(db.metrics().buffered_points(), 1);
    assert_eq!(db.stats().segments, 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    assert!(catalog.load_segments().unwrap().is_empty());
    let metrics_dir = dir.join("metrics");
    assert!(metrics_dir.join(&segment_files(&metrics_dir)[0]).is_file());
    assert_eq!(sidecar_files(&metrics_dir).len(), 1);
    drop(db);

    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(
        rec.healthy(),
        "startup import must heal the orphan: {rec:?}"
    );
    assert_eq!(rec.imported_orphans, 1);
    assert_eq!(rec.sidecars_recovered, 1);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    assert_eq!(catalog.load_segments().unwrap().len(), 1);
    assert!(sidecar_files(&metrics_dir).is_empty());

    db.ingest_metrics(&[sample(1, "rps", 2_000, 2.0)]).unwrap();
    let meta = db.flush_metrics().unwrap().expect("next segment");
    assert!(meta.id > 1, "orphan segment id must not be reused");
    assert_eq!(db.stats().segments, 2);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 2);
}

#[test]
fn orphan_segment_with_series_mapping_is_imported() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let orphan_id = {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
        // Persist owner/metric mappings, then publish a segment directly so the
        // segment row is missing just like a crash after file publish.
        db.persist_metric_catalog().unwrap();
        let meta = db.metrics().flush().unwrap().expect("segment file");
        assert!(meta.path.is_file());
        assert!(catalog.load_segments().unwrap().is_empty());
        meta.id
    };

    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(rec.healthy(), "{rec:?}");
    assert_eq!(rec.imported_orphans, 1);
    assert_eq!(rec.valid_segments, 1);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    assert_eq!(catalog.load_segments().unwrap().len(), 1);

    db.ingest_metrics(&[sample(1, "rps", 2_000, 7.0)]).unwrap();
    let meta = db.flush_metrics().unwrap().expect("next segment");
    assert!(meta.id > orphan_id);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 2);
}

#[test]
fn orphan_segment_without_series_mapping_is_quarantined() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    {
        let db = open_db_without_catalog(&dir);
        db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
        let meta = db.metrics().flush().unwrap().expect("segment file");
        assert!(meta.path.is_file());
    }

    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(!rec.healthy(), "unmapped orphan must degrade health");
    assert_eq!(rec.valid_segments, 0);
    assert!(rec.quarantined_files >= 1);
    assert!(
        rec.issues.iter().any(|i| i.contains("unknown series")),
        "{rec:?}"
    );
    assert_eq!(db.stats().segments, 0);
    assert!(catalog.load_segments().unwrap().is_empty());
    assert!(!corrupt_files(&dir.join("metrics")).is_empty());
}

#[test]
fn corrupt_segment_is_quarantined_and_reported() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let seg_path = {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
        db.flush_metrics().unwrap().expect("segment");
        db.metrics().segments()[0].path.clone()
    };
    let mut bytes = std::fs::read(&seg_path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&seg_path, bytes).unwrap();

    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(!rec.healthy());
    assert!(rec.quarantined_files >= 1);
    assert!(rec.removed_corrupt_rows >= 1);
    assert!(
        !seg_path.exists(),
        "corrupt file must be moved out of the active namespace"
    );
    assert!(!corrupt_files(&dir.join("metrics")).is_empty());
    assert!(catalog.load_segments().unwrap().is_empty());
    assert_eq!(db.stats().segments, 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 0);
    let owner = Owner::Relation(RelationId(1));
    if let Some(sid) = db.metrics().find_series(owner, "rps") {
        assert!(
            db.metrics().range(sid, 0, 5_000).is_ok(),
            "quarantined segment must not surface an IO error from queries"
        );
    }
}

#[test]
fn corrupt_foreign_ncm_is_quarantined_and_reported() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let metrics_dir = dir.join("metrics");
    std::fs::create_dir_all(&metrics_dir).unwrap();
    std::fs::write(metrics_dir.join("foreign.ncm"), b"not a segment").unwrap();

    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, catalog);
    let rec = db.metrics_recovery();
    assert!(!rec.healthy());
    assert_eq!(rec.scanned_files, 1);
    assert!(rec.quarantined_files >= 1);
    assert!(
        rec.issues
            .iter()
            .any(|issue| issue.contains("corrupt or unreadable")),
        "{rec:?}"
    );
    assert_eq!(db.stats().segments, 0);
    assert!(!corrupt_files(&metrics_dir).is_empty());
}

#[test]
fn missing_segment_is_removed_and_reported() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let (seg_path, removed_id) = {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
        db.flush_metrics().unwrap().expect("segment");
        let meta = db.metrics().segments()[0].clone();
        (meta.path, meta.id)
    };
    std::fs::remove_file(&seg_path).unwrap();

    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(!rec.healthy());
    assert_eq!(rec.removed_missing_rows, 1);
    assert!(
        rec.issues.iter().any(|i| i.contains("no segment file")),
        "{rec:?}"
    );
    assert!(catalog.load_segments().unwrap().is_empty());
    assert_eq!(db.stats().segments, 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 0);

    db.ingest_metrics(&[sample(1, "rps", 2_000, 7.0)]).unwrap();
    let meta = db.flush_metrics().unwrap().expect("new segment");
    assert!(
        meta.id > removed_id,
        "missing segment id must not be reused by a later flush"
    );
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
}

#[test]
fn gc_remove_before_failure_preserves_state_and_retries() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    db.flush_metrics().unwrap().expect("segment");
    let seg_path = db.metrics().segments()[0].path.clone();

    failpoints::fail(names::METRICS_GC_REMOVE_BEFORE);
    assert!(db.gc_metrics(2_000).is_err());
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    assert!(seg_path.is_file());
    assert_eq!(catalog.load_segments().unwrap().len(), 1);

    let (removed, bytes) = db.gc_metrics(2_000).unwrap();
    assert_eq!(removed, 1);
    assert!(bytes > 0);
    assert_eq!(db.stats().segments, 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 0);
    assert!(!seg_path.exists());
    assert!(catalog.load_segments().unwrap().is_empty());
}

#[test]
fn gc_remove_after_failure_cleans_memory_and_catalog() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    db.flush_metrics().unwrap().expect("segment");
    let seg_path = db.metrics().segments()[0].path.clone();

    failpoints::fail(names::METRICS_GC_REMOVE_AFTER);
    assert!(db.gc_metrics(2_000).is_err());
    assert_eq!(db.stats().segments, 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 0);
    assert!(!seg_path.exists());
    assert!(
        catalog.load_segments().unwrap().is_empty(),
        "catalog row must be swept even when the after-hook fails"
    );
    assert_eq!(db.gc_metrics(2_000).unwrap(), (0, 0));
}

#[test]
fn gc_catalog_delete_failure_retry_cleans_row() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    db.flush_metrics().unwrap().expect("segment");

    failpoints::fail(names::META_DELETE_SEGMENT_BEFORE);
    assert!(db.gc_metrics(2_000).is_err());
    assert_eq!(db.stats().segments, 0);
    assert_eq!(catalog.load_segments().unwrap().len(), 1);

    assert_eq!(db.gc_metrics(2_000).unwrap(), (0, 0));
    assert!(catalog.load_segments().unwrap().is_empty());
    drop(db);
    let db = open_db(&dir, Arc::clone(&catalog));
    assert!(db.metrics_recovery().healthy());
    assert_eq!(db.stats().segments, 0);
}

#[test]
fn gc_catalog_delete_failure_is_reconciled_on_restart() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    db.flush_metrics().unwrap().expect("segment");
    let seg_path = db.metrics().segments()[0].path.clone();

    failpoints::fail(names::META_DELETE_SEGMENT_BEFORE);
    assert!(db.gc_metrics(2_000).is_err());
    assert_eq!(db.stats().segments, 0);
    assert!(!seg_path.exists());
    assert_eq!(catalog.load_segments().unwrap().len(), 1);
    drop(db);

    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(!rec.healthy(), "dangling GC row must be surfaced");
    assert!(rec.removed_missing_rows >= 1);
    assert!(rec.issues.iter().any(|i| i.contains("no segment file")));
    assert!(catalog.load_segments().unwrap().is_empty());
    assert_eq!(db.stats().segments, 0);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 0);
}

#[test]
fn segment_row_without_series_or_symbols_is_quarantined() {
    for mode in ["series", "symbols"] {
        let _session = session();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        let catalog = Arc::new(MemCatalog::default());
        {
            let db = open_db(&dir, Arc::clone(&catalog));
            db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
            db.flush_metrics().unwrap().expect("segment");
        }
        match mode {
            "series" => catalog.forget_series(1),
            "symbols" => catalog.forget_symbols(),
            _ => unreachable!(),
        }

        let db = open_db(&dir, Arc::clone(&catalog));
        let rec = db.metrics_recovery();
        assert!(!rec.healthy(), "missing {mode} mapping must degrade health");
        assert!(rec.quarantined_files >= 1, "mode={mode}: {rec:?}");
        assert!(rec.removed_corrupt_rows >= 1, "mode={mode}: {rec:?}");
        assert_eq!(db.stats().segments, 0, "mode={mode}");
        assert_eq!(db.stats().series, 0, "mode={mode}");
        assert_eq!(
            db.metrics().series_count(),
            0,
            "mode={mode}: no placeholder Relation(0) series may be invented"
        );
        assert!(catalog.load_segments().unwrap().is_empty(), "mode={mode}");
        assert!(
            !corrupt_files(&dir.join("metrics")).is_empty(),
            "mode={mode}"
        );
    }
}

#[test]
fn catalog_persist_preserves_incomplete_flush_for_startup() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, Arc::clone(&catalog));
    db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
    failpoints::fail(names::META_SAVE_SEGMENT_BEFORE);
    assert!(db.flush_metrics().is_err());
    assert_eq!(db.stats().segments, 0);
    assert_eq!(db.metrics().buffered_points(), 1);
    assert!(catalog.load_segments().unwrap().is_empty());

    db.persist_metric_catalog().unwrap();
    assert!(
        catalog.load_segments().unwrap().is_empty(),
        "catalog.persist only writes metadata; the orphan segment is imported on restart"
    );
    assert!(!db.metrics_dirty());
    drop(db);

    let db = open_db(&dir, catalog);
    let rec = db.metrics_recovery();
    assert!(rec.healthy(), "{rec:?}");
    assert_eq!(rec.imported_orphans, 1);
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
    assert!(db.flush_metrics().unwrap().is_none());
}

#[test]
fn no_catalog_metric_segments_are_reported_not_silently_dropped() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let seg_path = {
        let db = open_db_without_catalog(&dir);
        db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
        db.metrics().flush().unwrap().expect("segment").path
    };
    assert!(seg_path.is_file());

    let db = open_db_without_catalog(&dir);
    let rec = db.metrics_recovery();
    assert!(!rec.healthy());
    assert_eq!(rec.scanned_files, 1);
    assert!(rec.issues.iter().any(|i| i.contains("no metric catalog")));
    assert_eq!(db.stats().segments, 0);
    assert!(
        seg_path.is_file(),
        "without a catalog the file is left intact for operator recovery, not quarantined"
    );
}

#[test]
fn metrics_metadata_failure_crash_recovers_from_sidecar() {
    for hook in [
        names::META_SAVE_SYMBOLS_BEFORE,
        names::META_SAVE_SERIES_BEFORE,
    ] {
        let _session = session();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        let metrics_dir = dir.join("metrics");
        let catalog = Arc::new(MemCatalog::default());
        {
            let db = open_db(&dir, Arc::clone(&catalog));
            db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
            failpoints::fail(hook);
            assert!(db.flush_metrics().is_err(), "hook {hook} must surface");
            assert_eq!(
                db.metrics().buffered_points(),
                1,
                "hook {hook}: buffers stay until publication"
            );
            assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1, "hook {hook}");
            assert_eq!(db.stats().segments, 0, "hook {hook}");
            assert!(catalog.load_segments().unwrap().is_empty(), "hook {hook}");
            assert_eq!(segment_files(&metrics_dir).len(), 1, "hook {hook}");
            assert_eq!(sidecar_files(&metrics_dir).len(), 1, "hook {hook}");
            // Drop without retrying: the next open sees only the file + sidecar.
        }

        let db = open_db(&dir, Arc::clone(&catalog));
        let rec = db.metrics_recovery();
        assert!(
            rec.healthy(),
            "hook {hook}: sidecar must rebuild the missing metadata: {rec:?}"
        );
        assert_eq!(rec.imported_orphans, 1, "hook {hook}");
        assert_eq!(rec.sidecars_recovered, 1, "hook {hook}");
        assert_eq!(rec.valid_segments, 1, "hook {hook}");
        assert_eq!(db.stats().segments, 1, "hook {hook}");
        assert_eq!(db.stats().series, 1, "hook {hook}");
        assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1, "hook {hook}");
        assert_eq!(catalog.load_segments().unwrap().len(), 1, "hook {hook}");
        assert_eq!(catalog.load_series().unwrap().len(), 1, "hook {hook}");
        assert_eq!(
            catalog.load_symbols().unwrap(),
            vec!["rps".to_string()],
            "hook {hook}"
        );
        assert!(sidecar_files(&metrics_dir).is_empty(), "hook {hook}");

        db.ingest_metrics(&[sample(1, "rps", 2_000, 7.0)]).unwrap();
        let meta = db.flush_metrics().unwrap().expect("next segment");
        assert!(
            meta.id > 1,
            "hook {hook}: recovered orphan id must not be reused"
        );
        assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 2, "hook {hook}");
    }
}

#[test]
fn orphan_sidecar_is_removed_and_reported() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let metrics_dir = dir.join("metrics");
    std::fs::create_dir_all(&metrics_dir).unwrap();
    let sidecar_path = metrics_dir.join("seg-0000000001.ncm.sidecar");
    std::fs::write(
        &sidecar_path,
        r#"{"format":1,"segment_id":1,"symbols":["rps"],"series":[]}"#,
    )
    .unwrap();

    let catalog = Arc::new(MemCatalog::default());
    let db = open_db(&dir, catalog);
    let rec = db.metrics_recovery();
    assert!(!rec.healthy());
    assert_eq!(rec.orphan_sidecars_removed, 1);
    assert!(
        rec.issues
            .iter()
            .any(|issue| issue.contains("orphan metric sidecar")),
        "{rec:?}"
    );
    assert!(!sidecar_path.exists());
    assert_eq!(db.stats().segments, 0);
}

#[test]
fn malformed_sidecar_is_reported_without_breaking_valid_segment() {
    let _session = session();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let catalog = Arc::new(MemCatalog::default());
    {
        let db = open_db(&dir, Arc::clone(&catalog));
        db.ingest_metrics(&[sample(1, "rps", 1_000, 42.0)]).unwrap();
        db.flush_metrics().unwrap().expect("segment");
    }
    let metrics_dir = dir.join("metrics");
    let sidecar_path = metrics_dir.join("seg-0000000001.ncm.sidecar");
    std::fs::write(&sidecar_path, b"{not json").unwrap();

    let db = open_db(&dir, Arc::clone(&catalog));
    let rec = db.metrics_recovery();
    assert!(!rec.healthy());
    assert!(
        rec.issues.iter().any(|issue| issue.contains("unreadable")),
        "{rec:?}"
    );
    assert!(!sidecar_path.exists());
    assert_eq!(rec.imported_orphans, 0, "the catalog row was already valid");
    assert_eq!(db.stats().segments, 1);
    assert_eq!(metric_points(&db, 1, "rps", 0, 5_000), 1);
}
