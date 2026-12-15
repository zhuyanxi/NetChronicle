#!/usr/bin/env bash
# Build the console binary and write its Topcoat asset bundle next to it.
#
#   scripts/bundle.sh            # debug build + bundle into target/debug/assets
#   scripts/bundle.sh --release  # release build + bundle into target/release/assets
#   scripts/bundle.sh --profile NAME
#
# The bundle contains the hashed CSS/JS assets and the Topcoat browser runtime.
# `AssetBundle::load()` looks for it next to the executable, so both `cargo run`
# and the test harnesses need this step once after a build. Bundling uses the
# small `tools/bundle` helper crate, which vendors Topcoat's own asset bundler
# and avoids requiring a separately installed `topcoat` CLI.
set -euo pipefail

cd "$(dirname "$0")/.."

profile_dir="debug"
if [[ "${1:-}" == "--release" ]]; then
  profile_dir="release"
elif [[ "${1:-}" == "--profile" && -n "${2:-}" ]]; then
  profile_dir="$2"
fi

cargo build "$@" --bin netchronicle-console
cargo run --quiet --manifest-path tools/bundle/Cargo.toml --locked -- \
  "./target/${profile_dir}/netchronicle-console" \
  "./target/${profile_dir}/assets"

echo "asset bundle ready: target/${profile_dir}/assets"
