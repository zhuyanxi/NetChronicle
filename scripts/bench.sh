#!/usr/bin/env bash
# NC-015 one-click performance benchmark for NetChronicle.
#
# Builds the release `nc-core` benchmark example, runs one deterministic
# fixture profile, prints the summary table on stdout and writes a JSON report
# (default: target/bench/performance-<profile>.json).
#
#   ./scripts/bench.sh --profile smoke
#   ./scripts/bench.sh --profile full --out docs/performance-baseline.json
#   ./scripts/bench.sh --profile full --keep-dir /tmp/nc-bench-data
#
# Profiles:
#   smoke   small fixture (~1k entities, ~5k relations, 6 metric windows); a
#           manual/CI gate. Exercises every benchmark routine.
#   full    scale baseline (~10k entities, ~100k relations, 10 metric windows).
#           Manual only; refresh docs/performance-baseline.json with --out.
#
# Options:
#   --profile NAME    smoke (default) or full
#   --out PATH        JSON report path (default target/bench/performance-<profile>.json)
#   --keep-dir PATH   keep a server-compatible data directory at PATH for
#                     console validation (PATH must not exist; engine is PATH/engine)
#   -h, --help        show this help
#
# Environment: the script captures host/toolchain metadata into NC_BENCH_*
# variables that the example embeds in the report. No network access or new
# dependencies are used.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT_DIR="$(pwd)"

usage() {
  sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'
}

profile="smoke"
out=""
keep_dir=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile|-p)
      [[ $# -ge 2 ]] || { echo "bench.sh: $1 needs a value" >&2; exit 2; }
      profile="$2"
      shift 2
      ;;
    --out|-o)
      [[ $# -ge 2 ]] || { echo "bench.sh: $1 needs a value" >&2; exit 2; }
      out="$2"
      shift 2
      ;;
    --keep-dir)
      [[ $# -ge 2 ]] || { echo "bench.sh: $1 needs a value" >&2; exit 2; }
      keep_dir="$2"
      shift 2
      ;;
    --help|-h)
      usage
      exit 0
      ;;
    *)
      echo "bench.sh: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$profile" in
  smoke|full) ;;
  *)
    echo "bench.sh: unknown profile '$profile' (expected: smoke or full)" >&2
    exit 2
    ;;
esac

if [[ -z "$out" ]]; then
  out="target/bench/performance-${profile}.json"
fi

if [[ -n "$keep_dir" && -e "$keep_dir" ]]; then
  echo "bench.sh: --keep-dir $keep_dir already exists; choose a fresh path" >&2
  exit 2
fi

# ---- host / toolchain metadata embedded in the report ---------------------
export NC_BENCH_RUSTC="$(rustc --version 2>/dev/null || echo unknown)"
export NC_BENCH_CARGO="$(cargo --version 2>/dev/null || echo unknown)"
export NC_BENCH_HOST="$(uname -srm 2>/dev/null || echo unknown)"
if command -v sw_vers >/dev/null 2>&1; then
  export NC_BENCH_OS_VERSION="macOS $(sw_vers -productVersion 2>/dev/null || echo unknown) ($(sw_vers -buildVersion 2>/dev/null || echo unknown))"
elif [[ -r /etc/os-release ]]; then
  export NC_BENCH_OS_VERSION="$(. /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-unknown}")"
else
  export NC_BENCH_OS_VERSION="unknown"
fi
if command -v sysctl >/dev/null 2>&1 && sysctl -n machdep.cpu.brand_string >/dev/null 2>&1; then
  export NC_BENCH_CPU="$(sysctl -n machdep.cpu.brand_string)"
elif command -v lscpu >/dev/null 2>&1; then
  export NC_BENCH_CPU="$(lscpu | sed -n 's/^Model name:[[:space:]]*//p' | head -1)"
else
  export NC_BENCH_CPU="unknown"
fi
export NC_BENCH_GIT="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
if [[ -n "$(git status --porcelain --untracked-files=no 2>/dev/null | head -1)" ]]; then
  export NC_BENCH_GIT_DIRTY="yes"
else
  export NC_BENCH_GIT_DIRTY="no"
fi
command_label="scripts/bench.sh --profile ${profile} --out ${out}"
if [[ -n "$keep_dir" ]]; then
  command_label="${command_label} --keep-dir ${keep_dir}"
fi
export NC_BENCH_COMMAND="$command_label"

# ---- build + run the release example --------------------------------------
echo "NC-015 benchmark: profile=${profile} report=${out}"
bench_args=(--profile "$profile" --out "$out")
if [[ -n "$keep_dir" ]]; then
  bench_args+=(--keep-dir "$keep_dir")
fi

# `cargo run` builds the example in release mode first; stdout stays reserved
# for the benchmark summary table.
cargo run --release --quiet -p nc-core --example bench -- "${bench_args[@]}"

if [[ "${out}" = /* ]]; then
  echo "Done. Report: ${out}"
else
  echo "Done. Report: ${ROOT_DIR}/${out}"
fi
