#!/usr/bin/env bash
# Packages a built Umbratic.app for one Mac CPU into dist/packages:
#   Umbratic-macos-<arch>.tar.gz  the app alone, which the in-app updater downloads
#   Umbratic-macos-<arch>.dmg     the installer people download
# each with a .sha256 beside it.
#
# UMBRATIC_PACKAGE_ARCH=arm64|x64   the CPU (default: this Mac's); the app is build/current/Umbratic.app for this Mac's
#                                   CPU and .build/macos-<arch>/Umbratic.app for the other, built first if missing
# UMBRATIC_MACOS_APP_SOURCE=/abs    package this app instead
# UMBRATIC_MACOS_SIGN_IDENTITY      a Developer ID Application certificate in the keychain (name or SHA-1);
#                                   without it the package is signed ad hoc, for this Mac only
# UMBRATIC_NOTARY_PROFILE           a notarytool keychain profile: notarize and staple the app before packaging
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo 'Umbratic for Mac can only be packaged on macOS.' >&2; exit 1; }
cd "$(dirname "$0")/.."
node scripts/ci/check-version.mjs
host_arch="$(uname -m)"
[[ "$host_arch" != x86_64 ]] || host_arch=x64
arch="${UMBRATIC_PACKAGE_ARCH:-$host_arch}"
[[ "$arch" != x86_64 ]] || arch=x64
case "$arch" in arm64|x64) ;; *) printf 'Unsupported Mac architecture: %s\n' "$arch" >&2; exit 1 ;; esac
native_arch="$arch"
[[ "$native_arch" != x64 ]] || native_arch=x86_64
if [[ -n "${UMBRATIC_MACOS_APP_SOURCE:-}" ]]; then
  app_source="$UMBRATIC_MACOS_APP_SOURCE"
  [[ "$app_source" = /* && -d "$app_source" ]] || { printf 'UMBRATIC_MACOS_APP_SOURCE must be an existing, absolute app path.\n' >&2; exit 1; }
else
  if [[ "$arch" == "$host_arch" ]]; then app_source="$PWD/build/current/Umbratic.app"; else app_source="$PWD/.build/macos-$arch/Umbratic.app"; fi
  [[ -d "$app_source" ]] || UMBRATIC_BUILD_ARCH="$arch" bash scripts/build-macos.sh
fi
app_source="$(cd "$app_source" && pwd -P)"
for executable in MacOS/Umbratic MacOS/umbratic-engine Helpers/UmbraticUpdateHelper; do
  [[ -x "$app_source/Contents/$executable" ]] || { printf 'The app has no %s; rebuild it.\n' "$executable" >&2; exit 1; }
  [[ "$(lipo -archs "$app_source/Contents/$executable")" == "$native_arch" ]] || { printf '%s does not match the package CPU (%s).\n' "$executable" "$arch" >&2; exit 1; }
done
codesign --verify --strict "$app_source/Contents/Helpers/UmbraticUpdateHelper"
codesign --verify --deep --strict "$app_source"
version="$(node -p "require('./package.json').version")"
app_version="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$app_source/Contents/Info.plist")"
[[ "$app_version" == "$version" ]] || { printf 'App version does not match package.json; rebuild the app.\n' >&2; exit 1; }
stage="$PWD/.build/package-macos-$arch"
case "$app_source/" in "$stage/"*) printf 'Choose an app source outside the packaging staging folder.\n' >&2; exit 1 ;; esac
rm -rf "$stage"
mkdir -p "$stage" dist/packages
/usr/bin/ditto "$app_source" "$stage/Umbratic.app"
# The build collected the notices for this CPU's Rust target; check that, rather than collect them again here,
# where the other CPU's engine dependencies may differ.
node --input-type=module - "$stage/Umbratic.app/Contents/Resources/Notices/manifest.json" "$arch" <<'JAVASCRIPT'
import fs from 'node:fs';
const manifest = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
const target = process.argv[3] === 'arm64' ? 'aarch64-apple-darwin' : 'x86_64-apple-darwin';
if (manifest.generator !== 'umbratic-collect-notices-v1' || manifest.cargoTarget !== target || !Array.isArray(manifest.packages) || !manifest.packages.length)
  throw new Error('The app must contain the dependency notices for its CPU. Rebuild it with scripts/build-macos.sh.');
JAVASCRIPT
# Sign the final bundle (nested code first), then notarize and staple it when asked. Nothing in the app
# changes after this point.
printf 'Signing Umbratic (%s)…\n' "$arch"
node scripts/macos/sign-app.mjs "$stage/Umbratic.app" --json > "$stage/signing.json"
if [[ -n "${UMBRATIC_NOTARY_PROFILE:-}" ]]; then
  printf 'Notarizing Umbratic (%s) with Apple (profile: %s)…\n' "$arch" "$UMBRATIC_NOTARY_PROFILE"
  node scripts/macos/notarize-app.mjs "$stage/Umbratic.app" --json > "$stage/notarization.json"
else
  printf '{"status":"Not requested","stapled":false,"assessment":"not checked"}\n' > "$stage/notarization.json"
fi
printf 'Creating packages for %s…\n' "$arch"
COPYFILE_DISABLE=1 tar -czf "dist/packages/Umbratic-macos-$arch.tar.gz" -C "$stage" Umbratic.app
# Lay the installer window out with dmgbuild: the app on the left, the Applications shortcut on the right and
# dmgbuild's arrow between them. The tool is kept in an ignored local environment so nothing is installed
# system-wide. dmgbuild 2 creates the image with `diskutil image` rather than deprecated hdiutil verbs.
# Serialize dmg-tools setup and DMG mounting so arm64 and x64 packaging can run in parallel safely.
dmg_lock="$PWD/.build/.dmg-build.lock"
dmg_lock_held=0
release_dmg_lock() {
  if [[ "$dmg_lock_held" == 1 ]]; then rm -rf "$dmg_lock"; dmg_lock_held=0; fi
}
trap release_dmg_lock EXIT
trap 'release_dmg_lock; exit 130' INT
trap 'release_dmg_lock; exit 143' TERM
while ! mkdir "$dmg_lock" 2>/dev/null; do
  holder="$(cat "$dmg_lock/pid" 2>/dev/null || true)"
  if [[ -n "$holder" ]] && ! kill -0 "$holder" 2>/dev/null; then
    rm -rf "$dmg_lock"
    continue
  fi
  sleep 0.2
done
dmg_lock_held=1
printf '%s\n' "$$" > "$dmg_lock/pid"
dmg_tools="$PWD/.build/dmg-tools"
dmgbuild_version=2.0.0
if [[ "$("$dmg_tools/bin/python" -c 'import importlib.metadata as m; print(m.version("dmgbuild"))' 2>/dev/null)" != "$dmgbuild_version" ]]; then
  rm -rf "$dmg_tools"
  python3 -m venv "$dmg_tools"
  "$dmg_tools/bin/pip" install --quiet --disable-pip-version-check "dmgbuild==$dmgbuild_version"
fi
rm -f "dist/packages/Umbratic-macos-$arch.dmg"
"$dmg_tools/bin/dmgbuild" -s scripts/macos/dmg-settings.py -D "app=$stage/Umbratic.app" \
  Umbratic "dist/packages/Umbratic-macos-$arch.dmg" >/dev/null
release_dmg_lock
for extension in tar.gz dmg; do
  (cd dist/packages && shasum -a 256 "Umbratic-macos-$arch.$extension" > "Umbratic-macos-$arch.$extension.sha256")
done
node --input-type=module - "$stage" <<'JAVASCRIPT'
import fs from 'node:fs';
import path from 'node:path';
const stage = process.argv[2];
const signing = JSON.parse(fs.readFileSync(path.join(stage, 'signing.json'), 'utf8'));
const notarization = JSON.parse(fs.readFileSync(path.join(stage, 'notarization.json'), 'utf8'));
console.log(signing.developerID ? `Signed with ${signing.name}. Notarization: ${notarization.status}.` : 'Development package (ad hoc signature): it opens only on this Mac.');
JAVASCRIPT
printf 'Installer: dist/packages/Umbratic-macos-%s.dmg\n' "$arch"
printf 'Automatic update: dist/packages/Umbratic-macos-%s.tar.gz\n' "$arch"
