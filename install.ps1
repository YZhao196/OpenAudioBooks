#Requires -Version 5.1
<#
  Sets up OpenAudioBooks on Windows.

  The installer ships private copies of Node, ffmpeg and the Python installer,
  so nothing has to be installed system-wide. This script installs Python into
  runtime\python, creates the virtual environment, installs the speech
  packages and downloads the Piper voices.

  Options:
    -PreDownloadModels  also fetch the Kokoro and aligner models (~700 MB)
    -SkipDependencies   only unpack the bundled Python runtime (layout check)
#>

param(
  [switch]$PreDownloadModels,
  [switch]$SkipDependencies
)

$ErrorActionPreference = 'Stop'
$root = if ($PSScriptRoot) { $PSScriptRoot } else { (Get-Location).Path }
Set-Location $root
# Windows PowerShell does not sync the process working directory with
# Set-Location, so native tools (npm, python) would run from wherever
# powershell.exe started. Point them at the install folder.
[Environment]::CurrentDirectory = $root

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

function Invoke-WithRetry($description, [scriptblock]$action, $attempts = 3) {
  for ($attempt = 1; $attempt -le $attempts; $attempt += 1) {
    try {
      & $action
      if ($LASTEXITCODE -eq 0 -or $null -eq $LASTEXITCODE) { return }
    } catch {
      Write-Host "  $description failed: $($_.Exception.Message)" -ForegroundColor Yellow
    }
    if ($attempt -lt $attempts) {
      Write-Host "  retrying $description ($($attempt + 1)/$attempts)…" -ForegroundColor Yellow
      Start-Sleep -Seconds (5 * $attempt)
    }
  }
  Stop-Install "$description failed after $attempts attempts."
}

Write-Host "OpenAudioBooks setup" -ForegroundColor Green
Write-Host "Folder: $root"

$runtime = Join-Path $root 'runtime'
$nodeExe = Join-Path $runtime 'node\node.exe'
$ffmpegExe = Join-Path $runtime 'ffmpeg\ffmpeg.exe'
$pythonDir = Join-Path $runtime 'python'
$pythonExe = Join-Path $pythonDir 'python.exe'
$pythonArchive = Join-Path $runtime 'python.nupkg'
$venvPython = Join-Path $root '.venv\Scripts\python.exe'

Write-Step 'Checking the install folder'
if (-not (Test-Path $nodeExe)) { Stop-Install "The bundled Node runtime is missing ($nodeExe). Run the installer again." }
if (-not (Test-Path $ffmpegExe)) { Stop-Install "The bundled ffmpeg is missing ($ffmpegExe). Run the installer again." }
if (-not (Test-Path (Join-Path $root 'node_modules\express'))) {
  if (Get-Command npm -ErrorAction SilentlyContinue) {
    Write-Host '  node_modules is missing; installing with the system npm…' -ForegroundColor Yellow
    Invoke-WithRetry 'npm install' { & npm install --omit=dev --no-audit --no-fund } 2
  } else {
    Stop-Install 'The bundled Node packages are missing. Run the installer again.'
  }
}

$drive = (Get-Item $root).PSDrive
$freeGb = [math]::Round($drive.Free / 1GB, 1)
Write-Host "  node $(& $nodeExe -v), ffmpeg present, ${freeGb} GB free"
if ($drive.Free -lt 7GB) {
  Stop-Install "At least 7 GB of free disk space is needed (${freeGb} GB available)."
}

Write-Step 'Installing the private Python runtime'
if (-not (Test-Path $pythonExe)) {
  if (-not (Test-Path $pythonArchive)) { Stop-Install 'The bundled Python package is missing. Run the installer again.' }
  Write-Host '  unpacking Python 3.11…'
  New-Item -ItemType Directory -Force -Path $pythonDir | Out-Null
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  try {
    $zip = [System.IO.Compression.ZipFile]::OpenRead($pythonArchive)
    try {
      foreach ($entry in $zip.Entries) {
        if (-not $entry.FullName.StartsWith('tools/')) { continue }
        $target = Join-Path $pythonDir $entry.FullName.Substring(6)
        if ($entry.Name -eq '') {
          New-Item -ItemType Directory -Force -Path $target | Out-Null
          continue
        }
        New-Item -ItemType Directory -Force -Path (Split-Path $target) | Out-Null
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $true)
      }
    } finally {
      $zip.Dispose()
    }
  } catch {
    Stop-Install "Could not unpack Python: $($_.Exception.Message)"
  }
}
if (-not (Test-Path $pythonExe)) { Stop-Install 'Python could not be unpacked into the app folder.' }
Write-Host "  python $(& $pythonExe -c 'import sys; print(sys.version.split()[0])')"

if ($SkipDependencies) {
  Write-Step 'Skipping package installation (-SkipDependencies)'
  try { Stop-Transcript | Out-Null } catch { }
  exit 0
}

if (-not (Test-Path $venvPython)) {
  Write-Step 'Creating the virtual environment'
  & $pythonExe -m venv (Join-Path $root '.venv')
  if ($LASTEXITCODE -ne 0 -or -not (Test-Path $venvPython)) { Stop-Install 'Could not create the virtual environment.' }
}

Write-Step 'Installing pip'
Invoke-WithRetry 'pip upgrade' { & $venvPython -m pip install --upgrade pip --quiet }

Write-Step 'Installing the speech packages (about 1 GB)'
Invoke-WithRetry 'speech packages' {
  & $venvPython -m pip install --retries 5 --timeout 60 "kokoro>=0.9.4" soundfile torchaudio mobi piper-tts
}

Write-Step 'Enabling GPU support for the fast voices'
& $venvPython -m pip uninstall -y onnxruntime --quiet | Out-Null
& $venvPython -m pip install --retries 5 --timeout 60 onnxruntime-directml --quiet
if ($LASTEXITCODE -ne 0) {
  Write-Host '  DirectML is unavailable; restoring the CPU build.' -ForegroundColor Yellow
  & $venvPython -m pip install --retries 5 --timeout 60 onnxruntime --quiet
}

Write-Step 'Downloading the Piper voices (about 300 MB)'
$voiceDir = Join-Path $root 'data\piper'
New-Item -ItemType Directory -Force -Path $voiceDir | Out-Null
Invoke-WithRetry 'voice download' {
  & $venvPython -m piper.download_voices en_GB-cori-high en_GB-northern_english_male-medium en_GB-alba-medium en_GB-alan-medium en_US-ryan-high en_US-lessac-medium --data-dir $voiceDir
} 2

if ($PreDownloadModels) {
  Write-Step 'Downloading the Kokoro model (about 330 MB)'
  Invoke-WithRetry 'Kokoro model' {
    & $venvPython -c "from huggingface_hub import snapshot_download; snapshot_download('hexgrad/Kokoro-82M')"
  } 2
  Write-Step 'Downloading the word aligner (about 360 MB)'
  Invoke-WithRetry 'aligner model' {
    & $venvPython -c "import torchaudio; torchaudio.pipelines.WAV2VEC2_ASR_BASE_960H.get_model()"
  } 2
}

Write-Step 'Verifying the installation'
& $venvPython -c "import kokoro, piper, torch, soundfile, onnxruntime; print('speech packages ok')"
if ($LASTEXITCODE -ne 0) { Stop-Install 'The speech packages did not import correctly. See install.log.' }
& $ffmpegExe -version | Out-Null
if ($LASTEXITCODE -ne 0) { Stop-Install 'The bundled ffmpeg did not start.' }
& $nodeExe -e "require('express'); console.log('node packages ok')"
if ($LASTEXITCODE -ne 0) { Stop-Install 'The bundled Node packages did not load.' }

Write-Step 'Finishing'
Write-Host 'OpenAudioBooks is ready. Start it from the Start menu, or run start.cmd.' -ForegroundColor Green
try { Stop-Transcript | Out-Null } catch { }
exit 0
