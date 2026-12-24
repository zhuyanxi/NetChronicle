//! Release comparison pages against a report captured from the engine.

mod support;

use support::{MockRequest, MockResponse, TestApp, canonical_handler, fixture};
use topcoat::router::{Body, StatusCode};

const ID: &str = "37ac2952123d6f1884e2ed57d2863a48";
const DIGEST: &str = "sha256:309bb400443f584e082f3da7f824c19bdae1689834fda29c040128b2bfca41ad";

fn report_path() -> String {
    format!("/v1/analysis/reports/demo/shop/{ID}")
}

fn report_uri(extra: &str) -> String {
    format!("/analysis/report?workspace=demo&app=shop&id={ID}{extra}")
}

/// Serves the captured report after `change`.
fn app_with(change: impl Fn(&mut serde_json::Value) + Send + Sync + 'static) -> TestApp {
    TestApp::with_handler(move |request| {
        if request.path != report_path() {
            return canonical_handler(request);
        }
        let mut report = serde_json::from_str(fixture("analysis-report")).unwrap();
        change(&mut report);
        MockResponse::ok(report.to_string()).with_header("etag", &format!("\"{DIGEST}\""))
    })
}

fn upload(parts: &[(&str, &str)]) -> http::Request<Body> {
    let mut body = String::new();
    for (name, content) in parts {
        body += &format!(
            "--XX\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{name}.json\"\r\nContent-Type: application/json\r\n\r\n{content}\r\n"
        );
    }
    body += "--XX--\r\n";
    http::Request::post("/analysis/import")
        .header("content-type", "multipart/form-data; boundary=XX")
        .body(Body::from(body))
        .unwrap()
}

fn sealed(request: &MockRequest, already: bool) -> MockResponse {
    if request.path != "/v1/analysis/imports/k6-prometheus" {
        return canonical_handler(request);
    }
    MockResponse::ok(format!(
        r#"{{"workspace":"demo","app":"shop","run_id":"load-1.8.0","revision":1,"already_sealed":{already},"diagnostics":[]}}"#
    ))
}

#[tokio::test]
async fn overview_lists_runs_reports_and_suggests_the_latest_pair() {
    let app = TestApp::new();
    let response = app.get("/analysis").await;
    assert_eq!(response.status, StatusCode::OK);
    response
        .expect_contains("<h1>Release comparison</h1>")
        .expect_contains("name=\"baseline\" list=\"analysis-runs\" value=\"load-1.8.0@1\"")
        .expect_contains("name=\"candidate\" list=\"analysis-runs\" value=\"load-1.9.0@1\"")
        .expect_contains("Regression detected")
        .expect_contains(&format!("id={ID}"));
}

#[tokio::test]
async fn overview_separates_empty_choice_and_error_states() {
    let empty = TestApp::with_handler(|request| match request.path.as_str() {
        "/v1/analysis/apps" => MockResponse::ok(r#"{"apps":[]}"#),
        _ => canonical_handler(request),
    });
    let response = empty.get("/analysis").await;
    assert_eq!(response.status, StatusCode::OK);
    response
        .expect_contains("No load-test runs yet")
        .expect_not_contains("Compare two runs");

    let several = TestApp::with_handler(|request| match request.path.as_str() {
        "/v1/analysis/apps" => MockResponse::ok(
            r#"{"apps":[{"workspace":"demo","app":"shop"},{"workspace":"demo","app":"pay"}]}"#,
        ),
        _ => canonical_handler(request),
    });
    let response = several.get("/analysis").await;
    response
        .expect_contains("Choose an application")
        .expect_not_contains("Compare two runs");
    let paths = several.backend.paths();
    assert!(!paths.contains(&"/v1/analysis/runs".to_string()));

    let denied = TestApp::with_handler(|request| match request.path.as_str() {
        "/v1/analysis/apps" => MockResponse::error(403, "forbidden", "permission denied"),
        _ => canonical_handler(request),
    });
    let response = denied.get("/analysis").await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    response
        .expect_contains("permission denied")
        .expect_not_contains("No load-test runs yet");
}

#[tokio::test]
async fn upload_forwards_the_files_byte_for_byte() {
    let app = TestApp::with_handler(|request| sealed(request, false));
    let manifest = "{\r\n  \"schema\": \"x\"\n}\n";
    let request = upload(&[
        ("manifest", manifest),
        ("k6", "{}"),
        ("prometheus", "{\"a\":1}"),
        ("prometheus", "{\"b\":2}"),
    ]);
    let response = app.send(request).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    let location = response.header("location").unwrap().to_string();
    assert!(
        location.contains("sealed=load-1.8.0%401&notes=0&repeated=0"),
        "{location}"
    );

    let sent = app.backend.requests();
    let sent = sent
        .iter()
        .find(|request| request.method == "POST")
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(body["manifest"], manifest);
    assert_eq!(
        body["prometheus"],
        serde_json::json!(["{\"a\":1}", "{\"b\":2}"])
    );

    app.get(&location)
        .await
        .expect_contains("Run sealed")
        .expect_contains("load-1.8.0@1");
}

#[tokio::test]
async fn upload_problems_keep_the_form_and_store_nothing() {
    let app = TestApp::new();
    let response = app.send(upload(&[("manifest", "{}"), ("k6", "")])).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    response
        .expect_contains("Missing or empty: k6 summary, Prometheus export.")
        .expect_contains("name=\"manifest\"");
    assert!(app.backend.requests().iter().all(|r| r.method == "GET"));

    let app = TestApp::with_handler(|request| match request.method.as_str() {
        "POST" => MockResponse::error(409, "conflict", "run load-1.8.0@1 is already sealed"),
        _ => canonical_handler(request),
    });
    let files = [("manifest", "{}"), ("k6", "{}"), ("prometheus", "{}")];
    let response = app.send(upload(&files)).await;
    assert_eq!(response.status, StatusCode::CONFLICT);
    response
        .expect_contains("run load-1.8.0@1 is already sealed")
        .expect_contains("name=\"prometheus\"");
}

#[tokio::test]
async fn comparing_redirects_to_the_report_or_explains_the_failure() {
    let app = TestApp::with_handler(|request| {
        if (request.method.as_str(), request.path.as_str()) != ("POST", "/v1/analysis/reports") {
            return canonical_handler(request);
        }
        if request.body.contains("missing") {
            return MockResponse::error(404, "not_found", "run missing not found");
        }
        let reports: serde_json::Value = serde_json::from_str(fixture("analysis-reports")).unwrap();
        MockResponse::ok(serde_json::json!({ "report": reports["reports"][0] }).to_string())
    });
    let form = |baseline: &str| {
        format!("workspace=demo&app=shop&baseline={baseline}&candidate=load-1.9.0")
    };
    let response = app
        .post_form("/analysis/report", &form("load-1.8.0%401"))
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    assert_eq!(response.header("location"), Some(report_uri("").as_str()));
    let sent = app.backend.requests();
    let body: serde_json::Value = serde_json::from_str(&sent.last().unwrap().body).unwrap();
    assert_eq!(body["baseline"]["revision"], 1);
    assert!(body["candidate"]["revision"].is_null());

    let response = app.post_form("/analysis/report", &form("missing")).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    response.expect_contains("run missing not found");

    app.backend.clear_requests();
    let response = app
        .post_form("/analysis/report", &form("load%40zero"))
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    response.expect_contains("Check the run names");
    assert!(app.backend.requests().iter().all(|r| r.method == "GET"));
}

#[tokio::test]
async fn report_shows_both_sides_changes_impact_and_identity() {
    let app = app_with(|_| {});
    let response = app.get(&report_uri("")).await;
    assert_eq!(response.status, StatusCode::OK);
    for needle in [
        "Regression detected",
        "shop 1.8.0 → 1.9.0",
        "Comparable",
        "45.00 ms",
        "85.00 ms",
        "+40.00 ms (+88.9%)",
        "+0.370 pp (+740.0%)",
        "Callee load increased",
        "CPU profile not collected",
        "Reachable, within threshold",
        "class=\"graph-svg\"",
        "1–25 of 45",
        DIGEST,
    ] {
        response.expect_contains(needle);
    }
    response
        .expect_not_contains("id=\"evidence\"")
        .expect_not_contains("have no verdict")
        .expect_not_contains("list is truncated");

    let second = app.get(&report_uri("&metrics=2")).await;
    second.expect_contains("26–45 of 45");
    // An out-of-range page shows the last one.
    let beyond = app.get(&report_uri("&metrics=99")).await;
    beyond.expect_contains("26–45 of 45");
}

#[tokio::test]
async fn evidence_lists_neighbours_samples_and_changes() {
    let app = app_with(|_| {});
    let response = app.get(&report_uri("&service=shop%2Fmysql")).await;
    response
        .expect_contains("Evidence for shop/mysql")
        .expect_contains("2700000 / 4500000")
        .expect_contains("service=shop%2Frecommend#evidence")
        .expect_contains("Evidence topology table");
    app.get(&report_uri("&service=shop%2Fnothing"))
        .await
        .expect_contains("no data about that service");
}

#[tokio::test]
async fn uncertainty_and_truncation_come_before_the_details() {
    let app = app_with(|report| {
        report["outcome"] = "not_comparable".into();
        report["not_evaluated"] = 7.into();
        report["impact"]["truncated"] = true.into();
        report["comparability"] = serde_json::json!({
            "status": "not_comparable",
            "reasons": [{ "status": "not_comparable", "code": "scenario_differs", "detail": "a vs <b>" }],
            "changed_variables": [],
        });
    });
    let response = app.get(&report_uri("")).await;
    response
        .expect_not_contains("Regression detected")
        .expect_not_contains("a vs <b>")
        .expect_contains("a vs &lt;b&gt;");
    let position = |needle: &str| {
        let found = response.body.find(needle);
        found.unwrap_or_else(|| panic!("missing {needle:?}"))
    };
    let details = position("id=\"findings-title\"");
    for notice in [
        "The runs are not comparable, so there is no verdict",
        "Not evaluated does not mean passed",
        "The impact list is truncated",
        "Scenario differs",
    ] {
        assert!(position(notice) < details, "{notice}");
    }
}

#[tokio::test]
async fn export_passes_the_sealed_document_through() {
    let app = TestApp::with_handler(|request| {
        if request.path != report_path() {
            return canonical_handler(request);
        }
        match request.query("format") {
            Some("markdown") => MockResponse::html(200, "# report"),
            _ => MockResponse::ok(fixture("analysis-report")),
        }
    });
    let uri =
        |format: &str| format!("/analysis/export?workspace=demo&app=shop&id={ID}&format={format}");
    let json = app.get(&uri("json")).await;
    assert_eq!(json.status, StatusCode::OK);
    assert_eq!(json.body, fixture("analysis-report"));
    assert_eq!(json.header("content-type"), Some("application/json"));
    assert_eq!(json.header("cache-control"), Some("no-store"));
    let name = format!("attachment; filename=\"report-{ID}.json\"");
    assert_eq!(json.header("content-disposition"), Some(name.as_str()));
    let markdown = app.get(&uri("markdown")).await;
    assert_eq!(markdown.body, "# report");
    assert_eq!(
        markdown.header("content-type"),
        Some("text/markdown; charset=utf-8")
    );

    let missing = app
        .get("/analysis/export?workspace=other&app=shop&id=x&format=json")
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.header("content-disposition"), None);
}

#[tokio::test]
async fn an_unreadable_report_is_an_error_not_an_empty_page() {
    let app = TestApp::with_handler(|request| {
        if request.path == report_path() {
            MockResponse::ok(r#"{"schema":"netchronicle.report/v2"}"#)
        } else {
            canonical_handler(request)
        }
    });
    let response = app.get(&report_uri("")).await;
    assert_eq!(response.status, StatusCode::BAD_GATEWAY);
    response.expect_not_contains("Check first");
}
