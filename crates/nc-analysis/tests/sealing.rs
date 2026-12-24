//! Sealing, re-reading, deletion and rejected input.

mod support;

use std::fs;

use nc_analysis::error::AnalysisError;
use nc_analysis::import::import;
use nc_analysis::model::Run;
use nc_analysis::normalize::normalize;
use nc_analysis::report::build;
use nc_analysis::rules::Rules;
use nc_analysis::store::{SealOutcome, Store};
use serde_json::json;
use support::{baseline, candidate, Scenario};

fn messages(error: AnalysisError) -> String {
    match error {
        AnalysisError::Invalid(problems) => problems.join("\n"),
        other => panic!("expected invalid input, got {other}"),
    }
}

fn import_error(scenario: &Scenario) -> String {
    let (manifest, k6, prometheus) = scenario.files();
    messages(import(&manifest, &k6, &[prometheus]).unwrap_err())
}

#[test]
fn sealing_is_idempotent_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let run = baseline().run();
    let (digest, outcome) = store.seal(&run).unwrap();
    assert_eq!(outcome, SealOutcome::Sealed);
    assert_eq!(
        store.seal(&run).unwrap(),
        (digest.clone(), SealOutcome::Unchanged)
    );

    let mut altered = run.clone();
    altered.metrics.pop();
    assert!(matches!(
        store.seal(&altered),
        Err(AnalysisError::Conflict(_))
    ));

    // A correction is a new revision; the first one stays as it was.
    altered.header.revision = 2;
    store.seal(&altered).unwrap();
    let reopened = Store::new(dir.path());
    assert_eq!(
        reopened.list_runs("demo", "shop").unwrap(),
        [("load-1.8.0".to_string(), 1), ("load-1.8.0".to_string(), 2)]
    );
    assert_eq!(
        reopened
            .latest_revision("demo", "shop", "load-1.8.0")
            .unwrap(),
        2
    );
    let first = reopened.load_run("demo", "shop", "load-1.8.0", 1).unwrap();
    assert_eq!((first.digest, first.run), (digest, run));
}

#[test]
fn concurrent_sealing_publishes_exactly_one_version() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let runs: Vec<Run> = (0..8)
        .map(|index| {
            let mut run = baseline().run();
            run.header.version = format!("build-{index}");
            run
        })
        .collect();
    let sealed: Vec<bool> = std::thread::scope(|scope| {
        let handles: Vec<_> = runs
            .iter()
            .map(|run| scope.spawn(|| store.seal(run).is_ok()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(sealed.iter().filter(|ok| **ok).count(), 1);
    let winner = sealed.iter().position(|ok| *ok).unwrap();
    let loaded = store.load_run("demo", "shop", "load-1.8.0", 1).unwrap();
    assert_eq!(loaded.run, runs[winner]);
}

#[test]
fn interrupted_and_tampered_artefacts_are_not_served() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let staged = dir.path().join(".staging").join("123-crashed");
    fs::create_dir_all(&staged).unwrap();
    fs::write(staged.join("run.json"), b"{\"half\":").unwrap();
    assert!(store.list_runs("demo", "shop").unwrap().is_empty());

    store.seal(&baseline().run()).unwrap();
    let file = dir.path().join("demo/shop/runs/load-1.8.0/r1/run.json");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replacen("1.8.0", "1.8.1", 1)).unwrap();
    assert!(matches!(
        store.load_run("demo", "shop", "load-1.8.0", 1),
        Err(AnalysisError::Corrupt { .. })
    ));
}

#[test]
fn deleting_a_run_removes_the_reports_that_quote_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let (a, b) = (baseline().seal(&store), candidate().seal(&store));
    let report = build(&a, &b, &Rules::default()).unwrap();
    let (digest, _) = store.save_report(&report).unwrap();
    assert_eq!(
        store.save_report(&report).unwrap(),
        (digest.clone(), SealOutcome::Unchanged)
    );
    let stored = store
        .load_report("demo", "shop", &report.report_id)
        .unwrap();
    assert_eq!((stored.digest, stored.report), (digest, report));

    assert_eq!(
        store.delete_run("demo", "shop", "load-1.8.0", 1).unwrap(),
        1
    );
    assert!(store.list_reports("demo", "shop").unwrap().is_empty());
    assert!(matches!(
        store.load_run("demo", "shop", "load-1.8.0", 1),
        Err(AnalysisError::NotFound(_))
    ));
    store.load_run("demo", "shop", "load-1.9.0", 1).unwrap();
}

#[test]
fn workspaces_are_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let mine = baseline().seal(&store);
    let mut foreign = candidate();
    foreign.manifest["header"]["workspace"] = json!("other");
    let foreign = foreign.seal(&store);
    assert!(messages(build(&mine, &foreign, &Rules::default()).unwrap_err()).contains("workspace"));
    assert!(store.load_run("demo", "shop", "load-1.9.0", 1).is_err());
    for id in ["../other", "a/b", ".staging", ""] {
        assert!(store.load_run(id, "shop", "load-1.9.0", 1).is_err());
        assert!(store.load_run("demo", "shop", id, 1).is_err());
        assert!(store.load_report("demo", "shop", id).is_err());
    }
}

#[test]
fn schema_and_reference_errors_are_rejected_together() {
    let mut input = baseline().input();
    input.schema = "netchronicle.run-input/v2".into();
    assert!(messages(normalize(input).unwrap_err()).contains("run-input/v1"));

    let mut input = baseline().input();
    input.edges[0].source = "nowhere".into();
    input.metrics[0].unit = nc_analysis::input::Unit::Rps;
    input.header.load.actual_ccu = Some(-1.0);
    let text = messages(normalize(input).unwrap_err());
    for expected in [
        "header.load.actual_ccu",
        "edges[0]: unknown source",
        "metrics[0]",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }

    let unknown_field = json!({ "schema": "netchronicle.run/v1", "extra": true });
    assert!(serde_json::from_value::<Run>(unknown_field).is_err());
}

#[test]
fn import_errors_name_the_file_and_the_fix() {
    let mut no_p99 = baseline();
    no_p99.k6["metrics"]["http_req_duration"] = json!({ "avg": 1.0 });
    assert!(import_error(&no_p99).contains("summaryTrendStats"));

    let mut entry = baseline();
    entry.manifest["entry_service"] = json!("shop/ghost");
    assert!(import_error(&entry).contains("shop/ghost"));

    let (manifest, k6, _) = baseline().files();
    let rated = json!({ "status": "success", "data": { "resultType": "matrix", "result": [
        { "metric": { "client": "web", "server": "api" }, "values": [[1, "2"]] }
    ]}});
    let error = import(&manifest, &k6, &[serde_json::to_vec(&rated).unwrap()]).unwrap_err();
    let text = messages(error);
    assert!(text.contains("prometheus[0].result[0]") && text.contains("rate()"));
}

#[test]
fn a_tagged_steady_phase_uses_the_window_for_its_rate() {
    let mut tagged = baseline();
    tagged.manifest["k6"]["steady_state"] = json!("phase:steady");
    tagged.k6 = json!({ "metrics": {
        "http_req_duration{phase:steady}": { "values": { "p(99)": 60.0 } },
        "http_req_failed{phase:steady}": { "values": { "rate": 0.0005 } },
        "http_reqs{phase:steady}": { "values": { "count": 600_000, "rate": 10.0 } },
    }});
    let run = tagged.run();
    assert_eq!(run.header.load.throughput_rps, Some(1_000.0));
}
