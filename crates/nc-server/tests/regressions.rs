//! Query/API defect reproductions.
//!
//! Each test reproduces a defect tracked by a remediation task. NC-002–NC-011
//! have all been fixed, so these tests are no longer `#[ignore]`d and run as
//! part of the normal suite. To list any future ignored repros:
//!
//! ```text
//! cargo test -p nc-server --test regressions -- --ignored
//! ```

mod support;

use axum::http::StatusCode;
use serde_json::{json, Value};
use support::AppHarness;

async fn post_entities(harness: &AppHarness, entities: Value) {
    let (status, body) = harness
        .post_json("/v1/entities", json!({ "entities": entities }))
        .await;
    assert_eq!(status, StatusCode::OK, "entities failed: {body}");
}

async fn post_relations(harness: &AppHarness, relations: Value) {
    let (status, body) = harness
        .post_json("/v1/relations", json!({ "relations": relations }))
        .await;
    assert_eq!(status, StatusCode::OK, "relations failed: {body}");
}

async fn post_samples(harness: &AppHarness, samples: Value) {
    let (status, body) = harness
        .post_json("/v1/metrics", json!({ "samples": samples }))
        .await;
    assert_eq!(status, StatusCode::OK, "metrics failed: {body}");
}

#[tokio::test]
async fn path_metric_max_depth_returns_consistent_route() {
    let harness = AppHarness::new();
    post_entities(
        &harness,
        json!([
            { "kind": "c", "key": "S", "valid_from": 0, "props": {} },
            { "kind": "c", "key": "A", "valid_from": 0, "props": {} },
            { "kind": "c", "key": "B", "valid_from": 0, "props": {} },
            { "kind": "c", "key": "X", "valid_from": 0, "props": {} },
            { "kind": "c", "key": "D", "valid_from": 0, "props": {} }
        ]),
    )
    .await;
    post_relations(
        &harness,
        json!([
            { "src": {"kind": "c", "key": "S"}, "dst": {"kind": "c", "key": "A"}, "type": "e", "valid_from": 0, "props": {} },
            { "src": {"kind": "c", "key": "A"}, "dst": {"kind": "c", "key": "B"}, "type": "e", "valid_from": 0, "props": {} },
            { "src": {"kind": "c", "key": "B"}, "dst": {"kind": "c", "key": "X"}, "type": "e", "valid_from": 0, "props": {} },
            { "src": {"kind": "c", "key": "S"}, "dst": {"kind": "c", "key": "X"}, "type": "e", "valid_from": 0, "props": {} },
            { "src": {"kind": "c", "key": "X"}, "dst": {"kind": "c", "key": "D"}, "type": "e", "valid_from": 0, "props": {} }
        ]),
    )
    .await;
    // S->A->B->X costs 3 but needs 4 hops; S->X costs 10 and X->D costs 1, so
    // the only route within max_depth=3 is S->X->D (2 hops, cost 11).
    post_samples(
        &harness,
        json!([
            { "src": {"kind": "c", "key": "S"}, "dst": {"kind": "c", "key": "A"}, "type": "e", "ts": 1000, "metrics": {"w": 1.0} },
            { "src": {"kind": "c", "key": "A"}, "dst": {"kind": "c", "key": "B"}, "type": "e", "ts": 1000, "metrics": {"w": 1.0} },
            { "src": {"kind": "c", "key": "B"}, "dst": {"kind": "c", "key": "X"}, "type": "e", "ts": 1000, "metrics": {"w": 1.0} },
            { "src": {"kind": "c", "key": "S"}, "dst": {"kind": "c", "key": "X"}, "type": "e", "ts": 1000, "metrics": {"w": 10.0} },
            { "src": {"kind": "c", "key": "X"}, "dst": {"kind": "c", "key": "D"}, "type": "e", "ts": 1000, "metrics": {"w": 1.0} }
        ]),
    )
    .await;

    let (status, path) = harness
        .post_json(
            "/v1/query/path",
            json!({
                "src": {"kind": "c", "key": "S"},
                "dst": {"kind": "c", "key": "D"},
                "at": 5000,
                "window": {"from": 0, "to": 10000},
                "max_depth": 3,
                "weight": "metric",
                "metric": "w",
                "agg": "avg"
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "path failed: {path}");
    assert_eq!(path["found"], true, "path must be found: {path}");
    assert_eq!(path["hops"], 2, "only S->X->D fits max_depth=3: {path}");
    assert_eq!(
        path["cost"], 11.0,
        "cost must be the S->X->D weight sum: {path}"
    );
    let nodes = path["nodes"].as_array().expect("nodes array");
    let edges = path["edges"].as_array().expect("edges array");
    assert_eq!(nodes.len(), 3, "2-hop path must expose 3 nodes: {path}");
    assert_eq!(edges.len(), 2, "2-hop path must expose 2 edges: {path}");
    assert_eq!(
        nodes.len(),
        path["hops"].as_u64().unwrap() as usize + 1,
        "nodes and hops disagree: {path}"
    );
}

#[tokio::test]
async fn changes_feed_pagination_does_not_drop_commit_siblings() {
    let harness = AppHarness::new();
    post_entities(
        &harness,
        json!([
            { "kind": "c", "key": "a", "valid_from": 0, "props": {} },
            { "kind": "c", "key": "b", "valid_from": 0, "props": {} },
            { "kind": "c", "key": "d", "valid_from": 0, "props": {} }
        ]),
    )
    .await;

    let (status, first) = harness.get("/v1/changes?since=0&limit=2").await;
    assert_eq!(status, StatusCode::OK, "changes failed: {first}");
    let mut ids: Vec<u64> = first["changes"]
        .as_array()
        .expect("changes array")
        .iter()
        .map(|change| change["id"].as_u64().expect("change id"))
        .collect();
    assert_eq!(first["count"], 2, "{first}");
    assert_eq!(first["has_more"], true, "one sibling remains: {first}");
    assert_eq!(first["gap"], false, "{first}");
    assert_eq!(first["oldest_cursor"], "0", "{first}");
    assert_eq!(
        first["next_cursor"], "1.1",
        "cursor must point inside the cut commit: {first}"
    );
    let mut cursor = first["next_cursor"]
        .as_str()
        .expect("next_cursor")
        .to_string();

    for _ in 0..4 {
        if ids.len() >= 3 {
            break;
        }
        let (status, page) = harness
            .get(&format!("/v1/changes?cursor={cursor}&limit=2"))
            .await;
        assert_eq!(status, StatusCode::OK, "changes page failed: {page}");
        let changes = page["changes"].as_array().expect("changes array");
        if changes.is_empty() {
            break;
        }
        for change in changes {
            ids.push(change["id"].as_u64().expect("change id"));
        }
        assert_eq!(page["gap"], false, "no ring overflow in this test: {page}");
        let next = page["next_cursor"]
            .as_str()
            .expect("next_cursor")
            .to_string();
        if next == cursor {
            break;
        }
        cursor = next;
    }

    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids.len(),
        3,
        "pagination must return all three events from the same commit, got {ids:?}"
    );

    // Following the cursor to the end yields the commit boundary and an empty
    // final page whose next_cursor is stable (never another silently-dropped
    // sibling).
    let (status, tail) = harness
        .get(&format!("/v1/changes?cursor={cursor}&limit=2"))
        .await;
    assert_eq!(status, StatusCode::OK, "{tail}");
    assert_eq!(tail["count"], 0, "{tail}");
    assert_eq!(tail["has_more"], false, "{tail}");
    assert_eq!(tail["gap"], false, "{tail}");
    assert_eq!(tail["next_cursor"], "1", "{tail}");
}

#[tokio::test]
async fn during_hides_edge_after_endpoint_death() {
    let harness = AppHarness::new();
    post_entities(
        &harness,
        json!([
            { "kind": "c", "key": "A", "valid_from": 1000, "props": {} },
            { "kind": "c", "key": "B", "valid_from": 1000, "props": {} }
        ]),
    )
    .await;
    // A disappears at 2000 before the late edge is recorded for 1500.
    post_entities(
        &harness,
        json!([
            { "kind": "c", "key": "A", "valid_from": 2000, "op": "delete" }
        ]),
    )
    .await;
    post_relations(
        &harness,
        json!([
            { "src": {"kind": "c", "key": "A"}, "dst": {"kind": "c", "key": "B"}, "type": "e", "valid_from": 1500, "props": {} }
        ]),
    )
    .await;

    let (status, as_of) = harness.get("/v1/graph/as-of?t=2500").await;
    assert_eq!(status, StatusCode::OK, "as-of failed: {as_of}");
    assert_eq!(as_of["edge_count"], 0, "AS OF must hide the edge: {as_of}");

    let (status, during) = harness.get("/v1/graph/during?from=2500&to=3000").await;
    assert_eq!(status, StatusCode::OK, "during failed: {during}");
    assert_eq!(
        during["edge_count"], 0,
        "DURING must not return an edge whose endpoint is dead throughout the window: {during}"
    );
}

#[tokio::test]
async fn during_uses_corrected_props_for_same_valid_from() {
    let harness = AppHarness::new();
    post_entities(
        &harness,
        json!([
            { "kind": "c", "key": "C", "valid_from": 1000, "props": {"v": "old"} }
        ]),
    )
    .await;
    post_entities(
        &harness,
        json!([
            { "kind": "c", "key": "C", "valid_from": 1000, "props": {"v": "new"} }
        ]),
    )
    .await;

    let (status, during) = harness.get("/v1/graph/during?from=900&to=2000").await;
    assert_eq!(status, StatusCode::OK, "during failed: {during}");
    let node = during["nodes"]
        .as_array()
        .expect("nodes array")
        .iter()
        .find(|node| node["key"] == "C")
        .expect("C must exist during the window");
    assert_eq!(
        node["props"]["v"], "new",
        "DURING must reflect the correction, not the zero-length predecessor: {during}"
    );

    let (status, history) = harness.get("/v1/entities/c/C/history?from=0&to=2000").await;
    assert_eq!(status, StatusCode::OK, "history failed: {history}");
    for version in history["versions"].as_array().expect("versions array") {
        if version["present"] == true {
            let from = version["valid_from"].as_i64().expect("valid_from");
            let to = version["valid_to"].as_i64();
            assert!(
                to.is_none_or(|to| to > from),
                "present version must have positive length: {version}"
            );
        }
    }
}
