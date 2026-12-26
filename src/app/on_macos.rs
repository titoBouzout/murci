//! What a Mac tells a program by an event and every other system by its command
//! line: the files to open.

use crossbeam_channel::Sender;
use objc2_foundation::{ns_string, NSDictionary, NSUserDefaults};

use crate::launch::{Launch, Named};
use crate::state::action::Action;

/// Before the event loop. Cocoa would read the command line as files too, which
/// `launch` has done, and better.
pub fn leave_the_command_line() {
    let ours = NSDictionary::from_slices(&[ns_string!("NSTreatUnknownArgumentsAsOpen")], &[ns_string!("NO").as_ref()]);
    // SAFETY: a string is a value a preference may have.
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
