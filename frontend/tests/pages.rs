//! In-process integration tests for the query and operations pages
//! (traverse, path, history, metrics, changes, write, jobs, API reference),
//! driven against the mock backend and the canonical fixtures.

mod support;

use support::{MockRequest, MockResponse, TestApp, canonical_handler, fixture};
use topcoat::router::StatusCode;

const K0: &str = "2024-01-15T10:30:00Z";
const K5: &str = "2024-01-15T10:32:30Z";
const K8: &str = "2024-01-15T10:34:00Z";
const K10: &str = "2024-01-15T10:35:00Z";
const K12: &str = "2024-01-15T10:36:00Z";
const K20: &str = "2024-01-15T10:40:00Z";

fn enc(value: &str) -> String {
    netchronicle_console::client::encode_segment(value)
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{key}={}", enc(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn assert_contains(body: &str, needles: &[&str]) {
    for needle in needles {
        assert!(
            body.contains(needle),
            "missing {needle:?} in body:\n{}",
            body.chars().take(7000).collect::<String>()
        );
    }
}

// ---------------------------------------------------------------------------
// Traverse
// ---------------------------------------------------------------------------

#[tokio::test]
async fn traverse_scenario_t2_renders_visited_subgraph_and_metric_predicate() {
    let app = TestApp::new();
    let uri = format!(
        "/traverse?start={}&at={}&wfrom={}&wto={}&max_depth=2&direction=out&rel_types=calls&metric=rps&agg=avg&op=%3E%3D&value=180",
        enc("container:docker://api-7d9"),
        enc(K8),
        enc(K0),
        enc(K10)
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "<title>Traverse · NetChronicle Console</title>",
            "<h1>Traverse</h1>",
            "Traversal query",
            "AS OF 2024-01-15 10:34:00 UTC",
            "Metric predicate: rps avg &gt;= 180",
            "Metric predicate: rps avg &gt;= 180",
            "Visited nodes",
            "Traversed edges",
            "2 rows",
            "docker://api-7d9",
            "docker://cache-1",
            "class=\"graph-svg\"",
            "node-tone-start",
            "node-tone-highlight",
            "edge-tone-highlight",
            "href=\"/metrics?id=2&amp;name=rps",
            "role=\"region\"",
        ],
    );
    // The metric predicate was actually sent with a window, plus the follow-up
    // AS OF snapshot used to resolve node and edge labels.
    let traverse_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/query/traverse")
        .expect("traverse request");
    assert!(traverse_request.body.contains("\"metric\""));
    assert!(traverse_request.body.contains("\"name\":\"rps\""));
    assert!(
        traverse_request
            .body
            .contains("\"from\":\"2024-01-15T10:30:00Z\"")
    );
    assert!(
        traverse_request
            .body
            .contains("\"to\":\"2024-01-15T10:35:00Z\"")
    );
    assert!(traverse_request.body.contains("\"max_depth\":2"));
    assert!(traverse_request.body.contains("\"rel_types\":[\"calls\"]"));
    assert!(
        app.backend
            .requests()
            .iter()
            .any(|request| request.path == "/v1/graph/as-of"),
        "traverse resolves labels with an AS OF snapshot"
    );
}

#[tokio::test]
async fn traverse_without_metric_follows_all_live_edges() {
    let app = TestApp::new();
    let uri = format!(
        "/traverse?start={}&at={}&max_depth=2&direction=out",
        enc("container:docker://api-7d9"),
        enc(K8)
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::OK);
    // The mock returns T1 (3 nodes) when no metric predicate is present.
    assert_contains(
        &response.body,
        &[
            "3 nodes",
            "docker://db-1",
            "docker://cache-1",
            "docker://api-7d9",
        ],
    );
    let traverse_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/query/traverse")
        .expect("traverse request");
    assert!(!traverse_request.body.contains("\"metric\""));
}

#[tokio::test]
async fn traverse_validates_inputs_but_still_renders_the_form() {
    let app = TestApp::new();
    // Missing start: guidance state, no backend call.
    let response = app.get("/traverse").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &["Start entity", "Run traversal", "kind:key"],
    );
    assert!(
        app.backend
            .paths()
            .iter()
            .all(|path| path != "/v1/query/traverse")
    );

    // Inverted metric window is rejected locally (the backend validates it too).
    let uri = format!(
        "/traverse?start={}&at={}&wfrom={}&wto={}&metric=rps&value=180",
        enc("container:docker://api-7d9"),
        enc(K8),
        enc(K10),
        enc(K0)
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(
        &response.body,
        &[
            "Check the query fields",
            "Metric window must be non-empty",
            "Run traversal",
        ],
    );
    assert!(
        app.backend
            .paths()
            .iter()
            .all(|path| path != "/v1/query/traverse")
    );

    // Bad numeric fields are named.
    let response = app
        .get("/traverse?start=container:api-1&max_depth=999")
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(&response.body, &["max_depth must be"]);
}

#[tokio::test]
async fn traverse_backend_error_mirrors_status() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/query/traverse" {
            return MockResponse::error(404, "not_found", "entity container:missing not found");
        }
        canonical_handler(request)
    });
    let response = app.get("/traverse?start=container:missing").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_contains(
        &response.body,
        &[
            "The backend has no such record",
            "entity container:missing not found",
            "Retry",
        ],
    );
}

// ---------------------------------------------------------------------------
// Path
// ---------------------------------------------------------------------------

#[tokio::test]
async fn path_metric_weight_scenario_p2_renders_route_and_steps() {
    let app = TestApp::new();
    let uri = format!(
        "/path?src={}&dst={}&at={}&wfrom={}&wto={}&max_depth=8&direction=out&weight=metric&metric=latency_p99&agg=avg",
        enc("container:docker://api-7d9"),
        enc("container:docker://db-1"),
        enc(K5),
        enc(K0),
        enc(K10)
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "<h1>Path finder</h1>",
            "route found",
            "8.675",
            "cache-1",
            "Route steps",
            "2 steps",
            "calls",
            "queries",
            "class=\"graph-svg\"",
            "node-tone-start",
            "node-tone-end",
            "edge-tone-path",
            "href=\"/metrics?id=2",
            "href=\"/metrics?id=6",
            "Metric-weighted: cost is the sum of per-edge latency_p99 (avg)",
        ],
    );
    let path_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/query/path")
        .expect("path request");
    assert!(path_request.body.contains("\"weight\":\"metric\""));
    assert!(path_request.body.contains("\"metric\":\"latency_p99\""));
    assert!(path_request.body.contains("2024-01-15T10:30:00Z"));
    assert!(path_request.body.contains("2024-01-15T10:35:00Z"));
    assert!(
        !response.body.contains("NC-009") && !response.body.contains("hops vs route length"),
        "the fixed PATH must not show the old NC-009 warning"
    );
}

#[tokio::test]
async fn path_not_found_renders_empty_state_and_validation_errors_render_400() {
    let app = TestApp::new();
    let uri = format!(
        "/path?src={}&dst={}&at={}&max_depth=8&direction=out",
        enc("container:docker://api-7d9"),
        enc("container:docker://db-1"),
        enc(K12)
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "No route found",
            "no route found",
            "Path finder",
            "For weight = metric",
            "Found",
        ],
    );
    // The page asked the backend for the route; a missing route needs no snapshot.
    let paths = app.backend.paths();
    assert!(paths.iter().any(|path| path == "/v1/query/path"));

    // Missing destination is rejected locally.
    let response = app.get("/path?src=container:api-1").await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(&response.body, &["Check the query fields", "dst"]);

    // Metric weight without a metric name is rejected.
    let response = app
        .get("/path?src=container:api-1&dst=container:db-1&weight=metric")
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(&response.body, &["metric", "weight = metric"]);

    // Inverted window is rejected locally.
    let uri = format!(
        "/path?src={}&dst={}&wfrom={}&wto={}&weight=metric&metric=latency_p99",
        enc("container:docker://api-7d9"),
        enc("container:docker://db-1"),
        enc(K10),
        enc(K0)
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(&response.body, &["Metric window must be non-empty"]);

    // Metric weight without a window is rejected locally and never reaches the
    // backend (which also answers 400 for a missing window).
    let before = app
        .backend
        .paths()
        .iter()
        .filter(|path| *path == "/v1/query/path")
        .count();
    let uri = format!(
        "/path?src={}&dst={}&weight=metric&metric=latency_p99",
        enc("container:docker://api-7d9"),
        enc("container:docker://db-1")
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(
        &response.body,
        &["weight = metric requires a non-empty window"],
    );
    let after = app
        .backend
        .paths()
        .iter()
        .filter(|path| *path == "/v1/query/path")
        .count();
    assert_eq!(after, before, "local validation must not call the backend");
}

#[tokio::test]
async fn path_mirrors_backend_metric_window_rejection() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/query/path" {
            return MockResponse::error(
                400,
                "invalid_argument",
                "window must be non-empty: from < to",
            );
        }
        canonical_handler(request)
    });
    let uri = format!(
        "/path?src={}&dst={}&at={}&wfrom={}&wto={}&weight=metric&metric=latency_p99",
        enc("container:docker://api-7d9"),
        enc("container:docker://db-1"),
        enc(K5),
        enc(K0),
        enc(K10)
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(
        &response.body,
        &[
            "The backend rejected the request",
            "window must be non-empty",
            "Retry",
        ],
    );
    assert!(
        !response.body.contains("NC-009") && !response.body.contains("hops vs route length"),
        "the old NC-009 warning must not be rendered for backend errors"
    );
}

#[tokio::test]
async fn path_hop_weight_scenario_p1_renders_direct_route() {
    let app = TestApp::new();
    let uri = format!(
        "/path?src={}&dst={}&at={}&max_depth=8&direction=out&rel_types=calls&weight=hops",
        enc("container:docker://api-7d9"),
        enc("container:docker://db-1"),
        enc(K5)
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &["route found", "1", "docker://db-1", "calls", "1 steps"],
    );
}

// ---------------------------------------------------------------------------
// Entity history
// ---------------------------------------------------------------------------

#[tokio::test]
async fn history_renders_present_absent_timeline_and_property_changes() {
    let app = TestApp::new();
    let uri = format!(
        "/history?kind=container&key={}&from=1705314600000000&to=1705315200000000",
        enc("docker://api-7d9")
    );
    let response = app.get(&uri).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "<title>Entity history · NetChronicle Console</title>",
            "<h1>Entity history</h1>",
            "Version history",
            "docker://api-7d9",
            "3 versions",
            "Version timeline",
            "present",
            "absent",
            "commit #1",
            "commit #5",
            "commit #6",
            "Disappearance marker",
            "restarted",
            "Compared with previous present version #0",
            "AS OF this version",
            "Reading the timeline",
            "Zero-length versions are omitted",
            "Rows are not clipped to the window",
        ],
    );
    let history_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path.starts_with("/v1/entities/"))
        .expect("history request");
    assert_eq!(
        history_request.path,
        "/v1/entities/container/docker%3A%2F%2Fapi-7d9/history"
    );
    // The page normalizes epoch inputs to RFC 3339 before calling the backend.
    assert_eq!(
        history_request.query("from"),
        Some("2024-01-15T10:30:00Z"),
        "query: {:?} target: {}",
        history_request.query,
        history_request.target
    );
    assert_eq!(history_request.query("to"), Some(K20));
}

#[tokio::test]
async fn history_without_entity_renders_entity_picker() {
    let app = TestApp::new();
    let response = app.get("/history").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "Choose an entity",
            "Entities live at the picker instant",
            "docker://api-7d9",
            "docker://db-1",
            "checkout",
            "/history?kind=container",
        ],
    );
    assert!(
        app.backend
            .requests()
            .iter()
            .any(|request| request.path == "/v1/graph/as-of"),
        "picker reads live entities from AS OF"
    );
}

#[tokio::test]
async fn history_missing_entity_shows_a_404_error_state() {
    let app = TestApp::new();
    let response = app
        .get("/history?kind=container&key=docker%3A%2F%2Fmissing&from=0&to=1705315200000000")
        .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_contains(
        &response.body,
        &[
            "The backend has no such record",
            "entity container:missing not found",
            "Retry",
            "API reference",
        ],
    );
}

// ---------------------------------------------------------------------------
// Relation metrics
// ---------------------------------------------------------------------------

fn metrics_uri(name: &str, extra: &str) -> String {
    format!(
        "/metrics?id=1&name={}&from=1705314600000000&to=1705315200000000&names=rps%2Clatency_p99%2Cerror_count&src={}&dst={}&type=calls{}",
        enc(name),
        enc("container:docker://api-7d9"),
        enc("container:docker://db-1"),
        extra
    )
}

#[tokio::test]
async fn metrics_renders_chart_summary_and_accessible_table() {
    let app = TestApp::new();
    let response = app.get(&metrics_uri("rps", "")).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "<title>Relation metrics · NetChronicle Console</title>",
            "<h1>Relation metrics</h1>",
            "Relation #1",
            "container:docker://api-7d9",
            "container:docker://db-1",
            "calls",
            "rps over time",
            "class=\"chart-svg\"",
            "role=\"img\"",
            "<figcaption",
            "Data table",
            "20 rows",
            "avg",
            "215",
            "p99",
            "310",
            "rps",
            "latency_p99",
            "error_count",
            "Reading this series",
            "ACK and durability",
            "Time boundary",
            "no commit_seq or transaction time",
            "no tx parameter",
            "valid-time only (latest-wins, no transaction time)",
            "raw points",
        ],
    );
    // One request per series, with the window and raw resolution.
    let metric_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/relations/1/metrics")
        .expect("metrics request");
    assert_eq!(metric_request.query("name"), Some("rps"));
    assert_eq!(
        metric_request.query("from"),
        Some("2024-01-15T10:30:00Z"),
        "query: {:?} target: {}",
        metric_request.query,
        metric_request.target
    );
    assert_eq!(metric_request.query("to"), Some(K20));
    assert_eq!(metric_request.query("step"), None);
}

#[tokio::test]
async fn metrics_step_mode_renders_buckets() {
    let app = TestApp::new();
    let response = app.get(&metrics_uri("rps", "&step=60000000")).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "10 rows",
            "step",
            "60000000",
            "rps over time",
            "Data table",
            "avg",
            "215",
        ],
    );
    let metric_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/relations/1/metrics")
        .expect("metrics request");
    assert_eq!(metric_request.query("step"), Some("60000000"));
}

#[tokio::test]
async fn metrics_name_chips_switch_series_and_missing_series_is_404() {
    let app = TestApp::new();
    // The page links to sibling metrics with the same window/step/context.
    let response = app.get(&metrics_uri("rps", "")).await;
    assert!(response.contains("latency_p99"));
    let response = app.get(&metrics_uri("latency_p99", "")).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &["latency_p99 over time", "29.75", "20 rows"],
    );

    let response = app.get(&metrics_uri("nope", "")).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_contains(
        &response.body,
        &[
            "series nope on relation 1",
            "The backend has no such record",
            "Retry",
        ],
    );
}

#[tokio::test]
async fn metrics_without_id_renders_relation_picker() {
    let app = TestApp::new();
    let response = app.get("/metrics").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "Choose a relation",
            "Live relations",
            "docker://api-7d9",
            "calls",
            "/metrics?id=1",
        ],
    );
}

// ---------------------------------------------------------------------------
// Change feed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn changes_renders_feed_cursor_and_semantics_notes() {
    let app = TestApp::new();
    let response = app.get("/changes?cursor=0&limit=100").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "<title>Change feed · NetChronicle Console</title>",
            "<h1>Change feed</h1>",
            "cursor 0",
            "next_cursor 8",
            "count 20",
            "20 event(s)",
            "event 0",
            "Metrics are not in the change feed",
            "Change events",
            ">#5<",
            "absent",
            "Load newer",
            "Jump to latest",
            "AS OF valid_from",
            "Metrics #1",
        ],
    );
    let changes_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/changes")
        .expect("changes request");
    assert_eq!(changes_request.query("cursor"), Some("0"));
    assert_eq!(changes_request.query("since"), None);
    assert_eq!(changes_request.query("limit"), Some("100"));
}

#[tokio::test]
async fn changes_pages_within_commit_and_reports_gap() {
    let app = TestApp::new();
    // limit=2 cuts commit 1 (which has five events); next_cursor carries the
    // intra-commit position and no NC-011 warning is shown.
    let response = app.get("/changes?cursor=0&limit=2").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "next_cursor 1.1",
            "count 2",
            "has_more",
            "More events are available (has_more)",
            "Load next page",
        ],
    );
    for stale in [
        "Pagination caveat (NC-011)",
        "Retry with limit 100000",
        "commit siblings can be dropped",
        "NC-011",
    ] {
        assert!(
            !response.body.contains(stale),
            "old NC-011 workaround {stale:?} must be gone"
        );
    }
    let next = app.get("/changes?cursor=1.1&limit=2").await;
    assert_eq!(next.status, StatusCode::OK);
    assert_contains(&next.body, &["count 2", "More events are available"]);
    let next_request = app
        .backend
        .requests()
        .into_iter()
        .rev()
        .find(|request| request.path == "/v1/changes")
        .expect("second changes request");
    assert_eq!(next_request.query("cursor"), Some("1.1"));

    // Cursor at the latest committed boundary with no newer events: a caught-up
    // empty page is not a gap.
    let response = app.get("/changes?cursor=8&limit=100").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &["No changes after cursor 8", "cursor 8", "latest commit 8"],
    );
    assert!(!response.body.contains("Feed gap detected"));

    // A gap with retained events points at the oldest cursor still servable.
    let gapped = TestApp::with_handler(|request| {
        if request.path == "/v1/changes" {
            return MockResponse::ok(
                r#"{"cursor":"0","next_cursor":"7","count":1,"has_more":false,"gap":true,"oldest_cursor":"7","changes":[{"commit_seq":8,"event_index":0,"ingested_at":1705315080000000,"kind":"relation","id":7,"valid_from":1705315080000000,"absent":false}]}"#,
            );
        }
        canonical_handler(request)
    });
    let response = gapped.get("/changes?cursor=0&limit=100").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "Feed gap detected",
            "Events after cursor 0 may have been dropped",
            "Earliest cursor still servable",
            "Resume from oldest retained",
            "Continue from latest",
            "Resync via AS OF",
            "Open entity history",
        ],
    );
    assert!(response.body.contains("cursor=7&amp;limit=100"));

    // A gap with an empty ring has no oldest_cursor to resume from.
    let reset = TestApp::with_handler(|request| {
        if request.path == "/v1/changes" {
            return MockResponse::ok(
                r#"{"cursor":"0","next_cursor":"0","count":0,"has_more":false,"gap":true,"oldest_cursor":null,"changes":[]}"#,
            );
        }
        canonical_handler(request)
    });
    let response = reset.get("/changes?cursor=0&limit=100").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "Feed gap detected",
            "no cursor to resume from",
            "The feed has no retained events at or after cursor 0",
            "Continue from latest",
            "Resync via AS OF",
        ],
    );
    assert!(!response.body.contains("Resume from oldest retained"));

    // Invalid cursors and conflicting cursor/since are rejected locally.
    let before = app
        .backend
        .paths()
        .iter()
        .filter(|path| *path == "/v1/changes")
        .count();
    let response = app.get("/changes?cursor=bogus").await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(
        &response.body,
        &["Check the query fields", "cursor must be"],
    );
    let response = app.get("/changes?cursor=1&since=2").await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(&response.body, &["cursor and since disagree"]);
    let after = app
        .backend
        .paths()
        .iter()
        .filter(|path| *path == "/v1/changes")
        .count();
    assert_eq!(after, before, "local validation must not call the backend");
}

// ---------------------------------------------------------------------------
// Write studio
// ---------------------------------------------------------------------------

fn entity_payload() -> String {
    r#"{"entities":[{"kind":"container","key":"smoke-entity","valid_from":"2024-01-15T11:00:00Z","props":{"pod":"smoke"}}]}"#
        .to_string()
}

#[tokio::test]
async fn write_studio_get_renders_tabs_samples_and_semantics() {
    let app = TestApp::new();
    let response = app.get("/write").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "<h1>Write studio</h1>",
            "Entities",
            "Relations",
            "Metrics",
            "Send entity events",
            "POST /v1/entities",
            "JSON payload",
            "docker://api-7d9",
            "Seed canonical demo scenario",
            "5 entities",
            "7 relations",
            "372 metric points",
            "Write semantics &amp; caveats",
            "Graph writes are not idempotent",
            "Metrics ACK is buffered, not durable",
        ],
    );

    let response = app.get("/write?tab=metrics").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "Send metrics batch",
            "POST /v1/metrics",
            "\"series\"",
            "step_us",
        ],
    );

    let response = app.get("/write?tab=relations").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &["Send relation events", "POST /v1/relations"],
    );
}

#[tokio::test]
async fn write_entity_batch_redirects_and_shows_a_success_flash() {
    let app = TestApp::new();
    let body = form(&[
        ("action", "entities"),
        ("tab", "entities"),
        ("payload", &entity_payload()),
        ("redirect", "write"),
    ]);
    let response = app.post_form("/write", &body).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = response.header("location").expect("location");
    assert!(
        location.starts_with("/write?tab=entities&saved=entities"),
        "location: {location}"
    );
    assert!(location.contains("commit=9"), "location: {location}");
    assert!(location.contains("accepted=2"), "location: {location}");
    assert!(location.contains("new=1"), "location: {location}");
    assert!(location.contains("ids=4097%2C4098"), "location: {location}");

    let follow = app.get(location).await;
    assert_eq!(follow.status, StatusCode::OK);
    assert_contains(
        &follow.body,
        &[
            "Entities batch accepted",
            "commit_seq 9",
            "accepted 2",
            "new_entities 1",
            "4097, 4098",
        ],
    );
    let posted = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path == "/v1/entities")
        .expect("entity POST");
    let sent: serde_json::Value = serde_json::from_str(&posted.body).expect("valid JSON body");
    assert_eq!(sent["entities"][0]["key"], "smoke-entity");
}

#[tokio::test]
async fn write_relations_and_metrics_batches_redirect_with_summaries() {
    let app = TestApp::new();
    let relation_payload = r#"{"relations":[{"src":{"kind":"container","key":"docker://api-7d9"},"dst":{"kind":"container","key":"docker://db-1"},"type":"calls","valid_from":"2024-01-15T11:00:00Z","props":{"protocol":"TCP"}}]}"#;
    let body = form(&[
        ("action", "relations"),
        ("tab", "relations"),
        ("payload", relation_payload),
        ("redirect", "write"),
    ]);
    let response = app.post_form("/write", &body).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = response.header("location").expect("location");
    assert!(location.contains("saved=relations"), "location: {location}");
    assert!(location.contains("commit=10"), "location: {location}");
    let follow = app.get(location).await;
    assert_contains(
        &follow.body,
        &[
            "Relations batch accepted",
            "commit_seq 10",
            "new_relations 1",
        ],
    );

    let metrics_payload = r#"{"series":[{"src":{"kind":"container","key":"docker://api-7d9"},"dst":{"kind":"container","key":"docker://db-1"},"type":"calls","start":"2024-01-15T10:30:00Z","step_us":30000000,"metrics":{"rps":[1,2,3,4]}}]}"#;
    let body = form(&[
        ("action", "metrics"),
        ("tab", "metrics"),
        ("payload", metrics_payload),
        ("redirect", "write"),
    ]);
    let response = app.post_form("/write", &body).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = response.header("location").expect("location");
    assert!(location.contains("saved=metrics"), "location: {location}");
    assert!(location.contains("accepted=4"), "location: {location}");
    let follow = app.get(location).await;
    assert_contains(
        &follow.body,
        &[
            "Metrics batch accepted (buffered)",
            "accepted 4 point values",
            "series_touched 1",
            "skipped_unknown_relations 0",
        ],
    );
}

#[tokio::test]
async fn write_invalid_json_returns_400_and_preserves_the_draft() {
    let app = TestApp::new();
    let bad = "{not json";
    let body = form(&[
        ("action", "entities"),
        ("tab", "entities"),
        ("payload", bad),
        ("redirect", "write"),
    ]);
    let response = app.post_form("/write", &body).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(
        &response.body,
        &[
            "Invalid JSON payload",
            "Nothing was sent to the backend",
            "{not json",
            "Send entity events",
        ],
    );
    assert!(
        app.backend
            .paths()
            .iter()
            .all(|path| path != "/v1/entities"),
        "invalid JSON must not reach the backend"
    );
}

#[tokio::test]
async fn write_backend_error_mirrors_status_and_preserves_the_draft() {
    let app = TestApp::new();
    let payload = r#"{"entities":[{"kind":"trigger_error","key":"x"}]}"#;
    let body = form(&[
        ("action", "entities"),
        ("tab", "entities"),
        ("payload", payload),
        ("redirect", "write"),
    ]);
    let response = app.post_form("/write", &body).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(
        &response.body,
        &[
            "entities must not be empty",
            "400 invalid_argument",
            "trigger_error",
            "Retry",
        ],
    );
}

#[tokio::test]
async fn write_seed_action_writes_the_canonical_scenario_and_redirects() {
    let app = TestApp::new();
    let body = form(&[
        ("action", "seed"),
        ("tab", "entities"),
        ("redirect", "write"),
    ]);
    let response = app.post_form("/write", &body).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = response.header("location").expect("location");
    assert!(location.starts_with("/write?"), "location: {location}");
    assert!(location.contains("seeded=1"), "location: {location}");

    let follow = app.get(location).await;
    assert_eq!(follow.status, StatusCode::OK);
    assert_contains(&follow.body, &["Demo scenario written"]);

    // All ten canonical batches reached the backend in order.
    let posts: Vec<String> = app
        .backend
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST")
        .map(|request| request.path)
        .collect();
    assert_eq!(
        posts,
        vec![
            "/v1/entities",
            "/v1/relations",
            "/v1/entities",
            "/v1/entities",
            "/v1/entities",
            "/v1/entities",
            "/v1/relations",
            "/v1/relations",
            "/v1/metrics",
            "/v1/metrics",
        ]
    );

    // Seeding from the overview redirects back to the overview banner.
    let app = TestApp::new();
    let body = form(&[
        ("action", "seed"),
        ("tab", "entities"),
        ("redirect", "overview"),
    ]);
    let response = app.post_form("/write", &body).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    assert_eq!(response.header("location"), Some("/?seeded=1"));
}

#[tokio::test]
async fn write_missing_action_is_a_400() {
    let app = TestApp::new();
    let body = form(&[("tab", "entities"), ("payload", &entity_payload())]);
    let response = app.post_form("/write", &body).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(
        &response.body,
        &[
            "Missing action",
            "The form did not include an action",
            "docker://api-7d9",
        ],
    );
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn jobs_page_lists_jobs_and_recent_runs() {
    let app = TestApp::new();
    let response = app.get("/jobs").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "<h1>Jobs &amp; workers</h1>",
            "Scheduled jobs",
            "metrics.flush",
            "graph.checkpoint",
            "catalog.persist",
            "retention.gc",
            "Run now",
            "Recent runs",
            "manual run",
            "nothing buffered",
            "Last error",
        ],
    );
    assert!(response.contains("4 jobs"));
}

#[tokio::test]
async fn jobs_run_now_enqueues_waits_and_redirects_with_status() {
    let app = TestApp::new();
    let body = form(&[("job", "metrics.flush")]);
    let response = app.post_form("/jobs", &body).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = response.header("location").expect("location");
    assert!(location.starts_with("/jobs?"), "location: {location}");
    assert!(
        location.contains("ran=metrics.flush"),
        "location: {location}"
    );
    assert!(location.contains("run=43"), "location: {location}");
    assert!(
        location.contains("status=succeeded"),
        "location: {location}"
    );
    assert!(location.contains("detail=nothing"), "location: {location}");

    let follow = app.get(location).await;
    assert_eq!(follow.status, StatusCode::OK);
    assert_contains(
        &follow.body,
        &[
            "Manual run succeeded",
            "metrics.flush",
            "nothing buffered",
            "run #43",
            "status succeeded",
        ],
    );
    let paths = app.backend.paths();
    assert!(
        paths
            .iter()
            .any(|path| path == "/v1/jobs/metrics.flush/run")
    );
    assert!(paths.iter().any(|path| path == "/v1/jobs/metrics.flush"));
}

#[tokio::test]
async fn jobs_run_now_synchronous_success_redirects_without_polling() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/jobs/metrics.flush/run" && request.method == "POST" {
            return MockResponse::ok(
                r#"{"queued":false,"run_id":44,"job":"metrics.flush","status":"succeeded","attempt":1,"worker":"host-1-inline","detail":"sealed segment 1 with 1 series (80 bytes)","error":null}"#,
            );
        }
        canonical_handler(request)
    });
    let body = form(&[("job", "metrics.flush")]);
    let response = app.post_form("/jobs", &body).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = response.header("location").expect("location");
    assert!(
        location.contains("ran=metrics.flush"),
        "location: {location}"
    );
    assert!(location.contains("run=44"), "location: {location}");
    assert!(
        location.contains("status=succeeded"),
        "location: {location}"
    );
    assert!(location.contains("detail=sealed"), "location: {location}");

    let follow = app.get(location).await;
    assert_eq!(follow.status, StatusCode::OK);
    assert_contains(
        &follow.body,
        &[
            "Manual run succeeded",
            "run #44",
            "sealed segment 1 with 1 series (80 bytes)",
        ],
    );
    let paths = app.backend.paths();
    assert!(
        paths
            .iter()
            .any(|path| path == "/v1/jobs/metrics.flush/run")
    );
    assert!(
        !paths.iter().any(|path| path == "/v1/jobs/metrics.flush"),
        "synchronous run must not poll the job detail endpoint: {paths:?}"
    );
}

#[tokio::test]
async fn jobs_run_now_synchronous_failure_renders_error_flash() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/jobs/metrics.flush/run" && request.method == "POST" {
            return MockResponse::ok(
                r#"{"queued":false,"run_id":45,"job":"metrics.flush","status":"failed","attempt":1,"worker":"host-1-inline","detail":null,"error":"injected failure: segment write"}"#,
            );
        }
        canonical_handler(request)
    });
    let body = form(&[("job", "metrics.flush")]);
    let response = app.post_form("/jobs", &body).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = response.header("location").expect("location");
    assert!(location.contains("run=45"), "location: {location}");
    assert!(location.contains("status=failed"), "location: {location}");

    let follow = app.get(location).await;
    assert_eq!(follow.status, StatusCode::OK);
    assert_contains(
        &follow.body,
        &[
            "Manual run failed",
            "run #45",
            "injected failure: segment write",
        ],
    );
    let paths = app.backend.paths();
    assert!(
        !paths.iter().any(|path| path == "/v1/jobs/metrics.flush"),
        "synchronous failure must not poll the job detail endpoint: {paths:?}"
    );
}

#[tokio::test]
async fn jobs_warns_when_workers_are_disabled() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/health" {
            return MockResponse::ok(
                r#"{"status":"ok","version":"0.1.0","worker_id":"host-1","started_at":1705314600000000,"commit_seq":8,"metadata_ok":true,"metrics_ok":true,"warnings":[],"workers_enabled":false,"live":true,"ready":true,"storage_ok":true,"shutting_down":false,"storage":{"ok":true,"snapshot_present":true,"snapshot_commit_seq":8,"wal_bytes":1890,"wal_valid_bytes":1890,"wal_records":12,"wal_truncated_tail":false,"segments":1,"missing_segments":[],"issues":[]},"security":{"bearer_token_required":false,"cors_enabled":false,"cors_origins":[]},"limits":{"max_body_bytes":33554432,"request_timeout_ms":30000,"rate_limit_rps":0,"rate_limit_burst":0,"max_in_flight":0},"checks":{"liveness":true,"metadata":true,"storage":true,"metrics":true,"shutting_down":false}}"#,
            );
        }
        canonical_handler(request)
    });
    let response = app.get("/jobs").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "workers disabled — manual runs execute synchronously",
            "Periodic jobs do not fire automatically",
            "Run now",
        ],
    );
}

#[tokio::test]
async fn jobs_missing_selection_is_a_400() {
    let app = TestApp::new();
    let response = app.post_form("/jobs", "job=").await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_contains(&response.body, &["No job was selected", "Run now"]);
}

// ---------------------------------------------------------------------------
// API reference
// ---------------------------------------------------------------------------

#[tokio::test]
async fn api_page_renders_capabilities_endpoints_and_caveats() {
    let app = TestApp::new();
    let response = app.get("/api").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "<h1>API reference</h1>",
            "Backend connection",
            "Backend base URL",
            "http://127.0.0.1",
            "Swagger UI",
            "OpenAPI",
            "/api-doc/openapi.json",
            "Capabilities",
            "Job endpoints",
            "Docs endpoints",
            "/v1/jobs/{name}/run",
            "/api-doc/openapi.json",
            "/swagger/",
            "microseconds_since_epoch",
            "half_open",
            "Bitemporal",
            "POST",
            "/v1/query/traverse",
            "/v1/query/path",
            "Endpoint reference",
            "Design notes and known caveats",
            "Change feed cursor and gaps",
            "has_more",
            "DURING and history",
            "effective existence interval",
            "Topology tx and metric time",
            "no tx parameter",
            "metrics: valid-time only",
            "Query pagination and ordering",
            "Errors and validation",
            "method_not_allowed",
            "payload_too_large",
            "Metric windows",
            "hops == edges.length",
            "retention.gc",
            "Single writer",
            "typed component schemas",
            "ErrorEnvelope",
            // NC-021: dynamic security/limits and the two health probes.
            "Security and limits",
            "Bearer authentication is disabled",
            "CORS is disabled",
            "Console credential",
            "Request body limit",
            "Request timeout",
            "Rate limit",
            "Max in flight",
            "Health probes",
            "Prometheus metrics",
            "GET /metrics",
            "19 JSON endpoints",
            "19 JSON operations",
            "not an ErrorEnvelope",
            "/v1/health/live",
            "/v1/health/ready",
            "x-request-id",
            "Retry-After",
            "401 unauthorized",
            "403 cors_origin_denied",
            "408 request_timeout",
            "429 rate_limited",
            "503 unavailable or overloaded",
            "NC_API_TOKEN",
        ],
    );
    assert!(response.contains("19 endpoints"), "expected endpoint count");
    assert!(
        !response.contains("17 endpoints"),
        "the stale 17-endpoint count must be gone"
    );
    assert!(
        !response.contains("are unauthenticated and send no CORS headers"),
        "the stale static unauthenticated/no-CORS claim must be gone"
    );
    assert!(
        !response.contains("lacks component schemas"),
        "the stale no-schema OpenAPI caveat must be gone"
    );
    assert!(
        !response.contains("omits jobs"),
        "the stale capabilities-completeness caveat must be gone"
    );
}

#[tokio::test]
async fn api_page_backend_error_mirrors_status() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/capabilities" {
            return MockResponse::error(503, "unavailable", "metadata store unavailable");
        }
        canonical_handler(request)
    });
    let response = app.get("/api").await;
    assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_contains(
        &response.body,
        &[
            "Backend is busy or storage is unavailable",
            "metadata store unavailable",
            "Retry",
        ],
    );
}

#[tokio::test]
async fn api_page_derives_auth_cors_and_limits_from_live_health() {
    let handler = |request: &MockRequest| {
        if request.path == "/v1/health" {
            let mut health: serde_json::Value = serde_json::from_str(fixture("health")).unwrap();
            health["security"] = serde_json::json!({
                "bearer_token_required": true,
                "cors_enabled": true,
                "cors_origins": ["https://console.example.com", "http://localhost:3000"]
            });
            health["limits"] = serde_json::json!({
                "max_body_bytes": 1_048_576,
                "request_timeout_ms": 12_000,
                "rate_limit_rps": 10,
                "rate_limit_burst": 20,
                "max_in_flight": 32
            });
            return MockResponse::ok(health.to_string());
        }
        canonical_handler(request)
    };
    let token = "nc-console-test-secret-token-9f3a";
    let app = TestApp::with_handler_config(handler, |config| {
        config.token = Some(token.to_string());
    });
    let response = app.get("/api").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "Bearer authentication is enabled",
            "CORS is enabled for: https://console.example.com, http://localhost:3000",
            "configured (server-side)",
            "1048576 bytes",
            "12000 ms",
            "10 requests/s · burst 20",
            "32",
            "Request body limit",
            "Retry-After",
            "GET /metrics",
        ],
    );
    assert!(
        !response.contains("Bearer authentication is disabled"),
        "dynamic security text must reflect bearer_token_required=true"
    );
    assert!(
        !response.contains("CORS is disabled"),
        "dynamic security text must reflect cors_enabled=true"
    );
    assert!(
        !response.contains(token),
        "the server-side bearer token must never appear in /api HTML"
    );
    let requests = app.backend.requests();
    assert!(!requests.is_empty());
    let expected_auth = format!("Bearer {token}");
    for request in &requests {
        assert_eq!(
            request.header("authorization"),
            Some(expected_auth.as_str()),
            "every backend call must carry the bearer token: {} {}",
            request.method,
            request.target
        );
        assert!(
            !request.target.contains(token),
            "the token must never appear in a URL or query: {}",
            request.target
        );
    }

    // Auth-only mode (bearer required, CORS disabled): OPTIONS on a protected
    // route is 401 while the token is missing, not 405; the page must say so.
    let auth_only = |request: &MockRequest| {
        if request.path == "/v1/health" {
            let mut health: serde_json::Value = serde_json::from_str(fixture("health")).unwrap();
            health["security"] = serde_json::json!({
                "bearer_token_required": true,
                "cors_enabled": false,
                "cors_origins": []
            });
            return MockResponse::ok(health.to_string());
        }
        canonical_handler(request)
    };
    let auth_app = TestApp::with_handler_config(auth_only, |config| {
        config.token = Some(token.to_string());
    });
    let response = auth_app.get("/api").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "Bearer authentication is enabled",
            "CORS is disabled",
            "unauthenticated OPTIONS gets 401",
            "not an ErrorEnvelope",
        ],
    );
    assert!(
        !response.body.contains("OPTIONS answers 405"),
        "auth-only mode must not claim OPTIONS is unconditionally 405"
    );

    // CORS enabled without bearer auth: browser clients need no token, so the
    // page must not tell them to supply one.
    let cors_no_auth = |request: &MockRequest| {
        if request.path == "/v1/health" {
            let mut health: serde_json::Value = serde_json::from_str(fixture("health")).unwrap();
            health["security"] = serde_json::json!({
                "bearer_token_required": false,
                "cors_enabled": true,
                "cors_origins": ["https://console.example.com"]
            });
            return MockResponse::ok(health.to_string());
        }
        canonical_handler(request)
    };
    let cors_app = TestApp::with_handler(cors_no_auth);
    let response = cors_app.get("/api").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_contains(
        &response.body,
        &[
            "Bearer authentication is disabled",
            "CORS is enabled for: https://console.example.com",
            "Bearer auth is off, so direct browser clients need no token",
        ],
    );
    assert!(
        !response.body.contains("must supply their own bearer token"),
        "CORS-without-auth must not require a browser bearer token"
    );
}

#[tokio::test]
async fn traverse_paginates_nodes_without_false_positive_truncation() {
    let app = TestApp::new();
    let base = format!(
        "/traverse?start={}&at={}&max_depth=2&direction=out&limit=1",
        enc("container:docker://api-7d9"),
        enc(K8)
    );
    let page1 = app.get(&base).await;
    assert_eq!(page1.status, StatusCode::OK);
    assert_contains(
        &page1.body,
        &["nodes 1–1 of 3", "more pages", "Next page", "Visited nodes"],
    );
    for stale in [
        "false positive",
        "Traversal may be truncated",
        "truncated · raise limit",
    ] {
        assert!(
            !page1.body.contains(stale),
            "stale truncation caveat {stale:?} must be gone"
        );
    }
    assert!(!page1.body.contains("First page"));
    let request = app
        .backend
        .requests()
        .into_iter()
        .rev()
        .find(|request| request.path == "/v1/query/traverse")
        .expect("traverse request");
    assert!(request.body.contains("\"limit\":1"), "{}", request.body);
    assert!(
        request.body.contains("\"cursor\":\"0\""),
        "{}",
        request.body
    );

    let page2 = app.get(&format!("{base}&cursor=1")).await;
    assert_eq!(page2.status, StatusCode::OK);
    assert_contains(
        &page2.body,
        &[
            "nodes 2–2 of 3",
            "First page",
            "Previous page",
            "Next page",
            "docker://db-1",
            "limit=1",
            "cursor=2",
        ],
    );
    let request = app
        .backend
        .requests()
        .into_iter()
        .rev()
        .find(|request| request.path == "/v1/query/traverse")
        .expect("traverse page 2 request");
    assert!(
        request.body.contains("\"cursor\":\"1\""),
        "{}",
        request.body
    );

    let last = app.get(&format!("{base}&cursor=2")).await;
    assert_eq!(last.status, StatusCode::OK);
    assert_contains(&last.body, &["nodes 3–3 of 3", "Previous page"]);
    assert!(!last.body.contains("Next page"));
    assert!(!last.body.contains("more pages"));

    let exact = app
        .get(&format!(
            "/traverse?start={}&at={}&max_depth=2&direction=out&limit=3",
            enc("container:docker://api-7d9"),
            enc(K8)
        ))
        .await;
    assert_eq!(exact.status, StatusCode::OK);
    assert_contains(&exact.body, &["nodes 1–3 of 3"]);
    assert!(!exact.body.contains("Next page"));
    assert!(!exact.body.contains("more pages"));

    // A malformed cursor is rejected locally and never sent to the backend.
    let before = app
        .backend
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/query/traverse")
        .count();
    let bad = app.get(&format!("{base}&cursor=oops")).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_contains(
        &bad.body,
        &[
            "Check the query fields",
            "cursor must be a non-negative whole number",
        ],
    );
    let after = app
        .backend
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/query/traverse")
        .count();
    assert_eq!(after, before, "invalid cursor must not call the backend");
}

#[tokio::test]
async fn history_paginates_versions_and_preserves_window_and_tx() {
    let app = TestApp::new();
    let base = format!(
        "/history?kind=container&key={}&from=0&to=1705315200000000&limit=1",
        enc("docker://api-7d9")
    );
    let page1 = app.get(&base).await;
    assert_eq!(page1.status, StatusCode::OK);
    assert_contains(
        &page1.body,
        &["3 versions", "versions 1–1 of 3", "more pages", "Next page"],
    );
    let request = app
        .backend
        .requests()
        .into_iter()
        .rev()
        .find(|request| request.path.ends_with("/history"))
        .expect("history request");
    assert_eq!(request.query("cursor"), Some("0"));
    assert_eq!(request.query("limit"), Some("1"));
    assert_eq!(request.query("from"), Some("1970-01-01T00:00:00Z"));

    let page2 = app.get(&format!("{base}&cursor=1")).await;
    assert_eq!(page2.status, StatusCode::OK);
    assert_contains(
        &page2.body,
        &[
            "3 versions",
            "versions 2–2 of 3",
            "First page",
            "Previous page",
            "Next page",
            "limit=1",
            "cursor=2",
        ],
    );

    let last = app.get(&format!("{base}&cursor=2")).await;
    assert_eq!(last.status, StatusCode::OK);
    assert_contains(&last.body, &["versions 3–3 of 3", "Previous page"]);
    assert!(!last.body.contains("Next page"));

    let exact = app
        .get(&format!(
            "/history?kind=container&key={}&from=0&to=1705315200000000&limit=3",
            enc("docker://api-7d9")
        ))
        .await;
    assert_eq!(exact.status, StatusCode::OK);
    assert_contains(&exact.body, &["versions 1–3 of 3"]);
    assert!(!exact.body.contains("Next page"));

    // A tx / limit / cursor combination is echoed into the next-page link.
    let with_tx = app.get(&format!("{base}&tx=1&cursor=1")).await;
    assert_eq!(with_tx.status, StatusCode::OK);
    assert_contains(&with_tx.body, &["tx 1", "limit=1", "cursor=2"]);

    let before = app
        .backend
        .requests()
        .iter()
        .filter(|request| request.path.ends_with("/history"))
        .count();
    let bad = app.get(&format!("{base}&cursor=bad")).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_contains(&bad.body, &["cursor must be a non-negative whole number"]);
    let after = app
        .backend
        .requests()
        .iter()
        .filter(|request| request.path.ends_with("/history"))
        .count();
    assert_eq!(after, before, "invalid cursor must not call the backend");
}
