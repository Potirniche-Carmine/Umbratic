#!/usr/bin/env bash
# Checks the tools the Mac app needs, then installs its JavaScript, Ruby and CocoaPods dependencies.
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo 'The Umbratic Mac app can only be set up on macOS.' >&2; exit 1; }
cd "$(dirname "$0")/.."
source scripts/macos-env.sh
missing=0
if ! xcodebuild -version >/dev/null 2>&1; then
  echo 'Xcode: install it from the Mac App Store, open it once, and run: sudo xcode-select -s /Applications/Xcode.app' >&2
  missing=1
fi
if ! umbratic_has_supported_node; then
  echo 'Node 20 or newer: brew install node@22' >&2
  missing=1
fi
if ! umbratic_has_supported_ruby; then
  echo 'Ruby 3.3 or newer: brew install ruby' >&2
  missing=1
elif ! command -v bundle >/dev/null 2>&1; then
  echo 'Bundler: gem install bundler' >&2
  missing=1
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo 'Rust: curl --proto =https --tlsv1.2 -sSf https://sh.rustup.rs | sh' >&2
  missing=1
fi
[[ "$missing" == 0 ]] || { echo 'Install what is listed above, then run this script again.' >&2; exit 1; }
npm ci
bundle config set --local path vendor/bundle
bundle install
umbratic_pod_install
printf '\nDependencies ready. Run bash scripts/build-macos.sh to build build/current/Umbratic.app, or bash scripts/run-macos.sh to develop.\n'
