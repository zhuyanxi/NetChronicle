<!--
Thanks for contributing! Fill in what applies, mark the rest N/A with a one-line
reason, and remove the HTML comments before requesting review. Local commands
and the full gate list are in CONTRIBUTING.md.
-->

## Summary

<!-- What changed and why. Link follow-up work instead of expanding scope. -->

## Linked task / issue

<!-- e.g. NC-019 for remediation tasks, or "Closes #123". -->

- Task / issue:

## Change type

- [ ] Bug fix
- [ ] Feature / enhancement
- [ ] Performance
- [ ] Refactor / cleanup
- [ ] Tests only
- [ ] Docs / CI / tooling

## Affected components

- [ ] Backend — `crates/nc-core` (engine, storage, query)
- [ ] Backend — `crates/nc-meta` (jobs, scheduler)
- [ ] Backend — `crates/nc-server` (HTTP API, CLI, OpenAPI)
- [ ] Frontend console — `frontend/` (UI, BFF, fixtures)
- [ ] Docs / README / website / examples
- [ ] CI / tooling / scripts

## Testing evidence

Run the commands locally with the pinned toolchains (backend MSRV **1.88.0** and current
**1.99.1**; frontend **1.99.1** + Node 24). CI repeats the required gates; paste the counts you
actually observed. Mark a line N/A only when the suite genuinely does not apply.

**Backend** (use `cargo +1.88.0 ...` for MSRV and `cargo +1.99.1 ...` for the current toolchain):

- [ ] `cargo +1.88.0 test --workspace --locked` — default: `248 passed` / `0 ignored` / `0 failed`
- [ ] `cargo +1.88.0 test --workspace --all-features --locked` — all features: `321 passed` / `0 ignored` / `0 failed`
- [ ] `cargo +1.99.1 test --workspace --locked` and `--all-features --locked`
- [ ] `cargo +1.99.1 fmt --all -- --check`
- [ ] `cargo +1.99.1 clippy --workspace --all-targets --all-features --locked -- -D warnings`
- [ ] `RUSTDOCFLAGS="-D warnings" cargo +1.99.1 doc --workspace --no-deps --locked`

**Frontend / stack**:

- [ ] `cd frontend && cargo fmt --all -- --check`
- [ ] `cd frontend && cargo clippy --all-targets --locked -- -D warnings`
- [ ] `cd frontend && cargo test --locked` — `103 passed`
- [ ] `cd frontend && ./scripts/bundle.sh && ./scripts/smoke.sh` — `253/253` smoke checks (auth mode: `260/260`)
- [ ] e2e (if UI/stack touched): `cd frontend && ./scripts/e2e.sh` — 49 tests: 48 passed + 1 auth-only skipped; auth mode 01–04 `47/47` (it also refreshes `frontend/docs/screenshots/`)
- [ ] `./scripts/bench.sh --profile smoke` — `RESULT: PASS`, `116/116` (run for performance-sensitive changes; `--profile full` only when deliberately refreshing the baseline, see [docs/performance.md](docs/performance.md))
- [ ] `python3 scripts/check-links.py` — passes (run when docs, website or examples change)

CI run / notes: <!-- optional: workflow run URL, or why a gate is N/A -->

## Contract, fixtures, OpenAPI, screenshots

<!-- Record API/CLI/config contract impact and any refreshed snapshots. -->

- [ ] N/A — no contract, fixture, schema or screenshot change
- [ ] API/CLI/config change described above and in [docs/api.md](docs/api.md) (endpoints, DTOs, error envelopes, flags/env, semantics)
- [ ] `frontend/tests/fixtures/*.json` refreshed from the real backend; `cd frontend && cargo test --locked` and `smoke.sh` re-run (see [frontend/docs/fixture-refresh.md](frontend/docs/fixture-refresh.md) and [frontend/docs/testing.md](frontend/docs/testing.md))
- [ ] OpenAPI schema/tests updated (`crates/nc-server/tests/http.rs`)
- [ ] Screenshots regenerated via `cd frontend && ./scripts/e2e.sh` and reviewed; README/test counts updated if they changed
- [ ] Security/ops change: auth/CORS/limit/health contract reflected in `docs/api.md` and `docs/operations.md`; auth-enabled smoke/e2e run; no token/secret in HTML, logs, fixtures or committed files

## Migration / compatibility

<!-- WAL/snapshot/data format, API, config/env, MSRV or behaviour changes; upgrade path and rollback. Write "None" if not applicable. -->

## Reviewer notes

<!-- Focus areas, trade-offs, known gaps, follow-ups. -->

## Checklist

- [ ] Commits follow the Conventional Commits style in [CONTRIBUTING.md](CONTRIBUTING.md); no generated artifacts, local data or secrets are committed.
- [ ] `Cargo.lock` / `frontend/e2e/package-lock.json` updated and committed when dependencies change (the direct CI cargo steps use `--locked`).
- [ ] Documentation and test counts updated if behaviour or counts changed.
- [ ] Required CI gates are green: backend 1.88.0 + 1.99.1, frontend, benchmark smoke, links, and the `CI summary` aggregate check.
