# What Murci and a Windows desktop do together. Run on that desktop, by `there.ps1`.
# Each check starts with a Murci and a project of its own, and is told by what
# is in the folders, on the clipboard and in the windows; never by a picture.
param([string]$Only)
. "$PSScriptRoot\hand.ps1"
$place = 'C:\murci-desktop'; $project = "$place\project"; $drop = "$place\drop"; $user = "$place\user"
$shell = New-Object -ComObject Shell.Application
# Written so for Windows PowerShell, which reads a script as anything but UTF-8.
$odd = "a, b $([char]0xFC)$([char]0x4E2D).txt"
$global:Failed = 0
$here = [Diagnostics.Process]::GetCurrentProcess().SessionId

# The folder of a project and what is in it, folders first, as the sidebar lists them.
$rows = @('project', 'inside', $odd, 'three.txt', 'two.txt')

function Start-Murci([string]$root = $project, [string[]]$tabs = @('two.txt', 'three.txt')) {
  Stop-Murci
  Remove-Item -Recurse -Force $user -EA 0
  New-Item -ItemType Directory "$user\session", "$user\theme", "$user\shortcuts" | Out-Null
  # Tall rows and even tabs, for where they are to follow from these alone.
  Set-Content "$user\theme\theme.json" '{ "row_height": 30, "tab_min_width": 120, "tab_max_width": 120 }'
  Set-Content "$user\shortcuts\keymap-tree.json" '[{ "keys": "f6", "command": "os_open" }, { "keys": "f7", "command": "open_with" }, { "keys": "f8", "command": "reveal" }]'
  $session = @{ tree_roots = @($root); open = @(, @($root, $root)); active = 0; tabs = @($tabs | ForEach-Object { @{ path = "$root\$_" } })
    geometry = @{ x = 0; y = 0; w = 700; h = 560; maximized = $false } }
  [IO.File]::WriteAllText("$user\session\session.json", (ConvertTo-Json $session -Depth 5))
  Open-Murci $tabs[0]
}
function Open-Murci([string]$title) {
  $env:MURCI_USER_DIR = $user; $env:MURCI_IPC_DIR = "$place\run"
  $script:murci = Start-Process "$place\bin\murci.exe" -WorkingDirectory $place -PassThru
  $script:window = Until { [Desk]::Windows($murci.Id) | Where-Object { [Desk]::Title($_).StartsWith("$title ") } } "Murci to open with '$title'" 40
  $script:scale = [Desk]::GetDpiForWindow($window) / 96
  [Desk]::Place($window, 0, 0, 700 * $scale, 560 * $scale)
  Until { [Desk]::Seen($window).Width -ge 700 * $scale - 2 } 'the window to be in its place' | Out-Null
  Start-Sleep -Milliseconds 500
  Click $window (Text)
}
function Stop-Murci {
  Get-Process murci -EA 0 | Where-Object Path -like "$place\*" | ForEach-Object { Stop-Process -Force $_; [void]$_.WaitForExit(5000) }
}

# Where things are in the window, in the theme's points, from its corner.
function Spot([double]$x, [double]$y) { $box = [Desk]::Seen($window); [int]($box.Left + $x * $scale), [int]($box.Top + $y * $scale) }
function Wide { [Desk]::Seen($window).Width / $scale }
function Text { Spot 200 400 }
function Row([string]$name) { Spot ((Wide) - 160) (49 + 33 * $rows.IndexOf($name)) }
function Tab([int]$n) { Spot (60 + 120 * $n) 15 }
function Bar { Spot 330 15 }

function Pick([string]$name) { Click $window (Row $name) }
# A button of a dialog, by what is on it: egui tells whoever reads the screen.
function Answer([string]$button) {
  $named = New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::NameProperty, $button)
  $kind = New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Button)
  $both = New-Object Windows.Automation.AndCondition ($named, $kind)
  $found = Until { [Windows.Automation.AutomationElement]::FromHandle($window).FindFirst('Descendants', $both) } "a button that says '$button'"
  $box = Until { $box = $found.Current.BoundingRectangle; if ($box.Width -gt 0) { $box } } "'$button' to be drawn"
  Click $window ([int]($box.X + $box.Width / 2)), ([int]($box.Y + $box.Height / 2))
}
function In-Front([string]$title) { Until { [Desk]::Title($window).StartsWith("$title ") } "'$title' in the title, which is '$([Desk]::Title($window))'" | Out-Null }
function Saved([string]$meant) {
  Press $window 'ctrl+s'
  $file = "$project\two.txt"
  try { Until { [IO.File]::ReadAllText($file) -ceq $meant } 'the text' 5 | Out-Null }
  catch { throw "what was saved is '$(([IO.File]::ReadAllText($file).ToCharArray() | ForEach-Object { if ([int]$_ -gt 126 -or [int]$_ -lt 32) { '<{0:X}>' -f [int]$_ } else { $_ } }) -join '')'" }
}
function Listed([string]$folder) { (Get-ChildItem $folder | Sort-Object Name | ForEach-Object Name) -join '|' }
function Holds([string]$folder, [string[]]$names) {
  $meant = ($names | Sort-Object) -join '|'
  Until { (Listed $folder) -eq $meant } "'$meant' in $folder, which has '$(Listed $folder)'" | Out-Null
}

# Explorer on a folder of ours, beside Murci.
function Explorer([string]$folder) {
  $find = { @($shell.Windows()) | Where-Object { $_.Document -and $_.Document.Folder.Self.Path -eq $folder } | Select-Object -First 1 }
  $shell.Open($folder)
  $script:explorer = Until $find "Explorer on $folder" 20
  $script:beside = [IntPtr]$explorer.HWND
  $room = [Desk]::Room(); $left = [int](720 * $scale)
  [Desk]::Place($beside, $left, 40, $room.Right - $left - 10, $room.Bottom - 80)
  Start-Sleep -Milliseconds 600
}
# In the list and under its last file.
function Blank { $box = [Desk]::Seen($beside); [int]($box.Right - 60 * $scale), [int]($box.Bottom - 90 * $scale) }
function Pick-There([string]$name) {
  Click $beside (Blank)
  $item = Until { $explorer.Document.Folder.ParseName($name) } "$name in Explorer"
  $explorer.Document.SelectItem($item, 29)
}
function Close-Explorers {
  @($shell.Windows()) | Where-Object { $_.Document -and "$($_.Document.Folder.Self.Path)" -like "$place*" } | ForEach-Object { $_.Quit() }
}
# A program that started since, by its name; it is ended again.
function Started([datetime]$since, [string]$name, [string]$title) {
  $one = Until { Get-Process -Name ($name -split '\|') -EA 0 | Where-Object { $_.SessionId -eq $here -and $_.Id -ne $PID -and $_.StartTime -gt $since -and $_.MainWindowTitle -like $title } | Select-Object -First 1 } "$name to start" 15
  Stop-Process -Force $one
}
function Bin([string]$folder) {
  $shell.Namespace(10).Items() | Where-Object { $_.ExtendedProperty('System.Recycle.DeletedFrom') -eq $folder } | ForEach-Object { [IO.Path]::GetFileName($_.Name) }
}

$checks = [ordered]@{
  'drag a row into Explorer' = {
    Explorer $drop
    Drag $window (Row $odd) @((Blank), (Blank)) -Holding ctrl
    Holds $drop $odd
    Holds $project $rows[1..4]
  }
  'drag a tab into Explorer' = {
    Explorer $drop
    Drag $window (Tab 1) @((Blank), (Blank)) -Holding ctrl
    Holds $drop 'three.txt'
    Same ([Desk]::Windows($murci.Id).Count) 1 'the number of windows'
    # Nothing is left held: the next click is an ordinary one.
    Click $window (Tab 1); In-Front 'three.txt'
  }
  'drag, and think better of it' = {
    Explorer $drop
    # Without Ctrl by then: with it, Escape opens the Start menu.
    Drag $window (Row 'three.txt') @((Blank), (Blank)) -Holding ctrl -Then {
      foreach ($key in 0x11, 27) { if ($key -eq 27) { [Desk]::Key($key, $true) }; [Desk]::Key($key, $false); Start-Sleep -Milliseconds 200 }
    }
    Start-Sleep -Milliseconds 500
    Same ([Desk]::Windows($murci.Id).Count) 1 'the number of windows'
    Holds $drop @()
  }
  'drag out and back in' = {
    Drag $window (Row $odd) @((Spot 740 300), (Text)) -Holding ctrl
    In-Front $odd
    Same ([Desk]::Windows($murci.Id).Count) 1 'the number of windows'
  }
  'drag a tab out into a window' = {
    Drag $window (Tab 1) @((Spot 740 300), (Spot 760 380))
    Until { [Desk]::Windows($murci.Id).Count -eq 2 } 'a second window' | Out-Null
  }
  'copy in Explorer, paste here' = {
    Set-Content "$drop\$odd" there
    Set-Content "$drop\new.txt" there
    Explorer $drop
    Pick-There 'new.txt'; Press $beside 'ctrl+c'
    Until { (Clipboard-Files) -eq "$drop\new.txt" } 'the file on the clipboard' | Out-Null
    Pick 'inside'; Press $window 'ctrl+v'; Answer 'Copy'
    Holds "$project\inside" 'new.txt'
    Holds $drop 'new.txt', $odd
  }
  'cut in Explorer, paste here' = {
    Set-Content "$drop\new.txt" there
    Explorer $drop
    Pick-There 'new.txt'; Press $beside 'ctrl+x'
    Until { (Clipboard-Files) -eq "$drop\new.txt" } 'the file on the clipboard' | Out-Null
    Pick 'inside'; Press $window 'ctrl+v'; Answer 'Move'
    Holds "$project\inside" 'new.txt'
    Holds $drop @()
  }
  'copy here, paste in Explorer' = {
    Explorer $drop
    Pick $odd; Press $window 'ctrl+c'
    Until { (Clipboard-Files) -eq "$project\$odd" } 'the file on the clipboard' | Out-Null
    Click $beside (Blank); Press $beside 'ctrl+v'
    Holds $drop $odd
    Holds $project $rows[1..4]
  }
  'cut here, paste in Explorer' = {
    Explorer $drop
    Pick 'three.txt'; Press $window 'ctrl+x'
    Until { (Clipboard-Files) -eq "$project\three.txt" } 'the file on the clipboard' | Out-Null
    Click $beside (Blank); Press $beside 'ctrl+v'
    Holds $drop 'three.txt'
    Holds $project 'inside', $odd, 'two.txt'
  }
  'open a file whose name has a comma' = {
    $since = Get-Date
    Pick $odd; Press $window 'f6'
    Started $since 'notepad' '*a, b *'
  }
  'open with' = {
    $since = Get-Date
    Pick $odd; Press $window 'f7'
    Started $since 'OpenWith' '*'
  }
  'a terminal on a folder' = {
    $since = Get-Date
    Pick 'inside'; Press $window 'f6'
    Started $since 'WindowsTerminal|pwsh|powershell|cmd' '?*'
  }
  'reveal' = {
    Pick $odd; Press $window 'f8'
    $there = Until { @($shell.Windows()) | Where-Object { $_.Document -and $_.Document.Folder.Self.Path -eq $project -and $_.Document.SelectedItems().Count } } 'Explorer with a file selected' 20
    Same (($there.Document.SelectedItems() | ForEach-Object { Split-Path -Leaf $_.Path }) -join '|') $odd 'what is selected'
  }
  'snap and maximize with the keyboard' = {
    $room = [Desk]::Room()
    Press $window 'win+left'
    Until { [Desk]::Seen($window).Height -eq $room.Height } 'the height of the screen' | Out-Null
    Near ([Desk]::Seen($window).Left) $room.Left 'the left edge'
    Stop-Murci; Start-Murci
    Press $window 'win+right'
    Until { [Desk]::Seen($window).Height -eq $room.Height } 'the height of the screen' | Out-Null
    Near ([Desk]::Seen($window).Right) $room.Right 'the right edge'
    Stop-Murci; Start-Murci
    $was = "$([Desk]::Seen($window))"
    Press $window 'win+up'
    Until { [Desk]::IsZoomed($window) } 'it to be maximized' | Out-Null
    # Whole, and not over the taskbar.
    Until { "$([Desk]::Seen($window))" -eq "$room" } "it to fill $room, and it is at $([Desk]::Seen($window))" | Out-Null
    Press $window 'win+down'
    Until { "$([Desk]::Seen($window))" -eq $was } "it to be back at $was" | Out-Null
  }
  'move, resize and maximize with the mouse' = {
    $was = [Desk]::Seen($window)
    Drag $window (($was.Right - 1), ($was.Top + 300)) @(, @(($was.Right + 149), ($was.Top + 300)))
    Until { [Math]::Abs([Desk]::Seen($window).Width - $was.Width - 150) -le 16 } "it to be 150 wider than $was, and it is at $([Desk]::Seen($window))" | Out-Null
    $from = Bar
    Drag $window $from @(, @(($from[0] + 100), ($from[1] + 120)))
    Until { [Math]::Abs([Desk]::Seen($window).Top - $was.Top - 120) -le 16 } "it to be 120 lower, and it is at $([Desk]::Seen($window))" | Out-Null
    $from = Bar
    Drag $window $from @(@(($from[0] + 100), 60), @(($from[0] + 100), 0))
    Until { [Desk]::IsZoomed($window) } 'the top of the screen to maximize it' | Out-Null
  }
  'dead keys and AltGr' = {
    $written = ''
    # US-International, Spanish and German: accents, then what AltGr has there.
    foreach ($one in @(
        @{ layout = '00020409'; keys = '222', 'e', 'altgr+q'; says = 0xE9, 0xE4 },
        @{ layout = '0000040A'; keys = '222', 'a', '192', 'altgr+2', 'altgr+e'; says = 0xE1, 0xF1, 0x40, 0x20AC },
        @{ layout = '00000407'; keys = '220', 'o', 'altgr+q', 'altgr+226'; says = 0xF4, 0x40, 0x7C })) {
      [Desk]::Layout($window, $one.layout); Start-Sleep -Milliseconds 700
      # Something plain first: a layout is taken up with a key.
      Press $window 'x'
      Press $window $one.keys
      $written += 'x' + (-join ($one.says | ForEach-Object { [char]$_ }))
    }
    [Desk]::Layout($window, '00000409'); Start-Sleep -Milliseconds 500
    Saved "$written`n"
  }
  'Korean' = {
    $before = Get-WinUserLanguageList
    try {
      $with = Get-WinUserLanguageList
      if (-not ($with | Where-Object LanguageTag -like 'ko*')) { $with.Add('ko-KR'); Set-WinUserLanguageList $with -Force -WarningAction SilentlyContinue }
      # A program is told which there are as it starts.
      Start-Sleep -Milliseconds 1500; Start-Murci
      [Desk]::Layout($window, '00000412'); Start-Sleep -Milliseconds 1500
      # It starts in Latin or in Korean letters, as it was left: the other one, then.
      foreach ($last in $false, $true) {
        Press $window 'd', 'k', 's', 's', 'u', 'd', 'enter'
        try { Saved "$([char]0xC548)$([char]0xB155)`n"; break } catch { if ($last) { throw } }
        Press $window 'ctrl+a', 'delete', 'hangul'; Start-Sleep -Milliseconds 300
      }
    } finally {
      [Desk]::Layout($window, '00000409')
      Set-WinUserLanguageList $before -Force -WarningAction SilentlyContinue
    }
  }
  'log off with something unsaved' = {
    Press $window 't', 'y', 'p', 'e', 'd', 'ctrl+plus'
    # At once, before what is written now and then has been.
    Same ([Desk]::LogOff([Desk]::Windows($murci.Id))) $true 'whether it may end'
    Stop-Murci
    Same ([IO.File]::ReadAllText("$project\two.txt")) '' 'the file'
    if ((Get-Content -Raw "$user\settings\settings.json") -notmatch '"zoom": 1\.1') { throw 'the zoom was not kept' }
    Open-Murci 'two.txt'
    Saved "typed`n"
  }
  'delete into the recycle bin' = {
    Pick 'three.txt'; Press $window 'delete'; Answer 'Move to Trash'
    Holds $project 'inside', $odd, 'two.txt'
    Until { (Bin $project) -match '^three' } 'the file in the recycle bin' | Out-Null
  }
  'delete where there is no recycle bin' = {
    $places = @('\\localhost\murci-desktop')
    # A stick, if one is in that is called so.
    $stick = [IO.DriveInfo]::GetDrives() | Where-Object { $_.DriveType -eq 'Removable' -and $_.IsReady -and $_.VolumeLabel -eq 'MURCI' } | Select-Object -First 1
    if ($stick) { $places += $stick.Name.TrimEnd('\') } else { '     (no stick called MURCI is in: only a share)' }
    foreach ($place_without in $places) {
      $root = "$place_without\project"
      New-Item -ItemType Directory -Force "$root\inside" | Out-Null
      foreach ($name in $rows[2..4]) { [IO.File]::WriteAllText("$root\$name", '') }
      Start-Murci $root
      Pick 'three.txt'; Press $window 'delete'; Answer 'Move to Trash'
      Answer 'Cancel'
      Start-Sleep -Milliseconds 500
      Holds $root $rows[1..4]
      Pick 'three.txt'; Press $window 'delete'; Answer 'Move to Trash'
      Answer 'Delete Permanently'
      Holds $root 'inside', $odd, 'two.txt'
      Stop-Murci
      Remove-Item -Recurse -Force $root
    }
  }
}

if ([Desk]::GetForegroundWindow() -eq [IntPtr]::Zero) { 'The desktop is locked.'; $global:Failed = 1; return }
$run = 0
foreach ($name in $checks.Keys) {
  if ($Only -and $name -notlike "*$Only*") { continue }
  $run++
  $watch = [Diagnostics.Stopwatch]::StartNew()
  try {
    Close-Explorers
    foreach ($folder in $project, $drop) { Remove-Item -Recurse -Force $folder -EA 0; New-Item -ItemType Directory $folder | Out-Null }
    New-Item -ItemType Directory "$project\inside" | Out-Null
    foreach ($file in $rows[2..4]) { [IO.File]::WriteAllText("$project\$file", '') }
    Start-Murci
    & $checks[$name]
    'ok   {0} ({1:n0} s)' -f $name, $watch.Elapsed.TotalSeconds
  } catch {
    $global:Failed++
    'FAILED {0}: {1} (line {2})' -f $name, $_.Exception.Message, $_.InvocationInfo.ScriptLineNumber
  }
}
Close-Explorers; Stop-Murci
if (-not $run) { "No check is called '$Only'."; $global:Failed = 1 } else { "$($run - $global:Failed) of $run right." }
