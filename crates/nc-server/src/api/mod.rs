//! HTTP surface.
//!
//! Three groups of routes, mapped onto the plan's five queries:
//!
//! | endpoint | plan concept |
//! |----------|--------------|
//! | GET  /v1/graph/as-of   | AS OF   |
//! | GET  /v1/graph/during  | DURING  |
//! | GET  /v1/graph/diff    | DIFF    |
//! | POST /v1/query/traverse| TRAVERSE |
//! | POST /v1/query/path    | PATH    |
//!
//! plus the write endpoints a collector needs and the operational endpoints an
//! operator needs.

pub mod admin;
pub mod analysis;
pub mod dto;
pub mod error;
pub mod extract;
pub mod ingest;
mod openapi;
pub mod query;
pub mod schema;

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use utoipa::OpenApi;
use utoipa_swagger_ui::{Config as SwaggerUiConfig, SwaggerUi};

use crate::guard;
use crate::state::AppState;

/// Builds the router. Kept free of I/O so tests can drive it with oneshot.
pub fn router(state: Arc<AppState>) -> Router {
    let limit = state.config.max_body_bytes;
    Router::new()
        .merge(
            SwaggerUi::new("/swagger")
                .url("/api-doc/openapi.json", openapi::ApiDoc::openapi())
                .config(SwaggerUiConfig::default().try_it_out_enabled(true)),
        )
        .route("/v1/health", get(admin::health))
        .route("/v1/health/live", get(admin::health_live))
        .route("/v1/health/ready", get(admin::health_ready))
        .route("/metrics", get(admin::metrics))
        .route("/v1/stats", get(admin::stats))
        .route("/v1/capabilities", get(admin::capabilities))
        .route("/v1/jobs", get(admin::list_jobs))
        .route("/v1/jobs/{name}", get(admin::get_job))
        .route("/v1/jobs/{name}/run", post(admin::run_job))
        .route("/v1/entities", post(ingest::post_entities))
        .route("/v1/relations", post(ingest::post_relations))
        .route("/v1/metrics", post(ingest::post_metrics))
        .route("/v1/graph/as-of", get(query::get_as_of))
        .route("/v1/graph/during", get(query::get_during))
        .route("/v1/graph/diff", get(query::get_diff))
        .route("/v1/query/traverse", post(query::post_traverse))
        .route("/v1/query/path", post(query::post_path))
        .route(
            "/v1/entities/{kind}/{key}/history",
            get(query::get_entity_history),
        )
        .route(
            "/v1/relations/{id}/metrics",
            get(query::get_relation_metrics),
        )
        .route("/v1/changes", get(query::get_changes))
        .route("/v1/changes/stream", get(query::stream_changes))
        .route("/v1/analysis/apps", get(analysis::list_apps))
        .route(
            "/v1/analysis/runs",
            get(analysis::list_runs).post(analysis::seal_run),
        )
        .route(
            "/v1/analysis/imports/k6-prometheus",
            post(analysis::import_k6_prometheus),
        )
        .route(
            "/v1/analysis/reports",
            get(analysis::list_reports).post(analysis::create_report),
        )
        .route(
            "/v1/analysis/reports/{workspace}/{app}/{report_id}",
            get(analysis::get_report),
        )
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(DefaultBodyLimit::max(limit))
        .layer(middleware::from_fn_with_state(state.clone(), guard::guard))
        .with_state(state)
}

async fn method_not_allowed() -> error::ApiError {
    error::ApiError::method_not_allowed(
        "method not allowed for this route; see the Allow header and GET /v1/capabilities for the supported surface",
    )
}

async fn not_found() -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({
            "error": {
                "code": "route_not_found",
                "message": "see GET /v1/capabilities for the supported surface",
            }
        })),
    )
}
