# HTTP API reference

Base URL: `http://127.0.0.1:8080`. All bodies are JSON, all responses are JSON.

Interactive API documentation is available at `http://127.0.0.1:8080/swagger` after the server
starts. Swagger UI's **Try it out** actions call this same server; the OpenAPI document is served
at `/api-doc/openapi.json`.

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

### Identifiers

* **Vertices** are addressed by `{ "kind": "...", "key": "..." }` on write, and by dense
  `id` in responses. Query endpoints accept either form in a selector:
  `{ "kind": "container", "key": "docker://abc" }` or `{ "id": 12 }`.
* **Edges** are addressed by `(src, dst, type)` on write; the engine derives a stable id.
* **Series** are addressed by `(relation id, metric name)`.

### Errors

Every failure has the same envelope:

```json
{ "error": { "code": "invalid_argument", "message": "entities must not be empty" } }
```

| code | HTTP | meaning |
|------|------|---------|
| `invalid_argument` | 400 | the request cannot be interpreted |
| `not_found` | 404 | the referenced entity/relation/series/job does not exist |
| `route_not_found` | 404 | no such endpoint (see `GET /v1/capabilities`) |
| `internal` | 500 | engine bug; the message carries the detail |
| `unavailable` | 503 | storage refused: corrupt segment, snapshot failure, IO |

A storage failure never degrades into an empty 200. During an incident an empty topology answer
is more dangerous than an error.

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

`accepted` means the samples entered the in-memory hot buffer. It is **not** a synchronous
durability acknowledgement:

* Until a flush seals the buffer into a segment, acknowledged points can be lost on process
  crash, hard kill, or storage failure. There is no metric WAL in this release.
* With `--no-workers` or repeated `metrics.flush` failures, nothing drains the buffer
  automatically and the loss window grows. Trigger `POST /v1/jobs/metrics.flush/run` (it runs
  synchronously when workers are disabled), or let graceful shutdown perform the final flush.
* A flush keeps buffers readable and retains them through any failure before publication.
  On success the segment file, its recovery sidecar and catalog rows are durable and the
  segment becomes visible; retries reuse the same segment id and do not duplicate points.
  Concurrent flushes and GC are serialised.
* A crash after the segment file exists is reconciled at startup: recoverable segments are
  imported (missing owner/metric rows are rebuilt from the sidecar), corrupt or unmappable
  files are quarantined, and dangling catalog rows are removed. See `/v1/health` below.

---

## Query endpoints

### `GET /v1/graph/as-of`

Snapshot of the whole graph at one instant.

| query param | meaning |
|-------------|---------|
| `t` | valid time to read (default: now) |
| `tx` | transaction time: "what did we believe at commit N" (default: latest) |
| `kind` | comma separated vertex kinds to include |
| `rel` | comma separated relation types to include |
| `limit` | page size, default 1000, max 100000 |
| `metrics=true` | attach aggregated metrics per edge |
| `from`, `to` | metric window (required when `metrics=true`) |

```json
{
  "as_of": 1700000000000000,
  "tx": null,
  "truncated": false,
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

For a same-`valid_from` correction, AS OF resolves to the version recorded by the latest commit
at or before `tx`; at an older `tx` the correction is invisible and the earlier version is
returned. At latest belief this is the same corrected version DURING and history report.

### `GET /v1/graph/during`

Everything that existed at **any point** inside a window.

| query param | meaning |
|-------------|---------|
| `from`, `to` | window, required, `from < to` |
| `kind`, `rel`, `limit` | as above |

Same response shape as `as-of`, with `window` instead of `as_of`.

Semantics:

* Each row describes the **earliest positive-length present interval** overlapping the half-open
  window `[from, to)`. Overlap requires `interval.start < to && interval.end > from`: an
  interval ending exactly at `from` or starting exactly at `to` does not overlap.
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
  the full version chain. `limit` caps the returned rows, with nodes collected before relations.

### `GET /v1/graph/diff`

Structural and property differences between two instants.

| query param | meaning |
|-------------|---------|
| `t1`, `t2` | the two instants, required and distinct |
| `kind`, `rel` | filters |

```json
{
  "t1": 1700000000000000,
  "t2": 1700003600000000,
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
  "limit": 1000
}
```

| field | default | meaning |
|-------|---------|---------|
| `start` | required | one or more selectors |
| `at` | now | the valid instant the walk uses (set it explicitly for historical data) |
| `window` | none | aggregation window `[from, to)`; required and non-empty (`from < to`) when `metric` is set; a provided window is validated even without `metric` |
| `tx` | latest | transaction time |
| `max_depth` | 3 | hop bound (`0` returns only the start vertices; `u8`) |
| `direction` | `out` | `out`, `in` or `both` |
| `rel_types` | all | relation types to follow |
| `metric` | none | a hop is only taken if the edge's aggregate over `window` passes |
| `limit` | 1000 | result cap |

Aggregations: `avg`, `sum`, `max`, `min`, `count`, `p99`.
Operators: `&gt;`, `&gt;=`, `&lt;`, `&lt;=` (also `gt`, `gte`, `lt`, `lte`).

When `metric` is set, a missing `window` or an empty/inverted window (`from >= to`) is
`400 invalid_argument`; the engine no longer falls back to the empty `[at, at)` window (which
would silently leave only the start vertices in the result). Edges with no samples in the
window never satisfy the predicate. The response's `as_of` is the resolved `at` value.

```json
{
  "as_of": 1700000000000000,
  "tx": null,
  "truncated": false,
  "examined": 5,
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
| `tx` | latest | transaction-time belief |

```json
{ "as_of": 1700000000000000, "tx": null,
  "found": true, "hops": 2, "cost": 21.5,
  "nodes": [1, 3, 9], "edges": [7, 11] }
```

Contract:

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
* Equal-cost routes prefer fewer hops; combinations with equal cost and equal hops keep the
  first discovered predecessor (edge ids follow adjacency order).

### `GET /v1/entities/{kind}/{key}/history`

Positive-length resolved version intervals for one vertex.

| query param | meaning |
|-------------|---------|
| `from` | window start, default one hour ago |
| `to` | window end, default now |
| `tx` | belief at a given commit |

```json
{
  "kind": "pod", "key": "p",
  "window": { "from": 0, "to": 1700000000000000 },
  "tx": null,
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
  Open-ended intervals overlap any window. `version_count` is the number of returned rows.
* Zero-length versions are omitted: a same-`valid_from` correction supersedes its predecessor at
  that instant (`[t, t)` is not observable), so only the latest committed positive-length version
  appears. At an older `tx` that hides the later correction, the earlier version is positive and
  is shown instead.
* Disappearance markers are explicit positive-length `present: false` rows. AS OF, DURING and
  history at latest belief agree on the corrected version for a same-`valid_from` correction.

### `GET /v1/relations/{id}/metrics`

| query param | meaning |
|-------------|---------|
| `name` | metric name, required |
| `from`, `to` | window, required |
| `step` | bucket width in microseconds; absent or 0 means raw points |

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

### `GET /v1/changes`

Incremental change feed for keeping a historical and a live view in sync.

| query param | meaning |
|-------------|---------|
| `since` | return changes with `commit_seq &gt; since` (default 0) |
| `limit` | page size |

```json
{
  "since": 0, "next_since": 2, "count": 2,
  "changes": [
    { "commit_seq": 1, "ingested_at": 1700000000000000,
      "kind": "entity", "id": 1, "valid_from": 1700000000000000, "absent": false }
  ]
}
```

Poll with `since = next_since`. The feed is a bounded in-memory ring (default 65536 entries);
for a longer backlog, replay the WAL or re-snapshot.

---

## Operational endpoints

### `GET /v1/health`

```json
{
  "status": "ok",
  "version": "0.1.0",
  "worker_id": "host-1234",
  "started_at": 1700000000000000,
  "commit_seq": 42,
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
  "warnings": [],
  "workers_enabled": true
}
```

`metadata_ok` is the SQLite integrity probe. `metrics_ok` is the startup metric
reconciliation verdict: it is `false` when any corrupt/unmappable file was quarantined, a
dangling catalog row was removed, or metadata recovery failed. `metrics_reconciliation`
reports all counts for that startup pass, and `warnings` mirrors `issues` so simple probes can
watch one array. `status` is `ok` only when both `metadata_ok` and `metrics_ok` are true;
otherwise it is `degraded`. Imported/repaired segments are counted but do not by themselves
make the response unhealthy (they were recovered cleanly).

`metrics_reconciliation` is a snapshot of startup reconciliation, not a continuous validator:
later file damage requires a restart to be detected and reconciled.

### `GET /v1/stats`

```json
{
  "graph": { "entities": 5, "relations": 5, "versions": 40, "anchors": 7,
             "anchor_ratio": 0.175, "commit_seq": 26, "interned_symbols": 3,
             "wal_bytes": 8192 },
  "metrics": { "series": 15, "segments": 1, "buffered_points": 0,
               "points_ingested_since_start": 300, "segment_bytes": 4210 },
  "watermarks": { "entities": 4097, "relations": 4097 },
  "config": { "anchor_stride": 8, "compress_metrics": true, "change_ring": 65536 }
}
```

`anchor_ratio` is the fraction of versions stored as full snapshots; lower is better for long
chains and irrelevant for short ones.

### `GET /v1/capabilities`

Machine readable description of the surface: supported queries, endpoints, time unit and
interval semantics. Also the socket smoke test (`curl .../v1/capabilities`).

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
