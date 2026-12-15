#!/usr/bin/env bash
# Runs the Rust test suite for the console: pure-unit tests (time parsing,
# query parsing, property formatting, graph layout, chart geometry, theme,
# seed payloads) and in-process route/integration tests against a mock
# NetChronicle backend (tests/routes.rs, tests/pages.rs).
#
# Browser end-to-end tests live in e2e/ and run via scripts/e2e.sh.
set -euo pipefail

cd "$(dirname "$0")/.."
cargo test "$@"
