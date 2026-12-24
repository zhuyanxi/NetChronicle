//! Console shell layout and overview page.
//!
//! `_console` is a route group: it contributes no URL segment, defines the
//! layout shared by every console page, and maps its overview page to `/`.
//! Child modules map to `/graph`, `/traverse`, `/path`, ... .

mod analysis;
mod api;
mod changes;
mod graph;
mod history;
mod jobs;
mod metrics;
mod path;
mod traverse;
mod write;

use topcoat::{
    Result,
    context::{Cx, context, try_context},
    router::{
        HeaderValue, Slot, StatusCode, error::NotFoundError, header, layout, not_found, page,
        query_params,
    },
    view::{View, component, error_boundary, view},
};

use crate::client::models::{AsOfResponse, ChangesResponse, Health, JobsResponse, Stats};
use crate::client::{ApiClient, ApiError, AsOfQuery, ConsoleState};
use crate::components::{
    backend_error, error_status, not_found_page, page_header, stat_card, theme_menu,
};
use crate::seed::{
    DEMO_BEFORE_FAILURE_STEPS, DEMO_DELETE_STEPS, DEMO_RECREATE_STEPS, demo_edge_id,
    looks_like_demo, scenario_links,
};
use crate::ui::{Icon, NavGroup, PageMeta, Section, icon, status_tone};
use crate::util::props::{format_bytes, format_percent};
use crate::util::time::{
    demo_time, format_relative, format_rfc3339, format_span_us, format_ts, now_micros,
};

#[query_params(error = bad_request)]
struct OverviewQuery {
    seeded: Option<String>,
}

/// Compact health verdict used by the sidebar, top bar and overview.
struct HealthSummary {
    tone: &'static str,
    label: String,
    title: String,
}

async fn load_health(api: &ApiClient) -> HealthSummary {
    match api.health().await {
        Ok(health) => {
            let tone = if health.is_ok() { "ok" } else { "degraded" };
            HealthSummary {
                tone,
                label: format!("Engine {}", health.status),
                title: format!(
                    "NetChronicle {} · commit_seq {} · worker {} · live {} · ready {}",
                    health.version,
                    health.commit_seq,
                    health.worker_id,
                    if health.is_live() { "true" } else { "false" },
                    if health.ready { "true" } else { "false" }
                ),
            }
        }
        Err(error) => {
            let (tone, label) = if error.is_timeout() {
                ("down", "Engine timed out".to_string())
            } else if error.is_unreachable() {
                ("down", "Engine unreachable".to_string())
            } else {
                match error.status {
                    Some(401) => ("degraded", "Engine auth required".to_string()),
                    Some(403) => ("degraded", "Engine access denied".to_string()),
                    Some(408) => ("down", "Engine timed out".to_string()),
                    Some(429) => ("degraded", "Engine rate-limited".to_string()),
                    Some(503) => ("down", "Engine unavailable".to_string()),
                    Some(status) => ("down", format!("Engine error {status}")),
                    None => ("down", "Engine error".to_string()),
                }
            };
            HealthSummary {
                tone,
                label,
                title: format!("{} ({})", error.message, api.base_url()),
            }
        }
    }
}

/// Brand block shared by the desktop sidebar and the mobile navigation dialog.
#[component]
async fn console_brand(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <a class="brand" href="/" aria-label="NetChronicle Console home">
            <span class="brand-mark" aria-hidden="true">"NC"</span>
            <span class="brand-text">
                <span class="brand-name">"NetChronicle"</span>
                <span class="brand-sub">"Console"</span>
            </span>
        </a>
    })
}

/// Sidebar navigation. Rendered both in the desktop sidebar and inside the
/// mobile `<dialog>`, always with the current page marked `aria-current="page"`.
#[component]
async fn console_nav(cx: &Cx, current: Section, label: &str) -> Result<impl View> {
    Ok(view! {
        <nav class="sidebar-nav" aria-label=(label)>
            for group in NavGroup::ALL {
                <div class="nav-group">
                    <p class="nav-label">(group.label())</p>
                    for section in group.sections() {
                        <a
                            class="nav-item"
                            href=(section.path())
                            aria-current=(if *section == current { Some("page") } else { None })
                            data-nav-link="true"
                        >
                            (icon(section.icon_name()))
                            <span>(section.label())</span>
                        </a>
                    }
                </div>
            }
        </nav>
    })
}

/// Console shell: sidebar, mobile navigation dialog, top bar, main slot, footer.
#[layout]
async fn shell(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    let meta = try_context::<PageMeta>(cx)
        .copied()
        .unwrap_or_else(PageMeta::overview);
    let state = context::<ConsoleState>(cx);
    let health = load_health(&state.api).await;
    let dot_class = format!("dot is-{}", health.tone);
    let backend_url = state.api.base_url().to_string();
    let swagger_url = state.api.swagger_url();

    Ok(view! {
        // Dynamic pages must not be cached; assets keep their own immutable cache headers.
        ((header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
        <div class="app-shell">
            <aside class="sidebar" aria-label="Console sidebar">
                <div class="sidebar-brand">
                    console_brand()
                </div>
                console_nav(current: meta.section, label: "Console")
                <div class="sidebar-foot">
                    <a class="backend-pill" href="/api" title=(&health.title)>
                        <span class=(&dot_class)></span>
                        <span>(health.label.as_str())</span>
                    </a>
                    <span class="sidebar-swatch">
                        <span class="dot" aria-hidden="true"></span>
                        "Temporal property graph console"
                    </span>
                </div>
            </aside>

            <dialog
                id="mobile-nav"
                class="mobile-nav-dialog"
                aria-label="Console navigation"
                closedby="any"
            >
                <div class="sidebar-brand">
                    console_brand()
                    <button
                        type="button"
                        class="sidebar-close"
                        data-dialog-close="true"
                        autofocus=(true)
                        aria-label="Close navigation"
                    >
                        (icon(Icon::Close))
                    </button>
                </div>
                <div class="mobile-nav-body">
                    console_nav(current: meta.section, label: "Console (mobile)")
                    <div class="sidebar-foot">
                        <a class="backend-pill" href="/api" title=(&health.title)>
                            <span class=(&dot_class)></span>
                            <span>(health.label.as_str())</span>
                        </a>
                    </div>
                </div>
            </dialog>

            <div class="app-frame">
                <header class="topbar">
                    <div class="topbar-left">
                        <button
                            type="button"
                            class="icon-button menu-button"
                            data-dialog-open="mobile-nav"
                            aria-label="Open navigation"
                            aria-haspopup="dialog"
                            aria-controls="mobile-nav"
                        >
                            (icon(Icon::Menu))
                        </button>
                        <nav class="topbar-crumb" aria-label="Breadcrumb">
                            <span>"NetChronicle"</span>
                            <span class="sep" aria-hidden="true">"/"</span>
                            <strong aria-current="page">(meta.section.label())</strong>
                        </nav>
                    </div>
                    <div class="topbar-actions">
                        <a class="topbar-status" href="/api" title=(&health.title)>
                            <span class=(&dot_class)></span>
                            <span class="hide-sm">(health.label.as_str())</span>
                        </a>
                        <a
                            class="topbar-ext"
                            href=(swagger_url)
                            target="_blank"
                            rel="noopener noreferrer"
                            title="Open the backend Swagger UI"
                        >
                            <span class="hide-sm">"Swagger"</span>
                            (icon(Icon::External))
                        </a>
                        theme_menu()
                    </div>
                </header>

                <main id="main" class="content" tabindex="-1">
                    error_boundary(
                        fallback: |error| {
                            if error.downcast_ref::<NotFoundError>().is_none() {
                                return Err(error);
                            }
                            Ok(view! {
                                (StatusCode::NOT_FOUND)
                                not_found_page()
                            })
                        },
                        (slot)
                    )
                </main>

                <footer class="footer">
                    <span>"NetChronicle Console · operator surface for a temporal property graph"</span>
                    <span class="row wrap">
                        <span class="mono xsmall">(backend_url.as_str())</span>
                        <a href="/api">"API reference"</a>
                    </span>
                </footer>
            </div>
        </div>
    })
}

struct OverviewData {
    health: Health,
    stats: Stats,
    jobs: JobsResponse,
    changes: ChangesResponse,
    demo_snapshot: AsOfResponse,
}

async fn load_overview(api: &ApiClient) -> Result<OverviewData, ApiError> {
    let demo_query = AsOfQuery {
        t: Some(format_rfc3339(demo_time(DEMO_BEFORE_FAILURE_STEPS))),
        ..Default::default()
    };
    let (health, stats, jobs, changes, demo_snapshot) = tokio::join!(
        api.health(),
        api.stats(),
        api.jobs(),
        api.changes(Some("0"), Some(6)),
        api.as_of(&demo_query),
    );
    Ok(OverviewData {
        health: health?,
        stats: stats?,
        jobs: jobs?,
        changes: changes?,
        demo_snapshot: demo_snapshot?,
    })
}

/// `/` — operations overview: health, counters, demo timeline shortcuts, jobs
/// and recent change activity.
#[page(with(PageMeta::overview()))]
async fn overview(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<OverviewQuery>(cx)?;
    let data = load_overview(&state.api).await;
    let status = data
        .as_ref()
        .err()
        .map(error_status)
        .unwrap_or(StatusCode::OK);
    let now = now_micros();
    let seeded = query.seeded.as_deref() == Some("1");

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::overview(),
            <a class="btn btn-ghost" href="/">
                (icon(Icon::Refresh))
                "Refresh"
            </a>
            <a class="btn" href="/graph">
                (icon(Icon::Graph))
                "Graph explorer"
            </a>
            <a class="btn btn-primary" href="/write">
                (icon(Icon::Spark))
                "Seed demo data"
            </a>
        )

        if seeded {
            <div class="alert alert-ok" role="status">
                (icon(Icon::Check))
                <div class="alert-body">
                    <p class="alert-title">"Demo scenario written"</p>
                    <p>
                        "Five entities, seven relations, an api-7d9 failure and restart, a reopened edge, a failover route and 372 metric points are now in the engine. The shortcuts below jump to the interesting instants."
                    </p>
                </div>
            </div>
        }

        match data {
            Ok(data) => {
                let graph = &data.stats.graph;
                let metrics = &data.stats.metrics;
                let demo = looks_like_demo(&data.demo_snapshot.nodes);
                let edge_id = if demo {
                    demo_edge_id(&data.demo_snapshot.nodes, &data.demo_snapshot.edges)
                } else {
                    None
                };
                let scenario = scenario_links(edge_id);
                let health_ok = data.health.is_ok();
                let started_ago = format_relative(data.health.started_at, now);
                let uptime = format_span_us(now.saturating_sub(data.health.started_at));
                let versions_hint = format!(
                    "{} anchors · {} full snapshots · {} absent markers",
                    graph.full_snapshots,
                    format_percent(graph.anchor_ratio),
                    graph.absent_markers
                );
                let series_hint = format!(
                    "{} segments · {} buffered points",
                    metrics.segments, metrics.buffered_points
                );
                let points_hint = format!(
                    "ingested since start · {} buffered",
                    metrics.buffered_points
                );
                let segment_hint = format!("{} immutable segments", metrics.segments);
                let health_label = if health_ok { "healthy" } else { "degraded" };
                let health_badge_class = if health_ok { "badge badge-ok" } else { "badge badge-warn" };
                let recon = &data.health.metrics_reconciliation;
                let live = data.health.is_live();
                let ready = data.health.is_ready();
                let storage = &data.health.storage;
                let checks = &data.health.checks;
                let snapshot_text = if storage.snapshot_present {
                    match storage.snapshot_commit_seq {
                        Some(seq) => format!("present @ commit {seq}"),
                        None => "present".to_string(),
                    }
                } else {
                    "absent".to_string()
                };
                let wal_text = format!(
                    "{} ({} valid bytes · {} records{})",
                    format_bytes(storage.wal_bytes),
                    storage.wal_valid_bytes,
                    storage.wal_records,
                    if storage.wal_truncated_tail {
                        " · truncated tail"
                    } else {
                        ""
                    }
                );
                let missing_text = if storage.missing_segments.is_empty() {
                    "none".to_string()
                } else {
                    storage
                        .missing_segments
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                };

                <div class="stat-grid" aria-label="Engine statistics">
                    stat_card(label: "Entities", value: graph.entities.to_string(), hint: "vertices in the graph", accent: "var(--lime)")
                    stat_card(label: "Relations", value: graph.relations.to_string(), hint: "edges ever created", accent: "var(--cyan)")
                    stat_card(label: "Versions", value: graph.versions.to_string(), hint: versions_hint.as_str(), accent: "var(--gold)")
                    stat_card(label: "Commit seq", value: graph.commit_seq.to_string(), hint: "latest transaction time", accent: "var(--coral)")
                    stat_card(label: "Metric series", value: metrics.series.to_string(), hint: series_hint.as_str(), accent: "var(--cyan)")
                    stat_card(label: "Points ingested", value: metrics.points_ingested_since_start.to_string(), hint: points_hint.as_str(), accent: "var(--lime)")
                    stat_card(label: "WAL size", value: format_bytes(graph.wal_bytes), hint: "write-ahead log since checkpoint", accent: "var(--gold)")
                    stat_card(label: "Segment bytes", value: format_bytes(metrics.segment_bytes), hint: segment_hint.as_str(), accent: "var(--coral)")
                </div>

                <div class="overview-grid">
                    <div class="stack">
                        <section class="card" aria-labelledby="health-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="health-title">"Engine health"</h2>
                                    <p class="card-desc">"Liveness and readiness, storage integrity, metadata, startup metric reconciliation and worker status."</p>
                                </div>
                                <span class=(health_badge_class)>
                                    (health_label)
                                </span>
                            </div>
                            <div class="card-body">
                                <div class="health-list">
                                    <div class="health-item">
                                        <span class=(if live { "dot good" } else { "dot bad" })></span>
                                        <span class="label">"Liveness"</span>
                                        <span class="value">(if live { "ok" } else { "failed" })</span>
                                    </div>
                                    <div class="health-item">
                                        <span class=(if ready { "dot good" } else { "dot bad" })></span>
                                        <span class="label">"Readiness"</span>
                                        <span class="value">(if ready { "ready" } else { "not ready" })</span>
                                    </div>
                                    <div class="health-item">
                                        <span class=(if data.health.storage_ok { "dot good" } else { "dot bad" })></span>
                                        <span class="label">"Storage check"</span>
                                        <span class="value">(if data.health.storage_ok { "ok" } else { "failed" })</span>
                                    </div>
                                    <div class="health-item">
                                        <span class=(if data.health.metadata_ok { "dot good" } else { "dot bad" })></span>
                                        <span class="label">"Metadata probe"</span>
                                        <span class="value">(if data.health.metadata_ok { "ok" } else { "failed" })</span>
                                    </div>
                                    <div class="health-item">
                                        <span class=(if data.health.metrics_ok { "dot good" } else { "dot bad" })></span>
                                        <span class="label">"Metric reconciliation"</span>
                                        <span class="value">(if data.health.metrics_ok { "clean" } else { "issues" })</span>
                                    </div>
                                    <div class="health-item">
                                        <span class="dot good"></span>
                                        <span class="label">"Workers"</span>
                                        <span class="value">(if data.health.workers_enabled { "enabled" } else { "disabled" })</span>
                                    </div>
                                    <div class="health-item">
                                        <span class=(if data.health.shutting_down { "dot bad" } else { "dot good" })></span>
                                        <span class="label">"Shutting down"</span>
                                        <span class="value">(if data.health.shutting_down { "yes" } else { "no" })</span>
                                    </div>
                                    <div class="health-item">
                                        <span class="dot good"></span>
                                        <span class="label">"Uptime"</span>
                                        <span class="value">(uptime.as_str())</span>
                                    </div>
                                </div>

                                if !data.health.warnings.is_empty() {
                                    <div class="alert alert-warn" role="status">
                                        (icon(Icon::Alert))
                                        <div class="alert-body">
                                            <p class="alert-title">"Health warnings"</p>
                                            <ul class="small">
                                                for warning in &data.health.warnings {
                                                    <li>(warning.as_str())</li>
                                                }
                                            </ul>
                                        </div>
                                    </div>
                                }

                                if !storage.issues.is_empty() {
                                    <div class="alert alert-warn" role="status">
                                        (icon(Icon::Alert))
                                        <div class="alert-body">
                                            <p class="alert-title">"Storage issues"</p>
                                            <ul class="small">
                                                for issue in &storage.issues {
                                                    <li>(issue.as_str())</li>
                                                }
                                            </ul>
                                        </div>
                                    </div>
                                }

                                <dl class="kv">
                                    <dt>"Version"</dt>
                                    <dd class="mono">(data.health.version.as_str())</dd>
                                    <dt>"Worker id"</dt>
                                    <dd class="mono">(data.health.worker_id.as_str())</dd>
                                    <dt>"Started"</dt>
                                    <dd>
                                        <time datetime=(format_rfc3339(data.health.started_at))>(format_ts(data.health.started_at))</time>
                                        " · "(started_ago.as_str())
                                    </dd>
                                    <dt>"Storage"</dt>
                                    <dd>
                                        "snapshot "(snapshot_text.as_str())
                                        " · WAL "(wal_text.as_str())
                                        " · "(storage.segments)" metric segment(s)"
                                        " · missing segments: "(missing_text.as_str())
                                    </dd>
                                    <dt>"Checks"</dt>
                                    <dd>
                                        "liveness "(if checks.liveness { "ok" } else { "failed" })
                                        " · metadata "(if checks.metadata { "ok" } else { "failed" })
                                        " · storage "(if checks.storage { "ok" } else { "failed" })
                                        " · metrics "(if checks.metrics { "ok" } else { "failed" })
                                        " · shutting down "(if checks.shutting_down { "yes" } else { "no" })
                                    </dd>
                                    <dt>"Reconciliation"</dt>
                                    <dd>
                                        (recon.scanned_files)" file(s) scanned · "(recon.valid_segments)" valid · "(recon.imported_orphans)" imported · "(recon.quarantined_files)" quarantined"
                                    </dd>
                                    <dt>"Storage config"</dt>
                                    <dd class="mono">
                                        "anchor stride "(data.stats.config.anchor_stride)" · change ring "(data.stats.config.change_ring)" · compression "(if data.stats.config.compress_metrics { "on" } else { "off" })
                                    </dd>
                                </dl>
                            </div>
                            <div class="card-foot">
                                <span>"Readiness, storage and metadata checks are live probes; startup reconciliation re-runs on restart."</span>
                                <a href="/jobs">(icon(Icon::Cpu))"Open jobs"</a>
                            </div>
                        </section>

                        if demo {
                            <section class="card" aria-labelledby="demo-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="demo-title">"Demo timeline shortcuts"</h2>
                                        <p class="card-desc">
                                            "The canonical scenario is loaded: four containers plus the checkout service, a failure at "
                                            (format_ts(demo_time(DEMO_DELETE_STEPS)))
                                            " and a restart at "
                                            (format_ts(demo_time(DEMO_RECREATE_STEPS)))
                                            "."
                                        </p>
                                    </div>
                                    <span class="badge badge-lime">"demo data"</span>
                                </div>
                                <div class="card-body">
                                    <div class="scenario-grid">
                                        for link in scenario {
                                            <a class="scenario-link" href=(link.href.as_str())>
                                                <span class="when">(link.detail.as_str())</span>
                                                <span class="what">(link.title.as_str())</span>
                                            </a>
                                        }
                                    </div>
                                    <p class="form-note">
                                        "Shortcuts pre-fill the query forms with the scenario's valid times. You can edit every field on the target page."
                                    </p>
                                </div>
                            </section>
                        } else if graph.entities == 0 {
                            <section class="card" aria-labelledby="empty-title">
                                <div class="card-body">
                                    <div class="empty">
                                        <span class="empty-icon">(icon(Icon::Database))</span>
                                        <h2 class="empty-title" id="empty-title">"The engine is running, but the graph is empty"</h2>
                                        <p class="empty-body">
                                            "Seed the demo topology to explore AS OF, DURING, DIFF, traverse, path, history and metrics views immediately, or POST your own batch from the write studio."
                                        </p>
                                        <div class="empty-actions">
                                            <form method="post" action="/write">
                                                <input type="hidden" name="action" value="seed">
                                                <input type="hidden" name="redirect" value="overview">
                                                <button class="btn btn-primary" type="submit">
                                                    (icon(Icon::Spark))
                                                    "Seed demo scenario"
                                                </button>
                                            </form>
                                            <a class="btn" href="/write">"Open write studio"</a>
                                        </div>
                                    </div>
                                </div>
                            </section>
                        } else {
                            <section class="card" aria-labelledby="custom-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="custom-title">"Your own topology"</h2>
                                        <p class="card-desc">"The demo shortcuts appear when the five demo containers are present. This engine holds different data; start from the query pages."</p>
                                    </div>
                                </div>
                                <div class="card-body">
                                    <div class="scenario-grid">
                                        <a class="scenario-link" href="/graph">
                                            <span class="when">"AS OF · DURING · DIFF"</span>
                                            <span class="what">"Open graph explorer"</span>
                                        </a>
                                        <a class="scenario-link" href="/changes">
                                            <span class="when">"commit log"</span>
                                            <span class="what">"Open change feed"</span>
                                        </a>
                                        <a class="scenario-link" href="/write">
                                            <span class="when">"POST /v1"</span>
                                            <span class="what">"Write studio"</span>
                                        </a>
                                    </div>
                                </div>
                            </section>
                        }
                    </div>

                    <div class="stack">
                        <section class="card" aria-labelledby="jobs-mini-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="jobs-mini-title">"Background jobs"</h2>
                                    <p class="card-desc">"Four periodic jobs run on a lease-backed scheduler."</p>
                                </div>
                                <a class="btn btn-sm btn-ghost" href="/jobs">"All jobs"(icon(Icon::ChevronRight))</a>
                            </div>
                            <div class="card-body">
                                <ul class="job-mini-list">
                                    for job in &data.jobs.jobs {
                                        let tone = job.last_status.as_deref().map(status_tone).unwrap_or("neutral");
                                        let dot = format!("dot is-{tone}");
                                        let last = job.last_status.as_deref().unwrap_or("no runs yet");
                                        let next = job.next_run_at.map(|ms| format_relative(ms.saturating_mul(1_000), now)).unwrap_or_else(|| "—".to_string());
                                        <li class="job-mini">
                                            <span class=(dot)></span>
                                            <span class="job-name">(job.name.as_str())</span>
                                            <span class="badge badge-neutral">(last)</span>
                                            <span class="job-next">"next "(next.as_str())</span>
                                        </li>
                                    }
                                </ul>
                            </div>
                        </section>

                        <section class="card" aria-labelledby="changes-mini-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="changes-mini-title">"Recent changes"</h2>
                                    <p class="card-desc">"First entries from the in-memory change ring (apply order). Open the full feed to page through or jump to latest."</p>
                                </div>
                                <a class="btn btn-sm btn-ghost" href="/changes">"Full feed"(icon(Icon::ChevronRight))</a>
                            </div>
                            <div class="card-body">
                                if data.changes.changes.is_empty() {
                                    <p class="table-note">
                                        if data.changes.gap {
                                            "The in-memory change ring is empty or was reset; older events are unavailable from the feed. Resync via AS OF and entity history."
                                        } else {
                                            "No changes recorded yet. The change ring is in-memory and resets on restart; write an event to populate it."
                                        }
                                    </p>
                                } else {
                                    <ul class="activity-list">
                                        for change in &data.changes.changes {
                                            <li class="activity-item">
                                                <span class="activity-seq">"#"(change.commit_seq)</span>
                                                <span class="badge badge-neutral">(change.kind.as_str())</span>
                                                <span class="mono">"id "(change.id)</span>
                                                if change.absent {
                                                    <span class="badge badge-coral">"absent"</span>
                                                }
                                                <span class="activity-time">(format_ts(change.ingested_at))</span>
                                            </li>
                                        }
                                    </ul>
                                    <p class="table-note">
                                        "next_cursor: "(data.changes.next_cursor)" · showing "(data.changes.count)" entries"
                                        if data.changes.has_more {
                                            " · more available"
                                        }
                                        if data.changes.gap {
                                            " · gap: older events may have been dropped"
                                        }
                                    </p>
                                }
                            </div>
                        </section>

                        <section class="card" aria-labelledby="quick-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="quick-title">"Query shortcuts"</h2>
                                    <p class="card-desc">"The five temporal queries and the write surface."</p>
                                </div>
                            </div>
                            <div class="card-body">
                                <ul class="link-list">
                                    <li><a href="/traverse">(icon(Icon::Route))"Traverse with a metric predicate"</a></li>
                                    <li><a href="/path">(icon(Icon::Flag))"Find a path by hops or metric cost"</a></li>
                                    <li><a href="/history">(icon(Icon::Clock))"Read an entity's version history"</a></li>
                                    <li><a href="/metrics">(icon(Icon::Chart))"Chart a relation metric series"</a></li>
                                    <li><a href="/api">(icon(Icon::Book))"API reference and capabilities"</a></li>
                                </ul>
                            </div>
                        </section>
                    </div>
                </div>
            }
            Err(error) => {
                backend_error(error: &error)
            }
        }
    })
}

// Catch-all page: unknown URLs resolve to NotFoundError, caught by the shell
// layout's error boundary so the branded 404 renders inside the console shell.
not_found!();
