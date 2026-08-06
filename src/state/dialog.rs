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
    /// Which one Enter presses, and which one is drawn as the default.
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
    /// Something to be told rather than asked: one button, which puts it away.
    ///
    /// Used where a worker failed at something the user asked for out loud —
    /// a `git push` that was refused — and the reason is several lines the
    /// status line would cut in half.
    pub fn note(title: impl Into<String>, message: impl Into<String>) -> Dialog {
        Dialog {
            title: title.into(),
            message: message.into(),
            buttons: vec![Button::cancel("OK")],
            default: 0,
            cancel: 0,
        }
    }

    /// The common shape: an affirmative answer and a Cancel beside it.
    pub fn confirm(
        title: impl Into<String>,
        message: impl Into<String>,
        yes: Button,
    ) -> Dialog {
        Dialog {
            title: title.into(),
            message: message.into(),
            buttons: vec![yes, Button::cancel("Cancel")],
            default: 0,
            cancel: 1,
        }
    }
}
