//! A popup is a tab that is not in the tab bar.
//!
//! It holds exactly what a tab holds — an id, a `TabContent`, and a view in
//! `AppState.views` — so the editor widget, the keymap, multi-caret selection,
//! highlighting and the context menu all work inside one without knowing it is
//! not a tab. That is the whole design: there is no second editor.
//!
//! Popups hang off the view that opened them (`origin`) at the character they
//! were asked about (`anchor`), which makes them a chain: a hover opened from a
//! peeked file opens off *that* view, and the render pass walks down it.

use std::path::PathBuf;

use crate::state::tab::TabId;
use crate::syntax::Language;
use crate::tabs::TabContent;
use crate::workers::lsp::{Loc, Plan};

pub struct Popup {
    /// Its own view id, exactly as a tab has one.
    pub id: TabId,
    /// The view it hangs off — a tab, or another popup.
    pub origin: TabId,
    /// Character index in the origin view's document: where it points.
    pub anchor: usize,
    pub title: String,
    pub content: Box<dyn TabContent>,
    pub kind: PopupKind,
    /// Opened by the pointer resting on a word rather than by asking.
    ///
    /// A transient popup never takes the keyboard — text typed while one is up
    /// belongs to the document underneath, not to something that appeared on
    /// its own — and it goes away when the pointer moves off. Clicking in it
    /// pins it, and from then on it is an ordinary popup.
    pub transient: bool,
    /// The width the user dragged it to, in points. `None` until then: a popup
    /// sizes itself around what it shows, and stops doing so the moment
    /// somebody says otherwise.
    ///
    /// Width only. How *tall* a popup is was never a choice worth keeping — it
    /// is what the answer comes to, held back by whatever is left of the screen
    /// below the word it points at, and past that the editor inside scrolls the
    /// way it scrolls anything taller than its window. A remembered height only
    /// ever meant a two-line hover in a box sized for a fifty-line one, or a
    /// long one cut short with room going spare underneath it.
    pub width: Option<f32>,
}

/// What the prose checker had to say about one word, while it is on screen.
///
/// Two numbers, because the complaint itself is not copied out of the document:
/// it is `Derived` data, and a report that kept its own copy would be showing
/// an answer the checker has since changed its mind about. The view and the
/// character are looked up every frame, so a report whose word has been edited
/// away simply stops being drawn.
///
/// Not a [`Popup`]: a popup is a *view*, with a rope and carets behind it, and
/// this is three rows and some buttons. The keyboard stays where it was.
///
/// It is always asked for — a click on the mark, `show_report`, the menu — so
/// it stays until it is answered or dismissed. It used to open on the pointer
/// coming to *rest* on a mark too, and then it had to take itself away again
/// when the pointer wandered off; a box of buttons that appears because you
/// paused while reading is one that has to be dodged.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Report {
    pub view: TabId,
    pub at: usize,
    /// Where the pointer was when it opened, in screen points.
    ///
    /// The box is placed *around* this: the first suggestion ends up centred
    /// just above the pointer, so the answer is under the hand that asked for
    /// the question rather than a diagonal away. Frozen at open — a box that
    /// followed the pointer would walk away from the button being reached
    /// for. `None` when a chord opened it, and then it hangs under the mark
    /// like any other popup.
    pub pointer: Option<(f32, f32)>,
}

/// The colour being picked, while the wheel is open on it.
///
/// Not a [`Popup`] for the reason [`Report`] is not one: a popup is a *view*,
/// with a rope and carets behind it, and this is a wheel and two sliders. The
/// keyboard stays in the document, where the text being edited is.
///
/// It carries the range it is writing to rather than looking it up again,
/// because every write moves it: `#abc` is four characters and the `rgb(…)`
/// the same colour may need is fourteen, so the range after a write is a fact
/// about the write and nothing else can know it. The document is named too —
/// a picker is about one buffer, and the view it opened from may be closed or
/// scrolled elsewhere by the time the wheel is let go of.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct ColorPick {
    pub view: TabId,
    pub doc: crate::state::document::DocId,
    /// Character offsets of the value in the document, end exclusive.
    pub start: usize,
    pub end: usize,
    /// What is written there now, straight sRGB.
    pub rgba: [u8; 4],
    /// How it was written, so it goes back the way it was found.
    pub notation: crate::syntax::color::Notation,
    /// Where the box hangs: the pointer that opened it, in screen points, or
    /// `None` when a chord did and it hangs under the value like a popup.
    pub pointer: Option<(f32, f32)>,
}

/// The symbol picked out of the list of what a file declares, marked where it
/// was found.
///
/// Character offsets rather than the protocol's line and column, because the
/// mark is drawn against a rope: it is resolved once, when the jump lands, and
/// then it is a range like a selection is a range.
///
/// It carries the buffer version it was resolved from, and it is drawn only
/// while that is still the version. This is not derived data — nobody computed
/// it, the user pointed at it — but it is *about* text, and text that has been
/// edited underneath it is text this range no longer describes. Dropping it is
/// right: the mark says "this is the thing you asked for", and after an edit
/// nobody can promise that.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct SymbolMark {
    pub view: TabId,
    pub start: usize,
    pub end: usize,
    pub version: u64,
}

/// What a long-running job that reports into a popup is *about*.
///
/// One vocabulary so there is one streaming path: `install.rs` and
/// `syntaxes.rs` both report `InstallOutput`/`InstallFinished`, and the state
/// layer finds the popup they belong to by matching this.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Job {
    /// Installing the language server for a language.
    Server(Language),
    /// Refreshing the user's folder of Sublime syntax definitions.
    Syntaxes,
}

impl Popup {
    /// The long-running job this popup is reporting on, if any. One place that
    /// knows the mapping, so a reply finds its popup without every caller
    /// re-deriving it.
    pub fn job(&self) -> Option<Job> {
        match &self.kind {
            PopupKind::Install { language, .. } => Some(Job::Server(*language)),
            PopupKind::Syntaxes { .. } => Some(Job::Syntaxes),
            _ => None,
        }
    }
}

pub enum PopupKind {
    /// What a language server said about the word under the pointer, composed
    /// out of its markdown. Untitled like `Info` — the words are the answer and
    /// a strip saying "hover" over them says nothing — but it carries the row
    /// of things you can ask *next* about that same word, which is the whole of
    /// why it is a kind of its own and not another `Info`.
    Hover,
    /// Composed text: a message, a scope name. Read-only.
    Info,
    /// A place per line. Enter opens the one the caret is on.
    Locations(Vec<Loc>),
    /// A live view onto a real document — the same rope the tab would show, so
    /// an edit made in here is an edit to the file.
    Peek(PathBuf),
    /// An offer to install a missing language server. The plan is the one
    /// shown in the document: what is on screen is what runs, exactly. `None`
    /// when there is nothing we can safely run, and the popup says so.
    Install {
        language: Language,
        plan: Option<Plan>,
        running: bool,
    },
    /// Fetching syntax definitions into the user's folder. No plan to confirm:
    /// the command is the confirmation — unlike the install offer, which
    /// appears unprompted from a diagnostic or the status bar, this one only
    /// exists because somebody asked for it by name.
    Syntaxes { running: bool },
}
