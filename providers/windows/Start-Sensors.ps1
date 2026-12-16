# Launch the optional local sensor build. This script is never started by the Rust apps.
[CmdletBinding()]
param(
    [switch] $Dashboard,
    [switch] $Room,
    [switch] $Fullscreen,
    [switch] $NewWindow,
    [ValidatePattern('^(auto|primary|secondary|largest|[1-9][0-9]{0,3})$')]
    [string] $Monitor,
    [ValidateSet('center', 'fill', 'left', 'right', 'top', 'bottom', 'fullscreen')]
    [string] $Placement
)

$ErrorActionPreference = 'Stop'
if ($Dashboard -and $Room) {
    throw 'Use either -Dashboard or -Room.'
}
if ($Fullscreen -and $Placement) {
    throw 'Use either -Fullscreen or -Placement.'
}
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

$desktopArgs = @()
if ($NewWindow) { $desktopArgs += '--new-window' }
if ($Dashboard) { $desktopArgs += '--dashboard' }
if ($Room) { $desktopArgs += '--room' }
if ($Fullscreen) { $desktopArgs += '--fullscreen' }
if ($Monitor) { $desktopArgs += '--monitor', $Monitor.ToLowerInvariant() }
if ($Placement) { $desktopArgs += '--placement', $Placement.ToLowerInvariant() }
$launch = @{ FilePath = $desktop; WorkingDirectory = $PSScriptRoot }
if ($desktopArgs.Count) { $launch.ArgumentList = $desktopArgs }
Start-Process @launch
