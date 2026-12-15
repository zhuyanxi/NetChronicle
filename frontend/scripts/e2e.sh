#!/usr/bin/env bash
# Browser end-to-end tests: starts a fresh seeded backend + console, runs the
# Playwright suite in e2e/ against the real stack, then tears everything down.
#
#   scripts/e2e.sh                 # run all specs
#   scripts/e2e.sh smoke.spec.mjs  # run selected spec(s)
#
# Requires the e2e dependencies (`cd e2e && npm ci`) and a Chrome installation
# (Playwright uses channel "chrome", so no browser download is needed).
set -euo pipefail

cd "$(dirname "$0")/.."

cleanup() {
  ./scripts/stack.sh down >/dev/null 2>&1 || true
}
trap cleanup EXIT

if [[ ! -x e2e/node_modules/.bin/playwright ]]; then
  echo "e2e dependencies are missing; run: (cd e2e && npm ci)" >&2
  exit 1
fi

./scripts/stack.sh up
# shellcheck disable=SC1090
source "${NC_RUN_DIR:-/tmp/netchronicle-console-run}/env.sh"

(cd e2e && ./node_modules/.bin/playwright test --config playwright.config.mjs "$@")
