# Changelog

All notable changes to NetChronicle are recorded here. This project follows a lightweight
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) style; versions are release candidates
until explicitly tagged.

## [v0.4.0] — 2026-12-24

**Status: internal preview — not production-ready.** This release adds offline load-test
comparison, the analysis API and console page, and container images on top of v0.3.0. The
workspace, console and asset-bundle versions are now `0.4.0`; the release is identified by the
`v0.4.0` tag. The [v0.4.0 gate](docs/release-v0.4.0.md) records the evidence and remaining
sign-off items.

### Added

- **Offline load-test comparison** (`netchronicle analyze`, crate `nc-analysis`): imports k6 and
  Tempo service-graph exports, seals immutable runs and writes a reproducible JSON/Markdown report
  with comparability, topology and metric differences, ranked leads and upstream impact. Verified
  with synthetic data only; see [examples/README.md](examples/README.md#offline-load-test-comparison).
- **Analysis API and console page**: seven `/v1/analysis` operations (26 JSON operations in total)
  with reader/writer separation and bounded writes, plus **Release comparison** in the console for
  uploads, side-by-side reports, evidence drill-down and export.
- **Container images**: a multi-stage `Dockerfile` builds the server and console (asset bundle via
  `frontend/tools/bundle`), `docker-compose.yml` runs both from published images, and
  `scripts/docker-publish.sh` builds, tags and pushes `zhuyanxi/netchronicle-server` and
  `zhuyanxi/netchronicle-frontend`.

### Compatibility and validation

- `netchronicle analyze` works on files only and never opens the database; it requires a new
  `--store` directory. Existing v0.3.0 data directories need no migration.
- Backend **293** default / **366** all-features tests pass (default also on MSRV 1.88.0),
  frontend **117** tests pass, and fmt plus clippy (`-D warnings`) and rustdoc are clean in both
  workspaces. `scripts/test-tenancy.mjs` passes, the link checker reports **267** targets, and
  benchmark smoke is **115/116** (the RSS probe is unavailable in this sandbox). The release
  binary reports `netchronicle 0.4.0`.
- Hosted CI has not observed the release commit; tenant/OIDC browser e2e acceptance remains
  unexecuted (no target IdP or browser specs were available).

## [v0.3.0] — 2026-12-19

**Status: internal preview / limited pilot — not production-ready.** This release includes the
complete NC-001–NC-022 remediation programme from the v0.2 release candidate plus the
multi-tenant, OIDC and metric-revision work below. The workspace, console and asset-bundle
versions are now `0.3.0`; the release is identified by the `v0.3.0` tag. The
[v0.3.0 gate](docs/release-v0.3.0.md) records the evidence and remaining sign-off items.

### Added

- **Multi-tenancy** (`NC_TENANTS_FILE`): an operator-controlled JSON policy defines RSA/JWKS
  verification, an issuer and audience, and per-subject `reader` / `writer` / `admin` grants.
  Each tenant is mounted at `/tenants/{name}/v1/...` with its own data directory, scheduler and
  database. Tenant mode is mutually exclusive with `NC_API_TOKEN`.
  `scripts/test-tenancy.mjs` verifies storage isolation, invalid-token rejection and
  role-based write access against a live server.
- **Console OIDC login**: authorization code + PKCE, an `__Host-` session cookie, HTTPS-only
  issuer and redirect validation, and server-side access-token forwarding. Sessions are
  in-memory, expire within one hour, and are not shared across restarts or replicas.
- **Metric transaction time**: SQLite catalog schema v2 adds `metric_commits`,
  `metric_revisions` and `metric_rollups`. `POST /v1/metrics` returns `metric_tx`; relation
  metric reads accept `metric_tx` to select the newest retained revision at or before it for
  each timestamp. History starts at the v2 upgrade and is subject to retention.
- **Bounded compaction**: `catalog.persist` merges up to 32 newest segments (8 MiB total)
  within one UTC hour while preserving raw samples and pending points.
- CI test logs are captured and failing Rust test names are annotated in the workflow summary.

### Changed

- `POST /v1/metrics` now acknowledges accepted samples only after a successful local segment
  flush and catalog publication, including with `--no-workers`. A timeout or error is
  ambiguous, not a rollback. Direct callers of `Database::ingest_metrics` must still call
  `flush_metrics` for durability.
- The architecture invariant "SQLite holds metadata only" becomes "SQLite holds metadata,
  metric revisions and rollups". Topological `tx` and metric `metric_tx` are independent.
- README, README.zh-CN, `docs/api.md`, `docs/architecture.md`, `docs/operations.md` and the
  console BFF describe OIDC/tenants, durable ACK, `metric_tx` and bounded compaction.

### Compatibility and validation

- Catalog v1 directories are migrated in place to schema v2 on open; back up before upgrading.
  The tenant data root must be private and new. HTTP metric ACK is synchronous from this
  change, so ingest latency includes segment creation and fsync; it is no longer a
  buffered-only acknowledgement.
- Backend **253** default / **326** all-features tests pass, frontend **106** tests pass, and
  fmt plus clippy (`-D warnings`) are clean in both workspaces. `scripts/test-tenancy.mjs`,
  the link checker (255 targets) and benchmark smoke (115/116; the RSS probe is unavailable
  in this sandbox) were run. Backend tests also pass on MSRV 1.88.0, and the release binary
  reports `netchronicle 0.3.0`. Tenant/OIDC browser e2e and CI jobs for these paths are not yet
  wired up, and hosted CI has not observed this worktree.

## [v0.2 release candidate] — 2026-12-19

**Status: release candidate / internal preview — not production-ready.** The repository version
remains `0.1.0` until the release tag; this entry covers the remediation programme
(NC-001–NC-022), which closed the P0/P1 set and the documented P2 engineering, performance,
security, website and documentation work. See the [release gate](docs/release-checklist.md),
[remediation plan](docs/remediation-tasks.md) and [operations guide](docs/operations.md).

### Highlights

- **Correctness and durability (NC-002–NC-014).** Torn-WAL repair on recovery, symbol/id
  high-water restoration, atomic batch commits with full pre-validation, single-flight checkpoints,
  metric-flush recovery/GC safety, single-writer `data.lock`, fenced worker leases, correct
  metric-weighted PATH and required metric windows, DURING endpoint-liveness/positive-length
  intervals, a commit-internal change-feed cursor, optional belief `tx` on DURING/DIFF, and
  deterministic/paginated query results with one JSON error envelope.
- **Performance (NC-015–NC-016).** Reproducible full/smoke benchmark harness, node→type adjacency
  indexes, O(1) interned-symbol lookup, liveness-only chain checks, owner→series index, a bounded
  decoded-segment cache and page-local HTTP metric overlays. Three-run medians against the NC-015
  all-up baseline: AS OF ~102→40 ms, DIFF ~198→45 ms, TRAVERSE 3.2→0.87 ms (12.2→0.06 with a
  metric predicate), PATH 17.7→4.84 ms (23.5→0.14 metric), 200-edge engine overlay 613→11.8 ms,
  metric range 97.6→0.17 ms; HTTP `as_of?metrics=true&limit=10250` 9.06→0.066 s and the console
  overlay page 9.31→0.394 s. 116/116 sanity checks and 15 checksums match the baseline.
  Details, targets and recorded borderline misses are in [docs/performance.md](docs/performance.md).
- **CLI/configuration, stats and contracts (NC-017–NC-018).** Flag > env > default precedence with
  strict validation, read-only `info` (opt-in `info --create`), non-idempotent
  `demo` refuses non-empty directories unless `--force` and bounds `--windows` to 1..=1000;
  corrected anchor accounting (`full_snapshots`/`delta_versions`/`absent_markers`), typed
  OpenAPI 3.1 schemas, `to=now` history default, complete capabilities groups and uniform
  `{error:{code,message}}` responses.
- **Engineering and docs (NC-019–NC-020).** GitHub Actions matrix (backend MSRV **1.88.0** and
  current **1.99.1**; frontend **1.99.1**/Node 24; benchmark smoke; link checker),
  weekly/manual Playwright workflow, PR/issue templates, contribution guide, Apache-2.0 licence
  aligned with metadata, zero rustdoc/clippy warnings, fixture refresh workflow; static website
  re-positioned around the existing Topcoat console, and `examples/smoke.ps1` rewritten (58
  assertions, readiness wait, `rps avg >= 130` metric traversal that actually crosses an edge)
  with a bash/Python equivalent.
- **Security, health and observability (NC-021).** Optional bearer auth (`NC_API_TOKEN`, default
  off), allow-listed CORS (`NC_CORS_ORIGINS`), per-peer token-bucket rate limiting, concurrency
  gate and request timeout; `/v1/health/live`, `/v1/health/ready` (200/503 with live storage
  probes: SQLite quick-check, snapshot/WAL readability, metric-segment presence) and enriched
  `/v1/health`; Prometheus `GET /metrics`; structured access logs with `x-request-id`; console
  BFF auth/timeouts, 401/403/408/429/503 UX, dynamic `/api` security/limits text, CSRF
  Origin/Sec-Fetch-Site guard and operator runbook [docs/operations.md](docs/operations.md).
- **Documentation release closure (NC-022).** Bilingual READMEs, API/architecture/operations/
  testing/performance docs, `docs/frontend-api-inventory.md` marked as a historical audit snapshot,
  screenshots refreshed for the NC-021 UI, release notes and [release gate](docs/release-checklist.md).
  Also fixed the relation-metrics route template so its query-duration label counts, clarified the
  capabilities note, and serialized real-server `crash_recovery` tests to remove a port race.

### Compatibility and upgrade notes

- **No data-directory migration is required from the late P0/P1 checkouts.** `snapshot.ncs`,
  `graph.wal`, `seg-*.ncm` and `meta.db` keep their format versions; derived indexes are rebuilt
  in memory. An older pre-NC-008 directory is opened with the same layout; the new `data.lock`
  is created at startup, and orphaned scheduler state is reclaimed after a verified stale lock.
  Always back up before upgrading and stop the server first ([docs/operations.md](docs/operations.md)).
- **New toolchain floor: backend Rust 1.88** (was documented as 1.82, which cannot parse the
  current locked dependency manifests). The frontend workspace requires Rust 1.99 / edition 2024,
  Node 24 for Playwright and Python 3 for smoke/seed scripts. CI runs backend 1.88.0 and 1.99.1.
- **New optional backend environment variables, all off/backward-compatible by default:**
  `NC_API_TOKEN`, `NC_CORS_ORIGINS`, `NC_REQUEST_TIMEOUT_MS` (default 30 000; 0 disables),
  `NC_RATE_LIMIT_RPS`, `NC_RATE_LIMIT_BURST`, `NC_MAX_IN_FLIGHT`. The **default 30 s request
  deadline** is new; set it to `0` if you rely on longer server-side requests. See the README
  configuration table and [docs/operations.md](docs/operations.md).
- **Console environment:** `NC_API_TOKEN` is read server-side and never sent to the browser;
  `NC_API_CONNECT_TIMEOUT_MS` (3000), `NC_API_TIMEOUT_MS` (15000), `NC_JOB_WAIT_MS` (5000) and
  `NC_CONSOLE_ALLOWED_ORIGINS` are new. Timeouts invalidly spelled or out of range warn and fall
  back to defaults. The console has no built-in login; keep it on loopback or behind an
  authenticated reverse proxy/TLS.
- **API surface changes since `0.1.0`:**
  - JSON operations are now **19** (adds `GET /v1/health/live`, `GET /v1/health/ready`); OpenAPI
    and capabilities are updated, with typed schemas for the health/auth/limit fields.
  - All failures use the JSON `ErrorEnvelope` except readiness 503 (which returns the health
    payload). New codes: `unauthorized`, `invalid_token`, `cors_origin_denied`, `request_timeout`,
    `rate_limited`, `overloaded` (existing codes unchanged).
  - Readiness is 200/503; `GET /v1/health` remains 200 and now carries `ready`/`degraded` plus
    `storage`, `security`, `limits` and `checks`.
  - Query responses use deterministic pages with `cursor`/`next_cursor`/`offset`/`limit`/`total`/
    `count`/`has_more`; the change feed uses an opaque `cursor`/`next_cursor` (legacy
    `since=<commit_seq>` requests remain accepted). Zero-length same-`valid_from` versions are
    omitted from history/DURING; `tx` applies to topology only, metrics stay valid-time-only.
  - `limit=0` is clamped to 1 on the API (the console validates it as 400); `--windows` is capped
    at 1000; `demo` refuses non-empty directories unless `--force`; `info` is read-only by default.
- **Licence:** the project is licensed under **Apache-2.0**. The `LICENSE` file now carries the
  Apache-2.0 text (it previously contained MIT text while manifests/README declared Apache-2.0),
  with a `NOTICE`. The project owner confirmed Apache-2.0 on 2026-12-19; all manifests, READMEs
  and website metadata agree.
- **Release/development state:** metrics ACK is still buffered, not durable until flush; graph
  writes are not idempotent (blind retries append versions). The change feed is an in-memory ring
  (not restored from WAL), so a restart reports a gap for old cursors. `metrics=true` overlays and
  metric weights are computed from currently stored samples regardless of `tx`.

### Known limitations and remaining backlog

- **Deployment/security:** single static bearer token (no RBAC, token rotation or multi-tenancy);
  rate limiting is per socket peer IP (no `X-Forwarded-For` trust) and in-memory; CORS has no
  credentials; the console has no login and the CSRF guard is not authentication. Bind loopback or
  use an authenticating proxy/TLS. Request timeouts do not cancel a write already running in
  `spawn_blocking` (it may still commit); readiness probes re-read snapshot/WAL and check segment
  files (probe at ~10 s intervals, not in a tight loop); Swagger UI has no bearer securityScheme
  when `NC_API_TOKEN` is set (use curl/your HTTP client). There is no CORS-enabled real-stack smoke
  suite; that path is covered by backend tests and frontend mocks. GitHub Actions workflow files
  were statically validated (actionlint/shellcheck) and their commands exercised locally, but the
  hosted run is not observed by this repository checkout.
- **Storage/scale:** no compaction/rollup, retention deletes whole metric segments, exact p99 (no
  sketches), single writer only, no incremental snapshots/cold-tier storage, no metric transaction
  time, no online schema migration.
- **Frontend:** Chrome-only E2E (Firefox/Safari, visual-regression and accessibility automation
  remain backlog), no page-load performance gate, `frontend/e2e` is scheduled/manual rather than a
  per-PR gate, and screenshots are regenerated in default no-token mode (auth-mode screenshots are
  not kept). The `/metrics` picker is a 54 MB response and traverse/path pages remain BFF-bound at
  ~0.7 s on the 10k fixture.
- **Website/examples:** the website is a static explainer/docs browser (no API calls; demo canvas
  frames are illustrative); examples apply to a fresh API-only sweep, not the console's canonical
  2024 data. The full list of out-of-scope items is in
  [docs/remediation-tasks.md §8 Backlog](docs/remediation-tasks.md#8-backlog本轮不做需另行设计排期).

### Verification at release candidate

Backend default **248** / `--all-features` **321** tests (Rust 1.88.0 and 1.99.1), fmt, clippy
(all targets/features, `-D warnings`) and `RUSTDOCFLAGS=-D warnings cargo doc`; frontend **103**
tests, clippy/fmt, default smoke **253/253** and auth smoke **260/260**; default e2e **48 passed +
1 auth-only skipped** (49 tests, ≈26–30 s) and auth e2e 01–04 **47/47** (≈16–20 s); benchmark smoke
**116/116**; link checker passes (relative Markdown/HTML/website links); 14 screenshots refreshed.
The real-server `crash_recovery` tests were serialized in NC-022 to remove a pre-existing helper
free-port race (three consecutive target runs plus full all-features runs on 1.88.0/1.99.1 pass).
Full evidence is in [docs/release-checklist.md](docs/release-checklist.md) and
[docs/testing.md](docs/testing.md).

### Documentation map

[README](README.md) · [API contract](docs/api.md) · [Operations](docs/operations.md) ·
[Architecture](docs/architecture.md) · [Performance](docs/performance.md) ·
[Testing](docs/testing.md) · [Remediation plan](docs/remediation-tasks.md) ·
[Release checklist](docs/release-checklist.md) · [Console](frontend/README.md) ·
[Historical API inventory](docs/frontend-api-inventory.md)
