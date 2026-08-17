//! The shelf: a row of controls under the tab bar, belonging to the tab under
//! it.
//!
//! A popup is *anchored* — it hangs off the character it is about, and what is
//! in it answers a question about that word. Everything else the editor wanted
//! to put in front of somebody is about the **tab**: an install waiting to be
//! started, a fetch that can be stopped, and — as they arrive — a file that
//! changed on disk, a search to type, a replacement to make. Those were popups
//! because `open_popup` was the only mechanism there was, which put a box over
//! the text and a decision on a word that had nothing to do with it.
//!
//! So they live here instead: one row, under the tab bar, over the tab it is
//! about. It covers nothing, it scrolls nowhere, and it goes when the view
//! does.
//!
//! Three things make it a thing to reuse rather than a fourth bespoke widget:
//!
//! - **Its buttons carry `Command`s**, not private code paths, so every one of
//!   them is bindable to a chord and reachable from the palette exactly like
//!   the menus are (see "everything is a command" in CLAUDE.md).
//! - **The shelf is state, keyed by the view** — `AppState.shelves` — so
//!   raising one is synchronous, switching tabs and coming back finds it
//!   unchanged, and there is one place that says what is on screen.
//! - **`busy` is the one place "a job is running" is written down**, so the
//!   frame knows to say so without every kind carrying a `running` flag of its
//!   own — which is what the two popups this replaced both did, separately.
//!
//! It takes no keyboard: the caret stays in the text, and the shelf is
//! something you glance at rather than something you are now in. A shelf that
//! wants something *typed* — find and replace is the one coming — grows a
//! field here, and that is the point at which it also has to say what has the
//! keyboard.
//!
//! Cost is the shelf: one row and the words on it. Nothing here walks tabs,
//! documents or matches.

use crate::keymap::command::Command;
use crate::syntax::Language;
use crate::workers::lsp::Plan;

/// What a shelf is about.
///
/// It is what says which shelf a reply belongs to, and — when there is more
/// than one kind — what a keystroke aimed at the shelf means: the same two
/// jobs [`crate::state::popup::PopupKind`] does for a popup.
pub enum Kind {
    /// A long-running job, reporting into the document under it. The output is
    /// the tab; the shelf is what can be done about it.
    ///
    /// `plan` is what the run button runs, and it is the plan the document is
    /// *showing* — so what happens is exactly what was read first. `None` when
    /// there is nothing we could safely run, and then there is no run button
    /// either: a shelf never offers something it cannot do.
    Job { job: Job, plan: Option<Plan> },
}

/// What a long-running job that reports into a tab is *about*.
///
/// One vocabulary so there is one streaming path: `install.rs` and
/// `syntaxes.rs` both report `InstallOutput`/`InstallFinished`, and the state
/// layer finds the tab they belong to by matching this. Small and `Copy`
/// because it travels from a worker: what the job would *run* stays here, with
/// the shelf that showed it.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum Job {
    /// Installing the language server for a language.
    Server(Language),
    /// Refreshing the user's folder of Sublime syntax definitions.
    Syntaxes,
}

/// One thing that can be pressed.
///
/// A `Command`, never an `Action`: a button here is one more place a command is
/// reached from, so it is bindable to a chord and findable in the palette by
/// the same name. It also makes the button `Clone`, which is what lets the
/// frame resolve one through `&self` without taking the shelf apart.
#[derive(Clone)]
pub struct Button {
    pub caption: String,
    pub command: Command,
    /// What the pointer is told about it, when the caption cannot say
    /// everything — where an install would land, say.
    pub hint: Option<String>,
}

impl Button {
    pub fn new(caption: impl Into<String>, command: Command) -> Button {
        Button {
            caption: caption.into(),
            command,
            hint: None,
        }
    }

    pub fn hinted(mut self, hint: impl Into<String>) -> Button {
        self.hint = Some(hint.into());
        self
    }
}

/// A row of controls about one view.
pub struct Shelf {
    pub kind: Kind,
    /// The sentence on the left: what this is about, in the present tense.
    pub message: String,
    /// In the order they are drawn, the one you are most likely to want first.
    /// Never a destructive answer first — a shelf appears over what somebody
    /// was reading, and the tenth rule is about exactly that.
    pub buttons: Vec<Button>,
    /// A job is running behind this shelf.
    pub busy: bool,
}

impl Shelf {
    /// The job this shelf is reporting on. One place that knows the mapping, so
    /// a reply finds its shelf without every caller re-deriving it.
    pub fn job(&self) -> Job {
        match &self.kind {
            Kind::Job { job, .. } => *job,
        }
    }

    /// What its run button would run.
    pub fn plan(&self) -> Option<&Plan> {
        match &self.kind {
            Kind::Job { plan, .. } => plan.as_ref(),
        }
    }
}
