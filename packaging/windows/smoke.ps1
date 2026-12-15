#Requires -Version 7.0
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $BinaryDirectory
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Run on a disposable account. Installation uses the regular per-user app ID.
$artifact = (Resolve-Path -LiteralPath $Installer).Path
$scratch = Join-Path ([System.IO.Path]::GetTempPath()) "ForgeCrade Smoke $([guid]::NewGuid())"
$installDirectory = Join-Path $scratch 'Installation'
$null = New-Item -ItemType Directory -Path $scratch
$uninstaller = Join-Path $installDirectory 'unins000.exe'

try {
    $result = Start-Process -FilePath $artifact -ArgumentList @(
        '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', "/DIR=`"$installDirectory`""
    ) -PassThru -Wait
    if ($result.ExitCode -ne 0) {
        throw "The installer exited with code $($result.ExitCode)."
    }
    foreach ($name in @('forgecrade.exe', 'forgecrade-preview.exe', 'forgecrade-maintenance.exe')) {
        $expected = (Get-FileHash -LiteralPath (Join-Path $BinaryDirectory $name) -Algorithm SHA256).Hash
        $actual = (Get-FileHash -LiteralPath (Join-Path $installDirectory $name) -Algorithm SHA256).Hash
        if ($actual -ne $expected) {
            throw "The installed $name differs from the native build."
        }
    }
    $icon = Join-Path $installDirectory 'ForgeCrade.ico'
    $expectedIcon = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot 'ForgeCrade.ico') -Algorithm SHA256).Hash
    if ((Get-FileHash -LiteralPath $icon -Algorithm SHA256).Hash -ne $expectedIcon) {
        throw 'The installed icon differs from the packaged asset.'
    }
    $license = Join-Path $installDirectory 'licenses/legacy/geist.txt'
    if (-not (Test-Path -LiteralPath $license -PathType Leaf)) {
        throw 'The expected asset attribution was not installed.'
    }
} finally {
    if (Test-Path -LiteralPath $uninstaller -PathType Leaf) {
        $result = Start-Process -FilePath $uninstaller -ArgumentList @(
            '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
        ) -PassThru -Wait
        if ($result.ExitCode -ne 0 -or (Test-Path -LiteralPath (Join-Path $installDirectory 'forgecrade.exe'))) {
            throw 'The uninstall check failed.'
        }
    }
    Remove-Item -LiteralPath $scratch -Recurse -Force
}
