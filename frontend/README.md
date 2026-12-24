# NetChronicle Console

A server-rendered **Topcoat v0.12.1** frontend for the NetChronicle temporal property graph database.

The console is a separate Rust application in this directory. It calls the NetChronicle HTTP API
**server-side** as a BFF (the browser never receives the backend token; backend CORS is disabled
by default and is not needed by the console) and renders every view as HTML; a small
progressive-enhancement script adds graph pan/zoom, chart hover readouts, dialogs, validation
feedback and copy buttons. All pages are plain URLs, so every view is shareable, reloadable and
testable with HTTP.

This console is the full interactive UI. The separate [website/](../website/README.md) is a
pure-static docs/explainer site (no API calls), and the API-only smoke fixture lives in
[examples/](../examples/README.md); the console's canonical seed and tests are not shared with it.

![Operations overview](docs/screenshots/home-light.png)

## What it does

| Page | Route | What you can do | Backend endpoints |
|---|---|---|---|
| **Overview** | `/` | Engine health (liveness, readiness, storage check and issues), startup reconciliation, storage counters, demo-timeline shortcuts, job and change previews | `GET /v1/health`, `/v1/stats`, `/v1/jobs`, `/v1/changes`, `/v1/graph/as-of` |
| **Graph explorer** | `/graph` | **AS OF** snapshot with optional belief `tx` and edge metric overlay; **DURING** window (earliest positive-length overlap, endpoint-lifetime-aware for edges, optional belief `tx`); **DIFF** with optional `tx` applied to both snapshots and added/removed/changed nodes and edges; server-side pager (combined node+edge pages); SVG graph + complete tables | `GET /v1/graph/as-of`, `/v1/graph/during`, `/v1/graph/diff` |
| **Traverse** | `/traverse` | Breadth-first walk from a start entity with direction, depth, relation types and an optional metric predicate (`avg(rps) >= 180`, over a non-empty window); detailed pager over visited nodes; absent start → 404 | `POST /v1/query/traverse`, `GET /v1/graph/as-of` |
| **Path finder** | `/path` | Least-cost route by hops or by an aggregated edge metric under a required non-empty window; consistent cost/hops/nodes/edges and step table | `POST /v1/query/path`, `GET /v1/graph/as-of` |
| **Entity history** | `/history` | Positive-length resolved version intervals, present/absent markers, property diffs, entity picker; zero-length same-valid_from corrections omitted; server-side version pager | `GET /v1/entities/{kind}/{key}/history`, `GET /v1/graph/as-of` |
| **Relation metrics** | `/metrics` | Series chart (raw points or step buckets), summary statistics, accessible data table, metric-name chips, relation picker; explicit valid-time-only/latest-wins boundary (no transaction time) | `GET /v1/relations/{id}/metrics`, `GET /v1/graph/as-of` |
| **Change feed** | `/changes` | Cursor pagination (`commit_seq[.event_index]`, `next_cursor`, `has_more`), `gap`/`oldest_cursor` resync state, follow-mode URL state, snapshot/metrics links | `GET /v1/changes`, `GET /v1/health` |
| **Release comparison** | `/analysis` | Upload k6 + Prometheus exports, compare two sealed runs, review conditions, leads, metrics, topology and upstream impact, open the evidence for a service, export JSON or Markdown | `/v1/analysis/*` |
| **Write studio** | `/write` | JSON batch editors for entities, relations and metrics; error-preserving drafts; seed the canonical demo scenario | `POST /v1/entities`, `/v1/relations`, `/v1/metrics`, plus the seed batches |
| **Jobs & workers** | `/jobs` | Four scheduled jobs; manual **Run now** queues + polls with workers, or executes synchronously with `--no-workers`; run history | `GET /v1/jobs`, `GET /v1/jobs/{name}`, `POST /v1/jobs/{name}/run`, `GET /v1/health` |
| **API reference** | `/api` | Complete capabilities groups (write/read/job/docs), all 26 JSON endpoints with console shortcuts, live auth/CORS/limits from `health.security`/`health.limits`, Prometheus/health-probe notes, typed OpenAPI/ErrorEnvelope schema description, Swagger links, design notes and known caveats | `GET /v1/capabilities`, `GET /v1/health` |

A branded 404 renders inside the shell for unknown routes, and every page degrades to a designed
error panel (with `Retry`) when the backend is unreachable or returns an error — the HTTP status is
mirrored (502 for a refused/unreachable transport, 504 for a console-side timeout,
400/401/403/408/429/5xx from the engine) instead of hiding the failure in a 200 page. 401/403/408/
429/503 panels carry tailored titles, a `Retry-After: N s` hint and the backend `x-request-id`
when present.

## Quick start

Requirements: Rust **1.99+** (Topcoat 0.12.1 requires edition 2024 / rustc 1.99), Python 3 for the
seed script, and a modern browser. Node.js + Playwright are only needed for the browser tests.

### One command (debug build, seeded, random free ports)

```bash
cd frontend
./scripts/dev.sh
# Console : http://127.0.0.1:<port>
# Backend : http://127.0.0.1:<port>
# Ctrl+C stops both servers
```

`scripts/dev.sh` builds the backend if missing, builds the console and its asset bundle, starts the
engine with a fresh data directory, seeds the canonical scenario and waits. Use
`./scripts/stack.sh up|status|down` to manage the same stack without staying attached.

### Manual start

```bash
# 1. Build the console and its Topcoat asset bundle (bundle goes next to the binary)
cd frontend
./scripts/bundle.sh

# 2. Start NetChronicle. NC_RETENTION_DAYS=0 keeps the fixed 2024 demo metric
#    segments alive; with the default 7-day retention the retention.gc job
#    deletes them after a few minutes.
cd ..
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080 &

# 3. Seed the canonical demo scenario (fresh data dir gives deterministic ids)
python3 frontend/scripts/seed-canonical.py --base http://127.0.0.1:8080 --verify

# 4. Run the console
cd frontend
NC_API_URL=http://127.0.0.1:8080 ./target/debug/netchronicle-console
# open http://127.0.0.1:3000
```

You can also seed from the console itself: the **Seed canonical demo scenario** button on
`/write` (or the empty-overview prompt) writes the same ten batches through the public HTTP API.

### Configuration

| Variable | Default | Meaning |
|---|---|---|
| `NC_API_URL` | `http://127.0.0.1:8080` | NetChronicle backend base URL (all calls are server-side) |
| `HOST` / `PORT` | `127.0.0.1` / `3000` | Console bind address (Topcoat's `start`) |
| `TOPCOAT_ASSET_DIR` | assets next to the executable | Override the Topcoat asset bundle directory |
| `NC_RUN_DIR` | `/tmp/netchronicle-console-run` | `scripts/stack.sh` runtime directory (data, logs, PIDs) |
| `NC_BACKEND_PORT` / `PORT` | free ports | `scripts/stack.sh` port overrides |
| `NC_SKIP_SEED` / `NC_SKIP_BUILD` / `NC_KEEP_DATA` | unset | `scripts/stack.sh` shortcuts |
| `NC_NO_WORKERS` | unset | `scripts/stack.sh` starts the backend with `--no-workers` for synchronous manual runs |
| `NC_API_TOKEN` | unset | Optional bearer token for every console → backend call (server-side only; never rendered, logged or put in a URL) |
| `NC_BACKEND_BIN` | built release binary / fallback debug | `scripts/stack.sh` / `dev.sh` backend binary override |
| `NC_API_CONNECT_TIMEOUT_MS` | `3000` | Console → backend connect timeout in ms (`100..=600000`; invalid warns and falls back) |
| `NC_API_TIMEOUT_MS` | `15000` | Console → backend whole-request timeout in ms (`100..=600000`; invalid warns and falls back) |
| `NC_JOB_WAIT_MS` | `5000` | `/jobs` manual-run poll wait in ms (`100..=600000`; invalid warns and falls back) |
| `NC_CONSOLE_ALLOWED_ORIGINS` | unset | Extra browser origins allowed to POST console forms (comma-separated `scheme://host[:port]` or bare authority); same-host is always allowed |

`scripts/stack.sh`, `scripts/smoke.sh`, `scripts/e2e.sh` and `scripts/dev.sh` inherit these
variables for the backend, console and seed script. `NC_API_TOKEN` is deliberately **not** written
into the generated `env.sh` (or any log); the scripts only print “bearer token enabled (value not
shown)”. `ApiClient`'s `Debug` output exposes only `auth_configured: bool`, and the token is never
rendered into HTML, error messages or URLs.

To run an auth-enabled stack locally:

```bash
cd frontend
export NC_API_TOKEN="$(openssl rand -hex 32)"
./scripts/smoke.sh          # 265 checks (default: 258)
./scripts/e2e.sh 01-shell.spec.mjs 02-graph.spec.mjs 03-query.spec.mjs 04-ops.spec.mjs  # 47 passed; screenshots stay in default mode
```

The same token must be set for the backend and the console. Seeding
(`scripts/seed-canonical.py`) sends `Authorization: Bearer` when the variable is set.

### Authentication, security and limits

The console supports [optional OIDC login](../docs/operations.md#oidc-and-tenants). Without OIDC, if it is exposed
beyond loopback, put it behind an authenticated reverse proxy/TLS. `HOST` defaults to `127.0.0.1`;
the console prints a stderr warning when it binds to a non-loopback host.

* **Backend bearer token (optional).** Set the same `NC_API_TOKEN` in the backend and console
  process environments. The console attaches `Authorization: Bearer <token>` to every backend
  call server-side. When a token is configured, every `/v1/*` endpoint except `GET /v1/health`,
  `GET /v1/health/live` and `GET /v1/health/ready` requires it, and `GET /metrics` requires it
  too; `/swagger*` and `/api-doc/openapi.json` stay public. A 401 panel explains the server-side
  `NC_API_TOKEN` setup without echoing the value.
* **CORS (optional; the console does not need it).** `NC_CORS_ORIGINS` enables backend CORS for
  direct browser clients. Do not put a bearer token in browser JavaScript; keep the BFF or use a
  gateway-issued scoped token. The `/api` page derives both modes from `health.security`.
* **CSRF/origin guard for state-changing console requests.** POST/PUT/PATCH/DELETE requests pass a
  layer before any handler: a present `Origin` must match the request `Host` authority (or an
  entry in `NC_CONSOLE_ALLOWED_ORIGINS`); `Sec-Fetch-Site: cross-site` is always refused. A
  refusal is a clear 403 HTML page that changes nothing (no backend call, no cookie, no redirect).
  Requests without `Origin`/`Sec-Fetch-Site` (curl, tests) continue to work. The theme cookie is
  `HttpOnly; SameSite=Lax`.
* **Health, readiness and metrics.** `GET /v1/health` stays always-200 and adds `live`, `ready`,
  `storage_ok`, `shutting_down`, `storage`, `security`, `limits` and `checks`;
  `GET /v1/health/live` is the liveness probe and `GET /v1/health/ready` returns 200 or 503 with
  the same full payload. All three are public. `GET /metrics` is Prometheus text (not one of the
  26 JSON endpoints) and requires the bearer token when configured. The overview shows
  liveness/readiness/storage checks and storage issues; `/api` shows the live security mode,
  limits, timeout/rate settings and the two new health rows in the endpoint table.
* **Timeouts and retry hints.** The defaults are 3 s connect, 15 s request and 5 s job wait.
  Invalid `NC_API_*_MS` values print a warning and fall back to the default. A console-side
  timeout renders as 504 and a refused connection as 502; backend 401/403/408/429/503 statuses are
  mirrored. Error panels show `Retry-After: N s` and `x-request-id` when present; the console
  never retries automatically. The backend's `NC_REQUEST_TIMEOUT_MS`, `NC_RATE_LIMIT_RPS`,
  `NC_RATE_LIMIT_BURST`, `NC_MAX_IN_FLIGHT` and `NC_MAX_BODY_BYTES` values are reported through
  `health.limits` and rendered on `/api`.

Browser support: modern evergreen browsers (Chromium 123+, Firefox 120+, Safari 17.5+; native
`<dialog>`, `:has()`, `:user-invalid`, `color-scheme`). No JS is required for navigation, forms,
queries, the theme choice or table data.

## The canonical demo scenario

The console is designed around the deterministic scenario audited in
[`docs/frontend-api-inventory.md`](../docs/frontend-api-inventory.md) (§5). Base valid time is
`2024-01-15T10:30:00Z`; every step is 30 seconds.

| Instant | What happened |
|---|---|
| `K(0) 10:30:00` | 5 entities (4 `docker://` containers + the `checkout` service), 7 relations (`calls`, `routes_to`, `queries`), 21 metric series begin |
| `K(3) 10:31:30` | `api-8c1` reports `phase: Running, restarts: 1` |
| `K(6) 10:33:00` | `api-8c1` reports `restarts: 2` |
| `K(8) 10:34:00` | traverse instant with the `avg(rps) >= 180` predicate |
| `K(10) 10:35:00` | `api-7d9` deleted; R1, R2 and R5 close in the same commit |
| `K(12) 10:36:00` | while `api-7d9` is gone: 4 nodes, 3 edges |
| `K(14) 10:37:00` | `api-7d9` recreated (`restarted: true`) |
| `K(15) 10:37:30` | R1 reopened with `gen: 2` |
| `K(16) 10:38:00` | failover route R7 `checkout → api-8c1` |
| `K(18) 10:39:00` | after restart + failover: 5 nodes, 5 edges |
| `K(20) 10:40:00` | metric window ends (372 points across 21 series) |

Payloads live in [`seed/`](seed/) and are replayed by [`scripts/seed-canonical.py`](scripts/seed-canonical.py)
or the Rust `seed::seed_demo` used by the Write studio. The overview detects this topology and shows
timeline shortcuts (AS OF K5 / K12 / K18, DIFF K5→K17, traverse T2, metric-weighted path P2, failover
route, history, metrics, change feed).

## Architecture

```text
browser ──HTTP──▶ topcoat console (Rust, 127.0.0.1:3000)
                   │  SSR pages, URL-driven queries, forms → 303 PRG
                   │  reqwest client (server-side only)
                   └──HTTP──▶ NetChronicle engine (127.0.0.1:8080)
```

* **Framework:** Topcoat 0.12.1 (`=0.12.1`). Module router (`module_router!()`), a root document
  layout (`src/app.rs`), a console shell layout (`src/app/_console.rs`) with sidebar/topbar/footer,
  `#[page]`/`#[page(POST)]` handlers, `#[query_params]`, `Form` extraction, `View`/`view!` templates,
  `#[component]` building blocks, `asset!` hashed assets, `CookieLayer`, a pathless security-header
  layer, and `not_found!()` + `error_boundary` for a branded 404 inside the shell.
* **Routes:** `_console` is a route group (no URL segment). The overview page lives in
  `_console.rs` (→ `/`); children are `graph`, `traverse`, `path`, `history`, `metrics`, `changes`,
  `write`, `jobs`, `api`; `app/theme.rs` serves `POST /theme`.
* **Backend access:** `src/client/` wraps the **17 console-consumed JSON endpoints** (the two
  health probes are linked from `/api` and polled by `scripts/stack.sh`) with typed models,
  configurable timeouts, structured errors (`ApiError` distinguishes transport / timeout /
  backend envelope / decode failures and keeps `Retry-After` + `x-request-id`) and RFC
  3339/epoch/RFC 3339-offset tolerant inputs. An optional `NC_API_TOKEN` is attached server-side
  as `Authorization: Bearer` to every call. Nothing in the browser calls the engine directly:
  CORS is off by default; without `NC_CORS_ORIGINS` there are no CORS headers or preflight
  handling, so `OPTIONS` follows normal middleware (401 without a token when auth is enabled,
  otherwise 405 for a known route).
* **State:** URL query parameters are the source of truth. Forms are GET forms for reads and
  POST → 303 → GET for writes, jobs and seeding, so every result is shareable and refresh-safe.
  `src/util/parse.rs` validates numeric fields locally and names the offending field; time syntax is
  normalized to RFC 3339 before calling the backend. Backend error envelopes render as an inline
  error panel with the backend's code/message and a `Retry` link; HTTP status mirrors the failure.
* **Graph rendering:** a deterministic Fruchterman–Reingold layout (`src/graph_layout.rs`) packs
  connected components, relaxes them, then scales the cloud into the 960×580 viewBox. Nodes and
  edges are emitted as inline SVG links (kind colour, diff tones, depth/route badges, metric edge
  labels) with `<title>` and `aria-label`; tables below carry the complete data. `public/app.js`
  adds pan/zoom via buttons, drag and Ctrl/⌘-scroll.
* **Charts:** `src/chart.rs` computes nice y-ticks, time ticks, line/area paths and bucket
  min/max whiskers; `src/components/chart.rs` emits an accessible SVG (`role="img"` + `<title>` +
  `<desc>`) with hover hit bands and a readout; the same points are rendered in a semantic table.
  Step-bucket mode shows count/avg/min/max columns.
* **Styling:** one hand-written stylesheet (`public/app.css`, cascade layers + custom properties)
  continuing the NetChronicle website palette: warm paper/forest/lime with coral/cyan/gold accents.
  The theme is **system-first**: no cookie follows `prefers-color-scheme`; Light/Dark pin
  `data-theme`; System removes the cookie. The choice is server-rendered, so there is no flash and
  no JS dependency. Tokens are primitives mapped to semantic variables; dark overrides are applied
  in both a `prefers-color-scheme` block and `[data-theme="dark"]`.
* **Progressive JS (`public/app.js`, 1 file, delegated on `document`):** theme menu dismissal,
  native `<dialog>` open/close with backdrop/Escape/return-focus, form validation ARIA bridge and
  busy state, graph pan/zoom, chart readout, copy buttons, one polite status announcer. Without JS
  the site remains fully usable: forms submit, graph nodes/edges are links, charts have tables.
* **Assets:** `scripts/bundle.sh` builds the binary and runs the small `tools/bundle` helper
  (`topcoat-asset`'s bundler) to write content-hashed CSS/JS/favicon + the Topcoat runtime bundle
  next to the executable. The console links them as `/_topcoat/assets/...` with immutable cache
  headers; dynamic pages send `Cache-Control: no-store`. The helper is a separate crate/workspace
  so the console does not link ureq/TLS, and the Topcoat CLI is not required.
* **Security headers and origin guard:** `x-content-type-options: nosniff`,
  `x-frame-options: DENY`, `referrer-policy: same-origin` on every response (including errors,
  guard rejections and 404s). A CSRF/origin layer wraps every state-changing request (see above);
  rejections are 403 HTML with no state change. Theme redirects only accept local paths; no open
  redirects. `HOST` defaults to loopback and a non-loopback bind prints a startup warning.

### Decisions and trade-offs

| Decision | Why |
|---|---|
| Custom CSS instead of Topcoat UI + Tailwind | Tailwind's build downloads a pinned standalone CLI and Topcoat UI vendors 34 components; hand-written tokens/CSS builds offline, avoids the download, and lets the console keep the project's own visual identity. Verified end-to-end with Topcoat's asset pipeline. |
| Topcoat runtime **not** enabled | Signals/shards/procedures/`live!` were researched and verified in a probe (`docs/research/topcoat-runtime.md`). This app's state is URL-driven and its interactivity is graph/chart DOM behaviour, so full-page navigation plus one small delegated script is simpler, works with the no-JS fallback, and avoids shipping the 48 KB runtime and WebSocket/experimental surface. The SSR framework, layouts, components, forms, error boundaries and asset system are all used. |
| Query-parameter routes, not path params for keys | Entity keys contain slashes (`docker://api-7d9`); query encoding is unambiguous and keeps pickers/shareable forms trivial. The API client still percent-encodes path segments for `/v1/entities/{kind}/{key}/history`. |
| Read pages fetch client-side? No — server-side only | The console is a BFF/proxy; the browser only talks to the console (cookies, forms, assets, optional JSON copy). Backend CORS is off by default and only useful for other direct browser clients, not the console. |
| Live change feed = opaque cursor + follow URL state | The change feed is an in-memory ring of live commits; it resets on restart and is not rebuilt from WAL, and metrics are not in it. Cursors can point inside a commit (`commit_seq.event_index`) so a page limit never drops siblings. The page reports `has_more`, surfaces `gap`/`oldest_cursor` when events may have been lost, and keeps "follow" as explicit URL state instead of promising background polling. |
| No client-side table sorting | Query results have a deterministic backend order (nodes/deltas by id, then edges; traversal BFS; history valid-time order). The console preserves that order and offers server-side paging; tables are not clickable sort headers. |
| Server-rendered SVG + small JS vs canvas library | No chart/graph dependency, first paint contains the picture, tests can inspect links/tables, and the accessibility story (names, descriptions, data tables) is straightforward. |
| Canonical scenario from the API audit | A deterministic 2024 timeline with deleted/recreated entities, multiple edge types, metric churn and known defects exercises every page and gives exact test expectations; the CLI `netchronicle demo` (2023, 5 containers) still works with the console, but the demo shortcuts only appear for the canonical topology. |
| Own asset-bundling helper crate | Reproduces `topcoat asset bundle` without installing the separately released Topcoat CLI. Pins `ureq`/`rustls` to cached ring-based versions, avoiding a large aws-lc-sys build. |

### Backend caveats surfaced in the UI

The audit found live defects and traps; the console handles them explicitly instead of hiding them:

* **Metric window contract** — `PATH` with `weight=metric` and `TRAVERSE` with a metric predicate
  require a non-empty window (`from < to`); missing or inverted windows are rejected with 400 by
  the backend (and validated locally) instead of silently falling back to hop weighting. `PATH`
  costs missing samples or an absent series as 1.0 and clamps negative aggregates to 0.0; its
  `cost`, `hops`, `nodes` and `edges` always describe one route (`hops == edges.length`). `TRAVERSE`
  skips edges without samples. `/path` and `/traverse` state the window requirement in their forms,
  and `/api` documents it under "Metric windows".
* **Topology tx vs metric time** — AS OF, DURING, DIFF, history, TRAVERSE and PATH accept a belief
  commit `tx`; `/graph` has a `Belief (tx)` field for all three modes, DIFF passes the same `tx` to
  the diff and both AS OF snapshots, and table/action links keep `tx`. Metric samples are
  valid-time only and latest-wins: `tx` filters which nodes and edges exist, never the samples
  used by metric overlays, predicates or weights. `/metrics`, `/graph` hints and `/api` document
  this boundary; the metrics endpoint has no `tx` parameter, and metric bitemporality is a
  Backlog design item.
* **Query pagination, ordering and existence** — query list endpoints are deterministic: nodes
  (or node deltas) sorted by id, then edges (or edge deltas) sorted by id; TRAVERSE is BFS order
  (adjacency by relation id); history is valid-time order. `limit` caps one page of the primary row
  stream and the response carries `cursor`/`next_cursor` (opaque offset token), `offset`/`limit`,
  `total`/`count` and `has_more`; `truncated` is a legacy alias and is true only when more rows
  actually exist (exact-fit pages are not truncated). A page cut inside nodes returns no edges;
  `/graph`, `/traverse` and `/history` page through `next_cursor` with First/Previous/Next links
  while preserving all filters and `tx`. TRAVERSE starts and PATH endpoints must exist at the
  requested `at`/`tx`: absent/unknown endpoints are 404, not fabricated results (including an absent
  `src == dst`). TRAVERSE unique starts count toward `limit` and exceeding it is 400. `limit` is
  clamped by the backend to `1..=100000`; the UI validates before calling.
* **Unified errors and validation** — every non-2xx JSON API response (including malformed JSON,
  missing or ill-typed query/path params, missing JSON content type, oversized body, wrong method)
  uses the JSON envelope `{error:{code,message}}`; the only exception is `GET /v1/health/ready` →
  503, which returns the full health payload with `status:"not_ready"` (the console reads it as a
  health/error state). The console renders one error panel, mirrors the HTTP status, and labels
  405/413/415/422 explicitly. `/graph` pre-validates the metric overlay window (no
  `metrics=true` request without both bounds); the backend rejects `metrics=true` without
  `from`/`to`, `from >= to` windows, inverted history windows, negative metric `step` and invalid
  enums/selectors. Unknown query parameters/JSON fields are ignored for forward compatibility.
* **DURING & history semantics** — DURING returns each element's earliest positive-length interval
  overlapping `[from, to)`, not clipped to the window; relation rows report the effective interval
  intersected with both endpoint lifetimes, so late-written edges whose endpoints are dead
  throughout the window are omitted. History lists positive-length resolved intervals with explicit
  absence markers and omits zero-length versions left by same-`valid_from` corrections, so AS OF,
  DURING and history agree on the corrected version at the same `tx`; an older belief hides later
  corrections and endpoint deletions. `/graph` explains the interval semantics and
  links to AS OF at the window end; `/api` documents it under "DURING and history".
* **Change feed cursor & gaps** — `GET /v1/changes` pages by an opaque cursor that can address an
  event inside a commit (`commit_seq` after a whole commit, `commit_seq.event_index` after one
  event); `next_cursor` never drops commit siblings and `has_more` is independent of `count == limit`.
  The feed is an in-memory ring for live commits and its WAL replay does not repopulate it, so after
  overflow or restart `gap: true` marks events that may have been lost and `oldest_cursor` (when
  present) is the earliest servable resume point. `/changes` shows the gap alert with
  resume/resync links; legacy `since=<commit_seq>` request links remain accepted. Entity links open
  AS OF at `valid_from` because the feed has no key lookup.
* **Anchor accounting** — `/v1/stats` reports true Anchor versions in `anchors` /
  `full_snapshots`; incremental `delta_versions` and explicit disappearance `absent_markers` are
  separate counters, so `anchors + delta_versions + absent_markers == versions`. The overview
  renders `N anchors · X% full snapshots · N absent markers` from those counters instead of
  calling absence markers full snapshots. The canonical 20-version fixture has 14 anchors
  (70.0%), 2 delta versions and 4 absent markers.
* **OpenAPI schemas and capabilities** — `/api` shows the full capabilities surface: write,
  read, job and docs endpoint groups. The job endpoints also appear in `job_endpoints`, and
  `docs_endpoints` lists the OpenAPI/Swagger/self resources; together the groups cover all 26
  JSON operations (including `GET /v1/health/live` and `GET /v1/health/ready` in `read_endpoints`).
  The `/api-doc/openapi.json` document carries typed component schemas for the core
  requests/responses and the shared `ErrorEnvelope`, including required fields and enums
  (`Direction`, `Aggregation`, `CompareOp`, `PathWeight`, `EntityOp`, …); the old
  “OpenAPI lacks component schemas” caveat is gone.
* **Security, health and limits (NC-021)** — `/api` no longer hard-codes “unauthenticated / no
  CORS”: it derives the auth mode, CORS origins, body/timeout/rate/concurrency limits, and health
  probe verdicts from live `GET /v1/health`. `/api` and the overview explain `NC_API_TOKEN`
  server-side handling, show `Retry-After`/`x-request-id` guidance and the new 401/403/408/429/503
  error codes, and note that `GET /metrics` is Prometheus text outside the 26 JSON endpoints.
  The 401/403/408/429/503 panels have tailored titles; the overview adds Liveness, Readiness,
  Storage check, Shutting down, storage WAL/snapshot/missing-segment details and storage issues.
* **Retention trap** — with workers + default `NC_RETENTION_DAYS=7`, `retention.gc` deletes the fixed
  2024 metric segments. Stack scripts run the backend with `NC_RETENTION_DAYS=0`; `/api`, `/jobs` and
  the write notes say so.
* **Single writer & manual jobs** — a data directory is owned by one server at a time (`data.lock`);
  a second `serve` on the same directory exits with the owning PID instead of corrupting WAL/segments.
  With workers enabled, **Run now** queues a run and polls for up to `NC_JOB_WAIT_MS` (default
  five seconds); with
  `--no-workers`, the backend executes the job synchronously and returns its terminal status and
  detail. Graceful shutdown stops claiming new runs, drains in-flight jobs, then flushes/checkpoints.
  Independent workers are not supported; the scheduler lease is held by the single server worker
  runtime.
* **Other semantics** — `metrics=true` needs both window bounds (the form pre-validates and the
  backend returns 400 when they are missing or inverted); `kind` filters nodes only and `rel`
  edges only; metric PATH/traverse windows are validated locally and by the backend; job
  timestamps are milliseconds while everything else is microseconds; graph writes are not idempotent
  and upserts replace props; metrics ACK is buffered until flush; the change ring is in-memory.
  These are called out next to the relevant form or table.
* **CLI side effects** — `netchronicle info` is read-only (no directory/SQLite/job writes);
  `info --create` opts into opening the data directory. `netchronicle demo` seeds only a fresh or
  empty directory and refuses a non-empty one unless `--force` (append, non-idempotent); it is not
  used by the console scripts, which seed through the HTTP API (`seed-canonical.py`).

## Testing

```bash
cd frontend
./scripts/test.sh     # Rust unit + in-process integration tests (mock backend, fixtures)
./scripts/smoke.sh    # HTTP smoke test against a fresh real stack (258 checks)
./scripts/e2e.sh      # Playwright browser suite against a fresh real stack
# Auth-enabled variants (NC_API_TOKEN is inherited by backend, console and seed):
NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/smoke.sh   # 265 checks
NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/e2e.sh 01-shell.spec.mjs 02-graph.spec.mjs 03-query.spec.mjs 04-ops.spec.mjs  # 47 passed; screenshots stay default-mode
```

### Rust tests (`cargo test`)

Rust total: **117 tests** (46 unit + 26 route + 35 page + 10 analysis).
CI (`.github/workflows/ci.yml`) runs fmt, `cargo clippy --all-targets -- -D warnings`, these tests
and `scripts/smoke.sh` on every push/PR; Playwright e2e runs weekly/manual. The fixture contract and
refresh steps are in [docs/fixture-refresh.md](docs/fixture-refresh.md).

* **Unit (42):** time parsing/formatting, query-value parsing, property formatting/diffing, graph
  layout invariants (determinism, bounds, component separation), chart geometry (ticks, single point,
  whiskers, ordering), theme parsing/redirect safety, canonical seed payload/timeline/link checks;
  NC-021 adds `ApiConfig` env/timeout parsing and fallbacks, `Retry-After` (seconds + HTTP-date)
  parsing, `ApiError` timeout/auth/retryable helpers, token redaction in `Debug`, legacy/new health
  deserialization and `is_ready`, same-host/allow-list origin matching and loopback host detection.
* **In-process route tests (`tests/routes.rs`, 26):** drive the real Topcoat router with
  `Router::handle` against a mock backend replaying fixtures captured from the canonical scenario.
  Covers the shell/overview, hashed assets + immutable cache headers, security headers, 404 inside
  the shell, backend-unreachable 502 and degraded health, theme cookie lifecycle (System/Light/Dark,
  removal, open-redirect rejection), AS OF/DURING/DIFF rendering with belief `tx` propagation,
  combined-row pagination (cursor/next links, exact fit, dangling-edge rule, filter/tx preservation),
  unified 405/413/415/422 error panels, query validation, backend 400/503 mirroring and empty results.
  NC-021 adds server-side bearer injection for every call and no token leak in HTML/headers/URLs,
  401 panels explaining `NC_API_TOKEN`, 403/408/429/503 panels with `Retry-After` + `x-request-id`,
  client-timeout → 504 vs connect failure → 502, health-summary labels for 401/403/408/429/503,
  same-origin/headerless POSTs allowed and cross-origin/`Sec-Fetch-Site: cross-site`/disallowed
  origins refused with 403 before any backend call, plus configured-origin allow-list cases.
* **Page tests (`tests/pages.rs`, 35):** traverse (including metric-window validation and node
  pagination / removed false-positive caveat), path
  (metric/hop routes, local window validation, backend 400 mirroring, no stale NC-009 warning),
  history (positive-length timeline, no zero-length warning, version pagination),
  metrics (raw, step, missing series, picker, metric time boundary copy), changes (cursor paging inside a commit, `has_more`,
  `gap`/`oldest_cursor`, invalid cursor, caught-up empty state),
  write studio (all three batch types, invalid JSON, backend error preserving draft, seed action
  batch order, PRG flashes), jobs (list, async run-now wait + PRG, synchronous `--no-workers`
  success/failure without polling, workers-disabled warning, missing
  selection), API reference (capability groups, typed-schema caveat removal) and its error state.
  NC-021 adds `/api` security/limits derivation from live health (default vs bearer + CORS
  enabled, token absent from HTML, every backend request authenticated).
* Test harness: `tests/support/mod.rs` starts an ephemeral mock HTTP server from captured fixtures
  and synthesizes the Topcoat asset bundle (`AssetId::new(...)` + manifest), so tests need neither the
  real backend nor the Topcoat CLI/asset bundle. Fixtures live in `tests/fixtures/`.

### Smoke test (`scripts/smoke.sh`)

Starts a fresh real backend + console via `scripts/stack.sh` (whose readiness poll uses the public
`/v1/health/ready` endpoint), runs `scripts/smoke_check.py` (258
assertions: every page, query pagination/exact-fit/URL preservation, validation errors, unified JSON
error envelopes for extractor/method/window failures, hashed assets, theme POST, write → backend
persistence, invalid JSON draft preservation, job run → flash, health/stats, `/v1/health/live`,
`/v1/health/ready`, the extended health/security/limits payload, Prometheus `/metrics` and
`x-request-id`), then tears the stack down. Latest default run: **258/258 passed**. With
`NC_API_TOKEN` set it also asserts anonymous `/v1/stats`, `/v1/capabilities` and `/metrics` get
401 JSON envelopes with `WWW-Authenticate: Bearer`, the token works, health probes stay public and
`/api` shows “Bearer authentication is enabled”: **265/265 passed**.

### Browser E2E (`scripts/e2e.sh`)

Playwright (`@playwright/test` 1.66, system Chrome via `channel: "chrome"`) against a fresh seeded
real stack. Specs:

* `00-screenshots.spec.mjs` — captures the documentation screenshots in `docs/screenshots/` and
  fails on any console error or ≥400 response.
* `01-shell.spec.mjs` — overview, all destinations with a single `<h1>`, theme System/Light/Dark
  cookie persistence, mobile modal navigation + Escape/return focus + no overflow, skip link,
  labelled controls, table roles/captions, 404, invalid-query 400 with preserved form, backend 400;
  anchor accounting hint (`14 anchors · 70.0% full snapshots · 4 absent markers`).
* `02-graph.spec.mjs` — AS OF + metric overlay, DURING (positive-length/effective interval
  semantics and belief `tx`), DIFF states/counts and `tx` applied to both snapshots (reverse diff
  keeps `tx`), node/edge click navigation, zoom/pan/reset, DURING validation, ARIA validation bridge,
  combined-row paging (limit=3 inside nodes/edges, exact fit, deterministic Next/Previous).
* `03-query.spec.mjs` — traverse T2/T1, empty/guidance and validation states, 404; path P2/P1/P4,
  failover route, metric-window validation, no stale inconsistency warning, live disconnected pair
  (no route) vs absent endpoint (404); traverse and history pagination; history positive-length
  timeline + picker + 404; metrics chart/summary/table/hover readout/step mode/chips/404 + picker +
  valid-time-only boundary copy.
* `04-ops.spec.mjs` — change feed commit-internal cursor paging/has_more/follow/links, write studio
  samples + invalid JSON + entity/relation/metrics writes verified through the real backend + seed;
  jobs run-now PRG for two jobs; API reference capability groups (job/docs endpoints), endpoint table,
  Swagger/OpenAPI links and typed-schema wording, single-writer,
  metric-window, DURING/history, topology-tx/metric-time and change-feed cursor caveats and
  clipboard copy; direct backend assertions that malformed JSON / wrong shape / missing content type
  / missing query / bad path / wrong method / window validation all share one JSON error envelope;
  NC-021 checks the 26-row endpoint table, dynamic security/limits wording in both auth modes, the
  cross-origin/cross-site 403 guard (no cookie), and an auth-mode test that anonymous backend
  calls get 401 while the console stays usable.

Latest default run: **53 passed, 1 skipped** (54 tests: two screenshot specs + 01–05; 31.3 s). The
skipped test is the auth-only case. Auth-enabled run (01–04 specs, screenshots kept in default
mode): **52 passed** (21.3 s). See [docs/testing.md](docs/testing.md) for the spec-by-spec
breakdown and known gaps.

### Screenshots

`docs/screenshots/` holds 15 tracked captures: every page in light mode, dark-mode overview and
graph AS-OF captures, a full-page mobile home, and the mobile navigation dialog viewport. They are
generated by `00-screenshots.spec.mjs`; the NC-021 run refreshed 14 of the 15 (`mobile-nav.png`
regenerated identically) in default no-token mode. The modern-web guidance
applied to the console is documented with verbatim quotes in
[docs/modern-web-guidance.md](docs/modern-web-guidance.md).

## Project layout

```text
frontend/
├── Cargo.toml, Cargo.lock        own workspace; topcoat = "=0.12.1", edition 2024
├── src/
│   ├── main.rs, lib.rs           binary + library (tests build the router from lib)
│   ├── app.rs                    root document layout, router wiring, assets, 404, headers, CSRF/origin guard
│   ├── app/theme.rs              POST /theme (theme cookie)
│   ├── app/_console.rs           shell layout + overview page (+ child modules)
│   ├── app/_console/*.rs         graph, traverse, path, history, metrics, changes, write, jobs, api
│   ├── client/{mod,models}.rs    typed HTTP client (auth/timeouts), errors, 17 consumed endpoints + probe links, health models, unit helpers
│   ├── components/{mod,graph,chart}.rs  shared UI, SVG graph, SVG chart, error panels, theme menu
│   ├── chart.rs, graph_layout.rs deterministic chart geometry and node-link layout
│   ├── theme.rs, ui.rs, util/    theme cookie, nav/icon model, time/props/parse helpers
│   └── seed.rs                   canonical scenario writer + demo shortcuts
├── seed/                         canonical batch payloads (checked in)
├── public/{app.css,app.js,favicon.svg}  design system, progressive JS, favicon
├── tools/bundle/                 small crate wrapping Topcoat's asset bundler
├── scripts/                      bundle, stack, dev, test, smoke, e2e, seed-canonical, smoke_check
├── tests/                        Rust integration tests + fixtures + mock backend harness
├── e2e/                          Playwright config, specs, package.json/lock (node_modules ignored)
├── docs/                         testing report + generated screenshots
└── README.md
```

## Related research

* [Frontend API & feature inventory](../docs/frontend-api-inventory.md) — audited endpoints,
  gotchas, known defects, canonical seed and expected responses.
* [Topcoat 0.12.1 core research](../docs/research/topcoat-core.md) — verified routing, views,
  components, forms/PRG, tests, assets, error boundaries, security layers, deployment and gotchas.
* [Topcoat 0.12.1 runtime research](../docs/research/topcoat-runtime.md) — signals, expressions,
  shards, procedures, `live!`/SSE, custom elements, runtime navigation, proxy/OriginPolicy notes and
  the recommendation not to require the runtime for this console.

## Known limitations

* Default single-operator mode has no login. The console is a loopback BFF; bind to
  loopback or put it behind an authenticated reverse-proxy/TLS gateway and keep `NC_API_TOKEN` in
  the console process environment only. The backend's optional bearer token and the console's
  CSRF/origin guard are not user authentication. A non-loopback `HOST` prints a startup warning.
* The CSRF guard compares the `Origin` authority with the request `Host` (plus
  `NC_CONSOLE_ALLOWED_ORIGINS`), not the scheme; if a reverse proxy rewrites `Host` you must list
  the browser origin explicitly. Requests with neither `Origin` nor `Sec-Fetch-Site` are allowed
  (non-browser clients); the guard is not an authentication mechanism.
* Swagger UI, the OpenAPI JSON and the health-probe links on `/api` point at the **backend** URL
  (`NC_API_URL`). On the default loopback stack they work; in a remote/gateway deployment where
  the browser cannot reach the backend directly, proxy those paths at the gateway or open them
  from an operator host. When `NC_API_TOKEN` is set, Swagger has no security scheme for the token
  — use curl/your HTTP client for Try-equivalent calls.
* Console and backend timeout/rate settings are independent: `NC_API_TIMEOUT_MS` bounds the
  console's HTTP client; the backend's `NC_REQUEST_TIMEOUT_MS` is reported via `health.limits` and
  shown on `/api`. Long queries can need both raised. `GET /metrics` is Prometheus text and outside
  the 26 JSON endpoints.
* One writer per data directory (`data.lock`): do not point two backend servers at the same data
  directory. With `--no-workers`, periodic jobs do not fire; **Run now** executes synchronously and
  metrics remain buffered until a manual `metrics.flush` or graceful shutdown.
* Query pages are server-side offset pages, not client-side table sorting/resizing. The UI sorts
  rows by id for stable rendering and follows the backend's deterministic pager (nodes then edges);
  changing a form value intentionally resets to page 0. PATH is one deterministic route and has no
  pager.
* CI gates fmt, clippy, Rust tests and the 258-check HTTP smoke on every PR; there is no automated
  page-load performance gate or per-PR Playwright job yet (Playwright runs weekly/manual). The
  NC-015/NC-016 full-fixture scale check ([docs/performance.md](../docs/performance.md)) reports
  the metric overlay page at 0.39 s after NC-016 (was 9.3 s); traverse/path pages are ~0.72 s
  because the BFF resolves a full snapshot for labels, and `/metrics` picker is 1.76 s / 54 MB.
  All key pages return HTTP 200 without timeout.
* Relation id lookup does not exist in the API; `/metrics` gets relation context from query
  parameters when navigated from the graph, otherwise it shows `Relation #id` and offers a picker.
* Metric names are discovered from AS OF `metrics=true` keys or the `names` query parameter; there is
  no metric catalog endpoint.
* Write studio validates JSON syntax and surfaces backend validation errors; it does not duplicate
  the engine's schema validation client-side.
* Follow mode on `/changes` is explicit cursor state; no background polling/WebSocket is enabled.
* Fixed-date demo data requires `NC_RETENTION_DAYS=0` (or `--no-workers`) when the engine is started
  with workers, otherwise `retention.gc` removes old metric segments.
