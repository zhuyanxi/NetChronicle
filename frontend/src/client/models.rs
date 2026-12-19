//! Wire types for the NetChronicle HTTP API.
//!
//! These mirror the JSON contract documented in `docs/api.md` and verified
//! against a running `netchronicle serve`. Timestamps are microseconds since
//! the Unix epoch unless a field is documented as milliseconds (job
//! scheduling timestamps are milliseconds; see [`Job`] and [`JobRun`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Arbitrary JSON property map; kept ordered so rendered tables are stable.
pub type Props = BTreeMap<String, Value>;

// ---------------------------------------------------------------------------
// Operational endpoints
// ---------------------------------------------------------------------------

/// `GET /v1/health`
#[derive(Debug, Clone, Deserialize)]
pub struct Health {
    pub status: String,
    pub version: String,
    pub worker_id: String,
    /// Epoch microseconds.
    pub started_at: i64,
    pub commit_seq: u64,
    pub metadata_ok: bool,
    pub metrics_ok: bool,
    #[serde(default)]
    pub metrics_reconciliation: MetricsReconciliation,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub workers_enabled: bool,
    /// Liveness verdict: the process is serving requests (NC-021).
    #[serde(default)]
    pub live: bool,
    /// Readiness verdict: metadata, storage, metrics and shutdown state all OK.
    #[serde(default)]
    pub ready: bool,
    /// Convenience mirror of `storage.ok` / `checks.storage`.
    #[serde(default)]
    pub storage_ok: bool,
    #[serde(default)]
    pub shutting_down: bool,
    #[serde(default)]
    pub storage: StorageStatus,
    #[serde(default)]
    pub security: HealthSecurity,
    #[serde(default)]
    pub limits: HealthLimits,
    #[serde(default)]
    pub checks: HealthChecks,
}

impl Health {
    pub fn is_ok(&self) -> bool {
        self.status == "ok"
    }

    /// Readiness is separate from the always-200 `/v1/health` status: a
    /// degraded engine (or one that is shutting down) reports `ready=false`.
    pub fn is_ready(&self) -> bool {
        self.ready && !self.shutting_down
    }

    /// Liveness verdict. Falls back to the legacy `status == "ok"` for
    /// responses from a pre-NC-021 backend that omit the field (which
    /// deserializes to `false`).
    pub fn is_live(&self) -> bool {
        self.live || self.is_ok()
    }
}

/// Storage integrity details from `health.storage` (NC-021).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct StorageStatus {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub snapshot_present: bool,
    #[serde(default)]
    pub snapshot_commit_seq: Option<u64>,
    #[serde(default)]
    pub wal_bytes: u64,
    #[serde(default)]
    pub wal_valid_bytes: u64,
    #[serde(default)]
    pub wal_records: u64,
    #[serde(default)]
    pub wal_truncated_tail: bool,
    #[serde(default)]
    pub segments: u64,
    #[serde(default)]
    pub missing_segments: Vec<u64>,
    #[serde(default)]
    pub issues: Vec<String>,
}

/// Runtime security mode reported by `health.security` (never the token).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HealthSecurity {
    #[serde(default)]
    pub bearer_token_required: bool,
    #[serde(default)]
    pub cors_enabled: bool,
    #[serde(default)]
    pub cors_origins: Vec<String>,
}

/// Effective backend resource limits reported by `health.limits`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HealthLimits {
    #[serde(default)]
    pub max_body_bytes: u64,
    #[serde(default)]
    pub request_timeout_ms: u64,
    #[serde(default)]
    pub rate_limit_rps: u64,
    #[serde(default)]
    pub rate_limit_burst: u64,
    #[serde(default)]
    pub max_in_flight: u64,
}

/// Per-area health verdicts reported by `health.checks`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HealthChecks {
    #[serde(default)]
    pub liveness: bool,
    #[serde(default)]
    pub metadata: bool,
    #[serde(default)]
    pub storage: bool,
    #[serde(default)]
    pub metrics: bool,
    #[serde(default)]
    pub shutting_down: bool,
}

/// Startup metric reconciliation verdict, embedded in health.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MetricsReconciliation {
    #[serde(default)]
    pub healthy: bool,
    #[serde(default)]
    pub scanned_files: u64,
    #[serde(default)]
    pub catalog_segments: u64,
    #[serde(default)]
    pub valid_segments: u64,
    #[serde(default)]
    pub imported_orphans: u64,
    #[serde(default)]
    pub repaired_segment_rows: u64,
    #[serde(default)]
    pub removed_missing_rows: u64,
    #[serde(default)]
    pub removed_corrupt_rows: u64,
    #[serde(default)]
    pub quarantined_files: u64,
    #[serde(default)]
    pub sidecars_recovered: u64,
    #[serde(default)]
    pub orphan_sidecars_removed: u64,
    #[serde(default)]
    pub stale_temps_removed: u64,
    #[serde(default)]
    pub issues: Vec<String>,
}

/// `GET /v1/stats`
#[derive(Debug, Clone, Deserialize)]
pub struct Stats {
    pub graph: GraphStats,
    pub metrics: MetricStats,
    pub watermarks: Watermarks,
    pub config: EngineConfig,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GraphStats {
    #[serde(default)]
    pub entities: u64,
    #[serde(default)]
    pub relations: u64,
    #[serde(default)]
    pub versions: u64,
    #[serde(default)]
    pub anchors: u64,
    /// True Anchor versions only (same value as `anchors`; absent markers are
    /// reported separately in `absent_markers`).
    #[serde(default)]
    pub full_snapshots: u64,
    /// Incremental Patch versions.
    #[serde(default)]
    pub delta_versions: u64,
    /// Explicit disappearance markers (not full snapshots).
    #[serde(default)]
    pub absent_markers: u64,
    #[serde(default)]
    pub anchor_ratio: f64,
    #[serde(default)]
    pub commit_seq: u64,
    #[serde(default)]
    pub interned_symbols: u64,
    #[serde(default)]
    pub wal_bytes: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MetricStats {
    #[serde(default)]
    pub series: u64,
    #[serde(default)]
    pub segments: u64,
    #[serde(default)]
    pub buffered_points: u64,
    #[serde(default)]
    pub points_ingested_since_start: u64,
    #[serde(default)]
    pub segment_bytes: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Watermarks {
    #[serde(default)]
    pub entities: u64,
    #[serde(default)]
    pub relations: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EngineConfig {
    #[serde(default)]
    pub anchor_stride: u64,
    #[serde(default)]
    pub compress_metrics: bool,
    #[serde(default)]
    pub change_ring: u64,
}

/// `GET /v1/capabilities`
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub time_unit: String,
    #[serde(default)]
    pub bitemporal: bool,
    #[serde(default)]
    pub interval_semantics: String,
    #[serde(default)]
    pub queries: Vec<String>,
    #[serde(default)]
    pub write_endpoints: Vec<String>,
    #[serde(default)]
    pub read_endpoints: Vec<String>,
    #[serde(default)]
    pub job_endpoints: Vec<String>,
    #[serde(default)]
    pub docs_endpoints: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------
// Graph snapshots
// ---------------------------------------------------------------------------

/// A vertex as returned by AS OF / DURING.
#[derive(Debug, Clone, Deserialize)]
pub struct Node {
    pub id: u64,
    pub kind: String,
    pub key: String,
    pub valid_from: i64,
    pub valid_to: Option<i64>,
    #[serde(default)]
    pub props: Props,
}

/// An edge as returned by AS OF / DURING.
#[derive(Debug, Clone, Deserialize)]
pub struct Edge {
    pub id: u64,
    pub src: u64,
    pub dst: u64,
    #[serde(rename = "type")]
    pub rel_type: String,
    pub valid_from: i64,
    pub valid_to: Option<i64>,
    #[serde(default)]
    pub props: Props,
    /// Present when `metrics=true` was requested: `{ "rps.avg": 132.4, ... }`.
    #[serde(default)]
    pub metrics: Option<BTreeMap<String, f64>>,
}

/// A half-open valid-time window, resolved to microseconds.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Window {
    pub from: i64,
    pub to: i64,
}

/// Shared pagination metadata for query result pages.
///
/// Query pages use an opaque offset cursor (`cursor` / `next_cursor`, with
/// `offset` / `next_offset` as numeric mirrors). `total` is the full matched
/// row count; `count` is the number of rows in this response. `truncated` is a
/// legacy alias of `has_more` and is true only when another page exists.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PageMeta {
    #[serde(default)]
    pub cursor: String,
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub next_offset: Option<usize>,
    #[serde(default)]
    pub limit: usize,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub has_more: bool,
}

/// `GET /v1/graph/as-of`
#[derive(Debug, Clone, Deserialize)]
pub struct AsOfResponse {
    pub as_of: i64,
    #[serde(default)]
    pub tx: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub node_count: usize,
    #[serde(default)]
    pub edge_count: usize,
    #[serde(default)]
    pub total_nodes: usize,
    #[serde(default)]
    pub total_edges: usize,
    #[serde(flatten)]
    pub page: PageMeta,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
}

/// `GET /v1/graph/during`
#[derive(Debug, Clone, Deserialize)]
pub struct DuringResponse {
    pub window: Window,
    /// Transaction-time belief used for topology; null = latest belief.
    #[serde(default)]
    pub tx: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub node_count: usize,
    #[serde(default)]
    pub edge_count: usize,
    #[serde(default)]
    pub total_nodes: usize,
    #[serde(default)]
    pub total_edges: usize,
    #[serde(flatten)]
    pub page: PageMeta,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
}

/// One property change inside a diff entry.
#[derive(Debug, Clone, Deserialize)]
pub struct PropChange {
    pub key: String,
    #[serde(default)]
    pub before: Value,
    #[serde(default)]
    pub after: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DiffSummary {
    #[serde(default)]
    pub nodes_added: u64,
    #[serde(default)]
    pub nodes_removed: u64,
    #[serde(default)]
    pub nodes_changed: u64,
    #[serde(default)]
    pub edges_added: u64,
    #[serde(default)]
    pub edges_removed: u64,
    #[serde(default)]
    pub edges_changed: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DiffNode {
    pub id: u64,
    pub kind: String,
    pub key: String,
    pub present_before: bool,
    pub present_after: bool,
    #[serde(default)]
    pub changes: Vec<PropChange>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DiffEdge {
    pub id: u64,
    pub src: u64,
    pub dst: u64,
    #[serde(rename = "type")]
    pub rel_type: String,
    pub present_before: bool,
    pub present_after: bool,
    #[serde(default)]
    pub changes: Vec<PropChange>,
}

/// `GET /v1/graph/diff`
#[derive(Debug, Clone, Deserialize)]
pub struct DiffResponse {
    pub t1: i64,
    pub t2: i64,
    /// Transaction-time belief applied to both snapshots; null = latest belief.
    #[serde(default)]
    pub tx: Option<u64>,
    #[serde(default)]
    pub total_nodes: usize,
    #[serde(default)]
    pub total_edges: usize,
    #[serde(flatten)]
    pub page: PageMeta,
    pub summary: DiffSummary,
    #[serde(default)]
    pub nodes: Vec<DiffNode>,
    #[serde(default)]
    pub edges: Vec<DiffEdge>,
}

// ---------------------------------------------------------------------------
// Traverse and path queries
// ---------------------------------------------------------------------------

/// An entity reference in a query request.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Selector {
    pub kind: String,
    pub key: String,
}

/// A window supplied to a query.
#[derive(Debug, Clone, Serialize)]
pub struct WindowIn {
    pub from: String,
    pub to: String,
}

/// A metric predicate for traverse.
#[derive(Debug, Clone, Serialize)]
pub struct MetricPredicate {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    pub value: f64,
}

/// Body of `POST /v1/query/traverse`.
#[derive(Debug, Clone, Serialize, Default)]
pub struct TraverseRequest {
    pub start: Vec<Selector>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowIn>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tx: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel_types: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric: Option<MetricPredicate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Opaque offset cursor over visited nodes (from `next_cursor`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Numeric alias for `cursor`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TraverseNode {
    pub id: u64,
    pub depth: u8,
    #[serde(default)]
    pub via: Option<u64>,
    #[serde(default)]
    pub path: Vec<u64>,
}

/// Response of `POST /v1/query/traverse`.
#[derive(Debug, Clone, Deserialize)]
pub struct TraverseResponse {
    pub as_of: i64,
    #[serde(default)]
    pub tx: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub examined: usize,
    #[serde(default)]
    pub start_count: usize,
    #[serde(flatten)]
    pub page: PageMeta,
    #[serde(default)]
    pub nodes: Vec<TraverseNode>,
    #[serde(default)]
    pub edges: Vec<u64>,
}

/// Body of `POST /v1/query/path`.
#[derive(Debug, Clone, Serialize, Default)]
pub struct PathRequest {
    pub src: Selector,
    pub dst: Selector,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowIn>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tx: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel_types: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agg: Option<String>,
}

/// Response of `POST /v1/query/path`.
#[derive(Debug, Clone, Deserialize)]
pub struct PathResponse {
    pub as_of: i64,
    #[serde(default)]
    pub tx: Option<u64>,
    #[serde(default)]
    pub found: bool,
    #[serde(default)]
    pub hops: u32,
    #[serde(default)]
    pub cost: f64,
    #[serde(default)]
    pub nodes: Vec<u64>,
    #[serde(default)]
    pub edges: Vec<u64>,
}

// ---------------------------------------------------------------------------
// History, metrics, changes
// ---------------------------------------------------------------------------

/// One resolved version interval of an entity.
#[derive(Debug, Clone, Deserialize)]
pub struct EntityVersion {
    pub index: u64,
    pub valid_from: i64,
    pub valid_to: Option<i64>,
    pub commit_seq: u64,
    pub ingested_at: i64,
    pub present: bool,
    #[serde(default)]
    pub props: Props,
}

/// `GET /v1/entities/{kind}/{key}/history`
#[derive(Debug, Clone, Deserialize)]
pub struct HistoryResponse {
    pub kind: String,
    pub key: String,
    pub window: Window,
    #[serde(default)]
    pub tx: Option<u64>,
    #[serde(default)]
    pub version_count: usize,
    #[serde(flatten)]
    pub page: PageMeta,
    #[serde(default)]
    pub versions: Vec<EntityVersion>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MetricSummary {
    #[serde(default)]
    pub count: u64,
    #[serde(default)]
    pub sum: f64,
    #[serde(default)]
    pub avg: f64,
    #[serde(default)]
    pub min: f64,
    #[serde(default)]
    pub max: f64,
    #[serde(default)]
    pub p50: f64,
    #[serde(default)]
    pub p99: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawPoint {
    pub ts: i64,
    pub value: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetricBucket {
    pub ts: i64,
    #[serde(default)]
    pub count: u64,
    #[serde(default)]
    pub avg: f64,
    #[serde(default)]
    pub min: f64,
    #[serde(default)]
    pub max: f64,
}

/// The series portion of a metrics response; `resolution` is the tag.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "resolution", rename_all = "lowercase")]
pub enum MetricSeries {
    Raw {
        #[serde(default)]
        points: Vec<RawPoint>,
    },
    Step {
        #[serde(default)]
        step_us: i64,
        #[serde(default)]
        points: Vec<MetricBucket>,
    },
}

/// `GET /v1/relations/{id}/metrics`
#[derive(Debug, Clone, Deserialize)]
pub struct MetricsResponse {
    pub relation_id: u64,
    pub metric: String,
    pub window: Window,
    #[serde(default)]
    pub summary: Option<MetricSummary>,
    pub series: MetricSeries,
}

impl MetricsResponse {
    /// The values plotted on the chart, regardless of resolution.
    pub fn chart_values(&self) -> Vec<ChartPoint> {
        match &self.series {
            MetricSeries::Raw { points } => points
                .iter()
                .map(|p| ChartPoint {
                    ts: p.ts,
                    value: p.value,
                    min: p.value,
                    max: p.value,
                    count: 1,
                })
                .collect(),
            MetricSeries::Step { points, .. } => points
                .iter()
                .map(|b| ChartPoint {
                    ts: b.ts,
                    value: b.avg,
                    min: b.min,
                    max: b.max,
                    count: b.count,
                })
                .collect(),
        }
    }

    pub fn resolution_label(&self) -> String {
        match &self.series {
            MetricSeries::Raw { .. } => "raw points".to_string(),
            MetricSeries::Step { step_us, .. } => format!("step buckets ({step_us} µs)"),
        }
    }
}

/// One chart-ready value.
#[derive(Debug, Clone, Copy)]
pub struct ChartPoint {
    pub ts: i64,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub count: u64,
}

/// One entry in the change feed.
#[derive(Debug, Clone, Deserialize)]
pub struct Change {
    pub commit_seq: u64,
    /// Zero-based position of this event inside its commit (apply order).
    #[serde(default)]
    pub event_index: u32,
    pub ingested_at: i64,
    pub kind: String,
    pub id: u64,
    pub valid_from: i64,
    #[serde(default)]
    pub absent: bool,
}

/// `GET /v1/changes`
#[derive(Debug, Clone, Deserialize)]
pub struct ChangesResponse {
    /// Normalized cursor the page was requested from.
    #[serde(default)]
    pub cursor: String,
    /// Cursor to pass to the next request; equals `cursor` for an empty page.
    #[serde(default)]
    pub next_cursor: String,
    #[serde(default)]
    pub count: usize,
    /// True when more retained events follow this page.
    #[serde(default)]
    pub has_more: bool,
    /// True when events after the requested cursor may have been dropped.
    #[serde(default)]
    pub gap: bool,
    /// Earliest cursor that still returns a retained event; null when the ring is empty.
    #[serde(default)]
    pub oldest_cursor: Option<String>,
    #[serde(default)]
    pub changes: Vec<Change>,
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

/// A scheduled job. `next_run_at` / `last_run_at` are epoch milliseconds.
#[derive(Debug, Clone, Deserialize)]
pub struct Job {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub interval_secs: u64,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub next_run_at: Option<i64>,
    #[serde(default)]
    pub last_run_at: Option<i64>,
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

/// One job execution. All timestamps are epoch milliseconds.
#[derive(Debug, Clone, Deserialize)]
pub struct JobRun {
    pub id: u64,
    /// Job name; included in both `/v1/jobs` and `/v1/jobs/{name}` runs.
    #[serde(default)]
    pub job: String,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub worker: Option<String>,
    #[serde(default)]
    pub queued_at: Option<i64>,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub finished_at: Option<i64>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// `GET /v1/jobs`
#[derive(Debug, Clone, Deserialize)]
pub struct JobsResponse {
    #[serde(default)]
    pub jobs: Vec<Job>,
    #[serde(default)]
    pub recent_runs: Vec<JobRun>,
}

/// `GET /v1/jobs/{name}`
#[derive(Debug, Clone, Deserialize)]
pub struct JobDetail {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub interval_secs: u64,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub next_run_at: Option<i64>,
    #[serde(default)]
    pub last_run_at: Option<i64>,
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub runs: Vec<JobRun>,
}

/// Response of `POST /v1/jobs/{name}/run`.
#[derive(Debug, Clone, Deserialize)]
pub struct RunJobResponse {
    #[serde(default)]
    pub queued: bool,
    pub run_id: u64,
    pub job: String,
    /// Terminal status for a synchronous `--no-workers` manual run.
    #[serde(default)]
    pub status: Option<String>,
    /// Free-form detail for a synchronous run.
    #[serde(default)]
    pub detail: Option<String>,
    /// Failure message for a synchronous run.
    #[serde(default)]
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Write responses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct EntitiesWriteResponse {
    pub commit_seq: u64,
    #[serde(default)]
    pub accepted: u64,
    #[serde(default)]
    pub new_entities: u64,
    #[serde(default)]
    pub entity_ids: Vec<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RelationsWriteResponse {
    pub commit_seq: u64,
    #[serde(default)]
    pub accepted: u64,
    #[serde(default)]
    pub new_relations: u64,
    #[serde(default)]
    pub relation_ids: Vec<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetricsWriteResponse {
    #[serde(default)]
    pub accepted: u64,
    #[serde(default)]
    pub series_touched: u64,
    #[serde(default)]
    pub series_created: u64,
    #[serde(default)]
    pub skipped_unknown_relations: u64,
    #[serde(default)]
    pub unknown_relation_examples: Vec<String>,
}
