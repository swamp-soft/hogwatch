# Manual alternative to F4. Only the separate helper requests elevation.
[CmdletBinding()]
param(
    [switch] $Dashboard,
    [switch] $Sensors,
    [switch] $HelperOnly,
    [switch] $Room,
    [switch] $Fullscreen,
    [switch] $NewWindow,
    [ValidatePattern('^(auto|primary|secondary|largest|[1-9][0-9]{0,3})$')]
    [string] $Monitor,
    [ValidateSet('center', 'fill', 'left', 'right', 'top', 'bottom', 'fullscreen')]
    [string] $Placement
)

$ErrorActionPreference = 'Stop'
if (($Dashboard -and ($Room -or $Sensors)) -or ($Room -and $Sensors)) {
    throw 'Choose one of -Dashboard, -Room or -Sensors.'
}
if ($HelperOnly -and ($Dashboard -or $Room -or $Sensors -or $Fullscreen -or $NewWindow -or $Monitor -or $Placement)) {
    throw '-HelperOnly cannot be combined with desktop options.'
}
if ($Fullscreen -and $Placement) {
    throw 'Use either -Fullscreen or -Placement.'
}
$desktop = Join-Path $PSScriptRoot 'hogwatch.exe'
$helper = Join-Path $PSScriptRoot 'sensor-helper\hogwatch-sensors.exe'
$files = @($helper)
if (-not $HelperOnly) { $files += $desktop }
foreach ($file in $files) {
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
        Start-Process -FilePath $helper -WorkingDirectory (Split-Path -Parent $helper) -Verb RunAs -WindowStyle Hidden
    } catch {
        if ($HelperOnly) { throw }
        Write-Warning "The optional helper did not start. Opening the native dashboard. $($_.Exception.Message)"
    }
}
if ($HelperOnly) { return }

$desktopArgs = @()
if ($NewWindow) { $desktopArgs += '--new-window' }
if ($Dashboard) { $desktopArgs += '--dashboard' }
if ($Sensors) { $desktopArgs += '--sensors' }
if ($Room) { $desktopArgs += '--room' }
if ($Fullscreen) { $desktopArgs += '--fullscreen' }
if ($Monitor) { $desktopArgs += '--monitor', $Monitor.ToLowerInvariant() }
if ($Placement) { $desktopArgs += '--placement', $Placement.ToLowerInvariant() }
$launch = @{ FilePath = $desktop; WorkingDirectory = $PSScriptRoot }
if ($desktopArgs.Count) { $launch.ArgumentList = $desktopArgs }
Start-Process @launch
