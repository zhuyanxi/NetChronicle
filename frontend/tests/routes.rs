//! In-process integration tests for the console's routes, using a mock
//! NetChronicle backend that replays fixtures captured from the canonical
//! seeded engine. Browser behaviour is covered separately by Playwright e2e
//! against the real backend.

mod support;

use support::{MockResponse, TestApp, canonical_handler, fixture};
use topcoat::router::StatusCode;

fn body_needles(body: &str, needles: &[&str]) {
    for needle in needles {
        assert!(
            body.contains(needle),
            "missing {needle:?} in page body:\n{}",
            body.chars().take(6000).collect::<String>()
        );
    }
}

#[tokio::test]
async fn home_renders_shell_stats_and_demo_shortcuts() {
    let app = TestApp::new();
    let response = app.get("/").await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(response.header("cache-control"), Some("no-store"));
    // Pathless security layer.
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.header("x-frame-options"), Some("DENY"));
    assert_eq!(response.header("referrer-policy"), Some("same-origin"));

    body_needles(
        &response.body,
        &[
            "<!DOCTYPE html>",
            "<html lang=\"en\">",
            "<meta name=\"color-scheme\" content=\"light dark\">",
            "<title>Operations overview · NetChronicle Console</title>",
            "<h1>Operations overview</h1>",
            "class=\"app-shell\"",
            "class=\"sidebar\"",
            "<main id=\"main\" class=\"content\" tabindex=\"-1\">",
            "aria-current=\"page\"",
            "Skip to main content",
            "class=\"topbar-crumb\"",
            "aria-hidden=\"true\">/</span>",
            // Stats from the canonical fixture.
            "<span class=\"stat-label\">Entities</span>",
            "<span class=\"stat-label\">Relations</span>",
            "<span class=\"stat-label\">Metric series</span>",
            "14 anchors · 70.0% full snapshots · 4 absent markers",
            "0 segments · 372 buffered points",
            "372",
            // Health.
            "health",
            "Liveness",
            "Readiness",
            "Storage check",
            "Shutting down",
            "snapshot absent",
            "WAL",
            "missing segments: none",
            "Metadata probe",
            "Metric reconciliation",
            "host-80592",
            // Demo shortcuts.
            "Demo timeline shortcuts",
            "Before the failure",
            "While api-7d9 is gone",
            "After restart and failover",
            "Diff the two states",
            "Traverse with rps ≥ 180",
            "Metric-weighted path",
            "Failover route",
            "api-7d9 version history",
            "rps on api-7d9 → db-1",
            // Jobs + changes preview.
            "metrics.flush",
            "Recent changes",
            "next_cursor: 2.0",
            "more available",
            // Theme + assets.
            "data-theme-menu=\"true\"",
            "/_topcoat/assets/",
            "rel=\"icon\"",
        ],
    );
    // The theme menu offers all three states, with System current by default.
    body_needles(
        &response.body,
        &[
            "Colour theme: System",
            "aria-current=\"true\"",
            "System",
            "Light",
            "Dark",
        ],
    );
    assert!(response.contains("href=\"/graph?mode=as-of&amp;t=2024-01-15T10%3A32%3A30Z\""));
}

#[tokio::test]
async fn assets_are_hashed_and_served_with_immutable_cache_headers() {
    let app = TestApp::new();
    let home = app.get("/").await;
    let css = extract_url(&home.body, "<link rel=\"stylesheet\" href=\"");
    let js = extract_url(&home.body, "<script src=\"");
    let favicon = extract_url(&home.body, "<link rel=\"icon\" href=\"");
    assert!(css.starts_with("/_topcoat/assets/"));
    assert!(js.starts_with("/_topcoat/assets/"));
    assert!(favicon.starts_with("/_topcoat/assets/"));

    let css_response = app.get(&css).await;
    assert_eq!(css_response.status, StatusCode::OK);
    assert_eq!(css_response.header("content-type"), Some("text/css"));
    assert_eq!(
        css_response.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert!(css_response.contains(":root {"));
    assert!(css_response.contains("prefers-color-scheme: dark"));

    let js_response = app.get(&js).await;
    assert_eq!(js_response.status, StatusCode::OK);
    assert_eq!(js_response.header("content-type"), Some("text/javascript"));
    assert!(js_response.contains("data-chart-hit"));
    assert!(js_response.contains("data-dialog-open"));

    let fav_response = app.get(&favicon).await;
    assert_eq!(fav_response.status, StatusCode::OK);
    assert_eq!(fav_response.header("content-type"), Some("image/svg+xml"));
    assert!(fav_response.contains("<svg"));
}

#[tokio::test]
async fn unknown_route_renders_branded_404_inside_the_shell() {
    let app = TestApp::new();
    let response = app.get("/does-not-exist").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_eq!(response.header("cache-control"), Some("no-store"));
    body_needles(
        &response.body,
        &[
            "This page is not in the chronicle",
            "class=\"app-shell\"",
            "class=\"sidebar\"",
            "No route matches that address",
            "Open overview",
            "Graph explorer",
            "API reference",
        ],
    );
}

#[tokio::test]
async fn overview_with_unreachable_backend_renders_502_with_hint() {
    let app = TestApp::without_backend();
    let response = app.get("/").await;
    assert_eq!(response.status, StatusCode::BAD_GATEWAY);
    body_needles(
        &response.body,
        &[
            "NetChronicle backend is unreachable",
            "Start the engine, then retry",
            "netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080",
            "Retry",
            "API reference",
            // The shell is still rendered with a down status pill.
            "Engine unreachable",
            "Operations overview",
        ],
    );
    // Server-rendered shell should not lie about health.
    assert!(response.contains("class=\"dot is-down\""));
}

#[tokio::test]
async fn overview_shows_degraded_health_warnings_without_failing() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/health" {
            return MockResponse::ok(
                r#"{"status":"degraded","version":"0.1.0","worker_id":"host-1","started_at":1705314600000000,"commit_seq":8,"metadata_ok":true,"metrics_ok":false,"metrics_reconciliation":{"healthy":false,"scanned_files":2,"catalog_segments":1,"valid_segments":1,"imported_orphans":0,"repaired_segment_rows":0,"removed_missing_rows":0,"removed_corrupt_rows":1,"quarantined_files":1,"sidecars_recovered":0,"orphan_sidecars_removed":0,"stale_temps_removed":0,"issues":["quarantined corrupt segment seg-0000000002.ncm"]},"warnings":["quarantined corrupt segment seg-0000000002.ncm"],"workers_enabled":false,"live":true,"ready":false,"storage_ok":false,"shutting_down":false,"storage":{"ok":false,"snapshot_present":true,"snapshot_commit_seq":8,"wal_bytes":2048,"wal_valid_bytes":2000,"wal_records":10,"wal_truncated_tail":true,"segments":2,"missing_segments":[2],"issues":["missing metric segment seg-0000000002.ncm","WAL has a truncated tail"]},"security":{"bearer_token_required":false,"cors_enabled":false,"cors_origins":[]},"limits":{"max_body_bytes":33554432,"request_timeout_ms":30000,"rate_limit_rps":0,"rate_limit_burst":0,"max_in_flight":0},"checks":{"liveness":true,"metadata":true,"storage":false,"metrics":false,"shutting_down":false}}"#,
            );
        }
        canonical_handler(request)
    });
    let response = app.get("/").await;
    assert_eq!(response.status, StatusCode::OK);
    body_needles(
        &response.body,
        &[
            "degraded",
            "Startup warnings",
            "quarantined corrupt segment seg-0000000002.ncm",
            "Metric reconciliation",
            "issues",
            "Workers",
            "disabled",
            "Liveness",
            "Readiness",
            "not ready",
            "Storage check",
            "Storage issues",
            "missing metric segment seg-0000000002.ncm",
            "WAL has a truncated tail",
            "missing segments: 2",
            "truncated tail",
            "Checks",
        ],
    );
}

#[tokio::test]
async fn seeded_banner_is_rendered() {
    let app = TestApp::new();
    let response = app.get("/?seeded=1").await;
    assert_eq!(response.status, StatusCode::OK);
    body_needles(
        &response.body,
        &[
            "Demo scenario written",
            "Five entities, seven relations",
            "372 metric points",
        ],
    );
}

#[tokio::test]
async fn theme_toggle_persists_a_cookie_and_renders_the_chosen_scheme() {
    let app = TestApp::new();

    // Default: System -> no data-theme attribute, follows prefers-color-scheme.
    let default_page = app.get("/").await;
    assert!(default_page.contains("<html lang=\"en\">"));
    assert!(!default_page.contains("data-theme=\"dark\""));
    assert!(!default_page.contains("data-theme=\"light\""));

    // Choose dark.
    let response = app
        .post_form("/theme", "theme=dark&return_to=%2Fgraph%3Fmode%3Das-of")
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    assert_eq!(response.header("location"), Some("/graph?mode=as-of"));
    let cookie = response.header("set-cookie").expect("set-cookie");
    assert!(cookie.contains("theme=dark"), "cookie: {cookie}");
    assert!(cookie.contains("Path=/"), "cookie: {cookie}");
    assert!(cookie.contains("HttpOnly"), "cookie: {cookie}");
    assert!(cookie.contains("SameSite=Lax"), "cookie: {cookie}");

    // A request carrying the cookie renders data-theme="dark".
    let dark_page = app_with_cookie_get(&app, "/", "theme=dark").await;
    assert_eq!(dark_page.status, StatusCode::OK);
    assert!(dark_page.contains("<html lang=\"en\" data-theme=\"dark\">"));
    assert!(dark_page.contains("aria-label=\"Colour theme: Dark\""));

    // Light override.
    let response = app.post_form("/theme", "theme=light&return_to=%2F").await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let cookie = response.header("set-cookie").expect("set-cookie");
    assert!(cookie.contains("theme=light"), "cookie: {cookie}");
    let light_page = app_with_cookie_get(&app, "/", "theme=light").await;
    assert!(light_page.contains("<html lang=\"en\" data-theme=\"light\">"));

    // Returning to System removes an existing cookie (expires in the past).
    let request = http::Request::builder()
        .method("POST")
        .uri("/theme")
        .header("host", "127.0.0.1:3000")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("cookie", "theme=light")
        .body(topcoat::router::Body::from("theme=system&return_to=%2F"))
        .expect("request");
    let response = app.send(request).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let cookie = response.header("set-cookie").expect("set-cookie");
    assert!(cookie.contains("theme=;"), "cookie: {cookie}");
    assert!(
        cookie.to_ascii_lowercase().contains("max-age=0")
            || cookie.to_ascii_lowercase().contains("expires="),
        "expected removal cookie, got: {cookie}"
    );
    // Removing when no cookie was sent is a harmless no-op redirect.
    let response = app.post_form("/theme", "theme=system&return_to=%2F").await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    assert_eq!(response.header("location"), Some("/"));

    // Unknown theme values fall back to System (never an open redirect either).
    let response = app
        .post_form("/theme", "theme=neon&return_to=https%3A%2F%2Fevil.example")
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    assert_eq!(response.header("location"), Some("/"));
}

async fn app_with_cookie_get(app: &TestApp, uri: &str, cookie: &str) -> support::Response {
    let request = http::Request::builder()
        .method("GET")
        .uri(uri)
        .header("host", "127.0.0.1:3000")
        .header("cookie", cookie)
        .body(topcoat::router::Body::empty())
        .expect("request");
    app.send(request).await
}

#[tokio::test]
async fn graph_as_of_renders_graph_tables_and_metric_overlay() {
    let app = TestApp::new();
    let uri = "/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&metrics=1&mfrom=2024-01-15T10%3A30%3A00Z&mto=2024-01-15T10%3A40%3A00Z";
    let response = app.get(uri).await;
    assert_eq!(response.status, StatusCode::OK);
    body_needles(
        &response.body,
        &[
            "<title>Graph explorer · NetChronicle Console</title>",
            "AS OF 2024-01-15 10:32:30 UTC",
            "5 nodes · 6 edges",
            "metrics overlay",
            "class=\"graph-svg\"",
            "node-tone-container",
            "node-tone-service",
            "edge-tone-default",
            "docker://api-7d9",
            "docker://db-1",
            "checkout",
            "rps.avg",
            "error_count.max",
            "Nodes at this instant",
            "Relations at this instant",
            "role=\"region\"",
            "tabindex=\"0\"",
            "aria-label=\"Nodes table\"",
            "href=\"/history?kind=container&amp;key=docker%3A%2F%2Fapi-7d9\"",
            "href=\"/metrics?id=1&amp;name=rps",
            "aria-label=\"container docker://api-7d9, open history\"",
        ],
    );
    // Nodes and edges are ordered by id for stable rendering.
    let nodes_title = response.body.find("Nodes at this instant").unwrap();
    let edges_title = response.body.find("Relations at this instant").unwrap();
    let node_ids = response.body[nodes_title..edges_title]
        .matches("scope=\"row\" class=\"mono\"")
        .count();
    assert_eq!(node_ids, 5, "expected five node rows");
    assert_eq!(response.body.matches("graph-node node-tone-").count(), 5);
    assert_eq!(response.body.matches("graph-edge edge-tone-").count(), 6);

    // The backend received metrics=true with both window bounds.
    let as_of_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/graph/as-of")
        .expect("as-of request");
    assert_eq!(as_of_request.query("metrics"), Some("true"));
    assert_eq!(as_of_request.query("from"), Some("2024-01-15T10:30:00Z"));
    assert_eq!(as_of_request.query("to"), Some("2024-01-15T10:40:00Z"));
    assert_eq!(as_of_request.query("t"), Some("2024-01-15T10:32:30Z"));
}

#[tokio::test]
async fn graph_metric_overlay_requests_a_window_and_warns_when_missing() {
    let app = TestApp::new();
    let response = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&metrics=1")
        .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.contains("Metric overlay needs a window"));
    let as_of_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/graph/as-of")
        .expect("as-of request");
    assert_eq!(as_of_request.query("metrics"), None);
    assert_eq!(as_of_request.query("from"), None);
}

#[tokio::test]
async fn graph_during_and_diff_views_render_scenario_results() {
    let app = TestApp::new();

    let during = app
        .get("/graph?mode=during&from=2024-01-15T10%3A30%3A00Z&to=2024-01-15T10%3A40%3A00Z")
        .await;
    assert_eq!(during.status, StatusCode::OK);
    body_needles(
        &during.body,
        &[
            "DURING [2024-01-15 10:30:00 UTC",
            "5 nodes · 7 edges existed at some point",
            "earliest positive-length overlapping version",
            "effective interval",
            "AS OF window end",
            "Nodes present during the window",
            "Relations present during the window",
            "edge-tone-default",
        ],
    );
    let during_request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/graph/during")
        .expect("during request");
    assert_eq!(during_request.query("from"), Some("2024-01-15T10:30:00Z"));
    assert_eq!(during_request.query("to"), Some("2024-01-15T10:40:00Z"));
    assert_eq!(
        during_request.query("tx"),
        None,
        "no tx means latest belief"
    );

    // DURING carries an optional belief tx through the request and echoes it.
    let during_tx = app
        .get("/graph?mode=during&from=2024-01-15T10%3A30%3A00Z&to=2024-01-15T10%3A40%3A00Z&tx=1")
        .await;
    assert_eq!(during_tx.status, StatusCode::OK);
    body_needles(
        &during_tx.body,
        &[
            "tx 1",
            "resolved at belief tx 1",
            "&amp;tx=1",
            "name=\"tx\"",
        ],
    );
    let during_tx_request = app
        .backend
        .requests()
        .into_iter()
        .rev()
        .find(|request| request.path == "/v1/graph/during")
        .expect("during tx request");
    assert_eq!(during_tx_request.query("tx"), Some("1"));

    let diff = app
        .get("/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z")
        .await;
    assert_eq!(diff.status, StatusCode::OK);
    body_needles(
        &diff.body,
        &[
            "DIFF 2024-01-15 10:32:30 UTC → 2024-01-15 10:38:30 UTC",
            ">2</span> nodes changed",
            ">2</span> edges removed",
            ">1</span> edges added",
            ">1</span> edges changed",
            "Node changes",
            "Relation changes",
            "badge badge-ok\">added",
            "badge badge-coral\">removed",
            "badge badge-gold\">changed",
            "edge-tone-added",
            "edge-tone-removed",
            "edge-tone-changed",
            "restarted",
            "Reverse diff",
        ],
    );
    // Diff resolves endpoints through both snapshots.
    let as_of_requests: Vec<_> = app
        .backend
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/graph/as-of")
        .collect();
    assert_eq!(as_of_requests.len(), 2, "diff fetches t1 and t2 snapshots");
    for request in &as_of_requests {
        assert_eq!(request.query("tx"), None, "no tx means latest belief");
    }

    // DIFF with tx sends it to /v1/graph/diff and both AS OF snapshots, and
    // shows the belief commit in the summary.
    let diff_tx = app
        .get("/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z&tx=1")
        .await;
    assert_eq!(diff_tx.status, StatusCode::OK);
    body_needles(&diff_tx.body, &["tx 1", "&amp;tx=1", "name=\"tx\""]);
    let tx_diff_request = app
        .backend
        .requests()
        .into_iter()
        .rev()
        .find(|request| request.path == "/v1/graph/diff")
        .expect("diff tx request");
    assert_eq!(tx_diff_request.query("tx"), Some("1"));
    let tx_snapshots: Vec<_> = app
        .backend
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/graph/as-of" && request.query("tx") == Some("1"))
        .collect();
    assert_eq!(
        tx_snapshots.len(),
        2,
        "DIFF must pass the same tx to its before and after AS OF snapshots"
    );

    // AS OF continues to show its belief commit and the metric overlay copy
    // explains that tx filters topology only.
    let as_of_tx = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&tx=1")
        .await;
    assert_eq!(as_of_tx.status, StatusCode::OK);
    body_needles(
        &as_of_tx.body,
        &[
            "tx 1",
            "metric overlay still uses latest stored samples (valid time only), not tx",
        ],
    );
    let as_of_tx_request = app
        .backend
        .requests()
        .into_iter()
        .rev()
        .find(|request| request.path == "/v1/graph/as-of")
        .expect("as-of tx request");
    assert_eq!(as_of_tx_request.query("tx"), Some("1"));
}

#[tokio::test]
async fn graph_validation_errors_return_400_without_calling_the_backend() {
    let app = TestApp::new();

    let bad_limit = app.get("/graph?mode=as-of&limit=0").await;
    assert_eq!(bad_limit.status, StatusCode::BAD_REQUEST);
    body_needles(
        &bad_limit.body,
        &[
            "Check the query fields",
            "limit must be at least 1",
            "Run query",
        ],
    );

    let bad_tx = app.get("/graph?mode=as-of&tx=abc").await;
    assert_eq!(bad_tx.status, StatusCode::BAD_REQUEST);
    assert!(bad_tx.contains("tx must be a non-negative whole number"));

    let bad_tx_during = app
        .get("/graph?mode=during&from=2024-01-15T10%3A30%3A00Z&to=2024-01-15T10%3A40%3A00Z&tx=abc")
        .await;
    assert_eq!(bad_tx_during.status, StatusCode::BAD_REQUEST);
    assert!(bad_tx_during.contains("tx must be a non-negative whole number"));

    let bad_tx_diff = app
        .get("/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z&tx=abc")
        .await;
    assert_eq!(bad_tx_diff.status, StatusCode::BAD_REQUEST);
    assert!(bad_tx_diff.contains("tx must be a non-negative whole number"));

    assert!(
        app.backend
            .paths()
            .iter()
            .all(|path| path != "/v1/graph/as-of"),
        "validation failure must not call the backend: {:?}",
        app.backend.paths()
    );
}

#[tokio::test]
async fn graph_backend_errors_mirror_status_and_render_an_error_panel() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/graph/as-of" {
            return MockResponse::error(503, "unavailable", "snapshot file is corrupt");
        }
        canonical_handler(request)
    });
    let response = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z")
        .await;
    assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
    body_needles(
        &response.body,
        &[
            "Backend is busy or storage is unavailable",
            "snapshot file is corrupt",
            "503 unavailable",
            "GET /v1/graph/as-of",
            "Retry",
        ],
    );
}

#[tokio::test]
async fn graph_invalid_time_from_backend_is_reported_with_400() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/graph/as-of" {
            return MockResponse::error(400, "invalid_argument", "cannot parse timestamp: nope");
        }
        canonical_handler(request)
    });
    let response = app.get("/graph?mode=as-of&t=nope").await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    body_needles(
        &response.body,
        &[
            "The backend rejected the request",
            "cannot parse timestamp: nope",
            "400 invalid_argument",
        ],
    );
}

#[tokio::test]
async fn graph_empty_result_renders_empty_state_and_tables() {
    let app = TestApp::with_handler(|request| {
        if request.path == "/v1/graph/as-of" {
            return MockResponse::ok(
                r#"{"as_of":1705315200000000,"tx":null,"truncated":false,"node_count":0,"edge_count":0,"nodes":[],"edges":[]}"#,
            );
        }
        canonical_handler(request)
    });
    let response = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A40%3A00Z")
        .await;
    assert_eq!(response.status, StatusCode::OK);
    body_needles(
        &response.body,
        &[
            "graph-empty",
            "No nodes exist at 2024-01-15T10:40:00Z",
            "No nodes matched this snapshot",
            "No relations matched this snapshot",
        ],
    );
    assert!(!response.contains("class=\"graph-svg\""));
}

#[tokio::test]
async fn fixture_sanity_check_matches_the_canonical_scenario() {
    let stats: serde_json::Value = serde_json::from_str(fixture("stats")).unwrap();
    assert_eq!(stats["graph"]["entities"], 5);
    assert_eq!(stats["graph"]["relations"], 7);
    assert_eq!(stats["metrics"]["series"], 21);
    assert_eq!(stats["metrics"]["points_ingested_since_start"], 372);
    // Freshly seeded NC-021 state: no metrics flush yet (372 buffered points,
    // no segments) and the seed's WAL bytes are still in place.
    assert_eq!(stats["metrics"]["segments"], 0);
    assert_eq!(stats["metrics"]["buffered_points"], 372);
    assert_eq!(stats["graph"]["wal_bytes"], 1890);
    let diff: serde_json::Value = serde_json::from_str(fixture("diff-k5-k17")).unwrap();
    assert!(diff["tx"].is_null());
    assert_eq!(diff["summary"]["nodes_changed"], 2);
    assert_eq!(diff["summary"]["edges_added"], 1);
    assert_eq!(diff["summary"]["edges_removed"], 2);
    assert_eq!(diff["summary"]["edges_changed"], 1);

    // PATH fixtures must keep cost/hops/nodes/edges describing one route.
    let p2: serde_json::Value = serde_json::from_str(fixture("path-p2")).unwrap();
    assert_eq!(p2["found"], true);
    assert_eq!(p2["hops"], 2);
    assert_eq!(p2["cost"], 8.675);
    assert_eq!(p2["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(p2["edges"].as_array().unwrap().len(), 2);
    let p1: serde_json::Value = serde_json::from_str(fixture("path-p1")).unwrap();
    assert_eq!(p1["hops"], 1);
    assert_eq!(p1["cost"], 1.0);
    assert_eq!(p1["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(p1["edges"].as_array().unwrap().len(), 1);

    // DURING and history fixtures only contain positive-length resolved
    // intervals; zero-length same-vt_from predecessors are omitted.
    let during: serde_json::Value = serde_json::from_str(fixture("during-k0-k20")).unwrap();
    assert!(during["tx"].is_null());
    assert_eq!(during["node_count"], 5);
    assert_eq!(during["edge_count"], 7);
    for row in during["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .chain(during["edges"].as_array().unwrap().iter())
    {
        let from = row["valid_from"].as_i64().unwrap();
        if let Some(to) = row["valid_to"].as_i64() {
            assert!(to > from, "DURING row must be positive length: {row}");
        }
    }
    let history: serde_json::Value = serde_json::from_str(fixture("history-api7d9")).unwrap();
    assert_eq!(history["version_count"], 3);
    for version in history["versions"].as_array().unwrap() {
        let from = version["valid_from"].as_i64().unwrap();
        if let Some(to) = version["valid_to"].as_i64() {
            assert!(
                to > from,
                "history version must be positive length: {version}"
            );
        }
    }

    // NC-021: health carries the new liveness/readiness/storage/security/limits
    // fields, and capabilities advertises both health probes (19 JSON endpoints).
    let health: serde_json::Value = serde_json::from_str(fixture("health")).unwrap();
    assert_eq!(health["live"], true);
    assert_eq!(health["ready"], true);
    assert_eq!(health["storage_ok"], true);
    assert_eq!(health["shutting_down"], false);
    assert_eq!(health["storage"]["ok"], true);
    assert!(
        health["storage"]["issues"]
            .as_array()
            .is_some_and(|issues| issues.is_empty())
    );
    assert_eq!(health["security"]["bearer_token_required"], false);
    assert_eq!(health["security"]["cors_enabled"], false);
    assert!(health["limits"]["max_body_bytes"].as_u64().unwrap() > 0);
    assert_eq!(health["checks"]["liveness"], true);
    assert_eq!(health["checks"]["storage"], true);
    let capabilities: serde_json::Value = serde_json::from_str(fixture("capabilities")).unwrap();
    let read_endpoints: Vec<&str> = capabilities["read_endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(read_endpoints.contains(&"GET /v1/health/live"));
    assert!(read_endpoints.contains(&"GET /v1/health/ready"));
    assert!(read_endpoints.contains(&"GET /v1/health"));
}

fn extract_url(body: &str, needle: &str) -> String {
    let start = body
        .find(needle)
        .unwrap_or_else(|| panic!("missing {needle:?}"))
        + needle.len();
    let rest = &body[start..];
    let end = rest.find('"').expect("closing quote");
    rest[..end].to_owned()
}

#[tokio::test]
async fn graph_pagination_is_combined_ordered_and_url_preserving() {
    let app = TestApp::new();
    // 5 nodes + 6 edges = 11 combined rows; limit=3 cuts inside the nodes.
    let page1 = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&limit=3")
        .await;
    assert_eq!(page1.status, StatusCode::OK);
    body_needles(
        &page1.body,
        &[
            "rows 1–3 of 11",
            "more pages",
            "Next page",
            "mode=as-of&amp;t=2024-01-15T10%3A32%3A30Z&amp;limit=3&amp;cursor=3",
        ],
    );
    assert!(!page1.body.contains("false positive"));
    assert!(!page1.body.contains("truncated · raise limit"));
    assert!(!page1.body.contains("First page"));
    let nodes_title = page1.body.find("Nodes at this instant").unwrap();
    let edges_title = page1.body.find("Relations at this instant").unwrap();
    assert_eq!(
        page1.body[nodes_title..edges_title]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        3,
        "page 1 contains the first three nodes"
    );
    assert_eq!(
        page1.body[edges_title..]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        0,
        "a page cut inside nodes must return no edges (no dangling edge rows)"
    );
    let request = app
        .backend
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/graph/as-of")
        .expect("as-of request");
    assert_eq!(request.query("cursor"), Some("0"));
    assert_eq!(request.query("limit"), Some("3"));

    let page2 = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&limit=3&cursor=3")
        .await;
    assert_eq!(page2.status, StatusCode::OK);
    body_needles(
        &page2.body,
        &[
            "rows 4–6 of 11",
            "more pages",
            "Next page",
            "First page",
            "Previous page",
            "cursor=0",
            "docker://cache-1",
            "checkout",
        ],
    );
    let nodes_title = page2.body.find("Nodes at this instant").unwrap();
    let edges_title = page2.body.find("Relations at this instant").unwrap();
    assert_eq!(
        page2.body[nodes_title..edges_title]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        2,
        "page 2 has nodes 4 and 5"
    );
    assert_eq!(
        page2.body[edges_title..]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        1,
        "page 2 adds the first edge after all nodes"
    );

    let page3 = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&limit=3&cursor=6")
        .await;
    assert_eq!(page3.status, StatusCode::OK);
    body_needles(
        &page3.body,
        &["rows 7–9 of 11", "Next page", "Previous page"],
    );
    let nodes_title = page3.body.find("Nodes at this instant").unwrap();
    let edges_title = page3.body.find("Relations at this instant").unwrap();
    assert_eq!(
        page3.body[nodes_title..edges_title]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        0,
        "page 3 is edges-only after all nodes were returned"
    );
    assert_eq!(
        page3.body[edges_title..]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        3
    );

    let last = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&limit=3&cursor=9")
        .await;
    assert_eq!(last.status, StatusCode::OK);
    body_needles(&last.body, &["rows 10–11 of 11", "Previous page"]);
    assert!(
        !last.body.contains("Next page"),
        "last page has no next link"
    );
    assert!(!last.body.contains("more pages"));
    let edges_title = last.body.find("Relations at this instant").unwrap();
    assert_eq!(
        last.body[edges_title..]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        2
    );

    // Exact fit: 11 rows and limit=11 must not mark the result truncated and
    // must not render another page link.
    let exact = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&limit=11")
        .await;
    assert_eq!(exact.status, StatusCode::OK);
    body_needles(&exact.body, &["rows 1–11 of 11"]);
    assert!(!exact.body.contains("Next page"));
    assert!(!exact.body.contains("more pages"));
    assert!(!exact.body.contains("truncated"));

    // A cursor past the end is an empty 200 page, not an error.
    let beyond = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&cursor=99")
        .await;
    assert_eq!(beyond.status, StatusCode::OK);
    body_needles(&beyond.body, &["no rows at this cursor · 11 total rows"]);
    assert!(!beyond.body.contains("Next page"));

    // Filters and belief tx survive the pager query string.
    let during = app
        .get(
            "/graph?mode=during&from=2024-01-15T10%3A30%3A00Z&to=2024-01-15T10%3A40%3A00Z&tx=1&limit=2",
        )
        .await;
    assert_eq!(during.status, StatusCode::OK);
    body_needles(
        &during.body,
        &[
            "tx 1",
            "more pages",
            "Next page",
            "from=2024-01-15T10%3A30%3A00Z&amp;to=2024-01-15T10%3A40%3A00Z&amp;tx=1&amp;limit=2&amp;cursor=2",
        ],
    );

    // DIFF deltas use the same combined pagination; the summary keeps full
    // counts even when the page only contains node deltas.
    let diff = app
        .get("/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z&limit=2")
        .await;
    assert_eq!(diff.status, StatusCode::OK);
    body_needles(
        &diff.body,
        &[
            "rows 1–2 of 6",
            "more pages",
            "Next page",
            ">2</span> nodes changed",
            ">2</span> edges removed",
        ],
    );
    let diff_nodes = diff.body.find("Node changes").unwrap();
    let diff_edges = diff.body.find("Relation changes").unwrap();
    assert_eq!(
        diff.body[diff_nodes..diff_edges]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        2
    );
    assert_eq!(
        diff.body[diff_edges..]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        0,
        "limit=2 cuts inside node deltas; no edge deltas on page 1"
    );
    let diff2 = app
        .get("/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z&limit=2&cursor=2")
        .await;
    assert_eq!(diff2.status, StatusCode::OK);
    body_needles(&diff2.body, &["rows 3–4 of 6", "Previous page"]);
    let diff_nodes = diff2.body.find("Node changes").unwrap();
    let diff_edges = diff2.body.find("Relation changes").unwrap();
    assert_eq!(
        diff2.body[diff_nodes..diff_edges]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        0
    );
    assert_eq!(
        diff2.body[diff_edges..]
            .matches("scope=\"row\" class=\"mono\"")
            .count(),
        2
    );
    let diff_exact = app
        .get("/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z&limit=6")
        .await;
    assert_eq!(diff_exact.status, StatusCode::OK);
    body_needles(&diff_exact.body, &["rows 1–6 of 6"]);
    assert!(!diff_exact.body.contains("Next page"));
}

#[tokio::test]
async fn backend_error_panels_cover_unified_4xx_statuses() {
    for (status, code, message, title, label) in [
        (
            405,
            "method_not_allowed",
            "method not allowed for this route",
            "The method is not allowed for this route",
            "405 method_not_allowed",
        ),
        (
            413,
            "payload_too_large",
            "request body too large",
            "The request body is too large",
            "413 payload_too_large",
        ),
        (
            415,
            "unsupported_media_type",
            "expected Content-Type: application/json",
            "The request content type is not supported",
            "415 unsupported_media_type",
        ),
        (
            422,
            "invalid_body",
            "invalid request body: missing field",
            "The backend rejected the request body",
            "422 invalid_body",
        ),
    ] {
        let app = TestApp::with_handler(move |request| {
            if request.path == "/v1/graph/as-of" {
                MockResponse::error(status, code, message)
            } else {
                canonical_handler(request)
            }
        });
        let response = app
            .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z")
            .await;
        assert_eq!(response.status.as_u16(), status);
        body_needles(
            &response.body,
            &[title, message, label, "Retry", "API reference"],
        );
    }
}

// ---------------------------------------------------------------------------
// NC-021: bearer auth, timeouts, error context and the CSRF/origin guard
// ---------------------------------------------------------------------------

#[tokio::test]
async fn api_client_attaches_bearer_token_server_side_and_never_leaks_it() {
    let token = "nc-console-test-secret-token-0123456789abcdef";
    let app = TestApp::with_handler_and_token(canonical_handler, token);

    let home = app.get("/").await;
    assert_eq!(home.status, StatusCode::OK);
    assert!(!home.contains(token), "the token must not appear on /");
    let api = app.get("/api").await;
    assert_eq!(api.status, StatusCode::OK);
    assert!(!api.contains(token), "the token must not appear on /api");
    for (name, value) in &home.headers {
        assert!(
            !value.to_str().unwrap_or("").contains(token),
            "response header {name} leaked the token"
        );
    }

    let requests = app.backend.requests();
    assert!(
        requests.len() >= 7,
        "expected all page calls: {}",
        requests.len()
    );
    let expected = format!("Bearer {token}");
    for request in &requests {
        assert_eq!(
            request.header("authorization"),
            Some(expected.as_str()),
            "missing bearer auth on {} {}",
            request.method,
            request.target
        );
        assert!(
            !request.target.contains(token),
            "token must never be placed in a URL: {}",
            request.target
        );
    }
}

#[tokio::test]
async fn api_client_auth_failure_never_echoes_the_token_and_explains_nc_api_token() {
    let token = "nc-console-auth-failure-secret-token-xyz";
    let app = TestApp::with_handler_and_token(
        |request| {
            if request.path == "/v1/graph/as-of" {
                MockResponse::error(401, "invalid_token", "invalid bearer token")
                    .with_header("x-request-id", "req-401-auth")
            } else {
                canonical_handler(request)
            }
        },
        token,
    );
    let response = app
        .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z")
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    body_needles(
        &response.body,
        &[
            "Backend authentication is required",
            "invalid bearer token",
            "401 invalid_token",
            "x-request-id: req-401-auth",
            "Set the server-side NC_API_TOKEN",
            "Authorization: Bearer",
            "never rendered into this page",
            "Retry",
        ],
    );
    assert!(
        !response.contains(token),
        "the server-side token must never appear in the 401 page"
    );
}

#[tokio::test]
async fn client_request_timeout_renders_504_and_a_timeout_panel() {
    let app = TestApp::with_handler_config(
        |_request| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            MockResponse::ok("{}")
        },
        |config| {
            config.connect_timeout = std::time::Duration::from_millis(100);
            config.request_timeout = std::time::Duration::from_millis(100);
        },
    );
    let response = app.get("/").await;
    assert_eq!(response.status, StatusCode::GATEWAY_TIMEOUT);
    body_needles(
        &response.body,
        &[
            "The backend timed out this request",
            "request timed out",
            "Engine timed out",
            "NC_API_TIMEOUT_MS",
            "Retry",
        ],
    );
    assert!(
        !response.contains("Engine unreachable"),
        "a client timeout must not be labelled unreachable"
    );
    assert!(!response.contains("NetChronicle backend is unreachable"));
}

#[tokio::test]
async fn backend_error_panels_cover_auth_rate_limit_timeout_and_busy_statuses() {
    for (status, code, message, title, label) in [
        (
            403,
            "cors_origin_denied",
            "origin not allowed by NC_CORS_ORIGINS",
            "The backend refused this request",
            "403 cors_origin_denied",
        ),
        (
            408,
            "request_timeout",
            "request deadline exceeded",
            "The backend timed out this request",
            "408 request_timeout",
        ),
        (
            429,
            "rate_limited",
            "too many requests",
            "Rate limit reached",
            "429 rate_limited",
        ),
        (
            503,
            "overloaded",
            "too many in-flight requests",
            "Backend is busy or storage is unavailable",
            "503 overloaded",
        ),
    ] {
        let app = TestApp::with_handler(move |request| {
            if request.path == "/v1/graph/as-of" {
                let mut response = MockResponse::error(status, code, message)
                    .with_header("x-request-id", "req-nc021-test");
                if matches!(status, 408 | 429 | 503) {
                    response = response.with_header("retry-after", "5");
                }
                response
            } else {
                canonical_handler(request)
            }
        });
        let response = app
            .get("/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z")
            .await;
        assert_eq!(response.status.as_u16(), status);
        body_needles(
            &response.body,
            &[title, message, label, "Retry", "API reference"],
        );
        if matches!(status, 408 | 429 | 503) {
            body_needles(
                &response.body,
                &["Retry-After: 5 s", "x-request-id: req-nc021-test"],
            );
        }
        assert!(!response.contains("Engine unreachable"));
    }
}

#[tokio::test]
async fn load_health_labels_auth_rate_limit_and_unavailable_without_saying_unreachable() {
    for (status, code, label) in [
        (401, "unauthorized", "Engine auth required"),
        (403, "cors_origin_denied", "Engine access denied"),
        (408, "request_timeout", "Engine timed out"),
        (429, "rate_limited", "Engine rate-limited"),
        (503, "overloaded", "Engine unavailable"),
    ] {
        let app = TestApp::with_handler(move |request| {
            if request.path == "/v1/health" {
                MockResponse::error(status, code, "injected health failure")
            } else {
                canonical_handler(request)
            }
        });
        let response = app.get("/").await;
        assert_eq!(response.status.as_u16(), status);
        body_needles(&response.body, &[label, "injected health failure", "Retry"]);
        assert!(
            !response.contains("Engine unreachable"),
            "{status} must not be labelled Engine unreachable"
        );
        assert!(!response.contains("NetChronicle backend is unreachable"));
    }
}

#[tokio::test]
async fn csrf_guard_allows_same_origin_and_headerless_state_changes() {
    let app = TestApp::new();

    // A browser form from the same origin carries both Origin and fetch metadata.
    let response = app
        .post_form_with_headers(
            "/theme",
            "theme=dark&return_to=%2F",
            &[
                ("origin", "http://127.0.0.1:3000"),
                ("sec-fetch-site", "same-origin"),
            ],
        )
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    assert!(
        response
            .header("set-cookie")
            .is_some_and(|cookie| cookie.contains("theme=dark"))
    );

    // Same-origin without fetch metadata also passes (older browsers).
    let response = app
        .post_form_with_headers(
            "/theme",
            "theme=light&return_to=%2F",
            &[("origin", "http://127.0.0.1:3000")],
        )
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);

    // Requests without Origin/Sec-Fetch-Site (curl, tests) keep working.
    let response = app.post_form("/theme", "theme=system&return_to=%2F").await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn csrf_guard_rejects_cross_origin_writes_without_reaching_the_backend() {
    let app = TestApp::new();
    let body = "action=entities&tab=entities&payload=%7B%22entities%22%3A%5B%5D%7D";
    let response = app
        .post_form_with_headers("/write", body, &[("origin", "https://evil.example")])
        .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert_eq!(
        response.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert!(response.header("location").is_none(), "must not redirect");
    body_needles(
        &response.body,
        &[
            "Request blocked",
            "Origin does not match the console host",
            "No state was changed",
            "NC_CONSOLE_ALLOWED_ORIGINS",
        ],
    );
    assert!(
        app.backend.requests().is_empty(),
        "a cross-origin write must be refused before any backend call: {:?}",
        app.backend.requests()
    );

    // The theme POST is guarded too and sets no cookie.
    let response = app
        .post_form_with_headers(
            "/theme",
            "theme=dark&return_to=%2F",
            &[("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert!(response.header("set-cookie").is_none());

    // The jobs POST is guarded too and never queues a run.
    let response = app
        .post_form_with_headers(
            "/jobs",
            "job=metrics.flush",
            &[("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert!(app.backend.requests().is_empty());
}

#[tokio::test]
async fn csrf_guard_rejects_cross_site_fetch_metadata_even_with_a_matching_origin() {
    let app = TestApp::new();
    let response = app
        .post_form_with_headers(
            "/theme",
            "theme=dark&return_to=%2F",
            &[
                ("origin", "http://127.0.0.1:3000"),
                ("sec-fetch-site", "cross-site"),
            ],
        )
        .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    body_needles(
        &response.body,
        &["Sec-Fetch-Site: cross-site", "No state was changed"],
    );
    assert!(response.header("set-cookie").is_none());

    let response = app
        .post_form_with_headers(
            "/jobs",
            "job=metrics.flush",
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert!(app.backend.requests().is_empty());

    // Safe methods are not blocked by fetch metadata.
    let response = app
        .get_with_headers("/", &[("sec-fetch-site", "cross-site")])
        .await;
    assert_eq!(response.status, StatusCode::OK);
}

#[tokio::test]
async fn csrf_guard_honours_configured_allowed_origins() {
    use netchronicle_console::CsrfPolicy;
    let app = TestApp::with_policy(CsrfPolicy::new(["https://console.example.com"]));
    let response = app
        .post_form_with_headers(
            "/theme",
            "theme=dark&return_to=%2F",
            &[("origin", "https://console.example.com")],
        )
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);

    let response = app
        .post_form_with_headers(
            "/theme",
            "theme=dark&return_to=%2F",
            &[("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);

    // A Host header matching the Origin still passes without an allow-list entry.
    let response = app
        .post_form_with_headers(
            "/theme",
            "theme=light&return_to=%2F",
            &[
                ("origin", "http://127.0.0.1:3000"),
                ("host", "127.0.0.1:3000"),
            ],
        )
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
}
