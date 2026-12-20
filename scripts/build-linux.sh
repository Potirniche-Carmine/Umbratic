#!/usr/bin/env bash
# Builds Umbratic for Linux on this machine's architecture and packages it as
# dist/packages/Umbratic-linux-<x64|arm64>.tar.gz, holding one folder, umbratic/:
#   umbratic            the app (apps/linux), which runs the engine and the page beside it
#   umbratic-engine     the engine, which looks in lib/ first for the libraries it needs
#   lib/libasound.so.2  ALSA, which the engine links for dictation, so a server without sound starts it too
#   web/                the interface (npm run build:web)
#   umbratic.desktop    the launcher entry (Exec=umbratic, Icon=umbratic)
#   umbratic.png        the 512x512 icon
#   LICENSE
# Needs Rust, Node 20 or later, pkg-config, and the WebKitGTK 4.1, GTK 3 and ALSA development files
# (Arch: webkit2gtk-4.1 gtk3 alsa-lib; Ubuntu/Debian: libwebkit2gtk-4.1-dev libgtk-3-dev libasound2-dev).
set -euo pipefail
[[ "$(uname -s)" == Linux ]] || { echo 'The Linux app can only be built on Linux.' >&2; exit 1; }
cd "$(dirname "$0")/.."
case "$(uname -m)" in
  x86_64 | amd64) arch=x64 ;;
  aarch64 | arm64) arch=arm64 ;;
  *) echo "Umbratic is not built for $(uname -m)." >&2; exit 1 ;;
esac
target_dir="${CARGO_TARGET_DIR:-$PWD/target}"

[[ -d node_modules ]] || npm ci
npm run build:web
# $ORIGIN/lib: the engine finds the ALSA packaged beside it, on a server without ALSA too.
RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-rpath,\$ORIGIN/lib" cargo build --release --locked -p umbratic-engine -p umbratic-linux
alsa="$(ldd "$target_dir/release/umbratic-engine" | awk '$1 == "libasound.so.2" { print $3 }')"
[[ -f "$alsa" ]] || { echo 'The engine does not link libasound.so.2 here: install the ALSA development files.' >&2; exit 1; }

stage="dist/packages/.linux-$arch"
out="dist/packages/Umbratic-linux-$arch.tar.gz"
rm -rf "$stage"
mkdir -p "$stage/umbratic"
install -m 755 "$target_dir/release/umbratic" "$target_dir/release/umbratic-engine" "$stage/umbratic/"
mkdir -p "$stage/umbratic/lib"
install -m 644 "$alsa" "$stage/umbratic/lib/libasound.so.2"
cp -R build/web "$stage/umbratic/web"
install -m 644 packages/app/assets/icon.png "$stage/umbratic/umbratic.png"
install -m 644 LICENSE "$stage/umbratic/LICENSE"
cat > "$stage/umbratic/umbratic.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Umbratic
Comment=A workspace for your coding agents
Exec=umbratic
Icon=umbratic
Terminal=false
Categories=Development;
StartupWMClass=umbratic
EOF
chmod -R u=rwX,go=rX "$stage/umbratic"
rm -f "$out"
tar -C "$stage" --owner=0 --group=0 -czf "$out" umbratic
rm -rf "$stage"
echo "$PWD/$out"
