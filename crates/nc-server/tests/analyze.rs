//! End-to-end `netchronicle analyze` flow on the synthetic golden runs.

#[path = "../../nc-analysis/tests/support/mod.rs"]
mod support;

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use support::{baseline, candidate, Scenario};

fn analyze(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_netchronicle"))
        .env_clear()
        .current_dir(dir)
        .args(["--data-dir", "data", "analyze"])
        .args(args)
        .output()
        .expect("run netchronicle")
}

fn ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn import(dir: &Path, scenario: &Scenario) -> Output {
    let (manifest, k6, prometheus) = scenario.files();
    for (name, bytes) in [("m.json", manifest), ("k.json", k6), ("p.json", prometheus)] {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    analyze(
        dir,
        &[
            "import",
            "--manifest",
            "m.json",
            "--k6",
            "k.json",
            "--prometheus",
            "p.json",
        ],
    )
}

#[test]
fn import_compare_and_delete_two_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let first: Value = serde_json::from_str(&ok(import(dir, &baseline()))).unwrap();
    assert_eq!(first["already_sealed"], false);
    assert_eq!(first["coverage"]["topology"], 1.0);
    let again: Value = serde_json::from_str(&ok(import(dir, &baseline()))).unwrap();
    assert_eq!(again["already_sealed"], true);
    assert_eq!(again["digest"], first["digest"]);
    ok(import(dir, &candidate()));
    assert!(
        !dir.join("data/meta.db").exists(),
        "analysis must not open the database"
    );

    let scope = ["--workspace", "demo", "--app", "shop"];
    let runs = ["--baseline", "load-1.8.0", "--candidate", "load-1.9.0@1"];
    let compare = |extra: &[&str]| {
        let args = [&["compare"][..], &scope, &runs, extra].concat();
        ok(analyze(dir, &args))
    };
    let markdown = compare(&[]);
    assert!(markdown.contains("检测到性能回归"));
    assert_eq!(compare(&[]), markdown);
    let report: Value = serde_json::from_str(&compare(&["--format", "json"])).unwrap();
    assert_eq!(report["outcome"], "regression_detected");

    let listed = |dir| -> Value {
        serde_json::from_str(&ok(analyze(dir, &[&["list"][..], &scope].concat()))).unwrap()
    };
    assert_eq!(listed(dir)["reports"].as_array().unwrap().len(), 1);
    let unnamed = [&["delete"][..], &scope, &["--run", "load-1.8.0"]].concat();
    assert!(!analyze(dir, &unnamed).status.success());
    ok(analyze(
        dir,
        &[&["delete"][..], &scope, &["--run", "load-1.8.0@1"]].concat(),
    ));
    let after = listed(dir);
    assert!(after["reports"].as_array().unwrap().is_empty());
    assert_eq!(after["runs"], serde_json::json!(["load-1.9.0@1"]));
}

#[test]
fn the_printed_rules_are_a_valid_rules_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    ok(import(dir, &baseline()));
    ok(import(dir, &candidate()));
    std::fs::write(dir.join("rules.json"), ok(analyze(dir, &["rules"]))).unwrap();
    ok(analyze(
        dir,
        &[
            "compare",
            "--workspace",
            "demo",
            "--app",
            "shop",
            "--baseline",
            "load-1.8.0",
            "--candidate",
            "load-1.9.0",
            "--rules",
            "rules.json",
            "--output",
            "report.md",
        ],
    ));
    assert!(std::fs::read_to_string(dir.join("report.md"))
        .unwrap()
        .contains("default-1"));
}
