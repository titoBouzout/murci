# The mouse and keyboard of this desktop, and what is on it. Nothing is clicked
# or typed unless what is under the pointer, or in front, is what was meant.
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type -ReferencedAssemblies System.Drawing @'
using System; using System.Collections.Generic; using System.Drawing; using System.Runtime.InteropServices; using System.Text; using System.Threading;
public struct Box { public int Left, Top, Right, Bottom; public int Width { get { return Right - Left; } } public int Height { get { return Bottom - Top; } } public override string ToString() { return Left + "," + Top + " " + Width + "x" + Height; } }
public struct Spot { public int X, Y; }
public static class Desk {
  delegate bool Each(IntPtr window, IntPtr with);
  [DllImport("user32.dll")] static extern bool EnumWindows(Each each, IntPtr with);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
  [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
  [DllImport("user32.dll")] static extern int GetSystemMetrics(int which);
  [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Spot at);
  [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr window, uint which);
  [DllImport("user32.dll")] static extern void mouse_event(uint what, int x, int y, uint data, UIntPtr extra);
  [DllImport("user32.dll")] static extern void keybd_event(byte key, byte scan, uint what, UIntPtr extra);
  [DllImport("user32.dll")] static extern uint MapVirtualKey(uint key, uint how);
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr window, int which, out Box box, int size);
  [DllImport("user32.dll")] static extern bool SystemParametersInfo(uint what, uint a, out Box box, uint b);
  [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint how);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr LoadKeyboardLayout(string id, uint how);
  [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint message, IntPtr a, IntPtr b);
  [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr window, uint message, IntPtr a, IntPtr b);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr window);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
  // Real pixels, whatever the scale of the screen.
  public static void InPixels() { SetThreadDpiAwarenessContext((IntPtr)(-4)); }
  public static string Title(IntPtr window) { var text = new StringBuilder(300); GetWindowText(window, text, 300); return text.ToString(); }
  public static int Owner(IntPtr window) { uint process; GetWindowThreadProcessId(window, out process); return (int)process; }
  public static IntPtr[] Windows(int process) {
    var found = new List<IntPtr>();
    EnumWindows((window, with) => { if (IsWindowVisible(window) && Owner(window) == process && Title(window) != "") found.Add(window); return true; }, IntPtr.Zero);
    return found.ToArray();
  }
  public static IntPtr Under(int x, int y) { return GetAncestor(WindowFromPoint(new Spot { X = x, Y = y }), 2); }
  // As it is seen: Windows counts an invisible border in.
  public static Box Seen(IntPtr window) { Box box; DwmGetWindowAttribute(window, 9, out box, 16); return box; }
  public static Box Room() { Box box; SystemParametersInfo(0x30, 0, out box, 0); return box; }
  // Above all else, for what else is open not to cover it.
  public static void Place(IntPtr window, int x, int y, int width, int height) { SetWindowPos(window, (IntPtr)(-1), x, y, width, height, 0x10); }
  // As any other window is: below what is always on top.
  public static void Lower(IntPtr window) { SetWindowPos(window, (IntPtr)(-2), 0, 0, 0, 0, 0x13); }
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder text, int size);
  public static string Kind(IntPtr window) { var text = new StringBuilder(300); GetClassName(window, text, 300); return text.ToString(); }
  public static IntPtr Titled(string part) {
    var found = IntPtr.Zero;
    EnumWindows((window, with) => { if (IsWindowVisible(window) && Title(window).Contains(part)) found = window; return found == IntPtr.Zero; }, IntPtr.Zero);
    return found;
  }
  // How light a place of the screen is, of 255.
  public static int LightAt(int x, int y) { using (var picture = new Bitmap(1, 1)) { using (var to = Graphics.FromImage(picture)) to.CopyFromScreen(x, y, 0, 0, picture.Size); return picture.GetPixel(0, 0).G; } }
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr window, uint message, IntPtr a, string b, uint how, uint wait, out IntPtr said);
  // What Settings tells every window once light or dark was chosen.
  public static void SayColors() { IntPtr said; SendMessageTimeout((IntPtr)0xFFFF, 0x1A, IntPtr.Zero, "ImmersiveColorSet", 2, 2000, out said); }
  [StructLayout(LayoutKind.Sequential)] struct Bar { public int Size; public IntPtr Window; public uint Message, Edge; public Box At; public IntPtr With; }
  [DllImport("shell32.dll")] static extern IntPtr SHAppBarMessage(uint what, ref Bar bar);
  public static void HideTaskbar(bool hide) { var bar = new Bar { With = (IntPtr)(hide ? 1 : 2) }; bar.Size = Marshal.SizeOf(bar); SHAppBarMessage(10, ref bar); }
  [ComImport, Guid("a5cd92ff-29be-454c-8d04-d82879fb3f1b"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] interface IDesktops { [PreserveSig] int IsOnCurrent(IntPtr window, out int here); }
  [ComImport, Guid("aa509086-5ca9-4c25-8f95-589d3c07b48a")] class Desktops { }
  // Whether a window is on the virtual desktop that is shown.
  public static bool IsHere(IntPtr window) { int here; Marshal.ThrowExceptionForHR(((IDesktops)new Desktops()).IsOnCurrent(window, out here)); return here != 0; }
  public static void PointAt(double x, double y) { mouse_event(0x8001, (int)((x + .5) * 65536 / GetSystemMetrics(0)), (int)((y + .5) * 65536 / GetSystemMetrics(1)), 0, UIntPtr.Zero); }
  public static void Button(bool down) { mouse_event(down ? 2u : 4u, 0, 0, 0, UIntPtr.Zero); }
  public static void Key(byte key, bool down) {
    bool far = key >= 0x21 && key <= 0x2E || key == 0x5B || key == 0xA5;
    keybd_event(key, (byte)MapVirtualKey(key, 0), (down ? 0u : 2u) | (far ? 1u : 0u), UIntPtr.Zero);
  }
  public static void Layout(IntPtr window, string id) { PostMessage(window, 0x50, IntPtr.Zero, LoadKeyboardLayout(id, 1)); }
  [DllImport("user32.dll")] static extern bool OpenClipboard(IntPtr window);
  [DllImport("user32.dll")] static extern bool CloseClipboard();
  // Have the clipboard for a window, so that nobody else can, until `let` is set.
  public static ManualResetEvent HoldClipboard(IntPtr window) {
    var let = new ManualResetEvent(false); var has = new ManualResetEvent(false); bool held = false;
    new Thread(() => { for (int i = 0; i < 100 && !(held = OpenClipboard(window)); i++) Thread.Sleep(10); has.Set(); if (held) { let.WaitOne(30000); CloseClipboard(); } }) { IsBackground = true }.Start();
    has.WaitOne();
    if (!held) throw new Exception("the clipboard could not be had");
    return let;
  }
  // The scale of the main screen, in steps from the one Windows would have.
  [DllImport("user32.dll")] static extern bool SystemParametersInfo(uint what, int a, IntPtr b, uint c);
  public static void Scale(int step) { SystemParametersInfo(0x9F, step, IntPtr.Zero, 1); }
  [StructLayout(LayoutKind.Sequential)] struct Finger {
    public uint Kind, Id, Frame, Flags; public IntPtr Device, Window; public Spot At, Fine, Raw, RawFine;
    public uint Time, History; public int Data; public uint Keys; public ulong Count; public uint Change, Blank;
    public uint TouchFlags, TouchMask; public Box Contact, RawContact; public uint Angle, Pressure;
  }
  [DllImport("user32.dll", SetLastError = true)] static extern bool InitializeTouchInjection(uint count, uint shown);
  [DllImport("user32.dll", SetLastError = true)] static extern bool InjectTouchInput(uint count, [In] Finger[] fingers);
  static bool hasFinger;
  // A finger put down on the first place, moved through the others and lifted.
  public static void Touch(int[] xs, int[] ys) {
    if (!hasFinger) { if (!InitializeTouchInjection(1, 3)) throw new Exception("no touch: " + Marshal.GetLastWin32Error()); hasFinger = true; }
    for (int i = 0; i <= xs.Length; i++) {
      int at = Math.Min(i, xs.Length - 1), x = xs[at], y = ys[at];
      uint flags = i == 0 ? 0x10006u : i < xs.Length ? 0x20006u : 0x40000u;
      var finger = new Finger { Kind = 2, Flags = flags, At = new Spot { X = x, Y = y }, TouchMask = 7, Angle = 90, Pressure = 32000,
        Contact = new Box { Left = x - 2, Top = y - 2, Right = x + 2, Bottom = y + 2 } };
      if (!InjectTouchInput(1, new[] { finger })) throw new Exception("touch " + i + ": " + Marshal.GetLastWin32Error());
      Thread.Sleep(20);
    }
  }
  // A pen over the places, and on them all but the first when it draws.
  [StructLayout(LayoutKind.Sequential)] struct Held { public uint Type, Blank; public Finger Info; }
  [DllImport("user32.dll", SetLastError = true)] static extern IntPtr CreateSyntheticPointerDevice(uint type, uint count, uint shown);
  [DllImport("user32.dll", SetLastError = true)] static extern bool InjectSyntheticPointerInput(IntPtr device, [In] Held[] held, uint count);
  static IntPtr pen;
  public static void Pen(int[] xs, int[] ys, bool draws) {
    if (pen == IntPtr.Zero && (pen = CreateSyntheticPointerDevice(3, 1, 1)) == IntPtr.Zero) throw new Exception("no pen: " + Marshal.GetLastWin32Error());
    for (int i = 0; i <= xs.Length + 1; i++) {
      int at = Math.Min(i, xs.Length - 1);
      uint flags = i > xs.Length ? 0x20000u : !draws || i == 0 ? 0x20002u : i == 1 ? 0x10006u : i < xs.Length ? 0x20006u : 0x40002u;
      // The fields of a finger past its place are those of a pen: its pressure is where the contact starts.
      var one = new Held { Type = 3, Info = new Finger { Kind = 3, Flags = flags, At = new Spot { X = xs[at], Y = ys[at] }, TouchMask = 1, Contact = new Box { Left = draws && i > 0 && i < xs.Length ? 512 : 0 } } };
      if (!InjectSyntheticPointerInput(pen, new[] { one }, 1)) throw new Exception("pen " + i + ": " + Marshal.GetLastWin32Error());
      Thread.Sleep(20);
    }
  }
  // 120 is a notch of a wheel; a touchpad says a few at a time.
  public static void Wheel(int by) { mouse_event(0x800, 0, 0, (uint)by, UIntPtr.Zero); }
  // How light the inside of what window of a process opens next is on the
  // screen, a look at a time from when it is there: `light/looked at`.
  public static Func<string[]> Light(int process, int milliseconds) {
    var known = new List<IntPtr>();
    EnumWindows((one, with) => { if (IsWindowVisible(one)) known.Add(one); return true; }, IntPtr.Zero);
    var seen = new List<string>(); var over = new ManualResetEvent(false); Exception failed = null;
    new Thread(() => {
      try {
        InPixels();
        var end = DateTime.Now.AddMilliseconds(milliseconds); IntPtr window = IntPtr.Zero;
        while (DateTime.Now < end) {
          if (window == IntPtr.Zero) {
            EnumWindows((one, with) => { Box box; if (IsWindowVisible(one) && !known.Contains(one) && (process == 0 ? OwnerName(one) == "murci" : Owner(one) == process) && GetWindowRect(one, out box) && box.Width > 300) window = one; return true; }, IntPtr.Zero);
            if (window == IntPtr.Zero) { Thread.Sleep(1); continue; }
          }
          Box at; if (!GetWindowRect(window, out at)) break;
          int wide = at.Width - 60, high = at.Height - 60, light = 0;
          // It has a size of its own only a moment after it is there.
          if (wide < 10 || high < 10) { Thread.Sleep(1); continue; }
          using (var picture = new Bitmap(wide, high)) {
            using (var to = Graphics.FromImage(picture)) to.CopyFromScreen(at.Left + 30, at.Top + 30, 0, 0, picture.Size);
            for (int i = 0; i < 100; i++) { var one = picture.GetPixel((i % 10) * (wide - 1) / 9, (i / 10) * (high - 1) / 9); if (one.G > 150) light++; }
          }
          seen.Add(light.ToString());
        }
      } catch (Exception why) { failed = why; }
      over.Set();
    }) { IsBackground = true }.Start();
    return () => { over.WaitOne(); if (failed != null) throw failed; return seen.ToArray(); };
  }
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Box box);
  static string OwnerName(IntPtr window) { try { return System.Diagnostics.Process.GetProcessById(Owner(window)).ProcessName; } catch (ArgumentException) { return ""; } }
  // What Windows sends when the user logs off: may it end, and it ends.
  public static bool LogOff(IntPtr[] windows) {
    foreach (var window in windows) if (SendMessage(window, 0x11, IntPtr.Zero, IntPtr.Zero) == IntPtr.Zero) return false;
    foreach (var window in windows) SendMessage(window, 0x16, (IntPtr)1, IntPtr.Zero);
    return true;
  }
}
'@
[Desk]::InPixels()

$Named = @{ ctrl = 0x11; shift = 0x10; alt = 0x12; altgr = 0xA5; win = 0x5B; enter = 13; escape = 27; space = 32; delete = 0x2E; left = 0x25; up = 0x26; right = 0x27; down = 0x28
  f6 = 0x75; f7 = 0x76; f8 = 0x77; hangul = 0x15; plus = 0xBB; comma = 0xBC; back = 8; home = 0x24 }

function Until([scriptblock]$is, [string]$what, [double]$seconds = 8) {
  $end = (Get-Date).AddSeconds($seconds)
  while ($true) {
    $found = & $is
    if ($found) { return $found }
    if ((Get-Date) -gt $end) { throw "waited for $what" }
    Start-Sleep -Milliseconds 60
  }
}
function Same($is, $meant, [string]$what) { if ("$is" -cne "$meant") { throw "$what is '$is' and not '$meant'" } }
function Near([double]$is, [double]$meant, [string]$what) { if ([Math]::Abs($is - $meant) -gt 3) { throw "$what is $is and not $meant" } }

# One key or several held together: `ctrl+c`, or a virtual key's number. `$window` has to be in front.
function Press([IntPtr]$window, [string[]]$chords) {
  foreach ($chord in $chords) {
    Until { [Desk]::GetForegroundWindow() -eq $window } "'$([Desk]::Title($window))' to be in front, where '$([Desk]::Title([Desk]::GetForegroundWindow()))' was" 3 | Out-Null
    $keys = @($chord -split '\+' | ForEach-Object { if ($Named.ContainsKey($_)) { $Named[$_] } elseif ($_.Length -eq 1) { [int][char]$_.ToUpper() } else { [int]$_ } })
    foreach ($key in $keys) { [Desk]::Key($key, $true); Start-Sleep -Milliseconds 20 }
    [array]::Reverse($keys)
    foreach ($key in $keys) { [Desk]::Key($key, $false); Start-Sleep -Milliseconds 20 }
  }
}

function At([IntPtr]$window, $at) {
  $under = [Desk]::Under($at[0], $at[1])
  if ($under -ne $window) { throw "'$([Desk]::Title($under))' is over '$([Desk]::Title($window))' at $($at -join ',')" }
}
function Click([IntPtr]$window, $at) {
  At $window $at
  [Desk]::PointAt($at[0], $at[1]); Start-Sleep -Milliseconds 60
  [Desk]::Button($true); Start-Sleep -Milliseconds 40; [Desk]::Button($false); Start-Sleep -Milliseconds 80
}
# From a place in a window, through the others; `-Holding` a key from the moment it moves. `-Then` runs before it is let go of.
function Drag([IntPtr]$window, $from, [object[]]$through, [string]$Holding, [scriptblock]$Then) {
  At $window $from
  $x, $y = $from
  [Desk]::PointAt($x, $y); Start-Sleep -Milliseconds 80
  try {
    [Desk]::Button($true); Start-Sleep -Milliseconds 80
    [Desk]::PointAt($x + 14, $y + 10); Start-Sleep -Milliseconds 80
    if ($Holding) { [Desk]::Key($Named[$Holding], $true) }
    foreach ($to in $through) {
      foreach ($step in 1..15) { [Desk]::PointAt($x + ($to[0] - $x) * $step / 15, $y + ($to[1] - $y) * $step / 15); Start-Sleep -Milliseconds 16 }
      $x, $y = $to
      # What is entered is told of it, and answers, before the pointer goes on.
      Start-Sleep -Milliseconds 350
    }
    if ($Then) { & $Then }
  } finally {
    [Desk]::Button($false)
    if ($Holding) { Start-Sleep -Milliseconds 150; [Desk]::Key($Named[$Holding], $false) }
  }
}

function Clipboard-Files { @([Windows.Forms.Clipboard]::GetFileDropList()) | ForEach-Object { $_ } }
