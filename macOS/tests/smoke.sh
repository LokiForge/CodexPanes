#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ "$(uname -m)" == arm64 ]]
scratch="$(mktemp -d)"
ditto -x -k dist/CodexPanes-macOS-arm64.zip "$scratch"
app="$scratch/CodexPanes/CodexPanes.app"
client="$app/Contents/MacOS/CodexPanes"
codesign --verify --strict "$app"
test -x "$client"
test "$(lipo -archs "$client")" = arm64
plugin="$scratch/CodexPanes/plugins/codex-panes"
cmp "$client" "$plugin/bin/CodexPanes.app/Contents/MacOS/CodexPanes"
export CODEX_HOME="$scratch/mock-home"
export CODEX_SQLITE_HOME="$CODEX_HOME"
export CODEX_THREAD_ID=00000000-0000-4000-8000-000000000001
mkdir -p "$CODEX_HOME"
sqlite3 "$CODEX_HOME/state_5.sqlite" <<'SQL'
CREATE TABLE threads(id text, title text, cwd text, updated_at integer, source text, archived integer, creator_user_id text, creator_account_id text);
INSERT INTO threads VALUES ('00000000-0000-4000-8000-000000000001','Example','/sample',1700000001,'cli',0,'example','example');
SQL
"$client" > "$scratch/start.log" 2>&1 &
pid=$!
sleep 4
if ! kill -0 "$pid" 2>/dev/null; then
    tail -40 "$scratch/start.log"
    echo 'The packaged app unexpectedly exited during startup.' >&2
    exit 1
fi
kill -TERM "$pid"
wait "$pid" || true
echo "Apple Silicon startup check passed."
