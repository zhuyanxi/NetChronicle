#!/usr/bin/env bash
# One-command development stack: builds if needed, seeds the canonical demo
# scenario, starts the backend + console on free ports and stays in the
# foreground until Ctrl+C, then stops both servers.
set -euo pipefail
cd "$(dirname "$0")/.."

cleanup() {
  ./scripts/stack.sh down >/dev/null 2>&1 || true
}
trap cleanup INT TERM EXIT

./scripts/stack.sh up
# shellcheck disable=SC1090
source "${NC_RUN_DIR:-/tmp/netchronicle-console-run}/env.sh"
echo
echo "Console : $NC_FRONTEND_URL"
echo "Backend : $NC_BACKEND_URL"
echo "Logs    : $NC_RUN_DIR/{backend,frontend}.log"
echo "Press Ctrl+C to stop."
while true; do
  sleep 1
done
