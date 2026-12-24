//! Links between changes and signals, and the bounded upstream impact.
//!
//! Everything here is a lead for a human to verify, never a proven cause.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::compare::{kind_of, service_subject, Change, MetricDelta, Signal, TopologyDiff};
use crate::model::{MetricName, Run, ServiceKind, Subject};
use crate::rules::ImpactRules;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// A call that exists in both runs got slower or fails more often.
    DegradedDependency,
    /// A call that only the candidate makes.
    NewDependency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceLevel {
    /// Directly measured, without a supporting link.
    Observation,
    /// Several measurements move together; the cause is unverified.
    CorrelatedLead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SupportCode {
    /// Calls from other services to the same callee regressed as well.
    OtherCallersDegraded,
    CalleeLoadIncreased,
    CallVolumeIncreased,
    CallerDegraded,
    NewCallerOnCallee,
    NewCallFromCaller,
}

/// Locator of a row in the report's metric or topology section.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
pub struct EvidenceRef {
    pub subject: Subject,
    /// Absent when the evidence is the topology change itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<MetricName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Support {
    pub code: SupportCode,
    pub evidence: Vec<EvidenceRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NextCheck {
    InspectTraces,
    InspectDatabaseCalls,
    CaptureCpuProfile,
    ReviewCallIntroduction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Finding {
    pub rank: usize,
    pub kind: FindingKind,
    pub level: EvidenceLevel,
    pub subject: Subject,
    /// The measurement or change that raised the finding.
    pub trigger: Vec<EvidenceRef>,
    pub supports: Vec<Support>,
    /// Data that would strengthen or refute the finding but is not available.
    pub gaps: Vec<String>,
    pub next_checks: Vec<NextCheck>,
}

/// Fast lookup of metric rows by subject.
struct Signals<'a> {
    rows: BTreeMap<&'a Subject, Vec<&'a MetricDelta>>,
    inbound: BTreeMap<&'a str, Vec<Subject>>,
}

impl<'a> Signals<'a> {
    fn new(run: &'a Run, metrics: &'a [MetricDelta]) -> Self {
        let mut index: BTreeMap<&Subject, Vec<&MetricDelta>> = BTreeMap::new();
        for metric in metrics {
            index.entry(&metric.subject).or_default().push(metric);
        }
        let mut inbound: BTreeMap<&str, Vec<Subject>> = BTreeMap::new();
        for edge in &run.edges {
            inbound.entry(&edge.dst).or_default().push(edge.subject());
        }
        Signals {
            rows: index,
            inbound,
        }
    }

    fn matching(&self, subject: &Subject, wanted: Signal) -> Vec<EvidenceRef> {
        self.rows
            .get(subject)
            .into_iter()
            .flatten()
            .filter(|metric| metric.signal == wanted)
            .map(|metric| EvidenceRef {
                subject: subject.clone(),
                metric: Some(metric.metric),
            })
            .collect()
    }

    fn degraded(&self, subject: &Subject) -> bool {
        !self.matching(subject, Signal::Regressed).is_empty()
    }

    /// Whether latency or errors got a verdict for the subject.
    fn health_evaluated(&self, subject: &Subject) -> bool {
        self.rows.get(subject).into_iter().flatten().any(|metric| {
            metric.metric != MetricName::RequestRate && metric.signal != Signal::NotEvaluated
        })
    }

    fn inbound(&self, service: &str) -> &[Subject] {
        self.inbound.get(service).map_or(&[], Vec::as_slice)
    }

    /// Subjects that describe how a service responds: its own metrics, or the
    /// calls it receives when it reports none.
    fn health_subjects(&self, service: &str) -> Vec<Subject> {
        let own = service_subject(service);
        if self.health_evaluated(&own) {
            vec![own]
        } else {
            self.inbound(service).to_vec()
        }
    }

    fn service_status(&self, service: &str) -> ImpactStatus {
        let subjects = self.health_subjects(service);
        if subjects.iter().any(|subject| self.degraded(subject)) {
            ImpactStatus::AlsoDegraded
        } else if subjects
            .iter()
            .any(|subject| self.health_evaluated(subject))
        {
            ImpactStatus::NoDegradationObserved
        } else {
            ImpactStatus::NotEvaluated
        }
    }
}

pub fn findings(candidate: &Run, topology: &TopologyDiff, metrics: &[MetricDelta]) -> Vec<Finding> {
    let signals = Signals::new(candidate, metrics);
    let added: BTreeSet<&Subject> = topology
        .edges
        .iter()
        .filter(|delta| delta.change == Change::Added)
        .map(|delta| &delta.subject)
        .collect();
    let added_refs = |keep: &dyn Fn(&str, &str) -> bool, except: &Subject| -> Vec<EvidenceRef> {
        added
            .iter()
            .filter(|subject| **subject != except)
            .filter(|subject| matches!(subject, Subject::Edge { src, dst, .. } if keep(src, dst)))
            .map(|subject| EvidenceRef {
                subject: (*subject).clone(),
                metric: None,
            })
            .collect()
    };

    let mut out = Vec::new();
    for edge in &candidate.edges {
        let subject = edge.subject();
        let is_new = added.contains(&subject);
        let trigger = if is_new {
            vec![EvidenceRef {
                subject: subject.clone(),
                metric: None,
            }]
        } else {
            signals.matching(&subject, Signal::Regressed)
        };
        if trigger.is_empty() {
            continue;
        }
        let callee = service_subject(&edge.dst);
        let regressed = |subjects: Vec<Subject>| -> Vec<EvidenceRef> {
            subjects
                .iter()
                .filter(|other| **other != subject)
                .flat_map(|other| signals.matching(other, Signal::Regressed))
                .collect()
        };
        // With one caller, the callee's total is this call measured again.
        let shared = signals.inbound(&edge.dst).len() > 1;
        let supports: Vec<Support> = [
            (
                SupportCode::OtherCallersDegraded,
                regressed(signals.inbound(&edge.dst).to_vec()),
            ),
            (
                SupportCode::CalleeLoadIncreased,
                if shared {
                    signals.matching(&callee, Signal::Increased)
                } else {
                    Vec::new()
                },
            ),
            (
                SupportCode::CallVolumeIncreased,
                signals.matching(&subject, Signal::Increased),
            ),
            (
                SupportCode::CallerDegraded,
                regressed(signals.health_subjects(&edge.src)),
            ),
            (
                SupportCode::NewCallerOnCallee,
                added_refs(&|_, dst| dst == edge.dst, &subject),
            ),
            (
                SupportCode::NewCallFromCaller,
                added_refs(&|src, dst| src == edge.src && dst != edge.dst, &subject),
            ),
        ]
        .into_iter()
        .filter(|(_, evidence)| !evidence.is_empty())
        .map(|(code, evidence)| Support { code, evidence })
        .collect();

        let mut gaps = Vec::new();
        if is_new {
            gaps.push("no_baseline_for_new_dependency".to_string());
        }
        for (name, service) in [("caller", &edge.src), ("callee", &edge.dst)] {
            if signals.service_status(service) == ImpactStatus::NotEvaluated {
                gaps.push(format!("{name}_health_not_evaluated"));
            }
        }
        gaps.push("cpu_profile_not_collected".into());

        let mut next_checks = vec![NextCheck::InspectTraces];
        if kind_of(candidate, &edge.dst) == Some(ServiceKind::Database) {
            next_checks.push(NextCheck::InspectDatabaseCalls);
        }
        next_checks.push(if is_new {
            NextCheck::ReviewCallIntroduction
        } else {
            NextCheck::CaptureCpuProfile
        });

        out.push(Finding {
            rank: 0,
            kind: if is_new {
                FindingKind::NewDependency
            } else {
                FindingKind::DegradedDependency
            },
            level: if supports.is_empty() {
                EvidenceLevel::Observation
            } else {
                EvidenceLevel::CorrelatedLead
            },
            subject,
            trigger,
            supports,
            gaps,
            next_checks,
        });
    }
    out.sort_by(|a, b| {
        (a.kind, b.supports.len(), &a.subject).cmp(&(b.kind, a.supports.len(), &b.subject))
    });
    for (index, finding) in out.iter_mut().enumerate() {
        finding.rank = index + 1;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImpactStatus {
    /// Reachable, and its own latency or errors regressed too.
    AlsoDegraded,
    /// Reachable, but its own metrics stayed within the thresholds.
    NoDegradationObserved,
    /// Reachable; its own health could not be judged.
    NotEvaluated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImpactedService {
    pub service: String,
    pub depth: u32,
    /// The call that connects it to the previous step.
    pub via: Subject,
    /// False when the call is only declared, not seen as traffic.
    pub via_observed: bool,
    pub status: ImpactStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Impact {
    /// Degraded services without a degraded dependency of their own.
    pub roots: Vec<String>,
    pub upstream: Vec<ImpactedService>,
    pub max_depth: u32,
    pub max_services: usize,
    /// More callers exist beyond the depth or service limit.
    pub truncated: bool,
}

pub fn impact(candidate: &Run, metrics: &[MetricDelta], limits: &ImpactRules) -> Impact {
    let signals = Signals::new(candidate, metrics);
    let mut suspects = BTreeSet::new();
    let mut degraded_callers = BTreeSet::new();
    for edge in &candidate.edges {
        if signals.degraded(&edge.subject()) {
            suspects.insert(edge.dst.as_str());
            if edge.src != edge.dst {
                degraded_callers.insert(edge.src.as_str());
            }
        }
    }
    for service in &candidate.services {
        if signals.degraded(&service_subject(&service.key)) {
            suspects.insert(&service.key);
        }
    }
    let mut roots: BTreeSet<&str> = suspects.difference(&degraded_callers).copied().collect();
    if roots.is_empty() {
        // Every suspect sits on a cycle of degraded calls.
        roots = suspects;
    }

    let mut callers: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for edge in &candidate.edges {
        callers.entry(edge.dst.as_str()).or_default().push(edge);
    }
    let mut seen = roots.clone();
    let mut queue: VecDeque<(&str, u32)> = roots.iter().map(|root| (*root, 0)).collect();
    let mut upstream = Vec::new();
    let mut truncated = false;
    while let Some((service, depth)) = queue.pop_front() {
        for edge in callers.get(service).into_iter().flatten() {
            if seen.contains(edge.src.as_str()) {
                continue;
            }
            if depth == limits.max_depth || upstream.len() == limits.max_services {
                truncated = true;
                continue;
            }
            seen.insert(&edge.src);
            upstream.push(ImpactedService {
                service: edge.src.clone(),
                depth: depth + 1,
                via: edge.subject(),
                via_observed: edge.is_observed(),
                status: signals.service_status(&edge.src),
            });
            queue.push_back((&edge.src, depth + 1));
        }
    }
    Impact {
        roots: roots.into_iter().map(str::to_string).collect(),
        upstream,
        max_depth: limits.max_depth,
        max_services: limits.max_services,
        truncated,
    }
}
