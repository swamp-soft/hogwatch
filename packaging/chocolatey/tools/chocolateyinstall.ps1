$ErrorActionPreference = 'Stop'

$toolsDir = Split-Path -Parent $MyInvocation.MyCommand.Definition

$packageArgs = @{
    packageName    = $env:ChocolateyPackageName
    unzipLocation  = $toolsDir
    url64bit       = 'https://github.com/swamp-soft/hogwatch/releases/download/v0.3.0/hogwatch-v0.3.0-x86_64-pc-windows-msvc.zip'
    checksum64     = '1dd4d81464c5335f45da2c746b4a78b671a0a1156cc3814ce03d9b0b654af5f9'
    checksumType64 = 'sha256'
}

Install-ChocolateyZipPackage @packageArgs

# Mark hogwatch.exe as a GUI shim so Chocolatey does not open a lingering console window.
New-Item -ItemType File -Force -Path (Join-Path $toolsDir 'hogwatch.exe.gui') | Out-Null
