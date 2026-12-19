//! OpenAPI component schemas for the HTTP API.
//!
//! Request DTOs live in [`super::dto`]; this module holds the response models
//! referenced by the `utoipa::path` annotations, the shared error envelope and
//! the wire enums shared by requests and responses.
//!
//! Handlers still render `serde_json::Value` so that response shape stays an
//! explicit, reviewable choice at each call site. These structs document that
//! shape; the HTTP tests in `crates/nc-server/tests/http.rs` pin the important
//! fields against real responses and the generated OpenAPI document.
//!
//! Timestamps are microseconds since the Unix epoch. Fields that are always
//! present in the JSON but may be `null` (for example `tx` or `next_cursor`)
//! use `Option<T>` with `#[schema(required = true)]` so the schema lists them
//! in `required` while keeping them nullable.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{PartialSchema, ToSchema};

// ---------------------------------------------------------------------------
// Shared enums
// ---------------------------------------------------------------------------

/// Wire values accepted for `direction` on TRAVERSE and PATH.
///
/// The canonical values are `out`, `in` and `both`. The request parser also
/// accepts the documented long spellings (`outgoing`, `incoming`, `either`);
/// they are aliases and are not listed as separate enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum Direction {
    /// Outgoing edges (default).
    #[serde(rename = "out")]
    Out,
    /// Incoming edges.
    #[serde(rename = "in")]
    In,
    /// Edges in either direction.
    #[serde(rename = "both")]
    Both,
}

/// Wire values accepted for metric `agg` and path metric weights.
///
/// The request parser also accepts `mean` as an alias for `avg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum Aggregation {
    /// Arithmetic mean (default).
    #[serde(rename = "avg")]
    Avg,
    /// Sum of the samples.
    #[serde(rename = "sum")]
    Sum,
    /// Largest sample.
    #[serde(rename = "max")]
    Max,
    /// Smallest sample.
    #[serde(rename = "min")]
    Min,
    /// Number of samples.
    #[serde(rename = "count")]
    Count,
    /// 99th percentile.
    #[serde(rename = "p99")]
    P99,
}

/// Comparison operator accepted by a metric predicate.
///
/// The request parser also accepts the word aliases `gt`, `gte`, `ge`, `lt`,
/// `lte` and `le`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum CompareOp {
    /// Greater than (`>`); alias `gt`.
    #[serde(rename = ">")]
    Gt,
    /// Greater than or equal (`>=`); alias `gte`/`ge`.
    #[serde(rename = ">=")]
    Gte,
    /// Less than (`<`); alias `lt`.
    #[serde(rename = "<")]
    Lt,
    /// Less than or equal (`<=`); alias `lte`/`le`.
    #[serde(rename = "<=")]
    Lte,
}

/// Cost model accepted by `weight` on PATH.
///
/// `hop` is accepted as an alias for `hops`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum PathWeight {
    /// Minimise the number of hops (default).
    #[serde(rename = "hops")]
    Hops,
    /// Minimise the sum of the chosen aggregate of `metric` over the window.
    #[serde(rename = "metric")]
    Metric,
}

/// Mutation applied by an entity or relation event.
///
/// The request parser also accepts `put` and `create` as aliases for `upsert`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum EntityOp {
    /// Record the supplied properties (default).
    #[serde(rename = "upsert")]
    Upsert,
    /// Record a disappearance marker.
    #[serde(rename = "delete")]
    Delete,
}

/// Resolution of a relation metric series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum Resolution {
    /// One point per stored sample.
    #[serde(rename = "raw")]
    Raw,
    /// Downsampled fixed-width buckets.
    #[serde(rename = "step")]
    Step,
}

/// Kind of a change-feed event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum ChangeKind {
    /// A vertex version or disappearance.
    #[serde(rename = "entity")]
    Entity,
    /// An edge version or disappearance.
    #[serde(rename = "relation")]
    Relation,
}

// ---------------------------------------------------------------------------
// Shared value types
// ---------------------------------------------------------------------------

/// One property value in a result or a diff.
///
/// Property values are untyped JSON scalars: null, boolean, integer, number or
/// string. Missing properties are represented by the absence of a key, never
/// by a stored `null`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum PropValue {
    /// Explicit null (used by a diff when a key is absent on one side).
    Null,
    /// Boolean value.
    Bool(bool),
    /// Signed 64-bit integer.
    Int(i64),
    /// 64-bit floating point number.
    Float(f64),
    /// UTF-8 string.
    Str(String),
}

/// External vertex identity used in selectors and relation events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EntityRefDto {
    /// Node kind, e.g. `container`.
    #[schema(example = "container")]
    pub kind: String,
    /// Stable business key, e.g. `docker://api-7d9`.
    #[schema(example = "docker://api-7d9")]
    pub key: String,
}

/// A valid-time window echoed in responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WindowRange {
    /// Window start, inclusive (microseconds since the Unix epoch).
    pub from: i64,
    /// Window end, exclusive (microseconds since the Unix epoch).
    pub to: i64,
}

/// Shared error envelope for every non-2xx JSON response.
///
/// Extractor rejections (malformed JSON, bad query/path parameters, wrong
/// content type, oversized bodies) and handler errors all use this shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    /// Error detail.
    pub error: ErrorBody,
}

/// Error code and human-readable message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ErrorBody {
    /// Stable machine-readable code: `invalid_argument` (400),
    /// `invalid_body` (422), `not_found` (404), `route_not_found` (404),
    /// `method_not_allowed` (405), `payload_too_large` (413),
    /// `unsupported_media_type` (415), `internal` (500) or `unavailable`
    /// (503).
    #[schema(example = "invalid_argument")]
    pub code: String,
    /// Human-readable detail for logs and operator display.
    #[schema(example = "entities must not be empty")]
    pub message: String,
}

/// Hand-built so the envelope is one self-contained schema with the documented
/// `error.code` / `error.message` properties and required arrays (a derived
/// schema would only `$ref` a separate ErrorBody component).
impl PartialSchema for ErrorEnvelope {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{ObjectBuilder, SchemaType, Type};

        let error = ObjectBuilder::new()
            .schema_type(SchemaType::Type(Type::Object))
            .description(Some("Error detail."))
            .property(
                "code",
                ObjectBuilder::new()
                    .schema_type(SchemaType::Type(Type::String))
                    .description(Some(
                        "Stable machine-readable code: `invalid_argument` (400), \
                         `invalid_body` (422), `not_found` (404), `route_not_found` (404), \
                         `method_not_allowed` (405), `payload_too_large` (413), \
                         `unsupported_media_type` (415), `internal` (500) or `unavailable` (503).",
                    ))
                    .examples([json!("invalid_argument")]),
            )
            .property(
                "message",
                ObjectBuilder::new()
                    .schema_type(SchemaType::Type(Type::String))
                    .description(Some("Human-readable detail for logs and operator display."))
                    .examples([json!("entities must not be empty")]),
            )
            .required("code")
            .required("message");

        ObjectBuilder::new()
            .schema_type(SchemaType::Type(Type::Object))
            .description(Some(
                "Shared error envelope for every non-2xx JSON response.\n\n\
                 Extractor rejections (malformed JSON, bad query/path parameters, wrong \
                 content type, oversized bodies) and handler errors all use this shape.",
            ))
            .property("error", error)
            .required("error")
            .examples([json!({
                "error": {"code": "invalid_argument", "message": "entities must not be empty"}
            })])
            .into()
    }
}

impl ToSchema for ErrorEnvelope {}

// ---------------------------------------------------------------------------
// Operations: health, stats, capabilities
// ---------------------------------------------------------------------------

/// Storage readiness probe embedded in `/v1/health` and `/v1/health/ready`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StorageHealth {
    /// True when the probe found no issue.
    pub ok: bool,
    /// Whether a snapshot file is present (true for a loaded snapshot and for
    /// a file that exists but failed to load).
    pub snapshot_present: bool,
    /// Commit sequence of the loaded snapshot; null when absent or unreadable.
    #[schema(required = true)]
    pub snapshot_commit_seq: Option<u64>,
    /// Current size of `graph/graph.wal` in bytes.
    pub wal_bytes: u64,
    /// End offset of the last intact WAL frame.
    pub wal_valid_bytes: u64,
    /// Number of intact WAL records scanned.
    pub wal_records: usize,
    /// True when the WAL ends with a torn or corrupt frame/header.
    pub wal_truncated_tail: bool,
    /// Number of metric segments in the live catalog.
    pub segments: usize,
    /// Segment ids whose file is missing or unreadable.
    pub missing_segments: Vec<u64>,
    /// Human-readable probe issues; empty when `ok`.
    pub issues: Vec<String>,
}

/// Effective security configuration reported by `/v1/health`.
///
/// The bearer token itself is never reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SecurityHealth {
    /// True when `NC_API_TOKEN` is configured and bearer auth is enforced.
    pub bearer_token_required: bool,
    /// True when `NC_CORS_ORIGINS` is configured and CORS headers are emitted.
    pub cors_enabled: bool,
    /// Normalized CORS allow-list; empty when disabled, `*` allows any origin.
    pub cors_origins: Vec<String>,
}

/// Effective request limits reported by `/v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LimitsHealth {
    /// Maximum request body size in bytes (`NC_MAX_BODY_BYTES`).
    pub max_body_bytes: u64,
    /// Per-request timeout in milliseconds, `0` when disabled.
    pub request_timeout_ms: u64,
    /// Per-IP token-bucket refill rate per second, `0` when disabled.
    pub rate_limit_rps: u32,
    /// Effective token-bucket burst capacity (`0` when rate limiting is off).
    pub rate_limit_burst: u32,
    /// Maximum concurrent in-flight requests, `0` when disabled.
    pub max_in_flight: u32,
}

/// Individual readiness check results embedded in `/v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HealthChecks {
    /// Process is alive and serving requests.
    pub liveness: bool,
    /// SQLite metadata quick check passed.
    pub metadata: bool,
    /// Snapshot, WAL and metric segment probe passed.
    pub storage: bool,
    /// Startup metric reconciliation found no issues.
    pub metrics: bool,
    /// Graceful shutdown is in progress.
    pub shutting_down: bool,
}

/// Startup metric reconciliation totals embedded in `/v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MetricsReconciliation {
    /// True when reconciliation recorded no issues.
    pub healthy: bool,
    /// Segment-looking files inspected in the metrics directory.
    pub scanned_files: u64,
    /// Segment rows present in the catalog before reconciliation.
    pub catalog_segments: u64,
    /// Segments loaded into memory after reconciliation.
    pub valid_segments: u64,
    /// Valid orphan files imported into the catalog and memory.
    pub imported_orphans: u64,
    /// Existing catalog rows whose metadata disagreed with a valid file.
    pub repaired_segment_rows: u64,
    /// Dangling catalog rows removed because the segment file was missing.
    pub removed_missing_rows: u64,
    /// Catalog rows removed because the file was corrupt or unmappable.
    pub removed_corrupt_rows: u64,
    /// Corrupt or unmappable files moved aside with a `.corrupt` suffix.
    pub quarantined_files: u64,
    /// Sidecars whose metadata rebuilt missing catalog rows.
    pub sidecars_recovered: u64,
    /// Orphan sidecars (no segment file) removed at startup.
    pub orphan_sidecars_removed: u64,
    /// Stale `.tmp` files left by an interrupted write, removed at startup.
    pub stale_temps_removed: u64,
    /// Human-readable reconciliation problems; empty means healthy.
    pub issues: Vec<String>,
}

/// Response of `GET /v1/health`.
///
/// `/v1/health` uses `status` = `ok` or `degraded` and is always HTTP 200.
/// `/v1/health/ready` returns the same payload with `status` = `ready` or
/// `not_ready` (HTTP 200 or 503 respectively).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HealthResponse {
    /// `ok`/`degraded` for `/v1/health`; `ready`/`not_ready` for
    /// `/v1/health/ready`.
    #[schema(example = "ok")]
    pub status: String,
    /// Server version.
    #[schema(example = "0.1.0")]
    pub version: String,
    /// Worker identity derived from hostname and PID.
    pub worker_id: String,
    /// Process start time in microseconds since the Unix epoch.
    pub started_at: i64,
    /// Current commit sequence.
    pub commit_seq: u64,
    /// SQLite metadata integrity probe result.
    pub metadata_ok: bool,
    /// Startup metric reconciliation verdict.
    pub metrics_ok: bool,
    /// Counts and issues from the startup metric reconciliation pass.
    pub metrics_reconciliation: MetricsReconciliation,
    /// Deduplicated recovery issues, storage issues and a shutdown notice.
    pub warnings: Vec<String>,
    /// Whether background workers are enabled.
    pub workers_enabled: bool,
    /// Always true while the process can answer requests.
    pub live: bool,
    /// True when metadata, storage and metrics are healthy and shutdown is not
    /// in progress.
    pub ready: bool,
    /// Snapshot/WAL/metric-segment readiness probe verdict.
    pub storage_ok: bool,
    /// Graceful shutdown in progress.
    pub shutting_down: bool,
    /// Snapshot, WAL and metric-segment probe details.
    pub storage: StorageHealth,
    /// Effective security configuration; the token value is never included.
    pub security: SecurityHealth,
    /// Effective request limits.
    pub limits: LimitsHealth,
    /// Individual readiness check results.
    pub checks: HealthChecks,
}

/// Response of `GET /v1/health/live`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LivenessResponse {
    /// Always `ok` while the process can answer requests.
    #[schema(example = "ok")]
    pub status: String,
    /// Always true while responding.
    pub live: bool,
    /// True while graceful shutdown is draining requests/workers.
    pub shutting_down: bool,
    /// Server version.
    #[schema(example = "0.1.0")]
    pub version: String,
    /// Worker identity derived from hostname and PID.
    pub worker_id: String,
    /// Process start time in microseconds since the Unix epoch.
    pub started_at: i64,
    /// Whole seconds since process start.
    pub uptime_seconds: u64,
}

/// Graph counters in `/v1/stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct StatsGraph {
    /// Number of vertices ever seen.
    pub entities: u64,
    /// Number of edges ever seen.
    pub relations: u64,
    /// Total versions across all chains.
    pub versions: u64,
    /// True `Anchor` versions (full snapshots). Absence markers are excluded.
    pub anchors: u64,
    /// Explicit alias of `anchors`: true full-snapshot versions only.
    pub full_snapshots: u64,
    /// Incremental `Patch` versions.
    pub delta_versions: u64,
    /// Explicit disappearance markers (not full snapshots).
    pub absent_markers: u64,
    /// `anchors / versions` rounded to three decimal places.
    pub anchor_ratio: f64,
    /// Current commit sequence.
    pub commit_seq: u64,
    /// Interned graph symbols.
    pub interned_symbols: u64,
    /// Bytes held by the graph write-ahead log.
    pub wal_bytes: u64,
}

/// Metric counters in `/v1/stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StatsMetrics {
    /// Live metric series.
    pub series: u64,
    /// Metric segments on disk.
    pub segments: u64,
    /// Metric points buffered and not yet sealed.
    pub buffered_points: u64,
    /// Metric points accepted by this process.
    pub points_ingested_since_start: u64,
    /// Bytes held by metric segments.
    pub segment_bytes: u64,
}

/// Id high-water marks in `/v1/stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StatsWatermarks {
    /// Next entity id reservation cursor.
    pub entities: u64,
    /// Next relation id reservation cursor.
    pub relations: u64,
}

/// Effective engine configuration in `/v1/stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StatsConfig {
    /// Versions between two anchors inside a chain.
    pub anchor_stride: u64,
    /// Whether metric segments are zstd-compressed.
    pub compress_metrics: bool,
    /// Number of change-feed entries retained in memory.
    pub change_ring: u64,
}

/// Response of `GET /v1/stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct StatsResponse {
    /// Graph counters.
    pub graph: StatsGraph,
    /// Metric counters.
    pub metrics: StatsMetrics,
    /// Id high-water marks.
    pub watermarks: StatsWatermarks,
    /// Effective engine configuration.
    pub config: StatsConfig,
}

/// Response of `GET /v1/capabilities`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CapabilitiesResponse {
    /// Engine name.
    #[schema(example = "netchronicle")]
    pub engine: String,
    /// Server version.
    #[schema(example = "0.1.0")]
    pub version: String,
    /// Unit of every timestamp in the API.
    #[schema(example = "microseconds_since_epoch")]
    pub time_unit: String,
    /// Whether topology is bitemporal (valid time + transaction time).
    pub bitemporal: bool,
    /// Interval boundary convention.
    #[schema(example = "half_open")]
    pub interval_semantics: String,
    /// Query concepts implemented by this server.
    pub queries: Vec<String>,
    /// Write operations (POST JSON).
    pub write_endpoints: Vec<String>,
    /// Read operations plus the job listing/detail reads.
    pub read_endpoints: Vec<String>,
    /// Job control operations.
    pub job_endpoints: Vec<String>,
    /// Documentation and self-description resources.
    pub docs_endpoints: Vec<String>,
    /// Additional contract notes.
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------
// Operations: jobs
// ---------------------------------------------------------------------------

/// One registered periodic job in `GET /v1/jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct JobSummary {
    /// Job name.
    pub name: String,
    /// Worker kind that implements the job.
    pub kind: String,
    /// Period in seconds.
    pub interval_secs: i64,
    /// Whether the scheduler enqueues it periodically.
    pub enabled: bool,
    /// Next scheduled fire time in epoch milliseconds.
    pub next_run_at: i64,
    /// Last completion time in epoch milliseconds.
    #[schema(required = true)]
    pub last_run_at: Option<i64>,
    /// Last terminal status.
    #[schema(required = true)]
    pub last_status: Option<String>,
    /// Last error message.
    #[schema(required = true)]
    pub last_error: Option<String>,
}

/// One execution of a job, as returned by `GET /v1/jobs`, `GET /v1/jobs/{name}`
/// and embedded in job detail responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct JobRun {
    /// Run id.
    pub id: i64,
    /// Job name.
    pub job: String,
    /// Trigger: `schedule`, `manual` or `startup`.
    pub trigger: String,
    /// `pending`, `running`, `succeeded` or `failed`.
    pub status: String,
    /// Attempt counter (fencing token).
    pub attempt: i64,
    /// Worker that owns the lease.
    #[schema(required = true)]
    pub worker: Option<String>,
    /// When the run was queued, in epoch milliseconds.
    pub queued_at: i64,
    /// When the run started, in epoch milliseconds.
    #[schema(required = true)]
    pub started_at: Option<i64>,
    /// When the run finished, in epoch milliseconds.
    #[schema(required = true)]
    pub finished_at: Option<i64>,
    /// Free-form result note.
    #[schema(required = true)]
    pub detail: Option<String>,
    /// Failure message.
    #[schema(required = true)]
    pub error: Option<String>,
}

/// Response of `GET /v1/jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct JobsResponse {
    /// Registered jobs.
    pub jobs: Vec<JobSummary>,
    /// Most recent runs across all jobs.
    pub recent_runs: Vec<JobRun>,
}

/// Response of `GET /v1/jobs/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct JobDetailResponse {
    /// Job name.
    pub name: String,
    /// Worker kind that implements the job.
    pub kind: String,
    /// Period in seconds.
    pub interval_secs: i64,
    /// Whether the scheduler enqueues it periodically.
    pub enabled: bool,
    /// Next scheduled fire time in epoch milliseconds.
    pub next_run_at: i64,
    /// Last completion time in epoch milliseconds.
    #[schema(required = true)]
    pub last_run_at: Option<i64>,
    /// Last terminal status.
    #[schema(required = true)]
    pub last_status: Option<String>,
    /// Last error message.
    #[schema(required = true)]
    pub last_error: Option<String>,
    /// Recent runs of this job.
    pub runs: Vec<JobRun>,
}

/// Response of `POST /v1/jobs/{name}/run`.
///
/// With workers enabled the run is queued: `queued` is true and only `run_id`
/// and `job` accompany it. With `--no-workers` the handler runs the job
/// synchronously and also returns the terminal `status`, `attempt`, `worker`,
/// `detail` and `error` fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct JobRunResponse {
    /// True when the run was queued for the background worker.
    pub queued: bool,
    /// Run id to poll through `GET /v1/jobs/{name}`.
    pub run_id: i64,
    /// Job name.
    pub job: String,
    /// Terminal status; present only for a synchronous (`queued == false`) run.
    pub status: Option<String>,
    /// Attempt counter; present only for a synchronous run.
    pub attempt: Option<i64>,
    /// Worker identity; present only for a synchronous run.
    pub worker: Option<String>,
    /// Result detail; present only for a synchronous run.
    pub detail: Option<String>,
    /// Failure message; present only for a synchronous run.
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Operations: ingest
// ---------------------------------------------------------------------------

/// Response of `POST /v1/entities`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EntitiesResponse {
    /// Commit sequence assigned to the batch.
    pub commit_seq: u64,
    /// Entity versions accepted.
    pub accepted: u64,
    /// Vertices newly created by this batch.
    pub new_entities: u64,
    /// Dense ids of the vertices touched, in input order.
    pub entity_ids: Vec<u64>,
}

/// Response of `POST /v1/relations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RelationsResponse {
    /// Commit sequence assigned to the batch.
    pub commit_seq: u64,
    /// Relation versions accepted.
    pub accepted: u64,
    /// Edges newly created by this batch.
    pub new_relations: u64,
    /// Dense ids of the edges touched, in input order.
    pub relation_ids: Vec<u64>,
}

/// Response of `POST /v1/metrics`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MetricsResponse {
    pub metric_tx: Option<u64>,
    /// Samples accepted.
    pub accepted: u64,
    /// Series touched by accepted samples.
    pub series_touched: u64,
    /// Series created by this request.
    pub series_created: u64,
    /// Samples skipped because their relation did not resolve.
    pub skipped_unknown_relations: u64,
    /// Up to five examples of skipped relation references.
    pub unknown_relation_examples: Vec<String>,
}

// ---------------------------------------------------------------------------
// Graph query rows
// ---------------------------------------------------------------------------

/// A vertex row returned by AS OF and DURING.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NodeRow {
    /// Dense vertex id.
    pub id: u64,
    /// Node kind.
    pub kind: String,
    /// Business key.
    pub key: String,
    /// Resolved interval start.
    pub valid_from: i64,
    /// Resolved interval end; `null` means still open.
    #[schema(required = true)]
    pub valid_to: Option<i64>,
    /// Properties at the queried time.
    pub props: BTreeMap<String, PropValue>,
}

/// An edge row returned by AS OF and DURING.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EdgeRow {
    /// Dense relation id.
    pub id: u64,
    /// Source vertex id.
    pub src: u64,
    /// Destination vertex id.
    pub dst: u64,
    /// Relation type.
    #[serde(rename = "type")]
    pub rel_type: String,
    /// Resolved interval start.
    pub valid_from: i64,
    /// Resolved interval end; `null` means still open.
    #[schema(required = true)]
    pub valid_to: Option<i64>,
    /// Properties at the queried time.
    pub props: BTreeMap<String, PropValue>,
    /// Aggregated metrics when requested (`metrics=true`), else `null`.
    #[schema(required = true)]
    pub metrics: Option<BTreeMap<String, f64>>,
}

/// Response of `GET /v1/graph/as-of`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AsOfResponse {
    /// Valid time the snapshot resolved to.
    pub as_of: i64,
    /// Transaction-time belief; `null` means latest.
    #[schema(required = true)]
    pub tx: Option<u64>,
    /// Rows on this page, nodes plus edges.
    pub node_count: u64,
    /// Edges on this page.
    pub edge_count: u64,
    /// Complete vertex count before paging.
    pub total_nodes: u64,
    /// Complete edge count before paging.
    pub total_edges: u64,
    /// Vertex rows on this page.
    pub nodes: Vec<NodeRow>,
    /// Edge rows on this page.
    pub edges: Vec<EdgeRow>,
    /// Opaque page cursor (non-negative row offset) for this page.
    pub cursor: String,
    /// Cursor for the next page; `null` when there is none.
    #[schema(required = true)]
    pub next_cursor: Option<String>,
    /// Numeric mirror of `cursor`.
    pub offset: u64,
    /// Numeric mirror of `next_cursor`; `null` when there is none.
    #[schema(required = true)]
    pub next_offset: Option<u64>,
    /// Effective page size.
    pub limit: u64,
    /// Complete row count (nodes plus edges) before paging.
    pub total: u64,
    /// Rows on this page.
    pub count: u64,
    /// True exactly when another row follows this page.
    pub has_more: bool,
    /// Legacy alias of `has_more`.
    pub truncated: bool,
}

/// Response of `GET /v1/graph/during`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DuringResponse {
    /// Echo of the requested valid-time window.
    pub window: WindowRange,
    /// Transaction-time belief; `null` means latest.
    #[schema(required = true)]
    pub tx: Option<u64>,
    /// Nodes on this page.
    pub node_count: u64,
    /// Edges on this page.
    pub edge_count: u64,
    /// Complete vertex count before paging.
    pub total_nodes: u64,
    /// Complete edge count before paging.
    pub total_edges: u64,
    /// Vertex rows on this page.
    pub nodes: Vec<NodeRow>,
    /// Edge rows on this page.
    pub edges: Vec<EdgeRow>,
    /// Opaque page cursor (non-negative row offset) for this page.
    pub cursor: String,
    /// Cursor for the next page; `null` when there is none.
    #[schema(required = true)]
    pub next_cursor: Option<String>,
    /// Numeric mirror of `cursor`.
    pub offset: u64,
    /// Numeric mirror of `next_cursor`; `null` when there is none.
    #[schema(required = true)]
    pub next_offset: Option<u64>,
    /// Effective page size.
    pub limit: u64,
    /// Complete row count (nodes plus edges) before paging.
    pub total: u64,
    /// Rows on this page.
    pub count: u64,
    /// True exactly when another row follows this page.
    pub has_more: bool,
    /// Legacy alias of `has_more`.
    pub truncated: bool,
}

/// Structural and property counts in a DIFF summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DiffSummary {
    /// Vertices only present at `t2`.
    pub nodes_added: u64,
    /// Vertices only present at `t1`.
    pub nodes_removed: u64,
    /// Vertices present at both instants with different properties.
    pub nodes_changed: u64,
    /// Edges only present at `t2`.
    pub edges_added: u64,
    /// Edges only present at `t1`.
    pub edges_removed: u64,
    /// Edges present at both instants with different properties.
    pub edges_changed: u64,
}

/// One changed property in a DIFF delta.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PropChange {
    /// Property key.
    pub key: String,
    /// Value at `t1`; `null` when the key did not exist there.
    #[schema(required = true)]
    pub before: Option<PropValue>,
    /// Value at `t2`; `null` when the key did not exist there.
    #[schema(required = true)]
    pub after: Option<PropValue>,
}

/// One vertex that differs between two instants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NodeDelta {
    /// Dense vertex id.
    pub id: u64,
    /// Node kind.
    pub kind: String,
    /// Business key.
    pub key: String,
    /// Presence at `t1`.
    pub present_before: bool,
    /// Presence at `t2`.
    pub present_after: bool,
    /// Property-level differences.
    pub changes: Vec<PropChange>,
}

/// One edge that differs between two instants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EdgeDelta {
    /// Dense relation id.
    pub id: u64,
    /// Source vertex id.
    pub src: u64,
    /// Destination vertex id.
    pub dst: u64,
    /// Relation type.
    #[serde(rename = "type")]
    pub rel_type: String,
    /// Presence at `t1`.
    pub present_before: bool,
    /// Presence at `t2`.
    pub present_after: bool,
    /// Property-level differences.
    pub changes: Vec<PropChange>,
}

/// Response of `GET /v1/graph/diff`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DiffResponse {
    /// First valid-time instant.
    pub t1: i64,
    /// Second valid-time instant.
    pub t2: i64,
    /// Transaction-time belief; `null` means latest.
    #[schema(required = true)]
    pub tx: Option<u64>,
    /// Complete structural and property counts.
    pub summary: DiffSummary,
    /// Complete vertex delta count before paging.
    pub total_nodes: u64,
    /// Complete edge delta count before paging.
    pub total_edges: u64,
    /// Vertex deltas on this page.
    pub nodes: Vec<NodeDelta>,
    /// Edge deltas on this page.
    pub edges: Vec<EdgeDelta>,
    /// Opaque page cursor (non-negative row offset) for this page.
    pub cursor: String,
    /// Cursor for the next page; `null` when there is none.
    #[schema(required = true)]
    pub next_cursor: Option<String>,
    /// Numeric mirror of `cursor`.
    pub offset: u64,
    /// Numeric mirror of `next_cursor`; `null` when there is none.
    #[schema(required = true)]
    pub next_offset: Option<u64>,
    /// Effective page size.
    pub limit: u64,
    /// Complete row count (node deltas plus edge deltas) before paging.
    pub total: u64,
    /// Rows on this page.
    pub count: u64,
    /// True exactly when another row follows this page.
    pub has_more: bool,
    /// Legacy alias of `has_more`.
    pub truncated: bool,
}

/// One reached vertex in a TRAVERSE result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TraverseNode {
    /// Dense vertex id.
    pub id: u64,
    /// Hops from the nearest start vertex.
    pub depth: u8,
    /// Edge used to reach this node; `null` for start vertices.
    #[schema(required = true)]
    pub via: Option<u64>,
    /// Vertex ids along the path from its start to this node.
    pub path: Vec<u64>,
}

/// Response of `POST /v1/query/traverse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TraverseResponse {
    /// Valid time the traversal resolved to.
    pub as_of: i64,
    /// Transaction-time belief; `null` means latest.
    #[schema(required = true)]
    pub tx: Option<u64>,
    /// Adjacency entries examined for the full deterministic traversal.
    pub examined: u64,
    /// Number of unique start vertices after de-duplication.
    pub start_count: u64,
    /// Reached vertices on this page, in BFS discovery order.
    pub nodes: Vec<TraverseNode>,
    /// `via` edge of each non-start node on this page, in the same order.
    pub edges: Vec<u64>,
    /// Opaque page cursor (non-negative row offset) for this page.
    pub cursor: String,
    /// Cursor for the next page; `null` when there is none.
    #[schema(required = true)]
    pub next_cursor: Option<String>,
    /// Numeric mirror of `cursor`.
    pub offset: u64,
    /// Numeric mirror of `next_cursor`; `null` when there is none.
    #[schema(required = true)]
    pub next_offset: Option<u64>,
    /// Effective page size.
    pub limit: u64,
    /// Complete visited-node count before paging.
    pub total: u64,
    /// Visited nodes on this page.
    pub count: u64,
    /// True exactly when another node follows this page.
    pub has_more: bool,
    /// Legacy alias of `has_more`.
    pub truncated: bool,
}

/// Response of `POST /v1/query/path`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PathResponse {
    /// Valid time the path query resolved to.
    pub as_of: i64,
    /// Transaction-time belief; `null` means latest.
    #[schema(required = true)]
    pub tx: Option<u64>,
    /// True when a route exists.
    pub found: bool,
    /// Number of edges on the route (`edges.length`).
    pub hops: u64,
    /// Total cost under the chosen weight.
    pub cost: f64,
    /// Vertex ids from source to destination (`hops + 1` entries).
    pub nodes: Vec<u64>,
    /// Edge ids along the route (`hops` entries).
    pub edges: Vec<u64>,
}

/// One resolved entity version in a history response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct HistoryVersion {
    /// Index of the version inside the chain.
    pub index: u64,
    /// Resolved interval start.
    pub valid_from: i64,
    /// Resolved interval end; `null` means still open.
    #[schema(required = true)]
    pub valid_to: Option<i64>,
    /// Commit sequence that recorded the version.
    pub commit_seq: u64,
    /// Wall clock of the recording.
    pub ingested_at: i64,
    /// False for a disappearance marker.
    pub present: bool,
    /// Materialised properties (empty for an absent marker).
    pub props: BTreeMap<String, PropValue>,
}

/// Response of `GET /v1/entities/{kind}/{key}/history`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct HistoryResponse {
    /// Entity kind.
    pub kind: String,
    /// Entity business key.
    pub key: String,
    /// Echo of the effective valid-time window (defaults to `[now - 1h, now]`).
    pub window: WindowRange,
    /// Transaction-time belief; `null` means latest.
    #[schema(required = true)]
    pub tx: Option<u64>,
    /// Complete matching version count before paging.
    pub version_count: u64,
    /// Versions on this page.
    pub versions: Vec<HistoryVersion>,
    /// Opaque page cursor (non-negative version offset) for this page.
    pub cursor: String,
    /// Cursor for the next page; `null` when there is none.
    #[schema(required = true)]
    pub next_cursor: Option<String>,
    /// Numeric mirror of `cursor`.
    pub offset: u64,
    /// Numeric mirror of `next_cursor`; `null` when there is none.
    #[schema(required = true)]
    pub next_offset: Option<u64>,
    /// Effective page size.
    pub limit: u64,
    /// Complete matching version count before paging.
    pub total: u64,
    /// Versions on this page.
    pub count: u64,
    /// True exactly when another version follows this page.
    pub has_more: bool,
    /// Legacy alias of `has_more`.
    pub truncated: bool,
}

// ---------------------------------------------------------------------------
// Relation metrics
// ---------------------------------------------------------------------------

/// Aggregate summary of a metric series over a window; `null` when no samples
/// fall inside it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MetricSummary {
    /// Number of points.
    pub count: u64,
    /// Sum of values.
    pub sum: f64,
    /// Arithmetic mean.
    pub avg: f64,
    /// Smallest value.
    pub min: f64,
    /// Largest value.
    pub max: f64,
    /// Median.
    pub p50: f64,
    /// 99th percentile.
    pub p99: f64,
}

/// One raw metric point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MetricPointRaw {
    /// Sample timestamp.
    pub ts: i64,
    /// Sample value.
    pub value: f64,
}

/// One downsampled metric bucket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MetricBucket {
    /// Bucket start timestamp.
    pub ts: i64,
    /// Points in the bucket.
    pub count: u64,
    /// Mean value in the bucket.
    pub avg: f64,
    /// Smallest value in the bucket.
    pub min: f64,
    /// Largest value in the bucket.
    pub max: f64,
}

/// A point in a relation metric series: either a raw point or a step bucket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum MetricPoint {
    /// Raw points, returned when `step` is absent or zero.
    Raw(MetricPointRaw),
    /// Downsampled buckets, returned when `step > 0`.
    Step(MetricBucket),
}

/// The `series` object of `GET /v1/relations/{id}/metrics`.
///
/// Raw responses carry `resolution: "raw"` and `{ts, value}` points. Stepped
/// responses carry `resolution: "step"`, `step_us` and `{ts, count, avg, min,
/// max}` buckets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MetricSeries {
    /// Resolution of this response.
    pub resolution: Resolution,
    /// Bucket width in microseconds; present only for `resolution: "step"`.
    pub step_us: Option<i64>,
    /// Points or buckets in the window.
    pub points: Vec<MetricPoint>,
}

/// Response of `GET /v1/relations/{id}/metrics`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RelationMetricsResponse {
    pub metric_tx: Option<u64>,
    /// Dense relation id.
    pub relation_id: u64,
    /// Metric name.
    pub metric: String,
    /// Echo of the requested window.
    pub window: WindowRange,
    /// Aggregate summary; `null` when there are no samples in the window.
    #[schema(required = true)]
    pub summary: Option<MetricSummary>,
    /// Raw points or downsampled buckets.
    pub series: MetricSeries,
}

// ---------------------------------------------------------------------------
// Change feed
// ---------------------------------------------------------------------------

/// One change-feed event in apply order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ChangeEvent {
    /// Commit sequence of the event.
    pub commit_seq: u64,
    /// Event index inside the commit.
    pub event_index: u32,
    /// Wall clock of the recording.
    pub ingested_at: i64,
    /// Event kind.
    pub kind: ChangeKind,
    /// Dense entity or relation id.
    pub id: u64,
    /// Valid-time start of the recorded version.
    pub valid_from: i64,
    /// True when the event is a disappearance marker.
    pub absent: bool,
}

/// Response of `GET /v1/changes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ChangesResponse {
    /// Normalized cursor the page was requested from.
    pub cursor: String,
    /// Cursor to pass to the next request; equals `cursor` for an empty page.
    pub next_cursor: String,
    /// Changes on this page.
    pub count: u64,
    /// True when more retained events follow this page.
    pub has_more: bool,
    /// True when events after the requested cursor may have been dropped
    /// (ring overflow or restart).
    pub gap: bool,
    /// Earliest cursor that still returns a retained event without a gap.
    #[schema(required = true)]
    pub oldest_cursor: Option<String>,
    /// Changes on this page in apply order.
    pub changes: Vec<ChangeEvent>,
}
