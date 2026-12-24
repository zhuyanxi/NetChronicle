//! Raw run package: what an importer or a customer script hands over.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::model::{EdgeEvidence, RunHeader, ServiceKind};

pub const INPUT_SCHEMA: &str = "netchronicle.run-input/v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RunInput {
    pub schema: String,
    pub header: RunHeader,
    #[serde(default)]
    pub identity: Identity,
    pub services: Vec<ServiceObservation>,
    pub edges: Vec<EdgeObservation>,
    pub metrics: Vec<MetricObservation>,
}

/// Explicit cluster mapping; clusters are never matched by name alone.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    /// Physical cluster name to logical scope; `""` is the default scope.
    #[serde(default)]
    pub cluster_aliases: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkloadRef {
    #[serde(default)]
    pub cluster: Option<String>,
    pub namespace: String,
    pub service: String,
    /// Accepted for convenience and dropped: pods are not identities.
    #[serde(default)]
    pub pod: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ServiceObservation {
    pub workload: WorkloadRef,
    pub kind: ServiceKind,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EdgeObservation {
    pub src: WorkloadRef,
    pub dst: WorkloadRef,
    pub rel: String,
    pub evidence: EdgeEvidence,
    pub source: String,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SubjectRef {
    Service {
        service: WorkloadRef,
    },
    Edge {
        src: WorkloadRef,
        dst: WorkloadRef,
        rel: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputMetric {
    /// Reported P99 or a latency histogram.
    Latency,
    /// Request counter.
    Requests,
    /// Failed-request counter.
    Errors,
    /// Error rate computed by the source.
    ErrorRate,
    /// Request rate computed by the source.
    RequestRate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Us,
    Ms,
    S,
    Count,
    Ratio,
    Percent,
    Rps,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MetricObservation {
    pub subject: SubjectRef,
    pub metric: InputMetric,
    pub unit: Unit,
    pub source: String,
    /// Identity of the raw series, so a repeated upload is not counted twice.
    pub series: String,
    pub measurement: Measurement,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Measurement {
    Reported {
        value: f64,
        #[serde(default)]
        samples: Option<u64>,
    },
    Counter {
        points: Vec<Point>,
    },
    /// Cumulative `le` buckets, each a counter over time.
    Histogram {
        buckets: Vec<Bucket>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub ts_us: i64,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Bucket {
    /// Upper bound in the observation's unit; `null` is `+Inf`.
    pub le: Option<f64>,
    pub points: Vec<Point>,
}
