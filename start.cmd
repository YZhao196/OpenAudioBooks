@echo off
cd /d "%~dp0"

rem Fallback launcher: runs the server without the desktop shell. The Start
rem menu shortcut launches the Electron window instead.
set "APP=%~dp0"
if exist "%~dp0runtime\electron\resources\app\package.json" set "APP=%~dp0runtime\electron\resources\app"
if exist "%APP%\runtime\ffmpeg\ffmpeg.exe" set "FFMPEG_PATH=%APP%\runtime\ffmpeg\ffmpeg.exe"

if not exist "%APP%\node_modules\express" (
  echo Dependencies are missing.
  echo Run install.ps1 from this folder, or run the installer again.
  pause
  exit /b 1
)
if not exist "%APP%\.venv\Scripts\python.exe" (
  echo The speech engine is not installed.
  echo Run install.ps1 from this folder, or run the installer again.
  pause
  exit /b 1
)

start "" cmd /c "timeout /t 2 >nul & start "" http://127.0.0.1:4173"
if exist "%~dp0runtime\electron\electron.exe" (
  set "ELECTRON_RUN_AS_NODE=1"
  "%~dp0runtime\electron\electron.exe" "%APP%\server.js"
) else (
  node "%APP%\server.js"
)
pause
