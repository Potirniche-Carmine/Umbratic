#!/usr/bin/env bash
# Development: builds the interface for the browser, the engine and the Linux app in debug, and runs the app on the
# development data folder (UMBRATIC_HOME, by default ~/.local/share/umbratic-dev). Close the window or press Ctrl-C
# to stop.
set -euo pipefail
[[ "$(uname -s)" == Linux ]] || { echo 'The Linux app can only be run on Linux.' >&2; exit 1; }
cd "$(dirname "$0")/.."
target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
[[ -d node_modules ]] || npm ci
npm run build:web
cargo build -p umbratic-engine -p umbratic-linux
dev_home="${UMBRATIC_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/umbratic-dev}"
mkdir -p "$dev_home"
UMBRATIC_HOME="$dev_home" UMBRATIC_ENGINE="$target_dir/debug/umbratic-engine" UMBRATIC_WEB="$PWD/build/web" \
  exec "$target_dir/debug/umbratic"
