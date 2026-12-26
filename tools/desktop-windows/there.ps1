# On the Windows machine: build what was sent and run `checks.ps1` on its
# desktop, which a program started over SSH cannot show a window on.
param([string]$Only)
$sent = 'C:\murci-sent'; $copy = 'C:\murci'; $place = 'C:\murci-desktop'

# A copy made here is marked: another folder of that name is not ours to mirror over.
if ((Test-Path $copy) -and -not (Test-Path "$copy\.murci-copy")) { "$copy is there and is no copy of ours: it is left alone. Nothing was run."; exit 2 }
robocopy $sent $copy /MIR /XD "$copy\target" "$copy\.git" /XF "$copy\.murci-copy" /NFL /NDL /NJH /NJS /NP /R:2 /W:1 | Out-Null
if ($LASTEXITCODE -ge 8) { "robocopy $LASTEXITCODE"; exit 1 }
Set-Content "$copy\.murci-copy" 'made by tools/desktop-windows; mirrored over'

Set-Location $copy
cargo build --locked 2>&1 | ForEach-Object { "$_" } | Select-String '^(error|warning: unused)|^\s+-->|Finished' | ForEach-Object Line
if ($LASTEXITCODE) { 'It does not build.'; exit 1 }

Get-Process murci -EA 0 | Where-Object Path -like "$place\*" | Stop-Process -Force
Remove-SmbShare murci-desktop -Force -EA 0
Remove-Item -Recurse -Force $place -EA 0
if (Test-Path $place) { "$place cannot be emptied"; exit 1 }
New-Item -ItemType Directory "$place\bin", "$place\shared" | Out-Null
Copy-Item target\debug\murci.exe "$place\bin"
# A virtual machine has no OpenGL of its own: Mesa's, if it was put there.
if (Test-Path C:\mesa\x64\opengl32.dll) { Copy-Item C:\mesa\x64\opengl32.dll, C:\mesa\x64\libgallium_wgl.dll "$place\bin" }

$user = (Get-CimInstance Win32_ComputerSystem).UserName
if (-not $user) { 'Nobody is logged into the desktop. Nothing was run.'; exit 2 }
icacls $place /grant "${user}:(OI)(CI)F" /Q | Out-Null
New-SmbShare murci-desktop "$place\shared" -FullAccess $user | Out-Null

$log = "$place\log"; $end = "$place\end"
Set-Content "$place\start.ps1" "try { & '$copy\tools\desktop-windows\checks.ps1' -Only '$Only' *>&1 | ForEach-Object { [IO.File]::AppendAllText('$log', `"`$_``n`") } } finally { Set-Content '$end' `$global:Failed }"
# `--headless`: a console of its own would come up in front of what is checked.
$action = New-ScheduledTaskAction -Execute conhost.exe -Argument "--headless powershell.exe -NoProfile -ExecutionPolicy Bypass -File $place\start.ps1"
# Windows asks for an administrator on a screen no program can reach: for as
# long as this lasts, it lets one on this machine through unasked.
$asking = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
$asked = (Get-ItemProperty $asking).ConsentPromptBehaviorAdmin
Register-ScheduledTask murci-desktop -Action $action -Principal (New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive) -Force | Out-Null
try {
  Set-ItemProperty $asking ConsentPromptBehaviorAdmin 0
  Start-ScheduledTask murci-desktop
  $shown = 0; $until = (Get-Date).AddMinutes(10)
  do {
    $over = (Test-Path $end) -or (Get-Date) -gt $until
    $lines = @(Get-Content $log -Encoding UTF8 -EA 0)
    $lines | Select-Object -Skip $shown; $shown = $lines.Count
    if (-not $over) { Start-Sleep -Milliseconds 500 }
  } until ($over)
  $failed = Get-Content $end -EA 0
} finally {
  Set-ItemProperty $asking ConsentPromptBehaviorAdmin $asked
  Stop-ScheduledTask murci-desktop -EA 0
  Unregister-ScheduledTask murci-desktop -Confirm:$false
  Get-Process murci -EA 0 | Where-Object Path -like "$place\*" | Stop-Process -Force
  Remove-SmbShare murci-desktop -Force
}
if ($failed -ne '0') { exit 1 }
Remove-Item -Recurse -Force $place, $sent -EA 0
exit 0
