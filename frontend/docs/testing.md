# Testing report

Everything below was run from `frontend/` on 2026-12-18 (Asia/Shanghai) against the checked-in
canonical scenario (`seed/`), on macOS arm64, Rust 1.99.1, Node 24.14, Playwright 1.66 with system
Chrome; the NC-019 lint/CI rerun and the 47-test e2e rerun were on 2026-12-19 (25.4 s).
Commands are reproducible from a clean checkout.

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings   # clean since NC-019 (0 warnings)
./scripts/test.sh     # cargo test: 29 unit + 51 integration tests
./scripts/smoke.sh    # real stack, HTTP smoke: 214/214 checks
./scripts/e2e.sh      # real stack, Playwright: 47/47 tests (00-screenshots … 04-ops)
```

## Summary

| Suite | Command | Result | What it proves |
|---|---|---|---|
| Rust unit | `cargo test --lib` | **29 passed** | Time/prop/parse helpers, theme redirect safety, graph layout determinism/bounds, chart geometry, canonical seed payloads/timeline/shortcut links |
| Rust in-process routes | `cargo test --test routes` | **17 passed** | Shell + overview, hashed assets & immutable cache headers, security headers, 404 inside shell, backend-unreachable 502, degraded health, theme cookie lifecycle, AS OF/DURING/DIFF (including belief `tx` propagation to DIFF's two snapshots and table links), combined-row pagination (cursor/next, exact fit, dangling-edge rule, URL filters), unified 405/413/415/422 error panels, validation + backend errors |
| Rust in-process pages | `cargo test --test pages` | **34 passed** | Traverse (incl. metric-window validation and node pagination / no false-positive caveat), path (metric/hop routes, local window validation, backend window-error mirroring, no stale NC-009 warning), history (positive-length timeline, no zero-length warning, version pagination), metrics (raw/step/404/picker + valid-time-only boundary copy), changes (cursor paging inside a commit, `has_more`, `gap`/`oldest_cursor`, invalid cursor, caught-up empty state), write (all batches, invalid JSON, backend error, seed order, PRG), jobs (async run-now/PRG, sync `--no-workers` success/failure without polling, workers-disabled warning, missing selection), API reference (capability groups, typed-schema wording, removal of old OpenAPI/capabilities caveats) |
| HTTP smoke | `./scripts/smoke.sh` | **214/214 checks** | Fresh real stack: every page, query pagination/exact-fit/URL filters, 400/405/413/415/422 JSON error envelopes, validation (incl. overlay/history windows), DURING/history semantics and `tx=1`, anchor accounting, capability groups/OpenAPI schema copy, change-feed pagination, topology-tx/metric-time and pagination/error boundary copy, assets, theme POST, real write persistence, draft preservation, job run flash, backend state |
| Browser E2E | `./scripts/e2e.sh` | **47/47 tests** | Real browser flows across every page, real writes verified through the backend, mobile modal nav, keyboard/labels/tables, graph pan/zoom and pagination, chart hover, clipboard copy, screenshots + zero console errors |
| Formatting | `cargo fmt --check` | **clean** | Standard rustfmt; Topcoat `view!` bodies are preserved as tokens |
| Clippy | `cargo clippy --all-targets -- -D warnings` | **clean** | Rust 1.99 lint gate (27 lib + 4 test lints fixed in NC-019; no `#[allow]` added) |
| Compiler | `cargo check --message-format=short` | **0 errors, 0 warnings** | Clean build of lib, binary and tests |

Rust total: **80 tests** (29 + 17 + 34).

## Rust test harness

`tests/support/mod.rs` starts a tiny HTTP server on an ephemeral loopback port (raw `tokio` TCP, no
extra dependency) that replays JSON fixtures captured from the real backend during the API audit
(`tests/fixtures/`), and constructs the Topcoat `Router` from the library (`netchronicle_console::router`)
with a synthetic `AssetBundle` (`AssetId::new("netchronicle_console", "public/...")`). This makes the
suite hermetic: no engine process, no Topcoat CLI, no asset bundle on disk, no network. The mock also
implements the few quirks that matter for tests: `/v1/changes` honours opaque `cursor`/`since` and
`limit` (including pages cut inside a commit, `has_more` and boundary-normalized `next_cursor`);
`/v1/graph/{as-of,during,diff}` echo a supplied `tx` (and the DURING/DIFF fixtures include
`"tx": null`); query fixtures are in deterministic id order and the mock slices AS OF/DURING/DIFF
(combined nodes-then-edges), HISTORY (versions) and TRAVERSE (visited nodes, `via` edges) by
`cursor`/`offset`/`limit`, returning the same `total`/`count`/`has_more` metadata as the backend;
missing series return the real `series {name} on relation 1` message; and the canonical
traverse/path scenarios route with or without metric predicates.

See [fixture-refresh.md](fixture-refresh.md) for the fixture contract, refresh steps and gate.

Fixtures were captured from the seeded engine, not hand-written: `health`, `stats`, `capabilities`,
`jobs`, `job-metrics-flush`, `changes`, `as-of-k5` (with and without metrics), `as-of-k12`,
`during-k0-k20`, `diff-k5-k17`, `traverse-t1`, `traverse-t2`, `path-p1`, `path-p2`, `path-p4`,
`history-api7d9`, `metrics-rps-raw`, `metrics-rps-step`, `metrics-latency-raw`.
The `stats` fixture carries the NC-018 anchor counters (`anchors`/`full_snapshots` 14,
`delta_versions` 2, `absent_markers` 4, `anchor_ratio` 0.7 on the canonical 20-version state), and
the `capabilities` fixture includes the complete write/read/job/docs endpoint groups.

Notable coverage details:

* **Status mirroring** — backend 400/404/405/413/415/422/503 and an unreachable backend produce the
  same HTTP status from the console, a styled error panel with the backend code/message (explicit
  titles for method/body-size/media-type/body-shape errors), and a `Retry` link.
* **Metric windows** — `/path` with `weight=metric` rejects a missing window locally without
  calling the backend, rejects an inverted window locally, and mirrors backend 400 window errors
  with the engine message and `Retry`. `/traverse` rejects an inverted window locally (the backend
  also answers 400 for missing/empty metric windows). Fixtures assert `hops == edges.length` and
  `nodes.length == hops + 1`, and the old NC-009 warning/wording is gone from the page and `/api`.
* **DURING & history** — DURING renders the positive-length/effective-interval explanation and
  effective edge intervals (no "endpoint liveness at version start" caveat); history renders
  positive-length resolved intervals and states that zero-length versions are omitted, with no
  NC-010b badge/alert. Fixtures assert every DURING/history row has positive length, and `/api`
  documents the contract under "DURING and history" instead of an NC-010 caveat.
* **Query pagination & existence** — `/graph` pages the combined nodes-then-edges stream
  (limit=3: 3 nodes / 2 nodes+1 edge / 3 edges / 2 edges; exact-fit limit=11 not truncated); a page
  cut inside nodes has no edge rows. DIFF pages node deltas then edge deltas while `summary` keeps
  full counts. `/traverse` pages visited nodes (`nodes 1–1 of 3`, `2–2`, `3–3`, preserving
  start/at/depth/direction/limit, exact-fit not truncated) and no longer shows the
  "false positive"/"Traversal may be truncated" caveat. `/history` pages 3 versions with the
  window/tx/limit preserved. `/path` copy says absent endpoints are 404 before search; a live
  disconnected pair yields the "No route found" empty state. Local malformed cursors are 400
  without calling the backend.
* **Unified errors** — `/api` “Errors and validation” documents 400/404/405/413/415/422/500/503,
  unknown-field policy and validation rules; routes tests render mocked 405/413/415/422 envelopes
  through the shared error panel (status + code + Retry). Smoke/e2e hit the real backend for
  malformed JSON, wrong shape, missing content type, missing query, invalid path, wrong method,
  overlay-without-window and inverted history window.
* **Anchor accounting, capabilities and schemas** — the overview renders
  `14 anchors · 70.0% full snapshots · 4 absent markers` from the separated counters (Absent
  markers are not called full snapshots); `/api` shows job/docs endpoint groups and the
  “typed component schemas / ErrorEnvelope” wording, and tests assert the old “lacks component
  schemas” / “omits jobs” caveats are gone. The real OpenAPI schema/required/enum/$ref tests live
  in `crates/nc-server/tests/http.rs` / `api/openapi.rs`; the console fixture follows the same
  capabilities shape as the measured backend response.
* **Topology tx vs metric time** — `/graph` sends `tx` for AS OF, DURING and DIFF; DIFF passes
  the same `tx` to both `/v1/graph/as-of` snapshots, shows `tx N` (or `latest belief`), keeps it
  in tabs/reverse-diff/window-end/action links, and rejects a malformed `tx` locally. `/metrics`
  and `/api` state that metric samples are valid-time only/latest-wins with no commit dimension,
  that `tx` filters topology only, and that the metrics endpoint has no `tx` parameter.
* **Change feed cursor & gaps** — `cursor`/`since` are mapped to the opaque feed cursor; `limit=2`
  returning two of commit 1's events yields `next_cursor 1.1`, `has_more` and the
  "More events are available" info alert without any NC-011 warning or 100000-limit retry. Custom
  mock pages exercise `gap: true` with `oldest_cursor` (resume link) and with an empty ring (resync
  guidance); a caught-up empty page at `cursor=8` shows "No changes after cursor 8" without a gap.
* **Write studio** — all three batch types round-trip through PRG redirects with structured flash
  params; invalid JSON never reaches the backend; backend validation errors preserve the draft; the
  seed action posts exactly the ten canonical batches in order and redirects to `/write?...seeded=1`
  or `/?seeded=1`.
* **Jobs** — with workers enabled, `wait_for_run` treats `pending`/`queued`/`running` as
  non-terminal, follows the queued run to `succeeded`, and redirects with
  `ran`/`run`/`status`/`detail`. With `--no-workers`, a `queued:false` response carrying
  `status`/`detail`/`error` redirects immediately without polling; a synchronous failure renders
  the PRG failure flash. The workers-disabled banner explains that manual runs execute
  synchronously while periodic jobs do not fire.
* **Theme** — System removes the cookie (only if present), Light/Dark pin it, `next` accepts only
  local paths, and a dark cookie renders `data-theme="dark"` on `<html>`.

## Smoke test

`scripts/smoke.sh` runs `scripts/stack.sh up` (build backend if missing, build console + bundle,
fresh data dir, seed, random free ports), sources the generated `env.sh`, runs
`scripts/smoke_check.py`, and tears the stack down in an EXIT trap. Checks include:

* every page (including guidance states `GET /traverse`, `/path`, `/history`, `/metrics`), headings
  and key content; DURING positive-length/effective-interval copy and history zero-length-omitted
  copy; query pagination (`rows 1–3 of 11`, `Next page`, `nodes 1–1 of 3`, `versions 1–1 of 3`),
  exact-fit/URL/filter cases; change-feed commit-internal pagination (`next_cursor 1.1`, `has_more`,
  "More events are available"); 400 validation (bad limit, missing selectors, inverted window,
  metric weight without a window, bad timestamp); 8 direct-backend JSON error-envelope checks
  (malformed JSON 400, wrong shape 422, missing content-type 415, missing query 400, invalid path
  400, wrong method 405, `metrics=true` without window 400, inverted history window 400);
  404 inside the shell; unreachable/validation error panels;
* hashed asset URLs served with `Cache-Control: public, max-age=31536000, immutable`; security
  headers on pages; theme POST → cookie → dark markup; theme `next` sanitization;
* real writes: seed canonical scenario, entity batch persist verified through
  `GET /v1/entities/container/e2e-smoke/history`, invalid JSON draft preservation, job run →
  303 → flash; final health/stats/topology/metrics assertions.

Result of the last run: **214/214 smoke checks passed — SMOKE OK**.

## Browser E2E

`scripts/e2e.sh` starts a fresh stack and runs Playwright (`channel: "chrome"`, `workers: 1`,
baseURL from `E2E_BASE_URL`, backend URL from `E2E_BACKEND_URL`). Specs:

| Spec | Tests | Highlights |
|---|---|---|
| `00-screenshots.spec.mjs` | 2 | Captures `docs/screenshots/*.png`; fails on any console error, page error or ≥400 response |
| `01-shell.spec.mjs` | 8 | Overview + seeded stats incl. `14 anchors · 70.0% full snapshots · 4 absent markers`; every sidebar destination renders one `<h1>`; theme System/Light/Dark + cookie; mobile modal nav (Escape, link navigation, return focus, no horizontal overflow); skip link, labelled controls, table regions/captions/scopes; 404; invalid `limit=0` → 400 + preserved form; backend timestamp 400 |
| `02-graph.spec.mjs` | 8 | AS OF + metric overlay; DURING positive-length/effective-interval semantics and belief `tx=1` (5 nodes, 0 edges; links keep tx); DIFF stats/tone counts and `tx=1` empty diff with reverse-diff keeping tx; node/edge clicks; zoom/pan/reset; empty result; DURING required-field validation + `aria-invalid` bridge; combined-row pagination (limit=3 inside nodes → node+edge page → edges-only → last, exact-fit limit=11 no Next, DIFF limit=2 with unchanged summary) |
| `03-query.spec.mjs` | 15 | Traverse T2/T1/empty/validation/404 and node pagination; Path P2/P1/P4/failover/metric-window validation/no stale inconsistency warning, live disconnected pair (no route) vs absent endpoint (404); history positive-length timeline/picker/404 + version pagination; metrics raw chart + hover readout + chips, step buckets, 404 + picker, valid-time-only boundary copy |
| `04-ops.spec.mjs` | 14 | Change feed cursor paging across commit boundaries (`next_cursor 1.1 → 1.3 → 2.0`), boundary normalization, `has_more`, links, follow state; write studio samples/invalid JSON/entity/relation/metrics writes verified through the backend/seed; jobs Run now for metrics.flush + catalog.persist via PRG; API reference capability groups (job/docs endpoints), typed-schema wording, 17 endpoints, single-writer/metric-window/DURING-history/topology-tx-and-metric-time/query-pagination/errors/change-feed caveats, Swagger/OpenAPI links, clipboard copy; direct-backend unified JSON error-envelope checks |

Result of the last run: **47 passed (25.4 s; NC-019 rerun after clippy cleanup)**.

Notes:

* `00-screenshots` runs first on the freshly seeded stack so counts and commit sequences match the
  canonical scenario. `01`–`04` mutate state in order: `04-ops` writes `e2e-entity-1`, a relation and
  a metric sample, then re-seeds; `01`/`03` assertions that depend on pristine canonical counts run
  before those writes.
* The jobs spec does not assume the manual run is the first row or that scheduled runs already
  exist: scheduled runs (`metrics.flush` every 10 s, etc.) can interleave. It matches the manual
  run by trigger and checks the success flash, URL status and PRG reload. Synchronous
  `--no-workers` manual runs are covered by the in-process Rust page tests and server crash tests.
* `scripts/stack.sh` runs the backend with `NC_RETENTION_DAYS=0` so the fixed 2024 metric segments
  are not deleted by `retention.gc`; without it, `/metrics` data disappears after the job runs.
  It also accepts `NC_NO_WORKERS=1` to exercise synchronous manual runs against the real stack;
  graceful stack shutdown allows up to 20 s for in-flight jobs to drain before SIGKILL.

## Screenshots

Generated by `00-screenshots.spec.mjs` into `docs/screenshots/`:

| File | View |
|---|---|
| `home-light.png`, `home-dark.png` | Operations overview, light / dark |
| `graph-asof-metrics.png`, `graph-asof-dark.png`, `graph-diff.png` | Graph explorer AS OF with metric overlay (light/dark) and DIFF K5→K17 |
| `traverse-t2.png`, `path-p2.png` | Traverse T2 and metric-weighted path P2 |
| `history-api7d9.png`, `metrics-rps.png` | Entity history timeline and R1 rps chart |
| `changes.png`, `write.png`, `jobs.png`, `api.png` | Operations pages |
| `mobile-home.png`, `mobile-nav.png` | 390×844 viewport and the open navigation dialog |

## CI gates (NC-019)

- `.github/workflows/ci.yml` `frontend` job (Rust 1.99.1, Node 24, Python 3.12) runs
  `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`,
  `cargo test --locked` (80), builds the locked release backend, runs `scripts/bundle.sh` and
  `scripts/smoke.sh` (214 checks). Required on push main / PR.
- `.github/workflows/e2e.yml` (weekly Sunday 04:00 UTC + `workflow_dispatch`) runs
  `cd e2e && npm ci` then `scripts/e2e.sh` against a fresh stack; failure artifacts include
  `e2e/test-results` and stack logs. Playwright is **not** a per-PR gate (system Chrome + Node 24);
  run it locally with `./scripts/e2e.sh`. `npm ci` requires `frontend/e2e/package-lock.json`.
- Fixture contract/refresh: [fixture-refresh.md](fixture-refresh.md); PRs touching a backend
  contract must refresh fixtures and tick the PR template. CI runs the fixture sanity test and the
  live-stack smoke, so stale mocks surface quickly.
- Full local pre-PR command list and toolchain policy: [CONTRIBUTING.md](../../CONTRIBUTING.md).
  CI static validation used actionlint + shellcheck; no GitHub runner was executed from this
  checkout.

## Known gaps / manual checks

* No automated cross-browser run (only system Chrome); CSS uses Baseline features (`:has()`,
  container queries, `color-scheme`, native `<dialog>`) supported by current Chrome, Firefox and
  Safari 17.5+.
* No automated pixel-diff/visual-regression baseline; screenshots are for documentation and are
  eyeballed.
* No automated page-load performance gate in the frontend workspace. The NC-015/NC-016 scale
  check in [docs/performance.md](../../docs/performance.md) exercised the key console pages
  against a 10,050-entity/100,000-relation fixture (all HTTP 200, no timeout). After NC-016 the
  full-page metric overlay is 0.39 s (was 9.3 s; backend 0.066 s, was 9.06 s); traverse/path
  pages remain ~0.72 s because the BFF resolves a full snapshot for labels, and the `/metrics`
  picker is 1.76 s / 54 MB. Those are recorded follow-ups, not frontend contract changes.
* Clipboard copy is tested with Playwright clipboard permissions; without permission the JS falls
  back to selecting the text and says "Clipboard unavailable", which is covered by the E2E
  announcement regex but not by a separate no-permission test.
