//! HTTP level tests driven through tower's oneshot adapter: no socket, no port.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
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
    harness_with(|_| {})
}

fn harness_with(configure: impl FnOnce(&mut ServerConfig)) -> (tempfile::TempDir, Harness) {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig {
        data_dir: dir.path().join("data"),
        workers: false,
        ..ServerConfig::default()
    };
    configure(&mut cfg);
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

async fn raw(
    h: &Harness,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: &str,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(content_type) = content_type {
        builder = builder.header("content-type", content_type);
    }
    let req = builder.body(Body::from(body.to_string())).unwrap();
    let response = h.app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

/// Sends a request with arbitrary headers and returns status, headers and text.
async fn raw_with_headers(
    h: &Harness,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let req = builder.body(Body::from(body.to_string())).unwrap();
    let response = h.app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_else(|| panic!("missing or non-UTF-8 header {name:?}: {headers:?}"))
}

fn is_request_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn json_error(
    status: StatusCode,
    headers: &HeaderMap,
    body: &str,
    expected_status: StatusCode,
    expected_code: &str,
) -> Value {
    assert_eq!(status, expected_status, "body: {body}");
    let content_type = headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(
        content_type.starts_with("application/json"),
        "error must be JSON, got content-type {content_type:?}: {body}"
    );
    let value: Value = serde_json::from_str(body).unwrap_or_else(|_| {
        panic!("error body is not JSON: {body}");
    });
    assert_eq!(value["error"]["code"], expected_code, "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "message must be present: {value}"
    );
    value
}

async fn get_error(h: &Harness, path: &str, expected: StatusCode, code: &str) -> Value {
    let (status, headers, body) = raw(h, "GET", path, None, "").await;
    json_error(status, &headers, &body, expected, code)
}

async fn post_error(
    h: &Harness,
    path: &str,
    body: Value,
    expected: StatusCode,
    code: &str,
) -> Value {
    let (status, headers, text) =
        raw(h, "POST", path, Some("application/json"), &body.to_string()).await;
    json_error(status, &headers, &text, expected, code)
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
    assert_eq!(v["live"], true);
    assert_eq!(v["ready"], true);
    assert_eq!(v["storage_ok"], true);
    assert_eq!(v["shutting_down"], false);
    assert_eq!(v["storage"]["ok"], true);
    assert_eq!(v["storage"]["snapshot_present"], false);
    assert!(v["storage"]["snapshot_commit_seq"].is_null());
    assert_eq!(v["storage"]["wal_bytes"], 8);
    assert_eq!(v["storage"]["wal_valid_bytes"], 8);
    assert_eq!(v["storage"]["wal_records"], 0);
    assert_eq!(v["storage"]["wal_truncated_tail"], false);
    assert_eq!(v["storage"]["segments"], 0);
    assert!(v["storage"]["missing_segments"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(v["storage"]["issues"].as_array().unwrap().is_empty());
    assert_eq!(v["security"]["bearer_token_required"], false);
    assert_eq!(v["security"]["cors_enabled"], false);
    assert!(v["security"]["cors_origins"].as_array().unwrap().is_empty());
    assert_eq!(v["limits"]["max_body_bytes"], 32 * 1024 * 1024);
    assert_eq!(v["limits"]["request_timeout_ms"], 30_000);
    assert_eq!(v["limits"]["rate_limit_rps"], 0);
    assert_eq!(v["limits"]["rate_limit_burst"], 0);
    assert_eq!(v["limits"]["max_in_flight"], 0);
    assert_eq!(v["checks"]["liveness"], true);
    assert_eq!(v["checks"]["metadata"], true);
    assert_eq!(v["checks"]["storage"], true);
    assert_eq!(v["checks"]["metrics"], true);
    assert_eq!(v["checks"]["shutting_down"], false);

    let (s, live) = get(&h, "/v1/health/live").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(live["status"], "ok");
    assert_eq!(live["live"], true);
    assert_eq!(live["shutting_down"], false);
    assert_eq!(live["version"], v["version"]);
    assert_eq!(live["worker_id"], v["worker_id"]);
    assert_eq!(live["started_at"], v["started_at"]);
    assert!(live["uptime_seconds"].as_u64().is_some(), "{live}");

    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::OK, "{ready}");
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["ready"], true);
    assert_eq!(ready["live"], true);
    assert_eq!(ready["metadata_ok"], true);
    assert_eq!(ready["metrics_ok"], true);
    assert_eq!(ready["storage_ok"], true);
    assert_eq!(ready["storage"], v["storage"]);
    assert_eq!(ready["security"], v["security"]);
    assert_eq!(ready["limits"], v["limits"]);
    assert_eq!(ready["checks"], v["checks"]);
    assert_eq!(ready["warnings"], v["warnings"]);

    let (s, v) = get(&h, "/v1/capabilities").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["interval_semantics"], "half_open");
    assert_eq!(v["time_unit"], "microseconds_since_epoch");
}

#[tokio::test]
async fn capabilities_list_jobs_and_docs_and_cover_every_operation() {
    let (_d, h) = harness();
    let (s, v) = get(&h, "/v1/capabilities").await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let strings = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .unwrap_or_else(|| panic!("expected array, got {value}"))
            .iter()
            .map(|item| item.as_str().unwrap().to_string())
            .collect()
    };
    let read = strings(&v["read_endpoints"]);
    assert_eq!(
        read,
        [
            "GET /v1/graph/as-of",
            "GET /v1/graph/during",
            "GET /v1/graph/diff",
            "POST /v1/query/traverse",
            "POST /v1/query/path",
            "GET /v1/entities/{kind}/{key}/history",
            "GET /v1/relations/{id}/metrics",
            "GET /v1/changes",
            "GET /v1/stats",
            "GET /v1/health",
            "GET /v1/health/live",
            "GET /v1/health/ready",
            "GET /v1/jobs",
            "GET /v1/jobs/{name}",
            "GET /v1/analysis/apps",
            "GET /v1/analysis/runs",
            "GET /v1/analysis/reports",
            "GET /v1/analysis/reports/{workspace}/{app}/{report_id}",
        ]
    );
    assert_eq!(
        strings(&v["job_endpoints"]),
        [
            "GET /v1/jobs",
            "GET /v1/jobs/{name}",
            "POST /v1/jobs/{name}/run",
        ]
    );
    assert_eq!(
        strings(&v["docs_endpoints"]),
        [
            "GET /v1/capabilities",
            "GET /api-doc/openapi.json",
            "GET /swagger/",
        ]
    );
    assert_eq!(
        strings(&v["write_endpoints"]),
        [
            "POST /v1/entities",
            "POST /v1/relations",
            "POST /v1/metrics",
            "POST /v1/analysis/runs",
            "POST /v1/analysis/imports/k6-prometheus",
            "POST /v1/analysis/reports",
        ]
    );

    // read + write + job cover 25 JSON operations; capabilities itself is the
    // 26th and lives in docs_endpoints. The union of all four lists covers
    // every JSON operation in the OpenAPI document plus the documentation
    // resource paths.
    let mut union = BTreeSet::new();
    for key in [
        "write_endpoints",
        "read_endpoints",
        "job_endpoints",
        "docs_endpoints",
    ] {
        for item in strings(&v[key]) {
            if item.contains("/v1/") {
                union.insert(item);
            }
        }
    }
    let expected: BTreeSet<String> = [
        "GET /v1/health",
        "GET /v1/health/live",
        "GET /v1/health/ready",
        "GET /v1/stats",
        "GET /v1/capabilities",
        "GET /v1/jobs",
        "GET /v1/jobs/{name}",
        "POST /v1/jobs/{name}/run",
        "POST /v1/entities",
        "POST /v1/relations",
        "POST /v1/metrics",
        "GET /v1/graph/as-of",
        "GET /v1/graph/during",
        "GET /v1/graph/diff",
        "POST /v1/query/traverse",
        "POST /v1/query/path",
        "GET /v1/entities/{kind}/{key}/history",
        "GET /v1/relations/{id}/metrics",
        "GET /v1/changes",
        "GET /v1/analysis/apps",
        "GET /v1/analysis/runs",
        "POST /v1/analysis/runs",
        "POST /v1/analysis/imports/k6-prometheus",
        "GET /v1/analysis/reports",
        "POST /v1/analysis/reports",
        "GET /v1/analysis/reports/{workspace}/{app}/{report_id}",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(
        union, expected,
        "capabilities lists must cover all 26 JSON ops"
    );

    let mut non_docs = BTreeSet::new();
    for key in ["write_endpoints", "read_endpoints", "job_endpoints"] {
        non_docs.extend(strings(&v[key]));
    }
    let mut without_capabilities = expected.clone();
    without_capabilities.remove("GET /v1/capabilities");
    assert_eq!(
        non_docs, without_capabilities,
        "write/read/job lists cover every JSON operation except GET /v1/capabilities"
    );

    assert!(strings(&v["notes"])
        .iter()
        .any(|note| note.contains("docs_endpoints")));
    assert!(strings(&v["notes"])
        .iter()
        .any(|note| note.contains("GET /metrics")));
    assert!(strings(&v["notes"])
        .iter()
        .any(|note| note.contains("GET /v1/health/ready")));
}

#[tokio::test]
async fn stats_anchors_exclude_absent_markers_and_survive_reopen() {
    let (_d, h) = harness();
    let props = |v: &str| json!({ "v": v });
    let entity = |vt: u64, p: Value| json!({ "kind": "container", "key": "A", "valid_from": vt, "props": p });

    // A: anchor @100, patch @200, absent marker @300, anchor @400.
    // B: anchor @100. Relation A->B: anchor @100, absent marker @200.
    let (s, _) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            entity(100, props("1")),
            { "kind": "container", "key": "B", "valid_from": 100, "props": { "v": "1" } }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    for (vt, op, p) in [
        (200u64, "upsert", Some(props("2"))),
        (300, "delete", None),
        (400, "upsert", Some(props("3"))),
    ] {
        let mut body = json!({ "kind": "container", "key": "A", "valid_from": vt, "op": op });
        if let Some(p) = p {
            body["props"] = p;
        }
        let (s, v) = post(&h, "/v1/entities", entities_body(json!([body]))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
    let (s, _) = post(
        &h,
        "/v1/relations",
        relations_body(json!([{
            "src": {"kind": "container", "key": "A"},
            "dst": {"kind": "container", "key": "B"},
            "type": "calls",
            "valid_from": 100,
            "props": {"protocol": "TCP"}
        }])),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = post(
        &h,
        "/v1/relations",
        relations_body(json!([{
            "src": {"kind": "container", "key": "A"},
            "dst": {"kind": "container", "key": "B"},
            "type": "calls",
            "valid_from": 200,
            "op": "delete"
        }])),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let (s, stats) = get(&h, "/v1/stats").await;
    assert_eq!(s, StatusCode::OK, "{stats}");
    let graph = &stats["graph"];
    assert_eq!(graph["entities"], 2, "{graph}");
    assert_eq!(graph["relations"], 1, "{graph}");
    assert_eq!(graph["versions"], 7, "{graph}");
    assert_eq!(
        graph["anchors"], 4,
        "A:2 + B:1 + relation:1, not absent markers: {graph}"
    );
    assert_eq!(graph["full_snapshots"], 4, "{graph}");
    assert_eq!(graph["delta_versions"], 1, "{graph}");
    assert_eq!(graph["absent_markers"], 2, "{graph}");
    assert_eq!(
        graph["anchor_ratio"], 0.571,
        "4/7 rounded to 3 decimals: {graph}"
    );
    assert_eq!(
        graph["anchors"].as_u64().unwrap()
            + graph["delta_versions"].as_u64().unwrap()
            + graph["absent_markers"].as_u64().unwrap(),
        graph["versions"].as_u64().unwrap()
    );
    assert_eq!(graph["anchors"], graph["full_snapshots"]);

    // A snapshot/reopen round-trip must keep every body-kind counter.
    h.state.db.checkpoint_graph().unwrap();
    let cfg = (*h.state.config).clone();
    drop(h);
    let state = AppState::open(cfg).unwrap();
    let app = router(state.clone());
    let reopened = Harness { app, state };
    let (s, after) = get(&reopened, "/v1/stats").await;
    assert_eq!(s, StatusCode::OK, "{after}");
    for field in [
        "entities",
        "relations",
        "versions",
        "anchors",
        "full_snapshots",
        "delta_versions",
        "absent_markers",
        "anchor_ratio",
        "commit_seq",
        "interned_symbols",
    ] {
        assert_eq!(
            after["graph"][field], graph[field],
            "reopen changed {field}"
        );
    }
}

#[tokio::test]
async fn history_default_window_ends_at_now() {
    let (_d, h) = harness();
    let now = h.state.now_micros();
    let visible_from = now - 60_000_000;
    let (s, v) = post(
        &h,
        "/v1/entities",
        entities_body(json!([{
            "kind": "container", "key": "H", "valid_from": visible_from,
            "props": {"phase": "Running"}
        }])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let before = h.state.now_micros();
    let (s, v) = get(&h, "/v1/entities/container/H/history").await;
    let after = h.state.now_micros();
    assert_eq!(s, StatusCode::OK, "{v}");
    let from = v["window"]["from"].as_i64().unwrap();
    let to = v["window"]["to"].as_i64().unwrap();
    assert_eq!(
        to - from,
        3_600_000_000,
        "default window must be exactly one hour wide: {v}"
    );
    assert!(
        to >= before && to <= after,
        "default `to` must be the server clock at request time, not now + 1: to={to} before={before} after={after}"
    );
    assert_eq!(from, to - 3_600_000_000);
    assert_eq!(v["version_count"], 1, "{v}");
    assert_eq!(v["versions"][0]["valid_from"], visible_from, "{v}");

    // Explicit windows are still echoed verbatim.
    let explicit_from = visible_from;
    let explicit_to = now + 5_000;
    let (s, v) = get(
        &h,
        &format!("/v1/entities/container/H/history?from={explicit_from}&to={explicit_to}"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["window"],
        json!({"from": explicit_from, "to": explicit_to})
    );
    assert_eq!(v["version_count"], 1, "{v}");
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
    assert_eq!(v["ready"], false);
    assert_eq!(v["live"], true);
    assert_eq!(v["shutting_down"], false);
    assert_eq!(
        v["storage_ok"], true,
        "startup reconciliation quarantined the corrupt segment; the on-disk storage probe is clean"
    );
    assert_eq!(v["storage"]["ok"], true);
    assert_eq!(v["checks"]["storage"], true);
    assert_eq!(v["checks"]["metrics"], false);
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

    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{ready}");
    assert_eq!(ready["status"], "not_ready");
    assert_eq!(ready["ready"], false);
    assert_eq!(ready["metrics_ok"], false);
    assert_eq!(ready["storage_ok"], true);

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

    // The generated initializer keeps Try it out enabled and points it at the
    // same OpenAPI document served below.
    let init = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/swagger/swagger-initializer.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(init.status(), StatusCode::OK);
    let init = init.into_body().collect().await.unwrap().to_bytes();
    let init = String::from_utf8_lossy(&init);
    assert!(
        init.contains("\"tryItOutEnabled\": true"),
        "Swagger Try it out must stay enabled: {init}"
    );
    assert!(init.contains("/api-doc/openapi.json"));

    let (status, spec) = get(&h, "/api-doc/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(spec["info"]["title"], "NetChronicle API");
    assert_eq!(spec["openapi"], "3.1.0");
    assert!(spec["paths"]["/v1/health"]["get"].is_object());
    assert_eq!(spec["servers"][0]["url"], "/");

    let operations = [
        ("/v1/health", "get"),
        ("/v1/health/live", "get"),
        ("/v1/health/ready", "get"),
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
        ("/v1/relations/{id}/metrics", "get"),
        ("/v1/changes", "get"),
        ("/v1/analysis/apps", "get"),
        ("/v1/analysis/runs", "get"),
        ("/v1/analysis/runs", "post"),
        ("/v1/analysis/imports/k6-prometheus", "post"),
        ("/v1/analysis/reports", "get"),
        ("/v1/analysis/reports", "post"),
        ("/v1/analysis/reports/{workspace}/{app}/{report_id}", "get"),
    ];
    for (path, method) in operations {
        assert!(
            spec["paths"][path][method].is_object(),
            "missing OpenAPI operation: {method} {path}"
        );
    }
    let mut documented_operations = 0;
    for item in spec["paths"].as_object().unwrap().values() {
        documented_operations += item.as_object().unwrap().len();
    }
    assert_eq!(
        documented_operations, 26,
        "the document must describe exactly the 26 JSON operations"
    );
    assert!(
        spec["paths"]["/v1/relations/{id}/metrics"]["get"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "id" && p["in"] == "path")
    );
    assert!(
        spec["paths"]
            .get("/v1/relations/{rel_id}/metrics")
            .is_none(),
        "the path parameter name must be unified as {{id}}"
    );

    // Every operation has a typed 200 response and errors use the one shared
    // ErrorEnvelope from every non-2xx status it declares.
    for (path, method) in operations {
        let responses = spec["paths"][path][method]["responses"]
            .as_object()
            .unwrap_or_else(|| panic!("no responses for {method} {path}"));
        assert!(
            responses
                .get("200")
                .is_some_and(|ok| ok["content"]["application/json"]["schema"]["$ref"]
                    .as_str()
                    .is_some()),
            "200 response for {method} {path} must reference a component schema"
        );
        assert!(
            responses.len() > 1,
            "{method} {path} must document error responses"
        );
        for (code, response) in responses {
            if code == "200" {
                continue;
            }
            if path == "/v1/health/ready" && code == "503" {
                // Readiness answers 503 with the full health payload, not the
                // shared ErrorEnvelope (it is a probe result, not an API error).
                assert_eq!(
                    response["content"]["application/json"]["schema"]["$ref"],
                    "#/components/schemas/HealthResponse",
                    "/v1/health/ready 503 must carry the health payload"
                );
                continue;
            }
            assert_eq!(
                response["content"]["application/json"]["schema"]["$ref"],
                "#/components/schemas/ErrorEnvelope",
                "{method} {path} status {code} must use ErrorEnvelope"
            );
        }
    }

    // ErrorEnvelope: required error, required code/message.
    let schemas = spec["components"]["schemas"]
        .as_object()
        .expect("components.schemas must exist");
    let error_envelope = &schemas["ErrorEnvelope"];
    assert_eq!(error_envelope["required"], json!(["error"]));
    assert_eq!(
        error_envelope["properties"]["error"]["required"],
        json!(["code", "message"])
    );
    assert_eq!(
        error_envelope["properties"]["error"]["properties"]["code"]["type"],
        "string"
    );
    assert_eq!(
        error_envelope["properties"]["error"]["properties"]["message"]["type"],
        "string"
    );

    let required = |name: &str| -> Vec<String> {
        schemas[name]["required"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} must have a required array"))
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    let has_required = |name: &str, fields: &[&str]| {
        let got = required(name);
        for field in fields {
            assert!(
                got.iter().any(|f| f == field),
                "{name}.required must contain {field}, got {got:?}"
            );
        }
    };
    let enum_values = |name: &str| -> Vec<String> {
        schemas[name]["enum"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} must be an enum schema"))
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };

    // Request bodies are $refs to typed request schemas, not free-form Value.
    for (path, method, schema_name) in [
        ("/v1/entities", "post", "EntitiesRequest"),
        ("/v1/relations", "post", "RelationsRequest"),
        ("/v1/metrics", "post", "MetricsRequest"),
        ("/v1/query/traverse", "post", "TraverseRequest"),
        ("/v1/query/path", "post", "PathRequest"),
    ] {
        assert_eq!(
            spec["paths"][path][method]["requestBody"]["content"]["application/json"]["schema"]
                ["$ref"],
            format!("#/components/schemas/{schema_name}"),
            "{method} {path} request body must be a $ref to {schema_name}"
        );
        assert!(schemas.contains_key(schema_name));
    }
    assert_eq!(required("EntitiesRequest"), ["entities"]);
    assert_eq!(required("RelationsRequest"), ["relations"]);
    has_required("TraverseRequest", &["start"]);
    has_required("PathRequest", &["src", "dst"]);
    has_required("EntityEventDto", &["kind", "key"]);
    has_required("RelationEventDto", &["src", "dst", "type"]);
    has_required("MetricFilterDto", &["name", "value"]);
    has_required("SampleDto", &["src", "dst", "type", "ts", "metrics"]);
    has_required(
        "SeriesBatchDto",
        &["src", "dst", "type", "start", "metrics"],
    );
    assert!(required("WindowDto").contains(&"from".to_string()));
    assert!(required("WindowDto").contains(&"to".to_string()));
    assert!(
        !required("TraverseRequest").contains(&"limit".to_string()),
        "optional traversal knobs must stay optional"
    );
    assert!(
        schemas["TraverseRequest"]["properties"]["direction"]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .any(|branch| branch["$ref"] == "#/components/schemas/Direction")
    );
    assert!(schemas["PathRequest"]["properties"]["weight"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .any(|branch| branch["$ref"] == "#/components/schemas/PathWeight"));

    // Wire enums.
    assert_eq!(enum_values("Direction"), ["out", "in", "both"]);
    let aggs = enum_values("Aggregation");
    for value in ["avg", "sum", "max", "min", "count", "p99"] {
        assert!(aggs.contains(&value.to_string()), "agg enum lacks {value}");
    }
    let ops = enum_values("CompareOp");
    for value in [">", ">=", "<", "<="] {
        assert!(ops.contains(&value.to_string()), "op enum lacks {value}");
    }
    assert_eq!(enum_values("PathWeight"), ["hops", "metric"]);
    assert_eq!(enum_values("EntityOp"), ["upsert", "delete"]);
    assert_eq!(enum_values("Resolution"), ["raw", "step"]);
    assert_eq!(enum_values("ChangeKind"), ["entity", "relation"]);

    // TimeSpec clearly documents the integer-or-string union.
    let time_spec = &schemas["TimeSpec"];
    let variants = time_spec["oneOf"].as_array().unwrap();
    assert_eq!(variants.len(), 2, "{time_spec}");
    assert_eq!(variants[0]["type"], "integer");
    assert_eq!(variants[1]["type"], "string");

    // Response schemas carry the real fields and page metadata.
    let fields = |name: &str| -> Vec<String> {
        schemas[name]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{name} must have properties"))
            .keys()
            .cloned()
            .collect()
    };
    for field in ["nodes", "edges"] {
        assert!(fields("AsOfResponse").contains(&field.to_string()));
    }
    has_required(
        "AsOfResponse",
        &[
            "as_of",
            "tx",
            "nodes",
            "edges",
            "cursor",
            "next_cursor",
            "has_more",
            "total_nodes",
            "total_edges",
            "node_count",
            "edge_count",
        ],
    );
    assert_eq!(
        schemas["AsOfResponse"]["properties"]["nodes"]["items"]["$ref"],
        "#/components/schemas/NodeRow"
    );
    assert_eq!(
        schemas["AsOfResponse"]["properties"]["edges"]["items"]["$ref"],
        "#/components/schemas/EdgeRow"
    );
    for field in ["window", "nodes", "edges", "total_nodes", "total_edges"] {
        assert!(fields("DuringResponse").contains(&field.to_string()));
    }
    for field in ["summary", "nodes", "edges", "total_nodes", "total_edges"] {
        assert!(fields("DiffResponse").contains(&field.to_string()));
    }
    assert!(fields("DiffSummary").contains(&"nodes_changed".to_string()));
    assert!(fields("NodeDelta").contains(&"changes".to_string()));
    assert!(fields("PropChange").contains(&"before".to_string()));
    assert!(fields("PropChange").contains(&"after".to_string()));
    has_required("TraverseResponse", &["start_count", "cursor", "examined"]);
    has_required("HistoryResponse", &["versions", "version_count", "window"]);
    assert!(fields("HistoryVersion").contains(&"present".to_string()));
    has_required("PathResponse", &["found", "hops", "cost", "nodes", "edges"]);
    let stats_fields = fields("StatsGraph");
    for field in [
        "anchors",
        "full_snapshots",
        "delta_versions",
        "absent_markers",
        "anchor_ratio",
    ] {
        assert!(
            stats_fields.contains(&field.to_string()),
            "StatsGraph lacks {field}"
        );
    }
    has_required(
        "StatsGraph",
        &[
            "full_snapshots",
            "delta_versions",
            "absent_markers",
            "anchor_ratio",
        ],
    );
    assert_eq!(
        schemas["StatsResponse"]["properties"]["graph"]["$ref"],
        "#/components/schemas/StatsGraph"
    );
    for field in ["job_endpoints", "docs_endpoints", "read_endpoints"] {
        assert!(fields("CapabilitiesResponse").contains(&field.to_string()));
    }
    has_required(
        "HealthResponse",
        &[
            "metrics_reconciliation",
            "warnings",
            "live",
            "ready",
            "storage_ok",
            "shutting_down",
            "storage",
            "security",
            "limits",
            "checks",
        ],
    );
    for schema in [
        "StorageHealth",
        "SecurityHealth",
        "LimitsHealth",
        "HealthChecks",
        "LivenessResponse",
    ] {
        assert!(
            schemas.contains_key(schema),
            "missing health component schema {schema}"
        );
    }
    has_required(
        "StorageHealth",
        &[
            "ok",
            "snapshot_present",
            "snapshot_commit_seq",
            "wal_bytes",
            "wal_valid_bytes",
            "wal_records",
            "wal_truncated_tail",
            "segments",
            "missing_segments",
            "issues",
        ],
    );
    has_required(
        "SecurityHealth",
        &["bearer_token_required", "cors_enabled", "cors_origins"],
    );
    has_required(
        "LimitsHealth",
        &[
            "max_body_bytes",
            "request_timeout_ms",
            "rate_limit_rps",
            "rate_limit_burst",
            "max_in_flight",
        ],
    );
    has_required(
        "HealthChecks",
        &[
            "liveness",
            "metadata",
            "storage",
            "metrics",
            "shutting_down",
        ],
    );
    has_required(
        "LivenessResponse",
        &[
            "status",
            "live",
            "shutting_down",
            "version",
            "worker_id",
            "started_at",
            "uptime_seconds",
        ],
    );
    for field in ["jobs", "recent_runs"] {
        assert!(fields("JobsResponse").contains(&field.to_string()));
    }
    has_required("JobRunResponse", &["queued", "run_id", "job"]);
    assert!(fields("RelationMetricsResponse").contains(&"series".to_string()));
    assert!(fields("MetricSeries").contains(&"resolution".to_string()));
    assert!(fields("MetricSummary").contains(&"p99".to_string()));
    assert_eq!(
        schemas["MetricSeries"]["properties"]["resolution"]["$ref"],
        "#/components/schemas/Resolution"
    );
    assert!(fields("ChangesResponse").contains(&"oldest_cursor".to_string()));
    assert!(fields("ChangeEvent").contains(&"event_index".to_string()));

    // The entity relation metric path no longer uses a different parameter
    // name in the document than the router.
    assert!(
        spec["paths"]["/v1/entities/{kind}/{key}/history"]["get"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "to"
                && p["description"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("default: now"))
    );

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
    assert_eq!(v["metric_tx"], 1);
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
async fn change_stream_resumes_and_stops_on_shutdown() {
    let (_dir, harness) = harness();
    let (status, _) = get(&harness, "/v1/changes/stream?cursor=bad").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let request = Request::builder()
        .uri("/v1/changes/stream?cursor=0")
        .header("last-event-id", "1")
        .body(Body::empty())
        .unwrap();
    let response = harness.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut body = response.into_body();
    for key in ["first", "second"] {
        let (status, result) = post(
            &harness,
            "/v1/entities",
            json!({"entities":[{"kind":"container","key":key,"valid_from":1000,"props":{}}]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
    }
    let frame = tokio::time::timeout(std::time::Duration::from_secs(3), body.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    let text = std::str::from_utf8(&frame).unwrap();
    assert!(
        text.contains("event: changes") && text.contains("id: 2"),
        "{text}"
    );
    assert!(!text.contains("\"commit_seq\":1"));
    harness.state.request_shutdown();
    assert!(body.frame().await.is_none());
}

#[tokio::test]
async fn catalog_job_compacts_and_reopens_latest_samples() {
    let (dir, harness) = harness();
    for value in [10.0, 42.0] {
        harness
            .state
            .db
            .ingest_metrics(&[MetricSample {
                owner: Owner::Relation(RelationId(1)),
                metric: "rps".into(),
                ts: 1000,
                value,
            }])
            .unwrap();
        harness.state.db.flush_metrics().unwrap();
    }
    let (status, result) = post(&harness, "/v1/jobs/catalog.persist/run", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], "succeeded", "{result}");
    assert_eq!(harness.state.db.stats().segments, 1);
    drop(harness);
    let state = AppState::open(ServerConfig {
        data_dir: dir.path().join("data"),
        workers: false,
        ..ServerConfig::default()
    })
    .unwrap();
    let reopened = Harness {
        app: router(state.clone()),
        state,
    };
    assert_eq!(reopened.state.db.stats().segments, 1);
    let (status, historical) = get(
        &reopened,
        "/v1/relations/1/metrics?name=rps&from=0&to=2000&metric_tx=1&step=2000",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{historical}");
    assert_eq!(historical["metric_tx"], 1);
    assert_eq!(historical["summary"]["avg"], 10.0);
    assert_eq!(historical["series"]["points"][0]["avg"], 10.0);
    let series = reopened
        .state
        .db
        .metrics()
        .find_series(Owner::Relation(RelationId(1)), "rps")
        .unwrap();
    for (revision, value) in [(1, 10.0), (2, 42.0)] {
        let points = reopened
            .state
            .meta
            .metric_history(series, 0, 2000, revision)
            .unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].value, value);
    }
    let (status, result) = get(&reopened, "/v1/relations/1/metrics?name=rps&from=0&to=2000").await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["summary"]["count"], 1);
    assert_eq!(result["summary"]["avg"], 42.0);
    for step in [300_000_000, 3_600_000_000i64] {
        for (revision, expected) in [(1, 10.0), (2, 42.0), (1, 10.0)] {
            let path = format!("/v1/relations/1/metrics?name=rps&from=0&to={step}&metric_tx={revision}&step={step}");
            let (status, rollup) = get(&reopened, &path).await;
            assert_eq!(status, StatusCode::OK, "{rollup}");
            assert_eq!(rollup["summary"]["avg"], expected);
            assert_eq!(rollup["series"]["points"][0]["avg"], expected);
        }
    }
    reopened.state.db.gc_metrics(2000).unwrap();
    assert!(reopened
        .state
        .meta
        .metric_rollup(series, 0, 300_000_000, 1, 300_000_000)
        .unwrap()
        .is_none());
    assert!(reopened
        .state
        .meta
        .metric_history(series, 0, 2000, 2)
        .unwrap()
        .is_empty());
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

#[tokio::test]
async fn extractor_and_method_failures_use_json_envelopes() {
    let (_d, h) = harness();

    // Malformed JSON syntax -> 400 with the JSON envelope (not plain text).
    let (status, headers, body) =
        raw(&h, "POST", "/v1/entities", Some("application/json"), "{").await;
    let v = json_error(
        status,
        &headers,
        &body,
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    );
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("malformed JSON"));

    // Valid JSON but wrong shape/type -> 422 invalid_body.
    let (status, headers, body) = raw(
        &h,
        "POST",
        "/v1/entities",
        Some("application/json"),
        r#"{"entities":"not-an-array"}"#,
    )
    .await;
    let v = json_error(
        status,
        &headers,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_body",
    );
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("invalid request body"));
    let (status, headers, body) =
        raw(&h, "POST", "/v1/entities", Some("application/json"), "{}").await;
    let v = json_error(
        status,
        &headers,
        &body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_body",
    );
    assert!(v["error"]["message"].as_str().unwrap().contains("entities"));

    // Missing / wrong content type -> 415.
    let (status, headers, body) = raw(&h, "POST", "/v1/entities", None, r#"{"entities":[]}"#).await;
    json_error(
        status,
        &headers,
        &body,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
    );
    let (status, headers, body) = raw(
        &h,
        "POST",
        "/v1/entities",
        Some("text/plain"),
        r#"{"entities":[]}"#,
    )
    .await;
    json_error(
        status,
        &headers,
        &body,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
    );

    // Missing query parameter and wrong query type -> 400 envelope.
    let v = get_error(
        &h,
        "/v1/graph/diff",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("missing field"));
    let v = get_error(
        &h,
        "/v1/graph/as-of?tx=abc",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"].as_str().unwrap().contains("tx"));
    get_error(
        &h,
        "/v1/graph/as-of?limit=abc",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;

    // Invalid path parameter -> 400 envelope.
    let v = get_error(
        &h,
        "/v1/relations/not-a-number/metrics?name=rps&from=0&to=100",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"].as_str().unwrap().contains("path"));

    // Wrong method on a known route -> 405 envelope, preserving Allow.
    let (status, headers, body) = raw(
        &h,
        "POST",
        "/v1/graph/as-of",
        Some("application/json"),
        "{}",
    )
    .await;
    json_error(
        status,
        &headers,
        &body,
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    );
    let allow = headers
        .get("allow")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        allow.contains("GET"),
        "405 must keep the Allow header, got {allow:?}"
    );
    let (status, headers, body) = raw(&h, "DELETE", "/v1/entities", None, "").await;
    json_error(
        status,
        &headers,
        &body,
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    );
    let allow = headers
        .get("allow")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        allow.contains("POST"),
        "405 must keep the Allow header, got {allow:?}"
    );
    let (status, headers, body) = raw(&h, "OPTIONS", "/v1/entities", None, "").await;
    json_error(
        status,
        &headers,
        &body,
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    );

    // Unknown route keeps its JSON envelope too.
    let (status, headers, body) = raw(&h, "GET", "/v1/not-a-route", None, "").await;
    json_error(
        status,
        &headers,
        &body,
        StatusCode::NOT_FOUND,
        "route_not_found",
    );

    // Unknown JSON fields and unknown query parameters are ignored for forward
    // compatibility (documented policy).
    let (status, headers, body) = raw(
        &h,
        "POST",
        "/v1/entities",
        Some("application/json; charset=utf-8"),
        r#"{"ignored":true,"entities":[{"kind":"container","key":"compat","valid_from":1000,"props":{},"future":"x"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(headers.get("content-type").is_some());
    let (status, v) = get(&h, "/v1/graph/as-of?t=1500&unused=1").await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["node_count"], 1, "{v}");

    // Oversized body -> 413 envelope. Use a tiny body cap and a valid JSON body
    // above it.
    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        data_dir: dir.path().join("data"),
        workers: false,
        max_body_bytes: 128,
        ..ServerConfig::default()
    };
    let state = AppState::open(cfg).unwrap();
    let small = Harness {
        app: router(state.clone()),
        state,
    };
    let big = json!({
        "entities": [{ "kind": "container", "key": "x", "valid_from": 1_000,
                       "props": { "pad": "x".repeat(256) } }]
    })
    .to_string();
    assert!(big.len() > 128);
    let (status, headers, body) = raw(
        &small,
        "POST",
        "/v1/entities",
        Some("application/json"),
        &big,
    )
    .await;
    json_error(
        status,
        &headers,
        &body,
        StatusCode::PAYLOAD_TOO_LARGE,
        "payload_too_large",
    );
}

#[tokio::test]
async fn request_validation_covers_windows_steps_and_enums() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "S", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "A", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"S"}, "dst": {"kind":"container","key":"A"},
              "type": "calls", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;

    // as_of metric overlay requires both bounds and a non-empty window.
    let v = get_error(
        &h,
        "/v1/graph/as-of?metrics=true",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("metrics=true requires both from and to"));
    get_error(
        &h,
        "/v1/graph/as-of?metrics=true&from=1000",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    let v = get_error(
        &h,
        "/v1/graph/as-of?metrics=true&from=2000&to=1000",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("window must be non-empty"));
    get_error(
        &h,
        "/v1/graph/as-of?from=1000&to=1000",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    get_error(
        &h,
        "/v1/graph/as-of?t=1500&from=1000",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    // A valid metrics window still works (no samples => empty overlay object).
    let (status, v) = get(&h, "/v1/graph/as-of?t=1500&metrics=true&from=1000&to=2000").await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["edge_count"], 1, "{v}");
    assert!(v["edges"][0]["metrics"].is_object(), "{v}");

    // history validates an explicitly empty/inverted window.
    get_error(
        &h,
        "/v1/entities/container/S/history?from=2000&to=1000",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    get_error(
        &h,
        "/v1/entities/container/S/history?from=2000&to=2000",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    let (status, v) = get(&h, "/v1/entities/container/S/history?from=0&to=3000").await;
    assert_eq!(status, StatusCode::OK, "{v}");

    // metrics endpoint: negative step and empty name are explicit 400s.
    let v = get_error(
        &h,
        "/v1/relations/1/metrics?name=rps&from=0&to=100&step=-1",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"].as_str().unwrap().contains("step"));
    get_error(
        &h,
        "/v1/relations/1/metrics?name=&from=0&to=100",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    get_error(
        &h,
        "/v1/relations/1/metrics?name=rps&from=100&to=100",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;

    // traverse enum/validation failures are consistent 400 invalid_argument.
    let base = |extra: Value| {
        let mut body = json!({
            "start": [{ "kind": "container", "key": "S" }],
            "at": 1_500
        });
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };
    let v = post_error(
        &h,
        "/v1/query/traverse",
        base(json!({ "direction": "sideways" })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown direction"));
    let v = post_error(
        &h,
        "/v1/query/traverse",
        base(json!({ "window": { "from": 2000, "to": 1000 } })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("window must be non-empty"));
    let v = post_error(
        &h,
        "/v1/query/traverse",
        base(json!({ "metric": { "name": "rps", "agg": "avg", "op": ">=", "value": 1.0 } })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("metric predicate requires a non-empty window"));
    let v = post_error(
        &h,
        "/v1/query/traverse",
        base(json!({
            "window": { "from": 0, "to": 10 },
            "metric": { "name": "rps", "agg": "median", "op": ">=", "value": 1.0 }
        })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown aggregation"));
    let v = post_error(
        &h,
        "/v1/query/traverse",
        base(json!({
            "window": { "from": 0, "to": 10 },
            "metric": { "name": "rps", "agg": "avg", "op": "~", "value": 1.0 }
        })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown comparison operator"));
    let v = post_error(
        &h,
        "/v1/query/traverse",
        base(json!({
            "window": { "from": 0, "to": 10 },
            "metric": { "name": " ", "agg": "avg", "op": ">=", "value": 1.0 }
        })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("metric name must not be empty"));
    // JSON type mismatch is 422 invalid_body; unknown JSON fields are ignored.
    post_error(
        &h,
        "/v1/query/traverse",
        base(json!({ "max_depth": 300 })),
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_body",
    )
    .await;
    post_error(
        &h,
        "/v1/query/traverse",
        base(json!({ "limit": -1 })),
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_body",
    )
    .await;
    let (status, v) = post(
        &h,
        "/v1/query/traverse",
        base(json!({ "future_option": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["nodes"].as_array().unwrap().len(), 2, "{v}");

    // path enum/validation failures.
    let path_base = |extra: Value| {
        let mut body = json!({
            "src": { "kind": "container", "key": "S" },
            "dst": { "kind": "container", "key": "A" },
            "at": 1_500
        });
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };
    let v = post_error(
        &h,
        "/v1/query/path",
        path_base(json!({ "weight": "teleport" })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown weight"));
    post_error(
        &h,
        "/v1/query/path",
        path_base(json!({ "weight": "metric" })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    let v = post_error(
        &h,
        "/v1/query/path",
        path_base(json!({
            "window": { "from": 0, "to": 10 },
            "weight": "metric",
            "metric": " "
        })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("non-empty metric name"));
    let v = post_error(
        &h,
        "/v1/query/path",
        path_base(json!({
            "window": { "from": 0, "to": 10 },
            "weight": "metric",
            "metric": "rps",
            "agg": "median"
        })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown aggregation"));
    post_error(
        &h,
        "/v1/query/path",
        path_base(json!({ "direction": "sideways" })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    post_error(
        &h,
        "/v1/query/path",
        path_base(json!({ "max_depth": 999 })),
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_body",
    )
    .await;
}

fn ids_of(value: &Value, field: &str) -> Vec<u64> {
    value[field]
        .as_array()
        .unwrap_or_else(|| panic!("missing {field}: {value}"))
        .iter()
        .map(|row| {
            row["id"]
                .as_u64()
                .unwrap_or_else(|| panic!("missing id: {row}"))
        })
        .collect()
}

#[tokio::test]
async fn graph_queries_sort_deterministically_and_paginate_without_dangling_edges() {
    let (_d, h) = harness();
    // Commit 1: A, B, C. Commit 2: B->C (edge 1), A->B (edge 2), A->C (edge 3).
    let (s, entities) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "A", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "B", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "C", "valid_from": 1_000, "props": {} }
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
            { "src": {"kind":"container","key":"B"}, "dst": {"kind":"container","key":"C"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"C"},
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
    assert_eq!(relation_ids, vec![1, 2, 3]);
    // Commit 3 updates A at vt=2000; commit 4 deletes C at vt=2500 (closing
    // B->C and A->C). The as-of instant 1500 and DURING [900,2000) still see
    // all three nodes and all three edges.
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "A", "valid_from": 2_000, "props": { "phase": "new" } }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "C", "valid_from": 2_500, "op": "delete" }
        ])),
    )
    .await;

    // Deterministic ordering: nodes ascending id, then edges ascending id.
    let mut first_body: Option<String> = None;
    for _ in 0..4 {
        let (s, v) = get(&h, "/v1/graph/as-of?t=1500").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(ids_of(&v, "nodes"), entity_ids, "{v}");
        assert_eq!(ids_of(&v, "edges"), relation_ids, "{v}");
        assert_eq!(v["total"], 6, "{v}");
        assert_eq!(v["count"], 6, "{v}");
        assert_eq!(v["total_nodes"], 3, "{v}");
        assert_eq!(v["total_edges"], 3, "{v}");
        assert_eq!(v["limit"], 1000, "{v}");
        assert_eq!(v["cursor"], "0", "{v}");
        assert!(v["next_cursor"].is_null(), "{v}");
        assert_eq!(v["has_more"], false, "{v}");
        assert_eq!(v["truncated"], false, "exact fit is not truncated: {v}");
        let serialised = v.to_string();
        if let Some(previous) = &first_body {
            assert_eq!(
                previous, &serialised,
                "repeated requests must be byte-stable"
            );
        } else {
            first_body = Some(serialised);
        }
    }

    // Page the combined 6-row stream with limit=2: nodes [1,2] -> node[3]+edge[1]
    // -> edges [2,3]. No page has an edge whose endpoint node is not in the
    // stream so far, and every row appears exactly once.
    let mut seen_nodes: Vec<u64> = Vec::new();
    let mut seen_edges: Vec<u64> = Vec::new();
    let mut cursor = "0".to_string();
    let expected_shapes = [(2usize, 0usize, "2"), (1, 1, "4"), (0, 2, "")];
    for (index, (want_nodes, want_edges, want_next)) in expected_shapes.iter().enumerate() {
        let (s, v) = get(
            &h,
            &format!("/v1/graph/as-of?t=1500&limit=2&cursor={cursor}"),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "page {index}: {v}");
        assert_eq!(v["count"], want_nodes + want_edges, "page {index}: {v}");
        assert_eq!(v["node_count"], *want_nodes, "page {index}: {v}");
        assert_eq!(v["edge_count"], *want_edges, "page {index}: {v}");
        assert_eq!(v["total"], 6, "page {index}: {v}");
        assert_eq!(v["total_nodes"], 3, "page {index}: {v}");
        assert_eq!(v["total_edges"], 3, "page {index}: {v}");
        assert_eq!(v["cursor"], cursor, "page {index}: {v}");
        let has_more = !want_next.is_empty();
        assert_eq!(v["has_more"], has_more, "page {index}: {v}");
        assert_eq!(v["truncated"], has_more, "page {index}: {v}");
        assert_eq!(
            v["next_cursor"].as_str().unwrap_or_default(),
            *want_next,
            "page {index}: {v}"
        );
        if *want_nodes == 0 {
            assert_eq!(v["next_offset"], Value::Null, "page {index}: {v}");
        } else {
            assert_eq!(v["next_offset"], want_next.parse::<u64>().unwrap());
        }
        seen_nodes.extend(ids_of(&v, "nodes"));
        seen_edges.extend(ids_of(&v, "edges"));
        cursor = want_next.to_string();
    }
    assert_eq!(seen_nodes, entity_ids, "all nodes exactly once");
    assert_eq!(seen_edges, relation_ids, "all edges exactly once");
    // The first page cut inside nodes, so it carried no edge (no dangling edge).
    let (_, page0) = get(&h, "/v1/graph/as-of?t=1500&limit=2").await;
    assert!(page0["edges"].as_array().unwrap().is_empty(), "{page0}");
    assert_eq!(page0["nodes"].as_array().unwrap().len(), 2, "{page0}");

    // Exact fit and one-row-short are distinguished; offset is an alias for
    // cursor, and both together must agree.
    let (_, exact) = get(&h, "/v1/graph/as-of?t=1500&limit=6").await;
    assert_eq!(exact["count"], 6, "{exact}");
    assert_eq!(exact["has_more"], false, "{exact}");
    assert_eq!(exact["truncated"], false, "{exact}");
    assert!(exact["next_cursor"].is_null(), "{exact}");
    let (_, short) = get(&h, "/v1/graph/as-of?t=1500&limit=5").await;
    assert_eq!(short["count"], 5, "{short}");
    assert_eq!(short["has_more"], true, "{short}");
    assert_eq!(short["truncated"], true, "{short}");
    assert_eq!(short["next_cursor"], "5", "{short}");
    let (_, offset_page) = get(&h, "/v1/graph/as-of?t=1500&limit=2&offset=2").await;
    let (_, cursor_page) = get(&h, "/v1/graph/as-of?t=1500&limit=2&cursor=2").await;
    assert_eq!(offset_page, cursor_page, "offset and cursor are aliases");
    get_error(
        &h,
        "/v1/graph/as-of?t=1500&cursor=2&offset=3",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    for bad in ["abc", "-1", "1.5", ""] {
        get_error(
            &h,
            &format!("/v1/graph/as-of?t=1500&cursor={bad}"),
            StatusCode::BAD_REQUEST,
            "invalid_argument",
        )
        .await;
    }
    let (s, beyond) = get(&h, "/v1/graph/as-of?t=1500&cursor=99").await;
    assert_eq!(s, StatusCode::OK, "{beyond}");
    assert!(beyond["nodes"].as_array().unwrap().is_empty(), "{beyond}");
    assert!(beyond["edges"].as_array().unwrap().is_empty(), "{beyond}");
    assert_eq!(beyond["count"], 0, "{beyond}");
    assert_eq!(beyond["total"], 6, "{beyond}");
    assert_eq!(beyond["has_more"], false, "{beyond}");
    assert_eq!(beyond["truncated"], false, "{beyond}");
    assert!(beyond["next_cursor"].is_null(), "{beyond}");

    // limit=0 is clamped to 1 by state.limit(); a huge limit clamps to 100000.
    let (s, clamped_low) = get(&h, "/v1/graph/as-of?t=1500&limit=0").await;
    assert_eq!(s, StatusCode::OK, "{clamped_low}");
    assert_eq!(clamped_low["limit"], 1, "{clamped_low}");
    assert_eq!(clamped_low["count"], 1, "{clamped_low}");
    assert_eq!(clamped_low["has_more"], true, "{clamped_low}");
    let (s, clamped_high) = get(&h, "/v1/graph/as-of?t=1500&limit=100001").await;
    assert_eq!(s, StatusCode::OK, "{clamped_high}");
    assert_eq!(clamped_high["limit"], 100_000, "{clamped_high}");
    assert_eq!(clamped_high["count"], 6, "{clamped_high}");
    assert_eq!(clamped_high["has_more"], false, "{clamped_high}");

    // DURING uses the same ordering, combined limit and pagination contract.
    let (_, during_all) = get(&h, "/v1/graph/during?from=900&to=2000").await;
    assert_eq!(ids_of(&during_all, "nodes"), entity_ids);
    assert_eq!(ids_of(&during_all, "edges"), relation_ids);
    assert_eq!(during_all["total"], 6, "{during_all}");
    assert_eq!(during_all["count"], 6, "{during_all}");
    assert_eq!(during_all["has_more"], false, "{during_all}");
    assert_eq!(during_all["truncated"], false, "{during_all}");
    let (_, during_exact) = get(&h, "/v1/graph/during?from=900&to=2000&limit=6").await;
    assert_eq!(during_exact["has_more"], false, "{during_exact}");
    assert_eq!(during_exact["truncated"], false, "{during_exact}");
    let (_, during_page1) = get(&h, "/v1/graph/during?from=900&to=2000&limit=4").await;
    assert_eq!(ids_of(&during_page1, "nodes"), entity_ids, "{during_page1}");
    assert_eq!(ids_of(&during_page1, "edges"), vec![1], "{during_page1}");
    assert_eq!(during_page1["has_more"], true, "{during_page1}");
    assert_eq!(during_page1["next_cursor"], "4", "{during_page1}");
    let (_, during_page2) = get(&h, "/v1/graph/during?from=900&to=2000&limit=4&cursor=4").await;
    assert!(
        during_page2["nodes"].as_array().unwrap().is_empty(),
        "{during_page2}"
    );
    assert_eq!(ids_of(&during_page2, "edges"), vec![2, 3], "{during_page2}");
    assert_eq!(during_page2["has_more"], false, "{during_page2}");
    assert_eq!(during_page2["truncated"], false, "{during_page2}");

    // DIFF deltas are sorted by id and paginated with the same metadata;
    // summary counters always describe the complete comparison.
    let (_, diff_all) = get(&h, "/v1/graph/diff?t1=1500&t2=3000").await;
    assert_eq!(diff_all["summary"]["nodes_changed"], 1, "{diff_all}");
    assert_eq!(diff_all["summary"]["nodes_removed"], 1, "{diff_all}");
    assert_eq!(diff_all["summary"]["edges_removed"], 2, "{diff_all}");
    assert_eq!(ids_of(&diff_all, "nodes"), vec![1, 3], "{diff_all}");
    assert_eq!(ids_of(&diff_all, "edges"), vec![1, 3], "{diff_all}");
    assert_eq!(diff_all["total"], 4, "{diff_all}");
    assert_eq!(diff_all["count"], 4, "{diff_all}");
    assert_eq!(diff_all["has_more"], false, "{diff_all}");
    assert_eq!(diff_all["truncated"], false, "{diff_all}");
    assert_eq!(diff_all["total_nodes"], 2, "{diff_all}");
    assert_eq!(diff_all["total_edges"], 2, "{diff_all}");
    let (_, diff_page1) = get(&h, "/v1/graph/diff?t1=1500&t2=3000&limit=2").await;
    assert_eq!(ids_of(&diff_page1, "nodes"), vec![1, 3], "{diff_page1}");
    assert!(
        diff_page1["edges"].as_array().unwrap().is_empty(),
        "{diff_page1}"
    );
    assert_eq!(diff_page1["has_more"], true, "{diff_page1}");
    assert_eq!(diff_page1["next_cursor"], "2", "{diff_page1}");
    assert_eq!(diff_page1["total"], 4, "{diff_page1}");
    assert_eq!(diff_page1["summary"]["edges_removed"], 2, "{diff_page1}");
    let (_, diff_page2) = get(&h, "/v1/graph/diff?t1=1500&t2=3000&limit=2&cursor=2").await;
    assert!(
        diff_page2["nodes"].as_array().unwrap().is_empty(),
        "{diff_page2}"
    );
    assert_eq!(ids_of(&diff_page2, "edges"), vec![1, 3], "{diff_page2}");
    assert_eq!(diff_page2["has_more"], false, "{diff_page2}");
    assert_eq!(diff_page2["truncated"], false, "{diff_page2}");
    let (_, diff_exact) = get(&h, "/v1/graph/diff?t1=1500&t2=3000&limit=4").await;
    assert_eq!(diff_exact["has_more"], false, "{diff_exact}");
    assert_eq!(diff_exact["truncated"], false, "{diff_exact}");
    let (_, diff_a) = get(&h, "/v1/graph/diff?t1=1500&t2=3000").await;
    let (_, diff_b) = get(&h, "/v1/graph/diff?t1=1500&t2=3000").await;
    assert_eq!(diff_a, diff_b, "DIFF order must be stable");
}

#[tokio::test]
async fn traverse_enforces_existence_starts_limit_and_stable_pagination() {
    let (_d, h) = harness();
    // S=1, A=2, B=3, D=4; S->A=1, S->B=2, A->D=3, B->D=4.
    let (s, entities) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "S", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "A", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "B", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "D", "valid_from": 1_000, "props": {} }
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
    let [s_id, a_id, b_id, d_id] = [entity_ids[0], entity_ids[1], entity_ids[2], entity_ids[3]];
    let (s, relations) = post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"S"}, "dst": {"kind":"container","key":"A"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"S"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"D"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"B"}, "dst": {"kind":"container","key":"D"},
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
    let [rel_sa, rel_sb, rel_ad, _rel_bd] = [
        relation_ids[0],
        relation_ids[1],
        relation_ids[2],
        relation_ids[3],
    ];

    // Starts that exist as identities but not at the queried instant are 404,
    // including when addressed by dense id. Unknown ids are also 404.
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({ "start": [{ "kind": "container", "key": "S" }], "at": 500 }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["error"]["code"], "not_found", "{v}");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("not present at the requested time"));
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({ "start": [{ "id": s_id }], "at": 500 }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({ "start": [{ "id": 999_999 }], "at": 1_500 }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({ "start": [{ "id": s_id, "kind": "container", "key": "A" }], "at": 1_500 }),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("does not match"));
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({ "start": [{ "kind": "container" }], "at": 1_500 }),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({ "start": [
            { "kind": "container", "key": "S" },
            { "kind": "container", "key": "ghost" }
        ], "at": 1_500 }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["error"]["code"], "not_found", "{v}");

    // By-id start works when the entity exists at the queried instant.
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({ "start": [{ "id": s_id }], "at": 1_500, "max_depth": 3 }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids_of(&v, "nodes"), entity_ids, "{v}");
    assert_eq!(v["total"], 4, "{v}");
    assert_eq!(v["has_more"], false, "{v}");
    assert_eq!(v["truncated"], false, "{v}");

    // Deterministic BFS discovery order and exact-fit semantics.
    let mut baseline: Option<Value> = None;
    for _ in 0..3 {
        let (s, v) = post(
            &h,
            "/v1/query/traverse",
            json!({
                "start": [{ "kind": "container", "key": "S" }],
                "at": 1_500,
                "max_depth": 3,
                "limit": 4
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(ids_of(&v, "nodes"), vec![s_id, a_id, b_id, d_id], "{v}");
        // Each non-start node's via edge: A<-S->A(1), B<-S->B(2), D<-A->D(3).
        assert_eq!(v["edges"], json!([rel_sa, rel_sb, rel_ad]), "{v}");
        assert_eq!(v["count"], 4, "{v}");
        assert_eq!(v["total"], 4, "{v}");
        assert_eq!(v["has_more"], false, "{v}");
        assert_eq!(v["truncated"], false, "exact fit: {v}");
        assert_eq!(v["limit"], 4, "{v}");
        assert_eq!(v["cursor"], "0", "{v}");
        assert!(v["next_cursor"].is_null(), "{v}");
        if let Some(previous) = &baseline {
            assert_eq!(previous, &v, "repeated traversal must be byte-stable");
        } else {
            baseline = Some(v);
        }
    }

    // Page with limit=2: [S,A] then [B,D]. Edges align with page nodes only.
    let (_, page1) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "S" }],
            "at": 1_500,
            "max_depth": 3,
            "limit": 2
        }),
    )
    .await;
    assert_eq!(ids_of(&page1, "nodes"), vec![s_id, a_id], "{page1}");
    assert_eq!(page1["edges"], json!([rel_sa]), "{page1}");
    assert_eq!(page1["count"], 2, "{page1}");
    assert_eq!(page1["total"], 4, "{page1}");
    assert_eq!(page1["has_more"], true, "{page1}");
    assert_eq!(page1["truncated"], true, "{page1}");
    assert_eq!(page1["next_cursor"], "2", "{page1}");
    let (_, page2) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "S" }],
            "at": 1_500,
            "max_depth": 3,
            "limit": 2,
            "cursor": "2"
        }),
    )
    .await;
    assert_eq!(ids_of(&page2, "nodes"), vec![b_id, d_id], "{page2}");
    assert_eq!(page2["edges"], json!([rel_sb, rel_ad]), "{page2}");
    assert_eq!(page2["has_more"], false, "{page2}");
    assert_eq!(page2["truncated"], false, "{page2}");
    assert!(page2["next_cursor"].is_null(), "{page2}");
    // The page's `path` retains the full route even where ancestors are on an
    // earlier page.
    assert_eq!(
        page2["nodes"][1]["path"],
        json!([s_id, a_id, d_id]),
        "{page2}"
    );

    // Walk all four nodes with limit=1: every row exactly once, edges exactly
    // the three via-edges in discovery order, never an edge on a start-only page.
    let mut nodes_seen: Vec<u64> = Vec::new();
    let mut edges_seen: Vec<u64> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..4 {
        let mut body = json!({
            "start": [{ "kind": "container", "key": "S" }],
            "at": 1_500,
            "max_depth": 3,
            "limit": 1
        });
        if let Some(cursor) = &cursor {
            body["cursor"] = json!(cursor);
        }
        let (s, v) = post(&h, "/v1/query/traverse", body).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        nodes_seen.extend(ids_of(&v, "nodes"));
        edges_seen.extend(
            v["edges"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e.as_u64().unwrap()),
        );
        cursor = v["next_cursor"].as_str().map(str::to_string);
    }
    assert_eq!(nodes_seen, entity_ids, "all visited nodes exactly once");
    assert_eq!(
        edges_seen,
        vec![rel_sa, rel_sb, rel_ad],
        "via edges exactly once"
    );
    assert!(cursor.is_none(), "walks ended with no next cursor");

    // Traverse limit=0 clamps to the minimum page size of 1.
    let (s, clamped) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [{ "kind": "container", "key": "S" }],
            "at": 1_500,
            "limit": 0
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{clamped}");
    assert_eq!(clamped["limit"], 1, "{clamped}");
    assert_eq!(clamped["count"], 1, "{clamped}");
    assert_eq!(clamped["has_more"], true, "{clamped}");

    // More unique starts than limit is an explicit 400, not a truncated walk.
    let v = post_error(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [
                { "kind": "container", "key": "S" },
                { "kind": "container", "key": "A" }
            ],
            "at": 1_500,
            "limit": 1
        }),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("exceeds limit"));
    // Duplicate selectors collapse to one unique seed, so this is allowed.
    let (s, v) = post(
        &h,
        "/v1/query/traverse",
        json!({
            "start": [
                { "kind": "container", "key": "S" },
                { "id": s_id }
            ],
            "at": 1_500,
            "limit": 1
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["start_count"], 1, "{v}");
    assert_eq!(v["count"], 1, "{v}");
    assert_eq!(v["has_more"], true, "{v}");

    // cursor/offset aliases and conflict handling in the POST body.
    let base_body = |extra: Value| {
        let mut body = json!({
            "start": [{ "kind": "container", "key": "S" }],
            "at": 1_500,
            "limit": 2
        });
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };
    let (_, by_cursor) = post(
        &h,
        "/v1/query/traverse",
        base_body(json!({ "cursor": "2" })),
    )
    .await;
    let (_, by_offset) = post(&h, "/v1/query/traverse", base_body(json!({ "offset": 2 }))).await;
    assert_eq!(by_cursor, by_offset, "cursor and offset are aliases");
    let v = post_error(
        &h,
        "/v1/query/traverse",
        base_body(json!({ "cursor": "2", "offset": 3 })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    assert!(v["error"]["message"].as_str().unwrap().contains("disagree"));
    post_error(
        &h,
        "/v1/query/traverse",
        base_body(json!({ "cursor": "not-an-offset" })),
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;

    // PATH existence: absent-at-time and src==dst must not fabricate a route.
    let src = json!({ "kind": "container", "key": "S" });
    let dst = json!({ "kind": "container", "key": "D" });
    let (s, v) = post(
        &h,
        "/v1/query/path",
        json!({ "src": src, "dst": src, "at": 500 }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let (s, v) = post(
        &h,
        "/v1/query/path",
        json!({ "src": src, "dst": { "id": 999_999 }, "at": 1_500 }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let (s, v) = post(
        &h,
        "/v1/query/path",
        json!({ "src": src, "dst": src, "at": 1_500 }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["found"], true, "{v}");
    assert_eq!(v["hops"], 0, "{v}");
    assert_eq!(v["cost"], 0.0, "{v}");
    assert_eq!(v["nodes"], json!([s_id]), "{v}");
    assert!(v["edges"].as_array().unwrap().is_empty(), "{v}");
    let (s, v) = post(
        &h,
        "/v1/query/path",
        json!({ "src": { "id": s_id }, "dst": { "id": s_id }, "at": 1_500 }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["found"], true, "{v}");

    // PATH tie-breaking is deterministic: S->A->D and S->B->D both cost 2;
    // the lower relation-id route (S->A=1, A->D=3) wins every time.
    let mut path_baseline: Option<Value> = None;
    for _ in 0..5 {
        let (s, v) = post(
            &h,
            "/v1/query/path",
            json!({ "src": src, "dst": dst, "at": 1_500, "max_depth": 5 }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["found"], true, "{v}");
        assert_eq!(v["hops"], 2, "{v}");
        assert_eq!(v["nodes"], json!([s_id, a_id, d_id]), "{v}");
        assert_eq!(v["edges"], json!([rel_sa, rel_ad]), "{v}");
        if let Some(previous) = &path_baseline {
            assert_eq!(previous, &v, "path tie-break must be stable");
        } else {
            path_baseline = Some(v);
        }
    }
}

#[tokio::test]
async fn history_paginates_versions_and_keeps_valid_time_order() {
    let (_d, h) = harness();
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "H", "valid_from": 1_000, "props": { "phase": "one" } }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "H", "valid_from": 1_500, "props": { "phase": "two" } }
        ])),
    )
    .await;
    post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "H", "valid_from": 2_000, "props": { "phase": "three" } }
        ])),
    )
    .await;

    // page size 2 of 3 versions
    let (s, page1) = get(
        &h,
        "/v1/entities/container/H/history?from=0&to=3000&limit=2",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{page1}");
    assert_eq!(page1["version_count"], 3, "{page1}");
    assert_eq!(page1["total"], 3, "{page1}");
    assert_eq!(page1["count"], 2, "{page1}");
    assert_eq!(page1["has_more"], true, "{page1}");
    assert_eq!(page1["truncated"], true, "{page1}");
    assert_eq!(page1["next_cursor"], "2", "{page1}");
    assert_eq!(page1["next_offset"], 2, "{page1}");
    assert_eq!(page1["versions"].as_array().unwrap().len(), 2, "{page1}");
    assert_eq!(page1["versions"][0]["valid_from"], 1_000, "{page1}");
    assert_eq!(page1["versions"][1]["valid_from"], 1_500, "{page1}");

    let (s, page2) = get(
        &h,
        "/v1/entities/container/H/history?from=0&to=3000&limit=2&cursor=2",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{page2}");
    assert_eq!(page2["version_count"], 3, "{page2}");
    assert_eq!(page2["count"], 1, "{page2}");
    assert_eq!(page2["has_more"], false, "{page2}");
    assert_eq!(page2["truncated"], false, "{page2}");
    assert!(page2["next_cursor"].is_null(), "{page2}");
    assert_eq!(page2["versions"][0]["valid_from"], 2_000, "{page2}");

    // Exact fit is not truncated.
    let (_, exact) = get(
        &h,
        "/v1/entities/container/H/history?from=0&to=3000&limit=3",
    )
    .await;
    assert_eq!(exact["count"], 3, "{exact}");
    assert_eq!(exact["has_more"], false, "{exact}");
    assert_eq!(exact["truncated"], false, "{exact}");

    // offset alias, beyond-end page, conflict and invalid cursor.
    let (_, by_offset) = get(
        &h,
        "/v1/entities/container/H/history?from=0&to=3000&limit=2&offset=2",
    )
    .await;
    assert_eq!(page2, by_offset);
    let (s, beyond) = get(
        &h,
        "/v1/entities/container/H/history?from=0&to=3000&cursor=10",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{beyond}");
    assert!(
        beyond["versions"].as_array().unwrap().is_empty(),
        "{beyond}"
    );
    assert_eq!(beyond["version_count"], 3, "{beyond}");
    assert_eq!(beyond["count"], 0, "{beyond}");
    assert_eq!(beyond["has_more"], false, "{beyond}");
    get_error(
        &h,
        "/v1/entities/container/H/history?cursor=1&offset=2",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;
    get_error(
        &h,
        "/v1/entities/container/H/history?cursor=oops",
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    )
    .await;

    // The default page still returns all three and the window order is stable
    // across repeated calls.
    let (_, all_a) = get(&h, "/v1/entities/container/H/history?from=0&to=3000").await;
    let (_, all_b) = get(&h, "/v1/entities/container/H/history?from=0&to=3000").await;
    assert_eq!(all_a, all_b);
    assert_eq!(all_a["versions"].as_array().unwrap().len(), 3, "{all_a}");
    assert_eq!(all_a["limit"], 1000, "{all_a}");
    assert_eq!(all_a["has_more"], false, "{all_a}");
}

#[tokio::test]
async fn as_of_metric_overlay_is_attached_to_the_requested_page_only() {
    let (_d, h) = harness();
    let (s, entities) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "A", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "B", "valid_from": 1_000, "props": {} },
            { "kind": "container", "key": "C", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{entities}");
    let (s, relations) = post(
        &h,
        "/v1/relations",
        relations_body(json!([
            { "src": {"kind":"container","key":"B"}, "dst": {"kind":"container","key":"C"},
              "type": "calls", "valid_from": 1_000, "props": {} },
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "valid_from": 1_000, "props": {} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{relations}");
    assert_eq!(relations["relation_ids"], json!([1, 2]));
    let (s, samples) = post(
        &h,
        "/v1/metrics",
        json!({ "samples": [
            { "src": {"kind":"container","key":"B"}, "dst": {"kind":"container","key":"C"},
              "type": "calls", "ts": 1_000, "metrics": { "rps": 10.0 } },
            { "src": {"kind":"container","key":"B"}, "dst": {"kind":"container","key":"C"},
              "type": "calls", "ts": 2_000, "metrics": { "rps": 30.0 } },
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "ts": 1_000, "metrics": { "rps": 40.0 } },
            { "src": {"kind":"container","key":"A"}, "dst": {"kind":"container","key":"B"},
              "type": "calls", "ts": 2_000, "metrics": { "rps": 60.0 } }
        ]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{samples}");

    // Reference: the full page has both edges with their overlays.
    let (s, full) = get(&h, "/v1/graph/as-of?t=1500&metrics=true&from=0&to=3000").await;
    assert_eq!(s, StatusCode::OK, "{full}");
    assert_eq!(ids_of(&full, "nodes"), vec![1, 2, 3]);
    assert_eq!(ids_of(&full, "edges"), vec![1, 2]);
    assert_eq!(full["edges"][0]["metrics"]["rps.avg"], 20.0, "{full}");
    assert_eq!(full["edges"][1]["metrics"]["rps.avg"], 50.0, "{full}");

    // 3 nodes + edge 1: the page is cut inside the node section, so there is
    // no edge (and no overlay work) but the totals still describe the full
    // deterministic stream.
    let (s, nodes_only) = get(
        &h,
        "/v1/graph/as-of?t=1500&metrics=true&from=0&to=3000&limit=3",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{nodes_only}");
    assert_eq!(ids_of(&nodes_only, "nodes"), vec![1, 2, 3]);
    assert!(
        nodes_only["edges"].as_array().unwrap().is_empty(),
        "{nodes_only}"
    );
    assert_eq!(nodes_only["node_count"], 3, "{nodes_only}");
    assert_eq!(nodes_only["edge_count"], 0, "{nodes_only}");
    assert_eq!(nodes_only["total_nodes"], 3, "{nodes_only}");
    assert_eq!(nodes_only["total_edges"], 2, "{nodes_only}");
    assert_eq!(nodes_only["total"], 5, "{nodes_only}");
    assert_eq!(nodes_only["count"], 3, "{nodes_only}");
    assert_eq!(nodes_only["next_cursor"], "3", "{nodes_only}");
    assert_eq!(nodes_only["has_more"], true, "{nodes_only}");

    // limit=4 returns exactly node 1..3 + edge 1, and the overlay on edge 1 is
    // identical to the full-page answer.
    let (s, first) = get(
        &h,
        "/v1/graph/as-of?t=1500&metrics=true&from=0&to=3000&limit=4",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{first}");
    assert_eq!(ids_of(&first, "edges"), vec![1]);
    assert_eq!(
        first["edges"][0]["metrics"], full["edges"][0]["metrics"],
        "{first}"
    );
    assert_eq!(first["total_nodes"], 3, "{first}");
    assert_eq!(first["total_edges"], 2, "{first}");
    assert_eq!(first["total"], 5, "{first}");
    assert_eq!(first["count"], 4, "{first}");
    assert_eq!(first["next_cursor"], "4", "{first}");
    assert_eq!(first["has_more"], true, "{first}");

    // A page starting at offset 3 contains only edge 1; a page at offset 4
    // contains only edge 2. Each page's single edge gets its own overlay.
    let (s, edge1) = get(
        &h,
        "/v1/graph/as-of?t=1500&metrics=true&from=0&to=3000&limit=1&cursor=3",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{edge1}");
    assert!(edge1["nodes"].as_array().unwrap().is_empty(), "{edge1}");
    assert_eq!(ids_of(&edge1, "edges"), vec![1], "{edge1}");
    assert_eq!(edge1["edges"][0]["metrics"]["rps.avg"], 20.0, "{edge1}");
    assert_eq!(edge1["next_cursor"], "4", "{edge1}");
    assert_eq!(edge1["has_more"], true, "{edge1}");

    let (s, edge2) = get(
        &h,
        "/v1/graph/as-of?t=1500&metrics=true&from=0&to=3000&limit=4&cursor=4",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{edge2}");
    assert!(edge2["nodes"].as_array().unwrap().is_empty(), "{edge2}");
    assert_eq!(ids_of(&edge2, "edges"), vec![2], "{edge2}");
    assert_eq!(
        edge2["edges"][0]["metrics"], full["edges"][1]["metrics"],
        "{edge2}"
    );
    assert_eq!(edge2["count"], 1, "{edge2}");
    assert_eq!(edge2["total"], 5, "{edge2}");
    assert_eq!(edge2["has_more"], false, "{edge2}");
    assert!(edge2["next_cursor"].is_null(), "{edge2}");

    // Exact fit returns both edges with overlays and is not marked truncated.
    let (s, exact) = get(
        &h,
        "/v1/graph/as-of?t=1500&metrics=true&from=0&to=3000&limit=5",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{exact}");
    assert_eq!(ids_of(&exact, "edges"), vec![1, 2]);
    assert_eq!(exact["edges"][0]["metrics"]["rps.avg"], 20.0, "{exact}");
    assert_eq!(exact["edges"][1]["metrics"]["rps.avg"], 50.0, "{exact}");
    assert_eq!(exact["has_more"], false, "{exact}");
    assert_eq!(exact["truncated"], false, "{exact}");
}

// ---------------------------------------------------------------------------
// NC-021: auth, CORS, rate limiting, request ids, readiness and /metrics
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bearer_auth_protects_api_and_metrics_but_not_health_or_docs() {
    const TOKEN: &str = "nc-test-token-2f4c9a";
    let (_d, h) = harness_with(|cfg| cfg.api_token = Some(TOKEN.to_string()));
    let auth = format!("Bearer {TOKEN}");

    // The three health probes are public and report auth as enabled.
    for path in ["/v1/health", "/v1/health/live", "/v1/health/ready"] {
        let (s, headers, body) = raw_with_headers(&h, "GET", path, &[], "").await;
        assert_eq!(s, StatusCode::OK, "{path}: {body}");
        assert!(headers.get("www-authenticate").is_none(), "{path}");
    }
    let (_, health) = get(&h, "/v1/health").await;
    assert_eq!(health["security"]["bearer_token_required"], true);

    // Missing credentials -> 401 unauthorized with a Bearer challenge.
    let (s, headers, body) = raw_with_headers(&h, "GET", "/v1/stats", &[], "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{body}");
    let value = json_error(s, &headers, &body, StatusCode::UNAUTHORIZED, "unauthorized");
    assert_eq!(value["error"]["message"], "bearer token required");
    assert_eq!(
        header_value(&headers, "www-authenticate"),
        "Bearer realm=\"netchronicle\""
    );
    assert!(is_request_id(header_value(&headers, "x-request-id")));
    assert_eq!(header_value(&headers, "x-content-type-options"), "nosniff");

    // Wrong token, wrong scheme and malformed headers -> invalid_token.
    let bad_headers = [
        format!("Bearer wrong-{TOKEN}"),
        format!("Basic {TOKEN}"),
        format!("Token {TOKEN}"),
        format!("Bearer {TOKEN}suffix"),
        "Bearer".to_string(),
    ];
    for bad in &bad_headers {
        let (s, headers, body) = raw_with_headers(
            &h,
            "GET",
            "/v1/stats",
            &[("authorization", bad.as_str())],
            "",
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{bad}: {body}");
        let value = json_error(
            s,
            &headers,
            &body,
            StatusCode::UNAUTHORIZED,
            "invalid_token",
        );
        assert_eq!(value["error"]["message"], "invalid bearer token");
        let challenge = header_value(&headers, "www-authenticate");
        assert!(
            challenge.contains("Bearer realm=\"netchronicle\""),
            "{challenge}"
        );
        assert!(challenge.contains("error=\"invalid_token\""), "{challenge}");
    }

    // The correct token unlocks reads and writes; the scheme is case-insensitive.
    let (s, headers, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/stats",
        &[("authorization", auth.as_str())],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(headers.get("www-authenticate").is_none());

    let entity_body = entities_body(json!([
        { "kind": "container", "key": "a", "valid_from": 1000, "props": {} }
    ]))
    .to_string();
    let (s, _, body) = raw_with_headers(
        &h,
        "POST",
        "/v1/entities",
        &[
            ("content-type", "application/json"),
            ("authorization", auth.as_str()),
        ],
        &entity_body,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");

    let lower_auth = format!("bearer {TOKEN}");
    let (s, _, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/stats",
        &[("authorization", lower_auth.as_str())],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");

    // Every /v1/ path except health is protected, including capabilities and
    // paths that would otherwise be 404 (auth runs before routing).
    let (s, _, _) = raw_with_headers(&h, "GET", "/v1/capabilities", &[], "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/capabilities",
        &[("authorization", auth.as_str())],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let (s, _, _) = raw_with_headers(&h, "GET", "/v1/nope", &[], "").await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "auth precedes routing for /v1/*"
    );
    let (s, _, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/nope",
        &[("authorization", auth.as_str())],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"]["code"],
        "route_not_found"
    );

    // /metrics requires the token and serves Prometheus text.
    let (s, _, _) = raw_with_headers(&h, "GET", "/metrics", &[], "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, headers, body) = raw_with_headers(
        &h,
        "GET",
        "/metrics",
        &[("authorization", auth.as_str())],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        header_value(&headers, "content-type"),
        "text/plain; version=0.0.4; charset=utf-8"
    );
    assert!(body.contains("netchronicle_build_info"));

    // Swagger UI, the OpenAPI document and non-/v1 paths stay public.
    let (s, _, body) = raw_with_headers(&h, "GET", "/api-doc/openapi.json", &[], "").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let (s, _, _) = raw_with_headers(&h, "GET", "/swagger/", &[], "").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = raw_with_headers(&h, "GET", "/not-an-api-route", &[], "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bearer_auth_is_disabled_by_default_and_writes_work() {
    let (_d, h) = harness();
    let (s, headers, body) = raw_with_headers(&h, "GET", "/v1/stats", &[], "").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(headers.get("www-authenticate").is_none());
    assert!(headers.get("x-request-id").is_some());
    let (s, v) = post(
        &h,
        "/v1/entities",
        entities_body(
            json!([{ "kind": "container", "key": "a", "valid_from": 1000, "props": {} }]),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, health) = get(&h, "/v1/health").await;
    assert_eq!(health["security"]["bearer_token_required"], false);
}

#[tokio::test]
async fn cors_allows_configured_origin_preflight_and_blocks_others() {
    let (_d, h) =
        harness_with(|cfg| cfg.cors_origins = vec!["https://console.example".to_string()]);

    // Allowed simple request: the exact origin is echoed and Vary is set.
    let (s, headers, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/stats",
        &[("origin", "https://console.example")],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        header_value(&headers, "access-control-allow-origin"),
        "https://console.example"
    );
    assert!(header_value(&headers, "vary")
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case("origin")));
    assert!(is_request_id(header_value(&headers, "x-request-id")));

    // Preflight: 204 with no body and the contract's CORS headers.
    let preflight = [
        ("origin", "https://console.example"),
        ("access-control-request-method", "POST"),
        (
            "access-control-request-headers",
            "authorization, content-type",
        ),
    ];
    let (s, headers, body) = raw_with_headers(&h, "OPTIONS", "/v1/entities", &preflight, "").await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{body}");
    assert!(body.is_empty(), "preflight has no body: {body:?}");
    assert_eq!(
        header_value(&headers, "access-control-allow-origin"),
        "https://console.example"
    );
    assert_eq!(
        header_value(&headers, "access-control-allow-methods"),
        "GET, POST, OPTIONS"
    );
    assert_eq!(
        header_value(&headers, "access-control-allow-headers"),
        "authorization, content-type, accept"
    );
    assert_eq!(header_value(&headers, "access-control-max-age"), "600");
    assert!(header_value(&headers, "vary").contains("Origin"));
    assert!(is_request_id(header_value(&headers, "x-request-id")));

    // An allowed Origin without Access-Control-Request-Method is not a
    // preflight and falls through to normal routing (OPTIONS -> 405).
    let (s, headers, _) = raw_with_headers(
        &h,
        "OPTIONS",
        "/v1/stats",
        &[("origin", "https://console.example")],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        header_value(&headers, "access-control-allow-origin"),
        "https://console.example"
    );

    // CORS configured but no Origin request header: Vary only, no allow-origin.
    let (s, headers, _) = raw_with_headers(&h, "GET", "/v1/stats", &[], "").await;
    assert_eq!(s, StatusCode::OK);
    assert!(headers.get("access-control-allow-origin").is_none());
    assert!(header_value(&headers, "vary")
        .to_ascii_lowercase()
        .contains("origin"));

    // A disallowed Origin is 403 cors_origin_denied for GET, POST and preflight,
    // with Vary: Origin and no Access-Control-Allow-Origin.
    let cases: [(&str, &[(&str, &str)]); 3] = [
        ("GET", &[("origin", "https://evil.example")]),
        ("POST", &[("origin", "https://evil.example")]),
        (
            "OPTIONS",
            &[
                ("origin", "https://evil.example"),
                ("access-control-request-method", "GET"),
            ],
        ),
    ];
    for (method, request_headers) in cases {
        let (s, headers, body) =
            raw_with_headers(&h, method, "/v1/stats", request_headers, "").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method}: {body}");
        let value = json_error(
            s,
            &headers,
            &body,
            StatusCode::FORBIDDEN,
            "cors_origin_denied",
        );
        assert_eq!(
            value["error"]["message"],
            "origin is not allowed by NC_CORS_ORIGINS"
        );
        assert!(
            headers.get("access-control-allow-origin").is_none(),
            "{method}: a denied origin must not get ACAO"
        );
        assert!(header_value(&headers, "vary")
            .to_ascii_lowercase()
            .contains("origin"));
        assert!(is_request_id(header_value(&headers, "x-request-id")));
    }
}

#[tokio::test]
async fn cors_wildcard_allows_any_origin_and_echoes_star() {
    let (_d, h) = harness_with(|cfg| cfg.cors_origins = vec!["*".to_string()]);
    let (s, headers, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/stats",
        &[("origin", "https://anything.example")],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(header_value(&headers, "access-control-allow-origin"), "*");
    assert!(header_value(&headers, "vary")
        .to_ascii_lowercase()
        .contains("origin"));

    let (s, headers, _) = raw_with_headers(
        &h,
        "OPTIONS",
        "/v1/entities",
        &[
            ("origin", "http://localhost:5173"),
            ("access-control-request-method", "POST"),
        ],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(header_value(&headers, "access-control-allow-origin"), "*");
    assert_eq!(header_value(&headers, "access-control-max-age"), "600");

    let (_, health) = get(&h, "/v1/health").await;
    assert_eq!(health["security"]["cors_enabled"], true);
    assert_eq!(health["security"]["cors_origins"], json!(["*"]));
}

#[tokio::test]
async fn cors_preflight_bypasses_auth_and_cors_errors_precede_auth() {
    let (_d, h) = harness_with(|cfg| {
        cfg.api_token = Some("cors-token".to_string());
        cfg.cors_origins = vec!["https://console.example".to_string()];
    });

    // Allowed preflight without any token: 204, before auth.
    let (s, headers, body) = raw_with_headers(
        &h,
        "OPTIONS",
        "/v1/entities",
        &[
            ("origin", "https://console.example"),
            ("access-control-request-method", "POST"),
        ],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        header_value(&headers, "access-control-allow-origin"),
        "https://console.example"
    );

    // Disallowed origin: 403 (not 401) even without a token.
    let (s, headers, body) = raw_with_headers(
        &h,
        "POST",
        "/v1/entities",
        &[
            ("origin", "https://evil.example"),
            ("content-type", "application/json"),
        ],
        "{}",
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    json_error(
        s,
        &headers,
        &body,
        StatusCode::FORBIDDEN,
        "cors_origin_denied",
    );
    assert!(headers.get("access-control-allow-origin").is_none());

    // Allowed origin, missing token: 401 still carries the CORS header.
    let (s, headers, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/stats",
        &[("origin", "https://console.example")],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(
        header_value(&headers, "access-control-allow-origin"),
        "https://console.example"
    );
    assert_eq!(
        header_value(&headers, "www-authenticate"),
        "Bearer realm=\"netchronicle\""
    );

    // Allowed origin plus a valid token succeeds.
    let (s, headers, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/stats",
        &[
            ("origin", "https://console.example"),
            ("authorization", "Bearer cors-token"),
        ],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        header_value(&headers, "access-control-allow-origin"),
        "https://console.example"
    );
}

#[tokio::test]
async fn cors_is_off_by_default_and_options_keeps_existing_405() {
    let (_d, h) = harness();
    let (s, headers, body) = raw_with_headers(
        &h,
        "GET",
        "/v1/stats",
        &[("origin", "https://console.example")],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    for name in [
        "access-control-allow-origin",
        "access-control-allow-methods",
        "access-control-allow-headers",
        "vary",
    ] {
        assert!(headers.get(name).is_none(), "unexpected CORS header {name}");
    }

    let (s, headers, body) = raw_with_headers(
        &h,
        "OPTIONS",
        "/v1/stats",
        &[
            ("origin", "https://console.example"),
            ("access-control-request-method", "GET"),
        ],
        "",
    )
    .await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED, "{body}");
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["error"]["code"], "method_not_allowed");
    assert!(headers.get("access-control-allow-origin").is_none());
    assert!(headers.get("vary").is_none());
    assert!(is_request_id(header_value(&headers, "x-request-id")));
}

#[tokio::test]
async fn rate_limit_returns_429_with_retry_headers_and_exempts_health() {
    let (_d, h) = harness_with(|cfg| {
        cfg.rate_limit_rps = 1;
        cfg.rate_limit_burst = 1;
    });

    // Health probes are exempt even before the bucket is consumed.
    for path in ["/v1/health", "/v1/health/live", "/v1/health/ready"] {
        let (s, headers, body) = raw_with_headers(&h, "GET", path, &[], "").await;
        assert_eq!(s, StatusCode::OK, "{path}: {body}");
        assert!(
            headers.get("x-ratelimit-limit").is_none(),
            "health probes are not rate limited: {path}"
        );
    }

    // First non-health request consumes the single token.
    let (s, headers, body) = raw_with_headers(&h, "GET", "/v1/stats", &[], "").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(header_value(&headers, "x-ratelimit-limit"), "1");
    assert_eq!(header_value(&headers, "x-ratelimit-remaining"), "0");

    // The next one is limited.
    let (s, headers, body) = raw_with_headers(&h, "GET", "/v1/stats", &[], "").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let value = json_error(
        s,
        &headers,
        &body,
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
    );
    assert_eq!(
        value["error"]["message"],
        "rate limit exceeded; retry later"
    );
    let retry_after: u64 = header_value(&headers, "retry-after")
        .parse()
        .expect("Retry-After must be a numeric number of seconds");
    assert!(retry_after >= 1, "retry-after must be at least one second");
    assert_eq!(header_value(&headers, "x-ratelimit-limit"), "1");
    assert_eq!(header_value(&headers, "x-ratelimit-remaining"), "0");
    assert!(is_request_id(header_value(&headers, "x-request-id")));
    assert_eq!(header_value(&headers, "x-content-type-options"), "nosniff");

    // Health probes still bypass the exhausted bucket.
    for path in ["/v1/health", "/v1/health/live", "/v1/health/ready"] {
        let (s, _, body) = raw_with_headers(&h, "GET", path, &[], "").await;
        assert_eq!(s, StatusCode::OK, "{path}: {body}");
    }

    // /metrics is not exempt: it shares the same per-peer bucket.
    let (s, headers, body) = raw_with_headers(&h, "GET", "/metrics", &[], "").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(header_value(&headers, "retry-after").parse::<u64>().is_ok());
}

#[tokio::test]
async fn rate_limit_keys_buckets_by_connect_info_peer_ip() {
    let (_d, h) = harness_with(|cfg| {
        cfg.rate_limit_rps = 1;
        cfg.rate_limit_burst = 1;
    });
    let request = |ip: &str| {
        let addr: std::net::SocketAddr = format!("{ip}:40000").parse().unwrap();
        let mut req = Request::builder()
            .uri("/v1/stats")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(addr));
        req
    };

    let first = h.app.clone().oneshot(request("203.0.113.7")).await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let second = h.app.clone().oneshot(request("203.0.113.7")).await.unwrap();
    assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
    let other = h.app.clone().oneshot(request("203.0.113.8")).await.unwrap();
    assert_eq!(other.status(), StatusCode::OK);
}

#[tokio::test]
async fn readiness_reports_corrupt_snapshot_and_torn_wal_while_health_stays_200() {
    let (_d, h) = harness();
    let (s, _) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1000, "props": {} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    h.state.db.checkpoint_graph().unwrap().expect("snapshot");

    let data_dir = h.state.config.data_dir.clone();
    let snapshot_path = data_dir.join("engine").join("graph").join("snapshot.ncs");
    let snapshot_bytes = std::fs::read(&snapshot_path).unwrap();
    assert!(snapshot_bytes.len() > 16);

    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::OK, "{ready}");
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["storage"]["snapshot_present"], true);
    assert!(ready["storage"]["snapshot_commit_seq"].as_u64().is_some());

    // Corrupt the snapshot while the database is live.
    std::fs::write(&snapshot_path, b"corrupted snapshot bytes").unwrap();
    let (s, health) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK, "{health}");
    assert_eq!(health["status"], "degraded");
    assert_eq!(health["ready"], false);
    assert_eq!(health["live"], true);
    assert_eq!(health["metadata_ok"], true);
    assert_eq!(health["metrics_ok"], true);
    assert_eq!(health["storage_ok"], false);
    assert_eq!(health["storage"]["ok"], false);
    assert_eq!(health["storage"]["snapshot_present"], true);
    assert!(health["storage"]["snapshot_commit_seq"].is_null());
    assert!(
        health["storage"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue.as_str().unwrap().contains("snapshot")),
        "{health}"
    );
    assert!(
        health["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning.as_str().unwrap().contains("snapshot")),
        "storage issues surface as warnings: {health}"
    );
    assert_eq!(health["checks"]["storage"], false);

    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{ready}");
    assert_eq!(ready["status"], "not_ready");
    assert_eq!(ready["ready"], false);
    assert_eq!(ready["live"], true);
    assert_eq!(ready["storage_ok"], false);
    assert!(
        ready.get("error").is_none(),
        "a not-ready 503 carries the health payload, not ErrorEnvelope: {ready}"
    );
    assert_eq!(ready["storage"]["ok"], false);

    // Liveness is unaffected by storage corruption.
    let (s, live) = get(&h, "/v1/health/live").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(live["status"], "ok");
    assert_eq!(live["live"], true);
    assert_eq!(live["shutting_down"], false);

    // Restoring the snapshot restores readiness: the probe re-reads every call.
    std::fs::write(&snapshot_path, &snapshot_bytes).unwrap();
    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::OK, "{ready}");
    assert_eq!(ready["status"], "ready");

    // Torn WAL tail: append junk bytes while the database is live.
    let wal_path = data_dir.join("engine").join("graph").join("graph.wal");
    let before = std::fs::metadata(&wal_path).unwrap().len();
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&wal_path)
            .unwrap();
        file.write_all(&[0xde, 0xad, 0xbe, 0xef]).unwrap();
        file.sync_all().unwrap();
    }
    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{ready}");
    assert_eq!(ready["status"], "not_ready");
    assert_eq!(ready["storage"]["wal_truncated_tail"], true);
    assert_eq!(ready["storage"]["wal_bytes"], before + 4);
    assert!(ready["storage"]["wal_valid_bytes"].as_u64().unwrap() < before + 4);
    assert!(
        ready["storage"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue.as_str().unwrap().contains("WAL has a torn tail")),
        "{ready}"
    );
    let (s, health) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(health["status"], "degraded");
    assert_eq!(health["storage_ok"], false);
    assert_eq!(health["checks"]["storage"], false);

    // Truncating the junk tail restores readiness again.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&wal_path)
        .unwrap();
    file.set_len(before).unwrap();
    drop(file);
    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::OK, "{ready}");
    assert_eq!(ready["status"], "ready");
}

#[tokio::test]
async fn readiness_reports_missing_metric_segment() {
    let (_d, h) = harness();
    h.state
        .db
        .ingest_metrics(&[MetricSample {
            owner: Owner::Relation(RelationId(1)),
            metric: "rps".into(),
            ts: 1_000,
            value: 42.0,
        }])
        .unwrap();
    h.state.db.flush_metrics().unwrap().expect("segment");
    let meta = h.state.db.metrics().segments()[0].clone();
    std::fs::remove_file(&meta.path).unwrap();

    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{ready}");
    assert_eq!(ready["status"], "not_ready");
    assert_eq!(ready["ready"], false);
    assert_eq!(
        ready["metrics_ok"], true,
        "startup reconciliation was healthy"
    );
    assert_eq!(ready["storage_ok"], false);
    assert_eq!(ready["storage"]["ok"], false);
    assert_eq!(ready["storage"]["segments"], 1);
    assert_eq!(ready["storage"]["missing_segments"], json!([meta.id]));
    assert!(
        ready["storage"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue.as_str().unwrap().contains("metric segment")),
        "{ready}"
    );

    let (s, health) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(health["status"], "degraded");
    assert_eq!(health["metadata_ok"], true);
    assert_eq!(health["metrics_ok"], true);
    assert_eq!(health["storage_ok"], false);
    assert_eq!(health["ready"], false);
}

#[tokio::test]
async fn graceful_shutdown_flips_readiness_but_liveness_stays_ok() {
    let (_d, h) = harness();
    h.state.request_shutdown();

    let (s, health) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(health["status"], "degraded");
    assert_eq!(health["shutting_down"], true);
    assert_eq!(health["ready"], false);
    assert_eq!(health["live"], true);
    assert_eq!(health["checks"]["shutting_down"], true);
    assert!(
        health["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning == "server is shutting down"),
        "{health}"
    );

    let (s, ready) = get(&h, "/v1/health/ready").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{ready}");
    assert_eq!(ready["status"], "not_ready");
    assert_eq!(ready["shutting_down"], true);
    assert_eq!(ready["ready"], false);

    let (s, live) = get(&h, "/v1/health/live").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(live["status"], "ok");
    assert_eq!(live["live"], true);
    assert_eq!(live["shutting_down"], true);
}

#[tokio::test]
async fn health_reports_effective_security_and_limits() {
    let (_d, h) = harness_with(|cfg| {
        cfg.api_token = Some("limits-token".to_string());
        cfg.cors_origins = vec!["https://console.example".to_string()];
        cfg.request_timeout_ms = 5_000;
        cfg.rate_limit_rps = 10;
        cfg.rate_limit_burst = 0;
        cfg.max_in_flight = 4;
    });
    let (s, health) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK, "{health}");
    assert_eq!(health["security"]["bearer_token_required"], true);
    assert_eq!(health["security"]["cors_enabled"], true);
    assert_eq!(
        health["security"]["cors_origins"],
        json!(["https://console.example"])
    );
    assert_eq!(health["limits"]["max_body_bytes"], 32 * 1024 * 1024);
    assert_eq!(health["limits"]["request_timeout_ms"], 5_000);
    assert_eq!(health["limits"]["rate_limit_rps"], 10);
    assert_eq!(
        health["limits"]["rate_limit_burst"], 10,
        "burst 0 means use rps"
    );
    assert_eq!(health["limits"]["max_in_flight"], 4);
    assert!(
        !health.to_string().contains("limits-token"),
        "the token must never appear in the health payload"
    );
}

fn sample_value(body: &str, prefix: &str) -> Option<f64> {
    body.lines().find_map(|line| {
        line.strip_prefix(prefix)
            .and_then(|rest| rest.trim().parse::<f64>().ok())
    })
}

/// Basic Prometheus text exposition sanity: HELP/TYPE pairing, resolvable
/// families, unique samples, finite numeric values and LF termination.
fn assert_valid_prometheus_exposition(body: &str) {
    assert!(
        body.ends_with('\n'),
        "exposition must be newline-terminated"
    );
    assert!(!body.contains('\r'), "LF line endings expected");
    let mut help: BTreeSet<String> = BTreeSet::new();
    let mut types: BTreeSet<String> = BTreeSet::new();
    let mut samples: BTreeSet<String> = BTreeSet::new();
    for line in body.lines() {
        assert!(!line.is_empty(), "unexpected blank line");
        if let Some(rest) = line.strip_prefix("# HELP ") {
            let name = rest.split_whitespace().next().expect("HELP metric name");
            assert!(help.insert(name.to_string()), "duplicate HELP for {name}");
            continue;
        }
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let mut parts = rest.split_whitespace();
            let name = parts.next().expect("TYPE metric name");
            let kind = parts.next().expect("TYPE metric kind");
            assert!(
                matches!(
                    kind,
                    "counter" | "gauge" | "summary" | "histogram" | "untyped"
                ),
                "unexpected metric type {kind:?} for {name}"
            );
            assert!(types.insert(name.to_string()), "duplicate TYPE for {name}");
            continue;
        }
        assert!(!line.starts_with('#'), "unexpected comment: {line}");
        let (left, right) = line.rsplit_once(' ').expect("sample must have a value");
        let value: f64 = right
            .parse()
            .unwrap_or_else(|_| panic!("bad sample value: {line}"));
        assert!(value.is_finite(), "non-finite sample value: {line}");
        let (sample_name, labels) = match left.split_once('{') {
            Some((name, rest)) => {
                assert!(rest.ends_with('}'), "unbalanced labels: {line}");
                (name, Some(rest))
            }
            None => (left, None),
        };
        assert!(!sample_name.is_empty());
        let family = if types.contains(sample_name) {
            sample_name.to_string()
        } else if let Some(stem) = sample_name
            .strip_suffix("_sum")
            .or_else(|| sample_name.strip_suffix("_count"))
        {
            assert!(
                types.contains(stem),
                "sample {sample_name} has no TYPE for summary family {stem}"
            );
            stem.to_string()
        } else {
            panic!("sample {sample_name} has no TYPE");
        };
        assert!(help.contains(&family), "family {family} has no HELP");
        let identity = match labels {
            Some(labels) => format!("{sample_name}{labels}"),
            None => sample_name.to_string(),
        };
        assert!(samples.insert(identity), "duplicate sample: {line}");
    }
    assert_eq!(help, types, "every family must have both HELP and TYPE");
    assert!(!samples.is_empty(), "exposition has no samples");
}

#[tokio::test]
async fn metrics_endpoint_exposes_prometheus_text_with_request_query_job_and_storage_series() {
    let (_d, h) = harness();

    // First scrape: all static series (zero-valued query/job series and storage
    // gauges) are present before any traffic has been counted.
    let (s, headers, body) = raw_with_headers(&h, "GET", "/metrics", &[], "").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        header_value(&headers, "content-type"),
        "text/plain; version=0.0.4; charset=utf-8"
    );
    assert!(is_request_id(header_value(&headers, "x-request-id")));
    assert_valid_prometheus_exposition(&body);
    assert!(body.contains("# TYPE netchronicle_build_info gauge"));
    assert!(body.contains("# TYPE netchronicle_http_requests_total counter"));
    assert!(body.contains("# TYPE netchronicle_http_request_duration_seconds summary"));
    assert_eq!(
        sample_value(
            &body,
            &format!(
                "netchronicle_build_info{{version=\"{}\"}} ",
                nc_core::VERSION
            )
        ),
        Some(1.0)
    );
    assert!(sample_value(&body, "netchronicle_uptime_seconds ").unwrap() >= 0.0);
    assert!(sample_value(&body, "netchronicle_http_requests_in_flight ").unwrap() >= 0.0);
    assert_eq!(
        sample_value(&body, "netchronicle_metrics_recovery_healthy "),
        Some(1.0)
    );
    for name in [
        "netchronicle_graph_entities",
        "netchronicle_graph_relations",
        "netchronicle_graph_versions",
        "netchronicle_graph_anchors",
        "netchronicle_graph_commit_seq",
        "netchronicle_metric_series",
        "netchronicle_metric_segments",
        "netchronicle_metric_buffered_points",
        "netchronicle_metric_segment_bytes",
    ] {
        assert_eq!(
            sample_value(&body, &format!("{name} ")),
            Some(0.0),
            "{name} must be present at zero on a fresh database"
        );
    }
    assert_eq!(
        sample_value(&body, "netchronicle_graph_wal_bytes "),
        Some(8.0),
        "a fresh WAL contains only its 8-byte header"
    );
    for route in [
        "/v1/graph/as-of",
        "/v1/graph/during",
        "/v1/graph/diff",
        "/v1/query/traverse",
        "/v1/query/path",
        "/v1/entities/{kind}/{key}/history",
        "/v1/relations/{id}/metrics",
        "/v1/changes",
    ] {
        assert_eq!(
            sample_value(
                &body,
                &format!("netchronicle_query_duration_seconds_count{{route=\"{route}\"}} ")
            ),
            Some(0.0),
            "{route} count"
        );
        assert_eq!(
            sample_value(
                &body,
                &format!("netchronicle_query_duration_seconds_sum{{route=\"{route}\"}} ")
            ),
            Some(0.0),
            "{route} sum"
        );
    }
    for job in [
        "metrics.flush",
        "graph.checkpoint",
        "catalog.persist",
        "retention.gc",
    ] {
        for status in ["succeeded", "failed"] {
            assert_eq!(
                sample_value(
                    &body,
                    &format!("netchronicle_job_runs_total{{job=\"{job}\",status=\"{status}\"}} ")
                ),
                Some(0.0),
                "{job}/{status}"
            );
        }
        assert_eq!(
            sample_value(
                &body,
                &format!("netchronicle_job_duration_seconds_count{{job=\"{job}\"}} ")
            ),
            Some(0.0),
            "{job} duration count"
        );
    }

    // Traffic: a health read, a query-route read, a synchronous manual job run
    // (the harness has workers disabled) and one graph write.
    let (s, _) = get(&h, "/v1/health").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = get(&h, "/v1/changes").await;
    assert_eq!(s, StatusCode::OK);
    // A relation-metrics request must land on the canonical `{id}` route
    // template used by the pre-registered query-duration series. (404 on a
    // fresh DB is fine: the route label is recorded regardless of status.)
    let (_, _) = get(&h, "/v1/relations/1/metrics?name=rps&from=0&to=10").await;
    let (s, job) = post(&h, "/v1/jobs/metrics.flush/run", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{job}");
    let (s, _) = post(
        &h,
        "/v1/entities",
        entities_body(json!([
            { "kind": "container", "key": "a", "valid_from": 1000, "props": {} }
        ])),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let (s, _, body) = raw_with_headers(&h, "GET", "/metrics", &[], "").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_valid_prometheus_exposition(&body);
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_http_requests_total{method=\"GET\",route=\"/v1/health\",status=\"200\"} "
        ),
        Some(1.0)
    );
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_http_requests_total{method=\"GET\",route=\"/v1/changes\",status=\"200\"} "
        ),
        Some(1.0)
    );
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_http_request_duration_seconds_count{method=\"GET\",route=\"/v1/health\"} "
        ),
        Some(1.0)
    );
    assert!(sample_value(
        &body,
        "netchronicle_http_request_duration_seconds_sum{method=\"GET\",route=\"/v1/health\"} "
    )
    .is_some());
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_query_duration_seconds_count{route=\"/v1/changes\"} "
        ),
        Some(1.0)
    );
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_query_duration_seconds_count{route=\"/v1/relations/{id}/metrics\"} "
        ),
        Some(1.0),
        "relation metrics requests must use the canonical {{id}} route template"
    );
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_query_duration_seconds_count{route=\"/v1/graph/as-of\"} "
        ),
        Some(0.0)
    );
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_job_runs_total{job=\"metrics.flush\",status=\"succeeded\"} "
        ),
        Some(1.0)
    );
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_job_duration_seconds_count{job=\"metrics.flush\"} "
        ),
        Some(1.0)
    );
    assert!(sample_value(
        &body,
        "netchronicle_job_duration_seconds_sum{job=\"metrics.flush\"} "
    )
    .is_some());
    assert_eq!(
        sample_value(&body, "netchronicle_graph_entities "),
        Some(1.0)
    );
    assert_eq!(
        sample_value(&body, "netchronicle_graph_versions "),
        Some(1.0)
    );
    assert_eq!(
        sample_value(&body, "netchronicle_graph_commit_seq "),
        Some(1.0)
    );
    assert!(sample_value(&body, "netchronicle_graph_wal_bytes ").unwrap() > 8.0);

    // The first /metrics scrape is counted on the next scrape, since requests
    // are recorded after their response has been produced.
    assert_eq!(
        sample_value(
            &body,
            "netchronicle_http_requests_total{method=\"GET\",route=\"/metrics\",status=\"200\"} "
        ),
        Some(1.0)
    );
}

#[tokio::test]
async fn every_response_carries_a_fresh_request_id() {
    let (_d, h) = harness();
    let (s, headers, _) = raw_with_headers(&h, "GET", "/v1/health", &[], "").await;
    assert_eq!(s, StatusCode::OK);
    let first = header_value(&headers, "x-request-id").to_string();
    assert!(
        is_request_id(&first),
        "not 32 lowercase hex chars: {first:?}"
    );
    assert_eq!(header_value(&headers, "x-content-type-options"), "nosniff");

    let (_, headers, _) = raw_with_headers(&h, "GET", "/v1/health", &[], "").await;
    let second = header_value(&headers, "x-request-id").to_string();
    assert!(is_request_id(&second));
    assert_ne!(first, second, "every request gets a fresh id");

    // Error responses carry the same header: 404 fallback, 405 and 400.
    let (s, headers, body) = raw_with_headers(&h, "GET", "/v1/nope", &[], "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    json_error(s, &headers, &body, StatusCode::NOT_FOUND, "route_not_found");
    let not_found_id = header_value(&headers, "x-request-id").to_string();
    assert!(is_request_id(&not_found_id));
    assert_ne!(not_found_id, first);

    let (s, headers, _) = raw_with_headers(&h, "DELETE", "/v1/stats", &[], "").await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    assert!(is_request_id(header_value(&headers, "x-request-id")));

    let (s, headers, body) = raw_with_headers(
        &h,
        "POST",
        "/v1/entities",
        &[("content-type", "application/json")],
        "{not json",
    )
    .await;
    json_error(
        s,
        &headers,
        &body,
        StatusCode::BAD_REQUEST,
        "invalid_argument",
    );
    assert!(is_request_id(header_value(&headers, "x-request-id")));
}

#[tokio::test]
async fn worker_runtime_records_job_metrics_from_terminal_execute_outcomes() {
    let (_d, h) = harness_with(|cfg| {
        cfg.workers = true;
        cfg.metrics_flush_secs = 1;
    });
    let handle = nc_server::workers::spawn(h.state.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut body;
    loop {
        let (s, _, text) = raw_with_headers(&h, "GET", "/metrics", &[], "").await;
        assert_eq!(s, StatusCode::OK);
        body = text;
        if sample_value(
            &body,
            "netchronicle_job_runs_total{job=\"metrics.flush\",status=\"succeeded\"} ",
        )
        .unwrap_or(0.0)
            >= 1.0
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the worker runtime did not run metrics.flush in time:\n{body}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    h.state.request_shutdown();
    handle.await.expect("worker runtime should stop cleanly");

    assert!(
        sample_value(
            &body,
            "netchronicle_job_duration_seconds_count{job=\"metrics.flush\"} "
        )
        .unwrap_or(0.0)
            >= 1.0,
        "worker job runs must be reflected in job duration count:\n{body}"
    );
    assert!(
        sample_value(
            &body,
            "netchronicle_job_duration_seconds_sum{job=\"metrics.flush\"} "
        )
        .is_some(),
        "worker job runs must be reflected in job duration sum:\n{body}"
    );
}
