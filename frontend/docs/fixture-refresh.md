# Fixture contract and refresh workflow

`frontend/tests/fixtures/` holds JSON captured from a freshly seeded canonical
(2024) backend. `frontend/tests/support/mod.rs` replays those files through an
in-process mock; `tests/routes.rs` and `tests/pages.rs` assert the console's
behaviour against them. The **real** stack is exercised separately by
`scripts/smoke.sh` (258 HTTP checks default; 265 with `NC_API_TOKEN`) and `scripts/e2e.sh`
(54 Playwright tests default: 53 passed + 1 auth-only skip; 52 auth-mode non-screenshot specs).

Keeping fixtures honest matters because a contract change can pass a stale mock
while breaking the real console. This page is the gate for changing them.

## When to refresh

Refresh fixtures (and usually the mock's request matching) in the same PR when:

- a backend endpoint's **response shape**, pagination metadata, ordering or
  error envelope changes (`docs/api.md` is the contract);
- the canonical seed (`frontend/scripts/seed-canonical.py`) changes and the
  fixed counts/ids/timestamps move;
- the console needs a new state that is not represented by an existing fixture.

Pure presentation/copy changes do not need a fixture refresh; they may only
need updated page/e2e assertions.

## How fixtures are produced

Fixtures come from the deterministic 2024 scenario, not hand-written JSON:

```bash
# from the repo root; fresh data dir + deterministic seed
cd frontend && ./scripts/stack.sh up    # prints backend/console URLs; seeds by default
# backend URL is also in /tmp/netchronicle-console-run/env.sh as NC_BACKEND_URL
```

`stack.sh` runs the backend with `NC_RETENTION_DAYS=0` so the fixed 2024 metric
segments survive. Do not use the older `netchronicle demo` (2023 data) for
console fixtures.

Existing fixture → endpoint mapping lives in `frontend/tests/support/mod.rs`
(e.g. `asof-k5` ← `GET /v1/graph/as-of?t=<K5>`, `during-k0-k20`,
`diff-k5-k17`, `history-api7d9`, `traverse-t1/t2`, `path-p1/p2/p4`,
`stats`, `capabilities`, `health`, `changes`, `jobs`). The `analysis-*` files come from importing the
`synthetic_runs` example of `nc-analysis` and comparing `load-1.8.0` with `load-1.9.0`. Capture each file from
the corresponding live response; use the same query strings the mock matches.
The NC-021 `health` fixture carries the `live`/`ready`/`storage_ok`/`shutting_down`/`storage`/
`security`/`limits`/`checks` fields captured from the seeded backend, and `capabilities` adds
`GET /v1/health/live` + `GET /v1/health/ready` to `read_endpoints` plus the health/auth/metrics
notes. `stats` was also refreshed from the same fresh-seeded state (metrics `segments` 0,
`buffered_points` 372, `segment_bytes` 0, graph `wal_bytes` 1890) so the console matches a
newly-seeded stack before any `metrics.flush` job runs. Capture them again whenever that contract
changes.
For paginated graph/history/traverse fixtures keep the backend's deterministic
id order and full pagination metadata (`cursor`, `total`, `count`,
`has_more`, `next_cursor`, `total_nodes`/`total_edges`, …). Do not hand-edit
counts or invent fields.

## Required checks after refreshing

```bash
cd frontend
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test                                   # 46 unit + 26 routes + 35 pages + 10 analysis (117 total)
cargo test --test routes fixture_sanity_check_matches_the_canonical_scenario
cargo test --test pages
./scripts/smoke.sh                           # 258 checks against the real stack (265 auth-enabled)
./scripts/e2e.sh                             # 54 Playwright tests (if UI/stack touched; 53+1 skip default)
```

`tests/routes.rs::fixture_sanity_check_matches_the_canonical_scenario` is the
fast contract guard: it pins canonical counts/summary/anchors and positive-length
interval invariants. Extend it when a new invariant matters. Also review the
diff of any `tests/fixtures/*.json` file — a fixture change should be explainable
by a matching backend/docs change (same PR).

If a UI-visible value changes, refresh the documentation screenshots by
running the e2e suite (`00-screenshots.spec.mjs` runs first) and eyeball the
changed images.

## CI coverage and known gaps

- The `frontend` CI job runs fmt, the cleaned clippy gate, `cargo test` (which
  includes the fixture sanity test) and `scripts/smoke.sh` against a real
  backend seeded by the canonical scenario. It therefore catches drift between
  fixtures/mocks and a real contract even if the fixtures were not refreshed.
- Playwright e2e (including screenshots) is a scheduled/manual workflow
  (`.github/workflows/e2e.yml`) and can be run locally with `./scripts/e2e.sh`.
- There is no one-command automatic fixture recapture yet: the capture above is
  deliberate/manual so reviewers see every contract change. Capture a fresh
  canonical stack; never copy from a long-lived or mutated data directory.
