#!/usr/bin/env bash
# Builds the Release app: its JavaScript bundled inside, the engine beside its executable, the trusted update
# helper in Contents/Helpers and the dependency notices in Contents/Resources/Notices, then signs it
# (ad hoc unless UMBRATIC_MACOS_SIGN_IDENTITY names a Developer ID Application certificate).
#
# This Mac's CPU: build/current/Umbratic.app. UMBRATIC_BUILD_ARCH=arm64|x64 builds for the other Mac CPU;
# that app is kept apart, in .build/macos-<arch>/Umbratic.app.
# UMBRATIC_SKIP_TESTS=1 skips the type check and the native tests (the release script runs them once).
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo 'The Umbratic Mac app can only be built on macOS.' >&2; exit 1; }
cd "$(dirname "$0")/.."
source scripts/macos-env.sh
umbratic_require_dependencies
node scripts/ci/check-version.mjs
host_arch="$(uname -m)"
arch="${UMBRATIC_BUILD_ARCH:-$host_arch}"
[[ "$arch" != x64 ]] || arch=x86_64
case "$arch" in
  arm64) rust_target=aarch64-apple-darwin ;;
  x86_64) rust_target=x86_64-apple-darwin ;;
  *) printf 'Unsupported Mac architecture: %s\n' "$arch" >&2; exit 1 ;;
esac
# The engine is always built for an explicit target, so its path is the same for either CPU.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
if [[ "$arch" == "$host_arch" ]]; then
  derived=.build/xcode-$arch app=build/current/Umbratic.app
else
  derived=.build/xcode-$arch app=".build/macos-${arch/x86_64/x64}/Umbratic.app"
  rustup target add "$rust_target"
fi
# Procedural macros are compiled unoptimized for the host; stripping those
# yields libraries that macOS 27 refuses to load.
export CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_STRIP=none
# The offline notice collector resolves the complete target dependency graph.
cargo fetch --locked --target "$rust_target"
MACOSX_DEPLOYMENT_TARGET=14.0 cargo build --release --locked -p umbratic-engine --target "$rust_target"
engine="$CARGO_TARGET_DIR/$rust_target/release/umbratic-engine"
[[ "$(lipo -archs "$engine")" == "$arch" ]] || { printf 'The engine was not built for %s.\n' "$arch" >&2; exit 1; }
if [[ "${UMBRATIC_SKIP_TESTS:-0}" != 1 ]]; then
  npm run typecheck
  node scripts/test-native.mjs
fi
mkdir -p .build build
# Metro copies assets incrementally; clear stale raster files before bundling.
rm -rf "$derived/Build/Products/Release/Umbratic.app/Contents/Resources/assets"
log=".build/macos-build-$arch.log"
echo "Building the app for $arch with Xcode (log: $log)…"
xcodebuild -workspace macos/Umbratic.xcworkspace -scheme Umbratic-macOS -configuration Release \
  -derivedDataPath "$derived" -jobs "${UMBRATIC_BUILD_JOBS:-8}" CODE_SIGNING_ALLOWED=NO "ARCHS=$arch" ONLY_ACTIVE_ARCH=NO build \
  > "$log" 2>&1 || { grep -E -A4 '(^|: )(fatal )?error: ' "$log" | head -80; tail -20 "$log"; echo "xcodebuild failed; the full log is $log." >&2; exit 1; }
stage_dir=".build/.staging-$arch"
stage_app="$stage_dir/Umbratic.app"
rm -rf "$stage_dir"
mkdir -p "$stage_dir" "$(dirname "$app")"
/usr/bin/ditto "$derived/Build/Products/Release/Umbratic.app" "$stage_app"
install -m 755 "$engine" "$stage_app/Contents/MacOS/umbratic-engine"
mkdir -p "$stage_app/Contents/Helpers"
xcrun clang++ -arch "$arch" -std=c++17 -fobjc-arc -mmacosx-version-min=14.0 \
  native/macos/UMUpdateSupport.mm native/macos/UMUpdateHelper.mm \
  -framework Foundation -framework AppKit -framework Security -framework CoreServices -lz \
  -o "$stage_app/Contents/Helpers/UmbraticUpdateHelper"
for executable in Umbratic umbratic-engine; do
  [[ "$(lipo -archs "$stage_app/Contents/MacOS/$executable")" == "$arch" ]] || { printf '%s was not built for %s.\n' "$executable" "$arch" >&2; exit 1; }
done
node scripts/collect-notices.mjs "$stage_app/Contents/Resources/Notices" --target "$rust_target"
node scripts/macos/sign-app.mjs "$stage_app"
if [[ "$arch" == "$host_arch" ]]; then
  rm -rf build/current build/Umbratic.app
  if [[ "${UMBRATIC_RELEASE:-0}" != 1 ]]; then
    rm -rf .build/macos-* .build/package-macos-* .build/release-*
  fi
  mkdir -p build/current
  mv "$stage_app" "$app"
  # Point local build/current/ launches at the isolated dev/test database; install-app.sh and package-macos.sh
  # copy only Umbratic.app, so installed and packaged builds keep using the production data folder.
  dev_home="${UMBRATIC_HOME:-$HOME/Library/Application Support/Umbratic-Dev}"
  mkdir -p "$dev_home"
  printf '%s\n' "$dev_home" > build/current/umbratic-root.txt
  find build -mindepth 1 -maxdepth 1 ! -name current ! -name .DS_Store -exec rm -rf {} +
else
  rm -rf "$app"
  mv "$stage_app" "$app"
fi
rm -rf "$stage_dir"
printf '\nBuilt %s/%s\n' "$PWD" "$app"
