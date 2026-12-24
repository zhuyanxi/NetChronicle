//! Golden comparisons: known inputs, exact expected conclusions.

mod support;

use nc_analysis::compare::{Change, ComparabilityStatus, MetricDelta, Signal};
use nc_analysis::evidence::{
    impact, EvidenceLevel, FindingKind, ImpactStatus, NextCheck, SupportCode,
};
use nc_analysis::model::{MetricName, Subject};
use nc_analysis::normalize::normalize;
use nc_analysis::report::{build, render_markdown, Outcome, Report};
use nc_analysis::rules::{ImpactRules, Rules};
use nc_analysis::store::Store;
use serde_json::json;
use support::{baseline, call, candidate, Scenario, P99_12MS, P99_39MS};

fn compare(a: &Scenario, b: &Scenario) -> Report {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    build(&a.seal(&store), &b.seal(&store), &Rules::default()).unwrap()
}

fn edge(src: &str, dst: &str, rel: &str) -> Subject {
    Subject::Edge {
        src: src.into(),
        dst: dst.into(),
        rel: rel.into(),
    }
}

fn service(key: &str) -> Subject {
    Subject::Service {
        service: key.into(),
    }
}

fn row<'a>(report: &'a Report, subject: &Subject, metric: MetricName) -> &'a MetricDelta {
    report
        .metrics
        .iter()
        .find(|row| &row.subject == subject && row.metric == metric)
        .unwrap_or_else(|| panic!("no row for {subject} {metric:?}"))
}

fn values(row: &MetricDelta) -> (f64, f64) {
    let value = |side: &Option<nc_analysis::compare::MetricValue>| {
        side.as_ref().and_then(|side| side.value).unwrap()
    };
    (value(&row.baseline), value(&row.candidate))
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-6,
        "{actual} should be {expected}"
    );
}

fn codes(report: &Report) -> Vec<&str> {
    report
        .comparability
        .reasons
        .iter()
        .map(|reason| reason.code.as_str())
        .collect()
}

#[test]
fn same_load_regression_is_detected_with_exact_values() {
    let report = compare(&baseline(), &candidate());
    assert_eq!(report.comparability.status, ComparabilityStatus::Comparable);
    assert_eq!(codes(&report), Vec::<&str>::new());
    assert_eq!(report.comparability.changed_variables, ["app_version"]);
    assert_eq!(report.outcome, Outcome::RegressionDetected);

    let api = row(&report, &service("shop/api"), MetricName::LatencyP99);
    let (before, after) = values(api);
    close(before, 45.0);
    close(after, 85.0);
    close(api.absolute.unwrap(), 40.0);
    close(api.relative.unwrap(), 40.0 / 45.0);
    assert_eq!(api.signal, Signal::Regressed);

    let db = row(&report, &service("shop/mysql"), MetricName::LatencyP99);
    let (before, after) = values(db);
    close(before, 12.0);
    close(after, 39.0);
    close(db.relative.unwrap(), 2.25);

    let errors = row(&report, &service("shop/api"), MetricName::ErrorRate);
    let (before, after) = values(errors);
    close(before, 0.0005);
    close(after, 0.0042);
    assert_eq!(errors.signal, Signal::Regressed);

    // 2.7M requests became 4.5M over 600 seconds.
    let load = row(&report, &service("shop/mysql"), MetricName::RequestRate);
    let (before, after) = values(load);
    close(before, 4_500.0);
    close(after, 7_500.0);
    assert_eq!(load.signal, Signal::Increased);

    let cache = row(
        &report,
        &edge("shop/api", "shop/cache", "calls"),
        MetricName::LatencyP99,
    );
    assert_eq!(cache.signal, Signal::WithinThreshold);
}

#[test]
fn net_change_is_not_reported_as_the_number_of_additions() {
    let report = compare(&baseline(), &candidate());
    assert_eq!(report.not_evaluated, 0);
    let counts = report.topology.edge_counts;
    // Six service-graph calls plus the load generator.
    assert_eq!((counts.baseline_total, counts.candidate_total), (7, 8));
    assert_eq!(
        (counts.net, counts.added, counts.removed, counts.unknown),
        (1, 2, 1, 0)
    );
    let of = |change| -> Vec<&Subject> {
        let edges = report.topology.edges.iter();
        edges
            .filter(|delta| delta.change == change)
            .map(|delta| &delta.subject)
            .collect()
    };
    assert_eq!(
        of(Change::Added),
        [
            &edge("shop/api", "shop/recommend", "calls"),
            &edge("shop/recommend", "shop/mysql", "queries")
        ]
    );
    assert_eq!(
        of(Change::Removed),
        [&edge("shop/orders", "shop/legacy-tax", "calls")]
    );
}

#[test]
fn findings_link_the_change_to_the_slow_call_without_claiming_a_cause() {
    let report = compare(&baseline(), &candidate());
    let first = &report.findings[0];
    assert_eq!(first.kind, FindingKind::DegradedDependency);
    assert_eq!(first.subject, edge("shop/api", "shop/mysql", "queries"));
    assert_eq!(first.level, EvidenceLevel::CorrelatedLead);
    let supports: Vec<SupportCode> = first.supports.iter().map(|s| s.code).collect();
    assert_eq!(
        supports,
        [
            SupportCode::OtherCallersDegraded,
            SupportCode::CalleeLoadIncreased,
            SupportCode::CallerDegraded,
            SupportCode::NewCallerOnCallee,
            SupportCode::NewCallFromCaller,
        ]
    );
    assert!(first.next_checks.contains(&NextCheck::InspectDatabaseCalls));
    assert!(first.gaps.contains(&"cpu_profile_not_collected".into()));

    let new = report
        .findings
        .iter()
        .find(|f| f.subject == edge("shop/recommend", "shop/mysql", "queries"))
        .unwrap();
    assert_eq!(new.kind, FindingKind::NewDependency);
    assert!(new.gaps.contains(&"no_baseline_for_new_dependency".into()));
    let latency = row(&report, &new.subject, MetricName::LatencyP99);
    assert_eq!((latency.absolute, latency.relative), (None, None));
    assert_eq!(latency.signal, Signal::NotEvaluated);
    assert_eq!(latency.issues, ["baseline_missing"]);
}

#[test]
fn one_measurement_is_not_counted_as_its_own_support() {
    let report = compare(&baseline(), &candidate());
    let supports = |subject: Subject| -> Vec<SupportCode> {
        let mut findings = report.findings.iter();
        let finding = findings.find(|f| f.subject == subject).unwrap();
        finding.supports.iter().map(|s| s.code).collect()
    };
    // The API has one caller, so its own P99 only repeats this call.
    assert_eq!(
        supports(edge("shop/web", "shop/api", "calls")),
        [SupportCode::CallerDegraded]
    );
    assert!(supports(edge("k6/load-generator", "shop/web", "calls")).is_empty());
}

#[test]
fn impact_separates_reachable_from_degraded_services() {
    let report = compare(&baseline(), &candidate());
    assert_eq!(report.impact.roots, ["shop/mysql"]);
    assert!(!report.impact.truncated);
    let upstream: Vec<(&str, u32, ImpactStatus)> = report
        .impact
        .upstream
        .iter()
        .map(|s| (s.service.as_str(), s.depth, s.status))
        .collect();
    assert_eq!(
        upstream,
        [
            ("shop/api", 1, ImpactStatus::AlsoDegraded),
            ("shop/orders", 1, ImpactStatus::NoDegradationObserved),
            ("shop/recommend", 1, ImpactStatus::NotEvaluated),
            ("shop/web", 2, ImpactStatus::AlsoDegraded),
            ("shop/admin", 2, ImpactStatus::NotEvaluated),
            ("k6/load-generator", 3, ImpactStatus::NotEvaluated),
        ]
    );
}

#[test]
fn identical_measurements_do_not_regress() {
    let mut repeat = baseline();
    repeat.manifest["header"]["run_id"] = json!("load-1.8.0-repeat");
    let report = compare(&baseline(), &repeat);
    assert_eq!(report.outcome, Outcome::NoRegressionDetected);
    assert!(report.topology.services.is_empty() && report.topology.edges.is_empty());
    assert!(report.findings.is_empty() && report.impact.roots.is_empty());
    assert!(report
        .metrics
        .iter()
        .all(|row| row.signal == Signal::WithinThreshold));
}

#[test]
fn different_scenarios_are_described_but_never_judged() {
    let mut other = candidate();
    other.manifest["header"]["scenario"]["id"] = json!("flash-sale");
    let report = compare(&baseline(), &other);
    assert_eq!(report.outcome, Outcome::NotComparable);
    assert_eq!(codes(&report), ["scenario_differs"]);
    assert_eq!(report.topology.edge_counts.added, 2);
    let api = row(&report, &service("shop/api"), MetricName::LatencyP99);
    close(api.absolute.unwrap(), 40.0);
    assert!(report
        .metrics
        .iter()
        .all(|row| row.signal == Signal::NotEvaluated));
    assert!(report.impact.roots.is_empty());
}

#[test]
fn equal_ccu_is_not_enough_to_be_comparable() {
    let mut other = candidate();
    other.manifest["header"]["load"]["request_mix"] = json!({ "browse": 0.5, "checkout": 0.5 });
    other.manifest["header"]["environment"]["mysql"] = json!("8.4.0");
    let report = compare(&baseline(), &other);
    assert_eq!(report.outcome, Outcome::NotComparable);
    assert_eq!(
        codes(&report),
        [
            "environment_differs",
            "request_mix_differs",
            "request_mix_differs"
        ]
    );
}

#[test]
fn sampling_drift_and_low_coverage_block_a_verdict() {
    let mut sampled = candidate();
    sampled.manifest["prometheus"]["sampling_ratio"] = json!(0.1);
    let report = compare(&baseline(), &sampled);
    assert_eq!(report.outcome, Outcome::NotComparable);
    assert_eq!(codes(&report), ["sampling_differs"]);

    let mut partial = candidate();
    partial.manifest["header"]["coverage"] = json!({ "topology": 0.6, "metrics": 1.0 });
    let report = compare(&baseline(), &partial);
    assert_eq!(report.outcome, Outcome::InsufficientEvidence);
    assert_eq!(codes(&report), ["topology_coverage_low"]);
    let counts = report.topology.edge_counts;
    // The removed call may simply not have been seen.
    assert_eq!((counts.added, counts.removed, counts.unknown), (2, 0, 1));
}

#[test]
fn low_traffic_calls_get_no_verdict() {
    let mut a = baseline();
    let mut b = candidate();
    a.calls.push(call("web", "audit", "", 200.0, 0.0, P99_12MS));
    b.calls.push(call("web", "audit", "", 200.0, 0.0, P99_39MS));
    let report = compare(&a, &b);
    let audit = row(
        &report,
        &edge("shop/web", "shop/audit", "calls"),
        MetricName::LatencyP99,
    );
    assert_eq!(audit.signal, Signal::NotEvaluated);
    assert_eq!(
        audit.issues,
        ["baseline_low_samples", "candidate_low_samples"]
    );
}

#[test]
fn absent_failure_counter_is_unknown_unless_the_export_confirms_it() {
    let mut unconfirmed = baseline();
    unconfirmed.manifest["prometheus"]["missing_failures_mean_zero"] = json!(false);
    let run = unconfirmed.run();
    let cache = service("shop/cache");
    let errors = |run: &nc_analysis::model::Run| {
        let mut metrics = run.metrics.iter();
        metrics
            .find(|m| m.subject == cache && m.metric == MetricName::ErrorRate)
            .cloned()
            .unwrap()
    };
    assert_eq!(errors(&run).value, None);
    assert_eq!(
        errors(&run).unknown_reason.as_deref(),
        Some("no_error_series")
    );
    assert_eq!(errors(&baseline().run()).value, Some(0.0));
}

#[test]
fn unmapped_clusters_are_never_matched_by_name() {
    let mut input = baseline().input();
    for service in &mut input.services {
        service.workload.cluster = Some("perf-a".into());
    }
    let rename = |w: &mut nc_analysis::input::WorkloadRef| w.cluster = Some("perf-a".into());
    for edge in &mut input.edges {
        rename(&mut edge.src);
        rename(&mut edge.dst);
    }
    for metric in &mut input.metrics {
        match &mut metric.subject {
            nc_analysis::input::SubjectRef::Service { service } => rename(service),
            nc_analysis::input::SubjectRef::Edge { src, dst, .. } => {
                rename(src);
                rename(dst);
            }
        }
    }
    let mut mapped = input.clone();
    mapped
        .identity
        .cluster_aliases
        .insert("perf-a".into(), String::new());
    assert_eq!(normalize(mapped).unwrap(), baseline().run());

    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    input.header.run_id = "unmapped".into();
    store.seal(&normalize(input).unwrap()).unwrap();
    let unmapped = store.load_run("demo", "shop", "unmapped", 1).unwrap();
    let report = build(&unmapped, &candidate().seal(&store), &Rules::default()).unwrap();
    assert_eq!(report.outcome, Outcome::InsufficientEvidence);
    assert_eq!(codes(&report), ["cluster_unmapped"]);
    let counts = report.topology.edge_counts;
    assert_eq!((counts.added, counts.removed, counts.unknown), (0, 0, 15));
}

#[test]
fn normalisation_ignores_order_duplicates_and_pod_churn() {
    let expected = candidate().run();
    let mut shuffled = candidate().input();
    let mut again = shuffled.clone();
    for service in &mut again.services {
        service.workload.pod = Some("api-7d9f-x2x".into());
    }
    shuffled.services.extend(again.services);
    shuffled.edges.extend(again.edges);
    shuffled.metrics.extend(again.metrics);
    shuffled.services.reverse();
    shuffled.edges.reverse();
    shuffled.metrics.reverse();
    assert_eq!(normalize(shuffled).unwrap(), expected);
}

#[test]
fn impact_handles_cycles_and_reports_truncation() {
    let mut a = baseline();
    let mut b = candidate();
    for (scenario, shape) in [(&mut a, P99_12MS), (&mut b, P99_39MS)] {
        scenario
            .calls
            .push(call("mysql", "orders", "", 90_000.0, 0.0, shape));
    }
    let report = compare(&a, &b);
    assert!(!report.impact.roots.is_empty());
    let names: Vec<&String> = report.impact.upstream.iter().map(|s| &s.service).collect();
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(names.len(), unique.len());

    let run = candidate().run();
    let metrics = compare(&baseline(), &candidate()).metrics;
    for (max_depth, max_services, expected) in [(1, 200, 3), (3, 2, 2)] {
        let limits = ImpactRules {
            max_depth,
            max_services,
        };
        let bounded = impact(&run, &metrics, &limits);
        assert_eq!(bounded.upstream.len(), expected);
        assert!(bounded.truncated);
    }
}

#[test]
fn reports_are_reproducible_and_rules_change_their_identity() {
    let (first, second) = (
        compare(&baseline(), &candidate()),
        compare(&baseline(), &candidate()),
    );
    let bytes = |report: &Report| serde_json::to_vec(report).unwrap();
    assert_eq!(bytes(&first), bytes(&second));
    let parsed: Report = serde_json::from_slice(&bytes(&first)).unwrap();
    assert_eq!(bytes(&parsed), bytes(&first));

    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let mut rules = Rules {
        version: "pilot-1".into(),
        ..Rules::default()
    };
    rules.signals.latency_p99.absolute = 1_000.0;
    rules.signals.error_rate.absolute = 1.0;
    let relaxed = build(&baseline().seal(&store), &candidate().seal(&store), &rules).unwrap();
    assert_ne!(relaxed.report_id, first.report_id);
    assert_eq!(relaxed.outcome, Outcome::NoRegressionDetected);
}

#[test]
fn markdown_leads_with_the_verdict_and_escapes_customer_text() {
    let mut hostile = candidate();
    hostile.manifest["header"]["version"] = json!("1.9.0 | <script>x</script>");
    let report = compare(&baseline(), &hostile);
    let text = render_markdown(&report, "sha256:test");
    assert!(!text.contains("<script>"));
    assert!(text.contains("1.9.0 \\| &lt;script&gt;"));
    let verdict = text.find("检测到性能回归").unwrap();
    assert!(verdict < text.find("## 对比条件").unwrap());
    for expected in [
        "| 依赖 | 7 | 8 | +1 | 2 | 1 | 0 | 0 |",
        "45.00 ms | 85.00 ms | +40.00 ms（+88.9%）",
        "12.00 ms | 39.00 ms | +27.00 ms（+225.0%）",
        "0.050% | 0.420% | +0.370 个百分点",
        "不构成根因证明",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in\n{text}");
    }
}
