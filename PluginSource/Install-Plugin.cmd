@echo off
setlocal
where codex >nul 2>nul
if errorlevel 1 (
    echo Codex CLI not found. Open-Panes.cmd works without plugin registration.
    pause
    exit /b 1
)
call codex plugin marketplace add "%~dp0."
if errorlevel 1 goto failed
call codex plugin add codex-panes@codex-panes-local
if errorlevel 1 goto failed
echo Installed. In a new Codex chat, use $codex-panes:open-panes.
pause
exit /b 0
:failed
echo Registration failed. See the Codex message above.
pause
exit /b 1
