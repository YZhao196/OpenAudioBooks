#Requires -Version 5.1
<#
  Builds dist\OpenAudioBooks-<version>-setup.exe with Inno Setup.
  Usage: powershell -ExecutionPolicy Bypass -File installer\build.ps1
#>

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$version = (Get-Content (Join-Path $root 'package.json') -Raw | ConvertFrom-Json).version

Push-Location $root
try {
  Write-Host "Drawing the icon…"
  & python installer\make_icon.py

  if (-not (Get-Command iscc -ErrorAction SilentlyContinue)) {
    throw 'Inno Setup (iscc) was not found on PATH. Install it from https://jrsoftware.org/isdl.php.'
  }

  Write-Host "Compiling OpenAudioBooks $version…"
  & iscc "/DMyAppVersion=$version" "installer\audiobook-reader.iss"
  if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed with exit code $LASTEXITCODE." }

  $output = Join-Path $root "dist\OpenAudioBooks-$version-setup.exe"
  if (-not (Test-Path $output)) { throw "Expected $output but it was not created." }
  Write-Host ""
  Write-Host "Installer ready: $output" -ForegroundColor Green
} finally {
  Pop-Location
}
