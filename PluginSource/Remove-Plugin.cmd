@echo off
setlocal
call codex plugin remove codex-panes@codex-panes-local
if errorlevel 1 goto failed
call codex plugin marketplace remove codex-panes-local
if errorlevel 1 goto failed
echo Plugin and local marketplace removed.
pause
exit /b 0
:failed
echo Could not remove the plugin or local marketplace. Close Codex Panes and check the message above.
pause
exit /b 1
