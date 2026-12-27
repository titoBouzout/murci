$ErrorActionPreference = 'Stop'
$tools = Split-Path -Parent $MyInvocation.MyCommand.Definition

Install-ChocolateyZipPackage -PackageName $env:ChocolateyPackageName -UnzipLocation $tools `
  -Url64bit 'https://github.com/titoBouzout/murci/releases/download/v@VERSION@/murci-windows-x86_64.zip' `
  -Checksum64 '@WINDOWS_SHA256@' -ChecksumType64 'sha256'

# It has windows: the command does not wait for them to be closed.
New-Item "$tools\murci\murci.exe.gui" -ItemType File -Force | Out-Null
$menu = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'Murci.lnk'
Install-ChocolateyShortcut -ShortcutFilePath $menu -TargetPath "$tools\murci\murci.exe"
