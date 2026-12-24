//! `/analysis/import` — upload one run as exported files.

use topcoat::{
    Result,
    context::{Cx, context},
    router::{BodyLimit, StatusCode, content::multipart::Multipart, error::see_other, page},
    view::{View, component, view},
};

use super::scope_href;
use crate::client::analysis::{App, ImportFiles};
use crate::client::{ApiError, ConsoleState};
use crate::components::{backend_error, error_status, page_header};
use crate::ui::{Icon, PageMeta, icon};

/// Same as the engine's default `NC_MAX_BODY_BYTES`.
const MAX_UPLOAD_BYTES: usize = 32 * 1024 * 1024;

#[component]
async fn import_screen(
    cx: &Cx,
    problem: Option<String>,
    error: Option<ApiError>,
) -> Result<impl View> {
    Ok(view! {
        page_header(
            meta: PageMeta::analysis_import(),
            <a class="btn btn-ghost" href="/analysis">"Back to comparison"</a>
        )
        <div class="stack">
            if let Some(problem) = &problem {
                <div class="alert alert-warn" role="alert">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">"Check the files"</p>
                        <p>(problem.as_str())</p>
                    </div>
                </div>
            }
            if let Some(error) = &error {
                backend_error(error: error)
            }

            <form
                method="post"
                action="/analysis/import"
                enctype="multipart/form-data"
                class="card"
                data-validate="true"
                data-busy="true"
            >
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title">"Exported files"</h2>
                        <p class="card-desc">"Files are sent unmodified because their digests become part of the run. An import either succeeds completely or stores nothing."</p>
                    </div>
                </div>
                <div class="card-body">
                    <div class="form-grid">
                        <div class="field">
                            <label class="field-label" for="import-manifest">"Manifest" <span class="req">"*"</span></label>
                            <span class="field-hint" id="import-manifest-hint">"netchronicle.k6-prometheus/v1 with run id, version, scenario, environment and steady window."</span>
                            <input class="input" id="import-manifest" name="manifest" type="file" accept=".json,application/json" required=(true) aria-describedby="import-manifest-hint">
                        </div>
                        <div class="field">
                            <label class="field-label" for="import-k6">"k6 summary" <span class="req">"*"</span></label>
                            <span class="field-hint" id="import-k6-hint">"From --summary-export or handleSummary, with p(99) in summaryTrendStats."</span>
                            <input class="input" id="import-k6" name="k6" type="file" accept=".json,application/json" required=(true) aria-describedby="import-k6-hint">
                        </div>
                        <div class="field">
                            <label class="field-label" for="import-prometheus">"Prometheus exports" <span class="req">"*"</span></label>
                            <span class="field-hint" id="import-prometheus-hint">"One or more query_range responses with raw service-graph counters; rate() results are rejected."</span>
                            <input class="input" id="import-prometheus" name="prometheus" type="file" accept=".json,application/json" multiple=(true) required=(true) aria-describedby="import-prometheus-hint">
                        </div>
                    </div>
                    <div class="form-actions">
                        <button class="btn btn-primary" type="submit">
                            (icon(Icon::Check))
                            "Import and seal"
                        </button>
                        <span class="form-note">"Up to 32 MiB in total. Set NC_MAX_BODY_BYTES on the engine for its own limit."</span>
                    </div>
                </div>
            </form>
        </div>
    })
}

#[page(with(PageMeta::analysis_import()))]
async fn page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        import_screen(problem: None, error: None)
    })
}

/// Reads the upload, or explains what is missing.
async fn read_files(multipart: &mut Multipart) -> Result<Result<ImportFiles, String>> {
    let mut files = ImportFiles::default();
    while let Some(field) = multipart.next_field().await? {
        let name = field.name().unwrap_or_default().to_string();
        let bytes = field.bytes().await?;
        if bytes.is_empty() {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes.to_vec()) else {
            return Ok(Err(format!("The {name} file is not UTF-8 text.")));
        };
        match name.as_str() {
            "manifest" => files.manifest = text,
            "k6" => files.k6 = text,
            "prometheus" => files.prometheus.push(text),
            _ => {}
        }
    }
    let missing: Vec<&str> = [
        ("manifest", files.manifest.is_empty()),
        ("k6 summary", files.k6.is_empty()),
        ("Prometheus export", files.prometheus.is_empty()),
    ]
    .into_iter()
    .filter_map(|(name, empty)| empty.then_some(name))
    .collect();
    if missing.is_empty() {
        Ok(Ok(files))
    } else {
        Ok(Err(format!("Missing or empty: {}.", missing.join(", "))))
    }
}

#[page(
    POST,
    with(PageMeta::analysis_import()),
    with(BodyLimit::max(MAX_UPLOAD_BYTES))
)]
async fn submit(cx: &Cx, mut multipart: Multipart) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let (status, problem, error) = match read_files(&mut multipart).await? {
        Err(problem) => (StatusCode::BAD_REQUEST, Some(problem), None),
        Ok(files) => match state.api.import_run(&files).await {
            Ok(run) => {
                let scope = App {
                    workspace: run.workspace,
                    app: run.app,
                };
                let sealed = format!("{}@{}", run.run_id, run.revision);
                let notes = run.diagnostics.len().to_string();
                let repeated = if run.already_sealed { "1" } else { "0" };
                let url = scope_href(
                    &scope,
                    &[
                        ("sealed", sealed.as_str()),
                        ("notes", notes.as_str()),
                        ("repeated", repeated),
                    ],
                );
                return Err(see_other(&url).into());
            }
            Err(error) => (error_status(&error), None, Some(error)),
        },
    };
    Ok(view! {
        (status)
        import_screen(problem: problem, error: error)
    })
}
