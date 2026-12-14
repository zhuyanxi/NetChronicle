#!/usr/bin/env bash
# Run all known-defect reproduction tests.
#
# These tests are marked `#[ignore = "blocked by NC-xxx"]` so the normal test
# suite stays green. They are expected to FAIL until the referenced remediation
# tasks are complete; each task removes the ignore marker once the fix lands.
set -euo pipefail

cd "$(dirname "$0")/.."

echo "Running known-defect reproduction tests (expected to fail until fixed)..."
cargo test --workspace --all-features --no-fail-fast -- --ignored --test-threads=1
