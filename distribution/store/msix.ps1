# Make the Microsoft Store's package of a built murci.exe. On Windows, with its SDK:
#   distribution\store\msix.ps1 [-Exe target\release\murci.exe] [-Out murci.msix]
# The Store signs it. To install it without the Store, sign it with `signtool`.
param([string]$Exe = "$PSScriptRoot\..\..\target\release\murci.exe", [string]$Out = 'murci.msix')
$ErrorActionPreference = 'Stop'
$store = $PSScriptRoot
$root = Split-Path (Split-Path $store)

$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64" | Where-Object { Test-Path "$($_.FullName)\makeappx.exe" } |
  Sort-Object { [version]$_.Parent.Name } | Select-Object -Last 1
if (-not $sdk) { throw 'the Windows SDK, which has makeappx.exe, is not installed' }

function Invoke-Tool([string]$Name, [string[]]$Arguments) {
  $said = & "$($sdk.FullName)\$Name.exe" @Arguments
  if ($LASTEXITCODE) { throw "$Name failed: $($said -join "`n")" }
}

$version = (Select-String '^version = "(\d+\.\d+\.\d+)"' "$root\Cargo.toml" | Select-Object -First 1).Matches.Groups[1].Value
if ($version.StartsWith('0.')) { Write-Warning "the Store takes no version that starts with 0, and this is $version" }

$folder = Join-Path ([IO.Path]::GetTempPath()) "murci-msix-$PID"
New-Item -ItemType Directory $folder | Out-Null
try {
  Copy-Item $Exe "$folder\murci.exe"
  Copy-Item "$store\*.png" $folder
  Copy-Item "$root\README.md", "$root\COPYING", "$root\LICENSE.md", "$root\THIRD-PARTY.md" $folder
  $manifest = [IO.File]::ReadAllText("$store\AppxManifest.xml").Replace('Version="@VERSION@.0"', "Version=`"$version.0`"")
  [IO.File]::WriteAllText("$folder\AppxManifest.xml", $manifest)
  # The list of which picture is for which size.
  $config = "$folder.xml"
  Invoke-Tool makepri @('createconfig', '/cf', $config, '/dq', 'en-US', '/o')
  Invoke-Tool makepri @('new', '/pr', $folder, '/cf', $config, '/mn', "$folder\AppxManifest.xml", '/of', "$folder\resources.pri", '/o')
  Invoke-Tool makeappx @('pack', '/d', $folder, '/p', $Out, '/o')
} finally {
  Remove-Item -Recurse -Force $folder, "$folder.xml" -ErrorAction SilentlyContinue
}
Get-Item $Out
