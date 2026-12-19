# Release gate — v0.2 release candidate

> **Historical record.** The current release is v0.3.0; see [docs/release-v0.3.0.md](release-v0.3.0.md)
> for the active gate and evidence.

**Date:** 2026-12-19 (Asia/Shanghai) · **Candidate:** workspace version `0.1.0`, release label
`v0.2 release candidate` · **Baseline commit:** `e8fa5bc` (NC-021) plus the NC-022 documentation,
test-harness and small contract-fix changes in this worktree (no tag created yet).

**Decision:** the remediation plan (NC-001–NC-022) is closed for an **internal preview / limited
pilot release candidate**. This is **not a production-ready database**: authentication is off by
default, the console has no login, only one writer is supported, metrics ACK is buffered, and the
[Backlog](remediation-tasks.md#8-backlog本轮不做需另行设计排期) remains. See the
[v0.2 release notes](../CHANGELOG.md) for behaviour changes and upgrade notes.

## Gate summary

| Area | Evidence | Verdict |
|---|---|---|
| P0 correctness/durability | NC-001–NC-005 complete; P0 regressions in the normal suite | pass |
| P1 correctness/contract | NC-006–NC-015 complete; 9 former `#[ignore]` repros are active regressions; 0 ignored | pass |
| P2 features/docs | NC-016–NC-022 complete (including this checklist and [CHANGELOG](../CHANGELOG.md)) | pass |
| Backend tests (default) | **248 passed / 0 failed / 0 ignored** on Rust 1.88.0 and 1.99.1 (`cargo test --workspace --locked`) | pass |
| Backend tests (all features) | **321 passed / 0 failed / 0 ignored** on Rust 1.88.0 and 1.99.1 (`--all-features --locked`) | pass |
| Backend format/lint/docs | `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`; `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` | pass |
| Frontend Rust tests | **103 passed** (42 unit + 26 routes + 35 pages), `cargo test --locked`; fmt + clippy clean | pass |
| Frontend HTTP smoke | default **253/253**; `NC_API_TOKEN` **260/260** | pass |
| Frontend browser E2E | default **48 passed + 1 auth-only skipped** (49 tests, ≈26–30 s); auth mode 01–04 **47/47** (≈16–20 s); 14 screenshots refreshed and reviewed in default mode | pass (see notes) |
| Benchmark | `--profile smoke` **116/116**, 15 checksums; NC-016 full medians in [docs/performance.md](performance.md) & [docs/performance-nc016.json](performance-nc016.json) | pass |
| API/contract | 19 JSON operations; `docs/api.md`, OpenAPI schema tests, capabilities/fixtures, `/api` page consistent | pass |
| Security/ops | NC-021 tests cover auth on/off, CORS, rate/concurrency limits, timeouts, health/readiness/storage failures, request IDs and Prometheus; default-off compatibility verified | pass |
| Docs | link checker (relative Markdown/HTML/website routes) passes; NC-022 audit findings addressed; README/README.zh parity checked; demo output re-run | pass |
| CI workflows | `.github/workflows/ci.yml` + `e2e.yml` present; actionlint/shellcheck validated when added; local equivalents of every job command pass | configured, hosted run not observed¹ |

¹ This environment cannot submit or observe a GitHub Actions run. Before tagging/publishing,
require the remote `CI summary` check to pass on the candidate commit and either a green `E2E
(scheduled / manual)` run or an explicit recorded waiver (the default e2e path runs 48 of 49 tests
and skips the auth-only test when no token is configured; auth-mode 01–04 was run locally and
passes 47/47).

## Detailed evidence

### Backend

```text
cargo +1.88.0 test --workspace --locked                         # 248 passed; 0 ignored
cargo +1.88.0 test --workspace --all-features --locked          # 321 passed; 0 ignored
cargo +1.99.1 test --workspace --locked                         # 248 passed
cargo +1.99.1 test --workspace --all-features --locked          # 321 passed
cargo +1.99.1 fmt --all -- --check                              # clean
cargo +1.99.1 clippy --workspace --all-targets --all-features --locked -- -D warnings   # clean
RUSTDOCFLAGS="-D warnings" cargo +1.99.1 doc --workspace --no-deps --locked             # clean
./scripts/bench.sh --profile smoke                              # 116/116; RESULT: PASS
```

The NC-021 suite added 45 backend tests; 0 tests are ignored. The P0/P1 regression matrix is in
[docs/testing.md](testing.md) §3. The pre-existing `server_no_workers_manual_run_reports_terminal_result`
connection-reset flake was traced to the test helper's free-port check-then-use window; NC-022
serializes the five real-server `crash_recovery` tests via `serialize_server_processes()`.
Three consecutive `crash_recovery` target runs and subsequent full all-features runs (1.99.1 and
1.88.0) pass; the gate records this as mitigated, not as a product failure.

### Frontend and console

```text
cd frontend && cargo fmt --all -- --check                       # clean
cd frontend && cargo clippy --all-targets --locked -- -D warnings  # clean
cd frontend && cargo test --locked                              # 103 passed
cd frontend && ./scripts/smoke.sh                               # 253/253
cd frontend && NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/smoke.sh  # 260/260
cd frontend && ./scripts/e2e.sh                                 # 48 passed, 1 auth-only skipped; ≈26–30 s
cd frontend && NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/e2e.sh \
  01-shell.spec.mjs 02-graph.spec.mjs 03-query.spec.mjs 04-ops.spec.mjs   # 47/47; ≈16–20 s
```

- The skipped default e2e test is the auth-only anonymous-401 check; it passes in the
  auth-enabled run. `00-screenshots` was kept in default (no-token) mode so tracked screenshots
  reflect the documented default UI; it was not re-run with a token.
- 15 tracked screenshots exist under `frontend/docs/screenshots/`; **14 changed** in the default
  e2e run (all except `mobile-nav.png`, which regenerated identically) and were visually reviewed
  (`api.png`/home images show the NC-021 health/security sections; remaining images differ by
  regeneration noise).
- The console has **no built-in login**. If exposed beyond loopback it must sit behind an
  authenticated reverse proxy/TLS; `NC_API_TOKEN` stays in the console server environment and is
  never rendered into HTML/URLs/logs. The Origin/Sec-Fetch-Site guard and SameSite cookie are CSRF
  mitigations, not user authentication.

### Documentation, examples and positioning

- `python3 scripts/check-links.py` — passes (README/README.zh/CHANGELOG/CONTRIBUTING, docs,
  frontend docs, examples, website including JS document/example routes).
- `README.md` / `README.zh-CN.md` — release status, quick start, backend configuration table,
  security/operations, website/examples and CI sections; console envs are tabulated in
  [docs/operations.md](operations.md) and [frontend/README.md](../frontend/README.md). Counts match
  this gate: 248/321 backend, 103 frontend, 253/260 smoke, 49 e2e tests (48 pass + 1 auth-only skip;
  47 auth).
- Demo output was re-run (`netchronicle demo --data-dir <fresh>`): 33 versions (13 anchors, 17 delta,
  3 absent markers), 15 series, 1 segment, 300 points; matches both READMEs.
- `docs/api.md` — 19 JSON operations, auth/CORS/limits, new error codes, `/v1/health*` and
  readiness/error-envelope exception, typed OpenAPI, `GET /metrics` pointer.
- `docs/operations.md` — deployment/security posture, probes, Prometheus metric names, backup/
  restore, disk-full/corruption, upgrade and console deployment.
- `docs/frontend-api-inventory.md` — explicitly marked as a **2026-12-15 historical audit
  snapshot** at the top; current contract is `docs/api.md` + `docs/operations.md`.
- `docs/remediation-tasks.md` — NC-001–NC-022 marked complete; this gate closes Gate P2 and leaves
  the Backlog explicit.
- `CHANGELOG.md` — v0.2 release candidate notes, compatibility/upgrade notes, known limitations,
  verification and docs map.
- `docs/testing.md` — current counts, NC-019–NC-022 regression records and CI matrix.

### Release artefacts and housekeeping

- Source: clean working tree at candidate commit (after NC-022); no tag yet.
- No secrets, local data directories, `target/`, `node_modules/`, or logs are tracked; `data.lock`
  remains runtime-only. **Licence: Apache-2.0** (confirmed by the project owner on 2026-12-19):
  `LICENSE` (Apache-2.0 full text), `NOTICE`, `Cargo.toml`, `frontend/Cargo.toml`, README and
  website metadata all agree.
- Backend binary/console asset bundle are built from source by `cargo build --release --locked`
  and `frontend/scripts/bundle.sh`; CI installs Rust 1.88.0/1.99.1, Node 24, Python 3.12 and uses
  Google Chrome from `ubuntu-latest` for the scheduled e2e workflow.
- `docs/performance-baseline.json` (NC-015) is unchanged; `docs/performance-nc016.json` is the
  checked-in candidate report. To refresh the baseline, follow
  [docs/performance.md](performance.md#reproducing-and-refreshing-the-baseline) deliberately.

## Release blocker list

No open P0/P1/P2 remediation items. Known limitations above and in the changelog are accepted for
the internal preview; production hardening (RBAC/multi-tenancy, distributed/HA storage, compaction,
metric transaction time, online migration, exhaustive cross-browser/visual regression) remains in
[the Backlog](remediation-tasks.md#8-backlog本轮不做需另行设计排期).

## Sign-off checklist

- [x] P0 (NC-001–NC-005), P1 (NC-006–NC-015) and documented P2 (NC-016–NC-022) remediation items complete.
- [x] Backend default/all-features tests green on MSRV 1.88.0 and current 1.99.1; fmt/clippy/rustdoc clean.
- [x] Frontend tests/clippy/fmt, default + auth smoke, default + auth e2e green; screenshots reviewed.
- [x] Benchmark smoke green; NC-016 full comparison and performance trade-offs recorded.
- [x] README/zh, docs/api, architecture, operations, testing, remediation, changelog and inventory snapshot consistent; link check passes.
- [x] Security/ops checks: token/CORS/limits defaults documented, auth-enabled runs pass, token never exposed, console exposure guidance present.
- [x] `docs/operations.md` covers backup/restore, retention, disk-full/corruption, single-writer and upgrade.
- [ ] Remote GitHub Actions `CI summary` green on the candidate commit and scheduled e2e green/waived (required before tagging).
- [ ] Release tag + release notes published; workspace version bump decision recorded (currently `0.1.0`).

**Gate owner:** repository maintainer. **Recorded by:** NC-022 documentation closure, 2026-12-19.
