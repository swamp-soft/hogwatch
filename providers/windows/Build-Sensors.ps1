# Build the optional local pair. The trusted digest is compiled into both
# Rust clients and written beside the helper for the manual launcher.
# A normal Cargo build requires no .NET SDK or helper.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$previous = $env:HOGWATCH_HELPER_SHA256
Push-Location -LiteralPath (Join-Path $PSScriptRoot '..\..')
try {
    $project = 'providers/windows/Hogwatch.Sensors.csproj'
    dotnet restore $project --locked-mode --source https://api.nuget.org/v3/index.json
    if ($LASTEXITCODE) { throw 'Sensor dependency restore failed.' }
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Could not locate the Cargo target directory.' }
    $release = Join-Path $metadata.target_directory 'release'
    $dest = Join-Path $release 'sensor-helper'
    dotnet publish $project --no-restore -c Release -o $dest
    if ($LASTEXITCODE) { throw 'Building the Windows helper failed.' }
    $program = Join-Path $dest 'hogwatch-sensors.exe'
    & $program --self-test
    if ($LASTEXITCODE) { throw 'Sensor helper self-test failed.' }
    $digest = (Get-FileHash -LiteralPath $program -Algorithm SHA256).Hash.ToLowerInvariant()
    $digestFile = Join-Path $dest 'hogwatch-sensors.sha256'
    [System.IO.File]::WriteAllText($digestFile, "$digest`n", [System.Text.Encoding]::ASCII)
    $env:HOGWATCH_HELPER_SHA256 = $digest
    cargo build --locked --workspace --release
    if ($LASTEXITCODE) { throw 'Building the desktop and terminal failed.' }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Start-Sensors.ps1') -Destination $release
    Write-Output "Open either client in $release and press F4 to connect the helper."
} finally {
    $env:HOGWATCH_HELPER_SHA256 = $previous
    Pop-Location
}
