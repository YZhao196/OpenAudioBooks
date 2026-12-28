#Requires -Version 5.1
<#
  Builds dist\OpenAudioBooks-<version>-setup.exe with Inno Setup from the
  Rust/Tauri desktop app in src-tauri. Vendors ffmpeg, the PDFium library and
  the private Python package into installer\vendor (cached; ignored by git) so
  the setup needs no system-wide prerequisites.

  Optional Authenticode signing: pass -Pfx and -PfxPassword, or set
  OPENAUDIOBOOKS_SIGN_PFX and OPENAUDIOBOOKS_SIGN_PFX_PASSWORD, with a
  CA-issued code-signing certificate and osslsigncode on PATH. Without one the
  installer stays unsigned; a certificate that does not validate as trusted
  fails the build.

  Usage: powershell -ExecutionPolicy Bypass -File installer\build.ps1
#>

param(
  [string]$Pfx = $env:OPENAUDIOBOOKS_SIGN_PFX,
  [string]$PfxPassword = $env:OPENAUDIOBOOKS_SIGN_PFX_PASSWORD
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$vendor = Join-Path $PSScriptRoot 'vendor'
$version = (Get-Content (Join-Path $root 'package.json') -Raw | ConvertFrom-Json).version
New-Item -ItemType Directory -Force -Path $vendor | Out-Null  # absent on a clean checkout
Push-Location $root
try {
  Write-Host 'Building the Rust app (release)…'
  if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found on PATH. Install the Rust toolchain from https://rustup.rs.'
  }
  & cargo build --release --locked --manifest-path (Join-Path $root 'src-tauri\Cargo.toml')
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE." }
  $exe = Join-Path $root 'src-tauri\target\release\OpenAudioBooks.exe'
  if (-not (Test-Path $exe)) { throw "OpenAudioBooks.exe was not found at $exe." }

  if (-not (Test-Path (Join-Path $root 'node_modules\pdfjs-dist\build\pdf.mjs'))) {
    Write-Host 'Installing the pdf.js browser modules…'
    & npm install --no-audit --no-fund --silent
    if ($LASTEXITCODE -ne 0) { throw 'npm install failed.' }
  }

  if (-not (Test-Path (Join-Path $vendor 'pdfium.dll'))) {
    Write-Host 'Fetching PDFium…'
    $pdfiumUrl = 'https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8206/pdfium-win-x64.tgz'
    $pdfiumSha = '6B24B1D1247E2471EF90042546EC8500BFFC3D6948B03C367BC148E87DD45489'
    $archive = Join-Path $vendor 'pdfium-win-x64.tgz'
    Invoke-WebRequest -Uri $pdfiumUrl -OutFile $archive
    $actualSha = (Get-FileHash -Algorithm SHA256 -Path $archive).Hash.ToUpperInvariant()
    if ($actualSha -ne $pdfiumSha) {
      Remove-Item -LiteralPath $archive -Force -ErrorAction SilentlyContinue
      throw "PDFium archive checksum mismatch. Expected $pdfiumSha but got $actualSha."
    }
    $extract = Join-Path $vendor 'pdfium-extract'
    if (Test-Path $extract) { Remove-Item $extract -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $extract | Out-Null
    & (Join-Path $env:SystemRoot 'System32\tar.exe') -xzf $archive -C $extract
    if ($LASTEXITCODE -ne 0) { throw 'Could not unpack the PDFium archive.' }
    Copy-Item (Join-Path $extract 'bin\pdfium.dll') (Join-Path $vendor 'pdfium.dll') -Force
    Remove-Item $extract -Recurse -Force
    Remove-Item -LiteralPath $archive -Force
  }

  if (-not (Test-Path (Join-Path $vendor 'ffmpeg.exe'))) {
    Write-Host 'Fetching ffmpeg…'
    $ffmpegUrl = 'https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip'
    $ffmpegSha = 'B9BBBB3ACECE000CBEEC994F856649354E52C773807841E78908374B24D658FD'
    $zip = Join-Path $vendor 'ffmpeg.zip'
    Invoke-WebRequest -Uri $ffmpegUrl -OutFile $zip
    $actualSha = (Get-FileHash -Algorithm SHA256 -Path $zip).Hash.ToUpperInvariant()
    if ($actualSha -ne $ffmpegSha) {
      Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
      throw "ffmpeg archive checksum mismatch. Expected $ffmpegSha but got $actualSha."
    }
    $prefix = Join-Path $vendor 'ffmpeg-pkg'
    Expand-Archive -LiteralPath $zip -DestinationPath $prefix -Force
    $ffmpeg = Get-ChildItem -Path $prefix -Recurse -Filter ffmpeg.exe | Select-Object -First 1
    if (-not $ffmpeg) { throw 'ffmpeg.exe was not found in the ffmpeg archive.' }
    Copy-Item $ffmpeg.FullName (Join-Path $vendor 'ffmpeg.exe') -Force
    Remove-Item $prefix -Recurse -Force
    Remove-Item -LiteralPath $zip -Force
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

  if (-not $Pfx) {
    Write-Host 'No signing certificate set (OPENAUDIOBOOKS_SIGN_PFX): the installer is unsigned.' -ForegroundColor Yellow
  } else {
    if (-not (Test-Path -LiteralPath $Pfx)) { throw "Signing certificate not found: $Pfx" }
    if (-not $PfxPassword) { throw 'Set -PfxPassword or OPENAUDIOBOOKS_SIGN_PFX_PASSWORD for the certificate.' }
    $ossl = (Get-Command osslsigncode.exe -ErrorAction SilentlyContinue).Source
    if (-not $ossl) {
      throw 'osslsigncode was not found on PATH. Install it (scoop install osslsigncode) to sign the installer.'
    }
    $signed = "$output.signed"
    $base = @('sign', '-pkcs12', $Pfx, '-pass', $PfxPassword, '-n', 'OpenAudioBooks',
              '-i', 'https://github.com/YZhao196/OpenAudioBooks', '-h', 'sha256')
    & $ossl @base -t 'http://timestamp.digicert.com' -in $output -out $signed
    if ($LASTEXITCODE -ne 0) {
      Write-Warning 'Timestamping failed; signing without a timestamp.'
      & $ossl @base -in $output -out $signed
    }
    if ($LASTEXITCODE -ne 0) { throw "Signing failed with exit code $LASTEXITCODE." }
    $sig = Get-AuthenticodeSignature -LiteralPath $signed
    if ($sig.Status -ne 'Valid') {
      Remove-Item -LiteralPath $signed -Force -ErrorAction SilentlyContinue
      throw "The signing certificate is not trusted ($($sig.Status)): $($sig.StatusMessage) Use a CA-issued code-signing certificate; a self-signed signature makes the download warnings worse."
    }
    Move-Item -LiteralPath $signed -Destination $output -Force
    Write-Host 'Installer signed.' -ForegroundColor Green
  }

  $size = [math]::Round((Get-Item $output).Length / 1MB, 1)
  Write-Host ""
  Write-Host "Installer ready: $output ($size MB)" -ForegroundColor Green
} finally {
  Pop-Location
}
