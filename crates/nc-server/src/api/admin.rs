//! Operational endpoints: health, stats, capabilities and job control.

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};

use crate::api::error::ApiError;
use crate::api::extract::ApiPath;
use crate::api::schema::{
    CapabilitiesResponse, ErrorEnvelope, HealthResponse, JobDetailResponse, JobRunResponse,
    JobsResponse, StatsResponse,
};
use crate::state::AppState;

/// GET /v1/health
#[utoipa::path(
    get,
    path = "/v1/health",
    tag = "Operations",
    summary = "Health check",
    responses(
        (status = 200, description = "Service, metadata and metric reconciliation health", body = HealthResponse),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (metadata or metric store failure)", body = ErrorEnvelope)
    )
)]
pub async fn health(State(st): State<Arc<AppState>>) -> Json<Value> {
    let integrity = st.meta.integrity_ok();
    let commit_seq = st.db.stats().commit_seq;
    let recovery = st.db.metrics_recovery();
    let metrics_ok = recovery.healthy();
    let status = if integrity && metrics_ok {
        "ok"
    } else {
        "degraded"
    };
    Json(json!({
        "status": status,
        "version": nc_core::VERSION,
        "worker_id": st.worker_id,
        "started_at": st.started_at,
        "commit_seq": commit_seq,
        "metadata_ok": integrity,
        "metrics_ok": metrics_ok,
        "metrics_reconciliation": {
            "healthy": metrics_ok,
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
            "issues": recovery.issues,
        },
        "warnings": recovery.issues,
        "workers_enabled": st.config.workers,
    }))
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
            "POST /v1/metrics"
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
            "GET /v1/jobs",
            "GET /v1/jobs/{name}"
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
            "write_endpoints, read_endpoints and job_endpoints enumerate all JSON API operations; docs_endpoints lists the OpenAPI and Swagger resources"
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
    let st_blocking = st.clone();
    let outcome =
        tokio::task::spawn_blocking(move || crate::workers::run_job_sync(&st_blocking, &kind))
            .await;
    let (status, detail, error) = match outcome {
        Ok(Ok(detail)) => {
            let recorded =
                st.scheduler
                    .complete_owned(claimed.id, &worker, claimed.attempt, Some(&detail))?;
            if !recorded {
                return Err(ApiError::unavailable(format!(
                    "manual run {} lost its lease before completion",
                    claimed.id
                )));
            }
            ("succeeded", Some(detail), None)
        }
        Ok(Err(error)) => {
            let _ = st
                .scheduler
                .fail_owned(claimed.id, &worker, claimed.attempt, &error);
            ("failed", None, Some(error))
        }
        Err(err) => {
            let error = format!("job panicked: {err}");
            let _ = st
                .scheduler
                .fail_owned(claimed.id, &worker, claimed.attempt, &error);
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
