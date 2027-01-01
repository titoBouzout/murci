//! The desktop's file dialogs, and saying so where there is none to show.

use crossbeam_channel::Sender;

use crate::state::action::Action;

/// Show one, on a thread that may wait for a person to answer it.
pub fn show(actions: &Sender<Action>, dialog: impl FnOnce()) {
    crate::logfile::hear_libraries();
    dialog();
    if let Some(why) = missing::said() {
        let _ = actions.send(Action::NoFileDialog(why));
    }
}

/// What a library said went wrong, on the thread it did.
pub use missing::heard;

/// `rfd` answers a dialog that could not be shown as it does a cancelled one,
/// and says which it was only in the log.
mod missing {
    use std::cell::RefCell;

    thread_local! {
        static SAID: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn heard(record: &log::Record) {
        // This module and none inside it: they tell of the portal, and
        // there is zenity after that.
        if record.level() == log::Level::Error && record.target() == "rfd::backend::xdg_desktop_portal" {
            SAID.set(Some(record.args().to_string()));
        }
    }

    /// Why this thread's dialog was not shown.
    pub fn said() -> Option<String> {
        SAID.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALONE: &str = "HAS_NO_DIALOG";

    /// In a process that has no session bus, no zenity and no display, so that
    /// nothing can come up on anybody's screen.
    #[test]
    fn a_desktop_with_no_dialog_to_show_is_told_of() {
        if std::env::var_os(ALONE).is_none() {
            let mut alone = std::process::Command::new(std::env::current_exe().unwrap());
            alone.args(["--exact", "workers::os::dialogs::tests::a_desktop_with_no_dialog_to_show_is_told_of", "--nocapture"]);
            alone.env_clear().env(ALONE, "1").env("PATH", "/nowhere").env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nowhere/bus");
            let out = alone.output().unwrap();
            assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            return;
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        show(&tx, || assert_eq!(rfd::FileDialog::new().pick_folder(), None));
        assert!(matches!(rx.try_recv(), Ok(Action::NoFileDialog(why)) if why.contains("zenity")));
        // One that was cancelled says nothing.
        show(&tx, || {});
        assert!(rx.try_recv().is_err());
    }
}
