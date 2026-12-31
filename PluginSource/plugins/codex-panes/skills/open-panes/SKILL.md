---
name: open-panes
description: Open or expand the Codex Panes floating project and chat navigator on Windows or Apple Silicon macOS on explicit request.
---

Run only when the user requests the navigator or invokes this skill to launch it. For questions about the plugin, answer without starting the app.

On Windows, run the bundled PowerShell script `scripts/Open-Panes.ps1` once with the call operator `&`. Resolve its absolute path from the directory containing this SKILL.md, even if the plugin is in the Codex cache. Do not use the current project folder to locate files.

On an Apple Silicon Mac, resolve the absolute path of `scripts/open-panes.sh` from the directory containing this SKILL.md and invoke it once using `/bin/bash`. On other systems explain that this build is unsupported.

Report the launcher result briefly in the user's language. If launching fails, give the specific error. Do not change settings, execution policy, permissions or chat data.
