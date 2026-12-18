//! `/changes` — incremental change feed with a cursor, pagination and resync.
//!
//! The feed is addressed by an opaque cursor: `<commit_seq>` means "after every
//! event of that commit" and `<commit_seq>.<event_index>` points inside a
//! commit, so a page limit never drops sibling events. `next_cursor` always
//! advances to the next event (or stays put on an empty page), `has_more`
//! reports whether another page is waiting, and `gap` / `oldest_cursor` make
//! ring overflow and backend restarts explicit instead of looking like "no
//! changes".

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
use crate::util::parse::{parse_opt_usize, truthy};
use crate::util::time::{format_rfc3339, format_ts};

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 100_000;

#[query_params(error = bad_request)]
struct ChangesQuery {
    cursor: Option<String>,
    /// Legacy alias accepted for bookmarked links; new links always use `cursor`.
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

fn reload_href(cursor: &str, limit: usize, follow: bool) -> String {
    format!(
        "/changes?cursor={}&limit={limit}{}",
        enc(cursor),
        follow_suffix(follow)
    )
}

fn next_href(cursor: &str, limit: usize, follow: bool) -> String {
    format!(
        "/changes?cursor={}&limit={limit}{}",
        enc(cursor),
        follow_suffix(follow)
    )
}

fn latest_href(commit_seq: u64, limit: usize, follow: bool) -> String {
    format!(
        "/changes?cursor={commit_seq}&limit={limit}{}",
        follow_suffix(follow)
    )
}

async fn load_feed(
    api: &ApiClient,
    cursor: &str,
    limit: usize,
) -> Result<(ChangesResponse, Health), ApiError> {
    let (changes, health) = tokio::join!(api.changes(Some(cursor), Some(limit)), api.health(),);
    match (changes, health) {
        (Ok(changes), Ok(health)) => Ok((changes, health)),
        (Err(error), _) => Err(error),
        (_, Err(error)) => Err(error),
    }
}

/// Local cursor syntax check mirroring the backend's accepted tokens.
fn valid_cursor(token: &str) -> bool {
    let (commit, index) = match token.split_once('.') {
        Some((commit, index)) => {
            if index.contains('.') {
                return false;
            }
            (commit, Some(index))
        }
        None => (token, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(commit) || commit.parse::<u64>().is_err() {
        return false;
    }
    match index {
        None => true,
        Some(index) => {
            digits(index)
                && index
                    .parse::<u64>()
                    .map(|value| value < u32::MAX as u64)
                    .unwrap_or(false)
        }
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
    let cursor_raw = query
        .cursor
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let since_raw = query
        .since
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let cursor = match (cursor_raw, since_raw) {
        (Some(cursor), Some(since)) if cursor != since => {
            set_error("cursor and since disagree; supply only cursor.".to_string());
            cursor.to_string()
        }
        (Some(cursor), _) => cursor.to_string(),
        (None, Some(since)) => since.to_string(),
        (None, None) => "0".to_string(),
    };
    let cursor = if valid_cursor(&cursor) {
        cursor
    } else {
        set_error(format!(
            "cursor must be '<commit_seq>' or '<commit_seq>.<event_index>', got {cursor:?}"
        ));
        "0".to_string()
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

    let cursor_input = cursor.clone();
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
        Some(load_feed(&state.api, &cursor, limit).await)
    };
    let status = if parse_error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        match &loaded {
            Some(Err(error)) => error_status(error),
            _ => StatusCode::OK,
        }
    };
    let jump_latest_href = loaded
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|(_, health)| latest_href(health.commit_seq, limit, follow));
    let reload = reload_href(&cursor, limit, follow);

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
                        <p class="card-desc">"The cursor addresses a position in the feed: commit_seq advances past a whole commit, while commit_seq.event_index continues inside a commit. Follow next_cursor to page without dropping events."</p>
                    </div>
                </div>
                <div class="card-body">
                    <div class="form-grid">
                        <div class="field">
                            <label class="field-label" for="changes-cursor">"Cursor" <span class="optional">"commit_seq[.event_index]"</span></label>
                            <span class="field-hint" id="changes-cursor-hint">"Opaque cursor returned as next_cursor. Default 0 starts at the oldest retained event; legacy since=<commit_seq> is accepted as an alias."</span>
                            <input
                                class="input input-mono"
                                id="changes-cursor"
                                name="cursor"
                                type="text"
                                value=(cursor_input.as_str())
                                aria-describedby="changes-cursor-hint"
                                autocomplete="off"
                            >
                        </div>
                        <div class="field">
                            <label class="field-label" for="changes-limit">"Limit" <span class="optional">"1–100000"</span></label>
                            <span class="field-hint" id="changes-limit-hint">"Default 100. Events are returned in apply order; a page can end inside a commit and next_cursor carries the exact event position."</span>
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
                        if let Some(href) = &jump_latest_href {
                            <a class="btn btn-ghost" href=(href.as_str())>
                                (icon(Icon::ArrowRight))
                                "Jump to latest"
                            </a>
                        }
                        <a class="btn btn-ghost" href="/changes">"Reset cursor"</a>
                        <span class="form-note">"The feed is an in-memory ring for live commits and resets when the backend restarts; metrics ingestion is not included. Responses set gap=true when events after your cursor may have been lost."</span>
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
                        let load_href = next_href(&changes.next_cursor, limit, follow);
                        let load_label = if changes.has_more {
                            "Load next page"
                        } else {
                            "Load newer"
                        };
                        let follow_href = format!(
                            "/changes?cursor={}&limit={limit}&follow=1",
                            enc(&changes.next_cursor)
                        );
                        let stop_follow = next_href(&changes.next_cursor, limit, false);
                        let resume_href = changes
                            .oldest_cursor
                            .as_deref()
                            .map(|cursor| next_href(cursor, limit, follow));
                        let continue_latest = latest_href(health.commit_seq, limit, follow);

                        <div class="row wrap between" role="group" aria-label="Change feed summary">
                            <div class="row wrap">
                                <span class="badge badge-neutral">"cursor "(changes.cursor.as_str())</span>
                                <span class="badge badge-info">"next_cursor "(changes.next_cursor.as_str())</span>
                                <span class="badge badge-lime">"count "(changes.count)</span>
                                if changes.has_more {
                                    <span class="badge badge-info">"has_more"</span>
                                }
                                if changes.gap {
                                    <span class="badge badge-warn">"gap"</span>
                                }
                                <span class="badge badge-gold">"latest commit_seq "(health.commit_seq)</span>
                                <span class="badge badge-neutral">"limit "(limit)</span>
                            </div>
                            <div class="row wrap">
                                if changes.count > 0 {
                                    <a class="btn btn-sm" href=(load_href.as_str())>
                                        (icon(Icon::ArrowRight))
                                        (load_label)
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
                            <span class="mono xsmall">"cursor "(changes.cursor.as_str())</span>
                            <span class="mono xsmall">"next_cursor "(changes.next_cursor.as_str())</span>
                            <span class="mono xsmall">"latest commit "(health.commit_seq)</span>
                        </div>

                        if follow {
                            <p class="form-note">
                                "Follow mode keeps the cursor in the URL. Reload or use Load newer to advance; automatic background polling is not enabled in this build."
                            </p>
                        }

                        if changes.gap {
                            <div class="alert alert-warn" role="alert">
                                (icon(Icon::Alert))
                                <div class="alert-body">
                                    <p class="alert-title">"Feed gap detected"</p>
                                    <p>
                                        "Events after cursor "(changes.cursor.as_str())" may have been dropped: the in-memory change ring overflowed or the backend restarted. This page only shows events still retained."
                                    </p>
                                    if let Some(oldest) = changes.oldest_cursor.as_deref() {
                                        <p>
                                            "Earliest cursor still servable: "
                                            <span class="mono">(oldest)</span>
                                            ". Resuming from it returns the oldest retained events; reconcile by commit_seq/event_index because retained events may repeat."
                                        </p>
                                    } else {
                                        <p>"The retained ring is empty, so there is no cursor to resume from. Reconstruct state via AS OF/entity history, then continue from the latest commit boundary."</p>
                                    }
                                    <div class="row wrap">
                                        if let Some(href) = &resume_href {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"Resume from oldest retained"</a>
                                        }
                                        <a class="btn btn-sm btn-ghost" href=(continue_latest.as_str())>"Continue from latest"</a>
                                        <a class="btn btn-sm btn-ghost" href="/graph">"Resync via AS OF"</a>
                                        <a class="btn btn-sm btn-ghost" href="/history">"Open entity history"</a>
                                    </div>
                                </div>
                            </div>
                        } else if changes.has_more {
                            <div class="alert alert-info" role="status">
                                (icon(Icon::Info))
                                <div class="alert-body">
                                    <p class="alert-title">"More events are available (has_more)"</p>
                                    <p>
                                        "This page reached limit "(limit)". next_cursor "(changes.next_cursor.as_str())" continues from exactly the next event, even when a commit spans pages."
                                    </p>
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
                                    <p class="card-desc">"Events in apply order: commit ascending, event_index ascending (entity events in batch order, then cascade relation events). Entity ids have no lookup endpoint, so entity links open AS OF at valid_from."</p>
                                </div>
                                <span class="badge badge-neutral">(changes.changes.len())" event(s)"</span>
                            </div>
                            <div class="card-body">
                                if changes.changes.is_empty() {
                                    <div class="feed-empty">
                                        if changes.gap {
                                            "The feed has no retained events at or after cursor "(changes.cursor.as_str())". The in-memory ring is empty or was reset; use AS OF and entity history for state written before this process started."
                                        } else {
                                            "No changes after cursor "(changes.cursor.as_str())". Write to the graph or advance the cursor to see new events."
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
                                                <span class="subtle xsmall">"event "(change.event_index)</span>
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
                                        "cursor "(changes.cursor.as_str())" → next_cursor "(changes.next_cursor.as_str())" · showing "(changes.changes.len())" of count "(changes.count)" · latest commit "(health.commit_seq)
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
