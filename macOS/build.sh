#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
    echo "An Apple Silicon Mac with the Xcode command line tools is required." >&2
    exit 1
fi
mkdir -p dist
build="$(mktemp -d "$PWD/dist/stage.XXXXXXXX")"
root="$build/CodexPanes"
app="$root/CodexPanes.app"
bin="$app/Contents/MacOS/CodexPanes"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
target=arm64-apple-macosx13.0
export MACOSX_DEPLOYMENT_TARGET=13.0
xcrun swiftc -target "$target" -swift-version 5 -parse-as-library macOS/Catalog.swift macOS/tests/CatalogTests.swift -lsqlite3 -o "$build/catalog-tests"
"$build/catalog-tests"
xcrun swiftc -target "$target" -swift-version 5 -parse-as-library -O macOS/App.swift macOS/Catalog.swift macOS/PaneView.swift -framework AppKit -framework SwiftUI -lsqlite3 -o "$bin"
test "$(lipo -archs "$bin")" = "arm64"
file "$bin"
cp macOS/Info.plist "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
xcrun swift -target "$target" macOS/tools/Icon.swift "$build/AppIcon.iconset"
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
