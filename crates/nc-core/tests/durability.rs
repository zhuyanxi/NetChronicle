//! Storage durability and recovery reproductions.
//!
//! The `#[ignore]` tests currently fail against the v0.1.0 engine and track the
//! remediation tasks named in their ignore reason. Run them with:
//!
//! ```text
//! cargo test -p nc-core --features test-failpoints --test durability -- --ignored
//! ```
//!
//! Once the corresponding task is fixed, remove `#[ignore]` and keep the test
//! in the normal feature-gated suite.

mod support;

use std::sync::Arc;

use nc_core::failpoints::{self, names, session};
use nc_core::model::EntityRef;
use nc_core::query::TimeContext;
use support::{entity, open_db, relation, relation_no_autocreate, try_open_db, MemCatalog};

#[test]
#[ignore = "blocked by NC-002: WAL reopen writes at offset 0 and corrupts its header"]
fn restart_then_write_breaks_recovery() {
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
#[ignore = "blocked by NC-003: WAL replay does not restore the kind/relation-type interner"]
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
#[ignore = "blocked by NC-003: symbols introduced after a snapshot are lost during WAL replay"]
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
#[ignore = "blocked by NC-004: batch validation happens after earlier ops were applied"]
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
#[ignore = "blocked by NC-004: a ghost entity can be referenced by WAL and poison recovery"]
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
#[ignore = "blocked by NC-004: apply happens before WAL append, so append failure leaves state"]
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
#[ignore = "blocked by NC-005: truncate failure leaves the commit log permanently detached"]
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
