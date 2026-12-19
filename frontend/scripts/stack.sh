#!/usr/bin/env bash
# Start/stop a local NetChronicle backend + console frontend stack for
# development, smoke tests and Playwright e2e.
#
#   scripts/stack.sh up      # build if needed, seed, start both servers
#   scripts/stack.sh down    # stop both servers and clean runtime state
#   scripts/stack.sh status  # show URLs, PIDs and logs
#
# Environment overrides:
#   NC_BACKEND_PORT  backend port (default: pick a free port)
#   PORT             frontend port (default: pick a free port)
#   NC_RUN_DIR       runtime directory (default /tmp/netchronicle-console-run)
#   NC_BACKEND_BIN   backend binary (default <repo>/target/release/netchronicle,
#                    falling back to target/debug/netchronicle)
#   NC_SKIP_SEED=1   do not seed the canonical scenario after startup
#   NC_SKIP_BUILD=1  reuse the existing frontend build and asset bundle
#   NC_KEEP_DATA=1   keep the data directory across `down`
#   NC_NO_WORKERS=1  run the backend with --no-workers (manual runs execute
#                    synchronously; periodic jobs do not fire)
#
# Auth / console BFF environment (inherited by the backend, the console and the
# seed script; never written to env.sh or printed):
#   NC_API_TOKEN                    optional bearer token required by the backend
#                                   and sent server-side by the console
#   NC_API_CONNECT_TIMEOUT_MS       console -> backend connect timeout (default 3000)
#   NC_API_TIMEOUT_MS               console -> backend request timeout (default 15000)
#   NC_JOB_WAIT_MS                  /jobs manual-run poll wait (default 5000)
#   NC_CONSOLE_ALLOWED_ORIGINS      extra browser origins allowed to POST console forms
set -euo pipefail

cd "$(dirname "$0")/.."
FRONTEND_DIR="$(pwd)"
ROOT_DIR="$(cd .. && pwd)"
RUN_DIR="${NC_RUN_DIR:-/tmp/netchronicle-console-run}"
PID_DIR="$RUN_DIR"
ENV_FILE="$RUN_DIR/env.sh"

# The backend, the console and the seed script all need the same optional
# bearer token. Ensure a set value is exported to every child process without
# ever writing it into env.sh or echoing it.
for pass_var in NC_API_TOKEN NC_API_CONNECT_TIMEOUT_MS NC_API_TIMEOUT_MS NC_JOB_WAIT_MS NC_CONSOLE_ALLOWED_ORIGINS; do
  if [[ -n "${!pass_var:-}" ]]; then
    export "$pass_var"
  fi
done

find_free_port() {
  python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
}

resolve_backend_bin() {
  if [[ -n "${NC_BACKEND_BIN:-}" ]]; then
    echo "$NC_BACKEND_BIN"
  elif [[ -x "$ROOT_DIR/target/release/netchronicle" ]]; then
    echo "$ROOT_DIR/target/release/netchronicle"
  elif [[ -x "$ROOT_DIR/target/debug/netchronicle" ]]; then
    echo "$ROOT_DIR/target/debug/netchronicle"
  else
    echo ""
  fi
}

pid_alive() {
  [[ -f "$1" ]] && kill -0 "$(cat "$1")" 2>/dev/null
}

cmd_up() {
  mkdir -p "$RUN_DIR"
  if pid_alive "$RUN_DIR/backend.pid" && pid_alive "$RUN_DIR/frontend.pid"; then
    echo "stack already running:"
    cmd_status
    return 0
  fi
  # Clean up any half-started stack first.
  cmd_down >/dev/null 2>&1 || true
  mkdir -p "$RUN_DIR"

  local backend_bin
  backend_bin="$(resolve_backend_bin)"
  if [[ -z "$backend_bin" ]]; then
    echo "building NetChronicle backend (release)..."
    (cd "$ROOT_DIR" && cargo build --release --bin netchronicle)
    backend_bin="$ROOT_DIR/target/release/netchronicle"
  fi

  local backend_port="${NC_BACKEND_PORT:-$(find_free_port)}"
  local frontend_port="${PORT:-$(find_free_port)}"
  local data_dir="$RUN_DIR/data"
  if [[ "${NC_SKIP_SEED:-0}" != "1" || "${NC_KEEP_DATA:-0}" != "1" ]]; then
    rm -rf "$data_dir"
  fi
  mkdir -p "$data_dir"

  # Run the backend from the repo root; NC_RETENTION_DAYS=0 keeps the fixed
  # 2024 scenario's metric segments alive under workers. The backend takes an
  # exclusive data-directory lock (data.lock): a second server on the same
  # data directory exits with a clear error naming the owning PID.
  (
    cd "$ROOT_DIR"
    local -a backend_args=(serve --data-dir "$data_dir" --bind "127.0.0.1:$backend_port")
    if [[ "${NC_NO_WORKERS:-0}" == "1" ]]; then
      backend_args+=(--no-workers)
    fi
    NC_RETENTION_DAYS=0 nohup "$backend_bin" "${backend_args[@]}" > "$RUN_DIR/backend.log" 2>&1 &
    echo $! > "$RUN_DIR/backend.pid"
  )
  local ready=0
  for _ in $(seq 1 100); do
    # /v1/health/ready is always public (no bearer token needed) and reports
    # readiness rather than just liveness.
    if curl -sf "http://127.0.0.1:$backend_port/v1/health/ready" >/dev/null 2>&1; then
      ready=1
      break
    fi
    sleep 0.1
  done
  if [[ "$ready" != "1" ]]; then
    echo "backend did not become ready; see $RUN_DIR/backend.log" >&2
    tail -20 "$RUN_DIR/backend.log" >&2 || true
    if grep -qE "locked by process|single-writer" "$RUN_DIR/backend.log" 2>/dev/null; then
      echo "hint: another NetChronicle server already owns $data_dir; stop it or choose a different NC_RUN_DIR" >&2
    fi
    exit 1
  fi

  if [[ "${NC_SKIP_SEED:-0}" != "1" ]]; then
    python3 "$FRONTEND_DIR/scripts/seed-canonical.py" \
      --base "http://127.0.0.1:$backend_port" --verify > "$RUN_DIR/seed.log" 2>&1 || {
        echo "seeding failed; see $RUN_DIR/seed.log" >&2
        tail -20 "$RUN_DIR/seed.log" >&2 || true
        exit 1
      }
  fi

  if [[ "${NC_SKIP_BUILD:-0}" != "1" ]]; then
    "$FRONTEND_DIR/scripts/bundle.sh" > "$RUN_DIR/build.log" 2>&1 || {
      echo "frontend build failed; see $RUN_DIR/build.log" >&2
      tail -30 "$RUN_DIR/build.log" >&2 || true
      exit 1
    }
  fi

  (
    cd "$FRONTEND_DIR"
    HOST=127.0.0.1 PORT="$frontend_port" NC_API_URL="http://127.0.0.1:$backend_port" \
      nohup ./target/debug/netchronicle-console > "$RUN_DIR/frontend.log" 2>&1 &
    echo $! > "$RUN_DIR/frontend.pid"
  )
  ready=0
  for _ in $(seq 1 100); do
    if curl -sf "http://127.0.0.1:$frontend_port/" >/dev/null 2>&1; then
      ready=1
      break
    fi
    sleep 0.1
  done
  if [[ "$ready" != "1" ]]; then
    echo "frontend did not become ready; see $RUN_DIR/frontend.log" >&2
    tail -20 "$RUN_DIR/frontend.log" >&2 || true
    exit 1
  fi

  cat > "$ENV_FILE" <<EOF
export NC_RUN_DIR="$RUN_DIR"
export NC_BACKEND_PORT="$backend_port"
export NC_FRONTEND_PORT="$frontend_port"
export NC_BACKEND_URL="http://127.0.0.1:$backend_port"
export NC_FRONTEND_URL="http://127.0.0.1:$frontend_port"
  export E2E_BASE_URL="http://127.0.0.1:$frontend_port"
  export E2E_BACKEND_URL="http://127.0.0.1:$backend_port"
  # Non-secret boolean only; the token itself is never written to env.sh.
  export NC_AUTH_ENABLED="$(if [[ -n "${NC_API_TOKEN:-}" ]]; then echo 1; else echo 0; fi)"
EOF
  echo "stack is up:"
  if [[ -n "${NC_API_TOKEN:-}" ]]; then
    echo "  auth    : bearer token enabled (NC_API_TOKEN inherited by backend, console, seed; value not shown)"
  else
    echo "  auth    : bearer token disabled (NC_API_TOKEN unset)"
  fi
  cmd_status
}

cmd_down() {
  local stopped=0
  for name in frontend backend; do
    local pid_file="$PID_DIR/$name.pid"
    if [[ -f "$pid_file" ]]; then
      local pid
      pid="$(cat "$pid_file")"
      if kill -0 "$pid" 2>/dev/null; then
        # SIGTERM: the backend stops claiming jobs, drains in-flight runs and
        # flushes/checkpoints before exiting. Allow up to 20s before SIGKILL.
        kill -TERM "$pid" 2>/dev/null || true
        for _ in $(seq 1 200); do
          kill -0 "$pid" 2>/dev/null || break
          sleep 0.1
        done
        kill -0 "$pid" 2>/dev/null && kill -KILL "$pid" 2>/dev/null || true
        stopped=1
      fi
      rm -f "$pid_file"
    fi
  done
  rm -f "$ENV_FILE"
  if [[ "${NC_KEEP_DATA:-0}" != "1" ]]; then
    rm -rf "$RUN_DIR/data"
  fi
  if [[ "$stopped" == "1" ]]; then
    echo "stack stopped"
  else
    echo "stack was not running"
  fi
}

cmd_status() {
  local backend_port="" frontend_port=""
  if [[ -f "$ENV_FILE" ]]; then
    # shellcheck disable=SC1090
    source "$ENV_FILE"
    backend_port="${NC_BACKEND_PORT:-}"
    frontend_port="${NC_FRONTEND_PORT:-}"
  fi
  if pid_alive "$RUN_DIR/backend.pid"; then
    echo "  backend : http://127.0.0.1:${backend_port:-?} (pid $(cat "$RUN_DIR/backend.pid"), log $RUN_DIR/backend.log)"
  else
    echo "  backend : stopped"
  fi
  if pid_alive "$RUN_DIR/frontend.pid"; then
    echo "  frontend: http://127.0.0.1:${frontend_port:-?} (pid $(cat "$RUN_DIR/frontend.pid"), log $RUN_DIR/frontend.log)"
  else
    echo "  frontend: stopped"
  fi
  echo "  run dir : $RUN_DIR"
  if [[ "${NC_AUTH_ENABLED:-0}" == "1" ]]; then
    echo "  auth    : bearer token enabled (NC_API_TOKEN set; value not shown)"
  elif [[ -n "${NC_API_TOKEN:-}" ]]; then
    echo "  auth    : bearer token enabled (NC_API_TOKEN set; value not shown)"
  else
    echo "  auth    : bearer token disabled (NC_API_TOKEN unset)"
  fi
}

case "${1:-}" in
  up) cmd_up ;;
  down) cmd_down ;;
  status) cmd_status ;;
  env)
    if [[ -f "$ENV_FILE" ]]; then
      cat "$ENV_FILE"
    else
      echo "stack is not running (no $ENV_FILE)" >&2
      exit 1
    fi
    ;;
  *)
    echo "usage: scripts/stack.sh {up|down|status|env}" >&2
    exit 2
    ;;
esac
