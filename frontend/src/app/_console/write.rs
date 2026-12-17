//! `/write` — write studio for entities, relations and metric batches, plus
//! the canonical demo seed.
//!
//! GET renders the selected tab with a sample payload (or a submitted draft
//! after a failed POST, which re-renders with a 400/backend status). Successful
//! writes and the seed use a 303 PRG redirect carrying a structured flash in
//! query parameters, so reloading the success page never double-posts.

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, content::Form, error::see_other, page, query_params},
    view::{View, ViewExt, component, view},
};

use crate::client::{ApiError, ConsoleState, encode_segment};
use crate::components::{backend_error, error_status, page_header};
use crate::seed::seed_demo;
use crate::ui::{Icon, PageMeta, icon};
use crate::util::parse::{parse_opt_u64, truthy};

const PAYLOAD_ID: &str = "write-payload";
const PAYLOAD_HINT_ID: &str = "write-payload-hint";
const PAYLOAD_ERROR_ID: &str = "write-payload-error";

#[query_params(error = bad_request)]
struct WriteQuery {
    tab: Option<String>,
    saved: Option<String>,
    commit: Option<String>,
    accepted: Option<String>,
    new: Option<String>,
    touched: Option<String>,
    ids: Option<String>,
    skipped: Option<String>,
    examples: Option<String>,
    seeded: Option<String>,
    message: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WriteForm {
    #[serde(default)]
    action: String,
    #[serde(default)]
    tab: String,
    #[serde(default)]
    payload: String,
    #[serde(default)]
    redirect: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteTab {
    Entities,
    Relations,
    Metrics,
}

impl WriteTab {
    fn parse(raw: Option<&str>) -> Self {
        match raw
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("relations") => Self::Relations,
            Some("metrics") => Self::Metrics,
            _ => Self::Entities,
        }
    }

    fn from_action(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "entities" => Some(Self::Entities),
            "relations" => Some(Self::Relations),
            "metrics" => Some(Self::Metrics),
            _ => None,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Entities => "entities",
            Self::Relations => "relations",
            Self::Metrics => "metrics",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Entities => "Entities",
            Self::Relations => "Relations",
            Self::Metrics => "Metrics",
        }
    }

    const fn tab_count(self) -> &'static str {
        match self {
            Self::Entities => "batch",
            Self::Relations => "edges",
            Self::Metrics => "series",
        }
    }

    const fn form_title(self) -> &'static str {
        match self {
            Self::Entities => "Send entity events",
            Self::Relations => "Send relation events",
            Self::Metrics => "Send metric samples",
        }
    }

    const fn submit_label(self) -> &'static str {
        match self {
            Self::Entities => "Send entities batch",
            Self::Relations => "Send relations batch",
            Self::Metrics => "Send metrics batch",
        }
    }

    const fn tab_desc(self) -> &'static str {
        match self {
            Self::Entities => {
                "POST /v1/entities — batch upsert/delete entity events. Each event needs kind and key; valid_from and observed_at accept RFC 3339 or epoch microseconds. Props are flat scalars and replace the whole property map."
            }
            Self::Relations => {
                "POST /v1/relations — batch upsert/delete relation events. Relation identity is (src, dst, type): re-sending the same triple reopens or appends a version instead of creating a new relation."
            }
            Self::Metrics => {
                "POST /v1/metrics — append columnar series (or point samples). The sample targets the seeded docker://api-7d9 → docker://db-1 calls edge; create relations first because unknown identities are skipped."
            }
        }
    }

    const fn payload_hint(self) -> &'static str {
        match self {
            Self::Entities => {
                "Paste a JSON object with an entities array. Submit a valid batch to get commit_seq, accepted and entity ids; errors keep this draft."
            }
            Self::Relations => {
                "Paste a JSON object with a relations array. src and dst are {kind, key} selectors; valid_from/observed_at accept RFC 3339 or epoch microseconds."
            }
            Self::Metrics => {
                "Paste a JSON object with a series (columnar) or samples array. The sample matches the seeded docker://api-7d9 → docker://db-1 calls edge; create relations first."
            }
        }
    }

    const fn sample_note(self) -> &'static str {
        match self {
            Self::Entities => {
                "Two events with flat scalar props using the canonical docker:// keys. Replace keys and props with your own; props replace rather than merge."
            }
            Self::Relations => {
                "One calls relation between the canonical container keys. Send entities/relations before metrics if you want metric series to attach to an existing edge."
            }
            Self::Metrics => {
                "A 3-point columnar series for the seeded docker://api-7d9 → docker://db-1 calls edge. Run the seed or create that relation first; unknown relations are counted in skipped_unknown_relations."
            }
        }
    }

    const fn sample(self) -> &'static str {
        match self {
            Self::Entities => {
                r#"{
  "entities": [
    {
      "kind": "container",
      "key": "docker://api-7d9",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "pod": "api-7d9f", "namespace": "prod", "node": "k8s-03" },
      "observed_at": "2024-01-15T10:30:00Z"
    },
    {
      "kind": "service",
      "key": "checkout",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "tier": "edge", "owner": "payments" },
      "observed_at": "2024-01-15T10:30:00Z"
    }
  ]
}"#
            }
            Self::Relations => {
                r#"{
  "relations": [
    {
      "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "protocol": "TCP", "port": 5432 },
      "observed_at": "2024-01-15T10:30:00Z"
    }
  ]
}"#
            }
            Self::Metrics => {
                r#"{
  "series": [
    {
      "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls",
      "start": "2024-01-15T10:30:00Z",
      "step_us": 30000000,
      "metrics": {
        "rps": [120, 130, 140],
        "latency_p99": [25.0, 25.5, 26.0],
        "error_count": [0, 0, 1]
      }
    }
  ]
}"#
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct WriteFlash {
    seeded: bool,
    message: Option<String>,
    saved: Option<String>,
    commit: Option<u64>,
    accepted: Option<u64>,
    new_count: Option<u64>,
    touched: Option<u64>,
    skipped: Option<u64>,
    ids: Vec<String>,
    examples: Vec<String>,
}

#[derive(Debug, Clone)]
struct WriteError {
    title: String,
    message: String,
}

struct WriteModel {
    tab: WriteTab,
    draft: String,
    flash: WriteFlash,
    local_error: Option<WriteError>,
    api_error: Option<ApiError>,
    seed_error: bool,
}

fn enc(value: &str) -> String {
    encode_segment(value)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn parse_u64_field(name: &str, raw: Option<&str>) -> Option<u64> {
    parse_opt_u64(name, raw).ok().flatten()
}

fn split_ids(raw: Option<&str>) -> Vec<String> {
    raw.map(|text| {
        text.split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

fn split_examples(raw: Option<&str>) -> Vec<String> {
    raw.map(|text| {
        text.split('|')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

fn flash_from_query(query: &WriteQuery) -> WriteFlash {
    WriteFlash {
        seeded: truthy(query.seeded.as_deref()),
        message: non_empty(query.message.as_deref()).map(str::to_string),
        saved: non_empty(query.saved.as_deref()).map(|value| value.to_ascii_lowercase()),
        commit: parse_u64_field("commit", query.commit.as_deref()),
        accepted: parse_u64_field("accepted", query.accepted.as_deref()),
        new_count: parse_u64_field("new", query.new.as_deref()),
        touched: parse_u64_field("touched", query.touched.as_deref()),
        skipped: parse_u64_field("skipped", query.skipped.as_deref()),
        ids: split_ids(query.ids.as_deref()),
        examples: split_examples(query.examples.as_deref()),
    }
}

fn build_url(path: &str, pairs: &[(&str, String)]) -> String {
    let query = pairs
        .iter()
        .map(|(key, value)| format!("{key}={}", enc(value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{path}?{query}")
}

fn join_ids(ids: &[u64]) -> String {
    ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",")
}

fn num(value: Option<u64>) -> String {
    value
        .map(|number| number.to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn tab_href(tab: WriteTab) -> String {
    match tab {
        WriteTab::Entities => "/write".to_string(),
        other => format!("/write?tab={}", other.as_str()),
    }
}

#[component]
async fn write_screen(cx: &Cx, model: WriteModel) -> Result<impl View> {
    let tab = model.tab;
    let sample = tab.sample();
    let reset_href = tab_href(tab);
    let has_local_error = model.local_error.is_some();
    let described_by = if has_local_error {
        "write-payload-hint write-payload-error"
    } else {
        "write-payload-hint"
    };

    let flash = model.flash;
    let show_seed_success = flash.seeded || flash.saved.as_deref() == Some("seed");
    let saved = flash.saved.as_deref();
    let saved_entities = saved == Some("entities");
    let saved_relations = saved == Some("relations");
    let saved_metrics = saved == Some("metrics");
    let ids_text = flash.ids.join(", ");
    let entity_summary = format!(
        "commit_seq {} · accepted {} · new_entities {}",
        num(flash.commit),
        num(flash.accepted),
        num(flash.new_count)
    );
    let relation_summary = format!(
        "commit_seq {} · accepted {} · new_relations {}",
        num(flash.commit),
        num(flash.accepted),
        num(flash.new_count)
    );
    let metrics_summary = format!(
        "accepted {} point values · series_touched {} · series_created {} · skipped_unknown_relations {}",
        num(flash.accepted),
        num(flash.touched),
        num(flash.new_count),
        num(flash.skipped)
    );
    let has_skipped =
        saved_metrics && (flash.skipped.unwrap_or(0) > 0 || !flash.examples.is_empty());

    Ok(view! {
        page_header(
            meta: PageMeta::write(),
            <a class="btn btn-ghost" href="/api">
                (icon(Icon::Book))
                "API reference"
            </a>
            <a class="btn" href="/changes">
                (icon(Icon::Activity))
                "Change feed"
            </a>
        )

        <div class="stack">
            if let Some(error) = &model.local_error {
                <div class="alert alert-error" role="alert" id=(PAYLOAD_ERROR_ID)>
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">(error.title.as_str())</p>
                        <p>(error.message.as_str())</p>
                        <p class="form-note">"Nothing was sent to the backend; your draft is preserved in the editor below."</p>
                    </div>
                </div>
            }

            if model.seed_error {
                <div class="alert alert-error" role="alert">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">"Seeding stopped before completion"</p>
                        <p>"The canonical scenario is written in several batches. Earlier batches may already be committed; re-running on a non-fresh engine appends versions and can shift ids and commit sequences. Inspect the change feed and graph before retrying."</p>
                    </div>
                </div>
            }

            if let Some(error) = &model.api_error {
                backend_error(error: error)
            }

            if show_seed_success {
                <div class="alert alert-ok" role="status">
                    (icon(Icon::Check))
                    <div class="alert-body">
                        <p class="alert-title">"Demo scenario written"</p>
                        if let Some(message) = flash.message.as_deref() {
                            <p>(message)</p>
                        } else {
                            <p>"The canonical scenario was written through the public HTTP API: five entities, seven relations, the failure/restart/failover timeline and 372 metric points."</p>
                        }
                        <div class="row wrap">
                            <a class="btn btn-sm btn-ghost" href="/">"Open overview"</a>
                            <a class="btn btn-sm btn-ghost" href="/graph">"Graph explorer"</a>
                            <a class="btn btn-sm btn-ghost" href="/changes">"Change feed"</a>
                        </div>
                    </div>
                </div>
            } else if saved_entities {
                <div class="alert alert-ok" role="status">
                    (icon(Icon::Check))
                    <div class="alert-body">
                        <p class="alert-title">"Entities batch accepted"</p>
                        <p>(entity_summary.as_str())</p>
                        if !ids_text.is_empty() {
                            <p class="mono xsmall">"IDs: "(ids_text.as_str())</p>
                        }
                        <p class="form-note">"Graph writes are not idempotent: re-submitting the same events appends versions. Use the change feed to confirm what was committed."</p>
                        <div class="row wrap">
                            <a class="btn btn-sm btn-ghost" href="/changes">"Open change feed"</a>
                            <a class="btn btn-sm btn-ghost" href="/graph">"Open graph"</a>
                        </div>
                    </div>
                </div>
            } else if saved_relations {
                <div class="alert alert-ok" role="status">
                    (icon(Icon::Check))
                    <div class="alert-body">
                        <p class="alert-title">"Relations batch accepted"</p>
                        <p>(relation_summary.as_str())</p>
                        if !ids_text.is_empty() {
                            <p class="mono xsmall">"IDs: "(ids_text.as_str())</p>
                        }
                        <p class="form-note">"Re-sending the same (src, dst, type) triple reopens or appends a version instead of creating a new relation."</p>
                        <div class="row wrap">
                            <a class="btn btn-sm btn-ghost" href="/changes">"Open change feed"</a>
                            <a class="btn btn-sm btn-ghost" href="/graph">"Open graph"</a>
                        </div>
                    </div>
                </div>
            } else if saved_metrics {
                <div class="alert alert-ok" role="status">
                    (icon(Icon::Check))
                    <div class="alert-body">
                        <p class="alert-title">"Metrics batch accepted (buffered)"</p>
                        <p>(metrics_summary.as_str())</p>
                        <p class="form-note">"accepted counts point values in the in-memory hot buffer, not durable storage: points become durable after metrics.flush or a graceful shutdown. A hard kill before flush can lose them. With --no-workers nothing flushes automatically; Run now on metrics.flush executes synchronously, and graceful shutdown still flushes."</p>
                        <div class="row wrap">
                            <a class="btn btn-sm btn-ghost" href="/jobs">"Open jobs"</a>
                            <a class="btn btn-sm btn-ghost" href="/graph">"Open graph"</a>
                        </div>
                    </div>
                </div>
            }

            if has_skipped {
                <div class="alert alert-warn" role="status">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">"Unknown relations were skipped"</p>
                        <p>
                            (num(flash.skipped))
                            " metric entr"(if flash.skipped == Some(1) { "y was" } else { "ies were" })
                            " skipped because the relation identity did not exist. Create the relations first, then resend the series (metric writes are timestamp-keyed and safe to retry)."
                        </p>
                        if !flash.examples.is_empty() {
                            <ul class="small">
                                for example in &flash.examples {
                                    <li><code>(example.as_str())</code></li>
                                }
                            </ul>
                        }
                    </div>
                </div>
            }

            <div class="tabs" role="navigation" aria-label="Write target">
                for item in [WriteTab::Entities, WriteTab::Relations, WriteTab::Metrics] {
                    let href = tab_href(item);
                    <a
                        class="tab"
                        href=(href.as_str())
                        aria-current=(if item == tab { Some("page") } else { None })
                    >
                        (item.label())
                        <span class="tab-count">(item.tab_count())</span>
                    </a>
                }
            </div>

            <div class="write-grid">
                <form method="post" action="/write" class="card" data-validate="true" data-busy="true">
                    <div class="card-head">
                        <div class="card-head-text">
                            <h2 class="card-title">(tab.form_title())</h2>
                            <p class="card-desc">(tab.tab_desc())</p>
                        </div>
                        <span class="badge badge-neutral">"POST /v1/"(tab.as_str())</span>
                    </div>
                    <div class="card-body">
                        <input type="hidden" name="action" value=(tab.as_str())>
                        <input type="hidden" name="tab" value=(tab.as_str())>
                        <input type="hidden" name="redirect" value="write">
                        <div class="field">
                            <label class="field-label" for=(PAYLOAD_ID)>"JSON payload" <span class="req">"*"</span></label>
                            <span class="field-hint" id=(PAYLOAD_HINT_ID)>(tab.payload_hint())</span>
                            <textarea
                                class="textarea json-editor"
                                id=(PAYLOAD_ID)
                                name="payload"
                                spellcheck="false"
                                autocomplete="off"
                                wrap="off"
                                required=(true)
                                aria-describedby=(described_by)
                                aria-invalid=(if has_local_error { Some("true") } else { None })
                            >(model.draft.as_str())</textarea>
                        </div>
                        <details class="sample-details">
                            <summary>
                                (icon(Icon::ChevronRight))
                                "Show sample payload"
                            </summary>
                            <div class="sample-details-body">
                                <p class="form-note">(tab.sample_note())</p>
                                <div class="code-block">
                                    <button class="copy-button" type="button" data-copy="true">"Copy"</button>
                                    <pre><code>(sample)</code></pre>
                                </div>
                            </div>
                        </details>
                        <div class="form-actions">
                            <button class="btn btn-primary" type="submit">
                                (icon(Icon::Spark))
                                (tab.submit_label())
                            </button>
                            <a class="btn btn-ghost" href=(reset_href.as_str())>"Reset form"</a>
                            <span class="form-note">"JSON syntax errors return HTTP 400 and keep this draft; backend errors use the engine status code and also keep this draft."</span>
                        </div>
                    </div>
                </form>

                <div class="stack">
                    <section class="card" aria-labelledby="seed-title">
                        <div class="card-head">
                            <div class="card-head-text">
                                <h2 class="card-title" id="seed-title">"Seed canonical demo scenario"</h2>
                                <p class="card-desc">"Writes the deterministic demo through the public HTTP API."</p>
                            </div>
                            <span class="badge badge-lime">"demo"</span>
                        </div>
                        <div class="card-body">
                            <div class="row wrap">
                                <span class="badge badge-neutral">"5 entities"</span>
                                <span class="badge badge-neutral">"7 relations"</span>
                                <span class="badge badge-neutral">"8 graph commits"</span>
                                <span class="badge badge-neutral">"372 metric points"</span>
                            </div>
                            <p class="small">
                                "Five entities (four docker:// containers plus the checkout service), seven relations, an api-7d9 failure and restart, a reopened edge, a failover route, and 372 metric points across 21 series over twenty 30 s windows. Run against a fresh data directory: re-running appends versions and shifts ids and commit sequences."
                            </p>
                            <form method="post" action="/write" data-busy="true">
                                <input type="hidden" name="action" value="seed">
                                <input type="hidden" name="tab" value=(tab.as_str())>
                                <input type="hidden" name="redirect" value="write">
                                <button class="btn btn-primary w-full" type="submit">
                                    (icon(Icon::Spark))
                                    "Seed canonical demo scenario"
                                </button>
                            </form>
                            <p class="form-note">"Requires a fresh data dir for deterministic ids. Workers enabled? The overview and graph shortcuts light up as soon as the seed completes."</p>
                        </div>
                    </section>

                    <section class="card" aria-labelledby="write-notes-title">
                        <div class="card-head">
                            <div class="card-head-text">
                                <h2 class="card-title" id="write-notes-title">"Write semantics & caveats"</h2>
                                <p class="card-desc">"What the API does with each write, and what ACK means."</p>
                            </div>
                        </div>
                        <div class="card-body">
                            <ul class="small">
                                <li><strong>"Graph writes are not idempotent. "</strong>"Resending an entity or relation event appends another version; a later commit with the same valid_from supersedes the earlier version (the predecessor becomes zero-length and is omitted from history/DURING, while AS OF resolves the corrected version). Use unique valid_from/observed_at values and do not blindly retry graph batches."</li>
                                <li><strong>"Upserts replace props; props are flat scalars. "</strong>"Send the complete property map on every update; nested objects or arrays are rejected with 422. A delete needs op:delete, or no props and no op. Always send props:{} or op:upsert when you mean an upsert."</li>
                                <li><strong>"Relations auto-create endpoints by default. "</strong>"Set auto_create_entities:false to require both endpoints; a missing endpoint then rolls back the whole batch with 404."</li>
                                <li><strong>"Metrics ACK is buffered, not durable. "</strong>"accepted counts point values in the in-memory hot buffer; points become durable after metrics.flush or a graceful shutdown. A hard kill before flush can lose them. With --no-workers nothing flushes automatically; Run now on metrics.flush executes synchronously, and graceful shutdown still flushes."</li>
                                <li><strong>"Unknown relations are skipped and counted. "</strong>"Metric entries are matched by relation identity (src, dst, type). Unknown identities are counted per entry in skipped_unknown_relations with up to five examples; create the relations first."</li>
                                <li><strong>"Metrics are timestamp-keyed. "</strong>"Writing the same (relation, metric, ts) overwrites the value, so retrying metric batches is safe; out-of-order timestamps are allowed."</li>
                            </ul>
                            <div class="row wrap">
                                <a class="btn btn-sm btn-ghost" href="/api">"API reference"</a>
                                <a class="btn btn-sm btn-ghost" href="/changes">"Change feed"</a>
                            </div>
                        </div>
                    </section>
                </div>
            </div>
        </div>
    })
}

#[page(with(PageMeta::write()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let query = query_params::<WriteQuery>(cx)?;
    let tab = WriteTab::parse(query.tab.as_deref());
    let flash = flash_from_query(&query);
    let model = WriteModel {
        tab,
        draft: tab.sample().to_string(),
        flash,
        local_error: None,
        api_error: None,
        seed_error: false,
    };
    Ok(view! {
        write_screen(model: model)
    }
    .boxed())
}

#[page(POST, with(PageMeta::write()))]
async fn submit(cx: &Cx, Form(form): Form<WriteForm>) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let action_raw = form.action.trim().to_ascii_lowercase();
    let fallback_tab = WriteTab::parse(Some(form.tab.as_str()));
    let action_tab = WriteTab::from_action(&action_raw);
    let tab = action_tab.unwrap_or(fallback_tab);

    if action_raw.is_empty() {
        let model = WriteModel {
            tab,
            draft: form.payload,
            flash: WriteFlash::default(),
            local_error: Some(WriteError {
                title: "Missing action".to_string(),
                message: "The form did not include an action. Choose a tab and submit again; your draft is preserved.".to_string(),
            }),
            api_error: None,
            seed_error: false,
        };
        return Ok(view! {
            (StatusCode::BAD_REQUEST)
            write_screen(model: model)
        }
        .boxed());
    }

    if action_raw == "seed" {
        return match seed_demo(&state.api).await {
            Ok(report) => {
                let url = if form.redirect.trim().eq_ignore_ascii_case("overview") {
                    "/?seeded=1".to_string()
                } else {
                    build_url(
                        "/write",
                        &[
                            ("tab", tab.as_str().to_string()),
                            ("seeded", "1".to_string()),
                            ("saved", "seed".to_string()),
                            ("message", report.summary()),
                        ],
                    )
                };
                Err(see_other(&url).into())
            }
            Err(error) => {
                let status = error_status(&error);
                let model = WriteModel {
                    tab,
                    draft: tab.sample().to_string(),
                    flash: WriteFlash::default(),
                    local_error: None,
                    api_error: Some(error),
                    seed_error: true,
                };
                Ok(view! {
                    (status)
                    write_screen(model: model)
                }
                .boxed())
            }
        };
    }

    let Some(action_tab) = action_tab else {
        let model = WriteModel {
            tab,
            draft: form.payload,
            flash: WriteFlash::default(),
            local_error: Some(WriteError {
                title: "Unknown write action".to_string(),
                message: format!(
                    "Unknown action {:?}. Choose entities, relations, metrics, or seed; your draft is preserved.",
                    form.action.trim()
                ),
            }),
            api_error: None,
            seed_error: false,
        };
        return Ok(view! {
            (StatusCode::BAD_REQUEST)
            write_screen(model: model)
        }
        .boxed());
    };

    let payload = form.payload;
    let parsed: serde_json::Value = match serde_json::from_str(&payload) {
        Ok(value) => value,
        Err(error) => {
            let model = WriteModel {
                tab: action_tab,
                draft: payload,
                flash: WriteFlash::default(),
                local_error: Some(WriteError {
                    title: "Invalid JSON payload".to_string(),
                    message: format!(
                        "The payload is not valid JSON: {error}. Nothing was sent to the backend; fix the syntax and submit again."
                    ),
                }),
                api_error: None,
                seed_error: false,
            };
            return Ok(view! {
                (StatusCode::BAD_REQUEST)
                write_screen(model: model)
            }
            .boxed());
        }
    };

    match action_tab {
        WriteTab::Entities => match state.api.post_entities(&parsed).await {
            Ok(response) => {
                let url = build_url(
                    "/write",
                    &[
                        ("tab", "entities".to_string()),
                        ("saved", "entities".to_string()),
                        ("commit", response.commit_seq.to_string()),
                        ("accepted", response.accepted.to_string()),
                        ("new", response.new_entities.to_string()),
                        ("ids", join_ids(&response.entity_ids)),
                    ],
                );
                Err(see_other(&url).into())
            }
            Err(error) => {
                let status = error_status(&error);
                let model = WriteModel {
                    tab: action_tab,
                    draft: payload,
                    flash: WriteFlash::default(),
                    local_error: None,
                    api_error: Some(error),
                    seed_error: false,
                };
                Ok(view! {
                    (status)
                    write_screen(model: model)
                }
                .boxed())
            }
        },
        WriteTab::Relations => match state.api.post_relations(&parsed).await {
            Ok(response) => {
                let url = build_url(
                    "/write",
                    &[
                        ("tab", "relations".to_string()),
                        ("saved", "relations".to_string()),
                        ("commit", response.commit_seq.to_string()),
                        ("accepted", response.accepted.to_string()),
                        ("new", response.new_relations.to_string()),
                        ("ids", join_ids(&response.relation_ids)),
                    ],
                );
                Err(see_other(&url).into())
            }
            Err(error) => {
                let status = error_status(&error);
                let model = WriteModel {
                    tab: action_tab,
                    draft: payload,
                    flash: WriteFlash::default(),
                    local_error: None,
                    api_error: Some(error),
                    seed_error: false,
                };
                Ok(view! {
                    (status)
                    write_screen(model: model)
                }
                .boxed())
            }
        },
        WriteTab::Metrics => match state.api.post_metrics(&parsed).await {
            Ok(response) => {
                let url = build_url(
                    "/write",
                    &[
                        ("tab", "metrics".to_string()),
                        ("saved", "metrics".to_string()),
                        ("accepted", response.accepted.to_string()),
                        ("touched", response.series_touched.to_string()),
                        ("new", response.series_created.to_string()),
                        ("skipped", response.skipped_unknown_relations.to_string()),
                        ("examples", response.unknown_relation_examples.join("|")),
                    ],
                );
                Err(see_other(&url).into())
            }
            Err(error) => {
                let status = error_status(&error);
                let model = WriteModel {
                    tab: action_tab,
                    draft: payload,
                    flash: WriteFlash::default(),
                    local_error: None,
                    api_error: Some(error),
                    seed_error: false,
                };
                Ok(view! {
                    (status)
                    write_screen(model: model)
                }
                .boxed())
            }
        },
    }
}
