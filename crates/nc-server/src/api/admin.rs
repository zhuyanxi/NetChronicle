//! Operational endpoints: health, stats, capabilities and job control.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use nc_core::{Database, MetricRecovery, StorageCheck};
use nc_meta::MetaStore;
use serde_json::{json, Value};

use crate::api::error::ApiError;
use crate::api::extract::ApiPath;
use crate::api::schema::{
    CapabilitiesResponse, ErrorEnvelope, HealthResponse, JobDetailResponse, JobRunResponse,
    JobsResponse, LivenessResponse, StatsResponse,
};
use crate::state::AppState;

/// Facts gathered by one health probe.
struct HealthFacts {
    metadata_ok: bool,
    storage_ok: bool,
    metrics_ok: bool,
    storage: StorageCheck,
    recovery: MetricRecovery,
    commit_seq: u64,
}

impl HealthFacts {
    fn collect(db: &Database, meta: &MetaStore) -> Self {
        let metadata_ok = meta.integrity_ok();
        let storage = db.storage_check();
        let storage_ok = storage.ok;
        let recovery = db.metrics_recovery().clone();
        let metrics_ok = recovery.healthy();
        let commit_seq = db.stats().commit_seq;
        HealthFacts {
            metadata_ok,
            storage_ok,
            metrics_ok,
            storage,
            recovery,
            commit_seq,
        }
    }

    /// Degraded fallback used only if the blocking probe task itself fails.
    fn probe_failed(issue: String) -> Self {
        HealthFacts {
            metadata_ok: false,
            storage_ok: false,
            metrics_ok: false,
            storage: StorageCheck {
                ok: false,
                issues: vec![issue.clone()],
                ..StorageCheck::default()
            },
            recovery: MetricRecovery {
                issues: vec![issue],
                ..MetricRecovery::default()
            },
            commit_seq: 0,
        }
    }
}

/// Runs the blocking storage/metadata probe off the async worker threads.
///
/// The snapshot and WAL are re-read on every call (no cache), so readiness
/// reflects corruption introduced after startup. A panic in the probe task is
/// reported as a degraded result instead of failing the health endpoint.
async fn health_facts(state: &Arc<AppState>) -> HealthFacts {
    let db = state.db.clone();
    let meta = state.meta.clone();
    match tokio::task::spawn_blocking(move || HealthFacts::collect(&db, &meta)).await {
        Ok(facts) => facts,
        Err(err) => {
            tracing::error!(error = %err, "health probe task failed");
            HealthFacts::probe_failed(format!("health probe task failed: {err}"))
        }
    }
}

fn ready(st: &AppState, facts: &HealthFacts) -> bool {
    facts.metadata_ok && facts.storage_ok && facts.metrics_ok && !st.is_shutting_down()
}

fn metrics_reconciliation_json(recovery: &MetricRecovery) -> Value {
    json!({
        "healthy": recovery.healthy(),
        "scanned_files": recovery.scanned_files,
        "catalog_segments": recovery.catalog_segments,
        "valid_segments": recovery.valid_segments,
        "imported_orphans": recovery.imported_orphans,
        "repaired_segment_rows": recovery.repaired_segment_rows,
        "removed_missing_rows": recovery.removed_missing_rows,
        "removed_corrupt_rows": recovery.removed_corrupt_rows,
        "quarantined_files": recovery.quarantined_files,
        "sidecars_recovered": recovery.sidecars_recovered,
        "orphan_sidecars_removed": recovery.orphan_sidecars_removed,
        "stale_temps_removed": recovery.stale_temps_removed,
        "issues": &recovery.issues,
    })
}

/// Builds the full health payload shared by `/v1/health` and
/// `/v1/health/ready`.
fn health_payload(st: &AppState, facts: &HealthFacts, status: &str) -> Value {
    let is_ready = ready(st, facts);
    let shutting_down = st.is_shutting_down();
    let mut warnings: Vec<String> = Vec::new();
    for issue in facts
        .recovery
        .issues
        .iter()
        .chain(facts.storage.issues.iter())
    {
        if !warnings.contains(issue) {
            warnings.push(issue.clone());
        }
    }
    if shutting_down {
        let warning = "server is shutting down".to_string();
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }

    json!({
        "status": status,
        "version": nc_core::VERSION,
        "worker_id": st.worker_id,
        "started_at": st.started_at,
        "commit_seq": facts.commit_seq,
        "metadata_ok": facts.metadata_ok,
        "metrics_ok": facts.metrics_ok,
        "metrics_reconciliation": metrics_reconciliation_json(&facts.recovery),
        "warnings": warnings,
        "workers_enabled": st.config.workers,
        "live": true,
        "ready": is_ready,
        "storage_ok": facts.storage_ok,
        "shutting_down": shutting_down,
        "storage": &facts.storage,
        "security": {
            "bearer_token_required": st.tenant_auth || st.config.api_token.is_some(),
            "cors_enabled": !st.config.cors_origins.is_empty(),
            "cors_origins": &st.config.cors_origins,
        },
        "limits": {
            "max_body_bytes": st.config.max_body_bytes,
            "request_timeout_ms": st.config.request_timeout_ms,
            "rate_limit_rps": st.config.rate_limit_rps,
            "rate_limit_burst": st.config.effective_rate_limit_burst(),
            "max_in_flight": st.config.max_in_flight,
        },
        "checks": {
            "liveness": true,
            "metadata": facts.metadata_ok,
            "storage": facts.storage_ok,
            "metrics": facts.metrics_ok,
            "shutting_down": shutting_down,
        },
    })
}

/// GET /v1/health
#[utoipa::path(
    get,
    path = "/v1/health",
    tag = "Operations",
    summary = "Health check",
    responses(
        (status = 200, description = "Always 200 while responding. status is ok when metadata, storage, metric reconciliation and shutdown checks are all healthy, otherwise degraded", body = HealthResponse),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope)
    )
)]
pub async fn health(State(st): State<Arc<AppState>>) -> Json<Value> {
    let facts = health_facts(&st).await;
    let status = if ready(&st, &facts) { "ok" } else { "degraded" };
    Json(health_payload(&st, &facts, status))
}

/// GET /v1/health/live
///
/// Liveness: always 200 while this process can answer requests, even while
/// shutting down or with damaged storage. Never touches the storage engine.
#[utoipa::path(
    get,
    path = "/v1/health/live",
    tag = "Operations",
    summary = "Liveness probe",
    responses(
        (status = 200, description = "Process is alive and serving requests; shutting_down reports graceful shutdown in progress", body = LivenessResponse),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope)
    )
)]
pub async fn health_live(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "live": true,
        "shutting_down": st.is_shutting_down(),
        "version": nc_core::VERSION,
        "worker_id": st.worker_id,
        "started_at": st.started_at,
        "uptime_seconds": st.uptime_seconds(),
    }))
}

/// GET /v1/health/ready
///
/// Readiness: the same full payload as `/v1/health` with `status` set to
/// `ready` or `not_ready`; HTTP 200 when ready, 503 otherwise. The body is a
/// health payload, not the `ErrorEnvelope`.
#[utoipa::path(
    get,
    path = "/v1/health/ready",
    tag = "Operations",
    summary = "Readiness probe",
    responses(
        (status = 200, description = "Ready: metadata, storage and metric reconciliation are healthy and shutdown is not in progress (status=ready)", body = HealthResponse),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 503, description = "Not ready: the same full health payload with status=not_ready (not an ErrorEnvelope)", body = HealthResponse)
    )
)]
pub async fn health_ready(State(st): State<Arc<AppState>>) -> Response {
    let facts = health_facts(&st).await;
    let is_ready = ready(&st, &facts);
    let status = if is_ready { "ready" } else { "not_ready" };
    let payload = health_payload(&st, &facts, status);
    if is_ready {
        (StatusCode::OK, Json(payload)).into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, Json(payload)).into_response()
    }
}

/// GET /metrics
///
/// Prometheus text exposition. Not a JSON API operation (and therefore not in
/// the OpenAPI document); protected by the bearer token when one is
/// configured. The exposition always includes request, query, job and storage
/// series, even when no traffic occurred since startup.
pub async fn metrics(State(st): State<Arc<AppState>>) -> Response {
    let body = crate::observe::render_prometheus(&st);
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    response
}

/// GET /v1/stats
#[utoipa::path(
    get,
    path = "/v1/stats",
    tag = "Operations",
    summary = "Engine statistics",
    responses(
        (status = 200, description = "Graph, metric and storage counters; anchors counts only true full snapshots", body = StatsResponse),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (metadata or metric store failure)", body = ErrorEnvelope)
    )
)]
pub async fn stats(State(st): State<Arc<AppState>>) -> Json<Value> {
    let s = st.db.stats();
    let anchor_ratio = if s.versions > 0 {
        s.anchors as f64 / s.versions as f64
    } else {
        0.0
    };
    Json(json!({
        "graph": {
            "entities": s.entities,
            "relations": s.relations,
            "versions": s.versions,
            "anchors": s.anchors,
            "full_snapshots": s.full_snapshots,
            "delta_versions": s.delta_versions,
            "absent_markers": s.absent_markers,
            "anchor_ratio": (anchor_ratio * 1000.0).round() / 1000.0,
            "commit_seq": s.commit_seq,
            "interned_symbols": s.graph_symbols,
            "wal_bytes": s.wal_bytes,
        },
        "metrics": {
            "series": s.series,
            "segments": s.segments,
            "buffered_points": s.buffered_points,
            "points_ingested_since_start": s.total_points,
            "segment_bytes": s.segment_bytes,
        },
        "watermarks": st.db.watermarks(),
        "config": {
            "anchor_stride": st.config.anchor_stride,
            "compress_metrics": st.config.compress_metrics,
            "change_ring": st.config.change_ring,
        },
    }))
}

/// GET /v1/capabilities
#[utoipa::path(
    get,
    path = "/v1/capabilities",
    tag = "Operations",
    summary = "Supported API capabilities",
    responses(
        (status = 200, description = "Supported queries, endpoint groups, documentation resources and time semantics", body = CapabilitiesResponse),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope)
    )
)]
pub async fn capabilities() -> Json<Value> {
    Json(json!({
        "engine": "netchronicle",
        "version": nc_core::VERSION,
        "time_unit": "microseconds_since_epoch",
        "bitemporal": true,
        "interval_semantics": "half_open",
        "queries": ["as_of", "during", "diff", "traverse", "path"],
        "write_endpoints": [
            "POST /v1/entities",
            "POST /v1/relations",
            "POST /v1/metrics",
            "POST /v1/analysis/runs",
            "POST /v1/analysis/imports/k6-prometheus",
            "POST /v1/analysis/reports"
        ],
        "read_endpoints": [
            "GET /v1/graph/as-of",
            "GET /v1/graph/during",
            "GET /v1/graph/diff",
            "POST /v1/query/traverse",
            "POST /v1/query/path",
            "GET /v1/entities/{kind}/{key}/history",
            "GET /v1/relations/{id}/metrics",
            "GET /v1/changes",
            "GET /v1/stats",
            "GET /v1/health",
            "GET /v1/health/live",
            "GET /v1/health/ready",
            "GET /v1/jobs",
            "GET /v1/jobs/{name}",
            "GET /v1/analysis/apps",
            "GET /v1/analysis/runs",
            "GET /v1/analysis/reports",
            "GET /v1/analysis/reports/{workspace}/{app}/{report_id}"
        ],
        "job_endpoints": [
            "GET /v1/jobs",
            "GET /v1/jobs/{name}",
            "POST /v1/jobs/{name}/run"
        ],
        "docs_endpoints": [
            "GET /v1/capabilities",
            "GET /api-doc/openapi.json",
            "GET /swagger/"
        ],
        "notes": [
            "edges are addressed by (src, dst, type) and never by a client id",
            "deleting a vertex closes its incident edges in the same commit",
            "metric samples for unknown relations are counted, not silently dropped",
            "write_endpoints, read_endpoints and job_endpoints enumerate all JSON API operations except this endpoint itself; docs_endpoints lists docs resources including GET /v1/capabilities",
            "GET /v1/health is always 200 with status ok or degraded; GET /v1/health/live is the liveness probe; GET /v1/health/ready returns 200 with status ready or 503 with status not_ready plus the same full health payload",
            "GET /metrics is a Prometheus text exposition outside /v1 and is not a JSON API operation; it is protected by the bearer token when NC_API_TOKEN is set",
            "when NC_API_TOKEN is set, every /v1/ route except the three health probes requires Authorization: Bearer; GET /metrics requires it too; Swagger UI and /api-doc/openapi.json stay public",
            "CORS headers are emitted only when NC_CORS_ORIGINS is configured; allowed preflight OPTIONS requests answer 204 before auth, rate limiting, concurrency and timeout"
        ]
    }))
}

/// GET /v1/jobs
#[utoipa::path(
    get,
    path = "/v1/jobs",
    tag = "Operations",
    summary = "List background jobs",
    responses(
        (status = 200, description = "Registered jobs and recent runs", body = JobsResponse),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Metadata store unavailable", body = ErrorEnvelope)
    )
)]
pub async fn list_jobs(State(st): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let jobs = st.scheduler.list_jobs()?;
    let runs = st.scheduler.recent_runs(20)?;
    Ok(Json(json!({
        "jobs": jobs.iter().map(|j| json!({
            "name": j.name,
            "kind": j.kind,
            "interval_secs": j.interval_secs,
            "enabled": j.enabled,
            "next_run_at": j.next_run_at,
            "last_run_at": j.last_run_at,
            "last_status": j.last_status,
            "last_error": j.last_error,
        })).collect::<Vec<_>>(),
        "recent_runs": runs.iter().map(|r| json!({
            "id": r.id,
            "job": r.job_name,
            "trigger": r.trigger,
            "status": r.status,
            "attempt": r.attempt,
            "worker": r.worker,
            "queued_at": r.queued_at,
            "started_at": r.started_at,
            "finished_at": r.finished_at,
            "detail": r.detail,
            "error": r.error,
        })).collect::<Vec<_>>(),
    })))
}

/// POST /v1/jobs/{name}/run
#[utoipa::path(
    post,
    path = "/v1/jobs/{name}/run",
    tag = "Operations",
    summary = "Run a job manually",
    params(("name" = String, Path, description = "Registered job name")),
    responses(
        (status = 200, description = "Job queued (workers enabled) or completed synchronously (workers disabled)", body = JobRunResponse),
        (status = 400, description = "Invalid path parameter", body = ErrorEnvelope),
        (status = 404, description = "Job is not registered", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Manual run could not be claimed, its lease was lost, or metadata is unavailable", body = ErrorEnvelope)
    )
)]
pub async fn run_job(
    State(st): State<Arc<AppState>>,
    ApiPath(name): ApiPath<String>,
) -> Result<Json<Value>, ApiError> {
    let jobs = st.scheduler.list_jobs()?;
    let job = jobs
        .into_iter()
        .find(|j| j.name == name)
        .ok_or_else(|| ApiError::not_found(format!("job {name} not registered")))?;
    if !st.config.workers {
        return run_manual_sync(st, job.name, job.kind).await;
    }
    let id = st.scheduler.enqueue(&job.name, "manual")?;
    Ok(Json(
        json!({ "queued": true, "run_id": id, "job": job.name }),
    ))
}

/// Lease duration for a synchronous `--no-workers` manual run.
const INLINE_LEASE_MS: i64 = 24 * 60 * 60 * 1000;

async fn run_manual_sync(
    st: Arc<AppState>,
    name: String,
    kind: String,
) -> Result<Json<Value>, ApiError> {
    let run_id = st.scheduler.enqueue(&name, "manual")?;
    let worker = format!("{}-inline", st.worker_id);
    let claimed = st
        .scheduler
        .claim_run(run_id, &worker, INLINE_LEASE_MS)?
        .ok_or_else(|| {
            ApiError::unavailable(format!(
                "manual run {run_id} could not be claimed for synchronous execution"
            ))
        })?;
    let started = std::time::Instant::now();
    let st_blocking = st.clone();
    let outcome =
        tokio::task::spawn_blocking(move || crate::workers::run_job_sync(&st_blocking, &kind))
            .await;
    let elapsed = started.elapsed();
    let (status, detail, error) = match outcome {
        Ok(Ok(detail)) => {
            let recorded = match st.scheduler.complete_owned(
                claimed.id,
                &worker,
                claimed.attempt,
                Some(&detail),
            ) {
                Ok(recorded) => recorded,
                Err(err) => {
                    st.observe.record_job(&name, "failed", elapsed);
                    return Err(err.into());
                }
            };
            if !recorded {
                st.observe.record_job(&name, "failed", elapsed);
                return Err(ApiError::unavailable(format!(
                    "manual run {} lost its lease before completion",
                    claimed.id
                )));
            }
            st.observe.record_job(&name, "succeeded", elapsed);
            ("succeeded", Some(detail), None)
        }
        Ok(Err(error)) => {
            let _ = st
                .scheduler
                .fail_owned(claimed.id, &worker, claimed.attempt, &error);
            st.observe.record_job(&name, "failed", elapsed);
            ("failed", None, Some(error))
        }
        Err(err) => {
            let error = format!("job panicked: {err}");
            let _ = st
                .scheduler
                .fail_owned(claimed.id, &worker, claimed.attempt, &error);
            st.observe.record_job(&name, "failed", elapsed);
            ("failed", None, Some(error))
        }
    };
    Ok(Json(json!({
        "queued": false,
        "run_id": claimed.id,
        "job": name,
        "status": status,
        "attempt": claimed.attempt,
        "worker": worker,
        "detail": detail,
        "error": error,
    })))
}

/// GET /v1/jobs/{name}
#[utoipa::path(
    get,
    path = "/v1/jobs/{name}",
    tag = "Operations",
    summary = "Get job details and run history",
    params(("name" = String, Path, description = "Registered job name")),
    responses(
        (status = 200, description = "Job definition and recent runs", body = JobDetailResponse),
        (status = 400, description = "Invalid path parameter", body = ErrorEnvelope),
        (status = 404, description = "Job is not registered", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Metadata store unavailable", body = ErrorEnvelope)
    )
)]
pub async fn get_job(
    State(st): State<Arc<AppState>>,
    ApiPath(name): ApiPath<String>,
) -> Result<Json<Value>, ApiError> {
    let jobs = st.scheduler.list_jobs()?;
    let job = jobs
        .into_iter()
        .find(|j| j.name == name)
        .ok_or_else(|| ApiError::not_found(format!("job {name} not registered")))?;
    let runs = st.scheduler.recent_runs(100)?;
    Ok(Json(json!({
        "name": job.name,
        "kind": job.kind,
        "interval_secs": job.interval_secs,
        "enabled": job.enabled,
        "next_run_at": job.next_run_at,
        "last_run_at": job.last_run_at,
        "last_status": job.last_status,
        "last_error": job.last_error,
        "runs": runs.into_iter().filter(|r| r.job_name == job.name).map(|r| json!({
            "id": r.id, "job": r.job_name, "status": r.status, "trigger": r.trigger,
            "attempt": r.attempt, "worker": r.worker, "queued_at": r.queued_at,
            "started_at": r.started_at, "finished_at": r.finished_at,
            "detail": r.detail, "error": r.error,
        })).collect::<Vec<_>>(),
    })))
}
