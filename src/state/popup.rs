//! A popup is a tab that is not in the tab bar.
//!
//! It holds exactly what a tab holds — an id, a `TabContent`, and a view in
//! `AppState.views` — so the editor widget, the keymap, multi-caret selection,
//! highlighting and the context menu all work inside one without knowing it is
//! not a tab. That is the whole design: there is no second editor.
//!
//! Popups hang off the view that opened them (`origin`) at the character they
//! were asked about (`anchor`), which makes them a chain: a hover opened from
//! inside another one opens off *that* view, and the render pass walks down it.
//!
//! Everything a popup used to carry that was about the *tab* rather than about
//! a word — an install to confirm, a fetch to watch — is a
//! [`crate::state::shelf::Shelf`] now: a row under the tab bar, over an
//! ordinary tab holding the output. What is left here is the two answers that
//! are genuinely about a place in the text.

use crate::state::tab::TabId;
use crate::tabs::TabContent;
use crate::workers::lsp::Overloads;

pub struct Popup {
    /// Its own view id, exactly as a tab has one.
    pub id: TabId,
    /// The view it hangs off — a tab, or another popup.
    pub origin: TabId,
    /// Character index in the origin view's document: where it points.
    pub anchor: usize,
    pub content: Box<dyn TabContent>,
    pub kind: PopupKind,
    /// Opened by the pointer resting on a word rather than by asking.
    ///
    /// A transient popup never takes the keyboard — text typed while one is up
    /// belongs to the document underneath, not to something that appeared on
    /// its own — and it goes away when the pointer moves off. Clicking in it
    /// pins it, and from then on it is an ordinary popup.
    pub transient: bool,
    /// The question this popup is the answer to, where there was one: which
    /// file, which server, and where in it.
    ///
    /// A popup hangs off a view, and for the first one that view is a file —
    /// so "what is this about" could be worked out from `origin` and `anchor`.
    /// The second popup in a chain hangs off the *first*, which is text this
    /// editor composed and has no position in anything, and then there is
    /// nothing under it to work anything out from. So the answer remembers the
    /// question: it is what a word inside it is chased from, and what the row
    /// of asks along its bottom asks about.
    ///
    /// `None` for the popups that are not a server's answer — a scope name, an
    /// offer to install something — which have nothing to be asked about.
    pub asked: Option<Asked>,
    /// The other ways to call what it is about, where there are any.
    pub overloads: Option<Others>,
    /// The width the user dragged it to, in points. `None` until then: a popup
    /// sizes itself around what it shows, and stops doing so the moment
    /// somebody says otherwise.
    ///
    /// Width only: how tall one is, is what the answer comes to, and a drag of
    /// that edge says how tall *any* may get (`Metrics::popup_height`).
    pub width: Option<f32>,
    /// Which side of its word it is on, once its height was dragged: made short
    /// enough to fit the other side, it would jump there from under the pointer.
    pub above: Option<bool>,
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
#[derive(Clone, PartialEq, Debug)]
pub struct Report {
    pub view: TabId,
    pub at: usize,
    /// What the colourer says that character is standing inside of, outermost
    /// first — empty until it answers, which is a request sent when the box
    /// opens and an answer a frame or two later.
    ///
    /// Held rather than asked for on the click, which is the one thing a scope
    /// stack must not normally be: a stack describes the text as it was. It is
    /// safe here because an edit under the box takes the box down with it, so
    /// the stack cannot outlive the word it is about — and it has to be here,
    /// because "Disable Scope" offers the terms *by name* and a menu cannot be
    /// filled a frame after the click that opened it.
    pub scopes: Vec<String>,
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
#[derive(Clone, PartialEq, Debug)]
pub struct ColorPick {
    pub view: TabId,
    /// What is there now, straight sRGB.
    pub rgba: [u8; 4],
    /// Where the box hangs: the pointer that opened it, in screen points, or
    /// `None` when a chord did and it hangs under the value like a popup.
    pub pointer: Option<(f32, f32)>,
    pub target: PickTarget,
}

/// What the wheel writes to.
#[derive(Clone, PartialEq, Debug)]
pub enum PickTarget {
    /// A colour written in a document.
    ///
    /// It carries the range it is writing to rather than looking it up again,
    /// because every write moves it: `#abc` is four characters and the `rgb(…)`
    /// the same colour may need is fourteen, so the range after a write is a
    /// fact about the write and nothing else can know it. The document is named
    /// too — a picker is about one buffer, and the view it opened from may be
    /// closed or scrolled elsewhere by the time the wheel is let go of.
    Text {
        doc: crate::state::document::DocId,
        /// Character offsets of the value in the document, end exclusive.
        start: usize,
        end: usize,
        /// How it was written, so it goes back the way it was found. `None`
        /// asks the server that found it.
        notation: Option<crate::syntax::color::Notation>,
    },
    /// The colour the scheme draws a scope in, written as a rule in the
    /// scheme's overrides. `at` is the character it was asked about.
    Scope { scope: std::sync::Arc<str>, at: usize },
}

impl Popup {
    /// Whether it is a server's answer, which can be asked more about.
    pub fn is_answer(&self) -> bool {
        matches!(self.kind, PopupKind::Hover | PopupKind::Signature)
    }

    /// Whether it follows the typing: the call the caret is in.
    pub fn is_of_typing(&self) -> bool {
        self.transient && self.kind == PopupKind::Signature
    }
}

impl ColorPick {
    /// The character the box hangs under.
    pub fn anchor(&self) -> usize {
        match &self.target {
            PickTarget::Text { start, .. } => *start,
            PickTarget::Scope { at, .. } => *at,
        }
    }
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

/// One question, as it was actually sent: everything needed to ask it again,
/// or to ask a different one in the same place.
///
/// The server is named by the language and root it is keyed by rather than
/// looked up from the path, because which server answered is a fact about the
/// conversation and not about the file name — a `.d.ts` in a JavaScript
/// project is answered by that project's server (see `workers::lsp::Key`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub path: std::path::PathBuf,
    /// LSP coordinates, as they went out: a zero-based line and a UTF-16
    /// column.
    pub line: usize,
    pub character: usize,
    pub language: crate::syntax::Language,
    pub root: crate::workers::lsp::Root,
}

/// The overloads the arrows of a popup go through.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Others {
    /// A hover only says how many `more` there are. They are asked for at `at`,
    /// inside the call, once an arrow has been pressed: `turned` is by how much.
    Unread { at: usize, more: usize, turned: isize },
    /// `chosen` is whether one was turned to by hand, which is then kept.
    Read { calls: Overloads, chosen: bool },
}

impl Others {
    /// What is written between the arrows.
    pub fn label(&self) -> String {
        match self {
            Others::Unread { more, .. } => format!("+{more}"),
            Others::Read { calls, .. } => format!("{} of {}", calls.shown + 1, calls.all.len()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PopupKind {
    /// What a language server said about the word under the pointer, composed
    /// out of its markdown. Untitled like `Info` — the words are the answer and
    /// a strip saying "hover" over them says nothing — but it carries the row
    /// of things you can ask *next* about that same word, which is the whole of
    /// why it is a kind of its own and not another `Info`.
    Hover,
    /// The call being typed. It has what a hover has, but opened by the typing
    /// it is the caret's and not the pointer's: up while the caret is in the call.
    Signature,
    /// What is wrong with a line, from its mark in the gutter. About no word, so
    /// there is nothing to ask next.
    Problems,
    /// Composed text: a message, a scope name. Read-only.
    Info,
}
