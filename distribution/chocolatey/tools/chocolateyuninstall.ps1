$ErrorActionPreference = 'Stop'
$menu = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'Murci.lnk'
if (Test-Path $menu) { Remove-Item $menu }
