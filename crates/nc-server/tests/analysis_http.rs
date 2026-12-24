//! HTTP contract of the load-test analysis endpoints on the synthetic runs.

#[path = "../../nc-analysis/tests/support/mod.rs"]
mod support;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use nc_server::api::router;
use nc_server::config::ServerConfig;
use nc_server::state::{AppState, ANALYSIS_CONCURRENCY};
use serde_json::{json, Value};
use support::{baseline, candidate, Scenario};
use tower::ServiceExt;

const IMPORT: &str = "/v1/analysis/imports/k6-prometheus";
const REPORTS: &str = "/v1/analysis/reports";
const SCOPE: &str = "workspace=demo&app=shop";

fn open(data_dir: &Path, configure: impl FnOnce(&mut ServerConfig)) -> Arc<AppState> {
    let mut config = ServerConfig {
        data_dir: data_dir.to_owned(),
        workers: false,
        ..ServerConfig::default()
    };
    configure(&mut config);
    AppState::open(config).unwrap()
}

async fn send(state: &Arc<AppState>, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes().to_vec();
    (parts.status, parts.headers, bytes)
}

async fn get_raw(state: &Arc<AppState>, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    send(state, Request::get(uri).body(Body::empty()).unwrap()).await
}

async fn get(state: &Arc<AppState>, uri: &str) -> (StatusCode, Value) {
    let (status, _, body) = get_raw(state, uri).await;
    (status, serde_json::from_slice(&body).unwrap())
}

async fn post(state: &Arc<AppState>, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::post(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (status, _, body) = send(state, request).await;
    (status, serde_json::from_slice(&body).unwrap())
}

fn files(scenario: &Scenario) -> Value {
    let (manifest, k6, prometheus) = scenario.files();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    json!({ "manifest": text(manifest), "k6": text(k6), "prometheus": [text(prometheus)] })
}

fn comparison(baseline: &str, candidate: &str) -> Value {
    json!({
        "workspace": "demo", "app": "shop",
        "baseline": { "run_id": baseline }, "candidate": { "run_id": candidate },
    })
}

async fn import_both(state: &Arc<AppState>) {
    for scenario in [baseline(), candidate()] {
        let (status, body) = post(state, IMPORT, files(&scenario)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

/// Imports both runs, compares them and returns the report URI.
async fn compared(state: &Arc<AppState>) -> String {
    import_both(state).await;
    let (status, body) = post(state, REPORTS, comparison("load-1.8.0", "load-1.9.0")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["report"]["report_id"].as_str().unwrap();
    format!("{REPORTS}/demo/shop/{id}")
}

#[tokio::test]
async fn import_compare_read_and_export_agree() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path(), |_| {});
    assert_eq!(
        get(&state, "/v1/analysis/apps").await.1,
        json!({ "apps": [] })
    );
    let uri = compared(&state).await;

    assert_eq!(
        get(&state, "/v1/analysis/apps").await.1,
        json!({ "apps": [{ "workspace": "demo", "app": "shop" }] })
    );
    let (_, runs) = get(&state, &format!("/v1/analysis/runs?{SCOPE}")).await;
    assert_eq!(runs["runs"][0]["version"], "1.8.0");
    assert_eq!(runs["runs"][1]["run_id"], "load-1.9.0");
    assert_eq!(runs["next_cursor"], Value::Null);

    let (status, headers, json) = get_raw(&state, &uri).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "application/json");
    let digest = nc_analysis::digest(&json);
    assert_eq!(headers["etag"], format!("\"{digest}\""));
    let report: Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(report["outcome"], "regression_detected");

    let (_, reports) = get(&state, &format!("{REPORTS}?{SCOPE}")).await;
    assert_eq!(reports["reports"][0]["digest"], digest);
    assert_eq!(reports["reports"][0]["outcome"], report["outcome"]);

    let (status, headers, markdown) = get_raw(&state, &format!("{uri}?format=markdown")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/markdown; charset=utf-8");
    let markdown = String::from_utf8(markdown).unwrap();
    assert!(markdown.contains(&digest) && markdown.contains("+88.9%"));

    // The live graph stays untouched.
    let (_, stats) = get(&state, "/v1/stats").await;
    assert_eq!(stats["graph"]["entities"], 0);
    assert_eq!(stats["metrics"]["series"], 0);
}

#[tokio::test]
async fn repeated_submissions_are_idempotent_and_changes_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path(), |_| {});
    let uri = compared(&state).await;
    let (_, _, before) = get_raw(&state, &uri).await;

    let (status, body) = post(&state, IMPORT, files(&baseline())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["already_sealed"], true);
    let (status, body) = post(&state, REPORTS, comparison("load-1.8.0", "load-1.9.0")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["already_exists"], true);

    let mut changed = candidate();
    changed.calls.pop();
    let (status, body) = post(&state, IMPORT, files(&changed)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "conflict");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(!message.contains(dir.path().to_str().unwrap()), "{message}");

    // Sealed content survives the conflict and a restart.
    drop(state);
    let state = open(dir.path(), |_| {});
    assert_eq!(get_raw(&state, &uri).await.2, before);
}

#[tokio::test]
async fn http_and_cli_import_seal_the_same_content() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path(), |_| {});
    let (_, body) = post(&state, IMPORT, files(&baseline())).await;
    let offline = nc_analysis::store::Store::new(dir.path().join("offline"));
    assert_eq!(body["digest"], baseline().seal(&offline).digest);

    let input = serde_json::to_value(candidate().input()).unwrap();
    let (status, body) = post(&state, "/v1/analysis/runs", input).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["digest"], candidate().seal(&offline).digest);
}

#[tokio::test]
async fn different_conditions_give_no_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path(), |_| {});
    let mut other = candidate();
    other.manifest["header"]["scenario"]["id"] = json!("login-storm");
    for scenario in [baseline(), other] {
        post(&state, IMPORT, files(&scenario)).await;
    }
    let (status, body) = post(&state, REPORTS, comparison("load-1.8.0", "load-1.9.0")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["report"]["outcome"], "not_comparable");
    assert_eq!(body["report"]["comparability"], "not_comparable");
}

#[tokio::test]
async fn invalid_requests_use_the_error_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path(), |_| {});
    import_both(&state).await;

    let mut broken = files(&baseline());
    broken["prometheus"] = json!(["{}"]);
    let mut unknown_field = comparison("load-1.8.0", "load-1.9.0");
    unknown_field["baselin"] = json!(1);
    let mut bad_rules = comparison("load-1.8.0", "load-1.9.0");
    bad_rules["rules"] = serde_json::to_value(nc_analysis::rules::Rules::default()).unwrap();
    bad_rules["rules"]["comparability"]["max_load_delta"] = json!(-1.0);
    for (uri, body, status, code) in [
        (IMPORT, broken, 400, "invalid_argument"),
        (REPORTS, unknown_field, 422, "invalid_body"),
        (REPORTS, bad_rules, 400, "invalid_argument"),
        (
            REPORTS,
            comparison("load-1.8.0", "missing"),
            404,
            "not_found",
        ),
        (
            REPORTS,
            comparison("load-1.8.0", "../load"),
            400,
            "invalid_argument",
        ),
    ] {
        let (got, value) = post(&state, uri, body).await;
        assert_eq!(got, status, "{value}");
        assert_eq!(value["error"]["code"], code, "{value}");
    }
    for (uri, status) in [
        ("/v1/analysis/runs?workspace=demo", 400),
        ("/v1/analysis/runs?workspace=..&app=shop", 400),
        ("/v1/analysis/runs?workspace=demo&app=shop&cursor=x", 400),
        ("/v1/analysis/reports/demo/shop/unknown", 404),
        ("/v1/analysis/reports/demo/..%2Fshop/unknown", 400),
        ("/v1/analysis/reports/demo/shop/unknown?format=pdf", 400),
    ] {
        assert_eq!(get(&state, uri).await.0, status, "{uri}");
    }
}

#[tokio::test]
async fn lists_page_without_gaps_or_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path(), |_| {});
    for revision in 1..=3 {
        let mut scenario = baseline();
        scenario.manifest["header"]["revision"] = json!(revision);
        post(&state, IMPORT, files(&scenario)).await;
    }
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let uri = format!("/v1/analysis/runs?{SCOPE}&limit=2{cursor}");
        let (status, body) = get(&state, &uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for run in body["runs"].as_array().unwrap() {
            seen.push(run["revision"].as_u64().unwrap());
        }
        match body["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => break,
        }
    }
    assert_eq!(seen, [1, 2, 3]);
}

#[tokio::test]
async fn data_directories_and_workspaces_do_not_see_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = open(&dir.path().join("tenants/alpha"), |_| {});
    let beta = open(&dir.path().join("tenants/beta"), |_| {});
    let uri = compared(&alpha).await;

    assert_eq!(
        get(&beta, "/v1/analysis/apps").await.1,
        json!({ "apps": [] })
    );
    for format in ["json", "markdown"] {
        let (status, _, _) = get_raw(&beta, &format!("{uri}?format={format}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, _) = post(&beta, REPORTS, comparison("load-1.8.0", "load-1.9.0")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The case variant matters on case-insensitive file systems.
    for workspace in ["other", "Demo"] {
        let moved = uri.replace("/demo/", &format!("/{workspace}/"));
        assert_eq!(get(&alpha, &moved).await.0, StatusCode::NOT_FOUND);
        let runs = format!("/v1/analysis/runs?workspace={workspace}&app=shop");
        assert_eq!(get(&alpha, &runs).await.1["runs"], json!([]));
    }
}

#[tokio::test]
async fn writes_are_bounded_and_authenticated() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path(), |config| config.max_body_bytes = 4096);
    let permits = state.analysis_permits.clone();
    let held = permits.try_acquire_many_owned(ANALYSIS_CONCURRENCY as u32);
    let request = || {
        Request::post(IMPORT)
            .header("content-type", "application/json")
            .body(Body::from(files(&baseline()).to_string()))
            .unwrap()
    };
    let (status, headers, _) = send(&state, request()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(headers["retry-after"], "1");
    assert_eq!(get(&state, "/v1/analysis/apps").await.0, StatusCode::OK);
    drop(held);
    let (status, _, _) = send(&state, request()).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let guarded = open(&dir.path().join("guarded"), |config| {
        config.api_token = Some("test-token".into());
    });
    assert_eq!(
        get(&guarded, "/v1/analysis/apps").await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _, _) = send(&guarded, request()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_damaged_report_is_an_error_without_server_paths() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path(), |_| {});
    let uri = compared(&state).await;
    let id = uri.rsplit('/').next().unwrap();
    let file = dir
        .path()
        .join("analysis/demo/shop/reports")
        .join(id)
        .join("report.json");
    std::fs::write(file, "{}").unwrap();
    for uri in [
        uri.clone(),
        format!("{uri}?format=markdown"),
        format!("{REPORTS}?{SCOPE}"),
    ] {
        let (status, body) = get(&state, &uri).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!body.to_string().contains(dir.path().to_str().unwrap()));
    }
}
