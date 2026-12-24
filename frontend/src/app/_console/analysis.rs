//! `/analysis` — choose two sealed load-test runs and open earlier reports.

mod export;
mod import;
mod report;

use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, page, query_params},
    view::{View, view},
};

use crate::client::analysis::{App, Reports, RunItem, Runs};
use crate::client::{ApiClient, ApiError, ConsoleState, encode_segment};
use crate::components::{backend_error, error_status, page_header};
use crate::ui::{Icon, PageMeta, icon};
use crate::util::time::format_ts;

#[query_params(error = bad_request)]
struct AnalysisQuery {
    workspace: Option<String>,
    app: Option<String>,
    runs: Option<String>,
    reports: Option<String>,
    sealed: Option<String>,
    notes: Option<String>,
    repeated: Option<String>,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn query_string(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{key}={}", encode_segment(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn scope_href(scope: &App, extra: &[(&str, &str)]) -> String {
    let mut pairs = vec![
        ("workspace", scope.workspace.as_str()),
        ("app", scope.app.as_str()),
    ];
    pairs.extend_from_slice(extra);
    format!("/analysis?{}", query_string(&pairs))
}

fn report_href(scope: &App, id: &str, extra: &[(&str, &str)]) -> String {
    let mut pairs = vec![
        ("workspace", scope.workspace.as_str()),
        ("app", scope.app.as_str()),
        ("id", id),
    ];
    pairs.extend_from_slice(extra);
    format!("/analysis/report?{}", query_string(&pairs))
}

/// Badge class and wording for a report outcome.
fn outcome_badge(outcome: &str) -> (&'static str, &'static str) {
    match outcome {
        "regression_detected" => ("badge badge-err", "Regression detected"),
        "no_regression_detected" => ("badge badge-ok", "No rule fired"),
        "not_comparable" => ("badge badge-warn", "Not comparable"),
        "insufficient_evidence" => ("badge badge-warn", "Insufficient evidence"),
        _ => ("badge badge-neutral", "Unknown outcome"),
    }
}

fn percent(value: Option<f64>) -> String {
    value.map_or("unknown".into(), |value| format!("{:.1}%", value * 100.0))
}

fn number(value: Option<f64>) -> String {
    value.map_or("unknown".into(), |value| format!("{value}"))
}

struct Loaded {
    apps: Vec<App>,
    selected: Option<(App, Runs, Reports)>,
}

async fn load(api: &ApiClient, query: &AnalysisQuery) -> Result<Loaded, ApiError> {
    let apps = api.analysis_apps().await?;
    let requested = non_empty(query.workspace.as_deref()).zip(non_empty(query.app.as_deref()));
    let scope = match requested {
        Some((workspace, app)) => Some(App {
            workspace: workspace.to_string(),
            app: app.to_string(),
        }),
        None if apps.len() == 1 => apps.first().cloned(),
        None => None,
    };
    let selected = match scope {
        Some(scope) => {
            let (runs, reports) = tokio::join!(
                api.analysis_runs(&scope, non_empty(query.runs.as_deref())),
                api.analysis_reports(&scope, non_empty(query.reports.as_deref())),
            );
            Some((scope, runs?, reports?))
        }
        None => None,
    };
    Ok(Loaded { apps, selected })
}

/// The two most recent windows, oldest first.
fn suggested(runs: &[RunItem]) -> (String, String) {
    let mut recent: Vec<&RunItem> = runs.iter().collect();
    recent.sort_by_key(|run| std::cmp::Reverse((run.window.from_us, &run.run_id, run.revision)));
    let candidate = recent.first();
    // A newer revision corrects the same run; it is not a baseline for it.
    let baseline = candidate.and_then(|newest| recent.iter().find(|r| r.run_id != newest.run_id));
    let name = |run: Option<&&RunItem>| {
        run.map_or(String::new(), |run| {
            format!("{}@{}", run.run_id, run.revision)
        })
    };
    (name(baseline), name(candidate))
}

#[page(with(PageMeta::analysis()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<AnalysisQuery>(cx)?;
    let result = load(&state.api, query).await;
    let status = result.as_ref().err().map_or(StatusCode::OK, error_status);
    let sealed = non_empty(query.sealed.as_deref());
    let notes = non_empty(query.notes.as_deref()).filter(|notes| *notes != "0");
    let repeated = query.repeated.as_deref() == Some("1");

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::analysis(),
            <a class="btn btn-primary" href="/analysis/import">
                (icon(Icon::Layers))
                "Import a run"
            </a>
        )

        <div class="stack">
            if let Some(run) = sealed {
                <div class="alert alert-ok" role="status">
                    (icon(Icon::Check))
                    <div class="alert-body">
                        <p class="alert-title">
                            (if repeated { "This run was already sealed" } else { "Run sealed" })
                        </p>
                        <p>
                            <code>(run)</code>
                            if repeated {
                                " holds exactly this content; nothing was changed."
                            } else {
                                " is now immutable and can be compared."
                            }
                            if let Some(notes) = notes {
                                " It has "(notes)" data-quality note(s), listed in every report that uses it."
                            }
                        </p>
                    </div>
                </div>
            }

            match result {
                Err(error) => {
                    backend_error(error: &error)
                }
                Ok(Loaded { apps, selected }) => {
                    if apps.is_empty() {
                        <section class="empty" aria-labelledby="analysis-empty-title">
                            <span class="empty-icon">(icon(Icon::Layers))</span>
                            <h2 class="empty-title" id="analysis-empty-title">"No load-test runs yet"</h2>
                            <p class="empty-body">"Import a baseline run and a candidate run of the same scenario, then compare them here."</p>
                            <div class="empty-actions">
                                <a class="btn btn-primary" href="/analysis/import">"Import the first run"</a>
                            </div>
                        </section>
                    }

                    if apps.len() > 1 {
                        <nav class="chip-row" aria-label="Applications">
                            for item in &apps {
                                let current = selected.as_ref().is_some_and(|(scope, _, _)| scope == item);
                                <a
                                    class="chip"
                                    href=(scope_href(item, &[]))
                                    aria-current=(if current { Some("true") } else { None })
                                >
                                    (format!("{} / {}", item.workspace, item.app))
                                </a>
                            }
                        </nav>
                        if selected.is_none() {
                            <p class="form-note">"Choose an application to see its runs and reports."</p>
                        }
                    }

                    if let Some((scope, runs, reports)) = &selected {
                        let (baseline, candidate) = suggested(&runs.runs);
                        let runs_next = runs.next_cursor.as_deref().map(|cursor| scope_href(scope, &[("runs", cursor)]));
                        let reports_next = reports.next_cursor.as_deref().map(|cursor| scope_href(scope, &[("reports", cursor)]));

                        <form method="post" action="/analysis/report" class="card" data-validate="true" data-busy="true">
                            <input type="hidden" name="workspace" value=(scope.workspace.as_str())>
                            <input type="hidden" name="app" value=(scope.app.as_str())>
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title">"Compare two runs"</h2>
                                    <p class="card-desc">"The same two runs and rules always give the same report."</p>
                                </div>
                                <span class="badge badge-neutral">(format!("{} / {}", scope.workspace, scope.app))</span>
                            </div>
                            <div class="card-body">
                                <div class="form-grid">
                                    <div class="field">
                                        <label class="field-label" for="analysis-baseline">"Baseline" <span class="req">"*"</span></label>
                                        <span class="field-hint" id="analysis-baseline-hint">"The run before the release, as run@revision. Without a revision the newest one is used."</span>
                                        <input class="input input-mono" id="analysis-baseline" name="baseline" list="analysis-runs" value=(baseline.as_str()) required=(true) aria-describedby="analysis-baseline-hint" autocomplete="off" spellcheck="false">
                                    </div>
                                    <div class="field">
                                        <label class="field-label" for="analysis-candidate">"Candidate" <span class="req">"*"</span></label>
                                        <span class="field-hint" id="analysis-candidate-hint">"The run to judge against the baseline."</span>
                                        <input class="input input-mono" id="analysis-candidate" name="candidate" list="analysis-runs" value=(candidate.as_str()) required=(true) aria-describedby="analysis-candidate-hint" autocomplete="off" spellcheck="false">
                                    </div>
                                </div>
                                <datalist id="analysis-runs">
                                    for run in &runs.runs {
                                        <option value=(format!("{}@{}", run.run_id, run.revision))>(format!("{} · {}", run.version, run.scenario))</option>
                                    }
                                </datalist>
                                <div class="form-actions">
                                    <button class="btn btn-primary" type="submit">
                                        (icon(Icon::Search))
                                        "Compare runs"
                                    </button>
                                </div>
                            </div>
                        </form>

                        <section class="card" aria-labelledby="analysis-reports-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="analysis-reports-title">"Reports"</h2>
                                    <p class="card-desc">"Stored comparisons of this application."</p>
                                </div>
                                <span class="badge badge-neutral">(reports.reports.len())" shown"</span>
                            </div>
                            <div class="card-body">
                                if reports.reports.is_empty() {
                                    <div class="feed-empty">"No reports yet. Compare two runs to create one."</div>
                                } else {
                                    <div class="table-region" role="region" aria-label="Reports table" tabindex="0">
                                        <table class="data-table compact">
                                            <caption>"Reports ordered by report id"</caption>
                                            <thead>
                                                <tr>
                                                    <th scope="col">"Versions"</th>
                                                    <th scope="col">"Outcome"</th>
                                                    <th scope="col">"Runs"</th>
                                                    <th scope="col">"Rules"</th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                for item in &reports.reports {
                                                    let (class, label) = outcome_badge(&item.outcome);
                                                    <tr>
                                                        <th scope="row">
                                                            <a href=(report_href(scope, &item.report_id, &[]))>
                                                                (format!("{} → {}", item.baseline.version, item.candidate.version))
                                                            </a>
                                                        </th>
                                                        <td><span class=(class)>(label)</span></td>
                                                        <td class="mono">(format!("{}@{} → {}@{}", item.baseline.run_id, item.baseline.revision, item.candidate.run_id, item.candidate.revision))</td>
                                                        <td class="mono">(item.rules_version.as_str())</td>
                                                    </tr>
                                                }
                                            </tbody>
                                        </table>
                                    </div>
                                }
                                if let Some(href) = &reports_next {
                                    <div class="row wrap pager" role="navigation" aria-label="Report pages">
                                        <a class="btn btn-sm btn-primary" href=(href.as_str())>"Next reports"(icon(Icon::ArrowRight))</a>
                                    </div>
                                }
                            </div>
                        </section>

                        <section class="card" aria-labelledby="analysis-runs-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="analysis-runs-title">"Sealed runs"</h2>
                                    <p class="card-desc">"A sealed run never changes. Corrections are imported as a new revision."</p>
                                </div>
                                <span class="badge badge-neutral">(runs.runs.len())" shown"</span>
                            </div>
                            <div class="card-body">
                                if runs.runs.is_empty() {
                                    <div class="feed-empty">"No sealed runs for this application."</div>
                                } else {
                                    <div class="table-region" role="region" aria-label="Sealed runs table" tabindex="0">
                                        <table class="data-table">
                                            <caption>"Runs ordered by run id and revision; times are UTC"</caption>
                                            <thead>
                                                <tr>
                                                    <th scope="col">"Run"</th>
                                                    <th scope="col">"Version"</th>
                                                    <th scope="col">"Scenario"</th>
                                                    <th scope="col">"Steady window"</th>
                                                    <th scope="col">"Target CCU"</th>
                                                    <th scope="col">"Coverage (topology / metrics)"</th>
                                                    <th scope="col">"Size"</th>
                                                    <th scope="col">"Notes"</th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                for run in &runs.runs {
                                                    <tr>
                                                        <th scope="row" class="mono">(format!("{}@{}", run.run_id, run.revision))</th>
                                                        <td>(run.version.as_str())</td>
                                                        <td>(run.scenario.as_str())</td>
                                                        <td class="nowrap">(format!("{}, {} s", format_ts(run.window.from_us), (run.window.to_us - run.window.from_us) / 1_000_000))</td>
                                                        <td class="num">(number(run.target_ccu))</td>
                                                        <td class="num">(format!("{} / {}", percent(run.coverage.topology), percent(run.coverage.metrics)))</td>
                                                        <td class="nowrap">(format!("{} services, {} calls", run.services, run.edges))</td>
                                                        <td class="num">(run.diagnostics)</td>
                                                    </tr>
                                                }
                                            </tbody>
                                        </table>
                                    </div>
                                }
                                if let Some(href) = &runs_next {
                                    <div class="row wrap pager" role="navigation" aria-label="Run pages">
                                        <a class="btn btn-sm btn-primary" href=(href.as_str())>"Next runs"(icon(Icon::ArrowRight))</a>
                                    </div>
                                }
                            </div>
                        </section>
                    }
                }
            }
        </div>
    })
}
