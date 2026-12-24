# Operations and security guide

This page is the operator runbook for NetChronicle `serve` and the Topcoat console: security
model, request limits, health/readiness, observability, backup/restore and recovery. API shapes
are in [`docs/api.md`](api.md); configuration precedence is summarised in the
[README](../README.md#configuration).

## Default posture

- `netchronicle serve` binds **`127.0.0.1:8080`** by default and the console binds **`127.0.0.1`**
  only (default port 3000 for direct runs, a free port for `scripts/dev.sh` / `stack.sh`). This is
  a local development/operator setup, not an internet-facing deployment.
- **Authentication is disabled by default.** Set `NC_API_TOKEN` to require a bearer token (see
  below). Without OIDC, if the console is exposed beyond loopback, put it behind
  an authenticating reverse proxy/TLS and keep `NC_API_TOKEN` only in the console process
  environment (never in browser JavaScript or HTML).
- **CORS is disabled by default.** The console is a server-side BFF (the browser talks only to the
  console), so no CORS headers are needed for it. Set `NC_CORS_ORIGINS` only for a browser client
  that calls the API cross-origin directly; see [CORS and browser clients](#cors-and-browser-clients).
- **The body ceiling and a 30 s request deadline are on by default; rate limiting and the
  concurrency gate are opt-in.** Existing `NC_MAX_BODY_BYTES` (32 MiB default) and per-query
  `limit` caps remain in force; tune `NC_REQUEST_TIMEOUT_MS` (`0` disables) and opt in with
  `NC_RATE_LIMIT_RPS` / `NC_MAX_IN_FLIGHT` as appropriate for the deployment.

## Security configuration

| env | default | range / accepted | meaning |
|---|---|---|---|
| `NC_API_TOKEN` | unset | non-empty, no whitespace/control, ≤4096 bytes | Enables bearer authentication. All `/v1/*` endpoints **except** `/v1/health`, `/v1/health/live`, `/v1/health/ready` require `Authorization: Bearer <token>`; `/metrics` also requires it. `/swagger*` and `/api-doc/openapi.json` stay public (documents only). |
| `NC_CORS_ORIGINS` | empty | `*` or comma-separated origins (`https://console.example.com`, `http://localhost:3000`) | Enables CORS for exactly those origins and handles `OPTIONS` preflight (204). A disallowed `Origin` is refused with 403 `cors_origin_denied`. Empty = no CORS headers and no preflight handling (a known route answers `OPTIONS` with 405 after auth, or 401 if the token is missing). No credentials/`Allow-Credentials` are supported. |
| `NC_REQUEST_TIMEOUT_MS` | `30000` | `0..=3600000`, `0` disables | Server-side request deadline; on expiry the API returns 408 `request_timeout`. A write that already entered `spawn_blocking` may still commit after the 408 — use idempotency keys/dedupe in the collector and retry reads, not blind graph writes. |
| `NC_RATE_LIMIT_RPS` | `0` (off) | `0..=100000` | Per-peer-IP token bucket refill rate. Health probes are exempt. On exhaustion: 429 `rate_limited` with `Retry-After` (seconds) and `X-RateLimit-Limit` / `X-RateLimit-Remaining`. |
| `NC_RATE_LIMIT_BURST` | `0` → `max(rps,1)` | `0..=1000000` | Bucket capacity (instantaneous burst). Effective value is reported by `/v1/health` `limits.rate_limit_burst`. |
| `NC_MAX_IN_FLIGHT` | `0` (off) | `0..=100000` | Concurrent non-health requests admitted; excess is refused immediately with 503 `overloaded` + `Retry-After: 1` rather than queued. Health probes bypass the gate. |

The rate limiter keys on the **socket peer IP** and does not trust `X-Forwarded-For`; behind a
reverse proxy all clients therefore share the proxy's bucket unless the proxy applies its own
client-aware limiting. Both the bucket map and runtime counters live in memory and reset on
restart; they are admission/observability aids, not billing-grade accounting.

`NC_API_TOKEN` is read only from the environment (not a CLI flag, so it does not appear in shell
history/process arguments). Never put it in URLs, logs, committed files or browser code. Use a
long random value (for example `openssl rand -hex 32`); compare is constant-time inside the
server. Startup errors never echo the token. `netchronicle info` reports only `auth_enabled`.

Middleware order for a request is: request id → CORS → rate limit → concurrency → auth → timeout →
handler. Health probes skip rate limit, concurrency and auth; they are still logged and counted in
HTTP metrics. `OPTIONS` preflight allowed by CORS gets 204 before auth. Any auth/CORS/limit
refusal uses the standard JSON error envelope `{ "error": { "code", "message" } }`. New codes:

| status | code | typical cause |
|---|---|---|
| 401 | `unauthorized` / `invalid_token` | missing / malformed / wrong bearer token (`WWW-Authenticate: Bearer realm="netchronicle"`) |
| 403 | `cors_origin_denied` | request has an `Origin` not listed in `NC_CORS_ORIGINS` |
| 408 | `request_timeout` | request exceeded `NC_REQUEST_TIMEOUT_MS` |
| 429 | `rate_limited` | per-peer rate bucket exhausted; inspect `Retry-After` |
| 503 | `overloaded` | `NC_MAX_IN_FLIGHT` saturated; retry after `Retry-After` |

Existing 400/404/405/413/415/422/500/503 codes are unchanged. Every response carries an
`x-request-id` header; quote it when reporting an incident (access logs carry the same id).

### Console BFF environment

The console process reads all backend credentials itself; the browser never receives them.

| env | default | meaning |
|---|---|---|
| `NC_API_URL` | `http://127.0.0.1:8080` | Backend base URL used server-side |
| `NC_API_TOKEN` | unset | Optional bearer token attached by the console to backend requests. Must match the backend's token. Do not expose via `HOST`/public env or browser |
| `NC_API_CONNECT_TIMEOUT_MS` | `3000` | TCP/TLS connect timeout, positive integer `100..=600000` ms; invalid or out-of-range falls back to the default with a stderr warning |
| `NC_API_TIMEOUT_MS` | `15000` | Whole-request timeout for console → backend calls, `100..=600000` ms; invalid falls back with a warning |
| `NC_JOB_WAIT_MS` | `5000` | How long the `/jobs` page polls a queued run before showing the “still running” flash, `100..=600000` ms; invalid falls back with a warning |
| `NC_CONSOLE_ALLOWED_ORIGINS` | unset | Extra origins allowed to POST forms when the console is behind a reverse proxy whose Host/Origin differ: comma-separated full origins (`https://console.example.com`) or bare authorities (`console.example.com:8443`); by default POSTs must be same-host |

The `/api` page links to Swagger UI, the OpenAPI JSON and the health probes using the backend
`NC_API_URL`. On the default loopback stack these are reachable; if the browser cannot reach the
backend (remote/gateway deployment), proxy those paths at the gateway or open them from an
operator host. Swagger UI has no bearer `securityScheme`, so when `NC_API_TOKEN` is set its **Try
it out** cannot attach the token — use curl or your own HTTP client with `Authorization: Bearer`.

The console's state-changing requests (`POST /theme`, `/write`, `/jobs`) have an **Origin /
Sec-Fetch-Site CSRF guard**: a present `Origin` must match the request Host (or the optional
allow-list), and `Sec-Fetch-Site: cross-site` is always refused with 403 before any state change.
The theme cookie is `HttpOnly; SameSite=Lax`. There is no session/login; bind the console to
loopback or front it with an authenticated reverse proxy and TLS. The console prints a warning on
startup when `HOST` is not a loopback address.

### CORS and browser clients

With `NC_CORS_ORIGINS` set, a direct browser client can call the API with `Authorization: Bearer`.
Responses include `Access-Control-Allow-Origin` for an allowed origin (or `*` when configured),
`Access-Control-Allow-Headers: authorization, content-type, accept`, `Access-Control-Allow-Methods:
GET, POST, OPTIONS`, and `Vary: Origin`; preflight is 204. Disallowed origins receive 403. Because
the console is server-rendered and proxies all calls, **do not** enable CORS just for the console.
If you manage `NC_API_TOKEN` in browser-side JavaScript you are exposing it to every page user;
prefer the BFF or a gateway-issued scoped token. `*` never enables credentialed requests.

## Health and readiness

| endpoint | auth/limits | success | failure |
|---|---|---|---|
| `GET /v1/health/live` | public; exempt from rate/concurrency (timeout still applies) | 200 `{status:"ok", live:true, shutting_down:false, version, worker_id, started_at, uptime_seconds}` while the process serves requests | process/event loop is gone; liveness should only restart a wedged process |
| `GET /v1/health/ready` | public; exempt from rate/concurrency (timeout still applies) | 200 with the full health payload and `status:"ready"`, `ready:true` | **503** with the same payload and `status:"not_ready"`, `ready:false`, `warnings`/`storage.issues` explaining why |
| `GET /v1/health` | public; exempt from rate/concurrency (timeout still applies) | always **200**; `status:"ok"` when ready else `"degraded"`; full details | still 200 so existing dashboards keep reading the fields |

`GET /v1/health` keeps all previous fields (`metadata_ok`, `metrics_ok`, `metrics_reconciliation`,
`warnings`, `workers_enabled`, …) and adds:

- `live`, `ready`, `storage_ok`, `shutting_down`;
- `storage`: `{ok, snapshot_present, snapshot_commit_seq, wal_bytes, wal_valid_bytes, wal_records,
  wal_truncated_tail, segments, missing_segments, issues}`;
- `security`: `{bearer_token_required, cors_enabled, cors_origins}` (never the token);
- `limits`: `{max_body_bytes, request_timeout_ms, rate_limit_rps, rate_limit_burst, max_in_flight}`;
- `checks`: `{liveness, metadata, storage, metrics, shutting_down}`.

Readiness is re-evaluated on each `/ready` (and `/health`) call:

1. **metadata** — SQLite `PRAGMA quick_check(1)` plus `SELECT 1`; failure → not ready.
2. **storage** — reads the graph snapshot if present and validates magic/length/CRC; scans the WAL
   header and frames; checks every catalogued metric segment file still exists. Corrupt snapshot,
   WAL magic/frame/truncated tail, or a missing segment file adds a `storage.issues` entry → not
   ready, and every catalogued metric segment file must still exist. Segment **contents** are not
   re-checksummed by the probe — a corrupt segment body surfaces on access (503/500) or at the
   next startup reconciliation. (The `/ready` probe reads snapshot/WAL on a blocking thread; do
   not poll it at sub-second frequency on very large data sets. A torn WAL tail — for example
   left by an unclean crash — is reported here; startup recovery truncates it.)
3. **metrics** — the startup metric reconciliation verdict (`metrics_reconciliation.issues`); a
   quarantined corrupt segment leaves `/ready` unready and `/health` degraded, while queries for
   surviving data continue.
4. **shutting down** — once shutdown is requested, `/ready` returns 503 and `/health` reports
   `degraded`; `/live` remains 200 while the process drains.

Kubernetes example:

```yaml
livenessProbe:
  httpGet: { path: /v1/health/live, port: 8080 }
  periodSeconds: 10
readinessProbe:
  httpGet: { path: /v1/health/ready, port: 8080 }
  periodSeconds: 10
  failureThreshold: 3
```

Use `/v1/health/ready` (not `/v1/health`) for load-balancer readiness; `/v1/health` stays HTTP 200
for compatibility and reports the same `ready` flag in the body.

## Observability

- **Access logs**: every request emits one structured `tracing` event (`http request`) with
  `request_id`, `method`, `path`, `route` (templated), `status`, `duration_ms` and `peer`;
  auth headers and tokens are never logged. Set `NC_LOG` (e.g. `info,netchronicle=debug`).
- **Request id**: all responses (including errors, `/metrics`, and middleware refusals) carry
  `x-request-id`, a fresh 32-hex identifier; include it in bug reports and search by it in logs.
  The same id is also exposed on frontend error panels when the backend returned one.
- **Prometheus**: `GET /metrics` returns `text/plain; version=0.0.4` (not JSON; not part of the 26
  JSON operations), protected by `NC_API_TOKEN` when configured. Scrape config:

  ```yaml
  - job_name: netchronicle
    metrics_path: /metrics
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/netchronicle.token
    static_configs:
      - targets: ["127.0.0.1:8080"]
  ```

  Metric families (labels are bounded; `route` is a template such as `/v1/entities/{kind}/{key}/history`):

  - `netchronicle_build_info{version="..."}` (gauge), `netchronicle_uptime_seconds` (gauge),
    `netchronicle_http_requests_in_flight` (gauge);
  - `netchronicle_http_requests_total{method,route,status}` (counter) — error rate is
    `sum(rate(...{status=~"5.."}[5m])) / sum(rate(...[5m]))`;
  - `netchronicle_http_request_duration_seconds_sum|_count{method,route}` (summary; average =
    sum/count);
  - `netchronicle_query_duration_seconds_sum|_count{route}` for query/read routes
    (`/v1/graph/*`, `/v1/query/*`, history, relation metrics, changes);
  - `netchronicle_job_runs_total{job,status}` (counter), `netchronicle_job_duration_seconds_sum|_count{job}`;
  - storage gauges from the live engine: `netchronicle_graph_entities`, `netchronicle_graph_relations`,
    `netchronicle_graph_versions`, `netchronicle_graph_anchors`, `netchronicle_graph_commit_seq`,
    `netchronicle_graph_wal_bytes`, `netchronicle_metric_series`, `netchronicle_metric_segments`,
    `netchronicle_metric_buffered_points`, `netchronicle_metric_segment_bytes`,
    `netchronicle_metrics_recovery_healthy` (1/0).

  Alerts to consider: `/ready != 200` for >1 min; WAL or segment bytes approaching disk quota;
  periodic 5xx rate; job failures (`netchronicle_job_runs_total{status="failed"}`); sustained 429/503
  from overload; repair/reconciliation evidence in `/v1/health` warnings.

## Backup and restore

**Data layout** (`--data-dir`, default `./netchronicle-data`):

```text
data.lock                  # root exclusive single-writer lock (holds owner PID while serve runs)
meta.db (+ -wal/-shm)      # SQLite catalog: ids, symbols, series, segment rows, jobs, leases
engine/data.lock           # engine-level lock (defence in depth for embedders; role=engine)
engine/graph/snapshot.ncs  # newest graph checkpoint (atomic rename, CRC)
engine/graph/graph.wal     # commits since that checkpoint
engine/metrics/seg-*.ncm   # immutable compressed metric segments (+ sidecars)
engine/metrics/...         # hot buffer is in memory / appended in segments
analysis/                  # sealed load-test runs and reports (created on first import)
```

**Safe backup (preferred)**:

1. Stop traffic and send `SIGTERM` (or let `scripts/stack.sh down` / `systemctl stop` do it). Wait
   for the process to exit: it stops claiming jobs, drains in-flight runs, flushes metrics,
   checkpoints the graph, syncs the WAL and releases the lease.
2. Copy the **entire data directory** (including `meta.db`, `engine/graph/`, `engine/metrics/`,
   `analysis/` and any catalog sidecars) to the backup target while the server is stopped. Do not copy a live data
   directory file-by-file: WAL/snapshot/catalog files can be from different instants. If you must
   back up a running server, use a filesystem snapshot that is atomic across the directory, then
   verify by restoring into a temp dir and starting with `--bind 127.0.0.1:<free> --no-workers`.
3. Record the binary version (`netchronicle --version`) and the commit/`commit_seq` from
   `/v1/health` with the backup.
4. Restore to a **fresh empty** directory (or move the old one aside), copy the backup back
   preserving `data.lock` absence, start the same or newer binary, then check `/v1/health/ready` and
   `/v1/stats` anchors/entities/series. A healthy startup logs metric reconciliation counts; any
   quarantine/removal appears in `metrics_reconciliation` and `warnings`.
5. Never run two servers on the same directory: the second exits with the owning PID. Do not
   delete `data.lock` while a server is running.

**Retention**: `NC_RETENTION_DAYS` (default 7) drives `retention.gc`, which deletes whole old
metric segments; it is not a graph-data retention mechanism. Set `0` for fixed-date demo/fixture
data. Backups do not preserve in-memory metric buffers or the in-memory change ring; after a
restart metrics come from flushed segments and `GET /v1/changes` reports a gap for old cursors.

## Failure handling

- **Disk full / I/O errors**: writes and flushes return errors; the server continues serving reads
  that do not need the failed file. Free space, then verify `/v1/health/ready`; retry a manual
  `metrics.flush`/`graph.checkpoint` if needed. A failed metric flush leaves points in the hot
  buffer; a crash before a later flush can lose them. Check `warnings`, access logs and metrics.
- **Corrupt metric segment**: startup reconciliation quarantines the file (`.corrupt`), removes
  dangling catalog rows, and records counts in `metrics_reconciliation`; `/v1/health` becomes
  `degraded`, `/v1/health/ready` returns 503, while queries over surviving segments still work.
  Investigate the quarantined file, restore from backup or accept the loss; a manual
  `retention.gc` / later flush cannot recreate lost points.
- **WAL tail torn / snapshot unreadable**: a crash can leave a partial WAL frame; startup truncates
  it to the last intact record and logs a warning (last commit may be lost if it was not synced;
  `NC_WAL_SYNC=always` reduces that window). Bad snapshot CRC/magic is a startup failure: do not
  delete files blindly — copy the directory aside, restore the last good backup/snapshot. During
  runtime, a corrupt snapshot/WAL makes `/v1/health/ready` fail; stop and recover from backup.
- **SQLite metadata error**: startup/health probes fail; restore `meta.db` from backup. Never edit
  `meta.db` while the server is running.
- **Overload**: 429 means rate limit; 503 `overloaded` means concurrency gate; inspect
  `netchronicle_http_requests_in_flight`, `Retry-After`, and raise limits or scale. Timeouts (408)
  should be retried for reads; for graph writes remember retries append versions (see
  `docs/api.md`). `NC_REQUEST_TIMEOUT_MS=0` disables the deadline only if you accept unbounded
  request duration.
- **Shutdown**: SIGINT/SIGTERM triggers graceful drain; readiness goes false immediately, in-flight
  jobs finish, final flush/checkpoint runs, then the lock is released. Kill -9 leaves the WAL tail
  to recovery and may lose buffered metrics.

## Upgrade procedure

1. Read the [release notes/CHANGELOG](../CHANGELOG.md) and back up the data directory (above).
2. Stop the server gracefully and confirm exit; replace the binary and (for the console) the asset
   bundle; keep the old binary + backup until verification.
3. Start the new binary with the same data dir (single writer) and wait for
   `/v1/health/ready` == 200. Inspect `/v1/health` `warnings`, `metrics_reconciliation` and
   `/v1/stats` for expected counts; run smoke tests: `examples/smoke.sh` on a fresh dir or
   `frontend/scripts/smoke.sh` for the console stack.
4. If a downgrade is needed, stop the server first and restore the matching pre-upgrade data backup;
   do not run an older binary against a data directory written by a newer format. Snapshot, WAL
   and metric-segment containers carry format versions/checksums and reject mismatches at load;
  the current SQLite catalog migrates v1 to v2 on open and records the upgrade in
  `schema_migrations`. `MetaStore::migrate` uses an immediate transaction: existing WAL readers
  keep their snapshots, while catalog writers wait. A failed migration rolls back. Future or
  malformed versions fail closed. Older binaries may ignore the version, so restore before downgrade.
5. Re-check Prometheus scraping (`/metrics`), logs/`x-request-id`, and reverse-proxy auth for the
   console. Keep `NC_API_TOKEN` only in process environments.

## OIDC and tenants

Set `NC_TENANTS_FILE` to an operator-controlled JSON file. Use a new, private data root. The
server opens one independent directory, scheduler and database per tenant under `tenants/`.
It mounts only `/tenants/{name}/...`, including health and SSE. Do not set `NC_API_TOKEN`.
Example structure (replace the public modulus and key ID with the issuer's signing JWK):

```json
{
  "issuer": "https://id.example.org",
  "audience": "netchronicle-api",
  "jwks": {"keys": [{"kid":"current", "kty":"RSA", "n":"REPLACE", "e":"AQAB"}]},
  "tenants": {"alpha":{"subject-1":"reader", "subject-2":"writer", "subject-3":"admin"}}
}
```

Use RS256 access tokens with `kid`, `iss`, `aud`, `exp` and `sub`. Use a dedicated API audience
distinct from the Console client ID. Grants map issuer subjects, not email addresses. Readers can
query; writers can also ingest; admins can also run jobs and scrape metrics. Rotate pinned public
keys by deploying both keys before rotation and restarting. Removing a grant requires restart.
Tenants share one process and resource budget. Enforce rate limits at the TLS ingress as well.

For the Console, set `NC_API_URL` to the tenant base (e.g. `https://api.example.org/tenants/alpha`),
`NC_OIDC_ISSUER`, `NC_OIDC_CLIENT_ID`, `NC_OIDC_CLIENT_SECRET` and `NC_OIDC_REDIRECT_URL`
(the exact HTTPS Console root, including trailing slash). Configure the provider to issue API
access tokens for the above audience with `expires_in`. Do not set `NC_API_TOKEN`. Never log
callback query strings. Login uses authorization code + PKCE. Sessions are in memory, expire
within one hour and do not survive process restart. `POST /?logout` clears the local session,
not the IdP session. No automatic refresh or cross-replica session sharing is provided.

Catalog v2 stores metric revisions in SQLite in addition to raw segments. Back up both together.
Size the disk and measure ingest latency for this workload; previous benchmark results predate
synchronous HTTP flush and revision storage. `catalog.persist` merges only a bounded same-hour
suffix. No background rollup replaces raw samples or guarantees storage reduction.
