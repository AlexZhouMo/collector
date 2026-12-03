@echo off
rem Fresh Windows: double-click this file (or run it) to install what Collector needs to build.
rem Same as `npm run setup`, but works before Node.js is installed. See scripts\setup.ps1.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0setup.ps1" %*
if errorlevel 1 (
  echo Setup failed. See the messages above.
  pause
  exit /b 1
)
