//! `/changes` — incremental change feed with cursor and resync warnings.
//!
//! The feed is a cursor over the in-memory change ring: the form and links
//! update `since` and `limit`, and every state is a plain shareable URL. The
//! page also compares the cursor with `health.commit_seq` so an empty ring
//! after a backend restart is not mistaken for "nothing changed".

use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, page, query_params},
    view::{View, view},
};

use crate::client::models::{Change, ChangesResponse, Health};
use crate::client::{ApiClient, ApiError, ConsoleState, encode_segment};
use crate::components::{backend_error, error_status, page_header};
use crate::ui::{Icon, PageMeta, icon};
use crate::util::parse::{parse_opt_u64, parse_opt_usize, truthy};
use crate::util::time::{format_rfc3339, format_ts};

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 100_000;

#[query_params(error = bad_request)]
struct ChangesQuery {
    since: Option<String>,
    limit: Option<String>,
    follow: Option<String>,
}

fn enc(value: &str) -> String {
    encode_segment(value)
}

fn graph_as_of_href(us: i64) -> String {
    format!("/graph?mode=as-of&t={}", enc(&format_rfc3339(us)))
}

fn metrics_href(id: u64) -> String {
    format!("/metrics?id={id}")
}

fn follow_suffix(follow: bool) -> &'static str {
    if follow { "&follow=1" } else { "" }
}

fn reload_href(since: u64, limit: usize, follow: bool) -> String {
    format!(
        "/changes?since={since}&limit={limit}{}",
        follow_suffix(follow)
    )
}

fn next_href(next_since: u64, limit: usize, follow: bool) -> String {
    format!(
        "/changes?since={next_since}&limit={limit}{}",
        follow_suffix(follow)
    )
}

fn latest_href(commit_seq: u64, limit: usize, follow: bool) -> String {
    format!(
        "/changes?since={commit_seq}&limit={limit}{}",
        follow_suffix(follow)
    )
}

async fn load_feed(
    api: &ApiClient,
    since: u64,
    limit: usize,
) -> Result<(ChangesResponse, Health), ApiError> {
    let (changes, health) = tokio::join!(api.changes(Some(since), Some(limit)), api.health(),);
    match (changes, health) {
        (Ok(changes), Ok(health)) => Ok((changes, health)),
        (Err(error), _) => Err(error),
        (_, Err(error)) => Err(error),
    }
}

fn kind_badge_class(kind: &str) -> &'static str {
    match kind {
        "relation" => "badge badge-gold",
        "entity" => "badge badge-info",
        _ => "badge badge-neutral",
    }
}

fn valid_label(change: &Change) -> String {
    format!("valid_from {}", format_ts(change.valid_from))
}

fn ingested_label(change: &Change) -> String {
    format!("ingested_at {}", format_ts(change.ingested_at))
}

#[page(with(PageMeta::changes()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<ChangesQuery>(cx)?;

    let mut parse_error: Option<String> = None;
    let mut set_error = |message: String| {
        if parse_error.is_none() {
            parse_error = Some(message);
        }
    };
    let since = match parse_opt_u64("since", query.since.as_deref()) {
        Ok(Some(value)) => value,
        Ok(None) => 0,
        Err(message) => {
            set_error(message);
            0
        }
    };
    let limit = match parse_opt_usize("limit", query.limit.as_deref()) {
        Ok(Some(value)) if (1..=MAX_LIMIT).contains(&value) => value,
        Ok(Some(_)) => {
            set_error(format!("limit must be between 1 and {MAX_LIMIT}"));
            DEFAULT_LIMIT
        }
        Ok(None) => DEFAULT_LIMIT,
        Err(message) => {
            set_error(message);
            DEFAULT_LIMIT
        }
    };
    let follow = truthy(query.follow.as_deref());

    let since_input = query
        .since
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("0")
        .to_string();
    let limit_input = query
        .limit
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| DEFAULT_LIMIT.to_string());

    let loaded: Option<Result<(ChangesResponse, Health), ApiError>> = if parse_error.is_some() {
        None
    } else {
        Some(load_feed(&state.api, since, limit).await)
    };
    let status = if parse_error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        match &loaded {
            Some(Err(error)) => error_status(error),
            _ => StatusCode::OK,
        }
    };
    let latest_href = loaded
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|(_, health)| latest_href(health.commit_seq, limit, follow));
    let reload = reload_href(since, limit, follow);

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::changes(),
            <a class="btn btn-ghost" href=(reload.as_str())>
                (icon(Icon::Refresh))
                "Reload"
            </a>
            <a class="btn" href="/write">
                (icon(Icon::Pen))
                "Write a change"
            </a>
        )

        <div class="stack">
            <form method="get" action="/changes" class="card" data-validate="true">
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title">"Fetch the change feed"</h2>
                        <p class="card-desc">"The cursor is the last commit sequence you have consumed. Raise the limit so one commit is never split across pages."</p>
                    </div>
                </div>
                <div class="card-body">
                    <div class="form-grid">
                        <div class="field">
                            <label class="field-label" for="changes-since">"Since cursor" <span class="optional">"commit_seq"</span></label>
                            <span class="field-hint" id="changes-since-hint">"Return events with commit_seq greater than this value. Default 0 (from the beginning of the in-memory ring)."</span>
                            <input
                                class="input input-mono"
                                id="changes-since"
                                name="since"
                                type="number"
                                min="0"
                                step="1"
                                value=(since_input.as_str())
                                inputmode="numeric"
                                aria-describedby="changes-since-hint"
                                autocomplete="off"
                            >
                        </div>
                        <div class="field">
                            <label class="field-label" for="changes-limit">"Limit" <span class="optional">"1–100000"</span></label>
                            <span class="field-hint" id="changes-limit-hint">"Default 100. Events are returned in apply order; a limit larger than any single commit avoids NC-011 page-boundary loss."</span>
                            <input
                                class="input input-mono"
                                id="changes-limit"
                                name="limit"
                                type="number"
                                min="1"
                                max="100000"
                                step="1"
                                value=(limit_input.as_str())
                                inputmode="numeric"
                                aria-describedby="changes-limit-hint"
                                autocomplete="off"
                            >
                        </div>
                    </div>
                    if follow {
                        <input type="hidden" name="follow" value="1">
                    }
                    <div class="form-actions">
                        <button class="btn btn-primary" type="submit">
                            (icon(Icon::Search))
                            "Load changes"
                        </button>
                        if let Some(href) = &latest_href {
                            <a class="btn btn-ghost" href=(href.as_str())>
                                (icon(Icon::ArrowRight))
                                "Jump to latest"
                            </a>
                        }
                        <a class="btn btn-ghost" href="/changes">"Reset cursor"</a>
                        <span class="form-note">"The feed is an in-memory ring and resets when the backend restarts; metrics ingestion is not included."</span>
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
            } else if let Some(result) = &loaded {
                match result {
                    Ok((changes, health)) => {
                        let load_newer = next_href(changes.next_since, limit, follow);
                        let follow_href = format!(
                            "/changes?since={}&limit={}&follow=1",
                            changes.next_since, limit
                        );
                        let stop_follow = next_href(changes.next_since, limit, false);
                        let raise_limit_href = format!(
                            "/changes?since={}&limit={}{}",
                            changes.since,
                            MAX_LIMIT,
                            follow_suffix(follow)
                        );
                        let ring_empty = changes.count == 0
                            && changes.since == 0
                            && health.commit_seq > 0;
                        let page_full = changes.count == limit;

                        <div class="row wrap between" role="group" aria-label="Change feed summary">
                            <div class="row wrap">
                                <span class="badge badge-neutral">"since "(changes.since)</span>
                                <span class="badge badge-info">"next_since "(changes.next_since)</span>
                                <span class="badge badge-lime">"count "(changes.count)</span>
                                <span class="badge badge-gold">"latest commit_seq "(health.commit_seq)</span>
                                <span class="badge badge-neutral">"limit "(limit)</span>
                            </div>
                            <div class="row wrap">
                                if changes.count > 0 {
                                    <a class="btn btn-sm" href=(load_newer.as_str())>
                                        (icon(Icon::ArrowRight))
                                        "Load newer"
                                    </a>
                                }
                                if follow {
                                    <a class="chip" href=(stop_follow.as_str())>"Stop following"</a>
                                } else {
                                    <a class="chip" href=(follow_href.as_str())>"Follow mode"</a>
                                }
                            </div>
                        </div>

                        <div class="live-bar" role="group" aria-label="Feed cursor and follow state">
                            <span class=(if follow { "live-state is-waiting" } else { "live-state is-off" })>
                                <span class="dot" aria-hidden="true"></span>
                                (if follow { "Follow cursor active" } else { "Manual snapshot" })
                            </span>
                            <span class="mono xsmall">"cursor "(changes.next_since)</span>
                            <span class="mono xsmall">"since "(changes.since)</span>
                            <span class="mono xsmall">"latest commit "(health.commit_seq)</span>
                        </div>

                        if follow {
                            <p class="form-note">
                                "Follow mode keeps the cursor in the URL. Reload or use Load newer to advance; automatic background polling is not enabled in this build."
                            </p>
                        }

                        if ring_empty {
                            <div class="alert alert-warn" role="alert">
                                (icon(Icon::Alert))
                                <div class="alert-body">
                                    <p class="alert-title">"Change ring is empty or was reset"</p>
                                    <p>
                                        "change ring is empty/reset (in-memory, cleared on backend restart); commit_seq is "
                                        (health.commit_seq)
                                        " — use AS OF/history for older state."
                                    </p>
                                    <div class="row wrap">
                                        <a class="btn btn-sm btn-ghost" href="/graph">"Open AS OF"</a>
                                        <a class="btn btn-sm btn-ghost" href="/history">"Open entity history"</a>
                                    </div>
                                </div>
                            </div>
                        }

                        if page_full {
                            <div class="alert alert-warn" role="status">
                                (icon(Icon::Alert))
                                <div class="alert-body">
                                    <p class="alert-title">"Pagination caveat (NC-011)"</p>
                                    <p>
                                        "This page filled the requested limit ("
                                        (limit)
                                        "). When a limit cuts inside a commit, commit siblings can be dropped at page boundaries: next_since jumps to that commit's sequence and the remaining events of the cut commit are never returned by paging with since=next_since."
                                    </p>
                                    <p>"Use a larger limit (up to 100000) so a commit is not split, or resync from AS OF and entity history rather than trusting the cursor alone."</p>
                                    <div class="row wrap">
                                        <a class="btn btn-sm btn-ghost" href=(raise_limit_href.as_str())>"Retry with limit 100000"</a>
                                        <a class="btn btn-sm btn-ghost" href="/graph">"Resync via AS OF"</a>
                                        <a class="btn btn-sm btn-ghost" href="/changes">"Start from cursor 0"</a>
                                    </div>
                                </div>
                            </div>
                        }

                        <div class="alert alert-info" role="status">
                            (icon(Icon::Info))
                            <div class="alert-body">
                                <p class="alert-title">"Metrics are not in the change feed"</p>
                                <p>"Metric ingestion and metric flush jobs produce no change events. Refresh metric views separately; this feed tracks graph commits only."</p>
                            </div>
                        </div>

                        <section class="card" aria-labelledby="changes-feed-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="changes-feed-title">"Change events"</h2>
                                    <p class="card-desc">"Events in apply order: commit ascending, entity events in batch order, then cascade relation events. Entity ids have no lookup endpoint, so entity links open AS OF at valid_from."</p>
                                </div>
                                <span class="badge badge-neutral">(changes.changes.len())" event(s)"</span>
                            </div>
                            <div class="card-body">
                                if changes.changes.is_empty() {
                                    <div class="feed-empty">
                                        if changes.since == 0 && health.commit_seq > 0 {
                                            "The feed returned no events. The in-memory ring is empty or was reset by a backend restart, while the graph is already at commit_seq "(health.commit_seq)". Use AS OF and entity history for state written before this process started."
                                        } else {
                                            "No changes after commit_seq "(changes.next_since)". Write to the graph or advance the cursor to see new events."
                                        }
                                    </div>
                                } else {
                                    <ol class="feed">
                                        for change in &changes.changes {
                                            let kind_class = kind_badge_class(change.kind.as_str());
                                            let entity_href = graph_as_of_href(change.valid_from);
                                            let ingest_href = graph_as_of_href(change.ingested_at);
                                            let relation_href = metrics_href(change.id);
                                            <li class="feed-item">
                                                <span class="feed-seq">"#"(change.commit_seq)</span>
                                                <span class=(kind_class)>(change.kind.as_str())</span>
                                                <span class="feed-id">"id "(change.id)</span>
                                                if change.absent {
                                                    <span class="badge badge-coral">"absent"</span>
                                                }
                                                <span class="feed-time">
                                                    <time datetime=(format_rfc3339(change.valid_from))>(valid_label(change))</time>
                                                    <br>
                                                    <time datetime=(format_rfc3339(change.ingested_at))>(ingested_label(change))</time>
                                                </span>
                                                <span class="row wrap">
                                                    if change.kind == "relation" {
                                                        <a class="btn btn-sm btn-ghost" href=(relation_href.as_str())>"Metrics #"(change.id)</a>
                                                    } else {
                                                        <a class="btn btn-sm btn-ghost" href=(entity_href.as_str())>"AS OF valid_from"</a>
                                                    }
                                                    <a class="btn btn-sm btn-ghost" href=(ingest_href.as_str())>"AS OF ingested_at"</a>
                                                </span>
                                            </li>
                                        }
                                    </ol>
                                    <p class="table-note">
                                        "cursor: "(changes.next_since)" · showing "(changes.changes.len())" of count "(changes.count)" · latest commit "(health.commit_seq)
                                    </p>
                                }
                            </div>
                        </section>
                    }
                    Err(error) => {
                        backend_error(error: error)
                    }
                }
            }
        </div>
    })
}
