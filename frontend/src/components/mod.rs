//! Shared view components: page headers, error panels, badges, property chips,
//! the theme menu, the graph visualization and the metric chart.

pub mod chart;
pub mod graph;

use topcoat::{
    Result,
    context::Cx,
    router::request::uri,
    view::{Child, View, ViewExt, component, view},
};

use topcoat::router::StatusCode;

use crate::client::ConsoleState;
use crate::client::models::{PropChange, Props};
use crate::client::{ApiError, ApiErrorKind};
use crate::theme::{self, ThemeMode};
use crate::ui::{Icon, PageMeta, icon, kind_badge_class};

/// HTTP status to send when a page renders a backend failure state.
///
/// Connect/DNS transport failures become 502, a client-side connect or
/// request timeout becomes 504, and backend error statuses (400, 401, 403,
/// 408, 429, 500, 503, ...) are mirrored so a broken query never looks like a
/// successful 200.
pub fn error_status(error: &ApiError) -> StatusCode {
    if error.kind == ApiErrorKind::Timeout {
        return StatusCode::GATEWAY_TIMEOUT;
    }
    if error.is_unreachable() {
        return StatusCode::BAD_GATEWAY;
    }
    match error.status {
        Some(status) if (400..600).contains(&status) => {
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY)
        }
        _ => StatusCode::BAD_GATEWAY,
    }
}

/// Formats an `Option<i64>` epoch-microsecond timestamp or an em dash.
pub fn ts_or_dash(value: Option<i64>) -> String {
    value
        .map(crate::util::time::format_ts)
        .unwrap_or_else(|| "open".to_string())
}

/// Page heading with eyebrow, h1 and tagline, plus optional action children.
#[component]
pub async fn page_header(
    cx: &Cx,
    meta: PageMeta,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <header class="page-head">
            <div class="page-head-text">
                <p class="eyebrow">(meta.section.label())</p>
                <h1>(meta.title)</h1>
                <p class="lede">(meta.tagline)</p>
            </div>
            <div class="page-actions">(child)</div>
        </header>
    })
}

/// Friendly error panel for a failed backend call. Renders the error envelope
/// or unreachable hint instead of a 500 page; Retry re-requests the same URL.
#[component]
pub async fn backend_error(cx: &Cx, error: &ApiError) -> Result<impl View> {
    let state = context_state(cx);
    let retry = uri(cx)
        .path_and_query()
        .map(|value| value.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let unreachable = error.is_unreachable();
    let timeout = error.is_timeout();
    let status = error.status;
    let title = if unreachable {
        "NetChronicle backend is unreachable"
    } else if timeout {
        "The backend timed out this request"
    } else if error.is_not_found() {
        "The backend has no such record"
    } else {
        match status {
            Some(400) => "The backend rejected the request",
            Some(401) => "Backend authentication is required",
            Some(403) => "The backend refused this request",
            Some(405) => "The method is not allowed for this route",
            Some(408) => "The backend timed out this request",
            Some(413) => "The request body is too large",
            Some(415) => "The request content type is not supported",
            Some(422) => "The backend rejected the request body",
            Some(429) => "Rate limit reached",
            Some(500) => "The engine reported an internal error",
            Some(503) => "Backend is busy or storage is unavailable",
            _ => "The backend returned an error",
        }
    };
    let alert_class = if unreachable || timeout || status.is_some_and(|status| status >= 500) {
        "alert alert-error"
    } else {
        "alert alert-warn"
    };
    let endpoint = if error.method.is_empty() {
        error.path.as_ref().to_string()
    } else {
        format!("{} {}", error.method, error.path)
    };
    let retry_after = error.retry_after;
    let request_id = error.request_id.as_deref();

    Ok(view! {
        <section class="card" aria-labelledby="backend-error-title">
            <div class="card-body">
                <div class=(alert_class) role="alert">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title" id="backend-error-title">(title)</p>
                        <p>(error.message.as_str())</p>
                        <p class="mono xsmall">
                            (error.label()) " · " (endpoint)
                            if let Some(request_id) = request_id {
                                " · x-request-id: " (request_id)
                            }
                        </p>
                        if let Some(seconds) = retry_after {
                            <p class="xsmall">
                                <strong>"Retry-After: "(seconds)" s"</strong>
                                " — wait before retrying this request."
                            </p>
                        }
                    </div>
                </div>
                if unreachable {
                    <div class="alert alert-info">
                        (icon(Icon::Info))
                        <div class="alert-body">
                            <p class="alert-title">"Start the engine, then retry"</p>
                            <p>
                                "The console reads everything through the NetChronicle HTTP API at "
                                <code>(state.api.base_url())</code>
                                ". Nothing is cached locally."
                            </p>
                        </div>
                    </div>
                    <div class="code-block">
                        <pre><code>"netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080"</code></pre>
                    </div>
                } else if timeout {
                    <p class="form-note">
                        "The console's NC_API_TIMEOUT_MS / NC_API_CONNECT_TIMEOUT_MS elapsed, or the backend's request deadline expired, before a response arrived. Retry, narrow the query, or raise NC_API_TIMEOUT_MS for long-running reads."
                    </p>
                } else if status == Some(401) {
                    <div class="alert alert-info">
                        (icon(Icon::Info))
                        <div class="alert-body">
                            <p class="alert-title">"Set the server-side NC_API_TOKEN"</p>
                            <p>
                                "The console sends "<code>"NC_API_TOKEN"</code>" from its own process environment as an "<code>"Authorization: Bearer"</code>" header on every backend call. It is never rendered into this page, URLs or browser code. Set the same token for the console and the backend, then restart the console."
                            </p>
                        </div>
                    </div>
                } else if status == Some(403) {
                    <p class="form-note">
                        "The backend refused the request. If the code is cors_origin_denied, its NC_CORS_ORIGINS allow-list does not include the request Origin; otherwise the server-side NC_API_TOKEN is not accepted or does not grant access. Check the token configured for the console."
                    </p>
                } else if status == Some(429) {
                    <p class="form-note">
                        "The backend is rate-limiting requests. Wait for the Retry-After interval before retrying; the console does not retry automatically."
                    </p>
                    if retry_after.is_none() {
                        <p class="form-note">"The backend did not send a Retry-After header; retry after a short pause."</p>
                    }
                } else if status == Some(503) {
                    <p class="form-note">
                        "The backend is overloaded or storage is unavailable. Retry after the hint; the console does not retry automatically."
                    </p>
                } else {
                    <p class="form-note">
                        "The message above comes from the engine's error envelope. Adjust the request and retry; no local state was changed."
                    </p>
                }
                <div class="form-actions">
                    <a class="btn btn-primary" href=(&retry)>
                        (icon(Icon::Refresh))
                        "Retry"
                    </a>
                    <a class="btn" href="/api">"API reference"</a>
                    <a class="btn btn-ghost" href=(state.api.swagger_url()) target="_blank" rel="noopener noreferrer">
                        "Swagger UI"
                        (icon(Icon::External))
                    </a>
                </div>
            </div>
        </section>
    })
}

fn context_state(cx: &Cx) -> ConsoleState {
    topcoat::context::context::<ConsoleState>(cx).clone()
}

/// A single statistic tile.
#[component]
pub async fn stat_card(
    cx: &Cx,
    label: &str,
    value: String,
    #[default] unit: &str,
    #[default] hint: &str,
    #[default] accent: &str,
) -> Result<impl View> {
    Ok(view! {
        <div class="stat-card" style=(format!("--stat-accent: {accent}"))>
            <span class="stat-label">(label)</span>
            <span class="stat-value">
                (value)
                if !unit.is_empty() {
                    <span class="stat-unit">(unit)</span>
                }
            </span>
            if !hint.is_empty() {
                <span class="stat-hint">(hint)</span>
            }
        </div>
    })
}

/// Entity kind badge.
#[component]
pub async fn kind_badge(cx: &Cx, kind: &str) -> Result<impl View> {
    let class = kind_badge_class(kind);
    Ok(view! { <span class=(class)>(kind)</span> })
}

/// Property map rendered as compact `key=value` chips.
#[component]
pub async fn prop_tags(cx: &Cx, props: &Props) -> Result<impl View> {
    if props.is_empty() {
        return Ok(view! { <span class="subtle xsmall">"no properties"</span> }.boxed());
    }
    Ok(view! {
        <div class="prop-tags">
            for (key, value) in props {
                <span class="prop-tag">
                    <span class="prop-key">(key)</span>
                    <span class="prop-val">(crate::util::props::format_value(value))</span>
                </span>
            }
        </div>
    }
    .boxed())
}

/// Changes between two property maps, shown as before/after chips.
#[component]
pub async fn prop_changes(cx: &Cx, changes: &[PropChange]) -> Result<impl View> {
    if changes.is_empty() {
        return Ok(view! { <span class="subtle xsmall">"no property changes"</span> }.boxed());
    }
    Ok(view! {
        <div class="changes-list">
            for change in changes {
                <div class="change-line">
                    <span class="change-key">(change.key.as_str())</span>
                    <span class="change-before">(crate::util::props::format_change_value(&change.before))</span>
                    <span class="change-arrow" aria-hidden="true">"→"</span>
                    <span class="change-after">(crate::util::props::format_change_value(&change.after))</span>
                </div>
            }
        </div>
    }.boxed())
}

/// Branded 404 page rendered inside the shell (or as a fallback from the root
/// layout when a URL never reached the shell). Sets HTTP status 404.
#[component]
pub async fn not_found_page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        (topcoat::router::StatusCode::NOT_FOUND)
        <section class="empty" aria-labelledby="notfound-title">
            <span class="empty-icon">(icon(Icon::Search))</span>
            <p class="eyebrow">"404"</p>
            <h1 class="empty-title" id="notfound-title">"This page is not in the chronicle"</h1>
            <p class="empty-body">
                "No route matches that address. The console only exposes the pages listed in the sidebar; the backend API surface is documented in the API reference."
            </p>
            <div class="empty-actions">
                <a class="btn btn-primary" href="/">
                    (icon(Icon::Overview))
                    "Open overview"
                </a>
                <a class="btn" href="/graph">"Graph explorer"</a>
                <a class="btn btn-ghost" href="/api">"API reference"</a>
            </div>
        </section>
    })
}

/// Three-state colour theme menu: System / Light / Dark. Server-rendered from
/// the `theme` cookie, so the chosen theme is already on `<html>` at first
/// paint and there is no flash.
#[component]
pub async fn theme_menu(cx: &Cx) -> Result<impl View> {
    let current = theme::current(cx);
    let return_to = uri(cx)
        .path_and_query()
        .map(|value| value.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let current_icon = match current {
        ThemeMode::System => Icon::Monitor,
        ThemeMode::Light => Icon::Sun,
        ThemeMode::Dark => Icon::Moon,
    };
    let label = format!("Colour theme: {}", current.label());
    let options = [
        (
            ThemeMode::System,
            Icon::Monitor,
            "System",
            "Follow the operating system",
        ),
        (ThemeMode::Light, Icon::Sun, "Light", "Warm paper"),
        (ThemeMode::Dark, Icon::Moon, "Dark", "Low-light forest"),
    ];

    Ok(view! {
        <details class="theme-menu" data-theme-menu="true">
            <summary aria-label=(&label) title=(&label)>
                (icon(current_icon))
            </summary>
            <div class="theme-menu-list" role="group" aria-label="Colour theme">
                for (mode, mode_icon, title, hint) in options {
                    <form method="post" action="/theme">
                        <input type="hidden" name="return_to" value=(&return_to)>
                        <input type="hidden" name="theme" value=(mode.value())>
                        <button
                            type="submit"
                            class="theme-option"
                            aria-current=(if mode == current { Some("true") } else { None })
                            title=(hint)
                        >
                            (icon(mode_icon))
                            <span>(title)</span>
                            if mode == current {
                                <span class="check">(icon(Icon::Check))</span>
                            }
                        </button>
                    </form>
                }
            </div>
        </details>
    })
}
