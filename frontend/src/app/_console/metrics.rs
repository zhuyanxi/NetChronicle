//! `/metrics` — relation metric series: summary, chart and data table.
//!
//! With `id` the page reads `GET /v1/relations/{id}/metrics` and renders the
//! summary statistics, the server-rendered SVG chart and an accessible table of
//! raw points or step buckets. Without `id` it becomes a relation picker backed
//! by an `AS OF` snapshot at the picker instant (`at`, default now).

use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, page, query_params},
    view::{View, view},
};

use crate::chart::{CHART_HEIGHT, CHART_WIDTH, ChartGeometry, build_chart};
use crate::client::models::{
    AsOfResponse, Edge, MetricBucket, MetricSeries, MetricSummary, MetricsResponse, Node, RawPoint,
    Selector,
};
use crate::client::{ApiClient, ApiError, AsOfQuery, ConsoleState, encode_segment};
use crate::components::chart::metric_chart;
use crate::components::{backend_error, error_status, page_header};
use crate::seed::{DEMO_PRIMARY_EDGE_ID, ScenarioLink, scenario_links};
use crate::ui::{Icon, PageMeta, icon};
use crate::util::parse::{parse_opt_i64, parse_opt_u64, selector, split_csv};
use crate::util::props::format_metric;
use crate::util::time::{format_rfc3339, format_span_us, format_ts, now_micros, parse_time};

const DEFAULT_METRIC_NAMES: [&str; 3] = ["rps", "latency_p99", "error_count"];
const MAX_LIMIT: usize = 100_000;
/// The table renders at most this many rows; the note below it reports the
/// total so large windows are still honest about what is shown.
const MAX_TABLE_ROWS: usize = 2000;

#[query_params(error = bad_request)]
struct MetricsQuery {
    id: Option<String>,
    name: Option<String>,
    from: Option<String>,
    to: Option<String>,
    step: Option<String>,
    names: Option<String>,
    src: Option<String>,
    dst: Option<String>,
    #[serde(rename = "type")]
    rel_type: Option<String>,
    at: Option<String>,
}

#[derive(Debug, Clone)]
struct MetricsParams {
    // Values echoed back into the form.
    id_raw: String,
    name_input: String,
    names_input: String,
    from_input: String,
    to_input: String,
    step_input: String,
    at_input: String,
    src_raw: String,
    dst_raw: String,
    type_raw: String,
    // Parsed/validated values.
    id: Option<u64>,
    name: String,
    chip_names: Vec<String>,
    at_us: i64,
    from_rfc: String,
    to_rfc: String,
    step: Option<i64>,
    src_sel: Option<Selector>,
    dst_sel: Option<Selector>,
    src_param: Option<String>,
    dst_param: Option<String>,
    type_param: Option<String>,
}

enum MetricsLoaded {
    Picker(AsOfResponse),
    Series(MetricsResponse),
}

/// One relation in the picker table.
struct PickerEdgeRow {
    id: u64,
    rel_type: String,
    from: String,
    to: String,
    from_href: Option<String>,
    to_href: Option<String>,
    href: String,
}

struct PickerData {
    as_of_label: String,
    rows: Vec<PickerEdgeRow>,
}

/// One context endpoint shown in the series header.
struct ContextEnd {
    label: String,
    href: Option<String>,
}

/// Table rows for either resolution, capped at [`MAX_TABLE_ROWS`].
enum MetricTable {
    Raw {
        points: Vec<RawPoint>,
        total: usize,
    },
    Step {
        step_us: i64,
        buckets: Vec<MetricBucket>,
        total: usize,
    },
}

struct SeriesData {
    relation_id: u64,
    metric: String,
    window_label: String,
    resolution_label: String,
    step_badge: Option<String>,
    summary: Option<MetricSummary>,
    geometry: ChartGeometry,
    chart_count: usize,
    caption: String,
    table: MetricTable,
    row_count: usize,
    src_end: Option<ContextEnd>,
    dst_end: Option<ContextEnd>,
    type_label: Option<String>,
    has_context: bool,
}

enum MetricsPrepared {
    Picker(PickerData),
    Series(Box<SeriesData>),
}

/// One metric-name chip link, preserving window, step and context.
struct ChipLink {
    name: String,
    href: String,
    active: bool,
}

fn enc(value: &str) -> String {
    encode_segment(value)
}

fn selector_text(kind: &str, key: &str) -> String {
    format!("{kind}:{key}")
}

fn history_href(kind: &str, key: &str) -> String {
    format!("/history?kind={}&key={}", enc(kind), enc(key))
}

fn metrics_examples() -> Vec<ScenarioLink> {
    scenario_links(Some(DEMO_PRIMARY_EDGE_ID))
        .into_iter()
        .filter(|link| link.href.starts_with("/metrics"))
        .collect()
}

fn parse_params(query: &MetricsQuery, now: i64) -> (MetricsParams, Option<String>) {
    let raw = |value: &Option<String>| value.as_deref().unwrap_or("").trim().to_string();
    let mut error: Option<String> = None;
    let mut set_error = |message: String| {
        if error.is_none() {
            error = Some(message);
        }
    };

    let id_raw = raw(&query.id);
    let id = match parse_opt_u64("id", Some(&id_raw)) {
        Ok(value) => value,
        Err(message) => {
            set_error(message);
            None
        }
    };

    let now_str = format_rfc3339(now);
    let at_raw = raw(&query.at);
    let (at_input, at_us) = if at_raw.is_empty() {
        (now_str.clone(), now)
    } else {
        match parse_time(&at_raw) {
            Ok(value) => (format_rfc3339(value), value),
            Err(message) => {
                set_error(message);
                (at_raw.clone(), now)
            }
        }
    };

    // Suggested metric names: explicit `names` CSV, or the canonical three.
    let names_raw = raw(&query.names);
    let names_provided = split_csv(Some(&names_raw));
    let (names, names_input) = if names_provided.is_empty() {
        (
            DEFAULT_METRIC_NAMES
                .iter()
                .map(|name| (*name).to_string())
                .collect::<Vec<_>>(),
            DEFAULT_METRIC_NAMES.join(","),
        )
    } else {
        (names_provided, names_raw.clone())
    };
    let name_raw = raw(&query.name);
    let name = if name_raw.is_empty() {
        names.first().cloned().unwrap_or_else(|| "rps".to_string())
    } else {
        name_raw.clone()
    };
    let mut chip_names = names.clone();
    if !chip_names.iter().any(|candidate| candidate == &name) {
        chip_names.insert(0, name.clone());
    }
    chip_names.dedup();

    let from_raw = raw(&query.from);
    let (from_input, from_us) = if from_raw.is_empty() {
        ("0".to_string(), 0)
    } else {
        match parse_time(&from_raw) {
            Ok(value) => (format_rfc3339(value), value),
            Err(message) => {
                set_error(message);
                (from_raw.clone(), 0)
            }
        }
    };
    let to_raw = raw(&query.to);
    let (to_input, to_us) = if to_raw.is_empty() {
        (now_str, now)
    } else {
        match parse_time(&to_raw) {
            Ok(value) => (format_rfc3339(value), value),
            Err(message) => {
                set_error(message);
                (to_raw.clone(), now)
            }
        }
    };
    if from_us >= to_us {
        set_error("Metric window must be non-empty: from must be earlier than to.".to_string());
    }

    let step_raw = raw(&query.step);
    let step = if step_raw.is_empty() {
        None
    } else {
        match parse_opt_i64("step", Some(&step_raw)) {
            Ok(Some(value)) if value < 0 => {
                set_error(format!(
                    "step must be 0 or a positive number of microseconds, got {value}; leave empty or 0 for raw points"
                ));
                None
            }
            Ok(Some(0)) => None,
            Ok(value) => value,
            Err(message) => {
                set_error(message);
                None
            }
        }
    };

    let src_raw = raw(&query.src);
    let dst_raw = raw(&query.dst);
    let type_raw = raw(&query.rel_type);
    let src_sel = if src_raw.is_empty() {
        None
    } else {
        selector(&src_raw, "src")
            .ok()
            .map(|(kind, key)| Selector { kind, key })
    };
    let dst_sel = if dst_raw.is_empty() {
        None
    } else {
        selector(&dst_raw, "dst")
            .ok()
            .map(|(kind, key)| Selector { kind, key })
    };
    let src_param = src_sel
        .as_ref()
        .map(|value| selector_text(&value.kind, &value.key))
        .or_else(|| (!src_raw.is_empty()).then(|| src_raw.clone()));
    let dst_param = dst_sel
        .as_ref()
        .map(|value| selector_text(&value.kind, &value.key))
        .or_else(|| (!dst_raw.is_empty()).then(|| dst_raw.clone()));
    let type_param = (!type_raw.is_empty()).then(|| type_raw.clone());

    let from_rfc = format_rfc3339(from_us);
    let to_rfc = format_rfc3339(to_us);

    let params = MetricsParams {
        id_raw,
        name_input: name.clone(),
        names_input,
        from_input,
        to_input,
        step_input: step_raw,
        at_input,
        src_raw,
        dst_raw,
        type_raw,
        id,
        name,
        chip_names,
        at_us,
        from_rfc,
        to_rfc,
        step,
        src_sel,
        dst_sel,
        src_param,
        dst_param,
        type_param,
    };
    (params, error)
}

async fn load_metrics(api: &ApiClient, params: &MetricsParams) -> Result<MetricsLoaded, ApiError> {
    if let Some(id) = params.id {
        let response = api
            .relation_metrics(
                id,
                &params.name,
                &params.from_rfc,
                &params.to_rfc,
                params.step,
            )
            .await?;
        Ok(MetricsLoaded::Series(response))
    } else {
        let query = AsOfQuery {
            t: Some(format_rfc3339(params.at_us)),
            limit: Some(MAX_LIMIT),
            ..Default::default()
        };
        let snapshot = api.as_of(&query).await?;
        Ok(MetricsLoaded::Picker(snapshot))
    }
}

fn browse_href(params: &MetricsParams) -> String {
    let mut href = format!(
        "/metrics?from={}&to={}",
        enc(&params.from_rfc),
        enc(&params.to_rfc)
    );
    if let Some(step) = params.step {
        href.push_str(&format!("&step={step}"));
    }
    href
}

/// Picker link for one relation, in the documented parameter order with
/// optional step/names appended.
fn picker_href(
    params: &MetricsParams,
    id: u64,
    src_node: Option<&Node>,
    dst_node: Option<&Node>,
    rel_type: &str,
) -> String {
    let mut href = format!(
        "/metrics?id={id}&name=rps&from={}&to={}",
        enc(&params.from_rfc),
        enc(&params.to_rfc)
    );
    if let Some(node) = src_node {
        href.push_str(&format!(
            "&src={}",
            enc(&selector_text(&node.kind, &node.key))
        ));
    }
    if let Some(node) = dst_node {
        href.push_str(&format!(
            "&dst={}",
            enc(&selector_text(&node.kind, &node.key))
        ));
    }
    href.push_str(&format!("&type={}", enc(rel_type)));
    if let Some(step) = params.step {
        href.push_str(&format!("&step={step}"));
    }
    if !params.names_input.is_empty() {
        href.push_str(&format!("&names={}", enc(&params.names_input)));
    }
    href
}

fn metric_chip_links(params: &MetricsParams) -> Vec<ChipLink> {
    let Some(id) = params.id else {
        return Vec::new();
    };
    params
        .chip_names
        .iter()
        .map(|name| {
            let mut href = format!(
                "/metrics?id={id}&name={}&from={}&to={}",
                enc(name),
                enc(&params.from_rfc),
                enc(&params.to_rfc)
            );
            if let Some(step) = params.step {
                href.push_str(&format!("&step={step}"));
            }
            href.push_str(&format!("&names={}", enc(&params.names_input)));
            if let Some(src) = &params.src_param {
                href.push_str(&format!("&src={}", enc(src)));
            }
            if let Some(dst) = &params.dst_param {
                href.push_str(&format!("&dst={}", enc(dst)));
            }
            if let Some(rel_type) = &params.type_param {
                href.push_str(&format!("&type={}", enc(rel_type)));
            }
            ChipLink {
                name: name.clone(),
                href,
                active: name == &params.name,
            }
        })
        .collect()
}

fn context_ends(params: &MetricsParams) -> (Option<ContextEnd>, Option<ContextEnd>) {
    let src = if let Some(sel) = &params.src_sel {
        Some(ContextEnd {
            label: selector_text(&sel.kind, &sel.key),
            href: Some(history_href(&sel.kind, &sel.key)),
        })
    } else if !params.src_raw.is_empty() {
        Some(ContextEnd {
            label: params.src_raw.clone(),
            href: None,
        })
    } else {
        None
    };
    let dst = if let Some(sel) = &params.dst_sel {
        Some(ContextEnd {
            label: selector_text(&sel.kind, &sel.key),
            href: Some(history_href(&sel.kind, &sel.key)),
        })
    } else if !params.dst_raw.is_empty() {
        Some(ContextEnd {
            label: params.dst_raw.clone(),
            href: None,
        })
    } else {
        None
    };
    (src, dst)
}

fn prepare_metrics(data: &MetricsLoaded, params: &MetricsParams) -> MetricsPrepared {
    match data {
        MetricsLoaded::Picker(snapshot) => {
            let nodes_by_id: std::collections::HashMap<u64, &Node> =
                snapshot.nodes.iter().map(|node| (node.id, node)).collect();
            let mut edges: Vec<&Edge> = snapshot.edges.iter().collect();
            edges.sort_by_key(|edge| edge.id);
            let rows = edges
                .into_iter()
                .map(|edge| {
                    let src_node = nodes_by_id.get(&edge.src).copied();
                    let dst_node = nodes_by_id.get(&edge.dst).copied();
                    let from = src_node
                        .map(|node| selector_text(&node.kind, &node.key))
                        .unwrap_or_else(|| format!("#{}", edge.src));
                    let to = dst_node
                        .map(|node| selector_text(&node.kind, &node.key))
                        .unwrap_or_else(|| format!("#{}", edge.dst));
                    PickerEdgeRow {
                        id: edge.id,
                        rel_type: edge.rel_type.clone(),
                        from,
                        to,
                        from_href: src_node.map(|node| history_href(&node.kind, &node.key)),
                        to_href: dst_node.map(|node| history_href(&node.kind, &node.key)),
                        href: picker_href(params, edge.id, src_node, dst_node, &edge.rel_type),
                    }
                })
                .collect();
            MetricsPrepared::Picker(PickerData {
                as_of_label: format_ts(snapshot.as_of),
                rows,
            })
        }
        MetricsLoaded::Series(response) => {
            let from_label = format_ts(response.window.from);
            let to_label = format_ts(response.window.to);
            let window_label = format!("[{from_label}, {to_label})");
            let resolution_label = response.resolution_label();
            let chart_points = response.chart_values();
            let chart_count = chart_points.len();
            let geometry = build_chart(&chart_points, CHART_WIDTH, CHART_HEIGHT);
            let table = match &response.series {
                MetricSeries::Raw { points } => {
                    let total = points.len();
                    MetricTable::Raw {
                        points: points.iter().take(MAX_TABLE_ROWS).cloned().collect(),
                        total,
                    }
                }
                MetricSeries::Step { step_us, points } => {
                    let total = points.len();
                    MetricTable::Step {
                        step_us: *step_us,
                        buckets: points.iter().take(MAX_TABLE_ROWS).cloned().collect(),
                        total,
                    }
                }
            };
            let row_count = match &table {
                MetricTable::Raw { points, .. } => points.len(),
                MetricTable::Step { buckets, .. } => buckets.len(),
            };
            let caption = format!(
                "{} on relation #{} · window {} → {}",
                response.metric, response.relation_id, from_label, to_label
            );
            let (src_end, dst_end) = context_ends(params);
            let type_label = params.type_param.clone();
            let has_context = src_end.is_some() || dst_end.is_some() || type_label.is_some();
            let step_badge = params
                .step
                .map(|step| format!("step {step} µs ({})", format_span_us(step)));
            MetricsPrepared::Series(Box::new(SeriesData {
                relation_id: response.relation_id,
                metric: response.metric.clone(),
                window_label,
                resolution_label,
                step_badge,
                summary: response.summary.clone(),
                geometry,
                chart_count,
                caption,
                table,
                row_count,
                src_end,
                dst_end,
                type_label,
                has_context,
            }))
        }
    }
}

#[page(with(PageMeta::metrics()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<MetricsQuery>(cx)?;
    let now = now_micros();
    let (params, parse_error) = parse_params(query, now);
    let loaded: Option<Result<MetricsLoaded, ApiError>> = if parse_error.is_some() {
        None
    } else {
        Some(load_metrics(&state.api, &params).await)
    };
    let prepared: Option<Result<MetricsPrepared, ApiError>> = match &loaded {
        Some(Ok(data)) => Some(Ok(prepare_metrics(data, &params))),
        Some(Err(error)) => Some(Err(error.clone())),
        None => None,
    };
    let status = if parse_error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        match &prepared {
            Some(Err(error)) => error_status(error),
            _ => StatusCode::OK,
        }
    };
    let examples = metrics_examples();
    let chip_links = metric_chip_links(&params);
    let browse = browse_href(&params);
    let as_of_end_href = format!("/graph?mode=as-of&t={}", enc(&params.to_rfc));
    let id_present = params.id.is_some();

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::metrics(),
            <a class="btn btn-ghost" href="/metrics">
                (icon(Icon::Layers))
                "Relation picker"
            </a>
            <a class="btn" href="/graph">
                (icon(Icon::Graph))
                "Graph explorer"
            </a>
        )

        <form method="get" action="/metrics" class="card" data-validate="true">
            <div class="card-head">
                <div class="card-head-text">
                    <h2 class="card-title">"Metric series query"</h2>
                    <p class="card-desc">"Read, aggregate and downsample the columnar metric series attached to one relation. Leave the relation id empty to pick a live relation from the snapshot. Metrics are valid-time only (latest-wins, no transaction time); at only selects the picker's topology snapshot."</p>
                </div>
            </div>
            <div class="card-body">
                <div class="form-grid form-grid-wide">
                    <div class="field">
                        <label class="field-label" for="metrics-id">"Relation ID" <span class="optional">"optional"</span></label>
                        <input
                            class="input input-mono"
                            id="metrics-id"
                            name="id"
                            type="text"
                            value=(params.id_raw.as_str())
                            placeholder="1"
                            inputmode="numeric"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Dense relation id. Leave empty to pick from the live relations at the snapshot instant."</span>
                    </div>
                    if id_present {
                        <input type="hidden" name="src" value=(params.src_raw.as_str())>
                        <input type="hidden" name="dst" value=(params.dst_raw.as_str())>
                        <input type="hidden" name="type" value=(params.type_raw.as_str())>
                        <div class="field">
                            <label class="field-label" for="metrics-name">"Metric name"</label>
                            <input
                                class="input input-mono"
                                id="metrics-name"
                                name="name"
                                type="text"
                                value=(params.name_input.as_str())
                                placeholder="rps"
                                autocomplete="off"
                                spellcheck="false"
                            >
                            <span class="field-hint">"Metric to chart. Empty uses the first suggested name (rps by default)."</span>
                        </div>
                    } else {
                        <div class="field">
                            <label class="field-label" for="metrics-at">"Picker instant (at)"</label>
                            <input
                                class="input input-mono"
                                id="metrics-at"
                                name="at"
                                type="text"
                                value=(params.at_input.as_str())
                                placeholder="2024-01-15T10:39:00Z"
                                autocomplete="off"
                                spellcheck="false"
                            >
                            <span class="field-hint">"Snapshot instant used to list live relations: RFC 3339 UTC, epoch microseconds, or now. Default now "(format_ts(now))" — the clock at request time."</span>
                        </div>
                    }
                    <div class="field">
                        <label class="field-label" for="metrics-from">"Window from"</label>
                        <input
                            class="input input-mono"
                            id="metrics-from"
                            name="from"
                            type="text"
                            value=(params.from_input.as_str())
                            placeholder="0"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Inclusive start of the half-open window [from, to). Default 0 (Unix epoch)."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="metrics-to">"Window to"</label>
                        <input
                            class="input input-mono"
                            id="metrics-to"
                            name="to"
                            type="text"
                            value=(params.to_input.as_str())
                            placeholder="2024-01-15T10:40:00Z"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Exclusive end; must be later than from. A sample at exactly to is excluded. Default now."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="metrics-step">"Step (µs)" <span class="optional">"optional"</span></label>
                        <input
                            class="input input-mono"
                            id="metrics-step"
                            name="step"
                            type="text"
                            value=(params.step_input.as_str())
                            placeholder="60000000"
                            inputmode="numeric"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Bucket width in microseconds. Empty or 0 = raw points; 60000000 = 60 s buckets. Negative values are rejected."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="metrics-names">"Suggested metric names" <span class="optional">"comma separated"</span></label>
                        <input
                            class="input input-mono"
                            id="metrics-names"
                            name="names"
                            type="text"
                            value=(params.names_input.as_str())
                            placeholder="rps,latency_p99,error_count"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Shown as metric-name chips. Default rps, latency_p99, error_count."</span>
                    </div>
                </div>
                <div class="form-actions">
                    <button class="btn btn-primary" type="submit">
                        (icon(Icon::Search))
                        (if id_present { "Load series" } else { "Browse relations" })
                    </button>
                    if id_present {
                        <a class="btn btn-ghost" href=(browse.as_str())>
                            (icon(Icon::Layers))
                            "Browse relations"
                        </a>
                    }
                    <a class="btn btn-ghost" href="/metrics">"Reset"</a>
                    <span class="form-note">"Times accept RFC 3339 UTC, epoch microseconds or now. The series is matched by (relation id, metric name)."</span>
                </div>
            </div>
        </form>

        if let Some(message) = &parse_error {
            <div class="alert alert-warn" role="alert">
                (icon(Icon::Alert))
                <div class="alert-body">
                    <p class="alert-title">"Check the query fields"</p>
                    <p>(message.as_str())</p>
                </div>
            </div>
        } else if let Some(result) = &prepared {
            match result {
                Err(error) => {
                    backend_error(error: error)
                    <div class="row wrap">
                        <a class="btn" href=(browse.as_str())>
                            (icon(Icon::Layers))
                            "Browse relations"
                        </a>
                        <a class="btn btn-ghost" href=(as_of_end_href.as_str())>"AS OF window end"</a>
                        <a class="btn btn-ghost" href="/graph">"Graph explorer"</a>
                    </div>
                    if let Some(id) = params.id {
                        <div class="stack-sm">
                            <p class="form-note">"Try another metric name for relation #"(id)":"</p>
                            <div class="chip-row">
                                for chip in &chip_links {
                                    <a class="chip" href=(chip.href.as_str()) aria-current=(if chip.active { Some("true") } else { None })>(chip.name.as_str())</a>
                                }
                            </div>
                            <p class="table-note">
                                "A 404 means no series exists for this relation id and metric name. The relation may have no samples yet, the metric name may be spelled differently, or the relation id may not exist in this engine."
                            </p>
                        </div>
                    }
                }
                Ok(prep) => {
                    match prep {
                        MetricsPrepared::Picker(data) => {
                            <div class="row wrap between" aria-label="Relation picker summary">
                                <div class="row wrap">
                                    <h2 class="card-title">"Choose a relation"</h2>
                                    <span class="badge badge-lime">(format!("AS OF {}", data.as_of_label))</span>
                                    <span class="badge badge-neutral">(format!("{} relations", data.rows.len()))</span>
                                </div>
                                <div class="row wrap">
                                    <a class="chip" href="/graph">
                                        (icon(Icon::Graph))
                                        "Graph explorer"
                                    </a>
                                </div>
                            </div>
                            <p class="form-note">
                                "Relations live at the picker instant, sorted by id. Selecting one opens its rps series over the window above; change the metric with the chips on the series page."
                            </p>
                            if !examples.is_empty() {
                                <div class="stack-sm">
                                    <p class="form-note">"With the canonical demo scenario loaded, try:"</p>
                                    <div class="scenario-grid">
                                        for link in &examples {
                                            <a class="scenario-link" href=(link.href.as_str())>
                                                <span class="when">(link.detail.as_str())</span>
                                                <span class="what">(link.title.as_str())</span>
                                            </a>
                                        }
                                    </div>
                                </div>
                            }
                            <section class="card" aria-labelledby="metrics-picker-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="metrics-picker-title">"Live relations"</h2>
                                        <p class="card-desc">"Pick a relation to chart its metric series. The link preserves the current window, step and suggested names."</p>
                                    </div>
                                    <span class="badge badge-neutral">(data.rows.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if data.rows.is_empty() {
                                        <div class="empty">
                                            <span class="empty-icon">(icon(Icon::Database))</span>
                                            <h2 class="empty-title">"No live relations at this instant"</h2>
                                            <p class="empty-body">"The snapshot returned no edges. Seed the demo scenario or write relations and metrics first, or adjust the picker instant."</p>
                                            <div class="empty-actions">
                                                <a class="btn btn-primary" href="/write">
                                                    (icon(Icon::Spark))
                                                    "Open write studio"
                                                </a>
                                                <a class="btn" href="/graph">"Graph explorer"</a>
                                            </div>
                                        </div>
                                    } else {
                                        <div class="table-region" role="region" aria-label="Live relations table" tabindex="0">
                                            <table class="data-table">
                                                <caption>"Relations live at the picker instant, sorted by relation id"</caption>
                                                <thead>
                                                    <tr>
                                                        <th scope="col">"ID"</th>
                                                        <th scope="col">"Type"</th>
                                                        <th scope="col">"From → To"</th>
                                                        <th scope="col">"Actions"</th>
                                                    </tr>
                                                </thead>
                                                <tbody>
                                                    for row in &data.rows {
                                                        <tr>
                                                            <th scope="row" class="mono">(row.id)</th>
                                                            <td><span class="badge badge-neutral">(row.rel_type.as_str())</span></td>
                                                            <td class="mono xsmall">
                                                                if let Some(href) = &row.from_href {
                                                                    <a href=(href.as_str())>(row.from.as_str())</a>
                                                                } else {
                                                                    <span>(row.from.as_str())</span>
                                                                }
                                                                <span aria-hidden="true">" → "</span>
                                                                if let Some(href) = &row.to_href {
                                                                    <a href=(href.as_str())>(row.to.as_str())</a>
                                                                } else {
                                                                    <span>(row.to.as_str())</span>
                                                                }
                                                            </td>
                                                            <td>
                                                                <div class="table-actions">
                                                                    <a class="btn btn-sm btn-ghost" href=(row.href.as_str())>"Open metrics"</a>
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    }
                                                </tbody>
                                            </table>
                                        </div>
                                    }
                                </div>
                            </section>
                        }
                        MetricsPrepared::Series(data) => {
                            <div class="row wrap between" aria-label="Relation context">
                                <div class="row wrap">
                                    <span class="badge badge-lime">(format!("Relation #{}", data.relation_id))</span>
                                    if data.has_context {
                                        if let Some(end) = &data.src_end {
                                            if let Some(href) = &end.href {
                                                <a class="chip" href=(href.as_str()) title="Open source entity history">(end.label.as_str())</a>
                                            } else {
                                                <span class="chip">(end.label.as_str())</span>
                                            }
                                        }
                                        if data.src_end.is_some() && data.dst_end.is_some() {
                                            <span aria-hidden="true">" → "</span>
                                        }
                                        if let Some(end) = &data.dst_end {
                                            if let Some(href) = &end.href {
                                                <a class="chip" href=(href.as_str()) title="Open destination entity history">(end.label.as_str())</a>
                                            } else {
                                                <span class="chip">(end.label.as_str())</span>
                                            }
                                        }
                                        if let Some(rel_type) = &data.type_label {
                                            <span class="badge badge-neutral">(rel_type.as_str())</span>
                                        }
                                    } else {
                                        <span class="subtle small">"Endpoint context not supplied; open this relation from the graph or picker to show its endpoints here."</span>
                                    }
                                </div>
                                <div class="row wrap">
                                    <a class="chip" href=(browse.as_str())>
                                        (icon(Icon::Layers))
                                        "Browse relations"
                                    </a>
                                    <a class="chip" href=(as_of_end_href.as_str())>
                                        (icon(Icon::Graph))
                                        "AS OF window end"
                                    </a>
                                </div>
                            </div>

                            <div class="row wrap" aria-label="Series summary">
                                <span class="badge badge-lime">(format!("WINDOW {}", data.window_label))</span>
                                <span class="badge badge-info">(data.metric.as_str())</span>
                                <span class="badge badge-neutral">(data.resolution_label.as_str())</span>
                                if let Some(step) = &data.step_badge {
                                    <span class="badge badge-gold">(step.as_str())</span>
                                }
                                <span class="badge badge-neutral">(format!("{} chart points", data.chart_count))</span>
                            </div>

                            <div class="row wrap between" aria-label="Metric names">
                                <div class="row wrap">
                                    <span class="small subtle">"Metric name:"</span>
                                    <div class="chip-row">
                                        for chip in &chip_links {
                                            <a class="chip" href=(chip.href.as_str()) aria-current=(if chip.active { Some("true") } else { None })>(chip.name.as_str())</a>
                                        }
                                    </div>
                                </div>
                                <span class="table-note">"Chips keep the window, step and endpoint context."</span>
                            </div>

                            if let Some(summary) = &data.summary {
                                <div class="metric-grid" aria-label="Series summary statistics">
                                    <div class="metric-cell">
                                        <span class="label">"count"</span>
                                        <span class="value">(summary.count)</span>
                                    </div>
                                    <div class="metric-cell">
                                        <span class="label">"sum"</span>
                                        <span class="value">(format_metric(summary.sum))</span>
                                    </div>
                                    <div class="metric-cell">
                                        <span class="label">"avg"</span>
                                        <span class="value">(format_metric(summary.avg))</span>
                                    </div>
                                    <div class="metric-cell">
                                        <span class="label">"min"</span>
                                        <span class="value">(format_metric(summary.min))</span>
                                    </div>
                                    <div class="metric-cell">
                                        <span class="label">"max"</span>
                                        <span class="value">(format_metric(summary.max))</span>
                                    </div>
                                    <div class="metric-cell">
                                        <span class="label">"p50"</span>
                                        <span class="value">(format_metric(summary.p50))</span>
                                    </div>
                                    <div class="metric-cell">
                                        <span class="label">"p99"</span>
                                        <span class="value">(format_metric(summary.p99))</span>
                                    </div>
                                </div>
                            } else {
                                <div class="alert alert-info" role="status">
                                    (icon(Icon::Info))
                                    <div class="alert-body">
                                        <p class="alert-title">"No samples in this window"</p>
                                        <p>
                                            "The series exists, but it has no points inside the requested half-open window. Widen the window, make sure the end is after the last sample, or choose another metric name."
                                        </p>
                                    </div>
                                </div>
                            }

                            <section class="card" aria-labelledby="metrics-chart-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="metrics-chart-title">(format!("{} over time", data.metric))</h2>
                                        <p class="card-desc">"Server-rendered SVG chart. Hover or tap a point for a readout; the table below carries the same data for assistive technology and no-JS use."</p>
                                    </div>
                                    <span class="badge badge-neutral">(data.resolution_label.as_str())</span>
                                </div>
                                <div class="card-body">
                                    metric_chart(metric: data.metric.as_str(), geometry: &data.geometry, caption: data.caption.as_str(), resolution: data.resolution_label.as_str())
                                </div>
                            </section>

                            <section class="card" aria-labelledby="metrics-table-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="metrics-table-title">"Data table"</h2>
                                        <p class="card-desc">"Accessible alternative to the chart: every rendered point or bucket in the window."</p>
                                    </div>
                                    <span class="badge badge-neutral">(data.row_count)" rows"</span>
                                </div>
                                <div class="card-body">
                                    match &data.table {
                                        MetricTable::Raw { points, total } => {
                                            if points.is_empty() {
                                                <p class="table-note">"No raw points in this window."</p>
                                            } else {
                                                <div class="table-region" role="region" aria-label="Metric data table" tabindex="0">
                                                    <table class="data-table">
                                                        <caption>(format!("Raw points for {} on relation #{} (UTC timestamps)", data.metric, data.relation_id))</caption>
                                                        <thead>
                                                            <tr>
                                                                <th scope="col">"Timestamp (UTC)"</th>
                                                                <th scope="col">"Value"</th>
                                                            </tr>
                                                        </thead>
                                                        <tbody>
                                                            for point in points {
                                                                <tr>
                                                                    <th scope="row" class="mono">
                                                                        <time datetime=(format_rfc3339(point.ts))>(format_ts(point.ts))</time>
                                                                    </th>
                                                                    <td class="num">(format_metric(point.value))</td>
                                                                </tr>
                                                            }
                                                        </tbody>
                                                    </table>
                                                </div>
                                                if *total > points.len() {
                                                    <p class="table-note">
                                                        "Showing the first "(points.len())" of "(*total)" points. Narrow the window or set a step to downsample."
                                                    </p>
                                                }
                                                <p class="table-note">"Window is half-open: points with from at or before ts and ts earlier than to are included; a sample at exactly to is excluded."</p>
                                            }
                                        }
                                        MetricTable::Step { step_us, buckets, total } => {
                                            if buckets.is_empty() {
                                                <p class="table-note">"No non-empty step buckets in this window."</p>
                                            } else {
                                                <div class="table-region" role="region" aria-label="Metric data table" tabindex="0">
                                                    <table class="data-table">
                                                        <caption>(format!("Step buckets of {} ({} µs) for {} on relation #{} (UTC timestamps)", format_span_us(*step_us), step_us, data.metric, data.relation_id))</caption>
                                                        <thead>
                                                            <tr>
                                                                <th scope="col">"Timestamp (UTC)"</th>
                                                                <th scope="col">"Count"</th>
                                                                <th scope="col">"Avg"</th>
                                                                <th scope="col">"Min"</th>
                                                                <th scope="col">"Max"</th>
                                                            </tr>
                                                        </thead>
                                                        <tbody>
                                                            for bucket in buckets {
                                                                <tr>
                                                                    <th scope="row" class="mono">
                                                                        <time datetime=(format_rfc3339(bucket.ts))>(format_ts(bucket.ts))</time>
                                                                    </th>
                                                                    <td class="num">(bucket.count)</td>
                                                                    <td class="num">(format_metric(bucket.avg))</td>
                                                                    <td class="num">(format_metric(bucket.min))</td>
                                                                    <td class="num">(format_metric(bucket.max))</td>
                                                                </tr>
                                                            }
                                                        </tbody>
                                                    </table>
                                                </div>
                                                if *total > buckets.len() {
                                                    <p class="table-note">
                                                        "Showing the first "(buckets.len())" of "(*total)" buckets. Narrow the window or increase the step."
                                                    </p>
                                                }
                                                <p class="table-note">"Buckets are anchored at the window start (from) and only non-empty buckets appear. The summary above is computed from the raw points in the window."</p>
                                            }
                                        }
                                    }
                                </div>
                            </section>

                            <div class="alert alert-info" role="note">
                                (icon(Icon::Info))
                                <div class="alert-body">
                                    <p class="alert-title">"Reading this series"</p>
                                    <ul class="small">
                                        <li>"ACK and durability: accepted samples enter the engine's in-memory hot buffer and become durable only after a metrics.flush job seals a segment (or a graceful shutdown flushes). Retrying the same relation, metric and timestamp overwrites rather than duplicates."</li>
                                        <li>"Series belong to the relation identity, not to one version: samples can cover periods when the edge was closed, and the same series continues after a reopen. Overlay edge validity from AS OF, DURING or history."</li>
                                        <li>"Time boundary: metric samples carry valid time (ts) only and are latest-wins; they have no commit_seq or transaction time. Topology tx (the graph belief setting) and the picker's at instant never filter metric samples or values, and this endpoint has no tx parameter. A tx-filtered AS OF/TRAVERSE/PATH uses only the samples currently stored in its valid-time window."</li>
                                        <li>"Summary statistics use the raw points in the requested window; percentiles are nearest-rank. Step buckets carry count, avg, min and max only, and are anchored at the window start."</li>
                                    </ul>
                                </div>
                            </div>
                        }
                    }
                }
            }
        }
    })
}
