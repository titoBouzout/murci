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

function Start-Murci([string]$root = $project, [string[]]$tabs = @('two.txt', 'three.txt'), [string]$editor = '{}') {
  Stop-Murci
  Remove-Item -Recurse -Force $user -EA 0
  New-Item -ItemType Directory "$user\session", "$user\theme", "$user\shortcuts" | Out-Null
  # Tall rows and even tabs, for where they are to follow from these alone.
  New-Item -ItemType Directory "$user\settings" | Out-Null; Set-Content "$user\settings\editor.json" $editor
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
# Whether some text that starts so is anywhere in the window.
function Said { [Windows.Automation.AutomationElement]::FromHandle($window).FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name } }
function Says([string]$start) { @(Said | Where-Object { $_ -like "$start*" }).Count -gt 0 }
# Purple all over the screen, so that nothing behind a window is light.
function Backdrop {
  $script:behind = New-Object Windows.Forms.Form -Property @{ FormBorderStyle = 'None'; WindowState = 'Maximized'; BackColor = 'Purple'; ShowInTaskbar = $false }
  $behind.Show(); 1..5 | ForEach-Object { [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 40 }
}
# A window that opens has something else than white in it from the start.
function Not-Light($looks, [string]$what) {
  $seen = $looks.Invoke()
  if ($seen.Count -lt 5) { throw "$what was looked at $($seen.Count) times" }
  if (@($seen | Where-Object { [int]$_ -gt 50 }).Count) { throw "$what was light: of a hundred places, $($seen -join ' ')" }
}
# What only an administrator may write, and all may read.
function Deny([string]$file) { icacls $file /inheritance:r /grant '*S-1-5-32-544:F' '*S-1-5-32-545:R' /Q | Out-Null; if ($LASTEXITCODE) { throw "icacls $LASTEXITCODE" } }
function In-Front([string]$title) { Until { [Desk]::Title($window).StartsWith("$title ") } "'$title' in the title, which is '$([Desk]::Title($window))'" | Out-Null }
function Saved([string]$meant) {
  Press $window 'ctrl+s'
  $file = "$project\two.txt"
  try { Until { [IO.File]::ReadAllText($file) -ceq $meant } 'the text' 5 | Out-Null }
  catch { throw "what was saved is '$(([IO.File]::ReadAllText($file).ToCharArray() | ForEach-Object { if ([int]$_ -gt 126 -or [int]$_ -lt 32) { '<{0:X}>' -f [int]$_ } else { $_ } }) -join '')'" }
}
# A page of numbered lines in the first tab, and what is written there after something is done to it.
function After([scriptblock]$do) {
  Stop-Murci; [IO.File]::WriteAllText("$project\two.txt", (-join (1..300 | ForEach-Object { "line $_ of these`n" }))); Start-Murci
  # Or a click is the second of a double one.
  Start-Sleep -Milliseconds 700
  & $do
  Press $window 'x', 'ctrl+s'
  Until { [IO.File]::ReadAllText("$project\two.txt") -match 'x' } 'what was typed' | Out-Null
  $lines = [IO.File]::ReadAllText("$project\two.txt") -split "`n"
  $n = 0..($lines.Count - 1) | Where-Object { $lines[$_] -match 'x' } | Select-Object -First 1
  "$($lines.Count) lines, and $($n + 1) is '$($lines[$n])'"
}
# With the input method of a language: `$do` is tried again after `$turn`, for it starts in Latin or not as it was left.
function With-Method([string]$language, [string]$layout, [string[]]$turn, [scriptblock]$do) {
  $before = Get-WinUserLanguageList
  try {
    $with = Get-WinUserLanguageList
    if (-not ($with | Where-Object LanguageTag -like "$language*")) { $with.Add($language); Set-WinUserLanguageList $with -Force -WarningAction SilentlyContinue }
    Start-Sleep -Milliseconds 1500; Start-Murci
    [Desk]::Layout($window, $layout); Start-Sleep -Milliseconds 1500
    foreach ($last in $false, $false, $false, $true) {
      try { & $do; break } catch { if ($last) { throw } }
      Press $window 'escape', 'escape', 'ctrl+a', 'delete'; Press $window $turn; Start-Sleep -Milliseconds 400
    }
  } finally {
    [Desk]::Layout($window, '00000409'); Stop-Murci
    Set-WinUserLanguageList $before -Force -WarningAction SilentlyContinue
  }
}
# What window is on a place of the screen.
function What($at) { $one = [Desk]::Under($at[0], $at[1]); "'$([Desk]::Title($one))', a $([Desk]::Kind($one)) at $([Desk]::Seen($one))" }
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
# A console beside Murci, where `g` and Enter run these lines.
function Terminal([string[]]$lines) {
  Set-Content "$drop\g.cmd" (@('@echo off') + $lines)
  Start-Process conhost.exe 'cmd.exe /k title murci-terminal' -WorkingDirectory $drop
  $script:terminal = Until { $one = [Desk]::Titled('murci-terminal'); if ($one -ne [IntPtr]::Zero) { $one } } 'a terminal' 15
  $left = [int](720 * $scale)
  [Desk]::Place($terminal, $left, 40, [Desk]::Room().Right - $left - 10, 400)
  Start-Sleep -Milliseconds 500
  # By its bar: a click inside selects, and holds what runs.
  Click $terminal @(($left + 200), 54)
}
function Close-Terminal { Get-Process cmd -EA 0 | Where-Object { $_.SessionId -eq $here -and $_.MainWindowTitle -like '*murci-terminal*' } | Stop-Process -Force }
function Comes-Forward([IntPtr]$one, [string]$what) { Until { [Desk]::GetForegroundWindow() -eq $one } "$what to come forward, where '$([Desk]::Title([Desk]::GetForegroundWindow()))' is" | Out-Null }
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
  'drag text in from another program' = {
    # On a thread of its own, which a drag holds until it is over.
    $source = @'
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form -Property @{ Text = 'text to drag'; StartPosition = 'Manual'; Left = 1200; Top = 200; Width = 400; Height = 300; TopMost = $true }
$form.Add_MouseDown({ [void]$form.DoDragDrop('dragged', 'Copy') })
[void]$form.ShowDialog()
'@
    $other = Start-Process powershell -ArgumentList '-NoProfile', '-STA', '-EncodedCommand', ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($source))) -NoNewWindow -PassThru
    try {
      $form = Until { [Desk]::Windows($other.Id) | Where-Object { [Desk]::Title($_) -eq 'text to drag' } } 'the window to drag from' 20
      foreach ($taken in $true, $false) {
        Stop-Murci; [IO.File]::WriteAllText("$project\two.txt", "one`n")
        Start-Murci -editor "{ `"drag_text`": $("$taken".ToLower()) }"
        $box = [Desk]::Seen($form)
        Drag $form (($box.Left + 100), ($box.Top + 150)) @((Spot 400 300), (Text))
        Click $window (Text); Press $window 'ctrl+s'; Start-Sleep -Milliseconds 700
        Same ([IO.File]::ReadAllText("$project\two.txt") -match 'dragged') $taken "whether text was dropped, asked for being $taken"
      }
    } finally { Stop-Process -Force $other -EA 0 }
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
  'drag a tab out with Shift, and the system moves its window' = {
    Drag $window (Tab 1) @((Spot 740 300), (Spot 760 380)) -Holding shift -Then {
      $torn = Until { [Desk]::Windows($murci.Id) | Where-Object { $_ -ne $window } | Select-Object -First 1 } 'a second window, with the button still down'
      Start-Sleep -Milliseconds 700
      $was = [Desk]::Seen($torn); $to = Spot 800 420
      [Desk]::PointAt($to[0], $to[1])
      Until { [Desk]::Seen($torn).Left -gt $was.Left -and [Desk]::Seen($torn).Top -gt $was.Top } "it to follow the pointer from $was" | Out-Null
    }
    # Let go of, it stays, and the window it came from takes the mouse.
    $torn = [Desk]::Windows($murci.Id) | Where-Object { $_ -ne $window } | Select-Object -First 1
    $was = "$([Desk]::Seen($torn))"
    $to = Spot 300 200
    [Desk]::PointAt($to[0], $to[1]); Start-Sleep -Milliseconds 400
    Same "$([Desk]::Seen($torn))" $was 'where it is'
    In-Front 'two.txt'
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
      # The first time since Windows started it takes a while to be there.
      foreach ($last in $false, $false, $false, $true) {
        Press $window 'd', 'k', 's', 's', 'u', 'd', 'enter'
        try { Saved "$([char]0xC548)$([char]0xB155)`n"; break } catch { if ($last) { throw } }
        Press $window 'ctrl+a', 'delete', 'hangul'; Start-Sleep -Milliseconds 300
      }
      # Backspace takes a letter off the syllable, and not the syllable.
      Press $window 'ctrl+a', 'delete', 'd', 'k', 's', 'back', 'enter'
      Saved "$([char]0xC544)`n"
      # One going on when another window is gone to is written, and once.
      Press $window 'ctrl+a', 'delete', 'd', 'k', 's'
      Explorer $drop; Click $beside (Blank)
      Start-Sleep -Milliseconds 400
      Click $window (Bar)
      Saved "$([char]0xC548)`n"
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
  'no window is white before it is drawn' = {
    Stop-Murci; Backdrop
    New-Item -ItemType Directory -Force "$user\settings" | Out-Null
    Set-Content "$user\settings\settings.json" '{ "appearance": "dark" }'
    try {
      # What would be: a window that is white, which has to be noticed.
      $looks = [Desk]::Light($PID, 1500)
      $white = New-Object Windows.Forms.Form -Property @{ Text = 'white'; Width = 700; Height = 500; BackColor = 'White'; TopMost = $true }
      $white.Show(); 1..20 | ForEach-Object { [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 40 }
      $noticed = ''; try { Not-Light $looks 'white' } catch { $noticed = "$_" }
      $white.Close(); if ($noticed -notlike 'white was light*') { throw "a white window goes unnoticed: $noticed" }
      $looks = [Desk]::Light(0, 6000)
      Open-Murci 'two.txt'
      Not-Light $looks 'the first window'
      foreach ($one in @{ keys = 'ctrl+alt+n'; what = 'a new window' }, @{ keys = 'ctrl+comma'; what = 'the settings window' }) {
        $looks = [Desk]::Light($murci.Id, 2500)
        Press $window $one.keys
        Not-Light $looks $one.what
        Stop-Murci; Open-Murci 'two.txt'
      }
      $looks = [Desk]::Light($murci.Id, 5000)
      Drag $window (Tab 1) @((Spot 740 300), (Spot 760 380))
      Not-Light $looks 'the window of a tab dragged out'
    } finally { $behind.Close() }
  }
  'copy while another program has the clipboard' = {
    [Windows.Forms.Clipboard]::SetText('before')
    Press $window 'x', 'ctrl+a'
    $holder = New-Object Windows.Forms.Form
    $let = [Desk]::HoldClipboard($holder.Handle)
    try {
      Press $window 'ctrl+c'
      Until { Says 'error: Nothing was copied' } "the status line to say that nothing was copied, where there is $((Said) -join ' / ')" | Out-Null
    } finally { [void]$let.Set() }
    Start-Sleep -Milliseconds 200
    Same ([Windows.Forms.Clipboard]::GetText()) 'before' 'the clipboard'
    Press $window 'ctrl+c'
    Until { [Windows.Forms.Clipboard]::GetText().Trim() -ceq 'x' } 'the text on the clipboard' | Out-Null
  }
  'save what only an administrator may' = {
    $file = "$project\two.txt"
    Deny $file; $access = (Get-Acl $file).Sddl
    Press $window 'x', 'ctrl+s'
    Answer 'Cancel'
    Same ([IO.File]::ReadAllText($file)) '' 'the file'
    Press $window 'ctrl+s'
    Answer 'Save as Administrator'
    # Who writes it has it alone meanwhile.
    Until { try { [IO.File]::ReadAllText($file) -ceq "x`n" } catch [IO.IOException] { $false } } 'the text' 15 | Out-Null
    Same ((Get-Acl $file).Sddl) $access 'who may do what with it'
    # Saved, so there is nothing more to save, and it closes unasked.
    Until { -not (Says 'Save as Administrator') } 'the question to be gone' | Out-Null
    Holds $project $rows[1..4]
    # One that is marked read-only is that to an administrator as well.
    Click $window (Tab 1); In-Front 'three.txt'
    Set-ItemProperty "$project\three.txt" IsReadOnly $true
    Press $window 'y', 'ctrl+s'
    Until { Says 'error: save' } 'the status line to say it was not saved' | Out-Null
    Same (Says 'Save as Administrator') $false 'whether an administrator is offered'
    Set-ItemProperty "$project\three.txt" IsReadOnly $false
    # Still the user's, who can let everybody in again.
    icacls $file /reset /Q | Out-Null; Same $LASTEXITCODE 0 'what icacls came to'
  }
  'an administrator beside an ordinary one' = {
    $elevated = { param([string]$file) Start-Process cmd.exe -Verb RunAs -WindowStyle Hidden -ArgumentList "/c set `"MURCI_USER_DIR=$user`"&& set `"MURCI_IPC_DIR=$place\run`"&& start `"`" `"$place\bin\murci.exe`" `"$file`"" }
    & $elevated "$project\three.txt"
    In-Front 'three.txt'
    Start-Sleep -Milliseconds 1000
    Same @(Get-Process murci | Where-Object SessionId -eq $here).Count 1 'the number of Murcis, the first an ordinary one,'
    Stop-Murci
    # Only an administrator ends an administrator's, so it is asked to close.
    & $elevated "$project\three.txt"
    $first = Until { Get-Process murci -EA 0 | Where-Object { $_.SessionId -eq $here -and $_.MainWindowTitle -like 'three.txt *' } } 'the one of an administrator' 40
    try {
      Start-Process "$place\bin\murci.exe" "$project\two.txt" -WorkingDirectory $place
      Until { [Desk]::Title(([Desk]::Windows($first.Id))[0]).StartsWith('two.txt ') } 'the file in the one of an administrator' | Out-Null
      Start-Sleep -Milliseconds 1000
      Same @(Get-Process murci | Where-Object SessionId -eq $here).Count 1 'the number of Murcis, the first an administrator''s,'
    } finally {
      Start-Process taskkill.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList "/F /PID $($first.Id)"
    }
  }
  'drop a file into the one of an administrator' = {
    Set-Content "$drop\new.txt" there
    Stop-Murci
    Start-Process cmd.exe -Verb RunAs -WindowStyle Hidden -ArgumentList "/c set `"MURCI_USER_DIR=$user`"&& set `"MURCI_IPC_DIR=$place\run`"&& start `"`" `"$place\bin\murci.exe`" `"$project\three.txt`""
    $first = Until { Get-Process murci -EA 0 | Where-Object { $_.SessionId -eq $here -and $_.MainWindowTitle -like '* Murci' } } 'the one of an administrator' 40
    try {
      $raised = ([Desk]::Windows($first.Id))[0]
      $before = [Desk]::Title($raised)
      Explorer $drop
      $item = Until { $explorer.Document.Folder.ParseName('new.txt') } 'the file in Explorer'
      $explorer.Document.SelectItem($item, 29)
      $list = [Windows.Automation.AutomationElement]::FromHandle($beside)
      # Its only one, by whatever name it is shown.
      $row = New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::ClassNameProperty, 'UIItem')
      $box = (Until { $list.FindFirst('Descendants', $row) } 'the row of the file').Current.BoundingRectangle
      Drag $beside ([int]($box.X + 20), [int]($box.Y + $box.Height / 2)) @((Spot 400 300), (Spot 300 350))
      Until { [Desk]::Title($raised).StartsWith('new.txt ') } "the file dropped, in a window that said '$before' and says '$([Desk]::Title($raised))'" | Out-Null
    } finally {
      Start-Process taskkill.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList "/F /PID $($first.Id)"
    }
  }
  'the very edge of the screen' = {
    Press $window 'win+up'
    Until { [Desk]::IsZoomed($window) } 'it to be maximized' | Out-Null
    Start-Sleep -Milliseconds 400
    $room = [Desk]::Room()
    Click $window @((Tab 1)[0], $room.Top); In-Front 'three.txt'
    Click $window @((Tab 0)[0], $room.Top); In-Front 'two.txt'
    Click $window @(($room.Right - 1), $room.Top)
    Until { $murci.HasExited -or -not [Desk]::Windows($murci.Id).Count } 'the corner to close it' | Out-Null
  }
  'the scale of the screen changes' = {
    $was = $scale
    try {
      foreach ($step in 1, 0) {
        [Desk]::Scale($step)
        Until { [Desk]::GetDpiForWindow($window) / 96 -eq $was + $step / 4 } "the scale to be $($was + $step / 4), and it is $([Desk]::GetDpiForWindow($window) / 96)" | Out-Null
        $script:scale = $was + $step / 4
        Start-Sleep -Milliseconds 700
        [Desk]::Place($window, 0, 0, 700 * $scale, 560 * $scale)
        Start-Sleep -Milliseconds 500
        Click $window (Tab 1); In-Front 'three.txt'
        Click $window (Tab 0); In-Front 'two.txt'
      }
    } finally { [Desk]::Scale(0); $script:scale = $was }
  }
  # It is a mouse to Murci: moved over the text it selects.
  'a finger that taps' = {
    [IO.File]::WriteAllText("$project\two.txt", "`n" * 9); Stop-Murci; Start-Murci
    $at = Tab 1; [Desk]::Touch(@($at[0]), @($at[1])); In-Front 'three.txt'
    $at = Tab 0; [Desk]::Touch(@($at[0]), @($at[1])); In-Front 'two.txt'
    Press $window 'ctrl+home'
    $at = Text; [Desk]::Touch(@($at[0]), @($at[1]))
    Press $window 'x'
    Saved ("`n" * 9 + "x`n")
  }
  'point with a pen' = {
    $at = Text; $to = Spot 260 300
    $clicked = After { Click $window $at }
    # Only over the page it does nothing, however it moves.
    $tapped = After { [Desk]::Pen(@(1..30 | ForEach-Object { $at[0] }), @(1..30 | ForEach-Object { $at[1] - 200 + 10 * $_ }), $false); [Desk]::Pen(@($at[0], $at[0]), @($at[1], $at[1]), $true); Start-Sleep -Milliseconds 300 }
    Same $tapped $clicked 'what a pen that taps leaves'
    $dragged = After { Drag $window $at @(, $to) }
    $drawn = After {
      $xs = @($at[0]) + @(0..15 | ForEach-Object { [int]($at[0] + ($to[0] - $at[0]) * $_ / 15) }); $ys = @($at[1]) + @(0..15 | ForEach-Object { [int]($at[1] + ($to[1] - $at[1]) * $_ / 15) })
      [Desk]::Pen($xs, $ys, $true); Start-Sleep -Milliseconds 300
    }
    Same $drawn $dragged 'what a pen that draws leaves'
    if ($drawn -eq $tapped) { throw 'nothing was selected' }
  }
  'scroll with a touchpad' = {
    $by = { param([int]$times, [int]$step) After { $at = Text; [Desk]::PointAt($at[0], $at[1]); 1..$times | ForEach-Object { [Desk]::Wheel($step); Start-Sleep -Milliseconds 12 }; Start-Sleep -Milliseconds 900; Click $window $at } }
    $wheel = & $by 5 -120
    Same (& $by 50 -12) $wheel 'where many small steps end'
    Same (& $by 200 -3) $wheel 'where many smaller ones end'
    if ($wheel -eq (After { Click $window (Text) })) { throw 'nothing moved' }
  }
  'write with the emoji panel' = {
    Press $window 'a', 'win+190'
    Start-Sleep -Milliseconds 2500
    [Desk]::Key(13, $true); [Desk]::Key(13, $false); Start-Sleep -Milliseconds 700
    [Desk]::Key(27, $true); [Desk]::Key(27, $false); Start-Sleep -Milliseconds 500
    Press $window 'b', 'ctrl+s'
    $said = { ([IO.File]::ReadAllText("$project\two.txt").ToCharArray() | ForEach-Object { '{0:X}' -f [int]$_ }) -join ' ' }
    Until { [IO.File]::ReadAllText("$project\two.txt") -match '^a[\uD83C-\uD83E\u2600-\u27BF].*b' } "an emoji between a and b, where $(& $said) is" 5 | Out-Null
  }
  'write Japanese' = {
    With-Method 'ja-JP' '00000411' '22' {
      Press $window 'n', 'i', 'h', 'o', 'n', 'g', 'o', 'space', 'space'
      Start-Sleep -Milliseconds 900
      # The list hangs from the line, and has a shadow nobody sees around it.
      $list = [Desk]::Under((Spot 100 110)[0], (Spot 100 110)[1])
      if ($list -eq $window) { throw 'no list of candidates is under the line' }
      Near ([Desk]::Seen($list).Top) (Spot 0 32)[1] 'the top of the list'
      Press $window 'enter', 'enter'
      $written = "$([char]0x65E5)$([char]0x672C)$([char]0x8A9E)`n"
      Saved $written
      # Off, on another window and back, and on again.
      Press $window 'ctrl+a', 'delete', '26', 'o', 'k'
      Explorer $drop; Click $beside (Blank); Click $window (Text)
      Press $window '22', 'n', 'i', 'h', 'o', 'n', 'g', 'o', 'space', 'enter', 'enter'
      Saved "ok$written"
    }
  }
  'the driver of the screen starts again' = {
    Press $window 'a', 'win+ctrl+shift+b'
    Start-Sleep -Seconds 4
    Click $window (Text)
    Press $window 'b'
    Saved "ab`n"
    Click $window (Tab 1); In-Front 'three.txt'
  }
  'type on after a dialog of the system' = {
    Press $window 'ctrl+o'
    $dialog = Until { $front = [Desk]::GetForegroundWindow(); if ($front -ne $window -and [Desk]::Owner($front) -eq $murci.Id) { $front } } 'the dialog' 20
    Start-Sleep -Milliseconds 700
    Press $dialog 'escape'
    Press $window 'a'
    Saved "a`n"
  }
  'Alt and an arrow write nothing' = {
    Press $window 'a', 'enter', 'b', 'alt+up', 'alt+down', 'alt+left', 'alt+right'
    Saved "a`nb`n"
  }
  'a file from a terminal comes forward' = {
    Terminal "`"$place\bin\murci.exe`" `"$project\three.txt`""
    try {
      Press $terminal 'g', 'enter'
      In-Front 'three.txt'; Comes-Forward $window 'Murci'
    } finally { Close-Terminal }
  }
  'a terminal that waited gets the keyboard back' = {
    Stop-Murci; Remove-Item -Recurse -Force "$user\session\*"
    Terminal "`"$place\bin\murci.exe`" --wait `"$project\two.txt`"", 'echo over>over.txt'
    try {
      Press $terminal 'g', 'enter'
      $script:window = Until { $one = [Desk]::Titled('two.txt '); if ($one -ne [IntPtr]::Zero) { $one } } 'Murci' 40
      Comes-Forward $window 'Murci'
      Start-Sleep -Milliseconds 1000
      Same (Test-Path "$drop\over.txt") $false 'whether it is over'
      Press $window 'ctrl+w'
      Until { Test-Path "$drop\over.txt" } 'the wait to be over' | Out-Null
      Comes-Forward $terminal 'the terminal'
    } finally { Close-Terminal }
  }
  'light and dark, as Windows says' = {
    $colors = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
    $was = (Get-ItemProperty $colors -EA 0).AppsUseLightTheme
    $at = Bar
    try {
      foreach ($light in 0, 1, 0) {
        Set-ItemProperty $colors AppsUseLightTheme $light; [Desk]::SayColors()
        Until { ([Desk]::LightAt($at[0], $at[1]) -gt 128) -eq [bool]$light } "the look to be $light, and it is $([Desk]::LightAt($at[0], $at[1])) light" | Out-Null
      }
    } finally {
      if ($null -eq $was) { Remove-ItemProperty $colors AppsUseLightTheme } else { Set-ItemProperty $colors AppsUseLightTheme $was }
      [Desk]::SayColors()
    }
  }
  'a hidden taskbar shows over it maximized' = {
    $x = [int]([Desk]::Room().Right / 2)
    try {
      [Desk]::HideTaskbar($true); Start-Sleep -Milliseconds 1500
      [Desk]::Lower($window)
      Press $window 'win+up'
      Until { [Desk]::IsZoomed($window) } 'it to be maximized' | Out-Null
      Start-Sleep -Milliseconds 1000
      $bottom = [Windows.Forms.SystemInformation]::PrimaryMonitorSize.Height
      At $window @($x, ($bottom - 20))
      foreach ($up in 60, 20, 5, 1) { [Desk]::PointAt($x, $bottom - $up); Start-Sleep -Milliseconds 60 }
      Until { [Desk]::Kind([Desk]::Under($x, $bottom - 20)) -eq 'Shell_TrayWnd' } "the taskbar, where '$([Desk]::Kind([Desk]::Under($x, $bottom - 20)))' is" | Out-Null
    } finally { [Desk]::PointAt($x, 300); [Desk]::HideTaskbar($false); Start-Sleep -Milliseconds 800 }
  }
  'a window for each virtual desktop' = {
    $file = "$drop\other.txt"; [IO.File]::WriteAllText($file, '')
    $titled = { param([string]$name) [Desk]::Windows($murci.Id) | Where-Object { [Desk]::Title($_).StartsWith("$name ") } }
    Press $window 'win+ctrl+d'
    try {
      Until { -not [Desk]::IsHere($window) } 'another desktop' | Out-Null
      Start-Sleep -Milliseconds 1000
      Start-Process "$place\bin\murci.exe" $file -WorkingDirectory $place
      $other = Until { & $titled 'other.txt' } 'a window for the file'
      Same ([Desk]::IsHere($other)) $true 'whether it is on this desktop'
      Same ([Desk]::IsHere($window)) $false 'whether the first is'
      # Closed and opened again on this one: each goes back to its own.
      Start-Sleep -Milliseconds 1500
      Same ([Desk]::LogOff([Desk]::Windows($murci.Id))) $true 'whether it may end'
      Stop-Murci
      $script:murci = Start-Process "$place\bin\murci.exe" -WorkingDirectory $place -PassThru
      $first = Until { & $titled 'two.txt' } 'the first window' 40
      $other = Until { & $titled 'other.txt' } 'the other window' 20
      Until { [Desk]::IsHere($other) -and -not [Desk]::IsHere($first) } "each on its own: here is the first $([Desk]::IsHere($first)), the other $([Desk]::IsHere($other))" | Out-Null
    } finally { Press ([Desk]::GetForegroundWindow()) 'win+ctrl+115'; Start-Sleep -Milliseconds 800 }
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

# Nothing is in front on a desktop nobody has touched yet, either.
if (Get-Process LogonUI -EA 0 | Where-Object SessionId -eq $here) { 'The desktop is locked.'; $global:Failed = 1; return }
$run = 0
foreach ($name in $checks.Keys) {
  if ($Only -and $name -notlike "*$Only*") { continue }
  $run++
  $watch = [Diagnostics.Stopwatch]::StartNew()
  try {
    Close-Explorers
    # One that failed may have left files that nobody may write.
    if (Test-Path $project) { icacls $project /reset /T /Q | Out-Null }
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
