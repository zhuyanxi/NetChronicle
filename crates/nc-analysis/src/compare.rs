//! Comparability, topology difference and metric signals between two runs.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::model::{
    Edge, EdgeEvidence, Metric, MetricName, Run, RunHeader, Service, ServiceKind, Subject,
};
use crate::rules::Rules;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComparabilityStatus {
    Comparable,
    InsufficientEvidence,
    NotComparable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Reason {
    pub status: ComparabilityStatus,
    pub code: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Comparability {
    pub status: ComparabilityStatus,
    pub reasons: Vec<Reason>,
    /// Registered experiment variables whose value differs.
    pub changed_variables: Vec<String>,
}

struct Checks(Vec<Reason>);

impl Checks {
    fn add(&mut self, status: ComparabilityStatus, code: &str, detail: String) {
        self.0.push(Reason {
            status,
            code: code.into(),
            detail,
        });
    }

    fn differs(&mut self, code: &str, detail: String) {
        self.add(ComparabilityStatus::NotComparable, code, detail);
    }

    fn lacks(&mut self, code: &str, detail: String) {
        self.add(ComparabilityStatus::InsufficientEvidence, code, detail);
    }

    fn close(&mut self, name: &str, a: Option<f64>, b: Option<f64>, limit: f64) {
        let (Some(a), Some(b)) = (a, b) else {
            return self.lacks(
                &format!("{name}_unknown"),
                "missing in at least one run".into(),
            );
        };
        let delta = relative_gap(a, b);
        if delta > limit {
            self.differs(
                &format!("{name}_differs"),
                format!("{a} vs {b}, {:.1}% > {:.1}%", delta * 100.0, limit * 100.0),
            );
        }
    }
}

fn relative_gap(a: f64, b: f64) -> f64 {
    let scale = a.abs().max(b.abs());
    if scale == 0.0 {
        0.0
    } else {
        (a - b).abs() / scale
    }
}

pub fn comparability(baseline: &Run, candidate: &Run, rules: &Rules) -> Comparability {
    let (a, b) = (&baseline.header, &candidate.header);
    let limits = &rules.comparability;
    let mut checks = Checks(Vec::new());

    if a.scenario.id != b.scenario.id {
        checks.differs(
            "scenario_differs",
            format!("{} vs {}", a.scenario.id, b.scenario.id),
        );
    }
    match (&a.scenario.config_digest, &b.scenario.config_digest) {
        (Some(x), Some(y)) if x == y => {}
        (Some(_), Some(_)) => {
            checks.differs("scenario_config_differs", "config digests differ".into())
        }
        _ => checks.lacks(
            "scenario_config_unknown",
            "config digest missing in at least one run".into(),
        ),
    }

    let changed_variables = environment(a, b, &mut checks);

    match (a.load.target_ccu, b.load.target_ccu) {
        (Some(x), Some(y)) if x == y => {}
        (Some(x), Some(y)) => checks.differs("target_ccu_differs", format!("{x} vs {y}")),
        _ => checks.lacks("target_ccu_unknown", "missing in at least one run".into()),
    }
    checks.close(
        "actual_ccu",
        a.load.actual_ccu,
        b.load.actual_ccu,
        limits.max_load_delta,
    );
    checks.close(
        "throughput",
        a.load.throughput_rps,
        b.load.throughput_rps,
        limits.max_load_delta,
    );
    request_mix(a, b, limits.max_mix_delta, &mut checks);

    let seconds = |header: &RunHeader| header.window.length_us() as f64 / 1e6;
    checks.close(
        "duration",
        Some(seconds(a)),
        Some(seconds(b)),
        limits.max_duration_delta,
    );
    if seconds(a).min(seconds(b)) < limits.min_window_secs {
        checks.lacks(
            "window_too_short",
            format!("{} s is required", limits.min_window_secs),
        );
    }

    for (name, x, y, limit) in [
        (
            "topology_coverage",
            a.coverage.topology,
            b.coverage.topology,
            limits.min_topology_coverage,
        ),
        (
            "metric_coverage",
            a.coverage.metrics,
            b.coverage.metrics,
            limits.min_metric_coverage,
        ),
    ] {
        match (x, y) {
            (Some(x), Some(y)) if x.min(y) >= limit => {}
            (Some(x), Some(y)) => {
                checks.lacks(&format!("{name}_low"), format!("{x} and {y}, need {limit}"))
            }
            _ => checks.lacks(
                &format!("{name}_unknown"),
                "missing in at least one run".into(),
            ),
        }
    }
    sampling(a, b, &mut checks);
    if has_unmapped_cluster(baseline) || has_unmapped_cluster(candidate) {
        checks.lacks(
            "cluster_unmapped",
            "a cluster has no explicit alias, services cannot be matched".into(),
        );
    }

    Comparability {
        status: checks
            .0
            .iter()
            .map(|reason| reason.status)
            .max()
            .unwrap_or(ComparabilityStatus::Comparable),
        reasons: checks.0,
        changed_variables,
    }
}

fn environment(a: &RunHeader, b: &RunHeader, checks: &mut Checks) -> Vec<String> {
    let variables: BTreeSet<&String> = a
        .experiment_variables
        .union(&b.experiment_variables)
        .collect();
    let keys: BTreeSet<&String> = a.environment.keys().chain(b.environment.keys()).collect();
    if keys.iter().all(|key| variables.contains(key)) {
        checks.lacks(
            "environment_unknown",
            "no controlled environment key is recorded".into(),
        );
    }
    let mut changed = Vec::new();
    for key in keys {
        let (x, y) = (a.environment.get(key), b.environment.get(key));
        if x == y {
            continue;
        }
        match (x, y) {
            _ if variables.contains(key) => changed.push(key.clone()),
            (Some(x), Some(y)) => {
                checks.differs("environment_differs", format!("{key}: {x} vs {y}"))
            }
            _ => checks.lacks(
                "environment_unknown",
                format!("{key} is recorded in one run only"),
            ),
        }
    }
    changed
}

fn request_mix(a: &RunHeader, b: &RunHeader, limit: f64, checks: &mut Checks) {
    let (x, y) = (&a.load.request_mix, &b.load.request_mix);
    if x.is_empty() || y.is_empty() {
        return checks.lacks("request_mix_unknown", "missing in at least one run".into());
    }
    let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
    for key in keys {
        let share = |mix: &BTreeMap<String, f64>| mix.get(key).copied().unwrap_or(0.0);
        // The tolerance absorbs binary rounding of decimal shares.
        if (share(x) - share(y)).abs() > limit + 1e-9 {
            checks.differs(
                "request_mix_differs",
                format!("{key}: {} vs {}", share(x), share(y)),
            );
        }
    }
}

fn sampling(a: &RunHeader, b: &RunHeader, checks: &mut Checks) {
    let kinds = |header: &RunHeader| {
        let mut out: BTreeMap<String, Vec<Option<f64>>> = BTreeMap::new();
        for source in &header.sources {
            out.entry(source.kind.clone())
                .or_default()
                .push(source.sampling_ratio);
        }
        for ratios in out.values_mut() {
            ratios.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        }
        out
    };
    let (x, y) = (kinds(a), kinds(b));
    if !x.keys().eq(y.keys()) {
        checks.differs(
            "sources_differ",
            "the runs were collected by different source kinds".into(),
        );
    }
    for (kind, ratios) in &x {
        let Some(other) = y.get(kind) else { continue };
        if ratios.iter().chain(other).any(Option::is_none) {
            checks.lacks("sampling_unknown", format!("{kind}: ratio not recorded"));
        } else if ratios != other {
            checks.differs("sampling_differs", format!("{kind}: ratios differ"));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Removed,
    Changed,
    /// Seen in one run only, but absence from the other is not established.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Baseline,
    Candidate,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FieldChange {
    pub field: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Delta {
    pub subject: Subject,
    pub change: Change,
    pub present_in: Side,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_reason: Option<String>,
}

/// Counts of the complete comparison. `net` is the plain difference of totals,
/// so it equals `added - removed` only when `unknown` is zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DiffCounts {
    pub baseline_total: usize,
    pub candidate_total: usize,
    pub net: i64,
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub unknown: usize,
    pub unchanged: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TopologyDiff {
    pub service_counts: DiffCounts,
    pub edge_counts: DiffCounts,
    pub services: Vec<Delta>,
    pub edges: Vec<Delta>,
}

pub fn topology(baseline: &Run, candidate: &Run, rules: &Rules) -> TopologyDiff {
    let nodes = |run: &Run| -> BTreeMap<Subject, Item> {
        run.services
            .iter()
            .map(|service| (service_subject(&service.key), Item::service(service)))
            .collect()
    };
    let edges = |run: &Run| -> BTreeMap<Subject, Item> {
        run.edges
            .iter()
            .map(|edge| (edge.subject(), Item::edge(edge)))
            .collect()
    };
    let absent = |subject: &Subject, present: &Run, other: &Run, item: &Item| {
        absence_doubt(subject, item, present, other, rules)
    };
    let (service_counts, services) = diff(
        &nodes(baseline),
        &nodes(candidate),
        baseline,
        candidate,
        absent,
    );
    let (edge_counts, edges) = diff(
        &edges(baseline),
        &edges(candidate),
        baseline,
        candidate,
        absent,
    );
    TopologyDiff {
        service_counts,
        edge_counts,
        services,
        edges,
    }
}

pub(crate) fn service_subject(key: &str) -> Subject {
    Subject::Service {
        service: key.into(),
    }
}

struct Item {
    fields: BTreeMap<String, String>,
    /// Sources to check when only sampled traffic proves the item.
    observed_by: BTreeSet<String>,
}

impl Item {
    fn service(service: &Service) -> Self {
        let mut fields = service.attributes.clone();
        fields.insert("kind".into(), format!("{:?}", service.kind).to_lowercase());
        Item {
            fields,
            observed_by: BTreeSet::new(),
        }
    }

    fn edge(edge: &Edge) -> Self {
        let mut fields = edge.attributes.clone();
        let evidence: Vec<String> = edge
            .evidence
            .iter()
            .map(|evidence| format!("{evidence:?}").to_lowercase())
            .collect();
        fields.insert("evidence".into(), evidence.join("+"));
        let declared = edge.evidence.contains(&EdgeEvidence::Declared);
        Item {
            fields,
            observed_by: if declared {
                BTreeSet::new()
            } else {
                edge.sources.clone()
            },
        }
    }
}

fn has_unmapped_cluster(run: &Run) -> bool {
    run.diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "cluster_unmapped")
}

/// Explains why an item missing from `other` may still have existed there.
fn absence_doubt(
    subject: &Subject,
    item: &Item,
    present: &Run,
    other: &Run,
    rules: &Rules,
) -> Option<&'static str> {
    if has_unmapped_cluster(present) || has_unmapped_cluster(other) {
        return Some("cluster_unmapped");
    }
    match other.header.coverage.topology {
        None => return Some("coverage_unknown"),
        Some(coverage) if coverage < rules.comparability.min_topology_coverage => {
            return Some("coverage_low")
        }
        Some(_) => {}
    }
    if item.observed_by.is_empty() {
        return None;
    }
    let kinds: BTreeSet<&str> = item
        .observed_by
        .iter()
        .filter_map(|id| present.header.source_kind(id))
        .collect();
    let matching: Vec<_> = other
        .header
        .sources
        .iter()
        .filter(|source| kinds.contains(source.kind.as_str()))
        .collect();
    if matching.is_empty() {
        return Some("source_missing");
    }
    let unsampled = matching
        .iter()
        .any(|source| source.sampling_ratio.is_some_and(|ratio| ratio >= 1.0));
    let samples = present
        .metrics
        .iter()
        .filter(|metric| &metric.subject == subject)
        .filter_map(|metric| metric.samples)
        .max()
        .unwrap_or(0);
    // Sampling can hide a rare call, but hardly one seen many times.
    (!unsampled && samples < rules.signals.min_samples).then_some("sampled_low_traffic")
}

fn diff<'a>(
    before: &BTreeMap<Subject, Item>,
    after: &BTreeMap<Subject, Item>,
    baseline: &'a Run,
    candidate: &'a Run,
    doubt: impl Fn(&Subject, &'a Run, &'a Run, &Item) -> Option<&'static str>,
) -> (DiffCounts, Vec<Delta>) {
    let mut counts = DiffCounts {
        baseline_total: before.len(),
        candidate_total: after.len(),
        net: after.len() as i64 - before.len() as i64,
        ..DiffCounts::default()
    };
    let mut deltas = Vec::new();
    let subjects: BTreeSet<&Subject> = before.keys().chain(after.keys()).collect();
    for subject in subjects {
        let (change, present_in, fields, reason) = match (before.get(subject), after.get(subject)) {
            (Some(x), Some(y)) => {
                let fields = field_changes(&x.fields, &y.fields);
                if fields.is_empty() {
                    counts.unchanged += 1;
                    continue;
                }
                (Change::Changed, Side::Both, fields, None)
            }
            (Some(item), None) => {
                let reason = doubt(subject, baseline, candidate, item);
                let change = reason.map_or(Change::Removed, |_| Change::Unknown);
                (change, Side::Baseline, Vec::new(), reason)
            }
            (None, Some(item)) => {
                let reason = doubt(subject, candidate, baseline, item);
                let change = reason.map_or(Change::Added, |_| Change::Unknown);
                (change, Side::Candidate, Vec::new(), reason)
            }
            (None, None) => continue,
        };
        match change {
            Change::Added => counts.added += 1,
            Change::Removed => counts.removed += 1,
            Change::Changed => counts.changed += 1,
            Change::Unknown => counts.unknown += 1,
        }
        deltas.push(Delta {
            subject: subject.clone(),
            change,
            present_in,
            fields,
            unknown_reason: reason.map(str::to_string),
        });
    }
    (counts, deltas)
}

fn field_changes(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Vec<FieldChange> {
    let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    keys.into_iter()
        .filter(|key| before.get(*key) != after.get(*key))
        .map(|key| FieldChange {
            field: key.clone(),
            before: before.get(key).cloned(),
            after: after.get(key).cloned(),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Regressed,
    Improved,
    /// Request rate moved; more or less traffic is neither good nor bad.
    Increased,
    Decreased,
    WithinThreshold,
    /// No verdict; see `issues`.
    NotEvaluated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MetricValue {
    pub value: Option<f64>,
    pub samples: Option<u64>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MetricDelta {
    pub subject: Subject,
    pub metric: MetricName,
    pub baseline: Option<MetricValue>,
    pub candidate: Option<MetricValue>,
    pub absolute: Option<f64>,
    /// Absent when the baseline is zero or unknown.
    pub relative: Option<f64>,
    pub signal: Signal,
    /// Why no verdict was given.
    pub issues: Vec<String>,
}

pub fn metrics(
    baseline: &Run,
    candidate: &Run,
    rules: &Rules,
    status: ComparabilityStatus,
) -> Vec<MetricDelta> {
    let index = |run: &'_ Run| -> BTreeMap<(Subject, MetricName), Metric> {
        run.metrics
            .iter()
            .map(|metric| ((metric.subject.clone(), metric.metric), metric.clone()))
            .collect()
    };
    let (before, after) = (index(baseline), index(candidate));
    let keys: BTreeSet<&(Subject, MetricName)> = before.keys().chain(after.keys()).collect();
    keys.into_iter()
        .map(|key| {
            let (x, y) = (before.get(key), after.get(key));
            let values = x.and_then(|m| m.value).zip(y.and_then(|m| m.value));
            let absolute = values.map(|(x, y)| y - x);
            let relative = values.and_then(|(x, y)| (x != 0.0).then(|| (y - x) / x));
            let mut issues = Vec::new();
            match status {
                ComparabilityStatus::Comparable => {}
                ComparabilityStatus::NotComparable => issues.push("runs_not_comparable".into()),
                ComparabilityStatus::InsufficientEvidence => {
                    issues.push("comparability_not_established".into())
                }
            }
            issues.extend(quality_issues(x, y, baseline, candidate, rules));
            let signal = match absolute {
                Some(absolute) if issues.is_empty() => judge(key.1, absolute, relative, rules),
                _ => Signal::NotEvaluated,
            };
            let value = |metric: Option<&Metric>| {
                metric.map(|metric| MetricValue {
                    value: metric.value,
                    samples: metric.samples,
                    source: metric.source.clone(),
                    unknown_reason: metric.unknown_reason.clone(),
                })
            };
            MetricDelta {
                subject: key.0.clone(),
                metric: key.1,
                baseline: value(x),
                candidate: value(y),
                absolute,
                relative,
                signal,
                issues,
            }
        })
        .collect()
}

fn quality_issues(
    x: Option<&Metric>,
    y: Option<&Metric>,
    baseline: &Run,
    candidate: &Run,
    rules: &Rules,
) -> Vec<String> {
    let mut issues: Vec<String> = Vec::new();
    for (name, metric) in [("baseline", x), ("candidate", y)] {
        match metric {
            None => issues.push(format!("{name}_missing")),
            Some(metric) if metric.value.is_none() => issues.push(format!("{name}_unknown")),
            Some(metric) => match metric.samples {
                None => issues.push(format!("{name}_samples_unknown")),
                Some(samples) if samples < rules.signals.min_samples => {
                    issues.push(format!("{name}_low_samples"))
                }
                Some(_) => {}
            },
        }
    }
    if let (Some(x), Some(y)) = (x, y) {
        if baseline.header.source_kind(&x.source) != candidate.header.source_kind(&y.source) {
            issues.push("source_differs".into());
        }
        if x.value.is_some() && y.value.is_some() {
            if x.method != y.method {
                issues.push("method_differs".into());
            }
            if x.bucket_bounds != y.bucket_bounds {
                issues.push("bucket_bounds_differ".into());
            }
        }
    }
    issues
}

fn judge(metric: MetricName, absolute: f64, relative: Option<f64>, rules: &Rules) -> Signal {
    let limit = rules.threshold(metric);
    let exceeded = absolute != 0.0
        && absolute.abs() >= limit.absolute
        && relative.is_none_or(|relative| relative.abs() >= limit.relative);
    match (exceeded, metric, absolute > 0.0) {
        (false, _, _) => Signal::WithinThreshold,
        (true, MetricName::RequestRate, true) => Signal::Increased,
        (true, MetricName::RequestRate, false) => Signal::Decreased,
        (true, _, true) => Signal::Regressed,
        (true, _, false) => Signal::Improved,
    }
}

/// Kind of a service in either run, for ranking and rendering.
pub(crate) fn kind_of(run: &Run, key: &str) -> Option<ServiceKind> {
    run.services
        .iter()
        .find(|service| service.key == key)
        .map(|service| service.kind)
}
