#!/bin/bash
set -euo pipefail
[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || { echo 'Requires macOS on Apple Silicon.' >&2; exit 1; }
plugin="$(cd "$(dirname "$0")/../../.." && pwd)"
app="$plugin/bin/CodexPanes.app"
exe="$app/Contents/MacOS/CodexPanes"
[[ -x "$exe" ]] || { echo 'Packaged CodexPanes.app not found.' >&2; exit 1; }
if /usr/bin/pgrep -x -u "$(id -u)" CodexPanes >/dev/null; then
  /usr/bin/open "$app"
else
  /usr/bin/nohup "$exe" </dev/null >/dev/null 2>&1 &
fi
echo 'Launch requested for Codex Panes.'
