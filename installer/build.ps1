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
  Write-Host 'Vendoring the Electron runtime…'
  $electronDist = Join-Path $root 'node_modules\electron\dist'
  if (-not (Test-Path (Join-Path $electronDist 'electron.exe'))) {
    Write-Host '  downloading the Electron binary…'
    & node (Join-Path $root 'node_modules\electron\install.js')
    if ($LASTEXITCODE -ne 0) { throw 'Could not download Electron. Run npm install and try again.' }
  }
  if (-not (Test-Path (Join-Path $electronDist 'electron.exe'))) { throw 'electron.exe was not found in node_modules\electron\dist.' }
  $electronVersion = (Get-Content (Join-Path $root 'node_modules\electron\package.json') -Raw | ConvertFrom-Json).version
  Write-Host "  electron $electronVersion"
  $electronVendor = Join-Path $vendor 'electron'
  if (Test-Path $electronVendor) { Remove-Item $electronVendor -Recurse -Force }
  robocopy $electronDist $electronVendor /E /NFL /NDL /NJH /NJS /NP | Out-Null
  if ($LASTEXITCODE -ge 8) { throw "Copying the Electron runtime failed (robocopy $LASTEXITCODE)." }

  if (-not (Test-Path (Join-Path $vendor 'ffmpeg.exe'))) {
    Write-Host 'Fetching ffmpeg…'
    $prefix = Join-Path $vendor 'ffmpeg-pkg'
    # Pinned so the vendored binary cannot drift between builds.
    & npm install --prefix $prefix '@ffmpeg-installer/ffmpeg@1.1.0' --no-audit --no-fund --silent
    $ffmpeg = Get-ChildItem -Path $prefix -Recurse -Filter ffmpeg.exe |
      Where-Object { $_.DirectoryName -like '*win32-x64*' } |
      Select-Object -First 1
    if (-not $ffmpeg) { throw 'ffmpeg.exe was not found in @ffmpeg-installer/ffmpeg.' }
    Copy-Item $ffmpeg.FullName (Join-Path $vendor 'ffmpeg.exe') -Force
    Remove-Item $prefix -Recurse -Force
  }

  # The NuGet package is a plain zip of a private CPython with pip and venv.
  # It needs no installer, no registry entries and cannot collide with a
  # Python the user already has.
  $python = Join-Path $vendor 'python-3.11.9.nupkg'
  $pythonSha256 = '9283876D58C017E0E846F95B490DA3BCA0FC0A6EE1134B2870677CFB7EEC3C67'
  if (-not (Test-Path $python)) {
    Write-Host 'Downloading the Python 3.11 package…'
    Invoke-WebRequest -Uri 'https://www.nuget.org/api/v2/package/python/3.11.9' -OutFile $python
  }
  $actualSha256 = (Get-FileHash -Algorithm SHA256 -Path $python).Hash.ToUpperInvariant()
  if ($actualSha256 -ne $pythonSha256) {
    throw "python-3.11.9.nupkg checksum mismatch. Expected $pythonSha256 but got $actualSha256. Delete $python and rebuild."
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
