//! `/history` — resolved version timeline for one entity.
//!
//! With `kind` and `key` the page reads `GET /v1/entities/{kind}/{key}/history`
//! and renders every overlapping version interval (present and disappearance
//! markers), property diffs against the previous present version, and links
//! into AS OF, traverse and path. Without an identity it becomes an entity
//! picker backed by an `AS OF` snapshot at the current instant.

use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, page, query_params},
    view::{View, view},
};

use crate::client::models::{
    AsOfResponse, HistoryResponse, Node, PageMeta as PageInfo, PropChange, Props,
};
use crate::client::{
    ApiClient, ApiError, AsOfQuery, ConsoleState, EntityHistoryQuery, encode_segment,
};
use crate::components::{
    backend_error, error_status, kind_badge, page_header, prop_changes, prop_tags,
};
use crate::seed::{DEMO_PRIMARY_EDGE_ID, ScenarioLink, scenario_links};
use crate::ui::{Icon, PageMeta, icon};
use crate::util::parse::{parse_opt_u64, parse_opt_usize};
use crate::util::props::{find_previous_present, prop_diff};
use crate::util::time::{format_rfc3339, format_ts, now_micros, parse_time};

const MAX_LIMIT: usize = 100_000;

#[query_params(error = bad_request)]
struct HistoryQuery {
    kind: Option<String>,
    key: Option<String>,
    from: Option<String>,
    to: Option<String>,
    tx: Option<String>,
    cursor: Option<String>,
    limit: Option<String>,
}

#[derive(Debug, Clone)]
struct HistoryParams {
    // Values echoed back into the form.
    kind_raw: String,
    key_raw: String,
    from_input: String,
    to_input: String,
    tx_input: String,
    limit_input: String,
    // Parsed/validated values.
    kind: Option<String>,
    key: Option<String>,
    from_us: i64,
    to_us: i64,
    tx: Option<u64>,
    cursor: String,
    limit: Option<usize>,
}

enum HistoryLoaded {
    Picker { snapshot: AsOfResponse },
    History(HistoryResponse),
}

/// One entity in the picker table.
struct PickerRow {
    id: u64,
    kind: String,
    key: String,
    valid_from: i64,
    valid_to: Option<i64>,
    history_href: String,
}

struct PickerData {
    as_of_label: String,
    rows: Vec<PickerRow>,
}

/// One version of the entity timeline, pre-resolved for the view.
struct VersionRow {
    index: u64,
    present: bool,
    item_class: &'static str,
    marker_icon: Icon,
    valid_from: i64,
    valid_to: Option<i64>,
    commit_seq: u64,
    ingested_at: i64,
    props: Props,
    changes: Vec<PropChange>,
    previous_index: Option<u64>,
    as_of_href: String,
}

struct TimelineData {
    kind: String,
    key: String,
    window_label: String,
    window_end_href: String,
    tx: Option<u64>,
    version_count: usize,
    versions: Vec<VersionRow>,
    wide_href: String,
    traverse_href: String,
    path_from_href: String,
    path_to_href: String,
    page: PageInfo,
    page_range: String,
    pager_first: Option<String>,
    pager_previous: Option<String>,
    pager_next: Option<String>,
}

enum HistoryPrepared {
    Picker(PickerData),
    Timeline(Box<TimelineData>),
}

fn enc(value: &str) -> String {
    encode_segment(value)
}

fn selector_text(kind: &str, key: &str) -> String {
    format!("{kind}:{key}")
}

/// Builds a `/history` URL preserving the identity/window/belief and page
/// limit, optionally with an offset cursor. Forms omit the cursor so a new
/// query starts at page 0.
fn history_query_href(params: &HistoryParams, cursor: Option<&str>) -> String {
    let mut href = format!(
        "/history?kind={}&key={}&from={}&to={}",
        enc(params.kind.as_deref().unwrap_or_default()),
        enc(params.key.as_deref().unwrap_or_default()),
        enc(&format_rfc3339(params.from_us)),
        enc(&format_rfc3339(params.to_us))
    );
    if let Some(tx) = params.tx {
        href.push_str(&format!("&tx={tx}"));
    }
    if let Some(limit) = params.limit {
        href.push_str(&format!("&limit={limit}"));
    }
    if let Some(cursor) = cursor {
        href.push_str(&format!("&cursor={}", enc(cursor)));
    }
    href
}

fn history_examples() -> Vec<ScenarioLink> {
    scenario_links(Some(DEMO_PRIMARY_EDGE_ID))
        .into_iter()
        .filter(|link| link.href.starts_with("/history"))
        .collect()
}

fn parse_params(query: &HistoryQuery, now: i64) -> (HistoryParams, Option<String>) {
    let raw = |value: &Option<String>| value.as_deref().unwrap_or("").trim().to_string();
    let mut error: Option<String> = None;
    let mut set_error = |message: String| {
        if error.is_none() {
            error = Some(message);
        }
    };

    let kind_raw = raw(&query.kind);
    let key_raw = raw(&query.key);
    let kind = if kind_raw.is_empty() {
        None
    } else {
        Some(kind_raw.clone())
    };
    let key = if key_raw.is_empty() {
        None
    } else {
        Some(key_raw.clone())
    };

    let from_raw = raw(&query.from);
    let (from_input, from_us) = if from_raw.is_empty() {
        // Default: Unix epoch (from=0).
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

    let now_str = format_rfc3339(now);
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
        set_error("History window must be non-empty: from must be earlier than to.".to_string());
    }

    let tx_raw = raw(&query.tx);
    let tx = match parse_opt_u64("tx", Some(&tx_raw)) {
        Ok(value) => value,
        Err(message) => {
            set_error(message);
            None
        }
    };
    let limit_raw = raw(&query.limit);
    let limit = if limit_raw.is_empty() {
        None
    } else {
        match parse_opt_usize("limit", Some(&limit_raw)) {
            Ok(Some(value)) if (1..=MAX_LIMIT).contains(&value) => Some(value),
            Ok(_) => {
                set_error(format!(
                    "limit must be a whole number between 1 and {MAX_LIMIT}"
                ));
                None
            }
            Err(message) => {
                set_error(message);
                None
            }
        }
    };
    let cursor = match query.cursor.as_deref().map(str::trim) {
        None | Some("") => "0".to_string(),
        Some(raw) => match parse_opt_usize("cursor", Some(raw)) {
            Ok(Some(value)) => value.to_string(),
            Ok(None) => "0".to_string(),
            Err(message) => {
                set_error(message);
                "0".to_string()
            }
        },
    };

    let params = HistoryParams {
        kind_raw,
        key_raw,
        from_input,
        to_input,
        tx_input: tx_raw,
        limit_input: limit_raw,
        kind,
        key,
        from_us,
        to_us,
        tx,
        cursor,
        limit,
    };
    (params, error)
}

async fn load_history(api: &ApiClient, params: &HistoryParams) -> Result<HistoryLoaded, ApiError> {
    let kind = params.kind.clone().unwrap_or_default();
    let key = params.key.clone().unwrap_or_default();
    let from = format_rfc3339(params.from_us);
    let to = format_rfc3339(params.to_us);
    let response = api
        .entity_history(
            &kind,
            &key,
            EntityHistoryQuery {
                from: Some(&from),
                to: Some(&to),
                tx: params.tx,
                cursor: Some(params.cursor.as_str()),
                limit: params.limit,
            },
        )
        .await?;
    Ok(HistoryLoaded::History(response))
}

async fn load_picker(api: &ApiClient, now: i64) -> Result<HistoryLoaded, ApiError> {
    let query = AsOfQuery {
        t: Some(format_rfc3339(now)),
        limit: Some(MAX_LIMIT),
        ..Default::default()
    };
    let snapshot = api.as_of(&query).await?;
    Ok(HistoryLoaded::Picker { snapshot })
}

fn prepare_history(data: &HistoryLoaded, params: &HistoryParams, now: i64) -> HistoryPrepared {
    match data {
        HistoryLoaded::Picker { snapshot } => {
            let to_rfc = format_rfc3339(params.to_us.max(0));
            let mut nodes: Vec<&Node> = snapshot.nodes.iter().collect();
            nodes.sort_by(|a, b| {
                (a.kind.as_str(), a.key.as_str()).cmp(&(b.kind.as_str(), b.key.as_str()))
            });
            let rows = nodes
                .into_iter()
                .map(|node| PickerRow {
                    id: node.id,
                    kind: node.kind.clone(),
                    key: node.key.clone(),
                    valid_from: node.valid_from,
                    valid_to: node.valid_to,
                    history_href: format!(
                        "/history?kind={}&key={}&from=0&to={}",
                        enc(&node.kind),
                        enc(&node.key),
                        enc(&to_rfc)
                    ),
                })
                .collect();
            HistoryPrepared::Picker(PickerData {
                as_of_label: format_ts(snapshot.as_of),
                rows,
            })
        }
        HistoryLoaded::History(response) => {
            let kind = response.kind.clone();
            let key = response.key.clone();
            let picker_to = format_rfc3339(now.max(response.window.from));
            let window_end_rfc = format_rfc3339(response.window.to);
            let window_label = format!(
                "[{}, {})",
                format_ts(response.window.from),
                format_ts(response.window.to)
            );
            let selector = selector_text(&kind, &key);
            let encoded_selector = enc(&selector);
            let encoded_end = enc(&window_end_rfc);
            let traverse_href = format!(
                "/traverse?start={}&at={}&max_depth=3&direction=out",
                encoded_selector, encoded_end
            );
            let path_from_href = format!("/path?src={}&at={}", encoded_selector, encoded_end);
            let path_to_href = format!("/path?dst={}&at={}", encoded_selector, encoded_end);
            let window_end_href = format!("/graph?mode=as-of&t={}", encoded_end);
            let wide_href = format!(
                "/history?kind={}&key={}&from=0&to={}",
                enc(&kind),
                enc(&key),
                enc(&picker_to)
            );
            let meta = response.page.clone();
            let page_range = if meta.total == 0 {
                "0 versions".to_string()
            } else if meta.count == 0 {
                format!("no versions at this cursor · {} total", meta.total)
            } else {
                let start = meta.offset.saturating_add(1).min(meta.total);
                let end = meta.offset.saturating_add(meta.count).min(meta.total);
                format!("versions {start}–{end} of {}", meta.total)
            };
            let pager_first = (meta.offset > 0).then(|| history_query_href(params, Some("0")));
            let pager_previous = if meta.offset > 0 {
                let previous = meta.offset.saturating_sub(meta.limit.max(1));
                Some(history_query_href(params, Some(&previous.to_string())))
            } else {
                None
            };
            let pager_next = meta
                .next_cursor
                .as_deref()
                .map(|cursor| history_query_href(params, Some(cursor)));

            let mut rows: Vec<VersionRow> = Vec::with_capacity(response.versions.len());
            for (index, version) in response.versions.iter().enumerate() {
                // Only present versions carry a meaningful property diff; the
                // comparison target is the previous present version in this
                // returned window.
                let (changes, previous_index) = if version.present {
                    match find_previous_present(&response.versions, index) {
                        Some(previous) => (
                            prop_diff(&previous.props, &version.props),
                            Some(previous.index),
                        ),
                        None => (Vec::new(), None),
                    }
                } else {
                    (Vec::new(), None)
                };
                let item_class: &'static str = if version.present {
                    "timeline-item is-present"
                } else {
                    "timeline-item is-absent"
                };
                let marker_icon = if version.present {
                    Icon::Check
                } else {
                    Icon::Close
                };
                rows.push(VersionRow {
                    index: version.index,
                    present: version.present,
                    item_class,
                    marker_icon,
                    valid_from: version.valid_from,
                    valid_to: version.valid_to,
                    commit_seq: version.commit_seq,
                    ingested_at: version.ingested_at,
                    props: version.props.clone(),
                    changes,
                    previous_index,
                    as_of_href: format!(
                        "/graph?mode=as-of&t={}",
                        enc(&format_rfc3339(version.valid_from))
                    ),
                });
            }

            HistoryPrepared::Timeline(Box::new(TimelineData {
                kind,
                key,
                window_label,
                window_end_href,
                tx: response.tx,
                version_count: response.version_count,
                versions: rows,
                wide_href,
                traverse_href,
                path_from_href,
                path_to_href,
                page: meta,
                page_range,
                pager_first,
                pager_previous,
                pager_next,
            }))
        }
    }
}

#[page(with(PageMeta::history()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<HistoryQuery>(cx)?;
    let now = now_micros();
    let (params, parse_error) = parse_params(query, now);
    let identity_ready = params.kind.is_some() && params.key.is_some();
    let loaded: Option<Result<HistoryLoaded, ApiError>> = if parse_error.is_some() {
        None
    } else if identity_ready {
        Some(load_history(&state.api, &params).await)
    } else {
        Some(load_picker(&state.api, now).await)
    };
    let prepared: Option<Result<HistoryPrepared, ApiError>> = match &loaded {
        Some(Ok(data)) => Some(Ok(prepare_history(data, &params, now))),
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
    let examples = history_examples();

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::history(),
            <a class="btn btn-ghost" href="/history">
                (icon(Icon::Clock))
                "Browse entities"
            </a>
            <a class="btn" href="/graph">
                (icon(Icon::Graph))
                "Graph explorer"
            </a>
        )

        <form method="get" action="/history" class="card" data-validate="true">
            <div class="card-head">
                <div class="card-head-text">
                    <h2 class="card-title">"Entity history query"</h2>
                    <p class="card-desc">"Resolve the version intervals of one entity. Leave kind and key empty to browse entities that are live now."</p>
                </div>
            </div>
            <div class="card-body">
                <div class="form-grid form-grid-wide">
                    <div class="field">
                        <label class="field-label" for="history-kind">"Kind" <span class="optional">"optional"</span></label>
                        <input
                            class="input input-mono"
                            id="history-kind"
                            name="kind"
                            type="text"
                            value=(params.kind_raw.as_str())
                            placeholder="container"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Entity kind, e.g. container or service. Leave kind and key empty to browse."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="history-key">"Key" <span class="optional">"optional"</span></label>
                        <input
                            class="input input-mono"
                            id="history-key"
                            name="key"
                            type="text"
                            value=(params.key_raw.as_str())
                            placeholder="docker://api-7d9"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Business key; it may contain :// and slashes. The backend receives it as an encoded path segment."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="history-from">"Window from"</label>
                        <input
                            class="input input-mono"
                            id="history-from"
                            name="from"
                            type="text"
                            value=(params.from_input.as_str())
                            placeholder="0"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Inclusive start of the half-open window. Default 0 (Unix epoch)."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="history-to">"Window to"</label>
                        <input
                            class="input input-mono"
                            id="history-to"
                            name="to"
                            type="text"
                            value=(params.to_input.as_str())
                            placeholder="2024-01-15T10:40:00Z"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Exclusive end; must be later than from. Default now "(format_ts(now))" — the clock at request time."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="history-tx">"Belief (tx)" <span class="optional">"optional"</span></label>
                        <input
                            class="input input-mono"
                            id="history-tx"
                            name="tx"
                            type="number"
                            min="0"
                            step="1"
                            value=(params.tx_input.as_str())
                            inputmode="numeric"
                            placeholder="latest"
                        >
                        <span class="field-hint">"Show only versions recorded at or before commit N. Empty = latest belief."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="history-limit">"Limit" <span class="optional">"versions per page · default 1000"</span></label>
                        <input
                            class="input input-mono"
                            id="history-limit"
                            name="limit"
                            type="number"
                            min="1"
                            max="100000"
                            step="1"
                            value=(params.limit_input.as_str())
                            inputmode="numeric"
                        >
                        <span class="field-hint">"Resolved versions per page, in valid-time order. Follow the next-page link to continue."</span>
                    </div>
                </div>
                <div class="form-actions">
                    <button class="btn btn-primary" type="submit">
                        (icon(Icon::Search))
                        "Load history"
                    </button>
                    <a class="btn btn-ghost" href="/history">"Browse entities"</a>
                    <span class="form-note">"Times accept RFC 3339 UTC, epoch microseconds or now. The identity is kind + key; limit pages the version list without changing the window."</span>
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
                        <a class="btn" href="/history">
                            (icon(Icon::Clock))
                            "Browse entities"
                        </a>
                        <a class="btn btn-ghost" href="/graph">"Graph explorer"</a>
                    </div>
                    <p class="table-note">
                        "The entity is addressed by kind + key and must have been written at least once. Use the entity picker to see which identities exist."
                    </p>
                }
                Ok(prep) => {
                    match prep {
                        HistoryPrepared::Picker(data) => {
                            <div class="row wrap between" aria-label="Entity picker summary">
                                <div class="row wrap">
                                    <h2 class="card-title" id="history-picker-title">"Choose an entity"</h2>
                                    <span class="badge badge-lime">(format!("AS OF {}", data.as_of_label))</span>
                                    <span class="badge badge-neutral">(format!("{} entities", data.rows.len()))</span>
                                </div>
                                <div class="row wrap">
                                    <a class="chip" href="/graph">
                                        (icon(Icon::Graph))
                                        "Graph explorer"
                                    </a>
                                </div>
                            </div>
                            <p class="form-note">
                                "Entities live at the current instant, sorted by kind and key. Selecting one opens its full history from epoch to now; you can then narrow the window above."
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

                            <section class="card" aria-labelledby="history-picker-card-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="history-picker-card-title">"Live entities"</h2>
                                        <p class="card-desc">"Pick an entity to load its version timeline. Only identities present in the snapshot at the picker instant are listed."</p>
                                    </div>
                                    <span class="badge badge-neutral">(data.rows.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if data.rows.is_empty() {
                                        <div class="empty">
                                            <span class="empty-icon">(icon(Icon::Database))</span>
                                            <h2 class="empty-title">"No live entities at this instant"</h2>
                                            <p class="empty-body">"The snapshot returned no nodes. Seed the demo scenario or write entities first, then reopen this picker."</p>
                                            <div class="empty-actions">
                                                <a class="btn btn-primary" href="/write">
                                                    (icon(Icon::Spark))
                                                    "Open write studio"
                                                </a>
                                                <a class="btn" href="/graph">"Graph explorer"</a>
                                            </div>
                                        </div>
                                    } else {
                                        <div class="table-region" role="region" aria-label="Live entities table" tabindex="0">
                                            <table class="data-table">
                                                <caption>"Entities live at the picker instant, sorted by kind and key"</caption>
                                                <thead>
                                                    <tr>
                                                        <th scope="col">"ID"</th>
                                                        <th scope="col">"Kind"</th>
                                                        <th scope="col">"Key"</th>
                                                        <th scope="col">"Valid interval"</th>
                                                        <th scope="col">"Actions"</th>
                                                    </tr>
                                                </thead>
                                                <tbody>
                                                    for row in &data.rows {
                                                        <tr>
                                                            <th scope="row" class="mono">(row.id)</th>
                                                            <td>kind_badge(kind: row.kind.as_str())</td>
                                                            <td>
                                                                <a class="cell-key" href=(row.history_href.as_str()) title=(row.key.as_str())>(row.key.as_str())</a>
                                                            </td>
                                                            <td class="mono xsmall">
                                                                (format_ts(row.valid_from))
                                                                <br>
                                                                "→ "(row.valid_to.map(format_ts).unwrap_or_else(|| "open".to_string()))
                                                            </td>
                                                            <td>
                                                                <div class="table-actions">
                                                                    <a class="btn btn-sm btn-ghost" href=(row.history_href.as_str())>"Open history"</a>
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
                        HistoryPrepared::Timeline(data) => {
                            <div class="row wrap between" aria-label="Entity history header">
                                <div class="row wrap">
                                    <h2 class="card-title" id="history-identity-title">"Version history"</h2>
                                    kind_badge(kind: data.kind.as_str())
                                    <span class="mono">(data.key.as_str())</span>
                                </div>
                                <div class="row wrap">
                                    <a class="chip" href=(data.traverse_href.as_str())>
                                        (icon(Icon::Route))
                                        "Traverse from entity"
                                    </a>
                                    <a class="chip" href=(data.path_from_href.as_str())>
                                        (icon(Icon::Flag))
                                        "Path from"
                                    </a>
                                    <a class="chip" href=(data.path_to_href.as_str())>
                                        (icon(Icon::Flag))
                                        "Path to"
                                    </a>
                                    <a class="chip" href=(data.window_end_href.as_str())>
                                        (icon(Icon::Graph))
                                        "AS OF window end"
                                    </a>
                                    <a class="chip" href="/history">
                                        (icon(Icon::Clock))
                                        "All entities"
                                    </a>
                                </div>
                            </div>

                            <div class="row wrap" aria-label="History summary">
                                <span class="badge badge-lime">(format!("WINDOW {}", data.window_label))</span>
                                if let Some(tx) = data.tx {
                                    <span class="badge badge-info">(format!("tx {tx}"))</span>
                                } else {
                                    <span class="badge badge-neutral">"latest belief"</span>
                                }
                                <span class="badge badge-neutral">(format!("{} versions", data.version_count))</span>
                                <span class="badge badge-neutral">(data.page_range.as_str())</span>
                                if data.page.has_more {
                                    <span class="badge badge-info">"more pages"</span>
                                }
                            </div>

                            if data.page.total > 0 {
                                <div class="row wrap between pager" role="navigation" aria-label="Result pages">
                                    <span class="subtle xsmall">(data.page_range.as_str())</span>
                                    <div class="row wrap">
                                        if let Some(href) = &data.pager_first {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"First page"</a>
                                        }
                                        if let Some(href) = &data.pager_previous {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"Previous page"</a>
                                        }
                                        if let Some(href) = &data.pager_next {
                                            <a class="btn btn-sm btn-primary" href=(href.as_str())>"Next page"(icon(Icon::ArrowRight))</a>
                                        }
                                    </div>
                                </div>
                            }

                            <div class="alert alert-info" role="note">
                                (icon(Icon::Info))
                                <div class="alert-body">
                                    <p class="alert-title">"Reading the timeline"</p>
                                    <p>
                                        "Rows are positive-length resolved version intervals overlapping the half-open window [from, to). Open-ended versions overlap any window; closed versions entirely before the window start are omitted. Times are UTC and valid_to is the effective end: the next version's start or an explicit end."
                                    </p>
                                    <p>
                                        "A present row means the entity existed from valid_from until the next row. A present:false row is a disappearance marker (delete or cascade). Property diffs compare each present version with the previous present version in the returned window."
                                    </p>
                                    <p class="xsmall">
                                        "Rows are not clipped to the window. Zero-length versions are omitted: a same-valid_from correction supersedes its predecessor at that instant, so only the latest committed positive-length version appears here, and AS OF and DURING resolve to that same corrected version."
                                    </p>
                                </div>
                            </div>

                            <section class="card" aria-labelledby="history-timeline-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="history-timeline-title">"Version timeline"</h2>
                                        <p class="card-desc">"Each row is one positive-length resolved interval, in valid-time order. Select a row's AS OF link to open the graph at its start."</p>
                                    </div>
                                    <span class="badge badge-neutral">(data.versions.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if data.versions.is_empty() {
                                        <div class="empty">
                                            <span class="empty-icon">(icon(Icon::Clock))</span>
                                            <h2 class="empty-title">"No versions in this window"</h2>
                                            <p class="empty-body">
                                                "This identity exists, but none of its resolved intervals overlap the requested window. Widen the window or clear tx."
                                            </p>
                                            <div class="empty-actions">
                                                <a class="btn" href=(data.wide_href.as_str())>
                                                    (icon(Icon::Refresh))
                                                    "Widen to the full range"
                                                </a>
                                                <a class="btn btn-ghost" href="/history">"Browse entities"</a>
                                                <a class="btn btn-ghost" href=(data.window_end_href.as_str())>"AS OF window end"</a>
                                            </div>
                                        </div>
                                    } else {
                                        <ol class="timeline" aria-label="Entity version timeline">
                                            for row in &data.versions {
                                                <li class=(row.item_class)>
                                                    <span class="timeline-marker" aria-hidden="true">(icon(row.marker_icon))</span>
                                                    <div class="timeline-card">
                                                        <div class="timeline-head">
                                                            <span class="timeline-index">(format!("#{}", row.index))</span>
                                                            <span class="timeline-range">
                                                                <time datetime=(format_rfc3339(row.valid_from))>(format_ts(row.valid_from))</time>
                                                                <span aria-hidden="true">" → "</span>
                                                                if let Some(valid_to) = row.valid_to {
                                                                    <time datetime=(format_rfc3339(valid_to))>(format_ts(valid_to))</time>
                                                                } else {
                                                                    <span>"open"</span>
                                                                }
                                                            </span>
                                                            if row.present {
                                                                <span class="badge badge-ok">"present"</span>
                                                            } else {
                                                                <span class="badge badge-coral">"absent"</span>
                                                            }
                                                            <span class="badge badge-neutral">(format!("commit #{}", row.commit_seq))</span>
                                                        </div>
                                                        <div class="timeline-meta">
                                                            <span>"commit_seq "(row.commit_seq)</span>
                                                            <span>
                                                                "ingested_at "
                                                                <time datetime=(format_rfc3339(row.ingested_at))>(format_ts(row.ingested_at))</time>
                                                            </span>
                                                            <span class="mono">"(row.valid_from)"</span>
                                                        </div>
                                                        <div class="stack-sm">
                                                            <div class="inspector-block">
                                                                <span class="small subtle">"Properties"</span>
                                                                if row.present {
                                                                    prop_tags(props: &row.props)
                                                                } else {
                                                                    <span class="subtle small">"Disappearance marker: no properties; the entity was absent from valid_from until the next version."</span>
                                                                }
                                                            </div>
                                                            if row.present {
                                                                <div class="inspector-block">
                                                                    if let Some(previous_index) = row.previous_index {
                                                                        <span class="small subtle">"Compared with previous present version #"(previous_index)</span>
                                                                        prop_changes(changes: &row.changes)
                                                                    } else {
                                                                        <span class="small subtle">"First present version in the returned window; no earlier present version to compare."</span>
                                                                    }
                                                                </div>
                                                            }
                                                        </div>
                                                        <div class="table-actions">
                                                            <a class="btn btn-sm btn-ghost" href=(row.as_of_href.as_str())>"AS OF this version"</a>
                                                        </div>
                                                    </div>
                                                </li>
                                            }
                                        </ol>
                                    }
                                </div>
                                <div class="card-foot">
                                    <span>"Window: "(data.window_label.as_str())" · open-ended versions overlap any window; closed older versions are omitted when they end at or before the window start."</span>
                                    <a href=(data.window_end_href.as_str())>"AS OF window end"</a>
                                </div>
                            </section>
                        }
                    }
                }
            }
        }
    })
}
