//! What Windows leaves to a program itself: that its windows are on a screen
//! there is, that it hears of the session ending, and that what went wrong
//! before there was a window is said somewhere.

use std::cell::RefCell;
use std::os::windows::io::{IntoRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::workers::desktops::Area;
use windows_sys::Win32::Foundation::{HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL};
use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GetWindowLongPtrW, GetWindowRect, IsIconic, MessageBoxW, PostMessageW, SendMessageW, SetWindowPos, GWL_STYLE, MB_ICONERROR, SWP_NOACTIVATE, SWP_NOZORDER, WM_APP,
    WM_ENDSESSION, WM_PAINT, WM_SETTINGCHANGE, WS_CAPTION,
};

/// How much larger than usual text is asked to be, in the settings of Windows
/// for seeing better: apart from the scale of a screen, which a window is told.
pub fn text_scale() -> Option<f32> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"Software\Microsoft\Accessibility"), wide("TextScaleFactor"));
    let (mut percent, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: both names end in a nought, and `size` is that of what is written to.
    let error = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&raw mut percent).cast(), &mut size)
    };
    (error == 0 && percent > 0).then_some(percent as f32 / 100.0)
}

/// Where light or dark is written.
const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// Hear of light or dark written by a program that tells nobody, which the
/// windows are then told as Windows tells them.
fn follow_appearance() {
    // SAFETY: a plain question.
    let ours = unsafe { GetCurrentThreadId() };
    crate::workers::start("on-windows", move || {
        watch(PERSONALIZE, || {
            for window in windows_of(ours) {
                // SAFETY: nothing goes with the message, and a window that is gone only fails it.
                unsafe { PostMessageW(window, WM_SETTINGCHANGE, 0, 0) };
            }
            true
        });
    });
}

/// Call back each time a value of a key of the user's changes, for as long as it
/// is wanted. Waits meanwhile, on the thread it is called from.
fn watch(key: &str, changed: impl Fn() -> bool) {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW};
    let name: Vec<u16> = key.encode_utf16().chain([0]).collect();
    let mut open: HKEY = std::ptr::null_mut();
    // SAFETY: the name ends in a nought, and what is opened is closed below.
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, KEY_NOTIFY, &mut open) != 0 {
            return;
        }
        while RegNotifyChangeKeyValue(open, 0, REG_NOTIFY_CHANGE_LAST_SET, std::ptr::null_mut(), 0) == 0 && changed() {}
        RegCloseKey(open);
    }
}

/// Whether a window whose corner is there, in real pixels, can be seen: a little
/// in from it, as its edge is not drawn.
pub fn is_on_a_screen(x: f32, y: f32) -> bool {
    let point = POINT { x: x as i32 + 20, y: y as i32 + 20 };
    // SAFETY: a plain question.
    unsafe { !MonitorFromPoint(point, MONITOR_DEFAULTTONULL).is_null() }
}

/// This thread's windows with a frame: not the ones only messages go to, nor
/// a tab in the air.
fn windows() -> Vec<HWND> {
    // SAFETY: a plain question.
    windows_of(unsafe { GetCurrentThreadId() })
}

fn windows_of(thread: u32) -> Vec<HWND> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> i32 {
        // SAFETY: the list is the one below, which outlives the call it is given to.
        unsafe {
            if GetWindowLongPtrW(window, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION {
                (*(list as *mut Vec<HWND>)).push(window);
            }
        }
        1
    }
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: called back only until it returns, on this thread.
    unsafe { EnumThreadWindows(thread, Some(add), (&raw mut found) as LPARAM) };
    found
}

/// Look after the windows that are new: into sight, and told of a log off.
pub fn look_after(ctx: &egui::Context) {
    if CONTEXT.set(ctx.clone()).is_ok() {
        follow_appearance();
    }
    for window in windows() {
        bring_into_sight(window);
        // SAFETY: a window of this thread. Doing it again changes nothing.
        unsafe { SetWindowSubclass(window, Some(on_message), 1, 0) };
    }
}

/// Move a window whose top edge, which is what it is moved by, is on no screen:
/// the one it was left on is not there any more.
fn bring_into_sight(window: HWND) {
    let mut at = RECT::default();
    // SAFETY: plain questions about a window of this thread.
    unsafe {
        // One that is minimized is said to be far off every screen.
        if IsIconic(window) != 0 || GetWindowRect(window, &mut at) == 0 {
            return;
        }
        let edge = rect(area(at).edge());
        if !MonitorFromRect(&edge, MONITOR_DEFAULTTONULL).is_null() {
            return;
        }
        let middle = POINT { x: at.left + (at.right - at.left) / 2, y: at.top };
        let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(MonitorFromPoint(middle, MONITOR_DEFAULTTONEAREST), &mut screen) == 0 {
            return;
        }
        let to = area(at).placed_in(area(screen.rcWork));
        SetWindowPos(window, std::ptr::null_mut(), to.left, to.top, to.right - to.left, to.bottom - to.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

fn area(RECT { left, top, right, bottom }: RECT) -> Area {
    Area { left, top, right, bottom }
}

fn rect(Area { left, top, right, bottom }: Area) -> RECT {
    RECT { left, top, right, bottom }
}

/// Whether the button a drag is made with is down now, whatever this thread has
/// been told so far.
pub fn is_button_held() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    // SAFETY: plain questions. The state is that of the button itself, not of what it is taken for.
    unsafe {
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(i32::from(button)) < 0
    }
}

static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
static IS_ENDING: AtomicBool = AtomicBool::new(false);

/// Whether Windows has said, since this was last asked, that the user is
/// logging off: it ends programs without letting them finish.
pub fn is_ending() -> bool {
    IS_ENDING.swap(false, Ordering::Relaxed)
}

/// Asks for the drag in `DRAGGED`. Above what `winit` uses, which are names.
const DRAG_OUT: u32 = WM_APP + 1;

thread_local! {
    static DRAGGED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Have the files carried to another program, once this frame is over: a drag
/// lasts until the button is let go of, and frames are drawn meanwhile.
pub fn drag_out(files: Vec<PathBuf>) {
    let Some(window) = windows().first().copied() else { return };
    DRAGGED.set(files);
    // SAFETY: a window of this thread, and nothing goes with the message.
    if unsafe { PostMessageW(window, DRAG_OUT, 0, 0) } == 0 {
        complain!("drag: {}", std::io::Error::last_os_error());
    }
}

unsafe extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    if message == DRAG_OUT {
        let files = DRAGGED.take();
        if !files.is_empty()
            && let Err(why) = crate::workers::os::windows::drag(window, &files)
        {
            complain!("drag: {why}");
        }
        return 0;
    }
    // The session ends as soon as this is answered, so the frame that writes
    // everything is drawn before it is, and asked for in case one is going on.
    if message == WM_ENDSESSION && w != 0 {
        IS_ENDING.store(true, Ordering::Relaxed);
        if let Some(ctx) = CONTEXT.get() {
            ctx.request_repaint();
        }
        // SAFETY: a window of this thread.
        unsafe { SendMessageW(window, WM_PAINT, 0, 0) };
    }
    // SAFETY: handed on as it came.
    unsafe { DefSubclassProc(window, message, w, l) }
}

/// Where what is printed goes when nobody is reading: a program with windows
/// has no console.
pub fn print_to_log() {
    // SAFETY: a plain question.
    let held = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    // Somebody is: a terminal that sent it to a file, or a test.
    if !held.is_null() && held != INVALID_HANDLE_VALUE {
        return;
    }
    if let Ok(file) = crate::logfile::to_print_on() {
        // SAFETY: the handle is never closed: it is what is printed to from here on.
        unsafe { SetStdHandle(STD_ERROR_HANDLE, OwnedHandle::from(file).into_raw_handle()) };
        crate::logfile::prints_here();
    }
}

/// Say something to whoever asked from a terminal, which a program with windows
/// is not given: only what it is sent to, a file or another program.
pub fn say_in_terminal(text: &str) -> std::io::Result<()> {
    use std::io::Write;
    // SAFETY: a plain question.
    let held = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if !held.is_null() && held != INVALID_HANDLE_VALUE {
        return std::io::stdout().write_all(text.as_bytes());
    }
    // SAFETY: a call with a number in it. Without a terminal there is nobody to tell.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    std::fs::OpenOptions::new().write(true).open("CONOUT$")?.write_all(text.as_bytes())
}

/// Say what kept a window from opening, there being none to say it in.
pub fn say(title: &str, text: &str) {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: both end in a zero and outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide(title).as_ptr(), MB_ICONERROR) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WM_QUERYENDSESSION, WS_OVERLAPPEDWINDOW};

    static DRAWN_WHILE_ENDING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// What a frame does of it.
    unsafe extern "system" fn on_paint(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
        if message == WM_PAINT && is_ending() {
            DRAWN_WHILE_ENDING.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: handed on as it came.
        unsafe { DefSubclassProc(window, message, w, l) }
    }

    /// A key of the test's own, which goes with it.
    #[test]
    fn what_is_written_straight_into_the_registry_is_heard_of() {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, RegDeleteTreeW, RegSetKeyValueW};
        let key = format!(r"Software\Murci test {}", std::process::id());
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let write = |value: u32| {
            // SAFETY: names that end in a nought, and the size of a number.
            let error = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, wide(&key).as_ptr(), wide("Light").as_ptr(), REG_DWORD, (&raw const value).cast(), 4) };
            assert_eq!(error, 0);
        };
        write(0);
        let (tx, rx) = std::sync::mpsc::channel();
        let watched = key.clone();
        let watcher = std::thread::spawn(move || watch(&watched, || tx.send(()).is_err()));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let is_heard = (1..).map(|value| {
            // Written again until the other thread is listening.
            write(value);
            rx.recv_timeout(std::time::Duration::from_millis(100)).is_ok()
        });
        let is_heard = is_heard.take_while(|_| std::time::Instant::now() < until).any(|heard| heard);
        // SAFETY: the key made above.
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&key).as_ptr()) };
        assert!(is_heard);
        watcher.join().unwrap();
    }

    /// Real windows, never shown.
    #[test]
    fn a_window_left_on_no_screen_is_brought_back_and_one_in_sight_stays() {
        let kind: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let place = |x: i32, y: i32| {
            // SAFETY: a class Windows has, a name ending in a zero, no parent.
            let window = unsafe {
                CreateWindowExW(0, kind.as_ptr(), kind.as_ptr(), WS_OVERLAPPEDWINDOW, x, y, 600, 400, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null())
            };
            assert!(!window.is_null());
            window
        };
        let at = |window: HWND| {
            let mut at = RECT::default();
            // SAFETY: a window of this test's.
            unsafe { GetWindowRect(window, &mut at) };
            [at.left, at.top, at.right, at.bottom]
        };
        let (here, gone) = (place(40, 50), place(30_000, 20_000));
        assert_eq!(windows().len(), 2);
        look_after(&egui::Context::default());
        assert_eq!(at(here), [40, 50, 640, 450]);
        let moved = at(gone);
        assert!(moved[0] < 20_000 && moved[1] < 15_000, "{moved:?}");
        look_after(&egui::Context::default());
        assert_eq!(at(gone), moved, "once it is there it is left alone");

        assert!(!is_ending());
        // SAFETY: as Windows asks it, on this thread.
        let may = unsafe { SendMessageW(here, WM_QUERYENDSESSION, 0, 0) };
        assert_eq!(may, 1, "nothing is kept from ending");
        // SAFETY: called off by another program: `w` is zero.
        unsafe { SendMessageW(here, WM_ENDSESSION, 0, 0) };
        assert!(!is_ending());
        // SAFETY: a window of this thread, and a function that outlives it.
        unsafe { SetWindowSubclass(here, Some(on_paint), 2, 0) };
        // SAFETY: as above, and this time it ends.
        unsafe { SendMessageW(here, WM_ENDSESSION, 1, 0) };
        assert_eq!(DRAWN_WHILE_ENDING.load(Ordering::Relaxed), 1, "drawn before it is answered");
        assert!(!is_ending());
        for window in [here, gone] {
            // SAFETY: made above, on this thread.
            unsafe { DestroyWindow(window) };
        }
    }
}
