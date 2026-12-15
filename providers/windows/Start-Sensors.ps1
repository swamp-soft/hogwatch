# Launch the optional local sensor build. This script is never started by the Rust apps.
[CmdletBinding()]
param(
    [switch] $Room,
    [switch] $Fullscreen
)

$ErrorActionPreference = 'Stop'
$desktop = Join-Path $PSScriptRoot 'hogwatch.exe'
$helper = Join-Path $PSScriptRoot 'sensor-helper\hogwatch-sensors.exe'
foreach ($file in $desktop, $helper) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Missing $file. See providers/windows/README.md for the local build layout."
    }
}

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
try {
    $user = [Security.Principal.WindowsPrincipal]::new($identity)
    if ($user.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Start this launcher in a regular PowerShell window so only the sensor helper runs as administrator.'
    }
} finally {
    $identity.Dispose()
}

$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
$running = Get-Process -Name 'hogwatch-sensors' -ErrorAction SilentlyContinue |
    Where-Object { $_.SessionId -eq $session }
if (-not $running) {
    try {
        Start-Process -FilePath $helper -WorkingDirectory (Split-Path -Parent $helper) -Verb RunAs
    } catch {
        Write-Warning "The optional helper did not start. Opening the native dashboard. $($_.Exception.Message)"
    }
}

$desktopArgs = @('--new-window')
if ($Room) { $desktopArgs += '--room' }
if ($Fullscreen) { $desktopArgs += '--fullscreen' }
Start-Process -FilePath $desktop -WorkingDirectory $PSScriptRoot -ArgumentList $desktopArgs
