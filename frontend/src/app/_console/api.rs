//! `/api` — API reference: backend connection, capabilities, endpoint table
//! and the operational caveats the console works around.
//!
//! The endpoint reference lists all 17 JSON endpoints and links each one to the
//! console page that consumes it. Swagger UI and the OpenAPI document are
//! linked from the connection card.

use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, page},
    view::{View, view},
};

use crate::client::models::{Capabilities, Health};
use crate::client::{ApiClient, ApiError, ConsoleState};
use crate::components::{backend_error, error_status, page_header};
use crate::ui::{Icon, PageMeta, icon};

struct Endpoint {
    method: &'static str,
    path: &'static str,
    purpose: &'static str,
    shortcut: Option<(&'static str, &'static str)>,
}

const ENDPOINTS: [Endpoint; 17] = [
    Endpoint {
        method: "GET",
        path: "/v1/health",
        purpose: "Health, version, commit_seq and startup metric reconciliation",
        shortcut: Some(("/", "Overview")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/stats",
        purpose: "Engine counters, config and watermarks",
        shortcut: Some(("/", "Overview")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/capabilities",
        purpose: "Static feature and API description",
        shortcut: Some(("/api", "This page")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/jobs",
        purpose: "Four job definitions and the recent runs",
        shortcut: Some(("/jobs", "Jobs")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/jobs/{name}",
        purpose: "One job definition plus its recent runs",
        shortcut: Some(("/jobs", "Jobs")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/jobs/{name}/run",
        purpose: "Queue a manual run (workers enabled) or execute it synchronously (workers disabled)",
        shortcut: Some(("/jobs", "Jobs")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/entities",
        purpose: "Batch entity upsert/delete events",
        shortcut: Some(("/write?tab=entities", "Write entities")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/relations",
        purpose: "Batch relation upsert/delete events",
        shortcut: Some(("/write?tab=relations", "Write relations")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/metrics",
        purpose: "Append point or columnar metric samples",
        shortcut: Some(("/write?tab=metrics", "Write metrics")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/graph/as-of",
        purpose: "Graph snapshot at valid time, optional belief tx and edge metrics",
        shortcut: Some(("/graph?mode=as-of", "Graph AS OF")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/graph/during",
        purpose: "Elements present at any point in a window, optional belief tx",
        shortcut: Some(("/graph?mode=during", "Graph DURING")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/graph/diff",
        purpose: "Structural and property diff between two instants at one belief tx",
        shortcut: Some(("/graph?mode=diff", "Graph DIFF")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/query/traverse",
        purpose: "Breadth-first traversal with optional metric predicate (requires a non-empty window)",
        shortcut: Some(("/traverse", "Traverse")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/query/path",
        purpose: "Cheapest path by hops or aggregated metric weight (metric weight requires a non-empty window)",
        shortcut: Some(("/path", "Path finder")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/entities/{kind}/{key}/history",
        purpose: "Resolved version intervals for one entity",
        shortcut: Some(("/history", "Entity history")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/relations/{id}/metrics",
        purpose: "Raw or stepped metric series with summary statistics",
        shortcut: Some(("/metrics", "Relation metrics")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/changes",
        purpose: "Incremental in-memory graph change feed",
        shortcut: Some(("/changes", "Change feed")),
    },
];

fn method_badge_class(method: &str) -> &'static str {
    if method.eq_ignore_ascii_case("POST") {
        "method post"
    } else if method.is_empty() {
        "method"
    } else {
        "method get"
    }
}

fn health_badge_class(health: &Health) -> &'static str {
    match health.status.as_str() {
        "ok" => "badge badge-ok",
        "degraded" => "badge badge-warn",
        _ => "badge badge-neutral",
    }
}

fn split_endpoint(raw: &str) -> (String, String) {
    match raw.trim().split_once(' ') {
        Some((method, path)) => (method.trim().to_string(), path.trim().to_string()),
        None => (String::new(), raw.trim().to_string()),
    }
}

async fn load_api(api: &ApiClient) -> Result<(Capabilities, Health), ApiError> {
    let (capabilities, health) = tokio::join!(api.capabilities(), api.health());
    match (capabilities, health) {
        (Ok(capabilities), Ok(health)) => Ok((capabilities, health)),
        (Err(error), _) => Err(error),
        (_, Err(error)) => Err(error),
    }
}

#[page(with(PageMeta::api()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let result = load_api(&state.api).await;
    let status = match &result {
        Ok(_) => StatusCode::OK,
        Err(error) => error_status(error),
    };
    let base_url = state.api.base_url().to_string();
    let swagger_url = state.api.swagger_url();
    let openapi_url = state.api.openapi_url();

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::api(),
            <a class="btn btn-ghost" href="/api">
                (icon(Icon::Refresh))
                "Reload"
            </a>
            <a class="btn" href=(swagger_url.as_str()) target="_blank" rel="noopener noreferrer">
                (icon(Icon::External))
                "Swagger UI"
            </a>
        )

        <div class="stack">
            match result {
                Ok((capabilities, health)) => {
                    let health_badge = health_badge_class(&health);
                    let write_endpoints: Vec<(String, String)> = capabilities
                        .write_endpoints
                        .iter()
                        .map(|raw| split_endpoint(raw))
                        .collect();
                    let read_endpoints: Vec<(String, String)> = capabilities
                        .read_endpoints
                        .iter()
                        .map(|raw| split_endpoint(raw))
                        .collect();

                    <div class="split-even">
                        <section class="card" aria-labelledby="api-connection-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="api-connection-title">"Backend connection"</h2>
                                    <p class="card-desc">"Every call is proxied server-side; the browser never talks to the backend cross-origin."</p>
                                </div>
                                <span class=(health_badge)>(health.status.as_str())</span>
                            </div>
                            <div class="card-body">
                                <dl class="kv">
                                    <dt>"Backend base URL"</dt>
                                    <dd class="mono">(base_url.as_str())</dd>
                                    <dt>"Version"</dt>
                                    <dd class="mono">(health.version.as_str())</dd>
                                    <dt>"Worker"</dt>
                                    <dd class="mono">(health.worker_id.as_str())</dd>
                                    <dt>"Commit seq"</dt>
                                    <dd>
                                        (health.commit_seq)
                                        " · workers "(if health.workers_enabled { "enabled" } else { "disabled" })
                                    </dd>
                                    <dt>"Swagger UI"</dt>
                                    <dd>
                                        <a class="btn btn-sm btn-primary" href=(swagger_url.as_str()) target="_blank" rel="noopener noreferrer">
                                            (icon(Icon::External))
                                            "Open Swagger UI"
                                        </a>
                                    </dd>
                                    <dt>"OpenAPI JSON"</dt>
                                    <dd>
                                        <div class="stack-sm">
                                            <div class="row wrap">
                                                <a class="btn btn-sm" href=(openapi_url.as_str()) target="_blank" rel="noopener noreferrer">
                                                    (icon(Icon::External))
                                                    "Open OpenAPI JSON"
                                                </a>
                                            </div>
                                            <div class="code-block">
                                                <button class="copy-button" type="button" data-copy="true">"Copy"</button>
                                                <pre><code>(openapi_url.as_str())</code></pre>
                                            </div>
                                        </div>
                                    </dd>
                                </dl>
                                if !health.warnings.is_empty() {
                                    <div class="alert alert-warn" role="status">
                                        (icon(Icon::Alert))
                                        <div class="alert-body">
                                            <p class="alert-title">"Backend health warnings"</p>
                                            <ul class="small">
                                                for warning in &health.warnings {
                                                    <li>(warning.as_str())</li>
                                                }
                                            </ul>
                                        </div>
                                    </div>
                                }
                            </div>
                        </section>

                        <section class="card" aria-labelledby="api-capabilities-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="api-capabilities-title">"Capabilities"</h2>
                                    <p class="card-desc">"Static description from GET /v1/capabilities. Its read list omits jobs and docs endpoints that still exist."</p>
                                </div>
                                <span class="badge badge-info">"GET /v1/capabilities"</span>
                            </div>
                            <div class="card-body">
                                <dl class="kv">
                                    <dt>"Engine"</dt>
                                    <dd class="mono">(capabilities.engine.as_str())</dd>
                                    <dt>"Version"</dt>
                                    <dd class="mono">(capabilities.version.as_str())</dd>
                                    <dt>"Time unit"</dt>
                                    <dd class="mono">(capabilities.time_unit.as_str())</dd>
                                    <dt>"Bitemporal"</dt>
                                    <dd>
                                        if capabilities.bitemporal {
                                            <span class="badge badge-ok">"true"</span>
                                        } else {
                                            <span class="badge badge-neutral">"false"</span>
                                        }
                                        <span class="subtle xsmall">" topology: valid + transaction time; metrics: valid-time only"</span>
                                    </dd>
                                    <dt>"Interval semantics"</dt>
                                    <dd class="mono">(capabilities.interval_semantics.as_str())</dd>
                                    <dt>"Queries"</dt>
                                    <dd>
                                        <div class="chip-row">
                                            if capabilities.queries.is_empty() {
                                                <span class="subtle xsmall">"none reported"</span>
                                            } else {
                                                for query in &capabilities.queries {
                                                    <span class="badge badge-info">(query.as_str())</span>
                                                }
                                            }
                                        </div>
                                    </dd>
                                    <dt>"Write endpoints"</dt>
                                    <dd>
                                        if write_endpoints.is_empty() {
                                            <span class="subtle xsmall">"none reported"</span>
                                        } else {
                                            <ul class="endpoint-list">
                                                for (method, path) in &write_endpoints {
                                                    <li class="endpoint">
                                                        if !method.is_empty() {
                                                            <span class=(method_badge_class(method.as_str()))>(method.as_str())</span>
                                                        }
                                                        <span class="endpoint-path">(path.as_str())</span>
                                                    </li>
                                                }
                                            </ul>
                                        }
                                    </dd>
                                    <dt>"Read endpoints"</dt>
                                    <dd>
                                        if read_endpoints.is_empty() {
                                            <span class="subtle xsmall">"none reported"</span>
                                        } else {
                                            <ul class="endpoint-list">
                                                for (method, path) in &read_endpoints {
                                                    <li class="endpoint">
                                                        if !method.is_empty() {
                                                            <span class=(method_badge_class(method.as_str()))>(method.as_str())</span>
                                                        }
                                                        <span class="endpoint-path">(path.as_str())</span>
                                                    </li>
                                                }
                                            </ul>
                                        }
                                    </dd>
                                    <dt>"Notes"</dt>
                                    <dd>
                                        if capabilities.notes.is_empty() {
                                            <span class="subtle xsmall">"no notes reported"</span>
                                        } else {
                                            <ul class="small">
                                                for note in &capabilities.notes {
                                                    <li>(note.as_str())</li>
                                                }
                                            </ul>
                                        }
                                    </dd>
                                </dl>
                            </div>
                        </section>
                    </div>

                    <section class="card" aria-labelledby="api-endpoints-title">
                        <div class="card-head">
                            <div class="card-head-text">
                                <h2 class="card-title" id="api-endpoints-title">"Endpoint reference"</h2>
                                <p class="card-desc">"All 17 JSON endpoints, with the console page that consumes each one. Swagger UI also documents GET /swagger/ and GET /api-doc/openapi.json."</p>
                            </div>
                            <span class="badge badge-neutral">"17 endpoints"</span>
                        </div>
                        <div class="card-body">
                            <div class="table-region" role="region" aria-label="Endpoint reference table" tabindex="0">
                                <table class="data-table">
                                    <caption>"NetChronicle JSON endpoints. The console shortcut column opens the page that uses the endpoint."</caption>
                                    <thead>
                                        <tr>
                                            <th scope="col">"Method"</th>
                                            <th scope="col">"Path"</th>
                                            <th scope="col">"Purpose"</th>
                                            <th scope="col">"Console shortcut"</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        for endpoint in &ENDPOINTS {
                                            let badge = method_badge_class(endpoint.method);
                                            <tr>
                                                <td><span class=(badge)>(endpoint.method)</span></td>
                                                <th scope="row" class="mono"><code class="endpoint-path">(endpoint.path)</code></th>
                                                <td>(endpoint.purpose)</td>
                                                <td>
                                                    if let Some((href, label)) = endpoint.shortcut {
                                                        <a class="btn btn-sm btn-ghost" href=(href)>(label)</a>
                                                    } else {
                                                        <span class="subtle xsmall">"—"</span>
                                                    }
                                                </td>
                                            </tr>
                                        }
                                    </tbody>
                                </table>
                            </div>
                            <p class="form-note">
                                "All 17 JSON endpoints are unauthenticated and send no CORS headers; the browser calls only this console, which proxies each request server-side. OpenAPI 3.1 lacks component schemas, so Swagger's Try it out is the fastest request/response reference."
                            </p>
                        </div>
                    </section>

                    <section class="card" aria-labelledby="api-design-notes-title">
                        <div class="card-head">
                            <div class="card-head-text">
                                <h2 class="card-title" id="api-design-notes-title">"Design notes and known caveats"</h2>
                                <p class="card-desc">"Operational semantics and contract notes for the console's backend calls."</p>
                            </div>
                            <span class="badge badge-neutral">"Contract notes"</span>
                        </div>
                        <div class="card-body">
                            <dl class="kv">
                                <dt>"No CORS"</dt>
                                <dd>"The backend sends no CORS headers and answers OPTIONS with 405. The browser never calls it directly; this console proxies every request server-side through its Rust HTTP client."</dd>
                                <dt>"Job timestamps"</dt>
                                <dd>"Job timestamps (last_run_at, next_run_at, queued_at, started_at, finished_at) are epoch milliseconds, while every other API timestamp is epoch microseconds. The jobs page formats them with format_ts_ms and multiplies by 1000 before format_relative."</dd>
                                <dt>"Single writer & manual jobs"</dt>
                                <dd>"Only one netchronicle serve process may own a data directory; a second instance fails on data.lock with the owner PID. With workers enabled, manual runs are queued and polled; with --no-workers, POST /v1/jobs/{name}/run executes synchronously and returns the terminal status, while periodic jobs do not fire. Graceful shutdown stops claiming new runs and drains in-flight jobs before the final flush/checkpoint."</dd>
                                <dt>"Metrics overlay"</dt>
                                <dd>"metrics=true on GET /v1/graph/as-of is silently ignored unless both from and to are supplied; overlay keys are limited to .avg, .max and .p99. Use GET /v1/relations/{id}/metrics for raw or stepped series and the full summary."</dd>
                                <dt>"Change feed cursor and gaps"</dt>
                                <dd>"GET /v1/changes walks an in-memory ring of live commits (metrics ingestion is not included). Pass the opaque cursor from next_cursor — commit_seq after a whole commit, or commit_seq.event_index inside one — with limit; has_more marks another page. gap=true plus oldest_cursor means events after your cursor may have been dropped by ring overflow or a backend restart (the ring is not rebuilt from WAL): resume from oldest_cursor when present, or resync via AS OF/history and continue from health.commit_seq."</dd>
                                <dt>"Writes and metrics"</dt>
                                <dd>"Entity and relation writes are not idempotent (retries append versions) and upserts replace the whole props map; props must be flat scalars. Metric ACK means buffered, not durable until metrics.flush or graceful shutdown; unknown relation identities are skipped and counted in skipped_unknown_relations."</dd>
                                <dt>"Metric windows"</dt>
                                <dd>"POST /v1/query/path with weight=metric and POST /v1/query/traverse with a metric predicate require a non-empty window (from < to); missing windows are rejected with 400 rather than falling back to hop weighting. Metric PATH treats missing samples or an absent series as cost 1.0 and clamps negative aggregates to 0.0, and always reports hops == edges.length with nodes.length == hops + 1. In TRAVERSE, edges without samples never pass the predicate."</dd>
                                <dt>"Topology tx and metric time"</dt>
                                <dd>"AS OF, DURING, DIFF, history, TRAVERSE and PATH accept tx to select the topology belief commit; DIFF applies the same tx to both t1 and t2 snapshots and endpoint-liveness checks. Metric samples carry valid time (ts) only and are latest-wins — they have no commit_seq or transaction time. tx filters which nodes and edges exist, but metric overlays (as_of?metrics=true), TRAVERSE predicates and PATH weights always aggregate every sample currently stored in the requested window, regardless of tx; /v1/relations/{id}/metrics has no tx parameter."</dd>
                                <dt>"DURING and history"</dt>
                                <dd>"DURING returns each element's earliest positive-length interval overlapping [from, to), not clipped to the window, resolved at the chosen tx (versions, effective intervals, endpoint lifetimes and props). For relations the reported interval is the effective existence interval: the relation version intersected with both endpoint lifetimes, so edges whose endpoints are dead throughout the window are omitted. DIFF applies one tx to both snapshots. History lists positive-length resolved intervals with explicit absence markers; zero-length versions from same-valid_from corrections are omitted, so AS OF, DURING and history agree on the latest committed correction at the same tx. Use AS OF at the window end for end-state queries."</dd>
                                <dt>"Retention (retention.gc)"</dt>
                                <dd>"With the default 7-day retention, retention.gc deletes old metric segments; fixed-date 2024 demo fixtures lose their series. Run the backend with NC_RETENTION_DAYS=0 for demo or fixture data, and avoid manually running retention.gc against it."</dd>
                            </dl>
                        </div>
                    </section>
                }
                Err(error) => {
                    backend_error(error: &error)
                }
            }
        </div>
    })
}
