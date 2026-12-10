#Requires -Version 5.1
<#
  Builds dist\OpenAudioBooks-<version>-setup.exe with Inno Setup.
  Vendors a private Node runtime, ffmpeg and the official Python installer
  into installer\vendor (cached; ignored by git) so the setup needs no
  system-wide prerequisites.

  Usage: powershell -ExecutionPolicy Bypass -File installer\build.ps1
#>

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$vendor = Join-Path $PSScriptRoot 'vendor'
$version = (Get-Content (Join-Path $root 'package.json') -Raw | ConvertFrom-Json).version

Push-Location $root
try {
  New-Item -ItemType Directory -Force -Path (Join-Path $vendor 'node') | Out-Null

  Write-Host 'Vendoring the Node runtime…'
  $node = (Get-Command node).Source
  Copy-Item $node (Join-Path $vendor 'node\node.exe') -Force

  if (-not (Test-Path (Join-Path $vendor 'ffmpeg.exe'))) {
    Write-Host 'Fetching ffmpeg…'
    $prefix = Join-Path $vendor 'ffmpeg-pkg'
    & npm install --prefix $prefix @ffmpeg-installer/ffmpeg --no-audit --no-fund --silent
    $ffmpeg = Get-ChildItem -Path $prefix -Recurse -Filter ffmpeg.exe |
      Where-Object { $_.DirectoryName -like '*win32-x64*' } |
      Select-Object -First 1
    if (-not $ffmpeg) { throw 'ffmpeg.exe was not found in @ffmpeg-installer/ffmpeg.' }
    Copy-Item $ffmpeg.FullName (Join-Path $vendor 'ffmpeg.exe') -Force
    Remove-Item $prefix -Recurse -Force
  }

  $python = Join-Path $vendor 'python-3.11.9-amd64.exe'
  if (-not (Test-Path $python)) {
    Write-Host 'Downloading the Python 3.11 installer…'
    Invoke-WebRequest -Uri 'https://www.python.org/ftp/python/3.11.9/python-3.11.9-amd64.exe' -OutFile $python
  }

  Write-Host 'Drawing the icon…'
  & python installer\make_icon.py

  if (-not (Get-Command iscc -ErrorAction SilentlyContinue)) {
    throw 'Inno Setup (iscc) was not found on PATH. Install it from https://jrsoftware.org/isdl.php.'
  }

  Write-Host "Compiling OpenAudioBooks $version…"
  & iscc "/DMyAppVersion=$version" "installer\audiobook-reader.iss"
  if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed with exit code $LASTEXITCODE." }

  $output = Join-Path $root "dist\OpenAudioBooks-$version-setup.exe"
  if (-not (Test-Path $output)) { throw "Expected $output but it was not created." }
  $size = [math]::Round((Get-Item $output).Length / 1MB, 1)
  Write-Host ""
  Write-Host "Installer ready: $output ($size MB)" -ForegroundColor Green
} finally {
  Pop-Location
}
