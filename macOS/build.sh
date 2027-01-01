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
python=""
for candidate in "${PYTHON_BIN:-}" python3 python3.14 python3.13 python3.12 python3.11; do
    if [[ -n "$candidate" ]] && "$candidate" -c 'import sys, venv; sys.exit(sys.version_info < (3, 11))' 2>/dev/null; then
        python="$candidate"
        break
    fi
done
if [[ -z "$python" ]]; then
    echo "Set PYTHON_BIN to a Python 3.11+ interpreter with venv to build the DMG." >&2
    exit 1
fi
export MACOSX_DEPLOYMENT_TARGET=13.0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --release --locked --target "$target"

mkdir -p dist
build="$(mktemp -d "$PWD/dist/stage.XXXXXXXX")"
app="$build/CodexPanes.app"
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

# Write Finder metadata directly, including on builders with no GUI session.
name=CodexPanes-macOS-arm64.dmg
dmg="$build/$name"
xcrun swift -target arm64-apple-macosx13.0 macOS/tools/InstallBackground.swift "$build"
"$python" -m venv "$build/venv"
py="$build/venv/bin/python"
"$py" -m pip install --disable-pip-version-check --only-binary=:all: --require-hashes \
    -r macOS/tools/dmg-requirements.txt
"$py" -m dmgbuild -s macOS/tools/dmg.py -D "app=$app" -D "background=$build/install.png" \
    "Codex Panes" "$dmg"

# Check the final image, including the drag target, without launching the app.
hdiutil verify "$dmg"
volume="$build/mounted"
mkdir "$volume"
hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$volume" "$dmg"
trap 'hdiutil detach "$volume"' EXIT
test "$(readlink "$volume/Applications")" = /Applications
test -s "$volume/.background.tiff"
"$py" - "$volume/.DS_Store" <<'PY'
import sys
from ds_store import DSStore
with DSStore.open(sys.argv[1], "r") as store:
    left, right = (store[name]["Iloc"] for name in ["CodexPanes.app", "Applications"])
    assert left[0] < 300 < right[0] and left[1] == right[1] == 173
PY
mounted="$volume/CodexPanes.app"
codesign --verify --strict --verbose=2 "$mounted"
cmp "$bin" "$mounted/Contents/MacOS/CodexPanes"
plist="$mounted/Contents/Info.plist"
test "$(plutil -extract CFBundleIdentifier raw "$plist")" = io.github.lokiforge.codexpanes
version=$(cargo metadata --locked --no-deps --format-version 1 | "$py" -c 'import json, sys; print(json.load(sys.stdin)["packages"][0]["version"])')
test "$(plutil -extract CFBundleShortVersionString raw "$plist")" = "$version"
hdiutil detach "$volume"
trap - EXIT
mv -f "$dmg" "$PWD/dist/$name"
shasum -a 256 "$PWD/dist/$name"
