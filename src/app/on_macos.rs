//! What a Mac has of its own: the files to open come in an event and not on the
//! command line, and a key held down offers accents unless it is told not to.

use crossbeam_channel::Sender;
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

#[cfg(test)]
mod tests {
    use super::*;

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
