//! What a Mac has of its own: the files to open come in an event and not on the
//! command line, a key held down offers accents unless it is told not to, and
//! a program started from Finder has few open files and nobody reading it.

use std::os::fd::AsRawFd;
use std::path::Path;

use crossbeam_channel::Sender;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSColorSpace, NSWindow};
use objc2_foundation::{ns_string, NSDictionary, NSNumber, NSString, NSUserDefaults};

use crate::launch::{Launch, Named};
use crate::state::action::Action;

/// What Cocoa does unasked and an editor wants not to: read the command line as
/// files, which `launch` has done and better, and hold a letter for its accents
/// where the key should repeat.
fn unwanted() -> [&'static NSString; 2] {
    [ns_string!("NSTreatUnknownArgumentsAsOpen"), ns_string!("ApplePressAndHoldEnabled")]
}

/// Before the event loop. These are only defaults: what the user has written
/// with `defaults` wins.
pub fn refuse_the_unwanted() {
    let no = NSNumber::new_bool(false);
    let ours = NSDictionary::from_slices(&unwanted(), &[(*no).as_ref(), (*no).as_ref()]);
    // SAFETY: a number is a value a preference may have.
    unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&ours) };
}

/// Before any window: a tab of the system's own would hold a whole window of
/// ours, which has tabs already.
pub fn refuse_system_tabs() {
    if let Some(mtm) = MainThreadMarker::new() {
        NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
    }
}

/// Say what our colors are of: with nothing said they are the screen's own, and
/// come out too strong on one that shows more of them.
pub fn say_what_colors_are() {
    if let Some(mtm) = MainThreadMarker::new() {
        for window in NSApplication::sharedApplication(mtm).windows() {
            window.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
        }
    }
}

/// Where what is printed goes when nobody is reading, as when Finder or the Dock
/// started the program.
pub fn print_to(log: &Path) {
    use std::os::unix::fs::MetadataExt;
    let is_nobody = || {
        let printed = std::fs::metadata("/dev/fd/2").ok()?.rdev();
        Some(printed == std::fs::metadata("/dev/null").ok()?.rdev())
    };
    if is_nobody() != Some(true) {
        return;
    }
    if let Ok(file) = super::open_log(log) {
        // SAFETY: two open files, and the copy is what is printed to from here on.
        unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) };
    }
}

/// Say what kept a window from opening, there being none to say it in.
pub fn say(title: &str, text: &str) {
    let script = ["on run said", "display alert (item 1 of said) message (item 2 of said) as critical", "end run"];
    let mut command = crate::workers::program::quiet("osascript");
    command.args(script.iter().flat_map(|line| ["-e", line])).args([title, text]);
    if let Err(why) = command.status() {
        eprintln!("osascript: {why}");
    }
}

/// Bring back what the user hid with ⌘H or from the Dock.
pub fn unhide() {
    if let Some(application) = MainThreadMarker::new().map(NSApplication::sharedApplication).filter(|application| application.isHidden()) {
        application.unhide(None);
    }
}

/// Ask for as many open files as there may be. The system gives a program few,
/// and `notify` watches a folder for every so many of them.
pub fn open_many_files() {
    let mut files = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: the one place it writes is the one it is given.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) } != 0 {
        return;
    }
    /// `OPEN_MAX`: more is refused, whatever the limit says.
    const MOST: libc::rlim_t = 10240;
    let most = files.rlim_max.min(MOST);
    if files.rlim_cur < most {
        files.rlim_cur = most;
        // SAFETY: a plain question of this process.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &files) } != 0 {
            eprintln!("open files: {}", std::io::Error::last_os_error());
        }
    }
}

/// Take what Finder and the Dock hand over, those it started the program with
/// included, as another launch that names them.
pub fn take_files(actions: Sender<Action>) {
    winit::platform::macos::set_open_handler(move |paths| {
        let actions = actions.clone();
        // It looks at the disk, and this is the thread of the windows.
        std::thread::spawn(move || {
            let launch = Launch { named: paths.into_iter().map(Named::of).collect(), ..Default::default() };
            let _ = actions.send(Action::Launched { launch: Box::new(launch), held: None });
        });
    });
}

/// Have Quit in the menu and in the Dock be the command, which may have to ask.
pub fn take_quit(actions: Sender<Action>) {
    winit::platform::macos::set_quit_handler(move || {
        // Nobody listens only when it is ending already.
        let _ = actions.send(Action::Quit);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_files_may_be_open() {
        open_many_files();
        let mut files = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: the one place it writes is the one it is given.
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) }, 0);
        assert!(files.rlim_cur >= files.rlim_max.min(10240), "{}", files.rlim_cur);
    }

    /// With whatever is in it, and ended by its button.
    #[test]
    #[ignore = "opens a window; run with `make dialogs`"]
    fn what_kept_a_window_from_opening_is_said() {
        let (title, text) = ("Murci \"quoted\" & said", "No window: 'why' \\ \u{fc}\n\nand more");
        let shown = std::thread::spawn(|| say(title, text));
        let script = [
            "on parts(whole, wanted)",
            "tell application \"System Events\"",
            "set found to {}",
            "repeat with part in (get UI elements of whole)",
            "if (role of part) is wanted then set end of found to (contents of part)",
            "set found to found & my parts((contents of part), wanted)",
            "end repeat",
            "return found",
            "end tell",
            "end parts",
            "tell application \"System Events\"",
            "repeat with one in (get every process whose name is \"osascript\")",
            "if (count of windows of one) > 0 then",
            "set said to \"\"",
            "repeat with part in my parts(window 1 of one, \"AXStaticText\")",
            "set said to said & (value of part) & linefeed",
            "end repeat",
            "click (item 1 of my parts(window 1 of one, \"AXButton\"))",
            "return said",
            "end if",
            "end repeat",
            "end tell",
            "return \"\"",
        ];
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let said = loop {
            let mut asked = crate::workers::program::quiet("osascript");
            let out = asked.args(script.iter().flat_map(|line| ["-e", line])).output().unwrap();
            let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !said.is_empty() {
                break said;
            }
            assert!(std::time::Instant::now() < end, "no message: {}", String::from_utf8_lossy(&out.stderr));
            std::thread::sleep(std::time::Duration::from_millis(300));
        };
        assert!(said.contains(title) && said.contains(text), "{said}");
        shown.join().unwrap();
    }

    /// A key held down repeats, and a file is not opened twice.
    #[test]
    fn what_an_editor_does_not_want_is_off() {
        refuse_the_unwanted();
        let defaults = NSUserDefaults::standardUserDefaults();
        for name in unwanted() {
            assert!(defaults.objectForKey(name).is_some() && !defaults.boolForKey(name), "{name}");
        }
    }
}
