#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
    echo "An Apple Silicon Mac with the Xcode command line tools is required." >&2
    exit 1
fi
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
target=aarch64-apple-darwin
if ! command -v rustup >/dev/null || ! rustup which rustc >/dev/null ||
   ! rustc -vV | grep -Fx "host: $target" >/dev/null; then
    echo "Select a native Apple Silicon Rust toolchain (1.95 or newer) with rustup." >&2
    exit 1
fi
export MACOSX_DEPLOYMENT_TARGET=13.0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --release --locked --target "$target"

mkdir -p dist
build="$(mktemp -d "$PWD/dist/stage.XXXXXXXX")"
root="$build/CodexPanes"
app="$root/CodexPanes.app"
bin="$app/Contents/MacOS/CodexPanes"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$CARGO_TARGET_DIR/$target/release/CodexPanes" "$bin"
test "$(lipo -archs "$bin")" = "arm64"
file "$bin"
cp macOS/Info.plist "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
# This build-time drawing tool only produces PNG assets for iconutil.
xcrun swift -target arm64-apple-macosx13.0 macOS/tools/Icon.swift "$build/AppIcon.iconset"
iconutil -c icns "$build/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict --verbose=2 "$app"
cp macOS/README.md "$root/README.md"
cp -R PluginSource/.agents "$root/"
cp -R PluginSource/plugins "$root/"
mkdir -p "$root/plugins/codex-panes/bin"
ditto "$app" "$root/plugins/codex-panes/bin/CodexPanes.app"
ditto -c -k --keepParent "$root" "$PWD/dist/CodexPanes-macOS-arm64.zip"
shasum -a 256 "$PWD/dist/CodexPanes-macOS-arm64.zip"
