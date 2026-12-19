# NetChronicle

[简体中文](README.zh-CN.md)

[![CI](https://github.com/zhuyanxi/NetChronicle/actions/workflows/ci.yml/badge.svg)](https://github.com/zhuyanxi/NetChronicle/actions/workflows/ci.yml)
[![E2E (weekly)](https://github.com/zhuyanxi/NetChronicle/actions/workflows/e2e.yml/badge.svg)](https://github.com/zhuyanxi/NetChronicle/actions/workflows/e2e.yml)

**A temporal property graph database built for infrastructure observability.**

NetChronicle stores three things that most systems keep apart — *when an entity existed*,
*when a relationship existed*, and *what the relationship measured every 30 seconds* —
in one engine, and answers questions that span all three:

```
AS OF    what did the network look like at 10:35:00?
DURING   which relationships existed at any point in this window?
DIFF     what changed between these two instants?
TRAVERSE walk the graph *as it was*, optionally only across edges whose metrics pass a test
PATH     find a route between two containers under a time constraint
```

Topology is bitemporal: you can ask both *"what was true at time T"* (valid time) and *"what
topology did we believe at commit N"* (transaction time) — AS OF, DURING, DIFF, history,
TRAVERSE and PATH all accept `tx`, and DIFF applies one belief commit to both snapshots. Metric
samples are **valid-time only**: they carry no commit sequence, ingestion is latest-wins, and
`tx` filters topology only — metric overlays, predicates and weights always aggregate the
samples currently stored in the requested valid-time window.

---

## Release status

**v0.2 release candidate / internal preview — not production-ready.** The workspace version stays
`0.1.0` until the release tag. The remediation plan NC-001–NC-022 is complete for this candidate:
P0/P1 correctness and durability work, the P2 performance/CI/security/operations items, and the
frontend/website/docs closure. Read [CHANGELOG.md](CHANGELOG.md) for behaviour changes, upgrade notes
and known limitations, [docs/release-checklist.md](docs/release-checklist.md) for the recorded
release gate and evidence, [docs/operations.md](docs/operations.md) for deployment/backup/security,
and [docs/remediation-tasks.md](docs/remediation-tasks.md) for the completed task record and
Backlog.

Default posture is still a loopback, single-writer preview: bearer auth and CORS are opt-in
(`NC_API_TOKEN`/`NC_CORS_ORIGINS`), the console has no login and must sit behind an authenticated
reverse proxy/TLS if exposed, metric ACK is buffered until flush, and there is no compaction or
HA. Do not treat this candidate as production-ready.

---

## Why this is not "a graph DB plus a TSDB"

| | generic graph DB | TSDB | NetChronicle |
|---|---|---|---|
| temporal topology (edge existed 10:30–10:45) | application layer | not modelled | native version chains |
| per-edge metric history | property churn / emulation | native | native columnar segments |
| "who called whom *and* stayed under 50ms" | two queries + a join in code | impossible alone | one `TRAVERSE` with a metric predicate |
| deleted-edge traversal in the past | usually impossible | n/a | native (adjacency is append-only) |

The design research behind these choices is in
[docs/research/00-synthesis.md](docs/research/00-synthesis.md), with source-level studies of
[AeonG](docs/research/01-aeong.md),
[AletheiaDB](docs/research/02-aletheiadb.md) and
[VMware's in-memory temporal graph](docs/research/03-vmware-temporal-graph.md).

---

## Quick start

```bash
cargo build --release
./target/release/netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080
```

Open `http://127.0.0.1:8080/swagger` for the interactive API reference and **Try it out**.
The OpenAPI 3.1 document (`/api-doc/openapi.json`) carries typed component schemas for the core
requests, responses and the shared `ErrorEnvelope`; `GET /v1/capabilities` lists all 19 JSON
operations in write/read/job groups plus docs, and `GET /v1/stats` separates true
anchors/full_snapshots from delta versions and absence markers.

Or see the whole engine work in one command (no server, no client):

```bash
cargo run --release -- demo
```

```text
AS OF +5min : 5 nodes, 5 edges
AS OF +12min: 4 nodes, 3 edges (api-1 gone, its edges closed)
AS OF +16min: 5 nodes, 3 edges (api-1 back, old edges stay dead)
DIFF +5 -> +16min: nodes +0/-0/~2  edges +0/-2/~0
PATH api-1 -> db-1 at +5min: found=true hops=1 nodes=[1, 3]
TRAVERSE api-1 at +8min where avg(rps) >= 180: 2 nodes
TRAVERSE api-1 at +8min without a metric filter: 3 nodes
storage: 33 versions (13 anchors = 39% full snapshots, 17 delta versions, 3 absent markers), 15 series, 1 segments, 300 points ingested
```

`demo` seeds a missing or empty data directory only; reusing a non-empty directory is rejected because the
seed is not idempotent. Use a fresh `--data-dir`, or pass `--force` to explicitly append (duplicating
data). `--windows` is limited to `1..=1000`.

---

## Writing data

There is no client library on purpose: three REST endpoints are the whole write contract, and
they accept batches so a collector can send one request per 30 second sweep.

### 1. Entity lifecycle

```bash
curl -X POST localhost:8080/v1/entities -H 'content-type: application/json' -d '{
  "entities": [
    { "kind": "container", "key": "docker://api-7d9",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "pod": "api-7d9f", "namespace": "prod", "node": "k8s-03" } }
  ]
}'
```

Entities are addressed by `(kind, key)`, never by a client-generated id, so re-sending the
same observation appends a version instead of duplicating a vertex.

### 2. Relationship lifecycle

```bash
curl -X POST localhost:8080/v1/relations -H 'content-type: application/json' -d '{
  "relations": [
    { "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "protocol": "TCP" } }
  ]
}'
```

### 3. Edge metrics, columnar (the hot path)

```bash
curl -X POST localhost:8080/v1/metrics -H 'content-type: application/json' -d '{
  "series": [
    { "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls",
      "start": "2024-01-15T10:30:00Z",
      "step_us": 30000000,
      "metrics": {
        "rps":         [120.5, 118.2, 131.0, 144.7],
        "latency_p99": [8.2, 7.9, 9.4, 11.1],
        "error_count": [0, 0, 1, 3]
      } }
  ]
}'
```

The point form (`{"samples":[{"ts":...,"metrics":{...}}]}`) is accepted too; both forms can be
mixed in one request. Samples whose relation is unknown are **counted and reported**, never
silently dropped — see `skipped_unknown_relations` in the response.

#### Metric durability and ACK semantics

`POST /v1/metrics` acknowledges samples once they are accepted into the in-memory hot buffer;
it does **not** fsync metric data:

* **Before a flush succeeds**: acknowledged points live only in memory. A process crash, hard
  kill, or storage failure can lose everything ingested since the last successful flush.
* **With `--no-workers` or a failing `metrics.flush` job**: nothing seals the buffer
  automatically, so the loss window grows until a flush succeeds (trigger
  `POST /v1/jobs/metrics.flush/run`, or flush through graceful shutdown).
* **During a flush**: the buffer stays readable until the segment file, its recovery sidecar,
  and the metric catalog rows are durable. Readers never see a gap, a failed write is
  retryable without losing or duplicating points, and concurrent flushes are serialised.
* **After a crash**: startup reconciles `metrics/*.ncm` with SQLite, imports recoverable orphan
  segments (rebuilding missing owner metadata from the sidecar when needed), quarantines
  corrupt/unmappable files, and removes dangling catalog rows. The result appears in startup
  logs and `/v1/health` (`metrics_ok`, `metrics_reconciliation`, `warnings`); any issue makes
  the health status `degraded`.
* There is no metric WAL or synchronous-ingest durability in this release. "Acknowledged"
  means buffered, not durable (see [docs/api.md](docs/api.md) and
  [docs/architecture.md](docs/architecture.md)).

---

## Reading data

```bash
# AS OF
curl 'localhost:8080/v1/graph/as-of?t=2024-01-15T10:35:00Z'

# DURING
curl 'localhost:8080/v1/graph/during?from=2024-01-15T10:30:00Z&to=2024-01-15T10:45:00Z'

# DIFF
curl 'localhost:8080/v1/graph/diff?t1=2024-01-15T10:30:00Z&t2=2024-01-15T11:00:00Z'

# TRAVERSE, only across edges whose average rps exceeded 100 in the window
curl -X POST localhost:8080/v1/query/traverse -H 'content-type: application/json' -d '{
  "start": [{ "kind": "container", "key": "docker://api-7d9" }],
  "at": "2024-01-15T10:35:00Z",
  "window": { "from": "2024-01-15T10:30:00Z", "to": "2024-01-15T10:40:00Z" },
  "max_depth": 3,
  "metric": { "name": "rps", "agg": "avg", "op": ">=", "value": 100 }
}'

# PATH, weighted by measured latency instead of hop count (metric weight needs a window)
curl -X POST localhost:8080/v1/query/path -H 'content-type: application/json' -d '{
  "src": { "kind": "container", "key": "docker://api-7d9" },
  "dst": { "kind": "container", "key": "docker://db-1" },
  "at": "2024-01-15T10:35:00Z",
  "window": { "from": "2024-01-15T10:30:00Z", "to": "2024-01-15T10:40:00Z" },
  "max_depth": 8,
  "weight": "metric", "metric": "latency_p99", "agg": "avg"
}'

# A series, downsampled to 60s buckets
curl 'localhost:8080/v1/relations/7/metrics?name=rps&from=0&to=1800000000000000&step=60000000'
```

All timestamps are **microseconds since the Unix epoch**; RFC 3339 strings and `now` are
accepted everywhere for convenience. Full reference: [docs/api.md](docs/api.md).

`PATH` with `weight=metric` and `TRAVERSE` with a metric predicate require a non-empty
`window` (`from < to`); a missing or inverted window is a 400 and never silently degrades to
hop weighting. In `PATH`, an edge with no samples or no series costs 1.0 and negative
aggregates clamp to 0.0; the returned `cost`, `hops`, `nodes` and `edges` always describe one
route (`hops == edges.length`, `nodes.length == hops + 1`), and `max_depth` bounds the number
of hops.

`DURING` returns each element's earliest positive-length interval overlapping `[from, to)`,
without clipping it to the window. Relation intervals are intersected with both endpoints'
lifetimes, so late-written edges whose endpoints are dead throughout the window are omitted.
Entity history lists positive-length resolved intervals and omits zero-length versions left by
same-`valid_from` corrections; `AS OF`, `DURING` and history resolve to the corrected version.

`GET /v1/changes` pages by an opaque cursor (`<commit_seq>` after a whole commit or
`<commit_seq>.<event_index>` inside one) and reports `has_more`, `gap` and `oldest_cursor`. The
feed is an in-memory ring of live commits that is not rebuilt from the WAL: if the ring overflowed
or the process restarted, a cursor older than the retained events gets `gap: true` so clients know
to resync from AS OF / history instead of treating the empty page as "no changes".

Query results are deterministic and offset-paginated: AS OF, DURING and DIFF return nodes (or node
deltas) sorted by id and then edges sorted by id; TRAVERSE follows BFS order and HISTORY is in
valid-time order. `cursor`/`next_cursor`, `offset`, `limit`, `total`, `count` and `has_more` walk the
complete result without duplicates or dangling edges; `truncated` is true only when another row
actually exists. TRAVERSE starts and PATH endpoints must exist at the requested `at`/`tx` or the
request is `404 not_found`. Every non-2xx JSON API response — including malformed JSON,
missing/invalid query or path parameters, wrong content type, oversized bodies and wrong methods —
returns the JSON envelope `{error:{code,message}}` with a matching 4xx/5xx status. The one exception
is `GET /v1/health/ready` → 503, which returns the full health payload with `status:"not_ready"`;
Swagger UI redirects/assets are outside the JSON contract.

---

## Data model in one page

```text
Entity    (kind, key)  ──► dense EntityId ──► version chain [valid_from, valid_to)
Relation  (src, dst, type) ──► dense RelationId ──► version chain + metric series
Series    (owner, metric name) ──► append-only points, sealed into immutable segments
```

* **Valid time** = when the fact was true in the world.
* **Transaction time** = the commit at which the engine recorded it.
  It applies to entities and relations (topology). Metric samples carry valid time (`ts`) only;
  they have no commit sequence and are latest-wins.
* **Intervals are half-open** `[from, to)`; `null` means "still open".
* **Deleting a vertex closes its edges in the same commit.** An edge is a channel between two
  live things; a dead container cannot keep receiving traffic. A restarted container under the
  same key does **not** inherit its old edges.
* **Late data is a normal case.** An event recorded for the past is inserted at its valid-time
  position, and readers at an older transaction time still see the old belief.

---

## Storage layout

```text
nc-data/
  data.lock                  exclusive single-writer lock (PID + role; reclaimed after crash)
  engine/
    data.lock             engine-level single-writer lock (role=engine; defence in depth)
    graph/
      snapshot.ncs          atomically replaced graph snapshot (crc32 protected)
      graph.wal             append-only commit log since the snapshot
    metrics/
      seg-0000000001.ncm    immutable columnar segment (delta-of-delta + XOR + zstd)
      seg-0000000001.ncm.sidecar
                            transient owner/metric recovery metadata for an in-flight flush
  meta.db                   SQLite: id watermarks, identity registry, metric catalog,
                            segment catalog, job schedule, leases
```

Graph data and metric data never enter SQLite; SQLite only holds *metadata about* them.
An id, once handed out, is never reused — a crash can burn ids, never recycle them. Sidecars
exist only while a flush is in flight (or after a crash before cleanup) and are removed once
the segment row is durable.

---

## Background workers

Four periodic jobs, each a row in SQLite with a lease and an execution history:

| job | default | what it does |
|-----|---------|--------------|
| `metrics.flush` | 10 s | seals buffered points into an immutable segment |
| `graph.checkpoint` | 60 s | writes a snapshot, then truncates the WAL |
| `catalog.persist` | 30 s | persists the metric catalog and mirrors identities |
| `retention.gc` | 300 s | drops segments entirely older than the retention horizon |

Inspect or trigger them over HTTP:

```bash
curl localhost:8080/v1/jobs
curl -X POST localhost:8080/v1/jobs/metrics.flush/run
```

**Single writer:** `serve` takes an exclusive `data.lock` on the data directory; a second
process trying to open the same directory exits with a clear error naming the owner PID.
Within that process the scheduler lease is acquired with one atomic SQLite UPSERT and each
claimed run carries a `(worker, attempt)` fencing token plus a heartbeat-renewed lease, so a
long flush/checkpoint is not re-claimed and a stale worker cannot overwrite a newer result.
On SIGINT/SIGTERM the server stops claiming new runs, drains in-flight runs, performs the final
metric flush / graph checkpoint, and only then releases its leases.

With `--no-workers`, periodic jobs do not fire: `POST /v1/jobs/{name}/run` executes the job
synchronously and returns `{"queued": false, "status": "succeeded"|"failed", "detail": ...}`.
With workers enabled the same endpoint queues the run (`queued: true`, `run_id`) for the worker
runtime, which reports the result in the job history.

---

## Configuration

Flags (all global: accepted before or after the subcommand) take precedence over environment
variables, which take precedence over defaults. Invalid values abort with exit code 2 and a message
naming the offending variable; unset or whitespace-only variables count as unset; numbers are
rejected rather than silently clamped. Boolean values accept `true/false`, `1/0`, `yes/no`,
`on/off` (case-insensitive).

| flag | env | default | accepted values / meaning |
|------|-----|---------|---------------------------|
| `--data-dir PATH` | `NC_DATA_DIR` | `./netchronicle-data` | non-empty path |
| `--bind ADDR` | `NC_BIND` | `127.0.0.1:8080` | socket address (`IP:port`, `[::1]:8080` for IPv6) |
| `--anchor-stride N` | `NC_ANCHOR_STRIDE` | `8` | integer `1..=1024`; versions between full snapshots |
| `--sync-wal` | `NC_WAL_SYNC` | `deferred` | `always` or `deferred`; the flag forces `always` |
| `--no-workers` | `NC_WORKERS` | `true` | boolean; the flag forces `false` and makes manual runs synchronous |
| | `NC_COMPRESS_METRICS` | `true` | boolean; zstd-compress metric segments |
| | `NC_CHANGE_RING` | `65536` | integer `1..=1048576`; change-feed entries kept in memory |
| | `NC_WORKER_CONCURRENCY` | `2` | integer `1..=1024`; max concurrent job runs |
| | `NC_MAX_BODY_BYTES` | `33554432` | integer `1..=1073741824` (1 B–1 GiB); request body ceiling |
| | `NC_DEFAULT_LIMIT` | `1000` | integer `1..=100000`; default list page size (same cap as the API) |
| | `NC_METRICS_FLUSH_SECS` | `10` | integer `1..=86400`; metric flush period |
| | `NC_CHECKPOINT_SECS` | `60` | integer `1..=86400`; graph checkpoint period |
| | `NC_CATALOG_PERSIST_SECS` | `30` | integer `1..=86400`; catalog persist period |
| | `NC_RETENTION_SECS` | `300` | integer `1..=86400`; retention sweep period |
| | `NC_RETENTION_DAYS` | `7` | integer `0..=3650`; metric retention horizon (`0` disables the sweep) |
| | `NC_LEASE_MS` | `15000` | integer `50..=3600000`; worker lease duration (min matches the runtime) |
| | `NC_API_TOKEN` | unset | optional bearer token; enables auth on all `/v1/*` except health probes, plus `/metrics`; env-only, never printed by `info`/logs |
| | `NC_CORS_ORIGINS` | empty | `*` or comma-separated allowed browser origins; enables CORS + `OPTIONS` preflight, other origins get 403 |
| | `NC_REQUEST_TIMEOUT_MS` | `30000` | integer `0..=3600000`; server request deadline (0 disables); expiry is 408 `request_timeout` |
| | `NC_RATE_LIMIT_RPS` | `0` | integer `0..=100000`; per-peer-IP token-bucket refill rate (0 disables); excess is 429 + `Retry-After` |
| | `NC_RATE_LIMIT_BURST` | `0` → `max(rps,1)` | integer `0..=1000000`; burst capacity when rate limiting is on |
| | `NC_MAX_IN_FLIGHT` | `0` | integer `0..=100000`; concurrent non-health requests (0 disables); excess is 503 `overloaded` + `Retry-After` |
| | `NC_LOG` | `info` | tracing filter; an invalid value warns on stderr and falls back to `info` (not fatal) |

`netchronicle info` is **read-only by default**: it prints the resolved configuration plus
`data_dir: {path, exists, initialized}`, `read_only: true`, `stats: null` and a note, without
creating the directory, opening SQLite, taking the lock or writing job rows. Pass
`netchronicle info --create` to explicitly open/create the data directory (writes `meta.db`/`engine/`
and job rows) and print database stats.

`netchronicle demo` seeds only a missing or empty data directory; it refuses a non-empty directory
because the demo seed is not idempotent. `--force` explicitly appends (duplicating demo data), and
`--windows N` is bounded to `1..=1000` (default `20`).

---

## Security and operations

`serve` binds loopback by default and **authentication is off by default**. For anything beyond
local development, set a bearer token for the API (`NC_API_TOKEN`, env-only; then all `/v1/*`
except the three health probes require `Authorization: Bearer`, and so does `/metrics`), leave CORS off for the console
BFF or allow-list explicit `NC_CORS_ORIGINS` for direct browser clients, and optionally enable
per-peer rate limiting (`NC_RATE_LIMIT_RPS`/`NC_RATE_LIMIT_BURST`), a concurrency gate
(`NC_MAX_IN_FLIGHT`) and a request deadline (`NC_REQUEST_TIMEOUT_MS`). The console reads the same
token server-side from its own `NC_API_TOKEN`; it is never sent to the browser and the console has
no built-in login — put it behind an authenticating reverse proxy/TLS if exposed beyond loopback.
Console write forms are protected by an Origin/`Sec-Fetch-Site` CSRF guard and SameSite cookies.

Operational probes: `GET /v1/health/live` (liveness), `GET /v1/health/ready` (200/503 readiness:
SQLite quick check, snapshot/WAL readability, metric-segment reconciliation), and the enriched
`GET /v1/health`. Prometheus scrapes `GET /metrics` (bearer-protected when a token is set) for
request/route latency and status counters, query timings, job runs, and live storage gauges. Every
response carries `x-request-id`, echoed in structured access logs.

The full runbook — token/CORS/limit settings, probes, Prometheus metric names, backup/restore,
disk-full and corruption handling, upgrade steps and console deployment — is
[docs/operations.md](docs/operations.md).

---

## Project layout

```text
crates/
  nc-core/     storage engine: version chains, WAL, snapshots, metric segments, query engine
  nc-meta/     SQLite metadata + lease-based job scheduler
  nc-server/   HTTP API (axum), worker runtime, CLI
docs/
  api.md, architecture.md, operations.md
  research/    the design research this engine is based on
frontend/      NetChronicle Console: Topcoat v0.12.1 SSR frontend (see frontend/README.md)
examples/      API-only sweep fixture and smoke scripts (examples/README.md)
website/       static documentation/explainer site (website/README.md)
scripts/       benchmark, link checker and reproduction runner
.github/       CI workflows, PR template and issue forms
```

```bash
# backend needs Rust 1.88+ (MSRV; CI also runs 1.99.1); frontend needs 1.99.1 + Node 24
cargo test --locked                    # 248 tests: unit, engine integration, scheduler, HTTP, CLI
cargo test --workspace --all-features --locked   # 321 tests incl. durability/crash recovery/concurrency
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
./scripts/bench.sh --profile smoke     # short NC-015 performance gate (full: --profile full)
python3 scripts/check-links.py         # README/docs/website/examples relative links
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the toolchain policy, CI gates, fixture gate and PR
conventions.

---

## Web console (`frontend/`)

A server-rendered **Topcoat v0.12.1** frontend lives in [frontend/](frontend/README.md). It covers the
full API: AS OF / DURING / DIFF graph exploration, traverse, path, entity history, relation metrics,
the change feed, write studio (including a one-click canonical demo seed), jobs and an API reference.
Every page is a shareable URL; the browser talks only to the console, which proxies the backend
server-side.

```bash
cd frontend
./scripts/dev.sh        # build + seed + serve on free ports; Ctrl+C stops both
# or: ./scripts/stack.sh up | status | down
```

The demo shortcuts are tuned to the deterministic 2024 canonical scenario used by the console and
documented in the historical [frontend API inventory](docs/frontend-api-inventory.md) (§5; the current contract is [docs/api.md](docs/api.md)). Run the engine with
`NC_RETENTION_DAYS=0` when serving that fixed-date data with workers enabled, otherwise
`retention.gc` removes the old metric segments. The older `netchronicle demo` command (2023 data)
still runs, and the console can browse it too, but only the canonical topology triggers the
shortcut links.

Research behind the console: [docs/research/topcoat-core.md](docs/research/topcoat-core.md) and
[docs/research/topcoat-runtime.md](docs/research/topcoat-runtime.md).

---

## Website, examples and smoke layers

The **static website** in [website/](website/README.md) is a dependency-free docs/explainer page.
It reads repository Markdown and draws an illustrative canvas/timeline; it does not call the API.
Run it from the repository root (the relative `../README.md` fetches require that root):

```bash
python3 -m http.server 8000
# open http://127.0.0.1:8000/website/
```

The complete interactive UI is the Topcoat console above, not a second UI in `website/`; the site's
Console guide (`#docs/console`) links to [frontend/README.md](frontend/README.md).

The **API-only examples** in [examples/README.md](examples/README.md) are independent of the
console's canonical 2024 scenario:

```bash
# fresh server first; NC_RETENTION_DAYS=0 keeps the 2023 sweep metrics alive
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve --data-dir /tmp/nc-smoke-data \
  --bind 127.0.0.1:8080 --no-workers
BASE_URL=http://127.0.0.1:8080 examples/smoke.sh   # bash + Python 3; 58 assertions
pwsh -File examples/smoke.ps1 -Base http://127.0.0.1:8080   # PowerShell 7 equivalent
```

Smoke layers, from narrowest to broadest: `examples/smoke.*` (58 API-only assertions, one sweep
with a metric traversal that actually crosses an edge — `rps avg >= 130` from api-7d9), the console
`frontend/scripts/smoke.sh` (253 HTTP checks across every page/stack integration; 260 with
`NC_API_TOKEN`) and `frontend/scripts/e2e.sh` (49 Playwright tests: 48 passed + one auth-only skip
in default mode; 47/47 auth-enabled specs). The console's
canonical seed is `frontend/scripts/seed-canonical.py --verify`; see
[examples/README.md](examples/README.md#smoke-test-layers) for the layer comparison.

---

## Development and CI

The root backend workspace (edition 2021, **MSRV 1.88**) and the separate frontend workspace
(Rust **1.99.1**, edition 2024, Node 24 for Playwright) are both covered by GitHub Actions:

* [.github/workflows/ci.yml](.github/workflows/ci.yml) runs on pushes to `main`, pull requests and
  `workflow_dispatch`: backend tests on Rust **1.88.0** and **1.99.1** (default + `--all-features`,
  `--locked`); on **1.99.1** also fmt, clippy (`-D warnings`) and rustdoc (`-D warnings`); frontend
  fmt/clippy/tests + asset bundle + the 253-check smoke stack; the 116-check benchmark smoke
  profile; and the repo link checker. Required gates roll up into the `CI summary` job.
* [.github/workflows/e2e.yml](.github/workflows/e2e.yml) runs the 49-test Playwright suite weekly
  (Sunday 04:00 UTC) and on demand — default 48 passed + one auth-only skip; auth mode 01–04
  47/47. Playwright is not a per-PR gate because it needs Node 24 and system Chrome. Run it
  locally with `cd frontend && ./scripts/e2e.sh`.
* [CONTRIBUTING.md](CONTRIBUTING.md) documents the dual-toolchain policy, local commands, PR
  template, commit conventions and the fixture gate; see
  [frontend/docs/fixture-refresh.md](frontend/docs/fixture-refresh.md) for the fixture refresh
  workflow.

There is deliberately no root `rust-toolchain.toml` pinning 1.99: use `cargo +1.88.0 …` for the
backend MSRV and the frontend workflow for Rust 1.99.1. The repository history uses small,
topic-focused commits (Conventional Commit style) with task references; see
[CONTRIBUTING.md](CONTRIBUTING.md).

---

## Status and limitations

This is an MVP that is honest about its edges:

* [docs/performance.md](docs/performance.md) records the measured baseline and the NC-016
  results (release, Apple M4, 10,050 entities / 100,000 relations / 218,050 versions, 3-run
  medians): AS OF ~40 ms, DURING ~107 ms, DIFF ~45 ms, TRAVERSE 0.87 ms plain / 0.06 ms metric,
  PATH 4.84 ms hops / 0.14 ms metric, a 200-edge engine overlay 11.8 ms (was 613 ms) and metric
  range 0.17 ms (was 98 ms). Node→type adjacency indexes, O(1) symbol lookup, the decoded
  segment cache and page-level HTTP overlays cut the 10k-row console overlay page from 9.3 s to
  0.39 s (backend 9.06 s → 0.066 s). Remaining trade-offs (a few borderline targets, ~0.7 s
  BFF-bound traverse/path pages and the 54 MB `/metrics` picker) and reproduction commands are
  in docs/performance.md.
* No compaction yet; retention operates at segment granularity.
* p99 is exact and therefore decoded from raw points; no sketches.
* **Authentication is optional and off by default** (`NC_API_TOKEN`); CORS is opt-in (`NC_CORS_ORIGINS`), and rate/concurrency limits default off (a 30 s request deadline is on by default). Bind to loopback or put the API/console behind an authenticated gateway; the console has no login and must not be exposed directly. See [docs/operations.md](docs/operations.md).
* Security/operations limits are deliberately small: one static bearer token (no RBAC/rotation),
  per-socket-IP rate limiting without `X-Forwarded-For` trust, in-memory limiter/metrics,
  CORS without credentials, and a request timeout that cannot cancel a write already running in
  `spawn_blocking`; readiness reads the snapshot/WAL on each probe. The full list is in
  [CHANGELOG.md](CHANGELOG.md#known-limitations-and-remaining-backlog).
* Single writer is enforced with root `data.lock` plus an engine-level lock; a second server on
  the same data directory fails. Multi-writer / distributed execution is not supported.
* Metric points are buffered in memory until a flush succeeds; a crash can lose unflushed
  points, and startup metric reconciliation may quarantine damaged segments and report a
  degraded health status instead of serving them.

See [docs/architecture.md](docs/architecture.md) for the internals and the reasoning, and
[docs/research/00-synthesis.md](docs/research/00-synthesis.md) for the design decisions traced
back to AeonG, AletheiaDB and VMware's temporal graph.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
