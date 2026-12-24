# HTTP API reference

Base URL: `http://127.0.0.1:8080`. All JSON bodies and responses are JSON; the optional
`GET /metrics` surface is Prometheus text and is documented in
[docs/operations.md](operations.md).

Interactive API documentation is available at `http://127.0.0.1:8080/swagger` after the server
starts. Swagger UI's **Try it out** actions call this same server; the OpenAPI document is served
at `/api-doc/openapi.json`. It is an OpenAPI 3.1.0 document describing all **26** JSON operations
reported by `GET /v1/capabilities`, with typed component schemas for the core requests, responses
and the shared `ErrorEnvelope` (required fields, enums, pagination metadata and error statuses).

**Auth, CORS, rate limiting and concurrency are opt-in; the 30 s request deadline is on by
default.** With no `NC_API_TOKEN`/`NC_CORS_ORIGINS`, the API behaves as before for normal
requests; a request taking longer than `NC_REQUEST_TIMEOUT_MS` (default 30000 ms) is new and
returns 408 — set it to `0` to disable. When `NC_API_TOKEN` is set, all `/v1/*` endpoints
**except** `GET /v1/health`, `GET /v1/health/live` and `GET /v1/health/ready` require
`Authorization: Bearer <token>`; `GET /metrics` requires the same token. Every response (including errors) carries `x-request-id`, echoed in structured access logs.
The [security, limits and operations guide](operations.md) documents the deployment posture,
probes, Prometheus metrics and backup/restore runbook.

## Conventions

### Time

Every timestamp is **microseconds since the Unix epoch** (integer). Wherever a timestamp is
accepted, these forms also work:

| form | example |
|------|---------|
| integer micros | `1700000000000000` |
| micros as string | `"1700000000000000"` |
| RFC 3339 | `"2024-01-15T10:30:00Z"` |
| RFC 3339 with offset | `"2024-01-15T18:30:00+08:00"` |
| naive local | `"2024-01-15T10:30:00"` (interpreted as UTC) |
| date only | `"2024-01-15"` (midnight UTC) |
| now | `"now"` or omitted (server clock) |

Intervals are **half-open**, `[valid_from, valid_to)`, and `null` means "still open".

### Time semantics: topology tx vs metric valid time

* **Topology (entities and relations)** is bitemporal: `vt_from`/`valid_from` is valid time and
  `commit_seq` is transaction time. `tx=N` reads the topology, properties, resolved intervals
  and endpoint liveness as believed at commit `N`; omitted `tx` means latest belief. `AS OF`,
  `DURING`, `DIFF`, entity history, `TRAVERSE` and `PATH` all accept `tx`. `DIFF` applies one
  `tx` to both `t1` and `t2` snapshots and their endpoint-liveness checks.
* Each sample has `ts` (valid time) and a value. Within a metric revision, a later sample for the same
  `(series, timestamp)` overwrites the earlier one (latest-wins). `tx` filters which nodes and
  edges exist, but **never filters metric samples or values**. `as_of?metrics=true`, TRAVERSE
  metric predicates and PATH metric weights always aggregate every sample currently stored in
  the requested valid-time window, regardless of `tx`. `GET /v1/relations/{id}/metrics` has no
  `tx` parameter. It accepts an independent `metric_tx` from a successful metric batch.

### Identifiers

* **Vertices** are addressed by `{ "kind": "...", "key": "..." }` on write, and by dense
  `id` in responses. Query endpoints accept either form in a selector:
  `{ "kind": "container", "key": "docker://abc" }` or `{ "id": 12 }`.
* **Edges** are addressed by `(src, dst, type)` on write; the engine derives a stable id.
* **Series** are addressed by `(relation id, metric name)`.

### Authentication, CORS and request limits

| setting | default | behaviour |
|---|---|---|
| `NC_API_TOKEN` | unset | Bearer auth for all `/v1/*` except the three health probes, plus `/metrics`. Missing token → 401 `unauthorized`; wrong/malformed → 401 `invalid_token`; both carry `WWW-Authenticate: Bearer realm="netchronicle"` (the invalid case adds `error="invalid_token"`). The token is env-only, compared in constant time, never echoed/logged. `/swagger*` and `/api-doc/openapi.json` stay public. |
| `NC_CORS_ORIGINS` | unset | `*` or comma-separated allowed origins. Allowed origins get `Access-Control-Allow-Origin` + `Vary: Origin`; `OPTIONS` preflight for an allowed origin returns 204 with `Access-Control-Allow-Methods: GET, POST, OPTIONS`, `Access-Control-Allow-Headers: authorization, content-type, accept` and `Access-Control-Max-Age: 600` (before auth/limits). A request whose `Origin` is not listed is **403** `cors_origin_denied`. With no setting there are no CORS headers and `OPTIONS` is not special-cased: a known route returns the usual 405 once auth (if enabled) passes; an unauthenticated request is 401. No `Allow-Credentials` is emitted. |
| `NC_REQUEST_TIMEOUT_MS` | `30000` | Deadline for a request; expiry → **408** `request_timeout`. A write already running in `spawn_blocking` may still commit after the 408 — retry reads, never blindly retry graph writes. `0` disables. |
| `NC_RATE_LIMIT_RPS` / `NC_RATE_LIMIT_BURST` | `0` / `0` | Per-peer-IP token bucket (health probes exempt). Exhaustion → **429** `rate_limited` with `Retry-After: <seconds>` and `X-RateLimit-Limit` / `X-RateLimit-Remaining`. Burst `0` means `max(rps, 1)`; effective values appear in `/v1/health.limits`. |
| `NC_MAX_IN_FLIGHT` | `0` | Max concurrent non-health requests; excess → **503** `overloaded` + `Retry-After: 1` (not queued). Health probes are exempt. `0` disables. |

`x-request-id` (32 lowercase hex) is added to every response, including errors. Refusals use the
same JSON error envelope as all other failures. Health probes are always public and exempt from
rate limiting and the concurrency gate; they remain subject to `NC_REQUEST_TIMEOUT_MS` and are
still counted in `/metrics`. The console is a server-side BFF
that reads `NC_API_TOKEN` in its own process environment; the browser never receives the token.

### Errors

Every failure has the same envelope and a JSON content type — including malformed JSON, missing or
invalid query/path parameters, wrong content type, oversized bodies and wrong methods (extractor
rejections are wrapped by the API, not returned as plain text):

```json
{ "error": { "code": "invalid_argument", "message": "entities must not be empty" } }
```

| code | HTTP | meaning |
|------|------|---------|
| `invalid_argument` | 400 | malformed JSON syntax, missing/invalid query or path parameter, invalid cursor, enum, window or semantic value |
| `invalid_body` | 422 | syntactically valid JSON whose shape or field types do not match (missing required field, wrong type/range) |
| `not_found` | 404 | the referenced entity/relation/series/job does not exist, or a query selector is not present at the requested `at`/`tx` |
| `route_not_found` | 404 | no such endpoint (see `GET /v1/capabilities`) |
| `method_not_allowed` | 405 | known route called with an unsupported method; the `Allow` header lists allowed methods (OPTIONS is a JSON 405 unless CORS preflight is configured) |
| `unauthorized` | 401 | `NC_API_TOKEN` is configured but the request has no bearer token |
| `invalid_token` | 401 | malformed/duplicate `Authorization` or wrong bearer token; `WWW-Authenticate` carries `error="invalid_token"` |
| `cors_origin_denied` | 403 | `Origin` is present but not in `NC_CORS_ORIGINS` |
| `request_timeout` | 408 | request exceeded `NC_REQUEST_TIMEOUT_MS` |
| `conflict` | 409 | a sealed run revision already holds different content |
| `payload_too_large` | 413 | request body exceeds the configured `max_body_bytes` limit |
| `unsupported_media_type` | 415 | JSON write endpoint called without `Content-Type: application/json` |
| `rate_limited` | 429 | per-peer rate bucket exhausted; inspect `Retry-After` / `X-RateLimit-*` |
| `internal` | 500 | engine bug or codec/format error; the message carries the detail (for example a corrupt segment header) |
| `unavailable` | 503 | storage refused: corrupt segment body/checksum, snapshot/WAL failure, IO |
| `overloaded` | 503 | `NC_MAX_IN_FLIGHT` concurrency gate is saturated; retry after `Retry-After: 1` |

A storage failure never degrades into an empty 200. During an incident an empty topology answer
is more dangerous than an error. The only non-2xx **JSON API** response that is **not** an
`ErrorEnvelope` is `GET /v1/health/ready` → 503: it returns the full health payload with
`status:"not_ready"` so probes can read the failed checks. (Swagger UI redirects, its static
assets and unknown non-/v1 paths are outside the JSON contract.) All middleware refusals (auth,
CORS, rate, overload, timeout) use the envelope above and carry `x-request-id`.

**Validation rules**

* `as_of?metrics=true` requires both `from` and `to` with `from < to`; `from` and `to` must be
  supplied together, and any provided window is validated even without `metrics=true`.
* `traverse` metric predicates and `path` with `weight=metric` require a non-empty window;
  any provided window (metric or not) must satisfy `from < to`. `history` windows and
  `/v1/relations/{id}/metrics` windows must also satisfy `from < to`.
* Metric `step` must be non-negative (0/omitted means raw points); a metric name must not be
  empty. `direction` accepts `out`, `in` or `both` (and the documented long spellings); `agg`
  accepts `avg`/`mean`, `sum`, `max`, `min`, `count`, `p99`; `op` accepts `>`, `>=`, `<`, `<=`
  (or `gt`, `gte`, `lt`, `lte`); `path.weight` accepts `hops` or `metric`.
* A selector supplies either `id` alone or both `kind` and `key`. Supplying both with a
  mismatched id is 400. TRAVERSE starts and PATH `src`/`dst` must exist **at the requested
  `at`/`tx`**; if an identity is absent there the request is 404 `not_found` (not a fabricated
  start node or `found: true`). Unknown selector ids/identities are likewise 404.
* Unknown query parameters and unknown JSON object fields are **ignored** for forward
  compatibility. Known fields with the wrong JSON type are 422 `invalid_body`; wrong query/path
  types are 400 `invalid_argument`. Invalid enum/parameter values are 400.
* `limit` is clamped to `1..=100000` (0 becomes 1; larger becomes 100000). Clients should send
  a value in range; the UI validates before calling.

### OpenAPI document

`GET /api-doc/openapi.json` returns an OpenAPI 3.1.0 document for all 26 JSON operations
(`GET /v1/capabilities` is the machine-readable inventory of the same set). Request bodies are
`$ref`s to typed schemas — `EntitiesRequest`, `RelationsRequest`, `MetricsRequest`,
`TraverseRequest` and `PathRequest` — and every `200` response references a concrete response
schema such as `AsOfResponse`, `DuringResponse`, `DiffResponse`, `TraverseResponse`,
`PathResponse`, `HistoryResponse`, `RelationMetricsResponse`, `ChangesResponse`, `StatsResponse`,
`CapabilitiesResponse`, `HealthResponse`, `LivenessResponse`, `StorageHealth`, `SecurityHealth`,
`LimitsHealth`, `HealthChecks`, `JobsResponse`, `JobDetailResponse`, `JobRunResponse`,
`EntitiesResponse`, `RelationsResponse` or `MetricsResponse`.

The schemas carry real field names, required arrays (for example
`EntitiesRequest.required == ["entities"]`, `PathRequest.required == ["src", "dst"]` and
`MetricFilterDto.required == ["name", "value"]`), nullable markers and descriptions. Wire enums
are named components:
`Direction` (`out`/`in`/`both`), `Aggregation` (`avg`/`sum`/`max`/`min`/`count`/`p99`),
`CompareOp` (`>`/`>=`/`<`/`<=`), `PathWeight` (`hops`/`metric`), `EntityOp`
(`upsert`/`delete`), `Resolution` (`raw`/`step`) and `ChangeKind` (`entity`/`relation`). The
documented long spellings (`outgoing`, `incoming`, `either`, `mean`, `gt`/`gte`/`lt`/`lte`,
`hop`, `put`/`create`) remain accepted aliases in the request parsers. Request timestamps use
`TimeSpec`, a `oneOf` of integer microseconds and string (numeric text, RFC 3339, date only or
`"now"`).

Every non-2xx response on every operation references the single `ErrorEnvelope` schema —
`{"error": {"code": "...", "message": "..."}}` with `error`, `code` and `message` required — with
one deliberate exception: `GET /v1/health/ready`'s 503 references `HealthResponse` and returns the
full health payload with `status:"not_ready"`. Path-level responses document the handler-level
statuses: 400 invalid input, 404 where a resource can be missing, 405 method not allowed,
413/415/422 on JSON write bodies, 500 internal and 503 storage unavailable (plus 503 not-ready on
the readiness path). **Cross-cutting middleware refusals — 401 `unauthorized`/`invalid_token`,
403 `cors_origin_denied`, 408 `request_timeout`, 429 `rate_limited` and 503 `overloaded` — are not
repeated on every path**; they use the same `ErrorEnvelope` and are described in
[Authentication, CORS and request limits](#authentication-cors-and-request-limits). The document
also has no OAuth/bearer `securityScheme`, so Swagger UI cannot attach an `NC_API_TOKEN` header —
use curl or your HTTP client with `Authorization: Bearer` when auth is enabled. New paths
`/v1/health/live` and `/v1/health/ready` are included in the 26 operations.
`/v1/relations/{id}/metrics` (and its Prometheus route label) uses the same `{id}` path parameter
name as this reference; `id` is the dense relation id. Swagger UI at `/swagger/` is served from
this same document with **Try it out** enabled when the API is unauthenticated.

---

## Write endpoints

The graph write endpoints (`POST /v1/entities` and `POST /v1/relations`) validate an entire
batch before mutating state. If any event fails validation — for example
`valid_to < valid_from`, or a relation with
`auto_create_entities: false` referencing a missing endpoint — the request returns 400/404 and
none of the batch's nodes, edges, versions, `commit_seq`, change-feed entries or WAL frames are
committed. A failed WAL append also rolls the batch back and returns 503. A failed attempt
may leave the id high-water mark advanced (burning a reservation block), even though the
batch leaves no committed state.

Duplicate events in one batch append additional versions to the same identity; self-loops are
allowed. Deleting a vertex closes incident edges that are live at the deletion's `valid_from`,
including relations created or updated in the same batch; an edge incident to two deleted
vertices is closed once.

### `POST /v1/entities`

Batch vertex mutations, applied atomically under one commit sequence.

```json
{
  "entities": [
    {
      "kind": "container",
      "key": "docker://api-7d9",
      "valid_from": "2024-01-15T10:30:00Z",
      "valid_to": null,
      "props": { "pod": "api-7d9f", "namespace": "prod" },
      "op": "upsert",
      "observed_at": "2024-01-15T10:30:05Z"
    }
  ]
}
```

| field | required | default | meaning |
|-------|----------|---------|---------|
| `kind` | yes | | node kind, e.g. `container`, `pod`, `service` |
| `key` | yes | | stable business key |
| `valid_from` | no | now | when the fact became true |
| `valid_to` | no | null (open) | when the fact stopped being true |
| `props` | no | `{}` | property map |
| `op` | no | `upsert` | `upsert` or `delete` |
| `observed_at` | no | now | wall clock of the observation |

If `op` is absent and `props` is absent, the event is treated as a `delete`: a payload
without properties means "it is gone".

Response:

```json
{ "commit_seq": 12, "accepted": 2, "new_entities": 1, "entity_ids": [41, 42] }
```

**Deleting a vertex closes its incident edges in the same commit.** A restarted container under
the same `key` does not inherit its old edges.

### `POST /v1/relations`

```json
{
  "relations": [
    {
      "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "protocol": "TCP" },
      "op": "upsert",
      "auto_create_entities": true
    }
  ]
}
```

| field | required | default | meaning |
|-------|----------|---------|---------|
| `src` / `dst` | yes | | endpoint identities |
| `type` | yes | | relation type, e.g. `calls`, `resolves_to`, `scheduled_on` |
| `valid_from` / `valid_to` | no | now / open | valid interval |
| `props` | no | `{}` | property map |
| `op` | no | `upsert` | `upsert` or `delete` |
| `auto_create_entities` | no | `true` | create missing endpoints implicitly at `valid_from` |

Relation resolution follows batch order. With `auto_create_entities: false`, an endpoint must
already exist, be declared by an entity event in the same batch, or have been created by an
earlier relation in the same batch that allows auto-create.

Response:

```json
{ "commit_seq": 13, "accepted": 1, "new_relations": 1, "relation_ids": [7] }
```

### `POST /v1/metrics`

Two forms, mixable in one request.

**Point form** — one object per timestamp:

```json
{
  "samples": [
    { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
      "type": "calls", "ts": "2024-01-15T10:30:00Z",
      "metrics": { "rps": 120.5, "latency_p99": 8.2, "error_count": 0, "request_count": 3615 } }
  ]
}
```

**Columnar form** — preferred for a 30 second sweep, one array per metric:

```json
{
  "series": [
    { "src": {"kind":"container","key":"a"}, "dst": {"kind":"container","key":"b"},
      "type": "calls",
      "start": "2024-01-15T10:30:00Z",
      "step_us": 30000000,
      "metrics": { "rps": [120.5, 118.2, 131.0], "latency_p99": [8.2, 7.9, 9.4] } }
  ]
}
```

`step_us` defaults to 30 000 000 (30 seconds).

Response:

```json
{
  "accepted": 9,
  "series_touched": 2,
  "series_created": 1,
  "skipped_unknown_relations": 0,
  "unknown_relation_examples": []
}
```

Samples whose relation is not present in the graph are **skipped and reported**, never silently
dropped. If `skipped_unknown_relations` is non-zero your id mapping has drifted: the relation
must be created through `POST /v1/relations` before metrics can attach to it.

Metrics are append-only and may be sent out of order; a later sample for the same
`(series, timestamp)` replaces the earlier one.

#### ACK, flush and durability

HTTP success confirms a local flush of accepted samples even with `--no-workers`. It does not
confirm replication. Errors and timeouts are ambiguous: a later flush may still publish the batch.
Retry the same series, timestamps and values, accounting for latest-wins semantics.

* A flush keeps buffers readable and retains them through any failure before publication.
  On success the segment file, its recovery sidecar and catalog rows are durable and the
  segment becomes visible; retries reuse the same segment id and do not duplicate points.
  Concurrent flushes and GC are serialised.
* A crash after the segment file exists is reconciled at startup: recoverable segments are
  imported (missing owner/metric rows are rebuilt from the sidecar), corrupt or unmappable
  files are quarantined, and dangling catalog rows are removed. See `/v1/health` below.

---

## Query endpoints

### GET /v1/changes/stream

SSE (`text/event-stream`) under the same authorization as `GET /v1/changes`. Each `changes`
event contains one JSON change page; its `id` is the next cursor. `Last-Event-ID` overrides
the initial `cursor` or `since`. The stream checks for topology changes every 500 ms when idle,
with up to 512 events per page and 128 concurrent subscriptions per process. On `gap`, close the
client subscription, refresh the snapshot and restart from that snapshot's commit sequence.
The server closes the stream after a gap. Use a header-capable client for bearer authentication.

### Pagination and ordering (AS OF, DURING, DIFF, TRAVERSE, HISTORY)

All list-bearing query responses share one deterministic page contract:

* **Order.** AS OF, DURING and DIFF return nodes (or node deltas) sorted by `id` ascending,
  followed by edges (or edge deltas) sorted by `id` ascending. TRAVERSE returns visited nodes
  in BFS discovery order (starts in request order after de-duplication, adjacent edges sorted
  by relation id); its `edges` array is the `via` edge of each non-start returned node, in the
  same order. History versions are in valid-time order. PATH is one deterministic route
  (equal-cost/equal-hop ties break by relation id) and is not paginated.
* **Primary rows and `limit`.** `limit` caps one page of primary rows: the combined
  `nodes ++ edges` stream for AS OF/DURING, the combined `node deltas ++ edge deltas` stream
  for DIFF, visited nodes for TRAVERSE (each non-start node carries its `via` edge), and
  resolved versions for history. `total` is the complete row count; `count` is the number of
  rows in this response. `limit` defaults to the server `default_limit` (1000) and is clamped
  to `1..=100000`.
* **Cursor.** `cursor` / `next_cursor` are opaque strings encoding a non-negative row offset
  (`"0"` is the first page; `"12"` is the page starting at row 12). `offset` / `next_offset`
  are numeric mirrors accepted as request aliases and returned for convenience. Supplying both
  `cursor` and `offset` with different values is 400; an invalid cursor is 400. These are list
  offsets — distinct from the NC-011 change-feed cursor (`commit_seq[.event_index]`). On an
  empty page `next_cursor` is `null`; a cursor beyond the end returns an empty 200 page with
  the full `total`.
* **Flags.** `has_more` is true exactly when another row follows this page. `truncated` is a
  legacy alias of `has_more`; an exact-fit page (`offset + count == total`) is never
  truncated. Follow `next_cursor` while `has_more` is true to read every row exactly once.
* **No dangling edges.** Nodes precede edges in the stream: a page that ends inside the node
  section returns no edges at all, and an edge only references nodes returned on the same or
  an earlier page. `total_nodes` / `total_edges` report the complete counts for graph-shaped
  results; `node_count` / `edge_count` count rows on this page.
* **TRAVERSE starts.** All unique starts are seeded together; unique starts count toward the
  page's `limit`. If there are more unique start vertices than `limit`, the request is 400
  `invalid_argument` (`start count N exceeds limit M; raise limit or split the request`)
  rather than silently truncating the seed set. Duplicate start selectors collapse to one.
  `start_count` in the response is the number of unique seeds. `examined` reports adjacency
  entries examined for the full deterministic traversal behind the page.

### `GET /v1/graph/as-of`

Snapshot of the whole graph at one instant.

| query param | meaning |
|-------------|---------|
| `t` | valid time to read (default: now) |
| `tx` | transaction-time belief: "what topology did we believe at commit N" (default: latest); the metric overlay is valid-time only |
| `kind` | comma separated vertex kinds to include |
| `rel` | comma separated relation types to include |
| `limit` | page size over the combined nodes-then-edges stream (default 1000, clamped to 1..=100000) |
| `cursor` | opaque list cursor (non-negative row offset; default `"0"`) |
| `offset` | numeric alias for `cursor`; both together must agree |
| `metrics=true` | attach aggregated metrics per edge |
| `from`, `to` | metric window: both required when `metrics=true`, supplied together, `from < to`; any provided window is validated |

```json
{
  "as_of": 1700000000000000,
  "tx": null,
  "cursor": "0", "next_cursor": null, "offset": 0, "next_offset": null,
  "limit": 1000, "total": 3, "count": 3, "has_more": false, "truncated": false,
  "total_nodes": 2, "total_edges": 1,
  "node_count": 2,
  "edge_count": 1,
  "nodes": [
    { "id": 1, "kind": "container", "key": "a",
      "valid_from": 1700000000000000, "valid_to": null,
      "props": { "pod": "api" } }
  ],
  "edges": [
    { "id": 1, "src": 1, "dst": 2, "type": "calls",
      "valid_from": 1700000000000000, "valid_to": null,
      "props": { "protocol": "TCP" }, "metrics": null }
  ]
}
```

With `metrics=true` each edge gains an object such as
`{"rps.avg": 132.4, "rps.max": 201.0, "rps.p99": 198.0, ...}` aggregated over the window.
The overlay is valid-time only (latest-wins, no transaction time): `tx` selects the topology
belief, but the aggregate always uses all metric samples currently stored in `[from, to)`.
`/v1/relations/{id}/metrics` has no `tx` parameter. `metrics=true` without both window bounds,
or a window with `from >= to`, is `400 invalid_argument` (the overlay is never silently
skipped); `from` without `to` is also `400`.

For a same-`valid_from` correction, AS OF resolves to the version recorded by the latest commit
at or before `tx`; at an older `tx` the correction is invisible and the earlier version is
returned. At latest belief this is the same corrected version DURING and history report.

### `GET /v1/graph/during`

Everything that existed at **any point** inside a window.

| query param | meaning |
|-------------|---------|
| `from`, `to` | window, required, `from < to` |
| `tx` | transaction-time belief: versions, resolved intervals, endpoint lifetimes and properties as believed at commit N (default: latest) |
| `kind`, `rel` | as above |
| `limit`, `cursor`, `offset` | shared list pagination over the combined nodes-then-edges stream (see above) |

Same response shape as `as-of`, with `window` instead of `as_of`; the response echoes `"tx"`
(`null` for latest belief) and carries the page metadata (`total_nodes`, `total_edges`,
`total`/`count`, `has_more`, `cursor`/`next_cursor`, …).

Semantics:

* Each row describes the **earliest positive-length present interval** overlapping the half-open
  window `[from, to)`. Overlap requires `interval.start < to && interval.end > from`: an
  interval ending exactly at `from` or starting exactly at `to` does not overlap.
* All of the above is resolved at the requested `tx`: an older belief hides later commits, so a
  same-`valid_from` correction that superseded its predecessor is invisible and the earlier
  positive-length version (with its old properties) is returned; endpoint lifetimes used for
  effective edge intervals are likewise the lifetimes believed at `tx`.
* Zero-length versions (a same-`valid_from` correction's superseded predecessor, or an explicit
  empty interval) and absence markers are never returned as rows. A corrected element therefore
  reports the corrected version and its properties.
* `valid_from`/`valid_to` are the resolved interval bounds and are **not clipped** to the query
  window. An open-ended interval is reported with `valid_to: null`.
* **Nodes** use the resolved version interval of the earliest overlapping present version.
* **Relations** report the **effective existence interval**: the relation version interval
  intersected with both endpoints' positive-length present intervals (adjacent endpoint versions
  are merged). This enforces the endpoint invariant across time: an edge whose endpoints are dead
  throughout the window is omitted, and a late-written open-ended edge is bounded by the
  endpoint's lifetime instead of claiming to exist after the endpoint died. Properties come from
  the relation version that produced the effective interval.
* Each element appears at most once (its earliest overlapping interval); use entity history for
  the full version chain. `limit` caps the combined node-then-edge row stream; a page cut
  inside nodes returns no edges (see “Pagination and ordering”).

### `GET /v1/graph/diff`

Structural and property differences between two instants.

| query param | meaning |
|-------------|---------|
| `t1`, `t2` | the two instants, required and distinct |
| `tx` | transaction-time belief applied to both snapshots and endpoint liveness (default: latest) |
| `kind`, `rel` | filters |
| `limit`, `cursor`, `offset` | shared list pagination over node deltas then edge deltas (see above) |

```json
{
  "t1": 1700000000000000,
  "t2": 1700003600000000,
  "tx": null,
  "cursor": "0", "next_cursor": null, "offset": 0, "limit": 1000,
  "total": 3, "count": 3, "has_more": false, "truncated": false,
  "total_nodes": 1, "total_edges": 2,
  "summary": {
    "nodes_added": 1, "nodes_removed": 0, "nodes_changed": 2,
    "edges_added": 0, "edges_removed": 2, "edges_changed": 0
  },
  "nodes": [
    { "id": 3, "kind": "container", "key": "c",
      "present_before": false, "present_after": true, "changes": [] }
  ],
  "edges": [
    { "id": 7, "src": 1, "dst": 3, "type": "calls",
      "present_before": true, "present_after": false, "changes": [] }
  ]
}
```

A changed entity carries `changes: [{ "key": "phase", "before": "Pending", "after": "Running" }]`.
Both `t1`/`t2` snapshots are read with the same `tx`, so added/removed/changed rows and endpoint
liveness describe one historical belief. The response echoes `"tx"` (`null` for latest belief).
DIFF has no metric component and does not accept `metric_tx`.
`summary` counters always describe the complete comparison; `nodes` and `edges` are the page's
delta rows (sorted by id, node deltas first) and `total_nodes`/`total_edges` are the complete
delta counts. A page cut inside node deltas contains no edge deltas.

### `POST /v1/query/traverse`

Breadth-first walk over the graph **as it was**, optionally restricted to edges whose metrics
satisfy a predicate over a window.

```json
{
  "start": [ { "kind": "container", "key": "a" } ],
  "at": "2024-01-15T10:35:00Z",
  "window": { "from": "2024-01-15T10:30:00Z", "to": "2024-01-15T10:40:00Z" },
  "tx": null,
  "max_depth": 3,
  "direction": "out",
  "rel_types": ["calls"],
  "metric": { "name": "rps", "agg": "avg", "op": ">=", "value": 100 },
  "limit": 1000,
  "cursor": "0"
}
```

| field | default | meaning |
|-------|---------|---------|
| `start` | required | one or more selectors; every start must exist at `at`/`tx` (absent/unknown → 404). Duplicate selectors collapse to one seed |
| `at` | now | the valid instant the walk uses (set it explicitly for historical data) |
| `window` | none | aggregation window `[from, to)`; required and non-empty (`from < to`) when `metric` is set; a provided window is validated even without `metric` |
| `tx` | latest | transaction-time belief for topology only; metric predicate samples are latest-wins |
| `max_depth` | 3 | hop bound (`0` returns only the start vertices; `u8`) |
| `direction` | `out` | `out`, `in` or `both` |
| `rel_types` | all | relation types to follow |
| `metric` | none | a hop is only taken if the edge's aggregate over `window` passes |
| `limit` | 1000 | visited nodes per page (clamped to `1..=100000`); all unique starts must fit (`starts > limit` → 400); follow `next_cursor` for more |
| `cursor` | `"0"` | opaque list cursor (non-negative offset over visited nodes) |
| `offset` | none | numeric alias for `cursor`; both together must agree |

Aggregations: `avg`, `sum`, `max`, `min`, `count`, `p99`.
Operators: `&gt;`, `&gt;=`, `&lt;`, `&lt;=` (also `gt`, `gte`, `lt`, `lte`).

When `metric` is set, a missing `window` or an empty/inverted window (`from >= to`) is
`400 invalid_argument`; the engine no longer falls back to the empty `[at, at)` window (which
would silently leave only the start vertices in the result). Edges with no samples in the
window never satisfy the predicate. The response's `as_of` is the resolved `at` value.
`tx` filters topology only: which nodes and edges exist (and their properties). When the metric
predicate runs, it aggregates the samples currently stored in `window` — metric samples have no
commit dimension and are not filtered by `tx`.

Start selectors are validated against the requested instant and belief: an identity that exists
but is not live at `at`/`tx`, or an unknown id, is `404 not_found` rather than a fabricated
depth-0 node. The response is a page over visited nodes in deterministic BFS order (starts in
request order; adjacent edges by relation id); `edges` is exactly the `via` edge of each
non-start node on this page. `total` is the full visited count, `count` the page's node count,
and `start_count` the unique seed count. Follow `next_cursor` while `has_more` is true; an
exact-fit page has `truncated: false`. PATH-style existence: see “Pagination and ordering”.

```json
{
  "as_of": 1700000000000000,
  "tx": null,
  "truncated": false,
  "examined": 5,
  "start_count": 1,
  "cursor": "0", "next_cursor": null, "offset": 0, "next_offset": null,
  "limit": 1000, "total": 2, "count": 2, "has_more": false,
  "nodes": [
    { "id": 1, "depth": 0, "via": null, "path": [1] },
    { "id": 3, "depth": 1, "via": 7, "path": [1, 3] }
  ],
  "edges": [7]
}
```

### `POST /v1/query/path`

Cheapest route between two vertices under a temporal constraint. `max_depth` is a hop bound:
only routes with at most that many edges are considered.

```json
{
  "src": { "kind": "container", "key": "a" },
  "dst": { "kind": "container", "key": "d" },
  "at": "2024-01-15T10:35:00Z",
  "window": { "from": "2024-01-15T10:30:00Z", "to": "2024-01-15T10:40:00Z" },
  "tx": null,
  "max_depth": 8,
  "direction": "out",
  "rel_types": ["calls"],
  "weight": "metric",
  "metric": "latency_p99",
  "agg": "avg"
}
```

| field | default | meaning |
|-------|---------|---------|
| `src`, `dst` | required | source and destination entity selectors |
| `weight` | `hops` | `hops` or `metric` (Dijkstra over the aggregated metric) |
| `metric`, `agg` | | required when `weight` is `metric` |
| `window` | none | metric aggregation window `[from, to)`; required and non-empty (`from < to`) when `weight` is `metric`; any provided window is validated |
| `max_depth` | 8 | hop bound (`u8`); the search only considers routes with at most this many edges |
| `at` | now | valid instant the route is evaluated at |
| `direction` | `out` | `out`, `in` or `both` |
| `rel_types` | all | relation types to follow |
| `tx` | latest | transaction-time belief for topology only; metric weights use latest-wins samples in `window` |

```json
{ "as_of": 1700000000000000, "tx": null,
  "found": true, "hops": 2, "cost": 21.5,
  "nodes": [1, 3, 9], "edges": [7, 11] }
```

Contract:

* `src` and `dst` must exist at `at`/`tx`; absent-at-time or unknown endpoints are
  `404 not_found`. This includes `src == dst`: a live entity yields `found: true`, `hops: 0`,
  `cost: 0.0`, `nodes: [id]`, `edges: []`; an absent one is 404, never `found: true`.
  Selectors accept either `id` alone or both `kind` and `key`; mixed, mismatched or partial
  selectors are 400.
* `weight=metric` requires a non-empty `window`; a missing window is `400 invalid_argument`
  (`weight=metric requires a non-empty window`) and never silently falls back to hop weighting.
  A provided window with `from >= to` is `400` (`window must be non-empty: from < to`).
* The search state is `(node, hops)`: a more expensive arrival at a node with fewer hops is kept,
  so a binding `max_depth` does not discard the only route within the hop budget. Stale heap
  entries are skipped.
* Per-edge cost is the aggregated metric over the window. A missing series, no samples in the
  window, or a non-finite aggregate costs `1.0`; negative aggregates clamp to `0.0`, so path cost
  is never negative and missing telemetry cannot make a route artificially cheap.
* `cost`, `hops`, `nodes` and `edges` always describe one actual route: `cost` is the sum of the
  returned edges' steps, `hops == edges.length`, and `nodes.length == hops + 1`. For
  `found: false` the response is `hops: 0, cost: 0.0, nodes: [], edges: []`.
* Equal-cost routes prefer fewer hops; combinations with equal cost and equal hops are resolved
  deterministically by first-discovered predecessor in relation-id order. PATH returns one
  route and is not paginated.

### `GET /v1/entities/{kind}/{key}/history`

Positive-length resolved version intervals for one vertex.

| query param | meaning |
|-------------|---------|
| `from` | window start, default one hour ago |
| `to` | window end, default now |
| `tx` | transaction-time belief for the entity version chain (default: latest); metrics do not participate in history |
| `limit` | versions per page (default 1000, clamped to 1..=100000) |
| `cursor` | opaque list cursor (non-negative version offset; default `"0"`) |
| `offset` | numeric alias for `cursor`; both together must agree |

Omitting both bounds uses exactly `[now - 1h, now)` (server clock): `window.to` is the request's
`now`, never `now + 1`, so a version that starts exactly at `to` is not in the default page.
Explicit `from`/`to` values are echoed unchanged.

```json
{
  "kind": "pod", "key": "p",
  "window": { "from": 0, "to": 1700000000000000 },
  "tx": null,
  "cursor": "0", "next_cursor": null, "offset": 0, "limit": 1000,
  "total": 2, "count": 2, "has_more": false, "truncated": false,
  "version_count": 2,
  "versions": [
    { "index": 0, "valid_from": 1700000000000000, "valid_to": 1700000002000000,
      "commit_seq": 1, "ingested_at": 1700000000000000, "present": true,
      "props": { "phase": "Pending" } }
  ]
}
```

A version with `"present": false` is a disappearance marker: the entity was absent from
`valid_from` until the next version.

Semantics:

* Rows are the positive-length resolved intervals overlapping `[from, to)`, ordered by valid
  time; `valid_from`/`valid_to` are the resolved bounds and are not clipped to the window.
  Open-ended intervals overlap any window. `version_count` and `total` are the complete
  matching version count, `count` is the page size and `versions` contains only the page;
  follow `next_cursor` while `has_more`. `from >= to` is `400 invalid_argument`.
* Zero-length versions are omitted: a same-`valid_from` correction supersedes its predecessor at
  that instant (`[t, t)` is not observable), so only the latest committed positive-length version
  appears. At an older `tx` that hides the later correction, the earlier version is positive and
  is shown instead.
* Disappearance markers are explicit positive-length `present: false` rows. AS OF, DURING and
  history at latest belief agree on the corrected version for a same-`valid_from` correction.

### `GET /v1/relations/{id}/metrics`

`id` is the dense relation id shown in edge rows and `relation_id` responses.

| query param | meaning |
|-------------|---------|
| `name` | metric name, required and non-empty |
| `from`, `to` | window, required |
| `step` | bucket width in microseconds; absent or 0 means raw points; negative is `400 invalid_argument` |

```json
{
  "relation_id": 7,
  "metric": "rps",
  "window": { "from": 0, "to": 1700000000000000 },
  "summary": { "count": 4, "sum": 100.0, "avg": 25.0,
               "min": 10.0, "max": 40.0, "p50": 20.0, "p99": 40.0 },
  "series": {
    "resolution": "raw",
    "points": [ { "ts": 1700000000000000, "value": 10.0 } ]
  }
}
```

With `step` the series becomes
`{ "resolution": "step", "step_us": 60000000, "points": [{ "ts", "count", "avg", "min", "max" }] }`.

`POST /v1/metrics` returns `metric_tx` for a sealed batch (`null` if nothing was accepted).
Use `&metric_tx=N` to select the newest retained revision at or before N per sample timestamp.
This sequence is tenant-local and independent of graph `tx`. Historical reads cover only revisions
recorded after the v2 catalog upgrade, not legacy segments or orphan files without a committed
revision. Omit it for the current series. Retention removes history; this is not an audit archive.
Aligned historical windows with `step=300000000` or `3600000000` microseconds and at most 288
buckets materialize their buckets and exact summary on first read (1024 windows per catalog).

### `GET /v1/changes`

Incremental change feed for keeping a historical and a live view in sync.

| query param | meaning |
|-------------|---------|
| `cursor` | opaque feed cursor: `<commit_seq>` (after every event of that commit), `<commit_seq>.<event_index>` (after one event), or `0` (default, start at the oldest retained event) |
| `since` | deprecated alias for `cursor`; a plain number keeps the legacy `commit_seq > since` meaning. Supplying both `cursor` and `since` with different positions is `400` |
| `limit` | page size, default from server config (clamped `1..=100000`) |

```json
{
  "cursor": "0",
  "next_cursor": "1.1",
  "count": 2,
  "has_more": true,
  "gap": false,
  "oldest_cursor": "0",
  "changes": [
    { "commit_seq": 1, "event_index": 0, "ingested_at": 1700000000000000,
      "kind": "entity", "id": 1, "valid_from": 1700000000000000, "absent": false },
    { "commit_seq": 1, "event_index": 1, "ingested_at": 1700000000000000,
      "kind": "entity", "id": 2, "valid_from": 1700000000000000, "absent": false }
  ]
}
```

Semantics:

* Events are ordered by `(commit_seq, event_index)` ascending — apply order. `event_index` is the
  zero-based offset inside its commit (entity events in batch order, then cascade relation events).
* `cursor` is the normalized cursor the page was requested from. `next_cursor` is always a string
  and identifies the position after the last returned event. When the last returned event is the
  final event of its commit, `next_cursor` is normalized to the plain commit boundary (`"8"`);
  if the limit cut inside a commit it stays `"8.2"` and the next page resumes at event `2`.
  For an empty page `next_cursor == cursor`, so polling never loses its place.
* `has_more` is true exactly when more retained events follow this page (it is not inferred from
  `count == limit`).
* The returned `valid_from`/`ingested_at` remain epoch microseconds; `commit_seq` and
  `event_index` identify the event position.
* The feed is a bounded in-memory ring of **live** commits (`change_ring`, default 65536 entries);
  metrics ingestion is not included. WAL replay restores graph state but does not repopulate the
  feed, so a restarted process starts with an empty ring.
* `gap` is true when events after the requested cursor may have been dropped: the ring overflowed
  its capacity or the backend restarted while the graph had commits beyond the cursor. When the
  ring is non-empty, `oldest_cursor` is the earliest cursor that still returns a retained event
  (passing it as `cursor` resumes without a gap); when the ring is empty it is `null`.
  A cursor already at the latest commit boundary after a restart has `gap: false` — nothing after
  it was lost.
* A missing/malformed cursor token is `400 invalid_argument`.

Recommended polling loop:

```text
cursor = "0"
loop:
  page = GET /v1/changes?cursor={cursor}&limit=100
  if page.gap:
      resync graph state via AS OF / entity history
      cursor = page.oldest_cursor if present else health.commit_seq
      continue
  handle page.changes (dedupe by (commit_seq, event_index) when resuming after a gap)
  cursor = page.next_cursor
  if page.has_more: continue immediately
  else: wait for new commits, then poll again from cursor
```

The old response fields `since` / `next_since` are replaced by `cursor` / `next_cursor`. The
legacy `since=<commit_seq>` request parameter is still accepted for existing bookmarks/scripts;
new clients should send `cursor`.

---

## Analysis endpoints

Compare two load-test runs. Runs and reports are sealed files under `analysis/` in the data
directory; these endpoints never read or change the live graph. The CLI (`netchronicle analyze`)
uses the same store by default. See [the walkthrough](../examples/README.md#offline-load-test-comparison)
for preparing exports.

| endpoint | purpose |
|---|---|
| `GET /v1/analysis/apps` | workspace and application pairs with data |
| `GET /v1/analysis/runs?workspace=&app=` | sealed runs, ordered by run id and revision |
| `POST /v1/analysis/runs` | seal a `netchronicle.run-input/v1` package |
| `POST /v1/analysis/imports/k6-prometheus` | import a k6 summary with service-graph exports |
| `GET /v1/analysis/reports?workspace=&app=` | stored reports, ordered by report id |
| `POST /v1/analysis/reports` | compare two sealed runs |
| `GET /v1/analysis/reports/{workspace}/{app}/{report_id}` | read or export a report |

Imports send each exported file as text, so that its digest matches the original file:

```bash
jq -n --rawfile manifest manifest.json --rawfile k6 k6.json --rawfile p prometheus.json \
  '{manifest: $manifest, k6: $k6, prometheus: [$p]}' |
  curl -s http://127.0.0.1:8080/v1/analysis/imports/k6-prometheus \
    -H 'content-type: application/json' --data-binary @-
```

A comparison names both runs; `revision` defaults to the newest and `rules` to the built-in ones:

```json
{ "workspace": "demo", "app": "shop",
  "baseline": { "run_id": "load-1.8.0" }, "candidate": { "run_id": "load-1.9.0", "revision": 1 } }
```

* **Repeats are safe.** Equal content returns 200 with `already_sealed` or `already_exists`. A
  revision that already holds different content returns 409 `conflict`; seal a new revision instead.
* **Unknown fields are rejected** with 422 in request bodies, unlike the rest of the API.
* **Lists** take `limit` (1..=100, default 50) and `cursor` (`next_cursor` of the previous page).
* **Export** takes `format=json` (default) or `format=markdown`. The JSON body is the sealed
  document byte for byte: its SHA-256 is the digest in the `ETag` header.
* **Limits.** Bodies follow `NC_MAX_BODY_BYTES`. At most two analysis writes run at once per data
  directory; more get 503 `overloaded` with `Retry-After: 1`.
* **Access.** In tenant mode readers can list and export, writers can also import and compare, and
  every tenant has its own store. `workspace` only groups runs inside one store; it is not an
  access boundary.
* Deleting is CLI-only: `netchronicle analyze delete` removes a revision and its reports. Do not
  run it while a comparison of that run is in progress.

---

## Operational endpoints

### `GET /v1/health`

Always **HTTP 200** while the process can answer. It is a compatibility/status view: `status` is
`ok` when metadata, storage, startup metric reconciliation and shutdown checks all pass, otherwise
`degraded`. Use `/v1/health/ready` for a 503-capable readiness gate and `/v1/health/live` for
liveness.

```json
{
  "status": "ok",
  "version": "0.1.0",
  "worker_id": "host-1234",
  "started_at": 1700000000000000,
  "commit_seq": 42,
  "live": true,
  "ready": true,
  "storage_ok": true,
  "shutting_down": false,
  "metadata_ok": true,
  "metrics_ok": true,
  "metrics_reconciliation": {
    "healthy": true,
    "scanned_files": 1,
    "catalog_segments": 1,
    "valid_segments": 1,
    "imported_orphans": 0,
    "repaired_segment_rows": 0,
    "removed_missing_rows": 0,
    "removed_corrupt_rows": 0,
    "quarantined_files": 0,
    "sidecars_recovered": 0,
    "orphan_sidecars_removed": 0,
    "stale_temps_removed": 0,
    "issues": []
  },
  "storage": {
    "ok": true,
    "snapshot_present": true,
    "snapshot_commit_seq": 42,
    "wal_bytes": 8,
    "wal_valid_bytes": 8,
    "wal_records": 0,
    "wal_truncated_tail": false,
    "segments": 1,
    "missing_segments": [],
    "issues": []
  },
  "security": {
    "bearer_token_required": false,
    "cors_enabled": false,
    "cors_origins": []
  },
  "limits": {
    "max_body_bytes": 33554432,
    "request_timeout_ms": 30000,
    "rate_limit_rps": 0,
    "rate_limit_burst": 0,
    "max_in_flight": 0
  },
  "checks": {
    "liveness": true,
    "metadata": true,
    "storage": true,
    "metrics": true,
    "shutting_down": false
  },
  "warnings": [],
  "workers_enabled": true
}
```

- `metadata_ok` — SQLite `PRAGMA quick_check(1)` + `SELECT 1` probe.
- `storage_ok` — a fresh graph-storage probe: the snapshot (if present) must load with a valid
  header/length/CRC, the WAL must scan without corruption or a torn tail, and every catalogued
  metric segment file must exist. Details (snapshot commit, WAL bytes/records/truncated tail,
  segment count, `missing_segments` ids) are in `storage`; failures also appear in `storage.issues`
  and `warnings`.
- `metrics_ok` — startup metric-reconciliation verdict: `false` when a corrupt/unmappable file was
  quarantined, a dangling catalog row was removed, or metadata recovery failed.
  `metrics_reconciliation` reports all counts for that startup pass.
- `ready` — `metadata_ok && storage_ok && metrics_ok && !shutting_down`; `checks` mirrors the five
  sub-verdicts. `warnings` combines startup-recovery and storage issues (plus a shutdown note).
- `security` — whether bearer auth and CORS are configured and the allowed CORS origins. The token
  itself is never returned. `limits` — effective settings; `rate_limit_burst` is the effective
  burst (`0` when rate limiting is off).
- `status` is `ok` only when ready; otherwise `degraded` (the response is still 200).

Imported/repaired segments are counted but do not by themselves make the response unhealthy (they
were recovered cleanly). Startup `metrics_reconciliation` is a snapshot of that pass; `storage`,
`metadata_ok` and the metric segment presence check are re-evaluated on every `/health` and
`/ready` call. **Snapshot/WAL damage and a missing segment file are therefore detected without a
restart; segment-file contents are only presence-checked here** — a corrupt segment body surfaces
as a 503/500 on access (or at the next startup reconciliation), not as a readiness failure on a
running server.

### `GET /v1/health/live`

Liveness probe: always **200** while the process can answer, even during shutdown or with damaged
storage. It never touches the storage engine. Auth/CORS/rate/concurrency exemptions apply.

```json
{
  "status": "ok",
  "live": true,
  "shutting_down": false,
  "version": "0.1.0",
  "worker_id": "host-1234",
  "started_at": 1700000000000000,
  "uptime_seconds": 3725
}
```

### `GET /v1/health/ready`

Readiness probe. Returns the **same full payload as `/v1/health`** (all fields above) with
`status: "ready"` and **HTTP 200** when ready, or `status: "not_ready"` and **HTTP 503** when
metadata, storage, metric reconciliation or shutdown checks fail. The 503 body is a health payload,
not an `ErrorEnvelope`; read `checks`, `storage.issues`, `warnings` and `shutting_down` for the
reason. Auth-exempt and rate/concurrency-exempt like the other health endpoints (the request
timeout still applies). Readiness re-reads the
snapshot/WAL and checks segment files on each call, so probe it at normal intervals (for example
every 10 s) rather than in a tight loop; a write in progress may briefly block the probe on the
graph lock. See [docs/operations.md](operations.md#health-and-readiness) for Kubernetes examples and
failure semantics.

### `GET /v1/stats`

The graph block below is the measured result of the canonical seed
(`frontend/scripts/seed-canonical.py --verify`) against a fresh data directory with
`NC_RETENTION_DAYS=0`: 20 versions are stored as 14 full snapshots, 2 patches and 4 disappearance
markers. Metric buffering and the WAL byte count depend on when workers flush/checkpoint, so
`buffered_points`, `segments`, `segment_bytes` and `wal_bytes` are runtime values rather than
canonical constants; this snapshot was taken before the first metrics flush.

```json
{
  "graph": { "entities": 5, "relations": 7, "versions": 20, "anchors": 14,
             "full_snapshots": 14, "delta_versions": 2, "absent_markers": 4,
             "anchor_ratio": 0.7, "commit_seq": 8, "interned_symbols": 5,
             "wal_bytes": 1890 },
  "metrics": { "series": 21, "segments": 0, "buffered_points": 372,
               "points_ingested_since_start": 372, "segment_bytes": 0 },
  "watermarks": { "entities": 6, "relations": 8 },
  "config": { "anchor_stride": 8, "compress_metrics": true, "change_ring": 65536 }
}
```

`anchors` counts **only** `VersionBody::Anchor` versions (true full property snapshots).
Disappearance markers (`VersionBody::Absent`) are anchor boundaries for reconstruction but are
**not** full snapshots, so they are counted separately in `absent_markers` and are excluded from
both `anchors` and `anchor_ratio`. `full_snapshots` is an explicit alias of `anchors` (the two
are always equal); `delta_versions` is the `VersionBody::Patch` count. The three body kinds
partition the version total:

* `anchors == full_snapshots`
* `anchors + delta_versions + absent_markers == versions`
* `anchor_ratio = round(anchors / versions, 3)` (0 when `versions == 0`).

For the canonical seed above: 14 full snapshots out of 20 versions gives
`anchor_ratio: 0.7`, with 2 delta versions and 4 absence markers. A lower `anchor_ratio` is
better for long chains and irrelevant for short ones. Snapshot/reopen preserves the counts
because they are derived from the persisted version bodies.

### `GET /v1/capabilities`

Machine readable description of the surface: supported queries, endpoint groups, documentation
resources, time unit and interval semantics. Also the socket smoke test
(`curl .../v1/capabilities`). For a complete API-only smoke run, use
`examples/smoke.sh` (bash + Python 3) or `examples/smoke.ps1`; they seed
`examples/sweep.json` from a fresh data directory and assert all five queries — see
[examples/README.md](../examples/README.md).

```json
{
  "engine": "netchronicle",
  "version": "0.1.0",
  "time_unit": "microseconds_since_epoch",
  "bitemporal": true,
  "interval_semantics": "half_open",
  "queries": ["as_of", "during", "diff", "traverse", "path"],
  "write_endpoints": [
    "POST /v1/entities", "POST /v1/relations", "POST /v1/metrics",
    "POST /v1/analysis/runs", "POST /v1/analysis/imports/k6-prometheus",
    "POST /v1/analysis/reports"
  ],
  "read_endpoints": [
    "GET /v1/graph/as-of", "GET /v1/graph/during", "GET /v1/graph/diff",
    "POST /v1/query/traverse", "POST /v1/query/path",
    "GET /v1/entities/{kind}/{key}/history",
    "GET /v1/relations/{id}/metrics", "GET /v1/changes",
    "GET /v1/stats", "GET /v1/health", "GET /v1/health/live",
    "GET /v1/health/ready", "GET /v1/jobs", "GET /v1/jobs/{name}",
    "GET /v1/analysis/apps", "GET /v1/analysis/runs", "GET /v1/analysis/reports",
    "GET /v1/analysis/reports/{workspace}/{app}/{report_id}"
  ],
  "job_endpoints": [
    "GET /v1/jobs", "GET /v1/jobs/{name}", "POST /v1/jobs/{name}/run"
  ],
  "docs_endpoints": [
    "GET /v1/capabilities", "GET /api-doc/openapi.json", "GET /swagger/"
  ],
  "notes": [
    "edges are addressed by (src, dst, type) and never by a client id",
    "deleting a vertex closes its incident edges in the same commit",
    "metric samples for unknown relations are counted, not silently dropped",
    "write_endpoints, read_endpoints and job_endpoints enumerate all JSON API operations except this endpoint itself; docs_endpoints lists docs resources including GET /v1/capabilities",
    "GET /v1/health is always 200 with status ok or degraded; GET /v1/health/live is the liveness probe; GET /v1/health/ready returns 200 with status ready or 503 with status not_ready plus the same full health payload",
    "GET /metrics is a Prometheus text exposition outside /v1 and is not a JSON API operation; it is protected by the bearer token when NC_API_TOKEN is set",
    "when NC_API_TOKEN is set, every /v1/ route except the three health probes requires Authorization: Bearer; GET /metrics requires it too; Swagger UI and /api-doc/openapi.json stay public",
    "CORS headers are emitted only when NC_CORS_ORIGINS is configured; allowed preflight OPTIONS requests answer 204 before auth, rate limiting, concurrency and timeout"
  ]
}
```

`write_endpoints`, `read_endpoints` and `job_endpoints` enumerate every JSON API operation except
`GET /v1/capabilities` itself, which is the 26th JSON operation and is listed in
`docs_endpoints` alongside the OpenAPI document and Swagger UI. Together the four lists cover all
26 operations (the read list gained `GET /v1/health/live` and `GET /v1/health/ready`). `GET /v1/jobs`
and `GET /v1/jobs/{name}` appear in both `read_endpoints` and `job_endpoints`;
`POST /v1/jobs/{name}/run` is only in `job_endpoints`. `GET /metrics` is Prometheus text, not one
of the 26 JSON operations, and is not listed in OpenAPI. Old fields and their values are unchanged:
the job, docs, health and notes additions are additive.

### `GET /v1/jobs` · `GET /v1/jobs/{name}` · `POST /v1/jobs/{name}/run`

```json
{
  "jobs": [
    { "name": "metrics.flush", "kind": "metrics_flush", "interval_secs": 10,
      "enabled": true, "next_run_at": 1700000010000, "last_run_at": 1700000005000,
      "last_status": "succeeded", "last_error": null }
  ],
  "recent_runs": [
    { "id": 4, "job": "metrics.flush", "trigger": "schedule", "status": "succeeded",
      "attempt": 1, "worker": "host-1234", "queued_at": 1700000000000,
      "started_at": 1700000000001, "finished_at": 1700000000009,
      "detail": "sealed segment 1 with 2 series (129 bytes)", "error": null }
  ]
}
```

With background workers enabled, `POST /v1/jobs/{name}/run` enqueues a manual run:
`{"queued": true, "run_id": 12, "job": "metrics.flush"}`.
The single server process's worker runtime claims and executes it; poll `GET /v1/jobs/{name}`
until the matching run is terminal. `GET /v1/jobs/{name}` runs use the same object shape as
`recent_runs` above.

With `--no-workers` (or `NC_WORKERS=false`) periodic jobs do not fire, and the same endpoint
executes the job synchronously in the request and returns the terminal result:

```json
{
  "queued": false,
  "run_id": 13,
  "job": "metrics.flush",
  "status": "succeeded",
  "attempt": 1,
  "worker": "host-1234-inline",
  "detail": "sealed segment 1 with 2 series (129 bytes)",
  "error": null
}
```

A job whose execution fails synchronously is recorded as `status: "failed"` with `error` and is
still returned with HTTP 200 (the same way a queued run later records failure); an unknown job
is 404, and an internal claim/lease failure is 503. A manual run is never left silently pending.

Jobs are owned by the single writer process. The server takes an exclusive data-directory lock
(`data.lock`) and a second `serve` on the same directory exits with the owning PID. Within the
process the scheduler lease is acquired with one atomic SQLite UPSERT; each claimed run carries a
`(worker, attempt)` fencing token and a heartbeat-renewed `lease_until`. Long flushes,
checkpoints and catalog rewrites are therefore not re-claimed, and a stale worker cannot complete
or fail a run after its claim was stolen/expired (`attempt` increments on each reclaim). A
graceful shutdown stops claiming, drains in-flight runs, performs the final metric flush/graph
checkpoint, and releases leases last; queued-but-unclaimed runs remain pending for the next
worker start.

`graph.checkpoint` runs are single-flight within a process. Their run `detail` reports the
snapshot size and the exact `commit_seq` covered by the snapshot, for example
`snapshot 1234 bytes at commit_seq 42`; if a commit landed after capture, the WAL is retained
and the detail notes that instead of truncating it. Failed checkpoints leave the WAL attached
and can be retried.

`metrics.flush` seals buffered points into a new immutable segment. Buffers stay readable and
intact until the segment file, its recovery sidecar, the metric symbols/series rows and the
segment row are durable; a failed run can be retried without losing or duplicating points, and
the detail reports the sealed segment id, bytes and series count. A crash between the file
and catalog rows is recovered by startup reconciliation.

`catalog.persist` upserts metric symbols/series and mirrors identities. It does not seal the
hot buffer or write segment rows; when a flush has already written a segment file and failed
before its catalog rows, the file plus sidecar remain for a retried flush to rewrite or for
startup reconciliation to import.

`retention.gc` removes segments whose `end` is older than the retention horizon while holding
the metric store write lock. Reads in flight finish before the unlink, and later reads see no
block pointing at the removed file. Catalog rows for removed segments are swept as part of the
run (including retry after a failure); a crash between file removal and catalog cleanup leaves
a dangling row that startup reconciliation removes and reports as degraded.
