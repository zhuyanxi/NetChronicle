# Release gate — v0.3.0

> **Historical record.** The current release is v0.4.0; see [docs/release-v0.4.0.md](release-v0.4.0.md)
> for the active gate and evidence.

**Date:** 2026-12-19 (Asia/Shanghai) · **Version:** `0.3.0` (root workspace, console and asset bundle)
· **Tag:** `v0.3.0` · **Baseline:** `4c467ac` plus the merged canonical-seed fix (`9b9f4f9`).

**Decision:** v0.3.0 is an **internal preview / limited pilot**, not a production-ready database.
It contains the complete NC-001–NC-022 remediation programme from the v0.2 release candidate
plus multi-tenancy, console OIDC, catalog v2 metric revisions, durable HTTP metric ACK and bounded
compaction. The [v0.2 gate](release-checklist.md) remains as the historical record for that
candidate; this document is the current gate.

## Gate summary

| Area | Evidence | Verdict |
|---|---|---|
| Version consistency | root `Cargo.toml`, `frontend/Cargo.toml`, `frontend/tools/bundle/Cargo.toml` and all three lockfiles at `0.3.0`; all `--locked` commands pass | pass |
| Backend tests | **253** default / **326** all-features, 0 failed, 0 ignored, on Rust 1.99.1 and MSRV 1.88.0 (the new JWT/OIDC dependencies included) | pass |
| Backend lint/docs | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` | pass |
| Console | **106** Rust tests (45 unit + 26 routes + 35 pages), fmt and clippy clean | pass |
| Release artefacts | `scripts/test-tenancy.mjs` live-server isolation/RBAC checks; `cargo build --release --locked`; `frontend/scripts/bundle.sh` available | pass |
| API/contract | 19 JSON operations plus `metric_tx` on metric reads and the metrics ingest response; typed OpenAPI, `docs/api.md` and capabilities consistent | pass |
| Storage/durability | catalog v1→v2 in-place migration, metric sidecar/reconcile, single-flight checkpoint, bounded compaction, durable HTTP metric ACK | pass |
| Security/ops | opt-in bearer/CORS/limits, OIDC + per-tenant roles, live/ready probes, Prometheus, runbook in `docs/operations.md` | pass |
| Docs | `python3 scripts/check-links.py` (255 relative targets); README/README.zh parity; demo output re-run | pass |
| Benchmark | `./scripts/bench.sh --profile smoke`: 115/116; only the RSS probe is unavailable in this sandbox | pass with caveat |
| CI | GitHub Actions matrix and weekly e2e configured; tenant/OIDC paths are not CI jobs yet, and hosted CI has not observed this checkout | configured, not observed¹ |

¹ A release tag should not be published until the remote `CI summary` check is green on the
release commit and the scheduled e2e is green or explicitly waived. This checkout cannot submit
or observe hosted runs; the local equivalents of every configured job were run instead.

## Evidence

```text
cargo test --workspace --locked                                      # 253 passed, 0 ignored (1.99.1 + 1.88.0)
cargo test --workspace --all-features --locked                        # 326 passed, 0 ignored (1.99.1 + 1.88.0)
cargo fmt --all -- --check                                            # clean
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings   # clean
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked              # clean
cd frontend && cargo test --locked                                     # 106 passed
cd frontend && cargo fmt --all -- --check                              # clean
cd frontend && cargo clippy --all-targets --locked -- -D warnings      # clean
node scripts/test-tenancy.mjs target/debug/netchronicle                # pass
python3 scripts/check-links.py                                         # 255 targets, OK
./scripts/bench.sh --profile smoke                                     # 115/116; RSS probe unavailable
```

The benchmark's `memory.rss_sampled` assertion requires `ps -o rss=` or `/proc/self/status`.
The sandbox denies `ps` and macOS has no procfs, so the sampler records zero samples; all other
checks and the 15 deterministic checksums pass. The benchmark harness is unchanged by this
release and the CI job runs on Ubuntu.

## Compatibility and upgrade notes

- Catalog schema v2 migrates v1 directories in place on open; back up `data/` before upgrading.
  Segment, snapshot and WAL formats are unchanged, so derived indexes are rebuilt in memory.
- HTTP `POST /v1/metrics` now acknowledges only after a durable local flush. Ingest latency
  includes segment creation and fsync; timeouts and errors are ambiguous, not a rollback.
  Embedded callers of `Database::ingest_metrics` must still call `flush_metrics` explicitly.
- `GET /v1/relations/{id}/metrics` accepts `metric_tx`, an independent revision sequence that
  starts at the v2 upgrade and is subject to retention. It is not an audit archive.
- Tenant mode requires a private, new data root and `NC_TENANTS_FILE`; it is mutually exclusive
  with `NC_API_TOKEN`. Console OIDC requires HTTPS issuer and redirect and cannot be combined
  with `NC_API_TOKEN`. Sessions are in-memory and expire within one hour.
- No HA, no multi-writer, no metric sketches, no online schema migration. See
  [CHANGELOG.md](../CHANGELOG.md) for the full limitation list.

## Sign-off checklist

- [x] Version bumped consistently in manifests and lockfiles; `--locked` builds/tests pass.
- [x] Backend default/all-features tests, fmt, clippy and rustdoc green.
- [x] Console tests, fmt and clippy green; tenant isolation script passes.
- [x] API, architecture, operations, READMEs and changelog consistent; link check passes.
- [x] Benchmark smoke and demo re-run with the documented environment caveat recorded.
- [ ] Remote `CI summary` green on the release commit and scheduled e2e green/waived.
- [ ] Tag pushed and GitHub release notes published from the `v0.3.0` entry in `CHANGELOG.md`.
- [ ] Optional follow-up: wire tenancy/OIDC into CI and add cross-browser/visual-regression e2e.

**Gate owner:** repository maintainer. **Recorded by:** release preparation, 2026-12-19.

## Browser E2E acceptance — OIDC login, logout and role isolation

**Status: NOT EXECUTED — BLOCKED. No sign-off conclusion is drawn.**

| Field | Value |
|---|---|
| Baseline commit | `303ade560e5fbaf6a41fe9ad4226c169d3069070` (annotated tag `v0.3.0`, "chore: release v0.3.0"). HEAD == baseline; working tree clean. This is the only baseline used. |
| Date | 2026-12-20 (Asia/Shanghai) |
| Test environment | macOS (darwin), local workspace; Node/npm with Playwright 1.66.0 (`channel: "chrome"`), Rust toolchain for backend/console builds. No `NC_OIDC_*` or `NC_TENANTS_FILE` variables set; no IdP service listening (only nginx on `:8090`). |
| Requested cases | C1 login success via the target IdP; C2 session invalid after logout; C3 role isolation — reader/writer/admin reach only their authorized resources and are mutually isolated. |
| Case results | C1 / C2 / C3: **NOT RUN** (blocked). Pass/fail: **N/A**. |
| Blocker | No "target IdP" is configured or provided anywhere: issuer, client ID/secret, redirect URL, JWKS and tenant role policy are absent — only placeholders (`https://id.example.org`, `https://issuer.example`) exist in docs/code. v0.3.0 also ships no browser E2E specs for OIDC login/logout or tenant role isolation: `frontend/e2e/tests/00-04` cover shell/graph/query/ops only, and `.github/workflows/e2e.yml` exercises the mutually exclusive shared-`NC_API_TOKEN` mode. The gate's own note ("Tenant/OIDC browser e2e and CI jobs for these paths are not yet wired up") is unchanged. |
| Why no substitute was used | Per the acceptance instruction, no result from another version or an alternative IdP may be used. `scripts/test-tenancy.mjs` is API-level (self-signed JWT, placeholder issuer `https://issuer.example`), not a browser E2E and not the target IdP, so it was not treated as acceptance evidence. |
| Evidence / links | Baseline: `git show v0.3.0` → `303ade5`. Specs: `frontend/e2e/tests/`. Harness: `frontend/e2e/playwright.config.mjs`, `frontend/scripts/e2e.sh`. CI: `.github/workflows/e2e.yml`. API-only tenant check: `scripts/test-tenancy.mjs`. IdP requirements: `docs/operations.md#oidc-and-tenants`, `frontend/src/oidc.rs`. |
| Next step to complete | Provide the target IdP (HTTPS issuer + discovery, client ID/secret, HTTPS console-root redirect, JWKS, tenant policy with subject→role grants) and OIDC/tenant browser E2E specs; then re-run C1–C3 against `303ade5` and replace this entry with case-level results and pass/fail. |
