//! Wire types and calls for `/v1/analysis`.

use std::collections::BTreeMap;

use reqwest::Method;
use reqwest::header::ETAG;
use serde::Deserialize;
use serde_json::json;

use super::{ApiClient, ApiError, encode_segment};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct App {
    pub workspace: String,
    pub app: String,
}

#[derive(Debug, Deserialize)]
struct Apps {
    apps: Vec<App>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Window {
    pub from_us: i64,
    pub to_us: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Coverage {
    pub topology: Option<f64>,
    pub metrics: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunItem {
    pub run_id: String,
    pub revision: u32,
    pub version: String,
    pub scenario: String,
    pub target_ccu: Option<f64>,
    pub window: Window,
    pub coverage: Coverage,
    pub services: usize,
    pub edges: usize,
    pub diagnostics: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Runs {
    pub runs: Vec<RunItem>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunLabel {
    pub run_id: String,
    pub revision: u32,
    pub version: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReportItem {
    pub report_id: String,
    pub outcome: String,
    pub baseline: RunLabel,
    pub candidate: RunLabel,
    pub rules_version: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Reports {
    pub reports: Vec<ReportItem>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub subject: String,
    pub detail: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SealedRun {
    pub workspace: String,
    pub app: String,
    pub run_id: String,
    pub revision: u32,
    pub already_sealed: bool,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Deserialize)]
struct Comparison {
    report: ReportItem,
}

/// `run_id`, or `run_id@revision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRef {
    pub run_id: String,
    pub revision: Option<u32>,
}

impl RunRef {
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let (run_id, revision) = match raw.split_once('@') {
            Some((id, revision)) => (id, Some(revision.parse().ok().filter(|r| *r > 0)?)),
            None => (raw, None),
        };
        (!run_id.is_empty()).then(|| RunRef {
            run_id: run_id.to_string(),
            revision,
        })
    }
}

/// Exported files, passed on byte for byte.
#[derive(Debug, Default)]
pub struct ImportFiles {
    pub manifest: String,
    pub k6: String,
    pub prometheus: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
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

impl Subject {
    pub fn label(&self) -> String {
        match self {
            Subject::Service { service } => service.clone(),
            Subject::Edge { src, dst, rel } => format!("{src} → {dst} ({rel})"),
        }
    }

    /// The service to open for this subject; for a call, the callee.
    pub fn focus(&self) -> &str {
        match self {
            Subject::Service { service } => service,
            Subject::Edge { dst, .. } => dst,
        }
    }

    pub fn touches(&self, name: &str) -> bool {
        match self {
            Subject::Service { service } => service == name,
            Subject::Edge { src, dst, .. } => src == name || dst == name,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Scenario {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Load {
    pub target_ccu: Option<f64>,
    pub actual_ccu: Option<f64>,
    pub throughput_rps: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    pub id: String,
    pub kind: String,
    pub reference: String,
    pub sampling_ratio: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunHeader {
    pub run_id: String,
    pub revision: u32,
    pub version: String,
    pub scenario: Scenario,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    pub load: Load,
    pub window: Window,
    pub sources: Vec<Source>,
    pub coverage: Coverage,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunSummary {
    pub digest: String,
    pub header: RunHeader,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rules {
    pub version: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Reason {
    pub status: String,
    pub code: String,
    pub detail: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Comparability {
    pub status: String,
    pub reasons: Vec<Reason>,
    pub changed_variables: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DiffCounts {
    pub baseline_total: usize,
    pub candidate_total: usize,
    pub net: i64,
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FieldChange {
    pub field: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Delta {
    pub subject: Subject,
    pub change: String,
    #[serde(default)]
    pub fields: Vec<FieldChange>,
    #[serde(default)]
    pub unknown_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TopologyDiff {
    pub service_counts: DiffCounts,
    pub edge_counts: DiffCounts,
    pub services: Vec<Delta>,
    pub edges: Vec<Delta>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetricValue {
    pub value: Option<f64>,
    pub samples: Option<u64>,
    pub source: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetricDelta {
    pub subject: Subject,
    pub metric: String,
    pub baseline: Option<MetricValue>,
    pub candidate: Option<MetricValue>,
    pub absolute: Option<f64>,
    pub relative: Option<f64>,
    pub signal: String,
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EvidenceRef {
    pub subject: Subject,
    #[serde(default)]
    pub metric: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Support {
    pub code: String,
    pub evidence: Vec<EvidenceRef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Finding {
    pub rank: usize,
    pub kind: String,
    pub level: String,
    pub subject: Subject,
    pub trigger: Vec<EvidenceRef>,
    pub supports: Vec<Support>,
    pub gaps: Vec<String>,
    pub next_checks: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImpactedService {
    pub service: String,
    pub depth: u32,
    pub via: Subject,
    pub via_observed: bool,
    pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Impact {
    pub roots: Vec<String>,
    pub upstream: Vec<ImpactedService>,
    pub max_depth: u32,
    pub max_services: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Report {
    pub analyzer: String,
    pub report_id: String,
    pub app: String,
    pub outcome: String,
    pub not_evaluated: usize,
    pub baseline: RunSummary,
    pub candidate: RunSummary,
    pub rules: Rules,
    pub comparability: Comparability,
    pub topology: TopologyDiff,
    pub metrics: Vec<MetricDelta>,
    pub findings: Vec<Finding>,
    pub impact: Impact,
}

/// A sealed document exactly as the engine stores it.
#[derive(Debug, Clone)]
pub struct Document {
    pub digest: String,
    pub body: Vec<u8>,
}

fn page_query(scope: &App, cursor: Option<&str>) -> Vec<(&'static str, String)> {
    let mut query = vec![
        ("workspace", scope.workspace.clone()),
        ("app", scope.app.clone()),
    ];
    if let Some(cursor) = cursor {
        query.push(("cursor", cursor.to_string()));
    }
    query
}

impl ApiClient {
    pub async fn analysis_apps(&self) -> Result<Vec<App>, ApiError> {
        let path = "/v1/analysis/apps";
        let value = self.get(path, &[]).await?;
        Ok(self.decode::<Apps>(value, path)?.apps)
    }

    pub async fn analysis_runs(&self, scope: &App, cursor: Option<&str>) -> Result<Runs, ApiError> {
        let path = "/v1/analysis/runs";
        let value = self.get(path, &page_query(scope, cursor)).await?;
        self.decode(value, path)
    }

    pub async fn analysis_reports(
        &self,
        scope: &App,
        cursor: Option<&str>,
    ) -> Result<Reports, ApiError> {
        let path = "/v1/analysis/reports";
        let value = self.get(path, &page_query(scope, cursor)).await?;
        self.decode(value, path)
    }

    pub async fn import_run(&self, files: &ImportFiles) -> Result<SealedRun, ApiError> {
        let path = "/v1/analysis/imports/k6-prometheus";
        let body = json!({
            "manifest": files.manifest,
            "k6": files.k6,
            "prometheus": files.prometheus,
        });
        let value = self.post(path, &body).await?;
        self.decode(value, path)
    }

    pub async fn compare_runs(
        &self,
        scope: &App,
        baseline: &RunRef,
        candidate: &RunRef,
    ) -> Result<ReportItem, ApiError> {
        let path = "/v1/analysis/reports";
        let run = |run: &RunRef| json!({ "run_id": run.run_id, "revision": run.revision });
        let body = json!({
            "workspace": scope.workspace,
            "app": scope.app,
            "baseline": run(baseline),
            "candidate": run(candidate),
        });
        let value = self.post(path, &body).await?;
        Ok(self.decode::<Comparison>(value, path)?.report)
    }

    pub async fn report_document(
        &self,
        scope: &App,
        report_id: &str,
        format: &str,
    ) -> Result<Document, ApiError> {
        let path = report_path(scope, report_id);
        let query = [("format", format.to_string())];
        let raw = self.request(Method::GET, &path, &query, None).await?;
        let digest = raw
            .headers
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .trim_matches('"')
            .to_string();
        Ok(Document {
            digest,
            body: raw.body,
        })
    }

    /// The report with the digest of the document it came from.
    pub async fn report(&self, scope: &App, report_id: &str) -> Result<(Report, String), ApiError> {
        let document = self.report_document(scope, report_id, "json").await?;
        let path = report_path(scope, report_id);
        let value = serde_json::from_slice(&document.body).unwrap_or_default();
        Ok((self.decode(value, &path)?, document.digest))
    }
}

fn report_path(scope: &App, report_id: &str) -> String {
    format!(
        "/v1/analysis/reports/{}/{}/{}",
        encode_segment(&scope.workspace),
        encode_segment(&scope.app),
        encode_segment(report_id)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_references_accept_an_optional_positive_revision() {
        let parsed = RunRef::parse(" load-42@3 ").unwrap();
        assert_eq!(
            (parsed.run_id.as_str(), parsed.revision),
            ("load-42", Some(3))
        );
        assert_eq!(RunRef::parse("load-42").unwrap().revision, None);
        for bad in ["", "@1", "load@", "load@0", "load@x"] {
            assert_eq!(RunRef::parse(bad), None, "{bad:?}");
        }
    }
}
