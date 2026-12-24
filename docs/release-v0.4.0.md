# Release gate — v0.4.0

**Date:** 2026-12-24 (Asia/Shanghai) · **Version:** `0.4.0` (root workspace, console and asset bundle)
· **Tag:** `v0.4.0` · **Baseline:** `132fa9a` plus the release commit.

**Decision:** v0.4.0 is an **internal preview**, not a production-ready database. It adds offline
load-test comparison (`netchronicle analyze`, crate `nc-analysis`), the analysis HTTP API and the
console **Release comparison** page, plus published server/frontend container images. The
[v0.3.0 gate](release-v0.3.0.md) remains as the historical record for that release.

## Gate summary

| Area | Evidence | Verdict |
|---|---|---|
| Version consistency | root `Cargo.toml`, `frontend/Cargo.toml` and `frontend/tools/bundle/Cargo.toml`, all three lockfiles at `0.4.0`; `--locked` metadata checks pass; `netchronicle --version` reports `0.4.0` | pass |
| Backend tests | **293** default / **366** all-features, 0 failed, 0 ignored on Rust 1.99.1; default suite also **293** passed on MSRV 1.88.0 | pass |
| Backend lint/docs | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` | pass |
| Console | **117** Rust tests (46 unit + 10 + 35 pages + 26 routes), fmt and clippy clean | pass |
| Release artefacts | `scripts/test-tenancy.mjs` live-server isolation/RBAC; `cargo build --release --locked --bin netchronicle`; Docker images `zhuyanxi/netchronicle-server:0.4.0` and `zhuyanxi/netchronicle-frontend:0.4.0` pushed to Docker Hub | pass |
| API/contract | `netchronicle analyze` (file-only); seven `/v1/analysis` operations (26 JSON operations total); console **Release comparison** (uploads, side-by-side reports, evidence drill-down, export) | pass |
| Docs | `python3 scripts/check-links.py` (**267** relative targets); README/README.zh status and CHANGELOG `[v0.4.0]` entry updated | pass |
| Benchmark | `./scripts/bench.sh --profile smoke`: **115/116**; only the RSS probe is unavailable in this sandbox | pass with caveat |
| Docker Hub | `zhuyanxi/netchronicle-server:0.4.0` (`sha256:ecadcf19431b58720c58dd2030d1e7d9956d3ed38b5fb79c8b4e3d38f511cbe0`); `zhuyanxi/netchronicle-frontend:0.4.0` (`sha256:a7a7697c0aded5dcf557e6b209fb73232963286f39db09b428a30245df742f6b`); `latest` moved to the same digests | pass |
| CI | GitHub Actions configured; hosted CI has not observed this release commit; tenant/OIDC browser e2e acceptance remains not executed (no target IdP or browser specs) | configured, not observed¹ |

¹ A release tag should not be published until the remote `CI summary` check is green on the
release commit and the scheduled e2e is green or explicitly waived. This checkout cannot submit
or observe hosted runs; the local equivalents of every configured job were run instead.

## Evidence

```text
cargo test --workspace --locked                                      # 293 passed, 0 ignored (1.99.1)
cargo +1.88.0 test --workspace --locked                              # 293 passed, 0 ignored (MSRV)
cargo test --workspace --all-features --locked                       # 366 passed, 0 ignored (1.99.1)
cargo fmt --all -- --check                                           # clean
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings   # clean
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked  # clean
cd frontend && cargo test --locked                                   # 117 passed
cd frontend && cargo fmt --all -- --check                            # clean
cd frontend && cargo clippy --all-targets --locked -- -D warnings    # clean
node scripts/test-tenancy.mjs target/debug/netchronicle              # pass
python3 scripts/check-links.py                                       # 267 targets, OK
./scripts/bench.sh --profile smoke                                   # 115/116; RSS probe unavailable
./scripts/docker-publish.sh                                          # 0.4.0 + latest pushed
./target/release/netchronicle --version                              # netchronicle 0.4.0
```

The benchmark's `memory.rss_sampled` assertion requires `ps -o rss=` or `/proc/self/status`.
The sandbox denies `ps` and macOS has no procfs, so the sampler records zero samples; all other
checks and the 15 deterministic checksums pass.

## Compatibility and upgrade notes

- `netchronicle analyze` works on files only and never opens the database; it writes to a new
  `--store` directory. Existing v0.3.0 data directories need no migration.
- Seven `/v1/analysis` operations (26 JSON operations in total) keep reader/writer separation and
  bounded writes; tenant grants give readers read access and writers/admins write access.
- Container images now come from Docker Hub: `docker compose pull && docker compose up -d`
  pulls `zhuyanxi/netchronicle-server:0.4.0` and `zhuyanxi/netchronicle-frontend:0.4.0`
  (`zhuyanxi/netchronicle-*:latest` points at the same digest).
- No changes to the bearer/OIDC/tenant configuration contract from v0.3.0. Hosted CI has not
  observed the release commit; browser e2e acceptance for tenant/OIDC remains unexecuted
  (see [release-v0.3.0.md](release-v0.3.0.md)).

## Sign-off checklist

- [x] Version bumped consistently in manifests and lockfiles; `--locked` builds/tests pass.
- [x] Backend default/all-features tests, fmt, clippy and rustdoc green; default also on MSRV 1.88.0.
- [x] Console tests, fmt and clippy green; tenant isolation script passes.
- [x] API, READMEs and changelog consistent; link check passes.
- [x] Benchmark smoke and demo re-run with the documented environment caveat recorded.
- [x] Docker images `0.4.0` built and pushed to Docker Hub; digests recorded.
- [ ] Remote `CI summary` green on the release commit and scheduled e2e green/waived.
- [ ] Tenant/OIDC browser e2e acceptance with a target IdP (blocked, see v0.3.0 record).
- [ ] Tag pushed and GitHub release notes published from the `v0.4.0` entry in `CHANGELOG.md`.
- [ ] Optional follow-up: wire tenancy/OIDC into CI and add cross-browser/visual-regression e2e.

**Gate owner:** repository maintainer. **Recorded by:** release preparation, 2026-12-24.
