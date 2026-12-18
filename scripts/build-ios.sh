#!/usr/bin/env bash
# Builds the iPhone app for the iOS Simulator and prints the path of the .app.
#   bash scripts/build-ios.sh            Debug, with its JavaScript inside: it runs without Metro, and still takes
#                                        Metro's when Metro is running.
#   bash scripts/build-ios.sh --release  Release, as people get it (pairing with a relay on this Mac is refused).
# Installs the pods first when ios/Pods is missing or older than ios/Podfile.lock. Signed to run on this Mac only, which
# the Keychain needs; a build for a real
# iPhone is made in Xcode (ios/Umbratic.xcworkspace) with a team chosen under Signing & Capabilities.
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo 'The iPhone app can only be built on macOS.' >&2; exit 1; }
cd "$(dirname "$0")/.."
source scripts/macos-env.sh
export UMBRATIC_IOS=1
configuration=Debug
[[ "${1:-}" == --release ]] && configuration=Release
if [[ ! -d ios/Pods || ios/Podfile.lock -nt ios/Pods/Manifest.lock ]]; then
  echo 'Installing the pods (log: .build/ios-pods.log)…' >&2
  mkdir -p .build
  # React Native's generated sources first: the pods include them (as umbratic_pod_install does for the Mac).
  { rm -rf ios/build/generated/ios \
    && node node_modules/react-native/scripts/generate-codegen-artifacts.js -p "$PWD" -o "$PWD/ios" -t ios \
    && (cd ios && RCT_IGNORE_PODS_DEPRECATION=1 pod install); } > .build/ios-pods.log 2>&1 \
    || { tail -40 .build/ios-pods.log; echo 'pod install failed; see .build/ios-pods.log.' >&2; exit 1; }
fi
derived=.build/ios-sim
mkdir -p .build
echo "Building the $configuration app for the Simulator (log: .build/ios-$configuration.log)…" >&2
FORCE_BUNDLING=1 xcodebuild -workspace ios/Umbratic.xcworkspace -scheme Umbratic-iOS -configuration "$configuration" \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' -derivedDataPath "$derived" \
  CODE_SIGN_IDENTITY=- build > ".build/ios-$configuration.log" 2>&1 \
  || { grep -E 'error:|BUILD FAILED' ".build/ios-$configuration.log" | head -40; echo "xcodebuild failed; see .build/ios-$configuration.log." >&2; exit 1; }
echo "$PWD/$derived/Build/Products/$configuration-iphonesimulator/Umbratic.app"
