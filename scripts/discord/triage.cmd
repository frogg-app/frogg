@echo off
rem Agent-facing triage command on Windows: runs the frogg-discord sidecar. See scripts\discord\triage.
if defined FROGG_DISCORD_BIN (
  "%FROGG_DISCORD_BIN%" triage %*
) else (
  frogg-discord triage %*
)
exit /b %ERRORLEVEL%
