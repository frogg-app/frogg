@echo off
rem Agent-facing triage command on Windows: acts on your current Discord item. See scripts\discord\triage.
node "%~dp0discord.mjs" triage %*
exit /b %ERRORLEVEL%
