//! Import template: k6 end-of-test summary plus raw Tempo service-graph
//! counters exported from the Prometheus `query_range` API.
//!
//! Only the labels named in this module are read; all others are ignored.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::digest;
use crate::error::{AnalysisError, AnalysisResult};
use crate::input::{
    Bucket, EdgeObservation, Identity, InputMetric, Measurement, MetricObservation, Point,
    RunInput, ServiceObservation, SubjectRef, Unit, WorkloadRef, INPUT_SCHEMA,
};
use crate::model::{EdgeEvidence, RunHeader, ServiceKind, Source, Window};

pub const MANIFEST_SCHEMA: &str = "netchronicle.k6-prometheus/v1";

const REQUESTS: &str = "traces_service_graph_request_total";
const FAILURES: &str = "traces_service_graph_request_failed_total";
const LATENCY: &str = "traces_service_graph_request_server_seconds_bucket";

const K6_SOURCE: &str = "k6";
const GRAPH_SOURCE: &str = "service-graph";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: String,
    /// `sources` stays empty; the importer fills it in.
    pub header: RunHeader,
    #[serde(default)]
    pub identity: Identity,
    /// Used when the series carry no service namespace label.
    pub default_namespace: String,
    /// `namespace/service` that k6 sends its requests to.
    pub entry_service: String,
    /// Expected `namespace/service` names; used to derive missing coverage.
    #[serde(default)]
    pub expected_services: BTreeSet<String>,
    pub k6: K6Options,
    pub prometheus: PrometheusOptions,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct K6Options {
    pub reference: String,
    /// `whole_run` when the summary covers only the steady window, otherwise
    /// the tag that marks it, e.g. `phase:steady`.
    pub steady_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrometheusOptions {
    pub reference: String,
    /// Trace sampling in front of the service-graph processor.
    #[serde(default)]
    pub sampling_ratio: Option<f64>,
    /// Confirms that failed-request counters were exported, so a call without
    /// one had no failures. Otherwise its error rate stays unknown.
    #[serde(default)]
    pub missing_failures_mean_zero: bool,
}

pub fn import(
    manifest: &[u8],
    k6_summary: &[u8],
    prometheus: &[Vec<u8>],
) -> AnalysisResult<RunInput> {
    let manifest: Manifest = parse("manifest", manifest)?;
    let mut problems = Vec::new();
    if manifest.schema != MANIFEST_SCHEMA {
        problems.push(format!("manifest.schema: expected {MANIFEST_SCHEMA:?}"));
    }
    if !manifest.header.sources.is_empty() {
        problems.push("manifest.header.sources: must be empty, the importer sets it".into());
    }
    if prometheus.is_empty() {
        problems.push("prometheus: at least one export is required".into());
    }
    let window = manifest.header.window;
    if window.from_us >= window.to_us {
        problems.push("manifest.header.window: from_us must be before to_us".into());
    }
    if !problems.is_empty() {
        return Err(AnalysisError::Invalid(problems));
    }

    let entry = named(&manifest.entry_service)
        .ok_or_else(|| AnalysisError::invalid("manifest.entry_service: use namespace/service"))?;
    let k6 = k6(&manifest, &parse::<Value>("k6", k6_summary)?)?;
    let mut graph = ServiceGraph::default();
    for (index, bytes) in prometheus.iter().enumerate() {
        let export: PromExport = parse(&format!("prometheus[{index}]"), bytes)?;
        graph.read(
            &format!("prometheus[{index}]"),
            export,
            &manifest,
            &mut problems,
        );
    }
    if !problems.is_empty() {
        return Err(AnalysisError::Invalid(problems));
    }

    let mut header = manifest.header.clone();
    header.load.throughput_rps.get_or_insert(k6.rate);
    // Hashing the sorted digests keeps the order of the files irrelevant.
    let mut digests: Vec<String> = prometheus.iter().map(|bytes| digest(bytes)).collect();
    digests.sort();
    digests.dedup();
    header.sources = vec![
        Source {
            id: K6_SOURCE.into(),
            kind: "k6".into(),
            reference: manifest.k6.reference.clone(),
            digest: Some(digest(k6_summary)),
            sampling_ratio: Some(1.0),
            topology_tx: None,
            metric_tx: None,
        },
        Source {
            id: GRAPH_SOURCE.into(),
            kind: "tempo-service-graph".into(),
            reference: manifest.prometheus.reference.clone(),
            digest: Some(digest(digests.join("\n").as_bytes())),
            sampling_ratio: manifest.prometheus.sampling_ratio,
            topology_tx: None,
            metric_tx: None,
        },
    ];

    let mut input = graph.finish(&manifest, window);
    let load_generator = WorkloadRef {
        cluster: None,
        namespace: "k6".into(),
        service: "load-generator".into(),
        pod: None,
    };
    input.services.push(ServiceObservation {
        workload: load_generator.clone(),
        kind: ServiceKind::External,
        attributes: BTreeMap::new(),
    });
    let entry_key = (None, entry.namespace.clone(), entry.service.clone());
    if !input.known.contains(&entry_key) {
        return Err(AnalysisError::invalid(format!(
            "manifest.entry_service: {} does not appear in the service graph",
            manifest.entry_service
        )));
    }
    input.edges.push(EdgeObservation {
        src: load_generator.clone(),
        dst: entry.clone(),
        rel: "calls".into(),
        evidence: EdgeEvidence::Observed,
        source: K6_SOURCE.into(),
        attributes: BTreeMap::new(),
    });
    for (metric, unit, value) in [
        (InputMetric::Latency, Unit::Ms, k6.p99_ms),
        (InputMetric::ErrorRate, Unit::Ratio, k6.error_rate),
        (InputMetric::RequestRate, Unit::Rps, k6.rate),
    ] {
        input.metrics.push(MetricObservation {
            subject: SubjectRef::Edge {
                src: load_generator.clone(),
                dst: entry.clone(),
                rel: "calls".into(),
            },
            metric,
            unit,
            source: K6_SOURCE.into(),
            series: "summary".into(),
            measurement: Measurement::Reported {
                value,
                samples: Some(k6.requests),
            },
        });
    }

    let expected = &manifest.expected_services;
    if !expected.is_empty() {
        let share = |found: &BTreeSet<String>| {
            Some(expected.intersection(found).count() as f64 / expected.len() as f64)
        };
        if header.coverage.topology.is_none() {
            header.coverage.topology = share(&input.seen);
        }
        if header.coverage.metrics.is_none() {
            header.coverage.metrics = share(&input.measured);
        }
    }
    Ok(RunInput {
        schema: INPUT_SCHEMA.into(),
        header,
        identity: manifest.identity,
        services: input.services,
        edges: input.edges,
        metrics: input.metrics,
    })
}

fn parse<'a, T: Deserialize<'a>>(name: &str, bytes: &'a [u8]) -> AnalysisResult<T> {
    serde_json::from_slice(bytes).map_err(|err| AnalysisError::invalid(format!("{name}: {err}")))
}

fn named(name: &str) -> Option<WorkloadRef> {
    let (namespace, service) = name.split_once('/')?;
    Some(WorkloadRef {
        cluster: None,
        namespace: namespace.into(),
        service: service.into(),
        pod: None,
    })
}

struct K6 {
    p99_ms: f64,
    error_rate: f64,
    requests: u64,
    rate: f64,
}

/// Reads both the `--summary-export` and the `handleSummary` layout.
fn k6(manifest: &Manifest, summary: &Value) -> AnalysisResult<K6> {
    let suffix = match manifest.k6.steady_state.as_str() {
        "whole_run" => String::new(),
        tag if tag.contains(':') => format!("{{{tag}}}"),
        _ => {
            return Err(AnalysisError::invalid(
                "manifest.k6.steady_state: use whole_run or a tag such as phase:steady",
            ))
        }
    };
    let mut problems = Vec::new();
    let mut number = |metric: &str, fields: &[&str], hint: &str| -> f64 {
        let name = format!("{metric}{suffix}");
        let node = summary.get("metrics").and_then(|m| m.get(&name));
        let values = node.and_then(|node| node.get("values")).or(node);
        let found = fields
            .iter()
            .find_map(|field| values?.get(*field)?.as_f64())
            .filter(|value| value.is_finite() && *value >= 0.0);
        found.unwrap_or_else(|| {
            problems.push(format!("k6: {name} has no {}{hint}", fields.join("/")));
            0.0
        })
    };
    let p99_ms = number(
        "http_req_duration",
        &["p(99)"],
        "; add p(99) to summaryTrendStats",
    );
    let error_rate = number("http_req_failed", &["rate", "value"], "");
    let requests = number("http_reqs", &["count"], "");
    if !problems.is_empty() {
        return Err(AnalysisError::Invalid(problems));
    }
    // k6 divides by the whole test duration, which would dilute a tagged phase.
    let seconds = manifest.header.window.length_us() as f64 / 1e6;
    Ok(K6 {
        p99_ms,
        error_rate,
        requests: requests as u64,
        rate: requests / seconds,
    })
}

#[derive(Deserialize)]
struct PromExport {
    status: String,
    data: PromData,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromData {
    result_type: String,
    result: Vec<PromSeries>,
}

#[derive(Deserialize)]
struct PromSeries {
    metric: BTreeMap<String, String>,
    #[serde(default)]
    values: Vec<(f64, String)>,
}

type WorkloadKey = (Option<String>, String, String);
type EdgeKey = (WorkloadKey, WorkloadKey, String);
type SeriesPoints = BTreeMap<String, Vec<Point>>;

#[derive(Default)]
struct Call {
    requests: SeriesPoints,
    failures: SeriesPoints,
    latency: BTreeMap<String, Vec<Bucket>>,
}

#[derive(Default)]
struct ServiceGraph {
    calls: BTreeMap<EdgeKey, Call>,
    databases: BTreeSet<WorkloadKey>,
    /// Endpoints that only appear as the uninstrumented side of a call.
    virtual_nodes: BTreeSet<WorkloadKey>,
    instrumented: BTreeSet<WorkloadKey>,
}

struct GraphInput {
    services: Vec<ServiceObservation>,
    edges: Vec<EdgeObservation>,
    metrics: Vec<MetricObservation>,
    known: BTreeSet<WorkloadKey>,
    seen: BTreeSet<String>,
    measured: BTreeSet<String>,
}

fn workload(key: &WorkloadKey) -> WorkloadRef {
    WorkloadRef {
        cluster: key.0.clone(),
        namespace: key.1.clone(),
        service: key.2.clone(),
        pod: None,
    }
}

impl ServiceGraph {
    fn read(
        &mut self,
        name: &str,
        export: PromExport,
        manifest: &Manifest,
        problems: &mut Vec<String>,
    ) {
        if export.status != "success" || export.data.result_type != "matrix" {
            problems.push(format!(
                "{name}: expected a successful query_range matrix response"
            ));
            return;
        }
        for (index, series) in export.data.result.into_iter().enumerate() {
            if let Err(message) = self.series(series, manifest) {
                problems.push(format!("{name}.result[{index}]: {message}"));
            }
        }
    }

    fn series(&mut self, series: PromSeries, manifest: &Manifest) -> Result<(), String> {
        let labels = &series.metric;
        let metric = labels
            .get("__name__")
            .ok_or("no __name__ label; export the raw counters, not rate() or a quantile")?;
        if ![REQUESTS, FAILURES, LATENCY].contains(&metric.as_str()) {
            return Err(format!("unsupported metric {metric:?}"));
        }
        let endpoint = |side: &str| -> Result<WorkloadKey, String> {
            let label = |name: &str| labels.get(name).filter(|value| !value.is_empty()).cloned();
            Ok((
                label(&format!("{side}_k8s_cluster_name")).or_else(|| label("cluster")),
                label(&format!("{side}_service_namespace"))
                    .unwrap_or_else(|| manifest.default_namespace.clone()),
                label(side).ok_or(format!("no {side} label"))?,
            ))
        };
        let (client, server) = (endpoint("client")?, endpoint("server")?);
        let connection = labels.get("connection_type").map_or("", String::as_str);
        let rel = match connection {
            "database" => "queries",
            "messaging_system" => "publishes",
            "" | "virtual_node" => "calls",
            other => return Err(format!("unsupported connection_type {other:?}")),
        };
        match connection {
            "database" => {
                self.databases.insert(server.clone());
                self.instrumented.insert(client.clone());
            }
            "virtual_node" => {
                let client_is_virtual = match labels.get("virtual_node").map(String::as_str) {
                    Some("client") => true,
                    Some("server") => false,
                    // Tempo names an uninstrumented caller "user" by default.
                    _ => client.2 == "user",
                };
                let (missing, real) = if client_is_virtual {
                    (&client, &server)
                } else {
                    (&server, &client)
                };
                self.virtual_nodes.insert(missing.clone());
                self.instrumented.insert(real.clone());
            }
            _ => {
                self.instrumented.insert(client.clone());
                self.instrumented.insert(server.clone());
            }
        }

        let mut points = Vec::with_capacity(series.values.len());
        for (seconds, value) in &series.values {
            let value: f64 = value.parse().map_err(|_| format!("bad value {value:?}"))?;
            points.push(Point {
                ts_us: (seconds * 1e6).round() as i64,
                value,
            });
        }
        if points.is_empty() {
            return Err("no values; native histograms are not supported".into());
        }
        let id = labels
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "__name__" | "le"))
            .map(|(key, value)| format!("{key}={value:?}"))
            .collect::<Vec<_>>()
            .join(",");
        let call = self.calls.entry((client, server, rel.into())).or_default();
        match metric.as_str() {
            REQUESTS => call.requests.entry(id).or_default().extend(points),
            FAILURES => call.failures.entry(id).or_default().extend(points),
            _ => {
                let le = match labels.get("le").map(String::as_str) {
                    Some("+Inf") => None,
                    Some(le) => Some(le.parse().map_err(|_| format!("bad le {le:?}"))?),
                    None => return Err("no le label".into()),
                };
                call.latency
                    .entry(id)
                    .or_default()
                    .push(Bucket { le, points });
            }
        }
        Ok(())
    }

    fn finish(mut self, manifest: &Manifest, window: Window) -> GraphInput {
        self.calls.retain(|_, call| call.has_traffic(window));
        let mut out = GraphInput {
            services: Vec::new(),
            edges: Vec::new(),
            metrics: Vec::new(),
            known: BTreeSet::new(),
            seen: BTreeSet::new(),
            measured: BTreeSet::new(),
        };
        let display = |key: &WorkloadKey| format!("{}/{}", key.1, key.2);
        for ((client, server, rel), mut call) in self.calls {
            if manifest.prometheus.missing_failures_mean_zero {
                call.fill_absent_failures();
            }
            out.known.extend([client.clone(), server.clone()]);
            out.seen.extend([display(&client), display(&server)]);
            if !call.latency.is_empty() {
                out.measured.insert(display(&server));
            }
            out.edges.push(EdgeObservation {
                src: workload(&client),
                dst: workload(&server),
                rel: rel.clone(),
                evidence: EdgeEvidence::Observed,
                source: GRAPH_SOURCE.into(),
                attributes: BTreeMap::new(),
            });
            // Inbound calls are mergeable, so they also describe the callee.
            for subject in [
                SubjectRef::Edge {
                    src: workload(&client),
                    dst: workload(&server),
                    rel: rel.clone(),
                },
                SubjectRef::Service {
                    service: workload(&server),
                },
            ] {
                call.observe(&subject, &mut out.metrics);
            }
        }
        for key in &out.known {
            let kind = if self.databases.contains(key) {
                ServiceKind::Database
            } else if self.virtual_nodes.contains(key) && !self.instrumented.contains(key) {
                ServiceKind::External
            } else {
                ServiceKind::Service
            };
            out.services.push(ServiceObservation {
                workload: workload(key),
                kind,
                attributes: BTreeMap::new(),
            });
        }
        out
    }
}

impl Call {
    /// A counter that stays flat proves the call existed earlier, not now.
    fn has_traffic(&self, window: Window) -> bool {
        self.requests.values().any(|points| {
            let mut inside: Vec<&Point> = points
                .iter()
                .filter(|p| (window.from_us..=window.to_us).contains(&p.ts_us))
                .collect();
            inside.sort_by_key(|point| point.ts_us);
            match inside.as_slice() {
                [] => false,
                [_] => true,
                many => many.windows(2).any(|pair| pair[0].value != pair[1].value),
            }
        })
    }

    /// The failure counter only appears with the first failure; before that,
    /// the request counter of the same series proves the scrape worked.
    fn fill_absent_failures(&mut self) {
        for (id, requests) in &self.requests {
            let failures = self.failures.entry(id.clone()).or_default();
            let first = failures.iter().map(|p| p.ts_us).min().unwrap_or(i64::MAX);
            failures.extend(requests.iter().filter(|p| p.ts_us < first).map(|p| Point {
                ts_us: p.ts_us,
                value: 0.0,
            }));
        }
    }

    fn observe(&self, subject: &SubjectRef, out: &mut Vec<MetricObservation>) {
        let mut push = |metric, unit, series: &String, measurement| {
            out.push(MetricObservation {
                subject: subject.clone(),
                metric,
                unit,
                source: GRAPH_SOURCE.into(),
                series: series.clone(),
                measurement,
            });
        };
        for (metric, set) in [
            (InputMetric::Requests, &self.requests),
            (InputMetric::Errors, &self.failures),
        ] {
            for (id, points) in set {
                push(
                    metric,
                    Unit::Count,
                    id,
                    Measurement::Counter {
                        points: points.clone(),
                    },
                );
            }
        }
        for (id, buckets) in &self.latency {
            push(
                InputMetric::Latency,
                Unit::S,
                id,
                Measurement::Histogram {
                    buckets: buckets.clone(),
                },
            );
        }
    }
}
