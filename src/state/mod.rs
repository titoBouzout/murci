mod editing;
mod file_search;
mod files;
mod jobs;
mod language;
mod navigation;
mod preferences;
mod project_search;
mod repositories;
mod results;
mod sessions;
mod windows;
pub mod action;
pub mod anything;
pub mod codec;
pub mod completion;
pub mod conflict;
pub mod derived;
pub mod diff;
pub mod dialog;
pub mod encoding;
pub mod expand;
pub mod document;
pub mod filetree;
pub mod found;
pub mod fold;
pub mod history;
pub mod jumps;
pub mod linked;
pub mod list;
pub mod log;
pub mod needle;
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
use crate::keymap::command::Command;
use crate::syntax::{Language, Segment};
use crate::state::popup::PickTarget;
use crate::tabs::editor::{Chrome, EditorTab};
use crate::ui::theme::Theme;
use crate::user::menus::Menus;
use crate::user::session::{self, Session};
use crate::user::settings::Settings;
use crate::user::color_scheme::ColorScheme;

use action::{ClipOp, Landing};

/// Clipboard work the frame loop performs on our behalf, since the clipboard
/// belongs to egui and `apply` has no access to a context.
pub enum ClipboardJob {
    /// Ask the backend to deliver a cut/copy/paste event.
    Request(ClipOp),
    /// Put this text on the clipboard.
    Text(String),
}
use crate::workers::highlight::{Dirty, HighlightRequest};
use crate::workers::lsp::{Ask, Detail, Fix, LspReply, LspStatus, Root, ServerOp, ServerQuestion};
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
use window::{Pane, Restored, Window, WindowId};
use needle::Needle;
use linked::Linked;
use tab::{Caret, Case, EditOp, EditorView, Motion, Occurrence, Occurrences, Tab, TabId, Transpose};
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
fn ask_the_desktop(dialog: impl FnOnce() + Send + 'static) {
    #[cfg(test)]
    {
        drop(dialog);
        dialogs_asked().fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(not(test))]
    {
        std::thread::spawn(dialog);
    }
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
    /// takes no keyboard. Always true today; carried rather than assumed,
    /// because a chord asking the same question would want it false.
    auto: bool,
}

/// Why a file on disk carries our fingerprints — the two are not the same
/// question when the watcher reports it back.
///
/// A `Buffer` write is a rope going to disk: whatever is showing that file
/// already holds exactly those bytes, so reading them back would cost the undo
/// history for nothing. A `Config` write is the editor writing one of its own
/// files — a scope switched off in a report popup lands in
/// `language-tool.json` — behind the back of anything showing it. The state
/// derived from that file is already right and must not be re-read (sixth
/// rule), but a *tab* open on it is now a frame behind the disk, and a tab
/// that does not know it has been overwritten will write its stale text back
/// over the change on the next save.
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
    /// The formatter has already had this answer. Set when the reply is handed
    /// to the format worker and the ask is put back to wait for it, so the
    /// answer that comes back is built into a popup instead of being sent
    /// round again.
    formatted: bool,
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
}

/// How many servers' questions may wait for the dialog at once.
const SERVER_QUESTIONS: usize = 8;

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
}

/// What a refused question gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Response {
    /// Nothing said; whatever the question had on screen is taken down.
    Clear,
    /// The offer to install the server.
    Install,
    /// Asked again somewhere that can answer it, else explained.
    Redirect,
    /// The squiggle here, else a sentence when somebody asked.
    Explain,
}

impl Refusal {
    fn response(self, kind: Ask, auto: bool, save: bool) -> Response {
        // Some questions are not asked *by* anybody: the underlines under the
        // name the caret is in, the list a typed letter opens, the call a
        // bracket is inside, and a save that was to be formatted first. A
        // file with no server must not answer any of those back.
        let quiet = kind == Ask::Occurrences
            || (auto && matches!(kind, Ask::Complete | Ask::Signature))
            || save;
        match self {
            _ if quiet => Response::Clear,
            Refusal::NoFile => Response::Redirect,
            // Somebody who pressed the key wants the server; a pointer passing
            // over a word must not put an install offer on screen.
            Refusal::NotInstalled if !auto => Response::Install,
            _ => Response::Explain,
        }
    }

    fn sentence(self) -> String {
        match self {
            Refusal::NoFile => "no file: a language server has nothing to answer about".into(),
            Refusal::NoServer(language) => format!("no language server for {}", language.name()),
            Refusal::Generated => "a generated file: not sent to the language server".into(),
            Refusal::NotInstalled => "the language server is not installed".into(),
            Refusal::Stopped => "the language server is stopped: restart it to ask".into(),
        }
    }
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
}

/// What a pointer can carry out of a window and let go of over another one.
///
/// Two things, because there are two places a window holds something the user
/// can take hold of: the tab strip and the file tree. They travel the same way
/// and land the same way, so they are one gesture with two payloads rather than
/// two gestures that resemble each other.
#[derive(Clone, PartialEq, Debug)]
enum Dropped {
    /// A tab, by its view: the same carets, selection and scroll arrive with it.
    Tab(TabId),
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

/// A write on its way to the disk: where to, and the buffer state it was of.
struct Saving {
    path: PathBuf,
    state: u64,
}

/// What `AppState::journal_due` remembers between frames.
#[derive(Default)]
struct Journal {
    /// Which unsaved work there was at the last look.
    seen: Option<u64>,
    /// When it first and last changed since it was written down.
    moved: Option<(std::time::Instant, std::time::Instant)>,
    writing: bool,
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
    /// same folder, or a second install of the same server, is the same work
    /// twice and the first one is still doing it. Not read off the shelves,
    /// because a tab can be closed while the job it was reporting carries on.
    running_jobs: std::collections::HashSet<shelf::Job>,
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
    pub settings: Settings,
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
    /// What the server for each language in each project is doing. By project
    /// too, because two projects run two servers, and one failing says nothing
    /// about the other.
    pub lsp: HashMap<(Language, Root), LspStatus>,
    /// The characters each server wants to be asked for completions at, from
    /// what it said when it started, keyed like `lsp`. Read on exactly one
    /// thing: whether the character just typed is worth a round trip.
    pub lsp_triggers: HashMap<(Language, Root), Vec<char>>,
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
    /// last read, and which of the two could not be read at all.
    ///
    /// The second list is not for reporting: it is what `save_settings`
    /// leaves alone. A file that would not parse contributed nothing, so the
    /// struct in memory holds the defaults where its answers should be, and
    /// writing that back would take the user's file away — a missing comma
    /// plus one zoom step. The sixth rule, and the one read that can break it.
    pub settings_errors: Vec<String>,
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
    font_face: Option<(String, Option<std::sync::Arc<Vec<u8>>>)>,
    font_inflight: bool,
    /// The fonts `workers::glyphs` found for characters nothing else had, in
    /// the order found: the tail of every font chain, whatever the face.
    glyph_fonts: Vec<egui::epaint::text::FontInsert>,
    pub metrics_errors: Vec<String>,
    pub colors_errors: Vec<String>,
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
    /// The window waiting for the list of schemes, and only while it still
    /// is: anything else done with a palette there meanwhile answers instead.
    schemes_asked: Option<WindowId>,
    /// One map per surface (`Layer`): the same grammar over the same commands,
    /// each dispatched over the main one while its surface has the keyboard.
    pub keymaps: Keymaps,
    pub menus: Menus,
    /// What the prose checker asks and where — `language-tool.json`, whole. Shared
    /// with the worker as it stands rather than copied field by field: it is
    /// one question ("what does the checker do here?") and it travels with
    /// every check.
    pub language_tool: std::sync::Arc<crate::user::language_tool::LanguageTool>,
    /// Where to go in a file Go To Anything opened, once it is in front.
    goto_after: Option<(Option<PathBuf>, anything::Rest)>,
    /// What a Go To Anything `@` typed, for the symbol list to open on.
    symbol_query: Option<String>,
    /// Everything the status line has said, for the Log tab.
    log: log::Log,
    /// What the language server is asked, and how its answers are shown:
    /// `lsp.json`. Program-wide like the checker's file and not a window's —
    /// it is about the process being talked to, not about a place you are
    /// working. `lsp_settings` rather than `lsp`, which is already the map of
    /// which server is running for which language.
    pub lsp_settings: std::sync::Arc<crate::user::lsp::Lsp>,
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
    /// The same, for the *contents* search: what was last said about capitals
    /// there. A separate answer from `find_case`, because they are separate
    /// questions — a name half remembered is remembered without its capitals,
    /// and a word looked for in code usually has the ones it was typed with.
    pub search_case: bool,
    /// And whether a match there has to be a whole word, and whether the
    /// query is a regex.
    pub search_whole_word: bool,
    pub search_regex: bool,
    /// And the same three answers for the search that is about *one file*:
    /// whether capitals count, whether a match has to be a whole word, and
    /// whether a replacement wears the capitals of what it lands on. Kept for
    /// as long as the editor is open, like the two above and for the same
    /// reason — a row is opened and closed dozens of times an hour, and one
    /// that forgot how it was last set would be answered by hand each time.
    ///
    /// `preserve_case` is one answer for both rows that can replace: it is
    /// about what a replacement *means*, which does not change between a
    /// buffer and a tree.
    pub buffer_case: bool,
    pub buffer_whole_word: bool,
    pub buffer_regex: bool,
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
    /// Colours kept from the last run for files not yet opened in this one;
    /// each is taken, or thrown away, when its file opens.
    saved_highlights: crate::user::highlights::Store,
    pub should_quit: bool,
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
    /// The same, for a resize started at one of the window's own edges — which
    /// is how an undecorated window is resized, there being no frame around it
    /// to grab.
    pub should_resize: Option<(WindowId, egui::ResizeDirection)>,
    /// A window whose fullscreen state has been asked to change, and what it
    /// was asked for. Only the frame loop can tell the window manager.
    pub should_fullscreen: Option<(WindowId, bool)>,
    /// A window to send to the taskbar, and one to fill the screen or put back.
    ///
    /// Neither carries the state it is toggling *to*, unlike the fullscreen
    /// above: filling the screen is something the window manager also does on
    /// its own — a double-clicked title bar, a keyboard shortcut, a tiling rule
    /// — so a copy of "is it maximized" kept here would be wrong the moment the
    /// user maximized it any other way. The frame loop reads the answer from
    /// the viewport, which is the window manager's own, and flips that.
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
    /// Folders a branch has been asked about and not yet answered for. One
    /// question per folder in flight, however many files in it opened at once
    /// — and the answer clears it, so saving or moving asks again rather than
    /// leaving the status line reporting a branch that has been left since.
    git_asks: HashSet<PathBuf>,
    /// A jump requested before its file finished loading: path, line, column
    /// and whether that column counts UTF-16 units rather than characters.
    pending_goto: Option<(PathBuf, usize, usize, bool)>,
    /// A file a language server sent us to, and the root of the server that
    /// did: the file is announced back to *that* server rather than to one
    /// worked out from its own path, which for a dependency under no folder on
    /// the sidebar would be a second server that knows nothing.
    ///
    /// One in flight, like every other coalesced thing here: a jump is a
    /// person going somewhere, and they only go to one place at a time. It is
    /// consumed by the announcement it is for, and cleared when the file it
    /// names is not the file being announced.
    referred: Option<(PathBuf, PathBuf)>,
    /// The buffer state captured at the moment a save was dispatched — what
    /// the file will hold when the write lands, named so that undoing back to
    /// it later reads as clean. See `Document::saved`.
    ///
    /// By the number the write went out under, not by path: two saves of one
    /// file are in flight at once, and each reply is about its own text.
    saving: HashMap<u64, Saving>,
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
    restoring: HashMap<PathBuf, String>,
    /// The encoding a session's file is to be read in, by path, until it is.
    encodings_wanted: HashMap<PathBuf, encoding::Enc>,
    /// And the syntax and indentation chosen for it by hand.
    choices_wanted: HashMap<PathBuf, (Option<String>, Option<bool>)>,
    /// The scroll and carets a tab is coming back to, by the path it belongs
    /// to, waiting for that path to become a view. Filled by the session and
    /// by "reopen closed tab", and emptied by the view being made either way —
    /// a file another window turned out to hold is not one we place a caret
    /// in. Bounded by the tabs one session had open.
    reopening: HashMap<PathBuf, session::ViewSession>,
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
    /// When we last wrote a file ourselves, and which kind of write it was.
    /// The watcher reports our own saves like anyone else's, and reloading a
    /// file we just wrote would throw away its undo history for nothing.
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
    /// And the same pair for `colors.json`, which the settings window picks
    /// colours in. Its own clock, like the two above: choosing a colour is not
    /// a reason to rewrite the preferences beside it.
    /// The four files the settings window edits that nothing else in the
    /// editor writes on a stream: `lsp.json`, `language-tool.json`,
    /// `git.json`, `find.json`. A set rather than a `known` copy of each,
    /// because the only thing that moves them is the settings window and it
    /// says so as it does it — and one clock for the four, since a drag is in
    /// one of them at a time.
    user_files_touched: std::collections::BTreeSet<crate::user::UserFile>,
    user_files_at: Option<std::time::Instant>,
    /// Reads of the user's files out on a worker, one per file
    /// (`reload_user_file`).
    user_reads: std::collections::BTreeMap<crate::user::UserFile, UserReading>,
    /// "Reload Settings" was asked: once every read is in, say what came of it,
    /// or what the asker wants said instead.
    reload_asked: Option<Option<String>>,
    colors_known: crate::user::colors::Colors,
    colors_touched: Option<std::time::Instant>,
    /// Files that changed on disk while the buffer held unsaved work, and
    /// which the user has already been asked about. A watcher reports a save
    /// by another program as a burst of events, and asking the same question
    /// four times is four modal dialogs to dismiss; the path stays here until
    /// the question is answered one way or the other.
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
    /// The undo histories of files no document holds: the ones kept from last
    /// time, once somebody has asked for them, and the ones of tabs closed in
    /// this session.
    ///
    /// Entries leave it as they are claimed, so a history is never handed to
    /// two buffers, and it is bounded where they are made rather than only
    /// where they are written.
    undo_store: crate::user::undo::Store,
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
    },
}

/// A run that has been asked for and is waiting for the repository it is about
/// to be free — everything `git_dispatch` was given, kept until it can go.
struct GitPending {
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
            font_face: None,
            font_inflight: false,
            glyph_fonts: Vec::new(),
            metrics_errors: Vec::new(),
            colors_errors: Vec::new(),
            scheme_errors: Vec::new(),
            theme_rev: 0,
            scheme_rev: 0,
            scheme_wanted: None,
            scheme_loading: false,
            scheme_flushing: None,
            schemes_asked: None,
            keymaps: Keymaps::default(),
            menus: Menus::default(),
            language_tool: std::sync::Arc::new(crate::user::language_tool::LanguageTool::default()),
            log: log::Log::default(),
            goto_after: None,
            symbol_query: None,
            lsp_settings: std::sync::Arc::new(crate::user::lsp::Lsp::default()),
            git_settings: std::sync::Arc::new(crate::user::git::Git::default()),
            find_settings: std::sync::Arc::new(crate::user::find::Find::default()),
            format_settings: std::sync::Arc::new(crate::user::format::Format::default()),
            find_mode: shelf::Match::Plain,
            find_case: false,
            search_case: false,
            search_whole_word: false,
            search_regex: false,
            buffer_case: false,
            buffer_whole_word: false,
            buffer_regex: false,
            preserve_case: false,
            searches: Vec::new(),
            find_generation: 0,
            search_generation: 0,
            clipboard: Vec::new(),
            syntax_names: Vec::new(),
            syntaxes_identity: None,
            saved_highlights: crate::user::highlights::Store::default(),
            should_quit: false,
            should_restart: false,
            settings_read: false,
            should_raise: None,
            should_drag: None,
            should_resize: None,
            should_fullscreen: None,
            should_minimize: None,
            should_maximize: None,
            should_place: None,
            places: crate::user::places::Places::default(),
            opening: HashMap::new(),
            linking: HashSet::new(),
            git_asks: HashSet::new(),
            pending_goto: None,
            referred: None,
            saving: HashMap::new(),
            next_save: 0,
            journal: Journal::default(),
            restoring: HashMap::new(),
            encodings_wanted: HashMap::new(),
            choices_wanted: HashMap::new(),
            reopening: HashMap::new(),
            pending_drop: None,
            carrying: None,
            close_after_save: HashMap::new(),
            lsp_triggers: HashMap::new(),
            server_questions: std::collections::VecDeque::new(),
            asks: HashMap::new(),
            chases: HashMap::new(),
            next_ask: 1,
            formats: HashMap::new(),
            format_complaints: std::collections::HashSet::new(),
            user_marks: HashMap::new(),
            settings: Settings::default(),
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
            colors_known: crate::user::colors::Colors::default(),
            colors_touched: None,
            conflicts: HashSet::new(),
            cut: Vec::new(),
            paste_indent: None,
            watching: HashMap::new(),
            undo_store: crate::user::undo::Store::default(),
            undo_read: false,
            undo_asked: false,
            undo_pending: Vec::new(),
            applying: 0,
            link_probe: None,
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

impl AppState {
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
    ) -> Option<(usize, usize, crate::syntax::color::Value)> {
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
    /// What a *view* draws is not in here — see `EditorView::prefs` and
    /// `AppState::pref`, which answer for one view of one file and fall back
    /// to this when that view has said nothing.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Whether this file indents with tabs, both answers put together: what
    /// the file itself said or the user chose, and — for a file with nothing
    /// indented in it yet — what the language says (`indent_by_syntax`).
    ///
    /// The one place the two meet, so nothing else has to know there are two.
    /// Spaces where neither has an opinion, which is what the editor has always
    /// done.
    pub fn indent_tabs(&self, doc: &Document) -> bool {
        doc.indent_tabs
            .or_else(|| self.settings().indent_of(doc.syntax.as_deref()).tabs)
            .unwrap_or(false)
    }

    /// How wide a tab is drawn in this document: the language's answer where
    /// it has one, and the editor's otherwise.
    pub fn tab_width(&self, doc: &Document) -> usize {
        self.settings().tab_width_for(doc.syntax.as_deref())
    }

    /// Drop a language's entry once it says nothing: an empty one in the file
    /// is a line saying a language has an opinion, and it does not.
    fn forget_empty_indent(&mut self, syntax: &str) {
        if self.settings().indent_of(Some(syntax)).is_empty() {
            self.settings_mut().indent_by_syntax.remove(syntax);
        }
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
                w.tabs.iter().any(|t| t.id == view) || w.popups.iter().any(|p| p.id == view)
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

    /// The status line is a window's, so a message about what just happened
    /// appears in the window it happened in.
    pub fn set_status(&mut self, status: impl Into<String>) {
        let status = status.into();
        if let Some(line) = self.log.push(&status, std::time::Instant::now()) {
            self.append_to_log_tab(&line);
        }
        self.win_mut().status = status;
    }

    /// A line onto the Log tab, if one is open, and the oldest off it once it
    /// holds as many as the log keeps. Not an edit: nobody's undo.
    fn append_to_log_tab(&mut self, line: &str) {
        let Some(document) = self.log.doc.and_then(|id| self.docs.get_mut(id)) else { return };
        let at = document.len_chars();
        let from = document.text.char_to_line(at);
        document.text.insert(at, &format!("{line}\n"));
        document.dirty.edited(from, 0, 1);
        if document.text.len_lines() > log::KEPT + 1 {
            let first = document.text.line_to_char(1);
            document.text.remove(0..first);
            document.dirty.everything_from(0);
        }
        document.version += 1;
    }

    /// Grow every caret's selection to the next unit that holds it.
    fn expand_selection(&mut self, view: TabId) {
        let separators = self.settings().word_separators.clone();
        let Some(v) = self.views.get(&view) else { return };
        let Some(doc) = self.docs.get(v.doc) else { return };
        let tab_width = self.tab_width(doc);
        let before = v.carets().to_vec();
        let after: Vec<Caret> = before
            .iter()
            .map(|caret| {
                let (from, to) = caret.range();
                match expand::grow(&doc.text, from, to, &separators, tab_width) {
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
                self.symbol_query = Some(query);
                self.apply(Action::LspQuery { view, kind: Ask::Symbols, at: None, auto: false }, w);
            }
            anything::Rest::Text(text) => self.find_in_view(view, &text),
            anything::Rest::Line(..) | anything::Rest::None => {}
        }
    }

    /// Select the next place `text` is written after the caret, wrapping,
    /// whatever its case.
    fn find_in_view(&mut self, view: TabId, text: &str) {
        let separators = self.settings().word_separators.clone();
        let Some(doc) = self.doc_of(view) else { return };
        let needle = needle::Needle::new(text, false, false, &separators);
        let from = self.views.get(&view).map(|v| v.cursor()).unwrap_or(0);
        let Some(start) = needle.next(&doc.text, from) else {
            self.set_status(format!("not in this file: {text}"));
            return;
        };
        let end = start + needle.width();
        if let Some(v) = self.views.get_mut(&view) {
            v.set_carets(vec![Caret { anchor: start, cursor: end, goal_col: None, primary: true }]);
            v.center_cursor = true;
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
            version: None,
            asked: None,
            followed: None,
        }));
        let id = self.docs.insert(doc);
        self.open_doc_tab(id);
        self.sync_outlines(w);
    }

    /// An outline's answer, for the source at `version`.
    fn fill_outline(&mut self, id: DocId, version: u64, symbols: Vec<crate::workers::lsp::Symbol>) {
        let Some(doc) = self.docs.get_mut(id) else { return };
        let Some(outline) = doc.outline.as_mut() else { return };
        outline.symbols = symbols;
        outline.version = Some(version);
        outline.asked = None;
        outline.followed = None;
        let text = outline.text();
        doc.refill(Rope::from_str(&text));
        for view in self.views.values_mut().filter(|v| v.doc == id) {
            view.clamp(0);
        }
    }

    /// Keep every outline about its source as it stands, and on the row the
    /// source's caret is in. One question per outline in flight; a source
    /// with no server is answered once, with nothing.
    pub fn sync_outlines(&mut self, w: &Workers) {
        let outlines: Vec<(DocId, DocId, Option<u64>, Option<u64>)> = self
            .docs
            .iter()
            .filter_map(|(id, d)| d.outline.as_ref().map(|o| (id, o.source, o.version, o.asked)))
            .collect();
        for (id, source, version, asked) in outlines {
            let Some(now) = self.docs.get(source).map(|d| d.version) else { continue };
            let view = self.views.iter().find(|(_, v)| v.doc == source).map(|(view, _)| *view);
            // Not over a question somebody asked of the same view: asking
            // again would call theirs off.
            let busy = |state: &AppState| {
                asked.is_some_and(|r| state.asks.contains_key(&r))
                    || state.asks.values().any(|a| a.kind == Ask::Symbols && Some(a.view) == view)
            };
            if version != Some(now) && !busy(self) {
                let Some(view) = view else { continue };
                let before = self.next_ask;
                self.lsp_query(view, Question { auto: true, ..Question::about(Ask::Symbols) }, w);
                let filed = self.asks.keys().copied().filter(|r| *r >= before).max();
                match filed {
                    Some(request) => {
                        if let Some(o) = self.docs.get_mut(id).and_then(|d| d.outline.as_mut()) {
                            o.asked = Some(request);
                        }
                    }
                    None => self.fill_outline(id, now, Vec::new()),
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
        let Some(row) = outline.row_at(position) else { return };
        let at = doc.line_range(row).0;
        for view in self.views.values_mut().filter(|v| v.doc == id) {
            view.set_cursor(at, false);
            view.follow_cursor = true;
        }
    }

    /// The Log tab: the one there is, or a new one holding what is kept.
    fn show_log(&mut self) {
        if let Some(id) = self.log.doc.filter(|id| self.docs.contains_key(*id)) {
            if self.tab_of_doc(id).is_none() {
                self.open_doc_tab(id);
            }
            self.focus_doc(id);
            return;
        }
        let doc = Document::composed("Log".into(), Rope::from_str(&self.log.text()), Language::PlainText, Vec::new());
        let id = self.docs.insert(doc);
        self.log.doc = Some(id);
        self.open_doc_tab(id);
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
        self.all_popups().any(|p| p.id == view)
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

    /// The folders the sidebar shows, and the folders open documents live in.
    /// Both are bounded by what is on screen: the rows the user expanded and
    /// the tabs they have open, never by the size of the project.
    fn sync_tree_watches(&mut self, w: &Workers) {
        // Every window's visible directories, as one set: the trees are per
        // window but the watches are not, so two windows showing one folder is
        // one inotify watch, and a folder still shown by *any* window keeps it.
        let mut dirs: Vec<PathBuf> = self
            .windows
            .iter()
            .flat_map(|win| win.tree.visible_dirs())
            .collect();
        dirs.sort();
        dirs.dedup();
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
    }

    /// Whether any window still shows this path — what says if the listings
    /// under it are worth keeping when one window drops a root.
    fn covered_anywhere(&self, path: &Path) -> bool {
        self.windows.iter().any(|win| win.tree.covered(path))
    }

    /// The user folder itself, always: it is one directory, so one watch, and
    /// it is what makes a keymap or a folder list edited from anywhere — this
    /// editor, another one, a script — take effect without a restart.
    fn sync_user_watches(&mut self, w: &Workers) {
        // The folder and the folders inside it, named one by one: the
        // preferences are in `settings/`, the geometry and the schemes in
        // `theme/`, the maps in `shortcuts/`, the context menus in `menus/`,
        // and watches here are never recursive. A handful of known directories
        // is a handful of watches, not a walk. `session/` is here for
        // `folders.json`: the list of projects is edited like any other file
        // of the user's, and it takes effect without a restart.
        let dirs: Vec<PathBuf> = crate::user::dir()
            .into_iter()
            .flat_map(|dir| {
                std::iter::once(dir.clone())
                    .chain(crate::user::WATCHED.iter().map(move |folder| dir.join(folder)))
            })
            .collect();
        self.sync_watches(WatchScope::User, dirs, Vec::new(), w);
    }

    /// A file open in a tab follows what is on disk whether or not the sidebar
    /// happens to show its folder, so the editor keeps a watch scope of its
    /// own. One watch per containing directory, shared with the tree's when
    /// they overlap.
    fn sync_doc_watches(&mut self, w: &Workers) {
        // The folders are watched; the files in them that matter are the ones
        // open here. A build writing beside an open file, a formatter passing
        // over the folder: those are events this editor has no use for, and
        // naming what it *is* holding is what lets the watcher drop them.
        let mut files: Vec<PathBuf> = self
            .docs
            .values()
            .filter_map(|d| d.path.clone())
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
    }

    /// A path that was on its way to becoming a tab and will not be one.
    /// Everything waiting on it has to be let go, or a jump that never lands
    /// sits pending until something else happens to resolve it.
    fn abandon_open(&mut self, path: &Path) {
        self.opening.remove(path);
        self.linking.remove(path);
        self.restoring.remove(path);
        self.encodings_wanted.remove(path);
        self.choices_wanted.remove(path);
        self.reopening.remove(path);
        if self.pending_goto.as_ref().is_some_and(|g| g.0 == path) {
            self.pending_goto = None;
        }
        // A file that will never land is one fewer read a restoring window is
        // waiting on, and it may have been the last.
        self.settle_pending_active();
    }

    fn doc_by_path(&self, path: &Path) -> Option<DocId> {
        self.docs
            .iter()
            .find(|(_, d)| d.path.as_deref() == Some(path))
            .map(|(id, _)| id)
    }

    fn tab_of_doc(&self, doc: DocId) -> Option<usize> {
        self.win().tabs.iter().position(|t| {
            self.views
                .get(&t.id)
                .map(|v| v.doc == doc)
                .unwrap_or(false)
        })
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
    /// link to a file that does. What hides the server's commands from a
    /// menu over a file no server reads.
    pub fn could_ask_server(&self, view: TabId) -> bool {
        self.views
            .get(&view)
            .and_then(|v| self.docs.get(v.doc))
            .is_some_and(|d| d.path.is_none() || crate::workers::lsp::serves(d.language))
    }

    /// Which server a server command from this view means, as a language and
    /// project that reach it: a log tab's own, else that of the file the view
    /// stands for (`served_doc`). `None` when no server could read it.
    fn served(&self, view: TabId) -> Option<(Language, Root)> {
        let own = self.views.get(&view).and_then(|v| self.docs.get(v.doc));
        if let Some((_, language, root)) = own.and_then(|d| d.server_log.clone()) {
            return Some((language, root));
        }
        let doc = self.served_doc(view).and_then(|d| self.docs.get(d))?;
        crate::workers::lsp::serves(doc.language).then(|| (doc.language, self.served_root(doc)))
    }

    /// Whether a server command from this view has a server to act on.
    pub fn has_server(&self, view: TabId) -> bool {
        self.served(view).is_some()
    }

    /// The project whose server a document talks to: the one it was announced
    /// to, else the one it would be announced to.
    fn served_root(&self, doc: &Document) -> Root {
        match (doc.lsp_open, doc.path.as_deref()) {
            (true, _) => doc.lsp_root.clone(),
            (false, Some(path)) => self.root_for(path),
            (false, None) => None,
        }
    }

    /// What the server a document talks to is doing.
    pub fn doc_lsp_status(&self, doc: &Document) -> LspStatus {
        self.lsp_status(doc.language, &self.served_root(doc))
    }

    /// What the server for this language in this project is doing.
    pub fn lsp_status(&self, language: Language, root: &Root) -> LspStatus {
        self.lsp
            .get(&(language, root.clone()))
            .cloned()
            .unwrap_or(LspStatus::NotConfigured)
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
            if !navigating && self.pending_goto.is_none() {
                self.note_jump(before);
            }
            self.note_pane(pane);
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
            Action::ToggleSidebar => self.settings_mut().sidebar_visible = !self.settings().sidebar_visible,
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
            Action::ToggleIndentGuides => {
                self.toggle_pref(
                    |p| &mut p.indent_guides,
                    crate::user::session::ViewPrefs::indent_guides,
                    "indentation guides",
                );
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
            Action::ToggleTreeStickyParents => {
                self.settings_mut().tree_sticky_parents = !self.settings().tree_sticky_parents;
                let on = self.settings().tree_sticky_parents;
                self.set_status(format!("sticky folders {}", if on { "on" } else { "off" }));
            }
            Action::ToggleSmoothScrolling => {
                self.settings_mut().smooth_scrolling = !self.settings().smooth_scrolling;
                let on = self.settings().smooth_scrolling;
                self.set_status(format!(
                    "smooth scrolling {}",
                    if on { "on" } else { "off" }
                ));
                // Off, a view parked between two rows by the last glide would
                // stay there: every scroll from here rounds, so the one it is
                // sitting at has to be rounded too.
                // Rounded as rows: wrapped, rounding the line would land on
                // the next line rather than the next row.
                if !on {
                    let tabs: Vec<TabId> = self.views.keys().copied().collect();
                    for tab in tabs {
                        let Some(view) = self.views.get_mut(&tab) else { continue };
                        let up = view.scroll_y.max(0.0).fract() >= 0.5;
                        view.scroll_y = view.scroll_y.max(0.0).floor();
                        view.scroll_x = view.scroll_x.round();
                        if up {
                            let (y, row) = self.stepped(tab, 1.0);
                            if let Some(view) = self.views.get_mut(&tab) {
                                (view.scroll_y, view.scroll_row) = (y, row);
                            }
                        }
                        self.clamp_scroll(tab);
                    }
                }
            }
            Action::SetCaretStyle(style) => {
                self.settings_mut().caret_style = style;
                self.set_status(format!("caret {style:?}").to_lowercase());
            }
            Action::SetSidebarSide(side) => {
                self.settings_mut().sidebar_side = side;
                self.settings_mut().sidebar_visible = true;
            }
            Action::SetSidebarWidth(width) => self.metrics_mut().sidebar_width = width.clamp(140.0, 800.0),
            // The same range `Settings::clamped` uses, so a drag and a
            // hand-edited file cannot disagree about the limits.
            Action::SetMinimapWidth(width) => self.metrics_mut().minimap_width = width.clamp(30.0, 600.0),
            Action::SetPickerWidth(width) => self.metrics_mut().picker_width = width.clamp(160.0, 900.0),
            Action::SetFontSize(size) => self.settings_mut().font_size = size.clamp(6.0, 48.0),
            // Relative, so several wheel notches in one frame accumulate
            // instead of the last one winning.
            Action::AdjustFontSize(delta) => {
                self.settings_mut().font_size = (self.settings().font_size + delta).clamp(6.0, 48.0);
                self.set_status(format!("font size {:.0}", self.settings().font_size));
            }
            Action::SetZoom(zoom) => self.settings_mut().zoom = zoom.clamp(0.4, 4.0),
            Action::AdjustZoom(delta) => {
                self.settings_mut().zoom = (self.settings().zoom + delta).clamp(0.4, 4.0);
                self.set_status(format!("zoom {:.0}%", self.settings().zoom * 100.0));
            }
            Action::ToggleWordWrap => {
                if let Some((id, true)) =
                    self.toggle_pref(|p| &mut p.word_wrap, crate::user::session::ViewPrefs::word_wrap, "word wrap")
                {
                    // Nothing is left scrolled sideways under a wrapped layout.
                    if let Some(view) = self.views.get_mut(&id) {
                        view.scroll_x = 0.0;
                    }
                }
            }
            // Every file, each read off this thread; `user_file_read` says
            // what came of it once the last one is in.
            Action::ReloadSettings => self.reload_settings(None, w),
            Action::UserFileRead { kind, read } => self.user_file_read(kind, read, w),
            Action::UserFoldersMade => w.fs.rewatch(),
            Action::OpenSettings => self.open_settings(),
            Action::SetSetting { group, name, value } => self.set_setting(group, name, value, w),
            Action::ResetSettings { group } => self.reset_settings(group, w),
            Action::CloseSettings { keep } => self.close_settings(keep, w),
            Action::FoldersChanged(folders) => self.folders = folders,
            Action::RememberFolder(folder) => {
                // Already in the list is the common case — every folder opened
                // twice — and `remember` writes nothing then. Off the UI thread
                // either way, because it reads and may write a file.
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    if let Ok(folders) = crate::user::folders::remember(folder) {
                        let _ = tx.send(Action::FoldersChanged(folders));
                    }
                });
            }
            Action::ClearMissingFolders => {
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(match crate::user::folders::clear_missing() {
                        Ok(folders) => Action::FoldersChanged(folders),
                        Err(err) => Action::Error(err),
                    });
                });
            }
            Action::AddFolderDialog => {
                // Adds a root beside the ones already there: this is the
                // "and this one too" door, so what is already in the sidebar
                // stays where it is.
                let tx = w.actions.clone();
                let start = self.cwd();
                ask_the_desktop(move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.pick_folder() {
                        let _ = tx.send(Action::AddTreeRoot(path));
                    }
                });
            }
            // The user's folder is listed off this thread, and the palette
            // opens when the list arrives.
            Action::OpenPalette(palette::Kind::ColorScheme) => {
                self.schemes_asked = Some(self.window);
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(Action::SchemesListed(crate::user::color_scheme::list()));
                });
            }
            Action::SchemesListed(entries) => {
                let Some(window) = self.schemes_asked.take() else {
                    return;
                };
                let palette = palette::Palette::color_scheme(entries, &self.settings().color_scheme);
                if let Some(win) = self.win_by_mut(window) {
                    win.palette = Some(palette);
                }
            }
            Action::OpenPalette(kind) => {
                self.schemes_asked = None;
                // The rows are built here, once, rather than on every frame
                // the palette is up.
                let palette = match kind {
                    // Opened on what it last ran, so a command used twice
                    // running is the chord and Enter.
                    palette::Kind::Command => {
                        palette::Palette::commands(self.win().last_command.as_ref())
                    }
                    // Listed off the UI thread, above.
                    palette::Kind::ColorScheme => return,
                    // The definitions the highlight worker actually loaded,
                    // the user's own included: the enum knows twenty names and
                    // the set knows three hundred.
                    palette::Kind::Syntax => palette::Palette::syntax(
                        &self.syntax_names,
                        self.active_doc().and_then(|doc| doc.syntax_choice.as_deref()),
                    ),
                    palette::Kind::SyntaxPin(ref key) => palette::Palette::syntax_pin(
                        &self.syntax_names,
                        key,
                        self.settings().syntax_by_extension.get(key).map(String::as_str),
                    ),
                    palette::Kind::Folder => palette::Palette::folders(&self.folders),
                    palette::Kind::Line => palette::Palette::line(),
                    // The symbols are a server's answer, so this palette is
                    // opened by the reply and not by a chord — the chord asks
                    // the question. Opening it directly is opening it before
                    // there is anything in it, which is an empty list.
                    palette::Kind::Symbol => {
                        palette::Palette::symbols(std::path::PathBuf::new(), &[], (0, 0))
                    }
                    // A server's answer too, and opened by it for the same
                    // reason: there is nothing to list until one arrives.
                    palette::Kind::Locations => palette::Palette::locations(&[], &[], None),
                    // The git kinds are the middle of an operation rather than
                    // a question anyone opens: `git_run` puts the field up with
                    // what it is waiting for, and the branch list is a worker's
                    // answer. Opening either from nothing is a field belonging
                    // to no operation, which can only sit there.
                    palette::Kind::GitText { op, paths } => {
                        palette::Palette::git_text(op, paths, String::new())
                    }
                    palette::Kind::GitBranch => palette::Palette::git_branches(
                        crate::git::Op::Status,
                        Vec::new(),
                        &[],
                    ),
                    // A server's answer as well, both of them: the list of
                    // what can be done here is one, and the rename field opens
                    // on what the server said the name is. The command asks
                    // the question; nothing opens these from nothing.
                    palette::Kind::Actions => palette::Palette::actions(
                        self.active_tab_id().unwrap_or(crate::state::tab::TabId(0)),
                        0,
                        &[],
                    ),
                    palette::Kind::Rename { view, at } => {
                        palette::Palette::rename(view, at, String::new())
                    }
                    palette::Kind::Tools { .. } if self.settings().tools.is_empty() => {
                        self.set_status("no tools yet: they are listed under tools in settings.json");
                        return;
                    }
                    palette::Kind::Tools { paths } => palette::Palette::tools(&self.settings().tools, paths),
                    palette::Kind::Encoding { view, reopen } => {
                        let current = self.doc_of(view).and_then(|d| d.encoding).unwrap_or(encoding_rs::UTF_8);
                        palette::Palette::encodings(view, reopen, current)
                    }
                    // Through `OpenAnything`, which knows what is typed.
                    palette::Kind::Anything { .. } => {
                        return self.apply(Action::OpenAnything(String::new()), w);
                    }
                    // Opened before any answer: the query is typed into it.
                    palette::Kind::ProjectSymbol { view, .. } => {
                        palette::Palette::project_symbols(view)
                    }
                };
                self.win_mut().palette = Some(palette);
                self.ask_project_symbols(false, w);
            }
            Action::SetColorScheme(name) => {
                self.schemes_asked = None;
                // Through the settings, not around them: the scheme in force
                // *is* `editor.json`'s answer, and writing it anywhere else
                // would leave the file disagreeing with the window.
                self.win_mut().palette = None;
                self.settings_mut().color_scheme = name.clone();
                // Said once it is read, by `SchemeLoaded`.
                self.scheme_wanted = Some((name, true));
            }
            Action::ClosePalette => {
                self.schemes_asked = None;
                // A palette that was showing you an answer rather than telling
                // you about one puts the scheme back to what the settings
                // name: dismissing it is saying no, and a no that left the
                // twentieth scheme walked past in force would be the palette
                // answering for you. Nothing was written, so the settings are
                // still the truth to go back to.
                let previewed = self
                    .win_mut()
                    .palette
                    .take()
                    .and_then(|palette| palette.preview)
                    .is_some();
                if previewed {
                    self.show_own_colors();
                }
            }
            Action::PreviewColorScheme(name) => {
                // A look, not an answer: nothing is written, so `editor.json`
                // never hears about the schemes passed on the way to the one
                // that is kept, and the scheme goes back to what the settings
                // name the moment this palette is answered or dismissed.
                //
                // What is showing is remembered on the palette, so a frame that
                // lands on the row already on screen asks for nothing — a
                // scheme is a file read and seventy selectors run over every
                // window of highlights.
                let showing = self.win().palette.as_ref().and_then(|p| p.preview.clone());
                if showing.as_deref() != Some(name.as_str()) {
                    if let Some(preview) =
                        self.win_mut().palette.as_mut().and_then(|p| p.preview.as_mut())
                    {
                        *preview = name.clone();
                    }
                    self.show_scheme(&name);
                }
            }
            Action::SetPaletteQuery(query) => {
                if let Some(palette) = self.win_mut().palette.as_mut() {
                    palette.set_query(query);
                }
                self.ask_project_symbols(true, w);
                self.walk_anything(w);
            }
            Action::AcceptPalette => {
                // Taken down *before* the answer runs: an answer that puts
                // another palette up (an operation asking for a message, a
                // rename field) would otherwise be taken down by the close.
                // Nothing typed yet leaves it up rather than closing on a
                // half-typed line number.
                if let Some(answer) = self.win().palette.as_ref().and_then(|p| p.answer()) {
                    self.apply(Action::ClosePalette, w);
                    self.apply(answer, w);
                }
            }
            Action::MovePaletteSelection { by } => {
                if let Some(palette) = self.win_mut().palette.as_mut() {
                    let count = palette.matches().len();
                    if count == 0 {
                        palette.selected = 0;
                    } else {
                        // Wrapping, because a list you can walk off the end of
                        // is a list you have to look at to use.
                        let count = count as isize;
                        let at = palette.selected.min(count as usize - 1) as isize;
                        palette.selected = (at + by).rem_euclid(count) as usize;
                    }
                }
            }
            Action::SetModifiers(modifiers) => self.modifiers = modifiers,
            Action::RunCommand(command) => {
                self.win_mut().palette = None;
                self.win_mut().last_command = Some(command.clone());
                // Resolved *after* the palette is down: a command asks what is
                // focused, and until this moment the answer was the palette.
                if let Some(action) = command.to_action(self) {
                    self.apply(action, w);
                }
            }
            Action::OpenUserFile(name) => {
                // Creating the folder is filesystem work; not on this thread.
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(match crate::user::ensure_file(name) {
                        Ok(path) => Action::OpenPath(path),
                        Err(err) => Action::Error(err),
                    });
                });
            }
            Action::OpenUserFolder => {
                // Show the tree straight away; the folder arrives as an action.
                self.settings_mut().sidebar_visible = true;
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(match crate::user::ensure() {
                        Ok(dir) => Action::AddTreeRoot(dir),
                        Err(err) => Action::Error(err),
                    });
                });
            }
            Action::AnswerDialog(index) => {
                // Taken first, so the dialog is already gone by the time the
                // answer runs — an answer that raises another question must
                // find the window free to ask it.
                let answer = self
                    .win_mut()
                    .dialog
                    .take()
                    .and_then(|mut d| {
                        (index < d.buttons.len()).then(|| d.buttons.swap_remove(index).action)
                    })
                    .flatten();
                if let Some(action) = answer {
                    self.apply(action, w);
                }
                self.next_question();
            }
            Action::RestoreDefaultConfig => {
                // The confirmation names the folder, because "restore
                // defaults" is only reassuring when you can see which folder
                // is about to be rewritten.
                let what = match crate::user::dir() {
                    Some(dir) => format!(
                        "Remove your settings, shortcuts and menus from {}, so the \
                         built-in defaults apply?\n\nYour edits to them are lost. \
                         Everything else there — your schemes, your syntaxes, your \
                         session — is left alone.",
                        dir.display()
                    ),
                    None => "Restore the built-in defaults?".to_string(),
                };
                self.ask(dialog::Dialog::confirm(
                    "Restore Default Config",
                    what,
                    dialog::Button::new("Restore", Action::RestoreDefaultConfigNow),
                ));
            }
            Action::RestoreDefaultConfigNow => {
                // Nothing is marked as ours here, and nothing needs to be: a
                // restore is the user asking for every one of these answers to
                // be read again, which is what the reload below does and what the
                // watcher would do anyway. The mark is for the writes the user
                // did *not* ask to have read back — a zoom step, a word
                // ignored — and this is the opposite of one.
                //
                // The removals touch disk, so they happen off this thread.
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    match crate::user::restore_defaults() {
                        // Reloading is what makes it visible without a restart:
                        // the maps in memory came from the files just removed.
                        Ok(dir) => {
                            let _ = tx.send(Action::DefaultsRestored(dir));
                        }
                        Err(err) => {
                            let _ = tx.send(Action::Error(err));
                        }
                    }
                });
            }
            // Said once the reload is in, or the reload's own message would be
            // the last word about something else.
            Action::DefaultsRestored(dir) => {
                self.reload_settings(Some(format!("restored defaults in {}", dir.display())), w)
            }
            Action::AddTreeRoot(path) => {
                // Into a window that has a sidebar to show it in: the settings
                // window has none, and the user folder is reachable from the
                // page in it.
                if self.win().settings.is_some()
                    && let Some(to) = self.work_window()
                {
                    self.window = to;
                    self.should_raise = Some(to);
                }
                self.add_tree_root(path, true, true, w)
            }
            Action::RemoveTreeRoot(path) => {
                if !self.tree_mut().remove_root(&path) {
                    return;
                }
                self.set_status(format!("closed {}", path.display()));
                // A project that is no longer on show: the files still open
                // under it belong to whatever contains them now, which may be
                // a folder above it, or no folder at all. The server
                // rooted here goes with the last file that leaves it.
                self.resync_lsp_roots(w);
                // Still under a root that stays — here or in another window?
                // Then nothing left the screen and its listings and watches are
                // as live as they were.
                if self.covered_anywhere(&path) {
                    self.sync_tree_watches(w);
                    return;
                }
                // Otherwise drop what that root was keeping alive here too. What
                // the window itself remembered — which folders were open, what
                // was picked — went with the root, in `remove_root`; the
                // listings and the pending ones are the shared cache of the
                // disk, and this is the last window that was looking at them.
                // Bounded by what has been listed, never by what is on disk.
                self.tree_cache.forget_under(&path);
                self.sync_tree_watches(w);
            }
            Action::RestoreSession(session) => self.restore_session(*session, w),
            Action::RestorePlaces(places) => self.places = *places,
            Action::RestoreHighlights(store) => {
                self.saved_highlights = *store;
                self.adopt_saved_highlights();
            }
            Action::UndoHistoryLoaded(store) => {
                self.undo_read = true;
                // Under what this session already knows: a tab closed an hour
                // ago left a history for a path the file may also have an
                // entry for, and the newer one is the one in hand.
                self.undo_store.absorb(*store);
                // And the keystroke that asked for it, now that there is
                // something for it to walk back through.
                for (tab, undo) in std::mem::take(&mut self.undo_pending) {
                    self.undo_redo(tab, undo, w);
                }
            }
            Action::Clipboard(op) => self.clipboard.push(ClipboardJob::Request(op)),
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
            Action::FileClipboard { op, paths } => {
                // What the rows are to be drawn as, taken here rather than
                // from the reply: the worker talks to the desktop, which may
                // have no clipboard tool at all, and the editor's own idea of
                // what was cut is what the fallback pastes either way.
                match op {
                    ClipOp::Cut => {
                        self.cut = paths.clone();
                        self.cut.sort();
                    }
                    // A copy is not a move, and it replaces whatever the last
                    // cut was: the clipboard holds one thing.
                    ClipOp::Copy => self.cut.clear(),
                    // Not spent yet: the paste asks first, and a cancelled one
                    // leaves the cut where it was (`PastePaths`).
                    ClipOp::Paste => {}
                }
                crate::workers::os::clipboard(&w.actions, op, paths)
            }
            Action::Status(msg) => self.set_status(msg),
            Action::Task { id, step } => self.tasks.apply(id, step),
            Action::SweepTasks => {
                self.tasks.sweep(std::time::Instant::now());
            }
            Action::Quit => self.quit(false),
            Action::QuitNow { restart } => {
                self.should_restart = restart;
                self.should_quit = true;
            }
            Action::Journaled => self.journal.writing = false,
            Action::Error(msg) => self.set_status(format!("error: {msg}")),

            // ---- tabs ----------------------------------------------------
            Action::SelectTab(index) => {
                if index < self.win().tabs.len() {
                    // A popup hangs off a view in the tab being left; it would
                    // still hold the keyboard while being nowhere on screen.
                    if self.win().active_tab != Some(index) {
                        self.close_popups_from(0, w);
                    }
                    self.win_mut().active_tab = Some(index);
                }
            }
            Action::CloseTab(index) => self.close_tab_asking(index, w),
            Action::CloseView(view) => {
                let Some((window, index)) = self.locate_view(view) else {
                    return;
                };
                self.window = window;
                self.close_last_tab(index, w);
            }
            Action::SaveAndCloseView(view) => {
                let Some((window, index)) = self.locate_view(view) else {
                    return;
                };
                self.window = window;
                match self.doc_of(view).and_then(|d| d.path.clone()) {
                    // A file: the write goes to the worker and the close waits
                    // for its reply, so a save that fails leaves the tab — and
                    // the work in it — exactly where it was.
                    Some(path) => {
                        self.close_after_save.entry(path).or_default().push(view);
                        self.save_tab(index, w, false, true);
                    }
                    // A tab of find results: saving it saves the files changed
                    // through it, and it closes once every one of them is on
                    // disk (`FileSaved` asks `would_lose_work` again).
                    None if self.results_doc(view).is_some() => {
                        let Some(results) = self.results_doc(view) else { return };
                        let saved = self.save_links(results, w);
                        for path in &saved {
                            self.close_after_save.entry(path.clone()).or_default().push(view);
                        }
                        if saved.is_empty() {
                            self.apply(Action::CloseView(view), w);
                        }
                    }
                    // Untitled: it has nowhere to go until the user says where,
                    // and cancelling that dialog cancels the close with it.
                    None => {
                        let Some(doc) = self.views.get(&view).map(|v| v.doc) else {
                            return;
                        };
                        self.save_as_dialog(w, doc, Some(view));
                    }
                }
            }
            Action::CloseOtherTabs { keep, force } => {
                // Back to front: closing shifts every later index. Without
                // `force` a tab whose work would be lost stays — "close others"
                // is a tidying gesture, not a way to lose work.
                //
                // Which is `would_lose_work`, the same question closing one tab
                // asks, and not merely "is it dirty": a scratch buffer someone
                // typed in and emptied again is dirty and holds nothing, and a
                // second view of a rope another tab still shows loses nothing
                // either. Both used to survive a tidy-up that was asked to take
                // them, and the second one left the thing being tidied behind.
                let keep_id = self.win().tabs.get(keep).map(|t| t.id);
                for index in (0..self.win().tabs.len()).rev() {
                    let id = self.win().tabs[index].id;
                    if Some(id) == keep_id {
                        continue;
                    }
                    if !force && self.would_lose_work(id) {
                        continue;
                    }
                    self.close_tab(index, w);
                }
                self.win_mut().active_tab = keep_id.and_then(|id| self.win().tabs.iter().position(|t| t.id == id));
            }
            Action::CloseAllTabs => {
                let at_risk: Vec<String> = self
                    .win()
                    .tabs
                    .iter()
                    .filter(|tab| self.would_lose_work(tab.id))
                    .filter_map(|tab| self.doc_of(tab.id).map(|doc| doc.title()))
                    .collect();
                if at_risk.is_empty() {
                    self.apply(Action::CloseAllTabsNow { save: false }, w);
                    return;
                }
                let mut question = dialog::Dialog::confirm(
                    "Unsaved changes",
                    "Save the changes to these before closing them?",
                    dialog::Button::new("Save", Action::CloseAllTabsNow { save: true }),
                )
                .about(at_risk);
                question.buttons.insert(1, dialog::Button::new("Don't Save", Action::CloseAllTabsNow { save: false }));
                question.default = 0;
                question.cancel = 2;
                self.ask(question);
            }
            Action::CloseAllTabsNow { save } => {
                let views: Vec<TabId> = self.win().tabs.iter().map(|tab| tab.id).collect();
                for view in views {
                    // The last of its views: closing the clones before it is
                    // what makes it the last, so it is asked as each goes.
                    match save && self.would_lose_work(view) {
                        true => self.apply(Action::SaveAndCloseView(view), w),
                        false => {
                            if let Some((_, index)) = self.locate_view(view) {
                                self.close_tab(index, w);
                            }
                        }
                    }
                }
            }
            Action::SaveTab { index, format } => self.save_tab(index, w, false, format),
            Action::SaveAllTabs => {
                // Only tabs that have a file and something to write: an
                // untitled buffer would pop a dialog per tab. A tab of results
                // writes the files it changed.
                for index in 0..self.win().tabs.len() {
                    let Some(tab) = self.win().tabs.get(index).map(|t| t.id) else { continue };
                    if let Some(results) = self.results_doc(tab) {
                        self.save_links(results, w);
                        continue;
                    }
                    let has_file = self
                        .doc_of(tab)
                        .map(|d| d.path.is_some() && d.is_dirty())
                        .unwrap_or(false);
                    if has_file {
                        self.save_tab(index, w, false, true);
                    }
                }
            }
            Action::CloneTab(index) => {
                let Some(view) = self.win()
                    .tabs
                    .get(index)
                    .map(|t| t.id)
                    .and_then(|t| self.views.get(&t))
                    .cloned()
                else {
                    return;
                };
                let doc = view.doc;
                self.open_doc_tab(doc);
                // Same place in the same document: a clone is a second view
                // onto it, not a fresh open.
                if let Some(id) = self.active_tab_id() {
                    self.views.insert(id, view);
                }
            }
            Action::TabToNewWindow(index) => self.tab_to_new_window(index, w),
            Action::DropTab(index) => {
                let Some(view) = self.win().tabs.get(index).map(|t| t.id) else {
                    return;
                };
                if !self.tab_can_leave() {
                    return;
                }
                self.pending_drop = Some(PendingDrop {
                    what: Dropped::Tab(view),
                    from: self.win().id,
                    at: std::time::Instant::now(),
                });
            }
            Action::DropPaths(paths) => {
                if paths.is_empty() {
                    return;
                }
                self.pending_drop = Some(PendingDrop {
                    what: Dropped::Paths(paths),
                    from: self.win().id,
                    at: std::time::Instant::now(),
                });
            }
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
            Action::TakeDropped(to) => {
                let Some(drop) = self.pending_drop.take() else { return };
                // Back over the window it came from: it never left.
                if drop.from == to {
                    return;
                }
                match drop.what {
                    Dropped::Tab(view) => self.move_view_to_window(view, to, w),
                    Dropped::Paths(paths) => self.take_paths(paths, to, w),
                }
            }
            Action::DropGaveUp => {
                let Some(drop) = self.pending_drop.take() else { return };
                match drop.what {
                    Dropped::Tab(view) => {
                        let Some((window, index)) = self.locate_view(view) else {
                            return;
                        };
                        // A window whose only tab was dropped on the desktop
                        // would be an empty shell and a new window saying the
                        // same thing.
                        if self.win_by(window).map(|w| w.tabs.len()).unwrap_or(0) < 2 {
                            return;
                        }
                        self.window = window;
                        self.tab_to_new_window(index, w);
                    }
                    // Rows dropped where no window is: a window is what they
                    // were dropped *into*, so one is opened for them. The same
                    // answer a tab gets, and the same one the desktop gives when
                    // a folder is dropped on a program that is not running —
                    // and the same one rows let go of over the window they came
                    // from get, which is why it is one arm and not two.
                    Dropped::Paths(paths) => self.apply(Action::PathsToNewWindow(paths), w),
                }
            }
            Action::NewWindow => {
                let id = self.open_window();
                self.window = id;
            }
            Action::FocusWindow(id) => {
                if self.win_by(id).is_some() {
                    self.window = id;
                    // And it is the most recent, which is what says where the
                    // tabs of a window that closes go. Sent by the frame loop
                    // once per window per frame, so this must stay a walk of a
                    // handful of ids and nothing more.
                    if self.focus_order.first() != Some(&id) {
                        self.focus_order.retain(|other| *other != id);
                        self.focus_order.insert(0, id);
                    }
                }
            }
            Action::CloseWindow(id) => self.close_window(id, w),
            Action::WindowGeometry(id, geometry) => {
                if let Some(win) = self.windows.iter_mut().find(|win| win.id == id) {
                    win.geometry = geometry;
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
            Action::ToggleFullscreen(id) => {
                if let Some(win) = self.win_by_mut(id) {
                    win.fullscreen = !win.fullscreen;
                    let now = win.fullscreen;
                    self.should_fullscreen = Some((id, now));
                }
            }
            // This window's stack: a tab closed here comes back here, and a
            // window with nothing to undo says so rather than reaching into
            // the one next door.
            Action::ReopenClosedTab => match self.win_mut().closed.pop() {
                None => self.set_status("no recently closed file"),
                // Git output comes back the way a restart brings it back: the
                // command run again, so the tab says what is true now rather
                // than what it said when it was shut.
                Some(session::ClosedSession { git: Some(git), view, .. }) => {
                    self.restore_git_tab(git, &view, w)
                }
                Some(session::ClosedSession { path: Some(path), view, .. }) => {
                    // The view goes in first: the read is asynchronous, and by
                    // the time the file lands the only place that remembers
                    // where the tab was looking is here.
                    self.reopening.insert(path.clone(), view);
                    self.open_path(path, w);
                }
                // Neither a path nor a command: nothing is ever pushed like
                // this, and an old session file that says so is skipped.
                Some(_) => self.set_status("no recently closed file"),
            },
            Action::ReloadTab(index) => self.reload_tab(index, w),
            Action::PathMoved { from, to } => self.retarget(&from, &to, w),
            Action::SavedAs { doc, path, close } => self.saved_as(doc, path, close, w),
            Action::FileGone { path } => {
                // Our own write is about to put it back, and says so itself.
                if self.is_saving(&path) {
                    return;
                }
                if let Some(doc) = self.doc_by_path(&path).and_then(|id| self.docs.get_mut(id)) {
                    doc.gone = true;
                }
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
            Action::RevertHunk(view) => self.ask_base_hunks(view, w),
            Action::SetEncoding { view, encoding, reopen, confirmed } => {
                self.set_encoding(view, encoding, reopen, confirmed, w)
            }
            Action::BaseHunks { view, version, hunks } => self.revert_hunks(view, version, hunks, w),
            Action::ReloadPath(path) => {
                self.conflicts.remove(&path);
                if self.doc_by_path(&path).is_some() {
                    // The buffer differs from the disk on purpose here — that
                    // is what was asked about — so the answer is wanted
                    // whatever the file holds, and worth complaining about if
                    // it cannot be read.
                    let encoding = self.encoding_of(&path);
                    let was = self.text_of(&path);
                    w.fs.revert_file(path, self.reads_binaries(), encoding, was);
                }
            }
            Action::MoveTab { from, to } => {
                if from < self.win().tabs.len() && to < self.win().tabs.len() && from != to {
                    let tab = self.win_mut().tabs.remove(from);
                    self.win_mut().tabs.insert(to, tab);
                    self.win_mut().active_tab = Some(to);
                }
            }
            Action::ScrollTabs { dx } => {
                let at = self.win().tab_scroll;
                self.win_mut().tab_scroll = (at + dx).max(0.0);
            }
            Action::NewFile => self.open_blank(),
            Action::ShowLog => self.show_log(),
            Action::ShowOutline(view) => self.show_outline(view, w),
            Action::OpenAnything(prefix) => {
                let rows = palette::Palette::file_rows(&self.open_paths(), &self.folders());
                self.win_mut().palette = Some(palette::Palette::anything(prefix, rows));
                self.walk_anything(w);
            }
            Action::GoAnywhere { path, rest } => self.go_anywhere(path, rest, w),
            Action::ExpandSelection(view) => self.expand_selection(view),
            Action::ShrinkSelection(view) => self.shrink_selection(view),
            Action::Acknowledgements => {
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(Action::ShowText {
                        label: "Acknowledgements".to_string(),
                        text: crate::user::color_scheme::acknowledgements(),
                        syntax: Some(std::sync::Arc::from("Markdown")),
                    });
                });
            }
            Action::ShowText { label, text, syntax } => {
                // Asked for twice is the same answer twice, and a second tab
                // saying it is a second tab to close. The fourth rule has
                // nothing to say about a buffer with no file under it, but the
                // habit it describes is the right one here too: go to the one
                // that is already open.
                if let Some(open) = self
                    .docs
                    .iter()
                    .find(|(_, doc)| doc.path.is_none() && doc.label.as_deref() == Some(&label))
                    .map(|(id, _)| id)
                {
                    self.focus_doc(open);
                    return;
                }
                let mut document = Document::new(None, Rope::from_str(&text));
                document.label = Some(label);
                document.syntax_choice = syntax;
                document.read_only = true;
                let id = self.docs.insert(document);
                self.open_doc_tab(id);
                self.request_highlight(id, w);
            }
            Action::OpenNew(path) => {
                if let Some(doc) = self.doc_by_path(&path) {
                    self.focus_doc(doc);
                    return;
                }
                let mut document = Document::new(Some(path.clone()), Rope::new());
                // Nothing on disk yet: the buffer is the only copy.
                document.gone = true;
                w.ipc.claim(path);
                let doc = self.docs.insert(document);
                self.open_doc_tab(doc);
                self.request_highlight(doc, w);
                self.sync_doc_watches(w);
            }
            Action::RestoreBuffer { path, text } => match path {
                // Its file is the wrong text — the session file has the newer
                // one — so the claim still happens and the read does not: the
                // text is put down when the claim comes back.
                Some(path) => {
                    let path = self.real_path(path);
                    // One file, one buffer: a second window's tab onto the
                    // same file is a second view of the text already restored,
                    // never a second copy of it.
                    if self.doc_by_path(&path).is_none() {
                        self.restoring.insert(path.clone(), text);
                    }
                    self.open_path(path, w);
                }
                // Nothing on disk ever held this. It is a document the moment
                // it is made, and unsaved from the first frame.
                None => {
                    let doc = self.docs.insert(Document::new(None, Rope::from_str(&text)));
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
            Action::OpenPaths(paths) => {
                for path in paths {
                    // Folders have no tab to open; opening one means showing
                    // what is in it. The listing that put the row there says
                    // which it is; anything else is a path somebody clicked.
                    if self.tree_cache.is_listed_dir(&path).unwrap_or_else(|| path.is_dir()) {
                        self.apply(Action::ToggleDir { root: None, path }, w);
                    } else {
                        self.open_path(path, w);
                    }
                }
            }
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
                    }
            }
            Action::WordLocated { request, path, at } => {
                let Some(chase) = self.chases.remove(&request) else {
                    return;
                };
                match at {
                    Some((line, character)) => self.chase_hover(chase, path, line, character, w),
                    // The declaration does not mention the word after all, so
                    // it came from somewhere else in the project — which is
                    // the other question.
                    None => self.chase_by_name(chase, w),
                }
            }
            Action::PathsResolved { found, missed } => {
                // Say what did not resolve rather than letting a typo look
                // like the key did nothing — and say it first, so that a
                // status the opening below sets is the one left standing.
                self.set_status(match (found.is_empty(), missed.is_empty()) {
                    (true, true) => "nothing under the cursor to open".to_string(),
                    (_, false) => format!("no such file: {}", missed.join(", ")),
                    _ => String::new(),
                });
                for item in found {
                    // A folder is not a tab: showing it means showing what is
                    // in it, which is the tree. A file with a place named in
                    // it opens at that place; without one it simply opens.
                    if item.dir {
                        self.apply(Action::RevealInTree(item.path), w);
                    } else if let Some(line) = item.line {
                        self.apply(
                            Action::RevealLocation {
                                path: item.path,
                                line: line.saturating_sub(1),
                                col: item.col.unwrap_or(1).saturating_sub(1),
                                utf16: false,
                                from: None,
                            },
                            w,
                        );
                    } else {
                        self.open_path(item.path, w);
                    }
                }
            }
            Action::OpenInNewWindow(path) => {
                // A second shell in this process, not a second process — so a
                // file this window already holds opens in the new one as a
                // *clone*: the same rope, its own carets and scroll, editable
                // on whichever screen the window is dragged to.
                //
                // Taken before the window exists: a clone of something on
                // screen opens where you were reading it, exactly as cloning
                // into a tab does.
                let carried = path
                    .as_deref()
                    .map(|p| self.real_path(p.to_path_buf()))
                    .and_then(|p| self.doc_by_path(&p))
                    .and_then(|doc| self.tab_of_doc(doc))
                    .and_then(|index| self.win().tabs.get(index))
                    .and_then(|tab| self.views.get(&tab.id))
                    .cloned();
                self.window = self.open_window();
                if let Some(path) = path {
                    self.open_path(path, w);
                }
                if let (Some(view), Some(id)) = (carried, self.active_tab_id())
                    && self.views.get(&id).map(|v| v.doc) == Some(view.doc) {
                        self.views.insert(id, view);
                    }
            }
            Action::OsOpen(paths) => crate::workers::os::open(&w.actions, paths),
            Action::OsOpenUrl(url) => crate::workers::os::open_url(&w.actions, url),
            Action::OsOpenWith(paths) => crate::workers::os::open_with(&w.actions, paths),
            Action::OpenInBrowser(paths) => {
                let browser = self.settings().browser.trim().to_string();
                for path in paths {
                    let url = paths::file_url(&path);
                    match browser.is_empty() {
                        true => crate::workers::os::open_url(&w.actions, url),
                        false => crate::workers::os::run_tool(&w.actions, vec![browser.clone(), url], browser.clone()),
                    }
                }
            }
            Action::RunTool { name, paths } => {
                let Some(tool) = self.settings().tools.iter().find(|t| t.name == name).cloned() else {
                    self.set_status(format!("no tool named {name} in settings.json"));
                    return;
                };
                for path in paths {
                    let argv = tool.argv_for(&path);
                    if argv.is_empty() {
                        self.set_status(format!("{name}: its argv is empty"));
                        return;
                    }
                    crate::workers::os::run_tool(&w.actions, argv, name.clone());
                }
            }
            Action::RevealInFileManager(paths) => crate::workers::os::reveal(&w.actions, paths),
            // A symbol out of the list: go there, then mark the name that was
            // landed on. The jump is `RevealLocation` — the one way a place in
            // a file is reached — and the mark is what is left behind once the
            // list has gone, so the answer to "where is it" is still on screen
            // when the thing that asked has closed.
            Action::GotoSymbol {
                path,
                line,
                character,
                end_line,
                end_character,
                from,
            } => {
                self.apply(
                    Action::RevealLocation {
                        path: path.clone(),
                        line,
                        col: character,
                        utf16: true,
                        // A symbol out of the list came from the server the
                        // list was asked of, and the file it is in belongs to
                        // that server — the same as a definition.
                        from: from.clone(),
                    },
                    w,
                );
                let path = self.real_path(path);
                let found = self
                    .doc_by_path(&path)
                    .and_then(|doc| Some((doc, self.tab_of_doc(doc)?)))
                    .and_then(|(doc, index)| Some((doc, self.win().tabs.get(index)?.id)));
                if let Some((doc, view)) = found
                    && let Some(document) = self.docs.get(doc) {
                        let start = document.char_of_lsp(line, character);
                        let end = document.char_of_lsp(end_line, end_character).max(start);
                        let version = document.version;
                        self.win_mut().marked_symbol = Some(crate::state::popup::SymbolMark {
                            view,
                            start,
                            end,
                            version,
                        });
                    }
            }
            Action::ClearSymbolMark => self.win_mut().marked_symbol = None,
            Action::RevealLocation { path, line, col, utf16, from } => {
                // The same spelling `open_path` will use, or the jump would
                // look for a document filed under the canonical name and find
                // nothing.
                let path = self.real_path(path);
                // Before the open, because a file already read is announced
                // inside it and the announcement is what this is for.
                self.referred = from.map(|root| (path.clone(), root));
                self.pending_goto = Some((path.clone(), line, col, utf16));
                self.open_path(path, w);
                self.resolve_pending_goto();
            }
            Action::OpenFileDialog => {
                // Dialogs block; never on the UI thread.
                let tx = w.actions.clone();
                let start = self.cwd();
                ask_the_desktop(move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.pick_file() {
                        let _ = tx.send(Action::OpenPath(path));
                    }
                });
            }
            Action::AskForFolder(then) => {
                let tx = w.actions.clone();
                let start = self.cwd();
                ask_the_desktop(move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    // Cancelled is cancelled: no folder, and `then` goes out of
                    // scope with the thread rather than waiting somewhere for a
                    // folder it was never told about.
                    if let Some(path) = dialog.pick_folder() {
                        let _ = tx.send(Action::AddTreeRoot(path));
                        let _ = tx.send(*then);
                    }
                });
            }
            Action::OpenFolderDialog => {
                let tx = w.actions.clone();
                let start = self.cwd();
                ask_the_desktop(move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.pick_folder() {
                        let _ = tx.send(Action::OpenFolder(path));
                    }
                });
            }
            Action::OpenFolder(root) => {
                // Reset *and* add, in that order, and the adding is the same
                // `AddTreeRoot` every other route uses — there is no second
                // way to put a folder on the sidebar. Only this one closes
                // what was there, and only because the user asked for it by
                // name: "work on this instead" is a thing to be able to say,
                // and it is the one thing adding cannot express.
                //
                // Through `RemoveTreeRoot` per root rather than
                // `FileTree::reset`, so each one unwinds the way closing a
                // folder always does: its watches come down, and the servers
                // rooted at it go with the last file that leaves them.
                for root in self.tree().roots().to_vec() {
                    self.apply(Action::RemoveTreeRoot(root), w);
                }
                self.apply(Action::AddTreeRoot(root), w);
            }
            Action::Save { format } => self.save_active(w, false, format),
            Action::SaveAs => self.save_active(w, true, true),
            Action::SetLanguage(language) => {
                if let Some(id) = self.active_tab_id().and_then(|t| self.views.get(&t)).map(|v| v.doc)
                {
                    if let Some(doc) = self.docs.get_mut(id) {
                        doc.language = language;
                        doc.highlights.stale();
                        doc.dirty.everything_from(0);
                    }
                    self.request_highlight(id, w);
                }
            }
            Action::SetSyntax(name) => {
                if let Some(id) = self.reported_doc_id() {
                    if let Some(doc) = self.docs.get_mut(id) {
                        doc.syntax_choice = name;
                        doc.chosen.syntax = true;
                        doc.highlights.stale();
                        doc.dirty.everything_from(0);
                    }
                    self.request_highlight(id, w);
                    // Its lines in a tab of results are coloured as it is.
                    for results in self.linking_docs(id) {
                        if let Some(doc) = self.docs.get_mut(results) {
                            doc.highlights.stale();
                        }
                        self.request_highlight(results, w);
                    }
                }
            }
            Action::PinSyntax(name) => {
                let Some(key) = self.reported_doc_id().and_then(|id| {
                    self.docs.get(id).and_then(|d| pin_key(d.path.as_deref()))
                }) else {
                    self.set_status("nothing to pin: this buffer has no file");
                    return;
                };
                match &name {
                    Some(name) => {
                        let name = name.to_string();
                        self.settings_mut().syntax_by_extension.insert(key.clone(), name.clone());
                        self.set_status(format!("{key} opens as {name}"));
                    }
                    None => {
                        self.settings_mut().syntax_by_extension.remove(&key);
                        self.set_status(format!("{key} opens as whatever it looks like"));
                    }
                }
                // A pin is about an extension, so it is about every file that
                // has it — including, very often, the one that is open in
                // another tab. Bounded by the documents open, and only when
                // somebody sets a pin.
                self.recolour_all(w);
            }
            Action::ToggleSyntaxWrap(syntax) => {
                // The resolved answer flipped, and written only where it
                // differs from the settings; an entry left saying nothing goes.
                let settings = self.settings();
                let on = !crate::user::session::ViewPrefs::default().word_wrap(settings, Some(&syntax));
                let said = crate::user::session::opinion(on, settings.word_wrap);
                let entries = &mut self.settings_mut().view_by_syntax;
                entries.entry(syntax.clone()).or_default().word_wrap = said;
                if entries.get(&syntax).is_some_and(|prefs| prefs.is_empty()) {
                    entries.remove(&syntax);
                }
                self.set_status(format!("{syntax} files {} wrap", if on { "now" } else { "no longer" }));
            }
            Action::ToggleAutoEdit { syntax, setting } => {
                // A flip of the *resolved* answer, like every other toggle: the
                // language is listed when it should stop doing this and taken
                // out again when it should. Nothing is written down to say a
                // language agrees with the switch — that is the switch's job,
                // and a language that agreed in writing would stop following it
                // the day it moved.
                let on = self.settings().auto_edits(Some(&syntax));
                let Some(currently) = on.get(&setting) else {
                    self.set_status(format!("no such setting: {setting}"));
                    return;
                };
                let off = self.settings_mut().auto_edits_off.entry(syntax.clone()).or_default();
                match currently {
                    true => off.push(setting.clone()),
                    false => off.retain(|entry| entry != &setting),
                }
                // A language with nothing to say about any of them is not an
                // entry: an empty list in the file is a line that says nothing.
                if off.is_empty() {
                    self.settings_mut().auto_edits_off.remove(&syntax);
                }
                let now = match currently {
                    true => "off",
                    false => "on",
                };
                self.set_status(format!("{setting} is {now} in {syntax}"));
            }
            Action::SetSyntaxIndent { syntax, tabs } => {
                self.settings_mut().indent_by_syntax.entry(syntax.clone()).or_default().tabs = tabs;
                self.forget_empty_indent(&syntax);
                self.set_status(match tabs {
                    Some(true) => format!("{syntax} files indent with tabs"),
                    Some(false) => format!("{syntax} files indent with spaces"),
                    None => format!("{syntax} files indent however they are written"),
                });
            }
            Action::SetSyntaxTabWidth { syntax, width } => {
                self.settings_mut().indent_by_syntax.entry(syntax.clone()).or_default().width =
                    width.map(|width| width.clamp(1, 16));
                self.forget_empty_indent(&syntax);
                self.set_status(match width {
                    Some(width) => format!("a tab is {width} columns in {syntax} files"),
                    None => format!("a tab in {syntax} files is as wide as anywhere else"),
                });
            }
            Action::SyntaxesListed { names, identity } => {
                self.syntax_names = names;
                self.syntaxes_identity = identity;
                self.adopt_saved_highlights();
            }

            // ---- editor --------------------------------------------------
            Action::Edit { tab, op } => self.edit(tab, op, w),
            Action::MoveCursor {
                tab,
                motion,
                extend,
            } => self.move_cursor(tab, motion, extend),
            Action::PlaceCursor { tab, pos, extend } => {
                let len = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                if let Some(view) = self.views.get_mut(&tab) {
                    view.set_cursor(pos.min(len), extend);
                }
            }
            // A modified click: another caret where it landed, or one fewer
            // when it landed on a caret that is already there.
            Action::AddCaret { tab, pos } => {
                let len = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                if let Some(view) = self.views.get_mut(&tab) {
                    view.toggle_caret(pos.min(len));
                }
            }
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
            Action::SelectAll { tab } => {
                let len = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                if let Some(view) = self.views.get_mut(&tab) {
                    // One selection over everything: extra carets have nothing
                    // left to point at once the whole document is selected.
                    view.set_carets(vec![Caret {
                        cursor: len,
                        anchor: 0,
                        goal_col: None,
                        primary: true,
                    }]);
                }
            }
            // From the start of the first line touched to the start of the one
            // after the last, so a pressed-again chord grows the selection by a
            // line and Cut takes the terminator with it.
            Action::ExtendCursor { tab, pos } => {
                let len = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                if let Some(view) = self.views.get_mut(&tab) {
                    // Only the primary end moves: a drag that began as a new
                    // caret must not swallow the carets already placed.
                    let carets = view
                        .carets()
                        .iter()
                        .map(|c| {
                            if c.primary {
                                Caret {
                                    cursor: pos.min(len),
                                    ..*c
                                }
                            } else {
                                *c
                            }
                        })
                        .collect();
                    view.set_carets(carets);
                }
            }
            // A drag down the line numbers. Which line the press was on is read
            // back out of the caret rather than remembered anywhere: a downward
            // selection anchors at the start of that line, an upward one at the
            // start of the line after it, so the origin survives the drag
            // crossing back over where it began.
            Action::ExtendCursorLines { tab, pos } => {
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    let text = &doc.text;
                    let len = doc.len_chars();
                    let last = text.len_lines().saturating_sub(1);
                    let start_of = |line: usize| text.line_to_char(line.min(last));
                    // The start of the line after, which is what takes the
                    // terminator with the line — or the end of the document,
                    // which is where the last line stops.
                    // Through the fold a line heads, for the same reason
                    // `SelectLine` goes through it: the gutter is a column of
                    // rows, and a folded block is one row.
                    let after = |line: usize| {
                        let line = view.folds.fold_at(line).unwrap_or(line);
                        if line < last {
                            text.line_to_char(line + 1)
                        } else {
                            len
                        }
                    };
                    let at = text.char_to_line(pos.min(len));
                    Some(
                        view.carets()
                            .iter()
                            .map(|caret| {
                                // Only the primary end moves: the carets a
                                // modified click placed stay where they are.
                                if !caret.primary {
                                    return *caret;
                                }
                                let anchored = text.char_to_line(caret.anchor.min(len));
                                let origin = if caret.cursor >= caret.anchor {
                                    anchored
                                } else {
                                    anchored.saturating_sub(1)
                                };
                                let (anchor, cursor) = if at >= origin {
                                    (start_of(origin), after(at))
                                } else {
                                    (after(origin), start_of(at))
                                };
                                Caret {
                                    anchor,
                                    cursor,
                                    goal_col: None,
                                    primary: true,
                                }
                            })
                            .collect::<Vec<_>>(),
                    )
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
            }
            // Exactly `ExtendCursorLines`, in words instead of lines: the same
            // "origin, then wherever the pointer is now, whole units, either
            // direction" shape, because it is the same gesture at a different
            // grain. What a drag out of a double click means.
            Action::ExtendCursorWords { tab, pos } => {
                let separators = self.settings().word_separators.clone();
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    let text = &doc.text;
                    let len = doc.len_chars();
                    let (at_start, at_end) = word_or_blank_at(text, pos.min(len), &separators);
                    Some(
                        view.carets()
                            .iter()
                            .map(|caret| {
                                // Only the primary end moves: the carets a
                                // modified click placed stay where they are.
                                if !caret.primary {
                                    return *caret;
                                }
                                // Where the double click landed. Dragging left,
                                // the anchor sits at the *end* of that word, so
                                // the character before it is the one inside it.
                                let anchored = if caret.cursor >= caret.anchor {
                                    caret.anchor.min(len)
                                } else {
                                    caret.anchor.min(len).saturating_sub(1)
                                };
                                let (from, to) = word_or_blank_at(text, anchored, &separators);
                                let (anchor, cursor) = if at_end >= to {
                                    (from, at_end)
                                } else {
                                    (to, at_start)
                                };
                                Caret {
                                    anchor,
                                    cursor,
                                    goal_col: None,
                                    primary: true,
                                }
                            })
                            .collect::<Vec<_>>(),
                    )
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
            }
            // Pointed at a character, the word there and only there; otherwise
            // every caret takes the word it sits in.
            Action::SelectWord { tab, pos, add } => {
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    let pick = |pos: usize, primary: bool| {
                        let (start, end) = word_or_blank_at(&doc.text, pos, &self.settings().word_separators);
                        Caret {
                            anchor: start,
                            cursor: end,
                            goal_col: None,
                            primary,
                        }
                    };
                    Some(match pos {
                        Some(pos) => added(view, add, pick(pos, true)),
                        None => view
                            .carets()
                            .iter()
                            .map(|c| pick(c.cursor, c.primary))
                            .collect(),
                    })
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
            }
            // Find what is selected somewhere else and select that too. The
            // work is in `occurrences`; this only hands it the rope.
            Action::SelectOccurrence { tab, mode } => {
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    occurrences(&doc.text, view, mode, &self.settings().word_separators)
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
            }
            Action::SelectLine { tab, pos, add } => {
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    let len = doc.len_chars();
                    // A pointed-at character means that one line; otherwise
                    // every caret grows over the lines it touches.
                    let picked = pos.map(|pos| Caret::at(pos.min(len)));
                    let carets: &[Caret] = match &picked {
                        Some(caret) => std::slice::from_ref(caret),
                        None => view.carets(),
                    };
                    let grown: Vec<Caret> = carets
                        .iter()
                        .map(|caret| {
                            let (start, end) = caret.range();
                            let first = doc.text.char_to_line(start.min(len));
                            let last = doc.text.char_to_line(end.min(len));
                            // A folded block is one row, and a row is what the
                            // user is selecting: taking its head line alone
                            // would select a signature and leave the body
                            // behind, which is the thing that goes wrong the
                            // moment the selection is cut.
                            let last = view.folds.fold_at(last).unwrap_or(last);
                            let from = doc.text.line_to_char(first);
                            // Ending at the next line's start is what makes
                            // a repeated chord take one more line each time.
                            let to = if last + 1 < doc.text.len_lines() {
                                doc.text.line_to_char(last + 1)
                            } else {
                                len
                            };
                            Caret {
                                anchor: from,
                                cursor: to,
                                goal_col: None,
                                primary: caret.primary,
                            }
                        })
                        .collect();
                    Some(match (pos, grown.first()) {
                        (Some(_), Some(one)) => added(view, add, *one),
                        _ => grown,
                    })
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
            }
            Action::Fold { tab, at, how } => self.fold(tab, at, how),
            Action::UnfoldAll { tab } => self.refold(tab, |folds, _, _, _| folds.clear()),
            Action::NextDiagnostic { tab, severity, back } => {
                self.go_to_diagnostic(tab, severity, back)
            }
            Action::NextMisspelling { tab, back } => self.go_to_misspelling(tab, back),
            Action::SwitchCompanion(view) => {
                let Some(path) = self.doc_of(view).and_then(|d| d.path.clone()) else {
                    self.set_status("no file: nothing goes with it");
                    return;
                };
                let candidates = paths::companions(&path);
                match candidates.is_empty() {
                    true => self.set_status("no companion file for this kind of file"),
                    false => w.fs.companion(path, candidates),
                }
            }
            Action::CompanionFound { from, found } => match found {
                Some(path) => self.open_path(path, w),
                None => {
                    let name = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.set_status(format!("no companion file for {name}"));
                }
            },
            Action::Undo { tab } => self.undo_redo(tab, true, w),
            Action::Redo { tab } => self.undo_redo(tab, false, w),
            Action::LspQuery { view, kind, at, auto } => {
                // What this kind of question needs beyond the position, worked
                // out from the view it is about: what is selected, and how the
                // file is indented. The command that resolved to this knows
                // none of that, and should not have to.
                let detail = self.ask_detail(view, kind, at);
                self.lsp_query(
                    view,
                    Question { kind, at, auto, detail, save: false, chase: None },
                    w,
                )
            }
            // The formatter has had its say; the popup that was waiting for it
            // can be built now, out of one document instead of two.
            Action::Formatted { request, markdown } => {
                let Some(ask) = self.asks.remove(&request) else {
                    return;
                };
                self.show_answer(ask, markdown, w);
            }
            // And the other formatter's say: a whole document, laid out by the
            // tool the project itself uses.
            Action::LaidOut { request, laid } => self.laid_out(request, laid, w),
            Action::LayOut { view } => self.lay_out(view, w),
            Action::ClosePopup => self.close_popup(w),
            Action::CloseAllPopups => self.close_popups_from(0, w),
            Action::PinPopup { view } => {
                if let Some(popup) = self.win_mut().popups.iter_mut().find(|p| p.id == view) {
                    popup.transient = false;
                }
            }
            Action::ResizePopup { view, w } => {
                if let Some(popup) = self.win_mut().popups.iter_mut().find(|p| p.id == view) {
                    popup.width = Some(w);
                }
                // How wide a popup may get is a preference, not a property of
                // the one that happened to be dragged: `settings.json`
                // remembers it, and the next hover opens no wider than this —
                // narrower whenever it has less to show. There is no height to
                // remember: a popup is as tall as its answer, or as tall as the
                // screen leaves room for.
                self.metrics_mut().popup_width = Some(w);
            }
            Action::ClosePopupsOf { view } => {
                if let Some(index) = self.win().popups.iter().position(|p| p.origin == view) {
                    self.close_popups_from(index, w);
                }
            }
            Action::OfferInstall { view } => self.offer_install(view, w),
            Action::PickServer { view, index } => self.pick_server(view, index),
            Action::LspServer { view, op } => self.lsp_server(view, op, w),
            Action::LspLog { server, language, root, log } => self.show_lsp_log(server, language, root, log, w),
            Action::LspQuestion { asked, message, choices } => self.ask_for_server(asked, message, choices, w),
            Action::LspAnswer { asked, choice } => w.lsp.answer(asked, choice),
            Action::LspProcessEnded(pid) => self.forget_server_questions(pid),
            Action::UpdateSyntaxes => self.update_syntaxes(w),
            Action::RunShelf { view } => self.run_shelf(view, w),
            Action::StopShelf { view } => self.stop_shelf(view),
            Action::DismissShelf { view } => {
                // Escape on a find that has not been accepted is *put it
                // back*: the row moved the view while it was being typed in,
                // and the key pressed to close it is the key pressed to mean
                // "I did not mean this". Once something has been accepted —
                // Enter, Next, a replacement — the origin is gone and closing
                // the row leaves the reader wherever the search took them.
                let origin = self
                    .shelves
                    .get(&view)
                    .and_then(|s| s.buffer())
                    .and_then(|b| b.origin.clone());
                if let Some(origin) = origin {
                    self.restore(view, origin);
                }
                self.shelves.remove(&view);
                // Nothing is looking for anything here any more, so nothing is
                // banded, marked or counted. The answer goes with the row that
                // asked for it rather than being left to be drawn over the
                // next search.
                if let Some(editor) = self.views.get_mut(&view) {
                    editor.matches.clear();
                }
            }
            Action::InstallOutput { job, line } => self.append_to_job(job, &line, w),
            Action::InstallFinished { job, ok, detail } => match job {
                Job::Server(language) => self.install_finished(language, ok, &detail, w),
                Job::Syntaxes => self.syntaxes_finished(ok, &detail, w),
            },
            // Scroll offsets are whole lines and whole columns, wherever they
            // come from: a fractional offset is a half-drawn row, and the
            // caret ends up a line off from where the pointer is.
            Action::Scroll { tab, dx, dy } => {
                let max = self.max_scroll_line(tab);
                let max_row = self.max_scroll_row(tab, max);
                let whole = self.whole_rows();
                // Where `dy` rows from here lands. Wrapped, that is a walk of
                // the lines it passes — the same walk the widget did to work
                // out what to ask for — and unwrapped it is the addition it
                // has always been.
                let stepped = self.stepped(tab, whole(dy));
                let mut moved = false;
                if let Some(view) = self.views.get_mut(&tab) {
                    // Where it stops is a *pair*: past the last line is the
                    // furthest row of the line it stops on, not the row the
                    // walk had reached in the line after it. The two clamped
                    // apart is a view showing rows a different line has.
                    let (mut y, row) = crate::tabs::editor::clamp_scroll(stepped, (max, max_row));
                    y = y.max(0.0);
                    let x = whole(view.scroll_x + dx).max(0.0);
                    moved = y != view.scroll_y || row != view.scroll_row || x != view.scroll_x;
                    view.scroll_y = y;
                    view.scroll_row = row;
                    view.scroll_x = x;
                    view.follow_cursor = false;
                    view.center_cursor = false;
                }
                self.scrolled(tab, moved, w);
            }
            Action::ScrollTo { tab, y, x, follow } => {
                let max = self.max_scroll_line(tab);
                let max_row = self.max_scroll_row(tab, max);
                let whole = self.whole_rows();
                let at = self.at_line_position(tab, y);
                let smooth = self.settings().smooth_scrolling;
                let mut moved = false;
                if let Some(view) = self.views.get_mut(&tab) {
                    // Wrapped, `y` can be part way through a line — the rail
                    // moving through one worth a screenful — and where that
                    // lands is a row of it, clamped as a pair the way `Scroll`
                    // clamps.
                    let (y, row) = crate::tabs::editor::clamp_scroll(
                        match at {
                            // Whole rows drop the part of one, rather than round
                            // it up into a row the line may not have.
                            Some((y, row)) => (if smooth { y } else { y.floor() }, row),
                            None => (whole(y), 0),
                        },
                        (max, max_row),
                    );
                    let y = y.max(0.0);
                    let x = whole(x).max(0.0);
                    moved = y != view.scroll_y || x != view.scroll_x || row != view.scroll_row;
                    view.scroll_y = y;
                    view.scroll_row = row;
                    view.scroll_x = x;
                    // A scroll the user asked for is the one thing allowed to
                    // leave the caret behind; the editor's own follow keeps
                    // following. Arriving is answered either way — it happens
                    // once, and this is the scroll that did it.
                    view.follow_cursor = follow;
                    view.center_cursor = false;
                }
                self.scrolled(tab, moved, w);
            }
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
            // The window changed shape: the end of the file may now be closer
            // than the view is scrolled, so the clamp runs again.
            Action::ViewportRows { tab, rows, tail, cols } => {
                if let Some(view) = self.views.get_mut(&tab) {
                    view.rows = rows;
                    view.tail = tail;
                    view.cols = cols;
                }
                // The window is a different shape, so a view parked inside a
                // wrapped line may now be past the end of the file.
                self.clamp_scroll(tab);
            }
            Action::HighlightWindow { doc, first, last, reach } => {
                self.highlight_window(doc, first, last, reach, w);
            }
            Action::GotoLine { tab, line } => {
                let pos = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.line_range(line).0);
                if let (Some(pos), Some(view)) = (pos, self.views.get_mut(&tab)) {
                    view.set_cursor(pos, false);
                    // Arriving somewhere, rather than walking there: the line
                    // asked for goes in the middle of the view, so what is
                    // around it is on screen with it. Only where there is room
                    // — the top and the bottom of a file cannot be centred, and
                    // the clamp in `ScrollTo` sees to that.
                    view.center_cursor = true;
                }
            }

            // ---- file tree -----------------------------------------------
            // Watches follow what is on screen: one per visible directory,
            // dropped again on collapse. Nothing here walks the tree.
            Action::ToggleDir { root, path } => {
                let Some(place) = self.tree().place_in(root.as_deref(), &path) else {
                    return;
                };
                if self.tree().is_expanded(&place.root, &place.path) {
                    self.tree_mut().collapse(&place);
                } else {
                    self.tree_mut().expand(&place);
                    // The rows appear this frame from the listing we already
                    // have — no wait, no spinner. The relist behind them is
                    // what keeps "already have" from meaning "stale": while
                    // the folder was closed it was not watched, so anything
                    // could have happened in it.
                    if !self.tree_cache.has_listing(&path) {
                        self.tree_cache.waiting(&path);
                    }
                    self.list_dir(path, w);
                }
                self.sync_tree_watches(w);
            }
            Action::SelectPath { root, path, mode } => self.select_path(root, path, mode),
            Action::TreeAskDone => self.tree_mut().ask_done(),
            // The keyboard's three gestures, which are the pointer's three
            // gestures: the cursor moves and then clicks where it landed, with
            // shift making it a shift-click. So `select` stays the one place a
            // selection changes, and a run picked with the keyboard is the same
            // run the mouse would have picked.
            Action::TreeMove { back, extend } => {
                let Some(from) = self.tree_cursor_placed() else {
                    // Nothing pointed at yet: the first key lands on the first
                    // row rather than stepping off it.
                    if let Some(first) = self.tree().first_row() {
                        self.select_place(first, SelectMode::Replace);
                    }
                    return;
                };
                let to = match back {
                    true => self.tree().prev_row(&from, &self.tree_cache),
                    false => self.tree().next_row(&from, &self.tree_cache),
                };
                // At either end of the list there is nowhere to go, and the
                // cursor stays where it is rather than wrapping round.
                let Some(to) = to else { return };
                let mode = match extend {
                    true => SelectMode::Range,
                    false => SelectMode::Replace,
                };
                self.select_place(to, mode);
            }
            Action::TreeExpand => {
                let Some(at) = self.tree_cursor() else {
                    return;
                };
                // A shut folder opens where it is; an open one is stepped into,
                // which is the same key doing the same thing one level down.
                if self.tree_cache.is_dir(&at.path) && !self.tree().is_expanded(&at.root, &at.path)
                {
                    self.apply(
                        Action::ToggleDir {
                            root: Some(at.root.clone()),
                            path: at.path.clone(),
                        },
                        w,
                    );
                    // The cursor is on the folder that just opened: it has not
                    // moved, but the list under it has.
                    self.tree_mut().set_cursor(Some(at));
                    return;
                }
                if let Some(into) = self.tree().next_row(&at, &self.tree_cache) {
                    // Only downwards *into* it: a file has nothing to step into
                    // and must not walk off to the next folder.
                    if into.path.starts_with(&at.path) {
                        self.select_place(into, SelectMode::Replace);
                    }
                }
            }
            Action::TreeCollapse => {
                let Some(at) = self.tree_cursor() else {
                    return;
                };
                if self.tree().is_expanded(&at.root, &at.path) {
                    self.apply(
                        Action::ToggleDir {
                            root: Some(at.root.clone()),
                            path: at.path.clone(),
                        },
                        w,
                    );
                    self.tree_mut().set_cursor(Some(at));
                    return;
                }
                // Shut already, or a file: go up to what holds it, which is
                // how you climb out of a folder you walked into.
                if let Some(up) = self.tree().parent_row(&at) {
                    self.select_place(up, SelectMode::Replace);
                }
            }
            Action::TreeOpenSelection => {
                // Every picked row, not just the one the cursor is on: the
                // selection is what the tree acts on everywhere else, and
                // opening four files is what picking four files was for.
                let paths = self.tree().targets();
                // Folders open and shut, files open: `OpenPaths` is that rule
                // already, and it is the rule a double click has always taken.
                self.apply(Action::OpenPaths(paths), w);
            }
            Action::TreeSeek { prefix, restart } => {
                let from = match self.tree_cursor() {
                    Some(from) => from,
                    None => return,
                };
                match self.tree().seek(&from, &prefix, restart, &self.tree_cache) {
                    Some(found) => self.select_place(found, SelectMode::Replace),
                    // Say so rather than sit there: the letters went somewhere,
                    // and a tree that does not move looks like one that is not
                    // listening.
                    None => self.set_status(format!("no row starting with \"{prefix}\"")),
                }
            }
            Action::TreeSelectAll => {
                let all: Vec<Place> = self
                    .tree()
                    .rows(&self.tree_cache)
                    .iter()
                    .filter_map(|row| {
                        Some(Place::new(
                            self.tree().roots().get(row.root)?.clone(),
                            &row.entry.path,
                        ))
                    })
                    .collect();
                self.tree_mut().set_selection(all);
            }
            Action::FocusPane(pane) => {
                if pane == Pane::Sidebar {
                    // Asking for the sidebar is asking to see it: the tree is
                    // what is in it, and there is nothing else it could be
                    // showing instead.
                    self.settings_mut().sidebar_visible = true;
                }
                self.win_mut().pane = pane;
            }
            Action::RevealInTree(path) => {
                self.settings_mut().sidebar_visible = true;
                // One canonical spelling, so `starts_with` against the roots —
                // which are canonical — answers the question it looks like it
                // is answering.
                let path = self.real_path(path);
                // Nothing in the sidebar contains it: rather than fail to
                // locate what the user asked for, its folder becomes a root of
                // its own. One added row, no walk.
                if !self.tree_mut().covered(&path)
                    && let Some(dir) = path.parent().map(|p| p.to_path_buf()) {
                        self.apply(Action::AddTreeRoot(dir), w);
                    }
                // Expand every ancestor that is inside a root we already show,
                // which is a walk *up* a single path — never a walk down a tree.
                for dir in self.tree_mut().ancestors_within_roots(&path) {
                    let Some(place) = self.tree().place(&dir) else {
                        continue;
                    };
                    if self.tree_mut().expand(&place) {
                        self.tree_cache.waiting(&dir);
                        self.list_dir(dir, w);
                    }
                }
                self.sync_tree_watches(w);
                // Tinted, not selected: the user asked where a file is, not to
                // throw away the rows they had picked. The row does not exist
                // until the listings arrive, so this is a standing request the
                // panel fills when it can — it centres the row and tints it,
                // which is what says *which* row the list moved to.
                self.tree_mut()
                    .ask_for(crate::state::filetree::Ask::Locate, path);
            }
            Action::NewFileIn(dir) => self.ask_for_name(w, dir, false),
            Action::NewFolderIn(dir) => self.ask_for_name(w, dir, true),
            Action::RenamePath(path) => {
                let tx = w.actions.clone();
                let dir = path.parent().map(|p| p.to_path_buf());
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ask_the_desktop(move || {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(format!("Rename {name}"))
                        .set_file_name(&name);
                    if let Some(dir) = dir {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(to) = dialog.save_file()
                        && to != path {
                            let _ = tx.send(Action::MovePath { from: path, to });
                        }
                });
            }
            Action::DuplicatePath(path) => {
                let tx = w.actions.clone();
                let dir = path.parent().map(|p| p.to_path_buf());
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // Copies want a name of their own, so this asks for one the
                // same way a rename does — off the UI thread.
                ask_the_desktop(move || {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(format!("Duplicate {name}"))
                        .set_file_name(suggest_copy_name(&name));
                    if let Some(dir) = dir {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(to) = dialog.save_file()
                        && to != path {
                            let _ = tx.send(Action::CopyPathTo { from: path, to });
                        }
                });
            }
            Action::DeletePaths(paths) => {
                if paths.is_empty() {
                    return;
                }
                // Deleting always asks — there is no preference that turns this
                // off, because the trash is the desktop's undo and not every
                // desktop has one. Once for the whole selection, naming what is
                // in it rather than just counting, and the answer is what
                // happens to the files: the trash, which the file manager can
                // undo.
                let what = match paths.len() {
                    1 => "Move this to the trash?".to_string(),
                    many => format!("Move these {many} items to the trash?"),
                };
                let listed: Vec<String> =
                    paths.iter().map(|p| p.display().to_string()).collect();
                self.ask(
                    dialog::Dialog::confirm(
                        "Delete",
                        what,
                        dialog::Button::new("Move to Trash", Action::TrashPaths(paths)),
                    )
                    .about(listed),
                );
            }
            Action::TrashPaths(paths) => w.fs.remove(paths, false),
            Action::TrashUnavailable { paths, reason } => {
                if paths.is_empty() {
                    return;
                }
                // The second question, and the only one in the editor whose
                // answer nothing can take back: the trash would not have these,
                // so agreeing here is the file gone. It says so, it says why
                // the trash refused, and — `Dialog::confirm`, tenth rule —
                // Enter and Escape both still mean Cancel.
                let what = match paths.len() {
                    1 => format!(
                        "This cannot be moved to the trash:\n\n{reason}\n\nDelete it \
                         permanently? This cannot be undone."
                    ),
                    many => format!(
                        "{many} items cannot be moved to the trash:\n\n{reason}\n\nDelete \
                         them permanently? This cannot be undone."
                    ),
                };
                let listed: Vec<String> =
                    paths.iter().map(|p| p.display().to_string()).collect();
                self.ask(
                    dialog::Dialog::confirm(
                        "Delete Permanently",
                        what,
                        dialog::Button::new(
                            "Delete Permanently",
                            Action::DeletePathsPermanently(paths),
                        ),
                    )
                    .about(listed),
                );
            }
            Action::DeletePathsPermanently(paths) => w.fs.remove(paths, true),
            Action::PathsDeleted(paths) => self.close_deleted(&paths, w),
            Action::CreatePath { path, dir } => w.fs.create(path, dir),
            Action::MovePath { from, to } => w.fs.rename(from, to),
            Action::CopyPathTo { from, to } => w.fs.copy(from, to),
            Action::PastePaths { cut, items, conflicts, confirmed: false } => {
                self.ask_paste(cut, items, conflicts)
            }
            Action::PastePaths { cut, items, conflicts, confirmed: true } => {
                if cut {
                    // A cut is spent once it is pasted, exactly as in a file
                    // manager. `PathMoved` is what says the rows got there.
                    self.cut.clear();
                    let pasted = items
                        .iter()
                        .map(|(from, _)| from.clone())
                        .chain(conflicts.iter().map(|landing| landing.from.clone()))
                        .collect();
                    crate::workers::os::spend_cut(pasted);
                }
                if let Some(dir) = items.first().and_then(|(_, to)| to.parent()) {
                    self.set_status(format!("pasted {} into {}", items.len(), dir.display()));
                }
                for (from, to) in items {
                    if cut {
                        w.fs.rename(from, to);
                    } else {
                        w.fs.copy(from, to);
                    }
                }
                if !conflicts.is_empty() {
                    self.ask_paste_conflict(cut, conflicts);
                }
            }
            Action::RefreshTree => {
                for dir in self.tree_mut().visible_dirs() {
                    self.list_dir(dir, w);
                }
                // Re-arm the watches too: a directory that was deleted and
                // recreated keeps its path and its row, and loses its watch
                // with the inode the old one pointed at.
                self.sync_tree_watches(w);
                self.sync_doc_watches(w);
                w.fs.rewatch();
            }

            // ---- search --------------------------------------------------
            Action::StartSearch { scopes } => self.start_find(scopes, w),
            Action::ReplaceAll { view } => self.replace_all(view, w),
            Action::ConfirmReplaceAll { view } => self.confirm_replace_all(view, w),
            Action::ResumeSearch { view, go } => self.resume_search(view, go),

            Action::FindFilesNamed { scopes } => self.find_files_named(scopes, w),
            Action::FindInFile { view } => self.find_in_file(view),
            Action::FindStep { view, forward } => self.find_step(view, forward, w),
            Action::ReplaceNext { view } => self.replace_next(view, w),
            Action::TogglePreserveCase { view } => {
                self.preserve_case = !self.preserve_case;
                match self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                    Some(shelf::Kind::Buffer(buffer)) => buffer.preserve = self.preserve_case,
                    Some(shelf::Kind::Find(find)) => find.preserve = self.preserve_case,
                    _ => {}
                }
                // Nothing is searched again: this says what a replacement
                // *does*, not what a match *is*, so the hits on screen are
                // still the right hits.
                self.rebuild_shelf_row(view);
            }
            Action::ToggleWholeWord { view } => match self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                Some(shelf::Kind::Buffer(buffer)) => {
                    buffer.whole_word = !buffer.whole_word;
                    self.buffer_whole_word = buffer.whole_word;
                    // What a match *is* has changed, so what is banded, marked
                    // and counted was found under the other rule: the view goes
                    // back to the first match of the question as it now stands,
                    // exactly as the capitals box does.
                    self.rebuild_shelf_row(view);
                    self.seek(view);
                }
                // Asked again, as the capitals box does: the hits on screen
                // were found under the other rule.
                Some(shelf::Kind::Find(find)) => {
                    find.whole_word = !find.whole_word;
                    self.search_whole_word = find.whole_word;
                    self.rebuild_find_shelf(view, false);
                    if !self.shelves.get(&view).map(|s| s.query()).unwrap_or("").is_empty() {
                        self.run_find_in_files(view, w);
                    }
                }
                _ => {}
            },
            Action::ToggleRegex { view } => match self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                Some(shelf::Kind::Find(find)) => {
                    find.regex = !find.regex;
                    self.search_regex = find.regex;
                    // Asked again, as the other boxes do: the hits on screen
                    // were found the other way.
                    self.rebuild_find_shelf(view, false);
                    if !self.shelves.get(&view).map(|s| s.query()).unwrap_or("").is_empty() {
                        self.run_find_in_files(view, w);
                    }
                }
                // What a match *is* has changed: back to the first match of
                // the question as it now stands, as the other boxes do.
                Some(shelf::Kind::Buffer(buffer)) => {
                    buffer.regex = !buffer.regex;
                    self.buffer_regex = buffer.regex;
                    self.rebuild_shelf_row(view);
                    self.seek(view);
                }
                _ => {}
            },
            Action::ShelfHistory { view, older } => self.shelf_history(view, older),
            Action::FindMatches { view } => self.request_matches(view, w),
            Action::Matched { view, version, matches } => {
                // The job is over however this turns out, so the flag comes off
                // first and before anything that can return. `inflight` is the
                // whole of the coalescing — `wants_matches` will not dispatch
                // while it is set, and there is no `dirty` here to redispatch
                // on — so a way out of this arm that leaves it standing is a
                // view that can never ask again: the marks and the count stop
                // for the rest of the session on a tab where find otherwise
                // still works, which looks like nothing at all being wrong.
                if let Some(editor) = self.views.get_mut(&view) {
                    editor.matches.inflight = false;
                }
                // Two guards, and they answer different questions: the version
                // says whether this is about the text on screen, and the query
                // says whether it is about the question in the box. A reply for
                // the query typed two keystrokes ago is about text that never
                // changed, so only the second one catches it.
                let Some(query) = self.buffer_query(view) else {
                    return;
                };
                if !matches.asks(&query) {
                    return;
                }
                if let Some(editor) = self.views.get_mut(&view) {
                    editor.matches.accept(version, matches);
                }
                self.report_matches(view);
            }
            Action::Sought { view, version, query, from, hit } => self.sought(view, version, query, from, hit),
            Action::SetShelfQuery { view, text } => {
                if let Some(shelf) = self.shelves.get_mut(&view) {
                    if let Some(field) = shelf.field.as_mut() {
                        field.text = text;
                    }
                    // Typing is a new question, so the box is showing what was
                    // typed rather than something walked back to.
                    shelf.history = None;
                }
                // Incremental: the view moves as the query grows, which is the
                // whole of what this row is for.
                if self.shelves.get(&view).is_some_and(|s| s.buffer().is_some()) {
                    self.seek(view);
                }
            }
            Action::SetShelfReplacement { view, text } => {
                if let Some(field) = self.shelves.get_mut(&view).and_then(|s| s.replace.as_mut()) {
                    field.text = text;
                }
            }
            Action::SetShelfMode { view, mode } => {
                if let Some(shelf::Kind::Files(files)) =
                    self.shelves.get_mut(&view).map(|s| &mut s.kind)
                {
                    files.mode = mode;
                    self.find_mode = mode;
                    // Picking how to match is picking it *for the query that is
                    // there*: the answer on screen was found the other way, so
                    // it is asked again rather than left to disagree with the
                    // row above it. Nothing runs on an empty field.
                    self.rebuild_files_shelf(view, false);
                    if !self.shelves.get(&view).map(|s| s.query()).unwrap_or("").is_empty() {
                        self.run_find_files(view, w);
                    }
                }
            }
            Action::ToggleShelfCase { view } => match self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                Some(shelf::Kind::Files(files)) => {
                    files.case = !files.case;
                    self.find_case = files.case;
                    // Asked again with the answer that changed, for the reason
                    // the mode buttons are: the list on screen was found the
                    // other way round.
                    self.rebuild_files_shelf(view, false);
                    if !self.shelves.get(&view).map(|s| s.query()).unwrap_or("").is_empty() {
                        self.run_find_files(view, w);
                    }
                }
                // The same again for what is *in* the files, and for the same
                // reason: the hits on screen were found the other way round,
                // so they are asked for again rather than left to disagree
                // with the box above them.
                Some(shelf::Kind::Find(find)) => {
                    find.case = !find.case;
                    self.search_case = find.case;
                    self.rebuild_find_shelf(view, false);
                    if !self.shelves.get(&view).map(|s| s.query()).unwrap_or("").is_empty() {
                        self.run_find_in_files(view, w);
                    }
                }
                // And once more for the file under the row. Nothing is asked
                // of a worker here — the answer on screen is thrown away by
                // the same rule, and the view goes back to the first match of
                // the question as it now stands.
                Some(shelf::Kind::Buffer(buffer)) => {
                    buffer.case = !buffer.case;
                    self.buffer_case = buffer.case;
                    self.rebuild_shelf_row(view);
                    self.seek(view);
                }
                _ => {}
            },
            Action::ShelfFieldFocused { view } => {
                if let Some(field) = self.shelves.get_mut(&view).and_then(|s| s.field.as_mut()) {
                    field.grab = false;
                }
            }

            // ---- worker replies ------------------------------------------
            Action::FontRead { name, data } => {
                // The flag first, before the guard that can drop this: it is
                // the whole of the coalescing, and a way out of here that
                // leaves it standing is a font that can never be asked for
                // again. `Action::Matched` had exactly that bug.
                self.font_inflight = false;
                // A reply about a name the user has typed past is not an
                // answer to what the settings now say; the frame asks again.
                if self.settings().font.trim() == name {
                    self.font_face = Some((name, data.map(std::sync::Arc::new)));
                }
            }
            Action::GlyphFont(font) => self.glyph_fonts.push(font),
            Action::DirListed { path, listing } => {
                self.tree_cache.listed(path.clone(), listing);
                // The disk moved while this listing was out: ask once more,
                // now, rather than leaving a row saying what was true two
                // events ago.
                if self.tree_cache.went_stale(&path) {
                    self.list_dir(path, w);
                }
            }
            Action::PathClaimed { path, elsewhere } => {
                if !elsewhere {
                    // A session's unsaved buffer is newer than its file, so
                    // the text it came back with is what the document says —
                    // the disk is not read at all, and it opens unsaved.
                    match self.restoring.remove(&path) {
                        Some(text) => {
                            // Not from the disk: this is what the session was
                            // holding unsaved, so there is nothing the buffer
                            // and the file agree on to remember.
                            self.apply(
                                Action::FileLoaded {
                                    path: path.clone(),
                                    text: Rope::from(text.as_str()),
                                    disk: None,
                                },
                                w,
                            );
                            if let Some(doc) = self
                                .doc_by_path(&path)
                                .and_then(|id| self.docs.get_mut(id))
                            {
                                doc.history.never_saved();
                            }
                        }
                        None => {
                            let encoding = self.encodings_wanted.get(&path).copied();
                            w.fs.read_file(path, self.reads_binaries(), encoding)
                        }
                    }
                    return;
                }
                // That window has the file; the text we were going to put in
                // it is not ours to place there.
                self.restoring.remove(&path);
                // Another window has it. Nothing to open here — and nothing
                // waiting on it either, or a jump would sit pending forever.
                self.abandon_open(&path);
                self.set_status(format!("{} is open in another window", path.display()));
                self.replace_when_ready(w);
            }
            Action::FileFailed { path, error } => {
                self.abandon_open(&path);
                // The claim was taken on the way in and bought nothing, so it
                // goes back: a file this window never opened must not be a file
                // no other window may open.
                w.ipc.retract(path);
                self.set_status(error);
                self.replace_when_ready(w);
            }
            Action::FileIsBinary { path } => {
                // A tab of results asked for it to edit its lines, not to see it.
                let for_links = self.linking.contains(&path);
                // Whatever happens next, it is not becoming a tab here.
                self.abandon_open(&path);
                w.ipc.retract(path.clone());
                self.replace_when_ready(w);
                match self.settings().binary_files {
                    _ if for_links => self.set_status(format!("{}: not text", path.display())),
                    BinaryFiles::Desktop => {
                        self.set_status(format!("{}: opened with the desktop", path.display()));
                        crate::workers::os::open(&w.actions, vec![path]);
                    }
                    // `Open` never gets here: the worker was told to hand the
                    // bytes over, so there was nothing to report.
                    BinaryFiles::Open | BinaryFiles::Refuse => {
                        self.set_status(format!("{}: not text", path.display()));
                    }
                }
            }
            #[cfg(unix)]
            Action::RaiseWindow => self.should_raise = Some(self.window),
            Action::FileLoaded { path, text, disk } => {
                // Every window that asked for it while it was being read, in
                // the order they asked. One read, one rope, and a view in each
                // of them: two windows wanting the same file at once is two
                // clones, never two buffers and never one window going without.
                let mut asked: Vec<WindowId> = self
                    .opening
                    .remove(&path)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|id| self.win_by(*id).is_some())
                    .collect();
                // A tab of results asked for it, to edit its lines: the view
                // holding it is the results' own, and no tab opens.
                let for_links = self.linking.remove(&path);
                // Nobody is on record as waiting — the window that asked has
                // been closed, or the read was not asked for through
                // `open_path` at all. The file still has to appear somewhere.
                if asked.is_empty() && !for_links {
                    asked.push(self.window);
                }
                // One file, one rope. A read that raced another way of opening
                // the same path is dropped onto the document that already
                // exists rather than becoming a second one.
                let encoding = self.encodings_wanted.remove(&path);
                let doc = match self.doc_by_path(&path) {
                    Some(doc) => doc,
                    None => {
                        let mut document = Document::new(Some(path.clone()), text);
                        document.encoding = encoding;
                        if let Some((syntax, tabs)) = self.choices_wanted.remove(&path) {
                            document.choose(syntax.as_deref(), tabs);
                        }
                        self.docs.insert(document)
                    }
                };
                // What this buffer and the file now agree on, worked out by
                // whoever had the bytes. A re-read carries it back out, and one
                // that answers with the same mark is a notification about
                // nothing.
                if let Some(document) = self.docs.get_mut(doc) {
                    document.disk = disk;
                    document.gone = false;
                }
                // Unless this text never came off the disk at all — a buffer
                // put back from the session with work in it that was never
                // saved. The file is not read into it, but what the file *holds*
                // still has to be knowable, or the first thing to write it gets
                // a modal question about a change nobody made.
                if disk.is_none() {
                    w.fs.mark_file(path.clone(), encoding);
                }
                for window in asked {
                    self.window = window;
                    match self.tab_of_doc(doc) {
                        Some(index) => self.win_mut().active_tab = Some(index),
                        None => self.open_doc_tab(doc),
                    }
                    // A restored session says which tab was showing; it lands
                    // once that window has the tabs to count.
                }
                self.settle_pending_active();
                // Lines of it shown in a tab of results are its lines now.
                self.link_doc(doc);
                // The tab that asked for it went while it was being read:
                // nothing holds it, so it is not kept.
                if for_links && !self.views.values().any(|v| v.doc == doc) {
                    self.docs.remove(doc);
                    w.ipc.retract(path.clone());
                    w.highlight.drop_doc(doc);
                    w.prose.drop_doc(doc);
                    self.replace_when_ready(w);
                    return;
                }
                self.replace_when_ready(w);
                // Not asked for colours here: the view has not laid out, so
                // all it could ask for is the top of the file. Its first frame
                // asks for what it shows.
                self.adopt_saved_highlight(doc);
                self.announce_if_shown(doc, w);
                // An open file follows disk whether or not the sidebar shows
                // its folder, so its directory joins the watch set.
                self.sync_doc_watches(w);
                self.ask_git(&path, w);
                self.resolve_pending_goto();
            }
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
            Action::CancelGit => self.git_cancel(w),
            Action::GitBranchesListed { req, branches, ok, detail } => {
                self.git_branches_listed(req, branches, ok, &detail)
            }
            Action::GitBranch { dir, branch } => {
                self.git_asks.remove(&dir);
                // Every document in that folder, because the question was
                // about the folder: opening ten files out of one directory is
                // one read and ten answers. Bounded by what is open.
                for doc in self.docs.values_mut() {
                    if doc.path.as_deref().and_then(Path::parent) == Some(dir.as_path()) {
                        doc.git_branch = branch.clone();
                    }
                }
            }
            Action::FileReloaded { path, text, disk } => {
                let Some(id) = self.doc_by_path(&path) else { return };
                // A save of this buffer went out after the read did. What the
                // read found is the file *before* that write, so following it
                // would put the buffer back to what the disk is about to stop
                // holding — and the save's own reply is the one that knows.
                if self.is_saving(&path) {
                    return;
                }
                let Some(doc) = self.docs.get(id) else { return };
                // Where everything in this buffer moved to. Worked out before
                // the rope is replaced, because it is the two texts that say
                // it — and once for the buffer, not once per caret.
                let new = text;
                let moved = document::Reload::new(&doc.text, &new);
                // A notification is not a change. A program that writes a file
                // twice, one that rewrites it byte for byte, a touch, a
                // permission change: each arrives as something to read, and
                // reading it is how we find out it was nothing. Comparing is
                // what `Reload` did anyway — both texts are in hand, so it is
                // exact where a timestamp or a hash would be a guess — and
                // stopping here is what keeps a file being written in the
                // background from costing this buffer its undo history and its
                // colours over and over. The buffer *does* match the disk now,
                // which is the one thing worth recording.
                if moved.unchanged() {
                    if let Some(doc) = self.docs.get_mut(id) {
                        doc.history.mark_saved();
                        doc.touched.saved();
                        // Now known, so the next notification about this path
                        // is answered by the worker and never reaches here.
                        doc.disk = disk;
                        doc.gone = false;
                    }
                    // A file of the editor's own that a tab happens to be
                    // showing: the same mark answers for the settings read from
                    // it, and nothing was derived again to arrive back here.
                    if let (Some(mark), true) =
                        (disk, crate::user::user_file(&path).is_some())
                    {
                        self.user_marks.insert(path.clone(), mark);
                    }
                    self.conflicts.remove(&path);
                    return;
                }
                // A tab that came back with the session has an empty stack and
                // a history in the file beside it, and that history describes
                // *this* text — the text about to be replaced. So it is
                // claimed now, while it still fits, and the reload is recorded
                // on top of it below: a file changed by something else on the
                // morning of a restart is walked back through the same way as
                // one changed an hour into a session.
                //
                // Only if the file has already been read. Asking for it here
                // would answer a frame later, against text that has moved on
                // — and the whole guard is that a history is only ever
                // replayed into the text it was recorded against. The reply
                // would be refused, so the read is not worth asking for; the
                // first Ctrl+Z is what asks, as it always was.
                if self.wants_history(id) {
                    self.adopt_history(id);
                }
                let Some(doc) = self.docs.get(id) else { return };
                // The character each view is scrolled to, while the old text is
                // still here to ask: a line number means nothing across a
                // rewrite that added a line above it.
                let tops: Vec<(TabId, usize)> = self
                    .views
                    .iter()
                    .filter(|(_, v)| v.doc == id)
                    .filter_map(|(tab, v)| {
                        let doc = self.docs.get(id)?;
                        // The top row, turned into the line it shows and then
                        // into its first character, all while the old text is
                        // still here.
                        let line = v.folds.to_doc(v.scroll_y.max(0.0) as usize);
                        let line = line.min(doc.len_lines().saturating_sub(1));
                        let into = self.wrap_width(v).map_or(0, |width| {
                            let rows = crate::tabs::editor::wrap_ranges(doc, self.tab_width(doc), width, line);
                            rows[v.scroll_row.min(rows.len() - 1)].0
                        });
                        Some((*tab, doc.line_range(line).0 + into))
                    })
                    .collect();
                // The one splice that turns what is here into what the file
                // holds, and whether this reload can be *recorded* rather than
                // wiped.
                //
                // A history is a list of splices at absolute offsets, so one
                // that has outlived the text it describes is the single thing
                // here that could corrupt a buffer. But it has not outlived it
                // if the way back is still on the stack: record the reload as
                // an edit and Ctrl+Z puts the pre-reload text back byte for
                // byte, which is exactly the text every transaction beneath it
                // was recorded against. Nothing below has to be remapped, and
                // the user's work is reachable instead of gone.
                //
                // The one reason not to is that there is nothing to lose. A
                // clean buffer with an empty stack has no way back worth
                // keeping, and this is the ordinary case — a file changed by
                // something else in a tab nobody has typed in. It also has to
                // stay cheap: a build rewriting a file over and over must not
                // put a copy of it in memory each time.
                //
                // Size is *not* a reason. Recording a whole-file revert costs
                // one copy of the text that was here, and the history's own
                // ceiling is what bounds that — it lets the older steps go and
                // keeps the newest, which is this one. Refusing the big ones
                // threw away more than it saved: the stacks were cleared
                // wholesale in that arm, so the user lost the steps *and* the
                // way back from the revert, to avoid holding a copy of a file
                // that was in memory a moment ago anyway.
                let splice = moved.edit(&doc.text, &new);
                let mirrored = splice.clone();
                let worth_keeping =
                    doc.edited() || !doc.history.is_empty();
                // And whatever was kept for this file from last time is this
                // buffer's business now, either way: it is claimed here so
                // that nothing can offer the same absolute offsets twice.
                self.undo_store.take(&path);
                let Some(doc) = self.docs.get_mut(id) else { return };
                let line = doc.text.char_to_line(splice.start);
                let was = doc.text.char_to_line(splice.start + splice.removed.chars().count()) - line;
                let now = new.char_to_line(splice.start + splice.inserted.chars().count()) - line;
                let changed = (line, was, now);
                doc.text = new;
                doc.disk = disk;
                doc.gone = false;
                // The file on disk may have been rewritten with different
                // terminators; the status line has to say what is there now.
                doc.line_ending = document::LineEnding::detect(&doc.text);
                doc.version += 1;
                doc.touched.saved();
                match worth_keeping {
                    // The reload is a step like any other, and the steps behind
                    // it are still steps. Carets belong to no view here — a
                    // reload is not something anybody typed — so the
                    // transaction carries none, and every view of the document
                    // follows the text on the way back exactly as it followed
                    // it on the way in. `record_as` clears the redo stack,
                    // which is right: what was ahead of the caret was recorded
                    // against the text that has just gone.
                    true => doc.history.record_as(
                        Transaction::new(Carets::Nobodys, vec![splice]),
                        history::Grouping::Reloading,
                    ),
                    false => {
                        doc.history.forget();
                        // And the one kept from last time is not this buffer's
                        // either, for exactly the same reason — an empty stack
                        // here means "we threw it away", not "nothing has
                        // happened yet".
                        doc.replaced = true;
                    }
                }
                // The buffer *is* the file, whichever of those happened — and
                // it has to be said after them, because the state it is now in
                // is the one the reload left behind.
                doc.history.mark_saved();
                // The lines that are new, and no others: a line added to the
                // end of a log is not the whole log to colour again.
                doc.dirty.edited(changed.0, changed.1, changed.2);
                // The colours are *not* thrown away. They describe the file as
                // it was a moment ago, and a reload is usually a few lines
                // different from that — so keeping them means the lines that
                // did not change are already the right colour when the frame
                // lands, instead of the whole screen going white and coming
                // back coloured a frame or two later. That flash is the most
                // visible thing about reloading a file, and it is entirely an
                // artefact of throwing away an answer that was mostly still
                // true.
                //
                // Nothing here can go out of bounds: every span is clamped to
                // the row it is drawn on, so a stale map colours wrongly at
                // worst and never reads past the text. It is marked stale by
                // its version — the status line says so — and the reply for the
                // new version replaces it. Exactly the staleness the derived
                // layer exists to absorb, and the same staleness an ordinary
                // edit already shows for a frame.
                doc.highlights.stale();
                let len = doc.len_chars();
                // The caret and the scroll stay where they were *in the text*,
                // which is not the same as staying at the number they were at:
                // a rewrite above them moves the text under them, and a caret
                // that kept its offset would have moved on its own. Every view
                // of this document, and every caret in each of them.
                // The folds are offsets like the carets, so they move the same
                // way; the rebuild below turns them back into lines against
                // the text that is now here, and any that no longer cover
                // anything are dropped.
                let reloaded = self.docs.get(id).map(|d| (d.text.clone(), d.version));
                for view in self.views.values_mut().filter(|v| v.doc == id) {
                    if let Some((text, version)) = reloaded.as_ref() {
                        view.folds.moved(&moved, text, *version);
                    }
                    let carets = view
                        .carets()
                        .iter()
                        .map(|c| Caret {
                            cursor: moved.map(c.cursor).min(len),
                            anchor: moved.map(c.anchor).min(len),
                            goal_col: None,
                            primary: c.primary,
                        })
                        .collect();
                    view.set_carets(carets);
                    view.clamp(len);
                }
                // The tabs of results showing lines of it say what it says now.
                self.mirror(id, std::slice::from_ref(&mirrored), None);
                // And the places you were working in it, for the reason the
                // carets have: a rewrite above one moves the text under it,
                // and a place that kept its offset would send back to a line
                // that is no longer the one you were on. Every window's, since
                // any of them may have a tab on this file. Bounded by the
                // capped trails, on a file being rewritten under us.
                let of_doc: HashSet<TabId> = self
                    .views
                    .iter()
                    .filter(|(_, v)| v.doc == id)
                    .map(|(tab, _)| *tab)
                    .collect();
                for win in self.windows.iter_mut() {
                    win.jumps
                        .remap(|view, pos| of_doc.contains(&view).then(|| moved.map(pos).min(len)));
                }
                // And the line at the top of each view moves the same way, or a
                // rewrite that added a line above it would push what the user
                // is reading down the screen.
                let tops: Vec<(TabId, usize, usize)> = self
                    .docs
                    .get(id)
                    .map(|doc| {
                        tops.into_iter()
                            .filter_map(|(tab, at)| {
                                let view = self.views.get(&tab)?;
                                let at = moved.map(at).min(len);
                                let line = doc.text.char_to_line(at);
                                // The row of its line that character is on now,
                                // unless a fold hides the line: then the head's top.
                                let row = match self.wrap_width(view) {
                                    Some(width) if !view.folds.hides(line) => {
                                        let rows = crate::tabs::editor::wrap_ranges(doc, self.tab_width(doc), width, line);
                                        crate::tabs::editor::row_of(&rows, at - doc.line_range(line).0)
                                    }
                                    _ => 0,
                                };
                                Some((tab, line, row))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for (tab, top, row) in tops {
                    if let Some(view) = self.views.get_mut(&tab) {
                        // Back into rows, which is what a scroll is: the folds
                        // it counts past are the ones that survived the reload.
                        (view.scroll_y, view.scroll_row) = (view.folds.to_visible(top) as f32, row);
                    }
                    self.clamp_scroll(tab);
                }
                self.request_highlight(id, w);
                self.notify_lsp_change(id, w);
                // The tab is showing one of the editor's own files, and it
                // really changed: what is read *from* it changes with it. The
                // buffer and the setting are the same file and follow it
                // together, which is the sixth rule read the other way round.
                if let Some(kind) = crate::user::user_file(&path) {
                    let ours = disk.is_some() && self.user_marks.get(&path).copied() == disk;
                    if let Some(mark) = disk {
                        self.user_marks.insert(path.clone(), mark);
                    }
                    // Our own write reaches the tab — the buffer above followed
                    // it — and stops there: the settings it holds are already
                    // what was written, and reading them back would throw away
                    // everything derived from them to arrive where we are.
                    if !ours {
                        self.reload_user_file(kind, w);
                    }
                }
                // In the window that is showing it, which is not necessarily
                // the one being typed in.
                let was = self.window;
                if let Some(window) = self.window_showing(id) {
                    self.window = window;
                }
                self.set_status(format!("reloaded {}", path.display()));
                self.window = was;
            }
            // The worker read the file and it is not what this buffer had —
            // the only shape of watcher event that is worth a modal question,
            // and the only one that gets here.
            // The watcher lost events. What was missed cannot be known, so
            // what is on screen is asked again — and only what is on screen:
            // the folders the tree shows and the files that are open. Both are
            // the bound everything else here works to, and both are quiet when
            // nothing changed, so a lost event costs a listing per visible
            // folder and a read per open file, once.
            Action::FsLostTrack => {
                // The watches themselves may be what was lost — a directory
                // replaced under its own name has a live watch on a dead inode
                // — so they go back on first, before anything is read through
                // them.
                w.fs.rewatch();
                // Every window's folders, because the watches were every
                // window's. The listings are shared, so this is one call per
                // folder however many windows are showing it.
                let mut dirs: Vec<PathBuf> = self
                    .windows
                    .iter()
                    .flat_map(|win| win.tree.visible_dirs())
                    .collect();
                dirs.sort();
                dirs.dedup();
                for dir in dirs {
                    self.list_dir(dir, w);
                }
                let open: Vec<(PathBuf, bool, Option<u64>, Option<encoding::Enc>)> = self
                    .docs
                    .values()
                    .filter_map(|d| Some((d.path.clone()?, d.edited(), d.known(), d.encoding)))
                    // A write of ours in flight will say what that file holds.
                    .filter(|(path, _, _, _)| !self.is_saving(path))
                    .collect();
                let binaries = self.reads_binaries();
                for (path, dirty, known, encoding) in open {
                    match dirty {
                        false => {
                            let was = self.text_of(&path);
                            w.fs.reload_file(path, binaries, encoding, was, known)
                        }
                        true => w.fs.check_file(path, binaries, encoding, known),
                    }
                }
                // And the editor's own files, which are in force whether or not
                // a tab is showing them: a keymap edited during the events that
                // were lost would otherwise stay unread until it was edited
                // again. A handful of files, each answered only if it changed.
                for path in crate::user::our_files() {
                    let known = self.user_marks.get(&path).copied();
                    w.fs.check_file(path, binaries, None, known);
                }
            }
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
            Action::UserFileWritten { path, mark } => {
                self.user_marks.insert(path, mark);
            }
            // The file really did change — the worker read it and compared it
            // with what we last agreed it held. Two things can care: a buffer
            // that has been edited here, which is a question for the user, and
            // one of the editor's own files, which is a setting to read again.
            // Both, when a config file is also open in a tab.
            Action::FileDiffers { path, disk } => {
                // Same as a reload: a save that went out after the read did
                // makes this answer about a version of the file that is on its
                // way to being replaced by ours.
                if self.is_saving(&path) {
                    return;
                }
                if let Some(kind) = crate::user::user_file(&path) {
                    // Differs from what the *buffer* had, but it may still be
                    // exactly what the editor wrote a moment ago — a tab open
                    // on `settings.json` while a chord changed a preference.
                    // The tab follows the disk either way, below; what must not
                    // happen is reading the settings back out of our own write.
                    let ours = disk.is_some() && self.user_marks.get(&path).copied() == disk;
                    if let Some(mark) = disk {
                        self.user_marks.insert(path.clone(), mark);
                    }
                    // The one read of it that reaches this thread, and only on
                    // a change somebody else made.
                    if !ours {
                        self.reload_user_file(kind, w);
                    }
                }
                let Some(id) = self.doc_by_path(&path) else { return };
                // It differs, so it is there.
                if let Some(doc) = self.docs.get_mut(id) {
                    doc.gone = false;
                }
                // The history kept for this file is *not* thrown away here.
                // This is the moment the disk moved on, not the moment the
                // buffer did: below, an unsaved buffer is a question, and the
                // answer may well be "keep mine" — after which the text those
                // offsets describe is still the text in front of the user, and
                // dropping the history would have cost them every step behind
                // it for a question they said no to. The reload arm is where
                // the buffer actually changes, and it is where the history is
                // dealt with.
                //
                // Saved while the read was in flight: there is nothing to lose
                // any more, so it follows the disk like any untouched buffer.
                if !self.docs.get(id).is_some_and(|d| d.edited()) {
                    let known = self.docs.get(id).and_then(|d| d.disk);
                    let encoding = self.encoding_of(&path);
                    let was = self.text_of(&path);
                    w.fs.reload_file(path, self.reads_binaries(), encoding, was, known);
                    return;
                }
                // Asked once. A save by another program arrives as a burst of
                // watcher events, and one question per event is a stack of
                // modal dialogs about the same fact.
                if !self.conflicts.insert(path.clone()) {
                    return;
                }
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                // In the window the buffer is in. The unsaved work this is
                // about belongs to one window, and a modal in front of another
                // one is a question about a file that window is not showing,
                // answered by somebody who cannot see what they would lose.
                let was = self.window;
                if let Some(window) = self.window_showing(id) {
                    self.window = window;
                }
                self.ask(dialog::Dialog {
                    title: "Changed on disk".into(),
                    paths: Vec::new(),
                    message: format!(
                        "{name} was changed by something else, and this buffer \
                         has unsaved changes.\n\nReload it, and lose what is \
                         not saved?"
                    ),
                    buttons: vec![
                        dialog::Button::new("Reload", Action::ReloadPath(path.clone())),
                        dialog::Button::new("Show Differences", Action::DiffWithDisk(path.clone())),
                        dialog::Button::new("Keep Mine", Action::KeepBuffer(path.clone())),
                    ],
                    // Keeping the unsaved work is the answer that cannot lose
                    // anything, so it is what Enter and Escape both do.
                    default: 2,
                    cancel: 2,
                });
                self.window = was;
            }
            Action::FileSaved { save, path, disk } => {
                let saved = self.saving.remove(&save);
                // Under the name it has now, which a rename may have changed
                // while the write was out.
                let path = saved.as_ref().map_or(path, |saved| saved.path.clone());
                if let Some(Saving { state, .. }) = saved
                    && let Some(id) = self.doc_by_path(&path)
                        && let Some(doc) = self.docs.get_mut(id) {
                            // The state that went out is the state the file
                            // holds. Anything typed while the write was in
                            // flight is a later state, so the buffer stays
                            // dirty — and undoing back to this one is clean
                            // again, which is the point of naming it.
                            doc.history.saved_in(state);
                            // Written by us, so this is what the file holds:
                            // the notification it is about to cause names a
                            // text this buffer already has.
                            doc.disk = disk;
                            doc.gone = false;
                            // The buffer matches the disk again, so the lines
                            // worth trimming on the next save are the lines
                            // typed in from here.
                            doc.touched.saved();
                            let language = doc.language;
                            let root = doc.lsp_root.clone();
                            if doc.lsp_open {
                                w.lsp.did_save(path.clone(), language, root);
                            }
                        }
                // Written out: whatever the disagreement was, it is settled,
                // and the next change to this file is a new question.
                self.conflicts.remove(&path);
                self.set_status(format!("saved {}", path.display()));
                // A Save As moved the document; its new folder is what to
                // watch, and its old one may no longer be wanted.
                self.sync_doc_watches(w);
                // A commit, a checkout or a rebase may have happened while the
                // file sat here; a save is the moment the editor next has
                // reason to look.
                self.ask_git(&path, w);
                // Editing your shortcuts should take effect when you save them
                // — that file, and only that file.
                if let Some(kind) = crate::user::user_file(&path) {
                    self.reload_user_file(kind, w);
                }
                // Tabs that were waiting on this write to go — once nothing
                // they hold is still unsaved: a tab of results waits on every
                // file it changed.
                for view in self.close_after_save.remove(&path).unwrap_or_default() {
                    if !self.would_lose_work(view) {
                        self.apply(Action::CloseView(view), w);
                    }
                }
            }
            Action::SaveFailed { save, path, error } => {
                let path = self.saving.remove(&save).map_or(path, |saved| saved.path);
                // Nothing was written, so nothing that was waiting for it may
                // happen — least of all a tab closing over changes still only
                // in memory.
                self.close_after_save.remove(&path);
                self.set_status(format!("error: {error}"));
            }
            Action::EncodingFound { path, encoding } => {
                match self.doc_by_path(&path).and_then(|id| self.docs.get_mut(id)) {
                    Some(doc) => doc.encoding = encoding,
                    // Its text is right behind, and takes it from here.
                    None => {
                        self.encodings_wanted.extend(encoding.map(|encoding| (path, encoding)));
                    }
                }
                self.set_status(match encoding {
                    Some(encoding) => format!("not UTF-8: read as {}", encoding.name()),
                    None => "the file is UTF-8 now".to_string(),
                });
            }
            Action::FsChanged(paths) => {
                // The servers hear about it too. A branch switched in a
                // terminal or a dependency installed changes files nobody has
                // open, and a server told nothing goes on answering about the
                // tree as it was. Bounded by what the watcher reported, which
                // is bounded by the folders on screen — this starts no watch
                // and walks nothing.
                w.lsp.watched(
                    paths
                        .iter()
                        .filter(|path| crate::user::user_file(path).is_none())
                        .cloned()
                        .collect(),
                );
                let mut dirs: HashSet<PathBuf> = HashSet::new();
                // A repository's `HEAD` changed — somebody switched branches,
                // here or in a terminal. Ask what it says now, for the files
                // open under it. Only `HEAD`: a `.git` directory is written to
                // constantly, and re-reading on every object written would be
                // a question per file of a fetch.
                for path in &paths {
                    if path.file_name().is_some_and(|name| name == "HEAD") {
                        self.git_head_changed(w);
                        break;
                    }
                }
                // Everything a path here can mean: a buffer showing that file,
                // and one of the editor's own files. Both are answered the
                // same way — by *reading* it and comparing, on the worker that
                // has the bytes — because a notification says a file was
                // written and says nothing about whether it changed.
                //
                // That distinction is the sixth rule. Re-reading a file we
                // wrote ourselves throws away everything derived from it — the
                // colours, the prose checker's answers — and puts the file's
                // answer back over a preference the user changed a moment ago.
                // It used to be avoided with a clock, two seconds wide, which
                // was wrong in both directions: a notification delivered late
                // read our own write back, and a hand edit landing inside the
                // window was swallowed as if it had been ours.
                for path in &paths {
                    let doc = self
                        .doc_by_path(path)
                        .and_then(|id| self.docs.get(id).map(|d| (id, d)));
                    let ours = crate::user::user_file(path).is_some();
                    if doc.is_none() && !ours {
                        continue;
                    }
                    // A write of ours still in flight settles this itself: its
                    // reply says what the file holds, and reading it half
                    // written would answer about neither version.
                    //
                    // Whether the file is still there is not asked here — that
                    // is a `stat` per path on the UI thread, and the worker is
                    // about to open it anyway. A file that has gone answers
                    // with silence, because `known` says this read came from a
                    // notification rather than from somebody asking.
                    if self.is_saving(path) {
                        continue;
                    }
                    // What we last agreed this file held — the buffer's, or,
                    // for a file of ours with no tab on it, what we last wrote
                    // or read. The worker answers only if the file has moved
                    // on from it.
                    let known = match doc {
                        Some((_, d)) => d.known(),
                        None => self.user_marks.get(path).copied(),
                    };
                    // Edited, not dirty: a buffer whose file went away with
                    // nothing typed into it follows the file when it comes back.
                    let dirty = doc.is_some_and(|(_, d)| d.edited());
                    let encoding = doc.and_then(|(_, d)| d.encoding);
                    match doc.is_some() && !dirty {
                        // A buffer with nothing to lose follows what is on
                        // disk, so the text itself is what is wanted.
                        true => w.fs.reload_file(path.clone(), self.reads_binaries(), encoding, self.text_of(path), known),
                        // A buffer that has been edited here, or a file of ours
                        // with no tab on it: what is wanted is only whether it
                        // changed. One is a question for the user, the other is
                        // a re-read of a setting.
                        false => w.fs.check_file(path.clone(), self.reads_binaries(), encoding, known),
                    }
                }
                // Relist only what is actually on screen. A change in a folder
                // watched for an open file's sake, or remembered as expanded
                // inside a collapsed one, has no rows to correct.
                //
                // Every window, not the focused one: the watches are the union
                // of what all of them show, so a folder open in the window
                // behind this one is a folder whose rows have to keep up. The
                // listing is shared, so one relist answers for all of them.
                let shown = |state: &AppState, path: &Path| {
                    state.windows.iter().any(|win| win.tree.shows_open(path))
                };
                for path in &paths {
                    if let Some(parent) = path.parent()
                        && shown(self, parent) {
                            dirs.insert(parent.to_path_buf());
                        }
                    if shown(self, path) {
                        dirs.insert(path.clone());
                    }
                }
                for dir in dirs {
                    self.list_dir(dir, w);
                }
            }
            Action::SearchResults { generation, files, skipped, done } => {
                self.found_in_files(generation, files, skipped, done)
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
            } => {
                // On the way, and only where it takes nothing away: colours a
                // version behind stay up over the lines it has not reached.
                if let Some(document) = self.docs.get_mut(doc)
                    && document.highlights.get().is_none_or(|was| !was.overlaps(&map))
                {
                    if syntax.is_some() {
                        document.syntax = syntax;
                        document.syntax_rules = rules;
                    }
                    document.highlights.accept(version, map);
                    self.paint_highlights(doc);
                }
            }
            Action::Highlights {
                doc,
                version,
                syntax,
                rules,
                map,
                done: true,
            } => {
                let mut redispatch = false;
                if let Some(document) = self.docs.get_mut(doc) {
                    if syntax.is_some() {
                        document.syntax = syntax;
                        // Together, always: the rules are the ones filed under
                        // the scope of *that* syntax, and a document holding one
                        // language's comment token beside another's name is the
                        // shape of Ctrl+/ inserting the wrong thing.
                        document.syntax_rules = rules;
                    }
                    document.highlights.accept(version, map);
                    document.highlights.inflight = false;
                    if document.highlights.dirty {
                        document.highlights.dirty = false;
                        redispatch = true;
                    }
                }
                // What the map says each run *is*, turned into what it looks
                // like under the colours each window is wearing. Here rather
                // than while painting: a frame is not the place to run a
                // scheme's selectors over a scope stack.
                self.paint_highlights(doc);
                if redispatch {
                    self.request_highlight(doc, w);
                } else {
                    // The prose to check is a run of the map that just
                    // arrived, so the check rides on the colours rather than
                    // parsing the window a second time.
                    self.request_corrections(doc, w);
                }
            }
            Action::SyntaxNamed { doc, syntax, rules, walking } => {
                let mut redispatch = false;
                if let Some(document) = self.docs.get_mut(doc) {
                    document.syntax = Some(syntax);
                    document.syntax_rules = Some(rules);
                    // Nothing to follow: this was the answer, and the request
                    // is done with.
                    if !walking {
                        document.highlights.inflight = false;
                        redispatch = std::mem::take(&mut document.highlights.dirty);
                    }
                }
                if redispatch {
                    self.request_highlight(doc, w);
                }
            }
            Action::MoveRoot { path, to } => {
                self.win_mut().tree.move_root(&path, to);
            }
            Action::SetIndentTabs { view, tabs } => {
                // The document's, not the view's: two tabs onto one file are
                // one file, and a file indents one way.
                if let Some(doc) = self.views.get(&view).map(|v| v.doc)
                    && let Some(doc) = self.docs.get_mut(doc) {
                        doc.indent_tabs = Some(tabs);
                        doc.chosen.indent = true;
                    }
            }
            Action::SetTabWidth(width) => self.settings_mut().tab_width = width.clamp(1, 16),
            Action::SetLineEnding { view, ending } => self.set_line_ending(view, ending, w),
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
            Action::Diagnostics { path, version, items } => {
                if let Some(id) = self.doc_by_path(&path)
                    && let Some(doc) = self.docs.get_mut(id) {
                        // The version the server was talking about, when it
                        // said: `Derived` then drops the answer that lost a
                        // race — a publish for text three keystrokes ago
                        // arriving after one for the text on screen used to
                        // replace it, and paint the older marks.
                        //
                        // A server that says nothing gets the benefit of the
                        // doubt, as it always has: for those, the newest
                        // publish is the best answer there is.
                        let version = version.unwrap_or(doc.version);
                        doc.diagnostics.accept(version, items.into());
                    }
            }
            Action::Corrections { doc, version, items } => {
                if let Some(document) = self.docs.get_mut(doc) {
                    document.corrections.accept(version, items);
                }
            }
            // Only where there is something to report. A report about nothing
            // would be an empty box over the word the pointer happened to be
            // on when the chord was pressed.
            Action::ShowReport { view, at, pointer } => {
                if self.correction(view, at).is_some() {
                    if let Some(window) = self.window_of_view(view) {
                        self.window = window;
                    }
                    self.win_mut().report = Some(crate::state::popup::Report {
                        view,
                        at,
                        scopes: Vec::new(),
                        pointer,
                    });
                    // And what the word is standing inside of, asked now
                    // rather than on the click: "Disable Scope" offers the
                    // terms by name, and a menu is filled on the frame the
                    // click opens it. One request per box opened — never one
                    // per mark on screen.
                    self.ask_scope(view, Some(at), crate::state::action::ScopeAsk::ProseScopes, w);
                }
            }
            Action::CloseReport => self.win_mut().report = None,
            Action::PickColor { view, at, pointer } => self.pick_color(view, at, pointer),
            Action::ColorPicked { rgba } => self.color_picked(rgba, w),
            Action::ClosePicker => self.close_picker(),
            Action::ToggleLanguageTool => {
                let mut config = (*self.language_tool).clone();
                config.enabled = !config.enabled;
                let on = config.enabled;
                self.set_language_tool(config, w);
                self.save_language_tool(w);
                self.set_status(match on {
                    true => "language tool: on".to_string(),
                    false => "language tool: off".to_string(),
                });
            }
            Action::ApplyCorrection { view, at, index } => {
                // The question has been answered, so the box asking it goes.
                self.win_mut().report = None;
                self.apply_correction(view, at, index, w)
            }
            Action::IgnoreWord { view, at } => {
                self.win_mut().report = None;
                let word = self
                    .correction_for(view, at)
                    .map(|(_, c)| c.text.trim().to_string())
                    .filter(|word| !word.is_empty());
                if let Some(word) = word {
                    let mut config = (*self.language_tool).clone();
                    if !config.ignores_word(&word) {
                        config.ignored_words.push(word.clone());
                    }
                    self.set_language_tool(config, w);
                    self.save_ignored_words(w);
                    self.set_status(format!("ignoring {word:?}"));
                }
            }
            Action::ToggleFileChecked { view } => {
                self.win_mut().report = None;
                let path = self
                    .views
                    .get(&view)
                    .and_then(|v| self.docs.get(v.doc))
                    .and_then(|d| d.path.clone());
                // A buffer with no file has no name to write down; there is
                // nothing to remember it by and nothing to put in the file.
                let Some(path) = path else {
                    self.set_status("this buffer has no file to skip");
                    return;
                };
                let mut config = (*self.language_tool).clone();
                config.toggle_file(&path);
                let skipped = config.skips_file(&path);
                self.set_language_tool(config, w);
                self.save_skipped_files(w);
                self.set_status(match skipped {
                    true => format!("not checking {}", path.display()),
                    false => format!("checking {}", path.display()),
                });
            }
            Action::ToggleSyntaxChecked { view } => {
                self.win_mut().report = None;
                // The syntax that coloured it, which is the name the entry is
                // written under. A document nothing has coloured yet has no
                // name to give, and there is nothing to write down for it.
                let syntax = self
                    .views
                    .get(&view)
                    .and_then(|v| self.docs.get(v.doc))
                    .and_then(|d| d.syntax.clone());
                let Some(syntax) = syntax else {
                    self.set_status("nothing has coloured this buffer yet");
                    return;
                };
                let mut config = (*self.language_tool).clone();
                config.toggle_syntax(&syntax);
                let checked = config.checks_syntax(Some(&syntax));
                self.set_language_tool(config, w);
                self.save_language_tool(w);
                self.set_status(match checked {
                    true => format!("checking {syntax}"),
                    false => format!("not checking {syntax}"),
                });
            }
            Action::IgnoreRule { view, at } => {
                self.win_mut().report = None;
                let rule = self
                    .correction_for(view, at)
                    .map(|(_, c)| c.rule.clone())
                    .filter(|rule| !rule.is_empty());
                if let Some(rule) = rule {
                    let mut config = (*self.language_tool).clone();
                    if !config.disabled_rules.contains(&rule) {
                        config.disabled_rules.push(rule.clone());
                    }
                    self.set_language_tool(config, w);
                    self.save_language_tool(w);
                    self.set_status(format!("rule {rule} off"));
                }
            }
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
            Action::LspStatusChanged { language, root, status } => {
                self.lsp.insert((language, root), status);
            }
            Action::LspTriggers { language, root, chars } => {
                self.lsp_triggers.insert((language, root), chars);
            }
            Action::MoveCompletion { by } => {
                if let Some(session) = self.win_mut().completion.as_mut() {
                    session.move_by(by);
                }
            }
            Action::AcceptCompletion { index } => self.accept_completion(index, w),
            Action::CloseCompletion => self.win_mut().completion = None,
            Action::LspServerLost { language, root, reopen } => {
                // The server that knew about these documents is gone, so they
                // are not announced anywhere any more — say so first, or
                // `notify_lsp_open` would take them for already announced and
                // the replacement would never hear of them.
                //
                // Bounded by the documents that are open, per the fourth rule:
                // a crash never walks the project.
                let lost: Vec<DocId> = self
                    .docs
                    .iter()
                    .filter(|(_, doc)| doc.lsp_open && doc.language == language && doc.lsp_root == root)
                    .map(|(id, _)| id)
                    .collect();
                for id in &lost {
                    if let Some(doc) = self.docs.get_mut(*id) {
                        doc.lsp_open = false;
                        doc.lsp_root = None;
                        // The squiggles were that server's opinion of a file it
                        // no longer has. Leaving them up is the one thing the
                        // rules here do not allow: they would be marks against
                        // text nobody has looked at since, and the replacement
                        // will say what it thinks as soon as it has read it.
                        doc.diagnostics.accept(doc.version, Vec::new().into());
                    }
                }
                if reopen {
                    // Brought back, which is what a restart of a server stopped
                    // by name is: per language, so every language it answers
                    // for comes back, not only the one it was restarted from.
                    if self.lsp_status(language, &root) == LspStatus::Stopped {
                        self.lsp.remove(&(language, root.clone()));
                    }
                    // And the files of this server that were announced nowhere
                    // — its last process gave up on them — come back with it.
                    let idle: Vec<DocId> = self
                        .docs
                        .iter()
                        .filter(|(id, d)| d.language == language && !d.lsp_open && !lost.contains(id))
                        .filter(|(_, d)| d.path.is_some() && self.served_root(d) == root)
                        .map(|(id, _)| id)
                        .collect();
                    for id in lost.into_iter().chain(idle) {
                        self.announce_if_shown(id, w);
                    }
                }
            }
            Action::LspReply { request, reply } => self.lsp_reply(request, reply, w),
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
            Action::LspApplyEdit { fixes } => self.apply_fixes(fixes, w),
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
            w.fs.list_dir(dir);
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
        if let Some((_, language, root)) = doc.and_then(|id| self.docs.get(id)).and_then(|d| d.server_log.clone()) {
            w.lsp.server(ServerOp::Log, language, root);
            return;
        }
        let path = doc.and_then(|id| self.docs.get(id)).and_then(|d| d.path.clone());
        match path {
            // Reverting: the disk is wanted whatever it holds, because what
            // is being thrown away is the buffer.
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

    /// Ask for a name in the given folder, then create a file or a directory.
    /// The dialog blocks, so it never runs on this thread.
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
        ask_the_desktop(move || {
            let dialog = rfd::FileDialog::new()
                .set_title(if folder { "New Folder" } else { "New File" })
                .set_directory(&dir)
                .set_file_name(if folder { "new-folder" } else { "untitled.txt" });
            if let Some(path) = dialog.save_file() {
                let _ = tx.send(Action::CreatePath { path, dir: folder });
            }
        });
    }

    /// What an editor with nothing to show shows: an empty buffer, ready to be
    /// typed into. Not a page of instructions — the thing the program is for is
    /// a better introduction to it than a description of the thing would be,
    /// and a caret that is already blinking needs no button pressed first.
    pub fn open_blank(&mut self) {
        let doc = self.docs.insert(Document::new(None, Rope::new()));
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
        resolve: fn(&crate::user::session::ViewPrefs, &Settings, Option<&str>) -> bool,
        name: &str,
    ) -> Option<(TabId, bool)> {
        let id = self.focus()?;
        // What this view would draw with nothing said: its syntax's answer, else the settings'.
        let syntax = self.views.get(&id).and_then(|v| self.syntax_of(v.doc));
        let default = resolve(&Default::default(), self.settings(), syntax);
        let said = pick(&mut self.views.get_mut(&id)?.prefs);
        let on = !said.unwrap_or(default);
        *said = crate::user::session::opinion(on, default);
        self.set_status(format!("{name} {}", if on { "on" } else { "off" }));
        Some((id, on))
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
        let Some((_, _, crate::state::document::LinkTarget::Path(spec))) = doc.link_at(start)
        else {
            return;
        };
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
        use crate::workers::highlight::Priority;
        self.windows.iter().flat_map(move |win| {
            // A pending index that no tab has yet means this window is showing
            // nothing it will still be showing a moment from now.
            let on_show = match win.pending_active {
                Some(_) => self.pending_tab(win),
                None => win.active_tab_id(),
            };
            let priority = match win.id == self.window {
                true => Priority::Front,
                false => Priority::Behind,
            };
            on_show
                .into_iter()
                .chain(win.popups.iter().map(|popup| popup.id))
                .filter_map(|id| self.views.get(&id))
                .map(move |view| (view.doc, priority))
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
    /// How a tab of results is coloured over the lines it is showing: each
    /// block as its file would be, the head, headers and gaps as results.
    fn results_segments(&self, doc: DocId) -> Option<Vec<Segment>> {
        let document = self.docs.get(doc)?;
        let linked = document.linked.as_deref()?;
        let (first, last) = document.highlight_window;
        let results: std::sync::Arc<str> = std::sync::Arc::from("Find Results");
        Some(
            linked
                .runs(&document.text, first, last)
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
                })
                .collect(),
        )
    }

    fn request_highlight(&mut self, doc: DocId, w: &Workers) {
        if !self.is_shown(doc) {
            return;
        }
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
        let results = self.results_segments(doc);
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        if document.highlights.inflight {
            document.highlights.dirty = true;
            return;
        }
        document.highlights.inflight = true;
        let dirty = std::mem::replace(&mut document.dirty, Dirty::CLEAN);
        let (first, last) = document.highlight_window;
        let drawn = !document.colourer_answered()
            && !document.highlights.is_stale(document.version)
            && document.highlights.get().is_some_and(|map| map.covers(first, last, document.highlight_reach));
        w.highlight.request(HighlightRequest {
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
                false => document.highlight_window,
            },
            reach: document.highlight_reach,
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
        });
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
            let silenced = !now.enabled
                || recolour
                || doc.path.as_deref().is_some_and(|p| now.skips_file(p))
                || !now.checks_syntax(doc.syntax.as_deref());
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
                doc.dirty.everything_from(doc.highlight_window.0);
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
        let config = (*self.language_tool).clone();
        let tx = w.actions.clone();
        let path = crate::user::language_tool_path();
        std::thread::spawn(move || match config.save() {
            Ok(text) => wrote_user_file(&tx, path, &text),
            Err(err) => {
                let _ = tx.send(Action::Error(format!("language-tool.json: {err}")));
            }
        });
    }

    /// The words the checker accepts, in the file that holds only them.
    ///
    /// Its own write, so ignoring a word rewrites a list of words and nothing
    /// else: the settings beside it are untouched, and the file that grows all
    /// session is the only one paying for the growing.
    fn save_ignored_words(&mut self, w: &Workers) {
        let config = (*self.language_tool).clone();
        let tx = w.actions.clone();
        let path = crate::user::ignored_words_path();
        std::thread::spawn(move || match config.save_ignored_words() {
            Ok(text) => wrote_user_file(&tx, path, &text),
            Err(err) => {
                let _ = tx.send(Action::Error(format!("language-tool-ignore.json: {err}")));
            }
        });
    }

    /// And the files it leaves alone, in `session/`: paths on this machine.
    fn save_skipped_files(&mut self, w: &Workers) {
        let config = (*self.language_tool).clone();
        let tx = w.actions.clone();
        let path = crate::user::skipped_files_path();
        std::thread::spawn(move || match config.save_skipped_files() {
            Ok(text) => wrote_user_file(&tx, path, &text),
            Err(err) => {
                let _ = tx.send(Action::Error(format!("session/language-tool.json: {err}")));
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
        if !config.enabled || config.checks_nothing() {
            return;
        }
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        // A file the user has switched off, one at a time or a whole syntax of
        // them. Nothing is sent, and whatever the last check left behind goes
        // with it — a squiggle from before the switch is exactly the stale
        // answer this editor does not keep.
        if document.path.as_deref().is_some_and(|p| config.skips_file(p))
            || !config.checks_syntax(document.syntax.as_deref())
        {
            document.corrections.accept(document.version, Vec::new());
            document.prose_sent = None;
            return;
        }
        let Some(map) = document.highlights.get() else {
            return;
        };
        // A map that is only being *shown* while its replacement is computed
        // describes text that has moved on. Its prose runs are offsets into
        // that text, so a check built from them would come back with marks in
        // the wrong places — and unlike a colour, a mark in the wrong place is
        // a complaint about a word nobody wrote.
        if document.highlights.is_stale(document.version) {
            return;
        }
        if map.prose.is_empty() {
            // Nothing to check here. Say so, so the squiggles from the window
            // before this one do not linger over code they were never about.
            document.corrections.accept(document.version, Vec::new());
            document.prose_sent = None;
            return;
        }
        let first = map.first;
        let last = (map.first + map.lines.len()).min(document.len_lines());
        if document.prose_sent == Some((first, last, document.version)) {
            return;
        }
        document.prose_sent = Some((first, last, document.version));

        let pieces = prose_pieces(&document.text, map, config.max_chars);
        if pieces.is_empty() {
            return;
        }
        w.prose.check(crate::workers::languagetool::Check {
            doc,
            version: document.version,
            first_line: first,
            pieces,
            config,
        });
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
    fn highlight_window(&mut self, doc: DocId, first: usize, last: usize, reach: usize, w: &Workers) {
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        document.highlight_window = (first, last);
        document.highlight_reach = reach;
        self.request_highlight(doc, w);
    }

    /// Which project a file belongs to, and so which server it talks to: the
    /// innermost folder any window is showing that holds it, else the folder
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
    pub fn root_for(&self, path: &Path) -> Option<PathBuf> {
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

    /// The folder a path is actually *inside*, deepest one wins — and nothing
    /// when it is inside none of them.
    ///
    /// The difference from [`root_for`] is the guess: a file under no folder
    /// at all gets its own dirname there, which is the right answer when the
    /// file is being opened and needs somewhere to be, and the wrong one every
    /// time afterwards. Anything re-deciding where a file already lives asks
    /// this, so a folder closing or opening moves only the files it actually
    /// contains.
    ///
    /// [`root_for`]: Self::root_for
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
                    .filter(|doc| doc.lsp_open)
                    .map(|doc| doc.lsp_root.clone()),
            )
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
        self.lsp.retain(|(_, root), _| kept.binary_search(root).is_ok());
        self.lsp_triggers.retain(|(_, root), _| kept.binary_search(root).is_ok());
        w.lsp.roots(roots, on_show);
    }

    /// A window's project changed, so some open files are in a different one
    /// now. Each of those is closed on the server it was announced to and
    /// announced again on the one that owns it — the others are not touched,
    /// which is the difference between this and restarting every server.
    ///
    /// Bounded by the documents that are open, not by the project.
    fn resync_lsp_roots(&mut self, w: &Workers) {
        let moved: Vec<(DocId, PathBuf, Language, Option<PathBuf>)> = self
            .docs
            .iter()
            .filter(|(_, doc)| doc.lsp_open)
            .filter_map(|(id, doc)| {
                let path = doc.path.clone()?;
                // Containment, not `root_for`: a file that is inside no
                // project stays with the server it was announced to. Asking
                // `root_for` here moved every such file into whichever
                // window's project was focused at the time — so opening a
                // folder in a second window quietly took the first window's
                // files with it, and closing that window took their server.
                let root = self.folder_containing(&path)?;
                (Some(&root) != doc.lsp_root.as_ref())
                    .then_some((id, path, doc.language, doc.lsp_root.clone()))
            })
            .collect();
        for (id, path, language, was) in moved {
            w.lsp.did_close(path, language, was);
            if let Some(doc) = self.docs.get_mut(id) {
                doc.lsp_open = false;
                doc.lsp_root = None;
            }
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
        let (Some(path), false) = (document.path.clone(), document.lsp_open) else {
            return;
        };
        // Judged when it is announced and not after: a file already announced
        // keeps its server, and one turned away is asked again at the next query.
        if self.lsp_settings.is_generated(&document.text) {
            return;
        }
        // Decided here and kept: every later message about this document goes
        // to the server it was announced to, so a `didChange` can never arrive
        // at a server that never heard of the file.
        //
        // A file a server sent us to keeps that server. It already has the
        // file — a definition in a dependency is in rust-analyzer's own VFS,
        // and in gopls's module cache — so it can answer about it, while a
        // root worked out from the path could only produce a second server
        // that has never seen a manifest. Taken rather than read: the referral
        // is for this announcement and no later one.
        // Taken only when it is *this* file's. A jump's file is usually still
        // being read when the referral is recorded, and anything else
        // announced in between — a tab restored, a file the pointer opened —
        // would otherwise consume it and leave the jump to guess.
        let referred = self.referred.as_ref().filter(|(at, _)| *at == path).map(|(_, root)| root.clone());
        let root = referred.clone().or_else(|| self.root_for(&path));
        // A server stopped by name stays stopped: showing one of its files is
        // not asking for it back. Restarting it is — and the referral waits
        // for that, rather than being spent on an announcement that never went.
        if self.docs.get(doc).is_some_and(|d| self.lsp_status(d.language, &root) == LspStatus::Stopped) {
            return;
        }
        if referred.is_some() {
            self.referred = None;
        }
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        document.lsp_open = true;
        document.lsp_root = root.clone();
        // The server has the whole file as of this version, so anything
        // recorded before it was announced describes a conversation that never
        // happened.
        document.lsp_changes.clear();
        document.lsp_synced = document.version;
        w.lsp.did_open(
            path,
            document.language,
            root,
            document.version,
            document.text.clone(),
        );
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
        if !document.lsp_open {
            return;
        }
        let Some(path) = document.path.clone() else {
            return;
        };
        let accounted =
            document.lsp_synced + document.lsp_changes.len() as u64 == document.version;
        let changes = std::mem::take(&mut document.lsp_changes);
        document.lsp_synced = document.version;
        w.lsp.did_change(
            path,
            document.language,
            document.lsp_root.clone(),
            document.version,
            document.text.clone(),
            accounted.then_some(changes),
        );
    }

    // ---- language-server queries and the popups that carry their answers ---

    /// What a server said, on its way to a popup: the formatter first, then
    /// the popup.
    ///
    /// The formatter runs when there is fenced code for it to reach and one
    /// installed to reach it. A popup that opened on the unformatted text and
    /// reflowed a moment later is read twice, and composing the document twice
    /// to do it is work nobody sees the first half of — so the ask goes back in
    /// the book and is answered when the formatter's reply lands.
    ///
    /// Both kinds of answer come through here. A hover and a signature are the
    /// same thing said about the same place, one of them a paragraph longer,
    /// and a signature left out of this was a signature nobody wrapped: the
    /// one place in the editor where a server's 200-character line arrived
    /// broken at spaces.
    fn answer(&mut self, request: u64, ask: PendingAsk, markdown: String, w: &Workers) {
        let fenced = self.lsp_settings.format_code && markdown.contains("```");
        if fenced && !ask.formatted {
            let language = self
                .docs
                .get(ask.doc)
                .map(|d| d.language)
                .unwrap_or_default();
            crate::workers::format::compose(
                &w.actions,
                request,
                markdown,
                language,
                self.lsp_settings.popup_code_width,
            );
            let mut ask = ask;
            ask.formatted = true;
            self.asks.insert(request, ask);
            return;
        }
        self.show_answer(ask, markdown, w);
    }

    /// The popup itself, of whichever kind was asked for.
    fn show_answer(&mut self, ask: PendingAsk, markdown: String, w: &Workers) {
        match ask.kind {
            Ask::Signature => self.open_signature(&ask, markdown, w),
            _ => self.open_hover(ask, markdown, w),
        }
    }

    /// Build the popup a hover answer becomes.
    ///
    /// Reached twice over: once from the language server's reply, and once more
    /// from the formatter when there was fenced code worth handing it. The
    /// guards run here rather than at either caller, because the document can
    /// have moved on while the formatter was running just as easily as while
    /// the server was thinking.
    fn open_hover(&mut self, ask: PendingAsk, markdown: String, w: &Workers) {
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
            .map(|d| diagnostics_markdown(d, ask.anchor))
            .unwrap_or_default();
        if markdown.trim().is_empty() && complaint.is_empty() {
            self.nothing_to_say(&ask);
            return;
        }
        let markdown = format!("{complaint}{markdown}");
        // A hover reply is markdown, and the popup shows what markdown means:
        // the fenced code coloured by its own grammar, the emphasis drawn
        // heavier, and the markers that said so gone.
        let language = self
            .docs
            .get(ask.doc)
            .map(|d| d.language)
            .unwrap_or_default();
        // Code is wrapped as it is composed, at the same width the formatter
        // was told to aim for: a hover in a language nobody has a formatter
        // installed for still gets a signature narrow enough to read, and the
        // prose beside it is left alone to take the width of the box.
        let rendered = crate::syntax::markdown::render(
            &markdown,
            language,
            Some(self.lsp_settings.popup_code_width),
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
        let mut composed = Document::composed(
            ask.kind.label().to_string(),
            Rope::from_str(&rendered.text),
            language,
            rendered.segments,
        );
        composed.emphasis = rendered.emphasis;
        composed.links = rendered.links;
        composed.bands = bands_for(&rendered.text, complaint.lines().count(), &severities);
        composed.rules = rendered.rules;
        let doc = self.docs.insert(composed);
        let mut view = self.new_view(doc);
        // A hover always wraps, whatever `settings.json` says about documents.
        // The two halves of one of these reply want opposite things: the code
        // has already been broken into lines by the language's own formatter
        // and must keep them, while the prose around it arrives as one line
        // per paragraph — a sentence a server happened to write at 200
        // characters is not a line, it is a paragraph, and a popup as wide as
        // one is a popup nobody can read. So the box is measured around the
        // *code* (see `ui::popup`), and the prose wraps into whatever that
        // comes to.
        view.prefs.word_wrap = Some(true);
        // Nothing to point at in a composed document, and no room to spare.
        view.prefs.minimap = Some(false);
        // A hover nobody asked for stays out of the way: no keyboard, and gone
        // when the pointer moves on.
        let opening = Opening {
            origin: ask.view,
            anchor: ask.anchor,
            kind: PopupKind::Hover,
            transient: ask.auto,
            asked: ask.asked,
        };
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
        for edit in &edits {
            doc.apply_edit(edit);
        }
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
        let had = self.docs.get(doc).and_then(|d| d.path.clone());
        match had {
            Some(from) => self.retarget(&from, &path, w),
            None => {
                // One file, one buffer, here too: writing an untitled buffer
                // over a file that is already open makes them the same file.
                if let Some(other) = self.doc_by_path(&path).filter(|o| *o != doc) {
                    self.absorb(other, doc, w);
                }
                let language = crate::syntax::Language::from_path(&path);
                if let Some(document) = self.docs.get_mut(doc) {
                    document.path = Some(path.clone());
                    document.language = language;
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
        self.sync_doc_watches(w);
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
            let Some(doc) = self.docs.get_mut(*id) else { continue };
            let was_open = doc.lsp_open;
            doc.path = Some(new.clone());
            // Moved, not deleted: the file is at the new name.
            doc.gone = false;
            // The name decides the language, so a `.txt` renamed to `.rs` is
            // Rust from here on. An explicit choice from the status bar is left
            // alone — it was made about this buffer, not about its name.
            doc.language = language;
            // The colours in hand were right for the text and stay right for
            // it; only what they were *computed by* may have changed.
            doc.highlights.stale();
            doc.dirty.everything_from(0);
            doc.lsp_open = false;
            // The project it belongs to is decided again on the way back in:
            // a file moved from one window's project into another's talks to
            // that one's server now.
            let was_root = doc.lsp_root.take();

            // The server was told about a file at the old path; that file is
            // gone as far as it is concerned.
            if was_open {
                w.lsp.did_close(old.clone(), doc.language, was_root);
            }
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

        // A buffer that merged with another lets go of the results' lines it
        // was showing; under its new path it takes them up again.
        for (id, _, _) in &moved {
            self.link_doc(*id);
        }
        // The folders being watched for the open files' sake are different
        // folders now.
        self.sync_doc_watches(w);
    }

    /// Two documents turned out to be one file. Every view of `stale` is moved
    /// onto `keep`, and `stale` goes.
    ///
    /// The views are *moved*, not closed and reopened: each keeps its own
    /// carets and scroll, clamped to the rope it now shows. Closing them would
    /// take the tabs away from under whoever was reading them.
    fn absorb(&mut self, stale: DocId, keep: DocId, w: &Workers) {
        self.links_absorbed(stale, keep, w);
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
        if let Some(doc) = self.docs.remove(stale)
            && let Some(path) = doc.path {
                w.ipc.retract(path.clone());
                if doc.lsp_open {
                    w.lsp.did_close(path, doc.language, doc.lsp_root.clone());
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
    #[allow(clippy::too_many_arguments)]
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
        popup_view.prefs.word_wrap = Some(false);
        popup_view.prefs.minimap = Some(false);
        let opening = Opening {
            origin: view,
            anchor: at,
            kind: PopupKind::Info,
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
                let found = find.found;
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
                }
                self.rebuild_find_shelf(view, false);
                self.set_status(format!("stopped at {found} matches"));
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
        let Opening { origin, anchor, kind, transient, asked } = opening;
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
            content: Box::new(EditorTab { doc, chrome }),
            kind,
            transient,
            asked,
            width: None,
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
        // entry keyed by a view nobody has, which is what makes `shelf_view`
        // point at nothing for the rest of the session.
        self.shelves.remove(&id);
        self.settle_trails(id, view.doc);
        // A report points into a view. The view going means the report is
        // about nothing, in whichever window was showing it.
        for window in self.windows.iter_mut() {
            if window.report.as_ref().is_some_and(|r| r.view == id) {
                window.report = None;
            }
            // And so does a list of what could be typed into it. It draws
            // nothing once the view is gone — `completions` looks the view up
            // — but it would sit there holding a server's whole answer until
            // something else opened one.
            if window.completion.as_ref().is_some_and(|c| c.view == id) {
                window.completion = None;
            }
        }
        if self.views.values().any(|v| v.doc == view.doc) {
            return;
        }
        if let Some(mut document) = self.docs.remove(view.doc) {
            self.keep_history(&document);
            if let Some(linked) = document.linked.take() {
                self.drop_links(*linked, false, w);
            }
            if let Some(path) = document.path.clone() {
                w.ipc.retract(path.clone());
                if document.lsp_open {
                    w.lsp.did_close(path, document.language, document.lsp_root.clone());
                }
            }
        }
        w.highlight.drop_doc(view.doc);
        w.prose.drop_doc(view.doc);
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
    fn stepped(&self, tab: TabId, dy: f32) -> (f32, usize) {
        let Some(view) = self.views.get(&tab) else {
            return (0.0, 0);
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return (view.scroll_y + dy, 0);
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
    fn max_scroll_row(&self, tab: TabId, max_line: f32) -> usize {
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
        let past_end = self.settings().scroll_past_end && !self.is_popup(tab);
        let fits = crate::tabs::editor::scroll_bound_rows(view.rows, past_end);
        crate::tabs::editor::tail_row(doc, &view.folds, self.tab_width(doc), width, fits, max_line)
    }

    /// Where a position in lines lands in a wrapped view: the scroll and the
    /// row inside its line. `None` when the view does not wrap.
    fn at_line_position(&self, tab: TabId, position: f32) -> Option<(f32, usize)> {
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
        (view.prefs.word_wrap(self.settings(), self.syntax_of(view.doc)) && view.cols > 0).then_some(view.cols)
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

    pub fn max_scroll_line(&self, tab: TabId) -> f32 {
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
        let past_end = self.settings().scroll_past_end && !self.is_popup(tab);
        // What the widget measured, when it has: only it knows where the text
        // wraps, and a wrapped line is several rows, so stopping a window's
        // worth of *lines* from the end would leave the last one below the
        // bottom edge. Never past the document, so an edit that shortened the
        // file cannot leave a stale measurement pointing into nothing, and
        // never before the line-count bound, which is the floor either way.
        let lines_bound =
            lines.saturating_sub(crate::tabs::editor::scroll_bound_rows(view.rows, past_end))
                as f32;
        lines_bound.max(view.tail.min(lines.saturating_sub(1) as f32))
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
                    .is_some_and(|view| !view.prefs.folding(self.settings(), self.syntax_of(view.doc)))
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
            true => (view.scroll_y, view.scroll_row) = (view.folds.to_visible(top) as f32, 0),
            false => view.scroll_y = view.folds.to_visible(top) as f32 + frac,
        }
        self.clamp_scroll(tab);
    }

    /// Fold, unfold or toggle at each of the lines a fold command names.
    fn fold(&mut self, tab: TabId, at: Option<usize>, how: tab::FoldOp) {
        // A view that does not fold does not fold from a chord either, or the
        // command would make folds the gutter has no arrow to undo.
        let folds = self
            .views
            .get(&tab)
            .is_some_and(|view| view.prefs.folding(self.settings(), self.syntax_of(view.doc)));
        if !folds {
            return;
        }
        let lines = self.fold_lines(tab, at);
        if lines.is_empty() {
            return;
        }
        self.refold(tab, |folds, text, version, tab_width| {
            for line in lines {
                // A line already folded, or hidden inside a fold, names that
                // fold: the arrow in the gutter and a caret parked on a head
                // both mean "this one".
                let folded = folds.fold_at(line).is_some() || folds.hides(line);
                let open = match how {
                    tab::FoldOp::Fold => false,
                    tab::FoldOp::Unfold => true,
                    tab::FoldOp::Toggle => folded,
                };
                if open {
                    folds.unfold(text, version, line);
                    continue;
                }
                if folded {
                    continue;
                }
                // The block this line heads, or — with the caret out in the
                // body of one — the block it is in. Bounded by the block,
                // which is what a person putting a caret in one meant.
                let head = match fold::foldable(text, tab_width, line) {
                    true => Some(line),
                    false => fold::enclosing(text, tab_width, line),
                };
                if let Some((head, end)) =
                    head.and_then(|h| Some((h, fold::extent(text, tab_width, h)?)))
                {
                    folds.fold(text, version, head, end);
                }
            }
        });
    }

    /// The lines a fold command acts on: the one that was pointed at, or the
    /// line of every caret — one command, every caret, like every other
    /// motion and edit here.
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
        let (start, end) = doc.line_range(target);
        // A column of carets is a *line* gesture — one caret per line — so the
        // column is the one in the line. A view that wraps carries a goal
        // measured inside a visual row instead (`resolve_motion`), which is a
        // different number, so it is not the one to carry across here.
        let column = edge.cursor - doc.text.line_to_char(line);
        let goal = match view.prefs.word_wrap(self.settings(), self.syntax_of(view.doc)) {
            true => column,
            false => edge.goal_col.unwrap_or(column),
        };
        let pos = (start + goal).min(end);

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
    Format(std::sync::Arc<crate::user::format::Format>),
    Folders(Vec<PathBuf>),
    /// Keymaps and menus: nothing but their files changes them.
    Fixed,
}

/// What a search did not look in, for the end of what it says.
fn left_out(files: usize) -> String {
    match files {
        0 => String::new(),
        1 => " (1 file is too large to search)".to_string(),
        n => format!(" ({n} files are too large to search)"),
    }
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
                at_start = !ch.is_alphanumeric();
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
        if !c.is_whitespace() || c == '\n' {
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
/// Which run of keystrokes an operation belongs to, for undo.
///
/// Only the three that a person performs by *repeating* a key group at all.
/// Everything else — a paste, an indent, a line duplicated, a newline — is one
/// deliberate action already, and one action is one undo. A newline in
/// particular ends the run rather than extending it: a line finished is the
/// natural place for Ctrl+Z to stop.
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
fn trailing_blanks(doc: &Document) -> Vec<Edit> {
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
        if from == end {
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

/// The line terminator a file without a final one is given on save, in the
/// file's own line ending. Nothing for an empty file.
fn final_newline_edit(doc: &Document) -> Option<Edit> {
    let len = doc.text.len_chars();
    if len == 0 || matches!(doc.text.char(len - 1), '\n' | '\r') {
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
    while c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.') {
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
fn closing_tag_after(text: &Rope, from: usize, name: &str, budget: usize) -> Option<(usize, usize)> {
    let len = text.len_chars();
    let stop = (from + budget).min(len);
    let mut index = from;
    let mut chars = text.chars_at(from);
    let mut depth = 1i32;
    while index < stop {
        let Some(c) = chars.next() else { break };
        if c != '<' {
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
fn opening_tag_before(text: &Rope, from: usize, name: &str, budget: usize) -> Option<(usize, usize)> {
    let stop = from.saturating_sub(budget);
    let mut index = from;
    let mut chars = text.chars_at(from);
    let mut depth = 1i32;
    while index > stop {
        let Some(c) = chars.prev() else { break };
        index -= 1;
        if c != '<' {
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

/// The two names to mark for a caret at `at`: the tag name it is standing in,
/// and the name of the tag that answers it.
///
/// Nothing is marked for a caret out among the attributes — the marking says
/// "this name answers that one", which is a sentence about names — and nothing
/// for a tag that answers itself, which has no partner to point at.
pub fn tag_pair(text: &Rope, at: usize, budget: usize) -> Option<((usize, usize), (usize, usize))> {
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
    let there = if tag.closing {
        opening_tag_before(text, open, &tag.name, budget)?
    } else {
        closing_tag_after(text, tag.end, &tag.name, budget)?
    };
    Some((here, there))
}

/// The name of the innermost tag still open at `at`: what a `</` is asking
/// for, and what Close Tag writes.
///
/// Bounded by `budget` characters back, so an unclosed tag far above costs a
/// keystroke rather than the file.
fn unclosed_tag_before(text: &Rope, at: usize, budget: usize) -> Option<String> {
    let at = at.min(text.len_chars());
    let stop = at.saturating_sub(budget);
    let mut index = at;
    let mut chars = text.chars_at(index);
    // The closing tags passed on the way back, innermost last: each one spends
    // the opening tag it belongs to, so what is left is what is still open.
    let mut pending: Vec<String> = Vec::new();
    while index > stop {
        let Some(c) = chars.prev() else { break };
        index -= 1;
        if c != '<' {
            continue;
        }
        let Some(tag) = tag_at(text, index) else {
            continue;
        };
        // A tag the caret is *inside* is not a tag that has been passed.
        if tag.end > at || self_answering(&tag) {
            continue;
        }
        if tag.closing {
            pending.push(tag.name);
            continue;
        }
        match pending.iter().rposition(|n| n.eq_ignore_ascii_case(&tag.name)) {
            Some(spent) => {
                pending.remove(spent);
            }
            None => return Some(tag.name),
        }
    }
    None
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
    let len = text.len_chars();
    let pos = pos.min(len);

    let mut start = pos;
    let mut chars = text.chars_at(pos);
    while let Some(c) = chars.prev() {
        if !is_word_char(c, separators) {
            break;
        }
        start -= 1;
    }
    let mut end = pos;
    let chars = text.chars_at(pos);
    for c in chars {
        if !is_word_char(c, separators) {
            break;
        }
        end += 1;
    }
    (start, end)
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
) -> Option<Vec<Caret>> {
    // Nothing selected anywhere: this press is the one that takes the word
    // under each caret. There is nothing to search for yet.
    let grown: Vec<Caret> = if view.has_selection() {
        view.carets().to_vec()
    } else {
        view.carets()
            .iter()
            .map(|c| {
                let (start, end) = word_at(text, c.cursor, separators);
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
        return Some(grown);
    }
    let width = end - start;
    // What is looked for is exactly what is selected, capitals and all: this
    // gesture is about the text under the caret, and folding it would put a
    // caret on a word somebody can see is spelled differently.
    let whole_word = word_bounded(text, start, end, separators)
        && text.slice(start..end).chars().all(|c| is_word_char(c, separators));
    let needle = needle::Needle::of(text, start, end, true, whole_word, separators);
    // A word just grown under a bare caret is the whole gesture for "next":
    // the word itself is the first occurrence.
    if mode == Occurrence::Next && !view.has_selection() {
        return Some(grown);
    }

    let caret_at = |at: usize, primary: bool| Caret {
        anchor: at,
        cursor: at + width,
        goal_col: None,
        primary,
    };

    if mode == Occurrence::All {
        let found = needle.find_in(text, 0, text.len_chars(), usize::MAX);
        if found.is_empty() {
            return Some(grown);
        }
        // The caret the view follows stays where the user was reading, so
        // selecting a hundred occurrences does not scroll them somewhere else.
        let lead = found.iter().position(|at| *at == start).unwrap_or(0);
        return Some(
            found
                .iter()
                .enumerate()
                .map(|(index, at)| caret_at(*at, index == lead))
                .collect(),
        );
    }

    // The ones already selected: an occurrence sitting under one of them is not
    // a new one, whichever gesture ran into it.
    let kept: Vec<Caret> = match mode {
        // Skipping drops the last one found — the primary — and takes the next
        // instead, so it is the only caret not carried over.
        Occurrence::Skip => grown.iter().filter(|c| !c.primary).copied().collect(),
        _ => grown.clone(),
    };
    let taken: HashSet<usize> = kept.iter().map(|c| c.range().0).collect();

    // Forward from the end of the last one found, wrapping. At most one attempt
    // per caret already placed: past that every occurrence is spoken for, and
    // the search would be going round in circles.
    let mut from = end;
    let mut next = None;
    for _ in 0..=kept.len() {
        let Some(at) = needle.next(text, from) else {
            break;
        };
        if !taken.contains(&at) {
            next = Some(at);
            break;
        }
        from = at + 1;
    }
    let Some(at) = next else { return Some(grown) };
    let mut carets: Vec<Caret> = kept
        .iter()
        .map(|c| Caret {
            primary: false,
            ..*c
        })
        .collect();
    carets.push(caret_at(at, true));
    Some(carets)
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
        let col = goal.unwrap_or_else(|| pos - text.line_to_char(line));
        let (start, end) = doc.line_range(target);
        ((start + col).min(end), Some(col))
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
        let col = goal.unwrap_or(pos - text.line_to_char(at) - ranges[row].0);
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
        // The furthest along this row the caret may land: the end of the line
        // on its last row, and one short of the break on any other. A caret
        // sitting exactly on a wrap point is drawn at the *start of the next
        // row* — so landing there would move the caret two rows for one press,
        // which is the jump this whole arm is about.
        let limit = match row + 1 == ranges.len() {
            true => row_end,
            false => row_end.saturating_sub(1).max(row_start),
        };
        (doc.line_range(at).0 + (row_start + col).min(limit), Some(col))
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
    if let Ok(there) = path.canonicalize() {
        return there;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(dir) = parent.canonicalize()
    {
        return dir.join(name);
    }
    path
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
    // The environment's, not a crate's idea of it: `$HOME` is what the shell
    // that launched us was in, which is the thing being refused.
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    dir.parent().is_some() && Some(dir) != home.as_deref()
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
fn files_title(query: &str) -> String {
    match query.is_empty() {
        true => "Named:".to_string(),
        false => format!("Named: {query}"),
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
        false => format!("Find: {query}"),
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

fn split_terminator(text: &str) -> (&str, &str) {
    if let Some(core) = text.strip_suffix("\r\n") {
        (core, "\r\n")
    } else if let Some(core) = text.strip_suffix('\n') {
        (core, "\n")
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

fn comment_shape(
    doc: &Document,
    first: usize,
    last: usize,
    prefix: Option<&str>,
    block: Option<(&str, &str)>,
    margin: bool,
    limit: usize,
) -> Option<CommentShape> {
    let text = &doc.text;
    let (mut lines, mut all_prefixed, mut all_wrapped) = (0usize, prefix.is_some(), block.is_some());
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
        let indent = match margin {
            true => 0,
            false => body.chars().take_while(|c| c.is_whitespace()).count(),
        };
        let at: String = body.chars().skip(indent).collect();
        if let Some(prefix) = prefix {
            all_prefixed &= at.starts_with(prefix);
        }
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
    (open, close): &(String, String),
    whole: bool,
) -> Option<(Vec<Edit>, usize)> {
    let text = &doc.text;
    let (sel_start, sel_end) = caret.range();
    let first = text.char_to_line(sel_start.min(text.len_chars()));
    let last = text.char_to_line(sel_end.min(text.len_chars()));
    let (open, close) = (open.trim(), close.trim());

    // The other kind of comment, when the language has one. Lines already
    // carrying its marker are *converted* rather than wrapped a second time:
    // `// a` becomes `/* a */`, not `/* // a */`, which is the same thing the
    // line toggle does with a wrapped line and is what asking for the other
    // style means.
    let line_prefix = doc
        .syntax_rules
        .as_deref()
        .and_then(|rules| rules.line_comment.as_deref())
        .map(str::trim_end)
        .filter(|prefix| !prefix.is_empty());
    let margin = doc
        .syntax_rules
        .as_deref()
        .is_some_and(|rules| rules.line_comment_at_margin);

    // Uncomment only when every line that has anything on it is already a
    // comment — each one its own, or all of them one — so a half-commented
    // selection comments the rest rather than unwrapping the ones that were
    // done.
    let shape = comment_shape(doc, first, last, line_prefix, Some((open, close)), margin, usize::MAX)?;
    if shape == CommentShape::Nothing {
        return None;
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
                    CommentShape::Lines => line_prefix
                        .and_then(|prefix| inner.strip_prefix(prefix))
                        .unwrap_or(inner)
                        .trim_start(),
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
    let rules = doc.syntax_rules.as_deref()?;
    let (open, close) = rules.block_comment.as_ref()?;
    let (open, close) = (open.trim(), close.trim());
    let prefix = rules
        .line_comment
        .as_deref()
        .map(str::trim_end)
        .filter(|prefix| !prefix.is_empty());
    let margin = rules.line_comment_at_margin;
    let len = doc.text.len_chars();
    let first = doc.text.char_to_line(start.min(len));
    let last = doc.text.char_to_line(end.min(len));
    // Lines that are already a comment of some kind answer for themselves.
    let here = comment_shape(doc, first, last, prefix, Some((open, close)), margin, usize::MAX)?;
    if here != CommentShape::Plain {
        return None;
    }
    let (top, bottom) = enclosing_block(doc, first, last, open, close, scan)?;
    // It only proposed a range; this is what says it is really one comment, so
    // a wrong guess costs nothing.
    let found = comment_shape(doc, top, bottom, prefix, Some((open, close)), margin, usize::MAX);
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
    let want = dedented_to(doc, rules, line, &step)?;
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
/// What the server complained about at `at`, as the markdown that goes above a
/// hover answer — empty when it had nothing to say, which is the usual case.
///
/// Severity is written rather than coloured: a composed document is markdown
/// and code, and the only weight it has to give a word is the emphasis the
/// painter draws heavier. Ends with a rule, so the complaint and the answer
/// read as two things.
/// The complaints at a character, as the markdown that goes above a hover — and
/// the severity of each, in the order they were written, so the popup can wash
/// each one in its own colour once the markdown has been rendered.
///
/// Every complaint is one blank-line-separated block and nothing else is, which
/// is what makes pairing the blocks back up with the severities exact: a blank
/// line *inside* a message is collapsed on the way out, because a server that
/// writes a paragraph break in the middle of one sentence would otherwise turn
/// one complaint into two.
fn diagnostics_markdown(doc: &Document, at: usize) -> (String, Vec<Severity>) {
    let items = doc.diagnostics_at(at);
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
            out.push_str(" (");
            out.push_str(source);
            out.push(')');
        }
        out.push_str(":** ");
        // A message is prose, and a server is free to write several lines of
        // it. They are kept; the blank ones between them are not.
        for (n, line) in item
            .message
            .trim()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .enumerate()
        {
            if n > 0 {
                out.push('\n');
            }
            out.push_str(line);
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
    let targets = line_blocks(
        doc,
        folds,
        carets,
        op,
        matches!(op, EditOp::MoveLines { .. }),
        tags.scan,
    );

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
        _ => Vec::new(),
    };

    let mut edits: Vec<Edit> = Vec::new();
    let mut after: Vec<Caret> = Vec::new();
    let mut delta: isize = 0;
    let asked = op;
    for (index, caret) in targets.iter().enumerate() {
        if repeats.get(index) == Some(&true)
            && let Some(landed) = after.last().copied()
        {
            after.push(Caret { primary: caret.primary, ..landed });
            continue;
        }
        let caret = caret.shifted(delta);
        let own;
        // A `Paste`, not an `Insert`: a part is text arriving, never a key
        // typed, so a `(` that lands on a selection replaces it, not wraps it.
        let op = match &split {
            Some(parts) => {
                own = EditOp::Paste(parts.get(index).cloned().unwrap_or_default());
                &own
            }
            None => op,
        };
        // Shifting a block of lines leaves it selected, so Tab can be pressed
        // again — and shift+Tab can take back the level it just added. Asked
        // before the edits land, of the document they were built against, and
        // per caret: `line_scoped` is what separates a selection that shifts
        // its lines from one a tab stop simply replaces.
        let keep_selection = caret.has_selection()
            && matches!(op, EditOp::Indent | EditOp::Outdent)
            && line_scoped(op, doc, &caret);
        // A selection typed over with a bracket or quote is wrapped, and stays
        // selected inside the pair, so a second one wraps it again.
        let wraps = caret.has_selection()
            && prefs.auto.pairs
            && matches!(op, EditOp::Insert(s) if single_char(s).and_then(closer_of).is_some());
        let Some((built, cursor)) =
            build_edits(doc, &caret, op, prefs)
        else {
            // Nothing to do at this caret — the others still act.
            after.push(caret);
            continue;
        };
        delta += built
            .iter()
            .map(|e| e.inserted.chars().count() as isize - e.removed.chars().count() as isize)
            .sum::<isize>();
        for edit in &built {
            doc.apply_edit(edit);
        }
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
            _ if keep_selection => {
                // The same span, where the indentation left it. A selection
                // pinned to the start of a line stays there — `map_position`
                // leaves a position that an insertion begins at alone — so the
                // block still covers whole lines however many times it moves.
                let (start, end) = caret.range();
                Caret {
                    anchor: document::map_position(start, &built),
                    cursor: document::map_position(end, &built),
                    goal_col: None,
                    primary: caret.primary,
                }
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
        } else {
            after.push(next);
        }
        edits.extend(built);
    }

    // No text changed. The carets may still have moved — sliding a line past
    // an identical one is a move with nothing to splice — so the answer is
    // "nothing happened" only when they did not.
    if edits.is_empty() && after == targets {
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
        EditOp::Indent => {
            let len = doc.len_chars();
            let (start, end) = caret.range();
            doc.text.char_to_line(start.min(len)) != doc.text.char_to_line(end.min(len))
        }
        _ => false,
    }
}

/// Fuse line-scoped carets that share a line into one caret spanning the block
/// they cover, so a per-line operation runs once per line rather than once per
/// caret. With `adjacent`, blocks that merely neighbour each other fuse too.
///
/// Carets the operation is *not* line-scoped for pass through untouched: two
/// bare carets on one line each type their own tab, and fusing them would turn
/// the text between them into a selection nobody made.
fn line_blocks(
    doc: &Document,
    folds: &fold::Folds,
    carets: &[Caret],
    op: &EditOp,
    adjacent: bool,
    scan: usize,
) -> Vec<Caret> {
    let len = doc.len_chars();
    let line_of = |pos: usize| doc.text.char_to_line(pos.min(len));
    let reach = usize::from(adjacent);
    let mut out: Vec<Caret> = Vec::with_capacity(carets.len());
    let mut fusable = false;
    for caret in carets {
        if !line_scoped(op, doc, caret) {
            out.push(*caret);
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
        let end = match folds.fold_at(line_of(end)) {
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
            Some(prev) if fusable && line_of(prev.range().1) + reach >= line_of(start) => {
                prev.anchor = prev.range().0;
                prev.cursor = prev.range().1.max(end);
                prev.primary |= caret.primary;
            }
            _ => out.push(Caret {
                anchor: start,
                cursor: end,
                goal_col: None,
                primary: caret.primary,
            }),
        }
        fusable = true;
    }
    out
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
fn pair_on_type(text: &Rope, start: usize, end: usize, typed: &str) -> Option<(Vec<Edit>, usize)> {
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
    let free = next.is_none_or(|n| n.is_whitespace() || matches!(n, ')' | ']' | '}' | '>' | ';' | ',' | ':'));
    free.then(|| (vec![insert(start, format!("{c}{close}"))], start + 1))
}

/// Build the edits one caret's worth of an operation needs, plus where that
/// caret ends up. Multi-line edits are emitted bottom-up so earlier offsets
/// stay valid as they are applied.
fn build_edits(
    doc: &Document,
    caret: &Caret,
    op: &EditOp,
    prefs: &EditPrefs<'_>,
) -> Option<(Vec<Edit>, usize)> {
    let EditPrefs { tab_width, indent_tabs, separators, tags, auto, rules } = prefs;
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
                .then(|| unclosed_tag_before(text, sel_start - 1, tags.scan))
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
                && let Some(paired) = pair_on_type(text, sel_start, sel_end, s)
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
                    EditOp::DeleteWord { forward: false } => (word_left(text, cursor_before, separators), cursor_before),
                    EditOp::DeleteWord { forward: true } => (cursor_before, word_end(text, cursor_before, separators)),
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
            let indent = line_indent(doc, line);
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
            let rules = language.filter(|_| auto.indent);
            // Asked about the part of the line the caret leaves behind, not the
            // whole line: pressing Return in the middle of `{ x }` opens a block
            // if the `{` is above the caret and does not if it is below it.
            let before: String = text.slice(line_start..sel_start).chars().collect();
            let trailing: String = text.slice(sel_end..line_end.max(sel_end)).chars().collect();
            // And about the line above, which is what says whether this line's
            // indent was hung on it by a braceless `if` — one line, and only
            // when there is one, so this is a lookup and not a walk.
            let above = line.checked_sub(1).map(|above| {
                let (start, end) = doc.line_range(above);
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
            if item.as_ref().is_some_and(|item| item.empty && trailing.is_empty()) {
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

            // The file's own terminator, not `\n`: a CRLF file typed into
            // otherwise grows lines that end differently from the ones above
            // them, and comes out of a save as a whole-file diff.
            let mut inserted = String::from(doc.line_ending.as_str());
            match &item {
                Some(item) => {
                    inserted.push_str(&item.indent);
                    inserted.push_str(&item.next);
                }
                None => inserted.push_str(deeper.as_deref().unwrap_or(&indent)),
            }
            let cursor = sel_start + inserted.chars().count();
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
                && deeper
                    .as_deref()
                    .is_some_and(|new| new.chars().count() > indent.chars().count());
            if opened && rules.is_some_and(|rules| rules.closes_block(trailing.trim_start())) {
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
            let last = text.char_to_line(sel_end);
            if !has_sel || first == last {
                // Tab to the next tab stop — or one tab, in a file that
                // indents with tabs.
                let line_start = text.line_to_char(first);
                let col = sel_start - line_start;
                let inserted = if indent_tabs {
                    "\t".to_string()
                } else {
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
            let last = text.char_to_line(sel_end);
            let mut edits = Vec::new();
            let mut removed_at_cursor = 0;
            for line in (first..=last).rev() {
                let (start, end) = doc.line_range(line);
                // One tab is one level; spaces are a tab stop's worth. Taking
                // `tab_width` characters off a tab-indented line would strip
                // four levels at once.
                let n = if text.slice(start..end).chars().next() == Some('\t') {
                    1
                } else {
                    text.slice(start..end)
                        .chars()
                        .take(tab_width)
                        .take_while(|c| *c == ' ')
                        .count()
                };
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
            let last = text.char_to_line(sel_end);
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

                EditOp::MoveLines { down } => {
                    // Swap the block with its neighbour as one splice: the
                    // neighbour's own terminator is reused so the file keeps
                    // ending exactly as it did.
                    let (region_start, region_end, inserted, shift) = if *down {
                        if last + 1 >= text.len_lines() || end >= len {
                            return None;
                        }
                        let (_, next_end) = full(last + 1);
                        let next = slice(end, next_end);
                        let (body_core, body_term) = split_terminator(&body);
                        let (next_core, next_term) = split_terminator(&next);
                        let inserted = format!("{next_core}{body_term}{body_core}{next_term}");
                        let shift = next_core.chars().count() + body_term.chars().count();
                        (start, next_end, inserted, shift as isize)
                    } else {
                        if first == 0 {
                            return None;
                        }
                        let (prev_start, _) = full(first - 1);
                        let prev = slice(prev_start, start);
                        let (body_core, body_term) = split_terminator(&body);
                        let (prev_core, prev_term) = split_terminator(&prev);
                        let inserted = format!("{body_core}{prev_term}{prev_core}{body_term}");
                        let shift = -((start - prev_start) as isize);
                        (prev_start, end, inserted, shift)
                    };
                    let removed = slice(region_start, region_end);
                    // The neighbour reads the same as the block — two
                    // identical lines, or a run of blank ones. The text does
                    // not change, but the caret still moved a line, and
                    // stopping here is what left it stuck: every further press
                    // asked to swap the same two identical lines again. No
                    // edit, and the caret goes where the move put it.
                    if removed == inserted {
                        return Some((Vec::new(), cursor_before.saturating_add_signed(shift)));
                    }
                    (
                        vec![Edit {
                            start: region_start,
                            removed,
                            inserted,
                        }],
                        cursor_before.saturating_add_signed(shift),
                    )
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
                (text.char_to_line(sel_start), text.char_to_line(sel_end))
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
            let mut lines: Vec<&str> = core
                .split('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .collect();
            lines.sort_unstable();
            // Sorted, so the repeats are neighbours and one pass finds them.
            lines.dedup();
            let mut inserted = lines.join(nl);
            inserted.push_str(term);
            let removed = slice(start, end);
            if removed == inserted {
                return None;
            }
            (
                vec![Edit {
                    start,
                    removed,
                    inserted,
                }],
                start,
            )
        }

        EditOp::ToggleComment => {
            // What *this* language calls a comment, out of the
            // `.tmPreferences` the colourer resolved for it — three hundred
            // languages rather than the seventeen `Language::line_comment` has
            // an answer for.
            //
            // A language that has answered wins outright, **including when what
            // it has is a block comment and no line comment**. The fallback may
            // not be consulted for the line token alone and then talk over the
            // language about the rest: `Language::Css` used to sit in the `//`
            // row of that table, `//` is not a comment in CSS at any point, and
            // that is exactly the shape of the mistake — the table knowing less
            // and being asked anyway. It is for a document nothing has answered
            // about yet: the frames before the first colours arrive, and a
            // composed document, which is several languages and has no single
            // answer.
            let rules = doc
                .syntax_rules
                .as_deref()
                .filter(|rules| rules.line_comment.is_some() || rules.block_comment.is_some());
            let line_token = match rules {
                Some(rules) => rules.line_comment.as_deref(),
                None => doc.language.line_comment(),
            };
            // A language with no line comment at all — CSS, every XML dialect —
            // says so by shipping only a block one, and then a comment is a
            // wrap rather than a prefix.
            let Some(prefix) = line_token else {
                return block_comment(doc, caret, rules?.block_comment.as_ref()?, false);
            };
            // Sublime writes the trailing space into the token itself (`"// "`)
            // and this editor's own table does not (`"//"`), so the token is
            // trimmed to recognise a comment and spaced to write one. Never
            // both: `"//  "` on every toggle would walk the text right.
            let prefix = prefix.trim_end();
            let first = text.char_to_line(sel_start);
            let last = text.char_to_line(sel_end);

            // Uncomment only if every non-blank line is already commented.
            // Fixed-form Fortran's marker is a `C` in column one and is nothing
            // anywhere else; a Makefile wants its `#` at the margin rather than
            // inside the tab a recipe line starts with. Everywhere else the
            // marker follows the code, which is what a reader of the diff
            // expects. `TM_COMMENT_DISABLE_INDENT` is the language saying which.
            let margin = rules.is_some_and(|rules| rules.line_comment_at_margin);
            let column = |body: &str| match margin {
                true => 0,
                false => body.chars().take_while(|c| c.is_whitespace()).count(),
            };

            // What these lines already are. The block pair is asked about too,
            // because a selection that is wrapped in the *other* style is
            // converted rather than commented twice — the same swap the block
            // toggle makes the other way.
            let block = rules
                .and_then(|rules| rules.block_comment.as_ref())
                .map(|(open, close)| (open.trim(), close.trim()));
            let shape = comment_shape(doc, first, last, Some(prefix), block, margin, usize::MAX)?;
            if shape == CommentShape::Nothing {
                return None;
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
                        let mut n = prefix.chars().count();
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
            return block_comment(doc, caret, doc.syntax_rules.as_deref()?.block_comment.as_ref()?, true);
        }

        EditOp::SwapQuotes => {
            // The lines this caret touches, bottom-up so the offsets above
            // stay valid as they are applied. Bounded by the selection, and a
            // line with nothing to swap is not an edit.
            let first = text.char_to_line(sel_start);
            let last = text.char_to_line(sel_end);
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
            let last = text.char_to_line(sel_end);
            if first == 0 {
                return None;
            }
            let above = text.line_to_char(first - 1);
            let start = text.line_to_char(first);
            let end = if last + 1 < text.len_lines() { text.line_to_char(last + 1) } else { len };
            let upper = slice(above, start);
            let block = slice(start, end);
            let (upper_core, upper_term) = split_terminator(&upper);
            let (block_core, block_term) = split_terminator(&block);
            // Each keeps the other's terminator, so the file ends as it did.
            let inserted = format!("{block_core}{upper_term}{upper_core}{block_term}");
            let after = above + inserted.chars().count();
            let removed = slice(above, end);
            if removed == inserted {
                return Some((Vec::new(), after));
            }
            (vec![Edit { start: above, removed, inserted }], after)
        }

        EditOp::JoinLines => {
            // A bare caret, or a selection on one line, pulls the next line up.
            let first = text.char_to_line(sel_start);
            let final_line = text.len_lines() - 1;
            let mut last = text.char_to_line(sel_end).max(first + 1).min(final_line);
            // The empty line after a final terminator is not a line: joining
            // it would only take the file's last newline away.
            if last == final_line && doc.line_range(last).0 == len {
                last = last.saturating_sub(1);
            }
            if last <= first {
                return None;
            }
            let blank = |pos: usize| matches!(text.char(pos), ' ' | '\t');
            let mut edits = Vec::new();
            for line in (first..last).rev() {
                let (line_start, line_end) = doc.line_range(line);
                let (next_start, next_end) = doc.line_range(line + 1);
                let mut from = line_end;
                while from > line_start && blank(from - 1) {
                    from -= 1;
                }
                let mut to = next_start;
                while to < next_end && blank(to) {
                    to += 1;
                }
                // A space between two things, and nothing against an empty side.
                let joiner = match from == line_start || to == next_end {
                    true => String::new(),
                    false => " ".to_string(),
                };
                edits.push(Edit { start: from, removed: slice(from, to), inserted: joiner });
            }
            // Where the first of them was joined: built bottom-up, so the last
            // edit is the topmost and nothing above it moved.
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
            let name = unclosed_tag_before(text, sel_start, tags.scan)?;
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
mod safety;

#[cfg(test)]
mod tests;

