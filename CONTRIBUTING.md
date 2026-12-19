# Contributing to NetChronicle

NetChronicle is a temporal property graph database for infrastructure observability: a Rust
engine, an HTTP server/CLI, and a server-rendered Topcoat console. Contributions to code, tests,
docs, examples and CI are welcome.

This guide covers the repository layout, the toolchain policy, local commands, the required CI
gates and the PR conventions. For deeper material see [Where to read more](#where-to-read-more).

## Project layout

NetChronicle has **two main Cargo workspaces** — the backend at the repo root and the console in
`frontend/` — plus the small `frontend/tools/bundle` helper workspace, docs, a static website,
examples and CI. Root `cargo` commands do **not** build or test the console.

| Path | What lives there |
| --- | --- |
| `Cargo.toml`, `Cargo.lock` | Root **backend** Cargo workspace (edition 2021, MSRV 1.88) |
| `crates/nc-core/` | Temporal graph engine: storage/WAL/snapshots, version chains, queries, metrics; benchmark example `examples/bench.rs`; unit and integration tests |
| `crates/nc-meta/` | Job catalog, scheduler and lease metadata |
| `crates/nc-server/` | Axum HTTP API, CLI, workers, OpenAPI/Swagger, HTTP/CLI/crash-recovery tests |
| `frontend/` | Separate Cargo workspace (edition 2024, Rust 1.99): Topcoat console `netchronicle-console`, `tools/bundle/` helper, `tests/` + `tests/fixtures/`, `scripts/`, `seed/`, and the Playwright suite in `frontend/e2e/` |
| `scripts/` | `bench.sh`, `run-repro-tests.sh`, `check-links.py` |
| `docs/` | API, architecture, testing, performance baseline and remediation plan |
| `examples/` | API-level smoke script and sweep data (see [examples/README.md](examples/README.md)) |
| `website/` | Static website (plain HTML/CSS/JS; not in either Cargo workspace) |
| `.github/` | CI workflows, PR template and issue forms |

## Toolchain policy

| Workspace | Rust | Other tools |
| --- | --- | --- |
| Backend (root `Cargo.toml`, `crates/`) | **MSRV 1.88** (`rust-version = "1.88"`), CI-validated on **1.88.0**; current **1.99.1** also runs in CI for fmt/clippy/rustdoc and a second full test pass | — |
| Frontend (`frontend/`) | **Rust 1.99.1** (edition 2024, Topcoat 0.12.1) — the backend MSRV does not apply here | Node **24** for Playwright e2e, Python **3** for smoke/seed scripts, system Google Chrome for e2e |

- Don't use language or library features newer than Rust 1.88 in backend crates. Raise the
  backend MSRV only as a deliberate change to root `Cargo.toml`, CI and the docs — the current
  lockfile resolves crates (`icu`, `sha2`, `zopfli`, ...) that require 1.88, while 1.82 cannot
  even parse the manifests.
- CI installs toolchains explicitly (`dtolnay/rust-toolchain@stable` with a version input); there
  is no repository `rust-toolchain.toml`. Please don't add one pinning 1.99 at the root — that
  would hide backend MSRV regressions.
- Suggested local setup:

```bash
rustup toolchain install 1.88.0
rustup toolchain install 1.99.1 --component rustfmt --component clippy
rustup default 1.99.1          # day-to-day and frontend toolchain
cargo +1.88.0 --version        # backend MSRV, checked explicitly
```

## Local development and tests

### Backend

```bash
# Build and run
cargo build --release --locked
./target/release/netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080
cargo run --release --locked -- demo        # self-contained demo, fresh --data-dir recommended
```

Interactive API docs are served at `/swagger` and `/api-doc/openapi.json`. See
[README.md](README.md) for the API tour and [docs/api.md](docs/api.md) for the contract.

```bash
# Required backend checks (the same commands run in CI)
cargo +1.88.0 test --workspace --locked
cargo +1.88.0 test --workspace --all-features --locked

cargo +1.99.1 test --workspace --locked
cargo +1.99.1 test --workspace --all-features --locked
cargo +1.99.1 fmt --all -- --check
cargo +1.99.1 clippy --workspace --all-targets --all-features --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo +1.99.1 doc --workspace --no-deps --locked
```

Expected at this revision: default suite **253 passed**, `--all-features` **326 passed**, both
`0 ignored` / `0 failed`. `--all-features` enables `test-failpoints` and therefore also runs the
durability, concurrency and crash-recovery suites. Tests use temporary directories and free local
ports; they need no external services or network. Run a single target while iterating, e.g.
`cargo +1.99.1 test -p nc-server --test http --locked`.

`./scripts/run-repro-tests.sh` is kept for new `#[ignore]`d reproductions; there are currently no
ignored cases. See [docs/testing.md](docs/testing.md) for the test layers and failpoint
mechanics.

### Frontend console

```bash
cd frontend
rustup override set 1.99.1        # or make 1.99.1 the default; the scripts call plain `cargo`
./scripts/dev.sh                  # build + seed + serve on free ports; Ctrl+C stops the stack
./scripts/test.sh --locked        # 106 Rust tests (wraps `cargo test`)
cd e2e && npm ci && cd ..         # one-time, needed for Playwright
./scripts/e2e.sh                  # 49 Playwright tests (48 pass + one auth-only skip; Node 24 + Chrome)
```

Also from `frontend/`:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked               # 106 tests: 45 unit + 26 routes + 35 pages
./scripts/bundle.sh               # build console + Topcoat asset bundle
./scripts/smoke.sh                # real stack HTTP smoke: 253/253 checks
NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/smoke.sh  # auth-enabled: 260/260 checks
```

`bundle.sh` writes the asset bundle next to the console binary (`--release` targets
`target/release/assets`). `dev.sh`, `stack.sh`, `smoke.sh` and `e2e.sh` call it automatically when
needed. `smoke.sh` starts an isolated, seeded stack on free ports (Python 3 and `curl` are
required), runs `scripts/smoke_check.py`, and tears the stack down; `stack.sh up|status|down`
manages the same stack manually. Runtime state defaults to `/tmp/netchronicle-console-run`
(`NC_RUN_DIR` overrides it).

Playwright uses the system Google Chrome (`channel: "chrome"`) — no browser download is needed.
Node 24, system Chrome and `cd frontend/e2e && npm ci` are prerequisites for `e2e.sh`; the script
errors early if `frontend/e2e/node_modules` is missing. See
[frontend/docs/testing.md](frontend/docs/testing.md) for the spec breakdown and screenshot notes.

### Security, health and operations (NC-021)

Security/ops settings and the full runbook are in [docs/operations.md](docs/operations.md). New optional
backend envs: `NC_API_TOKEN` (bearer auth; default off), `NC_CORS_ORIGINS`, `NC_REQUEST_TIMEOUT_MS`,
`NC_RATE_LIMIT_RPS`/`NC_RATE_LIMIT_BURST`, `NC_MAX_IN_FLIGHT`. Console-side: `NC_API_TOKEN`,
`NC_API_CONNECT_TIMEOUT_MS`, `NC_API_TIMEOUT_MS`, `NC_JOB_WAIT_MS`, `NC_CONSOLE_ALLOWED_ORIGINS`.
When changing auth/CORS/limit/health code, run the auth-enabled smoke and e2e specs too:

```bash
NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/smoke.sh
NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/e2e.sh 01-shell.spec.mjs 02-graph.spec.mjs 03-query.spec.mjs 04-ops.spec.mjs
```

Never commit a token or print one in logs/HTML. `docs/operations.md` is the source of truth for
probe semantics, Prometheus metric names and backup/restore steps.

### Multi-tenancy, OIDC and metric revisions

Single-tenant mode is the default. Set `NC_TENANTS_FILE` to an operator-owned JSON policy to
enable tenant mode; never combine it with `NC_API_TOKEN`. Each tenant gets a separate
`data_dir/tenants/<name>` with its own engine, scheduler and catalog, mounted under
`/tenants/<name>/v1/...`. Tenants share one process budget, worker concurrency and limiter,
so size the deployment by the number of tenants. The policy format and token claims are
documented in [docs/operations.md](docs/operations.md#oidc-and-tenants).

Verify tenant isolation after touching routing, auth or `AppState`:

```bash
cargo build --bin netchronicle --locked
node scripts/test-tenancy.mjs target/debug/netchronicle
```

The console can authenticate with OIDC instead of a shared token. Configure `NC_OIDC_ISSUER`,
`NC_OIDC_CLIENT_ID`, `NC_OIDC_CLIENT_SECRET` and `NC_OIDC_REDIRECT_URL`; the issuer, redirect
and discovered endpoints must be HTTPS and the redirect must be the console root. Sessions
live in memory, expire within an hour and are not shared across replicas. Never log callback
query strings or tokens.

Catalog schema v2 stores metric revisions and rollups in SQLite alongside the raw segments.
`POST /v1/metrics` acknowledges only after a durable flush and returns `metric_tx`; relation
metric reads accept `metric_tx` independently of topology `tx`. `catalog.persist` also runs
bounded same-hour compaction. Back up `meta.db` together with `engine/` because the revision
history lives in SQLite. These paths are not yet in CI: run the tenancy script and the
auth-enabled frontend smoke/e2e manually when you change auth, routing or metric contracts.

### Benchmarks

```bash
./scripts/bench.sh --profile smoke                              # required CI gate
./scripts/bench.sh --profile full --out docs/performance-baseline.json   # deliberate baseline refresh only
```

The **smoke** profile exercises every benchmark routine, runs 116 sanity checks and exits
non-zero on failure (about 0.2–0.4 s once built, 116/116 expected). It is the required
`benchmark-smoke` job in CI and is a correctness/sanity gate, not a timing threshold. The
**full** profile is manual only: use it when refreshing the checked-in baseline, update
[docs/performance.md](docs/performance.md) alongside `docs/performance-baseline.json`, and compare
repeated runs because timings are noisy. Never refresh the baseline merely to hide a regression.
Reports are written to `target/bench/performance-<profile>.json`; the benchmark is not part of
`cargo test`.

### Link checker

```bash
python3 scripts/check-links.py
```

A stdlib-only check for relative Markdown links in the READMEs, `docs/`, `CONTRIBUTING.md`,
`examples/`, `website/` and `frontend/docs/`, plus HTML `href`/`src` and `website/app.js` data
paths. External URLs are ignored; missing relative targets exit non-zero. Run it after editing
docs, website or example links — the `links` CI job runs the same command.

## Required CI gates

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs on every push to `main`, every pull
request and `workflow_dispatch`:

| Job | Toolchain | What it runs |
| --- | --- | --- |
| `backend (MSRV, Rust 1.88.0)` | 1.88.0 | `cargo test --workspace --locked`, `cargo test --workspace --all-features --locked` |
| `backend (current, Rust 1.99.1)` | 1.99.1 | `cargo fmt --all -- --check`, clippy (`--workspace --all-targets --all-features --locked -- -D warnings`), `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`, both test commands |
| `frontend (Rust 1.99.1, Node 24)` | 1.99.1, Node 24, Python 3 | frontend fmt, clippy (`--all-targets --locked -- -D warnings`), `cargo test --locked`, release backend `cargo build --release --locked --bin netchronicle`, `./scripts/bundle.sh`, `./scripts/smoke.sh` |
| `benchmark smoke (Rust 1.99.1)` | 1.99.1 | `./scripts/bench.sh --profile smoke` (report uploaded as an artifact) |
| `links` | Python 3 | `python3 scripts/check-links.py` |
| `CI summary` | — | Fails unless every required job above succeeded; require this single aggregate check (or all jobs) in branch protection |

All workflows use `permissions: contents: read`, cancel superseded runs per ref and set job
timeouts. Rust and npm caches are keyed off the lockfiles. The tenancy script and the OIDC
console path are not yet CI jobs; run them manually per
[Multi-tenancy, OIDC and metric revisions](#multi-tenancy-oidc-and-metric-revisions) when those
areas change.

[`.github/workflows/e2e.yml`](.github/workflows/e2e.yml) is **not** a PR gate. It runs the
Playwright suite weekly (Sunday 04:00 UTC) and on `workflow_dispatch`, on Ubuntu with Rust
1.99.1, Node 24, Python 3 and system Google Chrome. A guard prints the Chrome version and fails
with an install hint if Chrome is missing. It installs e2e dependencies with `npm ci`, builds the
release backend, runs `./scripts/bundle.sh` and `./scripts/e2e.sh`, and uploads
`frontend/e2e/test-results` plus stack logs on failure. PRs are covered by the Rust suites and
the frontend HTTP smoke test; run e2e locally (`cd frontend && ./scripts/e2e.sh`) when UI or
stack-visible behaviour changes.

Merge policy: all required checks must be green before merging to `main`; don't bypass them with
an admin merge. Reference the workflow run in the PR if a check was intentionally not applicable.

## Contract and fixture gate

`frontend/tests/fixtures/*.json` are snapshots captured from a real, canonically seeded backend
and replayed by the in-process mock — they are **not** live contracts and are not regenerated
automatically. When a backend response shape or query/API semantic changes:

1. Change the backend and its tests, and update [docs/api.md](docs/api.md) plus the OpenAPI
   schemas/tests (`crates/nc-server/tests/http.rs`) where applicable.
2. Refresh the affected `frontend/tests/fixtures/*.json` from a freshly seeded stack and update
   the corresponding `frontend/tests/*.rs` assertions and mock.
   [frontend/docs/fixture-refresh.md](frontend/docs/fixture-refresh.md) has the fixture-to-endpoint
   mapping and capture procedure; [frontend/docs/testing.md](frontend/docs/testing.md) documents
   what each suite covers.
3. Run `cd frontend && cargo test --locked` (106 tests, including
   `fixture_sanity_check_matches_the_canonical_scenario`), then `./scripts/bundle.sh` and
   `./scripts/smoke.sh` (253 checks; 260 with `NC_API_TOKEN`). These also run in the required `frontend` CI job.
4. If the UI or stack-visible behaviour changed, run `./scripts/e2e.sh` (49 tests: 48 pass + one auth-only skip), review the
   regenerated `frontend/docs/screenshots/`, and update README/docs test counts where needed.
5. Fill in the "Contract, fixtures, OpenAPI, screenshots" section of the PR template.

Don't refresh fixtures without a matching backend/contract change. When adding or updating a
dependency, update and commit the affected lockfile (`Cargo.lock`, `frontend/Cargo.lock`,
`frontend/tools/bundle/Cargo.lock`, `frontend/e2e/package-lock.json`): the CI cargo commands use
`--locked` and fail on a stale lockfile.

## Commit messages

[Conventional Commits](https://www.conventionalcommits.org/) are suggested (nothing enforces them
today): `<type>[(scope)]: <summary>`, imperative and lowercase, no trailing period, about 72
characters or fewer. Common types: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `ci`,
`chore`; an optional scope can name a component (`nc-server`, `frontend`, `ci`, `docs`, ...).
Explain *why* in the body and reference the remediation task (`NC-xxx`) or an issue.

Examples taken from this repository's history:

```text
fix: paginate changes by commit event and apply tx to DURING/DIFF
perf: index graph/metric lookups and page metric overlays
test: add crash/concurrency repro suite and failpoint injection
ci: add CI workflows, PR template and contribution guide
```

Keep each commit a coherent change, and don't commit generated artifacts (`target/`,
`frontend/target/`, `frontend/e2e/node_modules/`, `test-results/`, local data directories, logs)
or any local `.env` file — `.gitignore` covers most of these.

## Branches, pull requests and issues

- Branch from `main` with a descriptive name (`fix/...`, `feat/...`, `docs/...`, `ci/...`); don't
  commit directly to `main`.
- Open a PR against `main` using [the PR template](.github/pull_request_template.md). Link the
  NC-xxx task or issue, list the test evidence you actually ran, and call out contract, fixture,
  OpenAPI, screenshot and migration impact.
- Keep PRs focused; split refactors from behaviour changes. Make sure required checks pass and
  respond to review comments. Don't force-push a branch someone is actively reviewing.
- Use the issue forms in `.github/ISSUE_TEMPLATE/` ([bug report](.github/ISSUE_TEMPLATE/bug_report.yml),
  [feature request](.github/ISSUE_TEMPLATE/feature_request.yml)). A useful bug report includes the
  commit/tag, component, environment (OS/arch and toolchain versions), exact command or steps,
  expected vs actual behaviour, and relevant logs or screenshots. Never include secrets,
  credentials or private data. Remediation work uses the `NC-xxx` ids in
  [docs/remediation-tasks.md](docs/remediation-tasks.md).

## License and secrets

NetChronicle is licensed under the **Apache License 2.0** — see [LICENSE](LICENSE) and
[NOTICE](NOTICE). By contributing, you agree that your contributions are licensed under the same
terms.

The CI workflows need **no repository secrets**: they use only the default `GITHUB_TOKEN` with
`permissions: contents: read`, and pull requests from forks receive no secrets. Don't add secrets
to workflows, logs or test fixtures, and don't print credentials or private data in CI output.

## Where to read more

- [README.md](README.md) — project overview, quick start and API tour
- [docs/architecture.md](docs/architecture.md) — storage, versioning, query and server design
- [docs/api.md](docs/api.md) — HTTP contract, errors and OpenAPI
- [docs/testing.md](docs/testing.md) — backend test layers and fault injection
- [OIDC and tenants](docs/operations.md#oidc-and-tenants) — tenant policy format, token claims and session limits
- [frontend/docs/testing.md](frontend/docs/testing.md) — console tests, smoke/e2e, fixtures, screenshots
- [frontend/docs/fixture-refresh.md](frontend/docs/fixture-refresh.md) — fixture contract, refresh steps and gate
- [frontend/README.md](frontend/README.md) — console pages, routes and configuration
- [docs/performance.md](docs/performance.md) — benchmark profiles, baseline and methodology
- [docs/remediation-tasks.md](docs/remediation-tasks.md) — remediation backlog and acceptance criteria
- [.github/workflows/ci.yml](.github/workflows/ci.yml) and [.github/workflows/e2e.yml](.github/workflows/e2e.yml) — the gates above
