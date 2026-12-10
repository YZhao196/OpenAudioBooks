#Requires -Version 5.1
<#
  Installs the local dependencies for OpenAudioBooks: Node modules, a Python
  virtual environment with Kokoro and Piper, and the Piper voice models.
  Run by the Windows installer, or by hand from the project folder.
#>

$ErrorActionPreference = 'Stop'
$root = if ($PSScriptRoot) { $PSScriptRoot } else { (Get-Location).Path }
Set-Location $root

$log = Join-Path $root 'install.log'
try { Start-Transcript -Path $log -Force | Out-Null } catch { }

function Write-Step($text) {
  Write-Host ""
  Write-Host "== $text" -ForegroundColor Cyan
}

function Stop-Install($text) {
  Write-Host ""
  Write-Host "ERROR: $text" -ForegroundColor Red
  Write-Host "Details were written to $log"
  try { Stop-Transcript | Out-Null } catch { }
  exit 1
}

Write-Host "OpenAudioBooks setup" -ForegroundColor Green
Write-Host "Folder: $root"

Write-Step 'Checking prerequisites'
$missing = @()
if (-not (Get-Command node -ErrorAction SilentlyContinue)) { $missing += 'Node.js 18+  https://nodejs.org' }
if (-not (Get-Command ffmpeg -ErrorAction SilentlyContinue)) { $missing += 'ffmpeg      https://ffmpeg.org/download.html' }

$python = $null
foreach ($candidate in @('python', 'py')) {
  if (Get-Command $candidate -ErrorAction SilentlyContinue) {
    try {
      $version = & $candidate -c "import sys; print('%d.%d' % sys.version_info[:2])" 2>$null
      if ($LASTEXITCODE -eq 0 -and $version) { $python = $candidate; break }
    } catch { }
  }
}
if (-not $python) { $missing += 'Python 3.10–3.12  https://python.org/downloads' }

if ($missing.Count -gt 0) {
  foreach ($item in $missing) { Write-Host "  missing: $item" -ForegroundColor Yellow }
  Stop-Install 'Install the missing programs above, then run this setup again.'
}
Write-Host "  node $(node -v), python $version, ffmpeg ok" -ForegroundColor DarkGray

Write-Step 'Installing Node packages'
& npm install --omit=dev --no-audit --no-fund
if ($LASTEXITCODE -ne 0) { Stop-Install 'npm install failed. Check your internet connection and proxy settings.' }

$venv = Join-Path $root '.venv'
$venvPython = Join-Path $venv 'Scripts\python.exe'
if (-not (Test-Path $venvPython)) {
  Write-Step 'Creating the Python environment'
  & $python -m venv $venv
  if ($LASTEXITCODE -ne 0) { Stop-Install 'Could not create the Python virtual environment.' }
}

Write-Step 'Installing the speech engine (this download is about 1 GB)'
& $venvPython -m pip install --upgrade pip --quiet
& $venvPython -m pip install "kokoro>=0.9.4" soundfile torchaudio mobi piper-tts
if ($LASTEXITCODE -ne 0) { Stop-Install 'Installing the Python speech packages failed.' }

Write-Step 'Enabling GPU support for the fast voices'
& $venvPython -m pip install onnxruntime-directml --quiet
if ($LASTEXITCODE -ne 0) {
  Write-Host '  DirectML is unavailable; the fast voices will use the CPU.' -ForegroundColor Yellow
}

Write-Step 'Downloading the Piper voices (about 300 MB)'
$voiceDir = Join-Path $root 'data\piper'
New-Item -ItemType Directory -Force -Path $voiceDir | Out-Null
& $venvPython -m piper.download_voices en_GB-cori-high en_GB-northern_english_male-medium en_GB-alba-medium en_GB-alan-medium en_US-ryan-high en_US-lessac-medium --data-dir $voiceDir
if ($LASTEXITCODE -ne 0) {
  Write-Host '  Voice download failed. The app will retry when you pick a voice.' -ForegroundColor Yellow
}

Write-Step 'Finishing'
Write-Host 'OpenAudioBooks is ready. Start it from the Start menu, or run start.cmd.' -ForegroundColor Green
try { Stop-Transcript | Out-Null } catch { }
exit 0
