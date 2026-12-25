//! A question the editor has to ask before it can go on.
//!
//! Drawn by us, in the window that asked, rather than handed to the desktop:
//! a native message box is a second window the window manager may put
//! anywhere, may stack behind the editor, and cannot be styled to look like
//! the thing it interrupted. A modal here dims the window it belongs to and
//! takes every click and key until it is answered, which is what "modal"
//! is supposed to mean.
//!
//! It is state like everything else — `Window.dialog` — so raising one is
//! synchronous and needs no thread, and answering it is an `Action` chosen by
//! index. The answer's action is *moved* out when the dialog is taken, which
//! is why the buttons carry `Action` rather than a copy of one.

use crate::state::action::Action;

pub struct Dialog {
    pub title: String,
    pub message: String,
    /// In the order they are drawn, left to right. The affirmative answer
    /// comes first, so reading the row is reading the question's answers in
    /// the order they were asked about.
    pub buttons: Vec<Button>,
    /// The paths the question is about, each drawn on a line of its own under
    /// the message.
    ///
    /// Not written into the message, which is what they used to be: a list
    /// joined with newlines is laid out as one paragraph, and a path longer
    /// than the dialog is wide wraps into the next one — so what is on screen
    /// when it matters most, a dozen files about to go to the trash, is a
    /// block of text you have to parse rather than a list you can read down.
    /// Kept apart, they are a list, and the interface can say so: one label
    /// each, a size up from the prose around them, in the colour of text that
    /// is being pointed at rather than the colour of an explanation.
    pub paths: Vec<String>,
    /// Which one starts with the keyboard, and so which one Enter presses
    /// while nobody has moved the focus. It is never the answer that loses
    /// something: a dialog arrives under whatever the user was typing, and
    /// Enter is the key most likely to be already on its way down.
    pub default: usize,
    /// Which one Escape presses — always present, because a modal you cannot
    /// dismiss is a modal that has taken the editor away from you.
    pub cancel: usize,
}

pub struct Button {
    pub caption: String,
    /// What pressing it does. `None` simply puts the dialog away, which is
    /// what Cancel means.
    pub action: Option<Action>,
}

impl Button {
    pub fn new(caption: impl Into<String>, action: Action) -> Button {
        Button {
            caption: caption.into(),
            action: Some(action),
        }
    }

    pub fn cancel(caption: impl Into<String>) -> Button {
        Button {
            caption: caption.into(),
            action: None,
        }
    }
}

impl Dialog {
    /// The server question this dialog is, when it is one: what Dismiss
    /// answers for it.
    pub fn server_question(&self) -> Option<&crate::workers::lsp::ServerQuestion> {
        match self.buttons.get(self.cancel)?.action.as_ref()? {
            Action::LspAnswer { asked, .. } => Some(asked),
            _ => None,
        }
    }

    /// Whether this is about another program changing this file under a buffer.
    pub fn about_a_change_on_disk(&self, file: &std::path::Path) -> bool {
        self.buttons.iter().any(|button| matches!(&button.action, Some(Action::ReloadPath(path)) if path == file))
    }

    /// The common shape: an affirmative answer and a Cancel beside it.
    ///
    /// The affirmative is asked about because it is the one that cannot be
    /// taken back — deleting, overwriting, resetting the config — so it is
    /// Cancel that starts with the keyboard. Enter and Escape agree here, and
    /// destroying something takes a click or a Tab: a decision, rather than a
    /// keystroke aimed at what the dialog covered up.
    pub fn confirm(
        title: impl Into<String>,
        message: impl Into<String>,
        yes: Button,
    ) -> Dialog {
        Dialog {
            title: title.into(),
            message: message.into(),
            buttons: vec![yes, Button::cancel("Cancel")],
            paths: Vec::new(),
            default: 1,
            cancel: 1,
        }
    }

    /// The paths this question is about. What the message no longer has to
    /// list, and the reason it can be a sentence again.
    pub fn about<P: std::fmt::Display>(
        mut self,
        paths: impl IntoIterator<Item = P>,
    ) -> Dialog {
        self.paths = paths.into_iter().map(|path| path.to_string()).collect();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tenth rule, in the shape most dialogs are built with: the answer
    /// the keyboard starts on is never the one that cannot be taken back.
    ///
    /// A dialog arrives on top of whatever the user was doing, and Enter is
    /// the key most likely to be already on its way down. So Enter and Escape
    /// agree here, and destroying something takes a click or a Tab first.
    #[test]
    fn enter_and_escape_both_cancel_a_confirmation() {
        let dialog = Dialog::confirm(
            "Delete",
            "Move 3 files to the trash?",
            Button::new("Delete", Action::Quit),
        );
        // The affirmative is drawn first — reading the row is reading the
        // answers in the order they were asked about.
        assert_eq!(dialog.buttons[0].caption, "Delete");
        assert!(dialog.buttons[0].action.is_some());

        assert_eq!(dialog.default, 1, "the keyboard starts on Cancel");
        assert_eq!(dialog.cancel, dialog.default, "and Escape does the same");
        assert_eq!(dialog.buttons[dialog.default].caption, "Cancel");
        assert!(
            dialog.buttons[dialog.default].action.is_none(),
            "the safe answer does nothing at all"
        );
    }

    /// Both indices point at a button that exists.
    ///
    /// One past the end is a dialog where Enter presses nothing and the ring
    /// is drawn around nothing — the user is told to guess, which is the bug
    /// the rule is about.
    #[test]
    fn the_two_indices_name_buttons_that_are_there() {
        let dialog = Dialog::confirm("t", "m", Button::new("Yes", Action::Quit));
        assert!(dialog.default < dialog.buttons.len());
        assert!(dialog.cancel < dialog.buttons.len());
    }

    /// The paths are a list of their own, not a paragraph.
    ///
    /// Joined into the message they laid out as one block of prose, and a path
    /// longer than the dialog is wide wrapped into the next one — so what was
    /// on screen when it mattered most, a dozen files about to go to the
    /// trash, was text to parse rather than a list to read down.
    #[test]
    fn the_paths_stay_a_list() {
        let dialog = Dialog::confirm("t", "Move these to the trash?", Button::cancel("Yes"))
            .about(["/p/a.rs", "/p/b.rs"]);
        assert_eq!(dialog.paths, ["/p/a.rs", "/p/b.rs"]);
        assert_eq!(dialog.message, "Move these to the trash?", "not written into the prose");
    }
}
