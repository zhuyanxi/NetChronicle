#!/usr/bin/env bash
# Run all known-defect reproduction tests.
#
# Historically these tests were marked `#[ignore = "blocked by NC-xxx"]` and
# expected to fail until their remediation task landed. As of NC-011 all known
# repros are unignored and run in the normal suite; this script remains for any
# future `#[ignore]`d reproduction.
set -euo pipefail

cd "$(dirname "$0")/.."

echo "Running remaining ignored reproduction tests (currently none expected)..."
cargo test --workspace --all-features --no-fail-fast -- --ignored --test-threads=1
