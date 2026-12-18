#!/usr/bin/env bash
# Development: starts Metro if it is not running, builds the Debug iPhone app, and opens it in the iOS Simulator
# (the booted one, or SIMULATOR="<name>"). Pair it with a computer by a link: umbratic://pair?... in Safari on the
# Simulator, or `xcrun simctl openurl booted "<link>"`. For a phone without a computer, see scripts/remote/mock-computer.mjs.
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo 'The iPhone app can only be run on macOS.' >&2; exit 1; }
cd "$(dirname "$0")/.."
source scripts/macos-env.sh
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
app="$(bash scripts/build-ios.sh)"
device="${SIMULATOR:-booted}"
if [[ "$device" != booted ]]; then xcrun simctl boot "$device" 2>/dev/null || true; fi
open -a Simulator
xcrun simctl install "$device" "$app"
xcrun simctl launch "$device" ai.umbratic.app.ios
if [[ -n "${metro:-}" ]]; then
  echo 'The app is running in the Simulator; Metro runs until Ctrl-C.'
  wait "$metro"
fi
