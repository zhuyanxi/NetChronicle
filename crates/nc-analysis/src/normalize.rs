//! Turns a raw [`RunInput`] into a canonical [`Run`].
//!
//! Contract violations are collected and rejected together. Data that is merely
//! missing or unusable becomes an unknown value plus a diagnostic.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{AnalysisError, AnalysisResult};
use crate::input::{
    Bucket, Identity, InputMetric, Measurement, MetricObservation, Point, RunInput, SubjectRef,
    Unit, WorkloadRef, INPUT_SCHEMA,
};
use crate::model::{
    Diagnostic, Edge, Metric, MetricMethod, MetricName, Run, Service, Subject, Window, RUN_SCHEMA,
};

/// Attribute keys that may be sealed; everything else is dropped.
pub const ATTRIBUTE_ALLOWLIST: [&str; 7] = [
    "db.system",
    "image_digest",
    "protocol",
    "replicas",
    "team",
    "tier",
    "version",
];

/// Prefix of a scope whose cluster has no explicit mapping.
pub const UNMAPPED_PREFIX: &str = "unmapped:";

/// Largest share of the window that may pass without a sample.
const MAX_GAP_SHARE: f64 = 0.2;

pub fn normalize(input: RunInput) -> AnalysisResult<Run> {
    if input.schema != INPUT_SCHEMA {
        return Err(AnalysisError::invalid(format!(
            "schema: expected {INPUT_SCHEMA:?}, got {:?}",
            input.schema
        )));
    }
    let mut problems = input.header.problems();
    if input.header.window.from_us >= input.header.window.to_us {
        return Err(AnalysisError::Invalid(problems));
    }
    let mut notes = BTreeSet::new();
    let services = services(&input, &mut problems, &mut notes);
    let edges = edges(&input, &services, &mut problems, &mut notes);
    let metrics = metrics(&input, &services, &edges, &mut problems, &mut notes);
    if !problems.is_empty() {
        return Err(AnalysisError::Invalid(problems));
    }

    let mut header = input.header;
    header.sources.sort_by(|a, b| a.id.cmp(&b.id));
    let run = Run {
        schema: RUN_SCHEMA.into(),
        header,
        services: services.into_values().collect(),
        edges: edges.into_values().collect(),
        metrics,
        diagnostics: notes.into_iter().collect(),
    };
    match run.problems() {
        problems if problems.is_empty() => Ok(run),
        problems => Err(AnalysisError::Invalid(problems)),
    }
}

fn note(
    notes: &mut BTreeSet<Diagnostic>,
    code: &str,
    subject: impl ToString,
    detail: impl Into<String>,
) {
    notes.insert(Diagnostic {
        code: code.into(),
        subject: subject.to_string(),
        detail: detail.into(),
    });
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 253
        && !value
            .chars()
            .any(|c| c == '/' || c.is_control() || c.is_whitespace())
}

/// Builds `[scope/]namespace/service`, or explains why the reference is invalid.
fn service_key(
    identity: &Identity,
    workload: &WorkloadRef,
    notes: &mut BTreeSet<Diagnostic>,
) -> Result<String, String> {
    for (field, value) in [
        ("namespace", &workload.namespace),
        ("service", &workload.service),
    ] {
        if !valid_name(value) {
            return Err(format!("invalid {field} {value:?}"));
        }
    }
    let name = format!("{}/{}", workload.namespace, workload.service);
    let Some(cluster) = workload.cluster.as_deref().filter(|c| !c.is_empty()) else {
        return Ok(name);
    };
    if !valid_name(cluster) {
        return Err(format!("invalid cluster {cluster:?}"));
    }
    match identity.cluster_aliases.get(cluster).map(String::as_str) {
        Some("") => Ok(name),
        Some(scope) if valid_name(scope) && !scope.starts_with(UNMAPPED_PREFIX) => {
            Ok(format!("{scope}/{name}"))
        }
        Some(scope) => Err(format!("invalid cluster alias {scope:?}")),
        None => {
            note(
                notes,
                "cluster_unmapped",
                cluster,
                "no explicit cluster alias; services are not matched by name",
            );
            Ok(format!("{UNMAPPED_PREFIX}{cluster}/{name}"))
        }
    }
}

/// Merges attributes; conflicting values are dropped instead of guessed.
fn merge_attributes(
    target: &mut BTreeMap<String, String>,
    conflicts: &mut BTreeSet<String>,
    incoming: &BTreeMap<String, String>,
    subject: &str,
    notes: &mut BTreeSet<Diagnostic>,
) {
    for (key, value) in incoming {
        if !ATTRIBUTE_ALLOWLIST.contains(&key.as_str()) || value.len() > 256 {
            note(notes, "attribute_dropped", subject, "not on the allowlist");
        } else if conflicts.contains(key) {
            continue;
        } else if target.get(key).is_some_and(|known| known != value) {
            target.remove(key);
            conflicts.insert(key.clone());
            note(
                notes,
                "attribute_conflict",
                subject,
                format!("{key} has several values in one window"),
            );
        } else {
            target.insert(key.clone(), value.clone());
        }
    }
}

fn services(
    input: &RunInput,
    problems: &mut Vec<String>,
    notes: &mut BTreeSet<Diagnostic>,
) -> BTreeMap<String, Service> {
    let mut services: BTreeMap<String, Service> = BTreeMap::new();
    let mut conflicts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (index, observed) in input.services.iter().enumerate() {
        let key = match service_key(&input.identity, &observed.workload, notes) {
            Ok(key) => key,
            Err(message) => {
                problems.push(format!("services[{index}]: {message}"));
                continue;
            }
        };
        let service = services.entry(key.clone()).or_insert_with(|| Service {
            key: key.clone(),
            kind: observed.kind,
            attributes: BTreeMap::new(),
        });
        if service.kind != observed.kind {
            problems.push(format!("services[{index}]: {key} has conflicting kinds"));
        }
        merge_attributes(
            &mut service.attributes,
            conflicts.entry(key.clone()).or_default(),
            &observed.attributes,
            &key,
            notes,
        );
    }
    services
}

fn edges(
    input: &RunInput,
    services: &BTreeMap<String, Service>,
    problems: &mut Vec<String>,
    notes: &mut BTreeSet<Diagnostic>,
) -> BTreeMap<Subject, Edge> {
    let mut edges: BTreeMap<Subject, Edge> = BTreeMap::new();
    let mut conflicts: BTreeMap<Subject, BTreeSet<String>> = BTreeMap::new();
    for (index, observed) in input.edges.iter().enumerate() {
        let subject = SubjectRef::Edge {
            src: observed.src.clone(),
            dst: observed.dst.clone(),
            rel: observed.rel.clone(),
        };
        let subject = match resolve(&input.identity, &subject, notes) {
            Ok(subject) => subject,
            Err(message) => {
                problems.push(format!("edges[{index}]: {message}"));
                continue;
            }
        };
        let Subject::Edge { src, dst, rel } = &subject else {
            continue;
        };
        for endpoint in [src, dst] {
            if !services.contains_key(endpoint) {
                problems.push(format!("edges[{index}]: unknown service {endpoint}"));
            }
        }
        if input.header.source_kind(&observed.source).is_none() {
            problems.push(format!(
                "edges[{index}]: unknown source {:?}",
                observed.source
            ));
        }
        let edge = edges.entry(subject.clone()).or_insert_with(|| Edge {
            src: src.clone(),
            dst: dst.clone(),
            rel: rel.clone(),
            evidence: BTreeSet::new(),
            sources: BTreeSet::new(),
            attributes: BTreeMap::new(),
        });
        edge.evidence.insert(observed.evidence);
        edge.sources.insert(observed.source.clone());
        merge_attributes(
            &mut edge.attributes,
            conflicts.entry(subject.clone()).or_default(),
            &observed.attributes,
            &subject.to_string(),
            notes,
        );
    }
    edges
}

fn resolve(
    identity: &Identity,
    subject: &SubjectRef,
    notes: &mut BTreeSet<Diagnostic>,
) -> Result<Subject, String> {
    match subject {
        SubjectRef::Service { service } => Ok(Subject::Service {
            service: service_key(identity, service, notes)?,
        }),
        SubjectRef::Edge { src, dst, rel } => {
            if !valid_name(rel) {
                return Err(format!("invalid relation {rel:?}"));
            }
            Ok(Subject::Edge {
                src: service_key(identity, src, notes)?,
                dst: service_key(identity, dst, notes)?,
                rel: rel.clone(),
            })
        }
    }
}

/// Observations of one input metric on one subject, keyed by raw series.
type SeriesSet = BTreeMap<String, Measurement>;

struct Group {
    source: String,
    series: SeriesSet,
}

fn metrics(
    input: &RunInput,
    services: &BTreeMap<String, Service>,
    edges: &BTreeMap<Subject, Edge>,
    problems: &mut Vec<String>,
    notes: &mut BTreeSet<Diagnostic>,
) -> Vec<Metric> {
    let mut groups: BTreeMap<Subject, BTreeMap<InputMetric, Group>> = BTreeMap::new();
    for (index, observed) in input.metrics.iter().enumerate() {
        let at = format!("metrics[{index}]");
        let subject = match resolve(&input.identity, &observed.subject, notes) {
            Ok(subject) => subject,
            Err(message) => {
                problems.push(format!("{at}: {message}"));
                continue;
            }
        };
        let known = match &subject {
            Subject::Service { service } => services.contains_key(service),
            edge => edges.contains_key(edge),
        };
        if !known {
            problems.push(format!("{at}: unknown subject {subject}"));
            continue;
        }
        if input.header.source_kind(&observed.source).is_none() {
            problems.push(format!("{at}: unknown source {:?}", observed.source));
            continue;
        }
        let measurement = match canonical_unit(observed) {
            Ok(measurement) => measurement,
            Err(message) => {
                problems.push(format!("{at} ({subject}): {message}"));
                continue;
            }
        };
        let group = groups
            .entry(subject.clone())
            .or_default()
            .entry(observed.metric)
            .or_insert_with(|| Group {
                source: observed.source.clone(),
                series: BTreeMap::new(),
            });
        if group.source != observed.source {
            problems.push(format!(
                "{at} ({subject}): the same metric comes from sources {:?} and {:?}",
                group.source, observed.source
            ));
            continue;
        }
        let merged = match group.series.remove(&observed.series) {
            None => Ok(measurement),
            Some(known) => merge_series(known, measurement),
        };
        match merged {
            Ok(merged) => {
                group.series.insert(observed.series.clone(), merged);
            }
            Err(message) => problems.push(format!("{at} ({subject}): {message}")),
        }
    }

    let window = input.header.window;
    let mut out = Vec::new();
    for (subject, mut inputs) in groups {
        let mut emit = |source: &str, metric: MetricName, value: Computed| {
            if let Some(reason) = &value.unknown {
                note(
                    notes,
                    "metric_unknown",
                    &subject,
                    format!("{metric:?}: {reason}"),
                );
            }
            if value.resets > 0 {
                note(
                    notes,
                    "counter_reset",
                    &subject,
                    format!("{metric:?}: {} reset(s) inside the window", value.resets),
                );
            }
            out.push(Metric {
                subject: subject.clone(),
                metric,
                value: value.value,
                samples: value.samples,
                method: value.method,
                source: source.into(),
                bucket_bounds: value.bounds,
                unknown_reason: value.unknown,
            });
        };

        if let Some(group) = inputs.remove(&InputMetric::Latency) {
            emit(
                &group.source,
                MetricName::LatencyP99,
                latency(&group.series, window),
            );
        }

        let requests = inputs.remove(&InputMetric::Requests);
        let errors = inputs.remove(&InputMetric::Errors);
        let total = requests.as_ref().map(|g| count(&g.series, window));
        let reported_rate = inputs.remove(&InputMetric::RequestRate);
        let reported_errors = inputs.remove(&InputMetric::ErrorRate);
        if (reported_rate.is_some() && requests.is_some())
            || (reported_errors.is_some() && errors.is_some())
        {
            problems.push(format!(
                "metrics: {subject} has both a counter and a reported value"
            ));
            continue;
        }

        if let Some(group) = &reported_rate {
            emit(
                &group.source,
                MetricName::RequestRate,
                reported(&group.series),
            );
        } else if let (Some(group), Some(total)) = (&requests, &total) {
            let seconds = window.length_us() as f64 / 1e6;
            emit(
                &group.source,
                MetricName::RequestRate,
                match &total.failure {
                    Some(reason) => Computed::unknown(MetricMethod::Counter, reason),
                    None => Computed::counter(
                        total.value / (seconds * total.observed_share),
                        total.value,
                        total.resets,
                    ),
                },
            );
        }

        if let Some(group) = &reported_errors {
            emit(
                &group.source,
                MetricName::ErrorRate,
                reported(&group.series),
            );
        } else if let Some(group) = errors.as_ref().or(requests.as_ref()) {
            let failed = errors.as_ref().map(|g| count(&g.series, window));
            emit(
                &group.source,
                MetricName::ErrorRate,
                error_rate(total, failed),
            );
        }
    }
    out.sort_by(|a, b| (&a.subject, a.metric).cmp(&(&b.subject, b.metric)));
    out
}

/// Validates unit and values and converts latencies to milliseconds.
fn canonical_unit(observed: &MetricObservation) -> Result<Measurement, String> {
    let scale = match (observed.metric, observed.unit) {
        (InputMetric::Latency, Unit::Us) => 1e-3,
        (InputMetric::Latency, Unit::Ms) => 1.0,
        (InputMetric::Latency, Unit::S) => 1e3,
        (InputMetric::Requests | InputMetric::Errors, Unit::Count) => 1.0,
        (InputMetric::ErrorRate, Unit::Ratio) => 1.0,
        (InputMetric::ErrorRate, Unit::Percent) => 1e-2,
        (InputMetric::RequestRate, Unit::Rps) => 1.0,
        (metric, unit) => return Err(format!("unit {unit:?} does not fit {metric:?}")),
    };
    let usable = |value: f64| value.is_finite() && value >= 0.0;
    let points_usable = |points: &[Point]| points.iter().all(|point| usable(point.value));
    match (&observed.measurement, observed.metric) {
        (
            Measurement::Reported { value, samples },
            InputMetric::Latency | InputMetric::ErrorRate | InputMetric::RequestRate,
        ) => {
            let value = value * scale;
            if !usable(value) || (observed.metric == InputMetric::ErrorRate && value > 1.0) {
                return Err("value is out of range".into());
            }
            Ok(Measurement::Reported {
                value,
                samples: *samples,
            })
        }
        (Measurement::Counter { points }, InputMetric::Requests | InputMetric::Errors) => {
            if !points_usable(points) {
                return Err("counter values must be finite and >= 0".into());
            }
            Ok(observed.measurement.clone())
        }
        (Measurement::Histogram { buckets }, InputMetric::Latency) => {
            let mut scaled = Vec::with_capacity(buckets.len());
            for bucket in buckets {
                if !points_usable(&bucket.points) || bucket.le.is_some_and(|le| !usable(le)) {
                    return Err("bucket bounds and counts must be finite and >= 0".into());
                }
                scaled.push(Bucket {
                    le: bucket.le.map(|le| le * scale),
                    points: bucket.points.clone(),
                });
            }
            Ok(Measurement::Histogram { buckets: scaled })
        }
        _ => Err(format!(
            "measurement type does not fit {:?}",
            observed.metric
        )),
    }
}

/// Merges two uploads of one raw series; overlapping points must agree.
fn merge_series(left: Measurement, right: Measurement) -> Result<Measurement, String> {
    let conflict = || "conflicting values for the same series".to_string();
    match (left, right) {
        (left @ Measurement::Reported { .. }, right) if left == right => Ok(left),
        (Measurement::Counter { mut points }, Measurement::Counter { points: more }) => {
            points.extend(more);
            ordered(&points).map_err(|_| conflict())?;
            Ok(Measurement::Counter { points })
        }
        (Measurement::Histogram { mut buckets }, Measurement::Histogram { buckets: more }) => {
            buckets.extend(more);
            by_bound(&buckets).map_err(|_| conflict())?;
            Ok(Measurement::Histogram { buckets })
        }
        _ => Err(conflict()),
    }
}

/// Points by timestamp; fails when one timestamp has two values.
fn ordered(points: &[Point]) -> Result<BTreeMap<i64, f64>, String> {
    let mut out = BTreeMap::new();
    for point in points {
        if out
            .insert(point.ts_us, point.value)
            .is_some_and(|known| known != point.value)
        {
            return Err("conflicting_points".into());
        }
    }
    Ok(out)
}

/// Orders bucket bounds; `+Inf` sorts last.
#[derive(Clone, Copy, PartialEq)]
struct Bound(f64);

impl Eq for Bound {}

impl PartialOrd for Bound {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Bound {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

fn by_bound(buckets: &[Bucket]) -> Result<BTreeMap<Bound, BTreeMap<i64, f64>>, String> {
    let mut points: BTreeMap<Bound, Vec<Point>> = BTreeMap::new();
    for bucket in buckets {
        points
            .entry(Bound(bucket.le.unwrap_or(f64::INFINITY)))
            .or_default()
            .extend(&bucket.points);
    }
    points
        .into_iter()
        .map(|(bound, points)| Ok((bound, ordered(&points)?)))
        .collect()
}

struct Computed {
    value: Option<f64>,
    samples: Option<u64>,
    method: MetricMethod,
    resets: u32,
    bounds: Vec<f64>,
    unknown: Option<String>,
}

impl Computed {
    fn unknown(method: MetricMethod, reason: &str) -> Self {
        Computed {
            value: None,
            samples: None,
            method,
            resets: 0,
            bounds: Vec::new(),
            unknown: Some(reason.into()),
        }
    }

    fn counter(value: f64, samples: f64, resets: u32) -> Self {
        Computed {
            value: Some(value),
            samples: Some(samples.round() as u64),
            method: MetricMethod::Counter,
            resets,
            bounds: Vec::new(),
            unknown: None,
        }
    }
}

fn reported(series: &SeriesSet) -> Computed {
    let mut values = series.values();
    match (values.next(), values.next()) {
        (Some(Measurement::Reported { value, samples }), None) => Computed {
            value: Some(*value),
            samples: *samples,
            method: MetricMethod::Reported,
            resets: 0,
            bounds: Vec::new(),
            unknown: None,
        },
        _ => Computed::unknown(MetricMethod::Reported, "several_values_not_mergeable"),
    }
}

/// Increase of a set of counters over the window.
struct Count {
    value: f64,
    resets: u32,
    /// Share of the window between the first and the last sample.
    observed_share: f64,
    failure: Option<String>,
}

fn increase(points: &BTreeMap<i64, f64>) -> (f64, u32) {
    let (mut total, mut resets) = (0.0, 0);
    let mut values = points.values();
    let Some(mut last) = values.next() else {
        return (0.0, 0);
    };
    for value in values {
        if value < last {
            resets += 1;
            total += value;
        } else {
            total += value - last;
        }
        last = value;
    }
    (total, resets)
}

/// Checks that the samples span the window without a large hole.
fn observed_share(times: &BTreeSet<i64>, window: Window) -> Result<f64, String> {
    let (Some(first), Some(last)) = (times.first(), times.last()) else {
        return Err("no_points_in_window".into());
    };
    if first == last {
        return Err("too_few_points".into());
    }
    let mut previous = window.from_us;
    let mut widest = 0;
    for time in times.iter().copied().chain([window.to_us]) {
        widest = widest.max(time - previous);
        previous = time;
    }
    if widest as f64 > window.length_us() as f64 * MAX_GAP_SHARE {
        return Err("gap_in_window".into());
    }
    Ok((last - first) as f64 / window.length_us() as f64)
}

/// A sample taken exactly at the window end still counts events before it.
fn in_window(points: BTreeMap<i64, f64>, window: Window) -> BTreeMap<i64, f64> {
    points
        .into_iter()
        .filter(|(ts, _)| (window.from_us..=window.to_us).contains(ts))
        .collect()
}

fn count(series: &SeriesSet, window: Window) -> Count {
    let mut out = Count {
        value: 0.0,
        resets: 0,
        observed_share: 1.0,
        failure: None,
    };
    let mut times = BTreeSet::new();
    for measurement in series.values() {
        let Measurement::Counter { points } = measurement else {
            continue;
        };
        match ordered(points) {
            Ok(points) => {
                let points = in_window(points, window);
                let (value, resets) = increase(&points);
                out.value += value;
                out.resets += resets;
                times.extend(points.into_keys());
            }
            Err(reason) => out.failure = Some(reason),
        }
    }
    match observed_share(&times, window) {
        Ok(share) => out.observed_share = share,
        Err(reason) => {
            out.failure.get_or_insert(reason);
        }
    }
    out
}

fn error_rate(requests: Option<Count>, errors: Option<Count>) -> Computed {
    let method = MetricMethod::Counter;
    let (requests, errors) = match (requests, errors) {
        (None, _) => return Computed::unknown(method, "no_request_series"),
        (_, None) => return Computed::unknown(method, "no_error_series"),
        (Some(requests), Some(errors)) => (requests, errors),
    };
    if let Some(reason) = requests.failure.or(errors.failure) {
        return Computed::unknown(method, &reason);
    }
    if requests.value == 0.0 {
        return Computed::unknown(method, "no_requests");
    }
    if errors.value > requests.value {
        return Computed::unknown(method, "more_errors_than_requests");
    }
    Computed::counter(
        errors.value / requests.value,
        requests.value,
        requests.resets + errors.resets,
    )
}

fn latency(series: &SeriesSet, window: Window) -> Computed {
    let method = MetricMethod::Histogram;
    if series
        .values()
        .any(|m| matches!(m, Measurement::Reported { .. }))
    {
        return reported(series);
    }
    let mut merged: BTreeMap<Bound, f64> = BTreeMap::new();
    let mut times = BTreeSet::new();
    let mut resets = 0;
    for (index, measurement) in series.values().enumerate() {
        let Measurement::Histogram { buckets } = measurement else {
            continue;
        };
        let buckets = match by_bound(buckets) {
            Ok(buckets) => buckets,
            Err(reason) => return Computed::unknown(method, &reason),
        };
        if index > 0 && !buckets.keys().eq(merged.keys()) {
            return Computed::unknown(method, "bucket_bounds_differ");
        }
        for (bound, points) in buckets {
            let points = in_window(points, window);
            let (value, bucket_resets) = increase(&points);
            *merged.entry(bound).or_default() += value;
            if bound.0.is_infinite() {
                resets += bucket_resets;
                times.extend(points.into_keys());
            }
        }
    }
    if merged.last_key_value().is_none_or(|(b, _)| b.0.is_finite()) {
        return Computed::unknown(method, "no_inf_bucket");
    }
    if let Err(reason) = observed_share(&times, window) {
        return Computed::unknown(method, &reason);
    }
    match quantile(&merged, 0.99) {
        Ok(value) => {
            let total = merged.values().last().copied().unwrap_or_default();
            Computed {
                value: Some(value),
                samples: Some(total.round() as u64),
                method,
                resets,
                bounds: merged
                    .keys()
                    .map(|bound| bound.0)
                    .filter(|bound| bound.is_finite())
                    .collect(),
                unknown: None,
            }
        }
        Err(reason) => Computed::unknown(method, reason),
    }
}

/// Linear interpolation inside the bucket that holds the quantile.
fn quantile(buckets: &BTreeMap<Bound, f64>, q: f64) -> Result<f64, &'static str> {
    let counts: Vec<(f64, f64)> = buckets.iter().map(|(b, count)| (b.0, *count)).collect();
    if counts.windows(2).any(|pair| pair[1].1 < pair[0].1) {
        return Err("buckets_not_cumulative");
    }
    let total = counts.last().map_or(0.0, |(_, count)| *count);
    if total == 0.0 {
        return Err("no_requests");
    }
    let rank = q * total;
    let (mut lower, mut below) = (0.0, 0.0);
    for (bound, count) in counts {
        if count >= rank && count > below {
            if bound.is_infinite() {
                return Err("p99_above_largest_bucket");
            }
            return Ok(lower + (bound - lower) * (rank - below) / (count - below));
        }
        (lower, below) = (bound, count);
    }
    Err("p99_above_largest_bucket")
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Window = Window {
        from_us: 0,
        to_us: 600_000_000,
    };

    fn counter(values: &[(i64, f64)]) -> Measurement {
        Measurement::Counter {
            points: values
                .iter()
                .map(|(secs, value)| Point {
                    ts_us: secs * 1_000_000,
                    value: *value,
                })
                .collect(),
        }
    }

    fn set(series: &[(&str, Measurement)]) -> SeriesSet {
        series
            .iter()
            .map(|(id, m)| (id.to_string(), m.clone()))
            .collect()
    }

    fn histogram(counts: &[(Option<f64>, f64)]) -> Measurement {
        Measurement::Histogram {
            buckets: counts
                .iter()
                .map(|(le, total)| Bucket {
                    le: *le,
                    points: (0..=10)
                        .map(|step| Point {
                            ts_us: step * 60_000_000,
                            value: total * step as f64 / 10.0,
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    #[test]
    fn counters_survive_disorder_duplicates_and_resets() {
        let straight: Vec<(i64, f64)> = (0..=10).map(|s| (s * 60, s as f64 * 10.0)).collect();
        let mut shuffled = straight.clone();
        shuffled.reverse();
        shuffled.push((60, 10.0));
        let total = count(&set(&[("a", counter(&shuffled))]), WINDOW);
        assert_eq!((total.value, total.resets, total.failure), (100.0, 0, None));

        let reset: Vec<(i64, f64)> = (0..=10)
            .map(|s| (s * 60, if s < 5 { s * 10 } else { (s - 5) * 10 } as f64))
            .collect();
        let total = count(&set(&[("a", counter(&reset))]), WINDOW);
        assert_eq!((total.value, total.resets), (90.0, 1));
    }

    #[test]
    fn missing_data_is_unknown_instead_of_zero() {
        let gap = count(
            &set(&[("a", counter(&[(0, 0.0), (60, 5.0), (600, 9.0)]))]),
            WINDOW,
        );
        assert_eq!(gap.failure.as_deref(), Some("gap_in_window"));
        let empty = count(&set(&[("a", counter(&[(900, 1.0)]))]), WINDOW);
        assert_eq!(empty.failure.as_deref(), Some("no_points_in_window"));
        let steady: Vec<(i64, f64)> = (0..=10).map(|s| (s * 60, s as f64)).collect();
        let requests = count(&set(&[("a", counter(&steady))]), WINDOW);
        let rate = error_rate(Some(requests), None);
        assert_eq!(rate.value, None);
        assert_eq!(rate.unknown.as_deref(), Some("no_error_series"));
    }

    #[test]
    fn p99_merges_histograms_and_never_averages_percentiles() {
        // 1000 fast requests on one pod, 1000 slow ones on the other.
        let fast = histogram(&[(Some(10.0), 1000.0), (Some(100.0), 1000.0), (None, 1000.0)]);
        let slow = histogram(&[(Some(10.0), 0.0), (Some(100.0), 1000.0), (None, 1000.0)]);
        let p99 = latency(&set(&[("a", fast), ("b", slow)]), WINDOW);
        // rank 1980 of 2000 lies 98% into the 10..100 bucket.
        assert!((p99.value.unwrap() - 98.2).abs() < 1e-9);
        assert_eq!(p99.samples, Some(2000));

        let single = |value| Measurement::Reported {
            value,
            samples: Some(10),
        };
        let averaged = latency(&set(&[("a", single(5.0)), ("b", single(50.0))]), WINDOW);
        assert_eq!(averaged.value, None);
    }

    #[test]
    fn p99_beyond_the_last_bucket_is_unknown() {
        let p99 = latency(
            &set(&[("a", histogram(&[(Some(10.0), 900.0), (None, 1000.0)]))]),
            WINDOW,
        );
        assert_eq!(p99.unknown.as_deref(), Some("p99_above_largest_bucket"));
    }

    #[test]
    fn overlapping_uploads_must_agree() {
        let base = counter(&[(0, 1.0), (60, 2.0)]);
        assert!(merge_series(base.clone(), counter(&[(60, 2.0), (120, 3.0)])).is_ok());
        assert!(merge_series(base, counter(&[(60, 7.0)])).is_err());
    }
}
