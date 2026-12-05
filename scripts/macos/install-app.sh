#!/usr/bin/env bash
# Installs an Umbratic.app into /Applications (or --destination DIR), replacing the one there in a way that
# can be undone: the new app is copied and verified beside it first, and the old one is put back if anything fails.
# Usage: bash scripts/macos/install-app.sh /path/Umbratic.app [--no-launch] [--destination DIR]
set -euo pipefail
source_app=
launch=1
folder=/Applications
while (($#)); do
  case "$1" in
    --no-launch) launch=0 ;;
    --destination)
      [[ $# -ge 2 ]] || { printf 'Usage: --destination DIR\n' >&2; exit 1; }
      folder="$2"
      shift ;;
    --*) printf 'Unknown option: %s\n' "$1" >&2; exit 1 ;;
    *) source_app="$1" ;;
  esac
  shift
done
[[ -n "$source_app" ]] || { printf 'Usage: bash scripts/macos/install-app.sh /path/Umbratic.app [--no-launch] [--destination DIR]\n' >&2; exit 1; }
[[ "$folder" == /* ]] || { printf 'The destination must be an absolute folder.\n' >&2; exit 1; }
[[ -d "$folder" ]] || { printf 'The destination folder does not exist: %s\n' "$folder" >&2; exit 1; }
[[ -f "$source_app/Contents/Info.plist" && -x "$source_app/Contents/MacOS/Umbratic" && -x "$source_app/Contents/MacOS/umbratic-engine" ]] \
  || { printf 'The Umbratic app bundle is incomplete.\n' >&2; exit 1; }
destination="$folder/Umbratic.app"
# Only an Umbratic installed at this destination matters; a development build elsewhere may keep running.
if pgrep -f "^$destination/Contents/MacOS/" >/dev/null; then
  printf 'Quit Umbratic, then run the installer again.\n' >&2
  exit 1
fi
codesign --verify --deep --strict "$source_app"
installation="$(mktemp -d "$folder/.Umbratic-install.XXXXXX")"
committed=0
cleanup() {
  result=$?
  trap - EXIT
  if [[ "$committed" != 1 && -d "$installation/previous.app" ]]; then
    rm -rf "$destination"
    if ! mv "$installation/previous.app" "$destination"; then
      printf 'Could not restore the previous app. It is saved in %s/previous.app\n' "$installation" >&2
      exit 1
    fi
  fi
  rm -rf "$installation"
  exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# Stage and verify the complete replacement before touching the installed app.
# Replacing the bundle also removes files that disappeared in a newer version.
ditto "$source_app" "$installation/Umbratic.app"
codesign --verify --deep --strict "$installation/Umbratic.app"
if [[ -e "$destination" ]]; then mv "$destination" "$installation/previous.app"; fi
mv "$installation/Umbratic.app" "$destination"
committed=1
printf 'Installed Umbratic in %s\n' "$destination"
if [[ "$launch" == 1 ]]; then open -a "$destination"; fi
