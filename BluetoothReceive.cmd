@echo off
cd /d "%~dp0"
if not exist "target\release\bluecaster.exe" (
  echo Not built yet. Run: pwsh ./build.ps1
  exit /b 1
)
start "" "target\release\bluecaster.exe"
