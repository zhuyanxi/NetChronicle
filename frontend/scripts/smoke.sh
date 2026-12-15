#!/usr/bin/env bash
# HTTP smoke test: brings up an isolated seeded backend + console, runs
# scripts/smoke_check.py against them, then tears everything down.
#
#   scripts/smoke.sh
set -euo pipefail

cd "$(dirname "$0")/.."

cleanup() {
  ./scripts/stack.sh down >/dev/null 2>&1 || true
}
trap cleanup EXIT

./scripts/stack.sh up
# shellcheck disable=SC1090
source "${NC_RUN_DIR:-/tmp/netchronicle-console-run}/env.sh"

python3 scripts/smoke_check.py --base "$NC_FRONTEND_URL" --backend "$NC_BACKEND_URL"
