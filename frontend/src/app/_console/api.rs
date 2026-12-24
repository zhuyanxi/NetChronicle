//! `/api` — API reference: backend connection, capabilities, endpoint table
//! and the operational caveats the console works around.
//!
//! The endpoint reference lists all 26 JSON endpoints and links each one to the
//! console page that consumes it. Authentication, CORS and resource limits are
//! derived from the live `GET /v1/health` payload (`security` and `limits`),
//! never from a static "unauthenticated / no CORS" assumption. Swagger UI and
//! the OpenAPI document are linked from the connection card.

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
use crate::util::props::format_bytes;

struct Endpoint {
    method: &'static str,
    path: &'static str,
    purpose: &'static str,
    shortcut: Option<(&'static str, &'static str)>,
}

const ENDPOINTS: [Endpoint; 26] = [
    Endpoint {
        method: "GET",
        path: "/v1/health",
        purpose: "Full health payload: liveness, readiness, storage checks, security mode and limits (always 200)",
        shortcut: Some(("/", "Overview")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/health/live",
        purpose: "Liveness probe: process alive, uptime and shutdown state (always public)",
        shortcut: Some(("/", "Overview")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/health/ready",
        purpose: "Readiness probe: full health payload; 503 until metadata, storage, metrics and shutdown checks pass",
        shortcut: Some(("/api", "This page")),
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
    Endpoint {
        method: "GET",
        path: "/v1/analysis/apps",
        purpose: "Applications that have sealed load-test runs",
        shortcut: Some(("/analysis", "Release comparison")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/analysis/runs",
        purpose: "Sealed runs of one application, paged",
        shortcut: Some(("/analysis", "Release comparison")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/analysis/runs",
        purpose: "Seal a run-input package; idempotent for equal content",
        shortcut: Some(("/analysis/import", "Import a run")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/analysis/imports/k6-prometheus",
        purpose: "Import a k6 summary with Prometheus service-graph exports",
        shortcut: Some(("/analysis/import", "Import a run")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/analysis/reports",
        purpose: "Comparison reports of one application, paged",
        shortcut: Some(("/analysis", "Release comparison")),
    },
    Endpoint {
        method: "POST",
        path: "/v1/analysis/reports",
        purpose: "Compare two sealed runs and store the report",
        shortcut: Some(("/analysis", "Release comparison")),
    },
    Endpoint {
        method: "GET",
        path: "/v1/analysis/reports/{workspace}/{app}/{report_id}",
        purpose: "One report as sealed JSON or Markdown",
        shortcut: Some(("/analysis", "Release comparison")),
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

/// One-line authentication + CORS mode summary derived from `health.security`.
fn security_note(health: &Health) -> String {
    let security = &health.security;
    let auth = if security.bearer_token_required {
        "Bearer authentication is enabled: every JSON endpoint except GET /v1/health, GET /v1/health/live and GET /v1/health/ready requires Authorization: Bearer <token>; GET /metrics requires it too. The console attaches its server-side NC_API_TOKEN to every backend call, and the token is never rendered into this page, URLs, logs or browser code."
    } else {
        "Bearer authentication is disabled: the backend reports bearer_token_required=false (NC_API_TOKEN is unset), so the JSON endpoints are open on the configured bind address. Set NC_API_TOKEN on both the backend and console to require a token."
    };
    let browser_token = if security.bearer_token_required {
        "Direct browser clients must supply their own bearer token; the console never puts its token in the browser."
    } else {
        "Bearer auth is off, so direct browser clients need no token; the console never puts its token in the browser."
    };
    let cors = if security.cors_enabled {
        let origins = if security.cors_origins.is_empty() {
            " the configured origins (none listed)".to_string()
        } else {
            format!(": {}", security.cors_origins.join(", "))
        };
        format!(
            "CORS is enabled for{origins}. Allowed preflight OPTIONS returns 204 before auth/limits; an unlisted Origin gets 403 cors_origin_denied. {browser_token}"
        )
    } else if security.bearer_token_required {
        "CORS is disabled: no Access-Control-Allow-Origin headers and no preflight handling. OPTIONS runs through the normal middleware: a missing bearer token gets 401 (after any rate/concurrency gate); a valid token then reaches the route's usual 405. The browser calls only this console, which proxies every request server-side.".to_string()
    } else {
        "CORS is disabled: the backend sends no Access-Control-Allow-Origin headers and no preflight handling; OPTIONS to a known API route returns 405. The browser calls only this console, which proxies every request server-side.".to_string()
    };
    format!(
        "{auth} {cors} The OpenAPI 3.1 document carries typed component schemas for the core requests, responses and the shared ErrorEnvelope (required fields, enums, pagination and error statuses), so /api-doc/openapi.json is the request/response reference. Swagger Try it out is usable when auth is off; with NC_API_TOKEN set it has no security scheme to attach the bearer header, so use curl or your HTTP client."
    )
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
    let health_url = format!("{base_url}/v1/health");
    let live_url = format!("{base_url}/v1/health/live");
    let ready_url = format!("{base_url}/v1/health/ready");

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
                    let job_endpoints: Vec<(String, String)> = capabilities
                        .job_endpoints
                        .iter()
                        .map(|raw| split_endpoint(raw))
                        .collect();
                    let docs_endpoints: Vec<(String, String)> = capabilities
                        .docs_endpoints
                        .iter()
                        .map(|raw| split_endpoint(raw))
                        .collect();
                    let security = &health.security;
                    let limits = &health.limits;
                    let auth_badge = if security.bearer_token_required {
                        "badge badge-warn"
                    } else {
                        "badge badge-neutral"
                    };
                    let auth_label = if security.bearer_token_required {
                        "bearer token required"
                    } else {
                        "bearer auth disabled"
                    };
                    let cors_badge = if security.cors_enabled {
                        "badge badge-warn"
                    } else {
                        "badge badge-neutral"
                    };
                    let cors_label = if security.cors_enabled {
                        "CORS enabled"
                    } else {
                        "CORS disabled"
                    };
                    let cors_summary = if !security.cors_enabled {
                        if security.bearer_token_required {
                            "Disabled — no Access-Control-Allow-Origin headers or preflight; OPTIONS follows middleware (401 if the bearer token is missing, otherwise 405)."
                                .to_string()
                        } else {
                            "Disabled — no Access-Control-Allow-Origin headers or preflight; OPTIONS on known API routes returns 405."
                                .to_string()
                        }
                    } else if security.cors_origins.is_empty() {
                        "Enabled (no origins listed).".to_string()
                    } else {
                        format!("Enabled for: {}", security.cors_origins.join(", "))
                    };
                    let cors_origins_text = security.cors_origins.join(", ");
                    let console_auth = if state.api.auth_configured() {
                        "configured (server-side)"
                    } else {
                        "not configured"
                    };
                    let timeout_text = if limits.request_timeout_ms == 0 {
                        "disabled (NC_REQUEST_TIMEOUT_MS=0)".to_string()
                    } else {
                        format!("{} ms", limits.request_timeout_ms)
                    };
                    let rate_text = if limits.rate_limit_rps == 0 {
                        "disabled (NC_RATE_LIMIT_RPS=0)".to_string()
                    } else {
                        format!(
                            "{} requests/s · burst {}",
                            limits.rate_limit_rps, limits.rate_limit_burst
                        )
                    };
                    let inflight_text = if limits.max_in_flight == 0 {
                        "unlimited (NC_MAX_IN_FLIGHT=0)".to_string()
                    } else {
                        limits.max_in_flight.to_string()
                    };
                    let security_summary = security_note(&health);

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
                                    <dt>"Liveness"</dt>
                                    <dd>
                                        <span class=(if health.is_live() { "badge badge-ok" } else { "badge badge-err" })>
                                            (if health.is_live() { "live" } else { "not live" })
                                        </span>
                                        <span class="subtle xsmall">" GET /v1/health/live"</span>
                                    </dd>
                                    <dt>"Readiness"</dt>
                                    <dd>
                                        <span class=(if health.is_ready() { "badge badge-ok" } else { "badge badge-warn" })>
                                            (if health.is_ready() { "ready" } else { "not ready" })
                                        </span>
                                        <span class="subtle xsmall">" GET /v1/health/ready"</span>
                                    </dd>
                                    <dt>"Storage check"</dt>
                                    <dd>
                                        <span class=(if health.storage_ok { "badge badge-ok" } else { "badge badge-err" })>
                                            (if health.storage_ok { "ok" } else { "failed" })
                                        </span>
                                        if health.shutting_down {
                                            <span class="badge badge-warn">"shutting down"</span>
                                        }
                                    </dd>
                                    <dt>"Auth / CORS"</dt>
                                    <dd>
                                        <span class=(auth_badge)>(auth_label)</span>
                                        " · "
                                        <span class=(cors_badge)>(cors_label)</span>
                                    </dd>
                                    <dt>"Health probes"</dt>
                                    <dd>
                                        <div class="row wrap">
                                            <a class="btn btn-sm btn-ghost" href=(live_url.as_str()) target="_blank" rel="noopener noreferrer">"/v1/health/live"</a>
                                            <a class="btn btn-sm btn-ghost" href=(ready_url.as_str()) target="_blank" rel="noopener noreferrer">"/v1/health/ready"</a>
                                            <a class="btn btn-sm btn-ghost" href=(health_url.as_str()) target="_blank" rel="noopener noreferrer">"/v1/health"</a>
                                        </div>
                                        <span class="subtle xsmall">"Always public; readiness returns 503 until the checks pass."</span>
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
                                    <p class="card-desc">"Static description from GET /v1/capabilities: write, read, job and docs endpoint groups around the 26 JSON operations."</p>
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
                                    <dt>"Job endpoints"</dt>
                                    <dd>
                                        if job_endpoints.is_empty() {
                                            <span class="subtle xsmall">"none reported"</span>
                                        } else {
                                            <ul class="endpoint-list">
                                                for (method, path) in &job_endpoints {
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
                                    <dt>"Docs endpoints"</dt>
                                    <dd>
                                        if docs_endpoints.is_empty() {
                                            <span class="subtle xsmall">"none reported"</span>
                                        } else {
                                            <ul class="endpoint-list">
                                                for (method, path) in &docs_endpoints {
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

                    <section class="card" aria-labelledby="api-security-title">
                        <div class="card-head">
                            <div class="card-head-text">
                                <h2 class="card-title" id="api-security-title">"Security and limits"</h2>
                                <p class="card-desc">"Live authentication, CORS and resource limits reported by GET /v1/health — derived from the running backend, not a static assumption."</p>
                            </div>
                            <span class="badge badge-neutral">"GET /v1/health"</span>
                        </div>
                        <div class="card-body">
                            <dl class="kv">
                                <dt>"Backend authentication"</dt>
                                <dd>
                                    <span class=(auth_badge)>(auth_label)</span>
                                    if security.bearer_token_required {
                                        " The backend requires "<code>"Authorization: Bearer <token>"</code>" on every JSON endpoint (and /metrics) except GET /v1/health, GET /v1/health/live and GET /v1/health/ready. The console attaches its server-side NC_API_TOKEN; the token is never rendered into this page, URLs, logs or browser code."
                                    } else {
                                        " The backend reports bearer_token_required=false (NC_API_TOKEN is unset), so its JSON endpoints are open on the configured bind address. Set the same NC_API_TOKEN on both the backend and console to require a token."
                                    }
                                </dd>
                                <dt>"Console credential"</dt>
                                <dd>
                                    <span class="badge badge-neutral">(console_auth)</span>
                                    if state.api.auth_configured() {
                                        " NC_API_TOKEN is configured in the console process environment; it is sent only server-side as Authorization: Bearer and never exposed to the browser."
                                    } else {
                                        " No token is configured for console → backend calls. Set NC_API_TOKEN in the console process environment when the backend requires one."
                                    }
                                </dd>
                                <dt>"CORS"</dt>
                                <dd>
                                    <span class=(cors_badge)>(cors_label)</span>
                                    " "(cors_summary.as_str())
                                    if security.cors_enabled {
                                        if security.bearer_token_required {
                                            " Allowed preflights return 204 before auth/limits; unlisted origins get 403 cors_origin_denied. Direct browser clients must use their own bearer token; the console never puts its token in the browser."
                                        } else {
                                            " Allowed preflights return 204 before auth/limits; unlisted origins get 403 cors_origin_denied. Bearer auth is off, so direct browser clients need no token; the console never puts its token in the browser."
                                        }
                                    } else if security.bearer_token_required {
                                        " No Access-Control-Allow-Origin headers and no preflight handling: OPTIONS runs through normal middleware (401 if the bearer token is missing, else the route's 405). The browser calls only this console, which proxies every request server-side."
                                    } else {
                                        " No Access-Control-Allow-Origin headers and no preflight handling; OPTIONS on known API routes returns 405. The browser calls only this console, which proxies every request server-side."
                                    }
                                </dd>
                                <dt>"Request body limit"</dt>
                                <dd>
                                    (format_bytes(limits.max_body_bytes))" · "(limits.max_body_bytes)" bytes · NC_MAX_BODY_BYTES"
                                </dd>
                                <dt>"Request timeout"</dt>
                                <dd>(timeout_text.as_str())" · NC_REQUEST_TIMEOUT_MS"</dd>
                                <dt>"Rate limit"</dt>
                                <dd>(rate_text.as_str())</dd>
                                <dt>"Max in flight"</dt>
                                <dd>(inflight_text.as_str())</dd>
                                <dt>"Health probes"</dt>
                                <dd>
                                    "GET /v1/health/live = "(if health.is_live() { "ok" } else { "failed" })
                                    " · GET /v1/health/ready = "(if health.is_ready() { "ready" } else { "not ready" })
                                    " · storage check = "(if health.storage_ok { "ok" } else { "failed" })
                                    " — always public and exempt from auth, rate limiting and concurrency gates."
                                </dd>
                                <dt>"Prometheus metrics"</dt>
                                <dd>
                                    "Prometheus scrape: GET /metrics returns the text exposition format (not JSON, so it is not one of the 26 JSON endpoints). It is protected by the same bearer token when one is configured; GET /swagger* and GET /api-doc/openapi.json stay public. Every backend response carries x-request-id."
                                </dd>
                            </dl>
                        </div>
                    </section>

                    <section class="card" aria-labelledby="api-endpoints-title">
                        <div class="card-head">
                            <div class="card-head-text">
                                <h2 class="card-title" id="api-endpoints-title">"Endpoint reference"</h2>
                                <p class="card-desc">"All 26 JSON endpoints, with a console page or operator link for each (the two health probes have no console page; scripts/stack.sh polls /v1/health/ready). GET /metrics is Prometheus text and is documented in Security and limits; Swagger UI also documents GET /swagger/ and GET /api-doc/openapi.json."</p>
                            </div>
                            <span class="badge badge-neutral">"26 endpoints"</span>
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
                                (security_summary.as_str())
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
                                <dt>"Authentication and CORS"</dt>
                                <dd>
                                    if health.security.bearer_token_required {
                                        "Bearer authentication is enabled on the backend. The console reads NC_API_TOKEN from its own process environment and sends it server-side as Authorization: Bearer; the token is never rendered into HTML, logs, errors or URLs. The browser never needs the token."
                                    } else {
                                        "Bearer authentication is disabled on the backend (bearer_token_required=false; NC_API_TOKEN is unset). Set the same NC_API_TOKEN on both the backend and the console to require one; console calls then carry it server-side."
                                    }
                                    if health.security.cors_enabled {
                                        if cors_origins_text.is_empty() {
                                            " CORS is enabled for the configured origins; allowed preflights return 204 before auth/limits and unlisted origins get 403 cors_origin_denied. "
                                        } else {
                                            " CORS is enabled for "(cors_origins_text.as_str())" — allowed preflights return 204 before auth/limits and unlisted origins get 403 cors_origin_denied. "
                                        }
                                        if health.security.bearer_token_required {
                                            "Direct browser clients must supply their own bearer token; the console never puts its token in the browser."
                                        } else {
                                            "Bearer auth is off, so direct browser clients need no token; the console never puts its token in the browser."
                                        }
                                    } else if health.security.bearer_token_required {
                                        " CORS is disabled: no Access-Control-Allow-Origin headers or preflight handling; unauthenticated OPTIONS gets 401 and a valid token then follows the route's usual 405. The browser calls only this console, which proxies every request server-side."
                                    } else {
                                        " CORS is disabled: no Access-Control-Allow-Origin headers or preflight handling; OPTIONS on known API routes returns 405. The browser calls only this console, which proxies every request server-side."
                                    }
                                </dd>
                                <dt>"Request ids, Retry-After and limits"</dt>
                                <dd>
                                    "Every backend response carries x-request-id; the console error panel shows it when present. 401 unauthorized/invalid_token also sends WWW-Authenticate: Bearer; 429 rate_limited carries Retry-After (seconds) plus X-RateLimit-Limit/Remaining, and 503 overloaded carries Retry-After: 1 (X-RateLimit-* only when rate limiting is also enabled). 408 request_timeout and 503 unavailable carry no Retry-After. The console shows the Retry-After delay when present and never retries automatically. A console-side connect/request timeout (NC_API_CONNECT_TIMEOUT_MS / NC_API_TIMEOUT_MS) renders as 504; a refused connection stays 502. Rate limiting and concurrency are opt-in; the body ceiling and backend request deadline are reported under Security and limits."
                                </dd>
                                <dt>"Job timestamps"</dt>
                                <dd>"Job timestamps (last_run_at, next_run_at, queued_at, started_at, finished_at) are epoch milliseconds, while every other API timestamp is epoch microseconds. The jobs page formats them with format_ts_ms and multiplies by 1000 before format_relative."</dd>
                                <dt>"Single writer & manual jobs"</dt>
                                <dd>"Only one netchronicle serve process may own a data directory; a second instance fails on data.lock with the owner PID. With workers enabled, manual runs are queued and polled; with --no-workers, POST /v1/jobs/{name}/run executes synchronously and returns the terminal status, while periodic jobs do not fire. Graceful shutdown stops claiming new runs and drains in-flight jobs before the final flush/checkpoint."</dd>
                                <dt>"Metrics overlay"</dt>
                                <dd>"metrics=true on GET /v1/graph/as-of requires both from and to with from < to; missing, incomplete or inverted windows are 400 invalid_argument (the graph form pre-validates and fetches the snapshot without an overlay when a bound is missing). Overlay keys are limited to .avg, .max and .p99. Use GET /v1/relations/{id}/metrics for raw or stepped series and the full summary."</dd>
                                <dt>"Change feed cursor and gaps"</dt>
                                <dd>"GET /v1/changes walks an in-memory ring of live commits (metrics ingestion is not included). Pass the opaque cursor from next_cursor — commit_seq after a whole commit, or commit_seq.event_index inside one — with limit; has_more marks another page. gap=true plus oldest_cursor means events after your cursor may have been dropped by ring overflow or a backend restart (the ring is not rebuilt from WAL): resume from oldest_cursor when present, or resync via AS OF/history and continue from health.commit_seq."</dd>
                                <dt>"Writes and metrics"</dt>
                                <dd>"Entity and relation writes are not idempotent (retries append versions) and upserts replace the whole props map; props must be flat scalars. Metric ACK means buffered, not durable until metrics.flush or graceful shutdown; unknown relation identities are skipped and counted in skipped_unknown_relations."</dd>
                                <dt>"Metric windows"</dt>
                                <dd>"POST /v1/query/path with weight=metric and POST /v1/query/traverse with a metric predicate require a non-empty window (from < to); missing windows are rejected with 400 rather than falling back to hop weighting. GET /v1/graph/as-of?metrics=true also requires both from and to with from < to; from/to must be supplied together, and any provided window is validated. Metric PATH treats missing samples or an absent series as cost 1.0 and clamps negative aggregates to 0.0, and always reports hops == edges.length with nodes.length == hops + 1. In TRAVERSE, edges without samples never pass the predicate."</dd>
                                <dt>"Query pagination and ordering"</dt>
                                <dd>"Results are deterministic: AS OF, DURING and DIFF return nodes (or node deltas) sorted by id, then edges (or edge deltas) sorted by id; TRAVERSE returns visited nodes in BFS order (starts in request order, adjacency by relation id); history is valid-time order; PATH ties break by relation id. limit caps one page of the primary row stream: combined nodes+edges for graph-shaped results, visited nodes for TRAVERSE, versions for history, delta rows for DIFF. Response metadata is cursor/next_cursor (an opaque non-negative offset token), offset/next_offset, limit, total, count and has_more; truncated is a legacy alias of has_more and is true only when another row exists (an exact-fit page is never truncated). A page cut inside nodes carries no edges, and edges only reference nodes returned on that or an earlier page; follow next_cursor until has_more=false to traverse every row exactly once. TRAVERSE unique starts count toward limit and exceeding it is 400 invalid_argument. PATH is one deterministic route, not paginated. limit is clamped to 1..=100000 (0 becomes 1)."</dd>
                                <dt>"Errors and validation"</dt>
                                <dd>"Every non-2xx JSON API response is JSON {error:{code,message}} — including malformed JSON, missing query/path parameters, wrong content type, oversized bodies and wrong methods. The only exception is GET /v1/health/ready → 503, which returns the full health payload with status:\"not_ready\" and ready:false (not an ErrorEnvelope); Swagger UI redirects and static assets are outside the JSON contract. Status/codes: 400 invalid_argument, 401 unauthorized or invalid_token, 403 cors_origin_denied, 404 not_found or route_not_found, 405 method_not_allowed, 408 request_timeout, 413 payload_too_large, 415 unsupported_media_type, 422 invalid_body, 429 rate_limited, 500 internal, 503 unavailable or overloaded. Malformed JSON syntax is 400 invalid_argument; syntactically valid JSON with a wrong type or missing field is 422 invalid_body; missing/wrong Content-Type is 415. as_of?metrics=true requires both from and to with from < to; traverse/path/history/metrics windows require from < to; metric step must be non-negative. TRAVERSE starts and PATH src/dst must exist at the requested at/tx or the request is 404 not_found. Unknown query parameters and unknown JSON fields are ignored for forward compatibility; invalid known enum values or parameters are 400. 401/403 mean authentication/authorization (or a CORS origin) was refused; 408/429/503 are retryable (only 429 rate_limited and 503 overloaded carry Retry-After; see Security and limits)."</dd>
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
