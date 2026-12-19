# NetChronicle HTTP API & Feature Inventory (for the Topcoat frontend) — historical snapshot (2026-12-15, commit 71c4411)

> [!WARNING]
> **Historical audit snapshot — do not use this document as the current API contract.**
> It records the state of commit `71c4411` on 2026-12-15. NC-008–NC-022 subsequently changed
> many of the findings below and this body was intentionally left as audit evidence. In
> particular, the current product **has** CORS/auth/request IDs/rate limits/timeouts (optional,
> NC-021), `data.lock` single-writer locking and fenced leases (NC-008), 19 JSON operations
> (including `/v1/health/live` and `/v1/health/ready`), deterministic paginated queries, a uniform
> JSON error envelope, DURING/DIFF `tx`, metric-window validation, corrected anchor accounting,
> typed OpenAPI schemas and a required release gate. The “Post-audit changes” block below lists
> the main corrections. For current behaviour use [docs/api.md](api.md),
> [docs/operations.md](operations.md), [docs/testing.md](testing.md) and
> [docs/remediation-tasks.md](remediation-tasks.md).

Audit date: 2026-12-15. Repository commit: `71c4411` ("fix: harden metric flush recovery and GC safety"), workspace version `0.1.0`.
Everything in this document was verified against a real `netchronicle` server built from this checkout
(`cargo build --release --bin netchronicle`), running on `127.0.0.1:18080` with fresh temporary data
directories. Raw probe scripts and captured outputs are in `/tmp/nc-api-audit/` (see
[Appendix A](#appendix-a--raw-audit-artifacts)).

Sources read: [README.md](../README.md), [docs/api.md](api.md), [docs/architecture.md](architecture.md),
[docs/testing.md](testing.md), [examples/README.md](../examples/README.md),
[examples/sweep.json](../examples/sweep.json), [examples/smoke.ps1](../examples/smoke.ps1),
`crates/nc-server/src/{main,config,state,demo}.rs`, `crates/nc-server/src/api/*.rs`,
`crates/nc-server/src/workers/mod.rs`, `crates/nc-core/src/query/engine.rs`,
`crates/nc-core/src/graph/{chain,store}.rs`, `crates/nc-core/src/metrics/store.rs`,
`crates/nc-core/src/model.rs`, `crates/nc-meta/src/jobs.rs`, and `crates/nc-server/tests/{http,regressions}.rs`.

> Scope note: the only file written inside the repository is this document. `frontend/` was not touched.

> **Post-audit changes:** this document is a snapshot of commit `71c4411`. NC-008 (2026-12-16)
> subsequently added the exclusive `data.lock` single-writer lock, atomic scheduler leases,
> heartbeat-renewed/fenced job claims, graceful-shutdown draining, and synchronous manual runs for
> `--no-workers`; the console now consumes the synchronous run response. NC-009 (2026-12-16) fixed
> `(node, hops)` PATH search and `hops`/`cost`/`nodes`/`edges` consistency, required non-empty
> metric windows for PATH/traverse (400 instead of `[at, at)` fallback), and removed the NC-009
> console warning. NC-010 (2026-12-16) fixed DURING endpoint-liveness filtering over the window
> (effective edge intervals) and omitted zero-length same-`valid_from` versions from history/DURING,
> removing the NC-010a/010b console caveats. NC-011 (2026-12-17) replaced the `since`/`next_since`
> change-feed contract with opaque `cursor`/`next_cursor` values (commit-internal `event_index`),
> `has_more`, `gap` and `oldest_cursor`, removed the NC-011 pagination caveat, and stopped WAL replay
> from repopulating the change ring. NC-012 (2026-12-18) added optional belief `tx` to DURING and
> DIFF (DIFF applies one `tx` to both snapshots and endpoint liveness), documented and surfaced the
> boundary that transaction time applies to topology only while metric samples are valid-time
> only/latest-wins with no commit dimension, and removed the old "DURING/DIFF have no tx" caveat.
> NC-013 (2026-12-18) added deterministic ordering (nodes/deltas by id, then edges; adjacency by
> relation id), combined-row offset pagination (`cursor`/`next_cursor`, `offset`, `limit`, `total`,
> `count`, `has_more`; exact-fit is not truncated), and 404 existence checks for TRAVERSE starts and
> PATH endpoints (including absent `src == dst`). NC-014 (2026-12-18) replaced all plain-text
> extractor rejections and the empty 405 with the uniform `{error:{code,message}}` envelope
> (`invalid_body` 422, `unsupported_media_type` 415, `payload_too_large` 413,
> `method_not_allowed` 405) and added window/history/step/enum validation. Sections below that
> describe plain-text extractor failures, unstable ordering, missing pagination or the old
> "DURING/DIFF have no tx" state are **historical audit evidence only**. Treat `docs/api.md` as the
> current contract and this inventory as the historical audit behind the console.
> NC-015 (2026-12-18) added the reproducible benchmark harness and `docs/performance.md`. NC-017
> fixed CLI/env precedence and strict validation, made `info` read-only by default
> (`info --create` opts in), and made `demo` reject non-empty directories unless `--force`
> (with `--windows` bounded to 1..=1000). NC-018 fixed anchor accounting (Absent markers are no
> longer counted as full snapshots; `full_snapshots`/`delta_versions`/`absent_markers` added),
> history's default `to` is now the server clock, capabilities lists all 17 JSON operations in
> write/read/job groups plus docs, and OpenAPI now carries typed request/response schemas and a
> shared `ErrorEnvelope`. Numbers and caveats below that predate those changes are historical.
> NC-016 (2026-12-18) added node→type adjacency indexes, O(1) symbol lookups, a bounded decoded
> segment cache and page-local HTTP metric overlays. It changes performance only, not the API
> contract or field shapes; the measured post-NC-016 results are in `docs/performance.md`.
> NC-019/NC-020 (2026-12-19) changed CI/tooling, the static website and examples smoke only; the
> console API surface and fixtures below are unchanged.
> NC-021 (2026-12-19) added optional bearer auth/CORS/rate limits/timeouts and the `/v1/health/live`
> and `/v1/health/ready` probes (now 19 JSON operations), plus Prometheus `/metrics` and dynamic
> `/api` security/limits text; the console error/health/`/api` model and fixtures were updated.
> Historical counts/caveats below that say 17 endpoints or "unauthenticated / no CORS" are audit
> snapshots and superseded by `docs/api.md` and `docs/operations.md`.

---

## 0. Executive summary (what matters for the frontend)

> **Superseded audit findings.** Items 1, 3–6, 9–10 and 13–14 describe the 2026-12-15 state.
> CORS/auth/request IDs/rate limits/timeouts, 19 JSON operations, deterministic pagination,
> DURING/DIFF `tx`, the unified JSON ErrorEnvelope and the NC-009/010/011 fixes are current since
> NC-008–NC-021; see the warning at the top and [docs/api.md](api.md).

1. **There is no CORS support.** Verified: no `Access-Control-*` headers on responses, and an `OPTIONS`
   preflight to `/v1/entities` or `/v1/graph/as-of` returns `405 Method Not Allowed` with an empty body and
   an `Allow` header. A browser page served from another origin cannot call the API directly.
   **The Topcoat server should call NetChronicle server-side and render/proxy to the browser** (or put both
   behind one same-origin reverse proxy). Same-origin browser calls are unaffected.
2. **All response timestamps are integer microseconds since the Unix epoch**, except the job endpoints
   (`/v1/jobs*`: `next_run_at`, `last_run_at`, `queued_at`, `started_at`, `finished_at`) which are
   **milliseconds**. Input accepts µs integers, µs strings, RFC 3339 (with `Z` or offset), naive UTC,
   date-only, `now` and empty string.
3. **17 JSON endpoints** plus Swagger UI (`/swagger/`) and OpenAPI (`/api-doc/openapi.json`). All writes return
   `200`; there are no `201`/`204` responses. `GET /v1/query/...` does not exist — traverse and path are
   `POST`. Only `POST /v1/entities|relations|metrics` require a JSON `Content-Type`; job run accepts no body.
4. **Queries are whole-graph / batch reads.** Only `as-of`, `during`, `traverse` and `changes` have a `limit`
   (default 1000, clamped 1..100000); `diff`, `history`, `relation metrics` and `path` have no limit/offset.
   `truncated: true` can be a false positive when the result size **equals** `limit`.
5. **Bitemporal `tx`** (read "what did we believe at commit N") exists only on `as-of`, `traverse`, `path`
   and `entities/.../history`. It is not accepted by `during`, `diff`, `relations/.../metrics` or `changes`.
6. **Known defects are still live in this build** (tracked as NC-009/NC-010/NC-011 in
   [docs/testing.md](testing.md); their `#[ignore]` repros still fail): inconsistent metric-weighted PATH
   under `max_depth`, DURING returning an edge after endpoint death and stale props after same-`valid_from`
   correction, and change-feed pagination dropping commit siblings. Details and mitigations in §4.2.
7. **Retention trap for fixed-date fixtures.** With default workers enabled and `NC_RETENTION_DAYS=7`, the
   periodic `retention.gc` job deletes metric segments whose timestamps are older than 7 days. Seeded 2024
   timestamps are almost 3 years old at audit time and were deleted by `retention.gc` (verified). Run test
   servers with `NC_RETENTION_DAYS=0` (or `--no-workers`). Workers are otherwise useful for job tests
   (automatic flush/checkpoint, manual job execution).
8. **The change feed is in-memory only** (bounded ring, default 65,536 entries), is **not rebuilt from the
   WAL on restart**, and does **not** contain metric ingestion. After a restart `/v1/changes?since=0`
   returns `count: 0` while `stats.graph.commit_seq` is still 8. Live views must reconcile the cursor with
   `stats.commit_seq`/`health.commit_seq` and fall back to a full snapshot.
9. **Two error formats.** Application/engine errors return `{"error":{"code","message"}}` with
   `application/json`. Axum extractor failures return **plain text**: malformed JSON (`400`), schema/type
   errors (`422`), missing/mistyped query or path params (`400`), wrong content type (`415`), oversized body
   (`413`). Wrong method returns `405` with an empty body. Frontend fetch wrappers must handle both.
10. **List ordering is not stable.** `as-of`/`during`/`diff` node and edge arrays follow internal hash-map
    iteration; `traverse`/`path` adjacency across **multiple relation types** follows hash-map key order.
    Sort by `id` in the UI and compare sets in tests. The canonical seed's expected edge sets were stable,
    but edge order sometimes differed between runs (e.g. `[1,2]` vs `[2,1]`).
11. **IDs are dense but only predictable on a fresh data dir.** First seed on an empty dir yields entity IDs
    `1..5` and relation IDs `1..7`. After a restart, new writes allocate from the persisted reservation
    high-water mark (observed `4097` after the first restart, `8193` after another) — never hardcode IDs
    for rows created after a restart.
12. **Graph writes are not idempotent.** Re-sending an entity/relation event appends another version; two
    versions with the same `valid_from` produce a zero-length predecessor (NC-010b). Metric writes are
    keyed by `(relation, metric, ts)` and overwrite on retry, so they are safe to retry.
13. **No auth, no SSE/WebSocket, no compression, no cache headers, no request IDs.** Bind to loopback.
14. Swagger UI has "Try it out", but `/api-doc/openapi.json` uses generic `Value` bodies (no component
    schemas), so it cannot generate a typed client. This document is the typed reference.

---

## 1. Feature map

| Product feature | Engine/API mechanism | Endpoints | Frontend surface |
|---|---|---|---|
| Temporal topology snapshot | `AS OF` point read of every version chain; edges hidden when either endpoint is absent | `GET /v1/graph/as-of` | Topology canvas/table with time scrubber |
| "Existed during window" | `DURING`: any entity/edge with a present interval overlapping `[from, to)` | `GET /v1/graph/during` | Window query / incident interval explorer |
| Structural + property diff | `DIFF`: nodes/edges added, removed, or property-changed between two valid instants | `GET /v1/graph/diff` | Compare view with counters and before/after property table |
| Bitemporal belief | `tx` = commit sequence ("what did we believe at commit N"); `stats.commit_seq` is latest; `/v1/changes` carries `commit_seq` per event | `as-of`, `traverse`, `path`, `history`; commit timeline via `stats.commit_seq` + `changes` | "Belief as of commit" selector; commit timeline |
| Traversal as it was | BFS with `direction`, `max_depth`, `rel_types`, optional metric predicate over `window` | `POST /v1/query/traverse` | Neighborhood explorer / dependency walker |
| Cheapest route | Dijkstra on hop count or aggregated edge metric; missing metric = cost 1.0 | `POST /v1/query/path` | Route finder (hops vs latency weighting) |
| Entity lifecycle history | Per-vertex resolved intervals, absence markers (`present:false`), commit/ingest metadata | `GET /v1/entities/{kind}/{key}/history` | Entity detail timeline with up/down bands |
| Per-edge metric series | Raw points, fixed-step buckets, summary stats (count/sum/avg/min/max/p50/p99) | `GET /v1/relations/{id}/metrics` | Sparkline/chart with raw/downsampled toggle |
| Edge metrics inside snapshot | Aggregated `.avg`, `.max`, `.p99` per metric for each present edge | `GET /v1/graph/as-of?metrics=true&from&to` | Edge color/threshold overlay on topology |
| Incremental change feed | Ordered commit events (`entity`/`relation`, `absent`), cursor `since` → `next_since` | `GET /v1/changes` | Live feed / cache invalidation (with restart fallback) |
| Entity/relation/metric writes | Atomic batches, valid-time events, auto-create, metric columnar/point forms | `POST /v1/entities`, `/v1/relations`, `/v1/metrics` | Collector console / seed fixtures (optional UI) |
| Operations visibility | Health, startup metric reconciliation, engine counters, config, watermarks | `GET /v1/health`, `/v1/stats`, `/v1/capabilities` | Dashboard status cards and warnings |
| Background jobs | 4 persisted jobs + run history; enqueue manual run, poll status | `GET /v1/jobs`, `/v1/jobs/{name}`, `POST /v1/jobs/{name}/run` | Jobs panel with run/retry and recent runs |
| API reference | Swagger UI and OpenAPI 3.1 document | `GET /swagger/`, `GET /api-doc/openapi.json` | Link-out / developer panel |

**Not exposed by the HTTP API (frontend must work around):**

- No relation version-history endpoint (only entity history). Reconstruct relation intervals from
  `as-of` snapshots, `diff`, and `changes`, or from `as-of` at interval boundaries.
- No entity/relation list/search endpoint other than `as-of`/`during`; no filtering by properties, keys or
  text; no full-text search; no "get entity by id" endpoint (only history by kind+key).
- No relation lookup by id (edges in `as-of` carry `id`/`src`/`dst`/`type`; relation metrics needs the id).
- No metric catalog / "list metric names or series" endpoint. Discover names from `as-of?metrics=true`
  keys (`<name>.avg`, ...) or known collector names.
- No pagination/offset for graph lists, diff, history, or metrics; only `limit` on four endpoints.
- No metric ingestion for entities (relation-owned series only); no metric deletion; no graph deletion API
  beyond append-only absence markers; no compaction/checkpoint trigger other than fixed jobs.
- No CORS, no SSE/WebSocket, no auth/RBAC, no gzip, no ETag/cache headers, no total-count when truncated.

---

## 2. Conventions

### 2.1 Transport

- Base URL during audit: `http://127.0.0.1:18080` (default bind `127.0.0.1:8080`).
- Request/response bodies are JSON. JSON responses have `content-type: application/json` (no charset).
  ASCII/UTF-8 JSON key order is alphabetical in responses (not semantic).
- Writes require `Content-Type: application/json`; otherwise `415 text/plain`
  (``Expected request with `Content-Type: application/json` ``). Job-run is the only POST without a body
  extractor and works with no `Content-Type`/body.
- Request body limit: 32 MiB (`DefaultBodyLimit::max(32*1024*1024)`; not configurable by flag/env).
  Exceeding it returns `413 text/plain` (`Failed to buffer the request body: length limit exceeded`).
- No CORS headers, no auth cookies/tokens, no gzip/deflate, no caching headers, no request IDs.
- `HEAD` on `GET` routes returns `200` with headers and no body (`Allow: GET,HEAD`).
- Server writes logs to stderr and prints one line to stdout: `netchronicle listening on http://ADDR`.
- Media type for errors differs (see §2.4): `application/json` for engine errors, `text/plain; charset=utf-8`
  for extractor rejections.

### 2.2 Time, intervals, units

| Input form | Example | Notes |
|---|---|---|
| integer µs | `1705314600000000` | Also accepted in JSON for fields marked `TimeSpec` |
| µs as string | `"1705314600000000"` | |
| RFC 3339 UTC | `"2024-01-15T10:30:00Z"` | Recommended wire form |
| RFC 3339 with offset | `"2024-01-15T18:30:00+08:00"` | In URL query strings encode `+` as `%2B`; a raw `+` decodes to a space and fails (`cannot parse timestamp: ... 08:00`) |
| naive local (interpreted UTC) | `"2024-01-15T10:30:00"` | Also `"2024-01-15 10:30:00"`, `"2024-01-15T10:30"` |
| date only (midnight UTC) | `"2024-01-15"` | |
| `now` or empty string | `"now"` / `""` | Server clock; omitted timestamp params also default to now |
| fractional seconds | `"2024-01-15T10:30:00.123456Z"` | Supported by RFC 3339 / `%.f` |

- **Responses always serialize timestamps as integer microseconds** (`valid_from`, `valid_to`, `as_of`,
  `window.from/to`, `t1/t2`, `ingested_at`, `ts`, `started_at`). There is no formatted date string in any
  response. Convert in JS with `new Date(us / 1000)` and back with `Math.floor(date.getTime()) * 1000`.
- **Exception:** all job timestamps in `/v1/jobs*` (`next_run_at`, `last_run_at`, `queued_at`,
  `started_at`, `finished_at`) are **milliseconds**.
- Intervals are **half-open** `[valid_from, valid_to)`; `null` means open-ended. A point read at exactly
  `valid_from` sees the new state; at exactly `valid_to` it does not. Window params `from`/`to` are also
  half-open on both graph windows and metric windows (a sample at exactly `to` is excluded).
- `tx` is a commit sequence (`u64`), not a timestamp. `stats.graph.commit_seq` / `health.commit_seq` give the
  latest committed sequence. `tx=0` sees nothing; `tx` greater than latest behaves like latest.
- `valid_from`/`valid_to` values in responses are the **resolved effective interval** (end taken from the
  next visible version or the closing absence marker, capped by an explicit `valid_to`).

### 2.3 Identifiers and selectors

- Entity identity: `(kind, key)`; a dense `id` (`u64`) is allocated on first write and shown in responses.
  Recreating an entity under the same `(kind, key)` reuses the same id.
- Relation identity: `(src, dst, type)`; dense `id` allocated on first sighting. Re-opening a closed relation
  appends a new version to the same relation id.
- Series identity: `(relation id, metric name)`. Series are **not per-version**: the same series spans close
  and reopen events of its relation.
- Selector objects (traverse/path): `{"kind":"...","key":"..."}` or `{"id": 12}`. For `history` the identity
  is in the URL path.
- **URL-encode path params.** `GET /v1/entities/{kind}/{key}/history` splits on `/`; an unencoded key like
  `docker://api-7d9` yields `404 route_not_found`. Use RFC 3986 encoding (`encodeURIComponent`):
  `/v1/entities/container/docker%3A%2F%2Fapi-7d9/history?...`. `kind` may also contain characters requiring
  encoding.
- Entity IDs never get reused after a crash/restart; the reservation high-water mark means new IDs can jump
  to the next 4096-block (observed 4097 after first restart).

### 2.4 Errors, status codes, validation

Engine/application errors use one envelope:

```json
{ "error": { "code": "invalid_argument", "message": "entities must not be empty" } }
```

| `code` | HTTP | When |
|---|---|---|
| `invalid_argument` | 400 | Request semantically invalid (bad timestamp, empty window, bad op/aggregation/comparison/direction, empty batch, invalid interval, ...) |
| `not_found` | 404 | Unknown entity/relation/series/job |
| `route_not_found` | 404 | Unknown route (fallback); message points to `/v1/capabilities` |
| `internal` | 500 | Engine codec/join bug; detail in message |
| `unavailable` | 503 | Storage refusal (corrupt segment, snapshot/WAL/IO failure); never masked as empty 200 |

`409` is mentioned in a source comment but **no endpoint returns 409** in this build. There is no `401`/`403`.

**Extractor-level failures are plain text** (verified; frontend must not assume JSON):

| Situation | Status | Content-Type | Body example |
|---|---|---|---|
| Malformed JSON body | 400 | `text/plain; charset=utf-8` | `Failed to parse the request body as JSON: key must be a string at line 1 column 2` |
| Missing required JSON field | 422 | `text/plain; charset=utf-8` | ``Failed to deserialize the JSON body into the target type: missing field `entities` at line 1 column 2`` |
| Wrong JSON type / range (e.g. `kind:7`, `max_depth:300`, `tx:-1`, nested prop) | 422 | `text/plain; charset=utf-8` | ``Failed to deserialize the JSON body into the target type: max_depth: invalid value: integer `300`, expected u8 at line 1 column 35`` |
| Wrong/missing query param type (e.g. `tx=abc`, `metrics=maybe`, `limit=-1`, `since=abc`, `step=abc`) | 400 | `text/plain; charset=utf-8` | `Failed to deserialize query string: tx: invalid digit found in string` |
| Missing required query param (`during` without `from`, `metrics` without `name`, `diff` without `t2`) | 400 | `text/plain; charset=utf-8` | ``Failed to deserialize query string: missing field `from` `` |
| Non-numeric path id (`/v1/relations/abc/metrics`) | 400 | `text/plain; charset=utf-8` | ``Invalid URL: Cannot parse `abc` to a `u64` `` |
| Missing/wrong `Content-Type` on write endpoints | 415 | `text/plain; charset=utf-8` | ``Expected request with `Content-Type: application/json` `` |
| Body over 32 MiB | 413 | `text/plain; charset=utf-8` | `Failed to buffer the request body: length limit exceeded` |
| Wrong HTTP method | 405 | (none, empty body) | `allow: POST` / `allow: GET,HEAD` |
| Unknown route | 404 | `application/json` | `{"error":{"code":"route_not_found","message":"see GET /v1/capabilities for the supported surface"}}` |

Notable distinctions verified: `GET /v1/graph/as-of?t=not-a-time` returns the **JSON** `invalid_argument`
envelope (the handler parses `TimeSpec`), while `?tx=abc` is **plain text** (serde fails first). `POST
/v1/metrics` with an unknown relation is `200` with `skipped_unknown_relations`, not an error.

Writes are atomic per batch: any validation error, missing endpoint (`auto_create_entities:false`) or WAL
failure rejects the whole batch with no committed versions, `commit_seq`, or change events (the failed batch
may still burn a reserved id block; see [docs/api.md](api.md)).

### 2.5 Limits, pagination, truncation

| Endpoint | `limit` default | Clamp | `truncated` / paging |
|---|---|---|---|
| `GET /v1/graph/as-of` | 1000 | 1..100000 | `limit=0` → 1. Applies to nodes and edges independently. `truncated:true` when `nodes.len() >= limit` **or** `edges.len() >= limit`, so a result of exactly `limit` rows reports `true` even if no rows were cut (verified `limit=5` with 5 nodes/5 edges → `truncated:true`; `limit=6` → `false`). |
| `GET /v1/graph/during` | 1000 | 1..100000 | Same conservative `truncated` behavior. |
| `POST /v1/query/traverse` | 1000 | 1..100000 | `truncated:true` when node count reaches `limit` (verified `limit=3` with exactly 3 nodes → `true`). BFS stops at the cap. |
| `GET /v1/changes` | 1000 | 1..100000 | Cursor `since` → `next_since`; `next_since` = max `commit_seq` in page (or `since` when empty). See NC-011 bug below. |
| `GET /v1/graph/diff` | — | — | Full result, no limit/truncation. |
| `GET /v1/entities/.../history` | — | — | Full versions in window, no limit. |
| `GET /v1/relations/{id}/metrics` | — | — | All raw points or all non-empty buckets in window, no limit. |
| `POST /v1/query/path` | — | — | Single path result, no truncation flag. |

`limit` is not a page-size-plus-offset scheme: there is no cursor for graph endpoints. To get a full graph,
request `limit=100000` or filter by `kind`/`rel` (but see filter leak in §4.1).

---

## 3. Endpoint reference

### 3.1 Endpoint table

> **Historical table:** 17 endpoints existed at audit time; the current surface has 19 (adds
> `GET /v1/health/live` and `GET /v1/health/ready`). The “Auth/CORS: none / no CORS” column
> predates optional NC-021 bearer auth / CORS; see
> [docs/api.md §Authentication, CORS and request limits](api.md#authentication-cors-and-request-limits).

| # | Method | Path | Purpose | Params / body | Limits | Auth/CORS |
|---|---|---|---|---|---|---|
| 1 | GET | `/v1/health` | Health + startup metric reconciliation | none | — | none / no CORS |
| 2 | GET | `/v1/stats` | Engine counters, config, watermarks | none | — | none / no CORS |
| 3 | GET | `/v1/capabilities` | Static feature/API description | none | — | none / no CORS |
| 4 | GET | `/v1/jobs` | 4 job definitions + last 20 runs | none | recent 20 | none / no CORS |
| 5 | GET | `/v1/jobs/{name}` | One job definition + recent runs for it | path `name` | from recent 100 | none / no CORS |
| 6 | POST | `/v1/jobs/{name}/run` | Enqueue a manual run | path `name`; body ignored/optional | — | none / no CORS |
| 7 | POST | `/v1/entities` | Batch entity upsert/delete | JSON `{entities:[...]}` | — | none / no CORS |
| 8 | POST | `/v1/relations` | Batch relation upsert/delete | JSON `{relations:[...]}` | — | none / no CORS |
| 9 | POST | `/v1/metrics` | Append metric samples (point + columnar) | JSON `{samples?:[],series?:[]}` | — | none / no CORS |
| 10 | GET | `/v1/graph/as-of` | Graph snapshot at valid time + optional `tx` + edge metrics | `t,tx,kind,rel,limit,metrics,from,to` | `limit` | none / no CORS |
| 11 | GET | `/v1/graph/during` | Elements present at any point in window | `from,to,kind,rel,limit` | `limit` | none / no CORS |
| 12 | GET | `/v1/graph/diff` | Structural + property diff between two instants | `t1,t2,kind,rel` | — | none / no CORS |
| 13 | POST | `/v1/query/traverse` | BFS with optional metric predicate | JSON traverse body | `limit` | none / no CORS |
| 14 | POST | `/v1/query/path` | Cheapest path by hops or metric weight | JSON path body | — | none / no CORS |
| 15 | GET | `/v1/entities/{kind}/{key}/history` | Vertex version intervals | URL-encoded `kind,key`; `from,to,tx` | — | none / no CORS |
| 16 | GET | `/v1/relations/{id}/metrics` | Raw/stepped metric series + summary | path `id`; `name,from,to,step` | — | none / no CORS |
| 17 | GET | `/v1/changes` | Incremental graph change feed | `since,limit` | `limit` | none / no CORS |
| — | GET | `/swagger` → `303 /swagger/` | Swagger UI (Try it out enabled) | — | — | none |
| — | GET | `/api-doc/openapi.json` | OpenAPI 3.1 JSON (17 paths; NC-018 added typed component schemas and `ErrorEnvelope`; the audit snapshot had none) | — | — | none |

JSON object example keys below are shown alphabetically as the server emits them (except where an input
example is shown). All examples are actual captured responses; large arrays are sometimes trimmed and marked
"trimmed", otherwise they are complete.

---

### 3.2 Operations endpoints

#### `GET /v1/health`

Returns service metadata plus the **startup** metric-reconciliation verdict. It is a fast, cheap call for a
status pill and for live-view restart detection (`commit_seq`).

```json
{
  "commit_seq": 8,
  "metadata_ok": true,
  "metrics_ok": true,
  "metrics_reconciliation": {
    "catalog_segments": 1,
    "healthy": true,
    "imported_orphans": 0,
    "issues": [],
    "orphan_sidecars_removed": 0,
    "quarantined_files": 0,
    "removed_corrupt_rows": 0,
    "removed_missing_rows": 0,
    "repaired_segment_rows": 0,
    "scanned_files": 1,
    "sidecars_recovered": 0,
    "stale_temps_removed": 0,
    "valid_segments": 1
  },
  "started_at": 1797342275065000,
  "status": "ok",
  "version": "0.1.0",
  "warnings": [],
  "worker_id": "host-59636",
  "workers_enabled": true
}
```

- `status` is `"ok"` only when `metadata_ok && metrics_ok`; otherwise `"degraded"`. HTTP status is still `200`.
- `metrics_reconciliation` is a snapshot of the **startup** pass, not a live validator: after the server
  started with 0 segments and later flushed one, health still reported `scanned_files: 0` while `stats`
  reported `segments: 1`. `warnings` mirrors `metrics_reconciliation.issues`.
- `started_at` is µs; `worker_id` is `<hostname>-<pid>` and changes on restart.
- **Degraded example (verified by corrupting a segment file and restarting):** `status:"degraded"`,
  `metrics_ok:false`, `warnings` containing e.g.
  `"segment file /tmp/.../seg-0000000001.ncm is corrupt or unreadable: corrupt metric block 1: checksum mismatch"`
  and `"quarantined segment file ... -> ...ncm.corrupt"`, with `quarantined_files:1`,
  `removed_corrupt_rows:1`, `valid_segments:0`. Graph queries continued to work; metric series remained
  catalogued but returned 0 points. Treat `warnings` as opaque strings.
- **Frontend:** top-bar status pill (`ok` green / `degraded` amber with warning drawer), version, commit_seq,
  worker id, workers enabled; poll health for restart detection.

#### `GET /v1/stats`

```json
{
  "config": { "anchor_stride": 8, "change_ring": 65536, "compress_metrics": true },
  "graph": {
    "anchor_ratio": 0.7, "anchors": 14, "full_snapshots": 14, "delta_versions": 2,
    "absent_markers": 4, "commit_seq": 8, "entities": 5,
    "interned_symbols": 5, "relations": 7, "versions": 20, "wal_bytes": 8
  },
  "metrics": {
    "buffered_points": 0, "points_ingested_since_start": 372,
    "segment_bytes": 577, "segments": 1, "series": 21
  },
  "watermarks": { "entities": 6, "relations": 8 }
}
```

- Immediately after seeding (before the first flush) the same seed showed `buffered_points: 372`,
  `segments: 0`, `segment_bytes: 0`, `wal_bytes: 1890`; after `metrics.flush`/checkpoint:
  `buffered_points: 0`, `segments: 1`, `segment_bytes: 577`, `wal_bytes: 8`.
- `entities`/`relations` count every identity ever created (not just live ones); `versions` counts all chain
  versions; `anchors` / `full_snapshots` count only true Anchor versions (the audit snapshot above
  originally showed 18/0.9 because Absent markers were counted as anchors); `delta_versions` and
  `absent_markers` separate the other two bodies, so `anchors + delta_versions + absent_markers ==
  versions`; `anchor_ratio = round(anchors/versions, 3)`.
- `interned_symbols` counts distinct entity kinds + relation types (5 in the canonical seed: `container`,
  `service`, `calls`, `routes_to`, `queries`); metric names are not included.
- `points_ingested_since_start` resets to 0 on restart (in-memory counter).
- `watermarks` is the persisted ID reservation high-water; it is not stable across restarts (`6/8` fresh,
  `4097` after first restart, `8193` after another in our corrupt-copy run). Do not assert on it.
- **Frontend:** dashboard KPI cards (entities, relations, versions, series, segments, buffered points,
  segment/WAL bytes, anchor ratio), config panel; use `commit_seq` for the bitemporal selector.

#### `GET /v1/capabilities`

Static JSON (verbatim):

```json
{
  "bitemporal": true,
  "engine": "netchronicle",
  "interval_semantics": "half_open",
  "notes": [
    "edges are addressed by (src, dst, type) and never by a client id",
    "deleting a vertex closes its incident edges in the same commit",
    "metric samples for unknown relations are counted, not silently dropped"
  ],
  "queries": ["as_of", "during", "diff", "traverse", "path"],
  "read_endpoints": [
    "GET /v1/graph/as-of", "GET /v1/graph/during", "GET /v1/graph/diff",
    "POST /v1/query/traverse", "POST /v1/query/path",
    "GET /v1/entities/{kind}/{key}/history", "GET /v1/relations/{id}/metrics",
    "GET /v1/changes", "GET /v1/stats", "GET /v1/health"
  ],
  "time_unit": "microseconds_since_epoch",
  "version": "0.1.0",
  "write_endpoints": ["POST /v1/entities", "POST /v1/relations", "POST /v1/metrics"]
}
```

The audit snapshot's `read_endpoints` omitted `/v1/jobs*`, `/swagger`, `/api-doc/openapi.json` and
`/v1/capabilities` itself. NC-018 now adds jobs to `read_endpoints`, adds `job_endpoints` and
`docs_endpoints`, and notes that write/read/job groups enumerate all 17 JSON operations while
`docs_endpoints` lists the documentation resources.

#### `GET /v1/jobs`

`jobs` is sorted by name; `recent_runs` is newest-first (max 20). All timestamps here are **milliseconds**.

```json
{
  "jobs": [
    { "enabled": true, "interval_secs": 30, "kind": "catalog_persist", "last_error": null,
      "last_run_at": 1797342263263, "last_status": "succeeded", "name": "catalog.persist",
      "next_run_at": 1797342293260 },
    { "enabled": true, "interval_secs": 60, "kind": "graph_checkpoint", "last_error": null,
      "last_run_at": 1797342263283, "last_status": "succeeded", "name": "graph.checkpoint",
      "next_run_at": 1797342323260 },
    { "enabled": true, "interval_secs": 10, "kind": "metrics_flush", "last_error": null,
      "last_run_at": 1797342264265, "last_status": "succeeded", "name": "metrics.flush",
      "next_run_at": 1797342273260 },
    { "enabled": true, "interval_secs": 300, "kind": "retention_gc", "last_error": null,
      "last_run_at": null, "last_status": null, "name": "retention.gc",
      "next_run_at": 1797342503107 }
  ],
  "recent_runs": [
    { "attempt": 1, "detail": "nothing buffered", "error": null, "finished_at": 1797342264265,
      "id": 9, "job": "metrics.flush", "queued_at": 1797342263262, "started_at": 1797342264264,
      "status": "succeeded", "trigger": "schedule", "worker": "host-57004" },
    { "attempt": 1, "detail": "snapshot 1269 bytes at commit_seq 8", "error": null,
      "finished_at": 1797342263283, "id": 7, "job": "graph.checkpoint",
      "queued_at": 1797342263261, "started_at": 1797342263262, "status": "succeeded",
      "trigger": "schedule", "worker": "host-57004" }
  ]
}
```

(Trimmed: the `jobs` array is complete; `recent_runs` shows two of the runs present at capture time.)

The registered jobs (always these four):

| name | kind | default interval | `detail` string seen |
|---|---|---|---|
| `metrics.flush` | `metrics_flush` | 10 s | `sealed segment 1 with 21 series (577 bytes)` / `nothing buffered` |
| `graph.checkpoint` | `graph_checkpoint` | 60 s | `snapshot 1269 bytes at commit_seq 8` (or `snapshot N bytes at commit_seq X (WAL retained for newer commits)`; `nothing to checkpoint` when empty) |
| `catalog.persist` | `catalog_persist` | 30 s | `catalog persisted; mirrored 5 entities and 7 relations` |
| `retention.gc` | `retention_gc` | 300 s | `retention disabled` (`NC_RETENTION_DAYS=0`) / `removed 1 segments (271 bytes) older than 7d` |

Run statuses seen/defined: `pending`, `running`, `succeeded`, `failed`. Triggers: `schedule`, `manual`.
A manual run queued in `--no-workers` mode stays `pending` forever (`started_at`/`finished_at` null,
`worker` null); it is not executed until a worker loop runs.

#### `GET /v1/jobs/{name}`

One job definition plus `runs` (filtered from the most recent 100 runs, newest first). Run objects here omit
`job`, `queued_at`, `worker`:

```json
{
  "enabled": true, "interval_secs": 10, "kind": "metrics_flush", "last_error": null,
  "last_run_at": 1797342267273, "last_status": "succeeded", "name": "metrics.flush",
  "next_run_at": 1797342273260,
  "runs": [
    { "attempt": 1, "detail": "nothing buffered", "error": null, "finished_at": 1797342267273,
      "id": 10, "started_at": 1797342267272, "status": "succeeded", "trigger": "manual" },
    { "attempt": 1, "detail": "sealed segment 1 with 21 series (577 bytes)", "error": null,
      "finished_at": 1797342213152, "id": 1, "started_at": 1797342213133,
      "status": "succeeded", "trigger": "schedule" }
  ]
}
```

(Trimmed to the latest manual run and the first flush run; `runs` is filtered from the newest 100 runs.)

Unknown job → `404 {"error":{"code":"not_found","message":"job does.not.exist not registered"}}`.

#### `POST /v1/jobs/{name}/run`

No body required; body/content-type are ignored. Returns immediately; execution is asynchronous (poll
`/v1/jobs/{name}`).

```json
{ "job": "metrics.flush", "queued": true, "run_id": 10 }
```

Unknown job → `404 not_found` (same message as above).

**Frontend:** Jobs panel: job cards with interval, next/last run (convert ms → Date), last status/error;
run history table with trigger (`schedule`/`manual`), attempt, duration (`finished_at - started_at`),
`detail`/`error`; "Run now" button → POST then poll the job every ~500 ms until the new `run_id` leaves
`pending`/`running`; disable when `workers_enabled:false` and explain that runs stay queued. **Never** offer
"Run retention.gc now" on a fixed-2024 fixture unless you intend to delete its metric segments.

---

### 3.3 Write endpoints

#### `POST /v1/entities`

Body: `{"entities":[EntityEvent, ...]}`; required non-empty array. Per-event fields:

| field | required | default | meaning |
|---|---|---|---|
| `kind` | yes | — | non-empty string; node kind grouping (e.g. `container`, `service`) |
| `key` | yes | — | non-empty business key (e.g. `docker://api-7d9`) |
| `valid_from` | no | now | when the fact became true (`TimeSpec`) |
| `valid_to` | no | null (open) | explicit end of validity; must be `>= valid_from` |
| `props` | no | absent | flat map of JSON scalars: string, number (int/float), bool, or `null`; nested objects/arrays → `422` plain text. Present `props` (even `{}`) marks an upsert. |
| `op` | no | inferred | `upsert` (also `put`, `create`) or `delete`; anything else → `400 invalid_argument` |
| `observed_at` | no | now | recording wall clock; surfaces as `ingested_at` in history and `changes` |

- **Delete inference:** if `op` is absent **and** `props` is absent, the event is a **delete**. `op:"delete"`
  ignores `props`. Always send `props:{}` (or `op:"upsert"`) when you mean an upsert. (Verified: omitted
  `op`/`props` created a `present:false` marker; `props:{}` created a present version.)
- Upsert **replaces the whole property map** (it is not a merge): verified `{a:1,b:2}` then `{a:9}` leaves
  only `a:9`. Send the complete desired property map on every update.
- `props` null values round-trip as `null` (verified). Prefer omitting keys you don't want.
- **Deleting a vertex closes every live incident edge in the same commit** (including incoming edges). The
  recreated entity does not inherit old edges; each closed edge gets its own absence version and change event.
- Whole batch is atomic; duplicate identities in one batch append multiple versions; self-loops are allowed.
- Re-sending the same event is **not** idempotent: it appends another version. Two versions with the same
  `valid_from` produce a zero-length predecessor (see NC-010b).

Example request (`01-entities.json` from the canonical seed uses µs; RFC 3339 works too):

```json
{
  "entities": [
    { "kind": "container", "key": "docker://api-7d9",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "pod": "api-7d9f", "namespace": "prod", "node": "k8s-03" },
      "observed_at": "2024-01-15T10:30:00Z" }
  ]
}
```

Response (verified):

```json
{ "accepted": 5, "commit_seq": 1, "entity_ids": [1, 2, 3, 4, 5], "new_entities": 5 }
```

`accepted` = number of entity events committed (including deletes and updates); `new_entities` = newly
allocated identities; `entity_ids` = resolved id per event in batch order (duplicates repeat the same id;
recreation returns the existing id).

Verified delete cascade: deleting `docker://api-7d9` (id 1) at `K(10)` produced a `commit_seq: 5` response
`{"accepted":1,"commit_seq":5,"entity_ids":[1],"new_entities":0}` and closed relations 1, 2 and 5 at the
same `valid_from`.

#### `POST /v1/relations`

Body: `{"relations":[RelationEvent, ...]}`; fields:

| field | required | default | meaning |
|---|---|---|---|
| `src`, `dst` | yes | — | endpoint identities `{"kind","key"}` (non-empty) |
| `type` | yes | — | relation type, e.g. `calls`, `routes_to`, `queries` |
| `valid_from` / `valid_to` | no | now / open | valid interval |
| `props` | no | absent | flat scalar map; same delete inference rule as entities |
| `op` | no | inferred | `upsert`/`put`/`create` or `delete` |
| `observed_at` | no | now | `ingested_at` |
| `auto_create_entities` | no | `true` | implicitly create missing endpoints at `valid_from` |

- With `auto_create_entities:false`, a missing endpoint returns `404 not_found` and the whole batch rolls
  back. An endpoint declared earlier in the same batch (or auto-created by an earlier relation in the batch)
  satisfies the check (verified: event 1 auto-created `p:x`/`p:y`; event 2 with `auto_create_entities:false`
  using `p:y→p:z` still failed on missing `p:z` and left no committed relation; a batch where event 1
  auto-created `q:x`/`q:y` and event 2 used `q:y→q:x` with `auto_create_entities:false` committed both).
  Auto-created entities are created in `src` then `dst` order and are not listed in the response.
- Relation identity is `(src, dst, type)`. Re-opening a closed relation appends a present version to the
  same relation id (`new_relations:0`); a new triple allocates a new id.
- Self-loops are allowed. `op:"delete"` closes the relation at `valid_from` (verified). A relation event
  without `op` and without `props` is also a delete (verified: relation present at `t=150` with
  `valid_to:200`, gone at `t=250`).
- Upsert replaces the whole relation property map, like entities (verified `{p:1,q:2}` → `{p:9}` leaves only
  `p:9`).

Example request:

```json
{
  "relations": [
    { "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls", "valid_from": "2024-01-15T10:30:00Z",
      "props": { "protocol": "TCP", "port": 5432 },
      "observed_at": "2024-01-15T10:30:00Z" }
  ]
}
```

Response (verified):

```json
{ "accepted": 6, "commit_seq": 2, "new_relations": 6, "relation_ids": [1, 2, 3, 4, 5, 6] }
```

Verified reopen: `{"relations":[{... api-7d9→db-1 calls at K(15) ...}]}` →
`{"accepted":1,"commit_seq":7,"new_relations":0,"relation_ids":[1]}`.
Verified failover new edge at `K(16)` → `{"accepted":1,"commit_seq":8,"new_relations":1,"relation_ids":[7]}`.
Verified auto-create (`pod:p1 → pod:p2 calls`): `{"accepted":1,"commit_seq":3,"new_relations":1,"relation_ids":[5]}`;
AS OF showed the two new pod nodes (ids 5 and 6) and the edge. Missing endpoint with auto-create off:
`{"error":{"code":"not_found","message":"entity pod:ghost not found"}}`.

#### `POST /v1/metrics`

Body: `{"samples":[...], "series":[...]}`; at least one of the two arrays must be non-empty, otherwise
`400 {"error":{"code":"invalid_argument","message":"provide at least one of samples[] or series[]"}}`.
Both forms can be mixed in one request.

**Point form** (one object per timestamp):

| field | required | meaning |
|---|---|---|
| `src`, `dst`, `type` | yes | relation identity |
| `ts` | yes | sample timestamp (`TimeSpec`) |
| `metrics` | yes | map `metric name -> number` (one point per key) |

```json
{
  "samples": [
    { "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls", "ts": "2024-01-15T10:30:00Z",
      "metrics": { "rps": 120.0, "latency_p99": 25.0, "error_count": 0 } }
  ]
}
```

**Columnar form** (preferred for a sweep):

| field | required | default | meaning |
|---|---|---|---|
| `src`, `dst`, `type` | yes | — | relation identity |
| `start` | yes | — | timestamp of the first element |
| `step_us` | no | `30000000` (30 s) | spacing; values `<= 0` also fall back to 30 s (verified `0`, `-1`, omitted) |
| `metrics` | yes | — | map `metric name -> [values...]`; arrays may have different lengths |

```json
{
  "series": [
    { "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls", "start": "2024-01-15T10:30:00Z", "step_us": 30000000,
      "metrics": { "rps": [120, 130, 140], "latency_p99": [25.0, 25.5, 26.0] } }
  ]
}
```

Response (verified):

```json
{
  "accepted": 360,
  "series_created": 18,
  "series_touched": 18,
  "skipped_unknown_relations": 0,
  "unknown_relation_examples": []
}
```

- `accepted` counts **point values** (metric values), not samples/entries. 6 relations × 3 metrics × 20 points
  = `accepted: 360`; the 7th relation's 3×4 = `12`.
- `series_touched`/`series_created` count unique `(relation, metric)` pairs in the request.
- **Unknown relations** are skipped and counted **per entry** (one per sample object or one per series
  object, not per point): verified 2 unknown samples + 1 unknown series with 2 metrics × 3 points →
  `accepted:0`, `skipped_unknown_relations:3`, `unknown_relation_examples` ordered samples-then-series
  (`"container:g1->container:g2:calls"`, ...), capped at 5 strings. Format is
  `kind:key->kind:key:type`.
- Samples attach to the relation **identity**, not to a live version: metrics can be accepted while the
  relation is closed and are returned by metric reads during gaps.
- Same `(relation, metric, ts)` overwrites the previous value (verified `rps` 999.0 → 111.0 at the same ts).
  Out-of-order timestamps are allowed; reads return ascending `ts`.
- **Durability/ACK:** `accepted` means "in the in-memory hot buffer". There is no metric WAL. Points are
  durable after a successful `metrics.flush` job (or graceful shutdown, which flushes and checkpoints).
  With `--no-workers`, nothing flushes automatically until shutdown. A hard kill before flush can lose
  buffered points. Retrying the same samples is safe (timestamp-keyed overwrite).

**Frontend:** collector/seed console. Show `accepted`, `skipped_unknown_relations` prominently (non-zero means
relation identity drift — create relations before sending metrics), example strings, and a warning that ACK
is not durable until flush. For entity/relation writes, show commit_seq and entity/relation IDs; warn that
re-submitting appends versions.

---

### 3.4 Graph read endpoints

#### `GET /v1/graph/as-of`

Snapshot of the whole graph at valid instant `t` (default: now), as believed at `tx` (default: latest) and
optionally with aggregated edge metrics.

| query param | type | default | meaning |
|---|---|---|---|
| `t` | TimeSpec | now | valid time to read |
| `tx` | u64 | latest | transaction-time belief (commit sequence) |
| `kind` | comma list | all | vertex kinds to include (**nodes only**) |
| `rel` | comma list | all | relation types to include (**edges only**) |
| `limit` | usize | 1000 | page size, clamped 1..100000 (`0` → 1) |
| `metrics` | bool (`true`/`false`) | false | attach aggregated metrics per edge; requires both `from` and `to` |
| `from`, `to` | TimeSpec | — | metric aggregation window `[from, to)`; silently ignored unless both given |

Response shape:

```json
{
  "as_of": 1705315140000000,
  "tx": null,
  "truncated": false,
  "node_count": 5,
  "edge_count": 5,
  "nodes": [
    { "id": 1, "kind": "container", "key": "docker://api-7d9",
      "valid_from": 1705315020000000, "valid_to": null,
      "props": { "image": "registry/api:1.4.2", "namespace": "prod", "node": "k8s-03",
                 "pod": "api-7d9f", "restarted": true } }
  ],
  "edges": [
    { "id": 1, "src": 1, "dst": 3, "type": "calls",
      "valid_from": 1705315050000000, "valid_to": null,
      "props": { "gen": 2, "port": 5432, "protocol": "TCP" },
      "metrics": null }
  ]
}
```

(Trimmed to one node/edge; the real response contains all 5 nodes and 5 edges — IDs `[1,2,3,4,5]` and
`[1,3,4,6,7]` at `t=K(18)`. Arrays in responses are in unstable hash-map order.)

Verified timeline (`node_count`/`edge_count`; edge IDs sorted):

| `t` | UTC | nodes | edges | state |
|---|---|---|---|---|
| `K(0)` = 1705314600000000 | 10:30:00 | 5 | 6 | all entities + 6 relations |
| `K(2)` | 10:31:00 | 5 | 6 | api-8c1 `phase:"Pending"` |
| `K(5)` | 10:32:30 | 5 | 6 | api-8c1 Running, `restarts:1` |
| `K(8)` | 10:34:00 | 5 | 6 | api-8c1 `restarts:2` |
| `K(9)` | 10:34:30 | 5 | 6 | R1, R2, R5 report `valid_to: K(10)` |
| `K(10)` | 10:35:00 | 4 | 3 (`[3,4,6]`) | api-7d9 gone exactly at deletion instant (half-open) |
| `K(12)` | 10:36:00 | 4 | 3 | outage |
| `K(14)` | 10:37:00 | 5 | 3 | api-7d9 back (`restarted:true`); old edges stay dead |
| `K(15)` | 10:37:30 | 5 | 4 (`[1,3,4,6]`) | R1 reopened (`gen:2`) |
| `K(16)` | 10:38:00 | 5 | 5 (`[1,3,4,6,7]`) | R7 (checkout→api-8c1) added |
| `K(18)` / `K(20)` | 10:39:00 / 10:40:00 | 5 | 5 | steady state |

**Bitemporal `tx` at `t=K(18)`** (verified):

| `tx` | nodes | edges | meaning |
|---|---|---|---|
| `2` | 5 | 6 (`[1..6]`) | belief at commit 2: api-7d9 alive with original props; api-8c1 `Pending`; R1/R2/R5 alive; R7 not yet believed |
| `5` | 4 | 3 (`[3,4,6]`) | after death, before recreation |
| `6` | 5 | 3 (`[3,4,6]`) | api-7d9 recreated; old edges remain closed |
| `8` or `99` | 5 | 5 (`[1,3,4,6,7]`) | latest belief |

`tx` in the response echoes the requested value (`null` when omitted). At `tx=2` the edges R1/R2/R5 show
`valid_to:null` because the closing versions were not yet recorded at commit 2 — this is the intended
bitemporal behavior.

**`metrics=true` behavior** (verified):

- Only when **both** `from` and `to` are given; with only `from` or neither, `metrics` stays `null` and the
  response is still `200` (no error). `during` does not support metrics at all (params ignored, `metrics`
  always `null`).
- Each edge gets a flat object containing exactly three keys per series: `<metric>.avg`, `<metric>.max`,
  `<metric>.p99`. There is no `.min`, `.sum`, `.count` here (use `/relations/{id}/metrics` for those).
- An edge with no series / no points in the window gets `"metrics": {}` (not `null`).
- The window is independent of `t`; aggregation reads the relation's series regardless of whether the edge
  was valid across the whole window. Example: at `t=K(18)` with `from=K(0), to=K(20)`, R1 reports its full
  20-window average even though the edge was closed between `K(10)` and `K(15)`.

Verified `as-of?t=K(18)&metrics=true&from=K(16)&to=K(20)` edge 1:

```json
{
  "error_count.avg": 1.5, "error_count.max": 3.0, "error_count.p99": 3.0,
  "latency_p99.avg": 33.75, "latency_p99.max": 34.5, "latency_p99.p99": 34.5,
  "rps.avg": 295.0, "rps.max": 310.0, "rps.p99": 310.0
}
```

At `t=K(8)` with `from=K(0), to=K(10)`, verified per-edge values: R1 rps avg/max/p99 `165/210/210`,
latency `27.25/29.5/29.5`, error `0.5/2.0/2.0`; R2 `205/250/250`, `6.45/6.9/6.9`, `0.2/1.0/1.0`;
R3 `185/230/230`, `10.9/11.8/11.8`, `0.2/1.0/1.0`; R4 `195/240/240`, `11.9/12.8/12.8`, `0.2/1.0/1.0`;
R5 `49/58/58`, `3.45/3.9/3.9`, `0/0/0`; R6 `112.5/135/135`, `2.225/2.45/2.45`, `0/0/0`.
At `t=K(12)` (outage), only edges 3, 4, 6 exist and receive metrics.

**Filter behavior — important leak (verified):**

| Query at `K(18)` | nodes | edges | note |
|---|---|---|---|
| no filters | 5 | 5 | |
| `kind=service` | 1 (`checkout`) | 5 (all!) | edges are not filtered by node kind |
| `kind=container` | 4 | 5 (all!) | |
| `rel=calls` | 5 | 3 (`[1,3,4]`) | nodes are not filtered by relation |
| `rel=routes_to` | 5 | 1 (`[7]`) | |
| `kind=container&rel=calls` | 4 | 3 (`[1,3,4]`) | |
| `kind=service&rel=calls` | 1 | 3 (`[1,3,4]`) | edges reference nodes absent from `nodes` |

When rendering a subgraph, fetch unfiltered (or filter both client-side), or build the node set from the
returned `nodes` plus endpoints of edges.

**Edge cases:** invalid `t` string → JSON `400 invalid_argument` (`cannot parse timestamp: ...`); `t=0` or
before any data → `200` with 0 nodes/0 edges; `t` omitted or `""` or `now` → server clock; `limit` non-numeric
or negative → plain-text `400`; `tx` non-numeric → plain-text `400`; `metrics=maybe` → plain-text `400`.

**Frontend:** primary topology page. Time scrubber over `as-of` (offer named instants from the canonical
timeline and free-form RFC 3339), optional belief-commit selector (`tx` from `0..stats.commit_seq`), `kind`/
`rel` chips, metric overlay toggle (send `metrics=true&from&to`; if only one bound is chosen the server
silently returns `null` — validate client-side), node/edge inspector using resolved `valid_from`/`valid_to`
and `props`. Sort nodes/edges by id; build adjacency from `edges` even when endpoints are filtered out.

#### `GET /v1/graph/during`

Everything with a present interval overlapping `[from, to)`. `from` and `to` are required; `from >= to`
returns JSON `400 invalid_argument` (`window must be non-empty: from < to`). Missing `from`/`to` → plain-text
`400`. Supported params: `from`, `to`, `kind`, `rel`, `limit`. (`tx`, `metrics`, etc. are ignored.)

Response shape is like `as-of` but with `window` instead of `as_of`:

```json
{
  "window": { "from": 1705314930000000, "to": 1705314990000000 },
  "truncated": false,
  "node_count": 4,
  "edge_count": 3,
  "nodes": [ /* NodeRow objects with resolved interval + props */ ],
  "edges": [ /* EdgeRow objects with resolved interval + props, metrics: null */ ]
}
```

Verified windows:

| Window | nodes | edges | notes |
|---|---|---|---|
| `[K(4), K(8))` 10:32:00–10:34:00 | 5 | 6 | api-8c1 row is the **earliest overlapping** version: `valid_from:K(3)`, `valid_to:K(6)`, props `restarts:1` (even though at window end it is `restarts:2`); api-7d9 row is `[K(0),K(10))` original props |
| `[K(11), K(13))` 10:35:30–10:36:30 | 4 | 3 (`[3,4,6]`) | outage; api-7d9 and R1/R2/R5 excluded |
| `[K(0), K(20))` 10:30:00–10:40:00 | 5 | 7 (`[1..7]`) | api-8c1 row is the initial `Pending` version `[K(0),K(3))`; api-7d9 row is original props `[K(0),K(10))` |
| `[K(14), K(16))` 10:37:00–10:38:00 | 5 | 4 | api-7d9 back with `restarted:true`; R1 row is the reopened version `[K(15), null)` props `gen:2`; R7 not yet present |

Filter leak is identical to `as-of`: `kind=container` on `[K(0),K(20))` → 4 nodes, 7 edges;
`rel=calls` → 5 nodes, 4 edges; `kind=service&rel=calls` → 1 node, 4 edges.

**Semantics gotcha (verified):** `during` returns **one row per element**, chosen as the *first present
version overlapping the window* (`intervals_in(...).find(present)`). It is not a snapshot at `to`, and it is
not a list of all intervals. For a multi-version entity inside the window, use `history` to see all versions.
The row's `valid_from`/`valid_to`/`props` belong to that earliest overlapping version (which may end before
`to`). Use `history` (entities) or repeated `as-of`/`diff` if you need every interval or the state at the end.

**Known defects in DURING** (live-verified, see §4.2): NC-010a late edge with dead endpoints still returned
for a window after death; NC-010b stale props and zero-length version after same-`valid_from` correction.

**Frontend:** "what existed in this window" table/timeline. Show `window`, rows with interval bars and an
"earliest version in window" hint; link each entity to its history. Avoid using DURING as an exact-state
snapshot; add a clear "state at end of window" link to `as-of?t=to`.

#### `GET /v1/graph/diff`

Structural + property diff between `t1` and `t2`; both required and must differ (`t1 == t2` → JSON `400`
`diff requires two distinct instants`; missing one → plain-text `400`). `t1 > t2` is allowed (reverse diff).
Filters: `kind` (entities), `rel` (relations) — note the filters are independent: `rel=routes_to` still
includes node changes, and `kind=container` still includes all edge changes. No `tx`, no limit, no
truncation, no metrics.

Verified full response for `t1=K(5)` (10:32:30), `t2=K(17)` (10:38:30):

```json
{
  "t1": 1705314750000000,
  "t2": 1705315110000000,
  "summary": {
    "nodes_added": 0, "nodes_removed": 0, "nodes_changed": 2,
    "edges_added": 1, "edges_removed": 2, "edges_changed": 1
  },
  "nodes": [
    { "id": 1, "kind": "container", "key": "docker://api-7d9",
      "present_before": true, "present_after": true,
      "changes": [ { "key": "restarted", "before": null, "after": true } ] },
    { "id": 2, "kind": "container", "key": "docker://api-8c1",
      "present_before": true, "present_after": true,
      "changes": [ { "key": "restarts", "before": 1, "after": 2 } ] }
  ],
  "edges": [
    { "id": 2, "src": 1, "dst": 4, "type": "calls", "present_before": true, "present_after": false, "changes": [] },
    { "id": 1, "src": 1, "dst": 3, "type": "calls", "present_before": true, "present_after": true,
      "changes": [ { "key": "gen", "before": null, "after": 2 } ] },
    { "id": 5, "src": 5, "dst": 1, "type": "routes_to", "present_before": true, "present_after": false, "changes": [] },
    { "id": 7, "src": 5, "dst": 2, "type": "routes_to", "present_before": false, "present_after": true, "changes": [] }
  ]
}
```

(Array order is unstable; values exact. `present_before/after` false/true with `changes:[]` means
added/removed; `true/true` appears only when properties changed; `changes` items have raw JSON `before`/
`after` values or `null` for absent keys.)

Verified other diffs:

| Diff | summary (nodes +/–/ ~, edges +/–/ ~) | details |
|---|---|---|
| `K(5)→K(12)` | nodes `0/1/1`, edges `0/3/0` | api-7d9 removed; api-8c1 `restarts 1→2`; R1,R2,R5 removed |
| `K(12)→K(17)` | nodes `1/0/0`, edges `2/0/0` | api-7d9 added; R1 (reopened) and R7 added; no changes |
| `K(17)→K(5)` (reverse) | nodes `0/0/2`, edges `2/1/1` | R2,R5 added; R7 removed; R1 `gen 2→null` |
| `K(5)→K(17)`, `kind=container&rel=calls` | nodes `0/0/2`, edges `0/1/1` | edges: R1 changed, R2 removed |
| `K(5)→K(17)`, `rel=routes_to` | nodes `0/0/2`, edges `1/1/0` | node changes still present; R5 removed, R7 added |

Edges whose endpoint is absent at an instant are treated as absent (consistent with `as-of`, unlike the
DURING bug). Diffs have no limit; a large graph returns everything.

**Frontend:** compare page with `t1`/`t2` pickers (swap button), summary badges, and grouped lists:
nodes added/removed/changed, edges added/removed/changed, with before→after property table (render `null` as
"—"). On changed nodes/edges, link to entity history / relation metrics / endpoint topology at `t1`/`t2`.

---

### 3.5 Query endpoints

#### `POST /v1/query/traverse`

Breadth-first walk of the graph as it was at `at`, optionally restricted to edges whose metric aggregate
over `window` satisfies a predicate. Request body fields:

| field | required | default | meaning |
|---|---|---|---|
| `start` | yes | — | non-empty array of selectors (`{kind,key}` or `{id}`); empty → `400 invalid_argument: start must not be empty`; unknown `kind+key` → `404 not_found`; unknown `id` is **not** validated |
| `at` | no | now | valid instant the walk uses (endpoints must exist at `at`) |
| `window` | no | `[at, at)` (empty) | metric aggregation window `{from,to}`; **must be non-empty for a metric predicate to pass** |
| `tx` | no | latest | transaction-time belief |
| `max_depth` | no | `3` | hop bound (`u8`; `0` returns only starts; `>255`/negative → `422` plain text) |
| `direction` | no | `out` | `out`/`outgoing`, `in`/`incoming`, `both`/`either`; unknown → `400` |
| `rel_types` | no | all | array of relation type strings; empty/omitted = all types |
| `metric` | no | none | `{name, agg?, op?, value}`; `agg` default `avg`; `op` default `>=` |
| `limit` | no | `1000` | node cap (`0` → 1) |

Aggregations: `avg` (alias `mean`), `sum`, `max`, `min`, `count`, `p99` — anything else → `400 invalid_argument`
`unknown aggregation '...'`. Operators: `>`, `>=`, `<`, `<=`, `gt`, `gte`, `ge`, `lt`, `lte`, `le` — invalid op
→ `400` `unknown comparison operator`.

Response:

```json
{
  "as_of": 1705314840000000,
  "tx": null,
  "truncated": false,
  "examined": 3,
  "nodes": [
    { "id": 1, "depth": 0, "via": null, "path": [1] },
    { "id": 4, "depth": 1, "via": 2, "path": [1, 4] }
  ],
  "edges": [2]
}
```

Verified canonical traversals:

| # | Request (start, at, extras) | Response summary |
|---|---|---|
| T1 | start api-7d9, `at=K(8)`, `max_depth=2` | nodes `[1,3,4]` (depths 0,1,1; via 1/2), edges `[1,2]`, examined 3 |
| T2 | start api-7d9, `at=K(8)`, `window=[K(0),K(10))`, `max_depth=2`, metric `rps avg >= 180` | nodes `[1,4]`, edges `[2]`, examined 3 (R1 avg 165 fails, R2 avg 205 passes) |
| T3 | start api-8c1, same metric/window | nodes `[2,3,4]`, edges `[3,4]`, examined 3 (R3 185, R4 195 pass; R6 112.5 fails) |
| T4 | start api-7d9, `at=K(8)`, metric `rps avg >= 0` **without `window`** | nodes `[1]`, edges `[]`, examined 2 (empty window has no samples) |
| T5 | start api-7d9, `at=K(12)` (dead) | nodes `[1]` (start returned even though absent), edges `[]`, examined 2 |
| T6 | start db-1, `at=K(8)`, `direction:"in"`, `max_depth:1` | nodes `[3,1,2,4]`, edges `[1,3,6]`, examined 3 (order of mixed types not guaranteed) |
| T7 | start db-1, `at=K(8)`, `direction:"both"`, `max_depth:1` | same as T6 (db-1 has no outgoing edges) |
| T8 | start cache-1, `at=K(8)`, `rel_types:["queries"]` | nodes `[4,3]`, edges `[6]`, examined 1 |
| T9 | start checkout, `at=K(17)`, `rel_types:["calls"]` | nodes `[5]`, edges `[]`, examined 0 (R7 is `routes_to`) |
| T9b | start checkout, `at=K(17)`, `max_depth=2` | nodes `[5,2,3,4]` (paths `[5,2,3]`, `[5,2,4]`), edges `[7,3,4]`, examined 4 |
| T10 | start api-7d9, `at=K(17)`, `tx=2`, `max_depth=2` | nodes `[1,3,4]`, edges `[1,2]`, examined 3 — bitemporal: old topology believed at commit 2 |
| T11 | start checkout, `at=K(5)`, `max_depth=2` | nodes `[5,1,3,4]` (paths `[5,1,3]`, `[5,1,4]`), edges `[5,1,2]`, examined 4 |
| T12a | start by `{"id":1}`, `at=K(8)`, `max_depth=2`, `limit=2` | truncated true, nodes `[1,3]`, edges `[1]`, examined 1 |
| T12b | same with `limit=3` | truncated **true** (exactly 3 nodes), nodes `[1,3,4]`, edges `[1,2]`, examined 2 |
| T13 | start api-7d9, window `[K(0),K(10))`, `max_depth=1`, rps threshold 205 | `avg`→edges `[2]`; `sum`→`[1,2]`; `max`→`[1,2]`; `min`→`[]`; `count`→`[]`; `p99`→`[1,2]` |
| T14 | metric name `nope`, window `[K(0),K(10))`, `op:">="`, value 0 | nodes `[1]`, edges `[]`, examined 2 (unknown metric is not an error; predicate fails) |
| T15 | start checkout, `at=K(17)`, `max_depth=1`, metric `rps avg > 0`: window `[K(0),K(10))` then `[K(16),K(20))` | first: nodes `[5]`, edges `[]` (R7 has no samples there); second: nodes `[5,2]`, edges `[7]` |

Other verified behaviors: `max_depth:0` → nodes `[start]`, examined 0; default `agg`/`op` when omitted
(`{"name":"rps","value":180}` == avg/`>=`); aliases `mean`, `ge`, `gt`, `le`, `lte`; start by `{"id":999}`
returns node `{"id":999,"depth":0,"via":null,"path":[999]}` with `200` (not validated); selecting by
`{kind,key}` that does not exist returns `404`; `{kind}` alone → `400 selector needs either id or kind+key`.

**Semantics/gotchas:**

- `window` defaults to `[at, at)` (empty). A metric predicate with omitted window **always fails** for every
  edge, returning only the start nodes. Always send a non-empty `window` with a metric predicate.
- `window` is not validated: `from >= to` silently acts like an empty window (no 400) in traverse/path
  (verified: inverted window `from=300,to=100` returned `200` start-only in traverse and cost `1.0` in metric
  path; the same edge passed with `[100,400)` and cost `2.0`).
- Metric predicate on an edge with no series or no points in the window is **false** (edge skipped); use
  `agg:"count", op:">=", value:1` to require "has data in window".
- Endpoint existence is checked at `at` (and `tx`), independent of the metric window. Edges closed at `at`
  are never traversed even if metrics exist in the window.
- Start nodes are returned even if absent at `at` (T5) or nonexistent by id; the UI should flag "start not
  present at this instant" by checking `as-of` or filtering against the snapshot.
- `examined` counts adjacency entries inspected (including entries rejected by time or metric), but excludes
  entries filtered out by `rel_types` (T9 examined 0). It is a rough work metric, not a node/edge count.
- BFS order / adjacency order: deterministic for a single relation type (insertion order); across multiple
  relation types, hash-map iteration can reorder edges/nodes between runs. Derive display order from `path`/
  `depth`; compare sets in tests.
- `truncated` is conservative at the boundary (`nodes.len() >= limit`).

**Frontend:** traversal workbench: start entity picker (kind/key; optionally id), `at` (default to selected
timeline instant), direction radio, max depth, relation-type chips, optional metric predicate builder
(name, agg, op, value) with a **required** metric window (pre-fill `[from,to)` and validate `from < to`),
limit. Render BFS tree/table from `path`/`via`/`depth` and link `via` edges to relation metrics. Show
`examined`/`truncated`, and warn when metric predicate has an empty window. Show bitemporal `tx` selector.

#### `POST /v1/query/path`

Cheapest route between `src` and `dst` at valid instant `at` (default now), under optional `tx`.

| field | required | default | meaning |
|---|---|---|---|
| `src`, `dst` | yes | — | selectors (`{kind,key}` or `{id}`); unknown `kind+key` → `404 not_found`; unknown `id` → `200 found:false`; selector missing key/id → `400 selector needs either id or kind+key` |
| `at` | no | now | valid instant |
| `window` | no | `[at, at)` | metric window for `weight:"metric"` |
| `tx` | no | latest | transaction-time belief |
| `max_depth` | no | `8` | hop bound (`u8`) |
| `direction` | no | `out` | `out`/`outgoing`, `in`/`incoming`, `both`/`either` |
| `rel_types` | no | all | relation type filter |
| `weight` | no | `"hops"` | `hops`/`hop` or `metric`; other → `400 unknown weight '...'` |
| `metric` | required when `weight:"metric"` | — | metric name; missing → `400 weight=metric requires metric` |
| `agg` | no | `avg` | aggregation for metric weight; unknown → `400` |

Response:

```json
{
  "as_of": 1705314750000000,
  "tx": null,
  "found": true,
  "hops": 2,
  "cost": 8.675,
  "nodes": [1, 4, 3],
  "edges": [2, 6]
}
```

Verified canonical paths (`nodes`/`edges` are ordered source→destination):

| # | Request | Result |
|---|---|---|
| P1 | api-7d9→db-1, `at=K(5)`, default hops | `found:true, hops:1, cost:1.0, nodes:[1,3], edges:[1]` |
| P2 | same, `weight:"metric", metric:"latency_p99", agg:"avg", window:[K(0),K(10))` | `found:true, hops:2, cost:8.675, nodes:[1,4,3], edges:[2,6]` — via cache-1 (6.45 + 2.225) beats direct R1 (27.25) |
| P3 | same metric weight, **no window** | `found:true, hops:1, cost:1.0, nodes:[1,3], edges:[1]` — every edge costs 1.0 |
| P4 | api-7d9→db-1, `at=K(12)` (dead) | `found:false, hops:0, cost:0.0, nodes:[], edges:[]` |
| P5 | api-7d9→db-1, `at=K(17)` (recovered) | `found:true, hops:1, cost:1.0, nodes:[1,3], edges:[1]` |
| P6 | P5 + metric window `[K(16),K(20))` | `found:true, hops:1, cost:33.75, nodes:[1,3], edges:[1]` (R1 latency avg of k16..19) |
| P7 | checkout→db-1, `at=K(5)` | `found:true, hops:2, cost:2.0, nodes:[5,1,3], edges:[5,1]` (via api-7d9) |
| P7b | checkout→db-1, `at=K(17)` | `found:true, hops:2, cost:2.0, nodes:[5,2,3], edges:[7,3]` (failover via api-8c1) |
| P8 | api-7d9→db-1, metric weight, metric `nope`, window `[K(0),K(10))` | `found:true, hops:1, cost:1.0, nodes:[1,3], edges:[1]` (unknown metric = missing telemetry) |
| P9 | P2 with `tx=2`, `at=K(17)` | `found:true, hops:2, cost:8.675, nodes:[1,4,3], edges:[2,6]` (old belief) |
| P10 | db-1→api-7d9, `at=K(5)`, `direction:"in"` | `found:true, hops:1, cost:1.0, nodes:[3,1], edges:[1]` |
| P11 | P2 with `max_depth:1` | `found:true, hops:1, cost:27.25, nodes:[1,3], edges:[1]` (direct route only) |

Other verified edge cases: `src == dst` → `found:true, hops:0, cost:0.0, nodes:[src], edges:[]` (checked on
sweep data); `weight:"metric"` with `metric` only (no `agg`) defaults to avg and produced 8.675; unknown
`weight` → 400; `src` by `{"id":999}` → `200 found:false`; selector missing key/id → 400.

**Semantics/gotchas:**

- Without `window`, metric-weight paths use cost `1.0` for every edge (missing telemetry fallback), so the
  result is identical to hop-count weighting. Always pass `window` for metric weights.
- Missing series/points in the window → edge cost `1.0`; negative aggregates are clamped to `0.0` (source).
- `cost` for hop weighting is the hop count as a float (`1.0`, `2.0`); when `found:false`, `cost:0.0`,
  `hops:0`, `nodes:[]`, `edges:[]`.
- Window is not validated for emptiness/inversion; an empty/inverted window falls back to cost 1.0 (verified).
- **NC-009:** when `weight:"metric"` and `max_depth` binds, `hops`/`cost` can describe a route that differs
  from the returned `nodes`/`edges` (observed `hops:2`, `nodes` length 5, `edges` length 4, `cost:11.0`).
  Derive displayed hop count from `edges.length` and draw the route from `nodes`/`edges`; avoid setting
  `max_depth` below the natural route length in metric mode unless you account for this bug.
- Equal-cost ties and mixed relation types can make the chosen route order-dependent across runs (Dijkstra
  tie-breaks by hops then node id, but adjacency iteration order over multiple types is hash order). For
  deterministic tests, use distinct costs or a single relation type.

**Frontend:** path finder: src/dst pickers, `at`, direction, relation types, `max_depth`, weight toggle
("fewest hops" vs `lowest <metric> (<agg>)`), metric window (required in metric mode, validated client-side),
and an explanatory note that "missing samples cost 1.0". Highlight route nodes/edges on the topology, show
`cost`/`hops`/`found`. Compute displayed hop count from `edges.length` to side-step NC-009; show route nodes
in order; link each edge to relation metrics.

---

### 3.6 History, metrics and change feed

#### `GET /v1/entities/{kind}/{key}/history`

Resolved version intervals for one vertex. `kind` and `key` are URL path segments — percent-encode them
(`docker%3A%2F%2Fapi-7d9`). Query params: `from`, `to` (TimeSpec, optional), `tx` (u64, optional).

- Defaults: `from = now - 1h`, `to = now + 1µs`. **Open-ended versions overlap any window**, so the default
  window still returns the current open version of an old entity; closed versions older than the last hour
  are omitted. For historical fixtures, always pass explicit `from`/`to`.
- Unknown identity → `404 {"error":{"code":"not_found","message":"entity container:nope not found"}}`.
  Known identity with no overlapping versions → `200` with `version_count:0` (verified for a window before
  the first version).
- Response:

```json
{
  "kind": "container",
  "key": "docker://api-7d9",
  "window": { "from": 1705314600000000, "to": 1705315200000000 },
  "tx": null,
  "version_count": 3,
  "versions": [
    { "index": 0, "valid_from": 1705314600000000, "valid_to": 1705314900000000,
      "commit_seq": 1, "ingested_at": 1705314600000000, "present": true,
      "props": { "image": "registry/api:1.4.2", "namespace": "prod", "node": "k8s-03",
                 "pod": "api-7d9f" } },
    { "index": 1, "valid_from": 1705314900000000, "valid_to": 1705315020000000,
      "commit_seq": 5, "ingested_at": 1705314900000000, "present": false, "props": {} },
    { "index": 2, "valid_from": 1705315020000000, "valid_to": null,
      "commit_seq": 6, "ingested_at": 1705315020000000, "present": true,
      "props": { "image": "registry/api:1.4.2", "namespace": "prod", "node": "k8s-03",
                 "pod": "api-7d9f", "restarted": true } }
  ]
}
```

(Full verified response for `api-7d9` over `[K(0), K(20))`; `ingested_at` equals `observed_at` from the seed.)

- `valid_to` is the resolved effective end: next version's `valid_from`, capped by explicit `valid_to`; `null`
  for the last version (open-ended or, under `tx`, the latest version visible at that belief).
- `present:false` is a disappearance marker (delete or cascade) with `props:{}`. A present row means the
  entity existed from `valid_from` until the next row/window end.
- `index` is the chain index (0-based, valid-time order); `commit_seq` is the transaction that recorded the
  version; `ingested_at` = `observed_at` (or server clock if omitted).
- `tx` filters versions to `commit_seq <= tx`. Verified for `api-7d9` `[K(0),K(20))`: `tx=2` → 1 version
  (`index 0`, `valid_to:null`); `tx=5` → 2 versions (`present` then `absent` with `valid_to:null`); state
  under `tx` does not change `valid_from`.
- Window overlap: `[K(9),K(13))` → 2 versions (`index 0`, `index 1`); `[K(14),K(20))` → 1 version (`index 2`),
  because `index 1`'s effective end is `K(14)`.
- `api-8c1` `[K(0),K(20))`: 3 present versions, intervals `[K(0),K(3))` (Pending), `[K(3),K(6))`
  (`restarts:1`), `[K(6),null)` (`restarts:2`), commits 1, 3, 4.
- **NC-010b:** same-`valid_from` corrections can leave a zero-length present version and make DURING show old
  props (see §4.2).

**Frontend:** entity detail page: identity, version timeline (bars for present intervals, gaps/hatched bars
for `present:false`), props snapshot per version, commit/ingest metadata, `tx` selector (commits from
history + `commit_seq`), "view topology at this version start" → `as-of?t=valid_from&kind=...`. Always send
explicit `from`/`to` when working with historical fixtures; encode `kind`/`key`.

#### `GET /v1/relations/{id}/metrics`

Raw or downsampled series for one `(relation id, metric name)`. Path `id` is relation id (numeric; non-numeric
→ plain-text 400). Query params:

| param | required | meaning |
|---|---|---|
| `name` | yes | metric name, e.g. `rps`, `latency_p99`, `error_count` |
| `from`, `to` | yes | window `[from, to)`; `from >= to` → JSON `400 window must be non-empty: from < to`; missing → plain-text 400 |
| `step` | no | bucket width in µs; absent, `0` or negative → raw points (verified `0` and `-5` → `"raw"`) |

Unknown series (including unknown relation id) → `404`:
`{"error":{"code":"not_found","message":"series rps on relation 999"}}`.

Response (raw):

```json
{
  "relation_id": 1,
  "metric": "rps",
  "window": { "from": 1705314600000000, "to": 1705315200000000 },
  "summary": { "count": 20, "sum": 4300.0, "avg": 215.0, "min": 120.0,
               "max": 310.0, "p50": 210.0, "p99": 310.0 },
  "series": {
    "resolution": "raw",
    "points": [
      { "ts": 1705314600000000, "value": 120.0 },
      { "ts": 1705314630000000, "value": 130.0 }
    ]
  }
}
```

(Trimmed: 20 points `120..310` step 10 at `K(0)..K(19)`; response also has keys in alphabetical order.)

Response (stepped, `step=60000000` = 60 s):

```json
{
  "relation_id": 1,
  "metric": "rps",
  "window": { "from": 1705314600000000, "to": 1705315200000000 },
  "summary": { "count": 20, "sum": 4300.0, "avg": 215.0, "min": 120.0,
               "max": 310.0, "p50": 210.0, "p99": 310.0 },
  "series": {
    "resolution": "step",
    "step_us": 60000000,
    "points": [
      { "ts": 1705314600000000, "count": 2, "avg": 125.0, "min": 120.0, "max": 130.0 },
      { "ts": 1705314660000000, "count": 2, "avg": 145.0, "min": 140.0, "max": 150.0 }
    ]
  }
}
```

(Trimmed: 10 buckets at `K(0), K(2), ..., K(18)`.)

Verified canonical results:

| Query | Result |
|---|---|
| R1 `rps` raw `[K(0),K(20))` | 20 points `120,130,...,310`; summary `count:20, sum:4300.0, avg:215.0, min:120.0, max:310.0, p50:210.0, p99:310.0` |
| R1 `rps` `step=60000000` | 10 buckets `avg 125,145,...,305`, each `count:2`, `min/max` per pair; summary unchanged |
| R1 `rps` `step=120000000` | 5 buckets at `K(0),K(4),K(8),K(12),K(16)`: `avg 135,175,215,255,295`, `count:4` each |
| R1 `latency_p99` raw | `25.0..34.5` step 0.5; summary `count:20, sum:595.0, avg:29.75, min:25.0, max:34.5, p50:29.5, p99:34.5` |
| R1 `error_count` raw | values `[0,0,1,0,2,0,1,0,0,1,3,3,5,8,6,4,3,2,1,0]`; summary `count:20, sum:40.0, avg:2.0, min:0.0, max:8.0, p50:1.0, p99:8.0` |
| R7 `rps` raw `[K(16),K(20))` | 4 points `50,80,110,140`; summary `count:4, sum:380.0, avg:95.0, min:50.0, max:140.0, p50:80.0, p99:140.0` |
| R7 `rps` `step=60000000` | 2 buckets: `(ts K(16), count 2, avg 65, min 50, max 80)`, `(ts K(18), count 2, avg 125, min 110, max 140)` |
| R6 `queries` `rps` raw | `90..185` step 5; summary `count:20, sum:2750.0, avg:137.5, min:90.0, max:185.0, p50:135.0, p99:185.0` |
| boundaries | `[K(0),K(19))` → 19 points; `[K(0),K(20))` → 20; `[K(1),K(20))` → 19; `[K(5),K(10))` → 5; `[K(10),K(15))` → 5 |
| R1 `rps` during outage `[K(10),K(15))` | 5 points `220..260`, `avg:240.0` — series ignores edge validity |
| R7 `rps` before existence `[K(0),K(16))` | `summary:null`, `points:[]` (200, not 404) |
| R1 `rps` `from=K(0)+10s`, `step=60s` | buckets anchored at `from`: `K(0)+10s`, `+70s`, ...; last bucket `count:1` |
| `name=absent` / relation 999 | `404 not_found` |

**Semantics/gotchas:**

- **Half-open window:** `to` must be strictly greater than the last sample timestamp to include it
  (`to=K(19)` drops the sample at exactly `K(19)`).
- **Bucket anchoring:** bucket timestamp = `from + floor((ts - from)/step) * step`; only non-empty buckets are
  emitted; `step_us` is echoed. Changing `from` shifts bucket boundaries.
- **Summary is independent of `step`** and always computed from the raw points in `[from,to)`:
  `count`, `sum`, `avg`, `min`, `max`, `p50`, `p99`; `summary` is `null` when no points.
  Percentiles are nearest-rank: `sorted[ceil(q*n) - 1]` (0-based). `p50` ≈ median, `p99` = max for small n.
- Series are per `(relation id, name)`, not per version: samples exist during closed intervals and before a
  reopened version (verified R1 outage points). Overlay edge validity from `as-of`/`history`/`diff`.
- `resolution:"step"` points have `{ts,count,avg,min,max}` (no `p50/p99` in buckets); raw points have
  `{ts,value}`. No `null` gaps are materialized — missing buckets are simply absent.
- Unknown metric/relation is `404`; an empty window for an existing series is `200` with `summary:null` and
  `points:[]`.
- No `tx`, no pagination; large windows return all points. Step is in microseconds.

**Frontend:** relation detail page: metric selector (from known names or `as-of?metrics=true` keys), time
window, resolution toggle (raw vs 30 s / 60 s / custom step), chart from `series.points`, summary stat cards
from `summary`, plus a band/annotation for edge validity (from as-of/history) and `null`/empty state when
`summary:null`. Show `relation_id`, endpoints, type (from `as-of` edge or known seed) and edge props.

#### `GET /v1/changes`

Incremental graph change feed. Params: `since` (u64, default 0; return `commit_seq > since`), `limit`
(default 1000, clamped 1..100000).

```json
{
  "since": 0,
  "next_since": 8,
  "count": 20,
  "changes": [
    { "commit_seq": 1, "ingested_at": 1705314600000000, "kind": "entity", "id": 1,
      "valid_from": 1705314600000000, "absent": false }
  ]
}
```

(Trimmed to first event; the canonical seed produces **20 events**: commit 1 → 5 entity events (ids 1..5);
commit 2 → 6 relation events (ids 1..6); commit 3 → entity 2; commit 4 → entity 2; commit 5 → entity 1 +
relation 1 + relation 2 + relation 5 (all `absent:true`); commit 6 → entity 1; commit 7 → relation 1;
commit 8 → relation 7. `next_since: 8`.)

Verified commit-5 cascade events (in this order):

```json
[
  { "commit_seq": 5, "ingested_at": 1705314900000000, "kind": "entity",   "id": 1, "valid_from": 1705314900000000, "absent": true },
  { "commit_seq": 5, "ingested_at": 1705314900000000, "kind": "relation", "id": 1, "valid_from": 1705314900000000, "absent": true },
  { "commit_seq": 5, "ingested_at": 1705314900000000, "kind": "relation", "id": 2, "valid_from": 1705314900000000, "absent": true },
  { "commit_seq": 5, "ingested_at": 1705314900000000, "kind": "relation", "id": 5, "valid_from": 1705314900000000, "absent": true }
]
```

- Events are ordered by apply order (commit ascending; within a commit, entity events in batch order, then
  cascade relation events). `kind` is `"entity"` or `"relation"`; `id` is the dense id; `valid_from` is the
  new version's start; `absent:true` means deletion/close marker; `ingested_at` = `observed_at` (or now).
- `next_since` = max `commit_seq` in the page, or `since` when the page is empty. Polling pattern:
  `cursor = next_since`.
- **Metrics are not in the feed.** Metric ingestion and flushes produce no change events; poll metric
  endpoints separately or refresh on a timer/selected relation.
- **Feed is in-memory only.** The ring is not persisted/rebuilt: after a restart `/v1/changes?since=0`
  returned `{"since":0,"next_since":0,"count":0,"changes":[]}` even though `commit_seq` was 8. Only new
  commits after restart appear (verified: new writes produced commits 9 and 10 in the feed).
- **NC-011 (verified):** when `limit` cuts inside a commit, `next_since` jumps to that commit's sequence and
  the next page uses `commit_seq > since`, silently dropping the remaining sibling events of the cut commit.
  Reproduced twice: with `examples/sweep` (4 entity events in commit 1), page 1 `since=0&limit=2` returned
  entity ids 1,2 with `next_since:1`, and page 2 `since=1` returned only commit 2 (relations) — entity ids
  3,4 were lost; the standalone 5-entity repro in `phase-c/defect-repros.txt` lost ids 3,4,5 the same way.
  Mitigation: use a `limit` larger than any commit's event count (e.g. 100000 capped) and/or detect
  `count == limit`; if paging, re-fetch from `next_since - 1` and dedupe (still loses events if one commit
  exceeds `limit`); verify cursors against `stats.commit_seq` and fall back to `as-of` + `history` on gaps.
- `since=50` beyond latest → `count:0, next_since:50`.
- Unknown extra params are ignored; `since=abc` → plain-text 400; `limit=0` → 1.

**Frontend:** live/recent-changes feed and cache invalidation. Keep `{cursor, lastCommit}` in state; poll
`/v1/changes?since=cursor&limit=...`; dedupe by `(commit_seq, kind, id)`; display `entity`/`relation` events
with `absent` markers, link ids to history/metrics. Detect restart/gap: fetch `/v1/health` or `/v1/stats`;
if `commit_seq > cursor` while the feed returns empty (or the feed's first event jumps past expected), show a
"resync needed" banner and reload `as-of` + `history`. Because metrics are not in the feed, do not rely on it
for chart refreshes.

---

### 3.7 API documentation endpoints

- `GET /swagger` → `303 See Other`, `location: /swagger/` (relative asset serving).
- `GET /swagger/` → `200 text/html` (Swagger UI; "Try it out" enabled; assets like `/swagger/swagger-ui.css`
  are served from the same server). Useful link-out for developers.
- `GET /api-doc/openapi.json` → `200 application/json`, 12,583 bytes at audit, OpenAPI `3.1.0`, title
  "NetChronicle API", 17 paths (all endpoints above), `components.schemas: {}` (empty; request/response bodies
  are generic `Value`). Do not expect generated typed clients from it.

---

## 4. Gotchas, edge cases and known defects

### 4.1 Behavioural gotchas (all live-verified unless marked source-verified)

| # | Gotcha | Evidence / impact | Workaround |
|---|---|---|---|
| 1 | No CORS | `OPTIONS` → 405, no `Access-Control-*` | Proxy server-side; don't call from browser cross-origin |
| 2 | Two error formats | Engine errors JSON; extractor errors plain text 400/413/415/422; 405 empty | Parse content-type; handle non-JSON bodies |
| 3 | Timestamp units mixed | Responses µs; jobs endpoints ms; inputs accept 6 forms | Convert per endpoint; helper `us→ms` for jobs |
| 4 | `metrics=true` silently ignored without both `from` & `to` | `as-of?t=...&metrics=true` → `metrics:null`, 200 | Always send both; validate in UI |
| 5 | `kind`/`rel` filter leak | `as-of?kind=service` → 1 node, 5 edges; `during?kind=service&rel=calls` → 1 node, 4 edges | Fetch unfiltered and filter client-side, or reconcile endpoints |
| 6 | `metrics=true` keys limited | Only `.avg`, `.max`, `.p99` per metric; empty window → `{}`; not requested → `null` | Use relation metrics endpoint for min/sum/count/p50; handle `{}`/`null` |
| 7 | `DURING` returns earliest overlapping version | api-8c1 in `[K(4),K(8))` shows `restarts:1` version `[K(3),K(6))`, not `restarts:2` | Show interval explicitly; link to `history`; use `as-of?t=to` for end-state |
| 8 | `DURING` does not accept `tx` | Ignored; always latest belief | Use `as-of?tx=` for belief snapshots |
| 9 | `DIFF` filters are independent | `rel=routes_to` still includes node changes; `kind=...` does not filter edges | Explain or client-filter list |
| 10 | Traverse/path metric window required | No `window` → empty `[at,at)` → metric predicate fails (start only); path costs 1.0/edge | Always send non-empty `window`; validate `from<to`; offer `count>=1` for "has data" |
| 11 | Traverse/path empty window not validated | Inverted window `from=300,to=100` returned 200 start-only (traverse) / cost 1.0 (path), no 400 | Client-side validation |
| 12 | Dead/nonexistent start in TRAVERSE | Dead start returned at depth 0; `{"id":999}` returned as node; `kind+key` missing → 404 | Validate id selectors against snapshot; flag absent start |
| 13 | PATH nonexistent id | `{"id":999}` → 200 `found:false`; `kind+key` missing → 404 | Prefer kind+key selectors in UI |
| 14 | `truncated` false positive | `as-of?limit=5` with 5/5 → `truncated:true`; traverse `limit=3` with 3 nodes → true | Treat `truncated` as "may be complete"; fetch with `limit = count+1` or higher to confirm |
| 15 | `limit=0` clamps to 1 | Not an error; returns 1 row | Validate min 1 client-side |
| 16 | Unstable array ordering | as-of/during/diff order varies; traverse edges `[1,2]` vs `[2,1]` observed across runs | Sort by id / derive from `path`; set comparisons in tests |
| 17 | `history` default window is last hour | Open-ended versions still appear, closed old versions omitted; response `window` shows now-based bounds | Always pass explicit `from`/`to` for historical fixtures |
| 18 | URL encoding for history path | `docker://api-7d9` unencoded → 404 `route_not_found`; `%3A%2F%2F` works | `encodeURIComponent` kind and key |
| 19 | `+` in URL timestamps | Raw `+08:00` → space → JSON 400 `cannot parse timestamp` | Use `Z` or `%2B` |
| 20 | Delete inference | Entity/relation without `op` and without `props` = delete; `props:{}` = upsert | Always send `props` or explicit `op` |
| 21 | Props are flat scalars only | Nested objects/arrays → 422 plain text; `null` stored/returned | Flat forms; omit empty keys; handle null |
| 22 | Entity/relation upsert replaces props | `{a,b}` then `{a}` removes `b` | Send full props each update |
| 23 | Graph writes not idempotent | Retry appends version; same `valid_from` → zero-length predecessor | Deduplicate events client-side; use unique observed_at/valid_from |
| 24 | Metric writes are timestamp-keyed | Same `(relation,metric,ts)` overwrites; retries safe | Safe to retry; late data allowed |
| 25 | Unknown metric relations counted per entry | 2 samples + 1 series → `skipped_unknown_relations:3`; examples capped at 5 | Create relations before metrics; show skip count/examples |
| 26 | Series ignore edge validity | R1 has samples for `[K(10),K(15))` while closed; query returns avg 240 | Overlay validity from graph; don't infer "up" from data presence |
| 27 | Metrics ACK is buffered, not durable | No metric WAL; loss on hard kill before flush; `--no-workers` never auto-flushes | Flush job or graceful shutdown; show durability warning |
| 28 | `changes` is in-memory and excludes metrics | Empty after restart; metrics writes produce no events | Reconcile cursor with `commit_seq`; snapshot fallback; poll metrics separately |
| 29 | `changes` pagination can drop commit siblings (NC-011) | limit=2 on 4-event commit loses ids 3,4 | Large `limit`; cursor checks; snapshot fallback |
| 30 | Retention deletes old metric segments | Default 7d + fixed 2024 timestamps → `removed 1 segments ... older than 7d`; metrics become empty | `NC_RETENTION_DAYS=0` or `--no-workers`; don't run retention job in fixtures |
| 31 | `--no-workers` manual jobs never execute | POST run → `queued:true`, run stays `status:"pending"`; metrics stay buffered until shutdown | Use workers for job tests; or flush at graceful shutdown |
| 32 | `health` reconciliation is startup-only | health `scanned_files:0` while stats `segments:1` after flush | Label as startup verdict; use stats for live counts |
| 33 | Stats counters reset/jump on restart | `points_ingested_since_start` → 0; `watermarks` 6/8 → 4097 → 8193; new IDs jump to 4097 block | Don't assert these; use fresh dir per test |
| 34 | No relation history, metric catalog, search, or id lookup | See §1 | Reconstruct from as-of/diff/changes; maintain name lists in UI |
| 35 | Health degraded is still HTTP 200 | Corrupt segment → `status:"degraded"`, graph queries work, metrics empty | Check `status`/`warnings`, not HTTP code |
| 36 | Job timestamps are ms, details free-form | `snapshot 1269 bytes at commit_seq 8`, `sealed segment ...`, `retention disabled` | Display `detail` as text; don't parse for control flow |

### 4.2 Defects live at audit time — all fixed in NC-009/NC-010/NC-011 (historical repro evidence)

> None of these defects exist at HEAD. They are retained only as repro evidence; the current
> suite has 0 `#[ignore]` repros (see [docs/testing.md](testing.md) §3.1).

[docs/testing.md](testing.md) tracks four `#[ignore]` repros (NC-009, NC-010×2, NC-011) that are expected
to fail. We reproduced all four over HTTP against the release server; they are **not fixed** at commit
`71c4411`. Running the in-process repros (`cargo test -p nc-server --test regressions -- --ignored
--test-threads=1`) gives `0 passed; 4 failed`, confirming the same four defects (transcript in
`phase-c/regressions-ignored-run.txt`).

**NC-009 — metric-weighted PATH can return inconsistent `hops`/`cost` vs `nodes`/`edges` when `max_depth`
binds.**
Repro (see `/tmp/nc-api-audit/phase-c/defect-repros.txt`): graph `S→A→B→X` (each weight 1), `S→X` (weight 10),
`X→D` (weight 1); query `S→D` at 5000, window `[0,10000)`, `max_depth:3`, `weight:"metric"`, `metric:"w"`.
Actual response:

```json
{ "as_of": 5000, "tx": null, "found": true, "hops": 2, "cost": 11.0,
  "nodes": [1, 2, 3, 4, 5], "edges": [1, 2, 3, 5] }
```

`hops:2`/`cost:11.0` correspond to the intended `S→X→D` route, while `nodes`/`edges` describe the 4-hop
`S→A→B→X→D` chain. Without `max_depth`, the same query returned `hops:4, cost:4.0` with the same 4-hop route.
**Impact:** route display can disagree with the hop counter; any `max_depth`-limited metric path is suspect.
**Mitigation:** show `edges.length` as the hop count and render `nodes`/`edges`; avoid binding `max_depth` in
metric mode (use default 8 for small graphs and validate the returned `edges.length` yourself); if
`hops != edges.length`, flag the result as approximate. (NC-009 is in the remediation backlog.)

**NC-010a — DURING returns an edge whose endpoints are dead throughout the queried window.**
Repro: create `d:A`/`d:B` at 1000; delete `d:A` at 2000; late-record edge `d:A→d:B` for 1500. Query
`as-of?t=2500` → edge hidden; query `during?from=2500&to=3000` → edge 6 (`src:6,dst:7`, `valid_from:1500`)
appears. Cause: DURING checks endpoint existence only at the version's start (`valid_from`), not over the
window. **Impact:** a "what existed in this window" view can show a channel between dead containers.
**Mitigation:** for each returned edge, cross-check endpoint presence with `as-of` at the window end (and at
`max(from, edge.valid_from)`); hide or annotate edges whose endpoints are absent through the window.

**NC-010b — same-`valid_from` correction leaves a zero-length stale version visible to DURING/history.**
Repro: upsert `d:C` at 1000 with `{v:"old"}`, then again at 1000 with `{v:"new"}`. `as-of?t=1500` shows
`{v:"new"}` (correct), but:

- `during?from=900&to=2000` returns `C` with `valid_from:1000, valid_to:1000, props:{"v":"old"}`;
- `history?from=0&to=2000` returns two present versions: `[1000,1000)` props `old` and `[1000,null)` props
  `new`.

**Impact:** corrections/backfills at the same valid time produce zero-length rows and stale DURING props.
**Mitigation:** in history UI hide or collapse zero-length versions (`valid_to == valid_from`); in DURING,
don't trust the single row's props when `valid_from == valid_to` (or when multiple versions share the
window) — fetch `as-of` at `to` or `history` for the authoritative state. Avoid emitting same-`valid_from`
updates in collectors; correct with a later `valid_from` when possible.

**NC-011 — `changes` pagination drops events that share a commit with the page boundary.**
Repro (with `examples/sweep` commit 1 of 4 entity events; see also `phase-c/defect-repros.txt`): page 1
`since=0&limit=2` returns ids 1,2 with `next_since:1`; page 2 (`since=1`) jumps to commit 2, losing entity ids
3,4. **Impact:** incremental live views silently miss events
when `limit` is small. **Mitigation:** request a large `limit` (e.g. `100000`) so commits are not split;
if `count == limit`, do not trust `next_since` alone — use `since = next_since - 1`, dedupe, and if a single
commit still exceeds `limit`, fall back to a full `as-of`/`history` refresh. Also verify against
`stats.commit_seq` after a restart.

**Related but not ignored-defect:** the `retention.gc` behavior described in §4.1 #30 is by design; it only
looks like data loss when fixtures use fixed old timestamps with default retention. `reconcile.rs` startup
quarantine (§3.2 health) is also by design and verified.

---

## 5. Canonical seed scenario (deterministic frontend fixture)

All timestamps are fixed. **Base:** `2024-01-15T10:30:00Z` = `1705314600000000` µs (`K(0)`).
**Step:** 30 s = `30_000_000` µs. `K(k) = 1705314600000000 + k * 30_000_000`.
The scenario extends [examples/sweep.json](../examples/sweep.json) (4 containers, 4 call edges, 4 metric
arrays) with a service entity, a `routes_to`/`queries` relation, a deletion + recreation, a failover route,
property churn and 20 metric windows. It exercises every endpoint and every page.

### 5.1 Start and seed (exact commands)

```bash
cd /Volumes/Extend1T/Github/NetChronicle
cargo build --release --bin netchronicle

# Fresh data dir; NC_RETENTION_DAYS=0 keeps 2024 metric segments alive with workers enabled.
rm -rf /tmp/nc-frontend-data
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve \
  --data-dir /tmp/nc-frontend-data --bind 127.0.0.1:18080 &
SERVER_PID=$!

# Wait for readiness
until curl -sf http://127.0.0.1:18080/v1/health >/dev/null; do sleep 0.1; done

# Seed + assert the canonical scenario (script in Appendix B; also at /tmp/nc-api-audit/canonical-seed/seed.py)
python3 /tmp/nc-api-audit/canonical-seed/seed.py \
  --base http://127.0.0.1:18080 --verify
# -> prints each POST response and "ALL CANONICAL ASSERTIONS PASSED"

# Stop (graceful SIGTERM flushes metrics + checkpoints graph)
kill -TERM "$SERVER_PID"; wait "$SERVER_PID"
```

- Copy `seed.py` from `/tmp/nc-api-audit/canonical-seed/seed.py` into `frontend/` tests if you want it
  checked in; it only uses the Python standard library and can also dump the payload JSON files with
  `--out <dir>` (the already-generated files are in `/tmp/nc-api-audit/canonical-seed/0*.json`).
- **Run against a fresh data dir.** Re-running `seed.py` on a non-fresh dir appends versions and changes
  history/IDs.
- If you don't need job execution, `--no-workers` also works (metrics remain buffered and are flushed at
  graceful shutdown); manual job runs then stay `pending`. Do not use default `NC_RETENTION_DAYS=7` with
  workers for this fixture.
- The server can also be launched with `cargo run -q --bin netchronicle -- serve --data-dir ... --bind ...`.

### 5.2 Timeline and commits

`K(k)` UTC times: `K(0)=10:30:00`, `K(3)=10:31:30`, `K(6)=10:33:00`, `K(10)=10:35:00`, `K(14)=10:37:00`,
`K(15)=10:37:30`, `K(16)=10:38:00`, `K(18)=10:39:00`, `K(19)=10:39:30`, `K(20)=10:40:00`.

| Batch | Commit | Valid from (µs / UTC) | Action |
|---|---|---|---|
| `01-entities` | 1 | `K(0)` 10:30:00 | POST 5 entities → IDs 1..5 |
| `02-relations` | 2 | `K(0)` 10:30:00 | POST 6 relations → IDs 1..6 |
| `03-api8c1-restarts1` | 3 | `K(3)` 10:31:30 | api-8c1: `phase:"Running"`, `restarts:1` |
| `04-api8c1-restarts2` | 4 | `K(6)` 10:33:00 | api-8c1: `restarts:2` |
| `05-delete-api7d9` | 5 | `K(10)` 10:35:00 | `op:"delete"` on api-7d9; closes R1, R2, R5 in same commit |
| `06-recreate-api7d9` | 6 | `K(14)` 10:37:00 | api-7d9 recreated (`restarted:true`); old edges stay dead |
| `07-reopen-r1` | 7 | `K(15)` 10:37:30 | Re-open R1 (same triple → same ID 1) with `gen:2` |
| `08-failover-r7` | 8 | `K(16)` 10:38:00 | New R7: checkout → api-8c1 `routes_to` (`failover:true`) → ID 7 |
| `09-metrics-base` | — | start `K(0)`, 20 × 30 s | Series for R1..R6 × `{rps, latency_p99, error_count}` |
| `10-metrics-failover` | — | start `K(16)`, 4 × 30 s | Series for R7 × `{rps, latency_p99, error_count}` |

Every entity/relation event sets `observed_at = valid_from`, so `ingested_at` in history/changes is
deterministic (`K(0), K(3), K(6), K(10), K(14), K(15), K(16)`).

**Entities** (kind / key / ID / base props at `K(0)`):

| ID | kind | key | props |
|---|---|---|---|
| 1 | container | `docker://api-7d9` | `{pod:"api-7d9f", namespace:"prod", node:"k8s-03", image:"registry/api:1.4.2"}` |
| 2 | container | `docker://api-8c1` | `{pod:"api-8c1a", namespace:"prod", node:"k8s-04", image:"registry/api:1.4.2", phase:"Pending"}` |
| 3 | container | `docker://db-1` | `{pod:"db-1", namespace:"prod", node:"k8s-07", image:"registry/db:15.2", role:"primary"}` |
| 4 | container | `docker://cache-1` | `{pod:"cache-1", namespace:"prod", node:"k8s-02", image:"registry/cache:7.0", role:"replica"}` |
| 5 | service | `checkout` | `{namespace:"prod", owner:"payments", tier:"critical"}` |

Later props: api-8c1 `K(3)` = `{..., phase:"Running", restarts:1}`, `K(6)` = `{..., phase:"Running", restarts:2}`;
api-7d9 `K(14)` = base + `restarted:true` (i.e. `{pod, namespace, node, image, restarted}`).

**Relations** (ID / src → dst / type / valid_from / props; first 6 at `K(0)`):

| ID | src → dst | type | valid_from | props |
|---|---|---|---|---|
| 1 | `api-7d9` → `db-1` | calls | `K(0)`; reopened `K(15)` | `{protocol:"TCP", port:5432}`; reopened adds `gen:2` |
| 2 | `api-7d9` → `cache-1` | calls | `K(0)`; closed `K(10)` | `{protocol:"TCP", port:6379}` |
| 3 | `api-8c1` → `db-1` | calls | `K(0)` | `{protocol:"TCP", port:5432}` |
| 4 | `api-8c1` → `cache-1` | calls | `K(0)` | `{protocol:"TCP", port:6379}` |
| 5 | `checkout` → `api-7d9` | routes_to | `K(0)`; closed `K(10)` | `{scheme:"http", weight:100}` |
| 6 | `cache-1` → `db-1` | queries | `K(0)` | `{protocol:"TCP", port:5432}` |
| 7 | `checkout` → `api-8c1` | routes_to | `K(16)` | `{scheme:"http", weight:100, failover:true}` |

All keys are `docker://...` containers except `checkout` (service). Entities/relations JSON payloads are
exactly in `/tmp/nc-api-audit/canonical-seed/01..08*.json` and generated by Appendix B's script.

**Metrics** (20 points at `K(0)..K(19)`, 30 s apart; `k = 0..19`):

| Series | `rps` | `latency_p99` | `error_count` |
|---|---|---|---|
| R1 (api-7d9→db-1) | `120 + 10k` → 120..310 | `25.0 + 0.5k` → 25.0..34.5 | `[0,0,1,0,2,0,1,0,0,1,3,3,5,8,6,4,3,2,1,0]` |
| R2 (api-7d9→cache-1) | `160 + 10k` → 160..350 | `6.0 + 0.1k` → 6.0..7.9 | `[0,0,0,1,0,0,0,1,0,0,1,2,1,0,0,0,0,0,0,0]` |
| R3 (api-8c1→db-1) | `140 + 10k` → 140..330 | `10.0 + 0.2k` → 10.0..13.8 | `[0,0,0,1,0,0,1,0,0,0,1,1,2,1,0,0,0,0,0,0]` |
| R4 (api-8c1→cache-1) | `150 + 10k` → 150..340 | `11.0 + 0.2k` → 11.0..14.8 | `[0,0,1,0,0,0,0,1,0,0,1,1,1,0,0,0,0,0,0,0]` |
| R5 (checkout→api-7d9) | `40 + 2k` → 40..78 | `3.0 + 0.1k` → 3.0..4.9 | `[0]*20` |
| R6 (cache-1→db-1) | `90 + 5k` → 90..185 | `2.0 + 0.05k` → 2.0..2.95 | `[0]*20` |
| R7 (checkout→api-8c1, `k=16..19`) | `[50,80,110,140]` | `[3.0,3.5,4.0,4.5]` | `[0,0,0,0]` |

Batch `09-metrics-base` posts R1..R6; batch `10-metrics-failover` posts R7 starting at `K(16)`.
Expected metric totals: `accepted 360` (18 series created) + `accepted 12` (3 series) → 21 series, 372 points.

### 5.3 Expected results cheatsheet

`seed.py --verify` asserts the core of these (as-of K18/K10, tx=2, during, diff K5→K17, history, R1/R7 metrics,
as-of metrics, traverse T1/T2/T5, path P1/P2/P4, changes, stats, health); the remaining rows were verified in
the audit probes under `phase-b/`. They are the recommended frontend integration-test expectations.
(Node/edge arrays are sets unless order is stated; IDs are fresh-dir only.)

| Check | Expected |
|---|---|
| POST responses | exactly the 10 responses in Appendix B (`commit_seq` 1..8; entity IDs 1..5; relation IDs 1..6 then 7; `accepted` 5,6,1,1,1,1,1,1,360,12) |
| `as-of?t=K(18)` | 5 nodes (IDs 1..5), 5 edges (IDs 1,3,4,6,7); api-7d9 `restarted:true`, `valid_from:K(14)`; R1 `gen:2`, `valid_from:K(15)`; R7 `valid_from:K(16)` |
| `as-of?t=K(10)` | 4 nodes, 3 edges `[3,4,6]` (deletion happens at exactly 10:35:00) |
| `as-of?t=K(18)&tx=2` | 5 nodes, 6 edges `[1..6]`; api-8c1 `phase:"Pending"`; R1/R2/R5 `valid_to:null` |
| `as-of?t=K(18)&tx=5` | 4 nodes, 3 edges `[3,4,6]` |
| `as-of?t=K(18)&tx=6` | 5 nodes, 3 edges `[3,4,6]` |
| `as-of?t=K(18)&tx=8` | 5 nodes, 5 edges `[1,3,4,6,7]` |
| `during?from=K(11)&to=K(13)` | 4 nodes, 3 edges `[3,4,6]` |
| `during?from=K(0)&to=K(20)` | 5 nodes, 7 edges `[1..7]`; api-8c1 row is `Pending` at `K(0)..K(3)` |
| `diff?t1=K(5)&t2=K(17)` | summary `nodes_added:0, nodes_removed:0, nodes_changed:2, edges_added:1, edges_removed:2, edges_changed:1`; nodes api-7d9 `restarted` and api-8c1 `restarts 1→2`; edges R1 `gen null→2`, R2 removed, R5 removed, R7 added |
| `diff?t1=K(5)&t2=K(12)` | summary `0/1/1`, `0/3/0` |
| `diff?t1=K(12)&t2=K(17)` | summary `1/0/0`, `2/0/0` |
| `history api-7d9 [K(0),K(20))` | 3 versions: present `[K(0),K(10))` commit 1; absent `[K(10),K(14))` commit 5; present `[K(14),null)` commit 6; `ingested_at` `K(0),K(10),K(14)` |
| `history api-7d9 tx=2` / `tx=5` | 1 version (`valid_to:null`) / 2 versions |
| `history api-8c1 [K(0),K(20))` | 3 present versions `[K(0),K(3))`, `[K(3),K(6))`, `[K(6),null)`; commits 1,3,4 |
| R1 `rps` raw `[K(0),K(20))` | summary `{count:20, sum:4300.0, avg:215.0, min:120.0, max:310.0, p50:210.0, p99:310.0}`; 20 points |
| R1 `rps` `step=60000000` | 10 buckets, `avg 125,145,...,305`, each `count:2` |
| R7 `rps` raw `[K(16),K(20))` | summary `{count:4, sum:380.0, avg:95.0, min:50.0, max:140.0, p50:80.0, p99:140.0}` |
| R7 `rps` `step=60000000` | 2 buckets: `(K(16),2,65.0,50.0,80.0)`, `(K(18),2,125.0,110.0,140.0)` |
| `as-of?t=K(18)&metrics=true&from=K(16)&to=K(20)` | R1 metrics exactly `{error_count.avg:1.5, error_count.max:3.0, error_count.p99:3.0, latency_p99.avg:33.75, latency_p99.max:34.5, latency_p99.p99:34.5, rps.avg:295.0, rps.max:310.0, rps.p99:310.0}` |
| `as-of?t=K(8)&metrics=true&from=K(0)&to=K(10)` | R1 rps avg 165, R2 205, R3 185, R4 195, R5 49, R6 112.5 |
| traverse T1 | nodes 3 `[1,3,4]`, edges set `{1,2}`, examined 3 |
| traverse T2 (`rps avg >= 180`) | nodes `[1,4]`, edges `[2]`, examined 3 |
| traverse T5 (`at=K(12)`) | nodes `[1]`, edges `[]`, examined 2 |
| traverse T11 (checkout, `at=K(5)`) | nodes `[5,1,3,4]`, edges `{5,1,2}`, examined 4 |
| path P1 (hops) | `found:true, hops:1, cost:1.0, nodes:[1,3], edges:[1]` |
| path P2 (metric latency avg, window `[K(0),K(10))`) | `found:true, hops:2, cost:8.675, nodes:[1,4,3], edges:[2,6]` |
| path P4 (`at=K(12)`) | `found:false, hops:0, cost:0.0, nodes:[], edges:[]` |
| path P7/P7b (checkout→db-1) | `[5,1,3]`/`[5,1]` at `K(5)`; `[5,2,3]`/`[7,3]` at `K(17)` |
| `changes?since=0` | `count:20, next_since:8`; commit 5 events = entity 1 absent, relation 1 absent, relation 2 absent, relation 5 absent |
| `stats` (after seed) | graph `{entities:5, relations:7, versions:20, commit_seq:8, anchors:14, full_snapshots:14, delta_versions:2, absent_markers:4, anchor_ratio:0.7, interned_symbols:5}` (NC-018-corrected; audit snapshot reported `anchors:18, anchor_ratio:0.9`); metrics `{series:21, points_ingested_since_start:372}` |
| `health` | `status:"ok", commit_seq:8, metadata_ok:true, metrics_ok:true` |

### 5.4 Determinism notes for automated tests

Deterministic on a fresh data dir with fixed clock-independent inputs:
entity/relation/series IDs, commit sequences, all interval boundaries, history `ingested_at`, changes
`ingested_at`, metric points/summaries, `stats.graph` counters (`entities`, `relations`, `versions`, `anchors`,
`anchor_ratio`, `commit_seq`, `interned_symbols`), `metrics.series`, `points_ingested_since_start`.

Non-deterministic or run-dependent (avoid exact assertions):
- Node/edge array order in `as-of`, `during`, `diff`; edge order in `traverse` across multiple types.
- `health.started_at`, `worker_id`, `workers_enabled`; `health.metrics_reconciliation` counts depend on what
  existed on disk at server startup (e.g. whether a previous run flushed/checkpointed before restart).
- Job timestamps, run IDs, run counts, and whether a scheduled flush ran (workers enabled); with
  `--no-workers` jobs stay pending and metrics stay buffered.
- `stats.metrics.buffered_points` vs `segments`/`segment_bytes` (depends on flush timing), `wal_bytes`,
  `watermarks`, and any ID allocated after a restart.
- `changes` after a restart (empty ring) and before/after background jobs.

For pure graph determinism, run with `--no-workers`; for job tests, run with workers enabled and
`NC_RETENTION_DAYS=0`, and poll job state instead of asserting times.

---

## 6. Frontend page map ("what should the frontend show")

| Page / view | Primary endpoint(s) | Data to show | Caveats / notes |
|---|---|---|---|
| **Status bar / Overview** | `GET /v1/health`, `GET /v1/stats`, `GET /v1/capabilities`, `GET /v1/jobs` | Status pill (`ok`/`degraded`), version, worker id, workers enabled, warnings; KPIs (entities, relations, versions, series, segments, buffered points, bytes, anchor ratio, commit_seq); job summary | Health reconciliation is startup-only; all times ms in jobs, µs elsewhere; stats counters are "ever seen" |
| **Topology explorer (AS OF)** | `GET /v1/graph/as-of` (+ `metrics=true&from&to`), `GET /v1/stats` | Time scrubber, kind/rel chips, graph/table (nodes/edges), node/edge props, resolved intervals; metric overlay (`.avg/.max/.p99`), belief selector (`tx` 0..commit_seq) | Arrays unordered → sort by id; kind/rel filter leak → filter client-side; `metrics=true` needs both `from` and `to`; `truncated` boundary caveat |
| **Time machine** | `GET /v1/graph/as-of?tx=`, `GET /v1/changes`, `GET /v1/entities/.../history`, `GET /v1/stats` | Commit timeline (from change feed + history `commit_seq`), belief-as-of-commit view, "what changed since" panel | `tx` not supported by `during`/`diff`/metrics/changes; changes ring resets on restart; NC-011 paging |
| **History / Entity detail** | `GET /v1/entities/{kind}/{key}/history`, `GET /v1/graph/as-of`, `GET /v1/relations/{id}/metrics` | Identity, props per version, presence/absence timeline bars, commit/ingest metadata, incident edges at a chosen instant, per-edge metric charts | URL-encode kind/key; always pass `from`/`to`; hide zero-length versions (NC-010b); `present:false` = gap; no relation history endpoint |
| **DURING window** | `GET /v1/graph/during`, `GET /v1/graph/as-of` | Elements existing at any point in `[from,to)`, interval bars, start/end controls | Returns earliest overlapping version per element (not state at end); filter leak; NC-010a/010b; link to `as-of?t=to` for end state and `history` for all versions |
| **DIFF compare** | `GET /v1/graph/diff` | Summary badges (+/–/~) and lists of added/removed/changed nodes & edges with before→after property table; swap t1/t2; reverse diff | Filters are independent; edges with dead endpoints treated absent; no tx/limit; values are raw JSON incl. null |
| **Traverse workbench** | `POST /v1/query/traverse`, `GET /v1/relations/{id}/metrics` | Start selector, at, direction, depth, rel types, metric predicate + window; BFS tree/table from `path`/`via`/`depth`, `examined`, `truncated`; link traversed edges to metrics | Window required for metric predicates; dead/nonexistent id start returned; empty/inverted window not rejected; unstable order across relation types; start not validated by id |
| **Path finder** | `POST /v1/query/path`, `GET /v1/relations/{id}/metrics`, `GET /v1/graph/as-of` | Src/dst, at, window, weight (hops vs metric+agg), direction, rel types, max depth; route nodes/edges in order, cost/hops/found; step-by-step metrics | Metric mode without window costs 1.0/edge; unknown metric → fallback; NC-009 `hops` vs `edges.length`; validate `window`; prefer kind+key selectors |
| **Relation detail / Metrics** | `GET /v1/relations/{id}/metrics`, `GET /v1/graph/as-of` | Endpoint names/type/props, edge validity bands, raw/step chart, summary stats (count/sum/avg/min/max/p50/p99), metric selector, window/step controls, outage bands | Series span closed periods; half-open `to`; buckets anchored at `from`; summary null when empty; no metric catalog/list endpoint; no relation history |
| **Live change feed** | `GET /v1/changes`, `GET /v1/health`/`/v1/stats`, `GET /v1/graph/as-of` | Event list (entity/relation, id, valid_from, ingested_at, absent), cursor, "resync needed" state; links to history/metrics | Metrics not in feed; ring in-memory (empty after restart); NC-011; use large `limit`/snapshot fallback; compare cursor to `commit_seq` |
| **Jobs / Operations** | `GET /v1/jobs`, `GET /v1/jobs/{name}`, `POST /v1/jobs/{name}/run`, `GET /v1/health` | 4 job cards (interval, last/next run, last status/error), run history (trigger, attempt, duration, detail/error), Run-now with polling | Job timestamps are ms; `detail` free-form; `--no-workers` → run stays pending; retention job can delete old metric segments; workers_enabled from health |
| **Ingest / collector console** (optional) | `POST /v1/entities`, `/v1/relations`, `/v1/metrics` | Batch JSON editors, responses (IDs, commit_seq, accepted, skipped unknowns), warnings about idempotency/durability | Requires `Content-Type: application/json`; delete inference; props flat scalars; non-idempotent graph writes; metrics buffered ACK |
| **Developer / API reference** | `GET /swagger/`, `GET /api-doc/openapi.json`, `GET /v1/capabilities` | Embedded Swagger link/iframe, capability table, this inventory | OpenAPI lacks schemas; Swagger UI redirects from `/swagger` |

**Suggested minimum pages for the first Topcoat iteration:** Overview, Topology (AS OF + tx + metrics overlay),
Entity Detail (history), Diff, Traverse, Path, Relation Metrics, Changes/Live, Jobs, API reference link. The
canonical seed makes every one of these render meaningful data.

---

## 7. Running the backend for development and tests

### 7.1 CLI and configuration

> **Historical CLI snapshot:** `info` is read-only by default now (`info --create` opts in),
> `demo` refuses non-empty directories unless `--force`, `--windows` is `1..=1000`, and
> `data.lock` enforces a single writer (NC-008/NC-017). See [README.md](../README.md#configuration).

Binary: `target/release/netchronicle` (crate `nc-server`, binary name `netchronicle`). Commands:

```text
netchronicle [--data-dir DIR] [COMMAND]
  serve  --bind ADDR [--no-workers] [--sync-wal] [--anchor-stride N]
  info   --data-dir DIR
  demo   [--windows N] --data-dir DIR
```

- `--data-dir` is global (also `NC_DATA_DIR`); precedence flag > env > default. Defaults: data dir
  `./netchronicle-data`, bind `127.0.0.1:8080`, `anchor_stride 8`, workers enabled, retention 7 days,
  metrics flush 10 s, checkpoint 60 s, catalog persist 30 s, retention GC 300 s.
- Useful env vars: `NC_RETENTION_DAYS=0` (disable metric GC — recommended for fixed-date fixtures),
  `NC_WORKERS=false` (same as `--no-workers`), `NC_METRICS_FLUSH_SECS`, `NC_CHECKPOINT_SECS`,
  `NC_BIND`, `NC_LOG` (tracing filter; default `info`).
- `netchronicle demo --data-dir DIR` seeds the built-in scenario (5 containers, 5 calls edges, `api-1` dies
  at +10 steps and returns at +14, `api-2` restart churn, 20 windows, 300 points, 15 series) and prints a
  transcript; verified output matches [README.md](../README.md) (`AS OF +5min: 5 nodes, 5 edges`, etc.).
  The equivalent from source is `cargo run --release -- demo` (same binary/scenario).
  Do not run `info` concurrently against a data dir used by a live server.
- There is no directory lock in this release; run one server per data dir.
- Ports are a shared resource: the Topcoat dev server or another teammate's proxy may also bind `18080`.
  Pick a free port for backend fixtures (the commands below use `18080`; change both the `--bind` and the
  base URL, e.g. to `18081`, if it is taken).

### 7.2 Start/seed recipes

**A. Canonical fixture (recommended for frontend integration tests):**

```bash
rm -rf /tmp/nc-frontend-data
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve \
  --data-dir /tmp/nc-frontend-data --bind 127.0.0.1:18080 &
until curl -sf http://127.0.0.1:18080/v1/health >/dev/null; do sleep 0.1; done
python3 /tmp/nc-api-audit/canonical-seed/seed.py --base http://127.0.0.1:18080 --verify
```

**B. Graph-only deterministic mode (no background jobs, no manual job execution):**

```bash
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve \
  --data-dir /tmp/nc-frontend-data --bind 127.0.0.1:18080 --no-workers &
# seed as above; metrics stay buffered (readable) until graceful SIGTERM flushes them
```

Use this when you don't want job scheduling noise; remember `POST /v1/jobs/.../run` returns `queued:true`
but the run stays `pending`. Graceful shutdown (`kill -TERM`) flushes metrics and checkpoints the graph; a
restart then shows `segments:1` and `health.metrics_reconciliation.scanned_files:1`. SIGKILL before flush can
lose buffered metric points (graph WAL is durable).

**C. examples/sweep.json (upstream quick check):**

```bash
rm -rf /tmp/nc-sweep-data
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve \
  --data-dir /tmp/nc-sweep-data --bind 127.0.0.1:18080 &
until curl -sf http://127.0.0.1:18080/v1/health >/dev/null; do sleep 0.1; done
jq '{entities}'  examples/sweep.json > /tmp/sweep-entities.json
jq '{relations}' examples/sweep.json > /tmp/sweep-relations.json
jq '{series}'    examples/sweep.json > /tmp/sweep-series.json
curl -s -X POST 127.0.0.1:18080/v1/entities  -H 'content-type: application/json' -d @/tmp/sweep-entities.json
curl -s -X POST 127.0.0.1:18080/v1/relations -H 'content-type: application/json' -d @/tmp/sweep-relations.json
curl -s -X POST 127.0.0.1:18080/v1/metrics   -H 'content-type: application/json' -d @/tmp/sweep-series.json
```

Verified responses for `sweep.json` (4 entities at `1700000000000000` = 2023-11-14T22:13:20Z, 4 relations,
4 series × 4 metrics × 4 points):
`{"accepted":4,"commit_seq":1,"entity_ids":[1,2,3,4],"new_entities":4}`;
`{"accepted":4,"commit_seq":2,"new_relations":4,"relation_ids":[1,2,3,4]}`;
`{"accepted":64,"series_created":16,"series_touched":16,"skipped_unknown_relations":0,"unknown_relation_examples":[]}`.
`as-of?t=1700000090000000` → 4 nodes, 4 edges. `examples/smoke.ps1` is a PowerShell wrapper around the same
requests and query calls; the equivalent curl flow was verified. Note `sweep.json`'s `_comment` key is
ignored by the server when sent as part of a section object (smoke.ps1 strips it via `{entities = ...}`).

**D. Stop / cleanup:**

```bash
kill -TERM "$SERVER_PID"; wait "$SERVER_PID"   # graceful: flushes metrics + checkpoint
rm -rf /tmp/nc-frontend-data                  # fixtures are disposable
```

**Health-wait in tests:** poll `GET /v1/health` until `200` before seeding; poll `GET /v1/jobs/{name}` after
`POST .../run` until the new `run_id` is `succeeded`/`failed`, rather than fixed sleeps. For frontend
integration tests, prefer an isolated port and fresh data dir per test run; don't run parallel seeds against
one server because commit/ID allocation is process-global.

---

## Appendix A — raw audit artifacts

All under `/tmp/nc-api-audit/` (kept in place):

| Path | Contents |
|---|---|
| `canonical-seed/seed.py` | self-contained canonical seed + assertions (also embedded in Appendix B) |
| `canonical-seed/01..10-*.json` | generated canonical payloads (ready to POST) |
| `canonical-seed/seed-verify-output.txt` | last `seed.py --verify` transcript (`ALL CANONICAL ASSERTIONS PASSED`) |
| `canonical-seed/expected.json`, `generate.py` | expected values and the first-generation script |
| `demo-output.txt` | `netchronicle demo --data-dir ...` transcript |
| `scripts/start_server.sh`, `stop_server.sh` | helpers used on `127.0.0.1:18080` |
| `phase-a/` | `examples/sweep.json` verification, headers/CORS/OPTIONS, error cases, all endpoints on sweep data, job runs, retention GC, write edge cases, misc probes |
| `phase-b/` | canonical scenario: graph as-of/tx, during/diff/history/changes, traverse/path, metrics, ops/jobs, restart persistence, post-restart writes |
| `phase-c/` | NC-009/010/011 HTTP repros + `regressions-ignored-run.txt` (4 failed in-process), `--no-workers` behavior, corrupt-segment degraded health, aliases/defaults, type rejections, final scalar-prop probes, relation delete/props/auto-create batch-order probes (`remaining-claims-probes.txt`), inverted-window probes (`inverted-window-probes.txt`) |
| `phase-*/server*.log` | server stdout/stderr logs (startup reconciliation, worker runtime, shutdown) |

Key files to inspect for exact responses: `phase-b/graph-asof-probes.txt`, `phase-b/graph-during-diff-history-probes.txt`,
`phase-b/traverse-path-probes.txt`, `phase-b/metrics-probes.txt`, `phase-b/ops-probes.txt`,
`phase-b/restart-probes.txt`, `phase-b/restart-write-probes.txt`, `phase-c/defect-repros.txt`,
`phase-c/corrupt-segment-probes.txt`, `phase-c/noworkers-probes.txt`, `phase-a/error-cases.txt`,
`phase-a/headers-and-routing.txt`, `phase-c/remaining-claims-probes.txt`.

Temporary data dirs created during the audit (`/tmp/nc-api-*` other than `nc-api-audit`) were removed and all
servers started by this audit were stopped. This document is the only file this audit wrote inside the
repository; `frontend/` was not touched.

---

## Appendix B — canonical seed + verification script (`seed.py`)

This is the exact script used to produce the canonical fixture and the verified results in §5. It uses only
the Python standard library; a copy lives at `/tmp/nc-api-audit/canonical-seed/seed.py`.

```python
#!/usr/bin/env python3
"""Canonical NetChronicle frontend seed + verification.

Usage:
  python3 seed.py --base http://127.0.0.1:18080            # seed only
  python3 seed.py --base http://127.0.0.1:18080 --out ./seed-json
  python3 seed.py --base http://127.0.0.1:18080 --verify   # seed, then assert canonical results

Timeline (UTC): BASE = 2024-01-15T10:30:00Z = 1705314600000000 us; STEP = 30 s = 30000000 us.
Run against a FRESH data dir; use `NC_RETENTION_DAYS=0` (or no workers) because the
default 7-day retention.gc would delete 2024 metric segments.
"""
import argparse, json, pathlib, sys, urllib.request, urllib.error

BASE = 1705314600000000
STEP = 30_000_000
K = lambda k: BASE + k * STEP

C = lambda key: ("container", key)
S = lambda key: ("service", key)
API7_BASE = {"pod": "api-7d9f", "namespace": "prod", "node": "k8s-03", "image": "registry/api:1.4.2"}
API7_RESTARTED = dict(API7_BASE, restarted=True)
API8_BASE = {"pod": "api-8c1a", "namespace": "prod", "node": "k8s-04", "image": "registry/api:1.4.2", "phase": "Pending"}
API8_R1 = {"pod": "api-8c1a", "namespace": "prod", "node": "k8s-04", "image": "registry/api:1.4.2", "phase": "Running", "restarts": 1}
API8_R2 = {"pod": "api-8c1a", "namespace": "prod", "node": "k8s-04", "image": "registry/api:1.4.2", "phase": "Running", "restarts": 2}
DB1 = {"pod": "db-1", "namespace": "prod", "node": "k8s-07", "image": "registry/db:15.2", "role": "primary"}
CACHE1 = {"pod": "cache-1", "namespace": "prod", "node": "k8s-02", "image": "registry/cache:7.0", "role": "replica"}
CHECKOUT = {"namespace": "prod", "owner": "payments", "tier": "critical"}

def ent(key, valid_from, props, op=None):
    e = {"kind": "container" if key.startswith("docker://") else "service", "key": key,
         "valid_from": valid_from, "props": props, "observed_at": valid_from}
    if op: e["op"] = op
    return e

def rel(src, dst, typ, vt, props, observed_at=None):
    return {"src": {"kind": src[0], "key": src[1]}, "dst": {"kind": dst[0], "key": dst[1]},
            "type": typ, "valid_from": vt, "props": props,
            "observed_at": vt if observed_at is None else observed_at}

def batch(src, dst, typ, start_k, metrics):
    return {"src": {"kind": src[0], "key": src[1]}, "dst": {"kind": dst[0], "key": dst[1]},
            "type": typ, "start": K(start_k), "step_us": STEP, "metrics": metrics}

def payloads():
    r1 = {"rps": [120 + 10 * k for k in range(20)],
          "latency_p99": [25.0 + 0.5 * k for k in range(20)],
          "error_count": [0, 0, 1, 0, 2, 0, 1, 0, 0, 1, 3, 3, 5, 8, 6, 4, 3, 2, 1, 0]}
    r2 = {"rps": [160 + 10 * k for k in range(20)],
          "latency_p99": [6.0 + 0.1 * k for k in range(20)],
          "error_count": [0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 1, 2, 1, 0, 0, 0, 0, 0, 0, 0]}
    r3 = {"rps": [140 + 10 * k for k in range(20)],
          "latency_p99": [10.0 + 0.2 * k for k in range(20)],
          "error_count": [0, 0, 0, 1, 0, 0, 1, 0, 0, 0, 1, 1, 2, 1, 0, 0, 0, 0, 0, 0]}
    r4 = {"rps": [150 + 10 * k for k in range(20)],
          "latency_p99": [11.0 + 0.2 * k for k in range(20)],
          "error_count": [0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0]}
    r5 = {"rps": [40 + 2 * k for k in range(20)],
          "latency_p99": [3.0 + 0.1 * k for k in range(20)], "error_count": [0] * 20}
    r6 = {"rps": [90 + 5 * k for k in range(20)],
          "latency_p99": [2.0 + 0.05 * k for k in range(20)], "error_count": [0] * 20}
    r7 = {"rps": [50, 80, 110, 140], "latency_p99": [3.0, 3.5, 4.0, 4.5], "error_count": [0, 0, 0, 0]}
    return [
        ("01-entities", "/v1/entities", {"entities": [
            ent("docker://api-7d9", K(0), API7_BASE),
            ent("docker://api-8c1", K(0), API8_BASE),
            ent("docker://db-1", K(0), DB1),
            ent("docker://cache-1", K(0), CACHE1),
            ent("checkout", K(0), CHECKOUT)]}),
        ("02-relations", "/v1/relations", {"relations": [
            rel(C("docker://api-7d9"), C("docker://db-1"), "calls", K(0), {"protocol": "TCP", "port": 5432}),
            rel(C("docker://api-7d9"), C("docker://cache-1"), "calls", K(0), {"protocol": "TCP", "port": 6379}),
            rel(C("docker://api-8c1"), C("docker://db-1"), "calls", K(0), {"protocol": "TCP", "port": 5432}),
            rel(C("docker://api-8c1"), C("docker://cache-1"), "calls", K(0), {"protocol": "TCP", "port": 6379}),
            rel(S("checkout"), C("docker://api-7d9"), "routes_to", K(0), {"scheme": "http", "weight": 100}),
            rel(C("docker://cache-1"), C("docker://db-1"), "queries", K(0), {"protocol": "TCP", "port": 5432})]}),
        ("03-api8c1-restarts1", "/v1/entities", {"entities": [ent("docker://api-8c1", K(3), API8_R1)]}),
        ("04-api8c1-restarts2", "/v1/entities", {"entities": [ent("docker://api-8c1", K(6), API8_R2)]}),
        ("05-delete-api7d9", "/v1/entities", {"entities": [ent("docker://api-7d9", K(10), None, op="delete")]}),
        ("06-recreate-api7d9", "/v1/entities", {"entities": [ent("docker://api-7d9", K(14), API7_RESTARTED)]}),
        ("07-reopen-r1", "/v1/relations", {"relations": [
            rel(C("docker://api-7d9"), C("docker://db-1"), "calls", K(15), {"protocol": "TCP", "port": 5432, "gen": 2})]}),
        ("08-failover-r7", "/v1/relations", {"relations": [
            rel(S("checkout"), C("docker://api-8c1"), "routes_to", K(16), {"scheme": "http", "weight": 100, "failover": True})]}),
        ("09-metrics-base", "/v1/metrics", {"series": [
            batch(C("docker://api-7d9"), C("docker://db-1"), "calls", 0, r1),
            batch(C("docker://api-7d9"), C("docker://cache-1"), "calls", 0, r2),
            batch(C("docker://api-8c1"), C("docker://db-1"), "calls", 0, r3),
            batch(C("docker://api-8c1"), C("docker://cache-1"), "calls", 0, r4),
            batch(S("checkout"), C("docker://api-7d9"), "routes_to", 0, r5),
            batch(C("docker://cache-1"), C("docker://db-1"), "queries", 0, r6)]}),
        ("10-metrics-failover", "/v1/metrics", {"series": [
            batch(S("checkout"), C("docker://api-8c1"), "routes_to", 16, r7)]}),
    ]

EXPECTED_POST = [
    {"accepted": 5, "commit_seq": 1, "entity_ids": [1, 2, 3, 4, 5], "new_entities": 5},
    {"accepted": 6, "commit_seq": 2, "new_relations": 6, "relation_ids": [1, 2, 3, 4, 5, 6]},
    {"accepted": 1, "commit_seq": 3, "entity_ids": [2], "new_entities": 0},
    {"accepted": 1, "commit_seq": 4, "entity_ids": [2], "new_entities": 0},
    {"accepted": 1, "commit_seq": 5, "entity_ids": [1], "new_entities": 0},
    {"accepted": 1, "commit_seq": 6, "entity_ids": [1], "new_entities": 0},
    {"accepted": 1, "commit_seq": 7, "new_relations": 0, "relation_ids": [1]},
    {"accepted": 1, "commit_seq": 8, "new_relations": 1, "relation_ids": [7]},
    {"accepted": 360, "series_created": 18, "series_touched": 18, "skipped_unknown_relations": 0, "unknown_relation_examples": []},
    {"accepted": 12, "series_created": 3, "series_touched": 3, "skipped_unknown_relations": 0, "unknown_relation_examples": []},
]

def call(base, method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base.rstrip("/") + path, data=data, method=method,
                                 headers={"content-type": "application/json"} if data else {})
    try:
        with urllib.request.urlopen(req) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read())

def check(cond, msg, got=None):
    if not cond:
        print(f"FAIL: {msg}" + (f" (got {json.dumps(got)})" if got is not None else ""))
        sys.exit(1)

def seed(base, out=None):
    ps = payloads()
    if out:
        d = pathlib.Path(out); d.mkdir(parents=True, exist_ok=True)
        for name, _, body in ps:
            (d / f"{name}.json").write_text(json.dumps(body, indent=2) + "\n")
    for (name, path, body), expected in zip(ps, EXPECTED_POST):
        status, resp = call(base, "POST", path, body)
        print(f"{name} -> {status} {json.dumps(resp, sort_keys=True)}")
        check(status == 200, f"{name} status {status}")
        check(resp == expected, f"{name} response mismatch", resp)

def verify(base):
    get = lambda p: call(base, "GET", p)[1]
    post = lambda p, b: call(base, "POST", p, b)[1]

    g = get(f"/v1/graph/as-of?t={K(18)}")
    check((g["node_count"], g["edge_count"]) == (5, 5), "as-of K18 counts", (g["node_count"], g["edge_count"]))
    check(sorted(e["id"] for e in g["edges"]) == [1, 3, 4, 6, 7], "as-of K18 edge ids")
    check([n for n in g["nodes"] if n["id"] == 1][0]["props"]["restarted"] is True, "api-7d9 restarted prop")

    g = get(f"/v1/graph/as-of?t={K(10)}")
    check((g["node_count"], g["edge_count"]) == (4, 3), "as-of deletion instant", (g["node_count"], g["edge_count"]))

    g = get(f"/v1/graph/as-of?t={K(18)}&tx=2")
    check((g["node_count"], g["edge_count"]) == (5, 6), "as-of K18 tx=2", (g["node_count"], g["edge_count"]))
    check([n for n in g["nodes"] if n["id"] == 2][0]["props"]["phase"] == "Pending", "tx=2 api-8c1 Pending")

    d = get(f"/v1/graph/during?from={K(11)}&to={K(13)}")
    check((d["node_count"], d["edge_count"]) == (4, 3), "during outage", (d["node_count"], d["edge_count"]))
    d = get(f"/v1/graph/during?from={K(0)}&to={K(20)}")
    check((d["node_count"], d["edge_count"]) == (5, 7), "during full span", (d["node_count"], d["edge_count"]))
    a8 = [n for n in d["nodes"] if n["id"] == 2][0]
    check(a8["props"]["phase"] == "Pending" and a8["valid_from"] == K(0), "during earliest-overlap quirk", a8)

    df = get(f"/v1/graph/diff?t1={K(5)}&t2={K(17)}")
    check(df["summary"] == {"nodes_added": 0, "nodes_removed": 0, "nodes_changed": 2,
                            "edges_added": 1, "edges_removed": 2, "edges_changed": 1}, "diff summary", df["summary"])

    h = get(f"/v1/entities/container/docker%3A%2F%2Fapi-7d9/history?from={K(0)}&to={K(20)}")
    check(h["version_count"] == 3, "history api-7d9 count", h["version_count"])
    check([(v["present"], v["valid_from"], v["valid_to"], v["ingested_at"]) for v in h["versions"]] ==
          [(True, K(0), K(10), K(0)), (False, K(10), K(14), K(10)), (True, K(14), None, K(14))],
          "history api-7d9 timeline", h["versions"])

    m = get(f"/v1/relations/1/metrics?name=rps&from={K(0)}&to={K(20)}")
    check(m["summary"] == {"avg": 215.0, "count": 20, "max": 310.0, "min": 120.0,
                           "p50": 210.0, "p99": 310.0, "sum": 4300.0}, "R1 rps summary", m["summary"])
    ms = get(f"/v1/relations/1/metrics?name=rps&from={K(0)}&to={K(20)}&step=60000000")
    check(ms["series"]["resolution"] == "step" and len(ms["series"]["points"]) == 10, "R1 rps step series")
    m7 = get(f"/v1/relations/7/metrics?name=rps&from={K(16)}&to={K(20)}")
    check(m7["summary"] == {"avg": 95.0, "count": 4, "max": 140.0, "min": 50.0,
                            "p50": 80.0, "p99": 140.0, "sum": 380.0}, "R7 rps summary", m7["summary"])

    am = get(f"/v1/graph/as-of?t={K(18)}&metrics=true&from={K(16)}&to={K(20)}")
    e1 = [e for e in am["edges"] if e["id"] == 1][0]["metrics"]
    check(e1 == {"error_count.avg": 1.5, "error_count.max": 3.0, "error_count.p99": 3.0,
                 "latency_p99.avg": 33.75, "latency_p99.max": 34.5, "latency_p99.p99": 34.5,
                 "rps.avg": 295.0, "rps.max": 310.0, "rps.p99": 310.0}, "as-of metrics R1", e1)

    t = post("/v1/query/traverse", {"start": [{"kind": "container", "key": "docker://api-7d9"}],
                                    "at": K(8), "max_depth": 2})
    check((len(t["nodes"]), sorted(t["edges"]), t["examined"]) == (3, [1, 2], 3), "traverse T1", t)
    t = post("/v1/query/traverse", {"start": [{"kind": "container", "key": "docker://api-7d9"}],
                                    "at": K(8), "window": {"from": K(0), "to": K(10)}, "max_depth": 2,
                                    "metric": {"name": "rps", "agg": "avg", "op": ">=", "value": 180}})
    check(([n["id"] for n in t["nodes"]], t["edges"]) == ([1, 4], [2]), "traverse T2 metric", t)
    t = post("/v1/query/traverse", {"start": [{"kind": "container", "key": "docker://api-7d9"}],
                                    "at": K(12), "max_depth": 2})
    check(([n["id"] for n in t["nodes"]], t["edges"], t["examined"]) == ([1], [], 2), "traverse dead start", t)

    p = post("/v1/query/path", {"src": {"kind": "container", "key": "docker://api-7d9"},
                                "dst": {"kind": "container", "key": "docker://db-1"}, "at": K(5)})
    check((p["found"], p["hops"], p["cost"], p["nodes"], p["edges"]) == (True, 1, 1.0, [1, 3], [1]), "path hops", p)
    p = post("/v1/query/path", {"src": {"kind": "container", "key": "docker://api-7d9"},
                                "dst": {"kind": "container", "key": "docker://db-1"}, "at": K(5),
                                "window": {"from": K(0), "to": K(10)}, "weight": "metric",
                                "metric": "latency_p99", "agg": "avg"})
    check((p["found"], p["hops"], p["cost"], p["nodes"], p["edges"]) == (True, 2, 8.675, [1, 4, 3], [2, 6]), "path metric", p)
    p = post("/v1/query/path", {"src": {"kind": "container", "key": "docker://api-7d9"},
                                "dst": {"kind": "container", "key": "docker://db-1"}, "at": K(12)})
    check((p["found"], p["hops"], p["cost"], p["nodes"], p["edges"]) == (False, 0, 0.0, [], []), "path dead", p)

    c = get("/v1/changes?since=0")
    check((c["count"], c["next_since"]) == (20, 8), "changes count", (c["count"], c["next_since"]))
    check(len([x for x in c["changes"] if x["commit_seq"] == 5]) == 4, "changes commit 5 cascade")
    c5 = [x for x in c["changes"] if x["commit_seq"] == 5]
    check([(x["kind"], x["id"], x["absent"]) for x in c5] ==
          [("entity", 1, True), ("relation", 1, True), ("relation", 2, True), ("relation", 5, True)],
          "changes commit 5 events", c5)

    st = get("/v1/stats")
    check((st["graph"]["entities"], st["graph"]["relations"], st["graph"]["versions"], st["graph"]["commit_seq"]) ==
          (5, 7, 20, 8), "stats graph", st["graph"])
    check((st["metrics"]["series"], st["metrics"]["points_ingested_since_start"]) == (21, 372), "stats metrics", st["metrics"])
    hh = get("/v1/health")
    check(hh["status"] == "ok" and hh["commit_seq"] == 8 and hh["metadata_ok"] is True and hh["metrics_ok"] is True,
          "health", {k: hh[k] for k in ("status", "commit_seq", "metadata_ok", "metrics_ok")})
    print("ALL CANONICAL ASSERTIONS PASSED")

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:18080")
    ap.add_argument("--out")
    ap.add_argument("--verify", action="store_true")
    a = ap.parse_args()
    seed(a.base, a.out)
    if a.verify:
        verify(a.base)

if __name__ == "__main__":
    main()
```
