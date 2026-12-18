//! HTTP level tests driven through tower's oneshot adapter: no socket, no port.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use nc_core::db::Catalog;
use nc_core::metrics::store::{MetricSample, Owner};
use nc_core::RelationId;
use nc_server::api::router;
use nc_server::config::ServerConfig;
use nc_server::demo::{BASE, STEP};
use nc_server::state::AppState;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Harness {
    app: axum::Router,
    state: Arc<AppState>,
}

fn harness() -> (tempfile::TempDir, Harness) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        data_dir: dir.path().join("data"),
        workers: false,
        ..ServerConfig::default()
    };
    let state = AppState::open(cfg).unwrap();
    let app = router(state.clone());
    (dir, Harness { app, state })
}

async fn call(h: &Harness, req: Request<Body>) -> (StatusCode, Value) {
    let resp = h.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let value: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

async fn post(h: &Harness, path: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    call(h, req).await
}

async fn get(h: &Harness, path: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("GET")
        .uri(path)
        .body(Body::empty())
        .unwrap();
    call(h, req).await
}

fn entities_body(items: Value) -> Value {
    json!({ "entities": items })
}

fn relations_body(items: Value) -> Value {
    json!({ "relations": items })
}

#[tokio::test]
async fn health_and_capabilities() {
    let (_d, h) = harness();
    let (s, v) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["status"], "ok");
    assert_eq!(v["metadata_ok"], true);
    assert_eq!(v["metrics_ok"], true);
    assert_eq!(v["metrics_reconciliation"]["healthy"], true);
    assert_eq!(v["metrics_reconciliation"]["valid_segments"], 0);
    assert_eq!(v["warnings"].as_array().unwrap().len(), 0);

    let (s, v) = get(&h, "/v1/capabilities").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["interval_semantics"], "half_open");
    assert_eq!(v["time_unit"], "microseconds_since_epoch");
}

#[tokio::test]
async fn corrupt_metric_segment_degrades_health_but_keeps_queries_healthy() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let cfg = ServerConfig {
        data_dir: data_dir.clone(),
        workers: false,
        ..ServerConfig::default()
    };
    let seg_path = {
        let state = AppState::open(cfg.clone()).unwrap();
        state
            .db
            .ingest_metrics(&[MetricSample {
                owner: Owner::Relation(RelationId(1)),
                metric: "rps".into(),
                ts: 1_000,
                value: 42.0,
            }])
            .unwrap();
        state.db.flush_metrics().unwrap().expect("segment");
        state.db.metrics().segments()[0].path.clone()
    };
    let mut bytes = std::fs::read(&seg_path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&seg_path, bytes).unwrap();

    let state = AppState::open(cfg).expect("startup must quarantine, not crash");
    let app = router(state.clone());
    let h = Harness { app, state };
    let (s, v) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["status"], "degraded");
    assert_eq!(v["metadata_ok"], true);
    assert_eq!(v["metrics_ok"], false);
    assert_eq!(v["metrics_reconciliation"]["healthy"], false);
    assert!(
        v["metrics_reconciliation"]["quarantined_files"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert!(
        v["metrics_reconciliation"]["removed_corrupt_rows"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert!(!v["warnings"].as_array().unwrap().is_empty());

    let (s, stats) = get(&h, "/v1/stats").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(stats["metrics"]["segments"], 0);
    assert_eq!(stats["metrics"]["series"], 1);
    let (s, m) = get(&h, "/v1/relations/1/metrics?name=rps&from=0&to=5000").await;
    assert_eq!(s, StatusCode::OK, "queries must not fail with 503: {m}");
    assert!(m["summary"].is_null());
    assert_eq!(m["series"]["points"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn orphan_metric_segment_is_imported_and_reported_healthy() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let cfg = ServerConfig {
        data_dir: data_dir.clone(),
        workers: false,
        ..ServerConfig::default()
    };
    {
        let state = AppState::open(cfg.clone()).unwrap();
        state
            .db
            .ingest_metrics(&[MetricSample {
                owner: Owner::Relation(RelationId(1)),
                metric: "rps".into(),
                ts: 1_000,
                value: 42.0,
            }])
            .unwrap();
        state.db.flush_metrics().unwrap().expect("segment");
        let meta = state.db.metrics().segments()[0].clone();
        // Simulate a crash after the segment file + series rows were durable
        // but before the segment row was written.
        state.meta.delete_segment(meta.id).unwrap();
    }

    let state = AppState::open(cfg).expect("startup must import the orphan");
    let rec = state.db.metrics_recovery();
    assert!(rec.healthy(), "{rec:?}");
    assert_eq!(rec.imported_orphans, 1);
    assert_eq!(rec.valid_segments, 1);
    let app = router(state.clone());
    let h = Harness { app, state };
    let (s, health) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(health["status"], "ok");
    assert_eq!(health["metrics_ok"], true);
    assert_eq!(health["metrics_reconciliation"]["imported_orphans"], 1);
    assert_eq!(health["warnings"].as_array().unwrap().len(), 0);
    let (s, stats) = get(&h, "/v1/stats").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(stats["metrics"]["segments"], 1);
    assert_eq!(stats["metrics"]["series"], 1);
    let (s, m) = get(&h, "/v1/relations/1/metrics?name=rps&from=0&to=5000").await;
    assert_eq!(s, StatusCode::OK, "{m}");
    assert_eq!(m["summary"]["count"], 1);
    assert_eq!(m["series"]["points"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn swagger_ui_and_openapi_are_served() {
    let (_d, h) = harness();
    let redirect = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/swagger")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(redirect.status(), StatusCode::SEE_OTHER);
    assert_eq!(redirect.headers()["location"], "/swagger/");

    let page = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/swagger/")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = page.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&html).contains("Swagger UI"));

    let (status, spec) = get(&h, "/api-doc/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(spec["info"]["title"], "NetChronicle API");
    assert!(spec["paths"]["/v1/health"]["get"].is_object());
    assert_eq!(spec["servers"][0]["url"], "/");

    let operations = [
        ("/v1/health", "get"),
        ("/v1/stats", "get"),
        ("/v1/capabilities", "get"),
        ("/v1/jobs", "get"),
        ("/v1/jobs/{name}", "get"),
        ("/v1/jobs/{name}/run", "post"),
        ("/v1/entities", "post"),
        ("/v1/relations", "post"),
        ("/v1/metrics", "post"),
        ("/v1/graph/as-of", "get"),
        ("/v1/graph/during", "get"),
        ("/v1/graph/diff", "get"),
        ("/v1/query/traverse", "post"),
        ("/v1/query/path", "post"),
        ("/v1/entities/{kind}/{key}/history", "get"),
        ("/v1/relations/{rel_id}/metrics", "get"),
        ("/v1/changes", "get"),
    ];
    for (path, method) in operations {
        assert!(
            spec["paths"][path][method].is_object(),
            "missing OpenAPI operation: {method} {path}"
        );
    }
    assert_eq!(
        spec["paths"]["/v1/entities"]["post"]["requestBody"]["content"]["application/json"]
            ["example"]["entities"][0]["kind"],
        "container"
    );
    assert!(
        spec["paths"]["/v1/metrics"]["post"]["requestBody"]["content"]["application/json"]
            ["example"]["series"]
            .is_array()
    );
}

#[tokio::test]
async fn unknown_route_is_a_structured_404() {
    let (_d, h) = harness();
    let (s, v) = get(&h, "/v1/nope").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["error"]["code"], "route_not_found");
}

#[tokio::test]
async fn write_then_query_roundtrip() {
    let (_d, h) = harness();

    let (s, v) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1_000, "props": { "pod": "api" } },
            { "kind": "container", "key": "b", "valid_from": 1_000, "props": { "pod": "api" } }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["new_entities"], 2);
    assert_eq!(v["commit_seq"], 1);

    let (s, v) = post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
              "type": "calls", "valid_from": 1_000, "props": {"protocol": "TCP"} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["new_relations"], 1);

    let (s, v) = get(&h, "/v1/graph/as-of?t=1500").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["node_count"], 2);
    assert_eq!(v["edge_count"], 1);
    assert_eq!(v["nodes"][0]["props"]["pod"], "api");

    let (s, v) = get(&h, "/v1/stats").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["graph"]["entities"], 2);
    assert_eq!(v["graph"]["relations"], 1);
}

#[tokio::test]
async fn delete_closes_edges_and_timeline() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "b", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
              "type": "calls", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    // b disappears at 2000; the edge must disappear with it.
    let (s, v) = post(
        &h,
        "/v1/entities",
        entities_body(
            json!([{ "kind": "container", "key": "b", "valid_from": 2_000, "op": "delete" }]),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let (_, v) = get(&h, "/v1/graph/as-of?t=1500").await;
    assert_eq!(v["edge_count"], 1);
    let (_, v) = get(&h, "/v1/graph/as-of?t=2500").await;
    assert_eq!(v["node_count"], 1);
    assert_eq!(v["edge_count"], 0);

    let (_, v) = get(&h, "/v1/graph/diff?t1=1500&t2=2500").await;
    assert_eq!(v["summary"]["nodes_removed"], 1);
    assert_eq!(v["summary"]["edges_removed"], 1);
}

#[tokio::test]
async fn during_window() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "b", "valid_from": 5_000, "props": {} }
        ])),
    )
    .await;

    let (s, v) = get(&h, "/v1/graph/during?from=4000&to=8000").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // a is open ended, so both overlap the window; b only exists from 5000 on.
    assert_eq!(v["node_count"], 2);

    let (s, v) = get(&h, "/v1/graph/during?from=2000&to=4000").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["node_count"], 1, "only a existed inside that window");

    let (s, v) = get(&h, "/v1/graph/during?from=8000&to=4000").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"]["code"], "invalid_argument");
}

#[tokio::test]
async fn during_filters_edges_by_endpoint_liveness_and_window_boundaries() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1_000, "props": { "v": "a1" } },
            { "kind": "container", "key": "b", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "c", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 2_000, "op": "delete" }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 3_000, "props": { "v": "a2" } }
        ])),
    )
    .await;
    // Late-written open-ended relation: its chain has no closing marker, so
    // DURING must bound it by endpoint lifetime: [1500,2000) and [3000,∞).
    post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
              "type": "e", "valid_from": 1_500, "props": { "late": "yes" } }
        ])),
    )
    .await;

    let (s, v) = get(&h, "/v1/graph/during?from=1900&to=2100").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["node_count"], 3, "{v}");
    assert_eq!(v["edge_count"], 1, "{v}");
    let node_a = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["key"] == "a")
        .expect("A node");
    assert_eq!(node_a["valid_from"], 1_000);
    assert_eq!(node_a["valid_to"], 2_000);
    assert_eq!(node_a["props"]["v"], "a1");
    let edge = &v["edges"][0];
    assert_eq!(edge["valid_from"], 1_500);
    assert_eq!(edge["valid_to"], 2_000, "edge is bounded by A's death: {v}");
    assert_eq!(edge["props"]["late"], "yes");

    // A is absent throughout [2000,3000), so neither the node nor its edge
    // appears. The same holds for windows ending exactly at A's restart.
    for (from, to) in [(2_000, 3_000), (2_000, 2_001), (2_900, 3_000)] {
        let (s, v) = get(&h, &format!("/v1/graph/during?from={from}&to={to}")).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["node_count"], 2, "[{from},{to}): {v}");
        assert_eq!(v["edge_count"], 0, "[{from},{to}): {v}");
    }

    // A restarts at 3000; the relation's second effective interval is [3000,∞).
    let (s, v) = get(&h, "/v1/graph/during?from=3100&to=3500").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["node_count"], 3, "{v}");
    assert_eq!(v["edge_count"], 1, "{v}");
    let node_a = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["key"] == "a")
        .expect("A restarted");
    assert_eq!(node_a["valid_from"], 3_000);
    assert!(node_a["valid_to"].is_null());
    assert_eq!(node_a["props"]["v"], "a2");
    let edge = &v["edges"][0];
    assert_eq!(edge["valid_from"], 3_000);
    assert!(edge["valid_to"].is_null());

    // Half-open boundary overlap: [1500, 2000) overlaps the effective interval.
    let (s, v) = get(&h, "/v1/graph/during?from=1500&to=2000").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["edge_count"], 1, "{v}");
    let edge = &v["edges"][0];
    assert_eq!(edge["valid_from"], 1_500);
    assert_eq!(edge["valid_to"], 2_000);
    let node_a = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["key"] == "a")
        .expect("A node");
    assert_eq!(node_a["valid_from"], 1_000);
    assert_eq!(node_a["valid_to"], 2_000);
}

#[tokio::test]
async fn during_and_diff_accept_tx_and_report_the_belief() {
    let (_d, h) = harness();
    // Commit 1: A/B live from 500, C appears at 1000 with phase=old.
    let (s, entities) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "A", "valid_from": 500, "props": {} },
            { "kind": "container", "key": "B", "valid_from": 500, "props": {} },
            { "kind": "container", "key": "C", "valid_from": 1_000, "props": { "phase": "old" } }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{entities}");
    let entity_ids: Vec<u64> = entities["entity_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect();
    let c_id = entity_ids[2];
    let b_id = entity_ids[1];
    // Commit 2: A->B from 1000 with state=old.
    let (s, relations) = post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "valid_from": 1_000, "props": { "state": "old" } }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{relations}");
    let rel_id = relations["relation_ids"][0].as_u64().unwrap();
    // Commit 3: C changes at 2000.
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "C", "valid_from": 2_000, "props": { "phase": "new" } }
        ])),
    )
    .await;
    // Commit 4: A->B changes at 2000.
    post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "valid_from": 2_000, "props": { "state": "new" } }
        ])),
    )
    .await;
    // Commit 5: B disappears at 3000, closing A->B with it.
    let (s, v) = post(
        &h,
        "/v1/entities",
        entities_body(
            json!([{ "kind": "container", "key": "B", "valid_from": 3_000, "op": "delete" }]),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(h.state.db.stats().commit_seq, 5);

    let during = |tx: &str| format!("/v1/graph/during?from=2200&to=2600&tx={tx}");
    // tx=1 (commit 1 only): nodes exist, the relation does not; tx is echoed.
    let (s, v) = get(&h, &during("1")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tx"], 1, "{v}");
    assert_eq!(v["node_count"], 3, "{v}");
    assert_eq!(v["edge_count"], 0, "{v}");
    let c = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == c_id)
        .unwrap();
    assert_eq!(c["props"]["phase"], "old", "{v}");
    assert_eq!(c["valid_from"], 1_000);
    assert!(c["valid_to"].is_null(), "{v}");

    // tx=2 adds the relation, still with its pre-update props; C is old.
    let (s, v) = get(&h, &during("2")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tx"], 2);
    assert_eq!(v["node_count"], 3);
    assert_eq!(v["edge_count"], 1, "{v}");
    let edge = &v["edges"][0];
    assert_eq!(edge["id"], rel_id);
    assert_eq!(edge["props"]["state"], "old", "{v}");
    assert_eq!(edge["valid_from"], 1_000);
    assert!(edge["valid_to"].is_null(), "{v}");

    // tx=3: C's 2000 update is visible, the relation update is not yet.
    let (s, v) = get(&h, &during("3")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tx"], 3);
    let c = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == c_id)
        .unwrap();
    assert_eq!(c["props"]["phase"], "new", "{v}");
    assert_eq!(c["valid_from"], 2_000);
    assert_eq!(v["edges"][0]["props"]["state"], "old", "{v}");

    // tx=4: both 2000 updates are visible; the 3000 deletion is not.
    let (s, v) = get(&h, &during("4")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tx"], 4);
    assert_eq!(v["edge_count"], 1);
    let edge = &v["edges"][0];
    assert_eq!(edge["props"]["state"], "new", "{v}");
    assert_eq!(edge["valid_from"], 2_000);
    assert!(edge["valid_to"].is_null(), "{v}");
    assert_eq!(v["node_count"], 3);

    // tx=5 (latest): B's deletion bounds A->B's effective interval at 3000.
    let (s, v) = get(&h, &during("5")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tx"], 5);
    assert_eq!(v["node_count"], 3);
    assert_eq!(v["edge_count"], 1);
    assert_eq!(v["edges"][0]["valid_from"], 2_000);
    assert_eq!(v["edges"][0]["valid_to"], 3_000, "{v}");
    let b = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == b_id)
        .unwrap();
    assert_eq!(b["valid_from"], 500);
    assert_eq!(b["valid_to"], 3_000, "{v}");

    // tx=0 is before the first commit: nothing existed in that belief.
    let (s, v) = get(&h, &during("0")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["node_count"], 0);
    assert_eq!(v["edge_count"], 0);
    // Latest (no tx) agrees with tx=5 and reports tx: null.
    let (s, latest) = get(&h, "/v1/graph/during?from=2200&to=2600").await;
    assert_eq!(s, StatusCode::OK, "{latest}");
    assert!(latest["tx"].is_null());
    assert_eq!(latest["edge_count"], 1);
    assert_eq!(latest["edges"][0]["valid_to"], 3_000);

    let diff = |tx: &str| format!("/v1/graph/diff?t1=1500&t2=3500&tx={tx}");
    // tx=1 / tx=2 hide the 2000 updates and the 3000 deletion: no changes.
    for tx in ["1", "2"] {
        let (s, v) = get(&h, &diff(tx)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["tx"], tx.parse::<u64>().unwrap(), "{v}");
        let summary = &v["summary"];
        assert_eq!(summary["nodes_added"], 0, "tx {tx}: {v}");
        assert_eq!(summary["nodes_removed"], 0, "tx {tx}: {v}");
        assert_eq!(summary["nodes_changed"], 0, "tx {tx}: {v}");
        assert_eq!(summary["edges_added"], 0, "tx {tx}: {v}");
        assert_eq!(summary["edges_removed"], 0, "tx {tx}: {v}");
        assert_eq!(summary["edges_changed"], 0, "tx {tx}: {v}");
    }
    // tx=3 sees C's update only (the relation update is commit 4).
    let (s, v) = get(&h, &diff("3")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tx"], 3);
    assert_eq!(v["summary"]["nodes_changed"], 1, "{v}");
    assert_eq!(v["summary"]["edges_changed"], 0, "{v}");
    assert_eq!(v["summary"]["nodes_removed"], 0, "{v}");
    // tx=4 sees both 2000 updates, still not the deletion.
    let (s, v) = get(&h, &diff("4")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tx"], 4);
    assert_eq!(v["summary"]["nodes_changed"], 1, "{v}");
    assert_eq!(v["summary"]["edges_changed"], 1, "{v}");
    assert_eq!(v["summary"]["nodes_removed"], 0, "{v}");
    assert_eq!(v["summary"]["edges_removed"], 0, "{v}");
    // tx=5: B removed and A->B removed at t2; C still changed.
    let (s, v) = get(&h, &diff("5")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tx"], 5);
    assert_eq!(v["summary"]["nodes_removed"], 1, "{v}");
    assert_eq!(v["summary"]["nodes_changed"], 1, "{v}");
    assert_eq!(v["summary"]["edges_removed"], 1, "{v}");
    assert_eq!(v["summary"]["edges_changed"], 0, "{v}");
    let removed_node = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == b_id)
        .expect("B reported removed");
    assert_eq!(removed_node["present_before"], true);
    assert_eq!(removed_node["present_after"], false);
    let removed_edge = v["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == rel_id)
        .expect("A->B reported removed");
    assert_eq!(removed_edge["present_before"], true);
    assert_eq!(removed_edge["present_after"], false);

    // Latest (no tx) agrees with tx=5 and reports tx: null.
    let (s, latest) = get(&h, "/v1/graph/diff?t1=1500&t2=3500").await;
    assert_eq!(s, StatusCode::OK, "{latest}");
    assert!(latest["tx"].is_null());
    assert_eq!(latest["summary"]["nodes_removed"], 1);
    assert_eq!(latest["summary"]["edges_removed"], 1);
}

#[tokio::test]
async fn tx_filters_topology_but_metric_values_stay_latest_wins() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "A", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "B", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    let (s, relations) = post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "valid_from": 1_000, "props": { "state": "old" } }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{relations}");
    let rel_id = relations["relation_ids"][0].as_u64().unwrap();

    // Sample 1 is ingested while commit 2 is the latest belief.
    let (s, v) = post(
        &h,
        "/v1/metrics",
        json!({ "samples": [
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "ts": 1_000, "metrics": { "rps": 10.0 } }
        ]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        h.state.db.stats().commit_seq,
        2,
        "metrics do not create a commit"
    );

    // Commit 3 updates the relation props at valid time 2000. Metrics still do
    // not advance commit_seq.
    post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "valid_from": 2_000, "props": { "state": "new" } }
        ])),
    )
    .await;
    let (s, v) = post(
        &h,
        "/v1/metrics",
        json!({ "samples": [
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "ts": 1_500, "metrics": { "rps": 100.0 } }
        ]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        h.state.db.stats().commit_seq,
        3,
        "post-commit-3 sample must not advance topology to commit 4"
    );

    // AS OF at 2500 under the old belief (tx=2): topology and props are the
    // old version, but the metric overlay aggregates ALL currently stored
    // samples in [1000, 3000), including the one ingested after commit 3.
    let (s, tx2) = get(
        &h,
        "/v1/graph/as-of?t=2500&tx=2&metrics=true&from=1000&to=3000",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{tx2}");
    assert_eq!(tx2["tx"], 2);
    assert_eq!(tx2["edge_count"], 1, "{tx2}");
    let edge = &tx2["edges"][0];
    assert_eq!(edge["id"], rel_id);
    assert_eq!(edge["props"]["state"], "old", "{tx2}");
    assert_eq!(edge["valid_from"], 1_000);
    assert!(edge["valid_to"].is_null(), "{tx2}");
    assert_eq!(
        edge["metrics"]["rps.avg"].as_f64(),
        Some(55.0),
        "tx=2 overlay must still include sample 100.0@1500 ingested after commit 3: {tx2}"
    );
    assert_eq!(edge["metrics"]["rps.max"].as_f64(), Some(100.0));

    // The same instant under tx=3 resolves the new relation version; the
    // metric overlay is identical because metrics have no transaction time.
    let (s, tx3) = get(
        &h,
        "/v1/graph/as-of?t=2500&tx=3&metrics=true&from=1000&to=3000",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{tx3}");
    assert_eq!(tx3["tx"], 3);
    let edge3 = &tx3["edges"][0];
    assert_eq!(edge3["props"]["state"], "new", "{tx3}");
    assert_eq!(edge3["valid_from"], 2_000);
    assert_eq!(edge3["metrics"]["rps.avg"].as_f64(), Some(55.0), "{tx3}");
    assert_eq!(
        tx2["edges"][0]["metrics"], tx3["edges"][0]["metrics"],
        "tx changes topology but never the metric aggregate"
    );

    // tx=1 predates the relation commit: topology has no edge to overlay.
    let (s, tx1) = get(
        &h,
        "/v1/graph/as-of?t=2500&tx=1&metrics=true&from=1000&to=3000",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{tx1}");
    assert_eq!(tx1["node_count"], 2, "{tx1}");
    assert_eq!(tx1["edge_count"], 0, "{tx1}");

    // The metrics endpoint has no transaction-time parameter and always
    // returns the latest-wins series/summary for the requested valid window.
    let (s, raw) = get(
        &h,
        &format!("/v1/relations/{rel_id}/metrics?name=rps&from=1000&to=3000"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{raw}");
    assert_eq!(raw["summary"]["count"], 2);
    assert_eq!(raw["summary"]["avg"].as_f64(), Some(55.0));
    assert!(raw.get("tx").is_none(), "metrics response has no tx field");

    // TRAVERSE with tx=2 uses the old topology (edge exists) and the latest
    // metric samples (avg 55 >= 50 passes). tx=1 cannot cross the edge; tx=3
    // sees the new relation version and the same metric samples.
    let walk_body = |tx: u64| {
        json!({
            "start": [{ "kind": "container", "key": "A" }],
            "at": 2_500,
            "window": { "from": 1_000, "to": 3_000 },
            "tx": tx,
            "max_depth": 2,
            "metric": { "name": "rps", "agg": "avg", "op": ">=", "value": 50.0 }
        })
    };
    let (s, walk2) = post(&h, "/v1/query/traverse", walk_body(2)).await;
    assert_eq!(s, StatusCode::OK, "{walk2}");
    assert_eq!(walk2["tx"], 2);
    assert_eq!(walk2["nodes"].as_array().unwrap().len(), 2, "{walk2}");
    assert_eq!(walk2["edges"], json!([rel_id]), "{walk2}");
    let (s, walk1) = post(&h, "/v1/query/traverse", walk_body(1)).await;
    assert_eq!(s, StatusCode::OK, "{walk1}");
    assert_eq!(walk1["tx"], 1);
    assert_eq!(
        walk1["nodes"].as_array().unwrap().len(),
        1,
        "tx=1 cannot see the commit-2 relation: {walk1}"
    );
    assert!(walk1["edges"].as_array().unwrap().is_empty(), "{walk1}");
    let (s, walk3) = post(&h, "/v1/query/traverse", walk_body(3)).await;
    assert_eq!(s, StatusCode::OK, "{walk3}");
    assert_eq!(walk3["tx"], 3);
    assert_eq!(walk3["nodes"].as_array().unwrap().len(), 2, "{walk3}");
    assert_eq!(walk3["edges"], json!([rel_id]), "{walk3}");

    // PATH with metric weighting and tx=2: old topology, latest-wins metric
    // cost (55.0, not the pre-commit-3 average of 10.0). tx=1 has no route.
    let path_body = |tx: u64| {
        json!({
            "src": { "kind": "container", "key": "A" },
            "dst": { "kind": "container", "key": "B" },
            "at": 2_500,
            "window": { "from": 1_000, "to": 3_000 },
            "tx": tx,
            "max_depth": 2,
            "weight": "metric",
            "metric": "rps",
            "agg": "avg"
        })
    };
    let (s, path2) = post(&h, "/v1/query/path", path_body(2)).await;
    assert_eq!(s, StatusCode::OK, "{path2}");
    assert_eq!(path2["tx"], 2);
    assert_eq!(path2["found"], true, "{path2}");
    assert_eq!(path2["hops"], 1);
    assert_eq!(path2["cost"].as_f64(), Some(55.0), "{path2}");
    assert_eq!(path2["edges"], json!([rel_id]));
    let (s, path1) = post(&h, "/v1/query/path", path_body(1)).await;
    assert_eq!(s, StatusCode::OK, "{path1}");
    assert_eq!(path1["tx"], 1);
    assert_eq!(path1["found"], false, "{path1}");
    let (s, path3) = post(&h, "/v1/query/path", path_body(3)).await;
    assert_eq!(s, StatusCode::OK, "{path3}");
    assert_eq!(path3["found"], true);
    assert_eq!(path3["cost"].as_f64(), Some(55.0), "{path3}");
}

#[tokio::test]
async fn metrics_point_and_columnar_forms() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "b", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
              "type": "calls", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;

    let rel_id = {
        let g = h.state.db.graph();
        let a = g
            .entity_id(&nc_core::model::EntityRef::new("container", "a"))
            .unwrap();
        let b = g
            .entity_id(&nc_core::model::EntityRef::new("container", "b"))
            .unwrap();
        g.relation_id(a, b, "calls").unwrap().0
    };

    let (s, v) = post(
        &h,
        "/v1/metrics",
        json!({
            "samples": [
                { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
                  "type": "calls", "ts": 1_000, "metrics": { "rps": 10.0, "latency_p99": 2.0 } },
                { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
                  "type": "calls", "ts": 1_030, "metrics": { "rps": 20.0 } }
            ],
            "series": [
                { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
                  "type": "calls", "start": 1_060, "step_us": 30,
                  "metrics": { "rps": [30.0, 40.0, 50.0] } }
            ]
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // 3 point samples carrying 3 metric values, plus 3 columnar values.
    assert_eq!(v["accepted"], 6);
    assert_eq!(v["skipped_unknown_relations"], 0);

    let (s, v) = get(
        &h,
        &format!("/v1/relations/{rel_id}/metrics?name=rps&from=0&to=99999"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["summary"]["count"], 5);
    assert_eq!(v["summary"]["max"], 50.0);
    assert_eq!(v["series"]["points"].as_array().unwrap().len(), 5);

    let (s, v) = get(
        &h,
        &format!("/v1/relations/{rel_id}/metrics?name=rps&from=0&to=99999&step=60"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["series"]["resolution"], "step");

    let (s, v) = get(
        &h,
        &format!("/v1/relations/{rel_id}/metrics?name=absent&from=0&to=99999"),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["error"]["code"], "not_found");
}

#[tokio::test]
async fn unknown_relation_metrics_are_reported_not_dropped() {
    let (_d, h) = harness();
    let (s, v) = post(&h, "/v1/metrics", json!({
        "samples": [
            { "src": {"kind":"container","key":"ghost"}, "dst": {"kind":"container","key":"ghost2"},
              "type": "calls", "ts": 1_000, "metrics": { "rps": 1.0 } }
        ]
    })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["accepted"], 0);
    assert_eq!(v["skipped_unknown_relations"], 1);
    assert_eq!(
        v["unknown_relation_examples"][0],
        "container:ghost->container:ghost2:calls"
    );
}

#[tokio::test]
async fn traverse_and_path() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "b", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "c", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"b"}, "dst": {"kind":"container","key":"c"},
              "type": "calls", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;

    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "a" }],
            "at": 1_500,
            "max_depth": 3
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["nodes"].as_array().unwrap().len(), 3);

    let (s, v) = post(
        &h,
        "/v1/query/path",
        json!({
            "src": { "kind": "container", "key": "a" },
            "dst": { "kind": "container", "key": "c" },
            "at": 1_500
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["found"], true);
    assert_eq!(v["hops"], 2);
    assert_eq!(v["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(v["edges"].as_array().unwrap().len(), 2);
    assert_eq!(v["cost"], 2.0);
    assert_eq!(
        v["nodes"].as_array().unwrap().len() as u64,
        v["hops"].as_u64().unwrap() + 1
    );

    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "missing" }],
            "at": 1_500
        }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["error"]["code"], "not_found");
}

#[tokio::test]
async fn metric_queries_require_non_empty_windows() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "b", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
              "type": "calls", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;

    let (s, v) = post(
        &h,
        "/v1/query/path",
        json!({
            "src": { "kind": "container", "key": "a" },
            "dst": { "kind": "container", "key": "b" },
            "at": 1_500,
            "weight": "metric",
            "metric": "w",
            "agg": "avg"
        }),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"]["code"], "invalid_argument");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("weight=metric requires a non-empty window"),
        "{v}"
    );

    let (s, v) = post(
        &h,
        "/v1/query/path",
        json!({
            "src": { "kind": "container", "key": "a" },
            "dst": { "kind": "container", "key": "b" },
            "at": 1_500,
            "window": { "from": 2_000, "to": 2_000 },
            "weight": "metric",
            "metric": "w"
        }),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("window must be non-empty: from < to"),
        "{v}"
    );

    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "a" }],
            "at": 1_500,
            "metric": { "name": "w", "agg": "avg", "op": ">=", "value": 1.0 }
        }),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("metric predicate requires a non-empty window"),
        "{v}"
    );

    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "a" }],
            "at": 1_500,
            "window": { "from": 1_500, "to": 1_000 },
            "metric": { "name": "w", "agg": "avg", "op": ">=", "value": 1.0 }
        }),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("window must be non-empty: from < to"),
        "{v}"
    );

    // Hop weighting and non-metric traversal keep working without a window.
    let (s, v) = post(
        &h,
        "/v1/query/path",
        json!({
            "src": { "kind": "container", "key": "a" },
            "dst": { "kind": "container", "key": "b" },
            "at": 1_500
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["found"], true);
    assert_eq!(v["hops"], 1);
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "a" }],
            "at": 1_500,
            "max_depth": 2
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["nodes"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn metric_path_costs_missing_samples_as_one_and_traverse_skips_them() {
    let (_d, h) = harness();
    let (s, entities) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "s", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "a", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "b", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{entities}");
    let entity_ids: Vec<u64> = entities["entity_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect();
    let (s, relations) = post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"s"}, "dst": {"kind":"container","key":"a"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"s"}, "dst": {"kind":"container","key":"b"},
              "type": "calls", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{relations}");
    let relation_ids: Vec<u64> = relations["relation_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect();

    // Only S->A (5.0) and S->B (10.0) have samples; A->B has no samples at all.
    let samples = json!([
        { "src": {"kind":"container","key":"s"}, "dst": {"kind":"container","key":"a"},
          "type": "calls", "ts": 1_000, "metrics": {"w": 5.0} },
        { "src": {"kind":"container","key":"s"}, "dst": {"kind":"container","key":"b"},
          "type": "calls", "ts": 1_000, "metrics": {"w": 10.0} }
    ]);
    let (s, v) = post(&h, "/v1/metrics", json!({ "samples": samples })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["accepted"], 2);

    let (s, path) = post(
        &h,
        "/v1/query/path",
        json!({
            "src": { "kind": "container", "key": "s" },
            "dst": { "kind": "container", "key": "b" },
            "at": 5_000,
            "window": { "from": 0, "to": 10_000 },
            "max_depth": 5,
            "weight": "metric",
            "metric": "w",
            "agg": "avg"
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{path}");
    assert_eq!(path["found"], true, "{path}");
    assert_eq!(path["hops"], 2, "{path}");
    assert_eq!(
        path["cost"], 6.0,
        "S->A costs 5.0 and missing-sample A->B costs 1.0: {path}"
    );
    assert_eq!(
        path["nodes"],
        json!([entity_ids[0], entity_ids[1], entity_ids[2]])
    );
    assert_eq!(path["edges"], json!([relation_ids[0], relation_ids[1]]));
    assert_eq!(
        path["nodes"].as_array().unwrap().len() as u64,
        path["hops"].as_u64().unwrap() + 1
    );

    // The traversal predicate, in contrast, excludes the edge without samples.
    let (s, walk) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "s" }],
            "at": 5_000,
            "window": { "from": 0, "to": 10_000 },
            "max_depth": 2,
            "metric": { "name": "w", "agg": "avg", "op": ">=", "value": 1.0 }
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{walk}");
    let reached: Vec<u64> = walk["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["id"].as_u64().unwrap())
        .collect();
    assert_eq!(reached.len(), 3, "{walk}");
    assert!(reached.contains(&entity_ids[1]));
    assert_eq!(walk["edges"], json!([relation_ids[0], relation_ids[2]]));
}

#[tokio::test]
async fn history_and_change_feed() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "pod", "key": "p", "valid_from": 1_000, "props": { "phase": "Pending" } }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "pod", "key": "p", "valid_from": 2_000, "props": { "phase": "Running" } }
        ])),
    )
    .await;

    let (s, v) = get(&h, "/v1/entities/pod/p/history?from=0&to=99999").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["version_count"], 2);
    assert_eq!(v["versions"][0]["props"]["phase"], "Pending");
    assert_eq!(v["versions"][0]["valid_to"], 2_000);

    let (s, v) = get(&h, "/v1/changes?since=0").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["count"], 2);
    assert_eq!(v["cursor"], "0");
    assert_eq!(v["next_cursor"], "2");
    assert_eq!(v["has_more"], false);
    assert_eq!(v["gap"], false);
    assert_eq!(v["oldest_cursor"], "0");
    assert_eq!(v["changes"][0]["event_index"], 0);
    assert_eq!(v["changes"][1]["event_index"], 0);

    let (_, v) = get(&h, "/v1/changes?since=1").await;
    assert_eq!(v["count"], 1);
    assert_eq!(v["cursor"], "1");
    assert_eq!(v["next_cursor"], "2");
    assert_eq!(v["gap"], false);
    assert_eq!(v["changes"][0]["commit_seq"], 2);
}

#[tokio::test]
async fn change_feed_paginates_within_commit_and_reports_ring_gap() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        data_dir: dir.path().join("data"),
        workers: false,
        change_ring: 2,
        ..ServerConfig::default()
    };
    let state = AppState::open(cfg).unwrap();
    let h = Harness {
        app: router(state.clone()),
        state,
    };
    // Commit 1 has two entity events; commit 2 has one. Ring capacity 2 drops
    // commit 1's first event, leaving (1,1) and (2,0) retained.
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "c", "key": "a", "valid_from": 1_000, "props": {} },
            { "kind": "c", "key": "b", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "c", "key": "d", "valid_from": 2_000, "props": {} }
        ])),
    )
    .await;

    let (s, v) = get(&h, "/v1/changes").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["cursor"], "0");
    assert_eq!(v["next_cursor"], "2");
    assert_eq!(v["count"], 2);
    assert_eq!(v["has_more"], false, "{v}");
    assert_eq!(v["gap"], true, "starting at 0 lost (1,0): {v}");
    assert_eq!(v["oldest_cursor"], "1.0", "{v}");
    assert_eq!(
        v["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|change| (
                change["commit_seq"].as_u64().unwrap(),
                change["event_index"].as_u64().unwrap()
            ))
            .collect::<Vec<_>>(),
        vec![(1, 1), (2, 0)]
    );

    // Restarting at the oldest servable cursor is gap-free.
    let (s, v) = get(&h, "/v1/changes?cursor=1.0").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["cursor"], "1.0");
    assert_eq!(v["next_cursor"], "2");
    assert_eq!(v["gap"], false, "{v}");
    assert_eq!(v["oldest_cursor"], "1.0");
    assert_eq!(v["count"], 2);

    // A page cut inside commit 1 keeps the intra-commit position until the
    // final event of that commit is consumed, then normalizes to "1".
    let (s, v) = get(&h, "/v1/changes?cursor=0&limit=1").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["count"], 1);
    assert_eq!(v["changes"][0]["commit_seq"], 1);
    assert_eq!(v["changes"][0]["event_index"], 1);
    assert_eq!(v["has_more"], true, "{v}");
    assert_eq!(v["gap"], true, "{v}");
    assert_eq!(v["oldest_cursor"], "1.0");
    assert_eq!(
        v["next_cursor"], "1",
        "retained event (1,1) ends its commit"
    );
    let (s, v) = get(&h, "/v1/changes?cursor=1&limit=1").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["gap"], false);
    assert_eq!(v["count"], 1);
    assert_eq!(v["changes"][0]["commit_seq"], 2);
    assert_eq!(v["next_cursor"], "2");
    assert_eq!(v["has_more"], false);

    // Legacy `since=<commit>` means "after every event of that commit".
    let (s, v) = get(&h, "/v1/changes?since=1").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["cursor"], "1");
    assert_eq!(v["gap"], false);
    assert_eq!(v["count"], 1);
    assert_eq!(v["changes"][0]["commit_seq"], 2);

    // Malformed or conflicting cursors are explicit 400s.
    let (s, v) = get(&h, "/v1/changes?cursor=bogus").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"]["code"], "invalid_argument");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("invalid cursor"));
    let (s, v) = get(&h, "/v1/changes?cursor=").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("must not be empty"));
    let (s, v) = get(&h, "/v1/changes?cursor=1&since=2").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("disagree"));
}

#[tokio::test]
async fn change_feed_reports_gap_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let cfg = ServerConfig {
        data_dir: data_dir.clone(),
        workers: false,
        ..ServerConfig::default()
    };
    let state = AppState::open(cfg.clone()).unwrap();
    let h = Harness {
        app: router(state.clone()),
        state,
    };
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "c", "key": "a", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    let (s, before) = get(&h, "/v1/changes?cursor=0").await;
    assert_eq!(s, StatusCode::OK, "{before}");
    assert_eq!(before["count"], 1);
    assert_eq!(before["gap"], false);
    assert_eq!(before["next_cursor"], "1");
    drop(h);

    // Reopening replays durable state (commit_seq persists) while the change
    // ring restarts empty.
    let state = AppState::open(cfg).unwrap();
    let h = Harness {
        app: router(state.clone()),
        state,
    };
    let (s, after) = get(&h, "/v1/changes?cursor=0").await;
    assert_eq!(s, StatusCode::OK, "{after}");
    assert_eq!(after["count"], 0);
    assert_eq!(after["gap"], true, "events from commit 1 are gone: {after}");
    assert!(after["oldest_cursor"].is_null());
    assert_eq!(after["next_cursor"], "0");

    let (s, at_latest) = get(&h, "/v1/changes?cursor=1").await;
    assert_eq!(s, StatusCode::OK, "{at_latest}");
    assert_eq!(at_latest["count"], 0);
    assert_eq!(
        at_latest["gap"], false,
        "latest boundary lost nothing: {at_latest}"
    );
    assert_eq!(at_latest["next_cursor"], "1");
}

#[tokio::test]
async fn validation_errors_are_explicit() {
    let (_d, h) = harness();
    let (s, v) = post(&h, "/v1/entities", entities_body(json!([]))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"]["code"], "invalid_argument");

    let (s, _v) = post(
        &h,
        "/v1/entities",
        entities_body(json!([{ "kind": "", "key": "x" }])),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, v) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "k", "key": "x", "op": "explode" }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown op"));

    let (s, _v) = get(&h, "/v1/graph/as-of?t=not-a-time").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn invalid_interval_batch_is_atomic_over_http() {
    let (_d, h) = harness();
    let (s, v) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "ok", "valid_from": 100, "props": {} },
            { "kind": "container", "key": "bad", "valid_from": 200, "valid_to": 100, "props": {} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("precedes"));

    let (_, stats) = get(&h, "/v1/stats").await;
    assert_eq!(stats["graph"]["entities"], 0);
    assert_eq!(stats["graph"]["versions"], 0);
    assert_eq!(stats["graph"]["commit_seq"], 0);
    let (_, graph) = get(&h, "/v1/graph/as-of?t=150").await;
    assert_eq!(graph["node_count"], 0);
    let (_, changes) = get(&h, "/v1/changes?since=0").await;
    assert_eq!(changes["count"], 0);

    // Relation intervals are validated before auto-create can touch endpoints.
    let (s, v) = post(
        &h,
        "/v1/relations",
        relations_body(json!([{
            "src": {"kind": "container", "key": "a"},
            "dst": {"kind": "container", "key": "b"},
            "type": "calls",
            "valid_from": 200,
            "valid_to": 100
        }])),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("precedes"));
    let (_, stats) = get(&h, "/v1/stats").await;
    assert_eq!(stats["graph"]["entities"], 0);
    assert_eq!(stats["graph"]["relations"], 0);

    // The rejected batch must not leave an identity for a later relation.
    let (s, v) = post(
        &h,
        "/v1/relations",
        relations_body(json!([{
            "src": {"kind": "container", "key": "ok"},
            "dst": {"kind": "container", "key": "b"},
            "type": "calls",
            "valid_from": 100,
            "auto_create_entities": false
        }])),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["error"]["code"], "not_found");
    let (_, stats) = get(&h, "/v1/stats").await;
    assert_eq!(stats["graph"]["entities"], 0);
    assert_eq!(stats["graph"]["relations"], 0);

    // The same process remains usable for a valid batch afterwards.
    let (s, v) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "ok", "valid_from": 100, "props": {} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, stats) = get(&h, "/v1/stats").await;
    assert_eq!(stats["graph"]["entities"], 1);
    assert_eq!(stats["graph"]["commit_seq"], 1);
}

#[tokio::test]
async fn human_timestamps_are_accepted() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": "2024-01-15T10:00:00Z", "props": {} }
        ])),
    )
    .await;
    let (s, v) = get(&h, "/v1/graph/as-of?t=2024-01-15T11:00:00Z").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["node_count"], 1);
}

#[tokio::test]
async fn jobs_are_listed_and_manually_triggerable() {
    let (_d, h) = harness();
    let (s, v) = get(&h, "/v1/jobs").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let names: Vec<&str> = v["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"metrics.flush"));
    assert!(names.contains(&"graph.checkpoint"));
    assert!(names.contains(&"catalog.persist"));
    assert!(names.contains(&"retention.gc"));

    h.state
        .db
        .ingest_metrics(&[MetricSample {
            owner: Owner::Relation(RelationId(1)),
            metric: "rps".into(),
            ts: 1_000,
            value: 42.0,
        }])
        .unwrap();

    // This harness runs with workers disabled, so a manual run executes
    // synchronously and reports its terminal result in the response.
    let (s, v) = post(&h, "/v1/jobs/metrics.flush/run", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["queued"], false, "{v}");
    assert_eq!(v["job"], "metrics.flush");
    assert_eq!(v["status"], "succeeded", "{v}");
    assert!(
        v["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("sealed segment"),
        "{v}"
    );
    let run_id = v["run_id"].as_u64().expect("run_id");
    assert_eq!(h.state.db.stats().segments, 1);
    assert_eq!(h.state.db.metrics().buffered_points(), 0);

    let (s, detail) = get(&h, "/v1/jobs/metrics.flush").await;
    assert_eq!(s, StatusCode::OK, "{detail}");
    let run = detail["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"].as_u64() == Some(run_id))
        .expect("manual run in history");
    assert_eq!(run["status"], "succeeded");
    assert_eq!(run["attempt"], 1);
    assert_eq!(run["job"], "metrics.flush");
    assert!(run["worker"]
        .as_str()
        .unwrap_or_default()
        .contains("inline"));
    assert!(run["queued_at"].as_i64().is_some());

    // A second synchronous run has nothing left to seal.
    let (s, v) = post(&h, "/v1/jobs/metrics.flush/run", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["queued"], false);
    assert_eq!(v["status"], "succeeded");
    assert_eq!(v["detail"], "nothing buffered");

    let (s, _v) = post(&h, "/v1/jobs/does.not.exist/run", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn second_app_state_on_same_data_dir_fails_until_released() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let cfg = ServerConfig {
        data_dir: data_dir.clone(),
        workers: false,
        ..ServerConfig::default()
    };
    let first = AppState::open(cfg.clone()).unwrap();
    let err = match AppState::open(cfg.clone()) {
        Ok(_) => panic!("a second AppState must not open a locked data directory"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("locked by process"), "{err}");
    assert!(err.contains("single-writer"), "{err}");
    assert!(data_dir.join("data.lock").is_file());
    assert!(data_dir.join("engine").join("data.lock").is_file());

    drop(first);
    assert!(!data_dir.join("data.lock").exists());
    let _second = AppState::open(cfg).expect("lock released on drop");
}

#[tokio::test]
async fn demo_dataset_is_queryable_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        data_dir: dir.path().join("demo"),
        workers: false,
        ..ServerConfig::default()
    };
    let state = nc_server::demo::seed(cfg, 20).unwrap();
    let app = router(state.clone());
    let h = Harness { app, state };

    let (s, v) = get(&h, &format!("/v1/graph/as-of?t={}", BASE + 12 * STEP)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["node_count"], 4, "api-1 is gone at +12min");
    assert_eq!(v["edge_count"], 3, "its two edges closed with it");

    let (s, v) = get(
        &h,
        &format!(
            "/v1/graph/diff?t1={}&t2={}",
            BASE + 5 * STEP,
            BASE + 16 * STEP
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["summary"]["edges_removed"], 2);
    // api-1 gained the restarted property and api-2 churned its restarts counter.
    assert_eq!(v["summary"]["nodes_changed"], 2);

    let (s, v) = get(
        &h,
        &format!(
            "/v1/graph/during?from={}&to={}&rel=calls",
            BASE + 20 * STEP,
            BASE + 25 * STEP
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["edge_count"], 3,
        "three edges stay open past the death window"
    );
}
