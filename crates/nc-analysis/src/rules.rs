//! Versioned comparability and regression rules.
//!
//! The defaults are starting points for a pilot, not universal thresholds.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::{AnalysisError, AnalysisResult};
use crate::model::{valid_id, MetricName};

pub const RULES_SCHEMA: &str = "netchronicle.rules/v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub schema: String,
    pub version: String,
    pub comparability: ComparabilityRules,
    pub signals: SignalRules,
    pub impact: ImpactRules,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ComparabilityRules {
    /// Allowed relative difference of achieved CCU and throughput.
    pub max_load_delta: f64,
    /// Allowed difference of any request share, in share points (0..=1).
    pub max_mix_delta: f64,
    pub max_duration_delta: f64,
    pub min_window_secs: f64,
    pub min_topology_coverage: f64,
    pub min_metric_coverage: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SignalRules {
    pub min_samples: u64,
    /// Milliseconds.
    pub latency_p99: Threshold,
    /// Ratio, so 0.001 is 0.1 percentage points.
    pub error_rate: Threshold,
    /// Requests per second.
    pub request_rate: Threshold,
}

/// Both limits must be reached; without a usable baseline only `absolute` applies.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Threshold {
    pub absolute: f64,
    pub relative: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImpactRules {
    pub max_depth: u32,
    pub max_services: usize,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            schema: RULES_SCHEMA.into(),
            version: "default-1".into(),
            comparability: ComparabilityRules {
                max_load_delta: 0.05,
                max_mix_delta: 0.05,
                max_duration_delta: 0.10,
                min_window_secs: 300.0,
                min_topology_coverage: 0.95,
                min_metric_coverage: 0.95,
            },
            signals: SignalRules {
                min_samples: 1_000,
                latency_p99: Threshold {
                    absolute: 5.0,
                    relative: 0.20,
                },
                error_rate: Threshold {
                    absolute: 0.001,
                    relative: 0.50,
                },
                request_rate: Threshold {
                    absolute: 10.0,
                    relative: 0.20,
                },
            },
            impact: ImpactRules {
                max_depth: 3,
                max_services: 200,
            },
        }
    }
}

impl Rules {
    pub fn threshold(&self, metric: MetricName) -> Threshold {
        match metric {
            MetricName::LatencyP99 => self.signals.latency_p99,
            MetricName::ErrorRate => self.signals.error_rate,
            MetricName::RequestRate => self.signals.request_rate,
        }
    }

    pub fn validate(&self) -> AnalysisResult<()> {
        let mut problems = Vec::new();
        if self.schema != RULES_SCHEMA {
            problems.push(format!("rules.schema: expected {RULES_SCHEMA:?}"));
        }
        if !valid_id(&self.version) {
            problems.push("rules.version: invalid identifier".into());
        }
        let limits = [
            self.comparability.max_load_delta,
            self.comparability.max_mix_delta,
            self.comparability.max_duration_delta,
            self.comparability.min_window_secs,
            self.comparability.min_topology_coverage,
            self.comparability.min_metric_coverage,
            self.signals.latency_p99.absolute,
            self.signals.latency_p99.relative,
            self.signals.error_rate.absolute,
            self.signals.error_rate.relative,
            self.signals.request_rate.absolute,
            self.signals.request_rate.relative,
        ];
        if limits
            .iter()
            .any(|limit| !limit.is_finite() || *limit < 0.0)
        {
            problems.push("rules: limits must be finite and >= 0".into());
        }
        if !(1..=10).contains(&self.impact.max_depth)
            || !(1..=1_000).contains(&self.impact.max_services)
        {
            problems.push("rules.impact: max_depth must be 1..=10, max_services 1..=1000".into());
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(AnalysisError::Invalid(problems))
        }
    }
}
