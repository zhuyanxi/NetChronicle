# Performance baseline and scale benchmark (NC-015)

Status: **NC-015 baseline recorded** (2026-12-18); **NC-016 optimisation completed** the same day — see [NC-016 optimisation results](#nc-016-optimisation-results-2026-12-18) for the post-change 3-run medians and console validation.

This page is the reference for "how fast is NetChronicle, at what scale, measured how".
The machine-readable report is [`docs/performance-baseline.json`](performance-baseline.json): it is
a real `--profile full` run of the benchmark that ships in this repository. The fixture, the
assertions and the checksums are deterministic, so a rerun on the same hardware must reproduce
every count and checksum (only timings and RSS move).

- **Harness**: `crates/nc-core/examples/bench.rs` (custom Rust example, `std::time::Instant`, RSS via
  `ps -o rss= -p <pid>` with a `/proc/self/status` fallback). No Criterion, no new dependencies.
- **Driver**: `scripts/bench.sh` — one command, release build, JSON report, summary table on stdout.
- **Profiles**: `smoke` (small, quick manual gate) and `full` (scale baseline).
- **Baseline**: full run on Apple M4 / macOS arm64 / rustc 1.99.1, recorded in
  [`performance-baseline.json`](performance-baseline.json). 116/116 sanity checks passed.

Short version of the full-profile numbers (single run, wall clock):

| What | Full fixture | Time |
|---|---|---:|
| Graph bulk ingest (10k entities + ~100k relations) | 1 entity commit, 10 relation commits | 120.7 ms |
| Version churn (90k entity + 18k relation versions) | 18 commits / 9 windows | 254.1 ms |
| WAL replay (close + reopen before checkpoint) | 218,050 versions, 10.56 MiB WAL | 112.4 ms |
| AS OF plain (last window, 10,050 nodes + 100,000 edges) | 110,050 rows | 106.3 ms |
| AS OF with metrics overlay (200 route edges) | 9 aggregate values per edge | 611.6 ms |
| DURING / DIFF | 110,050 rows / 12,100 deltas | 104.2 ms / 204.5 ms |
| TRAVERSE plain / metric | 1,433 nodes / 9 nodes | 3.4 ms / 12.4 ms |
| PATH hops / metric | 4 hops / 2 hops | 18.5 ms / 23.4 ms |
| Metrics range / aggregate / downsample | 100 series × 10 windows | 98.6 / 97.9 / 10.0 ms |
| Snapshot capture + save / checkpoint + reopen | 8.52 MB snapshot | 24.7 + 39.9 ms / 81.4 + 36.8 ms |
| Sampled RSS peak | includes harness copies | 593,664 KiB (579.8 MiB) |

`AS OF` with a metrics overlay is the hot path: it is ~3 ms per overlaid edge in the engine and,
through the HTTP API, ~9 s because the handler materialises the complete result set before paging
(see [Console scale validation](#console-scale-validation-nc-015-acceptance) and
[Worst paths](#worst-paths-grounded-in-code)). Everything else at this scale is 0.1–0.2 s or less.

---

## Environment and baseline provenance

| Item | Value |
|---|---|
| Date (UTC) | 2026-12-18T14:43:34Z (`generated_at_utc` in the JSON) |
| Repository revision | `cd446b70b839` (`fix: paginate query results deterministically and unify API errors`) |
| Working tree | `git_dirty_tracked: yes` — other NC tasks were in flight while this baseline was taken; the four NC-015 files were untracked/new |
| CPU | Apple M4, 10 logical CPUs, 16 GiB RAM |
| OS | macOS 27.2.1 (26B131), `Darwin 27.2.0 arm64` |
| Toolchain | `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)` |
| Build | workspace `[profile.release]`: `opt-level = 3`, `lto = "thin"`, `codegen-units = 4`, `panic = "abort"` |
| Command | `scripts/bench.sh --profile full --out docs/performance-baseline.json` |
| Engine config | `anchor_stride=8`, `change_ring=65536`, `compress_metrics=true`, `wal_sync=deferred`, no SQLite catalog (`Database::open(..., None)`) |
| Report | [`docs/performance-baseline.json`](performance-baseline.json) (32 KB, 35 measurements, 116 checks, 15 checksums) |

RSS figures are process-level samples (see [How measurements are taken](#how-measurements-are-taken)).
For orientation, the *release backend* serving the kept full fixture (`--no-workers`, after 6 metric
segment imports) sampled **246,496 KiB (240.7 MiB)** RSS, and the debug console process 19,136 KiB
(18.7 MiB).

---

## Exact commands

```bash
# Smoke gate: builds the release example and exercises every routine on the small fixture.
# Measured wall clock: 314 ms (benchmark phases 254 ms) + cargo release build check (~1 s warm).
./scripts/bench.sh --profile smoke

# Full baseline — refreshes the checked-in JSON report and prints the summary table.
./scripts/bench.sh --profile full --out docs/performance-baseline.json

# Equivalent direct invocation (what the script wraps; script also adds host/toolchain env).
cargo run --release -p nc-core --example bench -- --profile full --out docs/performance-baseline.json

# Keep a server-compatible data directory for the console validation below.
./scripts/bench.sh --profile full --keep-dir /tmp/nc-bench-data --out target/bench/full-keepdir.json
```

`scripts/bench.sh` accepts `--profile smoke|full` (default `smoke`), `--out PATH` (default
`target/bench/performance-<profile>.json`) and `--keep-dir PATH` (must not exist). The example also
accepts those flags directly. The script captures host/toolchain/git metadata into the report's
`environment` block (`NC_BENCH_*` variables); the example works without the script, with those
fields marked `unknown`.

Validation commands used when the harness was added:

```bash
bash -n scripts/bench.sh
cargo check -p nc-core --examples
rustfmt --edition 2021 crates/nc-core/examples/bench.rs
cargo clippy -p nc-core --examples -- -D warnings
./scripts/bench.sh --profile smoke
./scripts/bench.sh --profile full --out docs/performance-baseline.json
```

The benchmark is **not** part of `cargo test`. `full` is a manual, deliberate run; `smoke` is the
short gate and runs in the CI `benchmark-smoke` job (NC-019, `.github/workflows/ci.yml`).

---

## Profiles and deterministic fixture

Both profiles run the **same code path** and the same list of measurements; only the dimensions
differ. `smoke` is the small profile (1k entities, ~5k relations, 6 metric windows); `full` is the
scale baseline (10k entities, 100k relations, 10 metric windows).

| Dimension | smoke | full |
|---|---:|---:|
| Base entities (`svc`, keys `svc-00001`…) | 1,000 | 10,000 |
| Late entities added at window 4 | 10 | 50 |
| Total entities (last window) | 1,010 | 10,050 |
| Relations at last window | 5,000 | 100,000 |
| — monitored `routes_to` edges (have metrics) | 300 | 3,000 |
| — initial `calls` edges | 4,690 | 96,950 |
| — late `calls` edges | 10 | 50 |
| `calls` out-degree | 4 (+1 for first 690 nodes) | 9 (+1 for first 6,950 nodes) |
| Metric windows (30 s step) | 6 | 10 |
| Metrics per monitored edge | 3 (`rps`, `latency_p99`, `error_count`) | 3 |
| Metric series (route edges × 3) | 900 | 9,000 |
| Metric points | 5,400 | 90,000 |
| Entity version chains | 6 versions × 1,000 entities | 10 versions × 10,000 entities |
| Churned relation chains | 6 versions × 250 calls edges | 10 versions × 2,000 calls edges |
| Total graph versions / commits / anchors | 12,260 / 18 / 6,010 | 218,050 / 31 / 122,050 |
| WAL before checkpoint | 0.61 MiB | 10.56 MiB |
| Segments after flush / after GC | 6 / 2 | 10 / 6 |
| GC (cutoff `t4`) removes | 4 segments, 10,496 B | 4 segments, 91,082 B |
| Snapshot / checkpoint bytes | 474,216 | 8,515,790 (8.12 MiB) |
| Overlay edges materialised by `as_of?metrics=true` | 50 of 300 | 200 of 3,000 |
| TRAVERSE start / depths | id 10, plain 3 / metric 2 | id 10, plain 3 / metric 2 |
| Metric predicate (`avg(rps) >=`) | 145.0 | 165.0 |
| PATH hops `src → dst` (max depth) | 1 → 36 (16) | 1 → 36 (16) |
| PATH metric `src → dst` (max depth 8) | 1 → 11 | 1 → 11 |
| Range / aggregate / downsample series sampled | 50 / 50 / 10 | 100 / 100 / 10 |
| Identity micro-benchmark calls (entity / relation / find_series / series_of / adjacency) | 2000 / 1000 / 1000 / 50 / 200 | 10000 / 5000 / 5000 / 200 / 500 |
| RSS sampled peak | 40,656 KiB (39.7 MiB) | 593,664 KiB (579.8 MiB) |

### Fixture generation (all deterministic, no RNG dependency)

- **Time**: `STEP = 30_000_000` µs (30 s), `BASE = 1_700_000_000_000_000` µs
  (2023-11-14T22:13:20Z), `t(w) = BASE + w * STEP` for window `w = 0..W`. Queries use
  `t(W-1)` as "last window" and `t(W)` as the exclusive window end.
- **Ids**: the engine's dense allocator is 1-based, so entity ids are `1..=total_entities` and
  relation ids `1..=total_relations`. Entity kind `svc`, key `svc-{id:05}`. Relation types
  `routes_to` (monitored) and `calls`.
- **Routes** (relation ids `1..=route_edges`): `route_nodes = route_edges / 3`;
  for `i in 0..route_nodes` and offsets `[1, 2, 5]`, an edge from `i+1` to `((i+off) % route_nodes)+1`.
- **Calls** (next `calls_initial` relation ids): for node index `i in 0..base_entities`, out-degree
  `calls_out_degree + (i < extra_calls)`; targets come from a SplitMix64-style `mix_target(i, attempt,
  base_entities)` hash, probing `attempt = 0, 1, …` and skipping self/duplicate targets. Insertion
  order is node ascending, then target probe order. The first `churned_relations` calls edges are
  the churn subset.
- **Late additions** at window 4: entity id `base_entities + 1 + i` (props `zone`, `restarts`,
  `state`) plus a `calls` edge to `(i % base_entities) + 1`.
- **Entity versions**: window 0 creates all base entities; each window `1..W` appends one version
  for every base entity (`zone` stable, `restarts = w`, `state` at `w % 3 == 0`). This gives every
  base entity a `W`-long chain.
- **Relation churn**: each window `1..W` appends one version to the first `churned_relations` calls
  edges (`gen = w`, `rate = 1 + (w % 4)/4`); other relations keep the single initial empty-props
  version. This is the "subset gets extra versions" chain shape.
- **Metrics**: for window `w`, route index `i` (relation id `i+1`):
  `rps = 100 + (i % 50) + 10*w`; `latency_p99 = 5 + (i % 20) + 0.5*w`;
  `error_count = 1.0` when `(i + w) % 7 == 0` else `0.0`. Samples are ingested for all route edges
  and then flushed once per window → **one zstd segment per window**. Series allocation order is
  route edge ascending × metric order, so route index `i`'s `rps` series id is `3*i + 1`.
- **Checksums**: FNV-1a 64-bit over deterministic fixture/result content. `sanity.checksums` has 15
  entries (topology, metrics, each query routine, snapshot logical content). They must be identical
  across runs of the same profile. `snapshot.logical` sorts ids first: the raw `.ncs` bytes are
  *not* byte-stable across processes because chains serialise in `HashMap` iteration order.
- **Predicate**: `MetricPredicate { metric: "rps", agg: Avg, op: Gte, value: 100 + 10*mean_window +
  20 }` → 145.0 (smoke) / 165.0 (full). The start vertex (`id 10`) has route edges whose `avg(rps)`
  straddle the threshold, so the walk filters some branches rather than trivially accepting all.

### Coverage map (NC-015 work items → measurement ids)

| NC-015 work item | Measurements |
|---|---|
| Graph bulk ingest | `build.ingest_entities`, `build.ingest_relations` |
| Version churn | `build.version_churn_entities`, `build.version_churn_relations`, `build.add_late_*` |
| WAL replay (reopen **before** checkpoint) | `reopen.wal_replay` |
| Snapshot capture / save / load | `snapshot.capture`, `snapshot.encode`, `snapshot.decode`, `snapshot.save`, `snapshot.load` |
| Checkpoint (+ reopen) | `checkpoint.write`, `reopen.after_checkpoint` |
| AS OF (plain) | `query.as_of_plain_early`, `query.as_of_plain_late` |
| AS OF (metrics overlay) | `query.as_of_metrics_overlay` |
| DURING | `query.during` |
| DIFF | `query.diff` |
| TRAVERSE (plain / metric) | `query.traverse_plain`, `query.traverse_metric` |
| PATH (hops / metric) | `query.path_hops`, `query.path_metric` |
| Metrics ingest / flush | `build.metrics_ingest`, `build.metrics_flush` |
| range / aggregate / downsample | `metrics.range`, `metrics.aggregate`, `metrics.downsample` |
| GC | `metrics.gc` |
| Worst-path quantification | `identity.entity_id`, `identity.relation_id`, `identity.find_series`, `identity.series_of`, `identity.adjacency` |

`phases.build_fixture_ms` = sum of the `build.*` measurements only (topology plan + graph ingest +
churn + late additions + metric ingest/flush). It excludes deterministic event construction, WAL
replay and every query, and is reported separately so query numbers are not inflated by setup.

---

## How measurements are taken

- **Single-run wall clock**, `std::time::Instant`, no warmup and no statistical sampling. Each
  routine is one timed call; micro-benchmarks loop the stated operation count. The numbers are a
  reproducible baseline, not confidence intervals. Expect ~±10–20% run-to-run noise on this
  machine (observed: full total measured 2.33–2.47 s across the runs of this session; smoke total
  measured 0.23–0.26 s). Treat small differences as noise.
- **Timed region** is only the engine/API call (or the stated batch loop). Result verification,
  checksums and assertion text are computed *after* the timer stops. Event-vector construction is
  also outside the timer.
- **Counts are asserted**, not just logged: the run fails (exit 1, `sanity.passed=false`) if any of
  the 116 checks disagree. Examples: AS OF late = 10,050 nodes + 100,000 edges; DURING window
  `[t4, t10)` = 10,050 + 100,000; DIFF = nodes `+50/-0/~10000`, edges `+50/-0/~2000`; TRAVERSE
  plain = 1,433 nodes / 1,557 adjacency entries examined (checked against an independent reference
  BFS over the generated topology); TRAVERSE metric = 9 nodes / 12 examined; PATH hops = 4 hops
  (path equals the reference Dijkstra result); PATH metric = 2 hops, cost 309.0, nodes
  `[1, 6, 11]`, edges `[3, 18]`; aggregate count = 10 for every series; GC removes 4 segments.
- **RSS** is sampled at 13 phase boundaries with `ps -o rss= -p <pid>` (fallback
  `/proc/self/status` → `VmRSS`). `rss_sampled_peak_kib` is the largest of those samples — not a
  high-water mark. It includes benchmark-harness copies (the captured `GraphSnapshot`, reference
  adjacency lists) and allocator retention, so treat it as a process-level upper bound rather than
  the engine's steady-state footprint. Individual samples are in `memory.rss_samples`.
- **WAL replay** is measured by closing the database and calling `Database::open` again before any
  checkpoint exists (the WAL holds all 31 graph commits). `reopen.after_checkpoint` is the same
  call after a snapshot checkpoint, where the WAL is empty.
- **Catalog-less engine**: the benchmark is an `nc-core` example, so it opens the database with
  `catalog = None` (no SQLite). Metric timings use the handle that ingested the metrics. After the
  WAL-replay reopen the metric segment files are left untouched on disk but the in-memory metric
  store is empty; `reopen_metrics` records that (it is expected, not a failure). See
  [Console scale validation](#console-scale-validation-nc-015-acceptance) for the server-backed
  path with a real catalog.
- **Metric series are on the monitored `routes_to` subgraph** (3,000 of 100,000 relations in
  full, 3 series each). Giving every relation series would multiply the known
  O(edges × series × windows) overlay path far beyond a practical single run. The overlay
  measurement materialises 200 of the 3,000 monitored edges (`limit = 10,250` includes all 10,050
  nodes first); the HTTP amplification of overlaying the **full** result set is measured separately
  in the console validation.
- **GC** runs after the metric reads: cutoff `t4` removes segments whose end is `< t4`, i.e.
  windows 0–3, and verifies that series 1 now returns 6 points starting at `t4`.
- **Snapshot bytes**: `snapshot.save` = encode + header (8 B magic + 8 B length) + 4 B CRC, written
  atomically with fsync (hence 8,515,790 B = 8,515,770 B payload + 20 B). `checkpoint.write`
  includes capture + save + WAL truncate.

---

## Measured baseline — full profile

One run, `docs/performance-baseline.json` (2026-12-18, Apple M4 / macOS arm64 / rustc 1.99.1).
`ops` and `unit` describe the full profile; the last column repeats the **same routine on the
smoke fixture** for scale comparison (its operation counts are smaller — see the profile table).

| Measurement | full ops | unit | full ms | smoke ms |
|---|---:|---|---:|---:|
| `build.plan_topology` | 100,000 | edges generated | 1.64 | 0.08 |
| `build.ingest_entities` | 10,000 | entity events (1 commit) | 15.99 | 1.72 |
| `build.ingest_relations` | 99,950 | relation events (10 commits) | 104.73 | 7.30 |
| `build.version_churn_entities` | 90,000 | entity versions (9 commits) | 209.38 | 8.27 |
| `build.version_churn_relations` | 18,000 | relation versions (9 commits) | 44.73 | 2.25 |
| `build.add_late_entities` | 50 | entity events | 1.50 | 0.08 |
| `build.add_late_edges` | 50 | relation events | 1.35 | 0.09 |
| `build.metrics_ingest` | 90,000 | samples (10 windows) | 13.05 | 0.94 |
| `build.metrics_flush` | 10 | flushes (1 segment each) | 195.17 | 101.44 |
| `reopen.wal_replay` | 218,050 | graph versions replayed | 112.40 | 11.95 |
| `query.as_of_plain_early` | 109,950 | rows @ window 2 | 134.38 | 5.58 |
| `query.as_of_plain_late` | 110,050 | rows @ window 9/5 | 106.26 | 8.49 |
| `query.as_of_metrics_overlay` | 200 | overlaid edges | 611.55 | 28.07 |
| `query.during` | 110,050 | rows `[t4, tW)` | 104.15 | 5.31 |
| `query.diff` | 12,100 | node+edge deltas | 204.54 | 7.16 |
| `query.traverse_plain` | 1,433 | nodes visited | 3.38 | 0.32 |
| `query.traverse_metric` | 9 | nodes visited | 12.41 | 1.88 |
| `query.path_hops` | 4 | hops | 18.52 | 6.65 |
| `query.path_metric` | 2 | hops | 23.43 | 3.50 |
| `identity.entity_id` | 10,000 | lookups | 0.91 | 0.19 |
| `identity.relation_id` | 5,000 | lookups | 0.27 | 0.06 |
| `identity.find_series` | 5,000 | lookups | 0.13 | 0.02 |
| `identity.series_of` | 200 | calls | 1.82 | 0.05 |
| `identity.adjacency` | 500 | calls | 4.53 | 0.18 |
| `metrics.range` | 1,000 | points (100 series) | 98.57 | 7.48 |
| `metrics.aggregate` | 100 | aggregates | 97.93 | 7.21 |
| `metrics.downsample` | 50 | buckets (10 series) | 9.96 | 1.39 |
| `metrics.gc` | 4 | segments removed | 0.74 | 0.28 |
| `snapshot.capture` | 110,050 | chains | 24.70 | 0.89 |
| `snapshot.encode` | 8,515,770 | bytes | 7.16 | 0.27 |
| `snapshot.decode` | 8,515,770 | bytes | 17.47 | 0.96 |
| `snapshot.save` | 8,515,790 | bytes | 39.92 | 9.38 |
| `snapshot.load` | 8,515,790 | bytes | 17.79 | 1.00 |
| `checkpoint.write` | 8,515,790 | bytes | 81.43 | 17.58 |
| `reopen.after_checkpoint` | 218,050 | versions loaded | 36.83 | 5.56 |

Derived per-operation costs (full profile):

| Cost | Value |
|---|---:|
| Relation bulk ingest | 1.05 µs/event |
| Entity version churn | 2.33 µs/version |
| Relation version churn | 2.49 µs/version |
| WAL replay throughput | 0.52 µs/version (10.56 MiB → 112.4 ms) |
| AS OF plain | ~1.0 µs/row (110,050 rows in 106 ms) |
| AS OF metrics overlay | 3.06 ms/edge (9 aggregate entries/edge) |
| `entity_id` / `relation_id` / `find_series` | 91 ns / 54 ns / 26 ns per lookup |
| `series_of` at 9,000 series | 9.1 µs/call |
| `adjacency` at 10k nodes / 100k relations | 9.1 µs/call (avg 13 entries returned) |
| `range` / `aggregate` per series (10 windows) | 0.99 ms / 0.98 ms |
| Metric flush per window | 19.5 ms (10 segments, 227,786 B on disk) |
| Snapshot capture / encode / decode | 24.7 / 7.2 / 17.5 ms for 8.52 MB |
| Checkpoint (capture + save + WAL truncate, incl. fsync) | 81.4 ms |
| Reopen: WAL replay vs snapshot | 112.4 ms vs 36.8 ms |

Phase totals from the same report: `build_fixture_ms` **587.55**, `query_ms` **1,218.61**,
`metrics_query_ms` **207.20**, `identity_ms` **7.66**, `snapshot_ms` **107.05**,
`checkpoint_ms` **81.43**, `reopen_ms` **149.22**, `total_measured_ms` **2,358.72**,
`benchmark_wall_ms` **2,713.74**. (`benchmark_wall_ms` is the whole binary after opening the
fixture dir; the wall time of `scripts/bench.sh` including the cargo check was ~7 s.) Smoke: total
measured **253.58 ms**, benchmark wall **313.99 ms**, build fixture **122.17 ms**, RSS peak
**40,656 KiB**.

### RSS samples (full profile, `memory.rss_samples`, KiB)

| Phase | RSS (KiB) |
|---|---:|
| start | 4,512 |
| after_open | 4,800 |
| after_initial_entities | 39,776 |
| after_initial_relations | 113,632 |
| after_graph_build | 213,520 |
| after_wal_replay_reopen | 320,192 |
| after_metrics_ingest | 327,968 |
| after_queries | 384,784 |
| after_identity | 384,784 |
| after_metric_queries | 384,816 |
| after_snapshot | 519,392 |
| before_checkpoint_reopen | 579,392 |
| after_checkpoint_reopen | 593,664 (peak) |

Peak = **593,664 KiB (579.8 MiB)**. The jumps after `after_graph_build` (the WAL-replay reopen keeps
old allocator pages mapped), after `after_snapshot` (+135 MiB: `GraphSnapshot::capture` clones every
chain) and at the end make this a process-level upper bound. See
[How measurements are taken](#how-measurements-are-taken).

### Sanity and checksums

`sanity.passed = true`: **116/116** checks; 15 FNV-1a checksums. Every checksum has been observed
identical across repeated runs of the same profile. The values for this baseline:

| Checksum | Value |
|---|---|
| `fixture.topology` | `3384e2a459ef3119` |
| `fixture.metrics` | `74a22aaae87c390c` |
| `query.as_of_plain_early` | `2f127330c42a74a0` |
| `query.as_of_plain_late` | `cb9763350a6df4c0` |
| `query.as_of_metrics_overlay` | `0f6173bc137e75d5` |
| `query.during` | `3aa0aadda6262761` |
| `query.diff` | `629194ab57e71180` |
| `query.traverse_plain` | `6047744d5067d7d4` |
| `query.traverse_metric` | `df7d01c2986c89fe` |
| `query.path_hops` | `848f9070de1b379a` |
| `query.path_metric` | `0ac23f410c418dd9` |
| `metrics.range` | `29c8aaea08b2106d` |
| `metrics.aggregate` | `3fa061838529ea45` |
| `metrics.downsample` | `220958ea571181c6` |
| `snapshot.logical` | `8359dd67b388526a` |

A rerun is expected to reproduce all 116 `checks[].expected`/`actual` pairs and these 15 values; a
checksum mismatch means the fixture or result semantics changed and the baseline must be
re-baselined deliberately.

---

## Smoke gate

`./scripts/bench.sh --profile smoke` — the small fixture. It exercises **all** routines (same
measurement ids, same checks, 116/116 in ~0.25 s measured) and is the intended quick
manual/CI gate. The last run measured **313.99 ms** benchmark wall, **253.58 ms** total measured,
**40,656 KiB** RSS peak, with the same 15 checksums as any other smoke run (not the full-profile
values). Smoke timings are in the right-hand column of the full table above and in
`target/bench/performance-smoke.json` after a run; smoke is not the checked-in baseline.

---

## Console scale validation (NC-015 acceptance)

Acceptance says: on the scale fixture the console key pages (`/`, `/graph`, `/traverse`, `/path`,
`/metrics`) must load and not time out. This was done against the **full** fixture, after GC
(windows 0–3 removed, windows 4–9 remain; metric windows in the URLs below therefore start at
`t4`). It uses the kept data dir and the real HTTP server, so the SQLite catalog path is included.

### Recipe (what was run)

```bash
# 1. Build the full fixture and keep a server-compatible data dir (engine = PATH/engine).
./scripts/bench.sh --profile full --keep-dir /tmp/nc-bench-data --out target/bench/full-keepdir.json

# 2. Build + start the release backend (single writer; --no-workers; retention off).
cargo build --release --bin netchronicle
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve \
  --data-dir /tmp/nc-bench-data --bind 127.0.0.1:18100 --no-workers > /tmp/nc-bench-log/backend.log 2>&1 &

# 3. Build the console (scripts convention = debug + asset bundle) and start it.
(cd frontend && ./scripts/bundle.sh)
HOST=127.0.0.1 PORT=18150 NC_API_URL=http://127.0.0.1:18100 \
  ./frontend/target/debug/netchronicle-console > /tmp/nc-bench-log/console.log 2>&1 &

# 4. Hit the pages (1 warm-up + 3 measured requests each, curl max-time 40 s).
#    See the URL list below. Stop both processes and remove /tmp/nc-bench-data when done.
```

`--keep-dir` is special-cased: the benchmark itself has no SQLite catalog, so after all timings it
writes crash-recovery-style `<segment>.ncm.sidecar` files for the remaining metric segments
(`recovery_sidecars: 6`). The catalog-backed server then imports them through its normal startup
reconciliation — observed in `/v1/health`:
`metrics_reconciliation: {healthy:true, scanned_files:6, valid_segments:6, imported_orphans:6,
sidecars_recovered:6, issues:[]}`, and in the log:
`entities=10050 relations=100000 series=9000`, `snapshot_seq=31`. This is a validation aid only; it
does not change the timed benchmark.

### URLs and parameters

Time constants: `t0=1700000000000000` (window 0), `t1=1700000030000000`, `t4=1700000120000000`,
`t9=1700000270000000` (last window), `t10=1700000300000000` (exclusive end).

```text
/                                             overview: health, stats, jobs, changes, as_of (≤ 5 server calls)
/graph                                        default: as-of now, limit 1000
/graph?mode=as-of&t=$t9&limit=1000
/graph?mode=as-of&t=$t9&limit=10250&metrics=true&mfrom=$t0&mto=$t10     # all nodes + 200 edges, overlay
/graph?mode=diff&t1=$t1&t2=$t9&limit=1000     # diff + as_of(t1) + as_of(t2) = 3 calls
/traverse?start=svc:svc-00010&at=$t9&wfrom=$t0&wto=$t10&max_depth=2&direction=out&rel_types=routes_to&metric=rps&agg=avg&op=gte&value=165&limit=1000
/traverse?start=svc:svc-00010&at=$t9&max_depth=2&direction=out&limit=1000
/path?src=svc:svc-00001&dst=svc:svc-00011&at=$t9&wfrom=$t0&wto=$t10&max_depth=8&direction=out&rel_types=routes_to&weight=metric&metric=rps&agg=avg
/path?src=svc:svc-00001&dst=svc:svc-00036&at=$t9&max_depth=16&direction=out&rel_types=calls&weight=hops
/metrics                                    picker: as_of limit=100000 (all nodes + 100k edges)
/metrics?id=1&name=rps&from=$t4&to=$t10     route relation id 1, rps, post-GC window
```

### Page latency (curl, HTTP status always 200)

3 requests after 1 warm-up, `curl --max-time 40 -w '%{http_code} %{time_total}'`; console debug
build, release backend, data in OS page cache. "Page bytes" is the HTML response size.

| Page | median | min–max (s) | HTTP | page bytes |
|---|---:|---:|---|---:|
| `/` overview | 0.155 s | 0.138–0.167 | 200 | 19,873 |
| `/graph` default | 0.166 s | 0.159–0.170 | 200 | 1,244,693 |
| `/graph` as-of limit 1000 | 0.156 s | 0.153–0.168 | 200 | 1,223,870 |
| `/graph` as-of + metrics overlay (limit 10250) | **9.308 s** | 9.254–9.628 | 200 | 12,198,852 |
| `/graph` diff | 0.223 s | 0.196–0.227 | 200 | 1,078,694 |
| `/traverse` metric | 0.807 s | 0.804–0.844 | 200 | 48,492 |
| `/traverse` plain | 0.859 s | 0.829–0.912 | 200 | 371,658 |
| `/path` metric | 0.867 s | 0.846–0.902 | 200 | 29,381 |
| `/path` hops | 0.846 s | 0.797–0.850 | 200 | 32,395 |
| `/metrics` picker (no id) | 1.894 s | 1.818–1.922 | 200 | 54,079,247 |
| `/metrics?id=1&name=rps&from=t4&to=t10` | 0.006 s | 0.005–0.006 | 200 | 26,581 |

Backend calls with the same parameters (direct `curl` to `:18100`, median of 3):

| Backend call | median |
|---|---:|
| `GET /v1/health`, `GET /v1/stats` | 0.003 s |
| `GET /v1/graph/as-of?t=t9&limit=1000` | 0.138 s |
| `GET /v1/graph/as-of?t=t9&limit=10250&metrics=true&from=t0&to=t10` | **9.064 s** |
| `GET /v1/graph/as-of?t=t9&limit=100000` (picker) | 0.211 s |
| `GET /v1/graph/diff?t1=t1&t2=t9` | 0.200 s |
| `POST /v1/query/traverse` (metric fixture) | 0.008 s |
| `POST /v1/query/path` (metric weight) | 0.015 s |
| `POST /v1/query/path` (hops) | 0.023 s |
| `GET /v1/relations/1/metrics?name=rps&from=t4&to=t10` | 0.002 s |

### Correctness on the scale fixture

- `GET /v1/graph/as-of?...limit=10250&metrics=true` → `node_count=10050`, `edge_count=200`,
  `total_nodes=10050`, `total_edges=100000`, `truncated=true`; first edge id 1 carries 9 metric
  keys (`rps.avg|max|p99`, `latency_p99.*`, `error_count.*`).
- `POST /v1/query/traverse` metric → 9 nodes, 8 edges, `examined=12`, `truncated=false` (matches
  the engine benchmark assertion).
- `POST /v1/query/path` metric → `found=true`, `hops=2`, `cost=349.0`, nodes `[1,6,11]`, edges
  `[3,18]`. Cost is 349 post-GC (windows 4–9) vs 309 pre-GC in the benchmark table above; both are
  the fixture formula over the windows that remain.
- `POST /v1/query/path` hops → `found=true`, `hops=4`, nodes `[1,3445,9007,4809,36]`, edges
  `[3006,37441,91005,51081]`.
- `GET /v1/relations/1/metrics` post-GC → 6 points (140,150,…,190), summary `avg=165, count=6`.
- `/v1/health` → `status=ok`, `commit_seq=31`, `metrics_ok=true`, reconciliation healthy;
  `/v1/stats` → graph 10,050 entities / 100,000 relations / 218,050 versions / 122,050 anchors /
  commit 31; metrics 9,000 series / 6 segments / 136,704 bytes / 0 buffered.
- No error panel, timeout text or non-200 response in any of the 11 page probes.

### Verdict and the one risk this exposed

**Pass**: every key console page returned HTTP 200 and loaded well inside the console's 15 s
`ApiClient` timeout (`frontend/src/client/mod.rs:142`); no page timed out. The slowest is the
`/graph` **metrics-overlay** page at **9.31 s** — 62% of the client budget.

That 9.3 s is not rendering. The same request directly to the backend takes **9.06 s**, while the
engine-level overlay for 200 edges is **611.55 ms** in the baseline. The gap is an amplification in
the HTTP handler: `get_as_of` reads the *complete* deterministic result set
(`usize::MAX` at `crates/nc-server/src/api/query.rs:228`) so it can paginate and report exact
totals, and only afterwards slices the page (`:235`). With `metrics=true` the engine therefore runs
`metric_snapshot` for **all 100,000 edges** (3,000 routes × 3 series = 9,000 aggregates across 6
segments) even though the requested page is 200 edges. Extrapolating the 200-edge engine time
(3.06 ms/edge) over 3,000 routes gives ~9.2 s, matching the observed 9.06 s. If the overlay were
computed only for the returned page, the page would cost roughly the 0.6 s measured partial + page
render.

Also note the `/metrics` picker: 1.89 s but **54 MB of HTML** (it renders all 100,000 edges; the
backend `as_of` call itself is only 0.21 s). Not a timeout, but a memory/bandwidth risk worth a
follow-up.

Both are inputs to NC-016 (overlay only for returned page) and NC-021 (configurable client
timeouts / pagination). They are **not** fixed here: NC-015 changes no production code.

The validation was run from the debug console build produced by the frontend scripts convention
(`frontend/scripts/bundle.sh`); the 9.06 s backend call dominates the 9.31 s page, so a release
console would not remove the timeout risk, only shave page-render time. The kept data directory
(`/tmp/nc-bench-data`, ~10 MB) and temporary log directory were removed after validation, and the
backend/console processes were stopped; recreate them with the `--keep-dir` command above at any
time.

---

## Worst paths grounded in code

> These are the NC-015 baseline measurements and root-cause analysis that drove NC-016. The
> fixes and post-change numbers are in [NC-016 optimisation results](#nc-016-optimisation-results-2026-12-18);
> figures such as the 9.06 s overlay below are the pre-optimisation state.

Line numbers are against revision `cd446b70b839`. The benchmark numbers are from the full profile
above unless stated otherwise.

### 1. `adjacency()` scans every adjacency bucket, per hop

`crates/nc-core/src/graph/store.rs:1259-1292`. `adjacency()` loops over **all** `out_adj` keys and
**all** `in_adj` keys and filters `k.0 == id` (`:1267`, `:1280`). The maps are keyed by `(node,
rel_type)`, so cost is O(number of (node,type) buckets), not O(degree); the `in_adj` loop runs even
when the direction is `Out`. It is called for every expanded node in TRAVERSE
(`query/engine.rs:750`) and for every popped state in PATH (`query/engine.rs:977`).

- Full fixture: 10,000 nodes / 100,000 relations → ~11,000 out buckets + ~11,000 in buckets.
- `identity.adjacency`: 500 calls → 4.53 ms = **9.1 µs/call**, with only ~13 entries returned.
- `query.traverse_plain` (1,433 nodes, 1,557 entries examined) = 3.38 ms; `query.path_hops`
  (4 hops) = 18.52 ms; `query.path_metric` = 23.43 ms.
- NC-016 target: add a node→type secondary index (or `HashMap<node, ...>`); adjacency
  **≤ 1 µs/call (≥ 9×)**, `traverse_plain` ≤ 1.0 ms, `path_hops` ≤ 5.0 ms.

### 2. identity lookups scan the interner names linearly

`entity_id` (`graph/store.rs:1154-1166`) and `relation_id` (`:1168-1181`) find the kind / relation
type by `g.interner.iter().find(...)` and then do a hash lookup. `find_series`
(`metrics/store.rs:373-382`) does the same for metric names. The interner only holds *symbols*
(here 3 names), not entities, so this is cheap today; it grows with the number of kinds, relation
types and metric names (a real deployment may have many metric names).

- Full: `entity_id` 0.91 ms / 10,000 = **91 ns/op**; `relation_id` 0.27 ms / 5,000 = **54 ns/op**;
  `find_series` 0.13 ms / 5,000 = **26 ns/op** (mostly read-lock + hash lookup, not the scan).
- NC-016 target: keep a symbol→id map (or pre-resolved id); make lookup O(1) in symbol count,
  absolute latency ≤ current values (no regression), and avoid the per-call scan.

### 3. `series_of()` scans all series, once per overlaid edge

`metrics/store.rs:415-426` iterates `g.series.values()` and filters by owner. `as_of(...,
with_metrics=true)` walks the result edges and calls `metric_snapshot` for each
(`query/engine.rs:397-401` → `:406-419`); `metric_snapshot` calls `series_of(owner)` (`:410`) and
then `aggregate` once per matching series (`:412`). TRAVERSE metric predicates and metric PATH hit
`find_series` + `aggregate` per examined edge (`:807-820`, `:823+`).

- Full: 9,000 series. `identity.series_of`: 200 calls → 1.82 ms = **9.1 µs/call** (O(series)).
- `query.as_of_metrics_overlay` (200 edges) = **611.55 ms** = 3.06 ms/edge; 3 series × 200 edges →
  600 aggregates. The HTTP handler multiplies this by all 100,000 edges → 9.06 s (see #5).
- NC-016 target: owner→series index and metric-name→id map; `series_of` **≤ 0.20 ms for 200 calls
  (≥ 9×)**; engine overlay for 200 edges **≤ 100 ms (≥ 6×)**; overlay for the full 3,000-edge
  monitored set through the API **≤ 1.0 s**.

### 4. `aggregate`/`range` re-read and re-decompress a whole segment per series

`metrics/store.rs:901-946` (`range`) merges every covering segment plus buffers; `aggregate`
(`:948-952`) is just `range(...)` then `Aggregate::of`; `downsample` (`:954+`) also calls `range`.
For every covering segment, `segment::read_series` (`metrics/segment.rs:328-348`) calls
`read_header` → `parse_file` (`:181-...`), which reads the whole file, verifies its CRC and, when
compressed, runs `zstd::decode_all` on the **entire** segment body (`segment.rs:225`), then
linear-scans every series block until the requested id.

- Full: 10 segments (one per window), 227,786 B on disk; each series covers all 10.
- `metrics.range` (100 series × 10 windows) = 98.57 ms → **0.99 ms/series**.
  `metrics.aggregate` (100 series) = 97.93 ms → **0.98 ms/aggregate** (~98 µs per segment read).
  `metrics.downsample` (10 series) = 9.96 ms. This is the dominant cost in the overlay and in
  metric-weighted TRAVERSE/PATH.
- NC-016 target: per-series block index / lazy decompression or a decoded cache; single-series
  range/aggregate **≤ 200 µs (≥ 5×)** at the full fixture; this in turn supports the overlay target.

### 5. HTTP `as_of`/`during` compute the complete result set before paginating

`crates/nc-server/src/api/query.rs:216-236`: the handler calls `engine.as_of(..., usize::MAX,
with_metrics)` (`:228`) and only then slices via `page_rows` (`:235`). `during` does the same
(`:294`). For plain reads that is "just" a full scan (as_of limit 1000: 0.138 s; limit 100000:
0.211 s). With `metrics=true` it makes the overlay cost proportional to the **whole graph**, not
the page.

- Console validation: `/graph` overlay page **9.31 s** (page) = **9.06 s** (backend) vs **0.61 s**
  engine work for the 200 returned edges. `/graph` page has a 15 s client timeout
  (`frontend/src/client/mod.rs:142`).
- NC-016 target: apply `limit` before the metrics overlay (or make overlay lazy for the page);
  `/v1/graph/as-of?metrics=true&limit=10250` **≤ 1.0 s**, console overlaid graph page **≤ 2.0 s**.
  If that cannot be met, NC-021's configurable timeout / console pagination is the fallback.
- DURING/DIFF also pass `usize::MAX`; today they are 0.10–0.20 s, but the same pattern means their
  cost is O(all chains) irrespective of the requested page.

### 6. AS OF / DURING / DIFF scan every version chain

`query/engine.rs`: AS OF loops all entities and relations (`:341`, `:361`); DURING builds
`live` present-intervals for every entity and scans every relation chain (`:468-505`); DIFF scans
both instants (`:577`, `:623`). Cost is O(entities + relations + versions reached from an anchor),
not O(result). `anchor_stride = 8` bounds reconstruction to ≤ 8 versions per chain.

- Full: 218,050 versions / 122,050 anchors; 10,050 entities, 100,000 relations.
- `as_of_plain_late` 106.26 ms (110,050 rows), `as_of_plain_early` 134.38 ms, `during` 104.15 ms,
  `diff` 204.54 ms (12,100 deltas across 110,050 chains).
- NC-016 target: do not regress these when adding indexes — **≤ 1.1× baseline** each (as_of ≤ 117
  ms, during ≤ 115 ms, diff ≤ 225 ms). A per-entity interval index is optional until the benchmark
  shows it is needed.

### 7. Snapshot encode/decode is single-threaded and hash-order dependent

`GraphSnapshot::capture` (`graph/snapshot.rs:135-166`) clones all chains; `encode`/`decode`
(`:220`, `:257`) walk every chain; `save`/`load` (`:327`, `:379`) add fsync / CRC. Full:
capture 24.70 ms, encode 7.16 ms, decode 17.47 ms, save 39.92 ms, load 17.79 ms, checkpoint 81.43
ms; reopen from snapshot 36.83 ms vs 112.40 ms WAL replay. Not the bottleneck at this scale.
Note the encoded buffer is not byte-stable across processes (HashMap iteration order) — hence the
logical checksum; sort ids before encoding only if byte-stable snapshots become a requirement.
NC-016 target: **≤ 1.2×** these numbers; WAL replay ≤ 135 ms, checkpoint ≤ 98 ms.

---

## Proposed NC-016 quantitative targets

These are proposals, not enforced gates yet. The baseline column is this checked-in single run.
Because timings are single-run and noisy (±10–20%), **run the baseline and the candidate 3 times
on the same machine and compare medians**, and first require `sanity.passed` + all 15 checksums to
match (semantics unchanged). A target is met when the median improves by the stated factor and no
correctness check/checksum changes.

| Scenario (full fixture) | NC-015 baseline | NC-016 target | Measurement |
|---|---:|---:|---|
| `identity.adjacency` per call | 9.1 µs | **≤ 1.0 µs** (≥ 9×) | `identity.adjacency` / 500 calls |
| `query.traverse_plain` | 3.38 ms | **≤ 1.0 ms** (≥ 3×) | same query/start/depth |
| `query.traverse_metric` | 12.41 ms | **≤ 3.0 ms** (≥ 4×) | same query/start/depth/predicate |
| `query.path_hops` | 18.52 ms | **≤ 5.0 ms** (≥ 3.5×) | same src/dst/max_depth |
| `query.path_metric` | 23.43 ms | **≤ 5.0 ms** (≥ 4.5×) | same src/dst/window/weight |
| `query.as_of_metrics_overlay` (200 edges) | 611.55 ms | **≤ 100 ms** (≥ 6×) | same limit/rel_types/window |
| `identity.series_of` (200 calls) | 1.82 ms | **≤ 0.20 ms** (≥ 9×) | 200 calls on 9,000 series |
| `metrics.range` (100 series, 10 windows) | 98.57 ms | **≤ 20 ms** (≥ 4.8×) | same series selection |
| `metrics.aggregate` (100 series) | 97.93 ms | **≤ 20 ms** (≥ 4.8×) | same series selection |
| `metrics.downsample` (10 series) | 9.96 ms | **≤ 3 ms** (≥ 3×) | same step/window |
| HTTP `as_of` with metrics, full set, page limit 10250 | 9.06 s | **≤ 1.0 s** | console-check curl |
| Console `/graph` metrics-overlay page | 9.31 s | **≤ 2.0 s** | same URL, 3-request median |
| `query.as_of_plain_late` | 106.26 ms | **≤ 117 ms** (≤ 1.1×) | no regression |
| `query.during` | 104.15 ms | **≤ 115 ms** (≤ 1.1×) | no regression |
| `query.diff` | 204.54 ms | **≤ 225 ms** (≤ 1.1×) | no regression |
| `reopen.wal_replay` | 112.40 ms | **≤ 135 ms** (≤ 1.2×) | 218,050 versions |
| `snapshot.capture` / `encode` / `decode` | 24.70 / 7.16 / 17.47 ms | **≤ 1.2×** each | no regression |
| `snapshot.save` / `load` / `checkpoint.write` | 39.92 / 17.79 / 81.43 ms | **≤ 1.2×** each | no regression |
| `reopen.after_checkpoint` | 36.83 ms | **≤ 44 ms** (≤ 1.2×) | snapshot load |
| `phases.build_fixture_ms` (index build overhead allowed) | 587.55 ms | **≤ 1.5× (≤ 880 ms)** | includes any new index build |
| RSS sampled peak | 593,664 KiB | **≤ +25% (≤ 742,080 KiB)** | same 13 phase samples |
| Serving backend RSS (`--keep-dir`, post-import) | 246,496 KiB | **≤ 300 MiB** | `ps -o rss= -p <backend>` after validation requests |
| Correctness | 116/116 checks, 15 checksums | **116/116, same checksums** | `sanity` in the report |
| Smoke gate | 313.99 ms wall, 116/116 | **PASS, ≤ 1.0 s measured wall** | `./scripts/bench.sh --profile smoke` |

Notes on the targets:

- The adjacency and overlay targets are the ones that matter most: they are where the code's
  current complexity is super-linear in the fixture (bucket scan per hop, series scan per edge,
  full-segment decompression per series). A speedup of 3–9× is expected from the indexes NC-016
  describes, not from micro-tuning.
- TRAVERSE/PATH targets are stated on the public queries, not just the micro-benchmarks, because
  those are the "10k-edge scale" acceptance scenarios.
- The regression caps on plain scans / snapshot / WAL guard against paying for indexes with the
  wrong memory or startup profile; the build-fixture cap allows a one-off index build.
- If a target is missed, record the measured number here and re-baseline deliberately rather than
  loosening the comparison in a comment.

---

## NC-016 optimisation results (2026-12-18)

Status: **completed**. Candidate report: [`docs/performance-nc016.json`](performance-nc016.json)
(one of three full-profile candidate runs; the table below uses medians from those three runs and
from three full runs captured immediately before the optimisation on the same machine). All runs
passed 116/116 sanity checks and all 15 checksums are identical to the NC-015 baseline (semantics
unchanged). The candidate working tree was on top of `d058957` with NC-016 changes uncommitted
(`git_dirty_tracked: yes` in the report).

### What changed

- **Graph adjacency:** `GraphInner` keeps the existing `out_adj`/`in_adj` buckets and adds
  `out_adj_by_node`/`in_adj_by_node` (`node → [rel_type]`). `adjacency()` (engine free function and
  `GraphStore::adjacency`), `incident_relations()` and vertex-delete cascade now visit only the
  node's type buckets. The index is maintained on insert, commit rollback and snapshot rebuild.
- **Identity lookups:** `Interner::id_of` uses the existing name→id map (bounded small-table scan
  for ≤8 symbols, hash lookup above) instead of `iter().find(...)`; `entity_id`, `relation_id`,
  `rel_type_ids`, `entity_exists`, `resolve_entities`, `resolve_relations` and the as-of/traverse/
  path kind/type filters use it. `entity_lookup` is now `kind_id → key → EntityId` so lookups
  borrow `&str` rather than allocating a key per call. Unchanged: unknown names are not interned.
- **Liveness-only chain reads:** `chain_exists_at` resolves the same version/commit/effective-end
  rule as `VersionChain::as_of` without reconstructing properties; TRAVERSE/PATH and
  `endpoints_present` use it (grid-tested against `as_of`). This also speeds up AS OF/DIFF's
  endpoint-liveness checks.
- **Metric indexes:** `MetricInner.by_owner: Owner → [series id]` makes `series_of` O(degree) and
  `find_series` uses `Interner::id_of`. No series-delete path exists; restore rebuilds the index
  from the catalog.
- **Decoded segment cache:** `MetricStore` caches `segment::read_all` results per segment
  (`Arc<HashMap<series, Vec<Point>>>`), bounded to 32 segments and 1,000,000 decoded points (FIFO;
  one oversized segment is served but not retained). `range` reads cached points (buffer + segment
  priority and duplicate-ts latest-wins unchanged); GC, `commit_flush`, `register_segment` and
  `restore_validated` invalidate/clear as appropriate under the existing `inner` → `decoded` lock
  order. Decode/IO errors are never cached. Memory is capped; a corrupt non-target block now
  surfaces an error for the segment (quarantine semantics unchanged).
- **HTTP page-level overlay:** `GET /v1/graph/as-of?metrics=true` still reads the complete sorted
  result to report exact totals, but computes `QueryEngine::metric_snapshot` only for edges on the
  requested page after slicing. `GET /v1/graph/as-of?metrics=true&limit=10250` returns the same
  200-edge page; the other edges are no longer aggregated. No API shape or ordering changed.

### Outcome (full profile; medians of 3 runs)

| Scenario | NC-015 baseline (3-run median) | NC-016 target | NC-016 after (3-run median) | Verdict |
|---|---:|---:|---:|---|
| `identity.adjacency` / 500 calls | 4.19 ms (8.4 µs/call) | ≤1.0 µs/call | **0.13 ms (0.26 µs/call)** | met, 32× |
| `query.traverse_plain` | 3.23 ms | ≤1.0 ms | **0.87 ms** | met, 3.7× |
| `query.traverse_metric` | 12.23 ms | ≤3.0 ms | **0.06 ms** | met, >200× |
| `query.path_hops` | 17.74 ms | ≤5.0 ms | **4.84 ms** | met, 3.7× |
| `query.path_metric` | 23.52 ms | ≤5.0 ms | **0.14 ms** | met, >160× |
| `query.as_of_metrics_overlay` (200 edges) | 613.05 ms | ≤100 ms | **11.83 ms** | met, 52× |
| `identity.series_of` / 200 calls | 1.82 ms | ≤0.20 ms | **0.11 ms** | met, 17× |
| `metrics.range` (100 series × 10 windows) | 97.61 ms | ≤20 ms | **0.17 ms** | met, >500× |
| `metrics.aggregate` (100 series) | 97.21 ms | ≤20 ms | **0.07 ms** | met, >1000× |
| `metrics.downsample` (10 series) | 9.73 ms | ≤3 ms | **0.01 ms** | met, >1000× |
| `query.as_of_plain_late` | 102.25 ms | ≤117 ms (≤1.1×) | **40.09 ms** | met, 2.5× faster |
| `query.during` | 102.72 ms | ≤115 ms (≤1.1×) | **107.21 ms** | met, ~flat |
| `query.diff` | 197.96 ms | ≤225 ms (≤1.1×) | **45.14 ms** | met, 4.4× faster |
| `reopen.wal_replay` | 113.05 ms | ≤135 ms | **114.51 ms** | met, flat |
| `snapshot.capture` / `encode` / `decode` | 24.14 / 5.65 / 17.35 ms | ≤1.2× each | **25.15 / 5.55 / 16.84 ms** | met |
| `snapshot.save` / `load` / `checkpoint.write` | 24.57 / 17.77 / 61.18 ms | ≤1.2× each | **19.95 / 18.24 / 59.28 ms** | met |
| `reopen.after_checkpoint` | 37.41 ms | ≤44 ms | **44.30 ms** | borderline miss (0.3 ms over; index rebuild ≈ +7 ms) |
| `phases.build_fixture_ms` | 552.9 ms | ≤880 ms | **568.0 ms** | met (+2.7%) |
| RSS sampled peak | 582.0 MiB (baseline JSON 579.8) | ≤742,080 KiB | **534.6 MiB** | met (lower) |
| Serving backend RSS (after validation requests) | 240.7 MiB | ≤300 MiB | **138.5 MiB** | met |
| Correctness | 116/116, 15 checksums | same | **116/116, 15 checksums identical** | met |

Also recorded (not explicit targets): `identity.entity_id` 0.92 → 1.03 ms / 10k calls (≈10 ns/op
slower — the timed loop builds the `EntityRef`/key string each iteration, so this is within
run-to-run noise and now O(1) in symbol count); `identity.relation_id` 0.28 → 0.33 ms / 5k;
`identity.find_series` 0.13 → 0.14 ms / 5k. `metrics.gc` 0.82 → 1.64 ms (cache invalidation, tiny
absolute cost). `snapshot.encode`/capture/etc. fluctuate within the documented ±10–20%.

The three borderline items are recorded rather than hidden: `reopen.after_checkpoint` is 0.3 ms
over its ≤44 ms target (the extra ~7 ms is adjacency/lookup index rebuild during snapshot load;
it is still within the ≤1.2× comparison against the 3-run baseline median 37.41 ms, 44.30 =
1.18×), and the identity micro-lookups show a few-ns/op overhead from the hash-based symbol
lookup at the 3-symbol fixture (the asymptotic win is at realistic symbol counts). `query.during`
107.21 ms is within the ≤115 ms cap but near the top of the noise band; no during-specific
change was made apart from the liveness-only endpoint helper.

### Console validation after NC-016 (same recipe, same full fixture)

- Backend `GET /v1/graph/as-of?t=t9&limit=10250&metrics=true&from=t0&to=t10`: **0.066 s** median
  (was 9.064 s) — 137×; response is still 200 edges (all nodes + 200 edges).
- Console `/graph?mode=as-of&t=t9&limit=10250&metrics=true&mfrom=t0&mto=t10`: **0.394 s** median
  (was 9.308 s) — 24×, far inside the 15 s client timeout and the ≤2 s target. Page is still
  12.2 MB (all nodes + 200 edges rendered).
- Other pages after: `/` 0.060 s, `/graph` default 0.082 s, `/graph` limit=1000 0.081 s,
  `/graph` diff 0.088 s, `/traverse` metric 0.714 s, traverse plain 0.752 s, `/path` metric
  0.712 s, path hops 0.723 s, `/metrics` picker 1.762 s (54 MB HTML), `/metrics?id=1` 0.006 s.
  All HTTP 200, no error panel/timeout. Traverse/path pages remain ~0.7 s because the BFF still
  resolves the full snapshot for labels/overview (their backend queries are now <0.01 s), which
  is the same BFF-bound follow-up noted in the baseline; NC-016 did not change frontend code.
- `/v1/health`: ok, commit 31, metrics healthy, 6 segments/9,000 series; `/v1/stats` graph
  10,050/100,000/218,050, anchors 122,050, commit 31.
- Backend process RSS after the validation requests: 142,016 KiB (138.7 MiB), down from 246,496
  KiB baseline; below the 300 MiB target.

### How to reproduce the comparison

1. `git stash`-free baseline: check out `d058957` (the NC-015 commit) in a second worktree, run
   `./scripts/bench.sh --profile full --out /tmp/before.json` three times (or use the
   checked-in `docs/performance-baseline.json` single run for the published baseline).
2. On the candidate: `./scripts/bench.sh --profile full --out target/bench/after-N.json` three
   times; compare medians; require `sanity.passed == 116` and identical 15 checksums first.
3. Console: follow the recipe above with `--keep-dir`; the after-state measurements in this
   section were taken from a fresh full fixture with the catalogue-backed server.

---

## Constraints, caveats and risks

> Baseline-specific caveats below describe the NC-015 state before NC-016 unless noted; see the
> NC-016 results section for post-change numbers.

- **Single machine, single run.** Apple M4 (10 logical CPUs), 16 GiB RAM, macOS 27.2.1, rustc
  1.99.1, release build. Numbers are not portable to other hardware; re-baseline on the machine
  you intend to gate on. Run-to-run noise ~±10–20% (full total measured 2.33–2.47 s; smoke
  total measured 0.23–0.26 s over the runs of this session).
- **Not a load test, not statistical.** No concurrency, no writer contention, no fsync-per-commit
  (WAL `wal_sync=deferred`), no cold-cache measurements, no confidence intervals. One timed call
  per routine; micro loops repeat their operation count.
- **Dirty tree at baseline time.** Other NC tasks were editing tracked files while the baseline
  was taken (`git_dirty_tracked: yes`, revision `cd446b70b839`). Re-run the baseline after the
  in-flight work lands if strict provenance is needed.
- **No catalog in the timed engine run.** `Database::open(..., None)` — SQLite catalog/open costs
  are excluded from timings. After reopening for WAL replay the in-memory metric store is empty
  (`reopen_metrics` records this); metric reads use the handle that ingested the metrics. The
  console validation is the catalog-backed path.
- **RSS is sampled, not a high-water mark**, includes harness copies (captured snapshot, reference
  adjacency) and allocator retention; use it for trend, not absolute capacity planning. Backend
  serving RSS (246,496 KiB) is the more representative serving number.
- **Metric scale is on a monitored subset** (3,000 of 100,000 relations; 3 series each) so the
  known O(E×S×W) overlay path stays runnable. The overlay benchmark returns 200 of those 3,000
  edges (limit includes all nodes first). The HTTP validation shows what happens when the full
  result set is overlaid: 9.06 s. Do not read the 611 ms overlay number as "metrics overlay on the
  whole 100k-edge graph".
- **Fixture has no deletions**, only property churn and late additions. History/deletion semantics
  are covered by the unit/integration tests (NC-009–NC-014), not by this benchmark.
- **Determinism**: all counts and 15 checksums are deterministic. TRAVERSE plain visit *order* is
  not (HashMap bucket order), so its checksum is over the sorted node set; snapshot bytes are not
  byte-stable, so `snapshot.logical` is checked instead. Do not add an ordered checksum without
  first making the underlying iteration deterministic.
- **`--keep-dir` writes recovery sidecars** (undocumented internal format v1, the same JSON the
  crash-recovery sidecar uses) after timings so a catalog-backed server can import the fixture.
  It is a validation convenience, not a stable public format; the data dir is left in place
  (must not pre-exist; remove it manually).
- **Console validation** used the debug console build from the frontend scripts convention and a
  debug `bundle.sh` asset bundle. Page *rendering* numbers are therefore pessimistic; the 9.06 s
  backend overlay and 54 MB `/metrics` picker are the real findings. The 15 s client timeout is a
  console-side setting (`frontend/src/client/mod.rs:142`).
- **CI wiring** (NC-019): the `benchmark-smoke` job runs `./scripts/bench.sh --profile smoke` on
  every push/PR after a locked release example build; `full` stays manual only (refresh
  `docs/performance-baseline.json` deliberately). The benchmark adds no dependencies and does
  not touch `cargo test` semantics (it is an example target).

---

## Reproducing and refreshing the baseline

1. Use a quiet machine with the same hardware/toolchain if you want numbers comparable to the
   table above.
2. `./scripts/bench.sh --profile smoke` — must print `RESULT: PASS`, 116/116, and reproduce the
   smoke checksums from a previous run (they are profile-specific; `target/bench/performance-smoke.json`).
3. `./scripts/bench.sh --profile full --out docs/performance-baseline.json` — must print
   `RESULT: PASS`, 116/116 and write the JSON. Check `sanity.checksums` against the table above
   before accepting it as the new baseline.
4. To compare an optimisation, run the baseline 3× and the candidate 3× (same profile, same
   machine), compare medians against the [targets](#proposed-nc-016-quantitative-targets), and
   confirm the checksums match first.
5. For the console acceptance path, use the [recipe above](#recipe-what-was-run) (`--keep-dir`,
   release backend, console, `curl --max-time 40`). Stop both processes and remove the kept dir
   afterwards (or leave it briefly for a reviewer).
6. `docs/performance-baseline.json` must always come from a real run — do not hand-edit timings.

---

## Documentation sync

The lead synced the follow-up documentation after the baseline run:

- `README.md` / `README.zh-CN.md` “Status and limitations” now cite these measured numbers
  (10,050 entities / 100,000 relations / 218,050 versions; AS OF 106–134 ms, DURING 104 ms,
  overlay hotspot 612 ms engine / 9.06 s HTTP) and point at this page.
- `docs/testing.md` adds the benchmark layer/entry points (`scripts/bench.sh --profile smoke|full`)
  and the NC-015 regression record; CI wiring is in `.github/workflows/ci.yml` (`benchmark-smoke`).
- `docs/remediation-tasks.md` NC-015 is marked completed with the baseline, 116/116 sanity count,
  console verdict and NC-016 thresholds.
- No README/API/frontend contract changed by NC-015.

NC-016 follow-up sync: `README.md`/`README.zh-CN.md`, `docs/architecture.md`,
`docs/testing.md`, `docs/remediation-tasks.md`, `frontend/README.md` and
`frontend/docs/testing.md` now describe the post-NC-016 numbers and the index/cache changes;
`docs/performance-nc016.json` holds the three-run candidate report. The NC-015 baseline JSON is
kept unchanged as the comparison point.
