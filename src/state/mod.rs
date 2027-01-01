mod editing;
mod file_search;
mod files;
mod folding;
mod jobs;
mod language;
pub mod menu;
mod navigation;
mod preferences;
mod project_search;
mod repositories;
mod results;
mod sessions;
mod carets;
mod sidebar;
mod windows;
pub mod action;
pub mod anything;
pub mod brackets;
pub mod codec;
pub mod comment;
pub mod completion;
pub mod conflict;
pub mod derived;
pub mod diff;
pub mod dialog;
mod editor_config;
pub mod encoding;
pub mod expand;
pub mod document;
pub mod filetree;
pub mod found;
pub mod groups;
pub mod fold;
pub(crate) mod haystack;
pub mod highlights;
pub mod history;
pub mod jumps;
pub mod linked;
pub mod list;
pub mod log;
pub mod needle;
mod stoppable;
pub mod palette;
pub mod paths;
pub mod popup;
pub mod progress;
pub mod settings_page;
pub mod shelf;
pub mod window;
pub mod tab;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use ropey::Rope;
use slotmap::SlotMap;

use crate::keymap::{Keymaps, Layer};
use crate::keymap::command::{Command, Target};
use crate::syntax::{Language, Segment};
use crate::syntax::markdown::as_written;
use crate::state::popup::PickTarget;
use crate::tabs::editor::{Chrome, EditorTab};
use crate::ui::theme::Theme;
use crate::user::menus::Menus;
use crate::user::session::{self, Session};
use crate::user::settings::{Preferences, Settings, FONT_SIZE, ZOOM};
use crate::user::colors::Shade;
use crate::user::color_scheme::ColorScheme;

use action::{ClipOp, Landing};

/// Clipboard work the frame loop performs on our behalf, since the clipboard
/// belongs to egui and `apply` has no access to a context.
pub enum ClipboardJob {
    /// Ask for a cut/copy/paste event in this window.
    Request(ClipOp, WindowId),
    /// Select all of a box, whose selection is egui's too.
    SelectField(egui::Id),
    /// Put this text on the clipboard.
    Text(String),
}
use crate::workers::highlight::{Dirty, FoldRequest, HighlightRequest};
use crate::workers::lsp::{Ask, Detail, Fix, Key, LspReply, LspStatus, Root, ServerOp, ServerQuestion};
use crate::user::settings::BinaryFiles;
use crate::workers::fs::WatchScope;
use crate::workers::Workers;

use action::Action;
use document::{Band, DocId, Document, Edit, Severity};
use history::{Carets, Transaction};
use filetree::{FileTree, SelectMode};
use jumps::JUMP_LINES;
use popup::{Popup, PopupKind};
use shelf::Job;
use settings_page::Group as SettingsGroup;
use groups::GroupId;
use window::{Pane, Restored, Slot, Window, WindowId};
use needle::Needle;
use linked::Linked;
use tab::{Caret, Case, Copied, EditOp, EditorView, Motion, Occurrence, Occurrences, Tab, TabId, Transpose};
use filetree::Place;

/// Every native dialog the editor opens goes through here, and under test
/// nothing does.
///
/// A file chooser is the *desktop's* window, not ours: it takes the focus, it
/// lands on top of whatever the user is doing, and it waits for a human to
/// answer. `cargo test` is not a human — it is a build step somebody left
/// running while they worked on something else — so a test that reaches one of
/// these puts a folder picker over the user's screen and hangs a thread
/// waiting for them to notice it. That is the ninth rule from the other side:
/// the screen is theirs, and a test run is not a reason to take it.
///
/// The dialog is off the UI thread either way (`rfd` blocks). Under
/// `cfg(test)` the thread is simply never spawned, which is exactly what a
/// cancelled dialog does — no answer, no action sent — so a test sees the
/// state a person pressing Escape would leave behind. `dialogs_asked` counts
/// what would have opened, so a test can still assert that an action got this
/// far.
fn ask_the_desktop(actions: &crossbeam_channel::Sender<Action>, dialog: impl FnOnce() + Send + 'static) {
    #[cfg(test)]
    dialogs_asked().fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if cfg!(test) {
        return;
    }
    let _actions = actions.clone();
    crate::workers::start("state", move || {
        #[cfg(target_os = "linux")]
        crate::workers::os::dialogs::show(&_actions, dialog);
        #[cfg(target_os = "macos")]
        crate::workers::os::macos::show(dialog);
        #[cfg(windows)]
        dialog();
    });
}

/// How many native dialogs the tests have asked for. See `ask_the_desktop`.
#[cfg(test)]
fn dialogs_asked() -> &'static std::sync::atomic::AtomicUsize {
    static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    &ASKED
}

/// A word in an answer being chased to a position in a real file.
///
/// A language server's answer is markdown, and what this editor makes of it is
/// a *composed* document: text with no file behind it, so a word written in it
/// has nothing to ask a server about. Where a server linked the word, the link
/// says where it was declared and that is the end of it (`linked_place`). The
/// rest of the time — a type named inside a signature, which is most of what a
/// reader wants to ask about next — nothing in the answer says where that name
/// lives, and finding out is two questions:
///
/// 1. Where did this answer come from? `Definition` about the word the popup
///    is *about*, in the real file it hangs off, gives the declaration it was
///    composed out of — and the name is written there, in a file on disk.
/// 2. Failing that, what does the project declare under this name?
///    `workspace/symbol`, which finds a type nobody's declaration mentions but
///    knows nothing about a parameter.
///
/// Carried through both because neither answer is about the popup: it says
/// where to hang the one that comes back, and what version of what text it was
/// asked about, so an answer arriving after the pointer moved on is dropped
/// like any other.
#[derive(Clone)]
struct Chase {
    /// What is asked of the word once it is found.
    kind: Ask,
    /// The word under the pointer, as the answer spells it.
    word: String,
    /// The view showing the answer and the character in it: where the popup
    /// carrying what comes back will hang.
    view: TabId,
    anchor: usize,
    /// That view's composed document, and the version of it the word was read
    /// from. Composed text is never edited, so this only ever says whether the
    /// popup is still the one that was pointed at.
    doc: DocId,
    version: u64,
    /// The question the answer being read was itself the answer to: which
    /// server, in which project, and where. Step one is `Definition` asked at
    /// exactly this, which is why a popup opened from a popup can be chased
    /// too — there is nothing under it to work a position out from.
    from: popup::Asked,
    /// The pointer asked, so nothing is said on the status line and the answer
    /// takes no keyboard.
    auto: bool,
    /// It has been looked for by name, which is the last way there is.
    named: bool,
}

/// Who a question about a *place* is being asked for: where its answer would
/// hang, and whether it is a step of a chase or the end of one.
///
/// The two are not the same thing and used to be conflated: the last hover of
/// a chase hangs exactly where the steps before it did, but it is not a step —
/// carrying the chase into it sent the answer back round the chase, which drops
/// what it does not recognise, and the popup never opened.
struct Asking {
    view: TabId,
    anchor: usize,
    doc: DocId,
    /// Set while there are more questions to ask; `None` on the one whose
    /// answer is the popup.
    chase: Option<Chase>,
}

impl Asking {
    /// Where the answer to a chase's own questions goes: the popup being read,
    /// at the word that was pointed at.
    fn step(chase: Chase) -> Asking {
        Asking {
            view: chase.view,
            anchor: chase.anchor,
            doc: chase.doc,
            chase: Some(chase),
        }
    }

    /// The same place, for the question whose answer is the popup itself.
    fn last(chase: &Chase) -> Asking {
        Asking {
            view: chase.view,
            anchor: chase.anchor,
            doc: chase.doc,
            chase: None,
        }
    }
}

/// What a popup is, apart from the view inside it: where it hangs, what kind
/// of thing it is showing, and the question it is the answer to.
///
/// A struct rather than five more arguments, and it earns it twice: the call
/// sites read as a description of the popup rather than as a row of bare
/// values, and a popup that gains something to remember gains it in one place.
struct Opening {
    origin: TabId,
    anchor: usize,
    kind: PopupKind,
    /// Opened by the pointer, so it takes no keyboard and goes when the
    /// pointer does. See [`popup::Popup::transient`].
    transient: bool,
    asked: Option<popup::Asked>,
    overloads: Option<popup::Others>,
}

/// A document being laid out by a formatter of the project's: what it was
/// about, and what to do with the answer.
///
/// The same shape and the same rules as [`PendingAsk`], which is not an
/// accident — it is the same act asked of a different program, and a save
/// waiting behind it can be lost in exactly the same ways.
struct PendingFormat {
    /// The view that asked, which is what the save is about and where the
    /// status line goes.
    view: TabId,
    doc: DocId,
    /// Buffer version at the moment of asking. Edits computed against *that*
    /// text; if the document has moved on, they are thrown away.
    version: u64,
    /// The file is to be written once this is answered. Every road out of here
    /// writes it — laid out, unchanged, declined, failed, killed, or about
    /// text that has moved on.
    save: bool,
}

/// A query in flight: what it was about, and what to do with the answer.
struct PendingAsk {
    kind: Ask,
    /// The view that asked, and the character it asked about — where the popup
    /// carrying the answer will hang.
    view: TabId,
    anchor: usize,
    doc: DocId,
    /// Buffer version at the moment of asking. The answer describes *that*
    /// text; if the document has changed underneath, it is thrown away.
    version: u64,
    /// Asked by the pointer resting, not by the user: the answer appears
    /// without taking the keyboard, and leaves when the pointer does.
    auto: bool,
    /// The file is to be saved once this has been answered: what
    /// `format.on_save` comes to when the language server is the one laying
    /// the file out, and only ever set on a formatting question.
    ///
    /// A save that waits on a round trip is a save that can be lost, so every
    /// road out of one of these checks it — the answer arriving, the answer
    /// being about text that has moved on, the question being superseded or
    /// let go of. Ctrl+S means the file is written, whatever the server does.
    save: bool,
    /// This question is a step of a [`Chase`], not something to show: its
    /// answer says where to ask the next one, and only the last of them
    /// becomes a popup.
    chase: Option<Chase>,
    /// The question as it went out — the popup built from the answer keeps it,
    /// and that is what makes the popup after it possible. `None` for the
    /// questions that are not about a place in a file.
    asked: Option<popup::Asked>,
    /// The answer to a hover, held while more is found out about it, and shown
    /// as it is if nothing is.
    hovered: Option<String>,
    /// The first of the requests one question went out as, which every server
    /// it was put to shares; zero for one put to a single server.
    round: u64,
    /// As in [`Question`].
    rest: Vec<Key>,
    /// What a Go To Anything `@` typed, for the symbol list to open on.
    narrowed: Option<String>,
    footing: Footing,
    /// For what a server is asked to do, which may be to write files itself.
    quiet: Option<crate::workers::fs::Quiet>,
}

impl PendingAsk {
    /// One somebody asked, and nothing more to it.
    fn new(kind: Ask, view: TabId, anchor: usize, doc: DocId, version: u64) -> PendingAsk {
        PendingAsk {
            kind,
            view,
            anchor,
            doc,
            version,
            auto: false,
            save: false,
            chase: None,
            asked: None,
            hovered: None,
            round: 0,
            rest: Vec::new(),
            narrowed: None,
            footing: Footing::Alone,
            quiet: None,
        }
    }
}

/// What an answer that changes text rests on, beyond the document asked about.
#[derive(Clone, Default)]
enum Footing {
    /// Nothing: the version of that document is the whole of it.
    #[default]
    Alone,
    /// The versions of every open document when it was asked: a rename or a
    /// fix may touch any of them.
    Texts(Vec<(DocId, u64)>),
    /// A row of a list of completions, by the answer that was and its place in
    /// it.
    Row { answer: u64, index: usize },
    /// The colour asked how to write, and the wheel it was picked on where that
    /// has been closed since.
    Color { asked: [u8; 4], left: Option<popup::ColorPick> },
    /// The same for the command half of an offer, which is asked for once its
    /// edit is made: the answer it was in, and its place there.
    Offer { answer: u64, index: usize, texts: Vec<(DocId, u64)> },
    /// The edits say their own versions, and were worked out then: a file on
    /// the disk written since is left alone.
    Since(std::time::SystemTime),
    /// The state of the history an accepted completion left, for its import to
    /// be part of the same step.
    Accepted(u64),
}

impl Footing {
    /// The version `doc` was at, where that was written down.
    fn version_of(&self, doc: DocId) -> Option<u64> {
        match self {
            Footing::Texts(texts) | Footing::Offer { texts, .. } => {
                texts.iter().find(|(id, _)| *id == doc).map(|(_, version)| *version)
            }
            Footing::Alone | Footing::Since(_) | Footing::Accepted(_) | Footing::Row { .. } | Footing::Color { .. } => None,
        }
    }
}

/// A server's list of code actions: the request it answered, the texts it was
/// worked out from, and what was asked about.
struct Offered {
    answer: u64,
    round: u64,
    footing: Footing,
    asked: Option<popup::Asked>,
    offers: Vec<crate::workers::lsp::CodeAction>,
}

/// What the servers said of one word, each by its place among them.
struct Heard {
    round: u64,
    parts: Vec<HeardOf>,
    /// The popup that shows it, which may have been closed since.
    popup: Option<TabId>,
}

struct HeardOf {
    at: usize,
    asked: Option<popup::Asked>,
    markdown: String,
    /// The documentation comment it was made from, where that was found.
    comment: Option<String>,
}

/// Files moved or deleted together, and what came of asking the servers about
/// it. Each by where it went, which is nowhere for one deleted.
struct Moves {
    request: u64,
    files: Vec<(PathBuf, Option<PathBuf>)>,
    /// Those not gone yet: nothing is changed for a move that did not happen.
    left: Vec<(PathBuf, Option<PathBuf>)>,
    asked: std::time::SystemTime,
    texts: Vec<(DocId, u64)>,
    fixes: Vec<Fix>,
    /// Whether what follows was asked for along with the move, or is to be.
    agreed: bool,
}

/// How many servers' questions may wait for the dialog at once.
const SERVER_QUESTIONS: usize = 8;
/// How many of a line's problems its mark spells out: a folded block may hide
/// any number of them.
const PROBLEMS_SHOWN: usize = 20;

/// Why a question cannot be put to any server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    /// Composed text with no file behind it and no link to one.
    NoFile,
    NoServer(Language),
    /// Machine-written, and never sent (`Lsp::is_generated`).
    Generated,
    /// Its server was looked for and is not on this machine.
    NotInstalled,
    /// Its server was stopped by name, and stays so until restarted.
    Stopped,
    /// Its server did not start, or died too often, and nobody asked for it.
    Failed,
}

/// What a refused question gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Response {
    /// Nothing said; whatever the question had on screen is taken down.
    Clear,
    /// Asked again somewhere that can answer it, else explained.
    Redirect,
    /// The squiggle here, else a sentence when somebody asked.
    Explain,
}

impl Refusal {
    fn response(self, kind: Ask, auto: bool, save: bool) -> Response {
        // Some questions are not asked *by* anybody: the underlines under the
        // name the caret is in, the list a typed letter opens, an outline, and
        // a save that was to be formatted first. A file with no server must
        // not answer any of those back. The pointer is somebody.
        let quiet = is_unasked(kind) || (auto && kind != Ask::Hover) || save;
        match self {
            _ if quiet => Response::Clear,
            Refusal::NoFile => Response::Redirect,
            _ => Response::Explain,
        }
    }

    fn sentence(self) -> String {
        match self {
            Refusal::NoFile => "no file: a language server has nothing to answer about".into(),
            Refusal::NoServer(language) => format!("no language server for {}", language.name()),
            Refusal::Generated => "a generated file: not sent to the language server".into(),
            Refusal::NotInstalled => "the language server is not installed: Install Language Server gets it".into(),
            Refusal::Stopped => "the language server is stopped: restart it to ask".into(),
            Refusal::Failed => "the language server did not start: restart it to ask".into(),
        }
    }
}

/// Whether a question is always the editor's own.
fn is_unasked(kind: Ask) -> bool {
    matches!(kind, Ask::Occurrences | Ask::Hints | Ask::Tokens)
}

/// A question about a file whose project is still being looked for, and the
/// version of the text its place is in.
struct Unasked {
    path: PathBuf,
    language: Language,
    view: TabId,
    version: u64,
    question: Question,
}

/// What is known of the project a file is in.
#[derive(Default)]
struct Found {
    /// `None` until the disk has answered once; then the project, or none.
    root: Option<Root>,
    /// The servers beside the main one it is set up for.
    set_up: Vec<&'static str>,
    /// The folders it was looked for in: what marks a project, made in one of
    /// these or gone from it, is another answer.
    inside: Vec<PathBuf>,
    asking: bool,
    /// Something changed while it was being asked: ask once more.
    again: bool,
}

/// One question, as the state puts it: which of them, where, and whatever else
/// that kind needs.
///
/// A struct rather than six arguments, and it exists because the questions
/// stopped being uniform: most are a position, a rename carries a name, a code
/// action carries the run it is about, and a formatting question carries how
/// the file is indented and may have a save waiting behind it.
struct Question {
    kind: Ask,
    /// The character it is about; the caret when nothing was pointed at.
    at: Option<usize>,
    /// Nobody asked out loud — the pointer paused, or a letter was typed.
    auto: bool,
    detail: Detail,
    save: bool,
    /// Set only by [`AppState::chase_word`]: this is a step towards a position
    /// rather than a question anybody asked.
    chase: Option<Chase>,
    /// The one server it is for, where that is settled.
    to: Option<Key>,
    /// The others to put it to after that one, each once the one before has had
    /// its changes made.
    rest: Vec<Key>,
}

impl Question {
    /// The plain form: about a position, asked for by name, nothing else.
    fn about(kind: Ask) -> Question {
        Question {
            kind,
            at: None,
            auto: false,
            detail: Detail::None,
            save: false,
            chase: None,
            to: None,
            rest: Vec::new(),
        }
    }
}

/// A tab that has been let go of outside the window it was in, waiting to hear
/// which window it landed on.
///
/// It has to wait because of how a pointer works: for as long as a button is
/// held the pointer belongs to the window the drag started in, so the window it
/// was let go over learns that it has the pointer only once the button is up —
/// a frame or two after the drop. Rather than guess from screen coordinates
/// (which the display server does not always tell a window at all), every
/// window says when it has the pointer, and the first to say so takes the tab.
struct PendingDrop {
    what: Dropped,
    from: WindowId,
    at: std::time::Instant,
    /// Let go of against the top of the desktop, where the pointer's place on
    /// it is known. A window opened for it is maximized.
    at_top: bool,
}

/// What a pointer can carry out of a window and let go of over another one.
///
/// Two things, because there are two places a window holds something the user
/// can take hold of: the tab strip and the file tree. They travel the same way
/// and land the same way, so they are one gesture with two payloads rather than
/// two gestures that resemble each other.
#[derive(Clone, PartialEq, Debug)]
enum Dropped {
    /// Tabs, by their views: the same carets, selection and scroll arrive with them.
    Tabs(Vec<TabId>),
    /// Rows out of the file tree. A folder becomes a root of the sidebar it
    /// lands in and a file is opened there — which is what those two things
    /// already mean in a window, so a drop is not a third meaning.
    Paths(Vec<PathBuf>),
}

/// Something the pointer is carrying outside its window, while it is carrying
/// it — a tab, or rows out of the file tree; what it is does not matter here,
/// only that a window would take it.
///
/// The drop above is what happens when the button goes up; this is what the
/// user is shown before it, so that letting go over another window is a thing
/// they can see coming. The same fact about pointers applies — the window the
/// drag started in has the pointer and no other window is told anything — so
/// the *carrying* window says where the pointer is, in screen coordinates, and
/// every other window asks whether that is over itself.
///
/// `at` is `None` when the display server does not say where a window is
/// (Wayland tells a client neither its own position nor anyone else's). Then
/// which window is under the pointer cannot be worked out at all, and every
/// other window says it will take the tab — which is true of all of them, and
/// is still the thing worth saying: let go over one of these.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Carried {
    /// The window it is leaving, which never lights up: the tab is drawn under
    /// the pointer there already.
    pub from: WindowId,
    /// Where the pointer is, on the desktop, if that can be known.
    pub at: Option<egui::Pos2>,
}

/// How long a drop waits for a window to claim it.
///
/// Only ever reached when *no* window has the pointer — a drop onto the desktop
/// or onto another program. A drop onto one of ours is settled on the frame that
/// window is drawn holding the pointer, and a drop back onto the window it came
/// from ends the wait the same way, so this is not a delay on either of them.
/// It has to outlast the display server delivering the pointer to the window
/// under it and that window painting once, which is a frame or two; the rest is
/// margin for a compositor mid-animation or a loaded machine. Undershooting is
/// not merely brisk — it opens a new window on top of the one the tab was aimed
/// at, which is the wrong answer, so the margin stays several times what the
/// wait actually costs.
const DROP_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

/// How long the preferences have to stay still before they are written back to
/// `settings.json`. Long enough that a zoom held down is one write.
const SETTINGS_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// The shape a window promoted into the root viewport is owed, and how far
/// through asking for it the frame loop has got.
///
/// Two steps, because the window manager answers in its own time and a window
/// that is still maximized is not resized: the state is asked for first, and
/// the rectangle only once the window manager says the window is out of it.
/// On Wayland the un-maximize arrives as a configure a frame or two later
/// carrying a size of the compositor's choosing, so a size sent in the same
/// breath as the un-maximize is a size that is overwritten before it is ever
/// worn — which is a small window taking on nearly the shape of the maximized
/// one that closed.
///
/// `until` is the end of it either way: a window manager that refuses to
/// un-maximize (a tiling one, a rule of the user's) must not leave the editor
/// waiting to write down where its window is.
#[derive(Clone, Copy, Debug)]
pub struct Placing {
    pub window: WindowId,
    pub geometry: crate::user::session::Geometry,
    /// Whether the state — maximized or not — has been asked for yet.
    pub asked: bool,
    pub until: std::time::Instant,
}

/// A save waiting to hear which lines end in a string, of a buffer as it was at
/// `version`.
struct Trimming {
    version: u64,
    tab: Option<TabId>,
    as_administrator: bool,
}

/// A write on its way to the disk: where to, and the buffer state it was of.
struct Saving {
    path: PathBuf,
    state: u64,
    text: Rope,
    encoding: Option<encoding::Enc>,
    /// The buffer has gone on to another name by Save As: the file this makes
    /// was asked for, and stays.
    is_left: bool,
    /// Files earlier writes of it made under names it had left by then, to be
    /// taken away once this one is safe.
    strays: Vec<crate::workers::fs::Stray>,
}

/// A tab on its way back: how it was looking, and where in the strip it was if
/// it was closed.
struct Reopening {
    view: session::ViewSession,
    at: Option<usize>,
    is_pinned: bool,
    is_held: bool,
}

/// Text a session kept for a file, and the mark of what that file held then.
struct Unsaved {
    text: String,
    disk: Option<u64>,
}

/// What `AppState::journal_due` remembers between frames.
#[derive(Default)]
struct Journal {
    /// Which unsaved work there was at the last look.
    seen: Option<u64>,
    /// When it first and last changed since it was written down.
    moved: Option<(std::time::Instant, std::time::Instant)>,
    writing: bool,
    /// The editor goes once its unsaved work is written down.
    leaving: Option<Leaving>,
}

struct Leaving {
    restart: bool,
    /// Whether the write under way is the one waited for.
    is_written: bool,
}

/// A launch elsewhere that waits until these files are closed here.
struct Awaited {
    files: Vec<PathBuf>,
    _waiter: action::Waiter,
}

/// The folders inside the user folder.
struct UserFolders {
    root: Option<PathBuf>,
    /// As last found; `None` until they first are.
    found: Option<Vec<PathBuf>>,
    /// The files of ours that are kept elsewhere, by the name each has there.
    links: HashMap<PathBuf, PathBuf>,
    /// The outermost folders something came to or went from: what is in them is
    /// read again once every folder is watched.
    moved: std::collections::BTreeSet<PathBuf>,
}

pub struct AppState {
    /// One map for the whole program, not one per window: that is what makes a
    /// file open in two windows one rope rather than two, and it is why windows
    /// are viewports of this process instead of processes of their own.
    pub docs: SlotMap<DocId, Document>,
    /// Every view there is — tab or popup, in any window. A view is where the
    /// carets, the scroll and the selection live, so two windows showing one
    /// document have two entries here and one entry in `docs`.
    pub views: HashMap<TabId, EditorView>,
    /// The row of controls under the tab bar, per view that has one — an
    /// install waiting to be started, a fetch that can be stopped. Keyed by the
    /// *view* rather than by the window or the document: a shelf is about the
    /// one thing you are reading, it survives switching tabs and comes back
    /// with it, and it goes when that view does. Empty in the common case,
    /// which is what makes drawing it one lookup a frame.
    pub shelves: HashMap<TabId, shelf::Shelf>,
    /// What is taking time and how far along it is — a folder being copied, a
    /// selection going to the trash. One list for the program: a paste is a
    /// paste whichever window asked for it, and the status line's button in
    /// every window reflects the same work.
    tasks: progress::Tasks,
    /// Which long-running jobs are in flight. One entry per *subject*, which is
    /// the coalescing rule: a second fetch of the syntax definitions into the
    /// same folder, or a second install of LanguageTool, is the same work
    /// twice and the first one is still doing it. Not read off the shelves,
    /// because a tab can be closed while the job it was reporting carries on.
    pub(crate) running_jobs: std::collections::HashSet<shelf::Job>,
    /// What each install under way is of, whatever becomes of its tab.
    installs: HashMap<Language, jobs::Install>,
    next_tab_id: u64,

    /// The shells. Every one of them is the same kind of thing: a window is a
    /// place you are working, not a branch of another window, and closing one
    /// says nothing about the rest.
    windows: Vec<Window>,
    /// The window commands act on: the one being rendered, and between frames
    /// the one the desktop says is focused, so a worker's reply lands where the
    /// user is looking.
    window: WindowId,
    /// Which window the platform's own window — egui's root viewport — is
    /// drawing, and the one place the arrangement here is not symmetric.
    ///
    /// The root cannot be hidden (winit's Wayland backend says so in as many
    /// words) and it cannot be closed without ending the process, so as long
    /// as any window exists it has to be showing one of them. Closing the
    /// window it happens to be showing therefore *promotes* another into it —
    /// see `close_window` — rather than leaving an empty frame on the desktop.
    root: WindowId,
    /// The windows in the order they were last worked in, most recent first.
    ///
    /// What "the last window" means when one closes: where its unsaved tabs
    /// go, and which one the root viewport adopts. Bounded by the windows,
    /// and moved by `FocusWindow`, which the frame loop sends anyway.
    focus_order: Vec<WindowId>,
    next_window_id: u64,
    /// How the editor is set: everything `settings.json` and `editor.json`
    /// say. One answer for the program.
    ///
    /// A preference is a preference — the sidebar's side, the font, the
    /// pointer — and a second window is a second place you are working, not a
    /// second opinion about the editor. What genuinely belongs to one view of
    /// one file (word wrap, the minimap, the gutter) is not here at all: it is
    /// `EditorView::prefs`, where `None` means "whatever this says".
    pub settings: Preferences,
    /// How it is dressed: the geometry from `theme.json` and the interface's
    /// colours from `colors.json`.
    pub theme: Theme,
    /// And what *code* is coloured with, which is a different question and so
    /// a different field: nothing that draws the window can reach it.
    pub scheme: ColorScheme,
    /// What `syntax` has said about each scope stack, so a map that arrives is
    /// coloured by lookup rather than by matching the scheme again.
    stack_colors: crate::user::color_scheme::StackColors,

    /// What the keyboard's modifiers were when this frame's input was read,
    /// set once a pass before anything is drawn or applied. A handful of
    /// commands mean a second thing while a modifier is down — copying a path
    /// absolute rather than relative — and they are reached from a menu, from
    /// the palette and from a chord alike, so the answer cannot come from the
    /// widget that happened to be clicked.
    ///
    /// It is state, not input read at the point of use: nothing below the
    /// frame loop has an `egui::Context`, and a command resolved in `apply` is
    /// resolved after the pass that asked for it.
    modifiers: egui::Modifiers,

    /// What the disk said, shared by every window on purpose: the listings and
    /// the watches are one lazy view of the same disk, and a second copy would
    /// be a second watch on every folder. Which folders a window *shows*, which
    /// of them are open and what is selected is the shape of that window's
    /// sidebar, and lives in `Window.tree`.
    pub tree_cache: crate::state::filetree::TreeCache,
    /// What each server is doing. By project too, because two projects run two
    /// of one, and one failing says nothing about the other.
    pub lsp: HashMap<Key, LspStatus>,
    /// What each said it can do when it started.
    pub able: HashMap<Key, std::sync::Arc<crate::workers::lsp::Abilities>>,
    /// What was found out for the context menu that is up, or was last.
    pub menu: Option<menu::MenuAbout>,
    /// Which project the open files are in, as the disk says it: by path and
    /// language, so a file with another name or read as another language is one
    /// not asked about yet.
    projects: HashMap<(PathBuf, Language), Found>,
    /// Questions about files whose project is still being looked for.
    unasked: Vec<Unasked>,
    /// Servers' questions waiting for the dialog to be free, oldest first,
    /// with their message and answers. A few at most: past
    /// `SERVER_QUESTIONS` the oldest is told no.
    server_questions: std::collections::VecDeque<(ServerQuestion, String, Vec<String>)>,

    /// Every root folder this editor has ever been pointed at, sorted, as it
    /// stands in `folders.json`. Shared by every window: it is a list of places
    /// to work, not a property of a shell. Read from the file and written back
    /// by a worker — never grown here, or two windows would disagree with disk.
    pub folders: Vec<PathBuf>,
    /// What was wrong with it, if anything. Reported like a keymap error
    /// rather than being fatal: a scheme that will not parse leaves the
    /// built-in colours, which is what you need to go and fix it.
    /// What went wrong in the last read of each of the three files that say
    /// how things look. Three lists because they are three files read at three
    /// different moments: a typo in `theme.json` must not disappear because a
    /// scheme was picked afterwards, and fixing the scheme must not clear it
    /// either.
    /// What was wrong with `settings.json` or `editor.json` when they were
    /// last read.
    pub settings_errors: Vec<String>,
    /// Which of the two could not be read at all.
    ///
    /// Not for reporting: it is what `save_settings` leaves alone. A file that would not parse contributed nothing, so the
    /// struct in memory holds the defaults where its answers should be, and
    /// writing that back would take the user's file away — a missing comma
    /// plus one zoom step. The sixth rule, and the one read that can break it.
    settings_unreadable: Vec<PathBuf>,
    /// The same complaints about the other files of answers, by file.
    answers_errors: std::collections::BTreeMap<crate::user::UserFile, Vec<String>>,
    /// The face `settings().font` names, once somebody has read it, and the
    /// name it is the answer for. `None` is *nothing read yet* and leaves the
    /// built-in font alone; `Some((name, None))` is a name nothing answers to,
    /// which is an answer and also leaves it alone.
    ///
    /// It is here rather than read where it is installed because reading it
    /// there is a `stat` and a `read` on the UI thread on the frame the
    /// setting moved — and that name is a text field on the settings page, so
    /// it moves on every keystroke. One in flight at a time, and the frame
    /// asks again when the answer stops being about what the setting says.
    font_faces: Option<(crate::workers::fonts::Wanted, crate::workers::fonts::Faces)>,
    font_inflight: bool,
    /// The fonts `workers::glyphs` found for characters nothing else had, in
    /// the order found: the tail of every font chain, whatever the face.
    glyph_fonts: Vec<egui::epaint::text::FontInsert>,
    pub metrics_errors: Vec<String>,
    pub scheme_errors: Vec<String>,
    /// Bumped whenever any window's colours are rebuilt. Nothing here reads
    /// it: it is how the frame loop knows the frames egui draws for itself
    /// need dressing again, without comparing two themes to find out.
    pub theme_rev: u64,
    /// The revision of the *scheme* code is coloured with, which moves for a
    /// different reason and at different moments than `theme_rev` — picking a
    /// scheme, previewing one, or that file changing on disk. Every window of
    /// highlights carries the revision its colours were resolved under, so
    /// this is what says which of them have to be worked out again.
    pub scheme_rev: u64,
    /// The scheme to put on next, and whether to say so once it is: set
    /// wherever one is asked for, read by `sync_scheme`, one load at a time.
    scheme_wanted: Option<(String, bool)>,
    scheme_loading: bool,
    /// The customization a load in flight writes before it reads, until it
    /// answers: what exit has to write itself if it has not.
    scheme_flushing: Option<(String, crate::user::color_scheme::SchemeFile)>,
    /// The window waiting for a palette whose rows are listed off this thread,
    /// and only while it still is: anything else done with a palette there
    /// meanwhile answers instead.
    list_asked: Option<(palette::Kind, WindowId)>,
    /// One map per surface (`Layer`): the same grammar over the same commands,
    /// each dispatched over the main one while its surface has the keyboard.
    pub keymaps: Keymaps,
    pub menus: Menus,
    /// What the prose checker asks and where — `language-tool.json`, whole. Shared
    /// with the worker as it stands rather than copied field by field: it is
    /// one question ("what does the checker do here?") and it travels with
    /// every check.
    pub language_tool: std::sync::Arc<crate::user::language_tool::LanguageTool>,
    /// What its worker last found: there is none installed to ask.
    language_tool_missing: bool,
    /// Where to go in a file Go To Anything opened, once it is in front.
    goto_after: Option<(Option<PathBuf>, anything::Rest)>,
    /// Everything the status line has said, for the Log tab.
    log: log::Log,
    /// What the language server is asked, and how its answers are shown:
    /// `lsp.json`. Program-wide like the checker's file and not a window's —
    /// it is about the process being talked to, not about a place you are
    /// working. `lsp_settings` rather than `lsp`, which is already the map of
    /// which server is running for which language.
    pub lsp_settings: std::sync::Arc<crate::user::lsp::Lsp>,
    /// Which servers that comes to, for every language. Set with it, by
    /// `set_lsp_settings` alone.
    pub servers: std::sync::Arc<crate::workers::lsp::Registry>,
    /// The argv the Git menu runs: `settings/git.json`. Program-wide for the
    /// same reason as the two above — it is about the tool being run, not
    /// about the window it was run from — and read by `Op::plan`, which is the
    /// one place a run is turned into a command line.
    pub git_settings: std::sync::Arc<crate::user::git::Git>,
    /// What a find-files walk leaves out: `settings/find.json`. Program-wide
    /// like the three above, and read at the moment a walk is dispatched — the
    /// worker takes a copy, so a file edited mid-walk is the next question's
    /// answer rather than this one's.
    pub find_settings: std::sync::Arc<crate::user::find::Find>,
    /// Where servers and tools are downloaded from: `settings/external.json`.
    pub external: std::sync::Arc<crate::user::external::External>,
    /// How a file is laid out on the way to disk, and by what:
    /// `settings/format.json`. Program-wide like the three above — it is about
    /// the tool the *project* is kept with, and every window that has that
    /// file open is looking at the same project.
    pub format_settings: std::sync::Arc<crate::user::format::Format>,
    /// How the last find-files row was left — the mode and whether capitals
    /// counted. The next one comes up that way: somebody who searched
    /// case-sensitively is usually about to do it again, and there is a tab per
    /// search now, so a fresh row every time would be the tabs asking again.
    ///
    /// Not a preference and not in a file: it is what you last did, for as long
    /// as the editor is open. Nothing in `settings.json` says what a search
    /// that has not happened yet should be.
    pub find_mode: shelf::Match,
    pub find_case: bool,
    /// The same, for the *contents* search: how a match was last decided there,
    /// whether the files without one were asked for, and which files it looked
    /// in. Separate answers from `find_case`, because they are separate
    /// questions — a name half remembered is remembered without its capitals,
    /// and a word looked for in code usually has the ones it was typed with.
    pub search_how: needle::Matching,
    pub search_without: bool,
    pub search_reach: shelf::Reach,
    /// Whether it shows the lines around a match.
    pub search_context: bool,
    /// The shelf whose field with the keyboard is to begin a line, in the next frame.
    pub breaks_line: Option<TabId>,
    /// And the same for the search that is about *one file*, and whether a
    /// replacement wears the capitals of what it lands on. Kept for
    /// as long as the editor is open, like the ones above and for the same
    /// reason — a row is opened and closed dozens of times an hour, and one
    /// that forgot how it was last set would be answered by hand each time.
    ///
    /// `preserve_case` is one answer for both rows that can replace: it is
    /// about what a replacement *means*, which does not change between a
    /// buffer and a tree.
    pub buffer_how: needle::Matching,
    pub preserve_case: bool,
    /// What has been searched for, most recent first, without repeats — what
    /// Up in a query box walks back through.
    ///
    /// The editor's, not a window's and not a view's: it is the same list
    /// wherever the next search is typed, which is what somebody pressing Up
    /// is asking for. Bounded by [`MAX_SEARCHES`] and written to
    /// `session.json`, because a history that went at exit would be half a
    /// feature.
    pub searches: Vec<String>,
    /// Which question the next find-files run is. Unique across the editor,
    /// because an answer finds its tab by it and there is a tab per search.
    pub find_generation: u64,
    /// The same for a contents search, and separate for the same reason the
    /// case is: two counters that cannot be confused for each other, each
    /// unique across the editor within its own kind of walk.
    pub search_generation: u64,
    /// Clipboard work for the frame loop: egui owns the clipboard, not us.
    pub clipboard: Vec<ClipboardJob>,
    /// Every syntax the colourer can use, by name, alphabetically. Told to us
    /// by the highlight worker, which is the only thread the definitions live
    /// on; empty until it has read them, which is the first thing it does.
    /// Around two hundred short names, each with the source it came from —
    /// a list to pick from, never walked for anything else.
    pub syntax_names: Vec<crate::syntax::sublime::SyntaxName>,
    /// What identifies the colourer's set (`Syntaxes::identity`), told with
    /// the names. `None` until then, and nothing kept is drawn before it.
    syntaxes_identity: Option<u64>,
    /// The user's definitions are to be read again (`sync_syntaxes`), and
    /// whether the colourer is reading them now.
    syntaxes_due: bool,
    syntaxes_loading: bool,
    user_folders: UserFolders,
    /// The last warnings said of the user's syntaxes, not to say them twice.
    syntax_warnings: Vec<String>,
    /// Colours kept from the last run for files not yet opened in this one;
    /// each is taken, or thrown away, when its file opens.
    saved_highlights: crate::user::highlights::Store,
    pub should_quit: bool,
    /// The system is ending the program, so nobody was asked about what is too
    /// large to be kept: all of it is.
    pub is_ended: bool,
    /// Quitting in order to come straight back: a preference changed that can
    /// only be answered when a window is made.
    ///
    /// The editor exits the ordinary way — the session, the places, the undo
    /// histories and the settings are all written by `on_exit`, so an unsaved
    /// buffer comes back unsaved and the carets come back where they were —
    /// and the last thing the process does is start itself again. Which is why
    /// this is a flag rather than a re-exec at the point the setting changed:
    /// leaving without saving would be losing the user's work to change the
    /// title bar.
    pub should_restart: bool,
    /// Whether `settings.json` has been read yet.
    ///
    /// The first read is the window agreeing with the file it was *built* from
    /// — `main` reads the same file before there is a window — so it is never a
    /// reason to restart. Without this, an editor whose file says
    /// `"window_decorations": true` would restart itself at every start,
    /// forever.
    settings_read: bool,
    /// A window to bring to the front: another process handed us a file one of
    /// our windows already holds, and showing it is no good if the user is
    /// looking at a different window.
    pub should_raise: Option<WindowId>,
    /// A window the user has started dragging by its tab bar. The window
    /// manager moves it; all we can do is say when it began.
    pub should_drag: Option<WindowId>,
    /// A window made of a tab in the air, which the system is to move from here
    /// once there is one.
    #[cfg(any(windows, test))]
    pub should_carry: Option<WindowId>,
    /// The same, for a resize started at one of the window's own edges — which
    /// is how an undecorated window is resized, there being no frame around it
    /// to grab.
    pub should_resize: Option<(WindowId, egui::ResizeDirection)>,
    /// A window to fill the screen with, one to send to the taskbar, and one to
    /// maximize, or to put back.
    ///
    /// None carries the state it is toggling *to*: the window manager also does
    /// this on its own — a double-clicked title bar, a keyboard shortcut, a
    /// tiling rule — so a copy of it kept here would be wrong the moment the
    /// user did it any other way. The frame loop reads the answer from the
    /// viewport, which is the window manager's own, and flips that.
    pub should_fullscreen: Option<WindowId>,
    pub should_minimize: Option<WindowId>,
    pub should_maximize: Option<WindowId>,
    /// A window that has just been promoted into the root viewport, and the
    /// shape it is owed.
    ///
    /// The root's window is the one winit made at startup, and it cannot be
    /// hidden: when the window drawn in it closes, another is drawn in it
    /// instead (`close_window`) — in a frame that is still the *closed*
    /// window's size and place. Without this the survivor would be resized by
    /// the closing of a window next to it, which is the one thing a window is
    /// never allowed to do to another: it is a maximized window closing and
    /// leaving the one behind it maximized.
    pub should_place: Option<Placing>,

    /// Where the editor was in every file it has been in lately, read once at
    /// start and written once on the way out. `Window::closed` is a list of
    /// *tabs* and answers "undo that"; this is a map of *files* and answers
    /// "put me back where I was", which is why it is a cache with a ceiling
    /// rather than a stack of thirty-two.
    places: crate::user::places::Places,
    /// Reads already dispatched, and every window waiting on each — a read is
    /// slow enough that the focus can move while it is in flight, so a file
    /// opens where it was asked for rather than wherever the user drifted to,
    /// and two windows asking at once both get a view instead of the second
    /// silently taking the first one's.
    opening: HashMap<PathBuf, Vec<WindowId>>,
    /// Files a tab of results asked to open, in a view no tab shows, so its
    /// excerpts of them can be edited. Read and claimed like any other open;
    /// emptied as each lands or is given up.
    linking: HashSet<PathBuf>,
    /// Names whose file moved while it was being opened: it was asked for again
    /// under the new one, and what is said of these is dropped.
    left: HashSet<PathBuf>,
    /// Folders a branch has been asked about and not yet answered for. One
    /// question per folder in flight, however many files in it opened at once
    /// — and the answer clears it, so saving or moving asks again rather than
    /// leaving the status line reporting a branch that has been left since.
    git_asks: HashSet<PathBuf>,
    /// A jump requested before its file finished loading: path, line, column
    /// and whether that column counts UTF-16 units rather than characters.
    pending_goto: Vec<(PathBuf, usize, usize, bool)>,
    /// Those waiting for the files they had opened here to be closed.
    held: Vec<Awaited>,
    /// The desktop's leave to come forward, for the window to raise.
    pub activation: Option<String>,
    /// The files a language server sent somebody to, each with the root of the
    /// one that did: see [`root_of`](Self::root_of). Kept past the tab, so that
    /// a file gone back to is still that server's.
    senders: HashMap<PathBuf, PathBuf>,
    /// The code actions last listed. The server keeps one list as well.
    offered: Vec<Offered>,
    /// What the servers said about the word last hovered.
    heard: Option<Heard>,
    /// What servers complain about in files they were not told of, whose the
    /// complaint is and all of it. Bounded by what they say.
    elsewhere: HashMap<PathBuf, HashMap<Key, Vec<document::Diagnostic>>>,
    /// The projects somebody had looked through for problems, and whether that
    /// is still going on. What is known of their files is from then.
    checked: HashMap<crate::workers::lsp::Key, bool>,
    /// Files the user moved, and what the servers want changed because of it.
    moves: Vec<Moves>,
    /// Counts the times a server's hints and colours may have changed with no
    /// edit here: a view asks again when it moves.
    pub decoration_epoch: u64,
    /// The buffer state captured at the moment a save was dispatched — what
    /// the file will hold when the write lands, named so that undoing back to
    /// it later reads as clean. See `Document::saved`.
    ///
    /// By the number the write went out under, not by path: two saves of one
    /// file are in flight at once, and each reply is about its own text.
    saving: HashMap<u64, Saving>,
    /// Saves waiting on the colourer, which says what is in a string.
    trimming: HashMap<DocId, Trimming>,
    next_save: u64,
    /// The unsaved work last handed to the journal, by what it was.
    journal: Journal,
    /// Something let go of outside its window, waiting to find out which window
    /// it was let go over. At most one — a pointer drops one thing at a time.
    pending_drop: Option<PendingDrop>,
    /// A tab currently being carried outside its window. At most one — a
    /// pointer carries one thing at a time — and it lasts exactly as long as
    /// the button is down.
    carrying: Option<Carried>,
    /// Unsaved text a session is bringing back, by the path it belongs to,
    /// waiting for that path to be claimed. Emptied by the claim either way:
    /// a file another window turned out to hold is a file we do not put text
    /// into. Bounded by the tabs one session had open.
    restoring: HashMap<PathBuf, Unsaved>,
    /// The encoding a session's file is to be read in, by path, until it is.
    encodings_wanted: HashMap<PathBuf, encoding::Wanted>,
    /// What a project says of a file on its way in, by path, until it is.
    configs_wanted: HashMap<PathBuf, crate::user::editor_config::EditorConfig>,
    /// And the syntax and indentation chosen for it by hand.
    choices_wanted: HashMap<PathBuf, (Option<String>, crate::user::settings::SyntaxIndent)>,
    /// The scroll and carets a tab is coming back to, by the window and the path
    /// it belongs to, waiting for that path to become a view there. Filled by the session and
    /// by "reopen closed tab", and emptied by the view being made either way —
    /// a file another window turned out to hold is not one we place a caret
    /// in. Bounded by the tabs one session had open.
    reopening: HashMap<(WindowId, PathBuf), Reopening>,
    /// Views whose tab goes as soon as the file under it is on disk: what
    /// answering "Save" to a modified tab's closing question means. Bounded by
    /// the tabs that are open, and emptied by the save's reply either way — a
    /// write that failed must not close the tab later, on the back of some
    /// other write to the same file.
    close_after_save: HashMap<PathBuf, Vec<TabId>>,
    /// Language-server queries waiting for an answer, by request id, with the
    /// document and version they were asked about. A reply whose document has
    /// moved on since is dropped — the same rule the derived layer lives by.
    asks: HashMap<u64, PendingAsk>,
    /// The words being chased to a position, by the id of the question in
    /// flight about them — the filesystem's half, which is not a language
    /// server query and so is not in `asks`. Bounded the same way: only the
    /// newest few can still be about a popup that is up.
    chases: HashMap<u64, Chase>,
    next_ask: u64,
    /// Documents being laid out by a formatter of the project's, by request
    /// id. At most one per document — a second Ctrl+S while one is in flight
    /// is the same save, not another one — and a reply about a version that
    /// has moved on is dropped, exactly as a server's answer is.
    formats: HashMap<u64, PendingFormat>,
    /// Formatters this session has already complained about not finding. A
    /// project configured for a tool nobody installed would otherwise say so
    /// on every save, which is the status line reporting on Ctrl+S.
    format_complaints: std::collections::HashSet<String>,
    /// What each of the editor's own files held when the editor last wrote or
    /// read it. The watcher is about to report those writes, and this is how
    /// they are recognised: by what is in the file, not by how long ago it was.
    ///
    /// A clock cannot answer this. Two seconds was both too short — a busy
    /// machine or a network mount delivers the notification late, and the
    /// editor reads its own answer back over the top of the user's — and too
    /// long, since a hand edit landing inside the window was swallowed as if
    /// it had been ours. Bounded by the files the editor writes, which is a
    /// handful.
    user_marks: HashMap<PathBuf, u64>,
    /// What the two preference files said when they were last read — or last
    /// written.
    ///
    /// Not the live answer to anything: that is `settings`, above. This is the
    /// baseline a frame compares against to notice that a chord or a menu has
    /// moved a preference and the file is now out of step with it (see
    /// `sync_settings`), and it moves to what was *read* as well as to what
    /// was written, so a hand-edited file is never rewritten in our own format
    /// a moment after the user saved it.
    settings_known: Settings,
    /// Which documents the colourer was last told are on screen, and where.
    /// The worker's copy, kept to notice when [`AppState::shown`] moves away
    /// from it (`sync_showing`).
    shown_told: HashMap<DocId, crate::workers::highlight::Priority>,
    /// What the colourer was last told to keep ready (`sync_warm`).
    warm_told: Vec<String>,
    /// When the preferences last moved away from that, if they have.
    settings_touched: Option<std::time::Instant>,
    /// The same for `theme.json`. Geometry is not usually something the editor
    /// changes — a padding is typed into the file and that is that — but three
    /// of the numbers in it are dragged: the sidebar's width, the minimap's,
    /// and the ceiling a popup may be pulled out to. So the file has to be
    /// kept saying what the editor is actually doing (the sixth rule).
    metrics_known: crate::user::theme::Metrics,
    /// When the geometry last moved away from that, if it has.
    metrics_touched: Option<std::time::Instant>,
    /// The files the settings window edits that nothing else in the editor
    /// writes on a stream, `lsp.json` and `git.json` among them. A set rather than a `known` copy of each,
    /// because the only thing that moves them is the settings window and it
    /// says so as it does it — and one clock for them all, since a drag is in
    /// one of them at a time.
    user_files_touched: std::collections::BTreeSet<crate::user::UserFile>,
    user_files_at: Option<std::time::Instant>,
    /// Reads of the user's files out on a worker, one per file
    /// (`reload_user_file`).
    user_reads: std::collections::BTreeMap<crate::user::UserFile, UserReading>,
    /// "Reload Settings" was asked: once every read is in, say what came of it,
    /// or what the asker wants said instead.
    reload_asked: Option<Option<String>>,
    colors_known: [crate::user::colors::Colors; Shade::ALL.len()],
    colors_touched: [Option<std::time::Instant>; Shade::ALL.len()],
    /// The virtual desktop the user is looking at, where the system says.
    desktop_shown: Option<session::Desktop>,
    /// What the desktop last said of its own light mode.
    system_is_light: Option<bool>,
    /// How much larger than usual the desktop has text drawn.
    system_text_scale: f32,
    /// What the system has replaced as it is typed. None but on a Mac.
    text_replacements: Vec<(String, String)>,
    /// The application's icon and the plate colour it was drawn on; `None`
    /// until the first one is drawn (`sync_icon`).
    icon: Option<(egui::Color32, std::sync::Arc<egui::IconData>)>,
    icon_drawing: bool,
    /// Files that changed on disk while the buffer held unsaved work, until
    /// the user says what to do. Asked by `ask_about_disk` once the file is the
    /// one in front, and nothing is written over them before that.
    conflicts: HashSet<PathBuf>,
    /// What was cut and is waiting to be pasted, sorted, so the rows it is
    /// about can be drawn as what they are: on their way somewhere else.
    ///
    /// Not per window — the clipboard is the desktop's, one of it — and not the
    /// clipboard's own memory either: the desktop holds the paths, and asking
    /// it what it is holding is a round trip through another process for
    /// something the sidebar wants for every visible row of every frame. This
    /// is what *this editor* last cut, which is the only cut it can dim rows
    /// for anyway; a cut made in a file manager is not ours to know about.
    ///
    /// Emptied when the cut is spent (pasted), when a copy replaces it, and
    /// when the files it names move — a path that has gone somewhere else is
    /// not still on its way there.
    cut: Vec<PathBuf>,
    /// The parts of the last text copied from a view, for when it is pasted. Not
    /// for one selection by itself, which its text says all about.
    copied: Option<Copied>,
    /// The view whose *next* paste was asked for by name, and which of the two
    /// it asked for: Paste And Indent, or Paste Plain, waiting for the
    /// clipboard to answer. Ctrl+V leaves nothing here and follows
    /// `paste_indents`.
    ///
    /// A note left behind rather than an argument carried along, because the
    /// text takes a road the command cannot travel: the clipboard is read by
    /// egui, at least a frame later, and what comes back is a paste event like
    /// any other. Spent by the next edit into that view *whatever it is* — the
    /// paste it was left for, or a keystroke that arrived instead because the
    /// clipboard turned out to be empty — so it cannot sit here and quietly
    /// reindent a paste somebody makes later.
    paste_indent: Option<(TabId, bool)>,
    /// What each watch scope last asked the fs worker for, so a resync that
    /// changes nothing costs one comparison instead of a message and a diff.
    watching: HashMap<WatchScope, (Vec<PathBuf>, Vec<PathBuf>)>,
    /// The files open are not those `watching` was told of: looked at once a
    /// frame, since a replace over a tree opens thousands in one.
    doc_watches_due: bool,
    /// The undo histories of files no document holds: the ones kept from last
    /// time, once somebody has asked for them, and the ones of tabs closed in
    /// this session.
    ///
    /// Entries leave it as they are claimed, so a history is never handed to
    /// two buffers, and it is bounded where they are made rather than only
    /// where they are written.
    undo_store: crate::user::undo::Store,
    /// What moved while `undo.bin` was not read: it has the old names.
    undo_moves: Vec<(PathBuf, PathBuf)>,
    /// Whether the file has been read into it. A session where nobody presses
    /// Ctrl+Z never opens it, so an empty store is not the same as "there is
    /// nothing kept" — this is what says which.
    undo_read: bool,
    /// Whether the read has been asked for. One in-flight job for the whole
    /// program, and one for the whole run: there is one file.
    undo_asked: bool,
    /// The undos waiting on that read, so the keystroke that asked is the
    /// keystroke that happens when it lands.
    ///
    /// One per view, in the order they were pressed: an impatient second press
    /// in the same tab is the same request and not a queue, but a press in
    /// *another* tab is another request, about another file, and dropping it
    /// is a keystroke that did nothing. Bounded by the tabs, which is what
    /// bounds anything per view.
    undo_pending: Vec<(TabId, bool)>,
    /// How deep `apply` currently is in itself. An action that resolves into
    /// others must record one jump, not one per step, so only the outermost
    /// call compares where the caret was against where it ended up.
    applying: u32,
    /// The name the pointer is resting on, and whether the disk has one. One
    /// slot, because there is one pointer: a name is a link only if it is
    /// really a file, and that is a question this thread may not answer.
    pub link_probe: Option<LinkProbe>,
    /// The views whose names are being looked for: one question each.
    asking_names: std::collections::HashSet<TabId>,
    /// How often files have come or gone, as far as anybody said.
    files_moved: u64,

    /// Git work in flight, by the request id it went out under: what was run
    /// and where its answer belongs, or which operation is waiting on a branch
    /// to be picked.
    ///
    /// Bounded by what is running, and identical runs are coalesced rather
    /// than queued — holding F5 down on a `status` tab is one `git status`
    /// after another, never a backlog of them. An entry leaves as its reply
    /// arrives, either way.
    git_jobs: HashMap<u64, GitJob>,
    next_git: u64,
    /// Runs waiting for a repository to be free.
    ///
    /// Git takes a lock on the index to write, so a commit dispatched while a
    /// pull is going does not queue behind it — it fails on `index.lock`, in a
    /// way that reads like the editor's fault. So writes to one repository go
    /// one at a time and the rest wait here, in the order they were asked for.
    /// Reads never wait and are never waited on: they are run with
    /// `GIT_OPTIONAL_LOCKS=0` and take no lock at all.
    ///
    /// Bounded by what the user has asked for and not yet seen finish.
    git_queue: Vec<GitPending>,
}

/// One thing asked of git, waiting on its answer.
///
/// Both carry the window that asked: a subprocess is slow enough that the user
/// can be looking somewhere else by the time it answers, and the tab it opens
/// or the list it puts up belongs where the question was asked, not wherever
/// the focus has drifted to since.
enum GitJob {
    /// A plan that is running.
    ///
    /// `doc` is the buffer its output is going into: made when the run is
    /// dispatched for anything that will be read, so the tab is there with the
    /// command line at the top of it while the command is still running.
    /// `None` for the ones that report to the status line — nobody wants a tab
    /// for `git add` — and what those print is kept in `text` until the end,
    /// when it turns out to be a line or a report.
    Run {
        run: Box<crate::git::Run>,
        doc: Option<DocId>,
        window: WindowId,
        text: String,
        /// The one way in from the UI thread: an atomic it stores into, which
        /// the worker notices within a tick. Never a lock — the rule about not
        /// blocking the frame has no exception for "only briefly".
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        task: progress::Reporter,
        /// The commit-message buffer this run was saved from, if it was. It
        /// goes when the commit lands, and stays — with what was written still
        /// in it — when it does not.
        from: Option<DocId>,
        /// Whether its tab comes to the front when the answer lands: not for
        /// one the session brought back, which would take the tab that was active.
        focus: bool,
    },
    /// A branch list on its way, and the operation that will be finished by
    /// whichever branch is picked out of it.
    Branches {
        op: crate::git::Op,
        paths: Vec<PathBuf>,
        window: WindowId,
        task: progress::Reporter,
    },
}

/// A run that has been asked for and is waiting for the repository it is about
/// to be free — everything `git_dispatch` was given, kept until it can go.
struct GitPending {
    req: u64,
    task: progress::Reporter,
    run: crate::git::Run,
    doc: Option<DocId>,
    from: Option<DocId>,
    window: WindowId,
}

/// How much output goes on the status line before it becomes a tab instead.
/// A line is a line; four paragraphs of merge conflict is something to read,
/// and the line would show the first sixty characters of it.
const GIT_STATUS_MAX: usize = 250;

/// Searches remembered for the Up key in a query box.
///
/// A list somebody walks one key at a time, so it is short on purpose: past a
/// few dozen, getting back to a question is quicker to retype than to walk to,
/// and the list is written to `session.json`, which is not a log book.
const MAX_SEARCHES: usize = 50;

/// One name the pointer stopped on, the run of text it was written across, and
/// the answer — `None` while the worker still has the question. Carries the
/// version it was read at, so an answer about text that has since been edited
/// is thrown away rather than underlining the wrong run.
#[derive(Clone, Debug)]
pub struct LinkProbe {
    pub view: TabId,
    pub start: usize,
    pub end: usize,
    pub version: u64,
    pub found: Option<bool>,
}

impl LinkProbe {
    /// Whether this is the answer to a run being drawn now.
    pub fn about(&self, view: TabId, start: usize, end: usize, version: u64) -> bool {
        (self.view, self.start, self.end, self.version) == (view, start, end, version)
    }
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            docs: SlotMap::with_key(),
            views: HashMap::new(),
            shelves: HashMap::new(),
            tasks: progress::Tasks::default(),
            running_jobs: std::collections::HashSet::new(),
            installs: HashMap::new(),
            next_tab_id: 1,
            windows: vec![Window::new(WindowId(1))],
            window: WindowId(1),
            root: WindowId(1),
            focus_order: vec![WindowId(1)],
            next_window_id: 2,
            modifiers: egui::Modifiers::NONE,
            tree_cache: Default::default(),
            lsp: HashMap::new(),
            folders: Vec::new(),
            settings_errors: Vec::new(),
            settings_unreadable: Vec::new(),
            answers_errors: Default::default(),
            font_faces: None,
            font_inflight: false,
            glyph_fonts: Vec::new(),
            metrics_errors: Vec::new(),
            scheme_errors: Vec::new(),
            theme_rev: 0,
            scheme_rev: 0,
            scheme_wanted: None,
            scheme_loading: false,
            scheme_flushing: None,
            list_asked: None,
            keymaps: Keymaps::default(),
            menus: Menus::default(),
            language_tool: std::sync::Arc::new(crate::user::language_tool::LanguageTool::default()),
            language_tool_missing: false,
            log: log::Log::default(),
            goto_after: None,
            lsp_settings: std::sync::Arc::new(crate::user::lsp::Lsp::default()),
            servers: std::sync::Arc::default(),
            git_settings: std::sync::Arc::new(crate::user::git::Git::default()),
            find_settings: std::sync::Arc::new(crate::user::find::Find::default()),
            external: Default::default(),
            format_settings: std::sync::Arc::new(crate::user::format::Format::default()),
            find_mode: shelf::Match::Plain,
            find_case: false,
            search_how: needle::Matching::default(),
            search_without: false,
            search_reach: shelf::Reach::default(),
            search_context: true,
            breaks_line: None,
            buffer_how: needle::Matching::default(),
            preserve_case: false,
            searches: Vec::new(),
            find_generation: 0,
            search_generation: 0,
            clipboard: Vec::new(),
            syntax_names: Vec::new(),
            syntaxes_identity: None,
            syntaxes_due: false,
            syntaxes_loading: false,
            user_folders: UserFolders { root: crate::user::dir(), found: None, links: HashMap::new(), moved: Default::default() },
            syntax_warnings: Vec::new(),
            saved_highlights: crate::user::highlights::Store::default(),
            should_quit: false,
            is_ended: false,
            should_restart: false,
            settings_read: false,
            should_raise: None,
            should_drag: None,
            #[cfg(any(windows, test))]
            should_carry: None,
            should_resize: None,
            should_fullscreen: None,
            should_minimize: None,
            should_maximize: None,
            should_place: None,
            places: crate::user::places::Places::default(),
            opening: HashMap::new(),
            linking: HashSet::new(),
            left: HashSet::new(),
            git_asks: HashSet::new(),
            pending_goto: Vec::new(),
            held: Vec::new(),
            activation: None,
            senders: HashMap::new(),
            projects: HashMap::new(),
            unasked: Vec::new(),
            offered: Vec::new(),
            heard: None,
            elsewhere: HashMap::new(),
            checked: HashMap::new(),
            moves: Vec::new(),
            decoration_epoch: 0,
            saving: HashMap::new(),
            trimming: HashMap::new(),
            next_save: 0,
            journal: Journal::default(),
            restoring: HashMap::new(),
            encodings_wanted: HashMap::new(),
            configs_wanted: HashMap::new(),
            choices_wanted: HashMap::new(),
            reopening: HashMap::new(),
            pending_drop: None,
            carrying: None,
            close_after_save: HashMap::new(),
            able: HashMap::new(),
            menu: None,
            server_questions: std::collections::VecDeque::new(),
            asks: HashMap::new(),
            chases: HashMap::new(),
            next_ask: 1,
            formats: HashMap::new(),
            format_complaints: std::collections::HashSet::new(),
            user_marks: HashMap::new(),
            settings: Preferences::default(),
            settings_known: Settings::default(),
            shown_told: HashMap::new(),
            warm_told: Vec::new(),
            theme: Theme::default(),
            scheme: ColorScheme::default(),
            stack_colors: Default::default(),
            settings_touched: None,
            metrics_known: crate::user::theme::Metrics::default(),
            metrics_touched: None,
            user_files_touched: std::collections::BTreeSet::new(),
            user_files_at: None,
            user_reads: std::collections::BTreeMap::new(),
            reload_asked: None,
            colors_known: Shade::ALL.map(crate::user::colors::Colors::built_in),
            colors_touched: Default::default(),
            desktop_shown: None,
            system_is_light: None,
            system_text_scale: 1.0,
            text_replacements: Vec::new(),
            icon: None,
            icon_drawing: false,
            conflicts: HashSet::new(),
            cut: Vec::new(),
            copied: None,
            paste_indent: None,
            watching: HashMap::new(),
            doc_watches_due: false,
            undo_store: crate::user::undo::Store::default(),
            undo_moves: Vec::new(),
            undo_read: false,
            undo_asked: false,
            undo_pending: Vec::new(),
            applying: 0,
            link_probe: None,
            asking_names: std::collections::HashSet::new(),
            files_moved: 0,
            git_jobs: HashMap::new(),
            next_git: 1,
            git_queue: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Read-only accessors. Everything the render pass needs, and nothing it can
// use to mutate.
// ---------------------------------------------------------------------------

/// A server as the log calls it: two projects have two of one kind.
fn in_project(name: &str, by: &Key) -> String {
    match &by.1 {
        Some(root) => format!("{name} in {}", root.display()),
        None => name.to_string(),
    }
}

impl AppState {
    /// What a server is called: the one that runs, or the first to be tried.
    fn name_of<'a>(&'a self, by: &'a Key) -> &'a str {
        self.lsp.get(by).and_then(LspStatus::name).unwrap_or_else(|| self.servers.best(by))
    }

    /// What the prose checker says about a character of a view, if anything.
    /// What every one of the spelling commands resolves against, and what the
    /// editor's menu asks before it offers a suggestion.
    pub fn correction(
        &self,
        view: TabId,
        at: usize,
    ) -> Option<&crate::state::document::Correction> {
        let doc = self.views.get(&view)?.doc;
        self.docs.get(doc)?.correction_at(at)
    }

    /// The colour written at a character of a view, if any: what the swatch
    /// under the pointer is, and what the picker would edit. `fresh` asks for
    /// an answer good enough to *write* through — see
    /// [`crate::state::document::Document::color_at`].
    pub fn color(
        &self,
        view: TabId,
        at: usize,
        fresh: bool,
    ) -> Option<document::Swatch> {
        let doc = self.views.get(&view)?.doc;
        self.docs.get(doc)?.color_at(at, fresh)
    }

    /// The window being rendered, or — between frames — the focused one.
    /// Everything that says "the tab bar", "the sidebar", "the status line"
    /// means this window's, and nothing reaches into another window's shell.
    pub fn win(&self) -> &Window {
        self.win_by(self.window)
            .unwrap_or_else(|| &self.windows[0])
    }

    /// The editor's preferences. *The* way to read a setting.
    ///
    /// What a *view* draws is not in here — see `EditorView::prefs`, which
    /// answers for one view of one file and falls back to this when that view
    /// has said nothing.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The settings a file of this syntax goes by: every one with a document in
    /// hand is read here (`by_syntax`).
    pub fn settings_for(&self, syntax: Option<&str>) -> &Settings {
        self.settings.of(syntax)
    }

    /// The same, for the file in this view.
    pub fn settings_in(&self, view: TabId) -> &Settings {
        self.settings_for(self.doc_of(view).and_then(|doc| doc.syntax.as_deref()))
    }

    /// Whether this file indents with tabs: what the file itself said or the
    /// user chose, and else what the settings of its syntax say.
    ///
    /// The one place the two meet, so nothing else has to know there are two.
    pub fn indent_tabs(&self, doc: &Document) -> bool {
        self.indent_said(doc)
            .tabs
            .unwrap_or_else(|| self.settings_for(doc.syntax.as_deref()).indent_with_tabs)
    }

    /// How wide a tab is drawn in this document, and how many spaces one step in
    /// is: what the file itself said or the user chose, and else what the
    /// settings of its syntax say.
    pub fn tab_width(&self, doc: &Document) -> usize {
        self.indent_said(doc).width.unwrap_or_else(|| self.settings_for(doc.syntax.as_deref()).tab_width)
    }

    /// The colours the editor draws with.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// What *code* is coloured with. A separate answer from the theme on
    /// purpose: the two are different questions, and a widget drawing the
    /// window cannot reach this one.
    pub fn scheme(&self) -> &ColorScheme {
        &self.scheme
    }

    /// The geometry the interface lays itself out with: `theme.json`, plus
    /// the three numbers a drag can change.
    pub fn metrics(&self) -> &crate::user::theme::Metrics {
        &self.theme.metrics
    }

    /// The size of any text the editor draws that is not about a document: a
    /// tab, a row in the sidebar, the status line, a menu, a dialog, a popup's
    /// title bar. One number, so there is nowhere for a widget to invent a size
    /// of its own.
    ///
    /// It is the *application's* size and belongs to `zoom`, which egui applies
    /// to every point on the screen. The code's `font_size` is not in it: a
    /// wheel gesture over the document is about the text being read, and the
    /// window around it staying still is the point of the gesture.
    ///
    /// Not `Derived`: it is a float read out of this window's metrics.
    pub fn ui_font_size(&self) -> f32 {
        self.metrics().ui_font_size.max(1.0)
    }

    /// The size of text drawn *about* the code — the prose checker's complaint
    /// under a squiggle. The one size that follows the editor's own font, at a
    /// fraction of it, because it is read in the same glance as the word it is
    /// about; see `Metrics::note_font_scale`.
    pub fn note_font_size(&self) -> f32 {
        (self.settings().font_size * self.metrics().note_font_scale).max(1.0)
    }

    fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    fn metrics_mut(&mut self) -> &mut crate::user::theme::Metrics {
        &mut self.theme.metrics
    }

    /// How a scroll position is rounded before it is kept.
    ///
    /// A text editor scrolls by rows: parked on a fraction of one, every row
    /// on screen is half a pixel off the grid the glyphs were hinted for.
    /// Smooth scrolling is the exception that has to land between rows — that
    /// is what the glide *is* — so it is the one case where the fraction is
    /// kept.
    fn whole_rows(&self) -> fn(f32) -> f32 {
        match self.settings().smooth_scrolling {
            true => |v: f32| v,
            false => f32::round,
        }
    }

    fn win_mut(&mut self) -> &mut Window {
        let id = self.window;
        match self.windows.iter().position(|w| w.id == id) {
            Some(index) => &mut self.windows[index],
            None => &mut self.windows[0],
        }
    }

    /// This window's tree: which folders it shows and what is open in them.
    /// The listings behind them are `tree_cache`, which every window shares.
    pub fn tree(&self) -> &FileTree {
        &self.win().tree
    }

    fn tree_mut(&mut self) -> &mut FileTree {
        &mut self.win_mut().tree
    }

    /// Apply a click to this window's selection. Here rather than straight on
    /// the tree because a shift-click measures its run in *rows*, and the rows
    /// come from the shared listings — two fields of `self`, which only a
    /// method on `self` can hand to each other.
    fn select_path(&mut self, root: Option<PathBuf>, path: PathBuf, mode: SelectMode) {
        let id = self.window;
        let index = self.windows.iter().position(|w| w.id == id).unwrap_or(0);
        let Some(place) = self.windows[index].tree.place_in(root.as_deref(), &path) else {
            return;
        };
        self.windows[index]
            .tree
            .select(place, mode, &self.tree_cache);
    }

    /// Where a keyboard gesture in the tree starts from: the cursor, else the
    /// row the last click left the anchor on, else the top of the list. So the
    /// first arrow key after the sidebar is focused with nothing ever pointed
    /// at lands on the first root rather than doing nothing.
    fn tree_cursor(&self) -> Option<Place> {
        self.tree_cursor_placed().or_else(|| self.tree().first_row())
    }

    /// The same without the fallback: where the keyboard *is*, as opposed to
    /// where it would start. An arrow key with nothing pointed at yet lands on
    /// the first row rather than on the second, and that is the difference.
    fn tree_cursor_placed(&self) -> Option<Place> {
        self.tree().cursor().or_else(|| self.tree().anchor()).cloned()
    }

    /// Move the keyboard to a row and click it, and ask the panel to keep it in
    /// view. The scroll is a standing request rather than something worked out
    /// here: where a row is on screen is the panel's to know.
    fn select_place(&mut self, place: Place, mode: SelectMode) {
        let id = self.window;
        let index = self.windows.iter().position(|w| w.id == id).unwrap_or(0);
        self.windows[index]
            .tree
            .select(place.clone(), mode, &self.tree_cache);
        self.windows[index]
            .tree
            .ask_for(crate::state::filetree::Ask::Show, place.path);
    }

    pub fn win_by(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    fn win_by_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    /// Which window a view is in. A worker's reply names a view, and the popup
    /// or the scroll it causes belongs to the window that view is showing in,
    /// not to whichever window happens to be focused when the reply lands.
    pub fn window_of_view(&self, view: TabId) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|w| {
                w.tabs.iter().any(|t| t.id == view) || w.popups.iter().any(|p| p.id == view) || w.has_page(view)
            })
            .map(|w| w.id)
    }

    /// The window to put a question about this document in: the one the user is
    /// in when it is showing the file, else any window that is.
    ///
    /// A dialog and a status line belong to a window, and a document does not —
    /// it can be open in two of them, or in one the user is not looking at. A
    /// question about work that would be lost has to appear where that work is,
    /// or it is a modal in front of a window that has nothing to do with it,
    /// answering for a buffer somewhere else.
    fn window_showing(&self, doc: DocId) -> Option<WindowId> {
        let shows = |win: &Window| {
            let ids = win.tabs.iter().map(|tab| tab.id).chain(win.popups.iter().map(|p| p.id));
            ids.filter_map(|id| self.views.get(&id)).any(|view| view.doc == doc)
        };
        if self.win_by(self.window).is_some_and(shows) {
            return Some(self.window);
        }
        self.windows.iter().find(|win| shows(win)).map(|win| win.id)
    }

    /// The window a server's word is about: one showing a file it has, the one
    /// the user is in before any other, else the one they are in or came from.
    fn window_of_server(&self, by: &crate::workers::lsp::Key) -> WindowId {
        let of_server = |id: &WindowId| {
            self.win_by(*id).is_some_and(|win| {
                let mut docs = win.tabs.iter().filter_map(|tab| self.doc_of(tab.id));
                docs.any(|doc| doc.is_served_by(by))
            })
        };
        std::iter::once(self.window)
            .chain(self.focus_order.iter().copied())
            .chain(self.windows.iter().map(|win| win.id))
            .find(of_server)
            .or_else(|| self.work_window().filter(|_| self.win().settings.is_some()))
            .unwrap_or(self.window)
    }

    /// Whether this window's sidebar is shown.
    pub fn sidebar_visible(&self) -> bool {
        self.win().sidebar.visible.unwrap_or(self.settings().sidebar_visible)
    }

    /// How wide it is.
    pub fn sidebar_width(&self) -> f32 {
        let range = crate::user::theme::SIDEBAR_WIDTH;
        self.win().sidebar.width.unwrap_or(self.metrics().sidebar_width).clamp(range.min, range.max)
    }

    fn set_sidebar_visible(&mut self, visible: bool) {
        self.win_mut().sidebar.visible = session::opinion(visible, self.settings().sidebar_visible);
    }

    fn show_sidebar(&mut self) {
        self.set_sidebar_visible(true);
    }

    /// The status line is a window's, so a message about what just happened
    /// appears in the window it happened in.
    pub fn set_status(&mut self, status: impl Into<String>) {
        let status = status.into();
        self.write_log(&status, None);
        self.win_mut().status = status;
    }

    /// `took` is for what ends a task.
    fn write_log(&mut self, said: &str, took: Option<std::time::Duration>) {
        crate::logfile::said(said, took);
        self.show_in_log(said, took);
    }

    /// In the Log tab alone.
    fn show_in_log(&mut self, said: &str, took: Option<std::time::Duration>) {
        if let Some(line) = self.log.push(said, took, jiff::Timestamp::now()) {
            self.add_to_log_tab(&line);
        }
    }

    /// Each into the log and how many on the status line, when they are not
    /// those already said: any change in the folder loads all of it again.
    fn say_syntax_warnings(&mut self, warnings: Vec<String>) {
        if warnings == self.syntax_warnings {
            return;
        }
        for warning in &warnings {
            self.write_log(warning, None);
        }
        self.set_status(match warnings.as_slice() {
            [] => "your syntaxes load without a warning".to_string(),
            [one] => one.clone(),
            several => format!("{} warnings in your syntaxes: Open Log has them", several.len()),
        });
        self.syntax_warnings = warnings;
    }

    /// A line at the top of the Log tab, if one is open, and the oldest off it
    /// once it holds as many as the log keeps. Not an edit: nobody's undo.
    fn add_to_log_tab(&mut self, line: &str) {
        let Some(id) = self.log.doc else { return };
        let Some(document) = self.docs.get_mut(id) else { return };
        let line = format!("{line}\n");
        document.text.insert(0, &line);
        document.dirty.edited(0, 0, 1);
        if document.text.len_lines() > log::KEPT + 1 {
            let oldest = document.text.line_to_char(log::KEPT);
            document.text.remove(oldest..);
            document.dirty.edited(log::KEPT, 1, 0);
        }
        document.version += 1;
        let (added, len) = (line.chars().count() as isize, document.len_chars());
        for view in self.views.values_mut().filter(|view| view.doc == id) {
            // A caret at the top stays there; any other stays on its own line.
            let moved = |caret: &Caret| match caret.range() == (0, 0) {
                true => *caret,
                false => caret.shifted(added).clamped(len),
            };
            view.set_carets(view.carets().iter().map(moved).collect());
            // So does what is being read further down.
            if view.scroll_y > 0.0 || view.scroll_row > 0 {
                view.scroll_y += 1.0;
            }
        }
    }

    /// Grow every caret's selection to the next unit that holds it, of the ones
    /// read off the text and the ones the server parsed.
    ///
    /// The server is asked once for a whole walk outwards, at its first step,
    /// and every step after that is worked out here.
    fn expand_selection(&mut self, view: TabId, w: &Workers) {
        /// Past this many carets the answer is more than it is worth.
        const ASKED: usize = 64;
        let Some(v) = self.views.get(&view) else { return };
        let Some(doc) = self.docs.get(v.doc) else { return };
        let walking = v.grown.last().is_some_and(|(_, left)| left == v.carets())
            && v.holding.as_ref().is_some_and(|(version, _)| *version == doc.version);
        if !walking && v.carets().len() <= ASKED && self.able_of(doc).is_some_and(|able| able.widen) {
            // Pressed again before it answered: this one does not wait, and the
            // press that did is made good.
            let waiting = self.asks.iter().find(|(_, ask)| ask.kind == Ask::Widen && ask.view == view).map(|(id, _)| *id);
            let Some(waiting) = waiting else {
                let places = v.carets().iter().map(|caret| doc.lsp_position(caret.cursor.min(doc.len_chars()))).collect();
                let detail = Detail::Places(places);
                self.lsp_query(view, Question { auto: true, detail, ..Question::about(Ask::Widen) }, w);
                // Nobody took the question, so nobody will answer it.
                if !self.asks.values().any(|ask| ask.kind == Ask::Widen && ask.view == view) {
                    self.grow_selection(view);
                }
                return;
            };
            self.call_off(|id, _| id == waiting, w);
            self.widen(view, Vec::new());
        }
        self.grow_selection(view);
    }

    /// The first step of a walk outwards, now that the server has answered, or
    /// has not.
    fn widen(&mut self, view: TabId, spans: Vec<crate::workers::lsp::Span>) {
        let Some(v) = self.views.get_mut(&view) else { return };
        let Some(doc) = self.docs.get(v.doc) else { return };
        let place = |span: &crate::workers::lsp::Span| {
            (doc.char_of_lsp(span.line, span.character), doc.char_of_lsp(span.end_line, span.end_character))
        };
        v.holding = Some((doc.version, spans.iter().map(place).collect()));
        self.grow_selection(view);
    }

    fn grow_selection(&mut self, view: TabId) {
        let separators = self.settings_in(view).word_separators.clone();
        let Some(v) = self.views.get(&view) else { return };
        let Some(doc) = self.docs.get(v.doc) else { return };
        let tab_width = self.tab_width(doc);
        let holding = v.holding.as_ref().filter(|(version, _)| *version == doc.version);
        let holding = holding.map_or(&[][..], |(_, holding)| holding);
        let before = v.carets().to_vec();
        let after: Vec<Caret> = before
            .iter()
            .map(|caret| {
                let (from, to) = caret.range();
                match expand::grow(&doc.text, from, to, &separators, tab_width, holding, &|at| doc.place_of(at)) {
                    Some((start, end)) => Caret { anchor: start, cursor: end, goal_col: None, primary: caret.primary },
                    None => *caret,
                }
            })
            .collect();
        if after == before {
            return;
        }
        let Some(v) = self.views.get_mut(&view) else { return };
        // Carets moved some other way since the last expand: a new walk.
        if v.grown.last().is_some_and(|(_, left)| *left != before) {
            v.grown.clear();
        }
        v.set_carets(after);
        let now = v.carets().to_vec();
        v.grown.push((before, now));
    }

    /// Back one expand, while the carets are still where it left them.
    fn shrink_selection(&mut self, view: TabId) {
        let Some(v) = self.views.get_mut(&view) else { return };
        match v.grown.pop() {
            Some((before, after)) if after == v.carets() => v.set_carets(before),
            _ => {
                v.grown.clear();
                self.set_status("nothing to shrink back to");
            }
        }
    }

    /// The files open in this program that have one, for Go To Anything to
    /// list before a name is typed.
    fn open_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for tab in &self.win().tabs {
            if let Some(path) = self.doc_of(tab.id).and_then(|d| d.path.clone())
                && !paths.contains(&path)
            {
                paths.push(path);
            }
        }
        paths
    }

    /// Walk for the name typed into Go To Anything, if it changed. No name
    /// lists the open files again and stops any walk.
    fn walk_anything(&mut self, w: &Workers) {
        let Some(palette) = self.win().palette.as_ref() else { return };
        let palette::Kind::Anything { walked, .. } = &palette.kind else { return };
        let name = anything::split(palette.query()).0.to_string();
        if *walked == name {
            return;
        }
        let generation = match name.is_empty() {
            true => 0,
            false => {
                self.find_generation += 1;
                self.find_generation
            }
        };
        let open = palette::Palette::file_rows(&self.open_paths(), &self.folders());
        let Some(palette) = self.win_mut().palette.as_mut() else { return };
        palette.kind = palette::Kind::Anything { generation, walked: name.clone() };
        if name.is_empty() {
            palette.set_rows(open);
            return;
        }
        let (folders, ignore) = (self.folders(), self.find_settings.ignore.clone());
        let Some(palette) = self.win_mut().palette.as_mut() else { return };
        // One walk for the palette, started by the first name typed into it.
        let files = palette
            .files
            .get_or_insert_with(|| crate::workers::anything::spawn(w.actions.clone(), folders, ignore));
        let _ = files.send((generation, name));
    }

    /// The best files so far for the name Go To Anything asked about, in place
    /// of the ones before; `false` when the answer is somebody else's.
    fn anything_named(&mut self, generation: u64, paths: &[String], done: bool) -> bool {
        let folders = self.folders();
        let Some(palette) = self.windows.iter_mut().find_map(|win| {
            win.palette
                .as_mut()
                .filter(|p| matches!(p.kind, palette::Kind::Anything { generation: g, .. } if g == generation && g != 0))
        }) else {
            return false;
        };
        // Until something is found, the answers to the shorter name stay up.
        if paths.is_empty() && !done {
            return true;
        }
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        palette.set_rows(palette::Palette::file_rows(&paths, &folders));
        true
    }

    /// Go Anywhere: the file, then where in it once it is in front.
    fn go_anywhere(&mut self, path: Option<PathBuf>, rest: anything::Rest, w: &Workers) {
        match (path, rest) {
            (Some(path), anything::Rest::Line(line, col)) => self.apply(
                Action::RevealLocation {
                    path,
                    line: line.saturating_sub(1),
                    col: col.unwrap_or(1).saturating_sub(1),
                    utf16: false,
                    from: None,
                },
                w,
            ),
            (None, anything::Rest::Line(line, _)) => {
                self.apply(Action::RunCommand(Command::GotoLine(line as isize)), w)
            }
            (path, rest) => {
                if let Some(path) = path.clone() {
                    self.open_path(path, w);
                }
                if rest != anything::Rest::None {
                    self.goto_after = Some((path, rest));
                    self.sync_goto(w);
                }
            }
        }
    }

    /// Where Go To Anything said to go, once that file is in front.
    pub fn sync_goto(&mut self, w: &Workers) {
        let Some((path, _)) = &self.goto_after else { return };
        let Some(view) = self.active_tab_id() else { return };
        let here = self.doc_of(view).and_then(|d| d.path.clone());
        if path.is_some() && *path != here {
            return;
        }
        let Some((_, rest)) = self.goto_after.take() else { return };
        match rest {
            anything::Rest::Symbol(query) => {
                self.lsp_query(view, Question { detail: Detail::Name(query), ..Question::about(Ask::Symbols) }, w);
            }
            anything::Rest::Text(text) => self.find_in_view(view, &text, w),
            anything::Rest::Line(..) | anything::Rest::None => {}
        }
    }

    /// The outline of this view's file in a tab: the one there is, or a new one
    /// that fills when the server answers.
    fn show_outline(&mut self, view: TabId, w: &Workers) {
        let Some(source) = self.views.get(&view).map(|v| v.doc) else { return };
        let Some(name) = self.docs.get(source).and_then(|d| d.path.as_ref()).and_then(|p| p.file_name()) else {
            self.set_status("no file: there is nothing to outline");
            return;
        };
        let title = format!("Outline: {}", name.to_string_lossy());
        let showing = self.docs.iter().find(|(_, d)| d.outline.as_ref().is_some_and(|o| o.source == source));
        if let Some(id) = showing.map(|(id, _)| id) {
            if self.tab_of_doc(id).is_none() {
                self.open_doc_tab(id);
            }
            self.focus_doc(id);
            return;
        }
        let mut doc = Document::composed(title, Rope::from_str("asking…\n"), Language::PlainText, Vec::new());
        doc.outline = Some(Box::new(document::Outline {
            source,
            symbols: Vec::new(),
            asked: None,
            listed: None,
            followed: None,
        }));
        let id = self.docs.insert(doc);
        self.open_doc_tab(id);
        self.sync_outlines(w);
    }

    /// What a source declares, for the outline of it, if that is still up.
    fn fill_outline(&mut self, source: DocId, symbols: Vec<crate::workers::lsp::Symbol>) {
        let Some((id, doc)) = self.docs.iter_mut().find(|(_, d)| d.outline.as_ref().is_some_and(|o| o.source == source)) else { return };
        let Some(outline) = doc.outline.as_mut() else { return };
        let known = outline.listed.is_some() && outline.symbols == symbols;
        outline.listed = outline.asked;
        // Said again, it moves nobody who is reading it.
        if known {
            return;
        }
        outline.symbols = symbols;
        outline.followed = None;
        let text = outline.text();
        self.refill(id, Rope::from_str(&text));
    }

    /// New text in a composed document, in place of what it held. Its views
    /// stay scrolled where they are, as far as the new text reaches.
    fn refill(&mut self, id: DocId, text: Rope) {
        let Some(doc) = self.docs.get_mut(id) else { return };
        doc.refill(text);
        for view in self.views.values_mut().filter(|v| v.doc == id) {
            view.clamp(0);
        }
    }

    fn standing(&self, doc: DocId) -> Option<document::Standing> {
        self.docs.get(doc).map(|doc| (doc.version, self.decoration_epoch))
    }

    /// Whether somebody's question about what a document declares is out, or
    /// waits for its project to be known.
    fn listing_symbols(&self, doc: DocId) -> bool {
        let of_doc = |view: &TabId| self.views.get(view).is_some_and(|view| view.doc == doc);
        self.asks.values().any(|ask| ask.kind == Ask::Symbols && ask.doc == doc)
            || self.unasked.iter().any(|unasked| unasked.question.kind == Ask::Symbols && of_doc(&unasked.view))
    }

    /// Keep every outline about its source as it stands, and on the row the
    /// source's caret is in. One question per outline in flight, and none over
    /// one somebody asked, which it would call off; a source with no server is
    /// answered once, with nothing.
    pub fn sync_outlines(&mut self, w: &Workers) {
        let outlines: Vec<(DocId, DocId, Option<document::Standing>)> =
            self.docs.iter().filter_map(|(id, d)| d.outline.as_ref().map(|o| (id, o.source, o.listed))).collect();
        for (id, source, listed) in outlines {
            if listed != self.standing(source) && !self.listing_symbols(source) {
                let Some(view) = self.views.iter().find(|(_, v)| v.doc == source).map(|(view, _)| *view) else { continue };
                let asked = self.standing(source);
                if let Some(outline) = self.docs.get_mut(id).and_then(|d| d.outline.as_mut()) {
                    outline.asked = asked;
                }
                self.lsp_query(view, Question { auto: true, ..Question::about(Ask::Symbols) }, w);
                if !self.listing_symbols(source) {
                    self.fill_outline(source, Vec::new());
                }
            }
            self.follow_outline(id, source);
        }
    }

    /// Put the outline's views on the row of the symbol the focused caret in
    /// its source is inside — not a view the keyboard is in.
    fn follow_outline(&mut self, id: DocId, source: DocId) {
        let focus = self.focus();
        let Some(caret) = focus.and_then(|f| self.views.get(&f)).filter(|v| v.doc == source).map(|v| v.cursor()) else {
            return;
        };
        let Some(src) = self.docs.get(source) else { return };
        let (position, key) = (src.lsp_position(caret.min(src.len_chars())), (caret, src.version));
        let Some(doc) = self.docs.get_mut(id) else { return };
        let Some(outline) = doc.outline.as_mut() else { return };
        if outline.followed == Some(key) {
            return;
        }
        outline.followed = Some(key);
        let Some(row) = crate::workers::lsp::symbol_at(&outline.symbols, position) else { return };
        let at = doc.line_range(row).0;
        for view in self.views.values_mut().filter(|v| v.doc == id) {
            view.set_cursor(at, false);
            view.follow_cursor = true;
        }
    }

    /// The Log tab, at its top, where what was said last is: the one there is, or a new one
    /// holding what is kept.
    fn show_log(&mut self) {
        let id = match self.log.doc.filter(|id| self.docs.contains_key(*id)) {
            Some(id) => id,
            None => {
                let doc = Document::composed("Log".into(), Rope::from_str(&self.log.text()), Language::PlainText, Vec::new());
                let id = self.docs.insert(doc);
                self.log.doc = Some(id);
                id
            }
        };
        if self.tab_of_doc(id).is_none() {
            self.open_doc_tab(id);
        }
        self.focus_doc(id);
        if let Some(view) = self.active_tab_id().and_then(|tab| self.views.get_mut(&tab)).filter(|view| view.doc == id) {
            view.set_cursor(0, false);
            view.follow_cursor = true;
        }
    }

    pub fn active_tab_id(&self) -> Option<TabId> {
        self.win().active_tab_id()
    }

    pub fn view(&self, tab: TabId) -> Option<&EditorView> {
        self.views.get(&tab)
    }

    /// The view the keyboard belongs to: the innermost popup while one is up,
    /// else the active tab. Every editing command resolves against this, which
    /// is what makes a popup behave like the tab it is modelled on.
    pub fn focus(&self) -> Option<TabId> {
        self.win().focus()
    }

    /// What copying out of a view takes: what is selected, else the word at `at`.
    pub fn copied_from(&self, view: TabId, at: Option<usize>) -> Option<String> {
        let editor = self.views.get(&view)?;
        match editor.has_selection() {
            true => Some(crate::tabs::editor::copied_selection(editor, self.docs.get(editor.doc)?).text()),
            false => self.words_at(view, at),
        }
    }

    /// What is selected in the text beside what is being typed, which never has
    /// the keyboard: a completion's page, a box the pointer opened.
    pub fn selected_aside(&self) -> Option<String> {
        let win = self.win();
        let glances = win.popups.iter().rev().filter(|popup| popup.transient).map(|popup| popup.id);
        let page = self.completions().and_then(completion::Session::page);
        let view = glances.chain(page).find(|view| self.views.get(view).is_some_and(|view| view.has_selection()))?;
        self.copied_from(view, None)
    }

    /// The words a command about "what is here" acts on, in one view: what is
    /// selected, else the word at `at` — the character a right-click landed on
    /// — else the word every caret is standing in.
    ///
    /// Every caret, not the primary one: a search is one query, but which words
    /// go into it is the same question as which words are selected, and that is
    /// all of them. The carets are sorted and disjoint, so what comes back is
    /// in document order and costs the carets there are.
    pub fn words_at(&self, view: TabId, at: Option<usize>) -> Option<String> {
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let len = doc.len_chars();
        let slice = |from: usize, to: usize| -> Option<String> {
            let (from, to) = (from.min(len), to.min(len));
            (to > from).then(|| doc.text.slice(from..to).to_string())
        };
        let selected: Vec<String> = editor
            .carets()
            .iter()
            .filter(|caret| caret.has_selection())
            .filter_map(|caret| {
                let (from, to) = caret.range();
                slice(from, to)
            })
            .collect();
        if !selected.is_empty() {
            return Some(selected.join(" "));
        }
        let at: Vec<usize> = match at {
            Some(at) => vec![at],
            None => editor.carets().iter().map(|caret| caret.cursor).collect(),
        };
        let words: Vec<String> = at
            .into_iter()
            .filter_map(|at| {
                let (from, to) = crate::tabs::editor::word_bounds(doc, at);
                slice(from, to)
            })
            .collect();
        let joined = words.join(" ");
        (!joined.trim().is_empty()).then_some(joined)
    }

    /// A query in the search engine `settings.json` names. `{query}` is where
    /// the words go, escaped as a URL component — a search for `a & b` is one
    /// search, not a URL with an argument in it.
    pub fn web_search_url(&self, query: &str) -> String {
        let escaped = crate::state::codec::transform(query, tab::Transform::UrlEncode)
            .unwrap_or_else(|| query.to_string());
        self.settings().web_search.replace("{query}", &escaped)
    }

    /// Whether a view is a popup rather than a tab. What a popup shows is a
    /// glance at something, so some of what an editor draws for a file it does
    /// not draw for one.
    pub fn is_popup(&self, view: TabId) -> bool {
        self.all_popups().any(|p| p.id == view) || self.windows.iter().any(|win| win.has_page(view))
    }

    /// Whether a view is a popup that the pointer opened and can dismiss.
    pub fn is_transient(&self, view: TabId) -> bool {
        self.all_popups().any(|p| p.id == view && p.transient)
    }

    /// The popup hanging off a view, if any. At most one — opening a second
    /// from the same place replaces the first rather than stacking on top.
    pub fn popup_for(&self, view: TabId) -> Option<&Popup> {
        self.all_popups().find(|p| p.origin == view)
    }

    /// That popup *and everything opened from it*, outermost first.
    ///
    /// A window's popups are a chain in depth order — `open_popup` truncates at
    /// the one hanging off the same view and pushes the new one on the end — so
    /// the chain from a view is the tail of that list.
    ///
    /// The difference from [`popup_for`] is the question "is the pointer still
    /// inside what this view put on the screen": a hover over a word in an
    /// answer opens a second popup, which reaches past the edges of the first,
    /// and asking only about the first said the pointer had left. Then the
    /// grace ran out and took the whole chain down — including the popup the
    /// pointer was reading at the time.
    ///
    /// [`popup_for`]: Self::popup_for
    pub fn popup_chain(&self, view: TabId) -> &[Popup] {
        for win in &self.windows {
            if let Some(index) = win.popups.iter().position(|p| p.origin == view) {
                return &win.popups[index..];
            }
        }
        &[]
    }

    /// Every popup in every window. These three questions are asked about a
    /// view id, and a view id says nothing about which window it is in, so they
    /// are answered across all of them — bounded by windows times popups, which
    /// is a handful.
    fn all_popups(&self) -> impl Iterator<Item = &Popup> {
        self.windows.iter().flat_map(|w| w.popups.iter())
    }

    /// Where a popup is: which window, and where in that window's chain. What
    /// a worker's reply needs, because it knows what the popup is *about* and
    /// nothing about where the user has since moved.
    fn popup_at(&self, pred: impl Fn(&Popup) -> bool) -> Option<(WindowId, usize)> {
        self.windows
            .iter()
            .find_map(|w| w.popups.iter().position(&pred).map(|index| (w.id, index)))
    }

    /// What a tab showing `path` is called on the bar: the file's name, and as
    /// much of the folder above it as it takes to tell it from the other tabs
    /// in this window.
    ///
    /// A project is full of files called `index.js`, and a row of tabs all
    /// saying `index.js` is a row you have to click through to read. So they
    /// say `something/index.js` and `src/index.js` instead, and a third one
    /// under another `src/` grows again until it is its own — exactly what a
    /// root's row does in the sidebar, and the same `tail`/`tail_eq` pair does
    /// it, so the two read alike. Only the ones that collide grow: a name
    /// nobody shares is never lengthened to keep the bar tidy.
    ///
    /// Costed against the tabs of this window, which are the row on screen,
    /// and worked out on the way to painting one rather than kept anywhere —
    /// so there is no second copy of a name to go stale when a tab opens,
    /// closes, or is retargeted onto another path.
    /// What this file is called on its tab in the window being drawn.
    ///
    /// Read from what `sync_tab_labels` worked out; a path no tab holds — a
    /// popup showing a file, a window title asked for between passes — is
    /// worked out here, which is the same answer at the cost of asking.
    pub fn tab_label(&self, path: &Path) -> String {
        match self.win().labels.get(path) {
            Some(label) => label.clone(),
            None => self.tab_label_now(self.win(), path),
        }
    }

    /// The shortest tail of `path` that no *other* file open in `win` shares.
    fn tab_label_now(&self, win: &Window, path: &Path) -> String {
        let depth = path.components().count();
        for take in 1..=depth {
            // Another *view of the same file* is not a clash: two tabs on one
            // path are one buffer by the fourth rule, and no amount of folder
            // above them would ever tell them apart. Everything else with the
            // same tail is.
            let mine = win.tabs.iter().all(|tab| {
                self.doc_of(tab.id)
                    .and_then(|doc| doc.path.as_deref())
                    .is_none_or(|other| other == path || !filetree::tail_eq(other, path, take))
            });
            if mine {
                return filetree::tail(path, take);
            }
        }
        path.display().to_string()
    }

    /// What the open file at `path` is read in; `None` is UTF-8.
    fn encoding_of(&self, path: &Path) -> Option<encoding::Enc> {
        self.doc_by_path(path).and_then(|id| self.docs.get(id)).and_then(|d| d.encoding)
    }

    fn text_of(&self, path: &Path) -> Option<Rope> {
        self.doc_by_path(path).and_then(|id| self.docs.get(id)).map(|d| d.text.clone())
    }

    /// The open files by path, for what asks about many of them at once.
    fn docs_by_path(&self) -> HashMap<&Path, &Document> {
        self.docs.values().filter_map(|doc| Some((doc.path.as_deref()?, doc))).collect()
    }

    /// The syntax a document is coloured with, once the colourer has said.
    pub fn syntax_of(&self, doc: DocId) -> Option<&str> {
        self.docs.get(doc).and_then(|d| d.syntax.as_deref())
    }

    pub fn doc_of(&self, tab: TabId) -> Option<&Document> {
        self.views.get(&tab).and_then(|v| self.docs.get(v.doc))
    }

    pub fn active_doc(&self) -> Option<&Document> {
        self.active_tab_id().and_then(|t| self.doc_of(t))
    }

    pub fn active_view(&self) -> Option<&EditorView> {
        self.active_tab_id().and_then(|t| self.view(t))
    }

    /// The document and view the keyboard is in — the popup's while one is up.
    /// What the status bar reports, because it reports what you are typing in.
    pub fn focused_doc(&self) -> Option<&Document> {
        self.focus().and_then(|t| self.doc_of(t))
    }

    pub fn focused_view(&self) -> Option<&EditorView> {
        self.focus().and_then(|t| self.view(t))
    }

    /// The document the status bar is talking about, which is the one anything
    /// the status bar offers acts on.
    ///
    /// The focused view's, so a file shown in a popup answers for itself while
    /// it has the keyboard — but only when it has a file behind it: a hover reply is
    /// focused too, and "colour this hover as Perl" is a sentence about
    /// nothing. Then the tab underneath, exactly as the line itself falls back.
    pub fn reported_doc_id(&self) -> Option<DocId> {
        let focused = self
            .focus()
            .and_then(|t| self.views.get(&t))
            .map(|v| v.doc)
            .filter(|d| self.docs.get(*d).is_some_and(|d| d.path.is_some()));
        focused.or_else(|| {
            self.active_tab_id()
                .and_then(|t| self.views.get(&t))
                .map(|v| v.doc)
        })
    }

    /// Re-colour every document that is open, from scratch.
    ///
    /// For the two things that change what a *file name* means — a pin set, or
    /// `settings.json` re-read — where the answer for a document can change
    /// without a character of it changing. Bounded by the documents open, which
    /// is bounded by the tabs, and never called by anything that happens while
    /// typing.
    fn recolour_all(&mut self, w: &Workers) {
        let ids: Vec<DocId> = self.docs.iter().map(|(id, _)| id).collect();
        for id in ids {
            if let Some(doc) = self.docs.get_mut(id) {
                // Kept rather than dropped, like a reload: what is on screen
                // is a better thing to show for one frame than a white page,
                // and it is marked stale and replaced either way.
                doc.highlights.stale();
                doc.dirty.everything_from(0);
            }
            self.request_highlight(id, w);
        }
    }

    /// Tell the one global watcher what a scope wants now. The set is declared
    /// whole rather than nudged, so no call site can leak a watch by forgetting
    /// to pair it with an unwatch — and an unchanged set is not sent at all.
    /// `files` is what this scope is actually watching for inside those
    /// directories, for the scopes that are not watching for the whole of them
    /// — see `WatchScope::whole`. The watcher lets nothing else through.
    fn sync_watches(
        &mut self,
        scope: WatchScope,
        dirs: Vec<PathBuf>,
        files: Vec<PathBuf>,
        w: &Workers,
    ) {
        if self
            .watching
            .get(&scope)
            .is_some_and(|last| last.0 == dirs && last.1 == files)
        {
            return;
        }
        w.fs.watch(scope, dirs.clone(), files.clone());
        self.watching.insert(scope, (dirs, files));
    }

    /// The folders on screen in any window, each once.
    fn shown_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self.windows.iter().flat_map(|win| win.tree.visible_dirs()).collect();
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// Ask what is in those of the open folders on screen, in any window.
    fn list_shown(&mut self, which: impl Fn(&Path) -> bool, w: &Workers) {
        for dir in self.shown_dirs() {
            // A shut root is watched and has no rows.
            if !which(&dir) || !self.windows.iter().any(|win| win.tree.shows_open(&dir)) {
                continue;
            }
            if !self.tree_cache.has_listing(&dir) {
                self.tree_cache.waiting(&dir);
            }
            self.list_dir(dir, w);
        }
    }

    /// The folders on screen are listed again when their order is another. What
    /// is on its way in the old one is asked for once more as it lands.
    fn sync_tree_order(&mut self, w: &Workers) {
        let order = self.settings().order();
        if self.tree_cache.order != order {
            self.tree_cache.order = order;
            self.list_shown(|_| true, w);
        }
    }

    /// These were just opened: watched first, so nothing falls between, and
    /// listed with the open folders in them, which nobody watched until now.
    fn opened_dirs(&mut self, opened: &[PathBuf], w: &Workers) {
        self.sync_tree_watches(w);
        self.list_shown(|dir| opened.iter().any(|open| dir.starts_with(open)), w);
    }

    /// The folders the sidebar shows, and the folders open documents live in.
    /// Both are bounded by what is on screen: the rows the user expanded and
    /// the tabs they have open, never by the size of the project.
    fn sync_tree_watches(&mut self, w: &Workers) {
        // Every window's visible directories, as one set: the trees are per
        // window but the watches are not, so two windows showing one folder is
        // one inotify watch, and a folder still shown by *any* window keeps it.
        let dirs = self.shown_dirs();
        // Nearly the same set answers the other question about a folder nobody
        // is showing: not only is it not worth a watch, its listing is not
        // worth keeping once enough of them have piled up. Here because this
        // is where the set is already worked out, and it runs when the tree
        // changes shape rather than per frame.
        //
        // Nearly, because a *selection* survives its folder being collapsed —
        // the rows are gone from the screen and the pick is not — and the one
        // question asked about a picked path is whether it is a folder, which
        // is answered out of its parent's listing (`TreeCache::is_dir`). Drop
        // that and a new file would be made in the folder above the one that
        // is picked. So what is picked, and what holds it, is kept as well;
        // bounded by the selection, which is a hand-made thing.
        let mut keep = dirs.clone();
        for win in &self.windows {
            for path in win.tree.targets() {
                if let Some(parent) = path.parent() {
                    keep.push(parent.to_path_buf());
                }
                keep.push(path);
            }
        }
        keep.sort();
        keep.dedup();
        self.tree_cache.prune(&keep);
        // The sidebar draws these folders' contents, so everything in them
        // counts and there are no particular files to name.
        self.sync_watches(WatchScope::Tree, dirs, Vec::new(), w);

        // A root that is missing has nothing of its own to watch: what is above
        // it says when it, or a folder on the way to it, is back.
        let mut back: Vec<PathBuf> = self
            .windows
            .iter()
            .flat_map(|win| win.tree.roots())
            .filter(|root| self.tree_cache.listing(root).is_some_and(|listing| listing.is_missing()))
            .flat_map(|root| root.ancestors().map(Path::to_path_buf))
            .collect();
        back.sort();
        back.dedup();
        let above: std::collections::BTreeSet<PathBuf> = back.iter().filter_map(|path| Some(path.parent()?.to_path_buf())).collect();
        self.sync_watches(WatchScope::Missing, above.into_iter().collect(), back, w);
    }

    /// Whether any window still shows this path — what says if the listings
    /// under it are worth keeping when one window drops a root.
    fn covered_anywhere(&self, path: &Path) -> bool {
        self.windows.iter().any(|win| win.tree.covered(path))
    }

    /// The user folder and every folder inside it, always: it is what makes a
    /// keymap, a syntax or a folder list edited from anywhere — this editor,
    /// another one, a script — take effect without a restart.
    ///
    /// Followed to the bottom, the one exception to never doing it: it is small,
    /// and people sort what they drop in into folders of their own. One watch a
    /// folder, so it is the same wherever folders are looked at instead.
    fn sync_user_watches(&mut self, w: &Workers) {
        let Some(root) = self.user_folders.root.clone() else { return };
        // Named besides what was found: one of them may not be there yet.
        let named = crate::user::WATCHED.iter().map(|folder| root.join(folder));
        let found = self.user_folders.found.iter().flatten().cloned();
        let dirs: std::collections::BTreeSet<PathBuf> = std::iter::once(root.clone()).chain(named).chain(found).collect();
        self.sync_watches(WatchScope::User, dirs.into_iter().collect(), Vec::new(), w);
        // Asked once they are watched, so what is made meanwhile is seen.
        w.fs.folders_in(root);
    }

    /// What came, went or was replaced inside the user folder may be a folder.
    fn user_folders_touched(&mut self, touched: &[(PathBuf, crate::workers::lsp::Touch)], w: &Workers) {
        let Some(root) = self.user_folders.root.clone() else { return };
        let mut is_asked = false;
        for (path, touch) in touched {
            let Ok(within) = path.strip_prefix(&root) else { continue };
            let Some(folder) = within.components().next().map(|first| root.join(first)) else { continue };
            // The editor's own memory is written all the time, and never in folders.
            if within.starts_with(crate::user::SESSION_DIR) {
                continue;
            }
            if crate::user::user_file(path).is_some() {
                // It may be a link now.
                is_asked |= *touch != crate::workers::lsp::Touch::Changed;
                continue;
            }
            // Beside the folders what is only written to is a file, `murci.log` the most.
            if *path == folder && *touch == crate::workers::lsp::Touch::Changed {
                continue;
            }
            // The files in one that came or went whole are not named.
            self.user_folders.moved.insert(folder);
            is_asked = true;
        }
        if is_asked {
            w.fs.folders_in(root);
        }
    }

    /// The name a file has in the user folder, when what is there is a link to it.
    fn own_name<'a>(&'a self, path: &'a Path) -> &'a Path {
        self.user_folders.links.get(path).map_or(path, PathBuf::as_path)
    }

    /// One of the user's files went, or goes by another name.
    fn user_file_moved(&mut self, path: &Path, w: &Workers) {
        use crate::user::UserFile;
        match crate::user::user_file(path) {
            None => {}
            Some(kind @ (UserFile::Syntaxes | UserFile::ColorScheme)) => self.reload_user_file(kind, w),
            // One of its name in a folder may answer now, whatever was read of it
            // before. With none, what was read stands: it may be a save half done.
            Some(_) => {
                let Some(root) = self.user_folders.root.clone() else { return };
                let Some(folder) = path.strip_prefix(&root).ok().and_then(|within| within.components().next()) else { return };
                self.user_marks.retain(|held, _| held.file_name() != path.file_name());
                self.user_folders.moved.insert(root.join(folder));
                w.fs.folders_in(root);
            }
        }
    }

    /// The folders inside the user folder as they are now, and the files of ours
    /// in them. New folders are watched and asked about again, until there is
    /// nothing in them that is not; then what moved is read.
    fn user_folders_found(&mut self, found: Vec<PathBuf>, files: Vec<PathBuf>, w: &Workers) {
        use crate::user::UserFile;
        let folders = &mut self.user_folders;
        if folders.found.as_ref() != Some(&found) {
            folders.found = Some(found);
            self.sync_user_watches(w);
            return;
        }
        let Some(root) = folders.root.clone() else { return };
        let moved = std::mem::take(&mut folders.moved);
        for (folder, kind) in [(crate::user::SYNTAXES_DIR, UserFile::Syntaxes), (crate::user::color_scheme::DIR, UserFile::ColorScheme)] {
            if moved.contains(&root.join(folder)) {
                self.reload_user_file(kind, w);
            }
        }
        if moved.contains(&root.join(crate::user::FONTS_DIR)) && self.font_faces.as_ref().is_some_and(|(wanted, _)| !wanted.is_none()) {
            self.font_faces = None;
        }
        // Each answered only if it holds something else than what was read of it.
        for path in files {
            if moved.iter().any(|folder| path.starts_with(folder)) && !self.is_saving(&path) {
                let known = self.user_marks.get(&path).copied();
                w.fs.check_file(path, self.reads_binaries(), None, known);
            }
        }
    }

    /// A file open in a tab follows what is on disk whether or not the sidebar
    /// happens to show its folder, so the editor keeps a watch scope of its
    /// own. One watch per containing directory, shared with the tree's when
    /// they overlap.
    pub fn sync_doc_watches(&mut self, w: &Workers) {
        if !std::mem::take(&mut self.doc_watches_due) {
            return;
        }
        // The folders are watched; the files in them that matter are the ones
        // open here. A build writing beside an open file, a formatter passing
        // over the folder: those are events this editor has no use for, and
        // naming what it *is* holding is what lets the watcher drop them.
        let mut files: Vec<PathBuf> = self
            .docs
            .values()
            .flat_map(|d| d.path.iter().chain(&d.config.files))
            .chain(self.user_folders.links.keys())
            .cloned()
            .collect();
        files.sort();
        files.dedup();
        let mut dirs: Vec<PathBuf> = files
            .iter()
            .filter_map(|path| path.parent().map(|p| p.to_path_buf()))
            .collect();
        dirs.sort();
        dirs.dedup();
        // The worker watches the repositories these are in as well, for the one
        // file that says which branch they are on: finding them is a look up
        // the path on disk, which is not done here.
        self.sync_watches(WatchScope::Docs, dirs, files, w);
        let open: HashSet<&Path> = self.docs.values().filter_map(|doc| doc.path.as_deref()).collect();
        let mut inside: Vec<PathBuf> = self.projects.iter().filter(|((path, _), _)| open.contains(path.as_path())).flat_map(|(_, found)| &found.inside).cloned().collect();
        inside.sort();
        inside.dedup();
        self.sync_watches(WatchScope::Projects, inside, Vec::new(), w);
    }

    /// A path that was on its way to becoming a tab and will not be one.
    /// Everything waiting on it has to be let go, or a jump that never lands
    /// sits pending until something else happens to resolve it.
    fn abandon_open(&mut self, path: &Path) {
        self.opening.remove(path);
        self.linking.remove(path);
        self.restoring.remove(path);
        self.encodings_wanted.remove(path);
        self.configs_wanted.remove(path);
        self.choices_wanted.remove(path);
        self.senders.remove(path);
        self.reopening.retain(|(_, at), _| at != path);
        self.pending_goto.retain(|goto| goto.0 != path);
        let nowhere = |at: &Option<PathBuf>| at.as_deref() == Some(path) && self.doc_by_path(path).is_none();
        if self.goto_after.as_ref().is_some_and(|(at, _)| nowhere(at)) {
            self.goto_after = None;
        }
        // A file that will never land is one fewer read a restoring window is
        // waiting on, and it may have been the last.
        self.settle_pending_active();
        self.release_held();
    }

    /// Let go on those none of whose files is open any more, or on its way.
    fn release_held(&mut self) {
        let mut held = std::mem::take(&mut self.held);
        held.retain(|held| held.files.iter().any(|path| self.opening.contains_key(path) || self.doc_by_path(path).is_some()));
        self.held = held;
    }

    fn doc_by_path(&self, path: &Path) -> Option<DocId> {
        self.docs
            .iter()
            .find(|(_, d)| d.path.as_deref() == Some(path))
            .map(|(id, _)| id)
    }

    /// Where this window has a document: in front, or the first tab of it.
    fn tab_of_doc(&self, doc: DocId) -> Option<usize> {
        let shows = |index: &usize| self.win().tabs.get(*index).and_then(|tab| self.views.get(&tab.id)).is_some_and(|view| view.doc == doc);
        let win = self.win();
        // The group worked in before any other.
        win.active_tab.filter(shows).or_else(|| win.tabs_in(win.group()).into_iter().find(shows)).or_else(|| (0..win.tabs.len()).find(shows))
    }

    /// The file a command about "this file's language server" means from a
    /// view: its own, or, from a popup or a composed tab, the one the status
    /// line is reporting — the same one whose server state is on show.
    fn served_doc(&self, view: TabId) -> Option<DocId> {
        self.views
            .get(&view)
            .map(|v| v.doc)
            .filter(|d| self.docs.get(*d).is_some_and(|d| d.path.is_some()))
            .or_else(|| self.reported_doc_id())
            .filter(|d| self.docs.get(*d).is_some_and(|d| d.path.is_some()))
    }

    /// Whether a language server could be asked about what this view shows: a
    /// file in a language that has one, or composed text, whose words may
    /// link to a file that does. A buffer not saved yet is neither. What hides the server's commands from a
    /// menu over a file no server reads.
    pub fn could_ask_server(&self, view: TabId) -> bool {
        self.views
            .get(&view)
            .and_then(|v| self.docs.get(v.doc))
            .is_some_and(|d| match d.path {
                Some(_) => self.servers.serves(d.spoken()),
                None => d.read_only || d.linked.is_some(),
            })
    }

    /// Which servers a server command from this view means: a log tab's own, else
    /// those of the file the view stands for (`served_doc`). None when no server
    /// could read it.
    fn served(&self, view: TabId) -> Vec<Key> {
        let own = self.views.get(&view).and_then(|v| self.docs.get(v.doc));
        if let Some((_, by)) = own.and_then(|d| d.server_log.clone()) {
            return vec![by];
        }
        if let Some((_, by)) = self.block_under(view) {
            return vec![by];
        }
        self.served_doc(view).and_then(|d| self.docs.get(d)).map(|doc| self.servers_of(doc)).unwrap_or_default()
    }

    /// Whether a server command from this view has a server to act on.
    pub fn has_server(&self, view: TabId) -> bool {
        !self.served(view).is_empty()
    }

    /// The servers of a document, whether or not each has been told of it, in
    /// the order they are asked.
    pub fn servers_of(&self, doc: &Document) -> Vec<Key> {
        self.servers_at(doc.path.as_deref(), doc.spoken(), &self.served_root(doc))
    }

    /// The servers of a file of a language in a project.
    fn servers_at(&self, path: Option<&Path>, language: Language, root: &Root) -> Vec<Key> {
        let found = path.and_then(|path| self.projects.get(&(path.to_path_buf(), language)));
        self.servers.keys(language, root, found.map_or(&[], |found| &found.set_up))
    }

    /// The project whose servers a document talks to: the one it was announced
    /// to, else the one it would be announced to.
    fn served_root(&self, doc: &Document) -> Root {
        match doc.lsp_open() {
            true => doc.lsp_root(),
            false => self.root_of(doc),
        }
    }

    /// The server of a document there is something to do about, and what: the
    /// first that is missing or has stopped, else the first of them.
    pub fn doc_server(&self, doc: &Document) -> Option<(Key, LspStatus)> {
        let servers: Vec<(Key, LspStatus)> = self.servers_of(doc).into_iter().map(|by| (by.clone(), self.lsp_status(&by))).collect();
        let wrong = |(_, status): &&(Key, LspStatus)| matches!(status, LspStatus::NotInstalled { .. } | LspStatus::Failed(_) | LspStatus::Stopped);
        servers.iter().find(wrong).or(servers.first()).cloned()
    }

    /// What a server is doing.
    pub fn lsp_status(&self, by: &Key) -> LspStatus {
        self.lsp.get(by).cloned().unwrap_or(LspStatus::NotConfigured)
    }
}

// ---------------------------------------------------------------------------
// The single mutation point.
// ---------------------------------------------------------------------------

impl AppState {
    /// The single mutation point, wrapped in the one thing that has to happen
    /// around *any* of them: noticing that the caret ended up somewhere else.
    ///
    /// Noticing here rather than at each site that moves a caret is what makes
    /// back and forward work for every one of them — a goto, a search hit, a
    /// click, a tab switch, a reveal — including the ones added later. It
    /// costs two reads of the focused caret per outermost action, and a line
    /// lookup on one document for each: `O(log n)`, never per frame and never
    /// per row.
    pub fn apply(&mut self, action: Action, w: &Workers) {
        // Navigating is not a place to remember: it moves the trail's own
        // cursor, and the caret it leaves behind is an entry already. Cheap
        // insurance rather than the thing that protects the trail — a walk
        // lands the caret *exactly* on the entry the cursor moved to, so
        // noting it would merge into that entry and change nothing. Which is
        // why the same command run by name is safe without being recognised
        // here: from the palette or a menu the outermost action is a
        // `RunCommand` and this sees nothing, and the merge covers it.
        let navigating = matches!(action, Action::Navigate { .. });
        let before = (self.applying == 0 && !navigating).then(|| self.here()).flatten();
        let pane = (self.applying == 0).then(|| pane_of(&action)).flatten();
        self.applying += 1;
        self.apply_inner(action, w);
        self.applying -= 1;
        if self.applying == 0 {
            // Still on its way, which *is* load-bearing: a jump into a file
            // that has to be read leaves the caret where it was until the read
            // lands, and anything applied in that gap would note a place we
            // have already left — the one case where the caret and the trail's
            // cursor are in two different places, so the merge cannot save it —
            // pushing it in front of where we are going and taking the way
            // forward with it. Asked *after* the action, so the one that lands
            // the jump is noted: that is the arrival, and until it is on the
            // trail there is nothing behind the place we jumped to.
            if !navigating && self.pending_goto.is_empty() {
                self.note_jump(before);
            }
            self.note_pane(pane);
            self.windows.iter_mut().for_each(Window::note_visit);
            self.windows.iter_mut().for_each(Window::drop_empty_groups);
            self.sync_tree_order(w);
            self.settle_signature(w);
            // A caret that went into lines of a file not open yet opens it,
            // so typing there has a buffer to land in.
            self.link_carets(w);
        }
    }

    /// Notice where the user is working: which half of the window this action
    /// came from, and the folder of the file the keyboard is now in.
    ///
    /// Here rather than at every site that could move either, for the same
    /// reason jumps are recorded here: it is one fact about any action, and a
    /// rule written once cannot be forgotten by the next thing added. Two map
    /// lookups and a `parent()` per outermost action.
    fn note_pane(&mut self, pane: Option<Pane>) {
        if let Some(pane) = pane {
            self.win_mut().pane = pane;
        }
        let dir = self
            .focused_doc()
            .and_then(|doc| doc.path.as_deref())
            .and_then(|path| path.parent())
            .map(|dir| dir.to_path_buf());
        // A buffer with no file leaves the last folder standing: it is exactly
        // the buffer that needs somewhere to be saved, and the file that was
        // being read beside it is the best guess anyone has.
        if let Some(dir) = dir {
            self.win_mut().last_dir = Some(dir);
        }
    }

    fn apply_inner(&mut self, action: Action, w: &Workers) {
        match action {
            // ---- shell ---------------------------------------------------
            Action::ToggleSidebar => self.set_sidebar_visible(!self.sidebar_visible()),
            // How a view draws is the view's, so a toggle lands on the one the
            // keyboard is in and leaves every other view of that document —
            // clones, second windows, popups — exactly as they were. And it is
            // never written to `settings.json`: the file says what a view with
            // nothing to say looks like, and wrapping *this* file is not the
            // user saying anything about the next one. Changing the default is
            // editing the file, which reaches every view that never disagreed.
            Action::ToggleMinimap => {
                self.toggle_pref(|p| &mut p.minimap, crate::user::session::ViewPrefs::minimap, "minimap");
            }
            // Not per view: the minimap is a view's, but whether a bar is drawn
            // beside it is what the right-hand strip is made of wherever there
            // is one, and a view with no minimap has the bar regardless.
            Action::ToggleMinimapScrollbar => {
                self.settings_mut().minimap_scrollbar = !self.settings().minimap_scrollbar;
            }
            Action::ToggleStickyHeaders => {
                self.toggle_pref(
                    |p| &mut p.sticky_headers,
                    crate::user::session::ViewPrefs::sticky_headers,
                    "sticky headers",
                );
            }
            Action::ToggleCurrentLine => {
                self.toggle_pref(|p| &mut p.current_line, crate::user::session::ViewPrefs::current_line, "current line");
            }
            Action::ToggleWhitespace => {
                self.toggle_pref(|p| &mut p.show_whitespace, crate::user::session::ViewPrefs::show_whitespace, "whitespace");
            }
            Action::ToggleInlayHints => {
                self.toggle_pref(|p| &mut p.inlay_hints, crate::user::session::ViewPrefs::inlay_hints, "inlay hints");
            }
            Action::ToggleSemanticColors => {
                self.toggle_pref(
                    |p| &mut p.semantic_colors,
                    crate::user::session::ViewPrefs::semantic_colors,
                    "semantic colors",
                );
            }
            Action::ToggleIndentGuides => {
                self.toggle_pref(
                    |p| &mut p.indent_guides,
                    crate::user::session::ViewPrefs::indent_guides,
                    "indentation guides",
                );
            }
            Action::ToggleChanges => {
                self.toggle_pref(|p| &mut p.show_changes, crate::user::session::ViewPrefs::show_changes, "changes since git");
            }
            Action::ToggleGutter => {
                self.toggle_pref(|p| &mut p.show_gutter, crate::user::session::ViewPrefs::show_gutter, "gutter");
            }
            Action::ToggleLineNumbers => {
                self.toggle_pref(
                    |p| &mut p.show_line_numbers,
                    crate::user::session::ViewPrefs::show_line_numbers,
                    "line numbers",
                );
            }
            // Off means nothing is folded: see the note on `Settings::folding`.
            // This view's folds, since the answer is this view's.
            Action::ToggleFolding => {
                if let Some((id, false)) =
                    self.toggle_pref(|p| &mut p.folding, crate::user::session::ViewPrefs::folding, "folding")
                {
                    self.refold(id, |folds, _, _, _| folds.clear());
                }
            }
            // Not per view, unlike the ones above: room after the last line is
            // about writing rather than about one view of one file.
            Action::ToggleScrollPastEnd => {
                self.settings_mut().scroll_past_end = !self.settings().scroll_past_end;
                let on = self.settings().scroll_past_end;
                self.set_status(format!("scroll past end {}", if on { "on" } else { "off" }));
            }
            Action::SetStickyHeaderLines { view, lines } => self.set_sticky_header_lines(view, lines),
            Action::SetTreeOrder(order) => self.settings_mut().tree_order = order,
            Action::ToggleTreeFoldersFirst => self.settings_mut().tree_folders_first ^= true,
            Action::ToggleTreeNumbers => self.settings_mut().tree_natural_numbers ^= true,
            Action::ToggleTreeStickyParents => {
                self.settings_mut().tree_sticky_parents = !self.settings().tree_sticky_parents;
                let on = self.settings().tree_sticky_parents;
                self.set_status(format!("sticky folders {}", if on { "on" } else { "off" }));
            }
            Action::ToggleSmoothScrolling => self.toggle_smooth_scrolling(),
            Action::SetCaretStyle(style) => {
                self.settings_mut().caret_style = style;
                self.set_status(format!("caret {style:?}").to_lowercase());
            }
            Action::SetSidebarSide(side) => {
                self.settings_mut().sidebar_side = side;
                self.show_sidebar();
            }
            Action::SetSidebarWidth(width) => {
                let range = crate::user::theme::SIDEBAR_WIDTH;
                self.win_mut().sidebar.width = Some(width.clamp(range.min, range.max));
            }
            // The same range `Settings::clamped` uses, so a drag and a
            // hand-edited file cannot disagree about the limits.
            Action::SetMinimapWidth(width) => self.metrics_mut().minimap_width = width.clamp(30.0, 600.0),
            Action::SetPickerWidth(width) => self.metrics_mut().picker_width = width.clamp(160.0, 900.0),
            Action::SetFontSize(size) => self.settings_mut().font_size = size.clamp(*FONT_SIZE.start(), *FONT_SIZE.end()),
            // Relative, so several wheel notches in one frame accumulate
            // instead of the last one winning.
            Action::AdjustFontSize(delta) => {
                self.settings_mut().font_size = (self.settings().font_size + delta).clamp(*FONT_SIZE.start(), *FONT_SIZE.end());
                self.set_status(format!("font size {:.0}", self.settings().font_size));
            }
            Action::SetZoom(zoom) => self.settings_mut().zoom = zoom.clamp(*ZOOM.start(), *ZOOM.end()),
            Action::AdjustZoom(delta) => {
                self.settings_mut().zoom = (self.settings().zoom + delta).clamp(*ZOOM.start(), *ZOOM.end());
                self.set_status(format!("zoom {:.0}%", self.settings().zoom * 100.0));
            }
            Action::ToggleWordWrap => self.toggle_word_wrap(),
            // Every file, each read off this thread; `user_file_read` says
            // what came of it once the last one is in.
            Action::ReloadSettings => self.reload_settings(None, w),
            Action::UserFileRead { kind, read } => self.user_file_read(kind, read, w),
            Action::UserFoldersMade => w.fs.rewatch(),
            Action::OpenSettings => self.open_settings(),
            Action::SetSetting { group, name, value } => self.set_setting(group, name, value, w),
            Action::SetSettingIn { syntax, name, value } => self.set_setting_in(syntax, name, value),
            Action::ResetSettings { group } => self.reset_settings(group, w),
            Action::CloseSettings { keep } => self.close_settings(keep, w),
            Action::FoldersChanged(folders) => self.folders_changed(folders, w),
            Action::FolderRemembered(folders) => self.folders = folders,
            Action::RememberFolder(folder) => self.remember_folder(folder, w),
            Action::ClearMissingFolders => {
                let tx = w.actions.clone();
                crate::workers::start("state", move || { let mut task = crate::state::progress::Work::new("Looking for folders that are gone").passing().start(&tx);
                    let cleared = crate::user::folders::clear_missing(|folders| {
                        let _ = tx.send(Action::FoldersChanged(folders));
                    });
                    if let Err(err) = cleared {
                        task.fail(err);
                    }
                });
            }
            Action::AddFolderDialog => self.add_folder_dialog(w),
            // The user's folder is listed off this thread, and the palette
            // opens when the list arrives.
            Action::OpenPalette(palette::Kind::ColorScheme) => {
                self.list_asked = Some((palette::Kind::ColorScheme, self.window));
                let tx = w.actions.clone();
                crate::workers::start("state", move || { let _task = crate::state::progress::Work::new("Listing color schemes").passing().start(&tx);
                    let _ = tx.send(Action::SchemesListed(crate::user::color_scheme::list()));
                });
            }
            Action::SchemesListed(entries) => {
                let palette = palette::Palette::color_scheme(entries, self.settings().scheme(self.theme.shade));
                self.list_arrived(palette);
            }
            Action::OpenPalette(palette::Kind::Font) => {
                self.list_asked = Some((palette::Kind::Font, self.window));
                crate::workers::fonts::list(&w.actions);
            }
            Action::OpenPalette(palette::Kind::Servers(language)) => {
                self.list_asked = Some((palette::Kind::Servers(language), self.window));
                let root = self.active_doc().and_then(|doc| doc.lsp_root());
                let (tx, config) = (w.actions.clone(), self.lsp_settings.clone());
                crate::workers::start("servers", move || {
                    let _task = crate::state::progress::Work::new("Listing language servers").passing().start(&tx);
                    let _ = tx.send(Action::ServersListed { language, here: crate::workers::lsp::here(&config, language, root.as_deref()) });
                });
            }
            Action::ServersListed { language, here } => self.list_arrived(palette::Palette::servers(language, &self.lsp_settings, &here)),
            Action::PickLanguageServer { language, pick, missing } => self.pick_language_server(language, &pick, missing, w),
            Action::FontsListed(families) => {
                let palette = palette::Palette::fonts(families, &self.settings().font);
                self.list_arrived(palette);
            }
            Action::SetFont(name) => {
                self.win_mut().palette = None;
                self.settings_mut().font = name;
            }
            Action::SetWindowTitle(title) => self.settings_mut().window_title = title,
            Action::SetAppearance(appearance) => self.settings_mut().appearance = appearance,
            Action::WindowDesktop(id, desktop) => {
                if let Some(win) = self.win_by_mut(id) {
                    win.geometry.desktop = Some(desktop);
                }
            }
            Action::DesktopShown(desktop) => self.desktop_shown = desktop,
            Action::SystemAppearance(is_light) => self.system_is_light = is_light,
            Action::OpenPalette(kind) => self.open_palette(kind, w),
            Action::SetColorScheme(name) => self.set_color_scheme(name),
            Action::ClosePalette => self.close_palette(),
            Action::PreviewColorScheme(name) => self.preview_color_scheme(name),
            Action::SetPaletteQuery(query) => {
                if let Some(palette) = self.win_mut().palette.as_mut() {
                    palette.set_query(query);
                }
                self.ask_project_symbols(true, w);
                self.walk_anything(w);
            }
            Action::AcceptPalette(row) => self.accept_palette(row, w),
            Action::MovePaletteSelection { by } => self.move_palette_selection(by),
            Action::SetModifiers(modifiers) => self.modifiers = modifiers,
            Action::RunCommand(command) => {
                self.win_mut().palette = None;
                self.run_command(&command, &Target::None, w);
            }
            Action::OpenUserFile(name) => self.open_user_file(name, w),
            Action::OpenUserFolder => self.open_user_folder(w),
            Action::AnswerDialog(index) => self.answer_dialog(index, w),
            Action::RestoreDefaultConfig => self.restore_default_config(),
            Action::RestoreDefaultConfigNow => self.restore_default_config_now(w),
            // Said once the reload is in, or the reload's own message would be
            // the last word about something else.
            Action::DefaultsRestored(dir) => {
                self.reload_settings(Some(format!("restored defaults in {}", dir.display())), w)
            }
            Action::AddTreeRoot(path) => self.on_add_tree_root(path, w),
            Action::ShowTreeRoot { path, window, reveal } => self.on_show_tree_root(path, window, reveal, w),
            Action::RemoveTreeRoot(path) => self.remove_tree_root(path, w),
            Action::RestoreSession(session) => self.restore_session(*session, w),
            Action::RestorePlaces(places) => self.places = *places,
            Action::RestoreHighlights(store) => {
                self.saved_highlights = *store;
                self.adopt_saved_highlights();
            }
            Action::UndoHistoryLoaded(store) => self.undo_history_loaded(*store, w),
            Action::Clipboard(op) => self.clipboard.push(ClipboardJob::Request(op, self.window)),
            Action::SelectField(id) => self.clipboard.push(ClipboardJob::SelectField(id)),
            // The clipboard is asked what it *holds* before it is asked for
            // text. A file manager's copy offers a list of files and, on this
            // desktop, no text at all — so egui, which asks for text, is handed
            // nothing and the paste goes nowhere. The worker reads the file
            // formats we already read for the sidebar, and a document takes the
            // paths; with no files on it the request goes back to egui, which
            // is still the one that knows how to read text on every platform.
            Action::PasteInto(view, indent) => {
                self.paste_indent = indent.map(|indent| (view, indent));
                crate::workers::os::paste_into(&w.actions, view)
            }
            Action::CopyText(text) => {
                self.set_status(format!("copied {text}"));
                self.clipboard.push(ClipboardJob::Text(text));
            }
            Action::FileClipboard { op, paths } => self.file_clipboard(op, paths, w),
            Action::Status(msg) => self.set_status(msg),
            Action::Task { id, step } => {
                if let Some(over) = self.tasks.apply(id, step, self.settings.background_tasks) {
                    if over.is_kept {
                        crate::logfile::said(&over.line, Some(over.took));
                    }
                    if over.is_listed {
                        self.show_in_log(&over.line, Some(over.took));
                    }
                }
            }
            Action::StopTask(id) => self.tasks.stop(id),
            Action::ShowTaskLog(id) => {
                if let Some(by) = self.tasks.get(id).and_then(|task| task.work.server.clone()) {
                    w.lsp.server(ServerOp::Log, by);
                }
            }
            Action::GitUnqueue { req } => self.git_queue.retain(|pending| pending.req != req),
            Action::CallOff { request } => match self.asks.contains_key(&request) {
                true => self.call_off(|id, _| id == request, w),
                // Asked by something that keeps a book of its own.
                false => w.lsp.cancel(request),
            },
            Action::StopFind { generation } => {
                if let Some(view) = self.find_view(generation) {
                    self.stop_shelf(view);
                }
            }
            Action::StopFindFiles { generation } => {
                if let Some(view) = self.files_view(generation) {
                    self.stop_shelf(view);
                }
            }
            Action::Quit => self.quit(false),
            Action::QuitNow { restart } => {
                self.leave(restart);
            }
            Action::Journaled(written) => self.journaled(written),
            Action::Error(msg) => self.set_status(format!("error: {msg}")),

            // ---- tabs ----------------------------------------------------
            Action::SelectTab(index) => self.select_tab(index, w),
            Action::CloseTab(index) => self.close_tab_asking(index, w),
            Action::CloseView(view) => {
                let Some((window, index)) = self.locate_view(view) else {
                    return;
                };
                self.window = window;
                self.close_last_tab(index, w);
            }
            Action::SaveAndCloseView(view) => self.save_and_close_view(view, w),
            Action::CloseOtherTabs { keep, force } => self.close_other_tabs(&keep, force, w),
            Action::CloseAllTabs => self.close_all_tabs(w),
            Action::CloseTabs(tabs) => self.close_tabs(tabs, w),
            Action::CloseTabsNow { tabs, save } => self.close_tabs_now(tabs, save, w),
            Action::PinTabs { tabs, is_pinned } => self.pin_tabs(&tabs, is_pinned),
            Action::ChooseTabs(tabs) => self.win_mut().chosen = tabs,
            Action::GatherTabs(index) => self.gather_tabs(index),
            Action::TabsToNewWindow(tabs) => self.tabs_to_new_window(&tabs, w),
            Action::Each(actions) => actions.into_iter().for_each(|action| self.apply(action, w)),
            Action::SaveTab { index, format } => self.save_tab(index, w, false, format),
            Action::SaveAllTabs => self.save_all_tabs(w),
            Action::CloneTab(index) => self.clone_tab(index),
            Action::TabToNewWindow(index) => self.tab_to_new_window(index, w),
            Action::DropTab(index) => self.drop_tab(index),
            Action::DropPaths(paths) => self.drop_paths(paths),
            Action::PathsToNewWindow(paths) => {
                if paths.is_empty() {
                    return;
                }
                let to = self.open_window();
                self.take_paths(paths, to, w);
            }
            Action::TakePaths(paths) => {
                if paths.is_empty() {
                    return;
                }
                let here = self.win().id;
                self.take_paths(paths, here, w);
            }
            Action::Carrying(carried) => self.carrying = carried,
            Action::TakeDropped(to) => self.take_dropped(to, w),
            #[cfg(any(windows, test))]
            Action::TearOff { from, index, corner } => self.tear_off(from, index, corner, w),
            Action::DropGaveUp { at_top } => self.drop_gave_up(at_top, w),
            Action::DropHandedOver => self.pending_drop = None,
            Action::NewWindow => {
                let id = self.open_window();
                self.window = id;
            }
            Action::FocusWindow(id) => self.focus_window(id),
            Action::CloseWindow(id) => self.close_window(id, w),
            Action::WindowGeometry(id, geometry) => {
                if let Some(win) = self.windows.iter_mut().find(|win| win.id == id) {
                    // Which desktop is not the frame loop's to know.
                    win.geometry = session::Geometry { desktop: win.geometry.desktop, ..geometry };
                }
            }
            // Only the frame loop can talk to the window manager, so this is
            // left for it to pick up, exactly as `should_raise` is.
            Action::DragWindow(id) => self.should_drag = Some(id),
            Action::ResizeWindow(id, direction) => self.should_resize = Some((id, direction)),
            Action::MinimizeWindow(id) => self.should_minimize = Some(id),
            Action::MaximizeWindow(id) => self.should_maximize = Some(id),
            Action::PendingKeys(id, keys) => {
                if let Some(win) = self.win_by_mut(id) {
                    win.pending_keys = keys;
                }
            }
            Action::ToggleFullscreen(id) => self.should_fullscreen = Some(id),
            // This window's stack: a tab closed here comes back here, and a
            // window with nothing to undo says so rather than reaching into
            // the one next door.
            Action::ReopenClosedTab => match self.win_mut().closed.pop() {
                None => self.set_status("no recently closed file"),
                // Git output comes back the way a restart brings it back: the
                // command run again, so the tab says what is true now rather
                // than what it said when it was shut.
                Some(session::ClosedSession { git: Some(git), view, at, .. }) => {
                    let had = self.win().tabs.len();
                    self.restore_git_tab(git, &view, w);
                    let win = self.win_mut();
                    if let Some(from) = win.active_tab.filter(|_| win.tabs.len() > had) {
                        let tab = win.tabs.remove(from);
                        let at = at.min(win.tabs.len());
                        win.tabs.insert(at, tab);
                        win.active_tab = Some(at);
                    }
                }
                Some(session::ClosedSession { path: Some(path), view, at, .. }) => {
                    // The view goes in first: the read is asynchronous, and by
                    // the time the file lands the only place that remembers
                    // where the tab was looking is here.
                    if self.doc_by_path(&path).is_none_or(|doc| self.tab_of_doc(doc).is_none()) {
                        self.reopening.insert((self.window, path.clone()), Reopening { view, at: Some(at), is_pinned: false, is_held: false });
                    }
                    self.open_path(path, w);
                }
                // Neither a path nor a command: nothing is ever pushed like
                // this, and an old session file that says so is skipped.
                Some(_) => self.set_status("no recently closed file"),
            },
            Action::ReloadTab(index) => self.reload_tab(index, w),
            Action::PathMoved { from, to } => {
                self.part_unsaved(&from, &to, w);
                self.retarget(&from, &to, w);
                self.arrived(&from, &to, w);
                self.projects_touched(&[from, to], w);
            }
            Action::SavedAs { doc, path, close } => self.saved_as(doc, path, close, w),
            Action::FileGone { path } => {
                // Our own write is about to put it back, and says so itself.
                if self.is_saving(&path) {
                    return;
                }
                if let Some(doc) = self.doc_by_path(&path).and_then(|id| self.docs.get_mut(id)) {
                    doc.gone = true;
                }
                // What it said went with it, and what it stood in for is back.
                self.user_file_moved(&path, w);
            }
            Action::KeepBuffer(path) => {
                self.conflicts.remove(&path);
            }
            // Keeps the buffer, as the question's safe answer does, and shows
            // what the disk has against it; Revert File is the way to take it.
            Action::DiffWithDisk(path) => {
                self.conflicts.remove(&path);
                match self.doc_by_path(&path).and_then(|id| self.docs.get(id)) {
                    Some(doc) => w.fs.diff_disk(path, doc.text.clone(), doc.encoding),
                    None => self.set_status("not open: nothing to compare it with"),
                }
            }
            Action::DiskDiffed { path, patch } => self.show_disk_diff(path, patch, w),
            Action::RevertHunk { view, at } => self.ask_base_hunks(view, at, w),
            Action::StageHunk { view, at } => self.stage_hunk(view, at, w),
            Action::HunksStaged { doc, count } => self.hunks_staged(doc, count),
            Action::GitCompared { doc, path, version, base, changed } => self.git_compared(doc, &path, version, base, changed),
            Action::SetEncoding { view, encoding, reopen, confirmed } => {
                self.set_encoding(view, encoding, reopen, confirmed, w)
            }
            Action::BaseHunks { view, at, version, hunks } => self.revert_hunks(view, at, version, hunks, w),
            Action::ReloadPath(path) => self.reload_path(path, w),
            Action::MoveTab { from, to } => {
                if from < self.win().tabs.len() && to < self.win().tabs.len() && from != to {
                    let tab = self.win_mut().tabs.remove(from);
                    self.win_mut().tabs.insert(to, tab);
                    self.win_mut().active_tab = Some(to);
                }
            }
            Action::ScrollTabs { group, dx } => {
                let groups = &mut self.win_mut().groups;
                groups.set_scroll(group, (groups.scroll(group) + dx).max(0.0));
            }
            Action::FocusGroup(group) => self.focus_group(group, w),
            Action::SplitTabs { tabs, beside, edge } => self.split_tabs(&tabs, beside, edge, w),
            Action::TabsToGroup { tabs, group, before } => self.move_to_group(&tabs, group, before, w),
            Action::ShareSplit { after, share } => self.share_split(after, share),
            Action::NewFile => self.open_blank(),
            Action::ShowLog => self.show_log(),
            Action::ShowOutline(view) => self.show_outline(view, w),
            Action::OpenAnything(prefix) => {
                let rows = palette::Palette::file_rows(&self.open_paths(), &self.folders());
                self.win_mut().palette = Some(palette::Palette::anything(prefix, rows));
                self.walk_anything(w);
            }
            Action::GoAnywhere { path, rest } => self.go_anywhere(path, rest, w),
            Action::ExpandSelection(view) => self.expand_selection(view, w),
            Action::ShrinkSelection(view) => self.shrink_selection(view),
            Action::Acknowledgements => self.acknowledgements(w),
            Action::ShowText { label, text, syntax } => self.show_text(label, text, syntax, w),
            Action::Launched { launch, held } => self.launched(*launch, held, w),
            Action::RestoreBuffer { path, text, disk } => match path {
                // Its file is the wrong text — the session file has the newer
                // one — so the claim still happens and the read does not: the
                // text is put down when the claim comes back.
                Some(path) => {
                    // One file, one buffer: a second window's tab onto the
                    // same file is a second view of the text already restored,
                    // never a second copy of it.
                    if self.doc_by_path(&path).is_none() {
                        self.restoring.insert(path.clone(), Unsaved { text, disk });
                    }
                    self.open_path(path, w);
                }
                // Nothing on disk ever held this. It is a document the moment
                // it is made, and unsaved from the first frame.
                None => {
                    let doc = self.docs.insert(Document::ending_in(None, Rope::from_str(&text), self.settings().new_line_ending));
                    if let Some(document) = self.docs.get_mut(doc) {
                        // Nothing on disk has ever held this text, so there is
                        // no state it could be undone back into agreement
                        // with: dirty from the first frame, and until saved.
                        document.history.never_saved();
                    }
                    self.open_doc_tab(doc);
                    self.request_highlight(doc, w);
                }
            },
            Action::OpenPath(path) => self.open_path(path, w),
            Action::OpenPaths(paths) => self.on_open_paths(paths, w),
            // What the carets are standing on. Two halves: the names come out
            // of the text here, because only this thread has the rope, and
            // where they *are* is asked of the fs worker, because that is the
            // filesystem and the filesystem never happens on this thread.
            Action::OpenUnderCursors(view) => self.open_under_cursors(view, w),
            Action::OpenLinkAt { view, at } => self.open_link_at(view, at, w),
            Action::ProbeLink { view, start, end } => self.probe_link(view, start, end, w),
            Action::LinkProbed { view, start, end, version, found } => {
                // Only the question that is still open — the pointer may have
                // moved to another name, or the text may have been edited out
                // from under this one, while the worker was answering.
                if let Some(probe) = self.link_probe.as_mut()
                    && probe.about(view, start, end, version) {
                        probe.found = Some(found);
                        // The newer answer, so the underline agrees with it.
                        if let Some(document::LinkTarget::Path(spec)) = self.doc_of(view).and_then(|doc| doc.link_at(start)).map(|link| link.2)
                            && let Some(view) = self.views.get_mut(&view)
                        {
                            view.names.correct(spec.text, found);
                        }
                    }
            }
            Action::AskNames { view, names } => self.ask_names(view, names, w),
            Action::NamesFound { view, from, found } => {
                self.asking_names.remove(&view);
                if let Some(view) = self.views.get_mut(&view) {
                    view.names.accept(from, found);
                }
            }
            Action::CommentFound { request, comment } => self.comment_found(request, comment, w),
            Action::WordUndeclared { request } => drop(self.chases.remove(&request)),
            Action::WordLocated { request, path, at } => self.word_located(request, path, at, w),
            Action::PathsResolved { found, missed } => self.paths_resolved(found, missed, w),
            Action::OpenInNewWindow(path) => self.open_in_new_window(path, w),
            Action::OsOpen(paths) => crate::workers::os::open(&w.actions, paths),
            Action::OsOpenUrl(url) => crate::workers::os::open_url(&w.actions, url),
            Action::OsOpenWith(paths) => crate::workers::os::open_with(&w.actions, paths),
            Action::OpenInBrowser(paths) => self.open_in_browser(paths, w),
            Action::RunTool { name, paths } => self.run_tool(name, paths, w),
            Action::RevealInFileManager(paths) => crate::workers::os::reveal(&w.actions, paths),
            Action::GotoSymbol {
                path,
                line,
                character,
                end_line,
                end_character,
                from,
            } => self.goto_symbol(path, crate::workers::lsp::Span { line, character, end_line, end_character }, from, w),
            Action::ClearSymbolMark => self.win_mut().marked_symbol = None,
            Action::RevealLocation { path, line, col, utf16, from } => self.reveal_location(path, line, col, utf16, from, w),
            Action::OpenFileDialog => self.open_file_dialog(w),
            Action::AskForFolder(then) => self.ask_for_folder(then, w),
            Action::OpenFolderDialog => self.open_folder_dialog(w),
            Action::OpenFolder(root) => self.open_folder(root, w),
            Action::Save { format } => self.save_active(w, false, format),
            Action::SaveAs(index) => self.save_tab(index, w, true, true),
            Action::SetLanguage(language) => self.set_language(language, w),
            Action::SetSyntax(name) => self.set_syntax(name, w),
            Action::PinSyntax(name) => self.pin_syntax(name, w),
            Action::ToggleSyntaxWrap(syntax) => {
                self.toggle_syntax_pref(syntax, "word_wrap", "wrap")
            }
            Action::ToggleSyntaxStickyHeaders(syntax) => {
                self.toggle_syntax_pref(syntax, "sticky_headers", "pin their headers")
            }
            Action::ToggleSyntaxFormat(syntax) => self.toggle_syntax_format(syntax, w),
            Action::ToggleAutoEdit { syntax, setting } => self.toggle_auto_edit(syntax, setting),
            Action::SetSyntaxIndent { syntax, tabs } => {
                self.settings_mut().say_in(&syntax, "indent_with_tabs", tabs.map(Into::into));
                self.set_status(match tabs {
                    Some(true) => format!("{syntax} files indent with tabs"),
                    Some(false) => format!("{syntax} files indent with spaces"),
                    None => format!("{syntax} files indent however they are written"),
                });
            }
            Action::SetSyntaxTabWidth { syntax, width } => {
                self.settings_mut().say_in(&syntax, "tab_width", width.map(|width| width.clamp(1, 16).into()));
                self.set_status(match width {
                    Some(width) => format!("a tab is {width} columns in {syntax} files"),
                    None => format!("a tab in {syntax} files is as wide as anywhere else"),
                });
            }
            Action::SyntaxesListed { names, identity, warnings } => {
                self.syntaxes_loading = false;
                self.say_syntax_warnings(warnings);
                self.syntax_names = names;
                self.syntaxes_identity = identity;
                self.adopt_saved_highlights();
            }

            // ---- editor --------------------------------------------------
            Action::Edit { tab, op } => self.edit(tab, op, w),
            Action::Copied(copied) => self.copied = Some(copied).filter(|copied| copied.lines || copied.parts.len() > 1),
            Action::MoveCursor {
                tab,
                motion,
                extend,
            } => self.move_cursor(tab, motion, extend),
            Action::PlaceCursor { tab, pos, extend } => self.place_cursor(tab, pos, extend),
            Action::AddCaret { tab, pos } => self.add_caret(tab, pos),
            Action::AddCaretVertical { tab, down } => self.add_caret_vertical(tab, down),
            Action::Navigate {
                back,
                across_files,
                edits,
            } => self.navigate(back, across_files, edits, w),
            Action::SplitIntoLines { tab } => self.split_into_lines(tab),
            Action::CollapseCarets { tab } => {
                if let Some(view) = self.views.get_mut(&tab) {
                    view.collapse();
                }
            }
            Action::ShowMenu => self.win_mut().is_menu_due = true,
            Action::MenuShown => self.win_mut().is_menu_due = false,
            Action::PasteSelection { tab, pos, text } => {
                self.apply(Action::PlaceCursor { tab, pos, extend: false }, w);
                // As it is, whatever was copied here with the same words.
                let copied = Copied { parts: vec![text], lines: false };
                self.apply(Action::Edit { tab, op: EditOp::PasteCopied { copied, indented: false } }, w);
            }
            Action::DropSelection { tab, held, to, copy } => self.drop_selection(tab, (held, to), copy, w),
            Action::SelectAll { tab } => self.select_all(tab),
            Action::InvertSelection { tab } => self.invert_selection(tab),
            Action::ExtendCursor { tab, pos } => self.extend_cursor(tab, pos),
            Action::ExtendCursorLines { tab, pos } => self.extend_cursor_lines(tab, pos),
            Action::ExtendCursorWords { tab, pos } => self.extend_cursor_words(tab, pos),
            Action::SelectWord { tab, pos, add } => self.select_word(tab, pos, add),
            // Find what is selected somewhere else and select that too. The
            // work is in `occurrences`; this only hands it the rope.
            Action::SelectOccurrence { tab, mode } => self.select_occurrence(tab, mode, w),
            Action::SelectLine { tab, pos, add } => self.select_line(tab, pos, add),
            Action::Fold { tab, at, how } => self.fold(tab, at, how, w),
            Action::StringsFound { doc, version, lines } => self.strings_found(doc, version, lines, w),
            Action::BlocksFound { doc, version, view, blocks } => {
                if self.docs.get(doc).is_some_and(|doc| doc.version == version) && self.views.get(&view).is_some_and(|view| view.doc == doc) {
                    self.refold(view, |folds, text, version, tab_width| {
                        for (head, end) in blocks {
                            // Two carets may have been in one block.
                            if folds.fold_at(head).is_some() {
                                continue;
                            }
                            // One nobody closed goes to the end of the file, and
                            // there the indentation knows better.
                            let unclosed = crate::syntax::blocks::last_line(text, head, text.len_lines()) == Some(end);
                            match fold::extent(text, tab_width, head) {
                                Some(read) if unclosed || end <= read => folds.fold(text, version, head, read),
                                _ => folds.fold_told(text, version, head, end),
                            }
                        }
                    });
                }
            }
            Action::FoldLevel { tab, level } => self.fold_level(tab, level, w),
            Action::LevelFound { tab, version, level, blocks } => self.level_found(tab, version, level, blocks, w),
            Action::UnfoldAll { tab } => self.refold(tab, |folds, _, _, _| folds.clear()),
            Action::NextDiagnostic { tab, severity, back } => {
                self.go_to_diagnostic(tab, severity, back)
            }
            Action::ShowProblems => self.show_problems(),
            Action::CheckProject { view } => self.check_project(view, w),
            Action::ProjectChecked { by, checking } => self.project_checked(by, checking),
            Action::NextMisspelling { tab, back } => self.go_to_misspelling(tab, back),
            Action::SwitchCompanion(view) => self.switch_companion(view, w),
            Action::CompanionFound { from, found } => match found {
                Some(path) => self.open_path(path, w),
                None => {
                    let name = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.set_status(format!("no companion file for {name}"));
                }
            },
            Action::Undo { tab } => self.undo_redo(tab, true, w),
            Action::Redo { tab } => self.undo_redo(tab, false, w),
            Action::LspQuery { view, kind, at, auto } => self.on_lsp_query(view, kind, at, auto, w),
            Action::LaidOut { request, laid } => self.laid_out(request, laid, w),
            Action::LayOut { view } => self.lay_out(view, w),
            Action::ClosePopup => self.close_popup(w),
            Action::CloseAllPopups => self.close_popups_from(0, w),
            // One off a completion's page stays the pointer's: with the keyboard
            // in it the list it hangs from would go, and it with that.
            Action::PinPopup { view } if self.hangs_off_page(view) => {}
            Action::PinPopup { view } => {
                if let Some(popup) = self.win_mut().popups.iter_mut().find(|p| p.id == view) {
                    popup.transient = false;
                }
            }
            Action::TurnOverload { view, back } => self.turn_overload(view, back, w),
            Action::ResizePopup { view, w, h, above } => {
                if let Some(popup) = self.win_mut().popups.iter_mut().find(|p| p.id == view) {
                    popup.width = w.or(popup.width);
                    popup.above = h.map(|_| above).or(popup.above);
                }
                // How big a popup may get is a preference, not a property of
                // the one that happened to be dragged: the next opens no
                // bigger than this, and smaller whenever it has less to show.
                let metrics = self.metrics_mut();
                metrics.popup_width = w.or(metrics.popup_width);
                metrics.popup_height = h.or(metrics.popup_height);
            }
            Action::ShowLineProblems { view, line } => self.show_line_problems(view, line, w),
            Action::ClosePopupsOf { view } => {
                if let Some(index) = self.win().popups.iter().position(|p| p.origin == view) {
                    self.close_popups_from(index, w);
                }
            }
            Action::OfferInstall { view } => self.offer_install(view, w),
            Action::PickServer { view, index } => self.pick_server(view, index),
            Action::LspServer { view, op } => self.lsp_server(view, op, w),
            Action::LspLog { by, server, log } => self.show_lsp_log(by, server, log, w),
            Action::LspQuestion { asked, message, choices } => self.ask_for_server(asked, message, choices, w),
            Action::LspAnswer { asked, choice } => w.lsp.answer(asked, choice),
            Action::LspProcessEnded(pid) => self.forget_server_questions(pid),
            Action::UpdateSyntaxes => self.update_syntaxes(w),
            Action::InstallLanguageTool => self.install_language_tool(w),
            Action::UninstallLanguageTool => w.prose.uninstall(),
            Action::LanguageToolMissing(missing) => self.language_tool_missing = missing,
            Action::RunShelf { view } => self.run_shelf(view, w),
            Action::StopShelf { view } => self.stop_shelf(view),
            Action::DismissShelf { view } => self.dismiss_shelf(view),
            Action::InstallOutput { job, line } => self.append_to_job(job, &line, w),
            Action::InstallFinished { job, ok, stopped, detail } => match job {
                Job::Server(language) => self.install_finished(language, ok, stopped, &detail, w),
                Job::Syntaxes => self.syntaxes_finished(ok, &detail, w),
                Job::LanguageTool => self.language_tool_installed(ok, stopped, &detail, w),
            },
            Action::Scroll { tab, dx, dy } => self.scroll(tab, dx, dy, w),
            Action::ScrollTo { tab, y, x, follow } => self.scroll_to(tab, y, x, follow, w),
            // The same request an arrival makes, answered by the frame that
            // knows how many rows the view holds.
            Action::CenterCaret { tab } => {
                if let Some(view) = self.views.get_mut(&tab) {
                    view.follow_cursor = true;
                    view.center_cursor = true;
                }
            }
            // The caret came back into view by itself — the text moved under
            // it, or the user scrolled back to where they were typing — so
            // this view follows it again. Dropped when the view has scrolled
            // since the frame that said so, because then it is an answer about
            // a screen that is already gone.
            Action::FollowCaret { tab, y, x } => {
                if let Some(view) = self.views.get_mut(&tab)
                    && view.scroll_y == y && view.scroll_x == x {
                        view.follow_cursor = true;
                    }
            }
            Action::ViewportRows { tab, rows, tail, cols } => self.viewport_rows(tab, rows, tail, cols),
            Action::HighlightWindow { tab, lines } => self.highlight_window(tab, lines, w),
            Action::GotoLine { tab, line } => self.goto_line(tab, line),

            // ---- file tree -----------------------------------------------
            Action::ToggleDir { root, path } => self.toggle_dir(root, path, w),
            Action::SelectPath { root, path, mode } => self.select_path(root, path, mode),
            Action::TreeAskDone => self.tree_mut().ask_done(),
            Action::TreeMove { back, extend } => self.tree_move(back, extend),
            Action::TreeExpand => self.tree_expand(w),
            Action::TreeCollapse => self.tree_collapse(w),
            Action::TreeOpenSelection => {
                // Every picked row, not just the one the cursor is on: the
                // selection is what the tree acts on everywhere else, and
                // opening four files is what picking four files was for.
                let paths = self.tree().targets();
                // Folders open and shut, files open: `OpenPaths` is that rule
                // already, and it is the rule a double click has always taken.
                self.apply(Action::OpenPaths(paths), w);
            }
            Action::TreeSeek { prefix, restart } => self.tree_seek(prefix, restart),
            Action::CaretsFound { view, version, was, found } => self.carets_found(view, version, &was, found, w),
            Action::TreeSelectAll => self.tree_select_all(),
            Action::FocusPane(pane) => {
                if pane == Pane::Sidebar {
                    // Asking for the sidebar is asking to see it: the tree is
                    // what is in it, and there is nothing else it could be
                    // showing instead.
                    self.show_sidebar();
                }
                self.win_mut().pane = pane;
            }
            Action::RevealInTree(path) => self.reveal_in_tree(path, w),
            Action::NewFileIn(dir) => self.ask_for_name(w, dir, false),
            Action::NewFolderIn(dir) => self.ask_for_name(w, dir, true),
            Action::RenamePath(path) => self.rename_path(path, w),
            Action::DuplicatePath(path) => self.duplicate_path(path, w),
            Action::DeletePaths(paths) => self.delete_paths(paths),
            Action::TrashPaths(paths) => self.remove_files(paths, false, w),
            Action::TrashUnavailable { paths, reason } => self.trash_unavailable(paths, reason),
            Action::DeletePathsPermanently(paths) => self.remove_files(paths, true, w),
            Action::PathsDeleted(paths) => {
                self.close_deleted(&paths, w);
                self.left_for_good(paths, w);
            }
            Action::PathsCreated(paths) => w.lsp.created(paths),
            Action::CreatePath { path, dir } => w.fs.create(path, dir),
            Action::MovePath { from, to } => self.move_files(vec![(from, to)], w),
            Action::CopyPathTo { from, to } => w.fs.copy(from, to),
            Action::PastePaths { cut, items, conflicts, confirmed: false } => {
                self.ask_paste(cut, items, conflicts)
            }
            Action::PastePaths { cut, items, conflicts, confirmed: true } => self.paste_paths(cut, items, conflicts, w),
            Action::RefreshTree => self.refresh_tree(w),

            // ---- search --------------------------------------------------
            Action::StartSearch { scopes } => self.start_find(scopes, w),
            Action::ReplaceAll { view } => self.replace_all(view, w),
            Action::ConfirmReplaceAll { view } => self.confirm_replace_all(view, w),
            Action::ResumeSearch { view, go } => self.resume_search(view, go),

            Action::FindFilesNamed { scopes } => self.find_files_named(scopes, w),
            Action::FindInFile { view, pick } => self.find_in_file(view, pick),
            Action::FindStep { view, forward } => self.find_step(view, forward, w),
            Action::ReplaceNext { view } => self.replace_next(view, w),
            Action::TogglePreserveCase { view } => self.toggle_preserve_case(view),
            Action::ToggleWholeWord { view } => self.match_otherwise(view, |how| how.whole_word = !how.whole_word, w),
            Action::ToggleRegex { view } => self.match_otherwise(view, |how| how.regex = !how.regex, w),
            Action::ToggleChoice { view, choice } => self.toggle_choice(view, choice, w),
            Action::ToggleContext { view } => {
                if let Some(shelf::Kind::Find(find)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                    find.context = !find.context;
                    self.search_context = find.context;
                    self.ask_again(view, w);
                }
            }
            Action::ToggleInSelection { view } => self.toggle_in_selection(view),
            Action::ShelfHistory { view, older } => self.shelf_history(view, older),
            Action::BreakShelfLine { view } => self.breaks_line = Some(view),
            Action::ShelfLineBroken => self.breaks_line = None,
            Action::FindMatches { view } => self.request_matches(view, w),
            Action::Matched { view, version, matches } => self.matched(view, version, matches, w),
            Action::Sought { view, version, query, from, hit } => self.sought(view, version, query, from, hit),
            Action::SetShelfQuery { view, text } => self.on_set_shelf_query(view, text),
            Action::SetShelfReplacement { view, text } => {
                if let Some(field) = self.shelves.get_mut(&view).and_then(|s| s.replace.as_mut()) {
                    field.text = text;
                }
            }
            Action::SetShelfInclude { view, text } => {
                if let Some(shelf::Kind::Find(find)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                    find.include = text;
                }
            }
            // Read when the search is next run, as the box of files is. A
            // number typed is context asked for, so it ticks the box beside it.
            Action::SetShelfContext { view, lines } => {
                if let Some(shelf::Kind::Find(find)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                    find.context_lines = lines.map(|lines| lines.min(crate::user::find::MAX_CONTEXT));
                    if lines.is_some() {
                        find.context = true;
                        self.search_context = true;
                    }
                    let running = self.shelves.get(&view).is_some_and(|s| s.busy);
                    self.rebuild_find_shelf(view, running);
                }
            }
            Action::SetShelfMode { view, mode } => self.set_shelf_mode(view, mode, w),
            Action::ToggleShelfCase { view } => match self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                Some(shelf::Kind::Files(files)) => {
                    files.case = !files.case;
                    self.find_case = files.case;
                    self.ask_again(view, w);
                }
                _ => self.match_otherwise(view, |how| how.case = !how.case, w),
            },
            Action::ShelfFieldFocused { view } => {
                if let Some(field) = self.shelves.get_mut(&view).and_then(|s| s.field.as_mut()) {
                    field.grab = false;
                }
            }

            // ---- worker replies ------------------------------------------
            Action::FontRead { wanted, faces } => self.font_read(wanted, faces),
            Action::GlyphFont(font) => self.glyph_fonts.push(font),
            Action::UserFoldersFound { folders, files, links } => {
                self.doc_watches_due |= self.user_folders.links != links;
                self.user_folders.links = links;
                self.user_folders_found(folders, files, w)
            }
            Action::DirListed { path, listing } => {
                let missing = listing.is_missing();
                let was = self.tree_cache.listing(&path).is_some_and(|listing| listing.is_missing());
                self.tree_cache.listed(path.clone(), listing);
                if missing != was && self.windows.iter().any(|win| win.tree.is_root(&path)) {
                    self.sync_tree_watches(w);
                    // It may have come back before anything was watching for it.
                    if missing {
                        self.list_dir(path.clone(), w);
                    } else {
                        self.list_shown(|dir| dir != path && dir.starts_with(&path), w);
                    }
                }
                // The disk moved while this listing was out: ask once more,
                // now, rather than leaving a row saying what was true two
                // events ago.
                if self.tree_cache.went_stale(&path) {
                    self.list_dir(path, w);
                }
            }
            Action::PathClaimed { path, elsewhere } => {
                // Claimed for a buffer that has its text, which may be closed
                // by now. Only the lines of a result are read on this answer.
                if elsewhere || self.linking.contains(&path) {
                    self.path_claimed(path, elsewhere, w);
                }
            }
            Action::PathFound { asked, path, folder, elsewhere } => {
                self.path_found(asked, path, folder, elsewhere, w)
            }
            Action::FileFailed { path, .. } if self.has_left(&path) => {}
            Action::FileFailed { path, error } => {
                self.keep_unread(&path);
                self.abandon_open(&path);
                // The claim was taken on the way in and bought nothing, so it
                // goes back: a file this window never opened must not be a file
                // no other window may open.
                w.ipc.retract(path);
                self.set_status(error);
                self.replace_when_ready(w);
            }
            Action::FileIsBinary { path } => self.file_is_binary(path, w),
            Action::PictureRead { path, picture } => self.picture_read(path, *picture, w),
            Action::FileLoaded { path, text, disk } => self.file_loaded(path, text, disk, w),
            Action::MenuOpened { target, is_about_git } => self.menu_opened(target, is_about_git, w),
            Action::MenuAsksGit => self.menu_asks_git(w),
            Action::MenuRepos { request, repos } => self.menu_repos(request, repos),
            Action::MenuStanding { request, standing } => self.menu_standing(request, standing),
            Action::CompareWith(paths) => self.compare_with(paths, w),
            Action::GitRun { op, paths, confirmed } => {
                self.git_run(op, paths, confirmed, None, w)
            }
            Action::GitRunIn { op, paths, repos, confirmed, from, window } => {
                if self.win_by(window).is_some() {
                    self.window = window;
                }
                self.git_run_in(op, paths, repos, confirmed, from, w)
            }
            Action::GitOutput { req, chunk } => self.git_output(req, chunk, w),
            Action::GitFinished { req, outcome } => self.git_finished(req, outcome, w),
            Action::CancelGit => self.git_cancel(),
            Action::GitBranchesListed { req, branches, ok, detail } => {
                self.git_branches_listed(req, branches, ok, &detail)
            }
            Action::GitBranch { dir, branch } => self.git_branch(dir, branch),
            Action::FileReloaded { path, text, disk, compared } => self.file_reloaded(path, text, disk, compared, w),
            Action::FsLostTrack => self.fs_lost_track(w),
            // What the file held when we looked, for a buffer that never read
            // it: only if nothing better is known by now, since a save or a
            // reload that landed while this was in flight is the newer truth.
            Action::FileMark { path, mark } => {
                if let Some(doc) = self.doc_by_path(&path).and_then(|id| self.docs.get_mut(id))
                    && doc.disk.is_none() {
                        doc.disk = Some(mark);
                    }
            }
            // A file of ours has been written, and this is what it holds. The
            // notification it causes arrives a debounce later and finds this
            // mark waiting for it.
            Action::SchemeLoaded { asked, scheme, errors, announce } => {
                self.scheme_loaded(asked, *scheme, errors, announce)
            }
            Action::IconDrawn { plate, icon } => {
                self.icon_drawing = false;
                self.icon = Some((plate, icon));
            }
            Action::UserFileWritten { path, mark } => {
                self.user_marks.insert(path, mark);
            }
            Action::FileDiffers { path, disk } => self.file_differs(path, disk, w),
            Action::FileSaved { save, path, disk, made } => self.file_saved(save, path, disk, made, w),
            Action::SaveFailed { save, path, error, is_denied } => {
                let path = self.saving.remove(&save).map_or(path, |saved| saved.path);
                // Nothing was written, so nothing that was waiting for it may
                // happen — least of all a tab closing over changes still only
                // in memory.
                let close = self.close_after_save.remove(&path).unwrap_or_default();
                self.set_status(format!("error: {error}"));
                if is_denied && self.doc_by_path(&path).is_some() {
                    let named = path.display().to_string();
                    let save = dialog::Button::new("Save as Administrator", Action::SaveAsAdministrator { path, close });
                    self.ask(
                        dialog::Dialog::confirm("Save as administrator", "This file was not saved: the system does not let you write it. An administrator can.", save).about([named]),
                    );
                }
            }
            Action::SaveAsAdministrator { path, close } => {
                if let Some(doc) = self.doc_by_path(&path) {
                    self.close_after_save.entry(path).or_default().extend(close);
                    self.write_doc_as(doc, None, true, w);
                }
            }
            #[cfg(target_os = "linux")]
            Action::NoFileDialog(why) => self.ask(dialog::Dialog {
                title: "No file dialog".into(),
                message: format!(
                    "The desktop has no dialog for choosing a file or a folder. Murci asks xdg-desktop-portal for one, which also needs \
                     the backend of your desktop, and then zenity. Install either.\n\n{why}"
                ),
                paths: Vec::new(),
                buttons: vec![dialog::Button::cancel("Close")],
                default: 0,
                cancel: 0,
            }),
            Action::ConfigRead { path, config } => self.config_read(path, config),
            Action::EncodingFound { path, encoding } => self.encoding_found(path, encoding),
            Action::FsChanged(paths) => self.fs_changed(paths, w),
            Action::SearchResults { generation, files, left_out, done } => {
                self.found_in_files(generation, files, left_out, done)
            }
            Action::SearchPaused { generation, matches } => self.search_paused(generation, matches),
            Action::FilesNamed {
                generation,
                paths,
                done,
            } => self.files_named(generation, paths, done),
            Action::Highlights {
                doc,
                version,
                syntax,
                rules,
                map,
                done: false,
            } => self.coloured_so_far(doc, version, syntax, rules, map, w),
            Action::Highlights {
                doc,
                version,
                syntax,
                rules,
                map,
                done: true,
            } => self.coloured(doc, version, syntax, rules, map, w),
            Action::SyntaxNamed { doc, syntax, rules, walking } => self.syntax_named(doc, syntax, rules, walking, w),
            Action::MoveRoot { path, to } => {
                self.win_mut().tree.move_root(&path, to);
            }
            Action::SetIndentTabs { view, tabs } => {
                // The document's, not the view's: two tabs onto one file are
                // one file, and a file indents one way.
                if let Some(doc) = self.views.get(&view).map(|v| v.doc)
                    && let Some(doc) = self.docs.get_mut(doc) {
                        doc.chosen.indent.tabs = Some(tabs);
                    }
            }
            Action::SetTabWidth { view, width } => {
                let width = width.clamp(1, 16);
                // A file that says its own width, or whose syntax does, is the one this is about.
                let doc = view.and_then(|view| self.views.get(&view)).map(|view| view.doc);
                let doc = doc.filter(|doc| self.docs.get(*doc).is_some_and(|doc| {
                    let of_syntax = doc.syntax.as_deref().and_then(|syntax| self.settings().said_in(syntax, "tab_width"));
                    self.indent_said(doc).width.is_some() || of_syntax.is_some()
                }));
                match doc.and_then(|doc| self.docs.get_mut(doc)) {
                    Some(doc) => doc.chosen.indent.width = Some(width),
                    None => self.settings_mut().tab_width = width,
                }
            }
            Action::SetLineEnding { view, ending } => {
                if let Some(doc) = self.views.get(&view).map(|v| v.doc).and_then(|doc| self.docs.get_mut(doc)) {
                    doc.chosen.ending = true;
                }
                self.set_line_ending(view, ending, w)
            }
            Action::ShowScope { view, at } => {
                self.ask_scope(view, at, crate::state::action::ScopeAsk::Show, w)
            }
            Action::PickScopeColor { view, at } => {
                self.ask_scope(view, at, crate::state::action::ScopeAsk::PickColor, w)
            }
            Action::CustomizeColorScheme => self.customize_color_scheme(w),
            Action::InsertUuid(view) => self.insert_uuid(view, w),
            Action::ScopeAt {
                doc,
                version,
                view,
                at,
                syntax,
                scopes,
                ask,
            } => match ask {
                crate::state::action::ScopeAsk::Show => {
                    self.show_scope(doc, version, view, at, syntax, scopes, w)
                }
                crate::state::action::ScopeAsk::SkipProse => {
                    self.skip_prose_scope(doc, version, &scopes, w)
                }
                crate::state::action::ScopeAsk::PickColor => {
                    self.pick_scope_color(doc, version, view, at, &scopes)
                }
                crate::state::action::ScopeAsk::ProseScopes => {
                    self.hold_scopes(doc, version, view, at, scopes)
                }
                crate::state::action::ScopeAsk::Complete { typed, letters } => {
                    self.complete_in_scope(doc, version, view, at, &scopes, typed, letters, w)
                }
            },
            Action::Diagnostics { by, path, version, said, items } => self.diagnostics(&by, path, version, said, items),
            Action::Corrections { doc, version, items } => {
                // About text that has changed since: it was sent again, and what
                // is held has moved with the text.
                if let Some(document) = self.docs.get_mut(doc).filter(|document| document.version == version) {
                    document.corrections.accept(version, items);
                }
            }
            Action::ShowReport { view, at, pointer } => self.show_report(view, at, pointer, w),
            Action::CloseReport => self.win_mut().report = None,
            Action::PickColor { view, at, pointer } => self.pick_color(view, at, pointer),
            Action::ColorPicked { rgba } => self.color_picked(rgba, w),
            Action::ClosePicker => self.close_picker(),
            Action::ToggleLanguageTool => self.toggle_language_tool(w),
            Action::ApplyCorrection { view, at, index } => {
                // The question has been answered, so the box asking it goes.
                self.win_mut().report = None;
                self.apply_correction(view, at, index, w)
            }
            Action::IgnoreWord { view, at } => self.ignore_word(view, at, w),
            Action::ToggleFileChecked { view } => self.toggle_file_checked(view, w),
            Action::FramePicture { view, framing } => {
                if let Some(view) = self.views.get_mut(&view) {
                    view.framing = framing;
                }
            }
            Action::ShowEmoji => {
                #[cfg(target_os = "macos")]
                crate::workers::os::macos::show_emoji();
            }
            #[cfg(any(test, target_os = "macos"))]
            Action::TextReplacements(replacements) => self.text_replacements = replacements,
            Action::ToggleFollowFile(doc) => self.toggle_follow_file(doc, w),
            #[cfg(any(test, not(target_os = "macos")))]
            Action::SystemTextScale(scale) => self.system_text_scale = scale.clamp(0.5, 3.0),
            Action::ToggleSyntaxChecked { view } => self.toggle_syntax_checked(view, w),
            Action::IgnoreRule { view, at } => self.ignore_rule(view, at, w),
            // Which scope, exactly, is a question for the colourer: the
            // correction knows the term out of `scopes` that called it prose —
            // `comment`, the whole of every language's comments — and what the
            // user is looking at is one kind of text inside it. So the stack at
            // that character is asked for, and `skip_prose_scope` is the
            // answer. A frame later, which is what it costs not to have held a
            // stack for every mark on screen against the chance of a click.
            Action::SkipScope { view, at } => {
                self.win_mut().report = None;
                self.ask_scope(view, Some(at), crate::state::action::ScopeAsk::SkipProse, w);
            }
            // The same answer, said by the user instead of worked out for
            // them: a term they read in the menu and chose. Nothing to check
            // it against and nothing to wait for — the stack it came out of
            // was drawn on screen, and what is being written down is what was
            // clicked.
            Action::SkipScopeTerm { term } => {
                self.win_mut().report = None;
                let mut config = (*self.language_tool).clone();
                config.skip_scope(&term);
                self.set_language_tool(config, w);
                self.save_language_tool(w);
                self.set_status(format!("not checking {term}"));
            }
            Action::LspStatusChanged { by, status } => {
                if !matches!(status, LspStatus::Running(_)) {
                    self.forget_elsewhere(&by);
                }
                if let Some(said) = status.noted() {
                    // By the name it ran under, which the new one may not say.
                    let name = status.name().unwrap_or_else(|| self.name_of(&by));
                    crate::logfile::note(format!("{}: {said}", in_project(name, &by)));
                }
                self.lsp.insert(by, status);
            }
            Action::LspRetired(by) => {
                crate::logfile::note(format!("{}: no longer needed", in_project(self.name_of(&by), &by)));
                self.forget_elsewhere(&by);
                self.lsp.remove(&by);
            }
            Action::ProjectFound { path, language, root, set_up, inside } => {
                self.search_project_in(&path, language, inside, w);
                self.project_found(path, language, root, set_up, w)
            }
            Action::LspAble { by, able } => {
                self.able.insert(by, able);
            }
            Action::DescribeCompletion { view, index } => self.describe_completion(view, index, w),
            Action::MoveCompletion { by } => {
                if let Some(session) = self.win_mut().completion.as_mut() {
                    session.move_by(by);
                }
                self.close_popups_of_pages(w);
            }
            Action::AcceptCompletion { index } => self.accept_completion(index, w),
            Action::CloseCompletion => {
                let window = self.window;
                self.end_completions(|win| win.id == window, w);
            }
            Action::LspSaid { by, text } => self.lsp_said(&by, text),
            // A manifest may have been made meanwhile, and anything else a
            // server reads.
            Action::Returned => {
                // Whatever was done elsewhere may have made or removed files.
                self.files_moved += 1;
                let shown: Vec<DocId> = self.shown_told.keys().copied().collect();
                for doc in shown {
                    self.project_again(doc, w);
                    // What it is in may have been opened there.
                    let may_be_there = |document: &Document, by: &Key| matches!(self.lsp_status(by), LspStatus::Failed(_)) && (!document.lsp_open() || self.servers.is_elsewhere(&by.0));
                    let again: Vec<Key> = self.docs.get(doc).into_iter().flat_map(|document| self.servers_of(document).into_iter().filter(|by| may_be_there(document, by))).collect();
                    if !again.is_empty() {
                        // As if it had never been tried.
                        self.lsp.retain(|by, _| !again.contains(by));
                        self.announce_if_shown(doc, w);
                    }
                }
                w.lsp.returned();
            }
            Action::LspNotOpened { by, path } => self.lsp_not_opened(&by, &path),
            Action::LspServerLost { by, reopen } => self.lsp_server_lost(&by, reopen, w),
            Action::LspReply { request, reply } => self.lsp_reply(request, reply, w),
            Action::LspRenameAt { path, line, character } => self.rename_at(&path, line, character, w),
            Action::LspRenameTo { view, at, name } => self.lsp_query(
                view,
                Question {
                    at: Some(at),
                    detail: Detail::Name(name),
                    ..Question::about(Ask::Rename)
                },
                w,
            ),
            Action::LspInvoke { view, answer, index } => self.lsp_invoke(view, answer, index, w),
            // Changes a server asked for without being asked: what a code
            // action that runs a command sends back once it has run.
            Action::LspApplyEdit { asked, fixes } => {
                let applied = self.apply_fixes(self.made_in_hosts(fixes), &Footing::Alone, w);
                w.lsp.applied(asked, applied);
            }
            Action::FollowMove { fixes, asked } => {
                self.apply_fixes(fixes, &Footing::Since(asked), w);
            }
            Action::LspDecorationsStale => self.decoration_epoch += 1,
            Action::LspDecorate { view, kind, lines } => self.decorate(view, kind, lines, w),
        }
    }
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

impl AppState {
    /// The one way a directory is listed.
    ///
    /// One listing per directory at a time; a directory that moves while its
    /// listing is out is marked and asked once more when it lands. Two windows
    /// showing one folder are one listing, a watcher firing eight times for
    /// one `cargo build` is two, and — the reason this exists — no two
    /// snapshots of the same directory are ever in the air together, so the
    /// one that is left in the cache cannot be the older of them.
    ///
    /// The spinner is a separate question and is not asked here: a relist
    /// behind rows already on screen is nobody's business, and `waiting` is
    /// how the cases that *are* say so.
    fn list_dir(&mut self, dir: PathBuf, w: &Workers) {
        if self.tree_cache.claim(&dir) {
            w.fs.list_dir(dir, self.tree_cache.order);
        }
    }

    fn next_tab(&mut self) -> TabId {
        let id = TabId(self.next_tab_id);
        self.next_tab_id += 1;
        id
    }

    /// A path as it is worth writing down: below the folder it is shown under,
    /// so it still names that file in someone else's copy of the project.
    ///
    /// The root taken is the *innermost* one that holds it — a folder promoted
    /// to a root of its own is the folder its files are under, which is what
    /// promoting it said. Nothing holds it and it is the whole path, which
    /// always starts at the root of the disk. Bounded by how many roots the
    /// sidebar shows, which is what a person put there by hand.
    ///
    /// **Shift asks for it from the root**: the same text with a `/` in front
    /// of it — `/src/main.rs` rather than `src/main.rs`. That is the form a
    /// link in a page wants and the form a path in a document is read as, and
    /// it is still the project's path rather than this machine's, so it means
    /// the same file in someone else's checkout. The whole path from the root
    /// of the disk is what "Copy Path" is for.
    ///
    /// A modifier rather than a preference: which of the two you want is
    /// decided by what you are pasting into, and a preference asks that
    /// question in a settings file days before the moment it is answered.
    pub fn relative_path(&self, path: &Path) -> PathBuf {
        let folders = self.folders();
        let root = folders
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count());
        let below = match root.and_then(|root| path.strip_prefix(root).ok()) {
            Some(below) => below,
            // Nothing in the sidebar holds it, so there is nothing for it to be
            // below: the whole path, which already starts at a root — the
            // disk's — and which Shift can add nothing to.
            None => return path.to_path_buf(),
        };
        match self.modifiers.shift {
            true => Path::new("/").join(below),
            false => below.to_path_buf(),
        }
    }

    /// Re-read one tab's file from disk. What both `revert` and `reload` do:
    /// unsaved changes go, the caret and the scroll stay.
    fn reload_tab(&mut self, index: usize, w: &Workers) {
        let doc = self
            .win()
            .tabs
            .get(index)
            .map(|t| t.id)
            .and_then(|t| self.views.get(&t))
            .map(|view| view.doc);
        if doc.is_some_and(|doc| self.refresh_search(doc, w)) {
            return;
        }
        // Git output is re-run, not re-read: there is no file under it, and
        // what it says is a question whose answer has probably moved on — a
        // `status` looked at after a commit should show the commit. Only
        // operations that read ever get a tab, so what a keystroke can repeat
        // here is never a commit or a push.
        if let Some(run) = doc.and_then(|id| self.docs.get(id)).and_then(|d| d.git.clone()) {
            // Only what reads is repeatable. A tab holding what a commit or a
            // push said is a record of something that happened, and a
            // keystroke that happens to land on it must not do it again.
            if !run.tab {
                self.set_status(format!(
                    "{}: this is what happened, not something to run again",
                    run.title
                ));
                return;
            }
            self.git_dispatch(*run, doc, None, true, w);
            return;
        }
        // A server's log is read again, from the server: it has gone on writing.
        if let Some((_, by)) = doc.and_then(|id| self.docs.get(id)).and_then(|d| d.server_log.clone()) {
            w.lsp.server(ServerOp::Log, by);
            return;
        }
        let path = doc.and_then(|id| self.docs.get(id)).and_then(|d| d.path.clone());
        match path {
            // Reverting: the disk is wanted whatever it holds, because what
            // is being thrown away is the buffer.
            Some(path) if self.is_picture(&path) => w.fs.read_picture(path),
            Some(path) => {
                let encoding = self.encoding_of(&path);
                {
                    let was = self.text_of(&path);
                    w.fs.revert_file(path, self.reads_binaries(), encoding, was)
                }
            }
            None => self.set_status("nothing to reload: this buffer has no file"),
        }
    }

    /// Ask before a paste lands in the tree, naming everything it brings. A
    /// paste meant for the text that reached the sidebar instead is the case
    /// this is for, so Enter is Cancel (the tenth rule).
    fn ask_paste(&mut self, cut: bool, items: Vec<(PathBuf, PathBuf)>, conflicts: Vec<Landing>) {
        let Some(dir) = items
            .iter()
            .map(|(_, to)| to.as_path())
            .chain(conflicts.iter().map(|landing| landing.to.as_path()))
            .next()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
        else {
            return;
        };
        let count = items.len() + conflicts.len();
        let verb = if cut { "Move" } else { "Copy" };
        let what = match count {
            1 => "this".to_string(),
            n => format!("these {n}"),
        };
        let mut message = format!("{verb} {what} into {}?", dir.display());
        if !conflicts.is_empty() {
            message.push_str(&format!(
                "\n\n{} already there; you will be asked about {} next.",
                conflicts.len(),
                if conflicts.len() == 1 { "it" } else { "them" },
            ));
        }
        let paths: Vec<String> = items
            .iter()
            .map(|(from, _)| from)
            .chain(conflicts.iter().map(|landing| &landing.from))
            .map(|from| from.display().to_string())
            .collect();
        self.ask(
            dialog::Dialog::confirm(
                "Paste Files",
                message,
                dialog::Button::new(
                    verb,
                    Action::PastePaths { cut, items, conflicts, confirmed: true },
                ),
            )
            .about(paths),
        );
    }

    /// The part of a paste whose names are taken. Asked once for the whole of
    /// it: one dialog per file would be a stack of modals about one decision.
    fn ask_paste_conflict(&mut self, cut: bool, items: Vec<Landing>) {
        let what = match items.as_slice() {
            [one] => format!(
                "This already exists.\n\nReplace it, or keep both and \
                 paste it as {}?",
                one.free
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            ),
            many => format!(
                "These {} already exist.\n\nReplace them, or \
                 keep both and paste beside them?",
                many.len()
            ),
        };
        let listed: Vec<String> =
            items.iter().map(|item| item.to.display().to_string()).collect();
        let replace = items
            .iter()
            .map(|item| (item.from.clone(), item.to.clone()))
            .collect();
        let beside = items
            .into_iter()
            .map(|item| (item.from, item.free))
            .collect();
        self.ask(dialog::Dialog {
            title: "Already there".into(),
            message: what,
            paths: listed,
            buttons: vec![
                dialog::Button::new(
                    "Replace",
                    Action::PastePaths { cut, items: replace, conflicts: Vec::new(), confirmed: true },
                ),
                dialog::Button::new(
                    "Keep Both",
                    Action::PastePaths { cut, items: beside, conflicts: Vec::new(), confirmed: true },
                ),
                dialog::Button::cancel("Skip"),
            ],
            // Keeping both is the answer that cannot lose a file, so it
            // is what Enter offers; Escape leaves everything alone.
            default: 1,
            cancel: 2,
        });
    }

    fn ask_for_name(&self, w: &Workers, dir: PathBuf, folder: bool) {
        let tx = w.actions.clone();
        ask_the_desktop(&w.actions, move || {
            let dialog = rfd::FileDialog::new()
                .set_title(if folder { "New Folder" } else { "New File" })
                .set_directory(&dir)
                .set_file_name(if folder { "folder" } else { "name" });
            if let Some(path) = dialog.save_file() {
                let _ = tx.send(Action::CreatePath { path: crate::disk::real_folder(&path), dir: folder });
            }
        });
    }

    /// What an editor with nothing to show shows: an empty buffer, ready to be
    /// typed into. Not a page of instructions — the thing the program is for is
    /// a better introduction to it than a description of the thing would be,
    /// and a caret that is already blinking needs no button pressed first.
    pub fn open_blank(&mut self) {
        let doc = self.docs.insert(Document::ending_in(None, Rope::new(), self.settings().new_line_ending));
        self.open_doc_tab(doc);
        self.win_mut().pane = Pane::Editor;
    }

    /// Turn one of the things a view draws on or off, in the view the keyboard
    /// is in, and say what it came to.
    ///
    /// Three things happen here and nowhere else. The answer it flips is the
    /// *resolved* one — what the user is looking at — so the first toggle of a
    /// view that had said nothing does what the screen says it will. What it
    /// writes back is dropped when it lands on what the settings already say
    /// (`ViewPrefs::set`), so a view toggled off and on again is a view with
    /// no opinion again: it follows the default from then on, and there is
    /// nothing about it to write into the session. And `settings.json` is not
    /// touched at all — a default is changed by editing the file, which is the
    /// only way to say something about views that do not exist yet.
    fn toggle_pref(
        &mut self,
        pick: fn(&mut crate::user::session::ViewPrefs) -> &mut Option<bool>,
        resolve: fn(&crate::user::session::ViewPrefs, &Settings) -> bool,
        name: &str,
    ) -> Option<(TabId, bool)> {
        let id = self.focus()?;
        // What this view would draw with nothing said: its syntax's answer, else the settings'.
        let default = resolve(&Default::default(), self.settings_in(id));
        let said = pick(&mut self.views.get_mut(&id)?.prefs);
        let on = !said.unwrap_or(default);
        *said = crate::user::session::opinion(on, default);
        self.set_status(format!("{name} {}", if on { "on" } else { "off" }));
        Some((id, on))
    }

    /// The view's own, like a toggle: the settings are not touched.
    fn set_sticky_header_lines(&mut self, id: TabId, lines: usize) {
        let default = session::ViewPrefs::default().sticky_header_lines(self.settings_in(id));
        let Some(view) = self.views.get_mut(&id) else { return };
        view.prefs.sticky_header_lines = session::opinion(lines, default);
        self.set_status(format!("sticky headers: up to {lines} {}", if lines == 1 { "line" } else { "lines" }));
    }

    // ---- where the caret has been ----------------------------------------

    /// Ask whether the name under the pointer is really there. One question at
    /// a time — the pointer is in one place — and only when the run or the text
    /// under it has changed, so resting on a name costs one `metadata` call
    /// rather than one a frame.
    fn probe_link(&mut self, view: TabId, start: usize, end: usize, w: &Workers) {
        let Some(doc) = self.doc_of(view) else { return };
        let version = doc.version;
        if self
            .link_probe
            .as_ref()
            .is_some_and(|p| (p.view, p.start, p.end, p.version) == (view, start, end, version))
        {
            return;
        }
        let Some((_, _, crate::state::document::LinkTarget::Path(mut spec))) = doc.link_at(start)
        else {
            return;
        };
        self.git_plain_spec(view, &mut spec);
        let bases = self.link_bases(view);
        let extensions = self.import_extensions(view);
        self.link_probe = Some(LinkProbe {
            view,
            start,
            end,
            version,
            found: None,
        });
        w.fs.probe(spec, bases, extensions, view, start, end, version);
    }

    /// The names among `names`, all on `view`'s screen, that nobody has said
    /// are there or not. Nothing while the last ones are being looked for: the
    /// frame their answer lands on asks for the rest.
    pub fn unanswered_names<'a>(&self, view: TabId, names: impl Iterator<Item = &'a str>) -> Vec<String> {
        match self.views.get(&view) {
            Some(held) if !self.asking_names.contains(&view) => {
                let path = self.docs.get(held.doc).and_then(|doc| doc.path.as_deref());
                held.names.unanswered(names, self.files_moved, self.tree().roots(), path)
            }
            _ => Vec::new(),
        }
    }

    fn ask_names(&mut self, view: TabId, names: Vec<String>, w: &Workers) {
        let Some(doc) = self.doc_of(view) else { return };
        let from = tab::NamesFrom { moved: self.files_moved, folders: self.folders(), path: doc.path.clone() };
        if !self.asking_names.insert(view) {
            return;
        }
        let names = names
            .into_iter()
            .map(|name| {
                let mut spec = paths::Spec { text: name.clone(), line: None, col: None };
                self.git_plain_spec(view, &mut spec);
                (name, spec)
            })
            .collect();
        w.fs.names(view, from, names, self.link_bases(view), self.import_extensions(view));
    }

    /// Where a place in a patch actually is: the file the hunk under the caret
    /// is about, and the line of it the caret is on.
    ///
    /// The one kind of output where the text under the pointer is not where
    /// the interesting thing is — `+ let x = 1;` is a line of another file —
    /// so this is asked before the ordinary business of looking for a name in
    /// the text. `None` for everything that is not a patch, which falls
    /// through to that.
    fn git_place_at(&self, view: TabId, at: usize) -> Option<Action> {
        let doc = self.doc_of(view)?;
        let run = doc.git.as_deref()?;
        // Patches only. A `status` says file names outright, and those are
        // found the ordinary way now that the repository is one of the places
        // looked in.
        if run.syntax != Some("Diff") {
            return None;
        }
        let at = at.min(doc.len_chars());
        let line = doc.text.char_to_line(at);
        // One line at a time off the rope: the walk up is bounded by the hunk,
        // and nothing here copies the document to be asked about it.
        let place = crate::git::patch_place(
            |index| {
                (index < doc.len_lines()).then(|| {
                    let (start, end) = doc.line_range(index);
                    doc.text.slice(start..end).to_string()
                })
            },
            line,
        )?;
        let path = run.root.join(&place.rel);
        Some(match place.line {
            Some(line) => Action::RevealLocation {
                path,
                line: line.saturating_sub(1),
                col: 0,
                utf16: false,
                from: None,
            },
            None => Action::OpenPath(path),
        })
    }

    /// A name as a patch spells it, said plainly: `b/src/x` is `src/x`.
    ///
    /// Only inside git output — everywhere else a folder really can be called
    /// `b`, and this would open the wrong file in a project that has one.
    fn git_plain_spec(&self, view: TabId, spec: &mut crate::state::paths::Spec) {
        let patch = self
            .doc_of(view)
            .and_then(|d| d.git.as_deref())
            .is_some_and(|run| run.syntax == Some("Diff"));
        if !patch {
            return;
        }
        for prefix in ["a/", "b/"] {
            if let Some(rest) = spec.text.strip_prefix(prefix) {
                spec.text = rest.to_string();
                return;
            }
        }
    }

    /// Suffixes to try on a name that has none — how an import that leaves the
    /// extension off is followed. This file's own extension first, because a
    /// `.ts` file importing `./util` means `./util.ts` before anything else.
    fn import_extensions(&self, view: TabId) -> Vec<String> {
        const COMMON: &[&str] = &[
            ".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".json", ".rs", ".py", ".css", ".scss",
            ".html", ".md", ".vue", ".svelte", ".go", ".c", ".h", ".cpp", ".hpp", ".php", ".rb",
        ];
        let mut out: Vec<String> = Vec::new();
        let own = self
            .doc_of(view)
            .and_then(|d| d.path.as_deref())
            .and_then(|p| p.extension())
            .map(|e| format!(".{}", e.to_string_lossy()));
        if let Some(own) = own {
            out.push(own);
        }
        for extension in COMMON {
            if !out.iter().any(|e| e == extension) {
                out.push((*extension).to_string());
            }
        }
        out
    }

    /// Every document on screen, and how badly its colours are wanted:
    /// `Front` in the window being worked in, `Behind` in another one. One
    /// nothing is showing is not in it at all.
    ///
    /// What a window shows is the tab on show and every popup over it — a
    /// popup is a view like any other and the pointer is on it. A restore that
    /// has not landed yet is asked about as what it is *going* to show: while
    /// `pending_active` names a tab, that is the one this window will be
    /// looking at, and the tabs arriving before it are each momentarily the
    /// active one on their way past. Without that, ten files coming back would
    /// each be the front of the window for the instant they were read.
    ///
    /// Bounded by the windows and their popups, which is what a person opened
    /// by hand.
    fn shown(&self) -> HashMap<DocId, crate::workers::highlight::Priority> {
        use crate::workers::highlight::Priority;
        let mut shown = HashMap::new();
        for (doc, priority) in self.showing() {
            // The window being worked in outranks any other showing it too.
            shown
                .entry(doc)
                .and_modify(|was| {
                    if priority == Priority::Front {
                        *was = priority;
                    }
                })
                .or_insert(priority);
        }
        shown
    }

    /// Whether any window is showing `doc`: the question `shown` answers,
    /// asked of one document without building the map.
    fn is_shown(&self, doc: DocId) -> bool {
        self.showing().any(|(on, _)| on == doc)
    }

    /// Each document on screen and the priority of the window showing it, once
    /// per view showing it.
    fn showing(&self) -> impl Iterator<Item = (DocId, crate::workers::highlight::Priority)> + '_ {
        self.on_screen().map(|(view, priority)| (view.doc, priority))
    }

    fn on_screen(&self) -> impl Iterator<Item = (&EditorView, crate::workers::highlight::Priority)> + '_ {
        use crate::workers::highlight::Priority;
        self.windows.iter().flat_map(move |win| {
            // A pending index that no tab has yet means this window is showing
            // nothing it will still be showing a moment from now.
            let on_show = self.on_show(win);
            let priority = match win.id == self.window {
                true => Priority::Front,
                false => Priority::Behind,
            };
            on_show
                .into_iter()
                .chain(win.popups.iter().map(|popup| popup.id))
                .chain(win.completion.as_ref().and_then(completion::Session::page))
                .filter_map(|id| self.views.get(&id))
                .map(move |view| (view, priority))
        })
    }

    /// Tell the colourer which syntaxes to keep ready, when that has changed
    /// since it was last told. Once a frame, and a comparison of a short list.
    ///
    /// Not while a file is being read or one on screen has no colours from the
    /// colourer yet: a warm cannot be cut short, and at startup the files
    /// being restored are what the thread is for.
    pub fn sync_warm(&mut self, w: &Workers) {
        let settled = self.opening.is_empty()
            && self.showing().all(|(doc, _)| self.docs.get(doc).is_none_or(|d| d.colourer_answered()));
        if settled && self.settings.warm_syntaxes != self.warm_told {
            self.warm_told = self.settings.warm_syntaxes.clone();
            w.highlight.keep(self.warm_told.clone());
        }
    }

    /// Tell the colourer what is on screen when that has changed since it was
    /// last told: a tab brought forward goes first, and a walk through a tab
    /// put away waits for it to come back. Once a frame, bounded by the windows
    /// and their popups.
    pub fn sync_showing(&mut self, w: &Workers) {
        let shown = self.shown();
        if shown != self.shown_told {
            w.highlight.showing(shown.clone());
            // A document coming on screen is the moment its server hears of it;
            // one already announced returns at once.
            let arrived: Vec<DocId> =
                shown.keys().copied().filter(|doc| !self.shown_told.contains_key(doc)).collect();
            self.shown_told = shown;
            for doc in arrived {
                self.notify_lsp_open(doc, w);
            }
        }
    }

    /// How a tab of results is coloured over the lines it is showing: each
    /// block as its file would be, the head, headers and gaps as results.
    fn results_segments(&self, doc: DocId, lines: highlights::Lines) -> Option<Vec<Segment>> {
        let document = self.docs.get(doc)?;
        let linked = document.linked.as_deref()?;
        let results: std::sync::Arc<str> = std::sync::Arc::from("Find Results");
        Some(
            linked
                .runs(&document.text, lines.first, lines.last)
                .into_iter()
                .map(|(start_line, end_line, file)| Segment {
                    start_line,
                    end_line,
                    language: file.map_or(Language::PlainText, |(path, _)| Language::from_path(path)),
                    // What the file's own tab is coloured as, when it is open:
                    // a syntax picked for it beats its extension here too.
                    name: match file {
                        None => Some(results.clone()),
                        Some((_, Some(doc))) => self.syntax_choice_for(doc),
                        Some((path, None)) => pin_key(Some(path))
                            .and_then(|key| self.settings().syntax_by_extension.get(&key))
                            .map(|name| std::sync::Arc::from(name.as_str())),
                    },
                    path: file.map(|(path, _)| std::sync::Arc::from(path)),
                    ..Segment::default()
                })
                .collect(),
        )
    }

    /// Ask the colourer for the window this document is showing, or mark for
    /// redispatch if a pass is already running. At most one job per document
    /// is ever in flight, so a slow pass can never build a backlog.
    ///
    /// A document nobody is showing asks for nothing. Colours are for a view
    /// to draw, and a buffer behind nine other tabs has no view to draw them
    /// in — so ten files restored are not ten passes ahead of the one the user
    /// is looking at, and a replace across files does not colour a window of
    /// every file it touched. Nothing is lost by not asking: `dirty` is
    /// only spent by a request that goes out, so it keeps accumulating, and the
    /// editor asks for exactly the lines it is drawing on the first frame it
    /// draws them — `covers` and the map's version are the two questions it
    /// puts, and either one says the map in hand cannot answer. Being drawn is
    /// what makes a document worth colouring, so being drawn is what asks.
    fn request_highlight(&mut self, doc: DocId, w: &Workers) {
        if !self.is_shown(doc) {
            return;
        }
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        if document.highlights.inflight {
            document.highlights.dirty = true;
            return;
        }
        document.highlights.inflight = true;
        if let Some(request) = self.highlight_request(doc) {
            w.highlight.request(request);
        }
    }

    /// What the colourer is told of a document, the edits since the last it was
    /// told included: to be sent, or they are lost to it.
    fn highlight_request(&mut self, doc: DocId) -> Option<HighlightRequest> {
        // Resolved here rather than on the worker, because both halves of it
        // live here: what somebody said about this one file beats what they
        // said about its extension, and the worker only obeys the answer.
        let chosen = self.syntax_choice_for(doc);
        // Which files are checked at all is the syntax's answer, and the
        // colourer is the one that knows the syntax — on a document's first
        // request this side does not yet — so the list goes with the scopes.
        let prose = &self.language_tool;
        let enabled = prose.enabled;
        let prose_scopes = prose.scopes.clone();
        let skip_scopes = prose.skip_scopes.clone();
        let prose_syntaxes = prose.syntaxes.clone();
        let color_scopes = self.color_scopes();
        let lines = self.lines_to_colour(doc);
        let results = self.results_segments(doc, lines);
        let tab_width = self.docs.get(doc).map_or(1, |document| self.tab_width(document).max(1));
        let document = self.docs.get_mut(doc)?;
        let dirty = std::mem::replace(&mut document.dirty, Dirty::CLEAN);
        let drawn = !document.colourer_answered() && document.highlights.answers(lines, document.version);
        Some(HighlightRequest {
            doc,
            version: document.version,
            language: document.language,
            path: document.path.clone(),
            syntax_choice: chosen,
            text: document.text.clone(),
            dirty,
            // A composed document is short and coloured whole, before it is
            // ever drawn; a tab of results only where it is being looked at.
            window: match results.is_none() && !document.segments.is_empty() {
                true => (0, usize::MAX),
                false => (lines.first, lines.last),
            },
            reach: lines.reach,
            segments: results.unwrap_or_else(|| document.segments.clone()),
            // Empty when the checker is off, and then the colourer does not
            // even look: a file nobody is checking pays nothing for this.
            prose_scopes: match enabled {
                true => prose_scopes,
                false => String::new(),
            },
            skip_scopes: match enabled {
                true => skip_scopes,
                false => String::new(),
            },
            prose_syntaxes,
            drawn,
            color_scopes,
            embeds: self.settings.embeds(),
            tab_width,
        })
    }

    /// `language-tool.json` changed: the checker, its scopes, its ignore lists.
    ///
    /// Nothing produced under the old rules may survive it — that is the stale
    /// answer the derived layer exists to prevent — but "drop it all" and "drop
    /// what the new rules would not say" are different amounts of screen, and
    /// this is a file the *buttons in the report* write. Pressing Ignore used to
    /// blank every squiggle in the file and every colour under them, and the
    /// user watched the window come back a second later out of a round trip they
    /// did not ask for. What they asked for was one word to stop being wrong.
    ///
    /// So the answers already in hand are put through the new rules instead of
    /// being thrown away: a word now ignored, a rule now off, a file now
    /// skipped — those complaints go this frame, and every other mark stays
    /// exactly where it was. Only a change to the *scopes* — what counts as
    /// prose at all — needs the colourer, because the prose runs are part of the
    /// map it produces; and then the map is marked stale rather than cleared, so
    /// the colours on screen stay up while the new ones are computed.
    fn set_language_tool(&mut self, config: crate::user::language_tool::LanguageTool, w: &Workers) {
        let was = self.language_tool.clone();
        self.language_tool = std::sync::Arc::new(config.clamped());
        let now = self.language_tool.clone();
        // The one Murci runs has nothing left to do.
        if !now.enabled || !now.server.is_empty() {
            w.prose.stop();
        }
        // What the colourer was told to look for. Everything else in this file
        // is read after the map, on the answers, and costs it nothing.
        let recolour = was.enabled != now.enabled
            || was.scopes != now.scopes
            || was.skip_scopes != now.skip_scopes
            // Which syntaxes are checked decides whether the colourer was told
            // to look for prose at all, so a change to it is a change to what
            // the map holds.
            || was.syntaxes != now.syntaxes;
        // Bounded by what is open, which is bounded by the tabs there are.
        let mut needs_colour: Vec<DocId> = Vec::new();
        for (id, doc) in self.docs.iter_mut() {
            let silenced = recolour || !now.checks(doc.path.as_deref(), doc.syntax.as_deref());
            let version = doc.version;
            match silenced {
                // Nothing that is up can be trusted: either the checker is off,
                // this file is off, or the runs the marks were made from are
                // about to be different runs.
                true => {
                    doc.corrections.accept(version, Vec::new());
                }
                // The same answers, minus the ones the user has just said they
                // do not want to hear.
                false => {
                    if let Some(items) = doc.corrections.get_mut() {
                        items.retain(|c| {
                            !now.ignores_word(c.text.trim())
                                && !now.disabled_rules.contains(&c.rule)
                        });
                    }
                }
            }
            // Whatever was sent last is no longer what would be sent, so the
            // guard against sending the same window twice has to let one more
            // through.
            doc.prose_sent = None;
            if recolour {
                // The scopes the colourer looks for come from this file, so the
                // map in hand was built without them (or with the old ones).
                // Stale, not cleared: the colours are mostly still right, and
                // dropping them flashes the whole document white.
                doc.dirty.everything_from(doc.highlights.first_line());
                doc.highlights.stale();
                // The window it is showing, so the pass that has to happen is
                // one that can be asked for below.
                needs_colour.push(id);
            }
        }
        // Ask for it here, because nothing else will. The editor sends
        // `HighlightWindow` only when the map in hand cannot cover the lines it
        // is about to paint, and a map marked stale still covers them — so
        // turning the checker back on marked every document dirty and then sat
        // there: no pass, no prose runs, no reports, until the user scrolled or
        // typed. Bounded by the open documents, and only when the scopes moved.
        for doc in needs_colour {
            self.request_highlight(doc, w);
        }
    }

    /// Write `language-tool.json` back. Off the UI thread — it is a file — and the
    /// state layer has already been updated, so the write is the slow half of
    /// something that has visibly happened already.
    fn save_language_tool(&mut self, w: &Workers) {
        self.save_user_file(crate::user::UserFile::LanguageTool, w);
    }

    /// The words the checker accepts, in the file that holds only them.
    ///
    /// Its own write, so ignoring a word rewrites a list of words and nothing
    /// else: the settings beside it are untouched, and the file that grows all
    /// session is the only one paying for the growing.
    fn save_ignored_words(&mut self, w: &Workers) {
        let config = (*self.language_tool).clone();
        w.writes.write(crate::user::language_tool::IGNORED_WORDS, move |tx, task| match config.save_ignored_words() {
            Ok(text) => wrote_user_file(tx, crate::user::ignored_words_path(), &text),
            Err(err) => {
                task.fail(format!("language-tool-ignore.json: {err}"));
            }
        });
    }

    /// And the files it leaves alone, in `session/`: paths on this machine.
    fn save_skipped_files(&mut self, w: &Workers) {
        let config = (*self.language_tool).clone();
        w.writes.write(crate::user::language_tool::SKIPPED_FILES, move |tx, task| match config.save_skipped_files() {
            Ok(text) => wrote_user_file(tx, crate::user::skipped_files_path(), &text),
            Err(err) => {
                task.fail(format!("session/language-tool.json: {err}"));
            }
        });
    }

    /// Ask the prose checker about the window the colourer just coloured.
    ///
    /// The prose runs come with the highlight map, so this costs one pass over
    /// what is on screen and no parsing at all. A window with no prose in it —
    /// which is most code — sends nothing.
    fn request_corrections(&mut self, doc: DocId, w: &Workers) {
        let config = self.language_tool.clone();
        // The log is written to when a check is over, and would be checked again.
        if !config.enabled || config.checks_nothing() || self.log.doc == Some(doc) {
            return;
        }
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        // A file the user has switched off, one at a time or a whole syntax of
        // them. Nothing is sent, and whatever the last check left behind goes
        // with it — a squiggle from before the switch is exactly the stale
        // answer this editor does not keep.
        if !config.checks(document.path.as_deref(), document.syntax.as_deref()) {
            document.corrections.accept(document.version, Vec::new());
            document.prose_sent = None;
            return;
        }
        // A map that is only being *shown* while its replacement is computed
        // describes text that has moved on. Its prose runs are offsets into
        // that text, so a check built from them would come back with marks in
        // the wrong places — and unlike a colour, a mark in the wrong place is
        // a complaint about a word nobody wrote.
        let maps = document.highlights.fresh(document.version);
        if maps.is_empty() {
            return;
        }
        let version = document.version;
        let sent = maps.iter().map(|map| (map.first, (map.first + map.lines.len()).min(document.len_lines()))).collect();
        let checks: Vec<_> = maps
            .into_iter()
            .map(|map| (map.first, prose_pieces(&document.text, map, config.max_chars)))
            .filter(|(_, pieces)| !pieces.is_empty())
            .map(|(first_line, pieces)| crate::workers::languagetool::Check { doc, version, first_line, pieces, config: config.clone() })
            .collect();
        if checks.is_empty() {
            // Nothing to check here. Say so, so the squiggles from the window
            // before this one do not linger over code they were never about.
            document.corrections.accept(version, Vec::new());
            document.prose_sent = None;
            return;
        }
        let sent = Some((sent, version));
        if document.prose_sent != sent {
            document.prose_sent = sent;
            w.prose.check(checks);
        }
    }

    /// What a scroll does to the report: the box points at a character on
    /// screen, so text sliding under it makes it a box about whatever took
    /// that place. It is a glance, not a panel, and it goes.
    ///
    /// Only when the text actually moved. A scroll that changes nothing is not
    /// a scroll, and one of them arrives on the frame after *every* click:
    /// placing the caret asks the view to follow it, and the view asks for the
    /// offsets it already has. That was enough to take down the report a click
    /// on a mark had just opened — one frame later, before it had been drawn
    /// once, so clicking a squiggle looked like it did nothing at all.
    /// And the same for a popup: it hangs at the character it was asked
    /// about, and once that character is off the screen it has nowhere to
    /// point — `anchor_at` puts it in the corner of the view, which is a box
    /// about a word that is no longer there. A hover, a scope name: they
    /// answer a question about a place, and scrolling is leaving it.
    fn scrolled(&mut self, tab: TabId, moved: bool, w: &Workers) {
        if moved {
            self.close_report_of(tab);
            self.close_popup_of(tab, w);
        }
    }

    /// Take down the popup hanging off a view, and everything opened from it,
    /// in whichever window it is in — a view scrolls in its own window, and
    /// that is not always the one the pointer is over.
    fn close_popup_of(&mut self, view: TabId, w: &Workers) {
        let Some((window, index)) = self.popup_at(|p| p.origin == view) else {
            return;
        };
        let doomed: Vec<Popup> = match self.windows.iter_mut().find(|w| w.id == window) {
            Some(win) if index < win.popups.len() => win.popups.split_off(index),
            _ => return,
        };
        for popup in doomed {
            self.release_view(popup.id, w);
        }
    }

    /// Put away the report, if the one on screen is about this view. Called
    /// wherever the text under it moves.
    fn close_report_of(&mut self, tab: TabId) {
        for window in self.windows.iter_mut() {
            if window.report.as_ref().is_some_and(|r| r.view == tab) {
                window.report = None;
            }
        }
    }

    /// The same for every view of a document: what an *edit* takes down, since
    /// the character the box points at is in the rope, not in one view of it.
    fn close_report_of_doc(&mut self, doc: DocId) {
        let views = &self.views;
        for window in self.windows.iter_mut() {
            if window
                .report
                .as_ref()
                .is_some_and(|r| views.get(&r.view).is_some_and(|v| v.doc == doc))
            {
                window.report = None;
            }
        }
    }

    /// The same, with the document it belongs to: what the commands that
    /// *write* need, since they go on to edit or to file it away.
    fn correction_for(
        &self,
        view: TabId,
        at: usize,
    ) -> Option<(DocId, &crate::state::document::Correction)> {
        let doc_id = self.views.get(&view)?.doc;
        let doc = self.docs.get(doc_id)?;
        doc.correction_at(at).map(|c| (doc_id, c))
    }

    /// The editor reporting the lines it is drawing. Costs a request only when
    /// the map in hand cannot answer for them — scrolling within the margin
    /// the worker already coloured is free.
    fn highlight_window(&mut self, tab: TabId, lines: highlights::Lines, w: &Workers) {
        let Some(view) = self.views.get_mut(&tab) else {
            return;
        };
        view.coloured = Some(lines);
        let doc = view.doc;
        self.request_highlight(doc, w);
    }

    /// Where the views on screen of a document are looking, the one worked in first.
    fn lines_looked_at(&self, doc: DocId) -> Vec<highlights::Lines> {
        let active = self.active_view().filter(|view| view.doc == doc);
        let shown = self.on_screen().map(|(view, _)| view).filter(|view| view.doc == doc);
        // A text cut shorter since has no more lines than it has.
        let end = self.docs.get(doc).map_or(0, |document| document.text.len_lines());
        let within = |lines: highlights::Lines| highlights::Lines { first: lines.first.min(end), last: lines.last.min(end), ..lines };
        active.into_iter().chain(shown).filter_map(|view| view.coloured).map(within).collect()
    }

    /// The lines to colour next: of those looked at, the first with no answer.
    fn lines_to_colour(&self, doc: DocId) -> highlights::Lines {
        let looked_at = self.lines_looked_at(doc);
        let unanswered = self.docs.get(doc).and_then(|document| looked_at.iter().find(|lines| !document.highlights.answers(**lines, document.version)));
        unanswered.or(looked_at.first()).copied().unwrap_or_default()
    }

    /// Which project a document is in, and so which server it talks to.
    ///
    /// Its own project first, where that is one being worked in. Then the
    /// server that sent somebody to it, which is how a dependency is come by:
    /// that server has it already, and one rooted at the dependency would know
    /// nothing of who uses it. Then whatever its place on the disk says.
    fn root_of(&self, doc: &Document) -> Root {
        let path = doc.path.as_deref()?;
        let project = self.project_of(path, doc.spoken()).cloned().flatten();
        project
            .clone()
            .filter(|_| self.worked_in(path))
            .or_else(|| self.senders.get(path).cloned())
            .or(project)
            .or_else(|| self.folder_for(path))
    }

    /// Whether a file is of a project on show, rather than something one uses.
    fn worked_in(&self, path: &Path) -> bool {
        !crate::workers::project::is_installed(path) && self.folder_containing(path).is_some()
    }

    /// The project a file is in, or none, once that is known. A language no
    /// project is looked for in has none to wait for.
    fn project_of(&self, path: &Path, language: Language) -> Option<&Root> {
        const NONE: &Root = &None;
        match crate::workers::project::has_marks(language) {
            true => self.projects.get(&(path.to_path_buf(), language))?.root.as_ref(),
            false => Some(NONE),
        }
    }

    /// Whether the project a file is in is known, asked for where it is not:
    /// [`project_found`](Self::project_found) goes on from there.
    fn project_known(&mut self, path: &Path, language: Language, w: &Workers) -> bool {
        let known = self.project_of(path, language).is_some();
        if !known && self.projects.get(&(path.to_path_buf(), language)).is_none_or(|found| !found.asking) {
            self.find_project(path, language, w);
        }
        known
    }

    /// Look again where a document belongs, when something may have changed that
    /// nobody was told of.
    fn project_again(&mut self, doc: DocId, w: &Workers) {
        let Some((path, language)) = self.docs.get(doc).and_then(|doc| Some((doc.path.clone()?, doc.spoken()))) else {
            return;
        };
        if self.projects.contains_key(&(path.clone(), language)) {
            self.find_project(&path, language, w);
        }
    }

    /// Ask which project a file is in, again where that was known.
    fn find_project(&mut self, path: &Path, language: Language, w: &Workers) {
        let found = self.projects.entry((path.to_path_buf(), language)).or_default();
        found.again = found.asking;
        if !std::mem::replace(&mut found.asking, true) {
            w.fs.find_project(path.to_path_buf(), language);
        }
    }

    /// The folders that say which project a file is in, to be followed. What came
    /// in one before it was followed is found by asking once more.
    fn search_project_in(&mut self, path: &Path, language: Language, inside: Vec<PathBuf>, w: &Workers) {
        let Some(found) = self.projects.get_mut(&(path.to_path_buf(), language)).filter(|found| found.inside != inside) else {
            return;
        };
        let followed = self.watching.get(&WatchScope::Projects).map_or(&[][..], |(dirs, _)| dirs);
        found.again |= inside.iter().any(|dir| !followed.contains(dir));
        found.inside = inside;
        self.doc_watches_due = true;
        self.sync_doc_watches(w);
    }

    /// The disk said which project a file is in: it is announced to the server
    /// there, away from another where that is news, and what was asked about it
    /// meanwhile goes out.
    fn project_found(&mut self, path: PathBuf, language: Language, root: Root, set_up: Vec<&'static str>, w: &Workers) {
        let Some(found) = self.projects.get_mut(&(path.clone(), language)) else {
            return;
        };
        found.asking = false;
        let again = std::mem::take(&mut found.again);
        let moved = found.root.replace(root.clone()).is_some_and(|was| was != root);
        found.set_up = set_up;
        if again {
            self.find_project(&path, language, w);
        }
        let doc = self.doc_by_path(&path).filter(|id| self.docs.get(*id).is_some_and(|doc| doc.spoken() == language));
        if let Some(id) = doc {
            let elsewhere = self.docs.get(id).is_some_and(|doc| doc.lsp_open() && moved && self.root_of(doc) != doc.lsp_root());
            if elsewhere {
                self.withdraw(id, w);
            }
            // And from those the project is not set up for any more.
            let gone: Vec<Key> = self.docs.get(id).map(|doc| {
                let wanted = self.servers_of(doc);
                doc.servers.iter().filter(|by| !wanted.contains(by)).cloned().collect()
            }).unwrap_or_default();
            for by in &gone {
                self.leave_server(id, by, w);
            }
            self.announce_if_shown(id, w);
            if elsewhere || !gone.is_empty() {
                self.sync_lsp_roots(w);
            }
        }
        let (due, rest): (Vec<Unasked>, Vec<Unasked>) =
            std::mem::take(&mut self.unasked).into_iter().partition(|unasked| unasked.path == path && unasked.language == language);
        self.unasked = rest;
        for Unasked { view, version, question, .. } in due {
            // Typed in since, it is about another place by now.
            if self.doc_of(view).is_some_and(|doc| doc.version == version) {
                self.lsp_query(view, question, w);
            }
        }
    }

    /// Files a project is known by came, went or changed: the open files under
    /// them are looked up again. Bounded by what is open.
    fn projects_touched(&mut self, touched: &[PathBuf], w: &Workers) {
        let mut under: Vec<&Path> = touched
            .iter()
            .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(crate::workers::project::is_mark))
            .filter_map(|path| path.parent())
            .collect();
        under.dedup();
        if under.is_empty() {
            return;
        }
        let asked: Vec<(PathBuf, Language)> = self.projects.keys().filter(|(path, _)| under.iter().any(|dir| path.starts_with(dir))).cloned().collect();
        for (path, language) in asked {
            self.find_project(&path, language, w);
        }
    }

    /// The folder that stands for a project where nothing marks one: the
    /// innermost any window is showing that holds the file, else the folder
    /// the file is *in*, when that is a folder worth rooting a server at.
    ///
    /// The dirname is a guess and it is refused where it would be a bad one —
    /// `$HOME`, `/`, and any folder *above* one the sidebar is showing (see
    /// [`worth_showing`]). Handing rust-analyzer `$HOME` as a root is not a
    /// smaller version of rooting it at a project: it is asking it to read
    /// through everything the user owns looking for a manifest it will not
    /// find. `None` there, which is a server told about one file and nothing
    /// else — which is what a loose file is.
    ///
    /// Bounded by the number of windows, which is what a person opened by hand.
    pub fn folder_for(&self, path: &Path) -> Option<PathBuf> {
        self.folder_containing(path).or_else(|| {
            path.parent()
                .filter(|dir| worth_showing(dir))
                // A folder *above* a root is not this file's project either:
                // it is the folder somebody's projects happen to sit in, and
                // rooting a server there indexes all of them to answer about
                // one file.
                .filter(|dir| !self.windows.iter().flat_map(|win| win.tree.roots()).any(|root| root.starts_with(dir)))
                .map(|dir| dir.to_path_buf())
        })
    }

    /// Every folder this window is working in: the sidebar's roots, in the
    /// order the user put them in.
    ///
    /// **This is the answer to "which folder", everywhere** — a search with
    /// nothing named, a find, where a new file goes, which server a file
    /// talks to. There is no folder above them: a window is a place you are
    /// working, and what it is working in is what it is showing.
    pub fn folders(&self) -> Vec<PathBuf> {
        self.tree().roots().to_vec()
    }

    /// The folder a path is actually *inside*, deepest one wins — and nothing
    /// when it is inside none of them.
    ///
    /// The difference from [`folder_for`] is the guess: a file under no folder
    /// at all gets its own dirname there, which is the right answer when the
    /// file is being opened and needs somewhere to be, and the wrong one every
    /// time afterwards. Anything re-deciding where a file already lives asks
    /// this, so a folder closing or opening moves only the files it actually
    /// contains.
    ///
    /// [`folder_for`]: Self::folder_for
    pub fn folder_containing(&self, path: &Path) -> Option<PathBuf> {
        self.windows
            .iter()
            // Every folder every window is showing. A second folder in the
            // sidebar is a second project being worked in — the language
            // server for a file under it belongs there, and rooting it at
            // whichever folder the window was opened on instead put a `pota`
            // file's server in this editor's `md` folder, where it could
            // answer nothing about anything.
            .flat_map(|win| win.tree.roots())
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .cloned()
    }

    /// Every root still worth a server: what the windows are working in, and
    /// what the open documents were announced under — a file can outlive the
    /// window whose project it was found in, and it must keep the server it
    /// has been talking to.
    fn sync_lsp_roots(&mut self, w: &Workers) {
        // The folders on show, which are also the only ones a server may be
        // *run* in: a root worked out from a loose file's own folder is a
        // guess at where a manifest might be, and never somewhere to run a
        // formatter or a build script.
        let mut on_show: Vec<PathBuf> =
            self.windows.iter().flat_map(|win| win.tree.roots()).cloned().collect();
        on_show.sort();
        on_show.dedup();
        let mut roots: Vec<Option<PathBuf>> = on_show
            .iter()
            .cloned()
            .map(Some)
            .chain(
                self.docs
                    .values()
                    .filter(|doc| doc.lsp_open())
                    .map(Document::lsp_root),
            )
            .chain(self.docs.values().filter_map(|doc| doc.embedded.as_ref()).map(|told| told.by.1.clone()))
            .collect();
        roots.sort();
        roots.dedup();
        // What a server in a project nobody is in was doing is over with it —
        // stopped by name included: a folder opened again starts afresh. An
        // open file's project is somebody's, announced or not.
        let mut kept: Vec<Root> = self
            .docs
            .values()
            .filter(|doc| doc.path.is_some())
            .map(|doc| self.served_root(doc))
            .chain(roots.iter().cloned())
            .collect();
        kept.sort();
        kept.dedup();
        // The worker keeps those of the projects on show for a while, and says
        // nothing again about one that is still running.
        let keeps = |root: &Root| {
            kept.binary_search(root).is_ok() || root.as_deref().is_some_and(|root| crate::workers::lsp::on_sidebar(root, &on_show))
        };
        self.lsp.retain(|(_, root), _| keeps(root));
        self.able.retain(|(_, root), _| keeps(root));
        let open: HashSet<&Path> = self.docs.values().filter_map(|doc| doc.path.as_deref()).collect();
        self.projects.retain(|(path, _), found| found.asking || open.contains(path.as_path()));
        w.lsp.roots(roots, on_show);
    }

    /// A window's project changed, so some open files are in a different one
    /// now. Each of those is closed on the server it was announced to and
    /// announced again on the one that owns it — the others are not touched,
    /// which is the difference between this and restarting every server.
    ///
    /// Bounded by the documents that are open, not by the project.
    fn resync_lsp_roots(&mut self, w: &Workers) {
        let moved: Vec<DocId> = self
            .docs
            .iter()
            .filter(|(_, doc)| doc.lsp_open())
            .filter_map(|(id, doc)| {
                // Only a file in a folder on show: one that is in none stays
                // with the server it was announced to. Asking the windows
                // about it moved every such file into whichever project was
                // focused at the time — so opening a folder in a second
                // window quietly took the first window's files with it, and
                // closing that window took their server.
                self.folder_containing(doc.path.as_deref()?)?;
                (self.root_of(doc) != doc.lsp_root()).then_some(id)
            })
            .collect();
        for id in moved {
            self.withdraw(id, w);
            self.announce_if_shown(id, w);
        }
        self.sync_lsp_roots(w);
    }

    /// Announce a document that has become worth a server's attention, which
    /// is being on screen: a session's hidden tabs start no server and cost it
    /// no memory until somebody looks at one (`sync_showing` does it then). A
    /// question about a file announces it regardless, through `notify_lsp_open`.
    fn announce_if_shown(&mut self, doc: DocId, w: &Workers) {
        if self.is_shown(doc) {
            self.notify_lsp_open(doc, w);
        }
    }

    fn notify_lsp_open(&mut self, doc: DocId, w: &Workers) {
        let Some(document) = self.docs.get(doc) else {
            return;
        };
        let Some(path) = document.path.clone() else {
            return;
        };
        // Judged when it is announced and not after: a file already announced
        // keeps its server, and one turned away is asked again at the next query.
        if !document.lsp_open() && self.lsp_settings.is_generated(&document.text) {
            return;
        }
        // Decided here and kept: every later message about this document goes
        // to the servers it was announced to, so a `didChange` can never arrive
        // at a server that never heard of the file.
        //
        // A file a server sent us to keeps that server's project. It already
        // has the file — a definition in a dependency is in rust-analyzer's own
        // VFS, and in gopls's module cache — so it can answer about it, while a
        // root worked out from the path could only produce a second server
        // that has never seen a manifest. Kept by the file, so it goes back to
        // the same one after a crash.
        let language = document.spoken();
        if !self.servers.serves(language) || !document.lsp_open() && !self.project_known(&path, language, w) {
            return;
        }
        let Some(document) = self.docs.get(doc) else {
            return;
        };
        // A server stopped by name stays stopped: showing one of its files is
        // not asking for it back. Restarting it is. And one that is missing or
        // failed is not looked for again beside another that answers.
        let is_wanted = |by: &Key| match self.lsp_status(by) {
            LspStatus::Stopped => false,
            LspStatus::NotInstalled { .. } | LspStatus::Failed(_) => !document.lsp_open(),
            _ => true,
        };
        let servers = self.servers_of(document);
        let new: Vec<Key> = servers.iter().filter(|by| !document.is_served_by(by) && is_wanted(by)).cloned().collect();
        if new.is_empty() {
            return;
        }
        // The others are brought up to the text these are about to be given.
        if document.lsp_open() && document.lsp_synced != document.version {
            self.notify_lsp_change(doc, w);
        }
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        // They have the whole file as of this version, so anything recorded
        // before it was announced describes a conversation that never happened.
        document.lsp_changes.clear();
        document.lsp_synced = document.version;
        for by in &new {
            w.lsp.did_open(by.clone(), path.clone(), language, document.version, document.text.clone());
        }
        document.servers.extend(new);
        document.servers.sort_by_key(|by| servers.iter().position(|server| server == by));
        self.sync_lsp_roots(w);
    }

    /// Tell the server what changed — the splices themselves where that is
    /// possible, and the whole file where it is not.
    ///
    /// The two are not a choice about how careful to be: they are worked out
    /// from the numbers. Every splice bumps the version by one and records one
    /// change, so a document whose recorded changes do not account for every
    /// version between what the server has and what we have is one where
    /// something replaced the rope — a reload, a restored buffer — and the
    /// changes on hand do not describe how it got here. Then, and only then,
    /// the message is the whole text.
    fn notify_lsp_change(&mut self, doc: DocId, w: &Workers) {
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        if !document.lsp_open() {
            return;
        }
        let Some(path) = document.path.clone() else {
            return;
        };
        let accounted =
            document.lsp_synced + document.lsp_changes.len() as u64 == document.version;
        let changes = std::mem::take(&mut document.lsp_changes);
        document.lsp_synced = document.version;
        let changes = accounted.then_some(changes);
        for by in &document.servers {
            w.lsp.did_change(path.clone(), by.clone(), document.version, document.text.clone(), changes.clone());
        }
        let servers = document.servers.clone();
        self.heard_beside(doc, &servers);
    }

    // ---- language-server queries and the popups that carry their answers ---

    /// An answer to a hover, shown with what the other servers asked have said
    /// so far: the first opens the popup, and each after adds to it.
    ///
    /// `comment` is the documentation comment the answer was made from, where
    /// that was found.
    fn open_hover(&mut self, mut ask: PendingAsk, markdown: String, comment: Option<&str>, w: &Workers) {
        let (round, view) = (ask.round, ask.view);
        if round == 0 {
            return self.show_hover(ask, markdown, comment, w);
        }
        let mut heard = self.heard.take().filter(|heard| heard.round == round).unwrap_or(Heard { round, parts: Vec::new(), popup: None });
        let is_empty = markdown.trim().is_empty();
        let shown = heard.popup.map(|id| self.all_popups().find(|popup| popup.id == id).map(|popup| popup.transient));
        let closed = shown == Some(None);
        // Clicked into meanwhile, it stays an ordinary popup.
        ask.auto &= shown.flatten().unwrap_or(true);
        if !is_empty {
            let at = ask.asked.as_ref().map_or(0, |asked| self.place_of_server(ask.doc, &asked.by));
            heard.parts.push(HeardOf { at, asked: ask.asked.take(), markdown, comment: comment.map(str::to_string) });
            heard.parts.sort_by_key(|part| part.at);
        }
        // Nothing of its own to add, or nobody reading any more.
        if closed || is_empty && !(heard.parts.is_empty() && !self.is_still_asked(round)) {
            self.heard = Some(heard);
            return;
        }
        let all = heard.parts.iter().map(|part| part.markdown.trim()).collect::<Vec<_>>().join("\n\n---\n\n");
        let first = heard.parts.first();
        ask.asked = first.and_then(|part| part.asked.clone()).or(ask.asked);
        let comment = first.and_then(|part| part.comment.clone());
        self.show_hover(ask, all, comment.as_deref(), w);
        heard.popup = self.all_popups().find(|popup| popup.origin == view && popup.kind == PopupKind::Hover).map(|popup| popup.id);
        self.heard = Some(heard);
    }

    /// Whether another server still owes an answer to the same question.
    fn is_still_asked(&self, round: u64) -> bool {
        round != 0 && self.asks.values().any(|ask| ask.round == round)
    }

    /// The place of a server among a document's.
    fn place_of_server(&self, doc: DocId, by: &Key) -> usize {
        self.docs.get(doc).and_then(|doc| doc.servers.iter().position(|server| server == by)).unwrap_or(usize::MAX)
    }

    /// Build the popup a hover answer becomes.
    ///
    /// The document can have moved on while the server was thinking.
    fn show_hover(&mut self, ask: PendingAsk, markdown: String, comment: Option<&str>, w: &Workers) {
        if self.docs.get(ask.doc).map(|d| d.version) != Some(ask.version) {
            return;
        }
        if !self.views.contains_key(&ask.view) {
            return;
        }
        // What the server complained about at that character goes above the
        // answer, in the same popup. A squiggle and a signature are two things
        // said about one word, and answering them in two boxes in two places
        // makes the reader do the joining.
        let (complaint, severities) = self
            .docs
            .get(ask.doc)
            .map(|d| diagnostics_markdown(&d.diagnostics_at(ask.anchor)))
            .unwrap_or_default();
        if markdown.trim().is_empty() && complaint.is_empty() {
            self.nothing_to_say(&ask);
            return;
        }
        let overloads = self.unread_overloads(&ask, &markdown);
        // A complaint alone is no answer about the word: there is nothing to
        // ask next of what the server knows nothing about.
        let asked = ask.asked.clone().filter(|_| !markdown.trim().is_empty());
        let markdown = format!("{complaint}{markdown}");
        // A hover reply is markdown, and the popup shows what markdown means:
        // the fenced code coloured by its own grammar, the emphasis drawn
        // heavier, and the markers that said so gone.
        let language = self.language_of(&ask);
        // Code is laid out as it is composed; the prose beside it is left alone
        // to take the width of the box.
        let heads = comment.map(crate::syntax::jsdoc::heads);
        let rendered = crate::syntax::markdown::render_beside(
            &markdown,
            language,
            Some(self.lsp_settings.popup_code_width),
            heads.as_deref(),
        );
        if rendered.text.trim().is_empty() {
            self.nothing_to_say(&ask);
            return;
        }
        // Nothing new to say. A name written inside its own signature —
        // `signalFunction` in the answer about `signalFunction` — is chased
        // back to the declaration the answer was composed from, and comes back
        // with the answer already on the screen. A second box saying the same
        // thing on top of the first is not an answer, it is the same one
        // twice. Only ever true of an answer hanging off an answer: the text a
        // file holds is never a rendered reply.
        let same = self
            .views
            .get(&ask.view)
            .and_then(|view| self.docs.get(view.doc))
            .is_some_and(|doc| doc.text == rendered.text);
        if same {
            return;
        }
        // A hover nobody asked for stays out of the way: no keyboard, and gone
        // when the pointer moves on.
        let opening = Opening {
            origin: ask.view,
            anchor: ask.anchor,
            kind: PopupKind::Hover,
            transient: ask.auto,
            overloads,
            asked,
        };
        let bands = bands_for(&rendered.text, complaint.lines().count(), &severities);
        self.open_composed(rendered, bands, language, opening, w);
    }

    /// What is wrong with a line and with what is folded under it, worst first:
    /// what its mark in the gutter stands for. Some of it is under no character
    /// a pointer could rest on.
    pub(super) fn show_line_problems(&mut self, view: TabId, line: usize, w: &Workers) {
        let Some(editor) = self.views.get(&view) else { return };
        let Some(doc) = self.docs.get(editor.doc) else { return };
        let last = editor.folds.fold_at(line).unwrap_or(line);
        let mut items: Vec<&document::Diagnostic> = doc.diagnostics_in(line..last + 1).iter().collect();
        if items.is_empty() {
            return;
        }
        items.sort_by_key(|item| item.severity);
        let more = items.len().saturating_sub(PROBLEMS_SHOWN);
        items.truncate(PROBLEMS_SHOWN);
        let (complaint, severities) = diagnostics_markdown(&items);
        let rest = if more > 0 { format!("and {more} more") } else { String::new() };
        let language = doc.spoken();
        let rendered = crate::syntax::markdown::render_beside(
            &format!("{complaint}{rest}"),
            language,
            Some(self.lsp_settings.popup_code_width),
            None,
        );
        let bands = bands_for(&rendered.text, complaint.lines().count(), &severities);
        let opening = Opening {
            origin: view,
            anchor: doc.line_range(line).0,
            kind: PopupKind::Problems,
            transient: true,
            overloads: None,
            asked: None,
        };
        self.open_composed(rendered, bands, language, opening, w);
    }

    /// Open a popup on text composed here.
    fn open_composed(&mut self, rendered: crate::syntax::markdown::Rendered, bands: Vec<Band>, language: Language, opening: Opening, w: &Workers) {
        let mut composed = Document::rendered(Ask::Hover.label().to_string(), rendered, language);
        composed.bands = bands;
        let doc = self.docs.insert(composed);
        let mut view = self.new_view(doc);
        // A hover always wraps, whatever `settings.json` says about documents.
        // The two halves of one of these reply want opposite things: the code
        // has already been broken into lines and must keep them, while the prose around it arrives as one line
        // per paragraph — a sentence a server happened to write at 200
        // characters is not a line, it is a paragraph, and a popup as wide as
        // one is a popup nobody can read. So the box is measured around the
        // *code* (see `ui::popup`), and the prose wraps into whatever that
        // comes to.
        view.prefs = composed_prefs(true);
        self.open_popup(view, opening, w);
    }

    /// Rewrite every line terminator in a document, as one undoable change.
    ///
    /// This is the one place that reads a whole rope on purpose, and it is
    /// allowed to: it is a thing the user asked for once, by name, about a file
    /// they are looking at — not something a frame or a keystroke pays for. It
    /// is still a transaction, so it is one Ctrl+Z, and it still goes through
    /// `apply_edit`, so every other view of the rope follows it.
    ///
    /// The edits run back to front so each `start` is still true when its
    /// splice lands, and a file already ending its lines the right way produces
    /// no edits at all rather than a no-op transaction that dirties the buffer.
    fn set_line_ending(&mut self, view: TabId, ending: document::LineEnding, w: &Workers) {
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else {
            return;
        };
        let before: Vec<Caret> = self
            .views
            .get(&view)
            .map(|v| v.carets().to_vec())
            .unwrap_or_default();
        let Some(doc) = self.docs.get(doc_id) else { return };
        if doc.read_only {
            self.set_status("read-only");
            return;
        }
        if doc.linked.is_some() {
            self.set_status("each of these files ends its own lines: change them in its tab");
            return;
        }
        let text = &doc.text;
        let want = ending.as_str();
        let mut edits: Vec<Edit> = Vec::new();
        for line in 0..text.len_lines() {
            let start = text.line_to_char(line);
            let end = start + text.line(line).len_chars();
            let mut from = end;
            while from > start && matches!(text.char(from - 1), '\n' | '\r') {
                from -= 1;
            }
            if from == end {
                continue;
            }
            let had = text.slice(from..end).to_string();
            if had == want {
                continue;
            }
            edits.push(Edit {
                start: from,
                removed: had,
                inserted: want.to_string(),
            });
        }
        edits.reverse();

        if let Some(doc) = self.docs.get_mut(doc_id) {
            doc.line_ending = ending;
        }
        if edits.is_empty() {
            self.set_status(format!("line endings: {}", ending.label()));
            return;
        }
        let Some(doc) = self.docs.get_mut(doc_id) else { return };
        doc.apply_edits(&edits);
        let moved = document::Moved::by(&edits);
        let after: Vec<Caret> = before
            .iter()
            .map(|caret| Caret {
                anchor: moved.map(caret.anchor),
                cursor: moved.map(caret.cursor),
                ..*caret
            })
            .collect();
        if let Some(v) = self.views.get_mut(&view) {
            v.set_carets(after.clone());
        }
        self.follow_edits(Some(view), doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(view, before, after), edits),
            history::Grouping::Alone,
        );
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
        self.set_status(format!("line endings: {}", ending.label()));
    }

    /// A Save As said where the buffer goes. The buffer moves there — same
    /// rope, same undo history, same carets, new name — and is then saved the
    /// ordinary way.
    ///
    /// Nothing has been written when this runs. That is the point: the write
    /// goes through `save_tab` like every other, so the formatter runs, the
    /// trailing whitespace goes, and `FileSaved` does the bookkeeping once
    /// rather than twice. "Save As" is Ctrl+S with a different name on it.
    ///
    /// An untitled buffer has no old path to move *from*, so it is given one;
    /// anything else goes through `retarget`, which is the one place that knows
    /// everything a path is filed under.
    fn saved_as(&mut self, doc: DocId, path: PathBuf, close: Option<TabId>, w: &Workers) {
        // Replacing the file was agreed to, and not losing what was typed in it.
        if let Some(other) = self.doc_by_path(&path).filter(|other| *other != doc && self.docs.get(*other).is_some_and(Document::edited)) {
            self.part(other, &path, w);
        }
        let had = self.docs.get(doc).and_then(|d| d.path.clone());
        match had {
            Some(from) => {
                for saving in self.saving.values_mut().filter(|saving| saving.path == from) {
                    saving.is_left = true;
                }
                self.retarget(&from, &path, w)
            }
            None => {
                // One file, one buffer, here too: writing an untitled buffer
                // over a file that is already open makes them the same file.
                if let Some(other) = self.doc_by_path(&path).filter(|o| *o != doc) {
                    self.absorb(other, doc, w);
                }
                let language = crate::syntax::Language::from_path(&path);
                if let Some(document) = self.docs.get_mut(doc) {
                    document.path = Some(path.clone());
                    document.speak(language);
                    document.highlights.stale();
                    document.dirty.everything_from(0);
                }
                w.ipc.claim(path.clone());
                self.request_highlight(doc, w);
                self.announce_if_shown(doc, w);
                self.ask_git(&path, w);
            }
        }
        // Whatever the disagreement with the disk was, it was about the old
        // name. And the folder it is going into is one to watch now.
        self.conflicts.remove(&path);
        self.doc_watches_due = true;
        // Read before this was sent, so this save follows it already.
        if let Some(config) = self.configs_wanted.remove(&path) {
            self.set_config(doc, config);
        }
        // A tab that is only still open because it had nowhere to be saved
        // goes when the write lands — the same queue an ordinary save-and-close
        // waits in, so a write that fails leaves it where it is.
        if let Some(view) = close {
            self.close_after_save.entry(path).or_default().push(view);
        }
        // And now the save itself, through the one path a save goes through.
        let Some(view) = self.a_view_of(doc) else { return };
        let Some((window, index)) = self.locate_view(view) else { return };
        self.window = window;
        self.save_tab(index, w, false, true);
    }

    /// Some view of this document, preferring the one being worked in. Save As
    /// is about a document and the save is about a view, and for a document
    /// with two views either of them writes the same rope to the same path.
    fn a_view_of(&self, doc: DocId) -> Option<TabId> {
        let active = self.win().active_tab.and_then(|index| self.win().tabs.get(index));
        if let Some(tab) = active
            && self.views.get(&tab.id).is_some_and(|view| view.doc == doc)
        {
            return Some(tab.id);
        }
        self.views
            .iter()
            .find(|(_, view)| view.doc == doc)
            .map(|(id, _)| *id)
    }

    /// Whether a read should hand back the bytes of a file that has no text in
    /// it. Asked before every read, so the answer travels with the request and
    /// a file nobody wants to see is never decoded at all.
    fn reads_binaries(&self) -> bool {
        self.settings().binary_files == BinaryFiles::Open
    }

    /// A path moved. The buffers that were there are still the same buffers —
    /// they are now somewhere else.
    ///
    /// This is the whole of the retarget rule, in one place, so that every way
    /// a file can move — renamed from the tree, dragged somewhere else, Saved
    /// As, or moved by another program while the watcher was looking — ends up
    /// doing the same thing. A move is not a close and an open: the rope, the
    /// undo history, the carets and the scroll all stay exactly as they are,
    /// and only the name on the front changes.
    ///
    /// `from` may be a folder, in which case everything under it comes too: a
    /// renamed directory must not leave a tab pointing at a file that is not
    /// there, because the next save would write it back into existence at the
    /// old place.
    ///
    /// Bounded by the documents open, which is bounded by the tabs. It never
    /// walks the moved directory — what is *open* is what has to be corrected,
    /// and that list is already in hand.
    fn retarget(&mut self, from: &Path, to: &Path, w: &Workers) {
        if from == to {
            return;
        }
        self.user_file_moved(from, w);
        self.user_file_moved(to, w);
        // The sidebar first, because it is true whether or not anything under
        // the moved path is open: a folder renamed while it was expanded must
        // not fold itself up, and a root that was renamed is still a root.
        // Bounded by the folders shown, not by the tree.
        let moved_path = |path: &Path| -> Option<PathBuf> {
            if path == from {
                Some(to.to_path_buf())
            } else {
                path.strip_prefix(from).ok().map(|rest| to.join(rest))
            }
        };
        for window in self.windows.iter_mut() {
            let tree = &mut window.tree;
            tree.moved(&moved_path);
            // The reopen stack, every window's and not just this one's: a file
            // that moved is still that file wherever it was closed, and
            // Ctrl+Shift+T on the name it left is a read of a file that is not
            // there any more.
            //
            // Here rather than with the open documents below, which is where
            // this used to be and where it could never fire: that loop is over
            // `moved`, which is built from `docs`, and a path on the reopen
            // stack is by definition one with no tab on it. It was comparing
            // closed files against the old paths of *open* ones. This is the
            // same reason `places` and `undo_store` are retargeted above the
            // early return — what was closed is exactly what is not open.
            for closed in window.closed.iter_mut() {
                if let Some(path) = closed.path.as_deref()
                    && let Some(new) = moved_path(path)
                {
                    closed.path = Some(new);
                }
            }
            // The places you were working in a file that has been closed are
            // filed under its name, so they move with it too — otherwise going
            // back after a rename reads the file back into existence at the
            // name it no longer has. The places in a file that is *open* name
            // the view, and a view does not care what its document is called.
            window.jumps.moved(from, to);
        }
        self.opened_dirs(&[to.to_path_buf()], w);
        // And what was cut is still cut, at the name it has now: the rows to
        // draw as leaving are the rows that are leaving, wherever the file
        // itself has got to in the meantime. Sorted after, because the order is
        // what makes a folder swallow what is under it.
        if !self.cut.is_empty() {
            for path in self.cut.iter_mut() {
                if let Some(new) = moved_path(path) {
                    *path = new;
                }
            }
            self.cut.sort();
        }
        // A file that moves is still that file, so where it was read from is
        // still where it was left: the remembered places move too, whether or
        // not anything under the moved path happens to be open — which is why
        // this is above the early return below.
        self.places.retarget(from, to);
        // And the histories kept for the files that were open last time, when
        // they have been read: an entry left under the old name would be
        // offered to whatever appears there next.
        self.undo_store.retarget(from, to);
        if !self.undo_read {
            self.undo_moves.push((from.to_path_buf(), to.to_path_buf()));
        }
        self.named_after(from, to, &moved_path, w);
        // Which open buffers the move covers, and where each one lands. The
        // path itself, and — when it is a folder — everything below it.
        let moved: Vec<(DocId, PathBuf, PathBuf)> = self
            .docs
            .iter()
            .filter_map(|(id, doc)| {
                let old = doc.path.clone()?;
                let new = if old == from {
                    to.to_path_buf()
                } else {
                    to.join(old.strip_prefix(from).ok()?)
                };
                Some((id, old, new))
            })
            .collect();
        // Said of files at names they no longer have: the server says it again
        // about the new ones.
        self.elsewhere.retain(|path, _| moved_path(path).is_none());
        for path in self.held.iter_mut().flat_map(|held| &mut held.files) {
            if let Some(new) = moved_path(path) {
                *path = new;
            }
        }
        // The tabs of results showing lines under it, open or not.
        self.links_moved(&moved_path);
        if moved.is_empty() {
            return;
        }

        for (id, old, new) in &moved {
            // One file, one buffer: if something is already open at the
            // destination it is the *same file* now, so its views move onto
            // this rope rather than a second rope existing for one path. This
            // is what a Save As over an open file does, and leaving both would
            // be exactly the two-buffers-one-path state this editor refuses.
            if let Some(other) = self.doc_by_path(new).filter(|other| other != id) {
                self.absorb(other, *id, w);
            }

            let language = crate::syntax::Language::from_path(new);
            // The server was told about a file at the old path, in the language
            // it had there; that file is gone as far as it is concerned, and
            // the project it belongs to is decided again on the way back in.
            self.withdraw(*id, w);
            self.senders.remove(new);
            let Some(doc) = self.docs.get_mut(*id) else { continue };
            doc.path = Some(new.clone());
            // Moved, not deleted: the file is at the new name.
            doc.gone = false;
            // The name decides the language, so a `.txt` renamed to `.rs` is
            // Rust from here on. An explicit choice from the status bar is left
            // alone — it was made about this buffer, not about its name.
            doc.speak(language);
            // The colours in hand were right for the text and stay right for
            // it; only what they were *computed by* may have changed.
            doc.highlights.stale();
            doc.dirty.everything_from(0);
            // And the claim on the path follows it, or a second process asked
            // to open the new name would be sent to whoever held it before.
            w.ipc.retract(old.clone());
            w.ipc.claim(new.clone());

            self.request_highlight(*id, w);
            self.announce_if_shown(*id, w);
        }

        // Everything else the editor files under a path. A stale key here is
        // not cosmetic: `saving` decides which version a write reports, and
        // `user_marks` is what keeps a file of ours from being read back over
        // the state it was written from.
        fn rename<V>(map: &mut HashMap<PathBuf, V>, old: &Path, new: &Path) {
            if let Some(value) = map.remove(old) {
                map.insert(new.to_path_buf(), value);
            }
        }
        for (_, old, new) in &moved {
            rename(&mut self.user_marks, old, new);
            for saving in self.saving.values_mut().filter(|saving| saving.path == *old) {
                saving.path.clone_from(new);
            }
            rename(&mut self.close_after_save, old, new);
            if self.conflicts.remove(old) {
                self.conflicts.insert(new.clone());
            }
        }

        // A file moved out of one project and into another is in another
        // repository, on another branch. Coalesced by folder, so a directory
        // of thirty files renamed above them is one question.
        for (id, _, new) in &moved {
            if let Some(doc) = self.docs.get_mut(*id) {
                // Not left saying the old branch while the answer is in
                // flight: what was true of where it was is not a fact about
                // where it is.
                doc.git_branch = None;
            }
            self.ask_git(new, w);
        }
        w.fs.read_configs(moved.iter().map(|(_, _, new)| new.clone()).collect());

        // A buffer that merged with another lets go of the results' lines it
        // was showing; under its new path it takes them up again.
        for (id, _, _) in &moved {
            self.link_doc(*id);
        }
        // The folders being watched for the open files' sake are different
        // folders now.
        self.doc_watches_due = true;
    }

    /// What names files and folders, open or not, and is no document of theirs.
    fn named_after(&mut self, from: &Path, to: &Path, moved: &impl Fn(&Path) -> Option<PathBuf>, w: &Workers) {
        let rename = |path: &mut PathBuf| {
            if let Some(new) = moved(path) {
                *path = new;
            }
        };
        self.openings_moved(moved, w);
        for window in &mut self.windows {
            window.last_dir.iter_mut().for_each(rename);
            for git in window.closed.iter_mut().filter_map(|closed| closed.git.as_mut()) {
                (git.root, git.rel) = repo_moved(&git.root, &git.rel, moved);
            }
            // A question that is up is still about the file it names.
            for button in window.dialog.iter_mut().flat_map(|dialog| &mut dialog.buttons) {
                match &mut button.action {
                    Some(Action::ReloadPath(path) | Action::DiffWithDisk(path) | Action::KeepBuffer(path)) => rename(path),
                    Some(Action::SaveAsAdministrator { path, .. }) => rename(path),
                    _ => {}
                }
            }
        }
        for shelf in self.shelves.values_mut() {
            match &mut shelf.kind {
                shelf::Kind::Files(files) => files.roots.iter_mut().for_each(rename),
                shelf::Kind::Find(find) => find.roots.iter_mut().for_each(rename),
                _ => {}
            }
        }
        for doc in self.docs.values_mut() {
            if let Some(pending) = &mut doc.commit {
                pending.paths.iter_mut().for_each(rename);
            }
            if let Some(linked) = &mut doc.linked {
                linked.asked.roots.iter_mut().for_each(rename);
            }
            if let Some(run) = doc.git.as_deref_mut() {
                let (root, rel) = repo_moved(&run.root, &run.rel, moved);
                if (&root, &rel) != (&run.root, &run.rel) {
                    *run = run.op.plan(&crate::git::Repo { root, rel }, &self.git_settings);
                }
            }
        }
        for unasked in &mut self.unasked {
            rename(&mut unasked.path);
        }
        // The files a server led to, and the projects they were led to from.
        self.senders = std::mem::take(&mut self.senders)
            .into_iter()
            .map(|(mut path, mut project)| {
                rename(&mut path);
                rename(&mut project);
                (path, project)
            })
            .collect();
        if self.language_tool.names_under(from) {
            let mut config = (*self.language_tool).clone();
            config.skipped_files.iter_mut().for_each(|path| {
                if let Some(new) = moved(Path::new(path)) {
                    *path = new.to_string_lossy().into_owned();
                }
            });
            self.language_tool = std::sync::Arc::new(config);
            self.save_skipped_files(w);
        }
        if self.folders.iter().any(|folder| folder.starts_with(from)) {
            self.folder_moved(from, to, w);
        }
    }

    /// An open file is about to land on another that is open with unsaved text.
    /// Merging would lose that text, and nobody was asked: its file is gone, so
    /// it stays as a buffer without one.
    fn part_unsaved(&mut self, from: &Path, to: &Path, w: &Workers) {
        let landed_on: Vec<(DocId, PathBuf)> = self
            .docs
            .iter()
            .filter(|(_, doc)| doc.edited())
            .filter_map(|(id, doc)| Some((id, doc.path.clone()?)))
            .filter(|(id, path)| {
                let Ok(rest) = path.strip_prefix(to) else { return false };
                let source = if rest == Path::new("") { from.to_path_buf() } else { from.join(rest) };
                self.doc_by_path(&source).is_some_and(|source| source != *id)
            })
            .collect();
        for (id, path) in landed_on {
            self.part(id, &path, w);
        }
    }

    /// Leave this document as a buffer without a file.
    fn part(&mut self, id: DocId, path: &Path, w: &Workers) {
            self.withdraw(id, w);
            self.conflicts.remove(path);
            if let Some(doc) = self.docs.get_mut(id) {
                doc.path = None;
                doc.disk = None;
                doc.gone = false;
                doc.git_branch = None;
                doc.history.never_saved();
            }
            // A tab of results may be all that was showing it.
            let is_shown = self.views.iter().any(|(view, v)| v.doc == id && self.locate_view(*view).is_some());
            if !is_shown {
                self.open_doc_tab(id);
            }
            self.unlink_doc(id, w);
    }

    /// Two documents turned out to be one file. Every view of `stale` is moved
    /// onto `keep`, and `stale` goes.
    ///
    /// The views are *moved*, not closed and reopened: each keeps its own
    /// carets and scroll, clamped to the rope it now shows. Closing them would
    /// take the tabs away from under whoever was reading them.
    fn absorb(&mut self, stale: DocId, keep: DocId, w: &Workers) {
        self.links_absorbed(stale, keep, w);
        // What was drawn over the text that is going is not about this one.
        self.undecorate(&[stale]);
        let len = self.docs.get(keep).map(|d| d.len_chars()).unwrap_or(0);
        for view in self.views.values_mut().filter(|v| v.doc == stale) {
            view.doc = keep;
            view.clamp(len);
            // The folds do not come across. A caret carried into the surviving
            // rope is an offset clamped into it — a few lines out at worst, and
            // the same answer a reload gives — but a fold is a *range*, and a
            // range that lands somewhere arbitrary hides forty lines of a file
            // the user never folded. Two documents turning out to be one file
            // is rare and is already a surprise; the honest thing is to show
            // all of it.
            view.folds.clear();
        }
        // The places in those views are offsets into the rope that is going,
        // so they are held inside the one that stays. Clamped rather than
        // mapped: there is no diff between two documents that turned out to be
        // one file, which is the same answer the carets get a line above.
        let carried: HashSet<TabId> = self
            .views
            .iter()
            .filter(|(_, v)| v.doc == keep)
            .map(|(tab, _)| *tab)
            .collect();
        for win in self.windows.iter_mut() {
            win.jumps
                .remap(|view, pos| carried.contains(&view).then(|| pos.min(len)));
        }
        if let Some(mut doc) = self.docs.remove(stale) {
            doc.withdraw_embedded(w);
            if let Some(path) = doc.path {
                w.ipc.retract(path.clone());
                for by in doc.servers {
                    w.lsp.did_close(path.clone(), by);
                }
            }
        }
        w.highlight.drop_doc(stale);
        w.prose.drop_doc(stale);
    }

    /// Ask the colourer what the caret is standing inside of.
    ///
    /// Not coalesced against the colouring pass and not marked in flight: it is
    /// one keystroke's worth of work on a worker that is already holding the
    /// checkpoints, and it neither produces nor invalidates a highlight map.
    /// It takes `dirty` like the colour request does: the worker applies the
    /// edits each request carries as it arrives, so each must arrive once.
    fn ask_scope(
        &mut self,
        view: TabId,
        at: Option<usize>,
        ask: crate::state::action::ScopeAsk,
        w: &Workers,
    ) {
        let Some(v) = self.views.get(&view) else {
            return;
        };
        // The one place a scope is asked about. Not per-caret, deliberately:
        // the answer is a popup, and a popup per caret is a screen of boxes
        // covering the text they are about. Pointed at a character it is that
        // character; from a chord it is the caret the view is following.
        let at = at.unwrap_or_else(|| v.cursor());
        let doc = v.doc;
        let chosen = self.syntax_choice_for(doc);
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        w.highlight.scope(crate::workers::highlight::ScopeRequest {
            doc,
            version: document.version,
            view,
            language: document.language,
            path: document.path.clone(),
            syntax_choice: chosen,
            text: document.text.clone(),
            dirty: std::mem::replace(&mut document.dirty, Dirty::CLEAN),
            at: at.min(document.text.len_chars()),
            ask,
            embeds: self.settings.embeds(),
        });
    }

    /// The other answer: what the word is, added to `skip_scopes`, so the
    /// checker leaves text of that kind alone from here on.
    ///
    /// `prose_skip_term` picks it out of the stack — the kind of text rather
    /// than the language it was written in, per the rules at that function —
    /// and a stack that holds nothing narrower than the file falls back to the
    /// file's own scope: `text.html.markdown` for prose in a markdown
    /// paragraph, which is "stop checking markdown" and is as narrow as that
    /// stack can be read.
    ///
    /// Never the term out of `scopes` that matched, which is what the report
    /// carries: that term is `text` — every prose file there is — and one
    /// click may not turn the checker off for all of them.
    ///
    /// The status line names what was written, because `language-tool.json` is
    /// where it can be taken back out.
    fn skip_prose_scope(&mut self, doc: DocId, version: u64, scopes: &[String], w: &Workers) {
        // The stack describes the text as it was when the question was asked;
        // typed over since, it describes nothing — and a term written into the
        // user's settings from a stale answer is one they would have to find
        // and delete.
        if self.docs.get(doc).is_none_or(|d| d.version != version) {
            return;
        }
        let scope = match crate::syntax::sublime::prose_skip_term(scopes) {
            Some(term) => term.to_string(),
            None => match scopes.first() {
                Some(root) => root.clone(),
                None => return,
            },
        };
        let mut config = (*self.language_tool).clone();
        config.skip_scope(&scope);
        self.set_language_tool(config, w);
        self.save_language_tool(w);
        self.set_status(format!("not checking {scope}"));
    }

    /// The third answer: hand the stack to the report that asked for it, which
    /// is what its "Disable Scope" menu is built from.
    ///
    /// Only the report that is still about that character in that view gets it
    /// — the box may have been answered, dismissed or replaced by another in
    /// the frames the colourer took — and only while the document is the one
    /// the stack was read from, per every other derived thing here.
    fn hold_scopes(&mut self, doc: DocId, version: u64, view: TabId, at: usize, scopes: Vec<String>) {
        if self.docs.get(doc).is_none_or(|d| d.version != version) {
            return;
        }
        for window in self.windows.iter_mut() {
            if let Some(report) = window.report.as_mut().filter(|r| r.view == view && r.at == at)
            {
                report.scopes = scopes;
                return;
            }
        }
    }

    /// The answer, in a popup at the character it was asked about — innermost
    /// scope last, the order a `.sublime-syntax` writes them in and the order a
    /// colour scheme's selectors are read in.
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    fn show_scope(
        &mut self,
        doc: DocId,
        version: u64,
        view: TabId,
        at: usize,
        syntax: Option<std::sync::Arc<str>>,
        scopes: Vec<String>,
        w: &Workers,
    ) {
        // The scopes describe the text as it was when the question was asked.
        // Typed over since, they describe nothing.
        if self.docs.get(doc).is_none_or(|d| d.version != version) {
            return;
        }
        if scopes.is_empty() {
            self.set_status("no scope here".to_string());
            return;
        }
        let title = syntax
            .as_deref()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "scope".into());
        let text = scopes.join("\n");
        let popup_doc = self.docs.insert(Document::composed(
            title,
            Rope::from_str(&text),
            Language::PlainText,
            Vec::new(),
        ));
        let mut popup_view = self.new_view(popup_doc);
        // A scope name is one token with dots in it. Wrapping one would break it
        // where nothing breaks.
        popup_view.prefs = composed_prefs(false);
        let opening = Opening {
            origin: view,
            anchor: at,
            kind: PopupKind::Info,
            overloads: None,
            transient: false,
            asked: None,
        };
        self.open_popup(popup_view, opening, w);
    }

    /// Which syntax this document has been *told* to use, if any: what somebody
    /// said about this one file, else what they said about its extension.
    fn syntax_choice_for(&self, doc: DocId) -> Option<std::sync::Arc<str>> {
        self.docs.get(doc).and_then(|d| {
            d.syntax_choice.clone().or_else(|| {
                pin_key(d.path.as_deref())
                    .and_then(|key| self.settings().syntax_by_extension.get(&key))
                    .map(|name| std::sync::Arc::from(name.as_str()))
            })
        })
    }

    // ---- jobs that report into a tab ---------------------------------------

    // ---- find files named --------------------------------------------------

    // ---- a tab of results, linked to its files ---------------------------

    // ---- the search that is about one file ---------------------------------

    /// Call off whatever walk this shelf is waiting on.
    ///
    /// What was found by then stays on screen in both cases: it is a true
    /// answer to the question, only not the whole of it.
    fn stop_shelf(&mut self, view: TabId) {
        match self.shelves.get(&view).map(|s| &s.kind) {
            Some(shelf::Kind::Files(_)) => self.stop_find_files(view),
            Some(shelf::Kind::Find(find)) => {
                let found = match find.without {
                    true => found::plural(find.files, "file", "files"),
                    false => found::plural(find.found, "match", "matches"),
                };
                let asked = find.asked.clone();
                // A walk waiting to be told whether to go on is told no; one
                // still walking sees the generation move.
                if let Some(resume) = &find.resume {
                    let _ = resume.send(false);
                }
                self.search_generation += 1;
                let generation = self.search_generation;
                asked.store(generation, std::sync::atomic::Ordering::Relaxed);
                if let Some(shelf::Kind::Find(find)) =
                    self.shelves.get_mut(&view).map(|s| &mut s.kind)
                {
                    find.generation = generation;
                    find.then_replace = false;
                }
                self.rebuild_find_shelf(view, false);
                self.set_status(format!("stopped at {found}"));
            }
            _ => {}
        }
    }

    /// Put a popup up, hanging off `origin` at `anchor`.
    ///
    /// A view has at most one popup: opening a second from the same place
    /// replaces the first, and takes down everything that was opened from it —
    /// a chain of stale windows pointing at a question nobody asked.
    fn open_popup(&mut self, view: EditorView, opening: Opening, w: &Workers) {
        let Opening { origin, anchor, kind, transient, asked, overloads } = opening;
        // A popup hangs off a view, and a view is in a window: a server's
        // answer about a file in the other window opens *there*, however long
        // it took to arrive and wherever the user has moved to since.
        if let Some(window) = self.window_of_view(origin) {
            self.window = window;
        }
        if let Some(index) = self.win().popups.iter().position(|p| p.origin == origin) {
            self.close_popups_from(index, w);
        }
        let id = self.next_tab();
        let doc = view.doc;
        self.views.insert(id, view);
        // Text we composed is not worth numbering — the numbers would be our
        // own paragraphs — and nothing at this size is worth a minimap.
        let chrome = Chrome::BARE;
        self.win_mut().popups.push(Popup {
            id,
            origin,
            anchor,
            content: Box::new(EditorTab { chrome }),
            kind,
            transient,
            asked,
            overloads,
            width: None,
            above: None,
        });
        self.request_highlight(doc, w);
    }

    /// Take down the innermost popup.
    fn close_popup(&mut self, w: &Workers) {
        let last = self.win().popups.len().saturating_sub(1);
        if !self.win().popups.is_empty() {
            self.close_popups_from(last, w);
        }
    }

    /// Take down a popup and everything opened from it. The chain is ordered
    /// by depth, so that is a truncation.
    fn close_popups_from(&mut self, index: usize, w: &Workers) {
        if index >= self.win().popups.len() {
            return;
        }
        for popup in self.win_mut().popups.split_off(index) {
            self.release_view(popup.id, w);
        }
    }

    /// A view is going, so the places on the trails that named it have to say
    /// where they are some other way.
    ///
    /// Another view of the same document, when there is one — the place has
    /// not moved, only the window onto it. Otherwise the file and the line it
    /// was on, which is the last moment the rope can answer that question, and
    /// what lets going back reopen a file you closed an hour ago. A place in a
    /// buffer with no file goes with the buffer: there is nothing to reopen.
    ///
    /// Every window's trails, because a view is closed here and remembered
    /// next door. One pass over capped lists, on a keystroke that closes a tab
    /// rather than on every one that walks a trail.
    fn settle_trails(&mut self, view: TabId, doc: DocId) {
        // Which view each *window* would use instead, which is a view of its
        // own: another window's is no use to this one — it cannot show it, so
        // the place would be dropped the first time back walked past it. With
        // no view of its own, the file: opening it here is a second view onto
        // the one rope, which is what the fourth rule asks for anyway.
        let instead: Vec<(WindowId, Option<TabId>)> = self
            .windows
            .iter()
            .map(|win| {
                let mine = win
                    .tabs
                    .iter()
                    .map(|t| t.id)
                    .chain(win.popups.iter().map(|p| p.id))
                    .find(|id| *id != view && self.views.get(id).is_some_and(|v| v.doc == doc));
                (win.id, mine)
            })
            .collect();
        let docs = &self.docs;
        let Some(document) = docs.get(doc) else { return };
        let path = document.path.as_deref();
        for (id, instead) in instead {
            let Some(win) = self.windows.iter_mut().find(|win| win.id == id) else {
                continue;
            };
            win.jumps.settle(view, |pos| match instead {
                Some(view) => Some(jumps::At::Open { view, pos }),
                None => path.map(|path| jumps::At::Closed {
                    path: path.to_path_buf(),
                    line: document.line_of(pos),
                }),
            });
        }
    }

    /// Drop a view, and the document with it when nothing else is looking at
    /// it. Tabs and popups share this: they are the same thing.
    fn release_view(&mut self, id: TabId, w: &Workers) {
        let Some(view) = self.views.remove(&id) else {
            return;
        };
        // The shelf is the view's, so it goes with it — here as well as in
        // `close_tab`, because a window closing drops its tabs through this
        // route and never through that one. A shelf left behind would be an
        // entry keyed by a view nobody has for the rest of the session.
        self.shelves.remove(&id);
        self.settle_trails(id, view.doc);
        // A report points into a view. The view going means the report is
        // about nothing, in whichever window was showing it.
        for window in self.windows.iter_mut() {
            if window.report.as_ref().is_some_and(|r| r.view == id) {
                window.report = None;
            }
        }
        // And so does a list of what could be typed into it. It draws nothing
        // once the view is gone — `completions` looks the view up — but it
        // would sit there holding a server's whole answer until something else
        // opened one.
        self.close_completions_of(id, w);
        self.let_go(view.doc, w);
    }

    /// Let a document go when nothing looks at it any more, and say whether it
    /// went. The one way out for one whose last view has closed.
    fn let_go(&mut self, doc: DocId, w: &Workers) -> bool {
        if self.views.values().any(|v| v.doc == doc) {
            return false;
        }
        if let Some(mut document) = self.docs.remove(doc) {
            crate::workers::release::text(document.text.clone());
            // What was done in it is not over because the tab is: the file
            // opened again gets its history back.
            self.keep_history(&document);
            document.withdraw_embedded(w);
            if let Some(linked) = document.linked.take() {
                self.drop_links(*linked, false, w);
            }
            if let Some(path) = document.path.clone() {
                // Nobody here holds it any more, so the next window that wants
                // it should get it rather than be sent here.
                w.ipc.retract(path.clone());
                // No buffer to disagree with the disk any more.
                self.conflicts.remove(&path);
                for by in &document.servers {
                    w.lsp.did_close(path.clone(), by.clone());
                }
                // Back to what the disk holds, for them.
                if document.is_dirty() {
                    self.heard_beside(doc, &document.servers);
                }
            }
        }
        self.trimming.remove(&doc);
        w.highlight.drop_doc(doc);
        w.prose.drop_doc(doc);
        self.release_held();
        true
    }

    /// A document is going: what could still be undone in it goes to the
    /// store, under the path it was.
    ///
    /// The history used to die with the last view of a file, so closing a tab
    /// and opening it again — which is a thing people do without thinking of
    /// it as anything — silently threw away every step behind it, while
    /// closing the *editor* kept them. It is the same history either way, and
    /// the store is already keyed by path and already guards what it hands
    /// back with a stamp.
    ///
    /// Everything it needs is in hand: three fields for the stamp, and the
    /// stack trimmed as it is copied, to the same ceiling it would be written
    /// with. No syscall, and nothing proportional to anything but the history
    /// being kept.
    fn keep_history(&mut self, document: &Document) {
        use crate::user::undo::{self, Entry, Stamp};
        // Composed text a server sent is not a file and cannot be undone back
        // into one, and a buffer that never had a file has nowhere to be
        // filed under.
        if document.read_only {
            return;
        }
        let Some(path) = document.path.clone() else { return };
        if document.history.is_empty() {
            return;
        }
        // A buffer that was ahead of its file has nowhere to come back from.
        // Closing it either saved it first — in which case it is not this —
        // or threw the text away: reopening the file re-reads the disk, since
        // a closed tab is remembered as a path and nothing else. The stamp
        // would refuse this history for ever, so keeping it would hold one of
        // the store's places and up to half a megabyte to say nothing.
        //
        // One narrow case goes with it: a save dispatched and the tab closed
        // before the write lands is still `dirty` here, and its history is
        // dropped though the file is about to hold exactly that text. Keeping
        // it would need the mark of a text only the worker has — hashing the
        // buffer here is a walk of the whole rope on the UI thread — and what
        // it would buy is the history of a file the user has just closed. The
        // ordinary way of closing an edited tab answers "Save", which closes
        // it when the write lands and is clean by then.
        //
        // The way out is different, and this is the whole of the difference:
        // there `session.json` carries the unsaved text, so the buffer comes
        // back as it was and the history still describes it.
        if document.edited() {
            return;
        }
        self.undo_store.insert(
            path,
            Entry {
                stamp: Stamp::of(document.len_chars(), document.edited(), document.disk),
                undo: undo::tail(document.history.steps(), undo::MAX_DOC_BYTES).to_vec(),
                redo: undo::tail(document.history.ahead(), undo::MAX_DOC_BYTES).to_vec(),
            },
        );
    }

    /// Where this view lands `dy` rows from where it is: the line, and the row
    /// inside it. The walk is the widget's — the same function that draws the
    /// wrapping does the counting — so a scroll the widget asked for and the
    /// scroll applied here cannot disagree.
    fn stepped(&self, tab: TabId, dy: f32) -> (f64, usize) {
        let Some(view) = self.views.get(&tab) else {
            return (0.0, 0);
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return (view.scroll_y + dy as f64, 0);
        };
        crate::tabs::editor::step_rows(
            doc,
            &view.folds,
            self.tab_width(doc),
            self.wrap_width(view),
            (view.scroll_y, view.scroll_row),
            dy,
        )
    }

    /// And how far into that line, for a view that wraps: the row of it the
    /// scroll stops on.
    ///
    /// Without wrapping there is nothing to answer — a line is one row — and
    /// `max_scroll_line` is the whole of where scrolling stops. Wrapped, the
    /// line it stops on may be worth a screenful on its own, and stopping at
    /// the *top* of it would leave the end of the file below the bottom edge
    /// with no scroll able to reach it.
    ///
    /// Costs the rows between that line and the end of the file, which is a
    /// window's worth and the one line straddling the top of it — the walk
    /// stops the moment it has counted past what fits, so it is never the
    /// length of the document.
    fn max_scroll_row(&self, tab: TabId, max_line: f64) -> usize {
        let Some(view) = self.views.get(&tab) else {
            return 0;
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return 0;
        };
        // A view that has never been drawn has no width and therefore no rows
        // to be inside of.
        let Some(width) = self.wrap_width(view) else {
            return 0;
        };
        let past_end = self.settings_in(tab).scroll_past_end && !self.is_popup(tab);
        let fits = crate::tabs::editor::scroll_bound_rows(view.rows, past_end);
        crate::tabs::editor::tail_row(doc, &view.folds, self.tab_width(doc), width, fits, max_line)
    }

    /// Where a position in lines lands in a wrapped view: the scroll and the
    /// row inside its line. `None` when the view does not wrap.
    fn at_line_position(&self, tab: TabId, position: f64) -> Option<(f64, usize)> {
        let view = self.views.get(&tab)?;
        let doc = self.docs.get(view.doc)?;
        let width = self.wrap_width(view)?;
        Some(crate::tabs::editor::at_line_position(
            doc,
            &view.folds,
            self.tab_width(doc),
            Some(width),
            position,
        ))
    }

    /// The width the widget last wrapped this view at, while it wraps: with
    /// wrap off a line is a row, and nothing about rows needs a width.
    fn wrap_width(&self, view: &EditorView) -> Option<usize> {
        (view.prefs.word_wrap(self.settings_for(self.syntax_of(view.doc))) && view.cols > 0).then_some(view.cols)
    }

    /// The furthest first-line a view may scroll to.
    ///
    /// The last line at the *bottom* of the window, which is why it needs the
    /// height of the window — kept in the view, reported by the editor
    /// whenever it changes. With `scroll_past_end` the window it is measured
    /// against is the top half of the real one, so the end of the file stops
    /// in the middle of the screen and the blank after it is half a page.
    /// Bring a view back inside where it may scroll, as a line and a row of
    /// it (`editor::clamp_scroll`), after something other than a scroll moved
    /// the end of the file or the view.
    fn clamp_scroll(&mut self, tab: TabId) {
        let max = self.max_scroll_line(tab);
        let max_row = self.max_scroll_row(tab, max);
        if let Some(view) = self.views.get_mut(&tab) {
            let (y, row) = crate::tabs::editor::clamp_scroll((view.scroll_y, view.scroll_row), (max, max_row));
            (view.scroll_y, view.scroll_row) = (y.max(0.0), row);
        }
    }

    pub fn max_scroll_line(&self, tab: TabId) -> f64 {
        let Some(view) = self.views.get(&tab) else {
            return 0.0;
        };
        // Rows, not lines: a scroll offset counts what the view can show, and a
        // view hiding half a file has half as far to go.
        let lines = view.folds.visible_lines(
            self.docs.get(view.doc).map(|d| d.len_lines()).unwrap_or(0),
        );
        // Not in a popup, whatever the setting says: a popup is exactly as tall
        // as its answer, so there is no page to write on below the last line —
        // room to scroll past it is room to scroll the answer off the top and
        // be left looking at an empty box. The preference is about a document
        // you are typing in, and a popup is something you are reading.
        let past_end = self.settings_in(tab).scroll_past_end && !self.is_popup(tab);
        // What the widget measured, when it has: only it knows where the text
        // wraps, and a wrapped line is several rows, so stopping a window's
        // worth of *lines* from the end would leave the last one below the
        // bottom edge. Never past the document, so an edit that shortened the
        // file cannot leave a stale measurement pointing into nothing, and
        // never before the line-count bound, which is the floor either way.
        let lines_bound =
            lines.saturating_sub(crate::tabs::editor::scroll_bound_rows(view.rows, past_end))
                as f64;
        lines_bound.max(view.tail.min(lines.saturating_sub(1) as f64))
    }

    // ---- folding ---------------------------------------------------------

    /// Bring every view's folds back in step with the buffer it is looking at,
    /// and bring any caret that has ended up inside one back into sight.
    ///
    /// Once a frame, after the actions are drained and before anything is
    /// drawn — the same shape `sync_settings` has, and for the same reason: a
    /// fold's line numbers are derived from offsets an edit moved, and this is
    /// the point where "as late as possible" is still not "wrong for a frame".
    ///
    /// A view with nothing folded — which is nearly all of them, nearly all
    /// the time — costs one `is_empty`.
    /// Work out what each window's tabs are called, if the files open in it
    /// have changed.
    ///
    /// A label is about *the other tabs*, so one of them is not a question
    /// that can be answered on its own — which is why asking per tab, as the
    /// tab bar did twice a frame, was quadratic in the tabs and walked a path
    /// per comparison. The key is a hash of the paths rather than a revision
    /// on the side, because a tab opened, closed, moved between windows or
    /// renamed under one has to count, including from code written later:
    /// what a label is made of is what says whether it moved.
    pub fn sync_tab_labels(&mut self) {
        use std::hash::{Hash, Hasher};
        // Hashed where they lie: a still frame — nearly all of them — copies no
        // path, and only a window whose key moved collects its paths.
        let mut wanted: Vec<(WindowId, u64)> = Vec::new();
        for win in self.windows.iter() {
            let mut hasher = rustc_hash::FxHasher::default();
            for tab in &win.tabs {
                if let Some(path) = self.doc_of(tab.id).and_then(|doc| doc.path.as_deref()) {
                    path.hash(&mut hasher);
                }
            }
            let key = hasher.finish();
            if win.labels_from != key {
                wanted.push((win.id, key));
            }
        }
        for (id, key) in wanted {
            let Some(win) = self.win_by(id) else { continue };
            let labels: std::collections::HashMap<std::path::PathBuf, String> = win
                .tabs
                .iter()
                .filter_map(|tab| self.doc_of(tab.id)?.path.as_deref())
                .map(|path| (path.to_path_buf(), self.tab_label_now(win, path)))
                .collect();
            if let Some(win) = self.win_by_mut(id) {
                win.labels = labels;
                win.labels_from = key;
            }
        }
    }

    /// Flatten each window's rows again if the shape they are of has moved.
    ///
    /// Here, before a pass, for the same reason `sync_folds` is: what is drawn
    /// must never be a version behind what is open. Two `u64` comparisons per
    /// window when nothing has changed — which is every frame in which the
    /// user did not expand a folder and the disk said nothing.
    pub fn sync_tree_rows(&mut self) {
        let cache = &self.tree_cache;
        for window in self.windows.iter_mut() {
            window.tree.sync_rows(cache);
        }
    }

    pub fn sync_folds(&mut self) {
        let stale: Vec<TabId> = self
            .views
            .iter()
            .filter(|(_, v)| !v.folds.is_empty())
            .map(|(id, _)| *id)
            .collect();
        // A window that does not fold has nothing folded — which `ToggleFolding`
        // makes true when it is turned off, and which has to *stay* true. A view
        // can arrive folded afterwards: restored from a session whose window had
        // said no, or a tab torn off into a window that has. Left alone it would
        // be a fold in force with no arrow to open it and no command that would.
        //
        // Enforced here rather than at each of those doors, because a door
        // nobody thought of is the whole failure. Only views that have folds are
        // asked, so a window with folding off costs nothing once it is empty.
        let off: Vec<TabId> = stale
            .iter()
            .copied()
            .filter(|id| {
                self.views
                    .get(id)
                    .is_some_and(|view| !view.prefs.folding(self.settings_for(self.syntax_of(view.doc))))
            })
            .collect();
        for id in off {
            self.refold(id, |folds, _, _, _| folds.clear());
        }
        for id in stale {
            let Some(doc_id) = self.views.get(&id).map(|v| v.doc) else {
                continue;
            };
            let Some(version) = self.docs.get(doc_id).map(|d| d.version) else {
                continue;
            };
            let Some(view) = self.views.get(&id) else { continue };
            // Both questions asked before the rope is touched, because in the
            // steady state — a folded view nobody is typing in — the answer to
            // both is no, and a snapshot per view per frame for that is a
            // snapshot for nothing.
            //
            // The caret walk stops at the last fold rather than running to the
            // end of the carets: the folds and the carets are both sorted, so
            // once it is past the last fold there is nothing left to find. A
            // hundred carets below what is folded cost nothing.
            let hidden = view
                .folds
                .heads_hiding(view.carets().iter().map(|c| c.cursor));
            if !view.folds.is_stale(version) && hidden.is_empty() {
                continue;
            }
            let Some(text) = self.docs.get(doc_id).map(|d| d.text.clone()) else {
                continue;
            };
            let Some(view) = self.views.get_mut(&id) else {
                continue;
            };
            view.folds.sync(&text, version);
            // A caret found inside a fold got there by *arriving* — a search
            // hit, a symbol picked out of a list, a definition jumped to, an
            // undo that put the text back, which counts as arriving too: it is
            // a command, and what it undid is the thing you want to see.
            // Moving cannot do it: every motion steps out (`Folds::step_out`),
            // and a click has no row inside a fold to land on. So this one walk
            // of two sorted lists is the whole of "arriving somewhere hidden
            // opens it", and no jump command has to know folding exists.
            //
            // Asked again below, because the sync above may have moved the
            // folds under the answer worked out before the rope was fetched.
            let heads = view
                .folds
                .heads_hiding(view.carets().iter().map(|c| c.cursor));
            for head in heads {
                view.folds.unfold(&text, version, head);
            }
        }
    }

    /// Do something to a view's folds, with the text they are about, and put
    /// the view back where it was looking: folding lines above the top of the
    /// screen would otherwise slide the code the user is reading up the window.
    fn refold(&mut self, tab: TabId, f: impl FnOnce(&mut fold::Folds, &Rope, u64, usize)) {
        let Some(doc_id) = self.views.get(&tab).map(|v| v.doc) else {
            return;
        };
        let Some((text, version)) = self.docs.get(doc_id).map(|d| (d.text.clone(), d.version))
        else {
            return;
        };
        let tab_width = self
            .docs
            .get(doc_id)
            .map_or_else(|| self.settings().tab_width, |doc| self.tab_width(doc));
        let Some(view) = self.views.get_mut(&tab) else {
            return;
        };
        // Where the view is looking, so it can be put back there: folding lines
        // above the top of the screen would otherwise slide the code being read
        // up the window. The part-row is kept too, or a fold made while
        // smooth-scrolling would snap the text.
        let frac = view.scroll_y.max(0.0).fract();
        let top = view.folds.to_doc(view.scroll_y.max(0.0) as usize);
        f(&mut view.folds, &text, version, tab_width);
        // A caret the fold just swallowed comes back out of it, rather than
        // being revealed again a frame later by `sync_folds`. Every caret.
        let mut carets = view.carets().to_vec();
        let mut swallowed = false;
        for caret in carets.iter_mut() {
            let (a, b) = (
                view.folds.head_hiding(caret.anchor),
                view.folds.head_hiding(caret.cursor),
            );
            if a.is_none() && b.is_none() {
                continue;
            }
            swallowed = true;
            caret.goal_col = None;
            // Both ends inside the same block: there is no selection left to
            // save — all of it is out of sight — so it collapses onto the line
            // that is still on show.
            if a.is_some() && a == b {
                let end = fold::line_end(&text, a.unwrap_or_default());
                caret.cursor = end;
                caret.anchor = end;
                continue;
            }
            // Otherwise the selection survives the fold: each end steps out the
            // way that keeps it, so a selection reaching into a block still
            // covers the block after it closes.
            let forward = caret.cursor > caret.anchor;
            caret.cursor = view.folds.step_out(caret.cursor, forward);
            caret.anchor = view.folds.step_out(caret.anchor, !forward);
        }
        if swallowed {
            view.set_carets(carets);
        }
        // A top line the fold hid leaves the view on the head hiding it, from
        // that head's first row.
        match view.folds.hides(top) {
            true => (view.scroll_y, view.scroll_row) = (view.folds.to_visible(top) as f64, 0),
            false => view.scroll_y = view.folds.to_visible(top) as f64 + frac,
        }
        self.clamp_scroll(tab);
    }

    /// Fold, unfold or toggle at each of the lines a fold command names.
    fn fold(&mut self, tab: TabId, at: Option<usize>, how: tab::FoldOp, w: &Workers) {
        // A view that does not fold does not fold from a chord either, or the
        // command would make folds the gutter has no arrow to undo.
        let folds = self
            .views
            .get(&tab)
            .is_some_and(|view| view.prefs.folding(self.settings_for(self.syntax_of(view.doc))));
        if !folds {
            return;
        }
        // Blocks selected are folded each, whatever block they are all in.
        // Asked first: a fold collapses what is selected in it.
        let lines = self.fold_lines(tab, at);
        let selected = if at.is_none() { self.selected_blocks(tab) } else { Vec::new() };
        if !selected.is_empty() {
            self.fold_selected(tab, selected, how, w);
        }
        if how == tab::FoldOp::ToggleInside {
            for line in lines {
                self.toggle_inside(tab, line, w);
            }
            return;
        }
        if lines.is_empty() {
            return;
        }
        // What a server knows folds beside what the indentation says: a run of
        // imports, a comment.
        let view = self.views.get(&tab);
        let doc = view.and_then(|view| self.docs.get(view.doc));
        let around = |line| view.zip(doc).filter(|_| how == tab::FoldOp::Fold).and_then(|(view, doc)| self.around_fold(view, doc, line));
        let told = |line| (line, around(line), doc.and_then(|doc| doc.block_around(line)), doc.is_some_and(|doc| doc.opens_by_scope(line)), doc.is_some_and(|doc| fold::cut_short(&doc.text, self.tab_width(doc), line).is_some_and(|head| doc.opens_by_scope(head))));
        let lines: Vec<_> = lines.into_iter().map(told).collect();
        // Those only the colourer can find the block of.
        let mut by_scope = Vec::new();
        self.refold(tab, |folds, text, version, tab_width| {
            for (line, around, block, opens, short) in lines {
                // A line already folded, or hidden inside a fold, names that
                // fold: the arrow in the gutter and a caret parked on a head
                // both mean "this one".
                let folded = folds.fold_at(line).is_some() || folds.hides(line);
                let open = match how {
                    tab::FoldOp::Fold => false,
                    tab::FoldOp::Unfold => true,
                    tab::FoldOp::Toggle | tab::FoldOp::ToggleInside => folded,
                };
                if open {
                    folds.unfold(text, version, line);
                    continue;
                }
                // Asked again, it is the block that one is in.
                if folded {
                    match around {
                        Some(folding::Around::Block(block)) if folds.fold_at(block.head).is_none() => folds.fold_all(text, version, vec![block]),
                        Some(folding::Around::ByScope(head)) => by_scope.push((head, true)),
                        _ => {}
                    }
                    continue;
                }
                if short && block.is_none() {
                    by_scope.push((line, false));
                    continue;
                }
                // The block this line heads, or — with the caret out in the
                // body of one — the block it is in. Bounded by the block,
                // which is what a person putting a caret in one meant.
                let head = match fold::foldable(text, tab_width, line) {
                    true => Some(line),
                    // The one it opens itself, rather than the one it is in.
                    false if opens && block.is_none_or(|(head, _)| head < line) => {
                        by_scope.push((line, false));
                        continue;
                    }
                    false => fold::enclosing(text, tab_width, line),
                };
                let read = head.and_then(|h| Some((h, fold::extent(text, tab_width, h)?)));
                // Whichever starts nearer, which is the inner of the two.
                match (read, block) {
                    (Some((head, end)), other) if other.is_none_or(|(other, _)| other <= head) => folds.fold(text, version, head, end),
                    (_, Some((head, end))) => folds.fold_told(text, version, head, end),
                    _ => by_scope.push((line, false)),
                }
            }
        });
        self.ask_blocks(tab, by_scope, w);
    }

    /// The lines a fold command acts on: the one that was pointed at, or the
    /// line of every caret that has not selected whole blocks — one command,
    /// every caret, like every other motion and edit here.
    fn fold_lines(&self, tab: TabId, at: Option<usize>) -> Vec<usize> {
        let Some(view) = self.views.get(&tab) else {
            return Vec::new();
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return Vec::new();
        };
        let len = doc.len_chars();
        let mut lines: Vec<usize> = match at {
            Some(pos) => vec![doc.text.char_to_line(pos.min(len))],
            None => view
                .carets()
                .iter()
                .filter(|c| self.lines_with_blocks(view, doc, c).is_none())
                .map(|c| doc.text.char_to_line(c.cursor.min(len)))
                .collect(),
        };
        lines.dedup();
        lines
    }

    fn add_caret_vertical(&mut self, tab: TabId, down: bool) {
        let Some(view) = self.views.get(&tab) else {
            return;
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return;
        };
        // Grow from the edge, so pressing it again keeps extending outward
        // rather than folding back into a caret that already exists.
        let edge = if down {
            view.carets().last().copied()
        } else {
            view.carets().first().copied()
        };
        let Some(edge) = edge else { return };

        let line = doc.text.char_to_line(edge.cursor.min(doc.len_chars()));
        // The next line *on screen*, which past a folded block is the line
        // after the block: a caret added onto a line nobody can see would be
        // one nobody could find again.
        let row = view.folds.to_visible(line);
        let row = if down { row + 1 } else { row.wrapping_sub(1) };
        if row >= view.folds.visible_lines(doc.len_lines()) {
            return;
        }
        let target = view.folds.to_doc(row);
        // Off either end of the document there is no line to put a caret on.
        if target >= doc.len_lines() {
            return;
        }
        // A column of carets is a *line* gesture — one caret per line — so the
        // column is the one in the line. A view that wraps carries a goal
        // measured inside a visual row instead (`resolve_motion`), which is a
        // different number, so it is not the one to carry across here.
        let tab_width = self.tab_width(doc);
        let column = crate::tabs::editor::column_at(doc, tab_width, line, edge.cursor - doc.text.line_to_char(line));
        let goal = match view.prefs.word_wrap(self.settings_for(self.syntax_of(view.doc))) {
            true => column,
            false => edge.goal_col.unwrap_or(column),
        };
        let pos = doc.text.line_to_char(target) + crate::tabs::editor::place_at(doc, tab_width, target, goal);

        let mut carets = view.carets().to_vec();
        for caret in &mut carets {
            caret.primary = false;
        }
        carets.push(Caret {
            cursor: pos,
            anchor: pos,
            goal_col: Some(goal),
            primary: true,
        });
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(carets);
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers: motion resolution and transaction building.
// ---------------------------------------------------------------------------

/// Where the caret is, read once before an action and once after it: enough to
/// say whether it moved far, whether the text changed under it, and which place
/// it is in now. Everything in it is already in hand except the line, which is
/// one `O(log n)` lookup on one document.
#[derive(Copy, Clone, Debug)]
struct Spot {
    view: TabId,
    doc: DocId,
    pos: usize,
    line: usize,
    version: u64,
}

/// Which half of the window an action says the user is working in, if it says
/// anything at all.
///
/// Only the actions that *are* the user pointing at something count: clicking a
/// row in the tree, or putting the caret somewhere in a document. An action a
/// worker sent, a setting reloading, a file arriving — none of those are the
/// user moving, and none of them may move what a dialog means by "here".
/// Say what one of the editor's own files now holds, from the thread that just
/// wrote it. The mark is taken there, where the text already is — the UI thread
/// never scans a file to find out what it itself wrote.
/// A read of one of the user's files, out on a worker.
struct UserReading {
    /// What the read replaces, as it stood when it was asked for.
    held: Held,
    /// The file changed again while it was out: the reply is old news.
    again: bool,
}

/// What a read of one of the user's files puts in force, kept only to be
/// compared: a reply is put on only if this has not moved meanwhile.
#[derive(PartialEq)]
enum Held {
    Settings(Settings),
    Metrics(crate::user::theme::Metrics),
    Colors(crate::user::colors::Colors),
    LanguageTool(std::sync::Arc<crate::user::language_tool::LanguageTool>),
    Lsp(std::sync::Arc<crate::user::lsp::Lsp>),
    Git(std::sync::Arc<crate::user::git::Git>),
    Find(std::sync::Arc<crate::user::find::Find>),
    External(std::sync::Arc<crate::user::external::External>),
    Format(std::sync::Arc<crate::user::format::Format>),
    Folders(Vec<PathBuf>),
    /// Keymaps and menus: nothing but their files changes them.
    Fixed,
}

/// A repository, and what of it is meant, once something has moved.
fn repo_moved(root: &Path, rel: &[String], moved: &impl Fn(&Path) -> Option<PathBuf>) -> (PathBuf, Vec<String>) {
    let new = moved(root).unwrap_or_else(|| root.to_path_buf());
    let rel = rel
        .iter()
        .map(|rel| {
            let now = moved(&root.join(rel));
            now.as_deref().and_then(|now| now.strip_prefix(&new).ok()).map_or_else(|| rel.clone(), |now| paths::slashed(now).into_owned())
        })
        .collect();
    (new, rel)
}

fn wrote_user_file(
    tx: &crossbeam_channel::Sender<Action>,
    path: Option<PathBuf>,
    text: &str,
) {
    if let Some(path) = path {
        let _ = tx.send(Action::UserFileWritten {
            path,
            mark: crate::workers::fs::mark(text),
        });
    }
}

fn pane_of(action: &Action) -> Option<Pane> {
    match action {
        Action::SelectPath { .. }
        | Action::ToggleDir { .. }
        | Action::RevealInTree(_)
        // The keyboard's own gestures say it too, so a chord that moves a row
        // keeps the keyboard in the tree the way a click on one does. Not
        // `FocusPane`, which says where it is going itself, and not
        // `TreeOpenSelection`, which hands the keyboard on to the file it
        // opened.
        | Action::TreeMove { .. }
        | Action::TreeExpand
        | Action::TreeCollapse
        | Action::TreeSelectAll
        | Action::TreeSeek { .. } => Some(Pane::Sidebar),
        // The find-files row is not the sidebar, however it was reached: a
        // right-click on a folder opens it with the caret in its field, and
        // the tree going on holding the keyboard is what put the next letter
        // into the tree's type-ahead instead of into the field.
        Action::FindFilesNamed { .. }
        | Action::SetShelfQuery { .. }
        | Action::RunShelf { .. }
        | Action::SelectTab(_)
        | Action::FocusGroup(_)
        | Action::SplitTabs { .. }
        | Action::TabsToGroup { .. }
        | Action::PlaceCursor { .. }
        | Action::ExtendCursor { .. }
        | Action::ExtendCursorLines { .. }
        | Action::ExtendCursorWords { .. }
        | Action::AddCaret { .. }
        | Action::MoveCursor { .. }
        | Action::Edit { .. } => Some(Pane::Editor),
        _ => None,
    }
}

/// `"notes.txt"` -> `"notes copy.txt"`. The suffix is kept because a copy of a
/// `.rs` file is still a `.rs` file.
pub(crate) fn suggest_copy_name(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} copy.{ext}"),
        _ => format!("{name} copy"),
    }
}

/// The words in an identifier, however it was written: `fooBar`, `foo_bar`,
/// `foo-bar`, `foo bar` and `HTTPServer` all come apart the same way.
///
/// Bounded by the text handed in, which is one selection.
fn words_of(text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if !ch.is_alphanumeric() {
            // A separator of any kind ends the word and is not part of one.
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            prev = None;
            continue;
        }
        // `fooBar` is two words, and so is the `HTTPServer` kind of run: the
        // capital that starts a lowercase tail belongs to the tail.
        if let Some(p) = prev {
            let camel = p.is_lowercase() && ch.is_uppercase();
            let digit = p.is_alphabetic() != ch.is_alphabetic();
            if (camel || digit) && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        }
        word.push(ch);
        prev = Some(ch);
    }
    if !word.is_empty() {
        words.push(word);
    }
    // `HTTPServer`: the run of capitals is one word until the last of them,
    // which starts the next. Done as a second pass because it needs to know
    // what came *after*.
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    for word in words {
        let chars: Vec<char> = word.chars().collect();
        let split = chars
            .windows(2)
            .position(|pair| pair[0].is_uppercase() && pair[1].is_lowercase());
        match split.filter(|at| *at > 0) {
            Some(at) => {
                out.push(chars[..at].iter().collect());
                out.push(chars[at..].iter().collect());
            }
            None => out.push(word),
        }
    }
    out
}

/// Recase a run of text. Title case starts a word at any non-alphanumeric
/// boundary, so `foo_bar-baz` becomes `Foo_Bar-Baz`. The identifier cases —
/// camel, snake, kebab — take the text apart into words first, so any of them
/// converts into any other.
///
/// Line by line, so a selection spanning several of them is several
/// identifiers rather than one very long one.
fn recase(text: &str, case: Case) -> String {
    if matches!(case, Case::Camel | Case::Snake | Case::Kebab) {
        return text
            .split('\n')
            .map(|line| recase_identifier(line, case))
            .collect::<Vec<_>>()
            .join("\n");
    }
    match case {
        Case::Upper => text.to_uppercase(),
        Case::Lower => text.to_lowercase(),
        Case::Camel | Case::Snake | Case::Kebab => unreachable!("handled above"),
        Case::Title => {
            let mut out = String::with_capacity(text.len());
            let mut at_start = true;
            for ch in text.chars() {
                if at_start {
                    out.extend(ch.to_uppercase());
                } else {
                    out.extend(ch.to_lowercase());
                }
                // Neither ends the word it is in: `don't`.
                if !joins(ch) && !matches!(ch, '\'' | '’') {
                    at_start = !ch.is_alphanumeric();
                }
            }
            out
        }
    }
}

/// One line's worth of camel, snake or kebab. Leading and trailing whitespace
/// is left exactly as it was: recasing the word does not also reindent it.
fn recase_identifier(line: &str, case: Case) -> String {
    let lead: String = line.chars().take_while(|c| c.is_whitespace()).collect();
    let tail: String = line
        .chars()
        .rev()
        .take_while(|c| c.is_whitespace())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let body = &line[lead.len()..line.len() - tail.len().min(line.len() - lead.len())];
    let words = words_of(body);
    if words.is_empty() {
        return line.to_string();
    }
    let joined = match case {
        Case::Snake => words
            .iter()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join("_"),
        Case::Kebab => words
            .iter()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join("-"),
        Case::Camel => words
            .iter()
            .enumerate()
            .map(|(index, word)| {
                let lower = word.to_lowercase();
                if index == 0 {
                    return lower;
                }
                let mut chars = lower.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => lower,
                }
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => unreachable!("only the identifier cases come here"),
    };
    format!("{lead}{joined}{tail}")
}

/// What a word motion stops between: words as `word_separators` means them, the
/// same as a double click takes, the separators themselves, and blanks.
fn char_class(c: char, separators: &str) -> u8 {
    if is_word_char(c, separators) {
        2
    } else if c.is_whitespace() {
        0
    } else {
        1
    }
}

/// How far either side of a caret a grapheme is looked for. A cluster is a
/// handful of characters — a family emoji is eleven — so this bounds a step
/// without ever cutting a real one; one longer is crossed in pieces.
const GRAPHEME_REACH: usize = 64;

/// The next place a caret can stand after `pos`, or before it: the far side
/// of the grapheme beside it, so an emoji, a flag or a letter with its accent
/// is one step and one Backspace, and a CRLF stays whole.
fn grapheme_step(text: &Rope, pos: usize, forward: bool) -> usize {
    use unicode_segmentation::GraphemeCursor;
    let len = text.len_chars();
    let pos = pos.min(len);
    let lo = pos.saturating_sub(GRAPHEME_REACH);
    let hi = (pos + GRAPHEME_REACH).min(len);
    let window = text.slice(lo..hi).to_string();
    let at = window.char_indices().nth(pos - lo).map_or(window.len(), |(byte, _)| byte);
    // The window is handed over as the whole text, so the cursor never asks
    // for more context and cannot fail.
    let mut cursor = GraphemeCursor::new(at, window.len(), true);
    let boundary = match forward {
        true => cursor.next_boundary(&window, 0),
        false => cursor.prev_boundary(&window, 0),
    };
    match boundary {
        Ok(Some(byte)) => lo + window[..byte].chars().count(),
        _ if forward => (pos + 1).min(len),
        _ => pos.saturating_sub(1),
    }
}

fn word_left(text: &Rope, mut pos: usize, separators: &str) -> usize {
    if pos == 0 {
        return 0;
    }
    let mut chars = text.chars_at(pos);
    let mut prev = chars.prev();
    while let Some(c) = prev {
        if !c.is_whitespace() {
            break;
        }
        pos -= 1;
        prev = chars.prev();
    }
    let Some(c) = prev else { return pos };
    let class = char_class(c, separators);
    while let Some(c) = prev {
        if char_class(c, separators) != class {
            break;
        }
        pos -= 1;
        prev = chars.prev();
    }
    pos
}

/// `word_left` the other way: past the blanks after `pos`, then the run of one
/// class after them — what deleting a word forward takes.
fn word_end(text: &Rope, mut pos: usize, separators: &str) -> usize {
    let mut chars = text.chars_at(pos.min(text.len_chars()));
    let mut next = chars.next();
    while next.is_some_and(char::is_whitespace) {
        pos += 1;
        next = chars.next();
    }
    let Some(c) = next else { return pos };
    let class = char_class(c, separators);
    while next.is_some_and(|c| char_class(c, separators) == class) {
        pos += 1;
        next = chars.next();
    }
    pos
}

/// Whether a character of a word is between its parts: the `_` of `snake_case`,
/// and the `-` where that is of a word too.
fn joins_parts(c: char) -> bool {
    c.is_ascii_punctuation()
}

/// Whether a part of a word begins at `pos`: the `C` of `camelCase`, the `D` of
/// `HTMLDoc`. An accent written apart is of the letter before it.
fn begins_part(text: &Rope, pos: usize) -> bool {
    let letter = |c: &char| c.is_alphanumeric() || c.is_whitespace() || c.is_ascii();
    if !text.char(pos).is_uppercase() {
        return false;
    }
    let mut before = text.chars_at(pos);
    before.reverse();
    match before.find(letter) {
        Some(c) if c.is_uppercase() => text.chars_at(pos + 1).find(letter).is_some_and(char::is_lowercase),
        _ => true,
    }
}

/// [`word_left`], stopping where a part of the word begins. What joins it to the
/// next part goes with it.
fn part_left(text: &Rope, mut pos: usize, separators: &str) -> usize {
    let is = |pos: usize, joins: bool| {
        let c = text.char(pos);
        is_word_char(c, separators) && joins_parts(c) == joins
    };
    while pos > 0 && text.char(pos - 1).is_whitespace() {
        pos -= 1;
    }
    if pos == 0 || !is_word_char(text.char(pos - 1), separators) {
        return word_left(text, pos, separators);
    }
    while pos > 0 && is(pos - 1, true) {
        pos -= 1;
    }
    while pos > 0 && is(pos - 1, false) {
        pos -= 1;
        if begins_part(text, pos) {
            break;
        }
    }
    pos
}

/// [`word_end`], stopping where the part of the word ends.
fn part_end(text: &Rope, mut pos: usize, separators: &str) -> usize {
    let len = text.len_chars();
    let is = |pos: usize, joins: bool| {
        let c = text.char(pos);
        is_word_char(c, separators) && joins_parts(c) == joins
    };
    while pos < len && text.char(pos).is_whitespace() {
        pos += 1;
    }
    if pos >= len || !is_word_char(text.char(pos), separators) {
        return word_end(text, pos, separators);
    }
    while pos < len && is(pos, true) {
        pos += 1;
    }
    let start = pos;
    while pos < len && is(pos, false) && (pos == start || !begins_part(text, pos)) {
        pos += 1;
    }
    pos
}

fn word_right(text: &Rope, mut pos: usize, separators: &str) -> usize {
    let len = text.len_chars();
    if pos >= len {
        return len;
    }
    let mut chars = text.chars_at(pos);
    let mut next = chars.next();
    let Some(c) = next else { return len };
    let class = char_class(c, separators);
    while let Some(c) = next {
        if char_class(c, separators) != class {
            break;
        }
        pos += 1;
        next = chars.next();
    }
    while let Some(c) = next {
        if !c.is_whitespace() || matches!(c, '\n' | '\r') {
            break;
        }
        pos += 1;
        next = chars.next();
    }
    pos.min(len)
}

/// The word the caret sits in or beside: the run of identifier characters
/// around it, with no trailing whitespace. Unlike `word_right`, which is a
/// *motion* and skips the gap to the next word.
/// The file and position a word in a composed document points at, for asking a
/// language server about a word inside its own answer.
///
/// A hover reply is text, not a file, so nothing in it has a position anything
/// could be asked about — except that a server links what it names, with the
/// declaration it came from: `searchValue` in the answer for `"".replace` is a
/// link to a place in `lib.es5.d.ts`. That place is what the question is about.
///
/// Absolute only, and only with a line: a relative name would have to be
/// resolved against the folders the popup could be about, which is a question
/// for the fs worker and an answer that arrives too late to be this one. The
/// file need not be open — a server answers about the files of its project,
/// and this one is in it by definition, having been named by the server.
fn linked_place(doc: &Document, at: usize) -> Option<(PathBuf, Language, usize, usize)> {
    let (_, _, document::LinkTarget::Path(spec)) = doc.link_at(at)? else {
        return None;
    };
    let path = PathBuf::from(&spec.text);
    if !path.is_absolute() {
        return None;
    }
    // A link counts from one, the protocol from zero.
    let line = spec.line?.saturating_sub(1);
    let character = spec.col.unwrap_or(1).saturating_sub(1);
    let language = Language::from_path(&path);
    Some((path, language, line, character))
}

/// Which run of keystrokes an operation belongs to, for undo.
///
/// Only the three that a person performs by *repeating* a key group at all.
/// Everything else — a paste, an indent, a line duplicated, a newline — is one
/// deliberate action already, and one action is one undo. A newline in
/// particular ends the run rather than extending it: a line finished is the
/// natural place for Ctrl+Z to stop.
fn grouping(op: &EditOp) -> history::Grouping {
    match op {
        EditOp::Insert(text) if !text.contains('\n') => history::Grouping::Typing,
        EditOp::Backspace => history::Grouping::Deleting,
        EditOp::Delete => history::Grouping::DeletingForward,
        _ => history::Grouping::Alone,
    }
}

/// The trailing whitespace off the lines that have been edited, bottom-up.
///
/// Bounded by what has been typed, not by what the file holds: `touched`
/// carries the lines that have been edited since the buffer last matched
/// the disk, and only those are read. A file just opened is `All` — the
/// spaces already in it are the ones this was turned on to remove — and
/// after that a save costs the lines somebody actually wrote in.
///
/// Where a caret is makes no difference. Saving is the user asking for the
/// file the setting describes, and a line left with its spaces because
/// somebody happened to be resting on it is the one line that does not
/// match — an exception nobody can see, which comes back as a diff later.
/// The carets ride the edits like any other (`map_position`), so one
/// sitting in the whitespace lands at the end of the text that is left.
fn trailing_blanks(doc: &Document, is_kept: &dyn Fn(usize) -> bool) -> Vec<Edit> {
    let text = &doc.text;
    let last = text.len_lines();
    let lines: Vec<usize> = match &doc.touched {
        document::Touched::All => (0..last).collect(),
        document::Touched::Lines(lines) => lines.iter().copied().filter(|l| *l < last).collect(),
    };
    // Built against the text as it stands, then turned back to front, so
    // that every `start` is still true when its splice runs.
    let mut edits: Vec<Edit> = Vec::new();
    for line in lines {
        let start = text.line_to_char(line);
        let end = start + text.line(line).len_chars();
        // The terminator is not trailing whitespace: taking it would join
        // this line to the next one.
        let mut end = end;
        while end > start && matches!(text.char(end - 1), '\n' | '\r') {
            end -= 1;
        }
        let mut from = end;
        while from > start && matches!(text.char(from - 1), ' ' | '\t') {
            from -= 1;
        }
        // In a string they are part of what it says.
        if from == end || doc.is_in_string(end - 1) || is_unread(doc, line) && is_kept(line) {
            continue;
        }
        edits.push(Edit {
            start: from,
            removed: text.slice(from..end).to_string(),
            inserted: String::new(),
        });
    }
    edits.reverse();
    edits
}

/// Whether nobody has said yet what is a string on this line. Plain text has none.
fn is_unread(doc: &Document, line: usize) -> bool {
    let is_plain = doc.spoken() == Language::PlainText;
    let reach = doc.text.line(line).len_chars();
    !is_plain && !doc.highlights.reaches(line, reach)
}

/// The line terminator a file without a final one is given on save, in the
/// file's own line ending. Nothing for one that `trims` leave empty.
fn final_newline_edit(doc: &Document, trims: &[Edit]) -> Option<Edit> {
    let len = doc.text.len_chars();
    let is_end = |trim: &&Edit| trim.start + trim.removed.chars().count() == len;
    let left = trims.iter().find(is_end).map_or(len, |trim| trim.start);
    if left == 0 || matches!(doc.text.char(left - 1), '\n' | '\r') {
        return None;
    }
    Some(Edit { start: len, removed: String::new(), inserted: doc.line_ending.as_str().to_string() })
}

/// The name of the tag being opened immediately before `at`, if that is what
/// this is: `<div class="a"|` gives `"div"`.
///
/// It works on the text rather than on the syntax, which is what lets it work
/// everywhere — a tag in an HTML file, in a JSX expression, in a Vue template,
/// in a docstring, in a language nobody has written a definition for. The cost
/// of not knowing the grammar is that it can be wrong: `a < b && c >` is not a
/// tag, and it will be closed as one. That is the trade the setting is for, and
/// one Ctrl+Z takes the closing tag back, since it arrived as part of the same
/// keystroke.
///
/// Bounded by [`MAX_TAG`] characters of the line, never by the document: a
/// minified file is one line, and a `>` typed at the end of it must not be a
/// backwards scan of a megabyte.
fn open_tag_before(text: &Rope, at: usize) -> Option<String> {
    let line = text.char_to_line(at);
    let floor = text.line_to_char(line).max(at.saturating_sub(MAX_TAG));
    // Back to the `<` that opens this tag. Anything that cannot be inside one
    // ends the search — a `>` means the previous tag already closed.
    let mut open = None;
    let mut chars = text.chars_at(at);
    for index in (floor..at).rev() {
        match chars.prev()? {
            '<' => {
                open = Some(index);
                break;
            }
            '>' => return None,
            _ => {}
        }
    }
    let open = open?;

    // `</div`, `<!--`, `<?php`: closing tags, comments and processing
    // instructions close nothing.
    let mut name = String::new();
    for c in text.chars_at(open + 1) {
        if name.is_empty() && !(c.is_alphabetic() || c == '_') {
            return None;
        }
        if c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.') {
            name.push(c);
            continue;
        }
        break;
    }
    if name.is_empty() {
        return None;
    }

    // `<br/`, and `<input attr=">"` — a caret one character past a slash is
    // closing the tag itself, and a tag with an odd number of quotes before the
    // caret is a `>` inside an attribute value rather than the end of the tag.
    let inside: String = text.slice(open + 1..at).to_string();
    if inside.ends_with('/') {
        return None;
    }
    if !inside.matches('"').count().is_multiple_of(2) || !inside.matches('\'').count().is_multiple_of(2) {
        return None;
    }
    // A void element closes itself; writing `</br>` after one is writing
    // something no parser wants.
    if VOID_TAGS.contains(&name.to_ascii_lowercase().as_str()) {
        return None;
    }
    Some(name)
}

/// How far back a `>` looks for the `<` it belongs to. A tag longer than this
/// is a line nobody is reading anyway, and the bound is what keeps a keystroke
/// costing a keystroke.
const MAX_TAG: usize = 512;

/// HTML elements that have no closing tag. Nothing else needs listing: a name
/// this does not know gets closed, which is right for every XML dialect and
/// every component in every framework.
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// What the `<…>` starting at a known `<` says.
///
/// Everything tag-shaped here reads the text rather than the syntax — the same
/// bargain `auto_close_tags` makes, and what lets a tag in JSX, in a template,
/// in a docstring or in a string be a tag.
struct Tag {
    name: String,
    /// Where the name is, which is the only part of a tag ever marked: the
    /// name is what answers the other name.
    name_start: usize,
    name_end: usize,
    /// `</div`, as opposed to `<div`.
    closing: bool,
    /// `<br/>`: a tag that answers itself and has no partner to find.
    selfish: bool,
    /// One past the `>`.
    end: usize,
}

/// Whether this tag is the whole of itself — self-closed, or an element that
/// never had a closing tag to begin with.
fn self_answering(tag: &Tag) -> bool {
    tag.selfish || VOID_TAGS.contains(&tag.name.to_ascii_lowercase().as_str())
}

/// Read the tag at `open`, which must be a `<`.
///
/// Bounded by `MAX_TAG`, and stopped by a second `<` before the `>`: a tag
/// still being typed is exactly that, and reading past it would answer with
/// the tag after the one the caret is in.
fn tag_at(text: &Rope, open: usize) -> Option<Tag> {
    let len = text.len_chars();
    if open >= len || text.char(open) != '<' {
        return None;
    }
    let mut chars = text.chars_at(open + 1);
    let mut index = open + 1;
    let mut c = chars.next()?;
    let closing = c == '/';
    if closing {
        index += 1;
        c = chars.next()?;
    }
    // `<!--`, `<?php`, `a < b`: a name is what a tag starts with.
    if !(c.is_alphabetic() || c == '_') {
        return None;
    }
    let name_start = index;
    let mut name = String::new();
    while in_tag_name(c) {
        name.push(c);
        index += 1;
        if index - open > MAX_TAG {
            return None;
        }
        c = chars.next()?;
    }
    let name_end = index;

    // The rest of it, to the `>`. A quoted attribute may hold a `>` and a `<`,
    // so what is inside quotes is skipped rather than read.
    let mut quote: Option<char> = None;
    // The last character that was not a space, which is what says `/>`.
    let mut last = ' ';
    loop {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' => quote = Some(c),
                '<' => return None,
                '>' => {
                    return Some(Tag {
                        name,
                        name_start,
                        name_end,
                        closing,
                        selfish: last == '/',
                        end: index + 1,
                    })
                }
                _ => {}
            },
        }
        if !c.is_whitespace() {
            last = c;
        }
        index += 1;
        if index - open > MAX_TAG {
            return None;
        }
        c = chars.next()?;
    }
}

/// Where the name of the tag that closes `name` is, searching forward from
/// `from` — the first `</name>` not spent by a `<name>` in between.
///
/// Bounded by `budget` characters, and by nothing else: an unclosed `<div>` at
/// the top of a large file is a search that finds nothing however far it runs,
/// and this is a frame's work.
fn closing_tag_after(text: &Rope, from: usize, name: &str, budget: usize, in_text: bool, place: brackets::Places<'_>) -> Option<(usize, usize)> {
    let len = text.len_chars();
    let stop = (from + budget).min(len);
    let mut index = from;
    let mut chars = text.chars_at(from);
    let mut depth = 1i32;
    while index < stop {
        let Some(c) = chars.next() else { break };
        if c != '<' || !brackets::belongs(place, index, in_text) {
            index += 1;
            continue;
        }
        match tag_at(text, index) {
            Some(tag) if tag.name.eq_ignore_ascii_case(name) => {
                if tag.closing {
                    depth -= 1;
                    if depth == 0 {
                        return Some((tag.name_start, tag.name_end));
                    }
                } else if !self_answering(&tag) {
                    depth += 1;
                }
                // Past the whole tag: what is inside it is attributes, not
                // tags, and reading it again would count a quoted `<` twice.
                index = tag.end;
                chars = text.chars_at(index);
            }
            _ => index += 1,
        }
    }
    None
}

/// The same question backwards: where the `<name>` that `</name>` at `from`
/// closes is. `from` is the `<` of the closing tag, so the search starts
/// before it.
fn opening_tag_before(text: &Rope, from: usize, name: &str, budget: usize, place: brackets::Places<'_>) -> Option<(usize, usize)> {
    let stop = from.saturating_sub(budget);
    let in_text = place(from) == Some(brackets::Place::Text);
    let mut index = from;
    let mut chars = text.chars_at(from);
    let mut depth = 1i32;
    while index > stop {
        let Some(c) = chars.prev() else { break };
        index -= 1;
        if c != '<' || !brackets::belongs(place, index, in_text) {
            continue;
        }
        let Some(tag) = tag_at(text, index) else {
            continue;
        };
        if !tag.name.eq_ignore_ascii_case(name) {
            continue;
        }
        if tag.closing {
            depth += 1;
        } else if !self_answering(&tag) {
            depth -= 1;
            if depth == 0 {
                return Some((tag.name_start, tag.name_end));
            }
        }
    }
    None
}

fn in_tag_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.')
}

/// Where the name starting at `start` ends, which is there when it is empty.
fn tag_name_end(text: &Rope, start: usize) -> usize {
    start + text.chars_at(start.min(text.len_chars())).take(MAX_TAG).take_while(|c| in_tag_name(*c)).count()
}

/// A caret in the other name of each of these for every one in the first, as
/// far along it.
fn echoes(carets: &[Caret], names: &[tab::TagNames]) -> Vec<Caret> {
    let echo = |&(here, there): &tab::TagNames| {
        let inside = move |caret: &&Caret| caret.range().1 <= here.1;
        let along = move |caret: &Caret| Caret {
            anchor: there.0 + (caret.anchor - here.0),
            cursor: there.0 + (caret.cursor - here.0),
            goal_col: None,
            primary: false,
        };
        // Sorted and disjoint, so the ones in it are together.
        let first = carets.partition_point(|caret| caret.range().0 < here.0);
        carets[first..].iter().take_while(inside).map(along).collect::<Vec<_>>()
    };
    names.iter().flat_map(echo).collect()
}

/// How far the other name of a tag is looked for: so many characters for one,
/// and for all the carets of one question what several of those come to. Tags
/// that never close would otherwise cost every caret the most there is.
pub struct Scan {
    each: usize,
    left: usize,
}

impl Scan {
    /// How many tags may be looked for in vain.
    const IN_VAIN: usize = 16;

    pub fn of(each: usize) -> Scan {
        Scan { each, left: each.saturating_mul(Scan::IN_VAIN) }
    }

    /// Whether some were not looked for as far as they could have been.
    pub fn is_spent(&self) -> bool {
        self.left == 0
    }
}

/// The two names to mark for a caret at `at`: the tag name it is standing in,
/// and the name of the tag that answers it.
///
/// Nothing is marked for a caret out among the attributes — the marking says
/// "this name answers that one", which is a sentence about names — and nothing
/// for a tag that answers itself, which has no partner to point at.
pub fn tag_pair(text: &Rope, at: usize, scan: &mut Scan, place: brackets::Places<'_>) -> Option<((usize, usize), (usize, usize))> {
    let at = at.min(text.len_chars());
    // Back to the `<` this tag starts with. A `>` on the way is the end of the
    // tag before it: the caret is in text, not in a tag.
    let floor = at.saturating_sub(MAX_TAG);
    let mut open = None;
    let mut chars = text.chars_at(at);
    for index in (floor..at).rev() {
        match chars.prev()? {
            '<' => {
                open = Some(index);
                break;
            }
            '>' => return None,
            _ => {}
        }
    }
    let open = open?;
    let tag = tag_at(text, open)?;
    if at < tag.name_start || at > tag.name_end || self_answering(&tag) {
        return None;
    }
    let here = (tag.name_start, tag.name_end);
    let budget = scan.each.min(scan.left);
    let there = if tag.closing {
        opening_tag_before(text, open, &tag.name, budget, place)
    } else {
        closing_tag_after(text, tag.end, &tag.name, budget, place(open) == Some(brackets::Place::Text), place)
    };
    scan.left -= there.map_or(budget, |there| there.0.abs_diff(here.0).min(budget));
    Some((here, there?))
}

/// The tags still open at a place, for the next place after it to go on from.
#[derive(Default)]
struct OpenTags {
    in_text: bool,
    /// The text is read to here.
    read: usize,
    /// Where each is, and its name.
    open: Vec<(usize, String)>,
}

/// The name of the innermost tag still open at `at`: what a `</` is asking
/// for, and what Close Tag writes.
///
/// Bounded by `budget` characters back, so an unclosed tag far above costs a
/// keystroke rather than the file. Of those, what was read for a place before
/// this one is in `tags`, and is not read again.
fn unclosed_tag_before(text: &Rope, at: usize, budget: usize, tags: &mut OpenTags, place: brackets::Places<'_>) -> Option<String> {
    let at = at.min(text.len_chars());
    let stop = at.saturating_sub(budget);
    let in_text = at.checked_sub(1).and_then(place) == Some(brackets::Place::Text);
    if tags.in_text != in_text || !(stop..=at).contains(&tags.read) {
        *tags = OpenTags { in_text, read: stop, open: Vec::new() };
    }
    let mut is_inside = false;
    for (index, c) in (tags.read..at).zip(text.chars_at(tags.read)) {
        if c != '<' || !brackets::belongs(place, index, in_text) {
            continue;
        }
        let Some(tag) = tag_at(text, index) else { continue };
        // A tag the caret is *inside* is not a tag that has been passed.
        if tag.end > at {
            is_inside = true;
        } else if self_answering(&tag) {
            continue;
        } else if tag.closing {
            // It spends the nearest it answers, so what is left is still open.
            if let Some(spent) = tags.open.iter().rposition(|(_, name)| name.eq_ignore_ascii_case(&tag.name)) {
                tags.open.remove(spent);
            }
        } else {
            tags.open.push((index, tag.name));
        }
    }
    tags.read = at;
    let name = tags.open.last().filter(|(open, _)| *open >= stop).map(|(_, name)| name.clone());
    if is_inside {
        // The next place may be past that one.
        *tags = OpenTags::default();
    }
    name
}

/// One line with its quoted runs swapped over: `"a"` becomes `'a'`, and the
/// same keystroke again brings it back.
///
/// A run is a quote, the text to the next unescaped quote of the same kind,
/// and that quote — on one line, because a quote that does not close on its
/// line is an apostrophe in prose about as often as it is a string. What is
/// inside comes out saying the same thing: an escape of the old quote loses
/// the backslash it no longer needs, and a bare new quote gains one.
///
/// `None` when the line has no run to swap, which is what leaves it out of the
/// edit entirely rather than replacing it with itself.
fn swapped_quotes(line: &str) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut changed = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // Outside a run a backslash still hides what follows it, so `\"` is not
        // the start of anything.
        if c == '\\' {
            out.push(c);
            if let Some(&next) = chars.get(i + 1) {
                out.push(next);
            }
            i += 2;
            continue;
        }
        let (old, new) = match c {
            '"' => ('"', '\''),
            '\'' => ('\'', '"'),
            _ => {
                out.push(c);
                i += 1;
                continue;
            }
        };
        let mut j = i + 1;
        let mut end = None;
        while j < chars.len() {
            match chars[j] {
                '\\' => j += 2,
                q if q == old => {
                    end = Some(j);
                    break;
                }
                _ => j += 1,
            }
        }
        // A quote with no partner on this line is left exactly as it is.
        let Some(end) = end else {
            out.push(c);
            i += 1;
            continue;
        };
        out.push(new);
        let mut k = i + 1;
        while k < end {
            match chars[k] {
                '\\' => {
                    match chars.get(k + 1).copied() {
                        Some(q) if q == old => out.push(old),
                        Some(q) => {
                            out.push('\\');
                            out.push(q);
                        }
                        None => out.push('\\'),
                    }
                    k += 2;
                }
                q if q == new => {
                    out.push('\\');
                    out.push(new);
                    k += 1;
                }
                other => {
                    out.push(other);
                    k += 1;
                }
            }
        }
        out.push(new);
        changed = true;
        i = end + 1;
    }
    changed.then_some(out)
}

fn word_at(text: &Rope, pos: usize, separators: &str) -> (usize, usize) {
    run_around(text, pos, usize::MAX, |c| is_word_char(c, separators))
}

/// How far either way a word is read for what is asked every frame. Nothing
/// longer is a name.
pub(crate) const WORD_REACH: usize = 1024;

/// The run of such characters around `at`, or nothing at it where the run goes on
/// past `reach` on either side.
pub(crate) fn run_around(text: &Rope, at: usize, reach: usize, is_in: impl Fn(char) -> bool) -> (usize, usize) {
    let at = at.min(text.len_chars());
    let run = |chars: ropey::iter::Chars<'_>| chars.take(reach.saturating_add(1)).take_while(|c| is_in(*c)).count();
    let (before, after) = (run(text.chars_at(at).reversed()), run(text.chars_at(at)));
    match before.max(after) > reach {
        true => (at, at),
        false => (at - before, at + after),
    }
}

/// The run of signs `pos` is in or beside, as `===`: what is neither a word
/// nor blank.
fn signs_at(text: &Rope, pos: usize, separators: &str) -> (usize, usize) {
    let pos = pos.min(text.len_chars());
    let is_sign = |c: &char| !c.is_whitespace() && !is_word_char(*c, separators);
    let before = text.chars_at(pos).reversed().take_while(is_sign).count();
    let after = text.chars_at(pos).take_while(is_sign).count();
    (pos - before, pos + after)
}

/// What a double click takes: the word under the pointer, or — when there is no
/// word there — the run of blanks it landed in.
///
/// `word_at` answers nothing between two spaces, because nothing there is a
/// word, and that is the right answer for every caller that wants a name to
/// look up. It is the wrong answer for a *gesture*: double-clicking inside
/// `"    "` is a person asking for the indentation, and an empty selection is
/// the editor claiming there was nothing to point at.
///
/// Blanks only, and never across a line ending: a run that swallowed the
/// newline would take the start of the next line's indent with it, and a
/// gesture that selects into a line you did not click on is a gesture that
/// deletes text you cannot see. Punctuation keeps answering nothing — a click
/// between `)` and `;` has no obvious run to mean.
fn word_or_blank_at(text: &Rope, pos: usize, separators: &str) -> (usize, usize) {
    let (start, end) = word_at(text, pos, separators);
    if end > start {
        return (start, end);
    }
    let blank = |c: char| c.is_whitespace() && c != '\n' && c != '\r';
    let len = text.len_chars();
    let pos = pos.min(len);
    // The character the pointer is on is the one to the right of the caret
    // position it resolved to; a click at the very end of a run is inside it,
    // so the one to the left counts too.
    let here = text.chars_at(pos).next().is_some_and(blank);
    let before = text.chars_at(pos).prev().is_some_and(blank);
    if !here && !before {
        return (start, end);
    }
    let mut start = pos;
    let mut chars = text.chars_at(pos);
    while chars.prev().is_some_and(blank) {
        start -= 1;
    }
    let mut end = pos;
    let mut chars = text.chars_at(pos);
    while chars.next().is_some_and(blank) {
        end += 1;
    }
    (start, end)
}

/// What counts as being *inside* a word: in ASCII anything that is not blank
/// and not listed as a separator, and beyond it the letters of every script.
/// Nobody lists a curly quote or a dash, and neither is part of a word.
pub(crate) fn is_word_char(c: char, separators: &str) -> bool {
    !c.is_whitespace() && !separators.contains(c) && (c.is_ascii() || c.is_alphanumeric() || joins(c))
}

/// Marks that sit on a letter, and the joiners between two.
fn joins(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}'
        | '\u{200c}' | '\u{200d}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

/// Whether `start..end` is a whole word: word characters with something that
/// is not one on either side.
fn word_bounded(text: &Rope, start: usize, end: usize, separators: &str) -> bool {
    let before = text.chars_at(start).prev();
    let after = text.chars_at(end).next();
    !before.is_some_and(|c| is_word_char(c, separators))
        && !after.is_some_and(|c| is_word_char(c, separators))
}

/// The carets after "select the next one", "select every one", or "not this
/// one, the one after it".
///
/// What is searched for is the primary caret's selection, and with nothing
/// selected it is the word each caret sits in — which is why the first press
/// selects a word and only the next one starts finding others.
///
/// Whether it matches whole words is *read back off the selection* rather than
/// remembered in a mode: a selection that is already a whole word goes on
/// matching whole words, and one that cuts through a word matches anywhere it
/// appears, including inside longer words. That is the distinction the two
/// gestures are asking for, and keeping it in the text means there is no hidden
/// state to get out of step with what is on screen.
///
/// Multi-caret from the first line: every existing caret keeps its selection
/// and the found one joins them, and `All` is simply all of them at once.
fn occurrences(
    text: &Rope,
    view: &EditorView,
    mode: Occurrence,
    separators: &str,
) -> Option<(Vec<Caret>, bool)> {
    // Nothing selected anywhere: this press is the one that takes the word
    // under each caret. There is nothing to search for yet.
    let grown: Vec<Caret> = if view.has_selection() {
        view.carets().to_vec()
    } else {
        view.carets()
            .iter()
            .map(|c| {
                let word = word_at(text, c.cursor, separators);
                let (start, end) = if word.0 < word.1 { word } else { signs_at(text, c.cursor, separators) };
                Caret {
                    anchor: start,
                    cursor: end,
                    goal_col: None,
                    primary: c.primary,
                }
            })
            .collect()
    };
    let picked = grown.iter().find(|c| c.primary).copied()?;
    let (start, end) = picked.range();
    if end <= start {
        return Some((grown, false));
    }
    let width = end - start;
    // What is looked for is exactly what is selected, capitals and all: this
    // gesture is about the text under the caret, and folding it would put a
    // caret on a word somebody can see is spelled differently.
    // Begun on part of a word, it goes on taking parts when it lands on a whole one.
    let whole_word = match view.gathering() {
        Some(whole_word) => whole_word,
        None => word_bounded(text, start, end, separators) && text.slice(start..end).chars().all(|c| is_word_char(c, separators)),
    };
    let needle = needle::Needle::of(text, start, end, true, whole_word, separators);
    // A word just grown under a bare caret is the whole gesture for "next":
    // the word itself is the first occurrence.
    if matches!(mode, Occurrence::Next | Occurrence::Previous) && !view.has_selection() {
        return Some((grown, whole_word));
    }

    // Its caret at the end the selected one has it, so that they grow alike.
    let is_backwards = picked.cursor < picked.anchor;
    let caret_at = |at: usize, primary: bool| {
        let (anchor, cursor) = if is_backwards { (at + width, at) } else { (at, at + width) };
        Caret { anchor, cursor, goal_col: None, primary }
    };

    if mode == Occurrence::All {
        let found = needle.find_in(text, 0, text.len_chars(), usize::MAX);
        if found.is_empty() {
            return Some((grown, whole_word));
        }
        // The caret the view follows stays where the user was reading, so
        // selecting a hundred occurrences does not scroll them somewhere else.
        let lead = found.iter().position(|at| *at == start).unwrap_or(0);
        return Some((found.iter().enumerate().map(|(index, at)| caret_at(*at, index == lead)).collect(), whole_word));
    }

    // The ones already selected: an occurrence sitting under one of them, or
    // partly, is not a new one, whichever gesture ran into it.
    let kept: Vec<Caret> = match mode {
        // Skipping drops the last one found — the primary — and takes the next
        // instead, so it is the only caret not carried over.
        Occurrence::Skip => grown.iter().filter(|c| !c.primary).copied().collect(),
        _ => grown.clone(),
    };
    let under = |at: usize| {
        let after = kept.partition_point(|c| c.range().0 < at + width);
        after.checked_sub(1).map(|last| kept[last].range()).filter(|&(_, end)| end > at)
    };

    // Forward from the end of the last one found, wrapping. At most one attempt
    // per caret already placed: past that every occurrence is spoken for, and
    // the search would be going round in circles.
    let mut from = if mode == Occurrence::Previous { start } else { end };
    let mut next = None;
    for _ in 0..=kept.len() {
        let found = match mode {
            Occurrence::Previous => needle.last_in(text, 0, from).or_else(|| needle.last_in(text, 0, text.len_chars())),
            _ => needle.next(text, from),
        };
        let Some(at) = found else {
            break;
        };
        match under(at) {
            Some((start, _)) if mode == Occurrence::Previous => from = start,
            Some((_, end)) => from = end,
            None => {
                next = Some(at);
                break;
            }
        }
    }
    let Some(at) = next else { return Some((grown, whole_word)) };
    let mut carets: Vec<Caret> = kept
        .iter()
        .map(|c| Caret {
            primary: false,
            ..*c
        })
        .collect();
    carets.push(caret_at(at, true));
    Some((carets, whole_word))
}

fn resolve_motion(
    doc: &Document,
    folds: &fold::Folds,
    caret: &Caret,
    motion: Motion,
    wrap: Option<usize>,
    tab_width: usize,
    separators: &str,
) -> (usize, Option<usize>) {
    use crate::tabs::editor::{column_at, place_at};
    let text = &doc.text;
    let len = text.len_chars();
    let pos = caret.cursor.min(len);
    let line = text.char_to_line(pos);
    let last_visible = folds.visible_lines(doc.len_lines()).saturating_sub(1);

    // Up and down move by *rows*, not by lines: the line below a folded block
    // is the next line the eye meets, which is the line after the block. So the
    // step is taken in the coordinates the screen counts in and turned back
    // into a line at the end — the same two maps the widget lays rows out with,
    // and the identity when nothing is folded.
    let by_line = |rows: isize, goal: Option<usize>| -> (usize, Option<usize>) {
        let last = last_visible as isize;
        let target = folds.to_doc((folds.to_visible(line) as isize + rows).clamp(0, last) as usize);
        // Going up with nowhere left to go lands at column zero rather than
        // staying put: the row above the first row is the start of the
        // document, which is where the eye goes and what every other editor
        // does. Down off the last row is the same gesture the other way and
        // lands at the end of it. The goal column is dropped with it — the
        // caret was moved deliberately, so the next press starts from where it
        // now is.
        if target == line {
            let (start, end) = doc.line_range(target);
            if rows < 0 {
                return (start, None);
            }
            if rows > 0 {
                return (end, None);
            }
        }
        let col = goal.unwrap_or_else(|| column_at(doc, tab_width, line, pos - text.line_to_char(line)));
        (text.line_to_char(target) + place_at(doc, tab_width, target, col), Some(col))
    };

    // And with word wrap on, a row is not a line either: a line worth three
    // rows is three presses of Down to cross, because three rows is what the
    // eye counts down the page. Stepping by lines there skips the whole of a
    // wrapped paragraph in one keystroke, which is the bug this arm exists to
    // stop — and Page Up and Page Down are already measured in the rows the
    // window fits, so they want the same walk.
    //
    // Bounded by the rows asked for, never by the document: one line's
    // wrapping is worked out per line actually stepped over, by the same
    // function the widget lays the screen out with, so the keyboard and the
    // screen cannot come to different answers about where a break is.
    let by_row = |width: usize, rows: isize, goal: Option<usize>| -> (usize, Option<usize>) {
        use crate::tabs::editor::{row_of, wrap_ranges};
        let mut at = line;
        let mut ranges = wrap_ranges(doc, tab_width, width, at);
        let mut row = row_of(&ranges, pos - text.line_to_char(at));
        // The goal is kept *within the row*, so walking down a wrapped
        // paragraph stays under itself instead of sliding to the left edge the
        // moment a line wraps.
        let left_edge = |line: usize, row_start: usize| match row_start {
            0 => 0,
            _ => column_at(doc, tab_width, line, row_start).saturating_sub(doc.hang(line)),
        };
        let col = goal.unwrap_or_else(|| column_at(doc, tab_width, at, pos - text.line_to_char(at)).saturating_sub(left_edge(at, ranges[row].0)));
        let mut left = rows.unsigned_abs();
        let mut moved = 0usize;
        while left > 0 {
            if rows > 0 {
                if row + 1 < ranges.len() {
                    row += 1;
                } else {
                    let visible = folds.to_visible(at);
                    if visible >= last_visible {
                        break;
                    }
                    at = folds.to_doc(visible + 1);
                    ranges = wrap_ranges(doc, tab_width, width, at);
                    row = 0;
                }
            } else if row > 0 {
                row -= 1;
            } else {
                let visible = folds.to_visible(at);
                if visible == 0 {
                    break;
                }
                at = folds.to_doc(visible - 1);
                ranges = wrap_ranges(doc, tab_width, width, at);
                row = ranges.len() - 1;
            }
            left -= 1;
            moved += 1;
        }
        // The ends of the document, as `by_line` has them.
        if moved == 0 {
            if rows < 0 {
                return (doc.line_range(at).0, None);
            }
            if rows > 0 {
                return (doc.line_range(at).1, None);
            }
        }
        let (row_start, row_end) = ranges[row];
        let line_start = doc.line_range(at).0;
        // The furthest along this row the caret may land: the end of the line
        // on its last row, and one short of the break on any other. A caret
        // sitting exactly on a wrap point is drawn at the *start of the next
        // row* — so landing there would move the caret two rows for one press,
        // which is the jump this whole arm is about.
        let limit = match row + 1 == ranges.len() {
            true => row_end,
            false => (grapheme_step(text, line_start + row_end, false) - line_start).max(row_start),
        };
        let place = place_at(doc, tab_width, at, left_edge(at, row_start) + col);
        (line_start + place.clamp(row_start, limit), Some(col))
    };

    let vertical = |rows: isize, goal: Option<usize>| match wrap {
        Some(width) if width > 0 => by_row(width, rows, goal),
        _ => by_line(rows, goal),
    };

    // Which way this motion is going, for the step out of a fold below.
    let forward = matches!(
        motion,
        Motion::Right
            | Motion::Down
            | Motion::PageDown(_)
            | Motion::WordRight
            | Motion::LineEnd
            | Motion::DocEnd
    );

    let (to, goal) = match motion {
        Motion::Left => (grapheme_step(text, pos, false), None),
        Motion::Right => (grapheme_step(text, pos, true), None),
        Motion::Up => vertical(-1, caret.goal_col),
        Motion::Down => vertical(1, caret.goal_col),
        Motion::PageUp(rows) => vertical(-(rows as isize), caret.goal_col),
        Motion::PageDown(rows) => vertical(rows as isize, caret.goal_col),
        Motion::WordLeft => (word_left(text, pos, separators), None),
        Motion::WordRight => (word_right(text, pos, separators), None),
        Motion::LineStart => {
            let (start, end) = doc.line_range(line);
            // Home toggles between the first non-blank and column zero.
            let indent = text
                .slice(start..end)
                .chars()
                .take_while(|c| c.is_whitespace())
                .count();
            let first = start + indent;
            (if pos == first { start } else { first }, None)
        }
        Motion::LineEnd => (doc.line_range(line).1, None),
        Motion::DocStart => (0, None),
        Motion::DocEnd => (len, None),
    };

    // And out of any fold it landed in, the way it was already travelling.
    // Moving never opens a fold: `{|` and Right is `{…|`, not the block
    // springing open under the hand. Every motion comes through here, so there
    // is one rule rather than one per arrow — and a view with nothing folded
    // pays a comparison.
    //
    // Only *moving*. A caret that arrives somewhere by name — Go To Line, a
    // search hit, a definition — is not moving, and that is the one thing
    // allowed to unfold; `AppState::sync_folds` does it. Which is exactly why
    // this has to be complete: once a motion cannot land inside a fold,
    // anything found inside one got there by arriving.
    // A vertical motion cannot land inside one — it walks in rows, and the
    // column is clamped to the end of the line's text, which on a fold's head
    // is where the mark is — so the goal column it carries is untouched and
    // arrow-key columns still work over a folded block.
    (folds.step_out(to, forward), goal)
}

/// The canonical form of a path a Save As chose.
///
/// Canonical because of the fourth rule: a symlink, a relative path and an
/// absolute one are one file, and a buffer filed under a name that is not the
/// canonical one is a second way to have the same file open twice. The file is
/// usually not there yet — that is what is about to be written — so the folder
/// is canonicalised and the name put back on the end, and the whole path only
/// where it does already exist, which is the overwrite that has just been
/// agreed to in the dialog.
fn canonical_target(path: PathBuf) -> PathBuf {
    crate::disk::real(&path).unwrap_or_else(|_| crate::disk::real_folder(&path))
}

/// Split a run of text off its line terminator: `"foo\r\n"` -> `("foo", "\r\n")`.
/// What a syntax pin is keyed by: the extension, or the whole file name when
/// there is nothing worth calling an extension.
///
/// `Makefile` and `.bashrc` have no suffix that means anything — `.bashrc`'s
/// "extension" is the whole name minus the dot — so those are pinned by name,
/// which is also how the definitions themselves match them. Lowercased, because
/// A folder said the way the user would say it: relative to the root of the
/// sidebar it is under, that root's own name when it *is* the root, and in full
/// when it is under none of them.
///
/// The root, because the roots are what is on screen: a
/// window can show three folders side by side, and
/// `src/ui` is what the user calls the row they right-clicked in any of them.
/// Whether a folder is one worth putting on the sidebar, or rooting a language
/// server at.
///
/// `$HOME` and `/` are not. Neither is a folder anybody chose: a desktop
/// entry, a file manager or a login shell launches us from one of them, and a
/// file opened that way used to root the tree and every language server there.
/// Showing `$HOME` lists everything the user owns, offers all of it to the next
/// search, and hands rust-analyzer a "project" it will read through looking for
/// a manifest that is not there.
///
/// Two string comparisons and no filesystem call: it is asked on the UI thread,
/// once per launch and once per file opened under no folder.
pub fn worth_showing(dir: &Path) -> bool {
    dir.parent().is_some() && Some(dir) != paths::home().as_deref()
}

fn short_root(root: &Path, roots: &[PathBuf]) -> String {
    let name = |path: &Path| {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
    };
    // The deepest root it is under, so a folder inside a root that is itself
    // inside another is said relative to the nearer one — which is the one the
    // user is looking at it in.
    let under = roots
        .iter()
        .filter(|candidate| root.starts_with(candidate))
        .max_by_key(|candidate| candidate.as_os_str().len());
    match under {
        Some(under) if root == under => name(root),
        // Only the part below the root: the root is the thing on screen and
        // the user is looking at it, so repeating its name on the row is the
        // half of the path they already know.
        Some(under) => match root.strip_prefix(under) {
            Ok(rest) => rest.display().to_string(),
            Err(_) => root.display().to_string(),
        },
        None => root.display().to_string(),
    }
}

/// What a find-files tab is called: the question, so a strip with two of them
/// in it says which is which. There is nothing else about one to tell them
/// apart — the answer is the same shape whatever was asked.
fn in_one_line(query: &str) -> String {
    query.replace('\n', " ")
}

fn files_title(query: &str) -> String {
    match query.is_empty() {
        true => "Named:".to_string(),
        false => format!("Named: {}", in_one_line(query)),
    }
}

/// Settings the Defaults button leaves alone: the zoom of the interface and the
/// size of the code.
const KEPT_ON_RESET: &[&str] = &["zoom", "font_size"];

/// What a find-in-files tab is called, for the reason a find-files tab is: two
/// of them in a strip have nothing else to tell them apart.
fn find_title(query: &str) -> String {
    match query.is_empty() {
        true => "Find:".to_string(),
        false => format!("Find: {}", in_one_line(query)),
    }
}

/// `README.MD` is a markdown file.
pub fn pin_key(path: Option<&Path>) -> Option<String> {
    let path = path?;
    let name = path.file_name()?.to_str()?;
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() && ext != name.trim_start_matches('.') => {
            Some(ext.to_ascii_lowercase())
        }
        _ => Some(name.to_ascii_lowercase()),
    }
}

/// Two runs of lines, one under the other from `at` on, change places: the edits,
/// and how far down the upper one goes. Only the one passed over is taken out and
/// put back, `lower` or not, so that what is on the other stays on it. Each has
/// the other's terminator then, and the file ends as it did.
fn swapped(upper: &str, below: &str, at: usize, lower: bool) -> (Vec<Edit>, usize) {
    let ((upper_core, upper_term), (core, term)) = (split_terminator(upper), split_terminator(below));
    let chars = |text: &str| text.chars().count();
    let shift = chars(core) + chars(upper_term);
    // They read the same: only the caret goes.
    if format!("{core}{upper_term}{upper_core}{term}") == format!("{upper}{below}") {
        return (Vec::new(), shift);
    }
    let edit = |start, removed: String, inserted: String| Edit { start, removed, inserted };
    let edits = match lower {
        true => vec![
            edit(at + chars(upper_core), format!("{upper_term}{core}"), String::new()),
            edit(at, String::new(), format!("{core}{upper_term}")),
        ],
        false => vec![
            edit(at + chars(upper) + chars(core), String::new(), format!("{upper_term}{upper_core}")),
            edit(at, upper.to_string(), String::new()),
        ],
    };
    (edits, shift)
}

fn split_terminator(text: &str) -> (&str, &str) {
    if let Some(core) = text.strip_suffix("\r\n") {
        (core, "\r\n")
    } else if let Some(core) = text.strip_suffix('\n') {
        (core, "\n")
    } else if let Some(core) = text.strip_suffix('\r') {
        (core, "\r")
    } else {
        (text, "")
    }
}

/// A line with its block wrapper taken off, when the whole of it is one
/// comment.
///
/// A body that still holds a marker once the outer pair is stripped was never
/// one comment: `/* a */ b /* c */` opens and closes like a wrapped line and is
/// two comments with code between them, and taking the outer pair off deletes
/// the user's own markers out of the middle of it. So it is not a wrapped line,
/// and toggling wraps it again — which is visibly wrong and undoes, where
/// losing two markers out of the middle is neither.
fn unwrapped_block(body: &str, open: &str, close: &str) -> Option<String> {
    let inner = body.strip_prefix(open)?.strip_suffix(close)?;
    match inner.contains(open) || inner.contains(close) {
        true => None,
        false => Some(inner.trim().to_string()),
    }
}

/// What the lines a selection covers already are, as far as comments go.
///
/// The one answer both toggles are decided from *and* the one the captions on
/// them are drawn from, so a menu row cannot read "Uncomment" and then comment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CommentShape {
    /// Nothing on these lines is a comment, or only some of them are: a toggle
    /// comments the rest rather than unwrapping the ones that were done.
    Plain,
    /// Every line with anything on it carries the line marker.
    Lines,
    /// Every line with anything on it is wrapped in the block pair, one comment
    /// each — which is what commenting them one at a time leaves behind, and
    /// what a language with no line comment gets from Ctrl+/.
    Block,
    /// The lines *together* are one comment: the first opens it, the last
    /// closes it, and there is no other marker between them. What asking for a
    /// block comment over several lines leaves, and it uncomments as one.
    Wrapped,
    /// There is nothing here to comment — every line is blank.
    Nothing,
}

/// Which of those `first..=last` is, looking at no more than `limit` lines that
/// have anything on them.
///
/// `None` means *not looked at*: the range was longer than the budget. The edit
/// asks with no budget, because it is about to rewrite every one of those lines
/// anyway; a caption asks with one, because a menu opening over a selection of
/// a hundred thousand lines may not pay for a walk of them, and "Toggle
/// Comment" is a true thing to say when nobody has looked.
/// One entry of one of our JSON files replaced, through `serde_json`: the
/// struct out to a map, the named entry set, and the map back to the struct.
///
/// The settings window is built from the `DOCS` tables the files are written
/// from, so a setting added tomorrow is a line in a table and nothing here.
/// `None` where the struct will not take the value — a colour where a number
/// goes — because the widget that produced it is the bug and the answer is to
/// change nothing.
fn merged<T>(current: &T, name: &str, value: serde_json::Value) -> Option<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let serde_json::Value::Object(mut map) = serde_json::to_value(current).ok()? else {
        return None;
    };
    map.insert(name.to_string(), value);
    serde_json::from_value(serde_json::Value::Object(map)).ok()
}

/// What comments are written with where `first..=last` starts to say something:
/// a selection is one language, that of its first line with anything on it.
fn comments_of(doc: &Document, first: usize, last: usize) -> std::borrow::Cow<'_, crate::syntax::Comments> {
    let is_text = |line: &usize| doc.text.line(*line).chars().any(|c| !c.is_whitespace());
    doc.comments_on((first..=last).find(is_text).unwrap_or(first))
}

fn comment_shape(
    doc: &Document,
    first: usize,
    last: usize,
    comments: &crate::syntax::Comments,
    limit: usize,
) -> Option<CommentShape> {
    let text = &doc.text;
    let block = comments.pair();
    let (mut lines, mut all_prefixed, mut all_wrapped) = (0usize, !comments.line.is_empty(), block.is_some());
    // And what it takes to be one comment spanning the lot: the first line
    // opens, the last closes, and neither marker appears anywhere else. Counted
    // rather than assumed, because two comments on separate lines open and
    // close exactly as one comment across them does.
    let (mut opens, mut closes) = (0usize, 0usize);
    let (mut starts_open, mut ends_close) = (false, false);
    for line in first..=last {
        let (start, end) = doc.line_range(line);
        let body: String = text.slice(start..end).chars().collect();
        let body = body.trim_end();
        if body.trim().is_empty() {
            continue;
        }
        lines += 1;
        if lines > limit {
            return None;
        }
        let at: String = match comments.line_at_margin {
            true => body.to_string(),
            false => body.trim_start().to_string(),
        };
        all_prefixed &= comments.marker_on(&at).is_some();
        if let Some((open, close)) = block {
            all_wrapped &= unwrapped_block(at.trim(), open, close).is_some();
            let at = at.trim();
            opens += at.matches(open).count();
            closes += at.matches(close).count();
            if lines == 1 {
                starts_open = at.starts_with(open);
            }
            ends_close = at.ends_with(close);
        }
    }
    let one_comment = starts_open && ends_close && opens == 1 && closes == 1;
    Some(match (lines, all_prefixed, all_wrapped, one_comment) {
        (0, ..) => CommentShape::Nothing,
        // A language whose line marker opens its block one — Lua's `--` and
        // `--[[` — answers both for a wrapped line, and what that line *is* is
        // a block comment: reading `--[[ a ]]` as a line comment and asking for
        // the block style would wrap it again.
        (_, _, true, _) => CommentShape::Block,
        (_, _, false, true) => CommentShape::Wrapped,
        (_, true, ..) => CommentShape::Lines,
        _ => CommentShape::Plain,
    })
}

fn begins_comment(op: &EditOp, doc: &Document, caret: &Caret) -> bool {
    let (start, end) = caret.range();
    let line = doc.text.char_to_line(start);
    let (from, to) = doc.line_range(line);
    matches!(op, EditOp::ToggleComment | EditOp::ToggleBlockComment)
        && last_line_of(&doc.text, start, end) == line
        && doc.text.slice(from..to).chars().all(char::is_whitespace)
}

/// A comment to write in on a line with nothing on it, the caret inside.
fn begin_comment(doc: &Document, line: usize, at_margin: bool, open: &str, close: &str) -> (Vec<Edit>, usize) {
    let (start, end) = doc.line_range(line);
    let at = if at_margin { start } else { end };
    let edit = Edit { start: at, removed: String::new(), inserted: format!("{open}{close}") };
    (vec![edit], at + open.chars().count())
}

/// Comment the lines a caret touches with the language's block markers.
///
/// Two callers and two shapes, which is what `whole` says. Ctrl+/ in a language
/// with no line comment — CSS, every XML dialect — asks with `whole` false and
/// gets one comment *per line*: there the wrap is standing in for a line
/// comment, and the lines a caret touches are what Ctrl+/ is about. The block
/// command asks with it true and gets **one comment around the lot**, because
/// four lines asked to be a block comment are one block comment; four of them
/// is what the user was trying to get away from.
///
/// Either way the markers go at the text, not at the margin: each line keeps
/// its own indentation, the open goes where the first line's text begins and
/// the close after the last line's text ends. And a space between marker and
/// text, unless the language's own token already carries one — Sublime writes
/// CSS's as `/*` and `*/` bare.
fn block_comment(
    doc: &Document,
    caret: &Caret,
    whole: bool,
) -> Option<(Vec<Edit>, usize)> {
    let text = &doc.text;
    let (sel_start, sel_end) = caret.range();
    let first = text.char_to_line(sel_start.min(text.len_chars()));
    let last = last_line_of(text, sel_start.min(text.len_chars()), sel_end.min(text.len_chars()));
    let comments = comments_of(doc, first, last);
    let (open, close) = comments.pair()?;

    // Uncomment only when every line that has anything on it is already a
    // comment — each one its own, or all of them one — so a half-commented
    // selection comments the rest rather than unwrapping the ones that were
    // done.
    let shape = comment_shape(doc, first, last, &comments, usize::MAX)?;
    if shape == CommentShape::Nothing {
        return begins_comment(&EditOp::ToggleBlockComment, doc, caret).then(|| begin_comment(doc, first, false, &format!("{open} "), &format!(" {close}")));
    }

    // Which lines have anything on them, because the markers go on the first
    // and the last of *those*, not on the first and last of the range: a
    // selection dragged past the end of a block ends on a blank line, and a
    // `*/` alone down there is not what was asked for.
    let bodies: Vec<usize> = (first..=last)
        .filter(|line| {
            let (start, end) = doc.line_range(*line);
            !text.slice(start..end).chars().all(char::is_whitespace)
        })
        .collect();

    let mut edits = Vec::new();
    let mut delta = 0isize;
    for (index, line) in bodies.iter().enumerate().rev() {
        let (start, end) = doc.line_range(*line);
        let body: String = text.slice(start..end).chars().collect();
        let indent = body.chars().take_while(|c| c.is_whitespace()).count();
        let inner: String = body.chars().skip(indent).collect();
        let inner = inner.trim_end();
        let (opening, closing) = (index == 0, index + 1 == bodies.len());
        let replaced = match shape {
            // Off it comes, whether this line is a comment of its own or one
            // end of a comment that spans the lot. Leniently, because
            // `comment_shape` has already said these lines are one or the
            // other: a middle line has neither marker and is left exactly as
            // it is, which is an edit that never gets made.
            CommentShape::Block | CommentShape::Wrapped => bare_of(inner, open, close),
            // The line marker off and the wrapper on, in one edit per line:
            // uncommenting and commenting again would be two steps of undo for
            // one thing the user asked for once.
            CommentShape::Lines | CommentShape::Plain | CommentShape::Nothing => {
                let bare = match shape {
                    // `// a` becomes `/* a */`, and not `/* // a */`.
                    CommentShape::Lines => {
                        let marked = comments.marker_on(inner).unwrap_or(0);
                        inner[inner.char_indices().nth(marked).map_or(inner.len(), |(at, _)| at)..].trim_start()
                    }
                    _ => inner,
                };
                match (whole, opening, closing) {
                    (false, ..) | (true, true, true) => format!("{open} {bare} {close}"),
                    (true, true, false) => format!("{open} {bare}"),
                    (true, false, true) => format!("{bare} {close}"),
                    (true, false, false) => bare.to_string(),
                }
            }
        };
        let at = start + indent;
        let removed: String = text.slice(at..at + inner.chars().count()).chars().collect();
        if removed == replaced {
            continue;
        }
        // Every edit at or before the caret, for the reason written at the
        // line-comment version of this: the caret's own line is not the only
        // line that moves it, and a blank line it is sitting on is not one of
        // the lines being edited at all.
        delta += caret_shift(
            caret.cursor,
            at,
            removed.chars().count(),
            replaced.chars().count(),
        );
        edits.push(Edit {
            start: at,
            removed,
            inserted: replaced,
        });
    }
    if edits.is_empty() {
        return None;
    }
    let after = (caret.cursor as isize + delta).max(0) as usize;
    Some((edits, after))
}

/// A line with whichever end of a block comment it carries taken off, and
/// nothing said about the other end.
///
/// Only ever called for lines [`comment_shape`] has already read as one comment
/// each or one comment between them, which is what makes stripping each end on
/// its own safe: the middle of a comment that spans lines has no markers at all
/// and comes back unchanged.
fn bare_of(body: &str, open: &str, close: &str) -> String {
    let body = body.strip_prefix(open).unwrap_or(body);
    let body = body.strip_suffix(close).unwrap_or(body);
    body.trim().to_string()
}

/// The characters of the comment this range is standing inside, when the
/// operation is one that would act on the whole of it and the range does not
/// already cover it.
///
/// Only the block comment command: Ctrl+/ is about the lines the caret is on,
/// and prefixing a line in the middle of a comment is an ordinary thing to
/// want. The block command is not — a second pair wrapped around one line of a
/// comment is `/* /*`, which is nothing anybody asked for.
fn enclosing_comment(
    doc: &Document,
    op: &EditOp,
    start: usize,
    end: usize,
    scan: usize,
) -> Option<(usize, usize)> {
    if !matches!(op, EditOp::ToggleBlockComment) {
        return None;
    }
    let len = doc.text.len_chars();
    let first = doc.text.char_to_line(start.min(len));
    let last = last_line_of(&doc.text, start.min(len), end.min(len));
    let comments = comments_of(doc, first, last);
    let (open, close) = comments.pair()?;
    // Lines that are already a comment of some kind answer for themselves.
    let here = comment_shape(doc, first, last, &comments, usize::MAX)?;
    if here != CommentShape::Plain {
        return None;
    }
    let (top, bottom) = enclosing_block(doc, first, last, open, close, scan)?;
    // It only proposed a range; this is what says it is really one comment, so
    // a wrong guess costs nothing.
    let found = comment_shape(doc, top, bottom, &comments, usize::MAX);
    (found == Some(CommentShape::Wrapped))
        .then(|| (doc.line_range(top).0, doc.line_range(bottom).1))
}

/// The lines of the comment `first..=last` is inside, when it is inside one:
/// up to the line that opens it, down to the line that closes it.
///
/// Textual and bounded — at most `scan` characters of line in each direction,
/// which is `match_scan_limit`, the number that already answers "how far may a
/// hunt for the other end of a pair read". A comment further away than that is
/// left alone rather than paid for.
///
/// It only proposes a range; the caller asks [`comment_shape`] whether it is
/// really one comment, so a wrong guess costs nothing. A marker *above* that
/// closes, or one *below* that opens, means the caret is between two comments
/// rather than inside one, and there is nothing to find.
fn enclosing_block(
    doc: &Document,
    first: usize,
    last: usize,
    open: &str,
    close: &str,
    scan: usize,
) -> Option<(usize, usize)> {
    let body = |line: usize| -> String {
        let (start, end) = doc.line_range(line);
        doc.text.slice(start..end).chars().collect::<String>().trim().to_string()
    };
    let mut budget = scan;
    let mut spend = |text: &str| -> bool {
        match budget.checked_sub(text.chars().count()) {
            Some(left) => {
                budget = left;
                true
            }
            None => false,
        }
    };

    let mut top = first;
    loop {
        let text = body(top);
        if !spend(&text) {
            return None;
        }
        // The close first, for a line that is a whole comment on its own: a
        // `/* a */` above the caret is a comment that ended, not one we are in.
        if top < first && text.ends_with(close) {
            return None;
        }
        if text.starts_with(open) {
            break;
        }
        top = top.checked_sub(1)?;
    }

    let mut bottom = last;
    loop {
        let text = body(bottom);
        if !spend(&text) {
            return None;
        }
        if bottom > last && text.starts_with(open) {
            return None;
        }
        if text.ends_with(close) {
            break;
        }
        bottom += 1;
        if bottom >= doc.text.len_lines() {
            return None;
        }
    }
    (top < bottom).then_some((top, bottom))
}

/// How far a caret at `cursor` moves when `removed` characters at `at` become
/// `inserted` ones.
///
/// Nothing when the edit is after it, the whole difference when the edit is
/// before it, and back to the front of the edit when the caret was standing
/// inside what the edit replaced — a caret between the two slashes of a `//`
/// being taken off has nowhere else to be.
///
/// Signed, and summed over the edits of one operation, which is exact because
/// those edits are disjoint: at most one of them can be the one the caret was
/// standing in, and every other contributes its difference or nothing.
fn caret_shift(cursor: usize, at: usize, removed: usize, inserted: usize) -> isize {
    if cursor <= at {
        return 0;
    }
    if cursor >= at + removed {
        return inserted as isize - removed as isize;
    }
    (at + inserted) as isize - cursor as isize
}

/// The longest a line is up to the caret for what is typed to be a closer's.
const LONGEST_CLOSER: usize = 10_000;

/// The line's leading whitespace replaced, because what was just typed made it
/// a line the language wants one step further out — and how far that moves the
/// caret. `None` for every other keystroke, which is almost all of them.
///
/// **One** regex match on the text before the caret, per character typed, and a
/// second only on the keystroke that turns out to move the line — the line above
/// is not looked at until the first one has said yes. The patterns are compiled
/// once and the text is one line, so this is nothing beside what the frame
/// already spends dispatching a highlight, and it is why the answer is worked
/// out here rather than by re-parsing anything.
///
/// **Idempotent by construction**, which is what makes it safe to run on every
/// keystroke rather than on the one that completes a token: it returns `None`
/// when the line already has the indent it should, so typing the `e` of `case`
/// moves the line and typing ` 1:` after it does not. The alternative — firing
/// only when the line did not match a moment ago — gets `case` wrong, because
/// `case\b` already matches `case` before the `:` arrives.
fn dedent_on_type(
    doc: &Document,
    rules: &crate::syntax::SyntaxRules,
    at: usize,
    typed: &str,
    tab_width: usize,
    indent_tabs: bool,
) -> Option<(Edit, isize)> {
    let line = doc.text.char_to_line(at);
    let (line_start, _) = doc.line_range(line);

    // The line as it will read up to the caret. The patterns are anchored at
    // the start of the line, so what follows the caret cannot matter, and
    // nothing has to be spliced to find out.
    // A line this long up to there is no indentation and a word.
    if at - line_start > LONGEST_CLOSER {
        return None;
    }
    let mut probe: String = doc.text.slice(line_start..at).chars().collect();
    probe.push_str(typed);
    if !rules.closes_block(&probe) {
        return None;
    }
    // Everything before the token, which is what is being replaced. It is
    // whitespace by construction: the patterns all begin `^\s*`, so a line with
    // anything else in front of the token does not match at all.
    //
    // Clamped to what is *in the rope*, not to what the probe says. The probe
    // ends in text that has not been inserted yet, and text beginning with a
    // space — an IME commit, a completion — would put that space in the
    // whitespace run and leave `removed` describing characters the buffer does
    // not have there.
    let width = probe
        .chars()
        .take_while(|c| c.is_whitespace())
        .count()
        .min(at - line_start);
    let indent: String = doc
        .text
        .slice(line_start..line_start + width)
        .chars()
        .collect();

    let step = match indent_tabs {
        true => "\t".to_string(),
        false => " ".repeat(tab_width),
    };
    let closing = probe.trim_start().chars().next().unwrap_or_default();
    let want = opener_line(doc, line_start + width, closing).map(|line| line_indent(doc, line));
    let want = want.or_else(|| dedented_to(doc, rules, line, &step))?;
    if want == indent {
        return None;
    }
    let shift = want.chars().count() as isize - indent.chars().count() as isize;
    Some((
        Edit {
            start: line_start,
            removed: indent,
            inserted: want,
        },
        shift,
    ))
}

/// The line of the bracket that a closer written at `at` would answer, where
/// the colours reach it: a brace in some string above would be taken for it.
fn opener_line(doc: &Document, at: usize, close: char) -> Option<usize> {
    let open = opener_of(close)?;
    let place = |at: usize| doc.place_of(at);
    let found = brackets::opener_before(&doc.text, at, (open, close), DEDENT_SCAN, &place).filter(|at| place(*at).is_some())?;
    Some(doc.text.char_to_line(found))
}

/// How far back the opener of a bracket typed at the start of a line is looked for.
const DEDENT_SCAN: usize = 100_000;

/// The edits that put what is between a block's two lines one step inside its
/// first, from the last of them up: all moved by what the first needs. Nothing
/// where the colours have not reached; a line that starts in a string, and one
/// the language keeps out of its indentation, stay where they are.
fn indented_inside(doc: &Document, rules: &crate::syntax::SyntaxRules, (open, close): (usize, usize), step: &str) -> Vec<Edit> {
    let is_text = |line: usize| line > 0 && doc.is_in_string(doc.text.line_to_char(line) - 1);
    let moves = |line: usize| {
        let (start, end) = doc.line_range(line);
        let text = doc.text.slice(start..end).to_string();
        (!text.trim().is_empty() && !rules.is_unindented(&text) && !is_text(line)).then_some(text)
    };
    let Some((first, text)) = (open + 1..close).find_map(|line| Some((line, moves(line)?))) else { return Vec::new() };
    if (open..close).any(|line| doc.place_of(doc.text.line_to_char(line)).is_none() && moves(line).is_some()) {
        return Vec::new();
    }
    let (has, wants) = (line_indent(doc, first), format!("{}{step}", line_indent(doc, open)));
    // A `case` may be level with its `switch`.
    if has == wants || rules.closes_block(&text) {
        return Vec::new();
    }
    (open + 1..close)
        .rev()
        .filter(|&line| moves(line).is_some())
        .filter_map(|line| {
            // One that is out of the shape the first gives them is not guessed at.
            let own = line_indent(doc, line);
            let beyond = own.strip_prefix(has.as_str())?;
            Some(Edit { start: doc.text.line_to_char(line), removed: own.clone(), inserted: format!("{wants}{beyond}") })
        })
        .collect()
}

/// Where a line that closes a block belongs: level with the line that opened
/// it, or one step in from the line above.
///
/// Asked of the nearest line above with anything on it. A blank line says
/// nothing about indentation and neither does a run of them, so they are walked
/// past — **and the walk is bounded**, because a bound is the difference between
/// this and a function whose cost is however many blank lines somebody left.
/// Past the bound the answer is "leave it alone": a closing brace a screenful
/// below the thing it closes is not a line anybody is relying on this for.
fn dedented_to(
    doc: &Document,
    rules: &crate::syntax::SyntaxRules,
    line: usize,
    step: &str,
) -> Option<String> {
    /// A screen of blank lines and a little slack.
    const REACH: usize = 64;

    let above = (line.saturating_sub(REACH)..line).rev().find(|&above| {
        let (start, end) = doc.line_range(above);
        doc.text.slice(start..end).chars().any(|c| !c.is_whitespace())
    })?;
    let (start, end) = doc.line_range(above);
    let text: String = doc.text.slice(start..end).chars().collect();
    let indent = line_indent(doc, above);
    // The line above opened the block this one is closing, so this one is level
    // with it — `if (x) {` and the `}` under it are the same column. Otherwise
    // the line above is inside the block and this one is a step out of it.
    match rules.opens_block(&text) {
        true => Some(indent),
        false => Some(match indent.strip_suffix(step) {
            Some(out) => out.to_string(),
            // The indent above is not a whole number of this file's steps: a
            // file indented two columns wide against a four-column tab stop, or
            // one indented with tabs that was read as spaces. Take one
            // character off rather than all of them — dedenting by less than a
            // step is a Shift+Tab away from right, and dropping a tab-indented
            // line to column one is somebody's nesting thrown away.
            None => {
                let mut out = indent;
                out.pop();
                out
            }
        }),
    }
}

fn line_indent(doc: &Document, line: usize) -> String {
    let (start, end) = doc.line_range(line);
    doc.text
        .slice(start..end)
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// Run one operation at every caret, splicing as it goes.
///
/// Each caret's edits are built against the rope as it stands *after* the
/// carets before it have already been spliced in, and the carets still to come
/// are shifted by what this one added or removed. Ascending order plus the
/// no-overlap invariant is what makes that shift a single running number rather
/// than a position-mapping table.
///
/// Returns the edits performed — already applied to `doc` — and where the
/// carets ended up, or `None` when the operation had nothing to do anywhere.
/// What the server complained about, as the markdown that goes above a hover
/// answer — empty when it had nothing to say, which is the usual case.
///
/// Severity is written rather than coloured: a composed document is markdown
/// and code, and the only weight it has to give a word is the emphasis the
/// painter draws heavier. Ends with a rule, so the complaint and the answer
/// read as two things.
/// The complaints of a hover, as the markdown that goes above a hover — and
/// the severity of each, in the order they were written, so the popup can wash
/// each one in its own colour once the markdown has been rendered.
///
/// Every complaint is one blank-line-separated block and nothing else is, which
/// is what makes pairing the blocks back up with the severities exact: a blank
/// line *inside* a message is collapsed on the way out, because a server that
/// writes a paragraph break in the middle of one sentence would otherwise turn
/// one complaint into two.
fn diagnostics_markdown(items: &[&document::Diagnostic]) -> (String, Vec<Severity>) {
    if items.is_empty() {
        return (String::new(), Vec::new());
    }
    let mut out = String::new();
    let mut severities = Vec::with_capacity(items.len());
    for item in items {
        severities.push(item.severity);
        out.push_str("**");
        out.push_str(item.severity.label());
        if let Some(source) = &item.source {
            // The name of the complaint is what its page is found by.
            match &item.page {
                Some(page) => out.push_str(&format!(" ([{}](<{}>))", source.replace(['[', ']'], ""), page.replace(['<', '>'], ""))),
                None => out.push_str(&format!(" ({source})")),
            }
        }
        out.push_str(":** ");
        // A message is prose, and a server is free to write several lines of
        // it. They are kept; the blank ones between them are not.
        let message: Vec<&str> = item.message.trim().lines().filter(|l| !l.trim().is_empty()).collect();
        out.push_str(&as_written(&message.join("\n")));
        for (place, said) in &item.related {
            let name = place.path.file_name().unwrap_or_default().to_string_lossy().replace(['[', ']'], "");
            let (line, col) = (place.line + 1, place.character + 1);
            let url = crate::state::paths::file_url(&place.path);
            let said = as_written(&said.split_whitespace().collect::<Vec<_>>().join(" "));
            out.push_str(&format!("\\\n[{name}:{line}]({url}#L{line},{col}): {said}"));
        }
        // The blank line keeps the next complaint from running into this one,
        // and — after the last — is the whole of what separates the complaints
        // from the answer. There used to be a `---` rule and a second blank
        // line as well: three empty rows and a line drawn across the box,
        // between a coloured block and the paragraph under it, both of which
        // already say where one ends and the other begins. The block's own
        // padding is what is left, and the wash carries it (see `ui` in
        // `tabs::editor`).
        out.push_str("\n\n");
    }
    (out, severities)
}

/// Pair the blocks the complaints became back up with the severities that
/// produced them: block *i* is complaint *i*, because the complaints are the
/// first `end` lines of the document and nothing in them is separated by a
/// blank line except the boundary between two of them. `end` is how many lines
/// they came to; the answer under them is not banded whatever it looks like.
/// Costs a walk of the complaint, which is a handful of lines.
fn bands_for(text: &str, end: usize, severities: &[Severity]) -> Vec<Band> {
    let mut bands = Vec::with_capacity(severities.len());
    let mut block: Option<usize> = None;
    for (line, content) in text.lines().enumerate().take_while(|(n, _)| *n < end) {
        match (content.trim().is_empty(), block) {
            (false, None) => block = Some(line),
            (true, Some(from)) => {
                let Some(severity) = severities.get(bands.len()).copied() else {
                    return bands;
                };
                bands.push(Band { from, to: line, severity });
                block = None;
            }
            _ => {}
        }
    }
    // A complaint that runs right up to the end of the complaints closes there.
    if let (Some(from), Some(severity)) = (block, severities.get(bands.len()).copied()) {
        let to = end.min(text.lines().count());
        bands.push(Band { from, to, severity });
    }
    bands
}

/// What the tag-aware parts of an edit may do: whether finishing a tag writes
/// the one that answers it, and how far the search for the answer may read —
/// `match_scan_limit`, because it is the same question about the same budget.
#[derive(Copy, Clone)]
struct TagEdits {
    close: bool,
    scan: usize,
}

/// The language's rules as this edit is to read them: what the colourer
/// reported, with the brackets taken out of it when the counting is switched
/// off here.
///
/// Adjusted once, at the top, rather than at each of the three places that ask
/// — "does an unclosed `(` open a block" is answered inside
/// [`crate::syntax::SyntaxRules::opens_block`], and a switch that reached only
/// one of its callers would mean something different on Return than on a
/// paste. One allocation, and only for a language somebody has turned the
/// counting off in; everywhere else the document's own `Arc` is shared.
fn edit_rules(
    rules: Option<std::sync::Arc<crate::syntax::SyntaxRules>>,
    auto: crate::user::settings::AutoEdits,
) -> Option<std::sync::Arc<crate::syntax::SyntaxRules>> {
    match (rules, auto.brackets) {
        (Some(rules), false) => Some(std::sync::Arc::new(crate::syntax::SyntaxRules {
            indent_parens: false,
            indent_square_brackets: false,
            ..(*rules).clone()
        })),
        (rules, _) => rules,
    }
}

/// What the preferences say about one edit: everything an operation needs to
/// know that is not the document, the carets or the operation itself.
///
/// One struct rather than four arguments, because they travel together the
/// whole way down and are read once at the top — `AppState::edit` resolves the
/// lot of them, including which automatic edits this document's language is
/// allowed (`Settings::auto_edits`), and nothing below asks the settings
/// anything.
#[derive(Clone)]
struct EditPrefs<'a> {
    /// How many columns a tab is, which is what one step of indentation comes
    /// to in a file that indents with spaces. The language's answer where it
    /// has one — see [`crate::user::settings::Settings::tab_width_for`].
    tab_width: usize,
    /// Whether this file indents with tabs, the file's own answer and the
    /// language's already put together ([`AppState::indent_tabs`]).
    indent_tabs: bool,
    /// What ends a word, for the operations that move or delete by one.
    separators: &'a str,
    tags: TagEdits,
    auto: crate::user::settings::AutoEdits,
    /// What the language says about indenting, as the colourer reported it —
    /// with the brackets taken out of it when `auto.brackets` is off.
    ///
    /// Adjusted here rather than at each of the three places that ask, because
    /// "does an unclosed `(` open a block" is a question `SyntaxRules` answers
    /// inside `opens_block`, and a switch that only reached one of its callers
    /// would be a switch that means something different on Return than it does
    /// on a paste. `None` is a language with no rules, or the frames before the
    /// first colours arrive.
    ///
    /// The comment tokens are read off the document itself, not through here:
    /// what Ctrl+/ writes has nothing to do with any of these switches.
    rules: Option<std::sync::Arc<crate::syntax::SyntaxRules>>,
    /// Where the caret before this one ended up, unless its lines stay selected. A
    /// line it has just made is indented as far as there: the blanks after are of
    /// the text it was split at.
    left_at: Option<usize>,
    /// The tags read for the carets before this one.
    open_tags: std::rc::Rc<std::cell::RefCell<OpenTags>>,
}

fn apply_at_carets(
    doc: &mut Document,
    folds: &fold::Folds,
    carets: &[Caret],
    op: &EditOp,
    prefs: &EditPrefs<'_>,
) -> Option<(Vec<Edit>, Vec<Caret>)> {
    let tags = prefs.tags;
    // A whole-line operation acts on the block of lines a caret touches, so two
    // carets in one block would run it twice — comment a line out and comment
    // it straight back in. They are fused into one first.
    // Moving lines is the one case where neighbouring blocks also fuse:
    // shifted independently, the first would land on top of the second.
    let blocks = line_blocks(
        doc,
        folds,
        carets,
        op,
        matches!(op, EditOp::MoveLines { .. }),
        tags.scan,
    );
    let targets: Vec<Caret> = blocks.iter().map(|(caret, _)| *caret).collect();

    // Selections at every one of several carets swap places: each takes the
    // text of the one before it, and the first the last's.
    let rotate = matches!(op, EditOp::Transpose(Transpose::Chars))
        && targets.len() > 1
        && targets.iter().all(Caret::has_selection);
    // A paste of exactly one line per caret is a multi-caret copy coming home:
    // each caret takes its own line back. Anything else — one line, or a count
    // that does not line up — goes in whole at every caret, which is what
    // pasting a block into a column is for.
    // Laid out or not: `paste_indents` makes every paste the indenting kind,
    // and a paste that is one line per caret is a column coming home whichever
    // it is — each caret takes its own line, and one line has no block shape to
    // lay out anyway.
    let split: Option<Vec<String>> = match op {
        EditOp::Paste(text) | EditOp::PasteIndented(text) if targets.len() > 1 => {
            let parts: Vec<String> =
                text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_string()).collect();
            (parts.len() == targets.len()).then_some(parts)
        }
        // Already one per caret, by construction: this op exists to say so.
        EditOp::Fill(parts) => Some(parts.clone()),
        EditOp::PasteCopied { copied, .. } if copied.parts.len() == targets.len() => Some(copied.parts.clone()),
        _ if rotate => {
            let mut parts: Vec<String> = targets
                .iter()
                .map(|c| doc.text.slice(c.range().0..c.range().1).to_string())
                .collect();
            parts.rotate_right(1);
            Some(parts)
        }
        _ => None,
    };

    // Carets in one conflict take its side once; the rest land where it did.
    let repeats: Vec<bool> = match op {
        EditOp::Conflict(_) => {
            let len = doc.len_chars();
            let blocks: Vec<Option<usize>> = targets
                .iter()
                .map(|c| conflict::block_at(&doc.text, doc.text.char_to_line(c.cursor.min(len))).map(|b| b.start))
                .collect();
            (0..blocks.len()).map(|i| i > 0 && blocks[i].is_some() && blocks[i] == blocks[i - 1]).collect()
        }
        // Without a selection it is the caret's line that is wrapped.
        EditOp::WrapInTag(_) => {
            let line = |c: &Caret| (!c.has_selection()).then(|| doc.text.char_to_line(c.cursor.min(doc.len_chars())));
            (0..targets.len()).map(|i| i > 0 && line(&targets[i]).is_some() && line(&targets[i]) == line(&targets[i - 1])).collect()
        }
        _ => Vec::new(),
    };

    // The whole file's, or that of the lines selected, so it is made once and
    // every caret keeps its place.
    if let (EditOp::ConvertIndent { .. }, Some(first)) = (op, targets.first()) {
        let (mut edits, _) = build_edits(doc, folds, first, op, prefs)?;
        let selected: Vec<_> = targets
            .iter()
            .filter(|caret| caret.has_selection())
            .map(|caret| {
                let (start, end) = caret.range();
                doc.text.char_to_line(start)..=last_line_of(&doc.text, start, end)
            })
            .collect();
        if !selected.is_empty() {
            edits.retain(|edit| {
                let line = doc.text.char_to_line(edit.start);
                let before = selected.partition_point(|lines| *lines.start() <= line);
                before > 0 && selected[before - 1].contains(&line)
            });
        }
        if edits.is_empty() {
            return None;
        }
        doc.apply_edits(&edits);
        let moved = document::Moved::by(&edits);
        let after = targets
            .iter()
            .map(|c| Caret { anchor: moved.map(c.anchor), cursor: moved.map(c.cursor), goal_col: None, ..*c })
            .collect();
        return Some((edits, after));
    }

    // Each caret takes what it would alone, asked of the text before any of it
    // is gone: what one takes may be where the next one stands.
    if matches!(op, EditOp::Backspace | EditOp::Delete | EditOp::DeleteWord { .. } | EditOp::DeleteToLine { .. }) {
        let mut taken: Vec<std::ops::Range<usize>> = targets
            .iter()
            .filter_map(|caret| build_edits(doc, folds, caret, op, prefs))
            .flat_map(|(edits, _)| edits)
            .map(|edit| edit.start..edit.start + edit.removed.chars().count())
            .collect();
        taken.sort_unstable_by_key(|range| range.start);
        taken.dedup_by(|next, last| {
            let meets = next.start <= last.end;
            if meets {
                last.end = last.end.max(next.end);
            }
            meets
        });
        let mut gone = 0;
        let edits: Vec<Edit> = taken
            .into_iter()
            .map(|range| {
                let edit = Edit { start: range.start - gone, removed: doc.text.slice(range.clone()).to_string(), inserted: String::new() };
                gone += range.len();
                edit
            })
            .collect();
        if edits.is_empty() {
            return None;
        }
        let moved = document::Moved::by(&edits);
        doc.apply_edits(&edits);
        let after = targets
            .iter()
            .map(|c| Caret { anchor: moved.map(c.anchor), cursor: moved.map(c.cursor), goal_col: None, ..*c })
            .collect();
        return Some((edits, after));
    }

    let mut edits: Vec<Edit> = Vec::new();
    let mut after: Vec<Caret> = Vec::new();
    let mut delta: isize = 0;
    // The word a caret is in may be the next one's too: how far the last edit
    // went, in the text as it was, and the shift there was before it.
    let reaches = matches!(op, EditOp::Case(_) | EditOp::Transform(_));
    let (mut reached, mut before) = (0, 0);
    let asked = op;
    let mut is_kept = false;
    for (index, caret) in targets.iter().enumerate() {
        if repeats.get(index) == Some(&true)
            && let Some(landed) = after.last().copied()
        {
            after.push(Caret { primary: caret.primary, ..landed });
            continue;
        }
        let mut caret = *caret;
        if reaches && reached > 0 {
            if caret.range().1 <= reached {
                let end = reached.saturating_add_signed(delta);
                let place = |pos: usize| pos.saturating_add_signed(before).min(end);
                after.push(Caret { anchor: place(caret.anchor), cursor: place(caret.cursor), goal_col: None, ..caret });
                continue;
            }
            caret.anchor = caret.anchor.max(reached);
            caret.cursor = caret.cursor.max(reached);
        }
        let caret = caret.shifted(delta);
        let held = carets[blocks[index].1.clone()].iter().map(|held| held.shifted(delta));
        let own;
        // A `Paste`, not an `Insert`: a part is text arriving, never a key
        // typed, so a `(` that lands on a selection replaces it, not wraps it.
        let op = match &split {
            Some(parts) => {
                let part = parts.get(index).cloned().unwrap_or_default();
                own = match op {
                    EditOp::PasteCopied { copied, indented } => {
                        EditOp::PasteCopied { copied: Copied { parts: vec![part], ..*copied }, indented: *indented }
                    }
                    _ => EditOp::Paste(part),
                };
                &own
            }
            None => op,
        };
        // Whole lines stay selected, so the same key can be pressed again.
        // Asked before the edits land, of the document they were built against,
        // and per caret: `line_scoped` is what separates a selection that
        // shifts its lines from one a tab stop simply replaces. Not for what
        // leaves no such place: lines deleted, joined, sorted or dragged past.
        // Nor for a comment begun on an empty line, which the caret goes into.
        let keeps = line_scoped(op, doc, &caret)
            && !begins_comment(op, doc, &caret)
            && !matches!(op, EditOp::DeleteLines | EditOp::JoinLines | EditOp::SortLines | EditOp::Transpose(_));
        // A selection typed over with a bracket or quote is wrapped, and stays
        // selected inside the pair, so a second one wraps it again.
        let wraps = caret.has_selection()
            && prefs.auto.pairs
            && matches!(op, EditOp::Insert(s) if single_char(s).and_then(closer_of).is_some());
        let Some((built, cursor)) =
            build_edits(doc, folds, &caret, op, &EditPrefs { left_at: after.last().filter(|_| !is_kept).map(|caret| caret.cursor), ..prefs.clone() })
        else {
            // Nothing to do at this caret — the others still act.
            after.extend(held);
            continue;
        };
        // An edit may be before carets already dealt with: a line pasted above
        // the one they share, or its indentation.
        let is_above = matches!(op, EditOp::PasteCopied { copied, .. } if copied.lines) && !caret.has_selection();
        for edit in &built {
            let (removed, grown) = (edit.removed.chars().count(), edit.inserted.chars().count());
            let follow = |pos: usize| match pos > edit.start || (is_above && pos == edit.start) {
                true => (pos + grown).saturating_sub(removed).max(edit.start),
                false => pos,
            };
            for prev in after.iter_mut().rev().take_while(|prev| prev.range().1 >= edit.start) {
                *prev = Caret { anchor: follow(prev.anchor), cursor: follow(prev.cursor), ..*prev };
            }
        }
        if reaches && let Some(edit) = built.first() {
            reached = edit.start.saturating_add_signed(-delta) + edit.removed.chars().count();
            before = delta;
        }
        is_kept = keeps;
        if keeps {
            let moves = matches!(op, EditOp::MoveLines { .. } | EditOp::DuplicateLines);
            let follow = |pos: usize| match moves {
                true => (pos + cursor).saturating_sub(caret.cursor),
                false => built
                    .iter()
                    .map(|e| caret_shift(pos, e.start, e.removed.chars().count(), e.inserted.chars().count()))
                    .fold(pos, usize::saturating_add_signed),
            };
            after.extend(held.map(|c| Caret { anchor: follow(c.anchor), cursor: follow(c.cursor), goal_col: None, ..c }));
        }
        delta += built
            .iter()
            .map(|e| e.inserted.chars().count() as isize - e.removed.chars().count() as isize)
            .sum::<isize>();
        doc.apply_edits(&built);
        // Recasing does not move text around, so the selection survives it —
        // otherwise a Title Case over six carets would leave six bare carets
        // and nothing to press lowercase on next. A transform is the same
        // gesture: what it wrote stays selected, so the decode that undoes an
        // encode has something to act on. Rotated selections stay to go round again.
        let next = match (op, built.first()) {
            (op, Some(edit))
                if caret.has_selection() && (rotate || matches!(op, EditOp::Case(_) | EditOp::Transform(_))) =>
            {
                Caret {
                    anchor: edit.start,
                    cursor: edit.start + edit.inserted.chars().count(),
                    goal_col: None,
                    primary: caret.primary,
                }
            }
            _ if wraps => {
                let (start, end) = caret.range();
                let (anchor, cursor) = match caret.cursor >= caret.anchor {
                    true => (start + 1, end + 1),
                    false => (end + 1, start + 1),
                };
                Caret { anchor, cursor, goal_col: None, primary: caret.primary }
            }
            // What was selected is in another order now, so all of it is.
            (EditOp::SortLines, Some(edit)) if caret.has_selection() => {
                Caret { anchor: edit.start, cursor, goal_col: None, primary: caret.primary }
            }
            _ => Caret {
                cursor,
                anchor: cursor,
                goal_col: None,
                primary: caret.primary,
            },
        };
        // A wrap leaves a caret on each of the two names, so what is typed
        // next renames the pair. Built closer first, then opener.
        if let (EditOp::WrapInTag(tag), [close, open]) = (asked, built.as_slice()) {
            let name = tag_name(tag).chars().count();
            let at = close.start + open.inserted.chars().count() + 2;
            after.push(Caret { anchor: open.start + 1, cursor: open.start + 1 + name, goal_col: None, primary: caret.primary });
            after.push(Caret { anchor: at, cursor: at + name, goal_col: None, primary: false });
        } else if !keeps {
            after.push(next);
        }
        edits.extend(built);
    }

    // No text changed. The carets may still have moved — sliding a line past
    // an identical one is a move with nothing to splice — so the answer is
    // "nothing happened" only when they did not.
    if edits.is_empty() && after == carets {
        return None;
    }
    let len = doc.len_chars();
    Some((edits, after.iter().map(|c| c.clamped(len)).collect()))
}

/// A pointed-at selection, either on its own or as one more caret beside the
/// ones already there. Which of the two is a *binding*, not a rule: the same
/// command with `"args": { "add": true }` is what makes ctrl+double-click pick
/// up a second word instead of replacing the first.
fn added(view: &EditorView, add: bool, caret: Caret) -> Vec<Caret> {
    if !add {
        return vec![caret];
    }
    let mut carets: Vec<Caret> = view.carets().iter().map(|c| Caret { primary: false, ..*c }).collect();
    carets.push(caret);
    carets
}

/// The name a tag is closed with: `div class="a"` is closed by `div`.
fn tag_name(tag: &str) -> &str {
    tag.split_whitespace().next().unwrap_or_default()
}

/// Whether an operation rewrites whole lines *for this caret*, rather than
/// acting at the caret itself.
///
/// Per caret, not per operation, because Indent is both: a selection spanning
/// lines shifts them, and anything else types a tab stop where the caret is. A
/// view holding one multi-line selection and four bare carets has to do both
/// things at once, so the question is asked of each caret separately.
fn line_scoped(op: &EditOp, doc: &Document, caret: &Caret) -> bool {
    match op {
        EditOp::Outdent
        | EditOp::ToggleComment
        | EditOp::ToggleBlockComment
        | EditOp::DuplicateLines
        | EditOp::DeleteLines
        | EditOp::MoveLines { .. }
        | EditOp::SortLines
        | EditOp::SwapQuotes
        | EditOp::JoinLines
        | EditOp::Transpose(Transpose::Lines) => true,
        EditOp::Indent => shifts_lines(doc, caret),
        _ => false,
    }
}

/// Whether Tab moves the lines of what is selected rather than taking its place:
/// where it reaches several, or is all there is on one.
fn shifts_lines(doc: &Document, caret: &Caret) -> bool {
    let len = doc.len_chars();
    let (start, end) = (caret.range().0.min(len), caret.range().1.min(len));
    let line = doc.text.char_to_line(start);
    line != doc.text.char_to_line(end) || start < end && doc.line_range(line) == (start, end)
}

/// Fuse line-scoped carets that share a line into one caret spanning the block
/// they cover, so a per-line operation runs once per line rather than once per
/// caret. With `adjacent`, blocks that merely neighbour each other fuse too.
///
/// Carets the operation is *not* line-scoped for pass through untouched: two
/// bare carets on one line each type their own tab, and fusing them would turn
/// the text between them into a selection nobody made.
///
/// Each comes with which of `carets` it was made of.
fn line_blocks(
    doc: &Document,
    folds: &fold::Folds,
    carets: &[Caret],
    op: &EditOp,
    adjacent: bool,
    scan: usize,
) -> Vec<(Caret, std::ops::Range<usize>)> {
    let len = doc.len_chars();
    let line_of = |pos: usize| doc.text.char_to_line(pos.min(len));
    let last_of = |(start, end): (usize, usize)| last_line_of(&doc.text, start.min(len), end.min(len));
    let reach = usize::from(adjacent);
    let mut out: Vec<(Caret, std::ops::Range<usize>)> = Vec::with_capacity(carets.len());
    let mut fusable = false;
    for (index, caret) in carets.iter().enumerate() {
        if !line_scoped(op, doc, caret) {
            out.push((*caret, index..index + 1));
            fusable = false;
            continue;
        }
        let (start, end) = caret.range();
        // Through any fold the block ends in. A whole-line operation is about
        // what is on the screen — one row for one folded block — so moving,
        // duplicating or deleting a folded function takes the function, not the
        // line its name is on with the body left orphaned behind it.
        // To the *end of* the last hidden line, not the start of the one after
        // it: a block here is the lines its caret's range touches, so a range
        // ending where the next line begins would take that line too.
        let end = match folds.fold_at(last_of((start, end))) {
            Some(last) => doc.line_range(last).1,
            None => end,
        };
        // And out to the comment a caret is standing inside, before the carets
        // are fused rather than after: two carets in one comment are then two
        // carets in one block, which is the thing this function is for. Done
        // per caret in the toggle itself, they would each rewrite the same
        // lines and the second would edit what the first had already changed.
        let (start, end) = match enclosing_comment(doc, op, start, end, scan) {
            Some(range) => range,
            None => (start, end),
        };
        match out.last_mut() {
            Some((prev, held)) if fusable && last_of(prev.range()) + reach >= line_of(start) => {
                held.end = index + 1;
                // Past the end of the last line of the two, so that the line of
                // a caret standing at its start is one of the block's.
                let last = last_of(prev.range()).max(last_of((start, end)));
                prev.anchor = prev.range().0;
                prev.cursor = if last + 1 < doc.text.len_lines() { doc.text.line_to_char(last + 1) } else { len };
                prev.primary |= caret.primary;
            }
            _ => {
                let block = Caret { anchor: start, cursor: end, goal_col: None, primary: caret.primary };
                out.push((block, index..index + 1));
            }
        }
        fusable = true;
    }
    out
}

/// The last line a range takes: a selection that ends where a line starts has
/// only reached that line.
fn last_line_of(text: &Rope, start: usize, end: usize) -> usize {
    let line = text.char_to_line(end);
    match end > start && text.line_to_char(line) == end {
        true => line - 1,
        false => line,
    }
}

/// The closer of a bracket or quote that pairs as it is typed.
fn closer_of(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' | '\'' | '`' => Some(open),
        _ => None,
    }
}

fn opener_of(close: char) -> Option<char> {
    ['(', '[', '{'].into_iter().find(|open| closer_of(*open) == Some(close))
}

/// What a view of composed text is drawn with: nothing to point at in one, and
/// no room to spare.
fn composed_prefs(wrap: bool) -> crate::user::session::ViewPrefs {
    crate::user::session::ViewPrefs { word_wrap: Some(wrap), minimap: Some(false), ..Default::default() }
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    chars.next().filter(|_| chars.next().is_none())
}

/// Whether a string in quote `c` is open at `at`: an odd number of unescaped
/// ones before it on its line.
fn quote_open_before(text: &Rope, at: usize, c: char) -> bool {
    // A line of a hundred thousand characters is not one anybody pairs quotes
    // in, and it is read again for every caret on it.
    const LOOKED_BACK: usize = 10_000;
    let line_start = text.line_to_char(text.char_to_line(at)).max(at.saturating_sub(LOOKED_BACK));
    let mut open = false;
    let mut escaped = false;
    for ch in text.slice(line_start..at).chars() {
        if ch == c && !escaped {
            open = !open;
        }
        escaped = ch == '\\' && !escaped;
    }
    open
}

/// What typing `typed` over `start..end` does when brackets and quotes pair:
/// wrap a selection, step over the closer already there, or write the pair.
/// `None` is an ordinary keystroke.
///
/// Read off the text, as `auto_close_tags` is: a quote is inside a string when
/// an odd number of unescaped ones stand before it on its line.
fn pair_on_type(text: &Rope, start: usize, end: usize, typed: &str, place: brackets::Places<'_>) -> Option<(Vec<Edit>, usize)> {
    let c = single_char(typed)?;
    let len = text.len_chars();
    let insert = |at: usize, what: String| Edit { start: at, removed: String::new(), inserted: what };
    if end > start {
        let close = closer_of(c)?;
        // Bottom-up, so the opener's offset is still true when it lands.
        return Some((vec![insert(end, close.to_string()), insert(start, c.to_string())], end + 1));
    }
    let next = (start < len).then(|| text.char(start));
    let prev = (start > 0).then(|| text.char(start - 1));
    let quote = matches!(c, '"' | '\'' | '`');
    if !quote && matches!(c, ')' | ']' | '}') && next == Some(c) {
        return Some((Vec::new(), start + 1));
    }
    let close = closer_of(c)?;
    if quote {
        if quote_open_before(text, start, c) {
            return (next == Some(c)).then_some((Vec::new(), start + 1));
        }
        // After a word it is an apostrophe; after `<` or `&` a lifetime.
        if prev.is_some_and(|p| p.is_alphanumeric() || p == '_' || matches!(p, '"' | '\'' | '`') || (c == '\'' && matches!(p, '<' | '&'))) {
            return None;
        }
    }
    // A closer with no opener is what this one was missing.
    if !quote && next == Some(close) && brackets::opener_before(text, start, (c, close), DEDENT_SCAN, place).is_none() {
        return None;
    }
    let free = next.is_none_or(|n| n.is_whitespace() || matches!(n, ')' | ']' | '}' | '>' | ';' | ',' | ':'));
    free.then(|| (vec![insert(start, format!("{c}{close}"))], start + 1))
}

/// Build the edits one caret's worth of an operation needs, plus where that
/// caret ends up. Multi-line edits are emitted bottom-up so earlier offsets
/// stay valid as they are applied.
fn build_edits(
    doc: &Document,
    folds: &fold::Folds,
    caret: &Caret,
    op: &EditOp,
    prefs: &EditPrefs<'_>,
) -> Option<(Vec<Edit>, usize)> {
    let EditPrefs { tab_width, indent_tabs, separators, tags, auto, rules, left_at, open_tags } = prefs;
    let (tab_width, indent_tabs, separators, tags, auto) =
        (*tab_width, *indent_tabs, *separators, *tags, *auto);
    let text = &doc.text;
    let len = text.len_chars();
    let (sel_start, sel_end) = caret.range();
    let sel_start = sel_start.min(len);
    let sel_end = sel_end.min(len);
    let has_sel = sel_end > sel_start;
    let cursor_before = caret.cursor.min(len);

    let slice = |a: usize, b: usize| -> String { text.slice(a..b).to_string() };

    let (edits, cursor_after): (Vec<Edit>, usize) = match op {
        EditOp::Insert(s) | EditOp::Paste(s) => {
            // Closing a tag the moment it is opened: typing the `>` of
            // `<div class="a"` writes `</div>` after it and leaves the caret
            // between the two, which is where the next thing goes.
            //
            // Typed, not pasted — a paste already carries whatever it carries —
            // and only when the caret is a caret rather than a selection being
            // replaced.
            let typed = tags.close && matches!(op, EditOp::Insert(_)) && !has_sel;
            let closing = (typed && s == ">")
                .then(|| open_tag_before(text, sel_start))
                .flatten();
            if let Some(name) = closing {
                let inserted = format!(">{}{}{}", "</", name, ">");
                let after = sel_start + 1;
                return Some((
                    vec![Edit {
                        start: sel_start,
                        removed: String::new(),
                        inserted,
                    }],
                    after,
                ));
            }
            // The other half of the same bargain: `</` is a question — which
            // tag is still open here — and the answer is written in full
            // rather than typed out again. Asked from the `<`, so the two
            // characters being finished are not themselves read as a tag.
            let finishing = (typed && s == "/" && sel_start > 0 && text.char(sel_start - 1) == '<')
                .then(|| unclosed_tag_before(text, sel_start - 1, tags.scan, &mut open_tags.borrow_mut(), &|at| doc.place_of(at)))
                .flatten();
            if let Some(name) = finishing {
                let inserted = format!("/{name}>");
                let after = sel_start + inserted.chars().count();
                return Some((
                    vec![Edit {
                        start: sel_start,
                        removed: String::new(),
                        inserted,
                    }],
                    after,
                ));
            }
            if auto.pairs
                && matches!(op, EditOp::Insert(_))
                && let Some(paired) = pair_on_type(text, sel_start, sel_end, s, &|at| doc.place_of(at))
            {
                return Some(paired);
            }
            let edit = Edit {
                start: sel_start,
                removed: slice(sel_start, sel_end),
                inserted: s.clone(),
            };
            let after = sel_start + s.chars().count();
            // The `}` that has just been typed belongs one step out, and so do
            // a `case`, a `default:` and a `public:` — `decreaseIndentPattern`
            // is the language saying which. Typed, not pasted, and not over a
            // selection: a paste carries its own indentation and replacing a
            // selection is not somebody starting a line.
            let reindent = (auto.dedent
                && matches!(op, EditOp::Insert(_))
                && !has_sel
                && !s.contains('\n'))
                .then(|| dedent_on_type(doc, rules.as_deref()?, sel_start, s, tab_width, indent_tabs))
                .flatten();
            match reindent {
                // The character first and the indent second: edits are applied
                // in the order they are given and the indent is at the lower
                // offset, so putting it last is what keeps the first one's
                // offset true. They cannot overlap — the indent this replaces
                // ends exactly where the line's first non-blank character is,
                // which is at or before what was typed.
                Some((indent, shift)) => (
                    vec![edit, indent],
                    (after as isize + shift).max(0) as usize,
                ),
                None => (vec![edit], after),
            }
        }

        EditOp::PasteIndented(block) => {
            // Where the block is landing: this line's own indentation, which
            // is what the caret is sitting in front of, and one step of the
            // file's — the same two the Return key works from.
            let line = line_indent(doc, doc.text.char_to_line(sel_start));
            let step = match indent_tabs {
                true => "\t".to_string(),
                false => " ".repeat(tab_width),
            };
            // No rules, no opinion: the text goes in exactly as it was copied,
            // which is what a plain paste does and what a language with no
            // `.tmPreferences` gets in Sublime too.
            let inserted = match rules.as_deref().filter(|_| auto.reindent_paste) {
                Some(rules) => rules.reindent(block, &line, &step),
                None => block.clone(),
            };
            let after = sel_start + inserted.chars().count();
            (
                vec![Edit {
                    start: sel_start,
                    removed: slice(sel_start, sel_end),
                    inserted,
                }],
                after,
            )
        }

        EditOp::PasteCopied { copied, indented } => {
            let text = copied.text();
            // Over a selection it is the text that takes its place.
            if !copied.lines || has_sel {
                let op = if *indented { EditOp::PasteIndented(text) } else { EditOp::Paste(text) };
                return build_edits(doc, folds, caret, &op, prefs);
            }
            let line = doc.text.char_to_line(cursor_before);
            let inserted = match rules.as_deref().filter(|_| *indented && auto.reindent_paste) {
                Some(rules) => {
                    let indent = line_indent(doc, line);
                    let step = if indent_tabs { "\t".to_string() } else { " ".repeat(tab_width) };
                    rules.reindent(&format!("{indent}{}", text.trim_start_matches([' ', '\t'])), &indent, &step)
                }
                None => text,
            };
            let after = cursor_before + inserted.chars().count();
            (vec![Edit { start: doc.text.line_to_char(line), removed: String::new(), inserted }], after)
        }

        EditOp::DeleteSelection => {
            if !has_sel {
                return None;
            }
            (
                vec![Edit {
                    start: sel_start,
                    removed: slice(sel_start, sel_end),
                    inserted: String::new(),
                }],
                sel_start,
            )
        }

        EditOp::Backspace => {
            if has_sel {
                (
                    vec![Edit {
                        start: sel_start,
                        removed: slice(sel_start, sel_end),
                        inserted: String::new(),
                    }],
                    sel_start,
                )
            } else {
                if cursor_before == 0 {
                    return None;
                }
                // Between an empty pair: both go, the way they came.
                let open = text.char(cursor_before - 1);
                if auto.pairs
                    && cursor_before < len
                    && closer_of(open) == Some(text.char(cursor_before))
                    && (open != text.char(cursor_before) || !quote_open_before(text, cursor_before - 1, open))
                {
                    let start = cursor_before - 1;
                    return Some((
                        vec![Edit {
                            start,
                            removed: slice(start, cursor_before + 1),
                            inserted: String::new(),
                        }],
                        start,
                    ));
                }
                // Unindent by a whole tab stop when only spaces precede.
                let line = text.char_to_line(cursor_before);
                let line_start = text.line_to_char(line);
                let col = cursor_before - line_start;
                let only_spaces = col > 0
                    && text
                        .slice(line_start..cursor_before)
                        .chars()
                        .all(|c| c == ' ');
                let back = if only_spaces && col.is_multiple_of(tab_width) {
                    tab_width
                } else {
                    // A whole grapheme, which keeps a CRLF pair together too.
                    cursor_before - grapheme_step(text, cursor_before, false)
                };
                let start = cursor_before - back.min(cursor_before);
                (
                    vec![Edit {
                        start,
                        removed: slice(start, cursor_before),
                        inserted: String::new(),
                    }],
                    start,
                )
            }
        }

        EditOp::Delete => {
            if has_sel {
                (
                    vec![Edit {
                        start: sel_start,
                        removed: slice(sel_start, sel_end),
                        inserted: String::new(),
                    }],
                    sel_start,
                )
            } else {
                if cursor_before >= len {
                    return None;
                }
                let end = grapheme_step(text, cursor_before, true);
                (
                    vec![Edit {
                        start: cursor_before,
                        removed: slice(cursor_before, end),
                        inserted: String::new(),
                    }],
                    cursor_before,
                )
            }
        }

        EditOp::DeleteWord { .. } | EditOp::DeleteToLine { .. } => {
            let (start, end) = if has_sel {
                (sel_start, sel_end)
            } else {
                let line = text.char_to_line(cursor_before);
                match op {
                    EditOp::DeleteWord { forward: false, part: true } => (part_left(text, cursor_before, separators), cursor_before),
                    EditOp::DeleteWord { forward: true, part: true } => (cursor_before, part_end(text, cursor_before, separators)),
                    EditOp::DeleteWord { forward: false, .. } => (word_left(text, cursor_before, separators), cursor_before),
                    EditOp::DeleteWord { forward: true, .. } => (cursor_before, word_end(text, cursor_before, separators)),
                    EditOp::DeleteToLine { end: false } => (text.line_to_char(line), cursor_before),
                    _ => (cursor_before, doc.line_range(line).1.max(cursor_before)),
                }
            };
            if start == end {
                return None;
            }
            (
                vec![Edit {
                    start,
                    removed: slice(start, end),
                    inserted: String::new(),
                }],
                start,
            )
        }

        EditOp::Newline => {
            let line = text.char_to_line(sel_start);
            let (line_start, line_end) = doc.line_range(line);
            // Only what is left of the caret: the rest goes down with the line.
            let written = left_at.filter(|at| (line_start..sel_start).contains(at)).unwrap_or(sel_start);
            let mut indent: String = line_indent(doc, line).chars().take(written - line_start).collect();
            let step = match indent_tabs {
                true => "\t".to_string(),
                false => " ".repeat(tab_width),
            };
            // What the language says about indentation, out of its own
            // `.tmPreferences` — a C `{` at the end of a line opens a block and
            // a Python `:` does, and neither of them is anything this editor
            // knows by itself. `None` is the answer for a language that ships no
            // indentation rules, and for the frames before the first colours
            // arrive: then the new line starts where this one starts, which is
            // what the editor has always done and what a plain text file wants.
            // `auto.indent` is the switch over the lot of it: off, the new line
            // starts where this one starts, which is what a file with no rules
            // gets anyway — so turning it off in one language is that language
            // reading like plain text, not like a special case.
            // Two questions of the same rules, and they are not gated the
            // same way: what this language indents like is the switch's to
            // take away, and what *kind of file* this is is not an opinion
            // anybody can turn off.
            let language = rules.as_deref();
            //
            // Nor of a line nobody wrote by hand: what is read of one is read
            // again for every caret in it.
            const READ: usize = 4 * 1024;
            let is_long = |(start, end): (usize, usize)| end - start > READ;
            let rules = language.filter(|_| auto.indent && !is_long((line_start, line_end)));
            // Asked about the part of the line the caret leaves behind, not the
            // whole line: pressing Return in the middle of `{ x }` opens a block
            // if the `{` is above the caret and does not if it is below it.
            let before: String = text.slice(line_start..sel_start).chars().take(READ).collect();
            // Of a long one no more than how it starts is asked.
            let most = if is_long((line_start, line_end)) { 256 } else { READ };
            let trailing: String = text.slice(sel_end..line_end.max(sel_end)).chars().take(most).collect();
            // What is empty or not closed is said of all of it.
            let is_whole = sel_start - line_start <= READ;
            // Under a comment whose lines start with a star, level with its opener.
            let body = before.trim();
            if rules.is_some() && body.starts_with('*') && indent.ends_with(' ')
                && doc.comments_on(line).pair().is_some_and(|(_, close)| body.ends_with(close))
            {
                indent.pop();
            }
            // The next key of a YAML item goes under its first.
            if auto.indent
                && doc.language == Language::Yaml
                && let Some(width) = comment::yaml_item(&before)
            {
                indent.extend(std::iter::repeat_n(' ', width));
            }
            // And about the line above, which is what says whether this line's
            // indent was hung on it by a braceless `if` — one line, and only
            // when there is one, so this is a lookup and not a walk.
            let above = line.checked_sub(1).filter(|_| rules.is_some()).map(|above| (above, doc.line_range(above))).filter(|(_, range)| !is_long(*range));
            let above = above.map(|(above, (start, end))| {
                let text: String = doc.text.slice(start..end).chars().collect();
                (text, line_indent(doc, above))
            });
            let deeper = rules.and_then(|rules| {
                rules.indent_after(&crate::syntax::Indenting {
                    line: &before,
                    indent: &indent,
                    above: above.as_ref().map(|(t, i)| (t.as_str(), i.as_str())),
                    step: &step,
                })
            });

            // Between a bracket and its own closer there is a block to open, also
            // where the language says nothing of that bracket.
            let between = rules.is_some_and(|rules| !rules.text_scope && !rules.is_unindented(&before))
                && before.trim_end().chars().next_back().is_some_and(|open| {
                    let named = open == '{' || auto.brackets && matches!(open, '(' | '[');
                    named && closer_of(open).is_some_and(|close| trailing.trim_start().starts_with(close))
                });
            let deeper = deeper.or_else(|| between.then(|| format!("{indent}{step}")));

            // A list item carries its marker down — a bullet, the next number,
            // a quote, an unticked box — and in prose it beats what the
            // language would have said about the indent. A `.md` file answers
            // through HTML's patterns, which know about tags and braces and
            // nothing about lists: `- foo {` is an item, not a block opening.
            //
            // **In prose only**, which is the whole of the judgement here. A
            // `-` at the front of a line is an item in Markdown and is a minus
            // sign, a flag or a sequence entry in code — and YAML is the one
            // that looks most like a list and is least like one, since the line
            // after `- name: foo` is `  image: bar` and never another `- `.
            // See [`crate::syntax::SyntaxRules::text_scope`], and note that it
            // is the *file's* answer: a list in a comment in a C file is not
            // reached by this, because what the caret is inside is a question
            // only the parser can answer and it answers a frame late.
            //
            // Read out of the line rather than out of the syntax, because
            // nothing in a `.sublime-syntax` says what a list is — see
            // [`list::marker`].
            let prose = language.is_none_or(|language| language.text_scope);
            let item = (auto.lists && prose).then(|| list::marker(&before)).flatten();
            // An item with nothing in it ends the list: the marker comes off
            // and the caret stays on the line it was already on. Only when
            // there is nothing after the caret either — a marker with text
            // below the caret is a line being split, not a list being finished.
            if item.as_ref().is_some_and(|item| item.empty && is_whole && trailing.is_empty()) {
                // `before` is the whole of the line up to the caret, and an
                // empty item is nothing but its indent and its marker: taking
                // it back to `line_start` takes exactly those.
                return Some((
                    vec![Edit {
                        start: line_start,
                        removed: before,
                        inserted: String::new(),
                    }],
                    line_start,
                ));
            }

            // The line after one of a comment, where it is all comment. Off the
            // colours where they reach: the text of a string may look like one.
            let is_code = doc.place_of(line_start + indent.chars().count()) == Some(brackets::Place::Code);
            let commented = item.is_none() && auto.comments && !is_code;
            let comments = commented.then(|| doc.comments_on(line));
            let line_comment = comments.as_deref().and_then(|comments| comment::line_marker(&before, comments));
            // One with nothing in it is the end of the comment, and its place
            // is where the code goes on.
            if let Some(marker) = line_comment.as_ref().filter(|marker| marker.empty && is_whole && trailing.is_empty()) {
                let start = line_start + marker.indent.chars().count();
                return Some((vec![Edit { start, removed: marker.text.clone(), inserted: String::new() }], start));
            }
            let star = comments.as_deref().filter(|_| is_whole).and_then(|comments| comment::star(doc, line, &before, comments));
            let goes_on = line_comment.map(|marker| marker.indent + &marker.next).or_else(|| star.clone());
            // The blanks the line was split at are the marker's to have.
            let sel_end = match goes_on.is_some() {
                true => sel_end + trailing.chars().take_while(|c| matches!(c, ' ' | '\t')).count(),
                false => sel_end,
            };

            // The file's own terminator, not `\n`: a CRLF file typed into
            // otherwise grows lines that end differently from the ones above
            // them, and comes out of a save as a whole-file diff.
            let ending = doc.line_ending.as_str();
            // One that would be half of a break beside it is no line at all.
            let ending = match ending {
                "\r" if sel_end < len && text.char(sel_end) == '\n' => "\n",
                "\n" if sel_start > 0 && text.char(sel_start - 1) == '\r' => "\r",
                ending => ending,
            };
            let mut inserted = String::from(ending);
            match &item {
                Some(item) => {
                    inserted.push_str(&item.indent);
                    inserted.push_str(&item.next);
                }
                None => inserted.push_str(goes_on.as_deref().or(deeper.as_deref()).unwrap_or(&indent)),
            }
            let cursor = sel_start + inserted.chars().count();
            // What closes the comment goes under the stars.
            if let Some(star) = &star
                && let Some((_, close)) = comments.as_deref().and_then(crate::syntax::Comments::pair)
                && trailing.trim_start().starts_with(close)
            {
                inserted.push_str(ending);
                inserted.extend(star.chars().take_while(|c| c.is_whitespace()));
            }
            // A block opened above the caret and closed below it — Return
            // pressed between `{` and `}` — gets the closing brace a line of its
            // own, back at the indent of the line that opened it. The caret
            // stays on the empty line between them, which is the whole point.
            //
            // Only when the new line went *deeper*: `indent_after` also answers
            // with a shallower indent, for the line after a braceless `if`, and
            // there is no body being opened there to give a closing brace a line
            // of its own.
            // Never when a marker took the line: nothing went deeper, so there
            // is no body being opened for a closing token to sit under.
            let opened = auto.close_blocks
                && item.is_none()
                && goes_on.is_none()
                && deeper
                    .as_deref()
                    .is_some_and(|new| new.chars().count() > indent.chars().count());
            if opened && (between || rules.is_some_and(|rules| rules.closes_block(trailing.trim_start()))) {
                inserted.push_str(doc.line_ending.as_str());
                inserted.push_str(&indent);
            }
            (
                vec![Edit {
                    start: sel_start,
                    removed: slice(sel_start, sel_end),
                    inserted,
                }],
                cursor,
            )
        }

        EditOp::Indent => {
            let first = text.char_to_line(sel_start);
            let last = last_line_of(text, sel_start, sel_end);
            if !shifts_lines(doc, caret) {
                // Tab to the next tab stop — or one tab, in a file that
                // indents with tabs.
                let line_start = text.line_to_char(first);
                let inserted = if indent_tabs {
                    "\t".to_string()
                } else {
                    // The caret before went to a tab stop, which is where to count from.
                    let col = match left_at.filter(|at| (line_start..=sel_start).contains(at)) {
                        Some(stop) => crate::tabs::editor::columns_from(doc, tab_width, first, stop - line_start, sel_start - line_start),
                        None => crate::tabs::editor::column_at(doc, tab_width, first, sel_start - line_start),
                    };
                    " ".repeat(tab_width - (col % tab_width))
                };
                let n = inserted.chars().count();
                (
                    vec![Edit {
                        start: sel_start,
                        removed: slice(sel_start, sel_end),
                        inserted,
                    }],
                    sel_start + n,
                )
            } else {
                let pad = if indent_tabs {
                    "\t".to_string()
                } else {
                    " ".repeat(tab_width)
                };
                let mut edits = Vec::new();
                for line in (first..=last).rev() {
                    let (start, end) = doc.line_range(line);
                    if start == end && line == last {
                        continue;
                    }
                    edits.push(Edit {
                        start,
                        removed: String::new(),
                        inserted: pad.clone(),
                    });
                }
                if edits.is_empty() {
                    return None;
                }
                (edits, cursor_before + tab_width)
            }
        }

        EditOp::Outdent => {
            let first = text.char_to_line(sel_start);
            let last = last_line_of(text, sel_start, sel_end);
            let mut edits = Vec::new();
            let mut removed_at_cursor = 0;
            for line in (first..=last).rev() {
                let (start, end) = doc.line_range(line);
                // What reaches the first tab stop: spaces, and a tab that ends
                // the level, by itself or after some of them.
                let blanks = text.slice(start..end).chars().take(tab_width).take_while(|c| *c == ' ').count();
                let ends_in_tab = blanks < tab_width && text.get_char(start + blanks) == Some('\t');
                let n = blanks + usize::from(ends_in_tab);
                if n == 0 {
                    continue;
                }
                if line == text.char_to_line(cursor_before) {
                    removed_at_cursor = n;
                }
                edits.push(Edit {
                    start,
                    removed: slice(start, start + n),
                    inserted: String::new(),
                });
            }
            if edits.is_empty() {
                return None;
            }
            (edits, cursor_before.saturating_sub(removed_at_cursor))
        }

        EditOp::Case(case) => {
            // With no selection the word under the caret is what you meant —
            // recasing an empty range would be a no-op nobody asked for.
            let (start, end) = if has_sel {
                (sel_start, sel_end)
            } else {
                word_at(text, cursor_before, separators)
            };
            if end <= start {
                return None;
            }
            let removed = slice(start, end);
            let inserted = recase(&removed, *case);
            if inserted == removed {
                return None;
            }
            // The caret ends where it was: recasing does not move text around.
            let after = cursor_before.min(start + inserted.chars().count());
            (
                vec![Edit {
                    start,
                    removed,
                    inserted,
                }],
                after,
            )
        }

        EditOp::Transform(what) => {
            // Same reach as recasing: the selection, or the word under the
            // caret. Encoding an empty range would be a no-op, and a digest of
            // one would quietly write the hash of "" over nothing.
            let (start, end) = if has_sel {
                (sel_start, sel_end)
            } else {
                word_at(text, cursor_before, separators)
            };
            if end <= start {
                return None;
            }
            let removed = slice(start, end);
            // `None` is "this text is not that encoding" — a base64 decode of
            // prose. Nothing is written, and the other carets still act.
            let inserted = codec::transform(&removed, *what)?;
            if inserted == removed {
                return None;
            }
            // The text is replaced in place, so the caret stays where it was —
            // clamped, because a decode is usually shorter than what it read.
            let after = cursor_before.min(start + inserted.chars().count());
            (
                vec![Edit {
                    start,
                    removed,
                    inserted,
                }],
                after,
            )
        }

        // The lines the selection touches, terminator included — the block the
        // three whole-line operations below rewrite.
        EditOp::DuplicateLines | EditOp::DeleteLines | EditOp::MoveLines { .. } => {
            let first = text.char_to_line(sel_start);
            let last = last_line_of(text, sel_start, sel_end);
            // A line's span *with* its terminator: `line_range` trims it, and
            // whole-line work needs it to keep the line count right.
            let full = |line: usize| -> (usize, usize) {
                let start = text.line_to_char(line);
                let end = if line + 1 < text.len_lines() {
                    text.line_to_char(line + 1)
                } else {
                    len
                };
                (start, end)
            };
            let (start, _) = full(first);
            let (_, end) = full(last);
            let body = slice(start, end);

            match op {
                EditOp::DuplicateLines => {
                    // The last line of a file may have no terminator; the copy
                    // needs one anyway, or the two lines would run together.
                    let (core, term) = split_terminator(&body);
                    let inserted = if term.is_empty() {
                        format!("{}{core}", doc.line_ending.as_str())
                    } else {
                        body.clone()
                    };
                    let shift = inserted.chars().count();
                    (
                        vec![Edit {
                            start: end,
                            removed: String::new(),
                            inserted,
                        }],
                        cursor_before + shift,
                    )
                }

                EditOp::DeleteLines => {
                    // Deleting the last lines of a file takes the terminator
                    // *before* them, so what is left does not gain a blank one.
                    let start = if end == len && start > 0 {
                        doc.line_range(first.saturating_sub(1)).1
                    } else {
                        start
                    };
                    if end == start {
                        return None;
                    }
                    (
                        vec![Edit {
                            start,
                            removed: slice(start, end),
                            inserted: String::new(),
                        }],
                        start,
                    )
                }

                // Past a neighbour as the screen has it: a folded block is one row.
                EditOp::MoveLines { down: true } => {
                    if last + 1 >= text.len_lines() || end >= len {
                        return None;
                    }
                    let (_, next_end) = full(folds.fold_at(last + 1).unwrap_or(last + 1));
                    let (edits, shift) = swapped(&body, &slice(end, next_end), start, true);
                    (edits, cursor_before + shift)
                }

                EditOp::MoveLines { down: false } => {
                    if first == 0 {
                        return None;
                    }
                    let (above, _) = full(folds.to_doc(folds.to_visible(first - 1)));
                    let (edits, _) = swapped(&slice(above, start), &body, above, false);
                    (edits, cursor_before - (start - above))
                }

                _ => unreachable!(),
            }
        }

        EditOp::ConvertIndent { tabs } => {
            // The whole file, because indentation is the file's. One edit per
            // line that actually changes, so a file already written the asked
            // for way is no edit at all — and the lines that are already right
            // are not rewritten just to be rewritten.
            let mut edits = Vec::new();
            for line in 0..text.len_lines() {
                let (start, end) = doc.line_range(line);
                let lead = text
                    .slice(start..end)
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .count();
                if lead == 0 {
                    continue;
                }
                let removed = slice(start, start + lead);
                // What the indentation *is*, in columns, whichever mix of
                // tabs and spaces wrote it.
                let mut columns = 0usize;
                for ch in removed.chars() {
                    columns = if ch == '\t' {
                        columns + (tab_width - columns % tab_width)
                    } else {
                        columns + 1
                    };
                }
                let inserted = if *tabs {
                    let levels = columns / tab_width;
                    "\t".repeat(levels) + &" ".repeat(columns % tab_width)
                } else {
                    " ".repeat(columns)
                };
                if inserted == removed {
                    continue;
                }
                edits.push(Edit {
                    start,
                    removed,
                    inserted,
                });
            }
            if edits.is_empty() {
                return None;
            }
            // Bottom-up, so the offsets ahead of each edit are still good.
            edits.reverse();
            (edits, cursor_before)
        }

        EditOp::SortLines => {
            // Nothing selected sorts the file. Everything else here acts where
            // the caret is; this one is the exception, and it is the whole
            // point of the gesture — F9 on a file of names sorts the names.
            let (first, last) = if has_sel {
                (text.char_to_line(sel_start), last_line_of(text, sel_start, sel_end))
            } else {
                (0, text.len_lines().saturating_sub(1))
            };
            if last <= first {
                return None;
            }
            let start = text.line_to_char(first);
            let end = if last + 1 < text.len_lines() {
                text.line_to_char(last + 1)
            } else {
                len
            };
            let body = slice(start, end);
            let (core, term) = split_terminator(&body);
            // What the file uses, so a sorted block does not arrive with the
            // terminators of a different platform in the middle of it.
            let nl = doc.line_ending.as_str();
            let core = core.replace("\r\n", "\n").replace('\r', "\n");
            let mut lines: Vec<&str> = core.split('\n').collect();
            lines.sort_by_cached_key(|line| haystack::order(line));
            // Sorted, so the repeats are neighbours and one pass finds them.
            lines.dedup();
            let mut inserted = lines.join(nl);
            inserted.push_str(term);
            let removed = slice(start, end);
            if removed == inserted {
                return None;
            }
            let sorted = inserted.chars().count();
            (
                vec![Edit {
                    start,
                    removed,
                    inserted,
                }],
                match has_sel {
                    // Its last terminator only when that was selected as well.
                    true => start + sorted - if text.line_to_char(text.char_to_line(sel_end)) < sel_end { term.chars().count() } else { 0 },
                    // The caret's line may be anywhere now.
                    false => start,
                },
            )
        }

        EditOp::ToggleComment => {
            let first = text.char_to_line(sel_start);
            let last = last_line_of(text, sel_start, sel_end);
            let comments = comments_of(doc, first, last);
            // A language with no line comment at all — CSS, every XML dialect —
            // says so by shipping only a block one, and then a comment is a
            // wrap rather than a prefix.
            let Some(prefix) = comments.prefix() else {
                return block_comment(doc, caret, false);
            };

            // Uncomment only if every non-blank line is already commented.
            // Fixed-form Fortran's marker is a `C` in column one and is nothing
            // anywhere else; a Makefile wants its `#` at the margin rather than
            // inside the tab a recipe line starts with. Everywhere else the
            // marker follows the code, which is what a reader of the diff
            // expects. `TM_COMMENT_DISABLE_INDENT` is the language saying which.
            let column = |body: &str| match comments.line_at_margin {
                true => 0,
                false => body.chars().take_while(|c| c.is_whitespace()).count(),
            };

            // What these lines already are. The block pair is asked about too,
            // because a selection that is wrapped in the *other* style is
            // converted rather than commented twice — the same swap the block
            // toggle makes the other way.
            let block = comments.pair();
            let shape = comment_shape(doc, first, last, &comments, usize::MAX)?;
            if shape == CommentShape::Nothing {
                return begins_comment(op, doc, caret).then(|| begin_comment(doc, first, comments.line_at_margin, &format!("{prefix} "), ""));
            }

            let mut edits = Vec::new();
            let mut delta = 0isize;
            for line in (first..=last).rev() {
                let (start, end) = doc.line_range(line);
                let body: String = text.slice(start..end).chars().collect();
                if body.trim().is_empty() {
                    continue;
                }
                let indent = column(&body);
                let at = start + indent;
                // Every edit the caret is at or past moves it, not only the
                // one on its own line: a caret sitting on a blank line in the
                // middle of a commented selection is shifted by all the lines
                // above it, and a caret at column 0 of an indented line is
                // shifted by none — the marker goes in after it.
                let (removed, inserted) = match shape {
                    CommentShape::Lines => {
                        let rest: String = body.chars().skip(indent).collect();
                        let mut n = comments.marker_on(&rest)?;
                        if rest.chars().nth(n) == Some(' ') {
                            n += 1;
                        }
                        (slice(at, at + n), String::new())
                    }
                    // The wrapper off and the marker on, in one edit, so it is
                    // one step of undo for one thing the user asked for once.
                    // A comment that spans the lines goes the same way: its
                    // two ends come off the two lines that carry them, and
                    // every line takes the marker.
                    CommentShape::Block | CommentShape::Wrapped => {
                        let rest: String = body.chars().skip(indent).collect();
                        let rest = rest.trim_end().to_string();
                        let bare = match block {
                            Some((open, close)) => bare_of(&rest, open, close),
                            None => rest.clone(),
                        };
                        (rest, format!("{prefix} {bare}"))
                    }
                    CommentShape::Plain | CommentShape::Nothing => {
                        (String::new(), format!("{prefix} "))
                    }
                };
                if removed == inserted {
                    continue;
                }
                delta += caret_shift(
                    cursor_before,
                    at,
                    removed.chars().count(),
                    inserted.chars().count(),
                );
                edits.push(Edit {
                    start: at,
                    removed,
                    inserted,
                });
            }
            if edits.is_empty() {
                return None;
            }
            let after = (cursor_before as isize + delta).max(0) as usize;
            (edits, after)
        }

        EditOp::ToggleBlockComment => {
            // Only the language's own markers, and no fallback: there is no
            // table of block comments here to be wrong, and a language that has
            // none — Python, every shell — has nothing this command could mean.
            // It is the line comment's counterpart, not a second way to reach it.
            return block_comment(doc, caret, true);
        }

        EditOp::SwapQuotes => {
            // The lines this caret touches, bottom-up so the offsets above
            // stay valid as they are applied. Bounded by the selection, and a
            // line with nothing to swap is not an edit.
            let first = text.char_to_line(sel_start);
            let last = last_line_of(text, sel_start, sel_end);
            let mut edits = Vec::new();
            for line in (first..=last).rev() {
                let (start, end) = doc.line_range(line);
                let body = slice(start, end);
                let Some(swapped) = swapped_quotes(&body) else {
                    continue;
                };
                edits.push(Edit {
                    start,
                    removed: body,
                    inserted: swapped,
                });
            }
            if edits.is_empty() {
                return None;
            }
            // Where the caret ends up is where the text under it went: escapes
            // gained and lost move it, and it is not this command's business
            // to move it anywhere else.
            let after = document::map_position(cursor_before, &edits);
            (edits, after)
        }

        EditOp::Transpose(Transpose::Chars) => {
            // Several selections rotate, in the loop that walks the carets; one
            // has nothing to swap with.
            if has_sel {
                return None;
            }
            let (line_start, line_end) = doc.line_range(text.char_to_line(cursor_before));
            // At a line's end the two before the caret swap and it stays; elsewhere
            // it moves past both, so pressing again carries the character along.
            let (start, mid, end, after) = if cursor_before >= line_end {
                let mid = grapheme_step(text, cursor_before, false);
                (grapheme_step(text, mid, false), mid, cursor_before, cursor_before)
            } else {
                let end = grapheme_step(text, cursor_before, true).min(line_end);
                (grapheme_step(text, cursor_before, false), cursor_before, end, end)
            };
            if start < line_start || start >= mid || mid >= end {
                return None;
            }
            (
                vec![Edit {
                    start,
                    removed: slice(start, end),
                    inserted: slice(mid, end) + &slice(start, mid),
                }],
                after,
            )
        }

        EditOp::Transpose(Transpose::Words) => {
            // The word the caret is in, else the one before it, with the next one;
            // at a line's end the last two. Never past the line.
            let (line_start, line_end) = doc.line_range(text.char_to_line(cursor_before));
            let at = cursor_before.clamp(line_start, line_end);
            let word = |pos: usize| is_word_char(text.char(pos), separators);
            let before = |from: usize| {
                let mut back = from;
                while back > line_start && !word(back - 1) {
                    back -= 1;
                }
                (back > line_start).then(|| word_at(text, back, separators))
            };
            // At the start of a word it is the one before that swaps with it,
            // unless there is none.
            let here = match word_at(text, at, separators) {
                (start, end) if start < at && at < end => (start, end),
                (start, end) => match before(at) {
                    Some(word) => word,
                    None if start == at && at < end => (start, end),
                    None => return None,
                },
            };
            let mut next = here.1;
            while next < line_end && !word(next) {
                next += 1;
            }
            let (first, second) = match next < line_end {
                true => (here, word_at(text, next, separators)),
                false => (before(here.0)?, here),
            };
            (
                vec![Edit {
                    start: first.0,
                    removed: slice(first.0, second.1),
                    inserted: slice(second.0, second.1) + &slice(first.1, second.0) + &slice(first.0, first.1),
                }],
                second.1,
            )
        }

        EditOp::Transpose(Transpose::Lines) => {
            // The line above goes below the caret's lines, and the caret to the
            // start of the line after it, so pressing again drags it on down.
            let first = text.char_to_line(sel_start);
            let last = last_line_of(text, sel_start, sel_end);
            if first == 0 {
                return None;
            }
            let above = text.line_to_char(folds.to_doc(folds.to_visible(first - 1)));
            let start = text.line_to_char(first);
            let end = if last + 1 < text.len_lines() { text.line_to_char(last + 1) } else { len };
            (swapped(&slice(above, start), &slice(start, end), above, false).0, end)
        }

        EditOp::JoinLines => {
            // A bare caret, or a selection on one line, pulls the next line up.
            let first = text.char_to_line(sel_start);
            let final_line = text.len_lines() - 1;
            let mut last = last_line_of(text, sel_start, sel_end).max(first + 1).min(final_line);
            // The empty line after a final terminator is not a line: joining
            // it would only take the file's last newline away.
            if last == final_line && doc.line_range(last).0 == len {
                last = last.saturating_sub(1);
            }
            if last <= first {
                return None;
            }
            let blank = |pos: usize| matches!(text.char(pos), ' ' | '\t');
            let end_of = |line: usize| {
                let (start, mut end) = doc.line_range(line);
                while end > start && blank(end - 1) {
                    end -= 1;
                }
                end
            };
            let mut edits = Vec::new();
            // The last line that had something on it, and where that ended.
            let mut above = first;
            let mut from = end_of(first);
            for line in first + 1..=last {
                let (start, end) = doc.line_range(line);
                let mut to = start;
                while to < end && blank(to) {
                    to += 1;
                }
                to += comment::mark_to_join(doc, above, line);
                // One with nothing on it goes with the breaks around it.
                if to >= end && line < last {
                    continue;
                }
                // A space between two things, and nothing against an empty side.
                let joiner = match from == doc.line_range(above).0 || to >= end {
                    true => String::new(),
                    false => " ".to_string(),
                };
                edits.push(Edit { start: from, removed: slice(from, to), inserted: joiner });
                (above, from) = (line, end_of(line));
            }
            // Bottom-up, so the last edit is the topmost and nothing above it moved.
            edits.reverse();
            let after = edits.last()?.start;
            (edits, after)
        }

        EditOp::WrapInTag(tag) => {
            let name = tag_name(tag);
            if name.is_empty() {
                return None;
            }
            // No selection wraps what is on the caret's line, its indentation
            // and trailing blanks left outside; a blank line gets an empty pair.
            let (start, end) = if has_sel {
                (sel_start, sel_end)
            } else {
                let (line_start, line_end) = doc.line_range(text.char_to_line(cursor_before));
                let mut start = line_start;
                while start < line_end && text.char(start).is_whitespace() {
                    start += 1;
                }
                let mut end = line_end;
                while end > start && text.char(end - 1).is_whitespace() {
                    end -= 1;
                }
                match start == line_end {
                    true => (cursor_before, cursor_before),
                    false => (start, end),
                }
            };
            let close = Edit { start: end, removed: String::new(), inserted: format!("</{name}>") };
            let open = Edit { start, removed: String::new(), inserted: format!("<{}>", tag.trim()) };
            // The carets are placed by the loop over the carets, which sees
            // both edits; this one is what is left when the wrap is undone.
            (vec![close, open], start)
        }

        EditOp::Conflict(keep) => {
            let block = conflict::block_at(text, text.char_to_line(cursor_before))?;
            let (start, removed, inserted) = conflict::resolve(text, &block, *keep);
            (vec![Edit { start, removed, inserted }], start)
        }

        // Never reached: `Fill` says "one string per caret", and the loop that
        // walks the carets has already handed this one its own `Paste` by the
        // time an op arrives here. The arm is what states that, rather than a
        // catch-all that would swallow a real op somebody forgot.
        EditOp::Fill(_) => return None,
        EditOp::CloseTag => {
            let name = unclosed_tag_before(text, sel_start, tags.scan, &mut open_tags.borrow_mut(), &|at| doc.place_of(at))?;
            let inserted = format!("</{name}>");
            let after = sel_start + inserted.chars().count();
            (
                vec![Edit {
                    start: sel_start,
                    removed: slice(sel_start, sel_end),
                    inserted,
                }],
                after,
            )
        }
    };

    Some((edits, cursor_after))
}

/// The window as the prose checker is given it: every character of it, in
/// order, split into what the server reads and what merely holds the offsets
/// apart.
///
/// The walk is over the prose runs of the window — never over the document —
/// and stops at `max_chars` on a run boundary, so a single line holding a
/// novel costs a request rather than a hang.
fn prose_pieces(
    text: &ropey::Rope,
    map: &crate::syntax::HighlightMap,
    max_chars: usize,
) -> Vec<crate::workers::languagetool::Piece> {
    use crate::workers::languagetool::Piece;
    let mut pieces: Vec<Piece> = Vec::new();
    let mut at = text.line_to_char(map.first.min(text.len_lines().saturating_sub(1)));
    let mut sent = 0usize;
    for run in &map.prose {
        if run.line >= text.len_lines() {
            break;
        }
        let line_start = text.line_to_char(run.line);
        let from = (line_start + run.start as usize).min(text.len_chars());
        let to = (line_start + run.end as usize).min(text.len_chars());
        if from < at || to <= from {
            continue;
        }
        if sent + (to - from) > max_chars {
            break;
        }
        if from > at {
            pieces.push(Piece {
                text: text.slice(at..from).to_string(),
                prose: false,
            });
        }
        pieces.push(Piece {
            text: text.slice(from..to).to_string(),
            prose: true,
        });
        sent += to - from;
        at = to;
    }
    pieces
}

#[cfg(test)]
mod costs;

#[cfg(test)]
mod film;

#[cfg(test)]
mod safety;

#[cfg(test)]
mod tests;

