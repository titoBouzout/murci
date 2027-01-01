//! What a Mac has of its own: the files to open come in an event and not on the
//! command line, a key held down offers accents unless it is told not to, and
//! a program started from Finder has few open files and nobody reading it.

use std::os::fd::AsRawFd;

use crossbeam_channel::Sender;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSColorSpace, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent, NSEventModifierFlags, NSEventType, NSWindow, NSWorkspace};
use objc2_foundation::{ns_string, NSArray, NSDictionary, NSPoint, NSRect, NSSize, NSURL, NSNumber, NSString, NSUserDefaults};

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
pub fn print_to_log() {
    use std::os::unix::fs::MetadataExt;
    let is_nobody = || {
        let printed = std::fs::metadata("/dev/fd/2").ok()?.rdev();
        Some(printed == std::fs::metadata("/dev/null").ok()?.rdev())
    };
    if is_nobody() != Some(true) {
        return;
    }
    if let Ok(file) = crate::logfile::to_print_on() {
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
        complain!("osascript: {why}");
    }
}

/// Bring back what the user hid with ⌘H or from the Dock.
pub fn unhide() {
    if let Some(application) = MainThreadMarker::new().map(NSApplication::sharedApplication).filter(|application| application.isHidden()) {
        application.unhide(None);
    }
}

/// Whether the left button is up by now, told to a window or still to be.
pub fn is_let_go() -> bool {
    NSEvent::pressedMouseButtons() & 1 == 0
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
            complain!("open files: {}", std::io::Error::last_os_error());
        }
    }
}

/// Read what the system's settings have replaced as it is typed: in the
/// Keyboard ones, under Text Replacements.
pub fn read_replacements(actions: Sender<Action>) {
    // The preferences are kept by another program, which may take its time.
    crate::workers::start("on-macos", move || {
        let _ = actions.send(Action::TextReplacements(replacements()));
    });
}

fn replacements() -> Vec<(String, String)> {
    let Some(entries) = NSUserDefaults::standardUserDefaults().arrayForKey(ns_string!("NSUserDictionaryReplacementItems")) else { return Vec::new() };
    let said = |entry: &NSDictionary, name: &NSString| Some(entry.objectForKey(name)?.downcast_ref::<NSString>()?.to_string());
    entries
        .iter()
        .filter_map(|entry| {
            let entry = entry.downcast_ref::<NSDictionary>()?;
            // A number as the system writes it, and text where `defaults write` did.
            let is_off = entry.objectForKey(ns_string!("on")).is_some_and(|on| match on.downcast_ref::<NSNumber>() {
                Some(on) => !on.as_bool(),
                None => on.downcast_ref::<NSString>().is_some_and(|on| on.to_string() == "0"),
            });
            let pair = (said(entry, ns_string!("replace"))?, said(entry, ns_string!("with"))?);
            (!is_off).then_some(pair)
        })
        .collect()
}

/// Take what Finder and the Dock hand over, those it started the program with
/// included, as another launch that names them.
pub fn take_files(actions: Sender<Action>) {
    winit::platform::macos::set_open_handler(move |paths| {
        let actions = actions.clone();
        // It looks at the disk, and this is the thread of the windows.
        crate::workers::start("on-macos", move || {
            let launch = Launch { named: paths.into_iter().map(Named::of).collect(), ..Default::default() };
            let _ = actions.send(Action::Launched { launch: Box::new(launch), held: None });
        });
    });
}

define_class!(
    /// Who a drag for another program is from.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct DragSource;

    unsafe impl NSObjectProtocol for DragSource {}

    unsafe impl NSDraggingSource for DragSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn allowed(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy | NSDragOperation::Link | NSDragOperation::Generic
        }
    }
);

/// How large a file in the air is drawn.
const CARRIED: f64 = 32.0;

/// Have the system carry these files to another program, from the window the
/// button went down in and until it is let go of.
pub fn drag_out(files: &[std::path::PathBuf]) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(window) = NSApplication::sharedApplication(mtm).keyWindow() else { return complain!("drag: no window has the keyboard") };
    let Some(view) = window.contentView() else { return complain!("drag: the window is empty") };
    let at = window.mouseLocationOutsideOfEventStream();
    // Any event of the mouse will do, and the one being answered may be another.
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDragged,
        at,
        NSEventModifierFlags::empty(),
        0.0,
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    );
    let Some(event) = event else { return complain!("drag: no event to begin with") };
    let at = view.convertPoint_fromView(at, None);
    let frame = NSRect::new(NSPoint::new(at.x - CARRIED / 2.0, at.y - CARRIED / 2.0), NSSize::new(CARRIED, CARRIED));
    let items: Vec<Retained<NSDraggingItem>> = files
        .iter()
        .filter_map(|file| {
            let url = NSURL::from_file_path(file)?;
            let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*url));
            let icon = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&file.to_string_lossy()));
            // SAFETY: a picture is what may be drawn there.
            unsafe { item.setDraggingFrame_contents(frame, Some(&icon)) };
            Some(item)
        })
        .collect();
    if items.is_empty() {
        return complain!("drag: nothing to carry of {files:?}");
    }
    let source = DragSource::alloc(mtm).set_ivars(());
    // SAFETY: how an object with nothing of its own is made.
    let source: Retained<DragSource> = unsafe { msg_send![super(source), init] };
    view.beginDraggingSessionWithItems_event_source(&NSArray::from_retained_slice(&items), &event, ProtocolObject::from_ref(&*source));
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

    /// Whatever the machine has, it can be read, and what is given is.
    #[test]
    fn the_systems_replacements_are_read() {
        let entry = |on: &objc2::runtime::AnyObject, replace: &str, with: &str| {
            let (replace, with) = (NSString::from_str(replace), NSString::from_str(with));
            NSDictionary::<NSString, objc2::runtime::AnyObject>::from_slices(
                &[ns_string!("on"), ns_string!("replace"), ns_string!("with")],
                &[on, (*replace).as_ref(), (*with).as_ref()],
            )
        };
        let (on, off) = (NSNumber::new_bool(true), NSNumber::new_bool(false));
        let entries = objc2_foundation::NSArray::from_retained_slice(&[
            entry((*on).as_ref(), "omw", "On my way!"),
            entry((*off).as_ref(), "brb", "no"),
            entry(ns_string!("0").as_ref(), "afk", "no"),
        ]);
        let ours = NSDictionary::from_slices(&[ns_string!("NSUserDictionaryReplacementItems")], &[(*entries).as_ref()]);
        // SAFETY: an array of dictionaries is a value a preference may have.
        unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&ours) };
        let read = replacements();
        // What the user has of their own is before what is registered.
        assert!(!read.is_empty() && read.iter().all(|(_, with)| with != "no"), "{read:?}");
    }
}
