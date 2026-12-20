#!/usr/bin/env bash
# Installs Umbratic for this user from the latest GitHub release, or updates it when run again:
#   curl -fsSL https://raw.githubusercontent.com/Potirniche-Carmine/Umbratic/main/scripts/install-linux.sh | bash
# Removes it again (your teams and messages stay):
#   curl -fsSL https://raw.githubusercontent.com/Potirniche-Carmine/Umbratic/main/scripts/install-linux.sh | bash -s -- --uninstall
#
# The app goes to ~/.local/lib/umbratic, the command to ~/.local/bin/umbratic, and the menu entry and icon to
# ~/.local/share. The archive is checked against the SHA-256 digest GitHub reports for it. No sudo.
# ~/.local/share/umbratic is Umbratic's data folder (the engine's), which this never touches.
#
# For checks: UMBRATIC_INSTALL_PREFIX replaces ~/.local; UMBRATIC_INSTALL_URL with UMBRATIC_INSTALL_SHA256 installs
# that archive instead of the latest release's.
set -euo pipefail

repository=Potirniche-Carmine/Umbratic
prefix="${UMBRATIC_INSTALL_PREFIX:-$HOME/.local}"
app="$prefix/lib/umbratic"
bin="$prefix/bin"
applications="$prefix/share/applications"
icons="$prefix/share/icons/hicolor"
icon="$icons/512x512/apps/umbratic.png"
work=""

fail() { printf 'Umbratic: %s\n' "$*" >&2; exit 1; }

refresh_menus() {
  if command -v update-desktop-database > /dev/null; then update-desktop-database -q "$applications" 2> /dev/null || true; fi
  if command -v gtk-update-icon-cache > /dev/null; then gtk-update-icon-cache -q -t "$icons" 2> /dev/null || true; fi
}

uninstall_app() {
  if [[ -L "$bin/umbratic" && "$(readlink "$bin/umbratic")" == "$app/"* ]]; then rm -f "$bin/umbratic"; fi
  rm -rf "$app"
  rm -f "$applications/umbratic.desktop" "$icon"
  refresh_menus
  echo "Umbratic is uninstalled. Your teams and messages are still in ${XDG_DATA_HOME:-$HOME/.local/share}/umbratic."
}

# The release's tag and the archive's digest, from GitHub's API. Its JSON lists each asset's name before its digest.
latest() {
  local asset="$1" json tag digest
  json="$(curl -fsSL --retry 3 -H 'Accept: application/vnd.github+json' "https://api.github.com/repos/$repository/releases/latest")" \
    || fail "Could not reach GitHub. Check your connection and try again."
  tag="$(grep -oE '"tag_name": *"[^"]*"' <<< "$json" | head -n 1 | sed -E 's/.*"([^"]*)"$/\1/' || true)"
  digest="$(grep -oE '"(name|digest)": *("[^"]*"|null)' <<< "$json" \
    | awk -F '": *' -v name="\"$asset\"" '!found && $1 == "\"name" && $2 == name { found = 1; next } found && $1 == "\"digest" { print $2; exit }' \
    | grep -oE '[0-9a-f]{64}' || true)"
  [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "GitHub returned no release. Try again later."
  [[ -n "$digest" ]] || fail "The latest release ($tag) has no $asset."
  printf '%s %s\n' "$tag" "$digest"
}

desktop_exec() {
  # A path with characters the desktop entry format reserves is quoted.
  if [[ "$1" =~ ^[A-Za-z0-9/._+-]+$ ]]; then printf '%s' "$1"; else printf '"%s"' "$1"; fi
}

install_app() {
  [[ "$(uname -s)" == Linux ]] || fail "This installs Umbratic on Linux. For macOS and Windows: https://github.com/$repository/releases/latest"
  local arch
  case "$(uname -m)" in
    x86_64 | amd64) arch=x64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) fail "Umbratic runs on x86_64 and aarch64 Linux, not $(uname -m)." ;;
  esac
  command -v curl > /dev/null || fail "Install curl first."
  command -v sha256sum > /dev/null || fail "Install sha256sum (coreutils) first."

  local asset="Umbratic-linux-$arch.tar.gz" url expected version
  if [[ -n "${UMBRATIC_INSTALL_URL:-}" ]]; then
    url="$UMBRATIC_INSTALL_URL" expected="${UMBRATIC_INSTALL_SHA256:?UMBRATIC_INSTALL_URL needs UMBRATIC_INSTALL_SHA256}" version=""
  else
    local found
    found="$(latest "$asset")"
    version="${found%% *}" expected="${found#* }"
    url="https://github.com/$repository/releases/download/$version/$asset"
  fi

  # Unpacked beside its destination, so the new version replaces the old with a rename.
  mkdir -p "$prefix/lib"
  work="$(mktemp -d "$prefix/lib/.umbratic-install.XXXXXX")"
  trap 'rm -rf "$work"' EXIT
  echo "Downloading Umbratic ${version:-from $url}…"
  curl -fL --retry 3 --proto-redir '=https' --progress-bar -o "$work/$asset" "$url" || fail "Could not download $url."
  local actual
  actual="$(sha256sum "$work/$asset" | cut -d ' ' -f 1)"
  [[ "$actual" == "$expected" ]] || fail "The download does not match its SHA-256 digest ($actual, expected $expected). Nothing was changed."
  tar -xzf "$work/$asset" -C "$work" --no-same-owner
  [[ -x "$work/umbratic/umbratic" && -x "$work/umbratic/umbratic-engine" && -d "$work/umbratic/web" ]] \
    || fail "The archive is not an Umbratic build. Nothing was changed."

  if [[ -e "$app" ]]; then mv "$app" "$work/previous"; fi
  if ! mv "$work/umbratic" "$app"; then
    if [[ -e "$work/previous" ]]; then mv "$work/previous" "$app"; fi
    fail "Could not install into $app. The previous version is still there."
  fi

  mkdir -p "$bin" "$applications" "$(dirname "$icon")"
  ln -sfn "$app/umbratic" "$bin/umbratic"
  local exec_path
  exec_path="$(desktop_exec "$app/umbratic")"
  # The menu entry starts this copy by its full path: the menu may not see ~/.local/bin on PATH.
  local line arguments
  while IFS= read -r line || [[ -n "$line" ]]; do
    if [[ "$line" == Exec=* ]]; then
      arguments="${line#Exec=}" && arguments="${arguments#"${arguments%% *}"}"
      line="Exec=$exec_path$arguments"
    fi
    printf '%s\n' "$line"
  done < "$app/umbratic.desktop" > "$work/umbratic.desktop"
  mv "$work/umbratic.desktop" "$applications/umbratic.desktop"
  cp "$app/umbratic.png" "$work/umbratic.png"
  mv "$work/umbratic.png" "$icon"
  refresh_menus

  echo "Installed Umbratic${version:+ ${version#v}}. Open it from your app menu, or run: umbratic"
  case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "Add $bin to your PATH to run umbratic from a terminal, for example: echo 'export PATH=\"$bin:\$PATH\"' >> ~/.bashrc" ;;
  esac
  local missing=""
  if command -v ldd > /dev/null; then missing="$(ldd "$app/umbratic" "$app/umbratic-engine" 2> /dev/null | awk '/not found/ { print $1 }' | sort -u | tr '\n' ' ' || true)"; fi
  if [[ -n "$missing" ]]; then
    local id=""
    # shellcheck disable=SC1091
    if [[ -r /etc/os-release ]]; then id="$(. /etc/os-release && echo " ${ID:-} ${ID_LIKE:-} ")"; fi
    echo "Umbratic needs WebKitGTK 4.1, GTK 3 and ALSA, which this computer lacks (${missing% }). Install them with:"
    case "$id" in
      *" arch "*) echo "  sudo pacman -S --needed webkit2gtk-4.1 gtk3 alsa-lib" ;;
      *" debian "* | *" ubuntu "*) echo "  sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libasound2" ;;
      *" fedora "* | *" rhel "*) echo "  sudo dnf install webkit2gtk4.1 gtk3 alsa-lib" ;;
      *) echo "  your package manager (webkit2gtk-4.1, gtk3, alsa-lib)" ;;
    esac
  fi
}

main() {
  case "${1:-}" in
    "") install_app ;;
    --uninstall) uninstall_app ;;
    -h | --help) echo "Installs or updates Umbratic in ~/.local; --uninstall removes it (your teams and messages stay)." ;;
    *) fail "Unknown option: $1 (use --uninstall, or nothing to install or update)" ;;
  esac
}

main "$@"
