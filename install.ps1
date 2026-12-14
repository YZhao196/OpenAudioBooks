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
$electronExe = Join-Path $runtime 'electron\electron.exe'
$pythonDir = Join-Path $runtime 'python'
$pythonExe = Join-Path $pythonDir 'python.exe'
$pythonArchive = Join-Path $runtime 'python.nupkg'
$appRoot = Join-Path $root 'runtime\electron\resources\app'
# When run from a source checkout there is no packaged app folder.
if (-not (Test-Path (Join-Path $appRoot 'package.json'))) { $appRoot = $root }
$ffmpegExe = Join-Path $appRoot 'runtime\ffmpeg\ffmpeg.exe'
$venvPython = Join-Path $appRoot '.venv\Scripts\python.exe'

Write-Step 'Checking the install folder'
if (-not (Test-Path $electronExe)) { Stop-Install "The bundled Electron runtime is missing ($electronExe). Run the installer again." }
if (-not (Test-Path $ffmpegExe)) { Stop-Install "The bundled ffmpeg is missing ($ffmpegExe). Run the installer again." }
if (-not (Test-Path (Join-Path $appRoot 'node_modules\express'))) {
  if (Get-Command npm -ErrorAction SilentlyContinue) {
    Write-Host '  node_modules is missing; installing with the system npm…' -ForegroundColor Yellow
    Invoke-WithRetry 'npm install' { & npm install --prefix "$appRoot" --omit=dev --no-audit --no-fund } 2
  } else {
    Stop-Install 'The bundled Node packages are missing. Run the installer again.'
  }
}

function Invoke-ElectronNode([string[]]$arguments) {
  $env:ELECTRON_RUN_AS_NODE = '1'
  try {
    $out = Join-Path $env:TEMP 'openaudiobooks-node-out.log'
    $err = Join-Path $env:TEMP 'openaudiobooks-node-err.log'
    $process = Start-Process -FilePath $electronExe -ArgumentList $arguments -WorkingDirectory $appRoot `
      -NoNewWindow -Wait -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
    return $process.ExitCode
  } finally {
    Remove-Item Env:\ELECTRON_RUN_AS_NODE -ErrorAction SilentlyContinue
  }
}

if ((Invoke-ElectronNode @('-e', '0')) -ne 0) {
  Stop-Install 'The bundled Electron runtime could not run. Reinstall with a current build.'
}

$drive = (Get-Item $root).PSDrive
$freeGb = [math]::Round($drive.Free / 1GB, 1)
Write-Host "  electron runtime ok, ffmpeg present, ${freeGb} GB free"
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
  & $pythonExe -m venv (Join-Path $appRoot '.venv')
  if ($LASTEXITCODE -ne 0 -or -not (Test-Path $venvPython)) { Stop-Install 'Could not create the virtual environment.' }
}

Write-Step 'Installing pip'
Invoke-WithRetry 'pip upgrade' { & $venvPython -m pip install --upgrade pip --quiet }

Write-Step 'Installing the speech packages (about 1 GB)'
$requirements = Join-Path $appRoot 'requirements-tts.txt'
$directmlRequirements = Join-Path $appRoot 'requirements-tts-directml.txt'
if (-not (Test-Path $requirements)) { Stop-Install "The pinned requirements file is missing ($requirements). Run the installer again." }
if (-not (Test-Path $directmlRequirements)) { Stop-Install "The DirectML requirements file is missing ($directmlRequirements). Run the installer again." }
Invoke-WithRetry 'speech packages' {
  & $venvPython -m pip install --require-hashes --retries 5 --timeout 60 -r $requirements
}

Write-Step 'Enabling GPU support for the fast voices'
$gpu = Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue |
  Where-Object { $_.Name -and $_.Name -notmatch 'Basic Display|Remote|Virtual' } |
  Select-Object -First 1
if (-not $gpu) {
  Write-Host '  No DirectML-capable GPU found; keeping the CPU runtime.'
} else {
  & $venvPython -m pip uninstall -y onnxruntime --quiet | Out-Null
  & $venvPython -m pip install --require-hashes --no-deps --retries 5 --timeout 60 -r $directmlRequirements --quiet
  if ($LASTEXITCODE -ne 0) {
    Write-Host '  DirectML is unavailable; restoring the CPU build.' -ForegroundColor Yellow
    # onnxruntime 1.32.0 is already pinned in requirements-tts.txt; reinstall
    # just that wheel with its recorded hash.
    & $venvPython -m pip install --require-hashes --no-deps --retries 5 --timeout 60 `
      "onnxruntime==1.32.0 --hash=sha256:d7e0c45cc5f456ad7805e6dd256a7662736cda9c2fd17becae194eb3c2f6df72" --quiet
  }
}
Write-Host '  Fast voices are downloaded from the app when you first pick one.'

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
if ((Invoke-ElectronNode @('-e', "require('express')")) -ne 0) {
  Stop-Install 'The bundled Node packages did not load.'
}

Write-Step 'Finishing'
Write-Host 'OpenAudioBooks is ready. Start it from the Start menu, or run start.cmd.' -ForegroundColor Green
try { Stop-Transcript | Out-Null } catch { }
exit 0
