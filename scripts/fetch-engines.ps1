<#
.SYNOPSIS
    Fetch the engines that ship inside the Ultimate Converter installer.

.DESCRIPTION
    Populates src-tauri/engines/ with ImageMagick, Poppler and 7-Zip so that a
    built installer works on a machine with nothing installed. Roughly 56 MB.

    These binaries are deliberately not committed: they would bloat every clone
    of the repository forever, and they are not this project's source.

    Run before `npm run tauri build`. `npm run tauri dev` also picks them up.

    Not bundled, and detected at runtime instead: FFmpeg (~430 MB), Tesseract
    (~240 MB), LibreOffice and Calibre are all far too large to ship.

.NOTES
    Licences differ from this project's MIT. See THIRD-PARTY-LICENSES.md.
#>

$ErrorActionPreference = 'Stop'
$ProgressPreference    = 'SilentlyContinue'

$root    = Split-Path -Parent $PSScriptRoot
$engines = Join-Path $root 'src-tauri\engines'
$work    = Join-Path $env:TEMP 'uc-engine-fetch'

New-Item -ItemType Directory -Force -Path $engines, $work | Out-Null

function Get-Archive {
    param([string]$Url, [string]$OutFile)
    Write-Host "  downloading $(Split-Path $OutFile -Leaf)..."
    Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing
}

# ── ImageMagick ───────────────────────────────────────────
# The portable build is a single self-contained magick.exe.
Write-Host "ImageMagick"
$imZip = Join-Path $work 'imagemagick.zip'
Get-Archive 'https://imagemagick.org/archive/binaries/ImageMagick-7.1.2-0-portable-Q16-x64.zip' $imZip
$imDir = Join-Path $work 'imagemagick'
Remove-Item $imDir -Recurse -Force -ErrorAction SilentlyContinue
Expand-Archive -LiteralPath $imZip -DestinationPath $imDir -Force
$magick = Get-ChildItem $imDir -Recurse -Filter 'magick.exe' | Select-Object -First 1
if (-not $magick) { throw 'magick.exe not found in the ImageMagick archive' }
Copy-Item $magick.FullName -Destination $engines -Force

# ── Poppler ───────────────────────────────────────────────
# Needs its whole bin directory: the tools link against DLLs beside them.
Write-Host "Poppler"
$popZip = Join-Path $work 'poppler.zip'
Get-Archive 'https://github.com/oschwartz10612/poppler-windows/releases/download/v25.07.0-0/Release-25.07.0-0.zip' $popZip
$popDir = Join-Path $work 'poppler'
Remove-Item $popDir -Recurse -Force -ErrorAction SilentlyContinue
Expand-Archive -LiteralPath $popZip -DestinationPath $popDir -Force
$popBin = Get-ChildItem $popDir -Recurse -Directory -Filter 'bin' | Select-Object -First 1
if (-not $popBin) { throw 'bin directory not found in the Poppler archive' }
$popTarget = Join-Path $engines 'poppler'
New-Item -ItemType Directory -Force -Path $popTarget | Out-Null
Copy-Item (Join-Path $popBin.FullName '*') -Destination $popTarget -Recurse -Force

# ── 7-Zip ─────────────────────────────────────────────────
# 7z.exe needs 7z.dll beside it; both come from the "extra" package.
Write-Host "7-Zip"
$szArchive = Join-Path $work '7z-extra.7z'
Get-Archive 'https://www.7-zip.org/a/7z2408-extra.7z' $szArchive
$sz = Get-Command 7z -ErrorAction SilentlyContinue
if (-not $sz) { $p = 'C:\Program Files\7-Zip\7z.exe'; if (Test-Path $p) { $sz = @{ Source = $p } } }
if ($sz) {
    $szDir = Join-Path $work '7zip'
    & $sz.Source x $szArchive "-o$szDir" -y | Out-Null
    Copy-Item (Join-Path $szDir 'x64\7za.exe') -Destination (Join-Path $engines '7z.exe') -Force
    Copy-Item (Join-Path $szDir 'x64\7za.dll') -Destination (Join-Path $engines '7z.dll') -Force -ErrorAction SilentlyContinue
} else {
    Write-Warning "No 7-Zip available to unpack the 7-Zip archive. Copy 7z.exe and 7z.dll into $engines by hand."
}

Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue

Write-Host ""
Write-Host "Bundled into $engines :"
Get-ChildItem $engines -Recurse -File |
    Measure-Object -Property Length -Sum |
    ForEach-Object { Write-Host ("  {0} files, {1:N0} MB" -f $_.Count, ($_.Sum / 1MB)) }
