#!/usr/bin/env bash
# Development: builds the engine in debug, starts Metro if it is not running, then builds and runs the
# Debug app, which loads its JavaScript from Metro and runs target/debug/umbratic-engine.
# Quit the app (⌘Q) or press Ctrl-C to stop; a Metro this script started stops with it.
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo 'The Umbratic Mac app can only be run on macOS.' >&2; exit 1; }
cd "$(dirname "$0")/.."
source scripts/macos-env.sh
umbratic_require_dependencies
target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
MACOSX_DEPLOYMENT_TARGET=14.0 cargo build -p umbratic-engine
mkdir -p .build
metro_running() { curl -fsS --max-time 2 http://localhost:8081/status 2>/dev/null | grep -q 'packager-status:running'; }
if ! metro_running; then
  echo 'Starting Metro (log: .build/metro.log)…'
  npx react-native start > .build/metro.log 2>&1 &
  metro=$!
  trap 'kill "$metro" 2>/dev/null || true' EXIT
  for _ in $(seq 60); do metro_running && break; sleep 1; done
  metro_running || { tail -40 .build/metro.log; echo 'Metro did not start; see .build/metro.log.' >&2; exit 1; }
fi
derived=.build/macos-debug
echo 'Building the Debug app with Xcode (log: .build/macos-debug.log)…'
xcodebuild -workspace macos/Umbratic.xcworkspace -scheme Umbratic-macOS -configuration Debug \
  -derivedDataPath "$derived" CODE_SIGNING_ALLOWED=NO build \
  > .build/macos-debug.log 2>&1 || { tail -80 .build/macos-debug.log; echo 'xcodebuild failed; the full log is .build/macos-debug.log.' >&2; exit 1; }
app="$derived/Build/Products/Debug/Umbratic.app"
codesign --force --deep --sign - "$app"
dev_home="${UMBRATIC_HOME:-$HOME/Library/Application Support/Umbratic-Dev}"
mkdir -p "$dev_home"
UMBRATIC_HOME="$dev_home" UMBRATIC_ENGINE="$target_dir/debug/umbratic-engine" "$app/Contents/MacOS/Umbratic"
