#!/usr/bin/env bash
# Sourced by the macOS scripts: puts Homebrew's Node and Ruby on PATH when the system's are too old,
# and holds the checks and the CocoaPods step they share.

umbratic_has_supported_node() {
  command -v node >/dev/null 2>&1 && node -e 'process.exit(Number(process.versions.node.split(".")[0]) >= 20 ? 0 : 1)' >/dev/null 2>&1
}

umbratic_has_supported_ruby() {
  command -v ruby >/dev/null 2>&1 && ruby -e 'exit(Gem::Version.new(RUBY_VERSION) >= Gem::Version.new("3.3") ? 0 : 1)' >/dev/null 2>&1
}

if ! command -v brew >/dev/null 2>&1; then
  for umbratic_brew in /opt/homebrew/bin/brew /usr/local/bin/brew; do
    if [[ -x "$umbratic_brew" ]]; then
      export PATH="$(dirname "$umbratic_brew"):$PATH"
      break
    fi
  done
fi
if ! umbratic_has_supported_node; then
  for umbratic_node_dir in /opt/homebrew/opt/node@22/bin /usr/local/opt/node@22/bin; do
    if [[ -x "$umbratic_node_dir/node" ]]; then
      export PATH="$umbratic_node_dir:$PATH"
      break
    fi
  done
fi
# CocoaPods is locked through Bundler; prefer Homebrew Ruby over macOS Ruby 2.6.
if ! umbratic_has_supported_ruby; then
  for umbratic_ruby_dir in /opt/homebrew/opt/ruby/bin /usr/local/opt/ruby/bin; do
    if [[ -x "$umbratic_ruby_dir/ruby" ]]; then
      export PATH="$umbratic_ruby_dir:$PATH"
      break
    fi
  done
fi
command -v cargo >/dev/null 2>&1 || { [[ -f "$HOME/.cargo/env" ]] && source "$HOME/.cargo/env"; } || true

# CocoaPods requires a UTF-8 locale; non-interactive shells often have none.
case "${LC_ALL:-${LC_CTYPE:-${LANG:-}}}" in
  *[Uu][Tt][Ff]-8|*[Uu][Tt][Ff]8) ;;
  *) export LC_ALL=en_US.UTF-8 ;;
esac

# Builds need what scripts/bootstrap-macos.sh installs.
umbratic_require_dependencies() {
  xcodebuild -version >/dev/null 2>&1 || { echo 'Xcode is missing. Run bash scripts/bootstrap-macos.sh first.' >&2; exit 1; }
  umbratic_has_supported_node || { echo 'Node 20 or newer is missing. Run bash scripts/bootstrap-macos.sh first.' >&2; exit 1; }
  command -v cargo >/dev/null 2>&1 || { echo 'Rust (cargo) is missing. Run bash scripts/bootstrap-macos.sh first.' >&2; exit 1; }
  [[ -d node_modules && -d macos/Pods && -d macos/Umbratic.xcworkspace ]] || { echo 'Dependencies are not installed. Run bash scripts/bootstrap-macos.sh first.' >&2; exit 1; }
}

# Run React Native codegen, then install pods without CocoaPods repeating it.
# This is the flow React Native expects instead of a bare `pod install`.
umbratic_pod_install() {
  rm -rf macos/build/generated/ios
  node node_modules/react-native-macos/scripts/generate-codegen-artifacts.js -p "$PWD" -o "$PWD/macos" -t ios
  RCT_IGNORE_PODS_DEPRECATION=1 bundle exec pod install --project-directory=macos
}
