@echo off
cd /d "%~dp0"
if not exist "node_modules\express" (
  echo Dependencies are missing.
  echo Run install.ps1 from this folder, or run the installer again.
  pause
  exit /b 1
)
if not exist ".venv\Scripts\python.exe" (
  echo The speech engine is not installed.
  echo Run install.ps1 from this folder, or run the installer again.
  pause
  exit /b 1
)
start "" cmd /c "timeout /t 2 >nul & start "" http://127.0.0.1:4173"
node server.js
pause
