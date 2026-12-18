$ErrorActionPreference = 'Stop'

$toolsDir = Split-Path -Parent $MyInvocation.MyCommand.Definition

$packageArgs = @{
    packageName    = $env:ChocolateyPackageName
    unzipLocation  = $toolsDir
    url64bit       = 'https://github.com/swamp-soft/hogwatch/releases/download/v0.3.0/hogwatch-v0.3.0-x86_64-pc-windows-msvc.zip'
    checksum64     = '<SHA256_FROM_RELEASE>'
    checksumType64 = 'sha256'
}

Install-ChocolateyZipPackage @packageArgs

# Mark hogwatch.exe as a GUI shim so Chocolatey does not open a lingering console window.
New-Item -ItemType File -Force -Path (Join-Path $toolsDir 'hogwatch.exe.gui') | Out-Null
