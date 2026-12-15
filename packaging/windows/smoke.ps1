#Requires -Version 7.0
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $BinaryDirectory,
    [switch] $Launch
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Run on a disposable account. Installation uses the regular per-user app ID.
$artifact = (Resolve-Path -LiteralPath $Installer).Path
$scratch = Join-Path ([System.IO.Path]::GetTempPath()) "ForgeCrade Smoke $([guid]::NewGuid())"
$installDirectory = Join-Path $scratch 'Installation'
$null = New-Item -ItemType Directory -Path $scratch
$uninstaller = Join-Path $installDirectory 'unins000.exe'

function Test-DesktopLaunch {
    param([string] $Executable, [string] $ScratchDirectory)

    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class ForgeCradeSmokeSqlite
{
    [DllImport("winsqlite3.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int sqlite3_open_v2(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string path, out IntPtr database, int flags, IntPtr vfs);

    [DllImport("winsqlite3.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int sqlite3_prepare_v2(
        IntPtr database, [MarshalAs(UnmanagedType.LPUTF8Str)] string sql,
        int length, out IntPtr statement, IntPtr tail);

    [DllImport("winsqlite3.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int sqlite3_step(IntPtr statement);

    [DllImport("winsqlite3.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int sqlite3_finalize(IntPtr statement);

    [DllImport("winsqlite3.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int sqlite3_close(IntPtr database);

    public static bool RegistryReady(string path)
    {
        const int ReadOnly = 1;
        const int Row = 100;
        var result = sqlite3_open_v2(path, out var database, ReadOnly, IntPtr.Zero);
        try
        {
            if (result != 0) return false;
            result = sqlite3_prepare_v2(database,
                "SELECT 1 FROM sqlite_master WHERE name='project_registry' AND type='table'",
                -1, out var statement, IntPtr.Zero);
            try { return result == 0 && sqlite3_step(statement) == Row; }
            finally { if (statement != IntPtr.Zero) sqlite3_finalize(statement); }
        }
        finally { if (database != IntPtr.Zero) sqlite3_close(database); }
    }
}
'@

    $state = Join-Path $ScratchDirectory 'State'
    $profile = Join-Path $ScratchDirectory 'WebView'
    $temporary = Join-Path $ScratchDirectory 'Temp'
    $null = New-Item -ItemType Directory -Path $state, $profile, $temporary
    $database = Join-Path $state 'forgecrade.sqlite'
    $start = [System.Diagnostics.ProcessStartInfo]::new($Executable)
    $start.WorkingDirectory = $ScratchDirectory
    $start.UseShellExecute = $false
    $start.Environment.Clear()
    # Keep only paths needed for native DLLs and WebView2 runtime discovery.
    foreach ($key in @('SystemRoot', 'WINDIR', 'SystemDrive', 'ProgramFiles', 'ProgramFiles(x86)', 'ProgramW6432', 'ProgramData')) {
        $value = [Environment]::GetEnvironmentVariable($key)
        if ($value) { $start.Environment[$key] = $value }
    }
    $start.Environment['Path'] = Join-Path $env:SystemRoot 'System32'
    $start.Environment['FORGECRADE_DATA_DIR'] = $state
    $start.Environment['WEBVIEW2_USER_DATA_FOLDER'] = $profile
    $start.Environment['TEMP'] = $temporary
    $start.Environment['TMP'] = $temporary
    $process = [System.Diagnostics.Process]::Start($start)
    try {
        $deadline = [System.Diagnostics.Stopwatch]::StartNew()
        while ($deadline.Elapsed.TotalSeconds -lt 30) {
            $process.Refresh()
            if ($process.HasExited) {
                throw "The packaged app exited before initialization (code $($process.ExitCode))."
            }
            if ($process.MainWindowHandle -ne [IntPtr]::Zero -and $process.MainWindowTitle -eq 'Forgecrade' -and
                (Test-Path -LiteralPath $database -PathType Leaf) -and [ForgeCradeSmokeSqlite]::RegistryReady($database)) {
                Write-Output 'ForgeCrade window visible and live SQLite project registry verified'
                return
            }
            Start-Sleep -Milliseconds 250
        }
        throw 'The packaged app did not initialize a SQLite registry and a visible window within 30 seconds.'
    } finally {
        if (-not $process.HasExited) {
            if (-not $process.CloseMainWindow() -or -not $process.WaitForExit(3000)) {
                $process.Kill($true)
                if (-not $process.WaitForExit(5000)) { throw 'The smoke-test process did not exit.' }
            }
        }
        $process.Dispose()
    }
}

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
    if ($Launch) {
        Test-DesktopLaunch -Executable (Join-Path $installDirectory 'forgecrade.exe') -ScratchDirectory $scratch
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
