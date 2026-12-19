//! `/jobs` — scheduled jobs, manual runs, and recent execution history.
//!
//! Four periodic jobs run on the backend's lease-backed scheduler. With
//! background workers enabled, manual runs are queued through
//! `POST /v1/jobs/{name}/run` and polled for the configured job wait
//! (`NC_JOB_WAIT_MS`, default five seconds); with
//! `--no-workers` the backend executes the job synchronously and returns the
//! terminal result in that response. Both paths end in the reload-safe PRG
//! flash. All job timestamps are epoch milliseconds; every other timestamp in
//! the API is microseconds, so formatting uses `format_ts_ms` and multiplies
//! by 1000 for relative wording.

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, content::Form, error::see_other, page, query_params},
    view::{View, ViewExt, component, view},
};

use crate::client::models::{Health, JobRun, JobsResponse, RunJobResponse};
use crate::client::{ApiClient, ApiError, ConsoleState, encode_segment};
use crate::components::{backend_error, error_status, page_header};
use crate::ui::{Icon, PageMeta, icon, status_tone};
use crate::util::parse::{parse_opt_u64, truthy};
use crate::util::time::{format_relative, format_run_duration_ms, format_ts_ms, now_micros};

#[query_params(error = bad_request)]
struct JobsQuery {
    ran: Option<String>,
    run: Option<String>,
    status: Option<String>,
    timeout: Option<String>,
    detail: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct JobForm {
    #[serde(default)]
    job: String,
}

#[derive(Debug, Clone, Default)]
struct JobsFlash {
    ran: Option<String>,
    run: Option<u64>,
    status: Option<String>,
    timeout: bool,
    detail: Option<String>,
}

#[derive(Debug, Clone)]
struct FormError {
    title: String,
    message: String,
}

fn enc(value: &str) -> String {
    encode_segment(value)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn badge_class_for_status(status: &str) -> &'static str {
    match status_tone(status) {
        "ok" => "badge badge-ok",
        "warn" => "badge badge-warn",
        "err" => "badge badge-err",
        _ => "badge badge-neutral",
    }
}

fn run_visual(status: &str) -> (&'static str, Icon) {
    match status_tone(status) {
        "ok" => ("run-icon ok", Icon::Check),
        "err" => ("run-icon fail", Icon::Alert),
        "warn" => ("run-icon running", Icon::Clock),
        _ => ("run-icon", Icon::Clock),
    }
}

fn opt_ts_ms(value: Option<i64>) -> String {
    value.map(format_ts_ms).unwrap_or_else(|| "—".to_string())
}

fn run_detail(run: &JobRun) -> Option<String> {
    let detail = non_empty(run.detail.as_deref());
    let error = non_empty(run.error.as_deref());
    match (detail, error) {
        (Some(detail), Some(error)) => Some(format!("{detail} · {error}")),
        (Some(detail), None) => Some(detail.to_string()),
        (None, Some(error)) => Some(error.to_string()),
        (None, None) => None,
    }
}

fn sync_run_detail(response: &RunJobResponse) -> Option<String> {
    let detail = non_empty(response.detail.as_deref());
    let error = non_empty(response.error.as_deref());
    match (detail, error) {
        (Some(detail), Some(error)) => Some(format!("{detail} · {error}")),
        (Some(detail), None) => Some(detail.to_string()),
        (None, Some(error)) => Some(error.to_string()),
        (None, None) => None,
    }
}

fn flash_from_query(query: &JobsQuery) -> JobsFlash {
    JobsFlash {
        ran: query
            .ran
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        run: parse_opt_u64("run", query.run.as_deref()).ok().flatten(),
        status: query
            .status
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        timeout: truthy(query.timeout.as_deref()),
        detail: query
            .detail
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
    }
}

fn redirect_url(
    job: &str,
    run_id: u64,
    status: Option<&str>,
    detail: Option<&str>,
    timeout: bool,
) -> String {
    let mut pairs: Vec<(&str, String)> =
        vec![("ran", job.to_string()), ("run", run_id.to_string())];
    if timeout {
        pairs.push(("timeout", "1".to_string()));
    }
    if let Some(status) = status {
        pairs.push(("status", status.to_string()));
    }
    if let Some(detail) = detail {
        pairs.push(("detail", detail.to_string()));
    }
    let query = pairs
        .iter()
        .map(|(key, value)| format!("{key}={}", enc(value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("/jobs?{query}")
}

async fn load_jobs(api: &ApiClient) -> Result<(JobsResponse, Health), ApiError> {
    let (jobs, health) = tokio::join!(api.jobs(), api.health());
    match (jobs, health) {
        (Ok(jobs), Ok(health)) => Ok((jobs, health)),
        (Err(error), _) => Err(error),
        (_, Err(error)) => Err(error),
    }
}

#[component]
async fn jobs_error_screen(cx: &Cx, error: ApiError) -> Result<impl View> {
    Ok(view! {
        page_header(
            meta: PageMeta::jobs(),
            <a class="btn btn-ghost" href="/jobs">
                (icon(Icon::Refresh))
                "Reload"
            </a>
            <a class="btn" href="/api">
                (icon(Icon::Book))
                "API reference"
            </a>
        )
        <div class="stack">
            backend_error(error: &error)
        </div>
    })
}

#[component]
async fn jobs_screen(
    cx: &Cx,
    jobs: JobsResponse,
    health: Health,
    flash: JobsFlash,
    form_error: Option<FormError>,
    now: i64,
    wait_secs: u64,
) -> Result<impl View> {
    let mut runs = jobs.recent_runs.clone();
    runs.sort_by_key(|left| std::cmp::Reverse(left.id));

    let flash_timeout = flash.timeout;
    let flash_ran = flash.ran.clone().unwrap_or_default();
    let has_ran = flash.ran.is_some();
    let flash_status = flash.status.clone().unwrap_or_default();
    let flash_detail = flash.detail.clone().unwrap_or_default();
    let flash_run = flash.run;
    let flash_run_href = flash.run.map(|id| format!("/jobs#run-{id}"));
    let flash_tone = if flash_timeout {
        "timeout"
    } else if matches!(flash_status.as_str(), "succeeded" | "success") {
        "success"
    } else if matches!(flash_status.as_str(), "failed" | "error") {
        "failure"
    } else {
        "other"
    };
    let flash_status_label = if flash_status.is_empty() {
        "unknown".to_string()
    } else {
        flash_status.clone()
    };

    Ok(view! {
        page_header(
            meta: PageMeta::jobs(),
            <a class="btn btn-ghost" href="/jobs">
                (icon(Icon::Refresh))
                "Reload"
            </a>
            <a class="btn" href="/api">
                (icon(Icon::Book))
                "API reference"
            </a>
        )

        <div class="stack">
            if let Some(error) = &form_error {
                <div class="alert alert-error" role="alert">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">(error.title.as_str())</p>
                        <p>(error.message.as_str())</p>
                    </div>
                </div>
            }

            if flash_timeout {
                <div class="alert alert-warn" role="status">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">"Manual run timed out after "(wait_secs)" s"</p>
                        <p>
                            if has_ran {
                                "The run for job "
                                <code>(flash_ran.as_str())</code>
                                if let Some(run) = flash_run {
                                    " (run #"(run)")"
                                }
                                " was queued but did not reach a terminal status within "(wait_secs)" seconds. It may still be pending or running; reload or inspect the run history below."
                            } else {
                                "The manual run was queued but did not reach a terminal status within "(wait_secs)" seconds. Reload or inspect the run history below."
                            }
                        </p>
                        if !health.workers_enabled {
                            <p>"Workers are disabled on this engine, so manual runs execute synchronously; reload or inspect the run history below."</p>
                        }
                        if let Some(href) = &flash_run_href {
                            <div class="row wrap">
                                <a class="btn btn-sm btn-ghost" href=(href.as_str())>"View run"</a>
                            </div>
                        }
                    </div>
                </div>
            } else if has_ran {
                if flash_tone == "success" {
                    <div class="alert alert-ok" role="status">
                        (icon(Icon::Check))
                        <div class="alert-body">
                            <p class="alert-title">"Manual run succeeded"</p>
                            <p>
                                "Job "<code>(flash_ran.as_str())</code>
                                if let Some(run) = flash_run {
                                    " · run #"(run)
                                }
                                " · status "(flash_status_label.as_str())
                                if !flash_detail.is_empty() {
                                    " · "(flash_detail.as_str())
                                }
                            </p>
                            if let Some(href) = &flash_run_href {
                                <div class="row wrap">
                                    <a class="btn btn-sm btn-ghost" href=(href.as_str())>"View run"</a>
                                </div>
                            }
                        </div>
                    </div>
                } else if flash_tone == "failure" {
                    <div class="alert alert-error" role="alert">
                        (icon(Icon::Alert))
                        <div class="alert-body">
                            <p class="alert-title">"Manual run failed"</p>
                            <p>
                                "Job "<code>(flash_ran.as_str())</code>
                                if let Some(run) = flash_run {
                                    " · run #"(run)
                                }
                                " · status "(flash_status_label.as_str())
                            </p>
                            if !flash_detail.is_empty() {
                                <p class="mono xsmall">(flash_detail.as_str())</p>
                            } else {
                                <p>"The job reported failure without a detail string; inspect the run history for the recorded error."</p>
                            }
                            if let Some(href) = &flash_run_href {
                                <div class="row wrap">
                                    <a class="btn btn-sm btn-ghost" href=(href.as_str())>"View run"</a>
                                </div>
                            }
                        </div>
                    </div>
                } else {
                    <div class="alert alert-warn" role="status">
                        (icon(Icon::Alert))
                        <div class="alert-body">
                            <p class="alert-title">"Manual run status: "(flash_status_label.as_str())</p>
                            <p>
                                "Job "<code>(flash_ran.as_str())</code>
                                if let Some(run) = flash_run {
                                    " · run #"(run)
                                }
                                " has not reached a terminal status yet."
                                if !flash_detail.is_empty() {
                                    " "(flash_detail.as_str())
                                }
                            </p>
                            if !health.workers_enabled {
                                <p>"Workers are disabled on this engine, so manual runs execute synchronously; inspect the error above or the run history."</p>
                            }
                            if let Some(href) = &flash_run_href {
                                <div class="row wrap">
                                    <a class="btn btn-sm btn-ghost" href=(href.as_str())>"View run"</a>
                                </div>
                            }
                        </div>
                    </div>
                }
            }

            if !health.workers_enabled {
                <div class="alert alert-warn" role="status">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">"workers disabled — manual runs execute synchronously"</p>
                        <p>"The engine reports workers_enabled=false (for example --no-workers). Periodic jobs do not fire automatically; Run now executes the selected job inside the request and records the terminal result. Metrics stay buffered until a manual metrics.flush or graceful shutdown."</p>
                    </div>
                </div>
            }

            <section aria-labelledby="jobs-title">
                <div class="stack-sm">
                    <div class="row wrap between">
                        <div class="card-head-text">
                            <h2 class="card-title" id="jobs-title">"Scheduled jobs"</h2>
                            <p class="card-desc">"Four periodic jobs run on a lease-backed scheduler. With workers enabled, Run now queues a run and polls for up to "(wait_secs)" seconds; with workers disabled it executes synchronously and reports the result immediately."</p>
                        </div>
                        <span class="badge badge-neutral">(jobs.jobs.len())" jobs"</span>
                    </div>
                    if jobs.jobs.is_empty() {
                        <div class="feed-empty">"No jobs are registered on this engine."</div>
                    } else {
                        <div class="job-grid">
                            for job in &jobs.jobs {
                                let job_title_id = format!("job-{}-title", job.name);
                                let enabled_badge = if job.enabled { "badge badge-ok" } else { "badge badge-neutral" };
                                let enabled_label = if job.enabled { "enabled" } else { "disabled" };
                                <article class="job-card" aria-labelledby=(job_title_id.as_str())>
                                    <div class="job-card-head">
                                        <h3 class="job-name" id=(job_title_id.as_str())>(job.name.as_str())</h3>
                                        <span class="job-kind">(job.kind.as_str())</span>
                                        <span class=(enabled_badge)>(enabled_label)</span>
                                        if let Some(status) = job.last_status.as_deref() {
                                            <span class=(badge_class_for_status(status))>(status)</span>
                                        } else {
                                            <span class="badge badge-neutral">"no runs yet"</span>
                                        }
                                    </div>
                                    <dl class="job-kv">
                                        <dt>"Interval"</dt>
                                        <dd>(job.interval_secs)" s"</dd>
                                        <dt>"Last run"</dt>
                                        <dd>
                                            if let Some(ms) = job.last_run_at {
                                                (format_ts_ms(ms))
                                                " ("(format_relative(ms.saturating_mul(1_000), now))")"
                                            } else {
                                                "—"
                                            }
                                        </dd>
                                        <dt>"Next run"</dt>
                                        <dd>
                                            if let Some(ms) = job.next_run_at {
                                                (format_ts_ms(ms))
                                                " ("(format_relative(ms.saturating_mul(1_000), now))")"
                                            } else {
                                                "—"
                                            }
                                        </dd>
                                        <dt>"Last error"</dt>
                                        <dd>
                                            if let Some(error) = non_empty(job.last_error.as_deref()) {
                                                (error)
                                            } else {
                                                "—"
                                            }
                                        </dd>
                                    </dl>
                                    if job.kind == "retention_gc" {
                                        <p class="form-note">"Caution: retention.gc deletes old metric segments. Run fixed-date demo fixtures with NC_RETENTION_DAYS=0."</p>
                                    }
                                    <form method="post" action="/jobs" data-busy="true">
                                        <input type="hidden" name="job" value=(job.name.as_str())>
                                        <button
                                            class="btn btn-primary w-full"
                                            type="submit"
                                            aria-label=(format!("Run now: {}", job.name))
                                        >
                                            (icon(Icon::Play))
                                            "Run now"
                                        </button>
                                    </form>
                                </article>
                            }
                        </div>
                    }
                </div>
            </section>

            <section class="card" aria-labelledby="runs-title">
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title" id="runs-title">"Recent runs"</h2>
                        <p class="card-desc">"Newest first. Job timestamps are epoch milliseconds from the backend; duration is finished_at − queued_at (or started_at when queued_at is omitted)."</p>
                    </div>
                    <span class="badge badge-neutral">(runs.len())" runs"</span>
                </div>
                <div class="card-body">
                    if runs.is_empty() {
                        <div class="feed-empty">"No job runs have been recorded yet."</div>
                    } else {
                        <ol class="run-list">
                            for run in &runs {
                                let status = if run.status.trim().is_empty() { "unknown" } else { run.status.as_str() };
                                let (run_icon_class, run_icon) = run_visual(status);
                                let run_badge = badge_class_for_status(status);
                                let trigger = non_empty(Some(run.trigger.as_str())).unwrap_or("—");
                                let worker = non_empty(run.worker.as_deref()).unwrap_or("—");
                                let duration = format_run_duration_ms(run.queued_at.or(run.started_at), run.finished_at);
                                <li class="run-item" id=(format!("run-{}", run.id))>
                                    <span class=(run_icon_class)>(icon(run_icon))</span>
                                    <div class="run-main">
                                        <div class="run-title">
                                            <span class="run-job">"#"(run.id)" · "(run.job.as_str())</span>
                                            <span class=(run_badge)>(status)</span>
                                            <span class="badge badge-neutral">"trigger "(trigger)</span>
                                            <span class="badge badge-neutral">"attempt "(run.attempt)</span>
                                            <span class="badge badge-neutral">"worker "(worker)</span>
                                        </div>
                                        <div class="run-meta">
                                            "queued "(opt_ts_ms(run.queued_at))
                                            " · started "(opt_ts_ms(run.started_at))
                                            " · finished "(opt_ts_ms(run.finished_at))
                                        </div>
                                        if let Some(detail) = non_empty(run.detail.as_deref()) {
                                            <div class="run-detail">"detail: "(detail)</div>
                                        }
                                        if let Some(error) = non_empty(run.error.as_deref()) {
                                            <div class="run-error">"error: "(error)</div>
                                        }
                                    </div>
                                    <span class="run-time">(duration)</span>
                                </li>
                            }
                        </ol>
                    }
                </div>
            </section>
        </div>
    })
}

#[page(with(PageMeta::jobs()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let wait_secs = state.api.job_wait_timeout().as_secs().max(1);
    let query = query_params::<JobsQuery>(cx)?;
    let flash = flash_from_query(query);
    let now = now_micros();
    let result = load_jobs(&state.api).await;
    let status = match &result {
        Ok(_) => StatusCode::OK,
        Err(error) => error_status(error),
    };

    Ok(view! {
        (status)
        match result {
            Ok(data) => {
                jobs_screen(
                    jobs: data.0,
                    health: data.1,
                    flash: flash,
                    form_error: None,
                    now: now,
                    wait_secs: wait_secs,
                )
            }
            Err(error) => {
                jobs_error_screen(error: error)
            }
        }
    })
}

#[page(POST, with(PageMeta::jobs()))]
async fn submit(cx: &Cx, Form(form): Form<JobForm>) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let wait_secs = state.api.job_wait_timeout().as_secs().max(1);
    let now = now_micros();
    let job = form.job.trim().to_string();

    if job.is_empty() {
        let form_error = FormError {
            title: "Choose a job to run".to_string(),
            message: "No job was selected. Use one of the Run now buttons on a job card."
                .to_string(),
        };
        let result = load_jobs(&state.api).await;
        let status = match &result {
            Ok(_) => StatusCode::BAD_REQUEST,
            Err(error) => error_status(error),
        };
        return Ok(view! {
            (status)
            match result {
                Ok(data) => {
                    jobs_screen(
                        jobs: data.0,
                        health: data.1,
                        flash: JobsFlash::default(),
                        form_error: Some(form_error),
                        now: now,
                        wait_secs: wait_secs,
                    )
                }
                Err(error) => {
                    jobs_error_screen(error: error)
                }
            }
        }
        .boxed());
    }

    let queued = match state.api.run_job(&job).await {
        Ok(response) => response,
        Err(error) => {
            let status = error_status(&error);
            return Ok(view! {
                (status)
                jobs_error_screen(error: error)
            }
            .boxed());
        }
    };

    if !queued.queued {
        // `--no-workers`: the backend executed the run inside this request and
        // returned its terminal status; no polling is required.
        let status = queued
            .status
            .as_deref()
            .unwrap_or(if queued.error.is_some() {
                "failed"
            } else {
                "succeeded"
            });
        let detail = sync_run_detail(&queued);
        let url = redirect_url(&job, queued.run_id, Some(status), detail.as_deref(), false);
        return Err(see_other(&url).into());
    }

    let wait_result = state
        .api
        .wait_for_run(&job, queued.run_id, state.api.job_wait_timeout())
        .await;

    match wait_result {
        Ok(Some(run)) => {
            let detail = run_detail(&run);
            let url = redirect_url(
                &job,
                run.id,
                Some(run.status.as_str()),
                detail.as_deref(),
                false,
            );
            Err(see_other(&url).into())
        }
        Ok(None) => {
            let url = redirect_url(&job, queued.run_id, None, None, true);
            Err(see_other(&url).into())
        }
        Err(error) => {
            let status = error_status(&error);
            Ok(view! {
                (status)
                jobs_error_screen(error: error)
            }
            .boxed())
        }
    }
}
