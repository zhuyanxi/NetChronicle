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

use nc_core::db::Database;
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
