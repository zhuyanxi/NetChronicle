# Examples

`examples/` holds a small, deterministic **API-only** smoke fixture. It is intentionally separate
from the console's canonical 2024 demo scenario — see [Smoke test layers](#smoke-test-layers).

| file | what it is |
|------|-----------|
| `sweep.json` | one 30-second observation sweep: 4 containers, 4 `calls` relations, 4 metric arrays per relation (64 points) |
| `smoke.ps1` | PowerShell 7 API smoke: readiness wait, freshness check, seed, strict assertions |
| `smoke.sh` | bash + Python 3 equivalent of `smoke.ps1` (executable; no PowerShell needed) |

## API-only smoke test

`examples/smoke.ps1` and `examples/smoke.sh` run the same 58 assertions directly against the HTTP
API — no console and no browser. They:

1. wait up to 30 s for `GET /v1/health` to return `status: "ok"` (`-TimeoutSeconds` / `TIMEOUT_SECONDS`);
2. verify the data directory is fresh (`entities == 0`, `relations == 0`, `versions == 0`, `series == 0`);
3. POST the three sections of `sweep.json` — entities, relations, metrics — in that order and
   assert `accepted`, `commit_seq`, `new_entities` / `new_relations`, ids and series counts;
4. assert the five query shapes: AS OF, DURING, DIFF, TRAVERSE with and without a metric
   predicate, PATH, plus the `/v1/stats` counters (before and after);
5. print one `PASS` line per assertion and exit 0; any failed assertion, unexpected HTTP error,
   non-fresh data directory or readiness timeout prints `FAIL ...` and exits 1.

### 1. Start a fresh server

From the repository root:

```bash
cargo build --release
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve \
  --data-dir /tmp/nc-smoke-data --bind 127.0.0.1:8080 --no-workers &
```

Use a **new empty data directory for every run**. The seed is not idempotent and the scripts
refuse to run when the graph is non-empty (the failure message says which counts are non-zero).

`NC_RETENTION_DAYS=0` disables the retention sweep. `sweep.json` timestamps are fixed at
2023-11-14T22:13:20Z (`1700000000000000`); with the default 7-day retention the metrics GC job would
eventually delete those old metric segments. `--no-workers` is recommended for a deterministic run
(no background jobs racing the smoke); the queries here do not need a flush and the script also
works against a server with workers enabled.

Stop the server and remove `/tmp/nc-smoke-data` after the run.

### 2. Run a smoke script

bash (Linux/macOS, WSL or Git Bash; needs `bash` and `python3` 3.8+ — curl and jq are not needed):

```bash
BASE_URL=http://127.0.0.1:8080 examples/smoke.sh
# optional: TIMEOUT_SECONDS=10 BASE_URL=http://127.0.0.1:8080 examples/smoke.sh
```

PowerShell 7 (`pwsh`):

```powershell
pwsh -File examples/smoke.ps1 -Base http://127.0.0.1:8080
# optional: -TimeoutSeconds 10
```

`smoke.sh` reads `BASE_URL` (default `http://127.0.0.1:8080`) and `TIMEOUT_SECONDS` (default 30).
`smoke.ps1` takes `-Base` (same default) and `-TimeoutSeconds` (default 30). Both exit non-zero on
the first failed check.

### What the numbers mean

`t0 = 1700000000000000`, `t1 = t0 + 90000000` (90 s, three 30 s steps). Queries use the half-open
window `[t0, t1)`, so the sample at `t1` is excluded and each `avg(rps)` covers 3 points. On a fresh
data directory entity ids are 1–4 and relation ids are 1–4 (in `sweep.json` order):

| relation id | edge | rps samples in `[t0,t1)` | avg |
|---|---|---|---|
| 1 | api-7d9 → db-1 | 120, 118, 131 | 123.0 |
| 2 | api-7d9 → cache-1 | 130, 128, 141 | 133.0 |
| 3 | api-8c1 → db-1 | 140, 138, 151 | 143.0 |
| 4 | api-8c1 → cache-1 | 150, 148, 161 | 153.0 |

With `rps avg >= 130` from `api-7d9`, only edge 2 (`api-7d9 → cache-1`, avg 133.0) passes; edge 1
(`api-7d9 → db-1`, avg 123.0) does not. That is why the metric traversal is not an empty demo. The
asserted result set is:

| assertion | expected |
|---|---|
| `POST /v1/entities` | accepted 4, `commit_seq` 1, new_entities 4, entity_ids [1,2,3,4] |
| `POST /v1/relations` | accepted 4, `commit_seq` 2, new_relations 4, relation_ids [1,2,3,4] |
| `POST /v1/metrics` | accepted 64, series_created 16, series_touched 16, skipped_unknown_relations 0 |
| `GET /v1/stats` after ingest | entities 4, relations 4, versions 8, commit_seq 2, series 16 |
| AS OF t1 | 4 nodes / 4 edges, node ids [1,2,3,4], edge ids [1,2,3,4] |
| DURING [t0,t1) | 4 nodes / 4 edges, node ids [1,2,3,4], edge ids [1,2,3,4] |
| DIFF t0→t1 | summary all zero; no node or edge deltas |
| TRAVERSE api-7d9, `rps avg >= 130`, window [t0,t1) | count 2, nodes [1,4], edges [2], examined 2, truncated false; cache-1 (id 4) via edge 2 at depth 1, path [1,4] |
| TRAVERSE api-7d9, no filter | count 3, nodes [1,3,4], edges [1,2], examined 2, truncated false |
| PATH api-7d9 → db-1 at t1 | found true, hops 1, cost 1.0, nodes [1,3], edges [1] |

Note the units: `/v1/stats` reports **16 metric series** after ingest (4 relations × 4 metric names);
`sweep.json` has four *series blocks*, each carrying four metric arrays. `versions` is 8 (4 entities
+ 4 relations); metrics do not increment `commit_seq` (so it stays 2 after the third POST).

### Recorded run

Run on 2026-12-19 from this checkout (macOS arm64, release binary, fresh data directory,
`NC_RETENTION_DAYS=0`, `--no-workers`; Python 3.13.2 and a portable PowerShell 7.7.1 for the
PowerShell script). Both scripts printed their 58 `PASS` lines and exited 0:

```text
$ NC_RETENTION_DAYS=0 ./target/release/netchronicle serve --data-dir /tmp/nc-smoke-data --bind 127.0.0.1:64369 --no-workers &
$ BASE_URL=http://127.0.0.1:64369 examples/smoke.sh
NetChronicle API smoke test against http://127.0.0.1:64369
...
PASS 58/58 checks - sweep verified: 4 entities, 4 relations, 16 series, 64 metric points
$ echo $?
0

$ pwsh -File examples/smoke.ps1 -Base http://127.0.0.1:64369
NetChronicle API smoke test against http://127.0.0.1:64369
...
PASS 58/58 checks - sweep verified: 4 entities, 4 relations, 16 series, 64 metric points
$ echo $?
0
```

The two runs used separate fresh data directories. The failure paths were also checked: rerunning
against an already-seeded directory exits 1 with `data directory is not fresh ...`, and an
unreachable `/v1/health` times out (with `-TimeoutSeconds 1` / `TIMEOUT_SECONDS=1`) and exits 1 with
a start-server hint.

Timed from the repository root on fresh data: the bash script finished in about 0.4 s and the
PowerShell script in about 0.9 s (including pwsh startup). The health wait reported the server
ready immediately in both runs; it still polls for up to 30 s so a just-launched backend has time
to bind.

## Offline load-test comparison

`netchronicle analyze` seals two load-test runs and compares them. It works on files only and never
opens the database. Try it with synthetic data from the repository root:

```bash
cargo build
cargo run -p nc-analysis --example synthetic_runs -- /tmp/nc-runs
for run in baseline candidate; do
  ./target/debug/netchronicle analyze --store /tmp/nc-analysis import \
    --manifest /tmp/nc-runs/$run/manifest.json \
    --k6 /tmp/nc-runs/$run/k6.json \
    --prometheus /tmp/nc-runs/$run/prometheus.json
done
./target/debug/netchronicle analyze --store /tmp/nc-analysis compare \
  --workspace demo --app shop --baseline load-1.8.0 --candidate load-1.9.0
```

For your own runs, start from the generated `manifest.json` and note:

- **k6**: add `p(99)` to `summaryTrendStats`. `steady_state` is `whole_run` only when the summary
  covers nothing but the steady window; otherwise name its tag, e.g. `phase:steady`.
- **Prometheus**: save the `query_range` response of the raw Tempo counters
  `traces_service_graph_request_total`, `traces_service_graph_request_failed_total` and
  `traces_service_graph_request_server_seconds_bucket` for the steady window. `rate()` results and
  native histograms are rejected.
- Set `missing_failures_mean_zero` only if the failure counter was part of the export. Otherwise the
  error rate of calls without that counter stays unknown.
- Missing conditions or coverage lead to `insufficient_evidence`, never to a pass.
- `analyze rules` prints the default thresholds. They are starting points; tune them per pilot and
  change `version` when you do.

The same comparison is available over [HTTP](../docs/api.md#analysis-endpoints) and in the console under
**Release comparison**. Both use the `analysis` directory inside the server's data directory.

Other tools can write a `netchronicle.run-input/v1` file and use `analyze seal --input`.

## Smoke test layers

The API-only examples and the console's own gates cover different contracts; neither replaces the
other:

| entry | prerequisites | what it verifies |
|---|---|---|
| `examples/smoke.sh` or `examples/smoke.ps1` | a running engine (a bare server is enough) | 58 strict API assertions: one 4-entity sweep seed, AS OF / DURING / DIFF / TRAVERSE / PATH, stats; **no UI** |
| `cd frontend && ./scripts/smoke.sh` | backend + console binaries; starts a fresh real stack itself, 253 HTTP checks (260 with `NC_API_TOKEN`) | every console page, query pagination, validation, error envelopes, assets/theme, write → persistence, jobs, API reference |
| `cd frontend && ./scripts/e2e.sh` | Node/Playwright + Chrome; starts a fresh real stack | 49 Playwright tests (48 passed + 1 auth-only skip default; 47/47 auth specs 01–04) against the seeded console |
| `python3 frontend/scripts/seed-canonical.py --verify` | a running backend on a fresh data dir | seeds the console's canonical **2024** scenario (5 entities, 7 relations, 21 series, 372 points, 10 batches) |

The console does **not** use `examples/sweep.json`: its demo data is the canonical 2024 scenario
written by `frontend/scripts/seed-canonical.py` (or the Write studio button) and kept alive with
`NC_RETENTION_DAYS=0`. Use the console's smoke/e2e for UI regressions; `examples/smoke.*` is the
quick API-only check that needs no console. See [`frontend/README.md`](../frontend/README.md) for
the console start commands, pages and testing details.

## `sweep.json` payload shape

`sweep.json` is also the reference shape for a collector: three sections, three POSTs, in that
order. Entities and relations must exist before metrics can attach to them; samples for unknown
relations are reported through `skipped_unknown_relations` rather than silently dropped.

- `entities` — 4 `container` entities, all `valid_from: 1700000000000000`.
- `relations` — 4 `calls` relations (see the table above) at the same `valid_from`.
- `series` — 4 columnar series blocks, each with `start: 1700000000000000`, `step_us: 30000000`,
  and four metrics: `rps`, `latency_p99`, `error_count`, `request_count`.

## See also

- [`../website/README.md`](../website/README.md) — static docs website: positioning, start command
  and console entry.
- [`../frontend/README.md`](../frontend/README.md) — the full Topcoat console (the interactive UI).
- [`../docs/api.md`](../docs/api.md) — endpoint contracts, time units and window semantics.
