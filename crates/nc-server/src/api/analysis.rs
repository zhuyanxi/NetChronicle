//! Load-test analysis over sealed runs and reports in the data directory.

use std::sync::Arc;

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use nc_analysis::compare::ComparabilityStatus;
use nc_analysis::input::RunInput;
use nc_analysis::model::{valid_id, Coverage, Diagnostic, Run, RunHeader, Window};
use nc_analysis::report::{build, render_markdown, Outcome, Report, RunSummary};
use nc_analysis::rules::Rules;
use nc_analysis::store::{SealOutcome, SealedRun, Store};
use nc_analysis::{import, normalize, AnalysisError};
use serde::{Deserialize, Serialize};
use tokio::sync::OwnedSemaphorePermit;
use utoipa::{IntoParams, ToSchema};

use crate::api::error::ApiError;
use crate::api::extract::{ApiJson, ApiPath, ApiQuery};
use crate::api::schema::ErrorEnvelope;
use crate::state::AppState;

const DEFAULT_PAGE: usize = 50;
const MAX_PAGE: usize = 100;
const MAX_PROBLEMS: usize = 20;

/// Slot taken before the body is read, so waiting uploads cannot pile up.
pub struct AnalysisPermit(OwnedSemaphorePermit);

impl FromRequestParts<Arc<AppState>> for AnalysisPermit {
    type Rejection = Response;

    async fn from_request_parts(
        _parts: &mut Parts,
        st: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        st.analysis_permits
            .clone()
            .try_acquire_owned()
            .map(AnalysisPermit)
            .map_err(|_| {
                let error = ApiError {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    code: "overloaded",
                    message: "too many concurrent analysis requests; retry later".into(),
                };
                ([(header::RETRY_AFTER, "1")], error).into_response()
            })
    }
}

/// Runs store work off the async threads. The permit moves along because the
/// work outlives a request that times out.
async fn blocking<T: Send + 'static>(
    st: &AppState,
    permit: Option<AnalysisPermit>,
    work: impl FnOnce(&Store) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let store = st.analysis_store();
    tokio::task::spawn_blocking(move || {
        let _permit = permit.map(|permit| permit.0);
        work(&store)
    })
    .await
    .map_err(|err| ApiError::internal(format!("analysis task failed: {err}")))?
}

/// Maps a store failure without exposing server paths.
fn api_error(what: &str, err: AnalysisError) -> ApiError {
    match err {
        AnalysisError::Invalid(problems) => {
            let mut message = problems
                .iter()
                .take(MAX_PROBLEMS)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("; ");
            if problems.len() > MAX_PROBLEMS {
                message += &format!("; and {} more", problems.len() - MAX_PROBLEMS);
            }
            ApiError::bad_request(message)
        }
        AnalysisError::Conflict(_) => ApiError::conflict(format!(
            "{what} is already sealed with different content; use a new revision"
        )),
        AnalysisError::NotFound(_) => ApiError::not_found(format!("{what} not found")),
        err @ (AnalysisError::Corrupt { .. } | AnalysisError::Io { .. }) => {
            tracing::error!(error = %err, "analysis store failure");
            ApiError::unavailable(format!("{what} is unavailable; see the server log"))
        }
    }
}

fn check_ids(ids: &[(&str, &str)]) -> Result<(), ApiError> {
    for (name, id) in ids {
        if !valid_id(id) {
            return Err(ApiError::bad_request(format!(
                "{name}: invalid identifier {id:?}"
            )));
        }
    }
    Ok(())
}

/// One application that has sealed data.
#[derive(Debug, Serialize, ToSchema)]
pub struct AnalysisApp {
    pub workspace: String,
    pub app: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AnalysisAppsResponse {
    pub apps: Vec<AnalysisApp>,
}

/// GET /v1/analysis/apps
#[utoipa::path(
    get,
    path = "/v1/analysis/apps",
    tag = "Analysis",
    summary = "List applications with sealed runs",
    responses(
        (status = 200, description = "Workspace and application pairs in stable order", body = AnalysisAppsResponse),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 503, description = "Analysis store unavailable", body = ErrorEnvelope)
    )
)]
pub async fn list_apps(
    State(st): State<Arc<AppState>>,
) -> Result<Json<AnalysisAppsResponse>, ApiError> {
    let apps = blocking(&st, None, |store| {
        store
            .list_apps()
            .map_err(|err| api_error("the analysis store", err))
    })
    .await?;
    Ok(Json(AnalysisAppsResponse {
        apps: apps
            .into_iter()
            .map(|(workspace, app)| AnalysisApp { workspace, app })
            .collect(),
    }))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AnalysisPageQuery {
    pub workspace: String,
    pub app: String,
    /// `next_cursor` of the previous page.
    pub cursor: Option<String>,
    /// Page size, 1..=100 (default 50).
    pub limit: Option<usize>,
}

impl AnalysisPageQuery {
    fn check(&self) -> Result<usize, ApiError> {
        check_ids(&[("workspace", &self.workspace), ("app", &self.app)])?;
        Ok(self.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE))
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AnalysisRunItem {
    pub run_id: String,
    pub revision: u32,
    pub version: String,
    pub digest: String,
    pub scenario: String,
    #[schema(required = true)]
    pub target_ccu: Option<f64>,
    pub window: Window,
    pub coverage: Coverage,
    pub services: usize,
    pub edges: usize,
    /// Number of data-quality notes raised while sealing.
    pub diagnostics: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AnalysisRunsResponse {
    pub workspace: String,
    pub app: String,
    pub runs: Vec<AnalysisRunItem>,
    #[schema(required = true)]
    pub next_cursor: Option<String>,
}

fn run_item(sealed: SealedRun) -> AnalysisRunItem {
    let RunHeader {
        run_id,
        revision,
        version,
        scenario,
        load,
        window,
        coverage,
        ..
    } = sealed.run.header;
    AnalysisRunItem {
        run_id,
        revision,
        version,
        digest: sealed.digest,
        scenario: scenario.id,
        target_ccu: load.target_ccu,
        window,
        coverage,
        services: sealed.run.services.len(),
        edges: sealed.run.edges.len(),
        diagnostics: sealed.run.diagnostics.len(),
    }
}

fn run_cursor(raw: &str) -> Result<(String, u32), ApiError> {
    raw.split_once('@')
        .and_then(|(id, revision)| Some((id.to_string(), revision.parse().ok()?)))
        .ok_or_else(|| ApiError::bad_request(format!("invalid cursor {raw:?}")))
}

/// Loads one page of keys and skips entries deleted in the meantime.
fn page<K, T>(
    keys: Vec<K>,
    limit: usize,
    cursor: impl Fn(&K) -> String,
    load: impl Fn(&K) -> Result<T, AnalysisError>,
) -> Result<(Vec<T>, Option<String>), ApiError> {
    let next = (keys.len() > limit).then(|| cursor(&keys[limit - 1]));
    let mut items = Vec::new();
    for key in keys.iter().take(limit) {
        match load(key) {
            Ok(item) => items.push(item),
            Err(AnalysisError::NotFound(_)) => {}
            Err(err) => return Err(api_error(&cursor(key), err)),
        }
    }
    Ok((items, next))
}

/// GET /v1/analysis/runs
#[utoipa::path(
    get,
    path = "/v1/analysis/runs",
    tag = "Analysis",
    summary = "List sealed runs of one application",
    params(AnalysisPageQuery),
    responses(
        (status = 200, description = "Runs ordered by run id and revision", body = AnalysisRunsResponse),
        (status = 400, description = "Invalid identifier, cursor or limit", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 503, description = "Analysis store unavailable or a run is corrupt", body = ErrorEnvelope)
    )
)]
pub async fn list_runs(
    State(st): State<Arc<AppState>>,
    ApiQuery(query): ApiQuery<AnalysisPageQuery>,
) -> Result<Json<AnalysisRunsResponse>, ApiError> {
    let limit = query.check()?;
    let after = query.cursor.as_deref().map(run_cursor).transpose()?;
    let response = blocking(&st, None, move |store| {
        let (workspace, app) = (query.workspace, query.app);
        let mut keys = store
            .list_runs(&workspace, &app)
            .map_err(|err| api_error("the run list", err))?;
        if let Some(after) = after {
            keys.retain(|key| *key > after);
        }
        let (runs, next_cursor) = page(
            keys,
            limit,
            |(id, revision)| format!("{id}@{revision}"),
            |(id, revision)| {
                store
                    .load_run(&workspace, &app, id, *revision)
                    .map(run_item)
            },
        )?;
        Ok(AnalysisRunsResponse {
            workspace,
            app,
            runs,
            next_cursor,
        })
    })
    .await?;
    Ok(Json(response))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SealedRunResponse {
    pub workspace: String,
    pub app: String,
    pub run_id: String,
    pub revision: u32,
    pub digest: String,
    /// True when the identical run was sealed before.
    pub already_sealed: bool,
    pub services: usize,
    pub edges: usize,
    pub metrics: usize,
    pub coverage: Coverage,
    pub diagnostics: Vec<Diagnostic>,
}

fn seal(store: &Store, input: RunInput) -> Result<SealedRunResponse, ApiError> {
    let run = normalize::normalize(input).map_err(|err| api_error("run", err))?;
    let what = format!("run {}@{}", run.header.run_id, run.header.revision);
    let (digest, outcome) = store.seal(&run).map_err(|err| api_error(&what, err))?;
    let Run {
        header,
        services,
        edges,
        metrics,
        diagnostics,
        ..
    } = run;
    Ok(SealedRunResponse {
        workspace: header.workspace,
        app: header.app,
        run_id: header.run_id,
        revision: header.revision,
        digest,
        already_sealed: outcome == SealOutcome::Unchanged,
        services: services.len(),
        edges: edges.len(),
        metrics: metrics.len(),
        coverage: header.coverage,
        diagnostics,
    })
}

/// POST /v1/analysis/runs
#[utoipa::path(
    post,
    path = "/v1/analysis/runs",
    tag = "Analysis",
    summary = "Seal a run package",
    description = "Accepts a `netchronicle.run-input/v1` package. Sending the same content again is idempotent.",
    request_body(content = RunInput, content_type = "application/json"),
    responses(
        (status = 200, description = "Run sealed, or the identical run was already there", body = SealedRunResponse),
        (status = 400, description = "Malformed JSON or contract violations with their locations", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 409, description = "The revision is already sealed with different content", body = ErrorEnvelope),
        (status = 413, description = "Request body exceeds max_body_bytes", body = ErrorEnvelope),
        (status = 415, description = "Content-Type is not application/json", body = ErrorEnvelope),
        (status = 422, description = "Valid JSON with a wrong shape, type, unknown or missing field", body = ErrorEnvelope),
        (status = 503, description = "Analysis store unavailable, or too many concurrent analysis requests", body = ErrorEnvelope)
    )
)]
pub async fn seal_run(
    State(st): State<Arc<AppState>>,
    permit: AnalysisPermit,
    ApiJson(input): ApiJson<RunInput>,
) -> Result<Json<SealedRunResponse>, ApiError> {
    blocking(&st, Some(permit), |store| seal(store, input))
        .await
        .map(Json)
}

/// Exported files as text. Send them unmodified: their digests become part of
/// the sealed run.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct K6PrometheusImport {
    /// `netchronicle.k6-prometheus/v1` manifest.
    pub manifest: String,
    /// JSON written by `k6 run --summary-export` or `handleSummary`.
    pub k6: String,
    /// `query_range` responses with raw service-graph counters.
    pub prometheus: Vec<String>,
}

/// POST /v1/analysis/imports/k6-prometheus
#[utoipa::path(
    post,
    path = "/v1/analysis/imports/k6-prometheus",
    tag = "Analysis",
    summary = "Import a k6 run with Prometheus service-graph exports",
    request_body(content = K6PrometheusImport, content_type = "application/json"),
    responses(
        (status = 200, description = "Run sealed, or the identical run was already there", body = SealedRunResponse),
        (status = 400, description = "An export cannot be used; the message names file and row", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 409, description = "The revision is already sealed with different content", body = ErrorEnvelope),
        (status = 413, description = "Request body exceeds max_body_bytes", body = ErrorEnvelope),
        (status = 415, description = "Content-Type is not application/json", body = ErrorEnvelope),
        (status = 422, description = "Valid JSON with a wrong shape, type, unknown or missing field", body = ErrorEnvelope),
        (status = 503, description = "Analysis store unavailable, or too many concurrent analysis requests", body = ErrorEnvelope)
    )
)]
pub async fn import_k6_prometheus(
    State(st): State<Arc<AppState>>,
    permit: AnalysisPermit,
    ApiJson(files): ApiJson<K6PrometheusImport>,
) -> Result<Json<SealedRunResponse>, ApiError> {
    blocking(&st, Some(permit), move |store| {
        let exports: Vec<Vec<u8>> = files
            .prometheus
            .into_iter()
            .map(String::into_bytes)
            .collect();
        let input = import::import(files.manifest.as_bytes(), files.k6.as_bytes(), &exports)
            .map_err(|err| api_error("run", err))?;
        seal(store, input)
    })
    .await
    .map(Json)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AnalysisRunLabel {
    pub run_id: String,
    pub revision: u32,
    pub version: String,
}

impl From<&RunSummary> for AnalysisRunLabel {
    fn from(run: &RunSummary) -> Self {
        AnalysisRunLabel {
            run_id: run.header.run_id.clone(),
            revision: run.header.revision,
            version: run.header.version.clone(),
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AnalysisReportItem {
    pub report_id: String,
    pub digest: String,
    pub outcome: Outcome,
    pub comparability: ComparabilityStatus,
    pub baseline: AnalysisRunLabel,
    pub candidate: AnalysisRunLabel,
    pub rules_version: String,
}

fn report_item(digest: String, report: &Report) -> AnalysisReportItem {
    AnalysisReportItem {
        report_id: report.report_id.clone(),
        digest,
        outcome: report.outcome,
        comparability: report.comparability.status,
        baseline: (&report.baseline).into(),
        candidate: (&report.candidate).into(),
        rules_version: report.rules.version.clone(),
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AnalysisReportsResponse {
    pub workspace: String,
    pub app: String,
    pub reports: Vec<AnalysisReportItem>,
    #[schema(required = true)]
    pub next_cursor: Option<String>,
}

/// GET /v1/analysis/reports
#[utoipa::path(
    get,
    path = "/v1/analysis/reports",
    tag = "Analysis",
    summary = "List comparison reports of one application",
    params(AnalysisPageQuery),
    responses(
        (status = 200, description = "Reports ordered by report id", body = AnalysisReportsResponse),
        (status = 400, description = "Invalid identifier or limit", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 503, description = "Analysis store unavailable or a report is corrupt", body = ErrorEnvelope)
    )
)]
pub async fn list_reports(
    State(st): State<Arc<AppState>>,
    ApiQuery(query): ApiQuery<AnalysisPageQuery>,
) -> Result<Json<AnalysisReportsResponse>, ApiError> {
    let limit = query.check()?;
    let response = blocking(&st, None, move |store| {
        let (workspace, app) = (query.workspace, query.app);
        let mut keys = store
            .list_reports(&workspace, &app)
            .map_err(|err| api_error("the report list", err))?;
        if let Some(after) = query.cursor {
            keys.retain(|key| *key > after);
        }
        let (reports, next_cursor) = page(keys, limit, String::clone, |id| {
            store
                .load_report(&workspace, &app, id)
                .map(|stored| report_item(stored.digest, &stored.report))
        })?;
        Ok(AnalysisReportsResponse {
            workspace,
            app,
            reports,
            next_cursor,
        })
    })
    .await?;
    Ok(Json(response))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RunSelector {
    pub run_id: String,
    /// Newest sealed revision when omitted.
    #[serde(default)]
    pub revision: Option<u32>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CompareRequest {
    pub workspace: String,
    pub app: String,
    pub baseline: RunSelector,
    pub candidate: RunSelector,
    /// `netchronicle.rules/v1`; the built-in defaults when omitted.
    #[serde(default)]
    pub rules: Option<Rules>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CompareResponse {
    pub workspace: String,
    pub app: String,
    /// True when the same runs and rules were compared before.
    pub already_exists: bool,
    pub report: AnalysisReportItem,
}

/// POST /v1/analysis/reports
#[utoipa::path(
    post,
    path = "/v1/analysis/reports",
    tag = "Analysis",
    summary = "Compare two sealed runs",
    description = "Equal runs and rules always yield the same report id and content.",
    request_body(content = CompareRequest, content_type = "application/json"),
    responses(
        (status = 200, description = "Report stored, or the identical report was already there", body = CompareResponse),
        (status = 400, description = "Malformed JSON, invalid identifier or invalid rules", body = ErrorEnvelope),
        (status = 404, description = "A run does not exist in this workspace and application", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 413, description = "Request body exceeds max_body_bytes", body = ErrorEnvelope),
        (status = 415, description = "Content-Type is not application/json", body = ErrorEnvelope),
        (status = 422, description = "Valid JSON with a wrong shape, type, unknown or missing field", body = ErrorEnvelope),
        (status = 503, description = "Analysis store unavailable, or too many concurrent analysis requests", body = ErrorEnvelope)
    )
)]
pub async fn create_report(
    State(st): State<Arc<AppState>>,
    permit: AnalysisPermit,
    ApiJson(request): ApiJson<CompareRequest>,
) -> Result<Json<CompareResponse>, ApiError> {
    check_ids(&[
        ("workspace", &request.workspace),
        ("app", &request.app),
        ("baseline.run_id", &request.baseline.run_id),
        ("candidate.run_id", &request.candidate.run_id),
    ])?;
    blocking(&st, Some(permit), move |store| {
        let (workspace, app) = (request.workspace, request.app);
        let load = |selector: &RunSelector| {
            let what = match selector.revision {
                Some(revision) => format!("run {}@{revision}", selector.run_id),
                None => format!("run {}", selector.run_id),
            };
            selector
                .revision
                .map_or_else(
                    || store.latest_revision(&workspace, &app, &selector.run_id),
                    Ok,
                )
                .and_then(|revision| store.load_run(&workspace, &app, &selector.run_id, revision))
                .map_err(|err| api_error(&what, err))
        };
        let (baseline, candidate) = (load(&request.baseline)?, load(&request.candidate)?);
        let report = build(&baseline, &candidate, &request.rules.unwrap_or_default())
            .map_err(|err| api_error("report", err))?;
        let (digest, outcome) = store
            .save_report(&report)
            .map_err(|err| api_error("report", err))?;
        Ok(CompareResponse {
            already_exists: outcome == SealOutcome::Unchanged,
            report: report_item(digest, &report),
            workspace,
            app,
        })
    })
    .await
    .map(Json)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReportFormat {
    #[default]
    Json,
    Markdown,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ReportQuery {
    /// `json` (default) or `markdown`.
    #[serde(default)]
    pub format: ReportFormat,
}

/// GET /v1/analysis/reports/{workspace}/{app}/{report_id}
#[utoipa::path(
    get,
    path = "/v1/analysis/reports/{workspace}/{app}/{report_id}",
    tag = "Analysis",
    summary = "Read or export one report",
    description = "The JSON body is the sealed document byte for byte: its SHA-256 equals the digest in the ETag header.",
    params(
        ("workspace" = String, Path, description = "Workspace of the report"),
        ("app" = String, Path, description = "Application of the report"),
        ("report_id" = String, Path, description = "Report id"),
        ReportQuery
    ),
    responses(
        (status = 200, description = "The sealed report", content((Report = "application/json"), (String = "text/markdown"))),
        (status = 400, description = "Invalid identifier or format", body = ErrorEnvelope),
        (status = 404, description = "No such report in this workspace and application", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 503, description = "Analysis store unavailable or the report is corrupt", body = ErrorEnvelope)
    )
)]
pub async fn get_report(
    State(st): State<Arc<AppState>>,
    ApiPath((workspace, app, report_id)): ApiPath<(String, String, String)>,
    ApiQuery(query): ApiQuery<ReportQuery>,
) -> Result<Response, ApiError> {
    check_ids(&[
        ("workspace", &workspace),
        ("app", &app),
        ("report_id", &report_id),
    ])?;
    let stored = blocking(&st, None, move |store| {
        store
            .load_report(&workspace, &app, &report_id)
            .map_err(|err| api_error(&format!("report {report_id}"), err))
    })
    .await?;
    let (content_type, body) = match query.format {
        ReportFormat::Json => ("application/json", stored.json),
        ReportFormat::Markdown => (
            "text/markdown; charset=utf-8",
            render_markdown(&stored.report, &stored.digest).into_bytes(),
        ),
    };
    let headers = [
        (header::CONTENT_TYPE, content_type.to_string()),
        (header::ETAG, format!("\"{}\"", stored.digest)),
    ];
    Ok((headers, body).into_response())
}
