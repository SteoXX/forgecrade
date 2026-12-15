#Requires -Version 7.0
param(
    [Parameter(Mandatory)] [string] $Binary,
    [Parameter(Mandatory)] [ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z]+([.-][0-9A-Za-z]+)*)?$')] [string] $Version,
    [Parameter(Mandatory)] [string] $OutputDirectory
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$binaryPath = (Resolve-Path -LiteralPath $Binary).Path
$binaryDirectory = Split-Path -Parent $binaryPath
$previewPath = (Resolve-Path -LiteralPath (Join-Path $binaryDirectory 'forgecrade-preview.exe')).Path
$maintenancePath = (Resolve-Path -LiteralPath (Join-Path $binaryDirectory 'forgecrade-maintenance.exe')).Path
if ((Split-Path -Leaf $binaryPath) -ne 'forgecrade.exe') {
    throw 'The input executable must be named forgecrade.exe.'
}
$null = New-Item -ItemType Directory -Force -Path $OutputDirectory
$output = (Resolve-Path -LiteralPath $OutputDirectory).Path

foreach ($path in @($binaryPath, $previewPath, $maintenancePath)) {
    $stream = [System.IO.File]::OpenRead($path)
    $reader = [System.IO.BinaryReader]::new($stream)
    try {
        if ($reader.ReadUInt16() -ne 0x5A4D) {
            throw 'Invalid DOS executable header.'
        }
        $stream.Position = 0x3C
        $stream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x00004550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'Expected an x64 PE binary.'
        }
    } finally {
        $reader.Dispose()
    }
}

$inno = Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue
if ($inno) {
    $compiler = $inno.Source
} else {
    $compiler = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6/ISCC.exe'
    if (-not (Test-Path -LiteralPath $compiler -PathType Leaf)) {
        throw 'Install Inno Setup 6.3 or later and make ISCC.exe available on PATH.'
    }
}

$legacyLicenses = Join-Path $root 'public/licenses'
$desktopLicenses = Join-Path $root 'apps/desktop/assets/licenses'
$compilerArgs = @(
    "/DAppVersion=$Version"
    "/DBinaryDirectory=$binaryDirectory"
    "/DLegacyLicenses=$legacyLicenses"
    "/O$output"
)
if (Test-Path -LiteralPath $desktopLicenses -PathType Container) {
    $compilerArgs += "/DDesktopLicenses=$desktopLicenses"
}
$compilerArgs += Join-Path $PSScriptRoot 'forgecrade.iss'
& $compiler @compilerArgs
if ($LASTEXITCODE -ne 0) {
    throw "Inno Setup exited with code $LASTEXITCODE."
}

$asset = "forgecrade-$Version-windows-x86_64.exe"
$digest = (Get-FileHash -LiteralPath (Join-Path $output $asset) -Algorithm SHA256).Hash.ToLowerInvariant()
"$digest  $asset" | Set-Content -LiteralPath (Join-Path $output "$asset.sha256") -Encoding ascii
