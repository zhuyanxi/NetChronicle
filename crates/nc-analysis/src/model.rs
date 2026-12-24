//! Run contract v1: the normalised, sealable form of one load test.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub const RUN_SCHEMA: &str = "netchronicle.run/v1";

/// Identity, experiment conditions and provenance of a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RunHeader {
    pub workspace: String,
    pub app: String,
    pub run_id: String,
    /// Corrections are sealed as a new revision; a revision never changes.
    #[serde(default = "first_revision")]
    pub revision: u32,
    pub version: String,
    #[serde(default)]
    pub build_digest: Option<String>,
    pub scenario: Scenario,
    /// Resources and dependency versions that must match between runs.
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    /// Environment keys registered up front as the variable under test.
    #[serde(default)]
    pub experiment_variables: BTreeSet<String>,
    pub load: Load,
    pub window: Window,
    /// Importers fill this in; a sealed run always has at least one.
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub coverage: Coverage,
}

fn first_revision() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub id: String,
    #[serde(default)]
    pub config_digest: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Load {
    #[serde(default)]
    pub target_ccu: Option<f64>,
    #[serde(default)]
    pub actual_ccu: Option<f64>,
    #[serde(default)]
    pub throughput_rps: Option<f64>,
    /// Share of each request type; the shares add up to 1.
    #[serde(default)]
    pub request_mix: BTreeMap<String, f64>,
}

/// Steady-state window `[from_us, to_us)` in UTC epoch microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub from_us: i64,
    pub to_us: i64,
}

impl Window {
    pub fn length_us(self) -> i64 {
        self.to_us.saturating_sub(self.from_us)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub id: String,
    /// Collector family, e.g. `k6` or `tempo-service-graph`.
    pub kind: String,
    /// Where the export came from; never a credential.
    pub reference: String,
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub sampling_ratio: Option<f64>,
    /// Topology commit read from a NetChronicle engine, if any.
    #[serde(default)]
    pub topology_tx: Option<u64>,
    /// Metric revision read from a NetChronicle engine, if any.
    #[serde(default)]
    pub metric_tx: Option<u64>,
}

/// Share of expected services that reported; absent means unknown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    #[serde(default)]
    pub topology: Option<f64>,
    #[serde(default)]
    pub metrics: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKind {
    Service,
    Database,
    Queue,
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeEvidence {
    /// Present in configuration.
    Declared,
    /// Seen as traffic at least once inside the window.
    Observed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub key: String,
    pub kind: ServiceKind,
    pub attributes: BTreeMap<String, String>,
}

/// A dependency; `src` is the caller and `dst` the callee.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub src: String,
    pub dst: String,
    pub rel: String,
    pub evidence: BTreeSet<EdgeEvidence>,
    pub sources: BTreeSet<String>,
    pub attributes: BTreeMap<String, String>,
}

impl Edge {
    pub fn subject(&self) -> Subject {
        Subject::Edge {
            src: self.src.clone(),
            dst: self.dst.clone(),
            rel: self.rel.clone(),
        }
    }

    pub fn is_observed(&self) -> bool {
        self.evidence.contains(&EdgeEvidence::Observed)
    }
}

/// Stable business identity that metrics and findings attach to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Subject {
    Service {
        service: String,
    },
    Edge {
        src: String,
        dst: String,
        rel: String,
    },
}

impl fmt::Display for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Subject::Service { service } => f.write_str(service),
            Subject::Edge { src, dst, rel } => write!(f, "{src} -[{rel}]-> {dst}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricName {
    /// Milliseconds.
    LatencyP99,
    /// Failed requests divided by all requests, 0..=1.
    ErrorRate,
    /// Requests per second.
    RequestRate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricMethod {
    Reported,
    Counter,
    Histogram,
}

/// One canonical value; `value: null` means unknown, never zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    pub subject: Subject,
    pub metric: MetricName,
    pub value: Option<f64>,
    pub samples: Option<u64>,
    pub method: MetricMethod,
    pub source: String,
    /// Finite histogram bounds in milliseconds; estimates from different
    /// bounds are not comparable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bucket_bounds: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_reason: Option<String>,
}

/// A data-quality note raised while normalising a run.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub code: String,
    pub subject: String,
    pub detail: String,
}

/// The sealable run: sorted, deduplicated and free of raw observations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub schema: String,
    pub header: RunHeader,
    pub services: Vec<Service>,
    pub edges: Vec<Edge>,
    pub metrics: Vec<Metric>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Safe for file names and keys: no separators, no leading dot.
pub fn valid_id(value: &str) -> bool {
    value.len() <= 128
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

impl RunHeader {
    /// Returns every contract violation in the header.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for (field, value) in [
            ("workspace", &self.workspace),
            ("app", &self.app),
            ("run_id", &self.run_id),
            ("scenario.id", &self.scenario.id),
        ] {
            if !valid_id(value) {
                problems.push(format!("header.{field}: invalid identifier {value:?}"));
            }
        }
        if self.revision == 0 {
            problems.push("header.revision: starts at 1".into());
        }
        if !valid_text(&self.version) {
            problems.push("header.version: must be 1..=256 printable characters".into());
        }
        for (key, value) in &self.environment {
            if !valid_id(key) || !valid_text(value) {
                problems.push(format!("header.environment.{key}: invalid key or value"));
            }
        }
        for key in &self.experiment_variables {
            if !self.environment.contains_key(key) {
                problems.push(format!(
                    "header.experiment_variables: {key:?} is not an environment key"
                ));
            }
        }
        if self.window.from_us >= self.window.to_us {
            problems.push("header.window: from_us must be before to_us".into());
        }
        for (field, value) in [
            ("target_ccu", self.load.target_ccu),
            ("actual_ccu", self.load.actual_ccu),
            ("throughput_rps", self.load.throughput_rps),
        ] {
            if value.is_some_and(|value| !value.is_finite() || value < 0.0) {
                problems.push(format!("header.load.{field}: must be finite and >= 0"));
            }
        }
        let mix = &self.load.request_mix;
        if !mix.is_empty() {
            let valid = mix.values().all(|share| (0.0..=1.0).contains(share));
            if !valid || (mix.values().sum::<f64>() - 1.0).abs() > 0.01 {
                problems.push("header.load.request_mix: shares must add up to 1".into());
            }
        }
        for (field, value) in [
            ("topology", self.coverage.topology),
            ("metrics", self.coverage.metrics),
        ] {
            if value.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
                problems.push(format!("header.coverage.{field}: must be within 0..=1"));
            }
        }
        let mut ids = BTreeSet::new();
        for (index, source) in self.sources.iter().enumerate() {
            if !valid_id(&source.id) || !valid_id(&source.kind) || !valid_text(&source.reference) {
                problems.push(format!(
                    "header.sources[{index}]: invalid id, kind or reference"
                ));
            }
            if !ids.insert(&source.id) {
                problems.push(format!(
                    "header.sources[{index}]: duplicate id {:?}",
                    source.id
                ));
            }
            if source
                .sampling_ratio
                .is_some_and(|ratio| !(ratio > 0.0 && ratio <= 1.0))
            {
                problems.push(format!(
                    "header.sources[{index}].sampling_ratio: must be within (0, 1]"
                ));
            }
        }
        if self.sources.is_empty() {
            problems.push("header.sources: at least one source is required".into());
        }
        problems
    }

    pub fn source_kind(&self, id: &str) -> Option<&str> {
        self.sources
            .iter()
            .find(|source| source.id == id)
            .map(|source| source.kind.as_str())
    }
}

impl Run {
    /// Re-checks the references a sealed document must satisfy.
    pub fn problems(&self) -> Vec<String> {
        if self.schema != RUN_SCHEMA {
            return vec![format!(
                "schema: expected {RUN_SCHEMA:?}, got {:?}",
                self.schema
            )];
        }
        let mut problems = self.header.problems();
        let services: BTreeSet<&str> = self.services.iter().map(|s| s.key.as_str()).collect();
        let mut edges = BTreeSet::new();
        for edge in &self.edges {
            if !services.contains(edge.src.as_str()) || !services.contains(edge.dst.as_str()) {
                problems.push(format!("edges: {} has an unknown endpoint", edge.subject()));
            }
            edges.insert(edge.subject());
        }
        for metric in &self.metrics {
            let known = match &metric.subject {
                Subject::Service { service } => services.contains(service.as_str()),
                edge => edges.contains(edge),
            };
            if !known || self.header.source_kind(&metric.source).is_none() {
                problems.push(format!(
                    "metrics: {} has an unknown subject or source",
                    metric.subject
                ));
            }
        }
        problems
    }
}
