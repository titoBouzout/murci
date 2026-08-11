pub mod action;
pub mod codec;
pub mod derived;
pub mod dialog;
pub mod document;
pub mod filetree;
pub mod fold;
pub mod history;
pub mod jumps;
pub mod palette;
pub mod paths;
pub mod popup;
pub mod window;
pub mod tab;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use ropey::Rope;
use slotmap::SlotMap;

use crate::keymap::Keymap;
use crate::panels::{default_panels, Panel, PanelId};
use crate::syntax::{Language, Segment};
use crate::tabs::editor::{Chrome, EditorTab};
use crate::ui::theme::Theme;
use crate::user::menus::Menus;
use crate::user::session::{self, Session};
use crate::user::settings::Settings;
use crate::user::syntax_colors::SyntaxColors;

use action::ClipOp;

/// Clipboard work the frame loop performs on our behalf, since the clipboard
/// belongs to egui and `apply` has no access to a context.
pub enum ClipboardJob {
    /// Ask the backend to deliver a cut/copy/paste event.
    Request(ClipOp),
    /// Put this text on the clipboard.
    Text(String),
}
use crate::workers::highlight::HighlightRequest;
use crate::workers::lsp::{Ask, Loc, LspReply, LspStatus};
use crate::user::settings::BinaryFiles;
use crate::workers::fs::WatchScope;
use crate::workers::Workers;

use action::Action;
use document::{Band, DocId, Document, Edit, Severity};
use history::{Carets, Transaction};
use filetree::{FileTree, SearchState, SelectMode};
use jumps::JUMP_LINES;
use popup::{Job, Popup, PopupKind};
use window::{Pane, Window, WindowId};
use tab::{Caret, Case, EditOp, EditorView, Motion, Occurrence, Occurrences, Tab, TabId};
use filetree::Place;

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
#[derive(Clone, Copy, PartialEq, Eq)]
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
    /// Whether a location comes back as a popup rather than as a jump.
    peek: bool,
    /// Asked by the pointer resting, not by the user: the answer appears
    /// without taking the keyboard, and leaves when the pointer does.
    auto: bool,
    /// The formatter has already had this answer. Set when the reply is handed
    /// to the format worker and the ask is put back to wait for it, so the
    /// answer that comes back is built into a popup instead of being sent
    /// round again.
    formatted: bool,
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

/// The window the platform gave us at startup, and the one `settings.json`
/// follows. Every other window is opened by us, numbered from two, and is a
/// branch of the one it was opened from.
const FIRST_WINDOW: WindowId = WindowId(1);

/// How long the preferences have to stay still before they are written back to
/// `settings.json`. Long enough that a zoom held down is one write.
const SETTINGS_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// A peek whose file is still being read.
struct PendingPeek {
    path: PathBuf,
    origin: TabId,
    anchor: usize,
    line: usize,
    character: usize,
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
    next_tab_id: u64,

    /// The shells. The first is the one the platform gave us at startup;
    /// the rest are viewports opened on top of it.
    windows: Vec<Window>,
    /// The window commands act on: the one being rendered, and between frames
    /// the one the desktop says is focused, so a worker's reply lands where the
    /// user is looking.
    window: WindowId,
    next_window_id: u64,

    pub panels: Vec<Box<dyn Panel>>,
    /// What the disk said, shared by every window on purpose: the listings and
    /// the watches are one lazy view of the same disk, and a second copy would
    /// be a second watch on every folder. Which folders a window *shows*, which
    /// of them are open and what is selected is the shape of that window's
    /// sidebar, and lives in `Window.tree`.
    pub tree_cache: crate::state::filetree::TreeCache,
    pub search: SearchState,
    pub lsp: HashMap<Language, LspStatus>,

    /// Every root folder this editor has ever been pointed at, sorted, as it
    /// stands in `folders.json`. Shared by every window: it is a list of places
    /// to work, not a property of a shell. Read from the file and written back
    /// by a worker — never grown here, or two windows would disagree with disk.
    pub folders: Vec<PathBuf>,
    /// What was wrong with it, if anything. Reported like a keymap error
    /// rather than being fatal: a scheme that will not parse leaves the
    /// built-in colours, which is what you need to go and fix it.
    pub theme_errors: Vec<String>,
    /// Bumped whenever any window's colours are rebuilt. Nothing here reads
    /// it: it is how the frame loop knows the frames egui draws for itself
    /// need dressing again, without comparing two themes to find out.
    pub theme_rev: u64,
    pub keymap: Keymap,
    /// The sidebar's map: the same grammar over the same commands, read only
    /// while the file tree has the keyboard. Kept apart rather than merged
    /// because a chord in it is not the chord it is in the other one — Down is
    /// a row here and a line in the editor — and dispatched first, so what it
    /// does not claim carries on to `keymap`.
    pub tree_keymap: Keymap,
    pub menus: Menus,
    /// What the prose checker asks and where — `language-tool.json`, whole. Shared
    /// with the worker as it stands rather than copied field by field: it is
    /// one question ("what does the checker do here?") and it travels with
    /// every check.
    pub language_tool: std::sync::Arc<crate::user::language_tool::LanguageTool>,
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
    /// Clipboard work for the frame loop: egui owns the clipboard, not us.
    pub clipboard: Vec<ClipboardJob>,
    /// Every syntax the colourer can use, by name, alphabetically. Told to us
    /// by the highlight worker, which is the only thread the definitions live
    /// on; empty until it has read them, which is the first thing it does.
    /// Around two hundred short names, each with the source it came from —
    /// a list to pick from, never walked for anything else.
    pub syntax_names: Vec<crate::syntax::sublime::SyntaxName>,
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
    /// Folders a branch has been asked about and not yet answered for. One
    /// question per folder in flight, however many files in it opened at once
    /// — and the answer clears it, so saving or moving asks again rather than
    /// leaving the status line reporting a branch that has been left since.
    git_asks: HashSet<PathBuf>,
    /// A jump requested before its file finished loading: path, line, column
    /// and whether that column counts UTF-16 units rather than characters.
    pending_goto: Option<(PathBuf, usize, usize, bool)>,
    /// The buffer state captured at the moment a save was dispatched — what
    /// the file will hold when the write lands, named so that undoing back to
    /// it later reads as clean. See `Document::saved`.
    saving: HashMap<PathBuf, u64>,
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
    next_ask: u64,
    /// A peek requested before its file finished loading.
    pending_peek: Option<PendingPeek>,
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
    /// Set for the length of the read that follows a restore of the defaults.
    ///
    /// Ordinarily a window keeps the preferences it disagreed with the file
    /// about, which is the eighth rule and why `rebase` exists. A restore is
    /// the one read that is not the file changing its mind but the user
    /// discarding it, so there is nothing left for a window to be disagreeing
    /// *with*: every window becomes the templates, as if it had just started.
    restoring_defaults: bool,
    /// What `settings.json` says: read from it, or last written to it.
    ///
    /// Never the live answer to anything — that is `settings()`, which is the
    /// window's. This is the file, and it has two jobs. It is what a *new*
    /// window with no parent starts from, and it is what says which of a
    /// window's preferences are its own: the ones that differ from this. So a
    /// hand edit reaches every window that never disagreed, and none of the
    /// ones that did.
    ///
    /// The first window is kept equal to it — a preference changed there is a
    /// preference written to the file, which is what a single-window editor
    /// has always done. A second window branches instead, and the branch is
    /// carried across a restart by `session.json`. See `file_settings`.
    pub defaults: Settings,
    /// When the preferences last moved away from that, if they have.
    settings_touched: Option<std::time::Instant>,
    /// The same, for `theme.json`: what the file said when it was last read.
    ///
    /// Geometry is not usually something the editor changes — a padding is
    /// typed into the file and that is that — but three of the numbers in it
    /// are dragged: the sidebar's width, the minimap's, and the ceiling a
    /// popup may be pulled out to. So the file has to be kept saying what the
    /// window is actually doing, for exactly the reason `settings.json` does
    /// (the sixth rule), and a window that has dragged one of them keeps its
    /// own answer when the file is read again (the eighth).
    pub theme_defaults: crate::user::theme::Metrics,
    /// When the geometry last moved away from that, if it has.
    metrics_touched: Option<std::time::Instant>,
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
            next_tab_id: 1,
            windows: vec![Window::new(
                WindowId(1),
                Settings::default(),
                Theme::default(),
                SyntaxColors::default(),
            )],
            window: WindowId(1),
            next_window_id: 2,
            panels: default_panels(),
            tree_cache: Default::default(),
            search: SearchState::default(),
            lsp: HashMap::new(),
            folders: Vec::new(),
            theme_errors: Vec::new(),
            theme_rev: 0,
            keymap: Keymap::default(),
            tree_keymap: Keymap::tree(),
            menus: Menus::default(),
            language_tool: std::sync::Arc::new(crate::user::language_tool::LanguageTool::default()),
            lsp_settings: std::sync::Arc::new(crate::user::lsp::Lsp::default()),
            git_settings: std::sync::Arc::new(crate::user::git::Git::default()),
            clipboard: Vec::new(),
            syntax_names: Vec::new(),
            should_quit: false,
            should_restart: false,
            settings_read: false,
            should_raise: None,
            should_drag: None,
            should_resize: None,
            should_fullscreen: None,
            should_minimize: None,
            should_maximize: None,
            places: crate::user::places::Places::default(),
            opening: HashMap::new(),
            git_asks: HashSet::new(),
            pending_goto: None,
            saving: HashMap::new(),
            restoring: HashMap::new(),
            reopening: HashMap::new(),
            pending_drop: None,
            carrying: None,
            close_after_save: HashMap::new(),
            asks: HashMap::new(),
            next_ask: 1,
            pending_peek: None,
            user_marks: HashMap::new(),
            restoring_defaults: false,
            defaults: Settings::default(),
            settings_touched: None,
            theme_defaults: crate::user::theme::Metrics::default(),
            metrics_touched: None,
            conflicts: HashSet::new(),
            cut: Vec::new(),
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

    /// This window's preferences. *The* way to read a setting: there is no
    /// program-wide answer to "is word wrap on" — there is this window's, and
    /// the next window is free to disagree.
    pub fn settings(&self) -> &Settings {
        &self.win().settings
    }

    /// The colours this window draws with.
    pub fn theme(&self) -> &Theme {
        &self.win().theme
    }

    /// What this window colours *code* with. A separate answer from the theme
    /// on purpose: the two are different questions, and a widget drawing the
    /// window cannot reach this one.
    pub fn syntax(&self) -> &SyntaxColors {
        &self.win().syntax
    }

    /// The geometry this window lays itself out with. Read it rather than
    /// `theme_defaults`: a width that has been dragged is this window's, the
    /// same way a preference is.
    pub fn metrics(&self) -> &crate::user::theme::Metrics {
        &self.win().theme.metrics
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
        &mut self.win_mut().settings
    }

    fn metrics_mut(&mut self) -> &mut crate::user::theme::Metrics {
        &mut self.win_mut().theme.metrics
    }

    /// What belongs in `theme.json`, for the same reason `file_settings` is
    /// what belongs in `settings.json`: the first window's.
    pub fn file_metrics(&self) -> &crate::user::theme::Metrics {
        self.win_by(FIRST_WINDOW)
            .map(|win| &win.theme.metrics)
            .unwrap_or(&self.theme_defaults)
    }

    /// Change a preference in every window at once.
    ///
    /// For the few that are not about a window at all — a syntax pinned to an
    /// extension is about a file type, and the file is quite possibly open in
    /// the other window. Everything else is `settings_mut`, which is this
    /// window's and nobody else's.
    fn set_everywhere(&mut self, change: impl Fn(&mut Settings)) {
        for win in self.windows.iter_mut() {
            change(&mut win.settings);
        }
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

    /// What belongs in `settings.json`: the first window's preferences.
    ///
    /// The window the platform gave us is the one the file follows — it is
    /// there before any preference can be changed, and every other window is a
    /// branch of it, carried across a restart by the session instead. Once it
    /// is closed nothing writes the file any more: the survivor's own answers
    /// are its own, and a window closing is not the user saying they should
    /// become everyone's.
    pub fn file_settings(&self) -> &Settings {
        self.win_by(FIRST_WINDOW)
            .map(|win| &win.settings)
            .unwrap_or(&self.defaults)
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
        self.win_mut().status = status.into();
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
    pub fn tab_label(&self, path: &Path) -> String {
        let depth = path.components().count();
        for take in 1..=depth {
            // Another *view of the same file* is not a clash: two tabs on one
            // path are one buffer by the fourth rule, and no amount of folder
            // above them would ever tell them apart. Everything else with the
            // same tail is.
            let mine = self.win().tabs.iter().all(|tab| {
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
    /// The focused view's, so a peeked file answers for itself while it has the
    /// keyboard — but only when it has a file behind it: a hover reply is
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
                doc.dirty_from = 0;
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
                [
                    dir.clone(),
                    dir.join("settings"),
                    dir.join("theme"),
                    dir.join("session"),
                    dir.join("shortcuts"),
                    dir.join("menus"),
                    dir.join(crate::user::syntax_colors::DIR),
                ]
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
        self.sync_watches(WatchScope::Docs, dirs.clone(), files, w);

        // And the repositories those files are in, for their `HEAD` — the one
        // file that says which branch you are on. Switch branches in a terminal
        // and this is what tells the status line; without it, it goes on naming
        // the branch you were on until a save happens to ask again.
        //
        // One watch per repository, not per file: several files out of one
        // checkout are one `.git` between them. Bounded by what is open and
        // dropped as the last file in a repository closes, like every other
        // watch here — and non-recursive, so a repository with a large object
        // store costs nothing to watch.
        let mut repos: Vec<PathBuf> = dirs
            .iter()
            .filter_map(|dir| crate::workers::fs::head_dir(dir))
            .collect();
        repos.sort();
        repos.dedup();
        // One file in each of them is the reason for the watch. Everything else
        // git writes there — the index on every `git status`, the locks, the
        // logs — is churn this editor does not read.
        let heads: Vec<PathBuf> = repos.iter().map(|dir| dir.join("HEAD")).collect();
        self.sync_watches(WatchScope::Repos, repos, heads, w);
    }

    /// A path that was on its way to becoming a tab and will not be one.
    /// Everything waiting on it has to be let go, or a peek that never lands
    /// sits pending until something else happens to resolve it.
    fn abandon_open(&mut self, path: &Path) {
        self.opening.remove(path);
        self.restoring.remove(path);
        self.reopening.remove(path);
        if self.pending_peek.as_ref().is_some_and(|p| p.path == path) {
            self.pending_peek = None;
        }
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

    pub fn lsp_status(&self, language: Language) -> LspStatus {
        self.lsp
            .get(&language)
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
            // clones, second windows, peeks — exactly as they were. The global
            // is moved with it because it is the *default*: what the next view
            // opens as, and what `settings.json` remembers.
            Action::ToggleMinimap => {
                self.settings_mut().minimap = !self.settings().minimap;
                let on = self.settings().minimap;
                if let Some(view) = self.focus().and_then(|t| self.views.get_mut(&t)) {
                    view.minimap = on;
                }
            }
            // Not per view: the minimap is a view's, but whether a bar is drawn
            // beside it is what the right-hand strip is made of wherever there
            // is one, and a view with no minimap has the bar regardless.
            Action::ToggleMinimapScrollbar => {
                self.settings_mut().minimap_scrollbar = !self.settings().minimap_scrollbar;
            }
            Action::ToggleCurrentLine => {
                self.settings_mut().current_line = !self.settings().current_line;
                let on = self.settings().current_line;
                if let Some(view) = self.focus().and_then(|t| self.views.get_mut(&t)) {
                    view.current_line = on;
                }
            }
            // Not per view, unlike the two above: whether a space is drawn as a
            // dot is a decision about how *text* is read, and having one tab
            // answer it differently from the tab beside it would be two ideas
            // of what the same file contains.
            Action::ToggleWhitespace => {
                self.settings_mut().show_whitespace = !self.settings().show_whitespace;
                let on = self.settings().show_whitespace;
                self.set_status(format!("whitespace {}", if on { "shown" } else { "hidden" }));
            }
            Action::ToggleIndentGuides => {
                self.settings_mut().indent_guides = !self.settings().indent_guides;
                let on = self.settings().indent_guides;
                self.set_status(format!(
                    "indentation guides {}",
                    if on { "shown" } else { "hidden" }
                ));
            }
            Action::ToggleGutter => {
                self.settings_mut().show_gutter = !self.settings().show_gutter;
                let on = self.settings().show_gutter;
                self.set_status(format!("gutter {}", if on { "shown" } else { "hidden" }));
            }
            Action::ToggleLineNumbers => {
                self.settings_mut().show_line_numbers = !self.settings().show_line_numbers;
                let on = self.settings().show_line_numbers;
                self.set_status(format!("line numbers {}", if on { "shown" } else { "hidden" }));
            }
            // Off means nothing is folded: see the note on `Settings::folding`.
            // Every view in this window, since the preference is the window's.
            Action::ToggleFolding => {
                self.settings_mut().folding = !self.settings().folding;
                let on = self.settings().folding;
                if !on {
                    let tabs: Vec<TabId> = self.win().tabs.iter().map(|t| t.id).collect();
                    for tab in tabs {
                        self.refold(tab, |folds, _, _, _| folds.clear());
                    }
                }
                self.set_status(format!("folding {}", if on { "on" } else { "off" }));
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
                if !on {
                    for view in self.views.values_mut() {
                        view.scroll_y = view.scroll_y.round();
                        view.scroll_x = view.scroll_x.round();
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
            Action::ActivatePanel(id) => {
                if self.settings().panel == id && self.settings().sidebar_visible {
                    self.settings_mut().sidebar_visible = false;
                } else {
                    self.settings_mut().panel = id;
                    self.settings_mut().sidebar_visible = true;
                }
            }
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
                self.settings_mut().word_wrap = !self.settings().word_wrap;
                let on = self.settings().word_wrap;
                self.set_status(format!("word wrap {}", if on { "on" } else { "off" }));
                if let Some(view) = self.focus().and_then(|t| self.views.get_mut(&t)) {
                    view.word_wrap = on;
                    // Nothing is left scrolled sideways under a wrapped layout.
                    if on {
                        view.scroll_x = 0.0;
                    }
                }
            }
            Action::ReloadSettings => {
                self.reload_settings(w);
                // `syntax_by_extension` is among what was just re-read, and a
                // pin that changed says a different thing about files already
                // open. Bounded by the documents, and only on a reload.
                self.recolour_all(w);
                // Startup goes through here, so this is where the one watch on
                // the user folder is armed.
                self.sync_user_watches(w);
            }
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
                // Adds a root rather than replacing the workspace: this is the
                // "and this one too" door, so what is already in the sidebar
                // stays where it is.
                let tx = w.actions.clone();
                let start = self.cwd();
                std::thread::spawn(move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.pick_folder() {
                        let _ = tx.send(Action::AddTreeRoot(path));
                    }
                });
            }
            Action::OpenPalette(kind) => {
                // The rows are built here, once, rather than on every frame
                // the palette is up: a folder of colour schemes is a listing,
                // and a listing does not belong in a frame.
                let palette = match kind {
                    // Opened on what it last ran, so a command used twice
                    // running is the chord and Enter.
                    palette::Kind::Command => {
                        palette::Palette::commands(self.win().last_command.as_ref())
                    }
                    palette::Kind::SyntaxColors => {
                        palette::Palette::syntax_colors(&self.settings().syntax_colors)
                    }
                    palette::Kind::Folder => palette::Palette::folders(&self.folders),
                    palette::Kind::Line => palette::Palette::line(),
                    // The symbols are a server's answer, so this palette is
                    // opened by the reply and not by a chord — the chord asks
                    // the question. Opening it directly is opening it before
                    // there is anything in it, which is an empty list.
                    palette::Kind::Symbol => {
                        palette::Palette::symbols(std::path::PathBuf::new(), &[], (0, 0))
                    }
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
                };
                self.win_mut().palette = Some(palette);
            }
            Action::SetSyntaxColors(name) => {
                // Through the settings, not around them: the scheme in force
                // *is* `editor.json`'s answer, and writing it anywhere else
                // would leave the file disagreeing with the window.
                self.win_mut().palette = None;
                self.settings_mut().syntax_colors = name;
                self.reload_window_colors();
                let message = match self.theme_errors.first() {
                    Some(first) => format!("syntax colours: {first}"),
                    None => format!("syntax colours: {}", self.win().syntax.name),
                };
                self.set_status(message);
            }
            Action::ClosePalette => self.win_mut().palette = None,
            Action::SetPaletteQuery(query) => {
                if let Some(palette) = self.win_mut().palette.as_mut() {
                    // A different query is a different list, and the row that
                    // was picked is not in it: back to the top.
                    if palette.query != query {
                        palette.query = query;
                        palette.selected = 0;
                    }
                }
            }
            Action::MovePaletteSelection { by, count } => {
                if let Some(palette) = self.win_mut().palette.as_mut() {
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
                self.settings_mut().panel = PanelId::Files;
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
            }
            Action::RestoreDefaultConfig => {
                // The confirmation names the folder, because "restore
                // defaults" is only reassuring when you can see which folder
                // is about to be rewritten.
                let what = match crate::user::dir() {
                    Some(dir) => format!(
                        "Overwrite the settings, the shortcuts and the menus in {} \
                         with the built-in defaults?\n\nYour edits to them are lost. \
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
                // restore is the user asking for every one of these files to be
                // read again, which is what the reload below does and what the
                // watcher would do anyway. The mark is for the writes the user
                // did *not* ask to have read back — a zoom step, a word
                // ignored — and this is the opposite of one.
                //
                // The writes touch disk, so they happen off this thread.
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    match crate::user::restore_defaults() {
                        // Reloading is what makes it visible without a restart:
                        // the maps in memory came from the files just replaced.
                        Ok(dir) => {
                            let _ = tx.send(Action::DefaultsRestored(dir));
                        }
                        Err(err) => {
                            let _ = tx.send(Action::Error(err));
                        }
                    }
                });
            }
            Action::DefaultsRestored(dir) => {
                // The one read that is allowed to overrule a window's own
                // answers, and it says so for the length of the read: what a
                // window disagreed with the file about, it disagreed with the
                // file the user has just thrown away.
                self.restoring_defaults = true;
                self.apply(Action::ReloadSettings, w);
                self.restoring_defaults = false;
                // The status goes after the reload, or the reload's own
                // message would be the last word about something else.
                self.set_status(format!("restored defaults in {}", dir.display()));
            }
            Action::AddTreeRoot(path) => self.add_tree_root(path, true, true, w),
            Action::RemoveTreeRoot(path) => {
                if !self.tree_mut().remove_root(&path) {
                    return;
                }
                self.set_status(format!("closed {}", path.display()));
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
                self.tree_cache.loading.retain(|dir| !dir.starts_with(&path));
                self.tree_cache.listings.retain(|dir, _| !dir.starts_with(&path));
                self.sync_tree_watches(w);
            }
            Action::RestoreSession(session) => self.restore_session(*session, w),
            Action::RestorePlaces(places) => self.places = *places,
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
            Action::PasteInto(view) => crate::workers::os::paste_into(&w.actions, view),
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
                    // A cut is spent once it is pasted, exactly as in a file
                    // manager. The rows it named are about to be somewhere
                    // else, and `PathMoved` is what says they got there.
                    ClipOp::Paste => self.cut.clear(),
                }
                crate::workers::os::clipboard(&w.actions, op, paths)
            }
            Action::Status(msg) => self.set_status(msg),
            Action::Quit => self.should_quit = true,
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
                        self.save_tab(index, w, false);
                    }
                    // Untitled: it has nowhere to go until the user says where,
                    // and cancelling that dialog cancels the close with it.
                    None => {
                        let Some(doc) = self.views.get(&view).map(|v| v.doc) else {
                            return;
                        };
                        self.save_as_dialog(w, doc, vec![Action::CloseView(view)]);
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
                for index in (0..self.win().tabs.len()).rev() {
                    self.close_tab(index, w);
                }
            }
            Action::SaveTab(index) => self.save_tab(index, w, false),
            Action::SaveAllTabs => {
                // Only tabs that have a file and something to write: an
                // untitled buffer would pop a dialog per tab.
                for index in 0..self.win().tabs.len() {
                    let has_file = self.win()
                        .tabs
                        .get(index)
                        .map(|t| t.id)
                        .and_then(|t| self.doc_of(t))
                        .map(|d| d.path.is_some() && d.is_dirty())
                        .unwrap_or(false);
                    if has_file {
                        self.save_tab(index, w, false);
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
                }
            }
            Action::CloseWindow(id) => self.close_window(id, w),
            // Only the frame loop can talk to the window manager, so this is
            // left for it to pick up, exactly as `should_raise` is.
            Action::DragWindow(id) => self.should_drag = Some(id),
            Action::ResizeWindow(id, direction) => self.should_resize = Some((id, direction)),
            Action::MinimizeWindow(id) => self.should_minimize = Some(id),
            Action::MaximizeWindow(id) => self.should_maximize = Some(id),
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
            Action::SavedAs { doc, path, disk } => self.saved_as(doc, path, disk, w),
            Action::KeepBuffer(path) => {
                self.conflicts.remove(&path);
            }
            Action::ReloadPath(path) => {
                self.conflicts.remove(&path);
                if self.doc_by_path(&path).is_some() {
                    // The buffer differs from the disk on purpose here — that
                    // is what was asked about — so the answer is wanted
                    // whatever the file holds, and worth complaining about if
                    // it cannot be read.
                    w.fs.revert_file(path, self.reads_binaries());
                }
            }
            Action::MoveTab { from, to } => {
                if from < self.win().tabs.len() && to < self.win().tabs.len() && from != to {
                    let tab = self.win_mut().tabs.remove(from);
                    self.win_mut().tabs.insert(to, tab);
                    self.win_mut().active_tab = Some(to);
                }
            }
            Action::ScrollTabs { dx, max } => {
                let at = self.win().tab_scroll;
                self.win_mut().tab_scroll = (at + dx).clamp(0.0, max.max(0.0));
            }
            Action::NewFile => self.open_blank(),
            Action::Acknowledgements => {
                let tx = w.actions.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(Action::ShowText {
                        label: "Acknowledgements".to_string(),
                        text: crate::user::syntax_colors::acknowledgements(),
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
                let id = self.docs.insert(document);
                self.open_doc_tab(id);
                self.request_highlight(id, w);
            }
            Action::RestoreBuffer { path, text } => match path {
                // Its file is the wrong text — the session file has the newer
                // one — so the claim still happens and the read does not: the
                // text is put down when the claim comes back.
                Some(path) => {
                    let path = path.canonicalize().unwrap_or(path);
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
                    // what is in it. One metadata call per path the user
                    // clicked, exactly as `open_path` already makes.
                    if path.is_dir() {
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
                if let Some(probe) = self.link_probe.as_mut() {
                    if probe.about(view, start, end, version) {
                        probe.found = Some(found);
                    }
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
                    .map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()))
                    .and_then(|p| self.doc_by_path(&p))
                    .and_then(|doc| self.tab_of_doc(doc))
                    .and_then(|index| self.win().tabs.get(index))
                    .and_then(|tab| self.views.get(&tab.id))
                    .cloned();
                self.window = self.open_window();
                if let Some(path) = path {
                    self.open_path(path, w);
                }
                if let (Some(view), Some(id)) = (carried, self.active_tab_id()) {
                    if self.views.get(&id).map(|v| v.doc) == Some(view.doc) {
                        self.views.insert(id, view);
                    }
                }
            }
            Action::OsOpen(paths) => crate::workers::os::open(&w.actions, paths),
            Action::OsOpenUrl(url) => crate::workers::os::open_url(&w.actions, url),
            Action::OsOpenWith(paths) => crate::workers::os::open_with(&w.actions, paths),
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
            } => {
                self.apply(
                    Action::RevealLocation {
                        path: path.clone(),
                        line,
                        col: character,
                        utf16: true,
                    },
                    w,
                );
                let path = path.canonicalize().unwrap_or(path);
                let found = self
                    .doc_by_path(&path)
                    .and_then(|doc| Some((doc, self.tab_of_doc(doc)?)))
                    .and_then(|(doc, index)| Some((doc, self.win().tabs.get(index)?.id)));
                if let Some((doc, view)) = found {
                    if let Some(document) = self.docs.get(doc) {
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
            }
            Action::ClearSymbolMark => self.win_mut().marked_symbol = None,
            Action::RevealLocation { path, line, col, utf16 } => {
                // The same spelling `open_path` will use, or the jump would
                // look for a document filed under the canonical name and find
                // nothing.
                let path = path.canonicalize().unwrap_or(path);
                self.pending_goto = Some((path.clone(), line, col, utf16));
                self.open_path(path, w);
                self.resolve_pending_goto();
            }
            Action::OpenFileDialog => {
                // Dialogs block; never on the UI thread.
                let tx = w.actions.clone();
                let start = self.cwd();
                std::thread::spawn(move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.pick_file() {
                        let _ = tx.send(Action::OpenPath(path));
                    }
                });
            }
            Action::OpenFolderDialog => {
                let tx = w.actions.clone();
                let start = self.cwd();
                std::thread::spawn(move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.pick_folder() {
                        let _ = tx.send(Action::SetWorkspace(path));
                    }
                });
            }
            Action::SetWorkspace(root) => {
                // Absolute, symlink-resolved: `file://` URIs and every path
                // comparison downstream depend on one canonical spelling.
                let root = root.canonicalize().unwrap_or(root);
                self.apply(Action::RememberFolder(root.clone()), w);
                self.tree_mut().reset(root.clone());
                // The old tree is gone, and so are the reasons to watch it:
                // declaring the new set drops every watch the old one held.
                w.fs.list_dir(root.clone());
                self.sync_tree_watches(w);
                self.set_status(format!("workspace: {}", root.display()));
                self.win_mut().workspace = Some(root);
                // Servers are one per language per root, so this starts none
                // and stops none by itself: it only changes which project the
                // files under it belong to. The documents whose answer that
                // changes are re-announced, and the roots nobody is in any
                // more lose their servers.
                self.resync_lsp_roots(w);
            }
            Action::Save => self.save_active(w, false),
            Action::SaveAs => self.save_active(w, true),
            Action::SetLanguage(language) => {
                if let Some(id) = self.active_tab_id().and_then(|t| self.views.get(&t)).map(|v| v.doc)
                {
                    if let Some(doc) = self.docs.get_mut(id) {
                        doc.language = language;
                        doc.highlights.stale();
                        doc.dirty_from = 0;
                    }
                    self.request_highlight(id, w);
                }
            }
            Action::SetSyntax(name) => {
                if let Some(id) = self.reported_doc_id() {
                    if let Some(doc) = self.docs.get_mut(id) {
                        doc.syntax_choice = name;
                        doc.highlights.stale();
                        doc.dirty_from = 0;
                    }
                    self.request_highlight(id, w);
                }
            }
            Action::PinSyntax(name) => {
                let Some(key) = self.reported_doc_id().and_then(|id| {
                    self.docs.get(id).and_then(|d| pin_key(d.path.as_deref()))
                }) else {
                    self.set_status("nothing to pin: this buffer has no file");
                    return;
                };
                // Every window, unlike the preferences that shape one: a pin
                // is about a *file type*, and the file it is about may well be
                // open in the other window. Two windows disagreeing about what
                // `.h` is would be one file coloured two ways.
                match &name {
                    Some(name) => {
                        let name = name.to_string();
                        let key = key.clone();
                        self.set_everywhere(|s| {
                            s.syntax_by_extension.insert(key.clone(), name.clone());
                        });
                        self.set_status(format!("{key} opens as {name}"));
                    }
                    None => {
                        let key = key.clone();
                        self.set_everywhere(|s| {
                            s.syntax_by_extension.remove(&key);
                        });
                        self.set_status(format!("{key} opens as whatever it looks like"));
                    }
                }
                // A pin is about an extension, so it is about every file that
                // has it — including, very often, the one that is open in
                // another tab. Bounded by the documents open, and only when
                // somebody sets a pin.
                self.recolour_all(w);
            }
            Action::SyntaxesListed(names) => self.syntax_names = names,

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
                        if line + 1 <= last {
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
            Action::Undo { tab } => self.undo_redo(tab, true, w),
            Action::Redo { tab } => self.undo_redo(tab, false, w),
            Action::LspQuery { view, kind, at, peek, auto } => {
                self.lsp_query(view, kind, at, peek, auto, w)
            }
            // The formatter has had its say; the popup that was waiting for it
            // can be built now, out of one document instead of two.
            Action::Formatted { request, markdown } => {
                let Some(ask) = self.asks.remove(&request) else {
                    return;
                };
                self.open_hover(ask, markdown, w);
            }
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
            Action::PeekLocation { origin, anchor, loc } => self.peek(origin, anchor, loc, w),
            Action::OfferInstall { view } => self.offer_install(view, w),
            Action::UpdateSyntaxes => self.update_syntaxes(w),
            Action::RunInstall { language } => self.run_install(language, w),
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
                let whole = self.whole_rows();
                let mut moved = false;
                if let Some(view) = self.views.get_mut(&tab) {
                    let y = whole(view.scroll_y + dy).clamp(0.0, max);
                    let x = whole(view.scroll_x + dx).max(0.0);
                    moved = y != view.scroll_y || x != view.scroll_x;
                    view.scroll_y = y;
                    view.scroll_x = x;
                    view.follow_cursor = false;
                    view.center_cursor = false;
                }
                self.scrolled(tab, moved);
            }
            Action::ScrollTo { tab, y, x, follow } => {
                let max = self.max_scroll_line(tab);
                let whole = self.whole_rows();
                let mut moved = false;
                if let Some(view) = self.views.get_mut(&tab) {
                    let y = whole(y).clamp(0.0, max);
                    let x = whole(x).max(0.0);
                    moved = y != view.scroll_y || x != view.scroll_x;
                    view.scroll_y = y;
                    view.scroll_x = x;
                    // A scroll the user asked for is the one thing allowed to
                    // leave the caret behind; the editor's own follow keeps
                    // following. Arriving is answered either way — it happens
                    // once, and this is the scroll that did it.
                    view.follow_cursor = follow;
                    view.center_cursor = false;
                }
                self.scrolled(tab, moved);
            }
            // The caret came back into view by itself — the text moved under
            // it, or the user scrolled back to where they were typing — so
            // this view follows it again. Dropped when the view has scrolled
            // since the frame that said so, because then it is an answer about
            // a screen that is already gone.
            Action::FollowCaret { tab, y, x } => {
                if let Some(view) = self.views.get_mut(&tab) {
                    if view.scroll_y == y && view.scroll_x == x {
                        view.follow_cursor = true;
                    }
                }
            }
            // The window changed shape: the end of the file may now be closer
            // than the view is scrolled, so the clamp runs again.
            Action::ViewportRows { tab, rows, tail } => {
                if let Some(view) = self.views.get_mut(&tab) {
                    view.rows = rows;
                    view.tail = tail;
                }
                let max = self.max_scroll_line(tab);
                if let Some(view) = self.views.get_mut(&tab) {
                    view.scroll_y = view.scroll_y.min(max);
                }
            }
            Action::HighlightWindow { doc, first, last } => {
                self.highlight_window(doc, first, last, w);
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
                    if !self.tree_cache.listings.contains_key(&path) {
                        self.tree_cache.loading.insert(path.clone());
                    }
                    w.fs.list_dir(path);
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
                let opened = paths.iter().any(|path| !self.tree_cache.is_dir(path));
                self.apply(Action::OpenPaths(paths), w);
                // A file opened is a file to work in, so the keyboard goes with
                // it. It also has to: leaving the keyboard in the tree would
                // leave Delete meaning "delete the file" while the user is
                // looking at the text they just opened, which is the tenth
                // rule's worry arriving by another door.
                if opened {
                    self.win_mut().pane = Pane::Editor;
                }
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
                            self.tree().roots.get(row.root)?.clone(),
                            &row.entry.path,
                        ))
                    })
                    .collect();
                self.tree_mut().set_selection(all);
            }
            Action::FocusPane(pane) => {
                if pane == Pane::Sidebar {
                    // Asking for the sidebar is asking to see it. The panel is
                    // not changed: the keyboard goes to the tree only when the
                    // tree is the panel showing, and switching what the user
                    // was looking at to make a chord work is worse than the
                    // chord doing nothing.
                    self.settings_mut().sidebar_visible = true;
                }
                self.win_mut().pane = pane;
            }
            Action::RevealInTree(path) => {
                self.settings_mut().panel = PanelId::Files;
                self.settings_mut().sidebar_visible = true;
                // One canonical spelling, so `starts_with` against the roots —
                // which are canonical — answers the question it looks like it
                // is answering.
                let path = path.canonicalize().unwrap_or(path);
                // Nothing in the sidebar contains it: rather than fail to
                // locate what the user asked for, its folder becomes a root of
                // its own. One added row, no walk.
                if !self.tree_mut().covered(&path) {
                    if let Some(dir) = path.parent().map(|p| p.to_path_buf()) {
                        self.apply(Action::AddTreeRoot(dir), w);
                    }
                }
                // Expand every ancestor that is inside a root we already show,
                // which is a walk *up* a single path — never a walk down a tree.
                for dir in self.tree_mut().ancestors_within_roots(&path) {
                    let Some(place) = self.tree().place(&dir) else {
                        continue;
                    };
                    if self.tree_mut().expand(&place) {
                        self.tree_cache.loading.insert(dir.clone());
                        w.fs.list_dir(dir);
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
                std::thread::spawn(move || {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(format!("Rename {name}"))
                        .set_file_name(&name);
                    if let Some(dir) = dir {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(to) = dialog.save_file() {
                        if to != path {
                            let _ = tx.send(Action::MovePath { from: path, to });
                        }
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
                std::thread::spawn(move || {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(format!("Duplicate {name}"))
                        .set_file_name(suggest_copy_name(&name));
                    if let Some(dir) = dir {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(to) = dialog.save_file() {
                        if to != path {
                            let _ = tx.send(Action::CopyPathTo { from: path, to });
                        }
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
                let what = match paths.as_slice() {
                    [one] => format!("Move {} to the trash?", one.display()),
                    many => format!(
                        "Move these {} items to the trash?\n\n{}",
                        many.len(),
                        many.iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                };
                self.ask(dialog::Dialog::confirm(
                    "Delete",
                    what,
                    dialog::Button::new("Move to Trash", Action::TrashPaths(paths)),
                ));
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
                let what = match paths.as_slice() {
                    [one] => format!(
                        "{} cannot be moved to the trash:\n\n{reason}\n\nDelete it \
                         permanently? This cannot be undone.",
                        one.display()
                    ),
                    many => format!(
                        "{} items cannot be moved to the trash:\n\n{}\n\n{reason}\n\nDelete \
                         them permanently? This cannot be undone.",
                        many.len(),
                        many.iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                };
                self.ask(dialog::Dialog::confirm(
                    "Delete Permanently",
                    what,
                    dialog::Button::new(
                        "Delete Permanently",
                        Action::DeletePathsPermanently(paths),
                    ),
                ));
            }
            Action::DeletePathsPermanently(paths) => w.fs.remove(paths, true),
            Action::CreatePath { path, dir } => w.fs.create(path, dir),
            Action::MovePath { from, to } => w.fs.rename(from, to),
            Action::CopyPathTo { from, to } => w.fs.copy(from, to),
            Action::PastePaths { cut, items } => {
                for (from, to) in items {
                    if cut {
                        w.fs.rename(from, to);
                    } else {
                        w.fs.copy(from, to);
                    }
                }
            }
            Action::PasteConflict { cut, items } => {
                // Asked once for the whole paste, naming what is in the way:
                // one dialog per file would be a stack of modals about the same
                // decision, and only the last of them would be seen.
                let what = match items.as_slice() {
                    [one] => format!(
                        "{} already exists.\n\nReplace it, or keep both and \
                         paste it as {}?",
                        one.to.display(),
                        one.free
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                    ),
                    many => format!(
                        "These {} already exist:\n\n{}\n\nReplace them, or \
                         keep both and paste beside them?",
                        many.len(),
                        many.iter()
                            .map(|item| item.to.display().to_string())
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                };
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
                    buttons: vec![
                        dialog::Button::new(
                            "Replace",
                            Action::PastePaths { cut, items: replace },
                        ),
                        dialog::Button::new(
                            "Keep Both",
                            Action::PastePaths { cut, items: beside },
                        ),
                        dialog::Button::cancel("Skip"),
                    ],
                    // Keeping both is the answer that cannot lose a file, so it
                    // is what Enter offers; Escape leaves everything alone.
                    default: 1,
                    cancel: 2,
                });
            }
            Action::RefreshTree => {
                for dir in self.tree_mut().visible_dirs() {
                    w.fs.list_dir(dir);
                }
                // Re-arm the watches too: a directory that was deleted and
                // recreated keeps its path and its row, and loses its watch
                // with the inode the old one pointed at.
                self.sync_tree_watches(w);
                self.sync_doc_watches(w);
                w.fs.rewatch();
            }

            // ---- search --------------------------------------------------
            Action::SetSearchQuery(query) => self.search.query = query,
            Action::SetSearchReplacement(text) => self.search.replacement = text,
            Action::ToggleSearchCase => {
                self.search.case_sensitive = !self.search.case_sensitive
            }
            Action::StartSearch { scope, names } => {
                // A folder from the tree scopes the search to itself; a chord
                // with nothing right-clicked searches the workspace.
                self.search.scope = scope.map(|path| {
                    if path.is_dir() {
                        path
                    } else {
                        path.parent().map(|p| p.to_path_buf()).unwrap_or(path)
                    }
                });
                self.search.names = names;
                self.search.results.clear();
                self.search.truncated = false;
                self.settings_mut().panel = PanelId::Search;
                self.settings_mut().sidebar_visible = true;
            }
            Action::RunSearch => {
                match self.search_root() {
                    Some(root) => {
                        self.search.generation += 1;
                        self.search.results.clear();
                        self.search.truncated = false;
                        self.search.running = true;
                        w.fs.search(
                            root,
                            self.search.query.clone(),
                            self.search.case_sensitive,
                            self.search.names,
                            self.search.generation,
                        );
                    }
                    None => self.set_status("open a folder first"),
                }
            }
            Action::ReplaceAll => match self.search_root() {
                Some(root) if !self.search.query.is_empty() && !self.search.names => {
                    w.fs.replace(
                        root,
                        self.search.query.clone(),
                        self.search.replacement.clone(),
                        self.search.case_sensitive,
                    );
                    self.set_status("replacing…");
                }
                Some(_) => self.set_status("nothing to replace"),
                None => self.set_status("open a folder first"),
            },

            // ---- worker replies ------------------------------------------
            Action::DirListed { path, listing } => {
                self.tree_cache.loading.remove(&path);
                self.tree_cache.listings.insert(path, listing);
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
                                Action::FileLoaded { path: path.clone(), text, disk: None },
                                w,
                            );
                            if let Some(doc) = self
                                .doc_by_path(&path)
                                .and_then(|id| self.docs.get_mut(id))
                            {
                                doc.history.never_saved();
                            }
                        }
                        None => w.fs.read_file(path, self.reads_binaries()),
                    }
                    return;
                }
                // That window has the file; the text we were going to put in
                // it is not ours to place there.
                self.restoring.remove(&path);
                // Another window has it. Nothing to open here — and nothing
                // waiting on it either, or a peek would sit pending forever.
                self.abandon_open(&path);
                self.set_status(format!("{} is open in another window", path.display()));
            }
            Action::FileFailed { path, error } => {
                self.abandon_open(&path);
                // The claim was taken on the way in and bought nothing, so it
                // goes back: a file this window never opened must not be a file
                // no other window may open.
                w.ipc.retract(path);
                self.set_status(error);
            }
            Action::FileIsBinary { path } => {
                // Whatever happens next, it is not becoming a tab here.
                self.abandon_open(&path);
                w.ipc.retract(path.clone());
                match self.settings().binary_files {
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
                // Nobody is on record as waiting — the window that asked has
                // been closed, or the read was not asked for through
                // `open_path` at all. The file still has to appear somewhere.
                if asked.is_empty() {
                    asked.push(self.window);
                }
                // One file, one rope. A read that raced another way of opening
                // the same path is dropped onto the document that already
                // exists rather than becoming a second one.
                let doc = match self.doc_by_path(&path) {
                    Some(doc) => doc,
                    None => self
                        .docs
                        .insert(Document::new(Some(path.clone()), Rope::from_str(&text))),
                };
                // What this buffer and the file now agree on, worked out by
                // whoever had the bytes. A re-read carries it back out, and one
                // that answers with the same mark is a notification about
                // nothing.
                if let Some(document) = self.docs.get_mut(doc) {
                    document.disk = disk;
                }
                // Unless this text never came off the disk at all — a buffer
                // put back from the session with work in it that was never
                // saved. The file is not read into it, but what the file *holds*
                // still has to be knowable, or the first thing to write it gets
                // a modal question about a change nobody made.
                if disk.is_none() {
                    w.fs.mark_file(path.clone());
                }
                // A file read to be peeked at gets a popup and no tab: peeking
                // is exactly "show me this without taking over my screen".
                let peeking = self
                    .pending_peek
                    .as_ref()
                    .map(|p| p.path == path)
                    .unwrap_or(false);
                let peek_window = self
                    .pending_peek
                    .as_ref()
                    .filter(|p| p.path == path)
                    .and_then(|p| self.window_of_view(p.origin));
                for window in asked {
                    // The window that only wanted a look at it gets the popup
                    // below and no tab; any other window that asked meanwhile
                    // still gets its tab.
                    if peeking && Some(window) == peek_window {
                        continue;
                    }
                    self.window = window;
                    match self.tab_of_doc(doc) {
                        Some(index) => self.win_mut().active_tab = Some(index),
                        None => self.open_doc_tab(doc),
                    }
                    // A restored session says which tab was showing; it lands
                    // once that window has the tabs to count.
                }
                self.settle_pending_active();
                if let Some(window) = peek_window {
                    self.window = window;
                }
                self.request_highlight(doc, w);
                self.notify_lsp_open(doc, w);
                // An open file follows disk whether or not the sidebar shows
                // its folder, so its directory joins the watch set.
                self.sync_doc_watches(w);
                self.ask_git(&path, w);
                if peeking {
                    self.resolve_pending_peek(w);
                    return;
                }
                self.resolve_pending_goto();
            }
            Action::GitRun { op, paths, confirmed } => {
                self.git_run(op, paths, confirmed, None, w)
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
                if self.saving.contains_key(&path) {
                    return;
                }
                let Some(doc) = self.docs.get(id) else { return };
                // Where everything in this buffer moved to. Worked out before
                // the rope is replaced, because it is the two texts that say
                // it — and once for the buffer, not once per caret.
                let new = Rope::from_str(&text);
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
                        // A row, turned into the line it shows and then into a
                        // character, all while the old text is still here.
                        let row = v.folds.to_doc(v.scroll_y.max(0.0) as usize);
                        let line = row.min(doc.len_lines().saturating_sub(1));
                        Some((*tab, doc.line_range(line).0))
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
                let worth_keeping =
                    doc.is_dirty() || !doc.history.is_empty();
                // And whatever was kept for this file from last time is this
                // buffer's business now, either way: it is claimed here so
                // that nothing can offer the same absolute offsets twice.
                self.undo_store.take(&path);
                let Some(doc) = self.docs.get_mut(id) else { return };
                doc.text = new;
                doc.disk = disk;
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
                doc.dirty_from = 0;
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
                let tops: Vec<(TabId, usize)> = self
                    .docs
                    .get(id)
                    .map(|doc| {
                        let max = doc.len_lines().saturating_sub(1);
                        tops.into_iter()
                            .map(|(tab, at)| {
                                let line = doc.text.char_to_line(moved.map(at).min(len));
                                (tab, line.min(max))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for (tab, top) in tops {
                    if let Some(view) = self.views.get_mut(&tab) {
                        // Back into rows, which is what a scroll is: the folds
                        // it counts past are the ones that survived the reload.
                        view.scroll_y = view.folds.to_visible(top) as f32;
                    }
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
                    w.fs.list_dir(dir);
                }
                let open: Vec<(PathBuf, bool, Option<u64>)> = self
                    .docs
                    .values()
                    .filter_map(|d| Some((d.path.clone()?, d.is_dirty(), d.disk)))
                    // A write of ours in flight will say what that file holds.
                    .filter(|(path, _, _)| !self.saving.contains_key(path))
                    .collect();
                let binaries = self.reads_binaries();
                for (path, dirty, known) in open {
                    match dirty {
                        false => w.fs.reload_file(path, binaries, known),
                        true => w.fs.check_file(path, binaries, known),
                    }
                }
                // And the editor's own files, which are in force whether or not
                // a tab is showing them: a keymap edited during the events that
                // were lost would otherwise stay unread until it was edited
                // again. A handful of files, each answered only if it changed.
                for path in crate::user::our_files() {
                    let known = self.user_marks.get(&path).copied();
                    w.fs.check_file(path, binaries, known);
                }
            }
            // What the file held when we looked, for a buffer that never read
            // it: only if nothing better is known by now, since a save or a
            // reload that landed while this was in flight is the newer truth.
            Action::FileMark { path, mark } => {
                if let Some(doc) = self.doc_by_path(&path).and_then(|id| self.docs.get_mut(id)) {
                    if doc.disk.is_none() {
                        doc.disk = Some(mark);
                    }
                }
            }
            // A file of ours has been written, and this is what it holds. The
            // notification it causes arrives a debounce later and finds this
            // mark waiting for it.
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
                if self.saving.contains_key(&path) {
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
                if !self.docs.get(id).is_some_and(|d| d.is_dirty()) {
                    let known = self.docs.get(id).and_then(|d| d.disk);
                    w.fs.reload_file(path, self.reads_binaries(), known);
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
                    message: format!(
                        "{name} was changed by something else, and this buffer \
                         has unsaved changes.\n\nReload it, and lose what is \
                         not saved?"
                    ),
                    buttons: vec![
                        dialog::Button::new("Reload", Action::ReloadPath(path.clone())),
                        dialog::Button::new("Keep Mine", Action::KeepBuffer(path.clone())),
                    ],
                    // Keeping the unsaved work is the answer that cannot lose
                    // anything, so it is what Enter and Escape both do.
                    default: 1,
                    cancel: 1,
                });
                self.window = was;
            }
            Action::FileSaved { path, disk } => {
                if let Some(state) = self.saving.remove(&path) {
                    if let Some(id) = self.doc_by_path(&path) {
                        if let Some(doc) = self.docs.get_mut(id) {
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
                // Tabs that were waiting on this write to go.
                for view in self.close_after_save.remove(&path).unwrap_or_default() {
                    self.apply(Action::CloseView(view), w);
                }
            }
            Action::SaveFailed { path, error } => {
                self.saving.remove(&path);
                // Nothing was written, so nothing that was waiting for it may
                // happen — least of all a tab closing over changes still only
                // in memory.
                self.close_after_save.remove(&path);
                self.set_status(format!("error: {error}"));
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
                        if let Some(git_dir) = path.parent() {
                            self.git_head_changed(git_dir, w);
                        }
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
                    if self.saving.contains_key(path) {
                        continue;
                    }
                    // What we last agreed this file held — the buffer's, or,
                    // for a file of ours with no tab on it, what we last wrote
                    // or read. The worker answers only if the file has moved
                    // on from it.
                    let known = match doc {
                        Some((_, d)) => d.disk,
                        None => self.user_marks.get(path).copied(),
                    };
                    let dirty = doc.is_some_and(|(_, d)| d.is_dirty());
                    match doc.is_some() && !dirty {
                        // A buffer with nothing to lose follows what is on
                        // disk, so the text itself is what is wanted.
                        true => w.fs.reload_file(path.clone(), self.reads_binaries(), known),
                        // A buffer that has been edited here, or a file of ours
                        // with no tab on it: what is wanted is only whether it
                        // changed. One is a question for the user, the other is
                        // a re-read of a setting.
                        false => w.fs.check_file(path.clone(), self.reads_binaries(), known),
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
                    if let Some(parent) = path.parent() {
                        if shown(self, parent) {
                            dirs.insert(parent.to_path_buf());
                        }
                    }
                    if shown(self, path) {
                        dirs.insert(path.clone());
                    }
                }
                for dir in dirs {
                    w.fs.list_dir(dir);
                }
            }
            Action::SearchResults {
                generation,
                hits,
                done,
                truncated,
            } => {
                // A reply from a superseded query is dropped, not applied.
                if generation == self.search.generation {
                    self.search.results.extend(hits);
                    self.search.truncated |= truncated;
                    if done {
                        self.search.running = false;
                    }
                }
            }
            Action::Highlights {
                doc,
                version,
                syntax,
                rules,
                map,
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
            Action::MoveRoot { path, to } => {
                self.win_mut().tree.move_root(&path, to);
            }
            Action::SetIndentTabs { view, tabs } => {
                // The document's, not the view's: two tabs onto one file are
                // one file, and a file indents one way.
                if let Some(doc) = self.views.get(&view).map(|v| v.doc) {
                    if let Some(doc) = self.docs.get_mut(doc) {
                        doc.indent_tabs = tabs;
                    }
                }
            }
            Action::SetTabWidth(width) => self.settings_mut().tab_width = width.clamp(1, 16),
            Action::SetLineEnding { view, ending } => self.set_line_ending(view, ending, w),
            Action::ShowScope { view, at } => {
                self.ask_scope(view, at, crate::state::action::ScopeAsk::Show, w)
            }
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
            },
            Action::Diagnostics { path, version, items } => {
                if let Some(id) = self.doc_by_path(&path) {
                    if let Some(doc) = self.docs.get_mut(id) {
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
                        doc.diagnostics.accept(version, items);
                    }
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
                    self.win_mut().report =
                        Some(crate::state::popup::Report { view, at, pointer });
                }
            }
            Action::CloseReport => self.win_mut().report = None,
            Action::PickColor { view, at, pointer } => self.pick_color(view, at, pointer),
            Action::ColorPicked { rgba } => self.write_color(rgba, w),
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
            Action::LspStatusChanged { language, status } => {
                self.lsp.insert(language, status);
            }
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
                        doc.diagnostics.accept(doc.version, Vec::new());
                    }
                }
                if reopen {
                    for id in lost {
                        self.notify_lsp_open(id, w);
                    }
                }
            }
            Action::LspReply { request, reply } => self.lsp_reply(request, reply, w),
        }
    }
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

impl AppState {
    fn next_tab(&mut self) -> TabId {
        let id = TabId(self.next_tab_id);
        self.next_tab_id += 1;
        id
    }

    /// A handful of small reads, at startup or when the user asks: never
    /// proportional to anything, so they can stay on this thread.
    ///
    /// The whole set, because that is what was asked for. A *file* changing
    /// reloads that file alone — see `reload_user_file`.
    fn reload_settings(&mut self, w: &Workers) {
        self.keymap = Keymap::load();
        self.tree_keymap = Keymap::load_tree();
        self.menus = Menus::load();
        self.set_language_tool(crate::user::language_tool::LanguageTool::load(), w);
        self.set_lsp_settings(crate::user::lsp::Lsp::load(), w);
        self.git_settings = std::sync::Arc::new(crate::user::git::Git::load());
        self.folders = crate::user::folders::load();
        self.apply_settings(Settings::load());
        let message = match self.first_settings_error() {
            Some(first) => format!("settings: {first}"),
            None => format!("settings: {} bindings", self.keymap.bindings().len()),
        };
        self.set_status(message);
    }

    /// Re-read one of the editor's own files, because that file changed.
    ///
    /// Narrow on purpose. Some of these the editor writes itself — ignoring a
    /// word rewrites `language-tool.json` — and some of what is in memory has
    /// been changed since the file it came from was last written: the zoom is
    /// a chord, and `settings.json` only learns about it on the way out. A
    /// reload that re-read everything therefore *undid* the user's zoom every
    /// time they ignored a word. Read back exactly what changed.
    fn reload_user_file(&mut self, kind: crate::user::UserFile, w: &Workers) {
        use crate::user::UserFile;
        match kind {
            UserFile::Settings => self.apply_settings(Settings::load()),
            UserFile::Theme => self.reload_theme(),
            // Not the geometry: a scheme edited on disk is a statement about
            // the code, and re-reading `theme.json` for it would be the
            // sixth rule broken next door.
            UserFile::SyntaxColors => self.reload_colors(Vec::new()),
            UserFile::Keymap => {
                self.keymap = Keymap::load();
                self.tree_keymap = Keymap::load_tree();
            }
            UserFile::Menus => self.menus = Menus::load(),
            UserFile::LanguageTool => {
                self.set_language_tool(crate::user::language_tool::LanguageTool::load(), w)
            }
            UserFile::Lsp => self.set_lsp_settings(crate::user::lsp::Lsp::load(), w),
            // Nothing is derived from it and nothing is in flight because of
            // it: the next run reads it, and a run already going was the
            // command line the user meant when they started it.
            UserFile::Git => {
                self.git_settings = std::sync::Arc::new(crate::user::git::Git::load())
            }
            UserFile::Folders => self.folders = crate::user::folders::load(),
        }
        // Only a complaint is worth the status line here: this runs on a file
        // being saved, and "settings: 214 bindings" over the top of what the
        // user was told a moment ago is noise.
        if let Some(first) = self.first_settings_error() {
            self.set_status(format!("settings: {first}"));
        }
    }

    fn first_settings_error(&self) -> Option<String> {
        self.keymap
            .errors
            .first()
            .or_else(|| self.tree_keymap.errors.first())
            .or_else(|| self.menus.errors.first())
            .or_else(|| self.theme_errors.first())
            .cloned()
    }

    /// The geometry and the colours: `theme.json`, `colors.json` and the
    /// syntax scheme each window is wearing. All three are watched, and all
    /// three have to reach the screen without a restart.
    ///
    /// The geometry is read once and then rebased per window: a sidebar
    /// somebody dragged wider here is not the other window saying anything, so
    /// a re-read gives each window the new file where it agreed with the old
    /// one and leaves the numbers it dragged alone. The eighth rule, for the
    /// file next door.
    fn reload_theme(&mut self) {
        let (metrics, errors) = crate::user::theme::Metrics::load();
        let was = std::mem::replace(&mut self.theme_defaults, metrics.clone());
        for i in 0..self.windows.len() {
            self.windows[i].theme.metrics = match self.windows[i].id {
                // A restore puts `theme.json` back, so a sidebar dragged wider
                // in another window goes back too.
                _ if self.restoring_defaults => metrics.clone(),
                FIRST_WINDOW => metrics.clone(),
                _ => crate::user::theme::rebase(&self.windows[i].theme.metrics, &was, &metrics),
            };
        }
        self.reload_colors(errors);
        // The file has just spoken, so a read must not come back round as a
        // write — the same reason `apply_settings` clears its own clock.
        self.metrics_touched = None;
    }

    /// The colours, in both senses: what the editor is drawn in, from
    /// `colors.json` over the table of defaults, and the scheme each window is
    /// colouring code with.
    ///
    /// Two files that do not talk to each other. One read per *distinct*
    /// scheme, which in the ordinary case is one read however many windows are
    /// open, and one read of `colors.json` for the lot — it is the same file
    /// for every window, so a typo in it is one complaint rather than one per
    /// window.
    ///
    /// Nothing is rebased here, because there is nothing to rebase: a window's
    /// colours are exactly what the table and that file come to. Neither can
    /// be changed from inside the editor, so there is no answer of a window's
    /// own that a read could take back.
    fn reload_colors(&mut self, mut errors: Vec<String>) {
        self.theme_rev += 1;
        let (rules, file_errors) = crate::user::colors::read();
        errors.extend(file_errors);
        let mut built: Vec<(String, SyntaxColors)> = Vec::new();
        for i in 0..self.windows.len() {
            let name = self.windows[i].settings.syntax_colors.clone();
            let syntax = match built.iter().find(|(n, _)| *n == name) {
                Some((_, syntax)) => syntax.clone(),
                None => {
                    let (syntax, scheme_errors) = SyntaxColors::load(&name, self.theme_rev);
                    errors.extend(scheme_errors);
                    built.push((name, syntax.clone()));
                    syntax
                }
            };
            let mut colors = crate::user::colors::Colors::default();
            colors.with(&rules);
            self.windows[i].theme.colors = colors;
            self.windows[i].syntax = syntax;
        }
        self.theme_errors = errors;
        self.repaint_highlights();
    }

    /// Give this window the scheme it just picked. Its own colours are not
    /// touched: a scheme is a statement about code, and the window it is being
    /// read in is not part of the question.
    fn reload_window_colors(&mut self) {
        self.theme_rev += 1;
        let (syntax, errors) =
            SyntaxColors::load(&self.settings().syntax_colors, self.theme_rev);
        self.win_mut().syntax = syntax;
        self.theme_errors = errors;
        self.repaint_highlights();
    }

    /// Say what every window of highlights on screen comes to under the
    /// colours in force.
    ///
    /// A map says what each run of text *is* — its scope stack — and the
    /// scheme says what that comes to. The second half is worked out here,
    /// once per map per distinct palette, rather than while painting: a frame
    /// is not the place to run a scheme's seventy selectors over a scope
    /// stack, sixty times a second.
    ///
    /// Bounded by what is on screen twice over: a map is a viewport's worth of
    /// lines, and a viewport's worth of lines holds a few dozen distinct
    /// stacks.
    fn repaint_highlights(&mut self) {
        let palettes = self.palettes();
        // The columns that are here were worked out from the scheme as it was
        // before this read, whatever it says now.
        for doc in self.docs.values_mut() {
            if let Some(map) = doc.highlights.get_mut() {
                map.forget_palettes();
            }
        }
        // A scheme at a time, and its rules prepared once for every document
        // it has to re-colour rather than once per document.
        for (key, syntax) in &palettes {
            let highlighter = syntax.highlighter();
            for doc in self.docs.values_mut() {
                if let Some(map) = doc.highlights.get_mut() {
                    map.resolve(*key, |stacks| syntax.colors_of(&highlighter, stacks));
                }
            }
        }
    }

    /// The same for one document, on the frame its map arrives.
    fn paint_highlights(&mut self, doc: DocId) {
        let palettes = self.palettes();
        let Some(map) = self.docs.get_mut(doc).and_then(|d| d.highlights.get_mut()) else {
            return;
        };
        for (key, syntax) in &palettes {
            map.resolve(*key, |stacks| syntax.palette(stacks));
        }
    }

    /// The distinct sets of syntax colours in use, one per scheme rather than
    /// one per window: two windows wearing Dracula share a column.
    fn palettes(&self) -> Vec<(u64, SyntaxColors)> {
        let mut out: Vec<(u64, SyntaxColors)> = Vec::new();
        for window in &self.windows {
            let key = window.syntax.key;
            if !out.iter().any(|(k, _)| *k == key) {
                out.push((key, window.syntax.clone()));
            }
        }
        out
    }

    /// The file has been read (or read again): give it to every window that
    /// has not said otherwise.
    ///
    /// A window's preferences are its own the moment it changes one, so a
    /// re-read must not put the file back over them — that is the sixth rule,
    /// and it is why `defaults` exists. Which of a window's preferences are
    /// *its own* is not bookkeeping we have to keep: it is exactly the ones
    /// that differ from what the file said last time. So each window is
    /// rebased onto the new file — new value where it agreed with the old one,
    /// its own value where it did not — and the first window, which is the one
    /// the file follows, simply becomes the file.
    ///
    /// Costs one comparison per preference per window: a fixed number of
    /// fields and a handful of windows, on a file event.
    fn apply_settings(&mut self, settings: Settings) {
        let settings = settings.clamped();
        // What the file said before this read: which of a window's answers
        // were its own, and which were only the file's.
        let was = std::mem::replace(&mut self.defaults, settings.clone());
        // Two of these are decided when a window is made, so the running
        // process has nowhere to put a new answer: what it can do is be a new
        // process. Nothing is lost by it — the exit path writes the session,
        // the unsaved buffers, the undo stacks and the preferences, and the
        // start path reads them back — so the user sees the window they asked
        // for instead of a file saying one thing and a window doing another
        // until they next start the editor themselves.
        if self.settings_read && crate::user::settings::needs_restart(&was, &settings) {
            self.should_restart = true;
            self.should_quit = true;
            self.set_status("restarting: that setting is decided when a window is made");
        }
        self.settings_read = true;
        for i in 0..self.windows.len() {
            self.windows[i].settings = match self.windows[i].id {
                // A restore leaves nothing to rebase onto: the file every
                // other window's answers were an argument with is gone.
                _ if self.restoring_defaults => settings.clone(),
                FIRST_WINDOW => settings.clone(),
                _ => crate::user::settings::rebase(&self.windows[i].settings, &was, &settings),
            };
        }
        // Colours and geometry come from files of their own: `theme.json`,
        // `colors.json`, and a scheme in `syntaxes-colors/`. Which scheme is a
        // preference, so reading this file is also the moment to read those.
        self.reload_theme();
        // Views normally answer for themselves, but the file having just been
        // read *is* the user saying what they want to see: a reload that left
        // every open view wearing the old answer would look like it had
        // failed. Each view takes it from the window it is in — a view is in
        // exactly one window, and that window is the one whose preferences it
        // has been following.
        for i in 0..self.windows.len() {
            let (wrap, map, line) = {
                let s = &self.windows[i].settings;
                (s.word_wrap, s.minimap, s.current_line)
            };
            let views: Vec<TabId> = self.windows[i]
                .tabs
                .iter()
                .map(|t| t.id)
                .chain(self.windows[i].popups.iter().map(|p| p.id))
                .collect();
            for id in views {
                if let Some(view) = self.views.get_mut(&id) {
                    view.word_wrap = wrap;
                    view.minimap = map;
                    view.current_line = line;
                }
            }
        }
        // The file has just spoken, so this is what it says: a read must never
        // come back round as a write, or hand-editing `settings.json` would
        // have the editor rewrite it — comments, order and all — a moment
        // later.
        self.settings_touched = None;
    }

    /// Keep `settings.json` saying what the editor is actually doing.
    ///
    /// Preferences change from chords and menus as well as from the file — a
    /// zoom step, a scheme picked in the palette — and until this existed the
    /// file only learned about it on the way out. Anything that re-read the
    /// file in between (saving it, a watcher event, another of the editor's
    /// own files changing) put the file's stale answer back over the user's
    /// live one, which is how ignoring a word used to reset the zoom.
    ///
    /// Called once a frame with a fixed-size comparison — nothing here scales
    /// with the document, the project or the tabs — so *every* way a
    /// preference can change is covered, including the ones added later.
    /// Returns how long until a pending write is due, for the frame loop to
    /// come back on.
    pub fn sync_settings(&mut self, w: &Workers) -> Option<std::time::Duration> {
        // Compared before it is copied: this runs every frame, and every frame
        // the answer is "nothing moved".
        if *self.file_settings() != self.defaults {
            self.defaults = self.file_settings().clone();
            self.settings_touched = Some(std::time::Instant::now());
        }
        // `theme.json` the same way, because three of the numbers in it are
        // dragged rather than typed. Its clock is its own, so a zoom step does
        // not rewrite the geometry and a sidebar drag does not rewrite the
        // preferences.
        if *self.file_metrics() != self.theme_defaults {
            self.theme_defaults = self.file_metrics().clone();
            self.metrics_touched = Some(std::time::Instant::now());
        }
        // A zoom is a stream of steps and a drag on the sidebar is a stream of
        // widths; one write per frame each would be both files rewritten sixty
        // times a second. What is returned is whichever write is due first, so
        // the frame loop comes back once for the pair.
        let settings_left = self
            .settings_touched
            .and_then(|at| SETTINGS_SETTLE.checked_sub(at.elapsed()));
        if self.settings_touched.is_some() && settings_left.is_none() {
            self.settings_touched = None;
            self.save_settings(w);
        }
        let metrics_left = self
            .metrics_touched
            .and_then(|at| SETTINGS_SETTLE.checked_sub(at.elapsed()));
        if self.metrics_touched.is_some() && metrics_left.is_none() {
            self.metrics_touched = None;
            self.save_metrics(w);
        }
        match (settings_left, metrics_left) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (left, None) => left,
            (None, left) => left,
        }
    }

    /// Write the preferences back, off the UI thread, saying afterwards what
    /// was written so the watcher's report of it is recognised as ours.
    ///
    /// Two files — `settings.json` and `editor.json` — and each is marked as
    /// ours by what it holds, so the pair of notifications they cause are both
    /// dropped rather than read back over the answers that caused them.
    fn save_settings(&mut self, w: &Workers) {
        let settings = self.defaults.clone();
        let tx = w.actions.clone();
        std::thread::spawn(move || match settings.save() {
            Ok(written) => {
                for (path, text) in written {
                    wrote_user_file(&tx, Some(path), &text);
                }
            }
            Err(err) => {
                let _ = tx.send(Action::Error(format!("settings: {err}")));
            }
        });
    }

    /// The same for `theme.json`. Its mark matters just as much: re-reading a
    /// file we just wrote throws away every colour and every layout derived
    /// from it to arrive back where we already were, and the screen flashes on
    /// the way.
    fn save_metrics(&mut self, w: &Workers) {
        let metrics = self.theme_defaults.clone();
        let tx = w.actions.clone();
        let path = crate::user::theme_path();
        std::thread::spawn(move || match metrics.save() {
            Ok(text) => wrote_user_file(&tx, path, &text),
            Err(err) => {
                let _ = tx.send(Action::Error(format!("theme.json: {err}")));
            }
        });
    }

    /// Where the user is, as a folder: what a dialog opens on, and what an
    /// unsaved buffer is offered to be saved into.
    ///
    /// A project root is where the *project* is, which is rarely where the
    /// person is — a file five folders down, or a folder they just picked in
    /// the sidebar. So: what the sidebar is pointing at when that is the half
    /// being worked in, else the folder of the last file on disk the editor
    /// showed, and only then the workspace.
    /// Whether this row is on its way somewhere else: it was cut, or a folder
    /// that was cut holds it. Drawn faded, the way a file manager does it, so
    /// what a paste will move is on screen rather than remembered.
    ///
    /// One binary search per visible row, over the handful of paths that were
    /// cut — the sorted order puts a folder immediately before everything under
    /// it, so the nearest entry at or before the path is the only one that can
    /// contain it. The same trick [`crate::state::filetree::FileTree::targets`]
    /// is sorted for.
    pub fn is_cut(&self, path: &Path) -> bool {
        let at = self.cut.partition_point(|cut| cut.as_path() <= path);
        self.cut
            .get(at.wrapping_sub(1))
            .is_some_and(|cut| path.starts_with(cut))
    }

    /// Whether a keystroke means the file tree.
    ///
    /// The one question the sidebar's map is dispatched on, and the one every
    /// command about a row is gated on — the same answer in both places, so a
    /// chord and the command it fires can never disagree about where the user
    /// is. It takes a visible tree in the half the user is working in, with
    /// nothing over the top of it: a palette and a dialog are their own
    /// keyboards, and they are in front.
    pub fn tree_has_keyboard(&self) -> bool {
        self.win().pane == Pane::Sidebar
            && self.settings().sidebar_visible
            && self.settings().panel == crate::panels::PanelId::Files
            && self.win().palette.is_none()
            && self.win().dialog.is_none()
    }

    pub fn cwd(&self) -> Option<PathBuf> {
        if self.win().pane == Pane::Sidebar {
            // The row last clicked, not the first of the selection: with
            // several rows picked, the one the pointer is on is the one meant.
            let picked = self
                .tree()
                .anchor()
                .map(|place| place.path.as_path())
                .or_else(|| self.tree().first_selected());
            if let Some(path) = picked {
                // A folder is where things go; a file means the folder it is in.
                let dir = match self.tree_cache.is_dir(path) {
                    true => Some(path.to_path_buf()),
                    false => path.parent().map(|p| p.to_path_buf()),
                };
                if dir.is_some() {
                    return dir;
                }
            }
        }
        self.win()
            .last_dir
            .clone()
            .or_else(|| self.win().workspace.clone())
    }

    /// Where a search runs: the folder that was right-clicked, else the
    /// workspace.
    fn search_root(&self) -> Option<PathBuf> {
        self.search.scope.clone().or_else(|| self.win().workspace.clone())
    }

    /// A path as it is worth writing down: below the folder it is shown under,
    /// so it still names that file in someone else's copy of the project.
    ///
    /// The root taken is the *innermost* one that holds it — a folder promoted
    /// to a root of its own is the folder its files are under, which is what
    /// promoting it said. Nothing holds it, or `copy_path_absolute` is set, and
    /// it is the whole path, which always starts at the root of the disk.
    /// Bounded by how many roots the sidebar shows, which is what a person put
    /// there by hand.
    pub fn relative_path(&self, path: &Path) -> PathBuf {
        if self.settings().copy_path_absolute {
            return path.to_path_buf();
        }
        let root = self
            .tree()
            .roots
            .iter()
            .chain(self.win().workspace.iter())
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count());
        match root.and_then(|root| path.strip_prefix(root).ok()) {
            Some(below) => below.to_path_buf(),
            None => path.to_path_buf(),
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
            self.git_dispatch(*run, doc, None, w);
            return;
        }
        let path = doc.and_then(|id| self.docs.get(id)).and_then(|d| d.path.clone());
        match path {
            // Reverting: the disk is wanted whatever it holds, because what
            // is being thrown away is the buffer.
            Some(path) => w.fs.revert_file(path, self.reads_binaries()),
            None => self.set_status("nothing to reload: this buffer has no file"),
        }
    }

    /// Ask for a name in the given folder, then create a file or a directory.
    /// The dialog blocks, so it never runs on this thread.
    fn ask_for_name(&self, w: &Workers, dir: PathBuf, folder: bool) {
        let tx = w.actions.clone();
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new()
                .set_title(if folder { "New Folder" } else { "New File" })
                .set_directory(&dir)
                .set_file_name(if folder { "new-folder" } else { "untitled.txt" });
            if let Some(path) = dialog.save_file() {
                let _ = tx.send(Action::CreatePath { path, dir: folder });
            }
        });
    }

    /// What to write to `session.json`: the shell's shape, and every tab in
    /// it. A tab that is exactly its file is written as a path, because the
    /// file is where its text lives; a tab whose buffer says something the
    /// file does not — unsaved work, or a buffer that never had a file —
    /// carries its text, because nowhere else has it.
    pub fn session(&self) -> Session {
        let mut windows = self.windows.iter().map(|win| self.window_session(win));
        let first = windows.next().unwrap_or_default();

        Session {
            // The first window's, in the field a build that knew of one window
            // wrote. Every window's is in its own entry.
            workspace: first.workspace.clone(),
            active: first.active,
            tabs: first.tabs,
            // Every other window, so a two-screen arrangement comes back the
            // way it was left rather than collapsing into one.
            windows: windows.take(session::MAX_WINDOWS - 1).collect(),
            // The first window's sidebar is the top-level fields; every other
            // window's is in its own entry.
            tree_roots: first.tree_roots,
            open: first.open,
            closed: first.closed,
            last_command: first.last_command,
            last_dir: first.last_dir,
            picked: first.picked,
            tab_scroll: first.tab_scroll,
            places: first.places,
        }
    }

    /// Every place worth keeping, as the editor goes: what it remembered while
    /// it ran, plus where each tab still open is looking.
    ///
    /// The open ones are here as well as in `session.json` because the session
    /// is not always read — start the editor with a file argument and it opens
    /// that file and nothing else — and a tab that was open at the end is the
    /// most recent look anyone had at that file.
    ///
    /// Tabs, not `views`: a popup is a view too, and a peek at a file is not
    /// where you were in it.
    pub fn places(&self) -> crate::user::places::Places {
        let mut places = self.places.clone();
        for win in self.windows.iter() {
            for tab in win.tabs.iter() {
                let Some(view) = self.views.get(&tab.id) else {
                    continue;
                };
                let Some(doc) = self.docs.get(view.doc) else {
                    continue;
                };
                // Composed text a server sent has no file to come back to.
                if doc.read_only {
                    continue;
                }
                if let Some(path) = doc.path.clone() {
                    places.record(path, view.session());
                }
            }
        }
        places
    }

    fn window_session(&self, win: &Window) -> session::WindowSession {
        let written: Vec<(usize, session::TabSession)> = win
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, t)| {
                let doc = self.doc_of(t.id)?;
                let view = self.views.get(&t.id).map(|v| v.session()).unwrap_or_default();
                // A tab that is git output comes back as the *command*, not as
                // what it said: the text is something a command can print
                // again, and what it said stopped being true the moment the
                // editor closed. Only the ones that read — the writes have a
                // buffer for the same reason a receipt does, and running one
                // again on the way back in is the last thing anybody wants.
                if let Some(run) = doc.git.as_deref().filter(|run| run.tab) {
                    return Some((
                        index,
                        session::TabSession {
                            git: Some(session::GitSession {
                                op: run.op.name().to_string(),
                                root: run.root.clone(),
                                rel: run.rel.clone(),
                            }),
                            view,
                            ..session::TabSession::default()
                        },
                    ));
                }
                // Composed documents — what a server said, shown in a tab —
                // have no file and nothing to come back to. Nor does a commit
                // message: it is a commit half-made, and a restart is not the
                // moment to be handed one back with no commit behind it.
                if doc.read_only || doc.commit.is_some() {
                    return None;
                }
                // The text, only when the file does not already say it. An
                // enormous unsaved buffer is left as its path rather than
                // copied into the session file on every exit; that is the one
                // case where reopening shows the file instead of the work.
                let text = (doc.is_dirty() || doc.path.is_none())
                    .then(|| doc.text.to_string())
                    .filter(|text| text.len() <= session::MAX_UNSAVED);
                (doc.path.is_some() || text.is_some()).then_some((
                    index,
                    session::TabSession {
                        path: doc.path.clone(),
                        text,
                        // Where it was looking and how it was reading —
                        // a tab that comes back at the top of the file is a
                        // tab you have to find your place in again.
                        view,
                        git: None,
                    },
                ))
            })
            .take(session::MAX_FILES)
            .collect();
        // Tab indices shift when a tab is not written at all, so remember the
        // position within the list we are actually writing.
        let active = win
            .active_tab
            .and_then(|at| written.iter().position(|(index, _)| *index == at));
        let tabs: Vec<session::TabSession> = written.into_iter().map(|(_, tab)| tab).collect();

        // This window's sidebar: which folders it shows and which are open.
        //
        // The roots go in first. The list is capped, and which of them are open
        // is the one thing here that cannot be worked out again on the way back
        // in: a root missing from it comes back shut, so it must not be a
        // truncation that decides that. There are at most `MAX_TREE_ROOTS` of
        // them, well inside the cap.
        //
        // As rows — a root and a folder under it — because one folder can be
        // open under one root and shut under another, and a list of paths
        // cannot say which. A root open under itself is the row `(root,
        // root)`, which is how the read tells a root that was open from one
        // that was shut.
        let mut open: Vec<(PathBuf, PathBuf)> = win
            .tree
            .open_folders()
            .into_iter()
            // The roots first, for the reason above: which of them are open
            // is the one thing that cannot be worked out again on the way
            // back in, so a truncation must never be what decides it.
            .map(|place| (place.root, place.path))
            .collect();
        open.sort_by_key(|(root, path)| (path != root, root.clone(), path.clone()));
        open.truncate(session::MAX_EXPANDED);

        session::WindowSession {
            workspace: win.workspace.clone(),
            active,
            tabs,
            tree_roots: win.tree.roots.clone(),
            open,
            // What this window shut lately, so "reopen closed tab" is still
            // there in the morning. Already bounded where it is kept.
            closed: win.closed.clone(),
            // What its palette last ran, so the command you were repeating all
            // afternoon is still under the cursor in the morning. By caption,
            // which is the row it selects.
            last_command: win.last_command.as_ref().and_then(|c| c.caption()),
            // What this window said for itself, against what the file says —
            // which is the first window's, always. The first window's own
            // entry therefore comes out empty, and it is restored from the
            // file like any window that never disagreed with it.
            settings: crate::user::settings::overrides(&win.settings, &self.defaults),
            metrics: crate::user::theme::overrides(&win.theme.metrics, &self.theme_defaults),
            // Where its dialogs were opening, so the first Save As back is
            // offered the folder you were working in rather than wherever the
            // process happened to start.
            last_dir: win.last_dir.clone(),
            // And what its sidebar had picked, as rows. Already sorted and
            // unique where it is kept, and capped here because a rubber band
            // can select a folder's worth of rows in one drag.
            picked: win
                .tree
                .selection()
                .into_iter()
                .take(session::MAX_SELECTED)
                .map(|place| (place.root, place.path))
                .collect(),
            // Where it was working, so back still reaches last week's places.
            // The offsets become lines here, which is the last moment the
            // ropes are around to say what line an offset is on.
            places: win.jumps.saved(|view, pos| {
                let doc = self.views.get(&view).and_then(|v| self.docs.get(v.doc))?;
                Some((doc.path.clone()?, doc.line_of(pos)))
            }),
            tab_scroll: win.tab_scroll,
        }
    }

    /// Show a folder at the top level of this window's sidebar.
    ///
    /// `expand` is whether it opens as it arrives. A root the user asks for is
    /// opened — they asked to see what is in it — but a root a session brings
    /// back opens only if that is how it was left: a folder the user shut is a
    /// folder they said they were done with, and it must not be sitting open
    /// again next start. Shut, it costs one row and no listing at all.
    ///
    /// `first` says the same thing about *where* it lands: a folder just asked
    /// for goes to the top of the sidebar and the tree scrolls there, so what
    /// arrived is what you are looking at rather than something appended below
    /// the fold. A session puts its roots back in the order it wrote them.
    fn add_tree_root(&mut self, path: PathBuf, expand: bool, first: bool, w: &Workers) {
        let path = path.canonicalize().unwrap_or(path);
        self.apply(Action::RememberFolder(path.clone()), w);
        if self.tree_mut().add_root(path.clone(), first) {
            self.set_status(format!("showing {}", path.display()));
            if first {
                // The row is already there — a root is synthesised rather than
                // listed — so this is filled on the next frame, and it is row
                // zero, which is the top of the list.
                self.tree_mut()
                    .ask_for(crate::state::filetree::Ask::Show, path.clone());
            }
        }
        // A root's own row, which is the one place a root and a path are the
        // same thing. The row is not selected: a folder arriving in the sidebar
        // is not a gesture at a row, and taking the selection for it would
        // throw away what the user had picked to add a folder beside it. What
        // arrived is shown by `reveal` scrolling to it.
        let place = Place::root(path.clone());
        if expand {
            if self.tree_mut().expand(&place) {
                self.tree_cache.loading.insert(path.clone());
            }
            w.fs.list_dir(path);
        } else {
            // Removed rather than merely left out: the workspace is expanded by
            // `FileTree::reset` on its way to being a root, and a session that
            // says it was shut has to be able to say so.
            self.tree_mut().collapse(&place);
        }
        self.sync_tree_watches(w);
    }

    /// Put one window's sidebar back: the folders it showed and which of them
    /// were open. Per window, because the tree is per window — coming back to
    /// two windows both showing the first one's folders is one of them lost.
    ///
    /// Costs one listing per remembered directory, which is what the user
    /// clicking them open would have cost, and is capped the same way.
    fn restore_tree(&mut self, window: &session::WindowSession, w: &Workers) {
        let roots: Vec<PathBuf> = window
            .tree_roots
            .iter()
            .take(session::MAX_TREE_ROOTS)
            .cloned()
            .collect();
        // Which folders were open is answered for the roots here rather than in
        // the loop below it, because a root arrives *expanded* unless it is
        // told otherwise — and a root that was shut when the editor closed must
        // come back shut. A root open under itself is the row `(root, root)`,
        // which is why the write puts those rows first: past the cap is shut.
        let open: HashSet<&Path> = window
            .open
            .iter()
            .filter(|(root, path)| root == path)
            .map(|(root, _)| root.as_path())
            .collect();
        for root in roots.iter().filter(|root| root.is_dir()) {
            let expand = open.contains(root.as_path());
            self.add_tree_root(root.clone(), expand, false, w);
        }
        // The workspace comes back as a root because `SetWorkspace` says so.
        // If the session says it was closed, close it again — a row the user
        // dismissed must not reappear every start.
        if let Some(workspace) = self.win().workspace.clone() {
            if !roots.contains(&workspace) && !roots.is_empty() {
                self.apply(Action::RemoveTreeRoot(workspace), w);
            }
        }
        // The rows that were open, as rows: the root a folder was open under
        // is part of which row it was, so it is what was written and what is
        // read back.
        let open: Vec<Place> = window
            .open
            .iter()
            .map(|(root, path)| Place::new(root.clone(), path))
            .collect();
        for place in open.into_iter().take(session::MAX_EXPANDED) {
            let dir = place.path.clone();
            // Only the ones a root still shows. A session names its roots and
            // its open folders separately, so a root that is gone — dropped
            // past `MAX_TREE_ROOTS`, or the workspace closed just above — can
            // leave folders behind that nothing in the sidebar leads to, and
            // an open folder no row can reach is a listing and a watch for a
            // row that is never drawn.
            if !self.tree().is_root(&place.root)
                || !dir.starts_with(&place.root)
                || self.tree().is_expanded(&place.root, &dir)
                || !dir.is_dir()
            {
                continue;
            }
            self.tree_mut().expand(&place);
            // Another window may already be listing it; one listing serves
            // both, so ask only when nobody has.
            if self.tree_cache.loading.insert(dir.clone())
                && !self.tree_cache.listings.contains_key(&dir)
            {
                w.fs.list_dir(dir.clone());
            }
        }
        self.sync_tree_watches(w);
    }

    /// Everything a session restores goes through `apply`, so restoring cannot
    /// reach any state that opening the same things by hand would not.
    fn restore_session(&mut self, session: Session, w: &Workers) {
        // The first window is the one we already have; the rest are opened as
        // they are restored. Each file is asked for by the window it belongs
        // to, and `opening` remembers which, so a slow read still lands there.
        let first = self.windows[0].id;
        let extra: Vec<session::WindowSession> =
            session.windows.into_iter().take(session::MAX_WINDOWS - 1).collect();
        let mut restoring = vec![(
            first,
            session::WindowSession {
                // The top-level fields are the first window's.
                workspace: session.workspace,
                active: session.active,
                tabs: session.tabs,
                tree_roots: session.tree_roots,
                open: session.open,
                closed: session.closed,
                last_command: session.last_command,
                last_dir: session.last_dir,
                picked: session.picked,
                tab_scroll: session.tab_scroll,
                places: session.places,
                // The first window is `settings.json` and `theme.json`, which
                // have already been read: it never carries any of its own.
                settings: Default::default(),
                metrics: Default::default(),
            },
        )];
        for window in extra {
            // Opened first, so it inherits, and then given back what it had
            // said for itself: a window that put the sidebar on the right
            // comes back with it there, and everything it never touched
            // follows `settings.json` as it stands *now* — including whatever
            // was hand-edited since.
            let id = self.open_window();
            let settings =
                crate::user::settings::with_overrides(&self.defaults, &window.settings);
            let metrics =
                crate::user::theme::with_overrides(&self.theme_defaults, &window.metrics);
            let scheme_moved = settings.syntax_colors != self.win().settings.syntax_colors;
            if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                win.settings = settings;
                win.theme.metrics = metrics;
            }
            // A scheme of its own is the one preference that is not just a
            // number: the colours behind it have to be read. Only when it
            // differs — the ordinary window inherited them already.
            if scheme_moved {
                self.window = id;
                self.reload_window_colors();
            }
            restoring.push((id, window));
        }
        for (id, window) in restoring {
            self.window = id;
            self.win_mut().pending_active = window.active;
            // What it had shut, so the first thing you do in the morning can
            // be undoing the last thing you did last night. Not checked
            // against the disk: that would be a stat per entry on the UI
            // thread at startup, and a file that has since gone opens the way
            // a missing file opens by any other route.
            self.win_mut().closed = window
                .closed
                .iter()
                .rev()
                .take(session::MAX_CLOSED)
                .rev()
                // An entry that is neither a file nor a command says nothing
                // about what to reopen — a session file from before git tabs
                // were kept here, or one edited by hand.
                .filter(|c| c.path.is_some() || c.git.is_some())
                .cloned()
                .collect();
            // And where it was working, so the first back of the morning
            // reaches what you were doing last night. Not checked against the
            // disk — that would be a stat per place on the UI thread at
            // startup — and a file that has since gone opens the way a missing
            // file opens by any other route.
            self.win_mut().jumps = jumps::Trail::restored(window.places.clone());
            // And what it last ran, so the palette opens where this window
            // left it. A caption this build no longer lists simply says
            // nothing, and the palette opens at the top.
            self.win_mut().last_command = window
                .last_command
                .as_deref()
                .and_then(crate::keymap::Command::by_caption);
            // Its project first: the tree is rooted at it, so this has to
            // happen before the roots the window also showed are added back.
            if let Some(root) = window.workspace.clone().filter(|root| root.is_dir()) {
                self.apply(Action::SetWorkspace(root), w);
            }
            self.restore_tree(&window, w);
            // Where its dialogs open. One stat for the whole window: a folder
            // that has since gone would put the first dialog somewhere
            // arbitrary anyway, which is the thing this is here to stop.
            self.win_mut().last_dir = window.last_dir.clone().filter(|dir| dir.is_dir());
            // What its sidebar had picked, after the roots are back — only the
            // rows something in the tree still leads to, since a selection no
            // row can reach is a selection the user can neither see nor clear.
            // Not checked against the disk: a path that has gone is dropped by
            // `prune` when its folder is listed, like any other stale row.
            let picked: Vec<Place> = window
                .picked
                .iter()
                .map(|(root, path)| Place::new(root.clone(), path))
                .filter(|place| {
                    self.tree().is_root(&place.root) && place.path.starts_with(&place.root)
                })
                .take(session::MAX_SELECTED)
                .collect();
            if !picked.is_empty() {
                // Where a shift-click would measure from: the last row picked
                // is the closest thing left to the one that was clicked last.
                self.tree_mut().set_anchor(picked.last().cloned());
                // And where the keyboard would carry on from, which is the
                // same row: a session comes back with the sidebar as it was
                // left, arrows included.
                self.tree_mut().set_cursor(picked.last().cloned());
                self.tree_mut().set_selection(picked);
            }
            // Only meaningful once the strip has overflowed, which it cannot
            // do before the tabs are back — so it waits with `pending_active`.
            self.win_mut().pending_tab_scroll = (window.tab_scroll > 0.0).then_some(window.tab_scroll);
            for tab in window.tabs.into_iter().take(session::MAX_FILES) {
                // Git output: the command is what was kept, so it is asked
                // again. The tab appears at once holding the command line and
                // fills as the answer arrives — the same path a re-run takes,
                // and the reason what comes back is the truth now rather than
                // the truth when the editor was closed.
                if let Some(git) = tab.git {
                    self.restore_git_tab(git, &tab.view, w);
                    continue;
                }
                // The scroll and the carets go in before the open, because the
                // read is asynchronous and by the time the file lands nothing
                // else remembers where this tab was looking. A buffer with no
                // path is placed straight after, since there is no path to
                // wait on.
                if let Some(path) = tab.path.clone() {
                    self.reopening.insert(path, tab.view.clone());
                }
                let pending = tab.path.is_none().then(|| tab.view.clone());
                match tab.text {
                    // Text of its own: the session file is where it lives, so
                    // it comes back from there and stays marked unsaved.
                    Some(text) => self.apply(
                        Action::RestoreBuffer { path: tab.path, text },
                        w,
                    ),
                    // Nothing but a path: it is its file, read like any other.
                    None => match tab.path {
                        Some(path) => self.apply(Action::OpenPath(path), w),
                        None => {}
                    },
                }
                // An untitled buffer is made synchronously, so its view is
                // right here — the tab that was just opened is the active one.
                if let Some(pending) = pending {
                    let id = self.win().active_tab_id();
                    let tab_width = self.settings().tab_width;
                    let doc = id
                        .and_then(|id| self.views.get(&id))
                        .map(|view| view.doc);
                    if let (Some(doc), Some(view)) = (
                        doc.and_then(|doc| self.docs.get(doc)),
                        id.and_then(|id| self.views.get_mut(&id)),
                    ) {
                        view.restore(&pending, doc, tab_width);
                    }
                }
            }
        }
        self.window = first;
        // Nothing may be left over from a restore: a window whose tabs all
        // arrived synchronously has no read to land, so this is its only
        // chance to be pointed at the tab it was showing.
        self.settle_pending_active();
    }

    /// Bring back a tab that was git output, by running its command again.
    ///
    /// Its buffer is made synchronously by the dispatch, so where it was
    /// looking is put back right here — there is no read to wait on, unlike a
    /// file. An operation this build no longer has simply does not come back,
    /// which is what an unknown command name means everywhere else.
    fn restore_git_tab(
        &mut self,
        git: session::GitSession,
        view: &session::ViewSession,
        w: &Workers,
    ) {
        let Some(op) = crate::git::Op::parse(&git.op).filter(|op| op.reads()) else {
            return;
        };
        let repo = crate::git::Repo {
            root: git.root,
            rel: git.rel,
        };
        let run = op.plan(&repo, &self.git_settings.clone());
        self.git_dispatch(run, None, None, w);
        let Some(id) = self.win().active_tab_id() else {
            return;
        };
        let tab_width = self.settings().tab_width;
        let doc = self.views.get(&id).map(|v| v.doc);
        if let (Some(doc), Some(view_mut)) = (
            doc.and_then(|doc| self.docs.get(doc)),
            self.views.get_mut(&id),
        ) {
            view_mut.restore(view, doc, tab_width);
        }
    }

    /// Point each window at the tab the session says it was showing — once,
    /// and only while it is still restoring.
    ///
    /// A restored window's tabs arrive over time, so "which one was active"
    /// cannot be answered until the last read lands. It also must not outlive
    /// the restore: a `pending_active` still sitting there an hour later would
    /// yank the user back to tab 0 the next time they opened a file, which is
    /// exactly what it did before this was consumed here.
    ///
    /// Bounded by the windows open and the reads in flight, neither of which
    /// is a function of the project's size.
    fn settle_pending_active(&mut self) {
        let ids: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|win| win.pending_active.is_some() || win.pending_tab_scroll.is_some())
            .map(|win| win.id)
            .collect();
        for id in ids {
            // Another file is still on its way into this window; the tab it
            // becomes may be the one that was active, so the answer waits.
            if self.opening.values().any(|waiting| waiting.contains(&id)) {
                continue;
            }
            let Some(win) = self.win_by_mut(id) else { continue };
            let index = win.pending_active.take();
            if let Some(index) = index.filter(|i| *i < win.tabs.len()) {
                win.active_tab = Some(index);
            }
            // The strip has its tabs now, so an offset means something again.
            // Whether it is more than they take up is the tab bar's to say,
            // and it clamps it on the frame it draws them.
            if let Some(scroll) = win.pending_tab_scroll.take() {
                win.tab_scroll = scroll;
            }
        }
    }

    /// What an editor with nothing to show shows: an empty buffer, ready to be
    /// typed into. Not a page of instructions — the thing the program is for is
    /// a better introduction to it than a description of the thing would be,
    /// and a caret that is already blinking needs no button pressed first.
    pub fn open_blank(&mut self) {
        let doc = self.docs.insert(Document::new(None, Rope::new()));
        self.open_doc_tab(doc);
    }

    /// Ask which branch a file's repository is on.
    ///
    /// Asked when a file arrives, when it is written, and when it moves —
    /// which is when the answer can have changed for a reason the editor knows
    /// about. A branch switched from outside while the file sits open is not
    /// news that reaches here, and the next save picks it up.
    fn ask_git(&mut self, path: &Path, w: &Workers) {
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        if self.git_asks.insert(dir.clone()) {
            w.fs.git_head(dir);
        }
    }

    /// Do something to the repositories a selection touches.
    ///
    /// The one door into git, whether the ask came from a chord, the palette, a
    /// right-click in the tree or an answer to one of its own questions. It
    /// runs in three passes, and each of them can send it away and be re-entered
    /// with the answer: confirm what destroys work, ask for what is missing,
    /// then run — once per repository the selection touched.
    ///
    /// Cost is the selection: `repos` walks up from the paths that were
    /// pointed at, and nothing here lists or descends anything.
    fn git_run(
        &mut self,
        op: crate::git::Op,
        paths: Vec<PathBuf>,
        confirmed: bool,
        from: Option<DocId>,
        w: &Workers,
    ) {
        // Whatever asked is answered: a message typed into the field, a branch
        // picked out of the list. It goes down *first*, because an operation
        // that still wants something puts another one up below, and closing
        // afterwards would take that one with it.
        self.win_mut().palette = None;

        // `init` and `clone` are asked before there is a repository, so they
        // take the folder that was pointed at; a comparison is two paths and
        // the folder they have in common; everything else needs a repository.
        let repos = match &op {
            crate::git::Op::Compare => crate::git::pair(&paths).into_iter().collect(),
            op if op.needs_repo() => crate::git::repos(&paths),
            _ => crate::git::dirs(&paths),
        };
        let Some(first) = repos.first() else {
            self.set_status(match &op {
                // The one that fails for a reason of its own: a diff is
                // between two things, and any other number of them is a
                // selection to fix rather than a repository to look for.
                crate::git::Op::Compare => format!(
                    "Compare needs two files: {} selected",
                    paths.len()
                ),
                op if op.needs_repo() => "no git repository here".to_string(),
                _ => "nothing here to do that to".to_string(),
            });
            return;
        };

        // Some of them mean one repository or nothing: the branch to switch to
        // exists in this checkout and not that one, and the path to move to is
        // relative to *this* root. Rather than pick one and be wrong, it says
        // so and does nothing.
        if op.one_repo() && repos.len() > 1 {
            self.set_status(format!(
                "{} works on one repository at a time: {} are selected",
                op.caption().trim_end_matches('…'),
                repos.len()
            ));
            return;
        }

        // Asked once for the whole selection rather than once per repository:
        // one question with one answer is what pressing a menu entry means.
        if !confirmed {
            if let Some(question) = op.confirm(&repos) {
                let yes = op.caption().trim_end_matches('…').to_string();
                self.ask(dialog::Dialog::confirm(
                    "Git",
                    question,
                    dialog::Button::new(
                        yes,
                        Action::GitRun {
                            op,
                            paths,
                            confirmed: true,
                        },
                    ),
                ));
                return;
            }
        }

        // Whatever it still wants, asked for once — and asked again after the
        // answer, because an operation can want two things (a name, then the
        // branch to grow it from) and each answer is the same trip round.
        if let Some(need) = op.missing() {
            match need {
                crate::git::Need::Text(_) => {
                    let seed = op.seed(first);
                    self.win_mut().palette = Some(palette::Palette::git_text(op, paths, seed));
                }
                // A message is written, not typed into a box: a buffer, with
                // the instructions at the top of it, and Save is the commit.
                crate::git::Need::Message => self.git_message_buffer(op, paths, &repos, w),
                // The list is one repository's — the first, when several were
                // picked — because there is one palette and one pick. The
                // branch it answers with is then applied to all of them, which
                // is what switching a group of checkouts to the same branch
                // means.
                crate::git::Need::Branch { remotes } => {
                    let root = first.root.clone();
                    let req = self.next_git;
                    self.next_git += 1;
                    let window = self.window;
                    self.git_jobs
                        .insert(req, GitJob::Branches { op, paths, window });
                    crate::workers::git::branches(&w.actions, req, root, remotes);
                }
            }
            return;
        }

        // One clone of the handle for the whole run: `git_dispatch` takes
        // `&mut self`, and the argv it is being handed came out of state.
        let cfg = self.git_settings.clone();
        for repo in &repos {
            let run = op.plan(repo, &cfg);
            self.git_dispatch(run, None, from, w);
        }
    }

    /// Open the buffer a commit message is written in.
    ///
    /// A real buffer, not the composed kind the output goes in: it is text the
    /// user is writing, so it edits, undoes and spell-checks like anything
    /// else, and the caret starts under the instructions ready to type. It has
    /// no file — saving it is the commit, and closing it is abandoning one —
    /// so nothing about it is written to disk or carried across a restart.
    ///
    /// One at a time per selection: asking again while one is open goes back to
    /// it rather than starting a second message for the same commit.
    fn git_message_buffer(
        &mut self,
        op: crate::git::Op,
        paths: Vec<PathBuf>,
        repos: &[crate::git::Repo],
        w: &Workers,
    ) {
        let pending = crate::git::Pending {
            op: op.clone(),
            paths,
        };
        if let Some(id) = self
            .docs
            .iter()
            .find(|(_, doc)| doc.commit.as_deref() == Some(&pending))
            .map(|(id, _)| id)
        {
            self.focus_doc(id);
            self.set_status("the message for this commit is already open");
            return;
        }

        let text = crate::git::message_template(repos);
        let end = text.chars().count();
        let title = repos
            .first()
            .map(|repo| op.title(repo))
            .unwrap_or_else(|| "Commit".to_string());
        let mut document = Document::new(None, Rope::from_str(&text));
        document.label = Some(title);
        // The syntax git's own editor uses for this: the instructions read as
        // comments because that is what they are.
        document.syntax_choice = Some(std::sync::Arc::from("Git Commit"));
        document.commit = Some(Box::new(pending));
        let id = self.docs.insert(document);
        self.open_doc_tab(id);
        // Below the instructions, where the message goes. Read first, typed
        // second, in that order down the buffer.
        if let Some(tab) = self.win().active_tab_id() {
            if let Some(view) = self.views.get_mut(&tab) {
                view.set_cursor(end, false);
            }
        }
        self.request_highlight(id, w);
    }

    /// Save on a commit-message buffer: strip the comments, and commit.
    ///
    /// There is no file to write — the save *is* the operation, which is what
    /// makes the gesture the same one it is everywhere else: this text is
    /// finished, do something with it. The buffer stays until the commit lands,
    /// so a commit git refuses leaves the message where it was written rather
    /// than making you type it again.
    fn git_commit_buffer(&mut self, doc: DocId, w: &Workers) {
        let Some(document) = self.docs.get(doc) else {
            return;
        };
        let Some(pending) = document.commit.clone() else {
            return;
        };
        // The whole buffer, which is a commit message: bounded by what a person
        // typed, and read once, when they say they have finished.
        let message = crate::git::message_from(&document.text.to_string());
        if message.is_empty() {
            self.set_status("nothing to commit: the message is empty");
            return;
        }
        self.git_run(
            pending.op.with_text(&message),
            pending.paths.clone(),
            true,
            Some(doc),
            w,
        );
    }

    /// The commit landed: the message it was written from has done its job.
    ///
    /// Every view of it, in whichever window — the buffer is one thing and the
    /// tabs onto it are another, which is the fourth rule holding here as it
    /// does for files.
    fn git_close_message(&mut self, doc: DocId, w: &Workers) {
        let views: Vec<TabId> = self
            .views
            .iter()
            .filter(|(_, view)| view.doc == doc)
            .map(|(id, _)| *id)
            .collect();
        for view in views {
            self.apply(Action::CloseView(view), w);
        }
    }

    /// Send one planned run to the worker.
    ///
    /// One run per view in flight: an identical run already going is this run,
    /// so holding F5 down on a `status` tab is one `git status` after another
    /// and never a queue of them. `doc` is the buffer the answer goes back
    /// into — passed in by a re-run, and worked out here for a fresh ask, so
    /// that "Status" on a folder lands in the tab already showing its status.
    fn git_dispatch(
        &mut self,
        run: crate::git::Run,
        doc: Option<DocId>,
        from: Option<DocId>,
        w: &Workers,
    ) {
        if run.steps.is_empty() {
            self.set_status("nothing to run");
            return;
        }
        let doc = doc.or_else(|| self.git_doc_showing(&run));
        if self.git_jobs.values().any(|job| {
            matches!(job, GitJob::Run { run: other, .. } if other.same_view(&run))
        }) || self.git_queue.iter().any(|pending| pending.run.same_view(&run))
        {
            return;
        }
        // One write at a time per repository. Git locks the index to write, so
        // a commit sent off while a pull is going does not wait its turn — it
        // fails on `index.lock`, and the failure reads as the editor's rather
        // than as two things having been asked for at once.
        if run.op.writes() && self.git_busy(&run.root) {
            self.set_status(format!("{}: waiting for git…", run.title));
            self.git_queue.push(GitPending {
                run,
                doc,
                from,
                window: self.window,
            });
            return;
        }
        // Something to read gets its buffer now, not when the command ends:
        // the tab appears with what is being run at the top of it and fills as
        // the answer arrives, so a slow one looks like work happening rather
        // than like nothing happening. The ones that report to the status line
        // get no tab unless what they say turns out to deserve one.
        let doc = match run.tab {
            true => Some(self.git_buffer(&run, doc, w)),
            false => doc,
        };
        let req = self.next_git;
        self.next_git += 1;
        let window = self.window;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.set_status(format!("{}…", run.title));
        self.git_jobs.insert(
            req,
            GitJob::Run {
                run: Box::new(run.clone()),
                doc,
                window,
                text: String::new(),
                cancel: std::sync::Arc::clone(&cancel),
                from,
            },
        );
        crate::workers::git::run(&w.actions, req, run, cancel);
    }

    /// Is something already writing to this repository?
    ///
    /// Bounded by what is running, which is a handful at the very most.
    fn git_busy(&self, root: &Path) -> bool {
        self.git_jobs.values().any(|job| {
            matches!(job, GitJob::Run { run, .. } if run.op.writes() && run.root == root)
        })
    }

    /// A repository has come free: send off the first thing that was waiting
    /// for it, if anything was.
    ///
    /// One at a time, in the order they were asked for — the queue is a line,
    /// not a burst held back — and only the first, because dispatching it makes
    /// the repository busy again for whatever is behind it.
    fn git_next_in_line(&mut self, root: &Path, w: &Workers) {
        if self.git_busy(root) {
            return;
        }
        let Some(at) = self.git_queue.iter().position(|p| p.run.root == root) else {
            return;
        };
        let pending = self.git_queue.remove(at);
        let window = self.window;
        // Sent from the window that asked for it, so its tab opens there and
        // its answer lands there, however long the wait was.
        if self.win_by(pending.window).is_some() {
            self.window = pending.window;
        }
        self.git_dispatch(pending.run, pending.doc, pending.from, w);
        if self.win_by(window).is_some() {
            self.window = window;
        }
    }

    /// Something a run printed, on its way to where it is being read.
    ///
    /// Kept as well as shown: a run with no tab of its own — a `push`, a
    /// `pull` — is a line on the status line if that is all it says, and a
    /// report if it turns out to be more, and neither is known until it ends.
    fn git_output(&mut self, req: u64, chunk: String, w: &Workers) {
        let Some(GitJob::Run { doc, text, .. }) = self.git_jobs.get_mut(&req) else {
            return;
        };
        text.push_str(&chunk);
        let Some(doc) = *doc else { return };
        self.git_append(doc, &chunk, w);
    }

    /// Add to the end of a git buffer.
    ///
    /// Straight onto the rope rather than through `apply_edit`: this is the
    /// program writing what a command said into a read-only buffer, not an
    /// edit, and it has no business in anybody's undo history. The colours are
    /// asked for from the line the text was added at — the lines above it did
    /// not change — and the request coalesces, so a hundred chunks are not a
    /// hundred colouring passes.
    fn git_append(&mut self, doc: DocId, chunk: &str, w: &Workers) {
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        let at = document.len_chars();
        let from = document.text.char_to_line(at);
        document.text.insert(at, chunk);
        document.version += 1;
        document.dirty_from = document.dirty_from.min(from);
        self.request_highlight(doc, w);
    }

    /// Stop whatever git is doing for this window.
    ///
    /// A store into an atomic and nothing else: the worker notices, kills its
    /// child and replies as it would have anyway, so the job is cleared by the
    /// reply rather than by anyone guessing here that it has stopped.
    fn git_cancel(&mut self, w: &Workers) {
        let window = self.window;
        // What has not started yet simply goes: there is no child to kill and
        // nothing has happened, so it is dropped rather than run and stopped.
        let mut stopped = self.git_queue.len();
        self.git_queue.retain(|pending| pending.window != window);
        stopped -= self.git_queue.len();
        for job in self.git_jobs.values() {
            if let GitJob::Run { cancel, window: at, .. } = job {
                if *at == window {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    stopped += 1;
                }
            }
        }
        let _ = w;
        if stopped > 0 {
            self.set_status("stopping…");
        }
    }

    /// What git is doing for this window: what to call it, and how many runs
    /// are behind it. `None` when nothing is running, which is nearly always.
    ///
    /// The lowest request id rather than whichever the map hands over first,
    /// so the status line says the same thing from one frame to the next.
    pub fn git_running(&self) -> Option<(String, usize)> {
        let mut count = self
            .git_queue
            .iter()
            .filter(|pending| pending.window == self.window)
            .count();
        let mut first: Option<(u64, &str)> = None;
        for (req, job) in self.git_jobs.iter() {
            if let GitJob::Run { run, window, .. } = job {
                if *window != self.window {
                    continue;
                }
                count += 1;
                if first.is_none_or(|(at, _)| *req < at) {
                    first = Some((*req, run.title.as_str()));
                }
            }
        }
        first.map(|(_, title)| (title.to_string(), count))
    }

    /// The buffer already showing this exact run, if one is open. Bounded by
    /// the documents that exist, which is what is open — never a search of
    /// anything on disk.
    fn git_doc_showing(&self, run: &crate::git::Run) -> Option<DocId> {
        self.docs
            .iter()
            .find(|(_, doc)| doc.git.as_deref().is_some_and(|other| other.same_view(run)))
            .map(|(id, _)| id)
    }

    /// What a run said.
    fn git_finished(&mut self, req: u64, outcome: crate::git::Outcome, w: &Workers) {
        let Some(GitJob::Run {
            run,
            doc,
            window,
            text,
            from,
            ..
        }) = self.git_jobs.remove(&req)
        else {
            return;
        };
        // Back where it was asked, however long it took and wherever the user
        // has moved to since. A window closed in the meantime leaves the reply
        // in the one that is current, which is the only place left to put it.
        if self.win_by(window).is_some() {
            self.window = window;
        }
        let run = *run;
        let text = text.trim().to_string();
        let doc = doc.filter(|id| self.docs.contains_key(*id));

        match outcome {
            // Stopped on purpose: not a failure, and not a report. What did
            // arrive stays in the tab that was filling with it, marked so that
            // half an answer is not read as the whole of one.
            crate::git::Outcome::Cancelled => {
                if let Some(doc) = doc {
                    self.git_append(doc, "\n… stopped\n", w);
                }
                self.set_status(format!("{}: stopped", run.title));
                self.git_next_in_line(&run.root, w);
                return;
            }
            // What went wrong is *output*, and output goes where output goes:
            // a rejected push and a merge conflict are several lines you want
            // to scroll, select and copy, and a modal box gives you none of
            // that. So it lands in a tab like any other answer, and the status
            // line says which operation it was.
            crate::git::Outcome::Failed => {
                let said = match text.is_empty() {
                    true => "it failed, and said nothing about why".to_string(),
                    false => text.clone(),
                };
                match doc {
                    Some(doc) => self.focus_doc(doc),
                    None => {
                        let doc = self.git_buffer(&run, None, w);
                        self.git_append(doc, &format!("{said}\n"), w);
                    }
                }
                self.set_status(format!(
                    "{} failed",
                    run.op.caption().trim_end_matches('…')
                ));
                self.git_next_in_line(&run.root, w);
                return;
            }
            crate::git::Outcome::Done => {}
        }

        // What it was written from has done its job.
        if let Some(from) = from {
            self.git_close_message(from, w);
        }

        // A comparison that printed nothing found nothing, and an empty tab
        // under a `--no-index` command line does not say so: the answer to
        // "are these the same file" is worth a sentence.
        if matches!(run.op, crate::git::Op::Compare) && text.is_empty() {
            if let Some(doc) = doc {
                self.git_append(doc, "the two files are identical\n", w);
            }
        }

        match doc {
            // Already read as it arrived; there is nothing left to place.
            Some(doc) => self.focus_doc(doc),
            // A short operation that turned out to have plenty to say — a
            // `pull` that merged twelve files — is a report, not a line.
            None if text.chars().count() > GIT_STATUS_MAX => {
                let doc = self.git_buffer(&run, None, w);
                self.git_append(doc, &format!("{text}\n"), w);
            }
            None => {
                // One line: a status line is one line, and git writes its
                // answers as sentences across two or three.
                let said: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                self.set_status(match said.is_empty() {
                    true => format!("{}: nothing to report", run.title),
                    false => said,
                });
            }
        }

        // A move is a retarget, and `PathMoved` is the only thing allowed to
        // do one: the buffer, its history and its carets stay, and the tabs
        // above and below it follow the name. Doing the bookkeeping here would
        // be the fifth rule broken in the one place most likely to break it.
        if let crate::git::Op::Move(to) = &run.op {
            if let Some(from) = run.rel.first() {
                let from = run.root.join(from);
                let to = run.root.join(to);
                self.apply(Action::PathMoved { from, to }, w);
            }
        }
        if run.op.changes_branch() {
            self.git_reask_branch(&run.root, w);
        }
        // Whatever was waiting on this repository can go now.
        self.git_next_in_line(&run.root, w);
    }

    /// A repository's `HEAD` was written: ask again what branch its open files
    /// are on.
    ///
    /// The event names the `.git` directory, and what has to be asked is the
    /// *folders of the open files* — the branch is answered by folder, one
    /// read however many files are in it. So this matches the two up by asking
    /// each open document's folder which repository it belongs to, which is a
    /// walk up a path per folder and bounded by what is open.
    fn git_head_changed(&mut self, git_dir: &Path, w: &Workers) {
        let dirs: HashSet<PathBuf> = self
            .docs
            .values()
            .filter_map(|doc| doc.path.as_deref()?.parent().map(Path::to_path_buf))
            .filter(|dir| {
                crate::workers::fs::head_dir(dir).as_deref() == Some(git_dir)
            })
            .collect();
        for dir in dirs {
            // Out first: a question already in flight was asked before the
            // branch moved, and its answer is about where we were.
            self.git_asks.remove(&dir);
            self.git_asks.insert(dir.clone());
            w.fs.git_head(dir);
        }
    }

    /// The branch on the status line, asked for again after something that can
    /// have changed it.
    ///
    /// Bounded by the documents that are open under that repository, and one
    /// question per folder however many of them are in it — the same shape
    /// `ask_git` uses, which is why it answers by folder.
    fn git_reask_branch(&mut self, root: &Path, w: &Workers) {
        let dirs: HashSet<PathBuf> = self
            .docs
            .values()
            .filter_map(|doc| doc.path.as_deref())
            .filter(|path| path.starts_with(root))
            .filter_map(|path| path.parent().map(Path::to_path_buf))
            .collect();
        for dir in dirs {
            // Out first: a question already in flight was asked before the
            // branch moved, and its answer is about where we were.
            self.git_asks.remove(&dir);
            self.git_asks.insert(dir.clone());
            w.fs.git_head(dir);
        }
    }

    /// The buffer a run's output goes into: the one already showing that run,
    /// emptied, or a new one — with the command line at the top of it either
    /// way, so a tab says what produced it and two tabs side by side say which
    /// is which.
    ///
    /// Made when the run is *dispatched*, not when it ends: the tab is there
    /// while the command is still going, and fills as the answer arrives. The
    /// buffer is composed, like a hover or an install report — no file under
    /// it, read-only, so it is never dirty, closing it asks nothing and the
    /// session does not try to bring it back. Everything else about it is an
    /// ordinary document: it highlights, scrolls, searches and selects through
    /// exactly the same code, and a patch only has to say which
    /// `.sublime-syntax` to colour it with.
    fn git_buffer(
        &mut self,
        run: &crate::git::Run,
        doc: Option<DocId>,
        w: &Workers,
    ) -> DocId {
        let header = format!("{}\n\n", run.command_line());
        let existing = doc
            .filter(|id| self.docs.contains_key(*id))
            .or_else(|| self.git_doc_showing(run));
        let id = match existing {
            Some(id) => {
                if let Some(document) = self.docs.get_mut(id) {
                    document.text = Rope::from_str(&header);
                    document.version += 1;
                    // The history described the last answer, which is not this
                    // one — and this buffer has none to keep anyway.
                    document.history.forget();
                    document.history.mark_saved();
                    document.replaced = true;
                    document.dirty_from = 0;
                    // The colours describe the answer as it was a moment ago,
                    // and a re-run is usually a few lines different from that:
                    // keeping them means the lines that did not change are
                    // already right when the frame lands, instead of the tab
                    // going white and coming back coloured.
                    document.highlights.stale();
                    document.label = Some(run.title.clone());
                    document.syntax_choice = run.syntax.map(std::sync::Arc::from);
                    document.git = Some(Box::new(run.clone()));
                }
                // Where you were reading, as far as the new answer reaches: a
                // re-run of `status` after a commit should not throw the view
                // back to the top of a long diff. The scroll is in lines, so
                // it survives the buffer being emptied and refilled.
                for view in self.views.values_mut().filter(|v| v.doc == id) {
                    view.clamp(0);
                }
                self.focus_doc(id);
                id
            }
            None => {
                let mut document = Document::composed(
                    run.title.clone(),
                    Rope::from_str(&header),
                    Language::PlainText,
                    Vec::new(),
                );
                // A patch is a patch wherever it came from. Named rather than
                // guessed at: there is no file name here for the colourer to
                // read it off.
                document.syntax_choice = run.syntax.map(std::sync::Arc::from);
                // Which run made this, for two reasons: so asking the same
                // question again lands back here rather than in a third tab,
                // and so reload can ask it again. Only a run that *reads* is
                // re-run — see `reload_tab` — so what a keystroke can repeat
                // is never a commit.
                document.git = Some(Box::new(run.clone()));
                let id = self.docs.insert(document);
                self.open_doc_tab(id);
                id
            }
        };
        self.request_highlight(id, w);
        id
    }

    /// Bring the tab showing a document to the front, in whichever window has
    /// it: the answer to a question asked here may be showing over there.
    fn focus_doc(&mut self, doc: DocId) {
        let found = self.windows.iter().find_map(|win| {
            win.tabs
                .iter()
                .position(|tab| self.views.get(&tab.id).is_some_and(|v| v.doc == doc))
                .map(|index| (win.id, index))
        });
        if let Some((window, index)) = found {
            self.window = window;
            self.win_mut().active_tab = Some(index);
        }
    }

    /// The branches a repository turned out to have: the list the operation
    /// waiting on one of them is picked out of.
    fn git_branches_listed(
        &mut self,
        req: u64,
        branches: Vec<String>,
        ok: bool,
        detail: &str,
    ) {
        let Some(GitJob::Branches { op, paths, window }) = self.git_jobs.remove(&req) else {
            return;
        };
        if self.win_by(window).is_some() {
            self.window = window;
        }
        if !ok {
            // One line: git's answer to "what branches are there" fails in a
            // sentence — no repository, no HEAD — and there is no tab to open
            // because nothing was being read.
            let said: String = detail.split_whitespace().collect::<Vec<_>>().join(" ");
            self.set_status(match said.is_empty() {
                true => "git could not list the branches".into(),
                false => said,
            });
            return;
        }
        if branches.is_empty() {
            self.set_status("no branches yet: nothing has been committed");
            return;
        }
        self.win_mut().palette = Some(palette::Palette::git_branches(op, paths, &branches));
    }

    /// A view onto a document, wearing the preferences a new view starts with.
    ///
    /// The only place a view is built, so "settings.json says what a new view
    /// looks like, and after that the view answers for itself" is one fact in
    /// one function rather than a rule every call site has to remember.
    fn new_view(&self, doc: DocId) -> EditorView {
        let mut view = EditorView::new(doc);
        view.word_wrap = self.settings().word_wrap;
        view.minimap = self.settings().minimap;
        view.current_line = self.settings().current_line;
        view
    }

    fn open_doc_tab(&mut self, doc: DocId) {
        let id = self.next_tab();
        let mut view = self.new_view(doc);
        // A tab coming back — from the session, or from "reopen closed tab" —
        // is put back where it was looking. Taken, not read: the next tab onto
        // the same file is a new view and starts where a new view starts.
        if let Some(path) = self.docs.get(doc).and_then(|d| d.path.clone()) {
            // A second tab onto a file that is already open is a second view,
            // and a second view starts where a new view starts: the remembered
            // place is where *this file* was left, and it has not been left —
            // it is on screen. Only the tab that brings a file back consults
            // it, and the session's own answer beats it either way.
            let remembered = (!self.views.values().any(|v| v.doc == doc))
                .then(|| self.places.get(&path).cloned())
                .flatten();
            if let Some(session) = self.reopening.remove(&path).or(remembered) {
                let tab_width = self.settings().tab_width;
                if let Some(document) = self.docs.get(doc) {
                    view.restore(&session, document, tab_width);
                }
            }
        }
        self.views.insert(id, view);
        // Beside what it came from, not at the far end of the strip: a file
        // opened while reading another one belongs next to it, and a tab that
        // appears past the edge of a full bar is a tab nobody saw open.
        // A restored session still lands in order — each tab arrives active,
        // so the next one goes after it.
        let at = match self.win().active_tab {
            Some(index) => (index + 1).min(self.win().tabs.len()),
            None => self.win().tabs.len(),
        };
        self.win_mut().tabs.insert(
            at,
            Tab {
                id,
                content: Box::new(EditorTab::new(doc)),
            },
        );
        self.win_mut().active_tab = Some(at);
    }

    /// Move a tab into a window of its own.
    ///
    /// The view is not rebuilt, it is carried: `views` is one map for the whole
    /// program, so the entry the tab points at is already where the new window
    /// will look for it, and the carets, selection and scroll come along
    /// without anyone copying them. Nothing is read from disk, and the document
    /// is the same rope it always was.
    fn tab_to_new_window(&mut self, index: usize, w: &Workers) {
        if index >= self.win().tabs.len() {
            return;
        }
        // What the tab opened hangs off a view in *this* window's chain, and
        // the view is leaving. Take it down rather than strand it.
        let id = self.win().tabs[index].id;
        self.apply(Action::ClosePopupsOf { view: id }, w);

        let tab = self.win_mut().tabs.remove(index);
        let active = self.win().active_tab;
        let left = self.win().tabs.len();
        self.win_mut().active_tab = match active {
            Some(at) if at > index => Some(at - 1),
            Some(at) if at == index => (left > 0).then(|| at.min(left - 1)),
            other => other,
        };

        let to = self.open_window();
        self.window = to;
        self.win_mut().tabs.push(tab);
        self.win_mut().active_tab = Some(0);
    }

    /// Has this window's active tab anywhere to go if it is let go of outside?
    ///
    /// The only tab of the only window has not: wherever it lands it would be
    /// the only tab of the only window again. Asked by `DropTab`, which refuses
    /// the drop, and by the tab bar, which says so with the cursor while the
    /// tab is still in the air — the two must not disagree, or the pointer
    /// would promise something the drop then does not do.
    pub fn tab_can_leave(&self) -> bool {
        self.win().tabs.len() > 1 || self.windows.len() > 1
    }

    /// Is a tab being carried right now, and towards this window?
    ///
    /// `mine` is the asking window's own rectangle on the desktop, as the
    /// display server last gave it — `None` where that cannot be known, which
    /// is the Wayland case `Carried` describes: then no window can be picked
    /// out and every window but the one it came from says it will take it.
    pub fn carrying_here(&self, mine: Option<egui::Rect>) -> bool {
        let Some(carried) = self.carrying else {
            return false;
        };
        if carried.from == self.win().id {
            return false;
        }
        match (carried.at, mine) {
            (Some(at), Some(mine)) => mine.contains(at),
            _ => true,
        }
    }

    /// A tab in the air, if there is one. The frame loop asks, because a window
    /// that is not being drawn cannot light up.
    pub fn carrying(&self) -> Option<Carried> {
        self.carrying
    }

    /// Is a drop still looking for the window it was let go over? The
    /// frame loop asks, because only it can keep the windows repainting while
    /// the answer is on its way.
    pub fn dropped_waiting(&self) -> bool {
        self.pending_drop.is_some()
    }

    /// Has it waited long enough to conclude that it was dropped on nothing?
    pub fn dropped_gave_up(&self) -> bool {
        self.pending_drop
            .as_ref()
            .is_some_and(|drop| drop.at.elapsed() > DROP_WAIT)
    }

    /// Move a tab into another window that already exists.
    ///
    /// The view is carried, not rebuilt — `views` is one map for the whole
    /// program, so the carets, the selection and the scroll arrive with it and
    /// nothing is read from disk. The same thing `tab_to_new_window` does, with
    /// the window already there.
    /// Rows out of a file tree, let go of over another window.
    ///
    /// Each path means there what it already means anywhere: a folder joins
    /// that window's sidebar as a root of its own, and a file is opened in it.
    /// Nothing is moved on disk and nothing leaves the window they came from —
    /// dragging a file somewhere is asking to *see* it there, and a tree that
    /// emptied itself as rows were dragged out of it would be a file manager
    /// moving files, which this is not.
    ///
    /// The window is named first because both of those act on "this window":
    /// `add_tree_root` on its sidebar, and `open_path` on the window recorded
    /// against the claim, which is answered later.
    fn take_paths(&mut self, paths: Vec<PathBuf>, to: WindowId, w: &Workers) {
        if self.win_by(to).is_none() {
            return;
        }
        self.window = to;
        for path in paths {
            // The metadata call the desktop's own drop makes, on a path the
            // user is pointing at — never a walk.
            match path.is_dir() {
                true => self.apply(Action::AddTreeRoot(path), w),
                false => self.apply(Action::OpenPath(path), w),
            }
        }
        // It was dropped there on purpose: that is the window to be looking at.
        self.window = to;
        self.should_raise = Some(to);
    }

    fn move_view_to_window(&mut self, view: TabId, to: WindowId, w: &Workers) {
        let Some((from, index)) = self.locate_view(view) else {
            return;
        };
        if from == to || self.win_by(to).is_none() {
            return;
        }
        self.window = from;
        // What the tab opened hangs off a view in *this* window's chain, and
        // the view is leaving. Take it down rather than strand it.
        self.apply(Action::ClosePopupsOf { view }, w);
        let tab = self.win_mut().tabs.remove(index);
        let active = self.win().active_tab;
        let left = self.win().tabs.len();
        self.win_mut().active_tab = match active {
            Some(at) if at > index => Some(at - 1),
            Some(at) if at == index => (left > 0).then(|| at.min(left - 1)),
            other => other,
        };
        // A window left with nothing is one more window to close by hand — but
        // the first one is the platform's own, and closing that is closing the
        // editor, which is not what dragging a tab somewhere else meant.
        let empty = left == 0 && self.windows.first().map(|win| win.id) != Some(from);

        self.window = to;
        self.win_mut().tabs.push(tab);
        self.win_mut().active_tab = Some(self.win().tabs.len() - 1);
        if empty {
            self.close_window(from, w);
        }
        // It was dropped there on purpose: that is the window to be looking at.
        self.window = to;
        self.should_raise = Some(to);
    }

    /// A new shell, empty. It shares `docs` and `views` with every other
    /// window, which is the whole reason windows are viewports of one process:
    /// a file shown in two of them is one rope with two sets of carets.
    fn open_window(&mut self) -> WindowId {
        let id = WindowId(self.next_window_id);
        self.next_window_id += 1;
        // A window inherits from the one it was opened from — the shape of
        // the sidebar, the scheme, word wrap, all of it — rather than from the
        // file: a second window onto what you are doing should look like the
        // one you are doing it in. From here it is its own, and changing a
        // preference in one of them says nothing about the other.
        let mut window = Window::new(
            id,
            self.settings().clone(),
            self.theme().clone(),
            self.syntax().clone(),
        );
        // And working in the same project, for the same reason: a second
        // window onto what you are doing is the common case, and it talks to
        // the servers already running rather than starting a second set.
        window.workspace = self.win().workspace.clone();
        // And showing the same folders, opened the same way: a second window
        // onto the project you are in is the common case, and one that came up
        // with an empty sidebar would be a folder to find again. The selection
        // is not carried — what is picked is a gesture, not a place, and the
        // new window has had no gestures. Nothing is read: the listings are
        // shared, so this is two windows over one set of watches.
        window.tree = self.win().tree.clone();
        window.tree.set_selection(Vec::new());
        window.tree.set_anchor(None);
        window.tree.set_cursor(None);
        window.tree.ask_done();
        self.windows.push(window);
        id
    }

    /// Close a window and everything in it. Its documents survive exactly as
    /// long as some other window is still looking at them.
    fn close_window(&mut self, id: WindowId, w: &Workers) {
        // The first window is the one the platform gave us: closing it is
        // closing the editor, and the session remembers every window, so
        // starting again brings them all back.
        if self.windows.len() <= 1 || self.windows.first().map(|win| win.id) == Some(id) {
            self.should_quit = true;
            return;
        }
        let Some(index) = self.windows.iter().position(|win| win.id == id) else {
            return;
        };
        // Through `release_view` so a document is dropped, told to the server
        // and given back to the other windows on exactly the same terms as
        // closing its last tab by hand.
        let views: Vec<TabId> = self.windows[index]
            .tabs
            .iter()
            .map(|t| t.id)
            .chain(self.windows[index].popups.iter().map(|p| p.id))
            .collect();
        // Where each of this window's tabs was looking, before they go: a
        // window closing closes every file in it, and the one route that
        // remembers a file's place — `close_tab` — is not the route taken
        // here. Tabs only: a popup is a view too, and a peek at a file is not
        // where you were in it.
        let remember: Vec<(PathBuf, session::ViewSession)> = self.windows[index]
            .tabs
            .iter()
            .filter_map(|tab| {
                let view = self.views.get(&tab.id)?;
                let doc = self.docs.get(view.doc)?;
                (!doc.read_only)
                    .then(|| doc.path.clone())
                    .flatten()
                    .map(|path| (path, view.session()))
            })
            .collect();
        for (path, view) in remember {
            self.places.record(path, view);
        }
        let closing = self.window;
        self.window = id;
        for view in views {
            self.release_view(view, w);
        }
        self.windows.remove(index);
        // The project this window was working in may be nobody's now: a server
        // rooted where no window is and no open file came from is a subprocess
        // indexing a folder for nothing.
        self.sync_lsp_roots(w);
        self.window = if closing == id {
            self.windows[index.saturating_sub(1)].id
        } else {
            closing
        };
        // A file was open in this window and nowhere else: nobody watches its
        // folder for it any more.
        self.sync_doc_watches(w);
        // And the folders its sidebar was showing are nobody's either. The
        // watch set is the union of every window's, so a window that has gone
        // leaves its folders in it — watched, and letting everything written in
        // them through — until something else happens to redeclare the set.
        self.sync_tree_watches(w);
    }

    // ---- where the caret has been ----------------------------------------

    /// The place the keyboard is. `None` when nothing has it, which is a
    /// window with no tabs in it.
    ///
    /// The primary caret, deliberately: this is what the view follows and what
    /// the status bar reports, and a *place* is one of those — an arrangement
    /// of forty carets is not somewhere you can come back to, it is something
    /// you were doing at a place. The third rule's two uses, exactly.
    fn here(&self) -> Option<Spot> {
        let view = self.focus()?;
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let pos = editor.cursor();
        Some(Spot {
            view,
            doc: editor.doc,
            pos,
            line: doc.line_of(pos),
            version: doc.version,
        })
    }

    /// Whether an entry on the trail names the region the caret is in now.
    ///
    /// One line lookup on one document per call, and it is called against the
    /// head once per action — the pass over the whole trail happens only when
    /// the region changes, which is a jump.
    fn same_region(&self, place: &jumps::Place, now: &Spot, path: Option<&Path>) -> bool {
        match &place.at {
            // The document, not the view: two views of one file are two ways
            // of looking at the same place, and a trail with the place twice
            // on it once per window pane is the repetition this is here to
            // stop.
            jumps::At::Open { view, pos } => {
                self.views.get(view).is_some_and(|v| v.doc == now.doc)
                    && self.docs.get(now.doc).is_some_and(|d| {
                        d.line_of(*pos).abs_diff(now.line) < self.settings().place_lines
                    })
            }
            jumps::At::Closed { path: p, line } => {
                path == Some(p.as_path()) && line.abs_diff(now.line) < self.settings().place_lines
            }
        }
    }

    /// The trail of the window the caret is in, taken out for the length of
    /// one question so the answer may read the documents it is about. A `Vec`
    /// moved twice, and nothing may look at the trail in between.
    fn with_trail<R>(&mut self, f: impl FnOnce(&mut jumps::Trail, &AppState) -> R) -> Option<R> {
        let id = self.window;
        let mut trail = std::mem::take(&mut self.win_by_mut(id)?.jumps);
        let out = f(&mut trail, self);
        if let Some(win) = self.win_by_mut(id) {
            win.jumps = trail;
        }
        Some(out)
    }

    /// The caret is somewhere: tell the trail, and let it decide whether that
    /// somewhere is a place.
    ///
    /// The two facts it cannot work out for itself are worked out here, and
    /// neither needs to know which action ran — a rule that has to be taught
    /// the name of every command is a rule the next command forgets.
    /// *Far* is a line count: a move of more than a screenful in one action is
    /// a goto, a search hit, a click across the file or a tab switch, whatever
    /// spelled it. *Edited* is the document's version moving under us.
    ///
    /// Both rest on one thing: the keyboard only ever moves *inside* an
    /// action, so the pair of readings around one is the whole of what
    /// happened. Move the focus outside `apply` — open a tab straight from a
    /// worker, say — and the action after it reads the same place twice, calls
    /// it a step rather than a jump, and drops the place that was left as
    /// somewhere passed through. Everything that opens a tab goes through an
    /// action already; the two calls that do not (`open_blank` at startup)
    /// happen before there is a place to lose.
    fn note_jump(&mut self, before: Option<Spot>) {
        // A window putting its tabs back is not somebody going anywhere. Each
        // file lands as the active tab so the next one goes after it, so a
        // session of twelve files would otherwise write twelve places nobody
        // visited over the ones the session was keeping — and back would walk
        // the restore instead of the work. `pending_active` is set for exactly
        // as long as a window is coming back.
        if self.win().pending_active.is_some() {
            return;
        }
        let Some(now) = self.here() else { return };
        let same_doc = before.as_ref().is_some_and(|b| b.doc == now.doc);
        // Arriving from another file — or from nothing — is arriving: a place
        // you were taken to deliberately, and the one you came from is on the
        // trail already.
        let far = !same_doc || before.as_ref().is_some_and(|b| b.line.abs_diff(now.line) >= JUMP_LINES);
        let edited = same_doc && before.as_ref().is_some_and(|b| b.version != now.version);
        let path = self.docs.get(now.doc).and_then(|d| d.path.clone());
        let at = jumps::At::Open {
            view: now.view,
            pos: now.pos,
        };
        // The window's, per the eighth rule: how big a place is is a choice
        // about the window you are working in, and the trail is that window's.
        let dwell = std::time::Duration::from_millis(self.settings().place_dwell_ms);
        self.with_trail(|trail, state| {
            trail.note(
                at,
                &|place: &jumps::Place| state.same_region(place, &now, path.as_deref()),
                far,
                edited,
                dwell,
            );
        });
    }

    /// Walk the trail: one list, whichever file the place is in.
    ///
    /// `across` skips the places in the file we are in, which is the other
    /// question worth asking — "the file I was in before this one" — and is
    /// the same list read past a few entries rather than a second list that
    /// could disagree with it.
    fn navigate(&mut self, back: bool, across: bool, edits: bool, w: &Workers) {
        let now = self.here();
        let doc = now.map(|s| s.doc);
        let path = doc.and_then(|doc| self.docs.get(doc)).and_then(|d| d.path.clone());
        let target = self.with_trail(|trail, state| {
            let ours = |place: &jumps::Place| match &place.at {
                jumps::At::Open { view, .. } => state.views.get(view).map(|v| v.doc) == doc,
                jumps::At::Closed { path: p, .. } => Some(p.as_path()) == path.as_deref(),
            };
            // A place in a view this window does not hold is not somewhere it
            // can go: the tab was dragged next door, where going back to it is
            // that window's to do. A file is always reachable — opening one is
            // what `open_path` is for, whether or not anything holds it now.
            let reachable = |place: &jumps::Place| match &place.at {
                jumps::At::Open { view, .. } => state.shows_view(*view),
                jumps::At::Closed { .. } => true,
            };
            match (back, across, edits) {
                (_, _, true) => trail.back_edited(&reachable),
                (true, false, _) => trail.back(&reachable),
                (false, false, _) => trail.forward(&reachable),
                (true, true, _) => trail.back_across(&ours, &reachable),
                (false, true, _) => trail.forward_across(&ours, &reachable),
            }
            .cloned()
        });
        let Some(place) = target.flatten() else {
            self.set_status(match (back, edits) {
                (_, true) => "no earlier edit",
                (true, _) => "no earlier place",
                (false, _) => "no later place",
            });
            return;
        };
        self.go_to_place(&place, w);
    }

    /// Whether this window is showing a view: one of its tabs, or one of the
    /// popups hanging off them.
    fn shows_view(&self, view: TabId) -> bool {
        self.win().tabs.iter().any(|t| t.id == view)
            || self.win().popups.iter().any(|p| p.id == view)
    }

    /// Put the caret in a place off the trail. Whether the place is one this
    /// window can reach was settled by the walk that chose it — an entry it
    /// cannot is dropped there rather than stepped onto.
    fn go_to_place(&mut self, place: &jumps::Place, w: &Workers) {
        // Going anywhere that is not inside the popup takes the popup down.
        // A peek is a look at something without leaving, and this *is*
        // leaving — and while one is up it holds the keyboard, so a caret
        // moved into a tab underneath it would be a caret nobody is typing
        // into: the next thing noted would be the popup's place again, in
        // front of the place we had just walked to, taking the way forward
        // with it.
        // A place inside one of them keeps that one, and takes down whatever
        // was opened *from* it: popups are a chain, the innermost holds the
        // keyboard, and landing in an outer one while an inner one is up is
        // the same caret nobody is typing into.
        let staying = match &place.at {
            jumps::At::Open { view, .. } => self.win().popups.iter().position(|p| p.id == *view),
            jumps::At::Closed { .. } => None,
        };
        let from = staying.map(|index| index + 1).unwrap_or(0);
        if from < self.win().popups.len() {
            self.close_popups_from(from, w);
        }
        match &place.at {
            jumps::At::Open { view, pos } => {
                // It is a *view*, so it may be a popup of this window rather
                // than a tab. Show whatever holds it before moving the caret,
                // or the caret would move somewhere nobody is looking — a
                // popup is on top already, and is now the innermost.
                if let Some(index) = self.win().tabs.iter().position(|t| t.id == *view) {
                    self.win_mut().active_tab = Some(index);
                }
                // The document may have shrunk under a trail that was mapped
                // through every edit; clamping is what keeps "mapped" from
                // meaning "trusted".
                let len = self
                    .views
                    .get(view)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                let Some(editor) = self.views.get_mut(view) else { return };
                // One caret, deliberately, and the third rule's exception
                // argued here: a *place* is somewhere you were, not an
                // arrangement of carets you were in. Keeping the ones that
                // were somewhere else would leave the next edit landing in
                // two places at once — one you went back to and one you did
                // not — and the press after it ambiguous about which of them
                // it is walking from. Every other way of arriving somewhere
                // does the same, for the same reason.
                editor.set_cursor((*pos).min(len), false);
                // Arriving, not walking: the place goes in the middle of the
                // view with what was around it, which is what makes going back
                // feel like returning to the work rather than to a line.
                editor.center_cursor = true;
                self.say_where(place);
            }
            // A file this window no longer holds open is still a place it was
            // working in: the way back to it is the way anything is opened,
            // which reuses the buffer if some other view has it and reads it
            // once if nobody does.
            jumps::At::Closed { path, line } => {
                self.apply(
                    Action::RevealLocation {
                        path: path.clone(),
                        line: *line,
                        col: 0,
                        utf16: false,
                    },
                    w,
                );
                self.say_where(place);
            }
        }
    }

    /// Say where we landed. There is no list of places to look at — this is a
    /// feature used with one hand on a chord — so the status line is where the
    /// trail is legible: the file and the line, and whether it is somewhere
    /// you were working or somewhere you were reading.
    fn say_where(&mut self, place: &jumps::Place) {
        let (name, line) = match &place.at {
            jumps::At::Open { view, pos } => {
                let doc = self.views.get(view).and_then(|v| self.docs.get(v.doc));
                (
                    doc.map(|d| d.title()).unwrap_or_default(),
                    doc.map(|d| d.line_of(*pos)).unwrap_or(0),
                )
            }
            jumps::At::Closed { path, line } => (
                path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                *line,
            ),
        };
        // The word only when it says something: everywhere on the trail was
        // somewhere you were, and which of them you *worked* in is the part
        // worth a word. A note on every one of them is noise on every one.
        let mark = if place.edited { " — edited here" } else { "" };
        self.set_status(format!("{name}:{}{mark}", line + 1));
    }

    /// Go to the next problem in this view's document, wrapping at the end.
    ///
    /// One view, not every view of the document: this is somebody reading their
    /// way through the complaints in the file in front of them, and the other
    /// views of it are other places somebody else is reading. The caret becomes
    /// the only one for the same reason — arriving somewhere is a place, and
    /// keeping the carets that were somewhere else would make the next press
    /// ambiguous about which of them is being cycled.
    ///
    /// A target inside a folded block needs nothing here: a caret that arrives
    /// somewhere hidden opens what hides it (`sync_folds`).
    fn go_to_diagnostic(&mut self, view: TabId, severity: Option<document::Severity>, back: bool) {
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else {
            return;
        };
        let Some(doc) = self.docs.get(doc_id) else { return };
        let at = self.views.get(&view).map(|v| v.cursor()).unwrap_or(0);
        let Some(item) = doc.next_diagnostic(at.min(doc.len_chars()), severity, back) else {
            // Said plainly rather than passed over in silence: the counts on
            // the status line are clickable, and a click that does nothing has
            // to say why.
            let what = severity.map(|s| s.label()).unwrap_or("problem");
            self.set_status(format!("no {what} in this file"));
            return;
        };
        let pos = doc.char_of_lsp(item.line, item.start_u16);
        // The whole complaint, where the eye already is while the caret moves
        // across the file: it is the reason for going there, and the squiggle
        // it lands on only says that something is wrong.
        let message = format!("{}: {}", item.line + 1, item.message);
        if let Some(v) = self.views.get_mut(&view) {
            v.set_cursor(pos, false);
            // Arriving, not walking — the same as a definition or a symbol out
            // of a list, so the problem is read with the code around it.
            v.center_cursor = true;
        }
        self.set_status(message);
    }

    /// Apply a jump once the target file actually has a tab.
    fn resolve_pending_goto(&mut self) {
        let Some((path, line, col, utf16)) = self.pending_goto.clone() else {
            return;
        };
        let Some(doc_id) = self.doc_by_path(&path) else { return };
        let Some(index) = self.tab_of_doc(doc_id) else { return };
        self.win_mut().active_tab = Some(index);
        let Some(tab) = self.win().tabs.get(index).map(|t| t.id) else { return };
        let pos = self.docs.get(doc_id).map(|d| {
            if utf16 {
                d.char_of_lsp(line, col)
            } else {
                let (start, end) = d.line_range(line.min(d.len_lines().saturating_sub(1)));
                (start + col).min(end)
            }
        });
        if let (Some(pos), Some(view)) = (pos, self.views.get_mut(&tab)) {
            view.set_cursor(pos, false);
            // Arriving, not walking: a definition, a diagnostic, a symbol out
            // of a list. The line goes in the middle of the view with what is
            // around it on screen, rather than one row inside whichever edge it
            // happened to come in through.
            view.center_cursor = true;
        }
        self.pending_goto = None;
    }

    /// Everything the carets are standing on, handed to the worker that can
    /// say what it is.
    ///
    /// One name per caret, from the line that caret is in — so this is bounded
    /// by the carets and the length of their lines, never by the document. A
    /// selection is taken as written, because somebody who selected a path
    /// means that path and nothing around it; without one the run of
    /// path-shaped characters around the caret is read. A web address goes
    /// straight to the desktop: it is not a file and there is nothing to look
    /// for.
    fn open_under_cursors(&mut self, view: TabId, w: &Workers) {
        use crate::state::paths;

        let Some(doc) = self.doc_of(view) else { return };
        let Some(v) = self.views.get(&view) else { return };
        let len = doc.len_chars();
        let mut specs: Vec<paths::Spec> = Vec::new();
        let mut urls: Vec<String> = Vec::new();
        for caret in v.carets() {
            let (from, to) = caret.range();
            let (from, to) = (from.min(len), to.min(len));
            let spec = if to > from {
                paths::spec_at(&doc.text.slice(from..to).to_string(), 0)
            } else {
                let line = doc.text.char_to_line(from);
                // The line without its terminator, and where the caret is in
                // it: one line of text, whatever the document's length.
                let (start, end) = doc.line_range(line);
                paths::spec_at(
                    &doc.text.slice(start..end).to_string(),
                    from.saturating_sub(start),
                )
            };
            let Some(spec) = spec else { continue };
            if paths::is_url(&spec.text) {
                if !urls.contains(&spec.text) {
                    urls.push(spec.text);
                }
            } else if !specs.contains(&spec) {
                specs.push(spec);
            }
        }
        for url in urls {
            crate::workers::os::open_url(&w.actions, url);
        }
        // In a patch, every caret is somewhere in somebody's file, whatever the
        // text under it looks like.
        let places: Vec<Action> = v
            .carets()
            .iter()
            .filter_map(|caret| self.git_place_at(view, caret.cursor))
            .collect();
        if !places.is_empty() {
            for place in places {
                self.apply(place, w);
            }
            return;
        }
        if specs.is_empty() {
            self.set_status("nothing under the cursor to open");
            return;
        }
        for spec in specs.iter_mut() {
            self.git_plain_spec(view, spec);
        }
        let bases = self.link_bases(view);
        w.fs.resolve(specs, bases, self.import_extensions(view));
    }

    /// Where a relative name could be, best first: beside the file it was
    /// written in, then each root the sidebar shows, then the workspace. A list
    /// of folders the user opened — never a walk of any of them.
    fn link_bases(&self, view: TabId) -> Vec<PathBuf> {
        let mut bases: Vec<PathBuf> = Vec::new();
        let mut base = |path: Option<PathBuf>| {
            if let Some(path) = path {
                if !bases.contains(&path) {
                    bases.push(path);
                }
            }
        };
        base(
            self.doc_of(view)
                .and_then(|d| d.path.as_deref())
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf()),
        );
        // Git output has no file of its own, but everything written in it is
        // relative to the repository the command ran in: `status` lists
        // `src/state/mod.rs`, a patch says `b/src/state/mod.rs`. So the
        // repository is where its names are looked for, and a name in a status
        // or a log is a file you can open by pointing at it.
        base(
            self.doc_of(view)
                .and_then(|d| d.git.as_deref())
                .map(|run| run.root.clone()),
        );
        for root in self.tree().roots.clone() {
            base(Some(root));
        }
        base(self.win().workspace.clone());
        base(std::env::current_dir().ok());
        bases
    }

    /// Follow the link written across one character: a URL goes to the
    /// desktop, and a name goes to the worker to be found. What ctrl-clicking
    /// one does, and it is the same journey `alt+d` takes — the answer comes
    /// back as [`Action::PathsResolved`] and opens a tab, a folder in the tree
    /// or the file's own application.
    fn open_link_at(&mut self, view: TabId, at: usize, w: &Workers) {
        // A patch answers for itself: the hunk says which file and the header
        // says which line, and neither is written in the text under the
        // pointer.
        if let Some(place) = self.git_place_at(view, at) {
            self.apply(place, w);
            return;
        }
        let Some(doc) = self.doc_of(view) else { return };
        match doc.link_at(at) {
            Some((_, _, crate::state::document::LinkTarget::Url(url))) => {
                crate::workers::os::open_url(&w.actions, url)
            }
            Some((_, _, crate::state::document::LinkTarget::Path(mut spec))) => {
                self.git_plain_spec(view, &mut spec);
                let bases = self.link_bases(view);
                w.fs.resolve(vec![spec], bases, self.import_extensions(view));
            }
            None => self.set_status("nothing under the pointer to open"),
        }
    }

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

    fn open_path(&mut self, path: PathBuf, w: &Workers) {
        let path = path.canonicalize().unwrap_or(path);
        if path.is_dir() {
            // Cheap metadata call on a path the user just clicked; not a walk.
            self.apply(Action::SetWorkspace(path), w);
            return;
        }
        if let Some(doc) = self.doc_by_path(&path) {
            if let Some(index) = self.tab_of_doc(doc) {
                self.win_mut().active_tab = Some(index);
                return;
            }
            // The document is here — a peek holds it, say — so the tab is a
            // second view onto the one rope, never a second read of the file.
            self.open_doc_tab(doc);
            return;
        }
        // Not ours yet, and it may be another window's. Ask before reading:
        // the answer decides whether this window opens the file or that one
        // brings it forward.
        let window = self.window;
        let waiting = self.opening.entry(path.clone()).or_default();
        let first = waiting.is_empty();
        if !waiting.contains(&window) {
            waiting.push(window);
        }
        if first {
            w.ipc.claim(path);
        }
    }

    /// Where a view is: the window holding it, and its place in that window's
    /// strip. Both are needed and both move, so an answer that arrives from a
    /// dialog thread looks them up again rather than trusting the index it was
    /// asked with. Bounded by the tabs on screen, like everything else here.
    fn locate_view(&self, view: TabId) -> Option<(WindowId, usize)> {
        self.windows.iter().find_map(|win| {
            win.tabs
                .iter()
                .position(|t| t.id == view)
                .map(|index| (win.id, index))
        })
    }

    /// True when closing this view is how the work in it would be lost: the
    /// document has changes, and this is the only view holding them. A second
    /// tab or another window's view onto the same rope keeps them, so closing
    /// one of those asks nothing.
    fn would_lose_work(&self, view: TabId) -> bool {
        let Some(this) = self.views.get(&view) else {
            return false;
        };
        let Some(doc) = self.docs.get(this.doc) else {
            return false;
        };
        // A commit message is abandoned by closing its tab — that is what the
        // instructions in it say, and asking to save it would be offering to
        // put it somewhere there is nowhere to put.
        if doc.commit.is_some() {
            return false;
        }
        if !doc.is_dirty() || doc.read_only {
            return false;
        }
        // Nothing in it is nothing to lose. A buffer with no text is the state
        // a new tab is born in, and being asked whether to write an empty file
        // to disk on the way out is a question with no good answer — saving it
        // produces a file nobody wants and cancelling leaves a tab that cannot
        // be closed. It can still be saved, by asking for it: Save writes
        // whatever the buffer says, empty included.
        if doc.text.len_chars() == 0 {
            return false;
        }
        !self
            .views
            .iter()
            .any(|(id, other)| *id != view && other.doc == this.doc)
    }

    /// Close a tab, asking first when that would throw work away.
    ///
    /// The question is a modal over this window — raised synchronously, and
    /// answered as an action like every other reply. Nothing is closed while
    /// it is up: the tab the user is being asked about stays exactly as it
    /// was, and a cancelled question leaves no trace.
    fn close_tab_asking(&mut self, index: usize, w: &Workers) {
        let Some(view) = self.win().tabs.get(index).map(|t| t.id) else {
            return;
        };
        if !self.would_lose_work(view) {
            self.close_last_tab(index, w);
            return;
        }
        let name = self
            .doc_of(view)
            .map(|d| d.title())
            .unwrap_or_else(|| "this file".into());
        self.ask(dialog::Dialog {
            title: "Unsaved changes".into(),
            message: format!("Save changes to {name} before closing?"),
            buttons: vec![
                dialog::Button::new("Save", Action::SaveAndCloseView(view)),
                dialog::Button::new("Don't Save", Action::CloseView(view)),
                dialog::Button::cancel("Cancel"),
            ],
            default: 0,
            cancel: 2,
        });
    }

    /// Put a question up over the window the user is in. The one way a dialog
    /// is raised, so "modal, and in the window that asked" is one fact rather
    /// than a habit every call site has to keep.
    fn ask(&mut self, dialog: dialog::Dialog) {
        self.win_mut().dialog = Some(dialog);
    }

    /// Close one tab — and the window with it, when it was the last one.
    ///
    /// A window with no tabs in it is a tab bar and a sidebar showing nothing,
    /// which is not a thing anybody asked to be left with: closing what you
    /// were looking at, and finding the shell it was in still there, is one
    /// more window to close by hand. The last window going is the editor going,
    /// exactly as its close button already means.
    ///
    /// Only the gestures that close *one* tab go through here. "Close all
    /// tabs" empties the window on purpose and keeps it.
    fn close_last_tab(&mut self, index: usize, w: &Workers) {
        self.close_tab(index, w);
        if self.win().tabs.is_empty() {
            let id = self.win().id;
            self.close_window(id, w);
        }
    }

    fn close_tab(&mut self, index: usize, w: &Workers) {
        if index >= self.win().tabs.len() {
            return;
        }
        // A popup hangs off a view; the view is going, so it goes too.
        if let Some(popup) = self.win()
            .tabs
            .get(index)
            .and_then(|t| self.win().popups.iter().position(|p| p.origin == t.id))
        {
            self.close_popups_from(popup, w);
        }
        let tab = self.win_mut().tabs.remove(index);
        let closing = self.views.remove(&tab.id);
        let doc = closing.as_ref().map(|v| v.doc);
        let view = closing.map(|v| v.session()).unwrap_or_default();
        // Before the document goes: while the rope is still here to say which
        // line a place is on.
        if let Some(doc) = doc {
            self.settle_trails(tab.id, doc);
        }

        // Remembered so `undo_close_tab` has something to reopen. Bounded, and
        // only files: an untitled buffer has nothing to reopen from.
        //
        // And remembered *twice*: `undo_close_tab` wants the last few tabs,
        // and `places` wants this file's last look for as long as it can hold
        // it, so that opening it again next week — by any route, from the tree
        // or the palette or the command line — lands where this tab was.
        // Composed text a server sent has no file to come back to.
        let composed = doc.and_then(|d| self.docs.get(d)).is_some_and(|d| d.read_only);
        // Git output is the exception to "only files": it has no path, but it
        // has the command that printed it, which is what the session file
        // keeps for an open one and is enough to bring the tab back. Only the
        // ones that read — re-running a write to undo a close is the last
        // thing anybody wants. `places` has nothing to say about it: there is
        // no file to come back to next week.
        let git = doc
            .and_then(|d| self.docs.get(d))
            .and_then(|d| d.git.as_deref())
            .filter(|run| run.tab && run.op.reads())
            .map(|run| session::GitSession {
                op: run.op.name().to_string(),
                root: run.root.clone(),
                rel: run.rel.clone(),
            });
        if let Some(git) = git {
            let closed = &mut self.win_mut().closed;
            closed.retain(|c| c.git.as_ref() != Some(&git));
            closed.push(session::ClosedSession {
                path: None,
                git: Some(git),
                view,
            });
            if closed.len() > session::MAX_CLOSED {
                closed.remove(0);
            }
        } else if let Some(path) = doc
            .and_then(|d| self.docs.get(d))
            .and_then(|d| d.path.clone())
            .filter(|_| !composed)
        {
            self.places.record(path.clone(), view.clone());
            let closed = &mut self.win_mut().closed;
            closed.retain(|c| c.path.as_deref() != Some(path.as_path()));
            closed.push(session::ClosedSession {
                path: Some(path),
                git: None,
                view,
            });
            if closed.len() > session::MAX_CLOSED {
                closed.remove(0);
            }
        }

        if let Some(doc) = doc {
            // Drop the document only when no other tab still views it.
            let still_used = self.views.values().any(|v| v.doc == doc);
            if !still_used {
                if let Some(document) = self.docs.remove(doc) {
                    // What was done in it is not over because the tab is: the
                    // file opened again gets its history back.
                    self.keep_history(&document);
                    if let Some(path) = document.path.clone() {
                        // Nobody here holds it any more, so the next window
                        // that wants it should get it rather than be sent here.
                        w.ipc.retract(path.clone());
                        // No buffer to disagree with the disk any more.
                        self.conflicts.remove(&path);
                        if document.lsp_open {
                            w.lsp.did_close(path, document.language, document.lsp_root.clone());
                        }
                    }
                }
                w.highlight.drop_doc(doc);
                w.prose.drop_doc(doc);
            }
        }

        self.win_mut().active_tab = if self.win().tabs.is_empty() {
            None
        } else {
            Some(index.min(self.win().tabs.len() - 1))
        };
        // The last tab in a folder closing is one watch nobody wants any more.
        self.sync_doc_watches(w);
    }

    fn save_active(&mut self, w: &Workers, force_dialog: bool) {
        let Some(index) = self.win().active_tab else { return };
        self.save_tab(index, w, force_dialog);
    }

    fn save_tab(&mut self, index: usize, w: &Workers, force_dialog: bool) {
        let Some(tab) = self.win().tabs.get(index).map(|t| t.id) else {
            return;
        };
        let Some(view) = self.views.get(&tab) else { return };
        let doc_id = view.doc;
        let Some(doc) = self.docs.get(doc_id) else { return };

        // A commit message is saved by committing it: there is no file under
        // it, and asking where to put it would be the wrong question.
        if doc.commit.is_some() {
            self.git_commit_buffer(doc_id, w);
            return;
        }

        let path = doc.path.clone();
        if force_dialog || path.is_none() {
            self.save_as_dialog(w, doc_id, Vec::new());
            return;
        }

        let path = path.expect("checked above");
        if self.settings().trim_trailing_whitespace_on_save {
            self.trim_trailing(tab, doc_id, w);
        }
        let Some(doc) = self.docs.get(doc_id) else { return };
        // `saving` is what says the write is in flight; the reply says what
        // the file holds when it lands. Between the two, a notification about
        // this path is about a file we are in the middle of writing.
        let state = doc.history.state();
        self.saving.insert(path.clone(), state);
        w.fs.write_file(path, doc.text.clone());
        // And the run of typing ends here, whatever the clock says. A save
        // names a state — this one — and the next character would otherwise
        // join the transaction that state is the end of, mint it a new name,
        // and leave the text that was written unreachable: undo would step
        // straight past it to before the run began. Saving is as deliberate as
        // a pause, and it is the state the user is most likely to want back.
        if let Some(doc) = self.docs.get_mut(doc_id) {
            doc.history.end_run();
        }
    }

    /// Take the trailing whitespace off the lines that have been edited, as one
    /// undoable transaction, on the way to disk.
    ///
    /// Bounded by what has been typed, not by what the file holds: `touched`
    /// carries the lines that have been edited since the buffer last matched
    /// the disk, and only those are read. A file just opened is `All` — the
    /// spaces already in it are the ones this was turned on to remove — and
    /// after that a save costs the lines somebody actually wrote in.
    ///
    /// A line a caret is sitting at the end of is left alone. Indenting a blank
    /// line and then saving would otherwise delete the indent out from under
    /// the caret, which is the editor undoing the thing you just did.
    fn trim_trailing(&mut self, tab: TabId, doc_id: DocId, w: &Workers) {
        let carets: Vec<usize> = self
            .views
            .values()
            .filter(|v| v.doc == doc_id)
            .flat_map(|v| v.carets().iter().map(|c| c.cursor))
            .collect();
        let before: Vec<Caret> = self
            .views
            .get(&tab)
            .map(|v| v.carets().to_vec())
            .unwrap_or_default();

        let Some(doc) = self.docs.get(doc_id) else { return };
        if doc.read_only {
            return;
        }
        let text = &doc.text;
        let last = text.len_lines();
        let lines: Vec<usize> = match &doc.touched {
            document::Touched::All => (0..last).collect(),
            document::Touched::Lines(lines) => {
                lines.iter().copied().filter(|l| *l < last).collect()
            }
        };

        // Built against the text as it stands, then applied back to front, so
        // that every `start` is still true when its splice runs.
        let mut edits: Vec<Edit> = Vec::new();
        for line in lines {
            let start = text.line_to_char(line);
            let end = start + text.line(line).len_chars();
            // The terminator is not trailing whitespace: taking it would join
            // this line to the next one.
            let end = {
                let mut end = end;
                while end > start {
                    match text.char(end - 1) {
                        '\n' | '\r' => end -= 1,
                        _ => break,
                    }
                }
                end
            };
            let mut from = end;
            while from > start {
                match text.char(from - 1) {
                    ' ' | '\t' => from -= 1,
                    _ => break,
                }
            }
            if from == end {
                continue;
            }
            // Somebody is typing here.
            if carets.iter().any(|c| *c > from && *c <= end) {
                continue;
            }
            edits.push(Edit {
                start: from,
                removed: text.slice(from..end).to_string(),
                inserted: String::new(),
            });
        }
        if edits.is_empty() {
            return;
        }
        edits.reverse();

        let Some(doc) = self.docs.get_mut(doc_id) else { return };
        for edit in &edits {
            doc.apply_edit(edit);
        }
        let after: Vec<Caret> = before
            .iter()
            .map(|caret| Caret {
                anchor: document::map_position(caret.anchor, &edits),
                cursor: document::map_position(caret.cursor, &edits),
                ..*caret
            })
            .collect();
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(after.clone());
        }
        self.follow_edits(tab, doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(tab, before, after), edits),
            history::Grouping::Alone,
        );
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
    }

    /// Ask where a document goes and write it there, off this thread, then
    /// hand back `then` — what the answer to a question was waiting on, a tab
    /// closing after being saved in particular. A cancelled dialog produces
    /// nothing at all, which cancels whatever was waiting with it.
    fn save_as_dialog(&self, w: &Workers, doc: DocId, then: Vec<Action>) {
        let Some(document) = self.docs.get(doc) else { return };
        let tx = w.actions.clone();
        let text = document.text.clone();
        let start = self.cwd();
        let suggested = document.title();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_file_name(suggested);
            if let Some(dir) = start {
                dialog = dialog.set_directory(dir);
            }
            let Some(path) = dialog.save_file() else { return };
            let text = text.to_string();
            let disk = Some(crate::workers::fs::mark(&text));
            if let Err(e) = std::fs::write(&path, text) {
                let error = format!("save {}: {e}", path.display());
                let _ = tx.send(Action::SaveFailed { path, error });
                return;
            }
            // The buffer *becomes* the file at the new path — it is not opened
            // a second time there. Sending `OpenPath` used to read what had
            // just been written into a second document with a second undo
            // history, leaving the original tab still pointing at the old name
            // and two ropes for one file: exactly the state the editor exists
            // to make impossible.
            let _ = tx.send(Action::SavedAs { doc, path, disk });
            for action in then {
                let _ = tx.send(action);
            }
        });
    }

    /// Ask the colourer for the window this document is showing, or mark for
    /// redispatch if a pass is already running. At most one job per document
    /// is ever in flight, so a slow pass can never build a backlog.
    fn request_highlight(&mut self, doc: DocId, w: &Workers) {
        // Resolved here rather than on the worker, because both halves of it
        // live here: what somebody said about this one file beats what they
        // said about its extension, and the worker only obeys the answer.
        let chosen = self.syntax_choice_for(doc);
        let enabled = self.language_tool.enabled;
        let prose_scopes = self.language_tool.scopes.clone();
        let skip_scopes = self.language_tool.skip_scopes.clone();
        // A document is one rope in as many windows as have it open, and the
        // map is the document's — so the swatches are looked for when *any*
        // window is showing them, and each window paints its own answer. The
        // selector itself is the file's rather than this window's: it says
        // what a colour is in a language, which is not a thing two windows can
        // hold different opinions about (see `Settings::color_scopes`).
        let colors = self.windows.iter().any(|w| w.settings.color_preview);
        let color_scopes = match colors {
            true => self.defaults.color_scopes.clone(),
            false => String::new(),
        };
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        if document.highlights.inflight {
            document.highlights.dirty = true;
            return;
        }
        document.highlights.inflight = true;
        let dirty_from = std::mem::replace(&mut document.dirty_from, usize::MAX);
        w.highlight.request(HighlightRequest {
            doc,
            version: document.version,
            language: document.language,
            path: document.path.clone(),
            syntax_choice: chosen,
            text: document.text.clone(),
            dirty_from,
            window: document.highlight_window,
            segments: document.segments.clone(),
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
            color_scopes,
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
            || was.skip_scopes != now.skip_scopes;
        // Bounded by what is open, which is bounded by the tabs there are.
        let mut needs_colour: Vec<DocId> = Vec::new();
        for (id, doc) in self.docs.iter_mut() {
            let silenced = !now.enabled
                || recolour
                || doc.path.as_deref().is_some_and(|p| now.skips_file(p));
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
                                && !now.disabled_rules.iter().any(|r| *r == c.rule)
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
                doc.dirty_from = doc.dirty_from.min(doc.highlight_window.0);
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
        // A file the user has switched off. Nothing is sent, and whatever the
        // last check left behind goes with it — a squiggle from before the
        // switch is exactly the stale answer this editor does not keep.
        if document.path.as_deref().is_some_and(|p| config.skips_file(p)) {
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
    fn scrolled(&mut self, tab: TabId, moved: bool) {
        if moved {
            self.close_report_of(tab);
        }
    }

    /// Put away the report, if the one on screen is about this view. Called
    /// wherever the text under it moves.
    fn close_report_of(&mut self, tab: TabId) {
        for window in self.windows.iter_mut() {
            if window.report.is_some_and(|r| r.view == tab) {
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
    fn highlight_window(&mut self, doc: DocId, first: usize, last: usize, w: &Workers) {
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        document.highlight_window = (first, last);
        self.request_highlight(doc, w);
    }

    /// Which project a file belongs to, and so which server it talks to: the
    /// innermost workspace any window is rooted at that holds it, else the
    /// project of the window in front. `None` is a file under nobody's root,
    /// which gets a rootless server of its own rather than being forced into
    /// whichever project happened to be open.
    ///
    /// Bounded by the number of windows, which is what a person opened by hand.
    pub fn root_for(&self, path: &Path) -> Option<PathBuf> {
        self.workspace_containing(path)
            .or_else(|| self.win().workspace.clone())
    }

    /// The project a path is actually *inside*, deepest one wins — and nothing
    /// when it is inside none of them.
    ///
    /// The difference from [`root_for`] is the guess: a file under no
    /// workspace at all is put in the window's project by `root_for`, which is
    /// the right answer when a file is being opened *in* that window and the
    /// wrong one every time afterwards. Which window is focused is not a fact
    /// about a file, so anything re-deciding where a file already lives asks
    /// this instead.
    ///
    /// [`root_for`]: Self::root_for
    pub fn workspace_containing(&self, path: &Path) -> Option<PathBuf> {
        self.windows
            .iter()
            .filter_map(|win| win.workspace.as_ref())
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .cloned()
    }

    /// Every root still worth a server: what the windows are working in, and
    /// what the open documents were announced under — a file can outlive the
    /// window whose project it was found in, and it must keep the server it
    /// has been talking to.
    fn sync_lsp_roots(&self, w: &Workers) {
        let mut roots: Vec<Option<PathBuf>> = self
            .windows
            .iter()
            .map(|win| win.workspace.clone())
            .chain(
                self.docs
                    .values()
                    .filter(|doc| doc.lsp_open)
                    .map(|doc| doc.lsp_root.clone()),
            )
            .collect();
        roots.sort();
        roots.dedup();
        w.lsp.roots(roots);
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
                let root = self.workspace_containing(&path)?;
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
            self.notify_lsp_open(id, w);
        }
        self.sync_lsp_roots(w);
    }

    fn notify_lsp_open(&mut self, doc: DocId, w: &Workers) {
        let Some(document) = self.docs.get(doc) else {
            return;
        };
        let (Some(path), false) = (document.path.clone(), document.lsp_open) else {
            return;
        };
        // Decided here and kept: every later message about this document goes
        // to the server it was announced to, so a `didChange` can never arrive
        // at a server that never heard of the file.
        let root = self.root_for(&path);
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

    /// Ask a server about a view's caret.
    ///
    /// One caret, deliberately, and it is the primary one: a query is about a
    /// single position and its answer is a single window pointing at a single
    /// place. Running it at every caret would open a popup per caret on top of
    /// each other, which is not a more multi-caret feature, only an unusable
    /// one. `primary()` is defined as what the view follows and what gets
    /// reported, and that is exactly what this is.
    ///
    /// The document queried about is not always the one under the pointer:
    /// see [`linked_place`], which is what makes a word inside an answer
    /// something that can be asked about in its turn.
    fn lsp_query(
        &mut self,
        view: TabId,
        kind: Ask,
        at: Option<usize>,
        peek: bool,
        auto: bool,
        w: &Workers,
    ) {
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let doc_id = editor.doc;
        let cursor = at.unwrap_or_else(|| editor.cursor());
        let Some(doc) = self.docs.get(doc_id) else {
            return;
        };
        let pos = cursor.min(doc.len_chars());
        let version = doc.version;
        // Which file, and where in it, the question is about. A document with
        // a file of its own answers for itself.
        //
        // A composed one — a hover reply — has none, and used to answer "no
        // file" to a word in it. But a server names the things it talks about
        // by linking them, so the word under the pointer usually carries the
        // declaration it came from: a real position in a real file, which is
        // exactly what a query needs. A word in composed text that links
        // nowhere still has nothing to ask about, and says so.
        let place = match doc.path.clone() {
            Some(path) => {
                let (line, character) = doc.lsp_position(pos);
                Some((path, doc.language, line, character))
            }
            None => linked_place(doc, pos),
        };
        // One question here is not asked *by* anybody: the underlines under
        // the name the caret is in are drawn or they are not, and every way
        // this can come to nothing is a way it comes to nothing quietly. A
        // complaint popped up over the code because the caret came to rest on
        // a squiggle would be a popup nobody asked for, and "no language
        // server for Markdown" on the status line every time the caret stops
        // would be the status line saying it forever.
        let quiet = kind == Ask::Occurrences;
        // And a quiet question that cannot be asked still answers, with
        // nothing: the caret is in a word this file has no server to ask
        // about, and saying so is what stops the clock coming round and asking
        // again about the same word for as long as it rests there.
        let nothing_here = |state: &mut AppState| {
            state.mark_occurrences(view, doc_id, pos, Vec::new());
        };
        // Every way out of here from now on is a way a squiggle would be left
        // unexplained, so each of them offers the complaint first: what the
        // pointer is on says what it says whether or not a server exists to
        // add to it, and it says it in the popup.
        let Some((path, language, line, character)) = place else {
            if quiet {
                return nothing_here(self);
            }
            if self.complain_at(view, pos, auto, w) {
                return;
            }
            // A pointer crossing the prose of an answer is not a question, so
            // it does not get an answer on the status line.
            if !auto {
                self.set_status("no file: a language server has nothing to answer about");
            }
            return;
        };
        if crate::workers::lsp::spec_for(language).is_none() {
            if quiet {
                return nothing_here(self);
            }
            if self.complain_at(view, pos, auto, w) {
                return;
            }
            self.set_status(format!("no language server for {}", language.name()));
            return;
        }
        // Asking a server that was never installed can only ever fail, so the
        // answer to the question is the offer to install one — but only when
        // it was actually asked for: a pointer passing over a word must not
        // put an install offer on screen.
        if matches!(self.lsp_status(language), LspStatus::NotInstalled(_)) {
            if quiet {
                return nothing_here(self);
            }
            // Asked for by name: the offer is the answer, and it wins over the
            // complaint — somebody who pressed the key wants the server. A
            // pointer only gets the complaint.
            if auto {
                self.complain_at(view, pos, auto, w);
                return;
            }
            self.offer_install(view, w);
            return;
        }

        // A question about a file the server was never told about is a
        // question about whatever is on disk, or an error. It normally is
        // announced already and this does nothing; after a server crashed it
        // is how the file gets back onto its replacement.
        self.notify_lsp_open(doc_id, w);

        // The same question, asked again about somewhere else: the pointer has
        // moved off the word, or the caret has. Its answer would be dropped on
        // arrival — but the server is still working on it, and for the servers
        // that hurt, the work *is* the memory. So it is called off rather than
        // merely ignored.
        let superseded: Vec<u64> = self
            .asks
            .iter()
            .filter(|(_, ask)| ask.kind == kind && ask.view == view)
            .map(|(id, _)| *id)
            .collect();
        for id in superseded {
            self.asks.remove(&id);
            w.lsp.cancel(id);
        }

        let request = self.next_ask;
        self.next_ask += 1;
        self.asks.insert(
            request,
            PendingAsk {
                kind,
                view,
                anchor: pos,
                doc: doc_id,
                version,
                peek,
                auto,
                formatted: false,
            },
        );
        // A server that never answers must not leave a growing map behind.
        // Only the newest few can still be interesting — and the ones let go
        // of here are let go of at the server too.
        let stale: Vec<u64> = self
            .asks
            .keys()
            .copied()
            .filter(|id| id + 32 <= request)
            .collect();
        for id in stale {
            self.asks.remove(&id);
            w.lsp.cancel(id);
        }
        let root = self.query_root(doc_id, &path);
        w.lsp.query(request, kind, path, language, root, line, character);
        if !auto {
            self.set_status(format!("{}…", kind.label()));
        }
    }

    /// What a server said, if it is still about the text that was asked about.
    fn lsp_reply(&mut self, request: u64, reply: LspReply, w: &Workers) {
        let Some(ask) = self.asks.remove(&request) else {
            return;
        };
        // Lazy, never stale: an answer describing text that has since been
        // edited is dropped rather than shown against the text that is there.
        if self.docs.get(ask.doc).map(|d| d.version) != Some(ask.version) {
            return;
        }
        if !self.views.contains_key(&ask.view) {
            return;
        }
        match reply {
            LspReply::Hover(markdown) => {
                // The formatter first, when there is fenced code for it to
                // reach and one installed to reach it: a popup that opened on
                // the unformatted text and reflowed a moment later is read
                // twice, and composing the document twice to do it is work
                // nobody sees the first half of. The ask goes back in the book
                // to be answered when the reply lands.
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
                self.open_hover(ask, markdown, w);
            }
            LspReply::Locations(locations) => match locations.as_slice() {
                // One place is not a list to choose from; go there.
                [loc] if ask.peek => self.peek(ask.view, ask.anchor, loc.clone(), w),
                [loc] => self.apply(
                    Action::RevealLocation {
                        path: loc.path.clone(),
                        line: loc.line,
                        col: loc.character,
                        utf16: true,
                    },
                    w,
                ),
                _ => self.open_locations(&ask, locations, w),
            },
            // The list of what this file declares, which is a list to pick from
            // and therefore the palette — never a second widget that looks like
            // it. It opens on the symbol the caret is inside, so the chord
            // alone already says where you are.
            LspReply::Symbols(symbols) => {
                let path = self.docs.get(ask.doc).and_then(|d| d.path.clone());
                let caret = self
                    .docs
                    .get(ask.doc)
                    .map(|d| d.lsp_position(ask.anchor.min(d.len_chars())));
                if let (Some(path), Some(caret)) = (path, caret) {
                    let palette = palette::Palette::symbols(path, &symbols, caret);
                    self.win_mut().palette = Some(palette);
                }
            }
            // Where else this name is used, under the name. Not a popup, not a
            // list, not the status line: it is drawn, and the only thing that
            // happens here is that the view is told where.
            LspReply::Ranges(spans) => self.mark_occurrences(ask.view, ask.doc, ask.anchor, spans),
            // Nothing to underline — the caret is in a word the server does not
            // think is a symbol, or in one it will not answer about. Kept as an
            // empty answer rather than no answer, or the same word would be
            // asked about again every time the clock came round.
            LspReply::Empty | LspReply::Failed(_) if ask.kind == Ask::Occurrences => {
                self.mark_occurrences(ask.view, ask.doc, ask.anchor, Vec::new())
            }
            // A server with nothing to say about a word is not the end of it:
            // the word may be under a squiggle, and that complaint is the
            // answer. `open_hover` falls back to the status line when there is
            // no complaint either, which is what this used to do always.
            LspReply::Empty if ask.kind == Ask::Hover => self.open_hover(ask, String::new(), w),
            LspReply::Empty => self.set_status(format!("no {} found", ask.kind.label())),
            LspReply::Failed(err) => {
                if ask.kind == Ask::Hover && self.complain_at(ask.view, ask.anchor, ask.auto, w) {
                    return;
                }
                self.set_status(format!("{}: {err}", ask.kind.label()))
            }
        }
    }

    /// `lsp.json`, kept here and passed on to the worker.
    ///
    /// Two of the things in it are not questions about a popup or a pointer:
    /// how long to wait for an answer, and how much memory tsserver may have.
    /// Those are the worker's, and it is told rather than made to ask — it has
    /// no `AppState` to read, which is what keeps it a worker.
    fn set_lsp_settings(&mut self, config: crate::user::lsp::Lsp, w: &Workers) {
        w.lsp
            .settings(config.answer_timeout_ms, config.memory_mb);
        self.lsp_settings = std::sync::Arc::new(config);
    }

    /// Which server a question about `path` goes to.
    ///
    /// The one this document was *announced* to, which is the only one that
    /// has been told what is in it. A document's root is decided once, when it
    /// is announced, and every message about it since — every `didChange` —
    /// has gone there.
    ///
    /// Working it out again from the windows is what broke: `root_for` answers
    /// with the focused window's project for a file that is inside no project,
    /// so opening and closing a second window changed the answer for a file
    /// nobody had touched. The question then went to a server that had never
    /// heard of the file — spawning an empty one — while the buffer carried on
    /// talking to the one that had. That is the fourth rule from the server's
    /// side: one file, one buffer, one server.
    ///
    /// A path that is *not* this document — a place linked from an answer, in
    /// a file that need not be open at all — has no announcement to go by, so
    /// it is asked of whichever project contains it.
    fn query_root(&self, doc: DocId, path: &Path) -> Option<PathBuf> {
        match self
            .docs
            .get(doc)
            .filter(|d| d.lsp_open && d.path.as_deref() == Some(path))
        {
            Some(document) => document.lsp_root.clone(),
            None => self.root_for(path),
        }
    }

    /// File the server's answer about where a name is used, in the view that
    /// asked, in this document's own coordinates.
    ///
    /// The ranges are turned into offsets here, once, rather than at every
    /// frame that draws them: `char_of_lsp` is a walk along a line, and paying
    /// for it per range per frame is paying for the same answer sixty times a
    /// second. They are already sorted by where they start (`parse_ranges`),
    /// which is what lets the painter find the ones on screen by binary search.
    fn mark_occurrences(
        &mut self,
        view: TabId,
        doc: DocId,
        anchor: usize,
        spans: Vec<crate::workers::lsp::Span>,
    ) {
        let Some(document) = self.docs.get(doc) else {
            return;
        };
        let doc = document;
        let word = word_at(&doc.text, anchor, &self.settings().word_separators);
        let ranges = spans
            .iter()
            .map(|span| {
                let start = doc.char_of_lsp(span.line, span.character);
                (start, doc.char_of_lsp(span.end_line, span.end_character).max(start))
            })
            .filter(|(start, end)| end > start)
            .collect();
        let version = doc.version;
        if let Some(editor) = self.views.get_mut(&view) {
            editor.occurrences = Some(Occurrences { word, version, ranges });
        }
    }

    /// The run of word characters the primary caret of `view` is standing in,
    /// or `None` when it is not standing in one.
    ///
    /// The primary caret, and only it — the exception the third rule asks to
    /// be argued at the site. This asks a server one question about one
    /// position; one per caret would be one round trip per caret, unbounded by
    /// anything on screen, to underline several different names at once in the
    /// same dim colour. Which name is the one being read is exactly what
    /// `primary()` means.
    pub fn caret_word(&self, view: TabId) -> Option<(usize, usize)> {
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let at = editor.cursor().min(doc.len_chars());
        let word = word_at(&doc.text, at, &self.settings().word_separators);
        (word.1 > word.0).then_some(word)
    }

    /// What to underline in `view` *now*: the answer the server gave, if it is
    /// still about the word the caret is in and the text that is there.
    ///
    /// Checked at the read rather than thrown away at the write, so there is no
    /// frame in which the caret has moved on and the underlines have not: the
    /// same frame that moves the caret out of the word stops drawing them, and
    /// the answer is still there if it moves back before anything is asked
    /// again.
    pub fn caret_occurrences(&self, view: TabId) -> Option<&Occurrences> {
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let found = editor.occurrences.as_ref()?;
        (found.version == doc.version && Some(found.word) == self.caret_word(view)).then_some(found)
    }

    /// The complaint at a position on its own, as the popup a hover is.
    ///
    /// A squiggle is a thing said about a word, and it is said in the popup —
    /// never in a tooltip beside it. So every way a hover can come back with
    /// nothing ends here: no server for this language, none installed, a
    /// server that answered `null`, one that failed, a word in an answer that
    /// links nowhere. The mark the user is pointing at has something to say
    /// even when the server does not.
    ///
    /// Whether there was anything to say, so a caller can fall back to the
    /// status line for the case where there is not.
    fn complain_at(&mut self, view: TabId, at: usize, auto: bool, w: &Workers) -> bool {
        let Some(doc) = self.views.get(&view).map(|v| v.doc) else {
            return false;
        };
        let Some(document) = self.docs.get(doc) else {
            return false;
        };
        let anchor = at.min(document.len_chars());
        let version = document.version;
        if diagnostics_markdown(document, anchor).0.is_empty() {
            return false;
        }
        // `formatted`, because there is no fenced code in a complaint and
        // nothing for the formatter to be asked about.
        let ask = PendingAsk {
            kind: Ask::Hover,
            view,
            anchor,
            doc,
            version,
            peek: false,
            auto,
            formatted: true,
        };
        self.open_hover(ask, String::new(), w);
        true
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
            self.set_status(format!("no {}", ask.kind.label()));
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
        let rendered = crate::syntax::markdown::render(&markdown, language);
        if rendered.text.trim().is_empty() {
            self.set_status(format!("no {}", ask.kind.label()));
            return;
        }
        let title = ask.kind.label().to_string();
        let mut composed = Document::composed(
            title.clone(),
            Rope::from_str(&rendered.text),
            language,
            rendered.segments,
        );
        composed.emphasis = rendered.emphasis;
        composed.links = rendered.links;
        composed.bands = bands_for(&rendered.text, &rendered.rules, &severities);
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
        view.word_wrap = true;
        // Nothing to point at in a composed document, and no room to spare.
        view.minimap = false;
        // A hover nobody asked for stays out of the way: no keyboard, and gone
        // when the pointer moves on.
        self.open_popup(ask.view, ask.anchor, title, PopupKind::Info, view, ask.auto, w);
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
        let after: Vec<Caret> = before
            .iter()
            .map(|caret| Caret {
                anchor: document::map_position(caret.anchor, &edits),
                cursor: document::map_position(caret.cursor, &edits),
                ..*caret
            })
            .collect();
        if let Some(v) = self.views.get_mut(&view) {
            v.set_carets(after.clone());
        }
        self.follow_edits(view, doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(view, before, after), edits),
            history::Grouping::Alone,
        );
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
        self.set_status(format!("line endings: {}", ending.label()));
    }

    /// A Save As wrote the buffer somewhere new. The buffer moves there: same
    /// rope, same undo history, same carets, new name — and it is clean, since
    /// what is on disk is exactly what is in it.
    ///
    /// An untitled buffer has no old path to move *from*, so it is given one;
    /// anything else goes through `retarget`, which is the one place that knows
    /// everything a path is filed under.
    fn saved_as(&mut self, doc: DocId, path: PathBuf, disk: Option<u64>, w: &Workers) {
        let path = path.canonicalize().unwrap_or(path);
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
                    document.dirty_from = 0;
                }
                w.ipc.claim(path.clone());
                self.request_highlight(doc, w);
                self.notify_lsp_open(doc, w);
                self.ask_git(&path, w);
            }
        }
        if let Some(document) = self.docs.get_mut(doc) {
            document.history.mark_saved();
            document.touched.saved();
        }
        // What the file holds, worked out where the bytes were: the watcher is
        // about to report this write, and this is what makes it not news. And
        // the folder it landed in is one to watch now.
        if let Some(document) = self.docs.get_mut(doc) {
            document.disk = disk;
        }
        self.conflicts.remove(&path);
        self.sync_doc_watches(w);
        self.set_status(format!("saved {}", path.display()));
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
            for root in tree.roots.iter_mut() {
                if let Some(new) = moved_path(root.as_path()) {
                    *root = new;
                }
            }
            tree.moved(&moved_path);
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
        // Every window's project, not one: a folder renamed above two windows
        // moves both, and a window rooted elsewhere is untouched.
        for index in 0..self.windows.len() {
            if let Some(moved) = self.windows[index]
                .workspace
                .clone()
                .and_then(|p| moved_path(&p))
            {
                self.windows[index].workspace = Some(moved);
            }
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
            // The name decides the language, so a `.txt` renamed to `.rs` is
            // Rust from here on. An explicit choice from the status bar is left
            // alone — it was made about this buffer, not about its name.
            doc.language = language;
            // The colours in hand were right for the text and stay right for
            // it; only what they were *computed by* may have changed.
            doc.highlights.stale();
            doc.dirty_from = 0;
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
            self.notify_lsp_open(*id, w);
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
            rename(&mut self.saving, old, new);
            rename(&mut self.close_after_save, old, new);
            if self.conflicts.remove(old) {
                self.conflicts.insert(new.clone());
            }
            // Every window's, not this one's: a file that moved is still that
            // file wherever it was closed, and reopening it by the old name
            // would write it back into existence at the name it left.
            for window in self.windows.iter_mut() {
                for closed in window.closed.iter_mut() {
                    if closed.path.as_deref() == Some(old.as_path()) {
                        closed.path = Some(new.clone());
                    }
                }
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
        if let Some(doc) = self.docs.remove(stale) {
            if let Some(path) = doc.path {
                w.ipc.retract(path.clone());
                if doc.lsp_open {
                    w.lsp.did_close(path, doc.language, doc.lsp_root.clone());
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
    /// `dirty_from` is *read* rather than taken, so the colour request that
    /// still owes this document a pass keeps it.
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
        let Some(document) = self.docs.get(doc) else {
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
            dirty_from: document.dirty_from,
            at: at.min(document.text.len_chars()),
            ask,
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
            title.clone(),
            Rope::from_str(&text),
            Language::PlainText,
            Vec::new(),
        ));
        let mut popup_view = self.new_view(popup_doc);
        // A scope name is one token with dots in it. Wrapping one would break it
        // where nothing breaks.
        popup_view.word_wrap = false;
        popup_view.minimap = false;
        self.open_popup(view, at, title, PopupKind::Info, popup_view, false, w);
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

    /// Several places: a popup listing them, one per line. It is an ordinary
    /// read-only document, so it scrolls, selects and copies like anything else.
    fn open_locations(&mut self, ask: &PendingAsk, locations: Vec<Loc>, w: &Workers) {
        let root = self.win().workspace.clone();
        let mut text = String::new();
        for loc in &locations {
            let shown = root
                .as_ref()
                .and_then(|r| loc.path.strip_prefix(r).ok())
                .unwrap_or(loc.path.as_path());
            text.push_str(&format!(
                "{}:{}:{}\n",
                shown.display(),
                loc.line + 1,
                loc.character + 1
            ));
        }
        let title = format!("{} ({})", ask.kind.label(), locations.len());
        let doc = self.docs.insert(Document::composed(
            title.clone(),
            Rope::from_str(text.trim_end_matches('\n')),
            Language::PlainText,
            Vec::new(),
        ));
        let view = self.new_view(doc);
        self.open_popup(
            ask.view,
            ask.anchor,
            title,
            PopupKind::Locations(locations),
            view,
            false,
            w,
        );
    }

    /// A popup onto a real file, at a place in it. The document is *the* one —
    /// the same rope a tab of that file would show — so an edit made in the
    /// peek is an edit to the file, and every other view of it follows along.
    fn peek(&mut self, origin: TabId, anchor: usize, loc: Loc, w: &Workers) {
        let path = loc.path.canonicalize().unwrap_or_else(|_| loc.path.clone());
        let Some(doc_id) = self.doc_by_path(&path) else {
            // Not open yet: read it, and finish when it lands.
            self.pending_peek = Some(PendingPeek {
                path: path.clone(),
                origin,
                anchor,
                line: loc.line,
                character: loc.character,
            });
            let window = self.window;
            let waiting = self.opening.entry(path.clone()).or_default();
            let first = waiting.is_empty();
            if !waiting.contains(&window) {
                waiting.push(window);
            }
            if first {
                w.ipc.claim(path);
            }
            return;
        };
        let Some(doc) = self.docs.get(doc_id) else {
            return;
        };
        let name = doc.title();
        let pos = doc.char_of_lsp(loc.line, loc.character);
        let mut view = self.new_view(doc_id);
        view.set_cursor(pos, false);
        // A line or two of context above the target, and no follow-the-caret
        // scroll on the first frame — the popup is already looking at it.
        view.scroll_y = loc.line.saturating_sub(2) as f32;
        view.follow_cursor = false;
        view.center_cursor = false;
        let title = format!("{name}:{}", loc.line + 1);
        self.open_popup(origin, anchor, title, PopupKind::Peek(path), view, false, w);
    }

    fn resolve_pending_peek(&mut self, w: &Workers) {
        let Some(peek) = self.pending_peek.take() else {
            return;
        };
        self.peek(
            peek.origin,
            peek.anchor,
            Loc {
                path: peek.path,
                line: peek.line,
                character: peek.character,
            },
            w,
        );
    }

    // ---- offering to install a missing server ------------------------------

    /// A popup saying which servers were looked for, and the exact command
    /// that would install one. Nothing is run by opening this — the command is
    /// there to be read first, which is the whole point of showing it.
    fn offer_install(&mut self, view: TabId, w: &Workers) {
        let Some(language) = self.views.get(&view).and_then(|v| {
            self.docs.get(v.doc).map(|d| d.language)
        }) else {
            return;
        };
        let anchor = self.views.get(&view).map(|v| v.cursor()).unwrap_or(0);
        let servers = crate::workers::lsp::candidates(language);
        if servers.is_empty() {
            self.set_status(format!("no language server exists for {}", language.name()));
            return;
        }
        // The first candidate we can install is the one offered; the rest are
        // listed so the choice is visible rather than hidden.
        let plan = crate::workers::lsp::install_plan(language);

        let mut text = format!("# No language server for {}\n\n", language.name());
        text.push_str("Tried, in order:\n\n");
        for server in servers {
            text.push_str(&format!("- {} — {}\n", server.command, server.hint));
        }
        let mut segments = vec![Segment {
            start_line: 0,
            end_line: text.lines().count(),
            language: Language::Markdown,
        }];
        match &plan {
            Some(plan) => {
                text.push_str(&format!(
                    "\nInstalling {} into the editor's own folder\n{}\nruns exactly this, and nothing else:\n\n",
                    plan.command,
                    plan.root.display(),
                ));
                // The commands are shell, and read as shell.
                segments[0].end_line = text.lines().count();
                let start = text.lines().count();
                for step in &plan.steps {
                    for (key, value) in &step.env {
                        text.push_str(&format!("{key}={value} "));
                    }
                    text.push_str(&format!("{}\n", step.argv.join(" ")));
                }
                let after = text.lines().count();
                segments.push(Segment {
                    start_line: start,
                    end_line: after,
                    language: Language::Bash,
                });
                text.push_str("\nPress Enter, or the Install button, to run it. Nothing else on\nthis machine is touched, and removing that folder undoes it.\n");
                segments.push(Segment {
                    start_line: after,
                    end_line: text.lines().count(),
                    language: Language::Markdown,
                });
            }
            None => {
                let start = text.lines().count();
                text.push_str("\nNone of these can be installed from here: get one by hand, or point `TEXTEDITOR_LSP_");
                text.push_str(&language.lsp_id().to_uppercase());
                text.push_str("` at a server you already have.\n");
                segments.push(Segment {
                    start_line: start,
                    end_line: text.lines().count(),
                    language: Language::Markdown,
                });
            }
        }

        let title = format!("{}: no language server", language.name());
        let doc = self.docs.insert(Document::composed(
            title.clone(),
            Rope::from_str(&text),
            Language::Markdown,
            segments,
        ));
        let editor = self.new_view(doc);
        self.open_popup(
            view,
            anchor,
            title,
            PopupKind::Install {
                language,
                plan,
                running: false,
            },
            editor,
            false,
            w,
        );
    }

    /// Run what the popup showed. The plan comes from the popup itself, so
    /// what runs is what was on screen.
    fn run_install(&mut self, language: Language, w: &Workers) {
        let Some((window, index)) = self.popup_at(|p| {
            matches!(&p.kind, PopupKind::Install { language: l, .. } if *l == language)
        }) else {
            return;
        };
        // The popup reporting the install is wherever it was opened, which is
        // not necessarily where the user is now.
        let Some(popups) = self.win_by_mut(window).map(|w| &mut w.popups) else {
            return;
        };
        let plan = match &mut popups[index].kind {
            PopupKind::Install { plan, running, .. } => {
                let Some(plan) = plan else { return };
                if *running {
                    return;
                }
                *running = true;
                plan.clone()
            }
            _ => return,
        };
        popups[index].title = format!("{}: installing…", language.name());
        self.set_status(format!("installing {}", plan.command));
        crate::workers::install::run(&w.actions, language, plan);
    }

    /// The install ended. On success the server is retried straight away —
    /// the whole point was to make it work now, not after a restart.
    fn install_finished(&mut self, language: Language, ok: bool, detail: &str, w: &Workers) {
        let note = if ok {
            "\ndone — starting the server".to_string()
        } else {
            format!("\nfailed: {detail}")
        };
        self.append_to_job(Job::Server(language), &note, w);
        if let Some(popup) = self.win_mut().popups.iter_mut().find(
            |p| matches!(&p.kind, PopupKind::Install { language: l, .. } if *l == language),
        ) {
            popup.title = format!(
                "{}: {}",
                language.name(),
                if ok { "installed" } else { "install failed" }
            );
            if let PopupKind::Install { running, .. } = &mut popup.kind {
                *running = false;
            }
        }
        self.set_status(if ok {
            format!("installed the {} language server", language.name())
        } else {
            format!("install failed: {detail}")
        });
        if !ok {
            return;
        }
        // Announce every open document of that language again: the previous
        // `didOpen` went to a server that could not be spawned.
        self.lsp.remove(&language);
        let docs: Vec<DocId> = self
            .docs
            .iter()
            .filter(|(_, d)| d.language == language && d.path.is_some())
            .map(|(id, _)| id)
            .collect();
        for id in docs {
            if let Some(doc) = self.docs.get_mut(id) {
                doc.lsp_open = false;
            }
            self.notify_lsp_open(id, w);
        }
    }

    /// Fetch the current Sublime syntax definitions into the user's folder.
    ///
    /// No offer to confirm, unlike the language-server install: that one
    /// appears unprompted from a diagnostic or the status bar, so it has to
    /// show what it would run first. This one exists only because somebody
    /// asked for it by name, and it writes nowhere but the folder they own.
    fn update_syntaxes(&mut self, w: &Workers) {
        let Some(dir) = crate::syntax::sublime::user_syntaxes_dir() else {
            self.set_status("no config directory");
            return;
        };
        if self.win().popups.iter().any(|p| p.job() == Some(Job::Syntaxes)) {
            self.set_status("already updating syntaxes");
            return;
        }
        let (origin, anchor) = match (self.focus(), self.focused_view()) {
            (Some(view), Some(editor)) => (view, editor.cursor()),
            _ => return,
        };
        let title = "Sublime syntaxes".to_string();
        let text = format!(
            "# Updating syntax definitions\n\nInto {}\nLayered over the built-in set, so what lands here wins.\n",
            dir.display(),
        );
        let segments = vec![Segment {
            start_line: 0,
            end_line: text.lines().count(),
            language: Language::Markdown,
        }];
        let doc = self.docs.insert(Document::composed(
            title.clone(),
            Rope::from_str(&text),
            Language::Markdown,
            segments,
        ));
        let editor = self.new_view(doc);
        self.open_popup(
            origin,
            anchor,
            title,
            PopupKind::Syntaxes { running: true },
            editor,
            false,
            w,
        );
        self.set_status("updating syntax definitions");
        crate::workers::syntaxes::run(&w.actions, dir, self.settings().syntax_source.clone());
    }

    /// The fetch ended. On success the colourer re-reads the folder and every
    /// open document is coloured again — the point was to see the new
    /// definitions now, not after a restart.
    fn syntaxes_finished(&mut self, ok: bool, detail: &str, w: &Workers) {
        let note = if ok {
            format!("\ndone — {detail}")
        } else {
            format!("\nfailed: {detail}")
        };
        self.append_to_job(Job::Syntaxes, &note, w);
        if let Some(popup) = self.win_mut().popups.iter_mut().find(|p| {
            matches!(p.kind, PopupKind::Syntaxes { .. })
        }) {
            popup.title = format!(
                "Sublime syntaxes: {}",
                if ok { "updated" } else { "update failed" }
            );
            if let PopupKind::Syntaxes { running } = &mut popup.kind {
                *running = false;
            }
        }
        self.set_status(if ok {
            format!("syntax definitions updated — {detail}")
        } else {
            format!("syntax update failed: {detail}")
        });
        if !ok {
            return;
        }
        // The worker rebuilds its set and drops every checkpoint; the colours
        // in hand were produced by the old definitions, so they go too.
        w.highlight.reload();
        let docs: Vec<DocId> = self.docs.keys().collect();
        for id in docs {
            if let Some(doc) = self.docs.get_mut(id) {
                doc.highlights.clear();
                doc.syntax = None;
                doc.dirty_from = 0;
            }
            self.request_highlight(id, w);
        }
    }

    /// Append a line to the popup a job is reporting into, if it is still up.
    ///
    /// The document is read-only to the *user*; this is the program writing
    /// what it is doing into it, which is the only reason it exists.
    fn append_to_job(&mut self, job: Job, line: &str, w: &Workers) {
        let Some(id) = self.all_popups().find(|p| p.job() == Some(job)).map(|p| p.id) else {
            return;
        };
        let Some(view) = self.views.get(&id) else {
            return;
        };
        let doc_id = view.doc;
        let Some(doc) = self.docs.get_mut(doc_id) else {
            return;
        };
        let at = doc.len_chars();
        doc.apply_edit(&Edit {
            start: at,
            removed: String::new(),
            inserted: format!("\n{line}"),
        });
        // Output is output: plain, and not pretending to be markdown.
        let from = doc.text.char_to_line(at);
        doc.segments.retain_mut(|s| {
            s.end_line = s.end_line.min(from);
            s.start_line < s.end_line
        });
        doc.segments.push(Segment {
            start_line: from,
            end_line: doc.len_lines(),
            language: Language::PlainText,
        });
        // Follow the output the way a console does — through the caret, which
        // is what the editor already knows how to scroll to.
        let end = doc.len_chars();
        if let Some(view) = self.views.get_mut(&id) {
            view.set_cursor(end, false);
        }
        self.request_highlight(doc_id, w);
    }

    /// Put a popup up, hanging off `origin` at `anchor`.
    ///
    /// A view has at most one popup: opening a second from the same place
    /// replaces the first, and takes down everything that was opened from it —
    /// a chain of stale windows pointing at a question nobody asked.
    fn open_popup(
        &mut self,
        origin: TabId,
        anchor: usize,
        title: String,
        kind: PopupKind,
        view: EditorView,
        transient: bool,
        w: &Workers,
    ) {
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
        // A peek is a file, and a file's line numbers are worth having; text
        // we composed is not, and numbering it would only number our own
        // paragraphs. Neither is worth a minimap at this size.
        let chrome = match kind {
            PopupKind::Peek(_) => Chrome {
                gutter: true,
                minimap: false,
            },
            _ => Chrome::BARE,
        };
        self.win_mut().popups.push(Popup {
            id,
            origin,
            anchor,
            title,
            content: Box::new(EditorTab { doc, chrome }),
            kind,
            transient,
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
        self.settle_trails(id, view.doc);
        // A report points into a view. The view going means the report is
        // about nothing, in whichever window was showing it.
        for window in self.windows.iter_mut() {
            if window.report.is_some_and(|r| r.view == id) {
                window.report = None;
            }
        }
        if self.views.values().any(|v| v.doc == view.doc) {
            return;
        }
        if let Some(document) = self.docs.remove(view.doc) {
            self.keep_history(&document);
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
        if document.is_dirty() {
            return;
        }
        self.undo_store.insert(
            path,
            Entry {
                stamp: Stamp::of(document.len_chars(), document.is_dirty(), document.disk),
                undo: undo::tail(document.history.steps(), undo::MAX_DOC_BYTES).to_vec(),
                redo: undo::tail(document.history.ahead(), undo::MAX_DOC_BYTES).to_vec(),
            },
        );
    }

    /// The furthest first-line a view may scroll to.
    ///
    /// With `scroll_past_end` off that is the last line at the *bottom* of the
    /// window rather than at the top, which is why it needs the height of the
    /// window — kept in the view, reported by the editor whenever it changes.
    pub fn max_scroll_line(&self, tab: TabId) -> f32 {
        let Some(view) = self.views.get(&tab) else {
            return 0.0;
        };
        // Rows, not lines: a scroll offset counts what the view can show, and a
        // view hiding half a file has half as far to go.
        let lines = view.folds.visible_lines(
            self.docs.get(view.doc).map(|d| d.len_lines()).unwrap_or(0),
        );
        if self.settings().scroll_past_end {
            return lines.saturating_sub(1) as f32;
        }
        // What the widget measured, when it has: only it knows where the text
        // wraps, and a wrapped line is several rows, so stopping a window's
        // worth of *lines* from the end would leave the last one below the
        // bottom edge. Never past the document, so an edit that shortened the
        // file cannot leave a stale measurement pointing into nothing, and
        // never before the line-count bound, which is the floor either way.
        let lines_bound = lines.saturating_sub(view.rows.max(1)) as f32;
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
                self.locate_view(*id)
                    .and_then(|(window, _)| self.win_by(window))
                    .is_some_and(|win| !win.settings.folding)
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
        let tab_width = self.settings().tab_width;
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
        view.scroll_y = view.folds.to_visible(top) as f32 + frac;
        let max = self.max_scroll_line(tab);
        if let Some(view) = self.views.get_mut(&tab) {
            view.scroll_y = view.scroll_y.clamp(0.0, max);
        }
    }

    /// Fold, unfold or toggle at each of the lines a fold command names.
    fn fold(&mut self, tab: TabId, at: Option<usize>, how: tab::FoldOp) {
        // A window that does not fold does not fold from a chord either, or the
        // command would make folds the gutter has no arrow to undo.
        if !self.settings().folding {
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

    fn undo_redo(&mut self, tab: TabId, undo: bool, w: &Workers) {
        let Some(doc_id) = self.views.get(&tab).map(|v| v.doc) else {
            return;
        };
        // An empty stack in a tab that was just restored, or reopened after
        // being closed, may only *look* empty: the steps that got this file
        // into this shape are held for it elsewhere. The store answers for a
        // tab closed this session without touching the disk; if it has nothing
        // and the file has never been read, this is the keystroke that asks
        // for it. Once — the reply carries every document's, and the read
        // never happens again.
        if self.wants_history(doc_id) {
            let adopted = self.adopt_history(doc_id);
            // Only a press that goes *back* is worth waiting for the file
            // over. Forwards is a run this session undid, which is here
            // already — and a stack with nothing behind it, in a file nothing
            // is kept for, would otherwise park every redo of the last step
            // and wait for an answer that cannot help it.
            if !adopted && undo && !self.undo_read {
                self.undo_pending.retain(|(at, _)| *at != tab);
                self.undo_pending.push((tab, undo));
                if !self.undo_asked {
                    self.undo_asked = true;
                    w.fs.undo_history();
                }
                return;
            }
        }
        let carets = {
            let Some(doc) = self.docs.get_mut(doc_id) else {
                return;
            };
            if undo {
                doc.undo()
            } else {
                doc.redo()
            }
        };
        let Some((carets, edits)) = carets else { return };
        let len = self.docs.get(doc_id).map(|d| d.len_chars()).unwrap_or(0);
        // The carets in a transaction are one view's, and `Carets` is what
        // says whether they are this one's to have back — see it for the three
        // answers and why each is what it is.
        let mine = match undo {
            true => carets.before_for(tab),
            false => carets.after_for(tab),
        };
        if let Some(view) = self.views.get_mut(&tab) {
            match mine {
                // Undo puts the carets back where they were, all of them: a
                // multi-caret edit is undone as the one action it was.
                Some(carets) => view.set_carets(carets.iter().map(|c| c.clamped(len)).collect()),
                // Otherwise this view follows the text, exactly the way
                // `follow_edits` moves every other view of the document.
                None => {
                    let moved = view
                        .carets()
                        .iter()
                        .map(|c| Caret {
                            cursor: document::map_position(c.cursor, &edits).min(len),
                            anchor: document::map_position(c.anchor, &edits).min(len),
                            goal_col: None,
                            primary: c.primary,
                        })
                        .collect();
                    view.set_carets(moved);
                }
            }
        }
        self.follow_edits(tab, doc_id, &edits);
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
    }

    /// Record an edit that has already been applied, and claim whatever
    /// history was kept for this file first.
    ///
    /// The one door, so that "a step is recorded" is one thing and not four.
    /// The claiming is why it has to be: a history kept for a file — from
    /// `undo.bin`, or from a tab of it closed earlier — describes the text as
    /// the buffer was opened with, and the *first* edit is the last moment
    /// that is still what the buffer holds. Claimed by the keystroke that
    /// asked for it and nothing else, a restored tab lost its past to the user
    /// typing one character before pressing Ctrl+Z: the guard would refuse it
    /// from then on, correctly, for a text it no longer described.
    ///
    /// Recorded *underneath* what is about to go on top, which is exactly
    /// where it belongs — the steps that got the file into the shape it was
    /// opened in come before the ones that changed it since.
    ///
    /// Once per document per session: after the first step the history is not
    /// empty, and `wants_history` is a field read that says so. Nothing is
    /// asked of the disk here — a read would answer a frame later, against
    /// text that has moved on — so this claims what is already in hand and the
    /// first Ctrl+Z is still what opens the file.
    fn record(&mut self, doc: DocId, tx: crate::state::history::Transaction, group: history::Grouping) {
        if self.wants_history(doc) {
            // The edits are applied by the time a transaction is recorded — a
            // multi-caret edit has to apply each splice before the next
            // caret's offsets can be read — so the buffer is already one
            // keystroke past what the kept history describes. The transaction
            // says by how much, exactly, which is what the guard is asked
            // about. Whether the buffer was ahead of its file needs no
            // arithmetic: a state is what says so, and this transaction has
            // not been given one yet.
            let chars = self
                .docs
                .get(doc)
                .map(|d| (d.len_chars() as isize - tx.chars_added()).max(0) as usize);
            if let Some(chars) = chars {
                self.claim_history(doc, chars);
            }
        }
        if let Some(document) = self.docs.get_mut(doc) {
            document.history.record_as(tx, group);
        }
    }

    /// Whether this document might have a history worth asking for.
    ///
    /// Nothing behind the caret, which is exact: a transaction is pushed by
    /// every edit and never dropped except by undo, which pushes it to the
    /// other stack. So a buffer with an empty undo stack holds the text it was
    /// opened with — which is what a kept history describes — whether that is
    /// because nothing has happened in it or because everything that did has
    /// been taken back. The second is not a corner: typing something and
    /// undoing it is the commonest way of arriving at the keystroke that goes
    /// looking for last night, and requiring *both* stacks empty meant a tab
    /// that had been typed in once never asked for the file at all.
    ///
    /// The exception is a buffer that was *emptied* rather than never filled:
    /// a reload or a revert throws the history away on purpose, and handing
    /// that buffer one from last time would put back something the editor had
    /// just decided no longer applies. `replaced` is the difference — and
    /// `History::can_adopt` carries the other half, that nothing has been let
    /// go of from the bottom of the stack since.
    fn wants_history(&self, doc: DocId) -> bool {
        self.docs
            .get(doc)
            .is_some_and(|d| d.path.is_some() && !d.replaced && d.history.can_adopt())
    }

    /// Give a document the history that was kept for it, if it is still that
    /// document's history.
    ///
    /// Two map lookups and a move, and it says whether it found one — a
    /// keystroke that came up empty here is the one that asks the disk.
    ///
    /// The whole guard is the stamp, and the buffer answers all of it: the
    /// mark of the text it and its file last agreed on is a `u64` it already
    /// carries. Claimed by taking, so no second buffer can be handed the same
    /// absolute offsets — including one that does not fit, which is a history
    /// of a file this is not and is worth no further questions.
    fn adopt_history(&mut self, doc: DocId) -> bool {
        let chars = self.docs.get(doc).map(Document::len_chars);
        match chars {
            Some(chars) => self.claim_history(doc, chars),
            None => false,
        }
    }

    /// The same, for a buffer whose text has already moved on by a known
    /// amount: the guard is about the text the history describes, and that is
    /// how long it was.
    fn claim_history(&mut self, doc: DocId, chars: usize) -> bool {
        let Some(document) = self.docs.get(doc) else { return false };
        let Some(path) = document.path.clone() else { return false };
        let Some(entry) = self.undo_store.take(&path) else { return false };
        let Some(document) = self.docs.get_mut(doc) else { return false };
        if !entry.stamp.fits(chars, document.is_dirty(), document.disk) {
            return false;
        }
        document.adopt(entry.undo, entry.redo);
        true
    }

    /// What to write on the way out, or `None` when the file on disk is
    /// already right.
    ///
    /// The store — which holds every tab closed this session — with the
    /// documents still open written over the top of it. What goes in for each
    /// of those is its live stack, or, for a tab nobody edited or undid in,
    /// whatever was kept for it last time, passed through untouched so that
    /// two quiet restarts in a row do not quietly lose it.
    ///
    /// Bounded by the open tabs plus a store that is bounded as it is filled,
    /// and it touches the disk for nothing: the stamp is three fields each
    /// document already carries.
    pub fn undo_histories(&self) -> Option<crate::user::undo::Store> {
        use crate::user::undo::{self, Entry, Stamp, Store};
        let edited = self
            .docs
            .values()
            .any(|doc| !doc.history.is_empty());
        // Nobody edited anything, nothing was closed with a history in it and
        // nobody asked for the file: whatever is in it is what we would write,
        // so it is not opened at all.
        if !edited && self.undo_store.is_empty() && !self.undo_read {
            return None;
        }
        // Every tab closed on the way here, and the histories from last time
        // that nothing has claimed. Both are already trimmed to what one
        // document may write.
        let mut out = self.undo_store.clone();
        // And what is in the file, when nothing this session has opened it: it
        // holds the tabs that came back and were never touched, and losing
        // them because nobody pressed Ctrl+Z would be this file forgetting
        // across two quiet restarts in a row.
        //
        // *Under* what is in hand, which is the whole reason it is `absorb`
        // and not a loop of inserts: a tab closed an hour ago is newer than
        // the file by a session, and writing the file's answer over it would
        // hand the next run a history the user has already moved past.
        if !self.undo_read {
            out.absorb(Store::load());
        }
        for doc in self.docs.values() {
            // Composed text a server sent is not a file and cannot be undone
            // back into one.
            if doc.read_only {
                continue;
            }
            let Some(path) = doc.path.clone() else { continue };
            if doc.history.is_empty() {
                // Untouched this session, so whatever is held for it still
                // describes it — including the stamp, which is why it is
                // carried whole rather than re-stamped.
                //
                // Unless the text was replaced under it: a buffer that was
                // reloaded or reverted is not what any kept entry describes,
                // and writing one out again would leave the next run to work
                // that out from a stamp. It is known here, so it goes here.
                if doc.replaced {
                    out.take(&path);
                }
                continue;
            }
            // Something happened in it, but there is still nothing *behind*
            // the caret: it was typed in and taken back, so the buffer holds
            // the text it was opened with — which is the text whatever is kept
            // for it describes. That past is still this file's past, and this
            // run only added a future to it. Written the way pressing Ctrl+Z
            // once more would have made it, so that leaving without doing so
            // costs nothing.
            //
            // The one buffer this is not true of is one whose text was
            // replaced under it, which is not what any kept entry describes,
            // however empty the stack behind it looks.
            if !doc.replaced && doc.history.can_adopt() {
                if let Some(mut kept) = out.take(&path) {
                    kept.redo = undo::tail(doc.history.ahead(), undo::MAX_DOC_BYTES).to_vec();
                    out.insert(path, kept);
                    continue;
                }
            }
            // Trimmed as it is copied, not after: a day of editing leaves a
            // stack far bigger than what will be written, and cloning the
            // whole of it to encode the last half-megabyte would be a copy the
            // size of the session, on the way out, for nothing.
            out.insert(
                path.clone(),
                Entry {
                    stamp: Stamp::of(doc.len_chars(), doc.is_dirty(), doc.disk),
                    undo: undo::tail(doc.history.steps(), undo::MAX_DOC_BYTES).to_vec(),
                    redo: undo::tail(doc.history.ahead(), undo::MAX_DOC_BYTES).to_vec(),
                },
            );
        }
        Some(out)
    }

    /// Run one operation at every caret, as one undoable transaction.
    /// Put one of the checker's suggestions in place of the text it is about.
    ///
    /// One place, deliberately — the one exception in an editor where
    /// everything else is per caret. A suggestion is the replacement for
    /// *this* run of text ("the" for "teh", one space for two); another caret
    /// somewhere else has its own text and its own suggestions, and applying
    /// this one there would be putting one word's answer into another word's
    /// mouth. The carets that were there come back with undo, like any edit.
    fn apply_correction(&mut self, view: TabId, at: usize, index: usize, w: &Workers) {
        let Some((doc_id, correction)) = self.correction_for(view, at) else {
            return;
        };
        let Some(replacement) = correction.replacements.get(index).cloned() else {
            return;
        };
        let Some(document) = self.docs.get(doc_id) else {
            return;
        };
        let (start, end) = document.correction_range(correction);
        // What identifies it once the borrow is over: where it starts, which
        // no two corrections share.
        let answered = (correction.line, correction.start_u16);
        // What the run being replaced was worth in the coordinates the marks
        // are written in, and what is going in its place, so the marks after it
        // can be moved by the difference.
        let was_u16 = correction.end_u16.saturating_sub(correction.start_u16);
        let now_u16 = replacement.encode_utf16().count();
        let after_u16 = correction.end_u16;
        let same_line = correction.end_line == correction.line;
        if let Some(view) = self.views.get_mut(&view) {
            view.set_carets(vec![Caret {
                anchor: start,
                cursor: end,
                goal_col: None,
                primary: true,
            }]);
        }
        self.edit(view, EditOp::Insert(replacement), w);
        // The complaint is answered: the squiggle goes now rather than when
        // the next check comes back, which is a second away over a network.
        //
        // And the marks *after* it on that line move by what the replacement
        // was worth. They are written as line and UTF-16 column, so a word one
        // letter shorter than the one it replaced leaves every squiggle to its
        // right one letter wide of the word it is about — for the second or so
        // until the next answer arrives, which is exactly long enough to see
        // them slide back. Only that one line: a suggestion is a word, and a
        // word has no newline in it, so nothing below has moved.
        if let Some(document) = self.docs.get_mut(doc_id) {
            if let Some(items) = document.corrections.get_mut() {
                items.retain(|c| (c.line, c.start_u16) != answered);
                if same_line && now_u16 != was_u16 {
                    let (line, shift) = (answered.0, now_u16 as isize - was_u16 as isize);
                    let moved = |column: usize| (column as isize + shift).max(0) as usize;
                    for item in items.iter_mut().filter(|c| c.line == line) {
                        if item.start_u16 < after_u16 {
                            continue;
                        }
                        item.start_u16 = moved(item.start_u16);
                        if item.end_line == line {
                            item.end_u16 = moved(item.end_u16);
                        }
                    }
                }
            }
        }
    }

    fn edit(&mut self, tab: TabId, op: EditOp, w: &Workers) {
        let Some(view) = self.views.get(&tab) else {
            return;
        };
        let doc_id = view.doc;
        let before: Vec<Caret> = view.carets().to_vec();
        // What this view is hiding, so a whole-line operation acts on the
        // *rows* the user is looking at: a folded block is one row, and taking
        // its head line alone would move a signature away from its body.
        let folds = view.folds.clone();
        let tab_width = self.settings().tab_width;
        let tags = TagEdits {
            close: self.settings().auto_close_tags,
            scan: self.settings().match_scan_limit,
        };
        let separators = self.settings().word_separators.clone();
        let separators = separators.as_str();
        let Some(doc) = self.docs.get_mut(doc_id) else {
            return;
        };
        // Composed text has nothing behind it to write back to; typing into it
        // would only lose what a server said.
        if doc.read_only {
            self.set_status("read-only");
            return;
        }
        let Some((edits, after)) =
            apply_at_carets(doc, &folds, &before, &op, tab_width, separators, tags)
        else {
            return;
        };
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(after.clone());
        }
        // Carets moved and the text did not — a line slid past an identical
        // one. Nothing to record, nothing to recolour, and nothing for the
        // other views of this document to follow: an undo step here would be
        // one that undoes nothing.
        if edits.is_empty() {
            return;
        }
        // Converting a file's indentation *is* saying what that file indents
        // with: the next Tab typed into it has to agree with every line above
        // the caret.
        if let EditOp::ConvertIndent { tabs } = op {
            if let Some(doc) = self.docs.get_mut(doc_id) {
                doc.indent_tabs = tabs;
            }
        }
        self.follow_edits(tab, doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(tab, before, after), edits),
            grouping(&op),
        );

        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
    }

    /// Open the wheel on the colour at a character.
    ///
    /// Two ways of asking, exactly as the report has: the pointer opened it and
    /// the box is placed around the pointer, or a chord did and it hangs under
    /// the value. Nothing opens on a character with no colour on it, so the
    /// command is simply absent where it would have nothing to work on.
    fn pick_color(&mut self, view: TabId, at: usize, pointer: Option<(f32, f32)>) {
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else {
            return;
        };
        let Some(doc) = self.docs.get(doc_id) else {
            return;
        };
        // A composed document — a hover reply, a list of places — has nothing
        // behind it to write to. The swatch is still drawn there; the wheel is
        // a way of typing, and there is no typing in one.
        if doc.read_only {
            return;
        }
        let Some((start, end, value)) = doc.color_at(at, true) else {
            return;
        };
        // A relative colour (`rgb(from …)`) reads as a colour and is not one
        // thing: it is a *relationship* to another one, and writing a flat
        // triple over it would delete the relationship silently. Said out
        // loud, because the swatch is right there and doing nothing would look
        // like a bug.
        if crate::syntax::color::format(value.rgba, value.notation).is_none() {
            self.set_status("that colour is written in terms of another one");
            return;
        }
        if let Some(window) = self.window_of_view(view) {
            self.window = window;
        }
        self.win_mut().picker = Some(crate::state::popup::ColorPick {
            view,
            doc: doc_id,
            start,
            end,
            rgba: value.rgba,
            notation: value.notation,
            pointer,
        });
    }

    /// Put the wheel away, and with it the run of rewrites it was making: the
    /// next turn of a wheel opened again is a step of its own, however soon
    /// after this one it comes.
    fn close_picker(&mut self) {
        let doc = self.win().picker.map(|pick| pick.doc);
        self.win_mut().picker = None;
        if let Some(document) = doc.and_then(|doc| self.docs.get_mut(doc)) {
            document.history.end_run();
        }
    }

    /// Write the colour the wheel is on into the document.
    ///
    /// One splice, at the range the picker is holding — which it then moves to
    /// what was written, because the two notations are not the same length and
    /// the next drag has to land on the value that is there now, not on the one
    /// that was. The highlight map is no help here: it is a frame behind by
    /// design, and this happens sixty times a second.
    fn write_color(&mut self, rgba: [u8; 4], w: &Workers) {
        let Some(pick) = self.win().picker else { return };
        if pick.rgba == rgba {
            return;
        }
        let Some(text) = crate::syntax::color::format(rgba, pick.notation) else {
            return;
        };
        let (tab, doc_id) = (pick.view, pick.doc);
        let Some(doc) = self.docs.get(doc_id) else { return };
        // The buffer moved out from under the picker — undone, reloaded,
        // edited in another view. Nothing is written over text nobody has
        // looked at.
        if pick.end > doc.len_chars() {
            self.close_picker();
            return;
        }
        let removed = doc.text.slice(pick.start..pick.end).to_string();
        if removed == text {
            self.win_mut().picker = Some(crate::state::popup::ColorPick { rgba, ..pick });
            return;
        }
        let edit = Edit {
            start: pick.start,
            removed,
            inserted: text.clone(),
        };
        let before: Vec<Caret> = match self.views.get(&tab) {
            Some(view) => view.carets().to_vec(),
            None => Vec::new(),
        };
        let Some(doc) = self.docs.get_mut(doc_id) else { return };
        doc.apply_edit(&edit);
        let edits = vec![edit];
        let after: Vec<Caret> = before
            .iter()
            .map(|caret| Caret {
                anchor: document::map_position(caret.anchor, &edits),
                cursor: document::map_position(caret.cursor, &edits),
                ..*caret
            })
            .collect();
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(after.clone());
        }
        self.follow_edits(tab, doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(tab, before, after), edits),
            history::Grouping::Picking,
        );
        self.win_mut().picker = Some(crate::state::popup::ColorPick {
            rgba,
            end: pick.start + text.chars().count(),
            ..pick
        });
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
    }

    /// Carry every *other* view of this document along with an edit.
    ///
    /// Two tabs can show one file, and the one that was not typed in still has
    /// carets pointing at absolute positions that just moved. They are mapped
    /// through the edits rather than left where they were — a caret that is
    /// silently a hundred characters off is exactly the "lazy became stale"
    /// failure. Bounded by carets times edits in the other views of this one
    /// document; nothing here walks the document.
    fn follow_edits(&mut self, edited: TabId, doc: DocId, edits: &[Edit]) {
        let len = self.docs.get(doc).map(|d| d.len_chars()).unwrap_or(0);
        // The folds move with the text exactly as the carets do, and in every
        // view of it including the one that typed: a fold is the user saying
        // "hide these lines", which is authoritative, so it is stored as
        // offsets and shifted rather than worked out again. The rope clone is
        // an `Arc` bump — the loop below needs the text while `self.views` is
        // borrowed mutably.
        if let Some((text, version)) = self
            .docs
            .get(doc)
            .map(|d| (d.text.clone(), d.version))
            .filter(|_| self.views.values().any(|v| v.doc == doc && !v.folds.is_empty()))
        {
            for view in self.views.values_mut().filter(|v| v.doc == doc) {
                view.folds.edited(edits, &text, version);
            }
        }
        // The places the caret has been move with the text as well — a history
        // of offsets that no longer mean what they meant is the same "lazy
        // became stale" failure as a caret left behind. Bounded by the entries
        // in a capped list times the edits of one keystroke.
        let of_doc: HashSet<TabId> = self
            .views
            .iter()
            .filter(|(_, v)| v.doc == doc)
            .map(|(id, _)| *id)
            .collect();
        // Every window's trail, not just this one's: the other window may have
        // its own tab on this document, and its places go stale the moment
        // ours moves. Only the places in a document that is *open* are offsets
        // to move — a place in a file nobody is holding is a line in a file on
        // disk, which this edit is not about.
        for win in self.windows.iter_mut() {
            win.jumps.remap(|view, pos| {
                of_doc
                    .contains(&view)
                    .then(|| document::map_position(pos, edits).min(len))
            });
        }
        for (id, view) in self.views.iter_mut() {
            if *id == edited || view.doc != doc {
                continue;
            }
            let carets = view
                .carets()
                .iter()
                .map(|caret| {
                    Caret {
                        cursor: document::map_position(caret.cursor, edits).min(len),
                        anchor: document::map_position(caret.anchor, edits).min(len),
                        goal_col: None,
                        primary: caret.primary,
                    }
                })
                .collect();
            view.set_carets(carets);
            // Following an edit is not a reason to scroll a tab the user is
            // not looking at.
            view.follow_cursor = false;
            view.center_cursor = false;
        }
    }

    fn move_cursor(&mut self, tab: TabId, motion: Motion, extend: bool) {
        let Some(view) = self.views.get(&tab) else {
            return;
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return;
        };

        let carets = view
            .carets()
            .iter()
            .map(|caret| {
                // Collapsing a selection with a plain arrow key moves to its edge.
                if !extend && caret.has_selection() {
                    let (start, end) = caret.range();
                    if let Some(pos) = match motion {
                        Motion::Left => Some(start),
                        Motion::Right => Some(end),
                        _ => None,
                    } {
                        return Caret {
                            cursor: pos,
                            anchor: pos,
                            goal_col: None,
                            primary: caret.primary,
                        };
                    }
                }
                let (pos, goal) = resolve_motion(doc, &view.folds, caret, motion);
                Caret {
                    cursor: pos,
                    anchor: if extend { caret.anchor } else { pos },
                    goal_col: goal,
                    primary: caret.primary,
                }
            })
            .collect();
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(carets);
        }
    }

    /// Put another caret one line above or below the outermost one, at the
    /// column it holds — the keyboard way to build a column of carets.
    /// A caret at the end of every line the selection covers.
    ///
    /// Per caret, like everything else here: a view holding three selections
    /// comes out with a caret on every line of all three. A caret with nothing
    /// selected has no lines to split and stays exactly as it is — the gesture
    /// is about a block of text, and a bare caret is not one.
    ///
    /// Bounded by the lines selected, which is what the user dragged over.
    fn split_into_lines(&mut self, tab: TabId) {
        let Some(view) = self.views.get(&tab) else {
            return;
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return;
        };
        let len = doc.len_chars();
        let mut out: Vec<Caret> = Vec::new();
        for caret in view.carets() {
            let (start, end) = caret.range();
            let (start, end) = (start.min(len), end.min(len));
            if start == end {
                out.push(*caret);
                continue;
            }
            let first = doc.text.char_to_line(start);
            let last = doc.text.char_to_line(end);
            for line in first..=last {
                // The end of the line, or the end of the selection on the last
                // one: a drag that stopped mid-line was a drag to *there*.
                let (_, line_end) = doc.line_range(line);
                let pos = line_end.min(end).max(start);
                out.push(Caret {
                    cursor: pos,
                    anchor: pos,
                    goal_col: None,
                    primary: caret.primary && line == last,
                });
            }
        }
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(out);
        }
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
        let goal = edge.goal_col.unwrap_or(edge.cursor - doc.text.line_to_char(line));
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
        Action::SelectTab(_)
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

fn char_class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        2
    } else if c.is_whitespace() {
        0
    } else {
        1
    }
}

fn word_left(text: &Rope, mut pos: usize) -> usize {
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
    let class = char_class(c);
    while let Some(c) = prev {
        if char_class(c) != class {
            break;
        }
        pos -= 1;
        prev = chars.prev();
    }
    pos
}

fn word_right(text: &Rope, mut pos: usize) -> usize {
    let len = text.len_chars();
    if pos >= len {
        return len;
    }
    let mut chars = text.chars_at(pos);
    let mut next = chars.next();
    let Some(c) = next else { return len };
    let class = char_class(c);
    while let Some(c) = next {
        if char_class(c) != class {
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
    if inside.matches('"').count() % 2 != 0 || inside.matches('\'').count() % 2 != 0 {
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
    let mut chars = text.chars_at(pos);
    while let Some(c) = chars.next() {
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

/// What counts as being *inside* a word: anything the user did not list as a
/// separator and is not whitespace. Stated this way round so a script whose
/// letters nobody thought about — Greek, Cyrillic, CJK — is words by default
/// rather than by an alphabet the editor happens to know.
fn is_word_char(c: char, separators: &str) -> bool {
    !c.is_whitespace() && !separators.contains(c)
}

/// Whether `start..end` is a whole word: word characters with something that
/// is not one on either side.
fn word_bounded(text: &Rope, start: usize, end: usize, separators: &str) -> bool {
    let before = text.chars_at(start).prev();
    let after = text.chars_at(end).next();
    !before.is_some_and(|c| is_word_char(c, separators))
        && !after.is_some_and(|c| is_word_char(c, separators))
}

/// Where `needle` occurs inside `start..end`, in document order.
///
/// One pass over the characters in that span — the rope is walked once, and a
/// window of the needle's length is all that is held. `first_only` stops at the
/// first hit, which is what "the next occurrence" costs: the distance to it,
/// not the length of the file. Selecting *every* occurrence is the one place
/// that reads the whole document, and it does so because the user asked for an
/// answer about the whole document; nothing draws it, the carets do.
fn find_in(
    text: &Rope,
    needle: &[char],
    start: usize,
    end: usize,
    whole_word: bool,
    separators: &str,
    first_only: bool,
) -> Vec<usize> {
    let width = needle.len();
    let end = end.min(text.len_chars());
    if width == 0 || end.saturating_sub(start) < width {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut window: VecDeque<char> = VecDeque::with_capacity(width);
    let mut chars = text.chars_at(start);
    let mut at = start;
    while at < end {
        let Some(c) = chars.next() else { break };
        window.push_back(c);
        if window.len() > width {
            window.pop_front();
        }
        at += 1;
        if window.len() == width && window.iter().copied().eq(needle.iter().copied()) {
            let from = at - width;
            if !whole_word || word_bounded(text, from, at, separators) {
                found.push(from);
                if first_only {
                    break;
                }
            }
        }
    }
    found
}

/// The first occurrence at or after `from`, wrapping past the end of the file
/// back to the beginning — the search a "next occurrence" chord does.
fn find_next(
    text: &Rope,
    needle: &[char],
    from: usize,
    whole_word: bool,
    separators: &str,
) -> Option<usize> {
    let len = text.len_chars();
    find_in(text, needle, from, len, whole_word, separators, true)
        .first()
        .copied()
        .or_else(|| {
            find_in(text, needle, 0, from + needle.len(), whole_word, separators, true)
                .first()
                .copied()
        })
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
    let needle: Vec<char> = text.slice(start..end).chars().collect();
    let whole_word = word_bounded(text, start, end, separators)
        && needle.iter().all(|c| is_word_char(*c, separators));
    // A word just grown under a bare caret is the whole gesture for "next":
    // the word itself is the first occurrence.
    if mode == Occurrence::Next && !view.has_selection() {
        return Some(grown);
    }

    let caret_at = |at: usize, primary: bool| Caret {
        anchor: at,
        cursor: at + needle.len(),
        goal_col: None,
        primary,
    };

    if mode == Occurrence::All {
        let found = find_in(text, &needle, 0, text.len_chars(), whole_word, separators, false);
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
        let Some(at) = find_next(text, &needle, from, whole_word, separators) else {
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
) -> (usize, Option<usize>) {
    let text = &doc.text;
    let len = text.len_chars();
    let pos = caret.cursor.min(len);
    let line = text.char_to_line(pos);

    // Up and down move by *rows*, not by lines: the line below a folded block
    // is the next line the eye meets, which is the line after the block. So the
    // step is taken in the coordinates the screen counts in and turned back
    // into a line at the end — the same two maps the widget lays rows out with,
    // and the identity when nothing is folded.
    let vertical = |rows: isize, goal: Option<usize>| -> (usize, Option<usize>) {
        let last = folds
            .visible_lines(doc.len_lines())
            .saturating_sub(1) as isize;
        let target = folds.to_doc((folds.to_visible(line) as isize + rows).clamp(0, last) as usize);
        let col = goal.unwrap_or_else(|| pos - text.line_to_char(line));
        let (start, end) = doc.line_range(target);
        ((start + col).min(end), Some(col))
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
        Motion::Left => (pos.saturating_sub(1), None),
        Motion::Right => ((pos + 1).min(len), None),
        Motion::Up => vertical(-1, caret.goal_col),
        Motion::Down => vertical(1, caret.goal_col),
        Motion::PageUp(rows) => vertical(-(rows as isize), caret.goal_col),
        Motion::PageDown(rows) => vertical(rows as isize, caret.goal_col),
        Motion::WordLeft => (word_left(text, pos), None),
        Motion::WordRight => (word_right(text, pos), None),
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

/// Split a run of text off its line terminator: `"foo\r\n"` -> `("foo", "\r\n")`.
/// What a syntax pin is keyed by: the extension, or the whole file name when
/// there is nothing worth calling an extension.
///
/// `Makefile` and `.bashrc` have no suffix that means anything — `.bashrc`'s
/// "extension" is the whole name minus the dot — so those are pinned by name,
/// which is also how the definitions themselves match them. Lowercased, because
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

/// Comment the lines a caret touches by wrapping each one, for a language whose
/// `.tmPreferences` gives a block comment and no line comment: CSS, and every
/// XML dialect.
///
/// Line-oriented like the prefix version, and for the same reason — the lines a
/// caret touches are what Ctrl+/ is about, and a wrap around a *selection*
/// would put `/*` in the middle of a line and then have to know whether it is
/// already inside a comment. Each line's body, from its indent to its end, is
/// what goes inside the markers.
///
/// A space between the marker and the text, unless the language's own token
/// already carries one — Sublime writes CSS's as `/*` and `*/` bare.
fn block_comment(
    doc: &Document,
    caret: &Caret,
    (open, close): &(String, String),
    margin: bool,
) -> Option<(Vec<Edit>, usize)> {
    let text = &doc.text;
    let (sel_start, sel_end) = caret.range();
    let first = text.char_to_line(sel_start.min(text.len_chars()));
    let last = text.char_to_line(sel_end.min(text.len_chars()));
    let (open, close) = (open.trim(), close.trim());

    // What a line looks like with its wrapper off, when it has one.
    //
    // A body that still holds a marker once the outer pair is stripped was
    // never one comment: `/* a */ b /* c */` opens and closes like a wrapped
    // line and is two comments with code between them, and taking the outer
    // pair off deletes the user's own markers out of the middle of it. So it is
    // not a wrapped line, and toggling wraps it again — which is visibly wrong
    // and undoes, where losing two markers out of the middle is neither.
    let unwrapped = |body: &'_ str| -> Option<String> {
        let inner = body.strip_prefix(open)?.strip_suffix(close)?;
        match inner.contains(open) || inner.contains(close) {
            true => None,
            false => Some(inner.trim().to_string()),
        }
    };

    // Uncomment only when every line that has anything on it is wrapped
    // already, so a half-commented selection comments the rest rather than
    // unwrapping the ones that were done.
    let bodies: Vec<(usize, usize, String)> = (first..=last)
        .filter_map(|line| {
            let (start, end) = doc.line_range(line);
            let body: String = text.slice(start..end).chars().collect();
            match body.trim().is_empty() {
                true => None,
                false => Some((line, start, body)),
            }
        })
        .collect();
    if bodies.is_empty() {
        return None;
    }
    let wrapped = bodies
        .iter()
        .all(|(_, _, body)| unwrapped(body.trim()).is_some());

    let mut edits = Vec::new();
    let mut delta = 0isize;
    for (_, start, body) in bodies.into_iter().rev() {
        // At the margin when the language asks for it, for the reason written at
        // the line-comment version of this.
        let indent = match margin {
            true => 0,
            false => body.chars().take_while(|c| c.is_whitespace()).count(),
        };
        let inner: String = body.chars().skip(indent).collect();
        let inner = inner.trim_end();
        let replaced = match wrapped {
            true => unwrapped(inner).unwrap_or_else(|| inner.to_string()),
            false => format!("{open} {inner} {close}"),
        };
        let at = start + indent;
        let removed: String = text.slice(at..at + inner.chars().count()).chars().collect();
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
    let after = (caret.cursor as isize + delta).max(0) as usize;
    Some((edits, after))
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
/// Two regex matches on the text before the caret, per character typed. The
/// patterns are compiled once and the text is one line, so it is nothing beside
/// what the frame already spends dispatching a highlight — and it is why the
/// answer is worked out here rather than by re-parsing anything.
///
/// **Idempotent by construction**, which is what makes it safe to run on every
/// keystroke rather than on the one that completes a token: it returns `None`
/// when the line already has the indent it should, so typing the `e` of `case`
/// moves the line and typing ` 1:` after it does not. The alternative — firing
/// only when the line did not match a moment ago — gets `case` wrong, because
/// `case\b` already matches `case` before the `:` arrives.
fn dedent_on_type(
    doc: &Document,
    at: usize,
    typed: &str,
    tab_width: usize,
) -> Option<(Edit, isize)> {
    let rules = doc.syntax_rules.as_deref()?;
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
    let indent: String = probe.chars().take_while(|c| c.is_whitespace()).collect();

    let step = match doc.indent_tabs {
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
        false => Some(indent.strip_suffix(step).unwrap_or("").to_string()),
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
        // The blank line keeps the next complaint from running into this one.
        out.push_str("\n\n");
    }
    out.push_str("---\n\n");
    (out, severities)
}

/// Pair the rendered blocks above the first horizontal rule back up with the
/// severities that produced them: block *i* is complaint *i*, because that is
/// the one thing put above the rule and nothing else there is separated by a
/// blank line. Costs a walk of the complaint, which is a handful of lines.
fn bands_for(text: &str, rules: &[usize], severities: &[Severity]) -> Vec<Band> {
    let end = rules.first().copied().unwrap_or(usize::MAX);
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
    // A complaint that runs right up to the rule closes there.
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

fn apply_at_carets(
    doc: &mut Document,
    folds: &fold::Folds,
    carets: &[Caret],
    op: &EditOp,
    tab_width: usize,
    separators: &str,
    tags: TagEdits,
) -> Option<(Vec<Edit>, Vec<Caret>)> {
    // A whole-line operation acts on the block of lines a caret touches, so two
    // carets in one block would run it twice — comment a line out and comment
    // it straight back in. They are fused into one first.
    // Moving lines is the one case where neighbouring blocks also fuse:
    // shifted independently, the first would land on top of the second.
    let targets = line_blocks(doc, folds, carets, op, matches!(op, EditOp::MoveLines { .. }));

    // A paste of exactly one line per caret is a multi-caret copy coming home:
    // each caret takes its own line back. Anything else — one line, or a count
    // that does not line up — goes in whole at every caret, which is what
    // pasting a block into a column is for.
    let split: Option<Vec<&str>> = match op {
        EditOp::Paste(text) if targets.len() > 1 => {
            let parts: Vec<&str> = text.split('\n').collect();
            (parts.len() == targets.len()).then_some(parts)
        }
        _ => None,
    };

    let mut edits: Vec<Edit> = Vec::new();
    let mut after: Vec<Caret> = Vec::new();
    let mut delta: isize = 0;
    for (index, caret) in targets.iter().enumerate() {
        let caret = caret.shifted(delta);
        let own;
        let op = match &split {
            Some(parts) => {
                own = EditOp::Insert(parts[index].to_string());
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
        let Some((built, cursor)) =
            build_edits(doc, &caret, op, tab_width, separators, tags)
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
        // encode has something to act on.
        let next = match (op, built.first()) {
            (EditOp::Case(_) | EditOp::Transform(_), Some(edit)) if caret.has_selection() => Caret {
                anchor: edit.start,
                cursor: edit.start + edit.inserted.chars().count(),
                goal_col: None,
                primary: caret.primary,
            },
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
        edits.extend(built);
        after.push(next);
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
        | EditOp::SwapQuotes => true,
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

/// Build the edits one caret's worth of an operation needs, plus where that
/// caret ends up. Multi-line edits are emitted bottom-up so earlier offsets
/// stay valid as they are applied.
fn build_edits(
    doc: &Document,
    caret: &Caret,
    op: &EditOp,
    tab_width: usize,
    separators: &str,
    tags: TagEdits,
) -> Option<(Vec<Edit>, usize)> {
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
            let reindent = (matches!(op, EditOp::Insert(_)) && !has_sel && !s.contains('\n'))
                .then(|| dedent_on_type(doc, sel_start, s, tab_width))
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
                // Unindent by a whole tab stop when only spaces precede.
                let line = text.char_to_line(cursor_before);
                let line_start = text.line_to_char(line);
                let col = cursor_before - line_start;
                let only_spaces = col > 0
                    && text
                        .slice(line_start..cursor_before)
                        .chars()
                        .all(|c| c == ' ');
                let back = if only_spaces && col % tab_width == 0 {
                    tab_width
                } else {
                    let mut n = 1;
                    // Never split a CRLF pair.
                    if cursor_before >= 2
                        && text.char(cursor_before - 1) == '\n'
                        && text.char(cursor_before - 2) == '\r'
                    {
                        n = 2;
                    }
                    n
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
                let mut end = cursor_before + 1;
                if text.char(cursor_before) == '\r' && end < len && text.char(end) == '\n' {
                    end += 1;
                }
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

        EditOp::DeleteWordBack => {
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
                let start = word_left(text, cursor_before);
                if start == cursor_before {
                    return None;
                }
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

        EditOp::Newline => {
            let line = text.char_to_line(sel_start);
            let (line_start, line_end) = doc.line_range(line);
            let indent = line_indent(doc, line);
            let step = match doc.indent_tabs {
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
            let rules = doc.syntax_rules.as_deref();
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

            // The file's own terminator, not `\n`: a CRLF file typed into
            // otherwise grows lines that end differently from the ones above
            // them, and comes out of a save as a whole-file diff.
            let mut inserted = String::from(doc.line_ending.as_str());
            inserted.push_str(deeper.as_deref().unwrap_or(&indent));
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
            let opened = deeper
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
                let inserted = if doc.indent_tabs {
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
                let pad = if doc.indent_tabs {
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
                        format!("\n{core}")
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
            inserted.push_str(&term);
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
                let rules = rules?;
                return block_comment(
                    doc,
                    caret,
                    rules.block_comment.as_ref()?,
                    rules.block_comment_at_margin,
                );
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

            let mut all_commented = true;
            let mut any = false;
            for line in first..=last {
                let (start, end) = doc.line_range(line);
                let body: String = text.slice(start..end).chars().collect();
                if body.trim().is_empty() {
                    continue;
                }
                any = true;
                let at: String = body.chars().skip(column(&body)).collect();
                if !at.starts_with(prefix) {
                    all_commented = false;
                }
            }
            if !any {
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
                // Every edit the caret is at or past moves it, not only the
                // one on its own line: a caret sitting on a blank line in the
                // middle of a commented selection is shifted by all the lines
                // above it, and a caret at column 0 of an indented line is
                // shifted by none — the marker goes in after it.
                if all_commented {
                    let rest: String = body.chars().skip(indent).collect();
                    let mut n = prefix.chars().count();
                    if rest.chars().nth(n) == Some(' ') {
                        n += 1;
                    }
                    edits.push(Edit {
                        start: start + indent,
                        removed: slice(start + indent, start + indent + n),
                        inserted: String::new(),
                    });
                    delta += caret_shift(cursor_before, start + indent, n, 0);
                } else {
                    let inserted = format!("{prefix} ");
                    let n = inserted.chars().count();
                    edits.push(Edit {
                        start: start + indent,
                        removed: String::new(),
                        inserted,
                    });
                    delta += caret_shift(cursor_before, start + indent, 0, n);
                }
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
            let rules = doc.syntax_rules.as_deref()?;
            return block_comment(
                doc,
                caret,
                rules.block_comment.as_ref()?,
                rules.block_comment_at_margin,
            );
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
mod tests {
    /// What goes to the prose checker is every character of the window, in
    /// order: the prose the server reads, and the code between it as markup,
    /// which is what keeps the offsets that come back meaning what they say.
    #[test]
    fn the_pieces_cover_the_window_without_a_gap() {
        use crate::syntax::{HighlightMap, Prose};
        let source = "let a = 1; // one\nlet b = 2; // two\n";
        let text = ropey::Rope::from_str(source);
        let map = HighlightMap {
            first: 0,
            lines: vec![Box::from(Vec::new()); 2],
            prose: vec![
                Prose { line: 0, start: 11, end: 17 },
                Prose { line: 1, start: 11, end: 17 },
            ],
            ..Default::default()
        };
        let pieces = prose_pieces(&text, &map, 10_000);
        let joined: String = pieces.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(joined, "let a = 1; // one\nlet b = 2; // two");
        let prose: Vec<&str> = pieces
            .iter()
            .filter(|p| p.prose)
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(prose, vec!["// one", "// two"]);
    }

    /// The ceiling cuts between runs, never inside one: half a sentence
    /// checked is a complaint about a sentence nobody wrote.
    #[test]
    fn the_ceiling_cuts_on_a_boundary() {
        use crate::syntax::{HighlightMap, Prose};
        let text = ropey::Rope::from_str("// aaaaa\n// bbbbb\n");
        let map = HighlightMap {
            first: 0,
            lines: vec![Box::from(Vec::new()); 2],
            prose: vec![
                Prose { line: 0, start: 0, end: 8 },
                Prose { line: 1, start: 0, end: 8 },
            ],
            ..Default::default()
        };
        let pieces = prose_pieces(&text, &map, 10);
        let prose: Vec<&str> = pieces
            .iter()
            .filter(|p| p.prose)
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(prose, vec!["// aaaaa"]);
    }

    use super::*;

    /// What a pin is filed under. An extension when there is one, and the whole
    /// name when the "extension" is really the name — `.bashrc` has no suffix,
    /// it has a leading dot — because those are the files the definitions match
    /// by name too.
    #[test]
    fn a_pin_is_keyed_by_extension_or_by_the_whole_name() {
        let key = |p: &str| pin_key(Some(Path::new(p)));
        assert_eq!(key("/a/b/settings.json").as_deref(), Some("json"));
        assert_eq!(key("/a/b/README.MD").as_deref(), Some("md"));
        assert_eq!(key("/a/b/Makefile").as_deref(), Some("makefile"));
        assert_eq!(key("/a/b/.bashrc").as_deref(), Some(".bashrc"));
        assert_eq!(pin_key(None), None);
    }

    /// A squiggle and a signature are one answer: what the server complained
    /// about goes above what it said the thing *is*, in one popup, rather than
    /// in a tooltip beside it.
    #[test]
    fn a_complaint_goes_above_the_answer_in_the_same_popup() {
        use crate::state::document::{Diagnostic, Severity};
        let mut doc = Document::new(None, Rope::from_str("let unused = 1\n"));
        doc.diagnostics.accept(
            0,
            vec![Diagnostic {
                line: 0,
                start_u16: 4,
                end_line: 0,
                end_u16: 10,
                severity: Severity::Warning,
                message: "value is never read".into(),
                source: Some("rustc".into()),
            }],
        );
        // Under the word it marks.
        let (markdown, severities) = diagnostics_markdown(&doc, 5);
        assert_eq!(severities, vec![Severity::Warning]);
        assert!(markdown.contains("warning"), "{markdown:?}");
        assert!(markdown.contains("rustc"), "{markdown:?}");
        assert!(markdown.ends_with("---\n\n"), "{markdown:?}");
        // What the popup shows: the complaint first, then the answer, with the
        // markup gone and the emphasis recorded where it was.
        let rendered = crate::syntax::markdown::render(
            &format!("{markdown}```rust\nlet unused: i32\n```"),
            Language::Rust,
        );
        let first = rendered.text.lines().next().unwrap();
        assert!(first.starts_with("warning (rustc):"), "{first:?}");
        assert!(rendered.text.contains("let unused: i32"));
        assert!(!rendered.emphasis.is_empty());
        // Anywhere else on the line it says nothing at all.
        assert_eq!(diagnostics_markdown(&doc, 0).0, "");
    }
    use ropey::Rope;
    use super::tab::Transform;

    /// Typing that writes no tag of its own — what these tests are about is
    /// the operation, not what a `>` does on the way. Close Tag is a command
    /// rather than a keystroke, so it answers whatever `scan` allows.
    const NO_TAGS: TagEdits = TagEdits {
        close: false,
        scan: 20_000,
    };

    /// Run one whole-line operation over `text` with the caret (or selection)
    /// at the given character range, and return the resulting text.
    fn apply(text: &str, sel: std::ops::Range<usize>, op: EditOp) -> Option<String> {
        let mut doc = Document::new(None, Rope::from_str(text));
        let caret = Caret {
            anchor: sel.start,
            cursor: sel.end,
            goal_col: None,
            primary: true,
        };
        let (edits, _) = build_edits(
            &doc,
            &caret,
            &op,
            4,
            crate::user::settings::DEFAULT_WORD_SEPARATORS,
            NO_TAGS,
        )?;
        for edit in &edits {
            doc.apply_edit(edit);
        }
        Some(doc.text.to_string())
    }

    /// One operation, several carets, one transaction. Each caret's own edit
    /// has to land where that caret is *after* the earlier ones grew or shrank
    /// the text ahead of it — get the running offset wrong and the second
    /// caret types into the wrong column.
    fn at_carets(text: &str, carets: &[(usize, usize)], op: EditOp) -> (String, Vec<(usize, usize)>) {
        at_carets_of(text, carets, op, None)
    }

    /// The same, for a document whose language has told the editor what it calls
    /// a comment and how it indents — what the colourer reports with the
    /// colours, and what every one of these operations reads instead of the
    /// twenty-one-row table.
    fn at_carets_of(
        text: &str,
        carets: &[(usize, usize)],
        op: EditOp,
        rules: Option<crate::syntax::SyntaxRules>,
    ) -> (String, Vec<(usize, usize)>) {
        let mut doc = Document::new(None, Rope::from_str(text));
        doc.syntax_rules = rules.map(std::sync::Arc::new);
        let carets: Vec<Caret> = carets
            .iter()
            .map(|&(anchor, cursor)| Caret {
                anchor,
                cursor,
                goal_col: None,
                primary: false,
            })
            .collect();
        let (edits, after) = apply_at_carets(&mut doc, &fold::Folds::default(), &carets, &op, 4, crate::user::settings::DEFAULT_WORD_SEPARATORS, NO_TAGS).unwrap();
        let out = doc.text.to_string();
        // And it undoes as the one action it was.
        doc.history.record_as(
            Transaction::new(Carets::Of(TabId(0), carets, after.clone()), edits),
            history::Grouping::Alone,
        );
        assert!(doc.undo().is_some());
        assert_eq!(doc.text.to_string(), text, "undo did not restore the text");
        (out, after.iter().map(|c| c.range()).collect())
    }

    /// The C rules, as Sublime's own `.tmPreferences` write them — the token
    /// carries its trailing space and the patterns are Oniguruma.
    fn c_rules() -> crate::syntax::SyntaxRules {
        crate::syntax::SyntaxRules {
            line_comment: Some("// ".into()),
            line_comment_at_margin: false,
            block_comment: Some(("/*".into(), "*/".into())),
            // C's own `TM_COMMENT_DISABLE_INDENT_2` says yes, and it is about
            // the block marker rather than the line one.
            block_comment_at_margin: true,
            increase_indent: Some(r##"^.*\{[^}"']*$"##.into()),
            decrease_indent: Some(r"^(.*\*/)?\s*\}".into()),
            // Cut down from C's own, which is fifty lines of `(?x)` with a
            // subexpression call in it: a braceless `if (…)` or `else`, and
            // nothing on the line after it.
            bracket_indent: Some(r"^\s*(?:else|(?:else\s+)?if|while|for)\b[^;]*$".into()),
            disable_indent_next_line: None,
        }
    }

    /// The whole point of reading `.tmPreferences`: the token comes from the
    /// language rather than from a table with twenty-one rows in it, and it
    /// arrives with its own trailing space, which must not be doubled.
    #[test]
    fn a_comment_is_what_the_language_says_it_is() {
        let rules = crate::syntax::SyntaxRules {
            line_comment: Some("-- ".into()),
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "keep\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "-- keep\n");
        // And back off again, taking the space it put there and nothing else.
        let (text, _) = at_carets_of("-- keep\n", &[(0, 0)], EditOp::ToggleComment, Some(rules));
        assert_eq!(text, "keep\n");
    }

    /// A language with no line comment at all says so by shipping only a block
    /// one, and then Ctrl+/ wraps rather than prefixes. CSS is the case.
    #[test]
    fn a_language_with_only_a_block_comment_wraps_the_line() {
        let rules = crate::syntax::SyntaxRules {
            block_comment: Some(("/*".into(), "*/".into())),
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "  a { b: c }\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "  /* a { b: c } */\n");
        let (text, _) = at_carets_of(
            "  /* a { b: c } */\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules),
        );
        assert_eq!(text, "  a { b: c }\n");
    }

    /// Two languages put the marker in column one and mean it: fixed-form
    /// Fortran, where a `C` is a comment there and nothing anywhere else, and
    /// Makefile, which wants its `#` outside the tab a recipe line starts with.
    #[test]
    fn a_comment_marker_can_belong_at_the_margin() {
        let rules = crate::syntax::SyntaxRules {
            line_comment: Some("# ".into()),
            line_comment_at_margin: true,
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "\tcc -o a a.c\n",
            &[(1, 1)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "# \tcc -o a a.c\n", "at the margin, not inside the tab");
        // And found there again on the way back off.
        let (text, _) = at_carets_of(
            "# \tcc -o a a.c\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules),
        );
        assert_eq!(text, "\tcc -o a a.c\n");
    }

    /// A caret on a blank line inside a commented selection is moved by the
    /// lines above it, which are the only lines being edited. Set against the
    /// caret's own line alone — which is what this did — it stayed where it was
    /// while the text under it grew, and ended up in the wrong column.
    #[test]
    fn a_caret_on_a_blank_line_moves_with_the_lines_above_it() {
        let rules = crate::syntax::SyntaxRules {
            line_comment: Some("# ".into()),
            ..Default::default()
        };
        // Three lines, the middle one blank, selected end to end. Two `# ` go
        // in, and the caret at the end has both of them in front of it.
        let (text, carets) = at_carets_of(
            "a\n\nb\n",
            &[(0, 5)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "# a\n\n# b\n");
        assert_eq!(carets, [(9, 9)], "past both markers, not past neither");

        // And the caret at column 0 of an indented line is not moved at all:
        // the marker goes in after it.
        let (text, carets) = at_carets_of("    a\n", &[(0, 0)], EditOp::ToggleComment, Some(rules));
        assert_eq!(text, "    # a\n");
        assert_eq!(carets, [(0, 0)], "still in front of the indent");
    }

    /// A language that has answered is not second-guessed by the table, and CSS
    /// is why. `Language::Css` used to answer `//` there, which is not a comment
    /// in CSS at all — a stylesheet commented that way silently stops applying —
    /// and the block comment the language itself ships was never reached
    /// because the fallback got asked first.
    #[test]
    fn the_table_does_not_talk_over_a_language_that_has_answered() {
        let mut doc = Document::new(
            Some(std::path::PathBuf::from("site.css")),
            Rope::from_str("a { }\n"),
        );
        assert_eq!(doc.language, crate::syntax::Language::Css);
        doc.syntax_rules = Some(std::sync::Arc::new(crate::syntax::SyntaxRules {
            block_comment: Some(("/*".into(), "*/".into())),
            ..Default::default()
        }));
        let caret = Caret { anchor: 0, cursor: 0, goal_col: None, primary: true };
        apply_at_carets(
            &mut doc,
            &fold::Folds::default(),
            &[caret],
            &EditOp::ToggleComment,
            4,
            crate::user::settings::DEFAULT_WORD_SEPARATORS,
            NO_TAGS,
        )
        .unwrap();
        assert_eq!(doc.text.to_string(), "/* a { } */\n");
    }

    /// A line that opens and closes with the markers and is *two* comments with
    /// code between them is not a wrapped line, and the toggle may not take the
    /// outer pair off it: that deletes markers the user wrote out of the middle
    /// of their own line. Wrapping it again is wrong and obvious and undoes.
    #[test]
    fn uncommenting_never_deletes_a_marker_out_of_the_middle_of_a_line() {
        let rules = crate::syntax::SyntaxRules {
            block_comment: Some(("/*".into(), "*/".into())),
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "/* a */ b /* c */\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules),
        );
        assert_eq!(text, "/* /* a */ b /* c */ */\n");
    }

    /// Every caret, like everything else here: three lines commented in one
    /// step, each by its own caret.
    #[test]
    fn commenting_happens_at_every_caret() {
        let rules = crate::syntax::SyntaxRules {
            line_comment: Some("# ".into()),
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "a\nb\nc\n",
            &[(0, 0), (2, 2), (4, 4)],
            EditOp::ToggleComment,
            Some(rules),
        );
        assert_eq!(text, "# a\n# b\n# c\n");
    }

    /// A line that opens a block indents the one after it, by the language's own
    /// rule and not by anything this editor knows about braces.
    #[test]
    fn return_follows_the_languages_indentation_rule() {
        let (text, carets) = at_carets_of(
            "    if (x) {\n",
            &[(12, 12)],
            EditOp::Newline,
            Some(c_rules()),
        );
        assert_eq!(text, "    if (x) {\n        \n");
        // On the new line, past the indent it was given.
        assert_eq!(carets, [(21, 21)]);
    }

    /// Return between `{` and `}` puts the brace on a line of its own, back at
    /// the indent of the line that opened it, and leaves the caret between them.
    #[test]
    fn return_between_a_brace_pair_opens_a_body() {
        let (text, carets) = at_carets_of("if (x) {}\n", &[(8, 8)], EditOp::Newline, Some(c_rules()));
        assert_eq!(text, "if (x) {\n    \n}\n");
        assert_eq!(carets, [(13, 13)]);
    }

    /// The `}` typed at the front of a line lands level with the line that
    /// opened the block, not where the line above it sat. `decreaseIndentPattern`
    /// is in 53 of Sublime's preference files and this is what it is for.
    #[test]
    fn a_closing_brace_finds_its_own_column_as_it_is_typed() {
        // The line above is inside the block, so the brace is a step out of it.
        let (text, carets) = at_carets_of(
            "if (x) {\n    foo();\n    ",
            &[(24, 24)],
            EditOp::Insert("}".into()),
            Some(c_rules()),
        );
        assert_eq!(text, "if (x) {\n    foo();\n}");
        assert_eq!(carets, [(21, 21)], "just past the brace, in its new column");

        // And when the line above is the one that opened it, the brace is level
        // with that line rather than a step out of it.
        let (text, _) = at_carets_of(
            "    if (x) {\n        ",
            &[(21, 21)],
            EditOp::Insert("}".into()),
            Some(c_rules()),
        );
        assert_eq!(text, "    if (x) {\n    }");
    }

    /// Every other keystroke pays nothing and moves nothing — including the ones
    /// that come after the line has already found its column, which is what lets
    /// this run on each character rather than on the one that finishes a token.
    #[test]
    fn typing_anything_else_leaves_the_indent_alone() {
        for (text, typed, want) in [
            ("if (x) {\n    foo(", ")", "if (x) {\n    foo()"),
            // `case` is the reason this is idempotent rather than edge-triggered:
            // `case\b` matches before the `:` arrives, so it moves on the `e`
            // and must not move again afterwards.
            ("if (x) {\n    case 1", ":", "if (x) {\n    case 1:"),
            // A brace that is not at the front of a line is not a line closing
            // anything: the patterns are anchored, and this is what they buy.
            ("if (x) {\n    foo({", "}", "if (x) {\n    foo({}"),
        ] {
            let at = text.chars().count();
            let (out, _) = at_carets_of(
                text,
                &[(at, at)],
                EditOp::Insert(typed.into()),
                Some(c_rules()),
            );
            assert_eq!(out, want, "typing {typed:?} after {text:?}");
        }
    }

    /// And with no language to ask, typing is typing. A plain text file must not
    /// grow indentation rules from anywhere.
    #[test]
    fn typing_a_brace_with_no_rules_is_just_a_brace() {
        let (text, _) = at_carets_of("{\n    ", &[(6, 6)], EditOp::Insert("}".into()), None);
        assert_eq!(text, "{\n    }");
    }

    /// A braceless `if (x)` hangs an indent on **one** line, and the line after
    /// that comes back out. That is the whole difference between
    /// `bracketIndentNextLinePattern` and `increaseIndentPattern`, and treating
    /// the two the same left every line after a braceless `if` indented forever.
    #[test]
    fn a_hanging_indent_comes_back_out_on_the_line_after_it() {
        // The statement is indented for the `if`.
        let (text, _) = at_carets_of("if (x)\n", &[(6, 6)], EditOp::Newline, Some(c_rules()));
        assert_eq!(text, "if (x)\n    \n");
        // And the line after the statement is not.
        let (text, carets) = at_carets_of(
            "if (x)\n    foo();\n",
            &[(17, 17)],
            EditOp::Newline,
            Some(c_rules()),
        );
        assert_eq!(text, "if (x)\n    foo();\n\n");
        assert_eq!(carets, [(18, 18)], "at the start of the new line");
    }

    /// But only when the indent it is coming back out of is the one we hung
    /// there. Anything else the user typed, and a pattern two lines up is no
    /// reason to undo somebody's own indentation.
    #[test]
    fn a_hanging_indent_does_not_undo_an_indent_of_the_users() {
        let (text, _) = at_carets_of(
            "if (x)\n        foo();\n",
            &[(21, 21)],
            EditOp::Newline,
            Some(c_rules()),
        );
        assert_eq!(text, "if (x)\n        foo();\n        \n");
    }

    /// The block comment as a command of its own, which is the only way to reach
    /// it in a language that has a line comment too.
    #[test]
    fn the_block_comment_command_wraps_and_unwraps() {
        let (text, _) = at_carets_of("let x = 1;\n", &[(0, 0)], EditOp::ToggleBlockComment, Some(c_rules()));
        assert_eq!(text, "/* let x = 1; */\n");
        let (text, _) = at_carets_of("/* let x = 1; */\n", &[(0, 0)], EditOp::ToggleBlockComment, Some(c_rules()));
        assert_eq!(text, "let x = 1;\n");
    }

    /// And a language with no block comment at all — Python, every shell — has
    /// nothing the command could mean, so it is no edit rather than a guess.
    #[test]
    fn the_block_comment_command_does_nothing_without_one() {
        let rules = crate::syntax::SyntaxRules {
            line_comment: Some("# ".into()),
            ..Default::default()
        };
        let mut doc = Document::new(None, Rope::from_str("x = 1\n"));
        doc.syntax_rules = Some(std::sync::Arc::new(rules));
        let caret = Caret { anchor: 0, cursor: 0, goal_col: None, primary: true };
        assert!(
            apply_at_carets(
                &mut doc,
                &fold::Folds::default(),
                &[caret],
                &EditOp::ToggleBlockComment,
                4,
                crate::user::settings::DEFAULT_WORD_SEPARATORS,
                NO_TAGS,
            )
            .is_none()
        );
        assert_eq!(doc.text.to_string(), "x = 1\n");
    }

    /// And with nothing to say about indentation — a plain text file, or the
    /// frames before the colourer has answered — the new line starts where the
    /// one above it starts. That is what the editor has always done.
    #[test]
    fn return_copies_the_indent_when_the_language_has_no_rule() {
        let (text, _) = at_carets_of("    plain\n", &[(9, 9)], EditOp::Newline, None);
        assert_eq!(text, "    plain\n    \n");
    }

    #[test]
    fn typing_lands_at_every_caret() {
        let (text, carets) = at_carets("ab\ncd\nef\n", &[(0, 0), (3, 3), (6, 6)], EditOp::Insert("X".into()));
        assert_eq!(text, "Xab\nXcd\nXef\n");
        // Each caret sits just past what it typed, in the new coordinates.
        assert_eq!(carets, [(1, 1), (5, 5), (9, 9)]);
    }

    /// Insertions of different lengths, so a fixed shift per caret would fail.
    #[test]
    fn replacing_selections_of_different_widths_keeps_the_carets_aligned() {
        let (text, carets) = at_carets(
            "aaaa bb cccccc\n",
            &[(0, 4), (5, 7), (8, 14)],
            EditOp::Insert("-".into()),
        );
        assert_eq!(text, "- - -\n");
        assert_eq!(carets, [(1, 1), (3, 3), (5, 5)]);
    }

    #[test]
    fn backspace_runs_at_every_caret() {
        let (text, _) = at_carets("ab\ncd\nef\n", &[(2, 2), (5, 5), (8, 8)], EditOp::Backspace);
        assert_eq!(text, "a\nc\ne\n");
    }

    /// Two carets on one line must not comment it out twice — the second pass
    /// would toggle it straight back in.
    #[test]
    fn a_line_operation_runs_once_per_line_not_once_per_caret() {
        let (text, _) = at_carets("aa\nbb\n", &[(0, 0), (1, 1)], EditOp::DuplicateLines);
        assert_eq!(text, "aa\naa\nbb\n");
        // Carets on separate lines each get their own copy.
        let (text, _) = at_carets("aa\nbb\n", &[(0, 0), (3, 3)], EditOp::DuplicateLines);
        assert_eq!(text, "aa\naa\nbb\nbb\n");
    }

    /// Neighbouring blocks moved down would otherwise land on top of each
    /// other; they are fused into one block first.
    #[test]
    fn moving_adjacent_lines_down_does_not_lose_one() {
        let (text, _) = at_carets("a\nb\nc\n", &[(0, 0), (2, 2)], EditOp::MoveLines { down: true });
        assert_eq!(text, "c\na\nb\n");
    }

    /// A multi-caret copy joins the selections with newlines; pasting it back
    /// has to hand each caret its own line, not the whole block to all of them.
    #[test]
    fn a_paste_with_one_line_per_caret_is_split_between_them() {
        let (text, _) = at_carets(
            "..\n..\n",
            &[(0, 0), (3, 3)],
            EditOp::Paste("a\nb".into()),
        );
        assert_eq!(text, "a..\nb..\n");
        // A count that does not line up goes in whole at every caret — that is
        // what pasting a block into a column means.
        let (text, _) = at_carets(
            "..\n..\n",
            &[(0, 0), (3, 3)],
            EditOp::Paste("a\nb\nc".into()),
        );
        assert_eq!(text, "a\nb\nc..\na\nb\nc..\n");
        // One caret always takes the whole thing.
        let (text, _) = at_carets("..\n", &[(0, 0)], EditOp::Paste("a\nb".into()));
        assert_eq!(text, "a\nb..\n");
    }

    /// Tab means two different things at once when the carets disagree: a
    /// multi-line selection shifts its lines, a bare caret types a tab stop.
    /// Deciding per operation instead of per caret fused the bare carets into
    /// a selection nobody made.
    #[test]
    fn indent_is_line_scoped_per_caret_not_per_operation() {
        // Two bare carets on one line each get their own tab stop, even with
        // a multi-line selection elsewhere in the view.
        // The second caret tabs to the next stop from where it now sits, which
        // is three columns on, not four.
        let (text, _) = at_carets("ab\ncd\nef\n", &[(0, 0), (1, 1), (3, 8)], EditOp::Indent);
        assert_eq!(text, "    a   b\n    cd\n    ef\n");
        // On its own, a bare caret still types rather than indenting.
        let (text, _) = at_carets("ab\n", &[(1, 1)], EditOp::Indent);
        assert_eq!(text, "a   b\n");
    }

    /// Tab over a block shifts it and leaves it selected, so the next Tab
    /// shifts the same block again and shift+Tab takes the level back.
    #[test]
    fn indenting_a_block_keeps_it_selected() {
        let (text, carets) = at_carets("ab\ncd\nef\n", &[(0, 6)], EditOp::Indent);
        assert_eq!(text, "    ab\n    cd\n    ef\n");
        // Still the same lines: the start of a line stays at the start of it,
        // and the end moved by what went in above it.
        assert_eq!(carets, [(0, 14)]);
        let (text, carets) = at_carets("    ab\n    cd\n    ef\n", &[(0, 14)], EditOp::Outdent);
        assert_eq!(text, "ab\ncd\nef\n");
        assert_eq!(carets, [(0, 6)]);
        // A selection inside one line is a block too, for outdent: it keeps
        // its columns, less what came off the front.
        let (text, carets) = at_carets("    abcd\n", &[(6, 8)], EditOp::Outdent);
        assert_eq!(text, "abcd\n");
        assert_eq!(carets, [(2, 4)]);
    }

    /// Recasing rewrites text in place, so the selections have to survive it —
    /// otherwise one Title Case leaves nothing to press lowercase on.
    #[test]
    fn recasing_keeps_every_selection() {
        let (text, carets) = at_carets("aa bb cc", &[(0, 2), (3, 5)], EditOp::Case(Case::Upper));
        assert_eq!(text, "AA BB cc");
        assert_eq!(carets, [(0, 2), (3, 5)]);
    }

    /// Every caret encodes its own selection, and what each one wrote stays
    /// selected — so the decode that takes it back has something to act on.
    #[test]
    fn transforming_acts_at_every_caret() {
        let (text, carets) =
            at_carets("foo bar", &[(0, 3), (4, 7)], EditOp::Transform(Transform::Base64Encode));
        assert_eq!(text, "Zm9v YmFy");
        assert_eq!(carets, [(0, 4), (5, 9)]);
        // With no selection it is the word under the caret, as recasing is.
        let (text, _) = at_carets("a b", &[(0, 0)], EditOp::Transform(Transform::HexEncode));
        assert_eq!(text, "61 b");
        // Text that is not that encoding is left alone rather than mangled:
        // nothing at all to apply is `None`, which is no edit and no undo step.
        let mut doc = Document::new(None, Rope::from_str("not base64!"));
        let carets = [Caret { anchor: 0, cursor: 11, goal_col: None, primary: true }];
        let op = EditOp::Transform(Transform::Base64Decode);
        assert!(
            apply_at_carets(
                &mut doc,
                &fold::Folds::default(),
                &carets,
                &op,
                4,
                crate::user::settings::DEFAULT_WORD_SEPARATORS,
                NO_TAGS
            )
            .is_none()
        );
        assert_eq!(doc.text.to_string(), "not base64!");
    }

    /// A position inside text an edit removed has nowhere of its own to be, so
    /// it collapses to where that text began.
    #[test]
    fn positions_map_through_the_edits_that_moved_them() {
        let edits = vec![
            Edit { start: 0, removed: String::new(), inserted: "xy".into() },
            Edit { start: 6, removed: "abc".into(), inserted: "-".into() },
        ];
        // Text inserted exactly at the position does not push it along.
        assert_eq!(document::map_position(0, &edits), 0);
        // After the insertion, before the replacement: shifted by two.
        assert_eq!(document::map_position(3, &edits), 5);
        // Inside the removed run: back to where that run started.
        assert_eq!(document::map_position(5, &edits), 6);
        // Past both: shifted by the net of the two.
        assert_eq!(document::map_position(10, &edits), 10);
    }

    #[test]
    fn duplicate_lines() {
        assert_eq!(
            apply("a\nb\nc\n", 2..2, EditOp::DuplicateLines).unwrap(),
            "a\nb\nb\nc\n"
        );
        // The last line has no terminator; the copy has to bring one.
        assert_eq!(
            apply("a\nb", 2..2, EditOp::DuplicateLines).unwrap(),
            "a\nb\nb"
        );
        // A selection duplicates every line it touches.
        assert_eq!(
            apply("a\nb\nc\n", 0..3, EditOp::DuplicateLines).unwrap(),
            "a\nb\na\nb\nc\n"
        );
    }

    #[test]
    fn delete_lines() {
        assert_eq!(apply("a\nb\nc\n", 2..2, EditOp::DeleteLines).unwrap(), "a\nc\n");
        assert_eq!(apply("a\nb\nc\n", 0..3, EditOp::DeleteLines).unwrap(), "c\n");
        // Deleting the final line takes the newline before it, not after.
        assert_eq!(apply("a\nb", 2..2, EditOp::DeleteLines).unwrap(), "a");
        assert_eq!(apply("only", 0..0, EditOp::DeleteLines).unwrap(), "");
    }

    /// F9: the selected lines sorted, with the repeats gone — and with
    /// nothing selected, the file.
    /// Any of the identifier cases converts into any of the others, whichever
    /// one the text was written in.
    #[test]
    fn identifiers_recase_between_every_shape() {
        let all = |text: &str| {
            (
                recase(text, Case::Camel),
                recase(text, Case::Snake),
                recase(text, Case::Kebab),
            )
        };
        for source in ["fooBarBaz", "foo_bar_baz", "foo-bar-baz", "Foo Bar Baz"] {
            assert_eq!(
                all(source),
                ("fooBarBaz".into(), "foo_bar_baz".into(), "foo-bar-baz".into()),
                "from {source}"
            );
        }
        // A run of capitals is one word up to the last of them.
        assert_eq!(recase("HTTPServer", Case::Snake), "http_server");
        // Digits start a word of their own.
        assert_eq!(recase("utf8Text", Case::Kebab), "utf-8-text");
        // The indentation is not part of the identifier.
        assert_eq!(recase("    fooBar", Case::Snake), "    foo_bar");
        // A selection over several lines is several identifiers.
        assert_eq!(recase("fooBar\nbazQux", Case::Snake), "foo_bar\nbaz_qux");
    }

    /// Indentation is the file's own answer: converting it rewrites every
    /// line's leading whitespace and nothing else, whichever mix of tabs and
    /// spaces was there.
    #[test]
    fn indentation_converts_both_ways() {
        assert_eq!(
            apply("a\n    b\n        c\n", 0..0, EditOp::ConvertIndent { tabs: true }).unwrap(),
            "a\n\tb\n\t\tc\n"
        );
        assert_eq!(
            apply("a\n\tb\n\t\tc\n", 0..0, EditOp::ConvertIndent { tabs: false }).unwrap(),
            "a\n    b\n        c\n"
        );
        // A tab counts as the columns it covers, not as one character.
        assert_eq!(
            apply("\t  x\n", 0..0, EditOp::ConvertIndent { tabs: false }).unwrap(),
            "      x\n"
        );
        // Text that is already written that way is not rewritten.
        assert!(apply("    a\n", 0..0, EditOp::ConvertIndent { tabs: false }).is_none());
    }

    #[test]
    fn sorting_lines_sorts_and_uniques() {
        assert_eq!(
            apply("b\na\nb\nc\n", 0..8, EditOp::SortLines).unwrap(),
            "a\nb\nc\n"
        );
        // Nothing selected is the whole document, caret or no caret.
        assert_eq!(
            apply("b\na\nb\n", 2..2, EditOp::SortLines).unwrap(),
            "a\nb\n"
        );
        // A file that ends without a terminator still does.
        assert_eq!(apply("b\na", 0..0, EditOp::SortLines).unwrap(), "a\nb");
        // Already sorted and already unique is nothing to do.
        assert!(apply("a\nb\n", 0..0, EditOp::SortLines).is_none());
        // One line is nothing to sort.
        assert!(apply("only\n", 0..0, EditOp::SortLines).is_none());
    }

    #[test]
    fn move_lines() {
        let up = EditOp::MoveLines { down: false };
        let down = EditOp::MoveLines { down: true };
        assert_eq!(apply("a\nb\nc\n", 2..2, up).unwrap(), "b\na\nc\n");
        assert_eq!(apply("a\nb\nc\n", 0..0, down).unwrap(), "b\na\nc\n");
        // At the edges there is nothing to swap with.
        assert!(apply("a\nb\n", 0..0, EditOp::MoveLines { down: false }).is_none());
        assert!(apply("a\nb", 2..2, EditOp::MoveLines { down: true }).is_none());
        // Moving into a last line that has no terminator keeps it that way.
        assert_eq!(
            apply("a\nb", 0..0, EditOp::MoveLines { down: true }).unwrap(),
            "b\na"
        );
        assert_eq!(
            apply("a\nb", 2..2, EditOp::MoveLines { down: false }).unwrap(),
            "b\na"
        );
        // CRLF survives the swap.
        assert_eq!(
            apply("a\r\nb\r\n", 3..3, EditOp::MoveLines { down: false }).unwrap(),
            "b\r\na\r\n"
        );
    }

    /// A selection becomes one caret per line it covers, at the end of each —
    /// and it is per caret, so two selections give the lines of both.
    #[test]
    fn a_selection_splits_into_a_caret_on_every_line() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded {
                path: std::env::temp_dir().canonicalize().unwrap().join("split-lines.rs"),
                text: "one\ntwo\nthree\nfour\n".into(),
                disk: None,
            },
            &w,
        );
        let tab = state.win().tabs[0].id;
        // From the middle of "one" to the middle of "three".
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: 1,
            cursor: 10,
            goal_col: None,
            primary: true,
        }]);
        state.apply(Action::SplitIntoLines { tab }, &w);
        let ends: Vec<usize> = state.views[&tab].carets().iter().map(|c| c.cursor).collect();
        // End of "one", end of "two", and where the selection stopped.
        assert_eq!(ends, [3, 7, 10]);
        assert!(
            state.views[&tab].carets().iter().all(|c| !c.has_selection()),
            "the selection is spent on making the carets"
        );
    }

    /// A line moved past one that reads the same still moves. The swap has no
    /// text to splice — the two lines are identical — and the caret used to
    /// stop dead there: every further press asked for the same no-op, so it
    /// could not be walked out of a run of blank or repeated lines.
    #[test]
    fn a_line_moved_past_its_twin_still_moves() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("move-lines-twins.rs");
        state.apply(
            Action::FileLoaded {
                path,
                text: "a\nx\nx\nx\nb\n".into(),
                disk: None,
            },
            &w,
        );
        let tab = state.win().tabs[0].id;
        // On the last of the three identical lines.
        let at = state.docs[state.views[&tab].doc].text.line_to_char(3);
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: at,
            cursor: at,
            goal_col: None,
            primary: true,
        }]);

        let line_of = |state: &AppState, tab: TabId| {
            let view = &state.views[&tab];
            state.docs[view.doc].text.char_to_line(view.cursor())
        };
        for expected in [2, 1, 0] {
            state.apply(
                Action::Edit {
                    tab,
                    op: EditOp::MoveLines { down: false },
                },
                &w,
            );
            assert_eq!(line_of(&state, tab), expected, "the caret kept going up");
        }
        // The text is what it was until the line actually passes a different
        // one, and then it is the swap and nothing else.
        assert_eq!(state.docs[state.views[&tab].doc].text.to_string(), "x\na\nx\nx\nb\n");
    }

    /// The rule the editor is built on: a path has one buffer, however many
    /// views are looking at it. Opening it again finds the tab it is already
    /// in; cloning gives a second view, never a second rope; and an edit made
    /// through either is the same edit, because there is only one document to
    /// make it to.
    #[test]
    fn one_file_is_one_buffer_however_many_views_it_has() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("one-buffer-test.rs");

        let loaded = |text: &str| Action::FileLoaded {
            path: path.clone(),
            text: text.to_string(),
            disk: None,
        };
        state.apply(loaded("fn main() {}\n"), &w);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.win().tabs.len(), 1);

        // A read that raced another way in does not become a second buffer.
        state.apply(loaded("something else\n"), &w);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.win().tabs.len(), 1);

        // Neither does opening it again: that is the tab it is already in.
        state.apply(Action::OpenPath(path.clone()), &w);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.win().tabs.len(), 1);

        // A clone is a second view onto the one rope.
        state.apply(Action::CloneTab(0), &w);
        assert_eq!(state.win().tabs.len(), 2);
        assert_eq!(state.docs.len(), 1);
        let first = state.win().tabs[0].id;
        let second = state.win().tabs[1].id;
        assert_eq!(state.views[&first].doc, state.views[&second].doc);

        // So an edit through one is the text of the other, and the two keep
        // their own carets doing it.
        state.apply(
            Action::Edit {
                tab: first,
                op: EditOp::Insert("x".into()),
            },
            &w,
        );
        let doc = state.views[&first].doc;
        assert!(state.docs[doc].text.to_string().starts_with('x'));
        assert_ne!(state.views[&first].cursor(), state.views[&second].cursor());

        // And closing one view leaves the file open in the other.
        state.apply(Action::CloseTab(1), &w);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.doc_by_path(&path), Some(doc));
    }

    /// The line ending is read off the file rather than assumed, a newline
    /// typed into a CRLF file is a CRLF, and choosing one from the status bar
    /// rewrites the rest as one undoable change.
    #[test]
    fn a_file_keeps_the_line_endings_it_arrived_with_until_told_otherwise() {
        use crate::state::document::LineEnding;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        // As if read off disk.
        {
            let d = state.docs.get_mut(doc).unwrap();
            d.text = Rope::from_str("one\r\ntwo\r\n");
            d.line_ending = LineEnding::detect(&d.text);
        }
        assert_eq!(state.docs.get(doc).unwrap().line_ending, LineEnding::Crlf);

        // A newline typed into it is the file's own terminator, not "\n".
        let at = 3;
        state
            .views
            .get_mut(&tab)
            .unwrap()
            .set_carets(vec![Caret { anchor: at, cursor: at, goal_col: None, primary: true }]);
        state.apply(Action::Edit { tab, op: EditOp::Newline }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "one\r\n\r\ntwo\r\n"
        );

        // And converting rewrites every one of them, as one undo.
        let undos = state.docs.get(doc).unwrap().history.steps().len();
        state.apply(
            Action::SetLineEnding { view: tab, ending: LineEnding::Lf },
            &w,
        );
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "one\n\ntwo\n");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), undos + 1);

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "one\r\n\r\ntwo\r\n"
        );

        // Converting a file that already ends its lines that way changes
        // nothing, and does not dirty it with a transaction that does nothing.
        let undos = state.docs.get(doc).unwrap().history.steps().len();
        state.apply(
            Action::SetLineEnding { view: tab, ending: LineEnding::Crlf },
            &w,
        );
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), undos);
    }

    /// Typing the `>` that finishes an opening tag writes the closing one and
    /// leaves the caret between them — at every caret, and only where what is
    /// there really is an opening tag.
    #[test]
    fn typing_the_end_of_a_tag_closes_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().auto_close_tags = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        let typed = |state: &mut AppState, text: &str| {
            for c in text.chars() {
                state.apply(
                    Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                    &w,
                );
            }
        };
        typed(&mut state, "<div class=\"a\">");
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "<div class=\"a\"></div>"
        );
        // Between the two, which is where the next thing goes.
        assert_eq!(state.view(tab).unwrap().cursor(), 15);
        // So typing on carries on inside it.
        typed(&mut state, "hi");
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "<div class=\"a\">hi</div>"
        );
    }

    /// The things that are not an opening tag, and are left alone: a closing
    /// tag, a comment, a self-closing tag, a void element, a `>` inside a
    /// quoted attribute — and everything when the setting is off.
    #[test]
    fn what_is_not_an_opening_tag_is_not_closed() {
        let text = Rope::from_str("");
        let _ = text;
        let at_end = |line: &str| {
            let rope = Rope::from_str(line);
            open_tag_before(&rope, rope.len_chars())
        };

        assert_eq!(at_end("<div"), Some("div".into()));
        assert_eq!(at_end("<my-component v-if=\"x\""), Some("my-component".into()));
        assert_eq!(at_end("  <Foo bar={baz}"), Some("Foo".into()));

        assert_eq!(at_end("</div"), None, "a closing tag");
        assert_eq!(at_end("<!-- note"), None, "a comment");
        assert_eq!(at_end("<?php"), None, "a processing instruction");
        assert_eq!(at_end("<br/"), None, "already self-closing");
        assert_eq!(at_end("<br"), None, "a void element");
        assert_eq!(at_end("<input type=\"text\""), None, "also a void element");
        assert_eq!(at_end("<a href=\"x>y"), None, "inside a quoted value");
        assert_eq!(at_end("<div>text"), None, "the tag already closed");
        assert_eq!(at_end("plain text"), None, "no tag at all");

        // Off is off.
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().auto_close_tags = false;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        for c in "<div>".chars() {
            state.apply(
                Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                &w,
            );
        }
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "<div>");
    }

    /// Typing the `/` of a `</` asks which tag is still open and writes the
    /// rest of the answer, leaving the caret past it.
    #[test]
    fn typing_a_closing_tag_finishes_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().auto_close_tags = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let text = |state: &AppState| state.docs.get(doc).unwrap().text.to_string();
        let set = |state: &mut AppState, at: usize| {
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
                anchor: at,
                cursor: at,
                goal_col: None,
                primary: true,
            }]);
        };

        state.apply(Action::Edit { tab, op: EditOp::Paste("<ul><li>one".into()) }, &w);
        set(&mut state, 11);
        for c in "</".chars() {
            state.apply(Action::Edit { tab, op: EditOp::Insert(c.to_string()) }, &w);
        }
        assert_eq!(text(&state), "<ul><li>one</li>");
        assert_eq!(state.view(tab).unwrap().cursor(), 16);

        // And again: the `<li>` is spent, so the next one asks about the list.
        for c in "</".chars() {
            state.apply(Action::Edit { tab, op: EditOp::Insert(c.to_string()) }, &w);
        }
        assert_eq!(text(&state), "<ul><li>one</li></ul>");

        // Nothing open, nothing written — the `/` is just a `/`.
        state.apply(Action::Edit { tab, op: EditOp::Insert("</".into()) }, &w);
        assert_eq!(text(&state), "<ul><li>one</li></ul></");
    }

    /// Close Tag writes the same answer from wherever the caret has got to,
    /// at every caret, and says nothing where nothing is open.
    #[test]
    fn close_tag_closes_what_is_still_open() {
        let at_end = |text: &str| {
            let rope = Rope::from_str(text);
            unclosed_tag_before(&rope, rope.len_chars(), 20_000)
        };

        assert_eq!(at_end("<div>"), Some("div".into()));
        assert_eq!(at_end("<ul><li>one"), Some("li".into()));
        assert_eq!(at_end("<ul><li>one</li>"), Some("ul".into()));
        assert_eq!(at_end("<ul><li>one</li></ul>"), None, "all of it closed");
        assert_eq!(at_end("<br><div>x"), Some("div".into()), "a void element");
        assert_eq!(at_end("<div><img/>x"), Some("div".into()), "self-closing");
        assert_eq!(at_end("plain text"), None);
        // The tag being typed is not a tag that has been passed.
        assert_eq!(at_end("<div><span"), Some("div".into()));
        // And a search that would have to read further than it may finds
        // nothing rather than paying for it.
        assert_eq!(unclosed_tag_before(&Rope::from_str("<div>xxxxxxxxxx"), 15, 4), None);

        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("<a>x\n<b>y\nplain".into()) }, &w);
        // One caret at the end of each line: two answers and one silence.
        state.views.get_mut(&tab).unwrap().set_carets(vec![
            Caret { anchor: 4, cursor: 4, goal_col: None, primary: true },
            Caret { anchor: 9, cursor: 9, goal_col: None, primary: false },
            Caret { anchor: 15, cursor: 15, goal_col: None, primary: false },
        ]);
        state.apply(Action::Edit { tab, op: EditOp::CloseTag }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "<a>x</a>\n<b>y</b>\nplain"
        );
    }

    /// A caret in a tag name finds the name that answers it — forwards from an
    /// opening tag, backwards from a closing one, through the nesting, and
    /// nowhere else.
    #[test]
    fn a_caret_in_a_tag_name_finds_its_partner() {
        let text = Rope::from_str("<ul>\n  <li>a</li>\n</ul>\n");
        let pair = |at: usize| tag_pair(&text, at, 20_000);

        // In `ul`, either end of the name.
        assert_eq!(pair(2), Some(((1, 3), (20, 22))));
        assert_eq!(pair(3), Some(((1, 3), (20, 22))));
        // And from the closing one, the same pair the other way round.
        assert_eq!(pair(21), Some(((20, 22), (1, 3))));
        // The inner one is its own pair, not the outer one's.
        assert_eq!(pair(9), Some(((8, 10), (14, 16))));

        // Not in a name: in the text, on the `<`, out among the attributes.
        assert_eq!(pair(11), None, "in the text");
        assert_eq!(pair(0), None, "before the `<`");
        assert_eq!(
            tag_pair(&Rope::from_str("<div class=\"a\">x</div>"), 8, 20_000),
            None,
            "in an attribute"
        );
        // A tag that answers itself has no partner to point at.
        assert_eq!(tag_pair(&Rope::from_str("<br/>"), 2, 20_000), None);
        assert_eq!(tag_pair(&Rope::from_str("<img src=\"x\">"), 2, 20_000), None);
        // Unclosed is unmarked, and so is a partner further away than the
        // search may read.
        assert_eq!(tag_pair(&Rope::from_str("<div>x"), 2, 20_000), None);
        assert_eq!(tag_pair(&text, 2, 4), None);

        // A pair inside a string is still a pair: this reads text, not syntax.
        let jsx = Rope::from_str("const s = \"<b>hi</b>\";");
        assert_eq!(tag_pair(&jsx, 12, 20_000), Some(((12, 13), (18, 19))));
    }

    /// Swap Quotes turns every quoted run on the lines the carets touch the
    /// other way round, and pressing it again brings the line back.
    #[test]
    fn swapping_quotes_swaps_the_runs_and_comes_back() {
        assert_eq!(swapped_quotes("let a = \"x\";").unwrap(), "let a = 'x';");
        assert_eq!(swapped_quotes("let a = 'x';").unwrap(), "let a = \"x\";");
        // Two runs on a line are two runs.
        assert_eq!(swapped_quotes("f(\"a\", \"b\")").unwrap(), "f('a', 'b')");
        // What is inside says the same thing afterwards: an escape that is no
        // longer needed goes, and a quote that now needs one gets it.
        assert_eq!(swapped_quotes("\"say \\\"hi\\\"\"").unwrap(), "'say \"hi\"'");
        assert_eq!(swapped_quotes("\"it's\"").unwrap(), "'it\\'s'");
        assert_eq!(swapped_quotes("'it\\'s'").unwrap(), "\"it's\"");
        // A quote with no partner on its line is left where it is, and a line
        // with nothing to swap is not an edit at all.
        assert_eq!(swapped_quotes("don't"), None);
        assert_eq!(swapped_quotes("plain text"), None);
        assert_eq!(swapped_quotes("\\\"escaped"), None);

        // Line-scoped and multi-caret: one caret per line, both lines swapped,
        // and the third line untouched because nothing is on it to swap.
        let (text, _) = at_carets(
            "a = \"one\"\nb = 'two'\nplain\n",
            &[(2, 2), (12, 12), (22, 22)],
            EditOp::SwapQuotes,
        );
        assert_eq!(text, "a = 'one'\nb = \"two\"\nplain\n");

        // A selection spanning lines does all of them, once each.
        let (text, _) = at_carets("a = \"1\"\nb = \"2\"\n", &[(0, 12)], EditOp::SwapQuotes);
        assert_eq!(text, "a = '1'\nb = '2'\n");
    }

    /// A moved file is the same buffer somewhere else: the rope, the undo
    /// history and the carets all stay, the path changes, and the next save
    /// goes to the new place rather than writing the old file back into
    /// existence.
    #[test]
    fn a_renamed_file_takes_its_buffer_with_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let old = PathBuf::from("/p/src/old.txt");
        let doc = state
            .docs
            .insert(Document::new(Some(old.clone()), Rope::from_str("body\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("edited ".into()) }, &w);
        let undos = state.docs.get(doc).unwrap().history.steps().len();

        let new = PathBuf::from("/p/src/new.rs");
        state.apply(
            Action::PathMoved { from: old.clone(), to: new.clone() },
            &w,
        );

        // Same document, not a second one.
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.doc_by_path(&new), Some(doc));
        assert_eq!(state.doc_by_path(&old), None);
        // Everything in it survived the move.
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "edited body\n");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), undos);
        assert!(state.docs.get(doc).unwrap().is_dirty(), "still unsaved work");
        // And the name decides the language again.
        assert_eq!(state.docs.get(doc).unwrap().language, Language::Rust);
        // The tab is still the tab, showing the new name.
        assert_eq!(state.win().tabs.len(), 1);
        assert_eq!(state.docs.get(doc).unwrap().title(), "new.rs");
    }

    /// Two tabs saying `index.js` say where they are instead. Each says as
    /// much of the folder above it as it takes to be told from the others, and
    /// no more — the sidebar's rule for roots, on the bar.
    #[test]
    fn tabs_that_share_a_name_say_where_they_are() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let open = |state: &mut AppState, path: &str| {
            state.apply(
                Action::FileLoaded {
                    path: PathBuf::from(path),
                    text: "x\n".into(),
                    disk: None,
                },
                &w,
            );
        };

        open(&mut state, "/p/src/index.js");
        assert_eq!(state.tab_label(Path::new("/p/src/index.js")), "index.js");

        // The second one arrives, and both names grow by exactly one folder.
        open(&mut state, "/p/something/index.js");
        assert_eq!(state.tab_label(Path::new("/p/src/index.js")), "src/index.js");
        assert_eq!(
            state.tab_label(Path::new("/p/something/index.js")),
            "something/index.js"
        );

        // A name nobody shares is left as short as it can be.
        open(&mut state, "/p/main.rs");
        assert_eq!(state.tab_label(Path::new("/p/main.rs")), "main.rs");

        // A third whose *parent* is called `src` too keeps going until it is
        // its own, and takes only the one it collides with along.
        open(&mut state, "/other/src/index.js");
        assert_eq!(
            state.tab_label(Path::new("/p/src/index.js")),
            "p/src/index.js"
        );
        assert_eq!(
            state.tab_label(Path::new("/other/src/index.js")),
            "other/src/index.js"
        );
        assert_eq!(
            state.tab_label(Path::new("/p/something/index.js")),
            "something/index.js"
        );

        // And what a tab is actually painted with is that name.
        let title = |state: &AppState, path: &str| {
            let tab = state
                .win()
                .tabs
                .iter()
                .find(|tab| {
                    state.doc_of(tab.id).and_then(|d| d.path.as_deref()) == Some(Path::new(path))
                })
                .expect("no tab for that path");
            tab.content.title(&crate::ui::Ctx {
                state,
                tab: Some(tab.id),
                is_active_tab: false,
            })
        };
        assert_eq!(title(&state, "/p/src/index.js"), "p/src/index.js");
        assert_eq!(title(&state, "/p/main.rs"), "main.rs");
    }

    /// The branch is a fact about the folder a file is in: asked once however
    /// many files in it are open, answered for all of them, and asked again
    /// when one of them moves somewhere else.
    #[test]
    fn the_branch_is_asked_once_per_folder_and_answers_every_file_in_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        for name in ["a.rs", "b.rs"] {
            state.apply(
                Action::FileLoaded {
                    path: PathBuf::from(format!("/p/src/{name}")),
                    text: "x\n".into(),
                    disk: None,
                },
                &w,
            );
        }
        assert_eq!(
            state.git_asks.len(),
            1,
            "two files in one folder is one question"
        );

        state.apply(
            Action::GitBranch {
                dir: PathBuf::from("/p/src"),
                branch: Some("master".into()),
            },
            &w,
        );
        assert!(state.git_asks.is_empty());
        for doc in state.docs.values() {
            assert_eq!(doc.git_branch.as_deref(), Some("master"));
        }

        // Moved into somewhere else: what was true of where it was is not a
        // fact about where it is, so it says nothing until the answer lands.
        state.apply(
            Action::PathMoved {
                from: PathBuf::from("/p/src/a.rs"),
                to: PathBuf::from("/other/a.rs"),
            },
            &w,
        );
        let moved = state.doc_by_path(Path::new("/other/a.rs")).unwrap();
        assert_eq!(state.docs[moved].git_branch, None);
        assert!(state.git_asks.contains(Path::new("/other")));
        // The file that did not move is not touched.
        let stayed = state.doc_by_path(Path::new("/p/src/b.rs")).unwrap();
        assert_eq!(state.docs[stayed].git_branch.as_deref(), Some("master"));
    }

    /// Renaming a folder retargets everything under it — buffers, the roots the
    /// sidebar shows, and the folders it has expanded. A tab left pointing
    /// inside a directory that no longer exists is a save that recreates it.
    #[test]
    fn renaming_a_folder_carries_everything_under_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.win_mut().workspace = Some(PathBuf::from("/p"));
        state.win_mut().tree.reset(PathBuf::from("/p"));
        for dir in ["/p/src", "/p/src/deep"] {
            state.win_mut().tree.expand(&Place::new("/p", dir));
        }
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new("/p", "/p/src/deep/a.rs")]);

        let a = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/src/deep/a.rs")),
            Rope::from_str("a\n"),
        ));
        let outside = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/other/b.rs")),
            Rope::from_str("b\n"),
        ));
        state.open_doc_tab(a);
        state.open_doc_tab(outside);

        state.apply(
            Action::PathMoved {
                from: PathBuf::from("/p/src"),
                to: PathBuf::from("/p/lib"),
            },
            &w,
        );

        assert_eq!(
            state.docs.get(a).unwrap().path.as_deref(),
            Some(Path::new("/p/lib/deep/a.rs"))
        );
        // A file that was not under it is not touched.
        assert_eq!(
            state.docs.get(outside).unwrap().path.as_deref(),
            Some(Path::new("/p/other/b.rs"))
        );
        // The sidebar followed too, so the folder does not fold itself up.
        let tree = &state.win().tree;
        assert!(tree.is_expanded(Path::new("/p"), Path::new("/p/lib")));
        assert!(tree.is_expanded(Path::new("/p"), Path::new("/p/lib/deep")));
        assert!(!tree.is_expanded(Path::new("/p"), Path::new("/p/src")));
        assert_eq!(tree.selection(), [Place::new("/p", "/p/lib/deep/a.rs")]);
    }

    /// Save As moves the buffer rather than opening a second one, and writing
    /// over a file that is already open makes the two into one.
    #[test]
    fn save_as_moves_the_buffer_and_never_leaves_two_of_them() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        let one = PathBuf::from("/p/one.txt");
        let two = PathBuf::from("/p/two.txt");
        let a = state
            .docs
            .insert(Document::new(Some(one.clone()), Rope::from_str("first\n")));
        let b = state
            .docs
            .insert(Document::new(Some(two.clone()), Rope::from_str("second\n")));
        state.open_doc_tab(a);
        let first = state.active_tab_id().unwrap();
        state.open_doc_tab(b);
        let second = state.active_tab_id().unwrap();
        assert_eq!(state.win().tabs.len(), 2);
        // The view that is about to be moved onto the other rope has a fold in
        // it, measured against the text it is losing.
        state
            .views
            .get_mut(&second)
            .unwrap()
            .folds
            .fold(&Rope::from_str("second\nx\ny\n"), 1, 0, 1);
        assert!(!state.views[&second].folds.is_empty());

        // Save the first one over the second: one path, so one buffer.
        state.apply(Action::SavedAs { doc: a, path: two.clone(), disk: None }, &w);

        assert_eq!(state.docs.len(), 1, "not two documents for one path");
        assert_eq!(state.doc_by_path(&two), Some(a));
        assert_eq!(state.doc_by_path(&one), None);
        assert_eq!(state.docs.get(a).unwrap().text.to_string(), "first\n");
        assert!(!state.docs.get(a).unwrap().is_dirty(), "just written out");
        // Both tabs are still there, and both now show the one rope.
        assert_eq!(state.win().tabs.len(), 2);
        for tab in state.win().tabs.iter() {
            assert_eq!(state.views.get(&tab.id).unwrap().doc, a);
        }
        // And the folds of the view that changed rope went with the rope they
        // were measured in: a range carried across would hide lines of a file
        // nobody folded. The other view keeps its own.
        assert!(state.views[&second].folds.is_empty());
        assert!(state.views[&first].folds.is_empty());
    }

    /// And that nothing came back about *that file*, which is what a
    /// notification about a file nobody changed is worth.
    ///
    /// Not that the channel stayed empty: it carries every worker's replies,
    /// and `Workers::new` starts the highlighter, which announces the syntax
    /// set as soon as it has parsed it. Whether those two hundred definitions
    /// land inside the quarter second a test watches is a race with how busy
    /// the machine is — which is why "nothing at all" failed on an idle one and
    /// passed under a full test run. So the traffic that is not about this path
    /// is drained and ignored, and only an answer about the file counts.
    fn quiet(rx: &crossbeam_channel::Receiver<Action>, about: &std::path::Path) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return true;
            }
            let Ok(action) = rx.recv_timeout(left) else {
                return true;
            };
            let named = match &action {
                Action::FileLoaded { path, .. }
                | Action::FileReloaded { path, .. }
                | Action::FileDiffers { path, .. }
                | Action::FileFailed { path, .. }
                | Action::FileIsBinary { path }
                | Action::FileMark { path, .. }
                | Action::FileSaved { path, .. }
                | Action::SaveFailed { path, .. } => path == about,
                // An error is nobody's background chatter: whichever file it is
                // about, a test that expects silence did not expect it.
                Action::Error(_) => true,
                _ => false,
            };
            if named {
                return false;
            }
        }
    }

    /// A save of ours in flight is not re-read, even when the watcher has just
    /// admitted it lost track. The file is half written by definition, and its
    /// own reply is about to say what it holds.
    #[test]
    fn losing_track_does_not_read_a_file_we_are_in_the_middle_of_writing() {
        let dir = std::env::temp_dir().join(format!("te-lost-saving-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = path.canonicalize().unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("mine\n")));
        state.open_doc_tab(doc);
        state.saving.insert(path.clone(), state.docs[doc].history.state());

        state.apply(Action::FsLostTrack, &w);
        // The tree relists — that is what losing track means — but nothing
        // answers about the file being written.
        // Only about *this* file: losing track also asks about the editor's
        // own files, which is the point of it.
        let mut answered = false;
        while let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
            answered |= match &action {
                Action::FileReloaded { path: at, .. } | Action::FileDiffers { path: at, .. } => {
                    *at == path
                }
                _ => false,
            };
            state.apply(action, &w);
        }
        assert!(!answered, "a file we are in the middle of writing was read");
        assert_eq!(state.docs[doc].text.to_string(), "mine\n");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A watcher that lost events says so, and what is on screen is asked
    /// again — the files that are open and the folders the tree shows. The
    /// kernel's queue overflows under a checkout or an unpack, and everything
    /// derived from the events that were dropped is a guess until something
    /// asks; nothing else ever will.
    #[test]
    fn a_watcher_that_lost_track_asks_again_for_what_is_on_screen() {
        let dir = std::env::temp_dir().join(format!("te-lost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = path.canonicalize().unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("on disk\n")));
        state.open_doc_tab(doc);

        // Changed while the watcher was not looking: no event will ever name
        // it, and the buffer would sit on text that is no longer the file.
        std::fs::write(&path, "changed while nobody looked\n").unwrap();
        state.apply(Action::FsLostTrack, &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state.docs[doc].text.to_string() == "changed while nobody looked\n"
            }),
            "the buffer was left on a version of the file that is gone"
        );

        // And a second one, with nothing having changed, says nothing about
        // that file: asking again is not the same as reloading. (It does ask
        // about the editor's own files, which is the other half of what losing
        // track means, so this looks only at the one that matters here.)
        state.apply(Action::FsLostTrack, &w);
        let mut answered = false;
        while let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
            answered |= match &action {
                Action::FileReloaded { path: at, .. } | Action::FileDiffers { path: at, .. } => {
                    *at == path
                }
                _ => false,
            };
        }
        assert!(!answered, "asking again answered a file that did not change");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A file changed by something else follows the disk when nothing here
    /// would be lost, and asks when something would — once per change, and only
    /// when the file really did change.
    #[test]
    fn a_file_changed_underneath_asks_only_when_there_is_work_to_lose() {
        let dir = std::env::temp_dir().join(format!("te-conflict-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = path.canonicalize().unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("on disk\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        // Clean: it follows the disk, and asks nothing.
        std::fs::write(&path, "theirs\n").unwrap();
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state.docs[doc].text.to_string() == "theirs\n"
            }),
            "an untouched buffer did not follow the disk"
        );
        assert!(state.win().dialog.is_none(), "nothing to lose, nothing to ask");
        assert!(state.conflicts.is_empty());

        // A notification about a file nobody changed is not a change. This is
        // the whole of it: the buffer is edited, so there would be something to
        // lose — and there is still nothing to ask, because the file is what
        // this buffer last read.
        state.apply(Action::Edit { tab, op: EditOp::Paste("mine".into()) }, &w);
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(quiet(&rx, &path), "a file that did not change asked the user a question");
        assert!(state.win().dialog.is_none());

        // Dirty and really changed: it asks, and the answer that loses nothing
        // is the default.
        std::fs::write(&path, "theirs again\n").unwrap();
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(pump(&mut state, &w, &rx, |state| state.win().dialog.is_some()));
        let dialog = state.win().dialog.as_ref().expect("it asks");
        assert_eq!(dialog.buttons.len(), 2);
        assert_eq!(dialog.default, dialog.cancel, "Enter and Escape both keep the work");

        // A second event about the same change does not ask again.
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(pump(&mut state, &w, &rx, |state| state.win().dialog.is_some()));

        // "Keep Mine" leaves the buffer alone and lets the *next* change ask.
        state.apply(Action::AnswerDialog(1), &w);
        assert!(state.win().dialog.is_none());
        assert!(state.conflicts.is_empty());
        assert_eq!(state.docs[doc].text.to_string(), "minetheirs\n");

        std::fs::write(&path, "theirs once more\n").unwrap();
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| state.win().dialog.is_some()),
            "a new change is a new question"
        );

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A folder shown by a window that is not the focused one still keeps up.
    ///
    /// The watches are the union of every window's, so events arrive for
    /// folders the window in front is not showing — and the listing they
    /// correct is shared, so one relist answers for all of them. Asking only
    /// the focused window left the other one drawing rows for files that were
    /// no longer there.
    #[test]
    fn a_folder_shown_by_another_window_is_relisted_too() {
        let dir = std::env::temp_dir().join(format!("te-twowin-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("one.txt"), "one\n").unwrap();
        let dir = dir.canonicalize().unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        // The second window is the one showing the folder; the first is
        // focused and shows nothing.
        state.apply(Action::NewWindow, &w);
        let windows: Vec<WindowId> = state.windows.iter().map(|win| win.id).collect();
        assert_eq!(windows.len(), 2);
        state.window = windows[1];
        state.win_mut().tree.reset(dir.clone());
        state.window = windows[0];

        // Something appears in it while the other window is in front.
        std::fs::write(dir.join("two.txt"), "two\n").unwrap();
        state.apply(Action::FsChanged(vec![dir.join("two.txt")]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state.tree_cache.listings.get(&dir).is_some_and(|listing| {
                    listing.entries.iter().any(|entry| entry.name == "two.txt")
                })
            }),
            "the window behind is still drawing the folder as it was"
        );

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A file that was deleted is not read back, and says nothing.
    ///
    /// The watcher reports the deletion like any other change; the buffer keeps
    /// what it has, and the row goes from the tree. What must not happen is an
    /// error in front of the user about a file they just deleted — and the
    /// question of whether it is still there is not asked on the UI thread at
    /// all, since the worker is about to open it anyway.
    #[test]
    fn a_deleted_file_is_not_read_back_and_says_nothing() {
        let dir = std::env::temp_dir().join(format!("te-deleted-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gone.txt");
        std::fs::write(&path, "here\n").unwrap();
        let path = path.canonicalize().unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("here\n")));
        state.open_doc_tab(doc);
        // It has been read once, so the editor knows what it held.
        state.docs[doc].disk = Some(crate::workers::fs::mark("here\n"));

        crate::workers::delete::file(&path).unwrap();
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(quiet(&rx, &path), "a deleted file was answered");
        assert_eq!(state.docs[doc].text.to_string(), "here\n", "the buffer kept it");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A read that was already on its way when the user saved does not land on
    /// top of the save.
    ///
    /// The triage will not ask for a read while a write is in flight, but a
    /// read asked for a moment *before* the save can still be in the worker
    /// when it goes out. What it found is the file as it was before our write,
    /// so following it would put the buffer back to what the disk is about to
    /// stop holding — and would leave the file and the buffer disagreeing about
    /// which is which.
    #[test]
    fn an_answer_that_crossed_a_save_of_ours_is_dropped() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("mine".into()) }, &w);
        let mine = state.docs[doc].text.to_string();

        // The save goes out; the reply has not come back yet.
        state.saving.insert(path.clone(), state.docs[doc].history.state());

        // A read that started before it, arriving now.
        state.apply(
            Action::FileReloaded {
                path: path.clone(),
                text: "what was on disk before\n".into(),
                disk: None,
            },
            &w,
        );
        assert_eq!(state.docs[doc].text.to_string(), mine, "the save was undone by a read");

        // And the question form of it, which would have asked about a change
        // that is ours.
        state.apply(Action::FileDiffers { path, disk: None }, &w);
        assert!(state.win().dialog.is_none(), "asked about our own save");
    }

    /// The folders a window was showing stop being watched when it closes.
    ///
    /// The watch set is the union of every window's, so a window that has gone
    /// leaves its folders in it: watched for nobody, and — since the sidebar's
    /// folders are watched for their whole contents — letting everything
    /// written in them through to be looked up and dropped.
    #[test]
    fn closing_a_window_takes_its_folders_out_of_the_watch_set() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let mine = std::env::temp_dir().join("te-win-one");
        let theirs = std::env::temp_dir().join("te-win-two");
        state.win_mut().tree.reset(mine.clone());
        state.sync_tree_watches(&w);

        state.apply(Action::NewWindow, &w);
        let second = state.window;
        state.win_mut().tree.reset(theirs.clone());
        state.sync_tree_watches(&w);
        let watched = |state: &AppState| state.watching[&WatchScope::Tree].0.clone();
        assert!(watched(&state).contains(&theirs));

        state.apply(Action::CloseWindow(second), &w);
        assert!(
            !watched(&state).contains(&theirs),
            "a window that has gone is still watching its folders"
        );
        assert!(watched(&state).contains(&mine), "and the one still open kept its own");
    }

    /// A question about work that would be lost appears in the window that
    /// window holds it, not in whichever one happens to be in front.
    ///
    /// A document is not a window's — it can be open in two of them, or in one
    /// nobody is looking at. A modal in the wrong window is a question about a
    /// file that window is not showing, answered by somebody who cannot see
    /// what they would lose.
    #[test]
    fn a_question_about_a_buffer_lands_in_the_window_holding_it() {
        let dir = std::env::temp_dir().join(format!("te-askwin-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = path.canonicalize().unwrap();

        let (w, rx) = Workers::new();
        let (mut state, _, _) = with_a_file();
        // A second window, and the file with unsaved work is open only there.
        state.apply(Action::NewWindow, &w);
        let windows: Vec<WindowId> = state.windows.iter().map(|win| win.id).collect();
        assert_eq!(windows.len(), 2);
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("on disk\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("mine".into()) }, &w);
        state.docs[doc].disk = Some(crate::workers::fs::mark("on disk\n"));
        let holder = state.window;

        // The user goes back to the first window, and the file changes.
        state.window = windows[0];
        std::fs::write(&path, "theirs\n").unwrap();
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state.win_by(holder).is_some_and(|win| win.dialog.is_some())
            }),
            "the question was not put where the work is"
        );
        assert!(
            state.win_by(windows[0]).is_some_and(|win| win.dialog.is_none()),
            "the window in front was asked about a file it is not showing"
        );
        // And answering it is still the focused window's business only in the
        // sense that the state is one: the buffer keeps its work.
        assert_eq!(state.window, windows[0], "the focus was moved by a question");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A buffer put back from the session with unsaved work in it learns what
    /// its file holds, without reading it into the buffer.
    ///
    /// Otherwise "has this file changed since?" has no answer for exactly the
    /// buffers where the question matters most, and the first thing to ask —
    /// a watcher event, or the editor noticing it lost track — is answered with
    /// a modal about a change nobody made.
    #[test]
    fn a_restored_buffer_learns_what_its_file_holds() {
        let dir = std::env::temp_dir().join(format!("te-restored-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = path.canonicalize().unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        // What the session restore does: the buffer is the text that was never
        // saved, and the disk is not read into it.
        state.restoring.insert(path.clone(), "mine, unsaved\n".into());
        state.apply(Action::PathClaimed { path: path.clone(), elsewhere: false }, &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state
                    .doc_by_path(&path)
                    .is_some_and(|id| state.docs[id].disk.is_some())
            }),
            "the buffer has no idea what its file holds"
        );

        let doc = state.doc_by_path(&path).expect("the buffer was restored");
        assert_eq!(state.docs[doc].text.to_string(), "mine, unsaved\n");
        assert!(state.docs[doc].is_dirty(), "restored work is unsaved work");
        assert_eq!(state.docs[doc].disk, Some(crate::workers::fs::mark("on disk\n")));

        // So losing track asks nothing about it: the file is what it was.
        state.apply(Action::FsLostTrack, &w);
        let mut asked = false;
        while let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
            asked |= matches!(&action, Action::FileDiffers { path: at, .. } if *at == path);
            state.apply(action, &w);
        }
        assert!(!asked, "asked about a file that is exactly what it was");
        assert!(state.win().dialog.is_none());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A write of ours is recognised by what is in the file, not by a clock.
    ///
    /// A buffer going to disk is settled by the save itself: while the write is
    /// in flight nothing reads that path, and the reply says what it holds.
    /// Everything else is decided by reading and comparing — which is what a
    /// two-second window could never do: a notification delivered late made the
    /// editor read its own write back over the user, and a hand edit landing
    /// inside the window was swallowed as if it had been ours.
    #[test]
    fn a_write_of_ours_is_recognised_by_what_is_in_the_file() {
        let dir = std::env::temp_dir().join(format!("te-selfwrite-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notes.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = path.canonicalize().unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("on disk\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("mine".into()) }, &w);

        // A save of this buffer, still in flight: the file is being written by
        // us, and reading it now would answer about neither version.
        state.saving.insert(path.clone(), state.docs[doc].history.state());
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(quiet(&rx, &path), "a write of ours still in flight was read back");
        assert!(state.win().dialog.is_none(), "our own save is not news");
        state.saving.remove(&path);

        // What the editor writes for itself says what it wrote, so the
        // notification that follows finds the mark waiting for it rather than a
        // stopwatch that may already have run out.
        let ours = "{\"enabled\": false}\n";
        state.apply(
            Action::UserFileWritten { path: path.clone(), mark: crate::workers::fs::mark(ours) },
            &w,
        );
        assert_eq!(
            state.user_marks.get(&path).copied(),
            Some(crate::workers::fs::mark(ours)),
            "the editor does not know what it wrote"
        );

        // And a change somebody else made is a change, however soon after ours:
        // the tab has unsaved work in it, so it is asked about.
        std::fs::write(&path, "theirs\n").unwrap();
        state.apply(Action::FsChanged(vec![path.clone()]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| state.win().dialog.is_some()),
            "the file changed under the tab, unsaved work is at stake"
        );

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// Ordinary editing, taken all the way back and all the way forward
    /// again. A session's worth of the everyday operations — a word typed, a
    /// newline, a run of backspaces, a paste, an indent, a line duplicated, a
    /// forward delete, an edit at three carets — each of which is one step,
    /// then Ctrl+Z until there is nothing left and Ctrl+Y until there is
    /// nothing more.
    ///
    /// Every text the buffer passed through on the way out has to be the text
    /// it passes through on the way back, in reverse, and again on the way
    /// forward. Nothing in this file is about keeping histories across tabs or
    /// restarts; it is here because all of that machinery — the states, the
    /// weights, the runs, the ownership — sits underneath the two keys people
    /// actually press, and this is what says those two keys still work.
    #[test]
    fn everyday_editing_goes_all_the_way_back_and_all_the_way_forward() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let text = |state: &AppState| state.docs[doc].text.to_string();
        assert!(!state.docs[doc].is_dirty(), "as opened");

        // Each of these is one step: a run of the same kind of keystroke, or
        // an operation that is one action on its own.
        let steps: Vec<Vec<EditOp>> = vec![
            "hello".chars().map(|c| EditOp::Insert(c.to_string())).collect(),
            vec![EditOp::Newline],
            "world".chars().map(|c| EditOp::Insert(c.to_string())).collect(),
            vec![EditOp::Backspace, EditOp::Backspace, EditOp::Backspace],
            vec![EditOp::Paste("// pasted\n".into())],
            vec![EditOp::Indent],
            vec![EditOp::DuplicateLines],
            vec![EditOp::Delete],
            vec![EditOp::Outdent],
            vec![EditOp::ToggleComment],
        ];
        let mut passed = vec![text(&state)];
        for (n, ops) in steps.iter().enumerate() {
            for op in ops {
                state.apply(Action::Edit { tab, op: op.clone() }, &w);
            }
            assert_eq!(
                state.docs[doc].history.steps().len(),
                n + 1,
                "step {n} is one step: {:?}",
                ops.first()
            );
            passed.push(text(&state));
        }

        // An edit at three carets, which is one step like any other.
        let end = state.docs[doc].len_chars();
        let lines: Vec<usize> = (0..3)
            .map(|line| state.docs[doc].text.line_to_char(line))
            .collect();
        state.views.get_mut(&tab).unwrap().set_carets(
            lines
                .iter()
                .map(|at| Caret { cursor: *at, anchor: *at, goal_col: None, primary: *at == end })
                .collect(),
        );
        state.apply(Action::Edit { tab, op: EditOp::Insert("@".into()) }, &w);
        assert_eq!(state.docs[doc].history.steps().len(), steps.len() + 1);
        passed.push(text(&state));
        assert!(state.docs[doc].is_dirty());

        // All the way back, through every text it passed through.
        for want in passed.iter().rev().skip(1) {
            state.apply(Action::Undo { tab }, &w);
            assert_eq!(&text(&state), want, "on the way back");
        }
        assert!(
            state.docs[doc].history.steps().is_empty(),
            "and there is nothing left behind the caret"
        );
        assert!(!state.docs[doc].is_dirty(), "back at what the file holds");

        // One more press does nothing at all, and does not lose the way
        // forward.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(&text(&state), &passed[0]);

        // And all the way forward again.
        for want in passed.iter().skip(1) {
            state.apply(Action::Redo { tab }, &w);
            assert_eq!(&text(&state), want, "on the way forward");
        }
        assert!(state.docs[doc].is_dirty());
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(&text(&state), passed.last().unwrap(), "nothing more to redo");
    }

    /// A word typed is one undo, not one undo per letter. Moving the caret in
    /// the middle of it ends the run, so typing here and then over there is two
    /// things to take back, in the order they were done.
    #[test]
    fn a_run_of_typing_is_one_thing_to_undo() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let text = |state: &AppState| state.docs.get(doc).unwrap().text.to_string();

        for c in "hello".chars() {
            state.apply(
                Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                &w,
            );
        }
        assert_eq!(text(&state), "hello");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 1, "one run, one undo");

        // Enter is one action of its own, and ends the run.
        state.apply(Action::Edit { tab, op: EditOp::Newline }, &w);
        for c in "there".chars() {
            state.apply(
                Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                &w,
            );
        }
        assert_eq!(text(&state), "hello\nthere");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 3);

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(text(&state), "hello\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(text(&state), "hello");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(text(&state), "");
    }

    /// A restart is not a reason to lose what you could have taken back. The
    /// first Ctrl+Z in a tab whose stack is empty asks the worker for the file
    /// of histories, and *is* the undo that happens when it lands.
    #[test]
    fn undo_survives_a_restart() {
        let (w, _rx) = Workers::new();
        let dir = std::env::temp_dir().join("text-editor-undo-restart");
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: None },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste(" world".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        assert_eq!(state.docs[doc].text.to_string(), " worldhello\n");

        // What the editor would write on the way out, through its own file.
        let store = state.undo_histories().expect("something was edited");
        let store = crate::user::undo::decode(&store.encode());
        // An unsaved buffer's history needs no file to agree with it: its text
        // came back out of the session file, so nothing on disk is asked.
        assert!(store.get(&path).is_some());

        // A new run, the tab back with the text the session file carried —
        // which is unsaved from the first frame, the way `RestoreBuffer`
        // leaves it.
        let mut back = AppState::default();
        back.apply(
            Action::FileLoaded { path: path.clone(), text: " worldhello\n".into(), disk: None },
            &w,
        );
        let tab = back.active_tab_id().unwrap();
        let doc = back.view(tab).unwrap().doc;
        back.docs[doc].history.never_saved();
        assert!(back.docs[doc].history.is_empty(), "nothing has been typed in it yet");

        // The keystroke asks, and does nothing until the answer comes.
        back.apply(Action::Undo { tab }, &w);
        assert!(back.undo_asked);
        assert_eq!(back.docs[doc].text.to_string(), " worldhello\n");

        back.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert_eq!(
            back.docs[doc].text.to_string(),
            "hello\n",
            "the keystroke that asked is the one that happened"
        );
        // And forward again, because the redo stack came back with it.
        back.apply(Action::Redo { tab }, &w);
        assert_eq!(back.docs[doc].text.to_string(), " worldhello\n");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// Two tabs, two files, one read of `undo.bin`. The keystroke that asked
    /// for it is not the only one waiting on it: a press in another tab is a
    /// different request about a different file, and it used to be dropped on
    /// the floor when the first one displaced it.
    #[test]
    fn every_tab_waiting_on_the_read_gets_its_keystroke() {
        let (w, _rx) = Workers::new();
        let dir = std::env::temp_dir().join("text-editor-undo-two-tabs");
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.canonicalize().unwrap();
        let (one, two) = (dir.join("one.rs"), dir.join("two.rs"));

        let mut state = AppState::default();
        let mut store = crate::user::undo::Store::default();
        for path in [&one, &two] {
            state.apply(
                Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
                &w,
            );
            store.insert(
                path.clone(),
                crate::user::undo::Entry {
                    stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                    undo: vec![crate::state::history::Transaction::new(
                        crate::state::history::Carets::Anyones(vec![Caret::at(0)], vec![Caret::at(5)]),
                        vec![crate::state::document::Edit {
                            start: 0,
                            removed: String::new(),
                            inserted: "hello".into(),
                        }],
                    )],
                    redo: Vec::new(),
                },
            );
        }
        let first = state.win().tabs[0].id;
        let second = state.win().tabs[1].id;

        // Both press Ctrl+Z before the file has been read. Neither happens
        // yet, and the file is asked for once.
        state.apply(Action::Undo { tab: first }, &w);
        state.apply(Action::Undo { tab: second }, &w);
        assert!(state.undo_asked);
        assert_eq!(state.undo_pending.len(), 2);
        // And an impatient second press in a tab already waiting is the same
        // request, not another one.
        state.apply(Action::Undo { tab: first }, &w);
        assert_eq!(state.undo_pending.len(), 2, "one per view");

        state.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        for tab in [first, second] {
            let doc = state.view(tab).unwrap().doc;
            assert_eq!(
                state.docs[doc].text.to_string(),
                "\n",
                "the keystroke that asked is the keystroke that happened"
            );
        }

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The history is only ever replayed into the text it was recorded
    /// against. A buffer that is not that text keeps its empty stack rather
    /// than having splices at absolute offsets run into it.
    #[test]
    fn a_history_is_not_replayed_into_different_text() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-mismatch.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: None },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste(" world".into()) }, &w);
        let store = state.undo_histories().unwrap();

        // The same file, but somebody else's text in it: a different length is
        // enough to know this is not the buffer those offsets describe.
        let mut back = AppState::default();
        back.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "something else entirely\n".into(),
                disk: None,
            },
            &w,
        );
        let tab = back.active_tab_id().unwrap();
        let doc = back.view(tab).unwrap().doc;
        back.docs[doc].history.never_saved();
        back.apply(Action::Undo { tab }, &w);
        back.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert!(back.docs[doc].history.is_empty(), "not this buffer's history");
        assert_eq!(back.docs[doc].text.to_string(), "something else entirely\n");
    }

    /// A history no longer dies with the last view of its file. Closing a tab
    /// and opening the file again is a thing people do without thinking of it
    /// as anything, and it used to throw away every step behind the buffer —
    /// while closing the whole editor kept them.
    #[test]
    fn a_closed_tab_leaves_its_history_behind() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-closed.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        // Saved, so closing it asks nothing.
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        state.apply(Action::CloseTab(0), &w);
        assert!(state.docs.get(doc).is_none(), "the buffer went with the tab");

        // The same file again. Nothing on disk is asked: the history of a tab
        // closed this session is in hand.
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Undo { tab }, &w);
        assert!(!state.undo_asked, "answered without touching the disk");
        assert_eq!(
            state.docs[doc].text.to_string(),
            "hello\n",
            "the step behind the tab that was closed"
        );
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n");
    }

    /// Taking on a history does not change what the buffer holds, so a buffer
    /// that agreed with its file still does. The states in the history were
    /// named by another run and are renumbered as they arrive; the one the
    /// buffer is in now is the saved one.
    #[test]
    fn adopting_a_history_does_not_make_the_buffer_modified() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-adopt-clean.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        state.apply(Action::CloseTab(0), &w);

        state.apply(
            Action::FileLoaded { path: path.clone(), text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        assert!(!state.docs[doc].is_dirty(), "just opened");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        assert!(state.docs[doc].is_dirty(), "one step back from the file");
        state.apply(Action::Redo { tab }, &w);
        assert!(
            !state.docs[doc].is_dirty(),
            "and forward again is what the file holds"
        );
    }

    /// Typing in a restored tab and taking it back leaves the text exactly as
    /// the tab came back with it — which is what last night's history
    /// describes — so the next Ctrl+Z is the one that goes looking for it.
    ///
    /// It used to be the end of the road. The test was that *both* stacks were
    /// empty, and taking something back fills the other one, so a tab that had
    /// been typed in once never asked for the file at all for the rest of the
    /// session. That is the commonest way of arriving at the keystroke this
    /// whole file exists for: type, think better of it, and then wonder what
    /// you were doing yesterday.
    #[test]
    fn a_tab_typed_in_and_taken_back_still_asks_for_last_night() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-typed-and-back.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        // Typed in, and taken back. Nothing has asked for the file yet, which
        // is the ordinary state of a session where this is the first Ctrl+Z.
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        assert!(!state.undo_read, "nothing has been read");

        // The next press asks — and does nothing until the answer comes.
        state.apply(Action::Undo { tab }, &w);
        assert!(state.undo_asked, "it went looking");
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");

        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(
                        vec![Caret::at(0)],
                        vec![Caret::at(5)],
                    ),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "\n",
            "the keystroke that asked is the one that happened"
        );

        // And this session's own step is still ahead of the caret, above what
        // was taken on — two futures for one past, and the one the user made a
        // minute ago is the one they can still see the point of.
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n", "the x it typed");
    }

    /// A history is claimed by the first edit as well as by the first Ctrl+Z.
    /// Coming back to a file and typing one character before wondering what
    /// you did yesterday used to cost you yesterday: the guard would refuse
    /// the history from then on, correctly, for a text it no longer described.
    /// The first edit is the last moment the buffer still holds what the
    /// history was recorded against, so that is where it is taken.
    #[test]
    fn typing_before_undoing_does_not_cost_the_history() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-typed-first.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        // What last time left for this file, already read.
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(
                        vec![Caret::at(0)],
                        vec![Caret::at(5)],
                    ),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;
        state.undo_read = true;

        // Typed in before anything was undone.
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n");
        assert!(state.docs[doc].is_dirty());

        // One step back is the character, and the one under it is last
        // night's — the file was never asked about again.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        assert!(!state.docs[doc].is_dirty(), "back at what the file holds");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "\n", "and the step under it");
        assert!(!state.undo_asked, "nothing was read to answer that");

        // And forward through both again.
        state.apply(Action::Redo { tab }, &w);
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n");
    }

    /// The same for a tab closed and opened again in one session, which needs
    /// no file at all — the history is in hand, and typing must not throw it
    /// away any more than pressing Ctrl+Z must.
    #[test]
    fn typing_in_a_reopened_tab_does_not_cost_its_history() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-typed-reopened.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        state.apply(Action::CloseTab(0), &w);

        state.apply(
            Action::FileLoaded { path, text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        // Where the tab was left, which is where it comes back to.
        state.apply(Action::Edit { tab, op: EditOp::Paste("y".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xyhello\n");

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "hello\n",
            "what the tab that was closed had done"
        );
        assert!(!state.undo_asked, "and no disk was asked about any of it");
    }

    /// A tab closed and opened again, and then left alone, keeps the history
    /// of the tab that was closed — the buffer in front of the user is what it
    /// describes, so it is what the next run should be given. What is in the
    /// file from last time is a session older and goes underneath, never over
    /// the top.
    #[test]
    fn a_reopened_tab_writes_out_the_history_it_was_closed_with() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-reopened-exit.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        state.apply(Action::CloseTab(0), &w);

        // Opened again and not touched: nothing claimed the entry, and the
        // buffer is still the text it describes.
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let doc = state.doc_by_path(&path).unwrap();
        assert!(state.docs[doc].history.is_empty(), "untouched since it came back");

        let out = state.undo_histories().expect("a tab was closed with a history");
        let entry = out.get(&path).expect("kept for the file that is open");
        assert_eq!(
            entry.undo.len(),
            1,
            "the step the tab that was closed had taken"
        );
        assert_eq!(entry.undo[0].edits[0].inserted, "x");
        assert_eq!(entry.stamp.mark, 12, "and it describes the text that is here");
    }

    /// Leaving without pressing Ctrl+Z again must not cost what pressing it
    /// would have found. A tab typed in and taken back holds the text a kept
    /// history describes, so that history is still its past — and what this
    /// run did is a future on top of it, not a replacement for it.
    #[test]
    fn a_tab_typed_in_and_taken_back_keeps_last_nights_history_on_the_way_out() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-typed-back-exit.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        // Read already, and holding what last night left for this file.
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(
                        vec![Caret::at(0)],
                        vec![Caret::at(5)],
                    ),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;
        state.undo_read = true;

        // Typed in and taken back, and then the editor is closed without
        // anybody pressing Ctrl+Z again.
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc_of(&state, tab)].text.to_string(), "hello\n");

        let out = state.undo_histories().expect("something happened");
        let entry = out.get(&path).expect("kept for this file");
        assert_eq!(
            entry.undo.len(),
            1,
            "last night's step is still behind the caret"
        );
        assert_eq!(entry.undo[0].edits[0].inserted, "hello");
        assert_eq!(
            entry.redo.len(),
            1,
            "and this run's own step is ahead of it"
        );
        assert_eq!(entry.redo[0].edits[0].inserted, "x");
        assert_eq!(entry.stamp.mark, 11, "about the text that is here");
    }

    /// A tab closed with unsaved work in it is the user throwing that text
    /// away, and nothing anywhere holds it afterwards — a closed tab is
    /// remembered as a path, and reopening it re-reads the disk. So its
    /// history describes a text that no longer exists and could never be
    /// handed back; keeping it would hold one of the store's places for
    /// nothing.
    #[test]
    fn a_tab_closed_with_unsaved_work_leaves_no_history() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-discarded.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        assert!(state.docs[doc].is_dirty());

        // Closed and the changes discarded — "Don't Save", which is the
        // dialog's answer, straight to the close it was asking about.
        state.apply(Action::CloseView(tab), &w);
        assert!(state.docs.get(doc).is_none());
        assert!(
            state.undo_store.get(&path).is_none(),
            "a history of text that is nowhere"
        );

        // Saved first, and it is kept — which is the case this is not.
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.apply(Action::CloseTab(0), &w);
        assert!(state.undo_store.get(&path).is_some());
    }

    /// A view is a view, whichever way it goes. A window closing takes its
    /// tabs out through a different door from a tab closed by hand, and a file
    /// whose last view is in that window must keep its history all the same —
    /// while a file still open in the other window keeps its live one and
    /// leaves nothing behind.
    #[test]
    fn a_window_closing_leaves_the_histories_of_its_last_views() {
        let (w, _rx) = Workers::new();
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("te-undo-window-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let (shared, only) = (dir.join("shared.rs"), dir.join("only.rs"));

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: shared.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        // A second window with a view of the same file, and one of its own.
        state.apply(Action::OpenInNewWindow(Some(shared.clone())), &w);
        state.apply(
            Action::FileLoaded { path: only.clone(), text: "hello\n".into(), disk: Some(12) },
            &w,
        );
        assert_eq!(state.windows().len(), 2);
        let second = state.win().id;

        // Both edited, and saved, so both have a history worth keeping.
        for tab in state.win().tabs.iter().map(|t| t.id).collect::<Vec<_>>() {
            state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
            let doc = state.views[&tab].doc;
            state.docs[doc].history.mark_saved();
        }
        let shared_doc = state.doc_by_path(&shared).unwrap();

        state.apply(Action::CloseWindow(second), &w);
        assert_eq!(state.windows().len(), 1);
        // The file only that window held is gone, and its history is here.
        assert!(state.doc_by_path(&only).is_none());
        assert!(
            state.undo_store.get(&only).is_some(),
            "its last view went, so its history is kept"
        );
        // The one the first window is still showing kept its live history and
        // left nothing behind — it never stopped being open.
        assert!(state.docs.contains_key(shared_doc));
        assert!(!state.docs[shared_doc].history.is_empty());
        assert!(state.undo_store.get(&shared).is_none());

        // And the file that was closed gets its steps back when it is opened
        // again, without the disk being asked.
        state.apply(
            Action::FileLoaded { path: only.clone(), text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Undo { tab }, &w);
        assert!(!state.undo_asked, "answered without touching the disk");
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// And it is guarded the same way a history from last time is: the file
    /// may have been written by something else while no tab held it, and the
    /// mark says so.
    #[test]
    fn a_file_that_changed_while_it_was_closed_does_not_get_its_history_back() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-closed-changed.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        state.apply(Action::CloseTab(0), &w);

        // Something else wrote it while nothing held it — the same length, so
        // only the mark can tell.
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "yellow\n".into(), disk: Some(13) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "yellow\n");
        assert!(state.docs[doc].history.is_empty(), "not this text's history");
    }

    /// A tab closed on the way to the exit is written out with the ones still
    /// open, so it is there on the next run too.
    #[test]
    fn a_closed_tabs_history_is_written_out_with_the_open_ones() {
        let (w, _rx) = Workers::new();
        let closed = std::env::temp_dir().join("text-editor-undo-exit-closed.rs");
        let open = std::env::temp_dir().join("text-editor-undo-exit-open.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: closed.clone(), text: "a\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.apply(Action::CloseTab(0), &w);

        state.apply(
            Action::FileLoaded { path: open.clone(), text: "b\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("y".into()) }, &w);

        let out = state.undo_histories().expect("something was edited");
        let out = crate::user::undo::decode(&out.encode());
        assert!(out.get(&open).is_some(), "the tab that is still open");
        assert!(out.get(&closed).is_some(), "and the one that was closed");
    }

    /// And the case a length cannot catch: the file was written by something
    /// else while the editor was closed — a checkout, a formatter, another
    /// editor — and came back exactly as long as it went. The mark is the hash
    /// of the bytes the buffer and the file agreed on, so it says no, and it
    /// says it for a `u64` comparison and no syscall at all.
    #[test]
    fn a_history_is_refused_when_the_file_changed_under_it() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-mark.rs");

        // A clean buffer, saved, with a history behind it.
        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(11);
        let store = state.undo_histories().unwrap();
        assert_eq!(store.get(&path).unwrap().stamp.mark, 11);

        // Next run, same path, same length, different bytes.
        let mut back = AppState::default();
        back.apply(
            Action::FileLoaded { path: path.clone(), text: "yellow\n".into(), disk: Some(12) },
            &w,
        );
        let tab = back.active_tab_id().unwrap();
        let doc = back.view(tab).unwrap().doc;
        back.apply(Action::Undo { tab }, &w);
        back.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert!(back.docs[doc].history.is_empty(), "the file is not the file it was");
        assert_eq!(back.docs[doc].text.to_string(), "yellow\n");
    }

    /// A buffer whose text was replaced under it — a formatter rewriting the
    /// file, or the user reverting when there was nothing to keep — has an
    /// empty stack because the editor emptied it, not because nothing has
    /// happened. It may not be handed a history from last time afterwards,
    /// and the stale one stops being written out.
    ///
    /// The way that happens now is a reload that lands before anybody pressed
    /// Ctrl+Z: the file of histories has not been read yet, so there is
    /// nothing to adopt on the way past, and the answer arriving later is
    /// about the text that has gone.
    #[test]
    fn a_reloaded_buffer_is_not_given_last_times_history() {
        let (w, _rx) = Workers::new();
        let dir = std::env::temp_dir().join("text-editor-undo-reload");
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        // Something outside rewrote it, and the tab followed. Nothing has
        // asked for the histories, so this buffer has nothing to keep.
        std::fs::write(&path, "formatted\n").unwrap();
        state.apply(
            Action::FileReloaded { path: path.clone(), text: "formatted\n".into(), disk: None },
            &w,
        );
        assert!(state.docs[doc].replaced);

        // Only now does the file arrive, carrying a history that was this
        // file's a moment ago and is nobody's now.
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(vec![Caret::at(0)], vec![Caret::at(5)]),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.apply(Action::Undo { tab }, &w);
        state.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "formatted\n",
            "an empty stack the reload emptied is not one to fill from last time"
        );
        // And it is not written back out, so the next run does not have to
        // work out from a stamp that it no longer applies.
        let out = state.undo_histories().expect("the store was read");
        assert!(out.get(&path).is_none());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The history kept from last time describes the text that is about to be
    /// replaced, so a reload claims it on the way past and records itself on
    /// top. A file changed by something else on the morning of a restart is
    /// walked back through exactly like one changed an hour into a session.
    #[test]
    fn a_reload_keeps_the_history_kept_from_last_time() {
        let (w, _rx) = Workers::new();
        let dir = std::env::temp_dir().join("text-editor-undo-reload-kept");
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        // Read already — somebody pressed Ctrl+Z in another tab this session.
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(vec![Caret::at(0)], vec![Caret::at(5)]),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;

        std::fs::write(&path, "formatted\n").unwrap();
        state.apply(
            Action::FileReloaded { path: path.clone(), text: "formatted\n".into(), disk: None },
            &w,
        );
        assert!(!state.docs[doc].replaced, "nothing was thrown away");

        // Back through the reload, and then back through last time's step.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "\n", "and the step behind it");
        // Claimed once: the entry is the buffer's now, and cannot be handed
        // to a second buffer at the same path.
        assert!(state.undo_store.get(&path).is_none());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The disk moving on is not the buffer moving on. A file changed under an
    /// unsaved buffer is a *question*, and until it is answered the text in
    /// front of the user is still the text last time's history was recorded
    /// against — so asking must not cost it. Answering "keep mine" leaves the
    /// buffer exactly as it was, and Ctrl+Z still walks back through it.
    #[test]
    fn asking_about_a_changed_file_does_not_cost_the_buffer_its_history() {
        let (w, _rx) = Workers::new();
        let dir = std::env::temp_dir().join("text-editor-undo-asking");
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(1) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        // Unsaved, the way a restored session leaves it: the text came back
        // out of `session.json` and the history is in the file beside it.
        state.docs[doc].history.never_saved();
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp {
                    chars: 6,
                    dirty: true,
                    ..Default::default()
                },
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(vec![Caret::at(0)], vec![Caret::at(5)]),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;

        // Something else wrote the file. The buffer is unsaved, so this is a
        // dialog and not a reload.
        state.apply(
            Action::FileDiffers { path: path.clone(), disk: Some(2) },
            &w,
        );
        assert!(state.win().dialog.is_some(), "a question, not a reload");
        assert!(
            state.undo_store.get(&path).is_some(),
            "the question has not been answered yet"
        );

        // Keep mine — the answer Enter and Escape both give — leaves the
        // buffer exactly where it was, and the history is still there to walk
        // back through.
        state.apply(Action::AnswerDialog(1), &w);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "\n",
            "the step behind the buffer survived the question"
        );

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A save ends the run of typing it went out in the middle of. Type,
    /// Ctrl+S, type on within the same breath: the second run would otherwise
    /// join the first, and the state that was written would stop being a state
    /// at all — one Ctrl+Z would step straight past what is on disk to before
    /// the typing began, and nothing could get back to it.
    #[test]
    fn a_save_ends_the_run_it_went_out_in() {
        let (w, rx) = Workers::new();
        let dir = std::env::temp_dir().join(format!("te-undo-save-run-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "\n".into(),
                disk: Some(crate::workers::fs::mark("\n")),
            },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        // A run of typing, saved part of the way through, and carried on with
        // straight away — well inside the window two keystrokes join in.
        state.apply(Action::Edit { tab, op: EditOp::Insert("a".into()) }, &w);
        state.apply(Action::Save, &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("b".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "ab\n");
        assert_eq!(
            state.docs[doc].history.steps().len(),
            2,
            "the save ended the run the way a pause would"
        );
        assert!(pump(&mut state, &w, &rx, |state| state.saving.is_empty()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\n");
        assert!(state.docs[doc].is_dirty(), "the b is not on disk");

        // And one step back is what was written, exactly.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a\n");
        assert!(!state.docs[doc].is_dirty(), "which is what the file holds");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A buffer undone back to the text on disk is not modified, and must
    /// stop saying it is. The dot on the tab is a promise that closing it
    /// throws work away, and here it would throw away nothing — and the
    /// question on close is one the user has to answer about a buffer
    /// identical to its file.
    #[test]
    fn undoing_back_to_the_file_stops_claiming_unsaved_work() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        assert!(!state.docs[doc].is_dirty(), "just opened");

        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        assert!(state.docs[doc].is_dirty());
        state.apply(Action::Edit { tab, op: EditOp::Paste("// b\n".into()) }, &w);
        assert!(state.docs[doc].is_dirty());

        state.apply(Action::Undo { tab }, &w);
        assert!(state.docs[doc].is_dirty(), "one step back is still not the file");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n");
        assert!(!state.docs[doc].is_dirty(), "this is what the file holds");

        // And forward again is modified once more.
        state.apply(Action::Redo { tab }, &w);
        assert!(state.docs[doc].is_dirty());
    }

    /// The same height is not the same state. Undoing and then typing
    /// something else leaves a stack exactly as deep as the one that was
    /// saved, with different text in the buffer — which is why a state is
    /// named rather than counted.
    #[test]
    fn a_state_reached_another_way_is_not_the_one_that_was_saved() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        // Saved here.
        state.docs[doc].history.mark_saved();
        assert!(!state.docs[doc].is_dirty());

        state.apply(Action::Undo { tab }, &w);
        assert!(state.docs[doc].is_dirty(), "back before the save");
        state.apply(Action::Edit { tab, op: EditOp::Paste("// something else\n".into()) }, &w);
        assert_eq!(state.docs[doc].history.steps().len(), 1, "as deep as the saved one was");
        assert!(
            state.docs[doc].is_dirty(),
            "the same depth, a different text: this is not what the file holds"
        );
    }

    /// A run of typing that was saved part of the way through. The next
    /// character joins the transaction already on the stack rather than
    /// starting one, so the stack does not grow — and the buffer still has to
    /// know it has moved on.
    #[test]
    fn typing_on_into_a_run_that_was_saved_is_unsaved_work() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.apply(Action::Edit { tab, op: EditOp::Insert("a".into()) }, &w);
        let depth = state.docs[doc].history.steps().len();
        state.docs[doc].history.mark_saved();

        state.apply(Action::Edit { tab, op: EditOp::Insert("b".into()) }, &w);
        assert_eq!(state.docs[doc].history.steps().len(), depth, "it joined the run");
        assert!(state.docs[doc].is_dirty(), "and the file does not hold the b");
    }

    /// A save is a write in flight, and what it writes is the state the buffer
    /// was in when it went out — not whatever it is in when the reply lands.
    /// Typing while it is in the air leaves the buffer modified, and undoing
    /// back to what was written makes it clean.
    ///
    /// Through the real save: the state that is named is captured where the
    /// rope is handed to the worker, and the name comes back on the worker's
    /// reply, so a test that puts it in `saving` by hand proves only that the
    /// model agrees with itself.
    #[test]
    fn a_save_names_the_state_that_went_out() {
        let (w, rx) = Workers::new();
        let dir = std::env::temp_dir().join(format!("te-undo-save-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        assert!(state.docs[doc].is_dirty());

        // Out it goes, and while it is in the air the user types on.
        state.apply(Action::Save, &w);
        state.apply(Action::Edit { tab, op: EditOp::Paste("// b\n".into()) }, &w);
        assert!(pump(&mut state, &w, &rx, |state| state.saving.is_empty()));

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "// a\nhello\n",
            "what went out is what the file holds"
        );
        assert!(
            state.docs[doc].is_dirty(),
            "and it is not what the buffer holds now"
        );
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "// a\nhello\n");
        assert!(!state.docs[doc].is_dirty(), "back at what was written");

        // Forward again is unsaved work once more, and this is the state that
        // is written out for the next run.
        state.apply(Action::Redo { tab }, &w);
        assert!(state.docs[doc].is_dirty());
        let out = state.undo_histories().expect("something was edited");
        assert!(out.get(&path).unwrap().stamp.dirty);

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The whole of it, through the question the user actually answers: a file
    /// changed by something else under unsaved work, the dialog, "Reload", the
    /// worker reading the file — and then one Ctrl+Z, which is the user
    /// deciding they wanted their version after all.
    ///
    /// This is the failure the recorded reload exists for. Answering the
    /// question used to be the one thing in the editor that destroyed the
    /// user's text with no way back at all, and the answer is one keystroke
    /// away from the one that keeps it.
    #[test]
    fn work_lost_to_a_reload_is_one_keystroke_away() {
        let (w, rx) = Workers::new();
        let dir = std::env::temp_dir().join(format!("te-undo-conflict-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "hello\n".into(),
                disk: Some(crate::workers::fs::mark("hello\n")),
            },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("// mine\n".into()) }, &w);
        let mine = state.docs[doc].text.to_string();
        assert!(state.docs[doc].is_dirty(), "unsaved work to lose");

        // Something else writes the file, and the watcher's read says so.
        let theirs = "// theirs\nhello\n";
        std::fs::write(&path, theirs).unwrap();
        state.apply(
            Action::FileDiffers {
                path: path.clone(),
                disk: Some(crate::workers::fs::mark(theirs)),
            },
            &w,
        );
        let dialog = state.win().dialog.as_ref().expect("a question about unsaved work");
        assert_eq!(dialog.buttons[0].caption, "Reload");
        assert_eq!(dialog.default, 1, "and Enter keeps the work, not this");

        // Answered "Reload": the file is read on the worker and lands here.
        state.apply(Action::AnswerDialog(0), &w);
        assert!(pump(&mut state, &w, &rx, |state| state.docs[doc]
            .text
            .to_string()
            == theirs));
        assert!(!state.docs[doc].is_dirty(), "the buffer is the file now");

        // And the work that was lost is one keystroke away.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), mine, "what the user had typed");
        assert!(state.docs[doc].is_dirty(), "which the file does not hold");
        // Forward again to what the file holds, because the step is a step.
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), theirs);
        assert!(!state.docs[doc].is_dirty());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A reload with something to lose is recorded, not wiped. Reverting a
    /// buffer, or following a file something else rewrote under unsaved work,
    /// used to be the one way the editor could destroy text with no way back.
    /// It is one splice, so undoing it puts the buffer back byte for byte —
    /// which is exactly the text the steps beneath it were recorded against,
    /// so they still work too.
    #[test]
    fn a_reload_can_be_taken_back() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Paste("// b\n".into()) }, &w);
        let mine = state.docs[doc].text.to_string();
        assert_eq!(mine, "// a\n// b\nfn main() {}\n");
        assert!(state.docs[doc].is_dirty(), "unsaved work to lose");

        // The file on disk arrives over the top of it.
        state.apply(
            Action::FileReloaded {
                path,
                text: "fn main() {}\n".into(),
                disk: Some(1),
            },
            &w,
        );
        let doc_ref = &state.docs[doc];
        assert_eq!(doc_ref.text.to_string(), "fn main() {}\n");
        assert!(!doc_ref.is_dirty(), "it is the file now");
        assert!(!doc_ref.replaced, "nothing was thrown away, so nothing is lost");

        // One Ctrl+Z and the unsaved work is back.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), mine, "the reload came back");
        // And the steps behind it are steps, in the coordinates they were
        // recorded in — which is the whole reason to record the reload rather
        // than remap them.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "// a\nfn main() {}\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n");

        // And forward again, all the way through the reload.
        for _ in 0..3 {
            state.apply(Action::Redo { tab }, &w);
        }
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n", "the reload, redone");
    }

    /// A view holds carets, plural, and an edit through five of them is one
    /// step. Undo puts the text back at every one of them and puts every one
    /// of them back where it was — selections included, which are what the
    /// user was standing on when they typed over them.
    #[test]
    fn undo_puts_back_every_caret_and_every_selection() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/three-carets.rs")),
            Rope::from_str("aaa\nbbb\nccc\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        // A selection, a bare caret, and a selection drawn the other way.
        let carets = vec![
            Caret { cursor: 1, anchor: 3, goal_col: None, primary: false },
            Caret { cursor: 5, anchor: 5, goal_col: None, primary: true },
            Caret { cursor: 11, anchor: 9, goal_col: None, primary: false },
        ];
        state.views.get_mut(&tab).unwrap().set_carets(carets.clone());

        state.apply(Action::Edit { tab, op: EditOp::Insert("X".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "aX\nbXbb\ncX\n");
        assert_eq!(
            state.docs[doc].history.steps().len(),
            1,
            "one keystroke through three carets is one step"
        );
        let after = state.views[&tab].carets().to_vec();
        assert_eq!(after.len(), 3, "and three carets came out of it");

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "aaa\nbbb\nccc\n",
            "every caret's splice was taken back, not the first one"
        );
        let back = state.views[&tab].carets();
        assert_eq!(back.len(), 3);
        assert_eq!(
            back.iter().map(|c| (c.anchor, c.cursor)).collect::<Vec<_>>(),
            vec![(3, 1), (5, 5), (9, 11)],
            "each one where it was, selections and their direction with it"
        );
        assert_eq!(
            back.iter().filter(|c| c.primary).count(),
            1,
            "exactly one is the one the view follows"
        );

        // And forward again is where the edit left them.
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "aX\nbXbb\ncX\n");
        assert_eq!(state.views[&tab].carets(), after.as_slice());
    }

    /// The carets in a transaction are one view's — the view that made the
    /// edit. Handing them to whichever view happens to press Ctrl+Z moved that
    /// view's caret to wherever somebody else was typing, in a split, a second
    /// window or a peek popup on the same file.
    #[test]
    fn undoing_someone_elses_edit_leaves_your_own_carets_alone() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.apply(Action::CloneTab(0), &w);
        let other = state.win().tabs[1].id;
        assert_eq!(state.views[&other].doc, doc, "one file, two views");

        // The first view types at the end of the file; the second is reading
        // the top of it.
        let end = state.docs[doc].len_chars();
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(end)]);
        state.views.get_mut(&other).unwrap().set_carets(vec![Caret::at(0)]);
        state.apply(Action::Edit { tab, op: EditOp::Paste("// tail\n".into()) }, &w);
        assert_eq!(state.views[&other].carets()[0].cursor, 0, "nothing moved above it");

        // The second view takes it back. The text goes, and its caret stays
        // where its reader left it.
        state.apply(Action::Undo { tab: other }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n");
        assert_eq!(
            state.views[&other].carets()[0].cursor,
            0,
            "the view that undid kept its own caret"
        );
        // And the view that made the edit is where the edit was, because it is
        // followed through the text like any other view of it.
        assert_eq!(state.views[&tab].carets()[0].cursor, end);

        // The view that *did* record it gets its carets back, as always.
        state.apply(Action::Redo { tab }, &w);
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(0)]);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.views[&tab].carets()[0].cursor,
            end,
            "back where this view was standing when it typed"
        );
    }

    /// A history read back from `undo.bin` was recorded by a view that no
    /// longer exists, and its carets are the only surviving clue about where
    /// in the file the step was — so they are given to whoever asks, rather
    /// than leaving the caret at the top of the file while the text changes
    /// nine hundred lines below.
    #[test]
    fn a_history_from_last_time_still_puts_the_caret_where_the_step_was() {
        let (w, _rx) = Workers::new();
        let path = std::env::temp_dir().join("text-editor-undo-orphan-carets.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(vec![Caret::at(3)], vec![Caret::at(5)]),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(0)]);

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "\n");
        assert_eq!(
            state.views[&tab].carets()[0].cursor,
            1,
            "where last time's step started, clamped into what is left of the text"
        );
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(
            state.views[&tab].carets()[0].cursor,
            5,
            "and forward again is where last time left it"
        );
    }

    /// The carets of a reload belong to no view — nobody typed it — so undoing
    /// one must not hand the view that pressed the key some other view's
    /// carets. Every view of the document follows the text on the way back
    /// exactly as it followed it on the way in.
    #[test]
    fn undoing_a_reload_leaves_every_view_its_own_carets() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);

        // A second view of the same buffer, its caret somewhere else.
        state.apply(Action::CloneTab(0), &w);
        let other = state.win().tabs[1].id;
        assert_eq!(state.views[&other].doc, doc, "one file, two views");
        state.views.get_mut(&other).unwrap().set_carets(vec![Caret::at(0)]);
        let at = "// a\nfn ".chars().count();
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(at)]);

        state.apply(
            Action::FileReloaded {
                path,
                text: "fn main() {}\n".into(),
                disk: Some(1),
            },
            &w,
        );
        // Undone from the second view: it keeps its own caret, mapped through
        // the splice, and the first view keeps its own.
        state.apply(Action::Undo { tab: other }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "// a\nfn main() {}\n");
        assert_eq!(state.views[&other].carets()[0].cursor, 0, "its own caret, not the other view's");
        assert_eq!(state.views[&tab].carets()[0].cursor, at, "and the other view kept its own");
    }

    /// A file rewritten twice with nothing from the user in between is one
    /// state the user never saw. One Ctrl+Z goes back to the text they last
    /// touched, not to the middle of somebody else's build.
    #[test]
    fn reloads_with_nothing_between_them_are_one_step_back() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("// mine\n".into()) }, &w);
        let mine = state.docs[doc].text.to_string();

        for (n, text) in ["fn main() { 1 }\n", "fn main() { 2 }\n"].iter().enumerate() {
            state.apply(
                Action::FileReloaded {
                    path: path.clone(),
                    text: (*text).into(),
                    disk: Some(n as u64 + 1),
                },
                &w,
            );
        }
        assert_eq!(state.docs[doc].text.to_string(), "fn main() { 2 }\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            mine,
            "past both writes, to the text the user last touched"
        );

        // But something the user did between two writes is a boundary, and
        // each side of it is its own step.
        state.apply(Action::Redo { tab }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Paste("// again\n".into()) }, &w);
        let again = state.docs[doc].text.to_string();
        state.apply(
            Action::FileReloaded { path, text: "fn main() { 3 }\n".into(), disk: Some(3) },
            &w,
        );
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), again, "only the last write");
    }

    /// The cheap case stays cheap. A clean buffer nobody has typed in has no
    /// way back worth keeping, so a file rewritten under it — a build running,
    /// a formatter on save elsewhere — costs one rope and never a growing
    /// stack of copies of the file.
    #[test]
    fn a_reload_with_nothing_to_lose_records_nothing() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        for n in 0..3 {
            state.apply(
                Action::FileReloaded {
                    path: path.clone(),
                    text: format!("fn main() {{ {n} }}\n"),
                    disk: Some(n as u64 + 1),
                },
                &w,
            );
            assert!(state.docs[doc].history.is_empty(), "nothing was there to keep");
            assert!(state.docs[doc].replaced, "and the stack is empty because we emptied it");
        }
        assert_eq!(state.docs[doc].text.to_string(), "fn main() { 2 }\n");
    }

    /// A revert of a whole file is the one most worth being able to take
    /// back, and it is not refused for being large. What bounds the copy it
    /// costs is the history's own ceiling, which lets the older steps go and
    /// keeps the newest — and the newest is this one.
    #[test]
    fn a_reload_too_big_to_write_down_can_still_be_taken_back() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        let mine = state.docs[doc].text.to_string();

        let huge = "x".repeat(crate::user::undo::MAX_DOC_BYTES * 4);
        state.apply(
            Action::FileReloaded { path, text: huge.clone(), disk: Some(1) },
            &w,
        );
        assert_eq!(state.docs[doc].text.to_string(), huge);
        assert!(!state.docs[doc].replaced, "nothing was thrown away");

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), mine, "the revert, taken back");
        // The step behind it did not survive the ceiling — that is what the
        // ceiling is — and the buffer says so rather than claiming to hold
        // what the file holds.
        assert!(state.docs[doc].is_dirty());
    }

    /// A notification is not a change. A file rewritten byte for byte — a
    /// formatter that had nothing to do, a program that saves twice, a touch —
    /// is read like any other, and what makes it nothing is comparing it with
    /// what is already here. Stopping there is what keeps a buffer's undo
    /// history and its colours from being thrown away over and over by
    /// something writing in the background.
    #[test]
    fn a_reload_that_brings_the_same_text_back_costs_the_buffer_nothing() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        // Something to lose: an edit, so there is a history and a version.
        state.apply(Action::Edit { tab, op: EditOp::Newline }, &w);
        let text = state.docs[doc].text.to_string();
        let version = state.docs[doc].version;
        assert!(!state.docs[doc].history.is_empty());

        state.apply(Action::FileReloaded { path, text, disk: None }, &w);

        let doc = &state.docs[state.views[&tab].doc];
        assert_eq!(doc.version, version, "the buffer was rewritten with itself");
        assert!(!doc.history.is_empty(), "the undo history went with it");
        assert!(!doc.replaced, "a buffer nothing replaced");
        assert!(!doc.is_dirty(), "it matches the disk now, and says so");
    }

    /// A file rewritten under the tab it is open in must not move the user's
    /// caret. The editor writes its own `settings.json` while it is being read
    /// — Alt+W turns `"word_wrap": false` into `"word_wrap": true`, one
    /// character shorter — and the tab follows the disk, as the sixth rule
    /// says it must. A caret kept at its character *offset* slides along with
    /// that one character, which is the caret moving on its own.
    #[test]
    fn a_rewrite_above_the_caret_leaves_the_caret_in_the_same_place() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        let before = "{\n  \"word_wrap\": false,\n  \"match_scan_limit\": 20000,\n}\n";
        state.docs[doc].text = Rope::from_str(before);
        // The end of the `match_scan_limit` line, at its last character.
        let at = state.docs[doc].line_range(2).1 - 1;
        let column = at - state.docs[doc].line_range(2).0;
        state.apply(Action::PlaceCursor { tab, pos: at, extend: false }, &w);
        // Scrolled to the line above it, so the view has somewhere to slip to.
        state.apply(Action::ScrollTo { tab, y: 1.0, x: 0.0, follow: false }, &w);

        state.apply(
            Action::FileReloaded { path, text: before.replace("false", "true"), disk: None },
            &w,
        );

        let cursor = state.views[&tab].cursor();
        let doc = &state.docs[state.views[&tab].doc];
        assert_eq!(doc.text.char_to_line(cursor), 2, "the caret changed lines");
        assert_eq!(
            cursor - doc.line_range(2).0,
            column,
            "the caret slid along the line the rewrite shortened above it"
        );
        assert_eq!(doc.text.char(cursor), ',', "not the character it was left on");
        assert_eq!(state.views[&tab].scroll_y, 1.0, "the view slipped a line");
    }

    /// A session that edited nothing and asked for nothing does not rewrite
    /// the file: there is nothing in it we would not put back.
    #[test]
    fn a_session_that_changed_nothing_writes_nothing() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded {
                path: std::env::temp_dir().join("text-editor-undo-quiet.rs"),
                text: "hello\n".into(),
                disk: None,
            },
            &w,
        );
        assert!(state.undo_histories().is_none());

        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        assert!(state.undo_histories().is_some(), "and one that did, does");
    }

    /// Backspace is its own run, and does not join the typing it is undoing by
    /// hand — otherwise typing a word and rubbing it out would collapse into
    /// one transaction that does nothing at all.
    #[test]
    fn deleting_is_a_different_run_from_typing() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        for c in "abc".chars() {
            state.apply(
                Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                &w,
            );
        }
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "a");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 2);

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "abc");
    }

    /// Moving the caret between two keystrokes means they are two separate
    /// pieces of work, however quickly they followed each other.
    #[test]
    fn moving_the_caret_ends_the_run() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        state.apply(Action::Edit { tab, op: EditOp::Paste("one two".into()) }, &w);
        // Back to the front of the line, then type there.
        state
            .views
            .get_mut(&tab)
            .unwrap()
            .set_carets(vec![Caret { anchor: 0, cursor: 0, goal_col: None, primary: true }]);
        state.apply(Action::Edit { tab, op: EditOp::Insert("X".into()) }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("Y".into()) }, &w);
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "XYone two");
        // The paste, then the run of typing: two, not one and not three.
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 2);
    }

    /// Saving with the setting on takes the spaces off the ends of lines —
    /// without touching the terminator, and without pulling the indent out from
    /// under a caret that is sitting on it.
    #[test]
    fn saving_trims_the_ends_of_lines_but_not_the_line_being_typed() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().trim_trailing_whitespace_on_save = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        state.docs.get_mut(doc).unwrap().text =
            Rope::from_str("one   \ntwo\t\nthree\n    \n");
        // A caret at the end of the indented blank line: somebody is writing
        // there, and the indent is the thing they just typed.
        let at = state.docs.get(doc).unwrap().text.line_to_char(3) + 4;
        state
            .views
            .get_mut(&tab)
            .unwrap()
            .set_carets(vec![Caret { anchor: at, cursor: at, goal_col: None, primary: true }]);

        state.trim_trailing(tab, doc, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "one\ntwo\nthree\n    \n"
        );
        // And it is one undo, not three.
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 1);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "one   \ntwo\t\nthree\n    \n"
        );
    }

    /// After a save, only the lines typed in since are looked at again — the
    /// point of remembering them at all.
    #[test]
    fn a_saved_buffer_only_trims_what_has_been_typed_since() {
        use crate::state::document::Touched;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().trim_trailing_whitespace_on_save = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        state.docs.get_mut(doc).unwrap().text = Rope::from_str("a  \nb  \nc  \n");
        // As if it had just been written out: nothing has been typed since.
        state.docs.get_mut(doc).unwrap().touched.saved();
        state.trim_trailing(tab, doc, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "a  \nb  \nc  \n",
            "no line has been edited, so no line is read"
        );

        // Type on the second line, and that is the one that gets trimmed.
        let at = state.docs.get(doc).unwrap().text.line_to_char(1) + 1;
        state
            .views
            .get_mut(&tab)
            .unwrap()
            .set_carets(vec![Caret { anchor: at, cursor: at, goal_col: None, primary: true }]);
        state.apply(Action::Edit { tab, op: EditOp::Paste("X".into()) }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().touched,
            Touched::Lines(vec![1])
        );
        state.trim_trailing(tab, doc, &w);
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "a  \nbX\nc  \n");
    }

    /// Double click, keep the button down, and the selection grows by whole
    /// words in either direction — the word you started on always stays in it.
    #[test]
    fn dragging_out_of_a_double_click_selects_whole_words() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.doc_of(tab).unwrap().version;
        let _ = doc;
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Paste("hello there world".into()),
            },
            &w,
        );

        let selection = |state: &AppState| {
            let view = state.view(tab).unwrap();
            let caret = view.carets()[0];
            let (from, to) = caret.range();
            state.doc_of(tab).unwrap().text.slice(from..to).to_string()
        };

        // The double click takes "hello".
        state.apply(Action::SelectWord { tab, pos: Some(2), add: false }, &w);
        assert_eq!(selection(&state), "hello");

        // Dragging right into "there" takes it whole, from the middle of it.
        state.apply(Action::ExtendCursorWords { tab, pos: 8 }, &w);
        assert_eq!(selection(&state), "hello there");

        // Further right, and the third word comes too.
        state.apply(Action::ExtendCursorWords { tab, pos: 14 }, &w);
        assert_eq!(selection(&state), "hello there world");

        // Back to the word it started on, and that is all that is left.
        state.apply(Action::ExtendCursorWords { tab, pos: 3 }, &w);
        assert_eq!(selection(&state), "hello");
    }

    /// Double-clicking between two quotes takes the blanks that are there.
    /// There is no word to take, and an empty selection is the editor saying
    /// there was nothing to point at when the run of spaces is exactly what was
    /// pointed at. It stops at the line ending, so the gesture never reaches
    /// into a line the pointer was not on.
    #[test]
    fn a_double_click_in_a_run_of_blanks_takes_the_run() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Paste("a(\"    \")\n    b".into()),
            },
            &w,
        );
        let selection = |state: &AppState| {
            let view = state.view(tab).unwrap();
            let (from, to) = view.carets()[0].range();
            state.doc_of(tab).unwrap().text.slice(from..to).to_string()
        };

        // Inside the quotes: the four spaces, and neither quote.
        state.apply(Action::SelectWord { tab, pos: Some(4), add: false }, &w);
        assert_eq!(selection(&state), "    ");

        // The indent of the next line is its own run: the newline is not blank
        // enough to join them.
        state.apply(Action::SelectWord { tab, pos: Some(12), add: false }, &w);
        assert_eq!(selection(&state), "    ");

        // And a word is still a word.
        state.apply(Action::SelectWord { tab, pos: Some(0), add: false }, &w);
        assert_eq!(selection(&state), "a");
    }

    /// The same gesture the other way: the word it started on is still in it.
    #[test]
    fn a_word_drag_leftwards_keeps_the_word_it_started_on() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Paste("hello there world".into()),
            },
            &w,
        );

        state.apply(Action::SelectWord { tab, pos: Some(13), add: false }, &w);
        let view = state.view(tab).unwrap();
        let (from, to) = view.carets()[0].range();
        assert_eq!(state.doc_of(tab).unwrap().text.slice(from..to).to_string(), "world");

        state.apply(Action::ExtendCursorWords { tab, pos: 1 }, &w);
        let view = state.view(tab).unwrap();
        let (from, to) = view.carets()[0].range();
        assert_eq!(
            state.doc_of(tab).unwrap().text.slice(from..to).to_string(),
            "hello there world"
        );
    }

    /// The complaints above a hover's rule are washed in the colour of their
    /// own severity, which means each block of rendered text has to be paired
    /// back up with the diagnostic that wrote it — including one whose message
    /// runs to several lines, and the last one, which butts against the rule.
    #[test]
    fn every_complaint_is_banded_with_its_own_severity() {
        use crate::state::document::Diagnostic;
        let doc = {
            let mut doc = Document::new(None, Rope::from_str("let x = 1;\n"));
            doc.diagnostics.accept(
                doc.version,
                vec![
                    Diagnostic {
                        line: 0,
                        start_u16: 0,
                        end_u16: 3,
                        end_line: 0,
                        severity: Severity::Error,
                        message: "cannot find value\n\nin this scope".into(),
                        source: Some("rustc".into()),
                    },
                    Diagnostic {
                        line: 0,
                        start_u16: 0,
                        end_u16: 3,
                        end_line: 0,
                        severity: Severity::Hint,
                        message: "consider importing it".into(),
                        source: None,
                    },
                ],
            );
            doc
        };

        let (markdown, severities) = diagnostics_markdown(&doc, 1);
        assert_eq!(severities, vec![Severity::Error, Severity::Hint]);
        // With an answer under it, as a real hover has: a rule with nothing
        // below it separates nothing, and the renderer takes it away.
        let rendered = crate::syntax::markdown::render(
            &format!("{markdown}```rust\nlet x: i32\n```"),
            Language::Rust,
        );
        let bands = bands_for(&rendered.text, &rendered.rules, &severities);

        assert_eq!(bands.len(), 2, "{:?} for\n{}", bands, rendered.text);
        assert_eq!(bands[0].severity, Severity::Error);
        assert_eq!(bands[1].severity, Severity::Hint);
        // Disjoint, in order, and each one covering the lines it wrote — the
        // first runs to two, because the blank line inside its message is
        // collapsed rather than splitting it into a third complaint.
        assert!(bands[0].to <= bands[1].from);
        assert_eq!(bands[0].to - bands[0].from, 2);
        assert_eq!(bands[1].to - bands[1].from, 1);
        // And nothing is banded below the rule, where the answer lives.
        let rule = rendered.rules[0];
        assert!(bands.iter().all(|b| b.to <= rule));
    }

    /// "Close others" tidies away the scratch tabs, which is what it is for.
    /// A buffer someone typed in and emptied again holds nothing and has no
    /// path to hold it against, so it is not dirty and there is nothing to ask
    /// about; a buffer with actual text in it still is, and still stays.
    #[test]
    fn close_others_takes_an_empty_scratch_tab_and_leaves_a_written_one() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        // The one to keep.
        state.apply(Action::NewFile, &w);
        let keep = state.active_tab_id().unwrap();

        // Typed in and emptied again: nothing to lose, so nothing to mark.
        state.apply(Action::NewFile, &w);
        let empty = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab: empty, op: EditOp::Paste("x".into()) }, &w);
        state.apply(Action::Edit { tab: empty, op: EditOp::Backspace }, &w);
        assert!(!state.doc_of(empty).unwrap().is_dirty());
        assert_eq!(state.doc_of(empty).unwrap().text.len_chars(), 0);

        // Typed in and left that way: work, and it stays.
        state.apply(Action::NewFile, &w);
        let written = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab: written, op: EditOp::Paste("hello".into()) }, &w);

        let at = state.win().tabs.iter().position(|t| t.id == keep).unwrap();
        state.apply(Action::CloseOtherTabs { keep: at, force: false }, &w);

        let left: Vec<_> = state.win().tabs.iter().map(|t| t.id).collect();
        assert!(left.contains(&keep), "the tab it was told to keep");
        assert!(left.contains(&written), "a buffer with text in it is work");
        assert!(!left.contains(&empty), "an emptied scratch buffer is not");
    }

    /// Where you were working outlives the run. The offsets are gone with the
    /// ropes, so what comes back is the file and the line — which is what a
    /// file on disk can be asked for, and enough to go back to.
    #[test]
    fn the_trail_comes_back_with_the_session() {
        let (mut state, w, first) = with_a_file();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(80)),
        ));
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::GotoLine { tab: second, line: 60 }, &w);
        state.apply(
            Action::Edit {
                tab: second,
                op: EditOp::Insert("hello".into()),
            },
            &w,
        );

        let session = state.session();
        let saved: Vec<(PathBuf, usize, bool)> = session.places.clone();
        assert_eq!(
            saved.last(),
            Some(&(PathBuf::from("/tmp/other.rs"), 60, true)),
            "the place we were last working, and that it was worked in"
        );
        assert!(
            saved.iter().any(|(path, _, _)| Some(path.as_path())
                == state.docs[state.views[&first].doc].path.as_deref()),
            "and the file we were in before it"
        );

        // Read back, the whole trail is behind you: the first back is the
        // last place you were, and it walks on in the order they were left.
        let mut back = jumps::Trail::restored(saved);
        assert_eq!(
            back.back(&|_| true).map(|place| place.at.clone()),
            Some(jumps::At::Closed {
                path: PathBuf::from("/tmp/other.rs"),
                line: 60,
            }),
            "last night's last place, not the one before it"
        );
        assert_eq!(
            back.back(&|_| true).map(|place| place.at.clone()),
            Some(jumps::At::Closed {
                path: PathBuf::from("/tmp/other.rs"),
                line: 0,
            }),
        );
        assert_eq!(
            back.back(&|_| true).map(|place| place.at.clone()),
            Some(jumps::At::Closed {
                path: state.docs[state.views[&first].doc].path.clone().unwrap(),
                line: 0,
            }),
        );
    }

    /// The palette opens on the command it last ran, so using one twice is the
    /// chord and Enter — and what it runs is the same `Command` a chord would,
    /// resolved after it has closed rather than while it holds the keyboard.
    #[test]
    fn the_palette_reopens_on_what_it_last_ran() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);

        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(0));

        let wrap = crate::keymap::Command::ToggleWordWrap;
        state.apply(Action::RunCommand(wrap.clone()), &w);
        assert!(state.win().palette.is_none());
        assert!(state.settings().word_wrap, "the command it picked actually ran");

        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        let at = crate::keymap::Command::catalogue()
            .iter()
            .position(|(_, command)| *command == wrap)
            .unwrap();
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(at));
        // Typing is a different list, so the pick goes back to the top of it.
        state.apply(Action::SetPaletteQuery("save".into()), &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(0));
        state.apply(Action::ClosePalette, &w);

        // It belongs to the window it was run in: the next window along has
        // its own work going on and has not run anything yet.
        state.apply(Action::NewWindow, &w);
        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(0));
        state.apply(Action::ClosePalette, &w);
        let other = crate::keymap::Command::ToggleMinimap;
        state.apply(Action::RunCommand(other.clone()), &w);

        // And both survive a restart, each in the window that ran it.
        let session = state.session();
        assert_eq!(session.last_command.as_deref(), Some("Toggle Word Wrap"));
        let mut back = AppState::default();
        back.restore_session(session, &w);
        assert_eq!(back.windows[0].last_command, Some(wrap));
        assert_eq!(back.windows[1].last_command, Some(other));
    }

    /// A dialog opens where the user is, not where the project is: the folder
    /// the sidebar points at while that is the half being worked in, else the
    /// folder of the last file on disk the editor showed.
    #[test]
    fn a_dialog_opens_where_the_user_is_working() {
        use crate::state::filetree::{DirListing, FsEntry};
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.win_mut().workspace = Some(PathBuf::from("/p"));
        // The sidebar showing it, as `SetWorkspace` leaves it: a click is a
        // click on a row, and a row is under a root.
        state.win_mut().tree.reset(PathBuf::from("/p"));
        assert_eq!(state.cwd(), Some(PathBuf::from("/p")));

        // A file in the editor: a dialog starts in the folder holding it.
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/src/main.rs")),
            Rope::new(),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::PlaceCursor { tab, pos: 0, extend: false }, &w);
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/src")));

        // An unsaved buffer has no folder of its own, so it keeps the one the
        // editor was last in — which is where it will want to be saved.
        state.apply(Action::NewFile, &w);
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/src")));

        // Clicking in the sidebar moves it. A folder is itself…
        let entry = |name: &str, is_dir| FsEntry {
            path: PathBuf::from(format!("/p/{name}")),
            name: name.into(),
            is_dir,
            is_link: false,
        };
        state.tree_cache.listings.insert(
            PathBuf::from("/p"),
            DirListing {
                entries: vec![entry("assets", true), entry("README.md", false)],
                error: None,
            },
        );
        state.apply(
            Action::SelectPath {
                root: None,
                path: PathBuf::from("/p/assets"),
                mode: SelectMode::Replace,
            },
            &w,
        );
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/assets")));
        // …and a file is the folder it is in.
        state.apply(
            Action::SelectPath {
                root: None,
                path: PathBuf::from("/p/README.md"),
                mode: SelectMode::Replace,
            },
            &w,
        );
        assert_eq!(state.cwd(), Some(PathBuf::from("/p")));

        // Back in the editor, and the sidebar stops answering for where we are.
        state.apply(Action::SelectTab(0), &w);
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/src")));
    }

    /// A path is copied relative to the folder it is shown under — the
    /// innermost one, so promoting a folder changes what its files are below —
    /// and `copy_path_absolute` says to copy the whole thing instead.
    #[test]
    fn a_relative_path_is_relative_to_the_folder_it_is_shown_under() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.tree_mut().roots = vec![
            PathBuf::from("/p"),
            PathBuf::from("/p/deep/nested"),
        ];
        let file = PathBuf::from("/p/deep/nested/a b.rs");
        assert_eq!(state.relative_path(&file), PathBuf::from("a b.rs"));
        assert_eq!(
            state.relative_path(Path::new("/p/src/main.rs")),
            PathBuf::from("src/main.rs")
        );
        // Nothing in the sidebar holds it, so there is nothing to be below.
        assert_eq!(
            state.relative_path(Path::new("/elsewhere/x.rs")),
            PathBuf::from("/elsewhere/x.rs")
        );

        // The command copies it escaped, and the setting makes it absolute.
        let target = crate::keymap::command::Target::Paths(vec![file.clone()]);
        let copied = |state: &AppState| match crate::keymap::Command::CopyRelativePath
            .to_action_for(state, &target)
        {
            Some(Action::CopyText(text)) => text,
            _ => panic!("a path to copy resolves to copying text"),
        };
        assert_eq!(copied(&state), "a%20b.rs");
        state.settings_mut().copy_path_absolute = true;
        assert_eq!(copied(&state), "/p/deep/nested/a%20b.rs");
        let _ = w;
    }

    /// A drag down the line numbers takes whole lines, in either direction, and
    /// crossing back over where it started flips the selection rather than
    /// leaving a line behind.
    #[test]
    fn dragging_the_gutter_selects_whole_lines() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            None,
            Rope::from_str(&(0..10).map(|n| format!("line {n}\n")).collect::<String>()),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let start_of = |state: &AppState, line: usize| state.docs[doc].text.line_to_char(line);

        // The press: the whole line pressed on, terminator included.
        let third = start_of(&state, 3);
        state.apply(
            Action::SelectLine { tab, pos: Some(third), add: false },
            &w,
        );
        assert_eq!(
            state.views[&tab].carets()[0].range(),
            (third, start_of(&state, 4))
        );

        // Down to the seventh: every line from the third through it.
        state.apply(
            Action::ExtendCursorLines { tab, pos: start_of(&state, 7) + 2 },
            &w,
        );
        assert_eq!(
            state.views[&tab].carets()[0].range(),
            (third, start_of(&state, 8))
        );

        // Back up past where it began: the third line is still in, the ones
        // below it are not, and the anchor has moved to the far side.
        state.apply(
            Action::ExtendCursorLines { tab, pos: start_of(&state, 1) + 3 },
            &w,
        );
        assert_eq!(
            state.views[&tab].carets()[0].range(),
            (start_of(&state, 1), start_of(&state, 4))
        );

        // And down again to the last line, which ends at the end of the file.
        let len = state.docs[doc].len_chars();
        state.apply(
            Action::ExtendCursorLines { tab, pos: len },
            &w,
        );
        assert_eq!(state.views[&tab].carets()[0].range(), (third, len));
    }

    /// A tab opens next to the one it was opened from, not at the end of the
    /// strip — and the tabs that were there keep their order.
    #[test]
    fn a_new_tab_opens_to_the_right_of_the_focused_one() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let (first, second, third) = (
            state.win().tabs[0].id,
            state.win().tabs[1].id,
            state.win().tabs[2].id,
        );
        // Opened one after another, each at the end: that *is* to the right.
        assert_eq!(state.active_tab_id(), Some(third));

        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::NewFile, &w);
        let made = state.active_tab_id().unwrap();
        let order: Vec<TabId> = state.win().tabs.iter().map(|t| t.id).collect();
        assert_eq!(order, [first, made, second, third]);
        assert_eq!(state.win().active_tab, Some(1));
    }

    /// Dragging a tab out of the window carries the *view*, not a copy of it:
    /// the carets, the selection and the scroll arrive in the new window
    /// exactly as they left, and the file is not read again.
    #[test]
    fn a_tab_dragged_out_takes_its_carets_and_its_scroll_with_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let moved = state.win().tabs[1].id;
        let doc = state.views[&moved].doc;
        if let Some(view) = state.views.get_mut(&moved) {
            view.set_cursor(0, false);
            view.scroll_y = 7.0;
        }

        state.apply(Action::TabToNewWindow(1), &w);
        assert_eq!(state.windows().len(), 2);
        assert_eq!(state.win_by(state.windows()[0].id).unwrap().tabs.len(), 1);
        let new_window = state.windows()[1].id;
        assert_eq!(state.win_by(new_window).unwrap().tabs[0].id, moved);
        // Same view, same document — nothing was rebuilt on the way over.
        assert_eq!(state.views[&moved].doc, doc);
        assert_eq!(state.views[&moved].scroll_y, 7.0);
        assert_eq!(state.docs.len(), 2);

        // And the window left behind still points at a tab it has.
        let left = state.win_by(state.windows()[0].id).unwrap();
        assert_eq!(left.active_tab, Some(0));
    }

    /// How a view draws belongs to the view. Wrapping the tab you are reading
    /// must not wrap the clone beside it — same rope, two windows onto it, and
    /// only one of them was asked to change shape.
    #[test]
    fn wrapping_one_view_leaves_the_other_views_of_that_file_alone() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::CloneTab(0), &w);
        let (first, second) = (state.win().tabs[0].id, state.win().tabs[1].id);
        assert_eq!(state.views[&first].doc, state.views[&second].doc);
        assert!(!state.views[&first].word_wrap);

        // The clone is the active tab, so it is the one the toggle lands on.
        state.apply(Action::ToggleWordWrap, &w);
        assert!(state.views[&second].word_wrap);
        assert!(!state.views[&first].word_wrap);

        // The preference moved with it, because it says what the *next* view
        // opens as — and that is the only thing it says.
        assert!(state.settings().word_wrap);
        state.apply(Action::NewFile, &w);
        let third = state.active_tab_id().unwrap();
        assert!(state.views[&third].word_wrap);
        assert!(!state.views[&first].word_wrap);
    }

    /// The same rule across windows. A second window is a shell, not a second
    /// copy of anything: the file it shows is the rope the first window is
    /// showing, so an edit made in either is the edit, and closing one window
    /// leaves the file open in the other.
    #[test]
    fn a_second_window_shows_a_clone_not_a_second_buffer() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("one-buffer-window-test.rs");
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "fn main() {}\n".into(),
                disk: None,
            },
            &w,
        );
        let first = state.windows()[0].id;

        state.apply(Action::OpenInNewWindow(Some(path.clone())), &w);
        assert_eq!(state.windows().len(), 2);
        // Two windows, two tabs, two sets of carets — and one rope.
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.windows()[0].tabs.len(), 1);
        assert_eq!(state.windows()[1].tabs.len(), 1);
        let here = state.windows()[0].tabs[0].id;
        let there = state.windows()[1].tabs[0].id;
        assert_eq!(state.views[&here].doc, state.views[&there].doc);
        // The new window is the one commands act on, and it is showing it.
        assert_eq!(state.win().id, state.windows()[1].id);
        assert_eq!(state.win().active_tab, Some(0));

        // An edit through the second window is the first window's text.
        state.apply(
            Action::Edit {
                tab: there,
                op: EditOp::Insert("x".into()),
            },
            &w,
        );
        let doc = state.views[&here].doc;
        assert!(state.docs[doc].text.to_string().starts_with('x'));

        // Two windows asking for one file while it is still being read both
        // get a view of it — the second must not quietly take the first's.
        let pending = state.windows()[0].id;
        let other = state.windows()[1].id;
        let waiting = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("one-buffer-race-test.rs");
        state.apply(Action::FocusWindow(pending), &w);
        state.apply(Action::OpenPath(waiting.clone()), &w);
        state.apply(Action::FocusWindow(other), &w);
        state.apply(Action::OpenPath(waiting.clone()), &w);
        state.apply(
            Action::FileLoaded {
                path: waiting.clone(),
                text: "shared\n".into(),
                disk: None,
            },
            &w,
        );
        assert_eq!(state.windows()[0].tabs.len(), 2);
        assert_eq!(state.windows()[1].tabs.len(), 2);
        let raced = state.doc_by_path(&waiting).unwrap();
        assert_eq!(state.docs.len(), 2);
        assert_eq!(state.views[&state.windows()[0].tabs[1].id].doc, raced);
        assert_eq!(state.views[&state.windows()[1].tabs[1].id].doc, raced);
        state.apply(Action::CloseTab(1), &w);
        state.apply(Action::FocusWindow(pending), &w);
        state.apply(Action::CloseTab(1), &w);

        // The session remembers both, so the arrangement comes back.
        state.apply(Action::FocusWindow(other), &w);
        let session = state.session();
        assert_eq!(session.tabs[0].path.as_deref(), Some(path.as_path()));
        assert_eq!(session.windows.len(), 1);
        assert_eq!(session.windows[0].tabs[0].path.as_deref(), Some(path.as_path()));

        // Closing the second window closes its view, not the file.
        let second = state.windows()[1].id;
        state.apply(Action::CloseWindow(second), &w);
        assert_eq!(state.windows().len(), 1);
        assert_eq!(state.win().id, first);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.doc_by_path(&path), Some(doc));
        assert!(state.views.contains_key(&here));
        assert!(!state.views.contains_key(&there));
    }

    // ---- popups ---------------------------------------------------------

    /// A state with one tab holding one file, and the workers a reply needs to
    /// be applied. Nothing here talks to a server: replies are fed in directly,
    /// which is exactly what the supervisor thread would have sent.
    /// The editor rendered for real, and the two rects this asks about: the
    /// caret (a thin bar one row tall) and the horizontal scrollbar's thumb.
    /// Read off the shapes the frame produced, because "can the user see the
    /// caret" is a question about what was painted, not about what the state
    /// believes.
    fn painted(state: &AppState, height: f32) -> (Vec<egui::Rect>, Vec<egui::Rect>, Vec<Action>) {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, height),
            )),
            ..Default::default()
        };
        let mut actions = Vec::new();
        let out = ctx.run_ui(raw, |ui| {
            actions = crate::ui::render(state, ui);
        });
        let (mut carets, mut bars) = (Vec::new(), Vec::new());
        for clipped in &out.shapes {
            let egui::epaint::Shape::Rect(r) = &clipped.shape else {
                continue;
            };
            // A one-point bar a row tall: the default caret. The only other
            // hairlines the editor draws — the indent guides, the rule beside
            // the gutter — are line segments rather than rects.
            if (r.rect.width() - 1.0).abs() < 0.01 && r.rect.height() > 6.0 {
                carets.push(r.rect);
            }
            // `draw_hscrollbar` draws one 5pt-tall bar and nothing else does.
            if (r.rect.height() - 5.0).abs() < 0.01 && r.rect.width() > 20.0 {
                bars.push(r.rect);
            }
        }
        (carets, bars, actions)
    }

    // ---- folding --------------------------------------------------------

    /// A little file with two blocks in it, open in one tab.
    fn folded_state() -> (AppState, TabId, DocId) {
        let text = "fn a() {\n    one();\n    two();\n}\n\nfn b() {\n    three();\n}\n";
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/f.rs")),
            Rope::from_str(text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        (state, tab, doc)
    }

    fn at_line(state: &AppState, doc: DocId, line: usize) -> usize {
        state.docs[doc].line_range(line).0
    }

    /// The status line's counts are each a way through the problems they count:
    /// the next one of that severity, wrapping at the end of the file so
    /// pressing again keeps going round. A folded block does not hide the
    /// answer — arriving inside one opens it.
    #[test]
    fn the_problems_are_cycled_one_severity_at_a_time() {
        use crate::state::document::{Diagnostic, Severity};
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let at = |line, severity| Diagnostic {
            line,
            start_u16: 4,
            end_line: line,
            end_u16: 6,
            severity,
            message: format!("about line {}", line + 1),
            source: None,
        };
        let version = state.docs[doc].version;
        // Sorted by line, the way the worker sends them.
        state.docs[doc].diagnostics.accept(
            version,
            vec![
                at(1, Severity::Warning),
                at(2, Severity::Error),
                at(6, Severity::Error),
            ],
        );
        let line_of = |state: &AppState| state.docs[doc].line_of(state.views[&tab].cursor());

        let next = |severity| Action::NextDiagnostic { tab, severity, back: false };
        state.apply(next(Some(Severity::Error)), &workers);
        assert_eq!(line_of(&state), 2);
        state.apply(next(Some(Severity::Error)), &workers);
        assert_eq!(line_of(&state), 6);
        // Past the last one there is the first one again.
        state.apply(next(Some(Severity::Error)), &workers);
        assert_eq!(line_of(&state), 2, "the cycle wraps");
        // Warnings are their own cycle, and the one warning is always it.
        state.apply(next(Some(Severity::Warning)), &workers);
        assert_eq!(line_of(&state), 1);
        // Nothing narrows it: whatever comes next, and backwards is the other
        // way round the same ring.
        state.apply(next(None), &workers);
        assert_eq!(line_of(&state), 2);
        state.apply(Action::NextDiagnostic { tab, severity: None, back: true }, &workers);
        assert_eq!(line_of(&state), 1);
        // One caret at the end of it: arriving somewhere is a place.
        assert_eq!(state.views[&tab].carets().len(), 1);

        // Inside a fold, which opens rather than leaving the caret out of sight.
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.heads(), vec![0]);
        state.apply(next(Some(Severity::Warning)), &workers);
        state.sync_folds();
        assert_eq!(line_of(&state), 1);
        assert!(
            !state.views[&tab].folds.hides(1),
            "the block that hid the problem opened to show it"
        );
    }

    /// What the gutter asks for: the problems on the lines it is about to
    /// paint, as a slice of the sorted list rather than a walk of the file's.
    #[test]
    fn the_gutter_sees_only_the_problems_on_screen() {
        use crate::state::document::{Diagnostic, Severity};
        let (state, _tab, doc) = folded_state();
        let at = |line| Diagnostic {
            line,
            start_u16: 0,
            end_line: line,
            end_u16: 1,
            severity: Severity::Error,
            message: String::new(),
            source: None,
        };
        let mut document = Document::new(None, state.docs[doc].text.clone());
        document.diagnostics.accept(0, vec![at(0), at(2), at(2), at(6)]);
        let lines = |from, to| {
            document
                .diagnostics_in(from..to)
                .iter()
                .map(|d| d.line)
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(2, 5), vec![2, 2]);
        assert_eq!(lines(3, 6), Vec::<usize>::new());
        assert_eq!(lines(0, 7), vec![0, 2, 2, 6]);
    }

    /// Folding hides the block under the line pointed at, and what is below it
    /// moves up the screen — which is what a scroll offset counts in.
    #[test]
    fn folding_a_block_takes_its_lines_off_the_screen() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Toggle },
            &workers,
        );
        let folds = &state.views[&tab].folds;
        assert_eq!(folds.heads(), vec![0], "the block the first line opens");
        assert_eq!(folds.visible_lines(9), 7, "two lines hidden");
        // What follows the block is the next row, and a hidden line is drawn
        // where the head that hides it is.
        assert_eq!(folds.to_visible(3), 1);
        assert_eq!(folds.to_doc(1), 3);
        assert_eq!(folds.to_visible(2), 0);

        // The same arrow again brings them back.
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Toggle },
            &workers,
        );
        assert!(state.views[&tab].folds.is_empty());
    }

    /// With no character pointed at, a fold command acts at every caret — the
    /// third rule, which folding is subject to like everything else.
    #[test]
    fn a_fold_command_folds_at_every_caret() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let carets = vec![
            Caret::at(at_line(&state, doc, 0)),
            Caret::at(at_line(&state, doc, 5)),
        ];
        state.views.get_mut(&tab).unwrap().set_carets(carets);
        state.apply(Action::Fold { tab, at: None, how: tab::FoldOp::Fold }, &workers);
        assert_eq!(state.views[&tab].folds.heads(), vec![0, 5]);

        state.apply(Action::UnfoldAll { tab }, &workers);
        assert!(state.views[&tab].folds.is_empty());
    }

    /// A caret the fold swallowed comes back to the line still on show, and
    /// Down from there lands past the whole block rather than inside it.
    #[test]
    fn a_caret_never_ends_up_in_folded_text() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let inside = at_line(&state, doc, 1) + 4;
        state.views.get_mut(&tab).unwrap().set_cursor(inside, false);
        state.apply(Action::Fold { tab, at: None, how: tab::FoldOp::Fold }, &workers);
        assert_eq!(state.views[&tab].folds.heads(), vec![0]);
        assert_eq!(
            state.views[&tab].cursor(),
            state.docs[doc].line_range(0).1,
            "the caret came back to the line that is still on show"
        );

        state.apply(
            Action::MoveCursor { tab, motion: Motion::Down, extend: false },
            &workers,
        );
        assert_eq!(
            state.docs[doc].line_of(state.views[&tab].cursor()),
            3,
            "down is a row, so it clears the block"
        );
    }

    /// Folding a block around a block that is already folded, and then opening
    /// the outer one: what was inside it is on screen again and still folded.
    /// One arrow opens one layer.
    #[test]
    fn opening_a_fold_takes_off_one_layer() {
        let (workers, _rx) = Workers::new();
        let text = "class C:\n    def m(self):\n        one()\n        two()\n    def n(self):\n        three()\n";
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/f.py")),
            Rope::from_str(text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let inner = at_line(&state, doc, 1);
        let outer = at_line(&state, doc, 0);

        state.apply(
            Action::Fold { tab, at: Some(inner), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.visible_lines(7), 5);
        state.apply(
            Action::Fold { tab, at: Some(outer), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.visible_lines(7), 2, "all of the class");

        // Open the class: the method is back on screen, and still shut.
        state.apply(
            Action::Fold { tab, at: Some(outer), how: tab::FoldOp::Toggle },
            &workers,
        );
        let folds = &state.views[&tab].folds;
        assert_eq!(folds.visible_lines(7), 5);
        assert_eq!(folds.fold_at(1), Some(3), "the method is the fold that is left");
        assert!(folds.fold_at(0).is_none());
    }

    /// A press on the fold arrow folds, and does *nothing else*.
    ///
    /// The gutter's own meaning for a click is "select this line", and the
    /// arrow sits inside the gutter — so a press that reaches both leaves the
    /// line selected under a block that just closed. It has gone wrong twice:
    /// once because the gesture was judged by where the pointer is *now*, and
    /// once because the flag saying "this one is the arrow's" was cleared at
    /// the top of the very frame egui reports the click on.
    ///
    /// So this drives real frames — hover, press, release — and asserts the
    /// invariant across the whole width of the gutter rather than at one
    /// carefully computed pixel: wherever a press lands, it either folds or
    /// selects, never both. And at least one of them has to fold, or the sweep
    /// missed the arrows and the test is saying nothing.
    #[test]
    fn a_press_on_the_fold_arrow_folds_and_does_not_also_select_the_line() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/f.rs")),
            Rope::from_str("fn a() {\n    one();\n    two();\n}\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        let ctx = egui::Context::default();
        let frame = |state: &AppState, events: Vec<egui::Event>| -> Vec<Action> {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = ctx.run_ui(raw, |ui| actions = crate::ui::render(state, ui));
            actions
        };

        // Where the first line is on screen, in the editor's own geometry: a
        // hover popup anchored to a character hangs just under its row, so the
        // row is just above the popup and the text starts at its left edge.
        let request = state.next_ask;
        state.next_ask += 1;
        state.asks.insert(
            request,
            PendingAsk {
                kind: Ask::Hover,
                view: tab,
                anchor: 1,
                doc,
                version: state.docs[doc].version,
                peek: false,
                auto: true,
                formatted: true,
            },
        );
        state.apply(
            Action::LspReply { request, reply: LspReply::Hover("what it is".into()) },
            &workers,
        );
        frame(&state, Vec::new());
        let area = ctx
            .memory(|m| m.area_rect(egui::Id::new(("popup", state.win().popups[0].id))))
            .expect("the popup was not drawn");
        state.apply(Action::CloseAllPopups, &workers);
        let (text_x0, row_y) = (area.left(), area.top() - 8.0);

        let press = |state: &mut AppState, at: egui::Pos2| -> Vec<Action> {
            let button = |pressed: bool| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            // Hover first: egui reports no interaction for a press on a widget
            // the pointer has not arrived at.
            frame(state, vec![egui::Event::PointerMoved(at)]);
            let mut actions = frame(state, vec![egui::Event::PointerMoved(at), button(true)]);
            actions.extend(frame(state, vec![egui::Event::PointerMoved(at), button(false)]));
            actions
        };

        let mut folded_anywhere = false;
        // Across the gutter, from its outer edge to the first character.
        let mut x = text_x0 - 60.0;
        while x < text_x0 {
            let at = egui::Pos2::new(x, row_y);
            let actions = press(&mut state, at);
            let folds = actions
                .iter()
                .filter(|a| matches!(a, Action::Fold { .. }))
                .count();
            let selects = actions
                .iter()
                .any(|a| matches!(a, Action::SelectLine { .. } | Action::PlaceCursor { .. }));
            if folds > 0 {
                folded_anywhere = true;
                assert!(!selects, "a press at {x} folded and selected the line");
                assert_eq!(folds, 1, "a press at {x} toggled the fold twice");
            }
            // Whatever it did, put the view back for the next press.
            state.apply(Action::UnfoldAll { tab }, &workers);
            x += 2.0;
        }
        assert!(
            folded_anywhere,
            "the sweep never hit an arrow: text starts at {text_x0}"
        );
    }

    /// A folded block is one row, and a whole-line operation is about rows.
    ///
    /// Taking the head line alone is the failure that matters: select a folded
    /// function and cut it, and you get its signature with the body left
    /// orphaned behind — which is the single most likely reason to have folded
    /// it in the first place.
    #[test]
    fn a_line_operation_on_a_folded_block_takes_the_block() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold },
            &workers,
        );

        // Select Line on the folded head takes all three lines of the block,
        // terminator and all — through to the start of the line after it.
        state.views.get_mut(&tab).unwrap().set_cursor(head, false);
        state.apply(Action::SelectLine { tab, pos: None, add: false }, &workers);
        assert_eq!(
            state.views[&tab].carets()[0].range(),
            (head, at_line(&state, doc, 3)),
            "the signature was selected and the body left behind"
        );

        // And what is selected is what a cut would take.
        let text: String = state.docs[doc]
            .text
            .slice(head..at_line(&state, doc, 3))
            .to_string();
        assert_eq!(text, "fn a() {\n    one();\n    two();\n");
    }

    /// The same rule for the operations that move text: the block goes as one,
    /// rather than the head line being torn away from the body it heads.
    ///
    /// Moving it *opens* it, and that is honest rather than a shortfall: a move
    /// rewrites the whole run of lines, so the offsets the fold was pinned to
    /// are gone with the text they described. Re-establishing it would mean the
    /// fold layer knowing which operation this was, and a fold that survived by
    /// guesswork is a fold that would one day cover the wrong lines. Deleting
    /// it takes it away, which needs no explaining.
    #[test]
    fn moving_and_deleting_a_folded_block_takes_all_of_it() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold },
            &workers,
        );
        state.views.get_mut(&tab).unwrap().set_cursor(head, false);

        // Down past the `}` that closed it.
        state.apply(
            Action::Edit { tab, op: EditOp::MoveLines { down: true } },
            &workers,
        );
        state.sync_folds();
        assert_eq!(
            state.docs[doc].text.to_string(),
            "}\nfn a() {\n    one();\n    two();\n\nfn b() {\n    three();\n}\n",
            "the head was moved out of its own block"
        );
        // Open, because the text it was pinned to was rewritten.
        assert!(state.views[&tab].folds.is_empty());

        // And deleting the row deletes the block it stands for. Folded again,
        // where it landed.
        let head = at_line(&state, doc, 1);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.heads(), vec![1]);
        state.views.get_mut(&tab).unwrap().set_cursor(head, false);
        state.apply(Action::Edit { tab, op: EditOp::DeleteLines }, &workers);
        state.sync_folds();
        assert_eq!(
            state.docs[doc].text.to_string(),
            "}\n\nfn b() {\n    three();\n}\n"
        );
        assert!(state.views[&tab].folds.is_empty(), "nothing left to fold");
    }

    /// A window that does not fold has nothing folded, and stays that way. A
    /// view can arrive folded after the preference was turned off — restored
    /// from a session that remembered folds, or a tab torn off into a window
    /// that folds nothing — and a fold in force with no arrow to open it and no
    /// command that would is the preference and the screen disagreeing.
    #[test]
    fn a_window_that_does_not_fold_unfolds_what_arrives_folded() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(Action::ToggleFolding, &workers);
        assert!(!state.settings().folding);

        // A session that remembered a fold, restored into it.
        let session = crate::user::session::ViewSession {
            folds: vec![0],
            ..Default::default()
        };
        let tab_width = state.settings().tab_width;
        let document = state.docs.get(doc).unwrap();
        let view = state.views.get_mut(&tab).unwrap();
        view.restore(&session, document, tab_width);
        assert!(!view.folds.is_empty(), "the session really did carry one");

        state.sync_folds();
        assert!(
            state.views[&tab].folds.is_empty(),
            "a fold nothing in this window could have opened"
        );

        // And with folding back on, a restore keeps what it was given.
        state.apply(Action::ToggleFolding, &workers);
        let document = state.docs.get(doc).unwrap();
        let view = state.views.get_mut(&tab).unwrap();
        view.restore(&session, document, tab_width);
        state.sync_folds();
        assert_eq!(state.views[&tab].folds.heads(), vec![0]);
    }

    /// Typing above a fold moves every offset it holds, including the one a
    /// motion steps out to. It used to move all but that one, so a Right at the
    /// end of a folded line landed a character short for every character typed
    /// above it — and the fast path that skips the rebuild is exactly where a
    /// missed offset hides, because nothing else recomputes it.
    #[test]
    fn typing_above_a_fold_moves_where_a_motion_steps_out_to() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 5)), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.heads(), vec![5]);

        // A word typed on the first line: no newline, so no fold moves line —
        // but every character below it moves by two.
        state.views.get_mut(&tab).unwrap().set_cursor(0, false);
        state.apply(
            Action::Edit { tab, op: EditOp::Insert("xy".into()) },
            &workers,
        );
        state.sync_folds();

        let head_end = state.docs[doc].line_range(5).1;
        let after = at_line(&state, doc, 7);
        state.views.get_mut(&tab).unwrap().set_cursor(head_end, false);
        state.apply(
            Action::MoveCursor { tab, motion: Motion::Right, extend: false },
            &workers,
        );
        state.sync_folds();
        assert_eq!(state.views[&tab].cursor(), after, "stepped out to a stale offset");
        assert!(!state.views[&tab].folds.is_empty(), "and it stayed shut");
    }

    /// A selection reaching into a block still covers the block once it closes:
    /// only the end that went out of sight moves, and it moves the way that
    /// keeps the selection rather than collapsing it.
    #[test]
    fn folding_under_a_selection_keeps_the_selection() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        // From the start of the file into the middle of the first block.
        let into = at_line(&state, doc, 2) + 3;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: 0,
            cursor: into,
            goal_col: None,
            primary: true,
        }]);
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );

        let caret = state.views[&tab].carets()[0];
        assert_eq!(caret.anchor, 0, "the end that was in plain sight did not move");
        assert_eq!(
            caret.cursor,
            at_line(&state, doc, 3),
            "and the one that went out of sight is past the block"
        );
        assert!(!state.views[&tab].folds.is_empty());

        // A selection wholly inside the block has nothing left to show, so it
        // collapses onto the line that is still on screen.
        state.apply(Action::UnfoldAll { tab }, &workers);
        let a = at_line(&state, doc, 1) + 2;
        let b = at_line(&state, doc, 2) + 3;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: a,
            cursor: b,
            goal_col: None,
            primary: true,
        }]);
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );
        let caret = state.views[&tab].carets()[0];
        let head_end = state.docs[doc].line_range(0).1;
        assert_eq!((caret.anchor, caret.cursor), (head_end, head_end));
    }

    /// Moving over a fold steps past it and leaves it shut. Right at the end of
    /// the head line is `{|` becoming `{…|`, not the block springing open.
    #[test]
    fn moving_across_a_fold_steps_over_it_and_never_opens_it() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );
        // The end of the folded line, where the mark is drawn.
        let head_end = state.docs[doc].line_range(0).1;
        let after = at_line(&state, doc, 3);
        state.views.get_mut(&tab).unwrap().set_cursor(head_end, false);

        for motion in [Motion::Right, Motion::WordRight] {
            state.views.get_mut(&tab).unwrap().set_cursor(head_end, false);
            state.apply(Action::MoveCursor { tab, motion, extend: false }, &workers);
            state.sync_folds();
            assert_eq!(state.views[&tab].cursor(), after, "{motion:?} went into the fold");
            assert!(!state.views[&tab].folds.is_empty(), "{motion:?} opened it");
        }

        // And back the other way, to the end of the line that is still on show.
        for motion in [Motion::Left, Motion::WordLeft] {
            state.views.get_mut(&tab).unwrap().set_cursor(after, false);
            state.apply(Action::MoveCursor { tab, motion, extend: false }, &workers);
            state.sync_folds();
            assert_eq!(state.views[&tab].cursor(), head_end, "{motion:?}");
            assert!(!state.views[&tab].folds.is_empty(), "{motion:?} opened it");
        }
    }

    /// A block that runs to the very end of the file — no trailing newline, so
    /// there is not even an empty line under it — has nothing after it to step
    /// out to, so the end of the document is the end of the line still on show.
    #[test]
    fn the_end_of_the_document_inside_a_fold_is_the_head_of_it() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/f.py")),
            Rope::from_str("def m():\n    one()\n    two()"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let head_end = state.docs[doc].line_range(0).1;
        state.apply(
            Action::Fold { tab, at: Some(0), how: tab::FoldOp::Fold },
            &workers,
        );
        assert!(!state.views[&tab].folds.is_empty());

        state.apply(
            Action::MoveCursor { tab, motion: Motion::DocEnd, extend: false },
            &workers,
        );
        state.sync_folds();
        assert_eq!(state.views[&tab].cursor(), head_end);
        assert!(!state.views[&tab].folds.is_empty(), "and it is still shut");
    }

    /// Arriving is not moving: a line asked for by name opens the fold hiding
    /// it, because a caret nobody can see is a caret typing into the dark.
    #[test]
    fn going_to_a_line_inside_a_fold_opens_it() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );
        state.apply(Action::GotoLine { tab, line: 2 }, &workers);
        state.sync_folds();
        assert!(state.views[&tab].folds.is_empty(), "the fold gave way");
        assert_eq!(state.docs[doc].line_of(state.views[&tab].cursor()), 2);
    }

    /// A window that does not fold has nothing folded: the preference and what
    /// is on screen cannot disagree, so turning it off shows everything and the
    /// commands stop making folds the gutter has no arrow to undo.
    #[test]
    fn turning_folding_off_shows_everything_again() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold }, &workers);
        assert!(!state.views[&tab].folds.is_empty());

        state.apply(Action::ToggleFolding, &workers);
        assert!(!state.settings().folding);
        assert!(state.views[&tab].folds.is_empty(), "nothing is hidden any more");

        // And a chord makes no new ones while it is off.
        state.apply(Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold }, &workers);
        assert!(state.views[&tab].folds.is_empty());

        state.apply(Action::ToggleFolding, &workers);
        assert!(state.settings().folding);
        state.apply(Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold }, &workers);
        assert_eq!(state.views[&tab].folds.heads(), vec![0], "and works again after");
    }

    /// A caret arriving inside a fold from somewhere else — a search hit, a
    /// definition jumped to — opens it, which is the whole of what `sync_folds`
    /// is for.
    #[test]
    fn arriving_inside_a_fold_opens_it() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold },
            &workers,
        );
        assert!(!state.views[&tab].folds.is_empty());
        let inside = at_line(&state, doc, 2) + 2;
        state.views.get_mut(&tab).unwrap().set_cursor(inside, false);
        state.sync_folds();
        assert!(
            state.views[&tab].folds.is_empty(),
            "the fold gave way to the caret"
        );
        assert_eq!(state.views[&tab].cursor(), inside);
    }

    /// Folding is a view's own — a clone of the tab folds what it likes — and
    /// typing in either of them moves both views' folds with the text.
    #[test]
    fn folds_belong_to_a_view_and_follow_the_text() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(Action::CloneTab(0), &workers);
        let other = state.active_tab_id().unwrap();
        assert_ne!(other, tab);

        state.apply(
            Action::Fold {
                tab,
                at: Some(at_line(&state, doc, 5)),
                how: tab::FoldOp::Fold,
            },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.heads(), vec![5]);
        assert!(
            state.views[&other].folds.is_empty(),
            "the other view of the same rope folded nothing"
        );

        // A line typed in above the fold carries it down.
        state.views.get_mut(&other).unwrap().set_cursor(0, false);
        state.apply(
            Action::Edit { tab: other, op: EditOp::Insert("// a note\n".into()) },
            &workers,
        );
        state.sync_folds();
        assert_eq!(state.views[&tab].folds.heads(), vec![6]);
    }

    /// The caret is drawn where it can be seen, whatever the window's height
    /// and whichever way word wrap was last toggled.
    ///
    /// The horizontal scrollbar is overlaid on the bottom of the text rather
    /// than taking height from it, so the last row that *fits* is a row with a
    /// bar across it: a follow that counted that row parked the caret
    /// underneath it, which is the caret one row off screen as far as the eye
    /// is concerned. The heights are swept because whether the bar reaches
    /// into the last row at all depends on what the division left over.
    #[test]
    fn the_caret_is_never_parked_under_the_horizontal_scrollbar() {
        let (workers, _rx) = Workers::new();
        // The shipped settings: long documented comments above short entries,
        // which is what makes wrapping move the text so far.
        let text = std::fs::read_to_string("assets/settings/editor.json").unwrap();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/editor.json")),
            Rope::from_str(&text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let line = text
            .lines()
            .position(|l| l.contains("match_scan_limit"))
            .expect("the setting this is about");
        // The end of that line, which is where the caret is hardest to keep.
        let at = state.docs[doc].line_range(line).1 - 1;
        state.apply(Action::PlaceCursor { tab, pos: at, extend: false }, &workers);

        let settle = |state: &mut AppState, height: f32| {
            let mut drawn = (Vec::new(), Vec::new());
            // A view that has never been drawn learns its height, follows its
            // caret, and then holds still; four frames is well past that.
            for _ in 0..4 {
                let (carets, bars, actions) = painted(state, height);
                drawn = (carets, bars);
                for action in actions {
                    state.apply(action, &workers);
                }
            }
            drawn
        };

        for height in [560.0f32, 580.0, 600.0, 617.0, 640.0, 800.0] {
            for _ in 0..2 {
                // Back to the top, so the follow has to bring the caret in.
                state.views.get_mut(&tab).unwrap().scroll_y = 0.0;
                state.views.get_mut(&tab).unwrap().follow_cursor = true;
                let (carets, bars) = settle(&mut state, height);
                let wrap = state.views[&tab].word_wrap;
                let caret = *carets
                    .first()
                    .unwrap_or_else(|| panic!("no caret drawn at {height} (wrap {wrap})"));
                for bar in &bars {
                    assert!(
                        caret.bottom() <= bar.top(),
                        "the caret {caret:?} is under the scrollbar {bar:?} at {height} (wrap {wrap})"
                    );
                }
                state.apply(Action::ToggleWordWrap, &workers);
            }
        }
    }

    fn doc_of(state: &AppState, tab: TabId) -> DocId {
        state.views[&tab].doc
    }

    fn with_a_file() -> (AppState, Workers, TabId) {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/does-not-need-to-exist.rs")),
            Rope::from_str("fn main() {}\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        (state, workers, tab)
    }

    /// The report is about a mark that is there: asking for one where the
    /// checker said nothing opens nothing, and Escape answers the report
    /// before it answers anything else.
    #[test]
    fn a_report_needs_something_to_report() {
        use crate::keymap::command::{Command, Target};
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;

        let ask = |at: usize| Action::ShowReport {
            view: tab,
            at,
            pointer: None,
        };
        state.apply(ask(3), &w);
        assert!(state.win().report.is_none(), "a report about nothing");

        let version = state.docs[doc].version;
        state.docs[doc].corrections.accept(
            version,
            vec![crate::state::document::Correction {
                line: 0,
                start_u16: 3,
                end_line: 0,
                end_u16: 7,
                message: "Possible spelling mistake found.".into(),
                short: "Spelling".into(),
                replacements: vec!["main".into()],
                rule: "MORFOLOGIK_RULE_EN_US".into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: "main".into(),
                language: "en-US".into(),
            }],
        );
        state.apply(ask(4), &w);
        assert_eq!(state.win().report.map(|r| r.at), Some(4));

        // Escape is `close_popup`, and the report is the innermost thing up.
        let close = Command::ClosePopup { all: false }
            .to_action_for(&state, &Target::None)
            .expect("escape resolves to closing the report");
        assert!(matches!(close, Action::CloseReport));
        state.apply(close, &w);
        assert!(state.win().report.is_none());

        // And answering it puts it away: the question has been answered.
        state.apply(ask(4), &w);
        state.apply(Action::IgnoreWord { view: tab, at: 4 }, &w);
        assert!(state.win().report.is_none());
        assert!(state.language_tool.ignores_word("main"));
    }

    /// Text the editor made is one tab, however many times it is asked for:
    /// the answer has not changed, and a second copy of it is a second tab to
    /// close. The habit the fourth rule describes, for a buffer with no file
    /// under it.
    #[test]
    fn asking_twice_for_the_same_answer_lands_in_the_same_tab() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let show = || Action::ShowText {
            label: "Acknowledgements".to_string(),
            text: "whose the syntaxes are".to_string(),
            syntax: Some(std::sync::Arc::from("Markdown")),
        };
        state.apply(show(), &w);
        let first = state.active_tab_id().expect("a tab");
        assert_eq!(state.win().tabs.len(), 1);

        // Somewhere else, and then asked again.
        state.apply(Action::NewFile, &w);
        assert_eq!(state.win().tabs.len(), 2);
        state.apply(show(), &w);
        assert_eq!(state.win().tabs.len(), 2, "a second copy was opened");
        assert_eq!(state.active_tab_id(), Some(first), "not the one already open");
    }

    /// A map arrives saying what each run of text *is*; the window says what
    /// that comes to. The two meet when the map lands, never while painting —
    /// so a map with no column for the colours in force is the bug this
    /// guards: the text would be drawn in the plain foreground, and a whole
    /// file would look uncoloured.
    #[test]
    fn a_map_is_coloured_for_the_window_the_moment_it_arrives() {
        use crate::syntax::{HighlightMap, Span};
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/does-not-need-to-exist.rs")),
            Rope::from_str("fn main() {}\n"),
        ));
        state.open_doc_tab(doc);
        let stack = |text: &str| -> Box<[syntect::parsing::Scope]> {
            Box::from(text.parse::<syntect::parsing::ScopeStack>().unwrap().as_slice())
        };
        let version = state.docs[doc].version;
        let map = HighlightMap {
            first: 0,
            lines: vec![Box::from(vec![Span { start: 0, end: 2, scope: 1 }])],
            stacks: vec![stack("source.rust"), stack("source.rust keyword")],
            ..Default::default()
        };
        state.apply(
            Action::Highlights { doc, version, syntax: None, rules: None, map },
            &w,
        );

        let key = state.win().syntax.key;
        let colors = state.docs[doc]
            .highlights
            .get()
            .and_then(|map| map.palette(key))
            .expect("the window's colours reached the map")
            .to_vec();
        assert_eq!(colors.len(), 2);
        assert_ne!(colors[0], colors[1], "a keyword is not plain text");

        // And picking a different scheme is a different set of colours for
        // the same map: the text did not change, so it is not read again.
        state.apply(Action::SetSyntaxColors("Nord".to_string()), &w);
        let nord = state.win().syntax.key;
        assert_ne!(nord, key, "a different scheme is a different palette");
        let after = state.docs[doc]
            .highlights
            .get()
            .and_then(|map| map.palette(nord))
            .expect("the new colours reached the map")
            .to_vec();
        assert_ne!(after, colors, "Nord is not One Dark");
        // The column for the scheme that is gone goes with it.
        assert!(
            state.docs[doc]
                .highlights
                .get()
                .and_then(|map| map.palette(key))
                .is_none(),
            "the colours before last are still being held"
        );
    }

    /// The wheel writes in the notation that was there, and follows the value
    /// as it changes length: `#f80` picked to a colour with no short form is
    /// three characters longer, and the next turn of the wheel has to land on
    /// the value that is there now.
    #[test]
    fn a_picked_colour_keeps_its_notation_and_takes_its_range_with_it() {
        use crate::keymap::command::{Command, Target};
        let (workers, _rx) = Workers::new();
        let w = workers;
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/does-not-need-to-exist.css")),
            Rope::from_str("a { color: #f80; }\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        // The colours are the colourer's answer, which is a worker away — so
        // the map is handed over here the way a reply would hand it over.
        let version = state.docs[doc].version;
        state.docs[doc].highlights.accept(
            version,
            crate::syntax::HighlightMap {
                first: 0,
                lines: vec![Box::from(Vec::new())],
                prose: Vec::new(),
                colors: vec![crate::syntax::Colored {
                    line: 0,
                    start: 11,
                    end: 15,
                    value: crate::syntax::color::parse("#f80").expect("a colour"),
                }],
                ..Default::default()
            },
        );

        state.apply(
            Action::PickColor { view: tab, at: 12, pointer: None },
            &w,
        );
        let pick = state.win().picker.expect("the wheel opened on the value");
        assert_eq!((pick.start, pick.end), (11, 15));

        // A colour the short form can still say stays short.
        state.apply(Action::ColorPicked { rgba: [255, 255, 255, 255] }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a { color: #fff; }\n");

        // And one it cannot grows — with the range moving to match, which is
        // what the next turn of the wheel writes over.
        state.apply(Action::ColorPicked { rgba: [1, 2, 3, 255] }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a { color: #010203; }\n");
        let pick = state.win().picker.expect("still picking");
        assert_eq!((pick.start, pick.end), (11, 18));

        // The whole drag is one undo, not one per turn of the wheel.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a { color: #f80; }\n");

        // Escape answers the wheel before it answers anything else.
        state.apply(Action::Redo { tab }, &w);
        let close = Command::ClosePopup { all: false }
            .to_action_for(&state, &Target::None)
            .expect("escape resolves to closing the picker");
        assert!(matches!(close, Action::ClosePicker));
        state.apply(close, &w);
        assert!(state.win().picker.is_none());

        // And closing it ends the run. A wheel opened again is another drag,
        // however soon after: two colours picked at two sittings are two
        // steps, where the turns within one sitting were one.
        let version = state.docs[doc].version;
        state.docs[doc].highlights.accept(
            version,
            crate::syntax::HighlightMap {
                first: 0,
                lines: vec![Box::from(Vec::new())],
                prose: Vec::new(),
                colors: vec![crate::syntax::Colored {
                    line: 0,
                    start: 11,
                    end: 18,
                    value: crate::syntax::color::parse("#010203").expect("a colour"),
                }],
                ..Default::default()
            },
        );
        state.apply(
            Action::PickColor { view: tab, at: 12, pointer: None },
            &w,
        );
        assert!(state.win().picker.is_some(), "the wheel opened again");
        state.apply(Action::ColorPicked { rgba: [9, 9, 9, 255] }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a { color: #090909; }\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "a { color: #010203; }\n",
            "back to where the first drag left it, not past it"
        );
    }

    /// The scroll position is a whole row — a view parked on a fraction of one
    /// draws every glyph half a pixel off the grid it was hinted for. Smooth
    /// scrolling is the one thing that has to land between rows, so it is the
    /// one case where the fraction is kept, and turning it back off puts the
    /// view back on a row rather than leaving it stranded between two.
    #[test]
    fn only_a_glide_may_park_between_two_rows() {
        let (workers, _rx) = Workers::new();
        let w = workers;
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/does-not-need-to-exist.rs")),
            Rope::from_str(&"x\n".repeat(200)),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::ScrollTo { tab, y: 3.4, x: 0.0, follow: false }, &w);
        assert_eq!(state.views[&tab].scroll_y, 3.0, "a scroll lands on a row");

        state.apply(Action::ToggleSmoothScrolling, &w);
        state.apply(Action::ScrollTo { tab, y: 3.4, x: 0.0, follow: false }, &w);
        assert_eq!(
            state.views[&tab].scroll_y, 3.4,
            "a glide is the walk to a row, and every frame of it is between two"
        );

        state.apply(Action::ToggleSmoothScrolling, &w);
        assert_eq!(
            state.views[&tab].scroll_y, 3.0,
            "and turning it off is not a view left stranded on a fraction"
        );
    }

    /// A scroll that does not scroll leaves the report alone.
    ///
    /// Every click asks the view to follow the caret, and the view answers
    /// with the offsets it already has. That request used to take the report
    /// down, which meant a click on a mark opened a box that was gone the
    /// frame after — before it had been drawn once.
    #[test]
    fn a_scroll_that_moves_nothing_leaves_the_report_up() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        state.docs[doc].corrections.accept(
            version,
            vec![crate::state::document::Correction {
                line: 0,
                start_u16: 3,
                end_line: 0,
                end_u16: 7,
                message: "Possible spelling mistake found.".into(),
                short: "Spelling".into(),
                replacements: vec!["main".into()],
                rule: "MORFOLOGIK_RULE_EN_US".into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: "main".into(),
                language: "en-US".into(),
            }],
        );
        let ask = Action::ShowReport {
            view: tab,
            at: 4,
            pointer: Some((10.0, 10.0)),
        };
        state.apply(ask, &w);
        assert!(state.win().report.is_some());

        // What "follow the caret" comes to when the caret is already on
        // screen: the offsets the view is at.
        let (y, x) = (state.views[&tab].scroll_y, state.views[&tab].scroll_x);
        state.apply(Action::ScrollTo { tab, y, x, follow: false }, &w);
        assert!(state.win().report.is_some(), "a scroll to where it already is");
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 0.0 }, &w);
        assert!(state.win().report.is_some(), "a wheel that moved nothing");

        // And one that does move the text still takes it down: the box would
        // be pointing at whatever slid into that place.
        state.apply(Action::Scroll { tab, dx: 3.0, dy: 0.0 }, &w);
        assert!(state.win().report.is_none(), "the text moved under it");
    }

    /// Ignoring one word takes one mark off the screen and leaves the rest of
    /// them, and the colours under them, exactly where they were.
    ///
    /// The button used to drop every answer in every open document and every
    /// colour with them, so a click meant to silence one word blanked the
    /// window and filled it in again a round trip later.
    #[test]
    fn ignoring_a_word_takes_its_own_mark_and_no_others() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        let mark = |start: usize, end: usize, text: &str, rule: &str| {
            crate::state::document::Correction {
                line: 0,
                start_u16: start,
                end_line: 0,
                end_u16: end,
                message: String::new(),
                short: String::new(),
                replacements: vec!["main".into()],
                rule: rule.into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: text.into(),
                language: "en-US".into(),
            }
        };
        state.docs[doc].corrections.accept(
            version,
            vec![
                mark(3, 7, "main", "MORFOLOGIK_RULE_EN_US"),
                mark(8, 10, "fn", "MORFOLOGIK_RULE_EN_US"),
                mark(11, 12, "x", "PROPER_NOUNS"),
            ],
        );

        state.apply(Action::IgnoreWord { view: tab, at: 4 }, &w);
        let left = state.docs[doc].corrections.get().expect("still marks to draw");
        assert_eq!(
            left.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["fn", "x"],
            "the word that was ignored, and only it",
        );

        // A rule is the same question about a different column of the answer.
        state.apply(Action::IgnoreRule { view: tab, at: 11 }, &w);
        let left = state.docs[doc].corrections.get().expect("still marks to draw");
        assert_eq!(
            left.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["fn"],
        );
    }

    /// A jump within a file is a place to come back to, and a step is not:
    /// back would look like nothing happened if every arrow key were a place.
    #[test]
    fn back_returns_from_a_jump_and_ignores_a_step() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;
        let go = |back: bool| Action::Navigate {
            back,
            across_files: false,
            edits: false,
        };

        state.apply(Action::GotoLine { tab, line: 10 }, &w);
        state.apply(Action::GotoLine { tab, line: 150 }, &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 150));

        state.apply(go(true), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 10));
        state.apply(go(false), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 150));

        // A move within the place we are in is that place moving, not a new
        // one: back still goes to 10, and forward comes back to where the
        // caret actually got to rather than where it first landed.
        state.apply(Action::GotoLine { tab, line: 152 }, &w);
        state.apply(go(true), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 10));
        state.apply(go(false), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 152));
    }

    /// One trail, whichever file the place is in: back is the place before
    /// this one, and the modified chord is the place before this one in
    /// another file. And an edit above a remembered place moves it with the
    /// text.
    #[test]
    fn the_trail_crosses_tabs_and_follows_edits() {
        let (mut state, w, first) = with_a_file();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(50)),
        ));
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        assert_ne!(first, second);

        // Switching tabs is what puts the other view on the trail.
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::GotoLine { tab: second, line: 40 }, &w);

        // Back is the place before this one, which is in this same file.
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.active_tab_id(), Some(second));
        assert_eq!(state.views[&second].cursor(), 0);
        // And once more reaches the file we were in before that.
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.active_tab_id(), Some(first));
        // Forward across files reads past the places in the file we are in.
        state.apply(
            Action::Navigate { back: false, across_files: true, edits: false },
            &w,
        );
        assert_eq!(state.active_tab_id(), Some(second));

        // Typing above a remembered place moves that place with the text: the
        // trail is mapped through the edit exactly as the carets are.
        state.apply(Action::GotoLine { tab: second, line: 40 }, &w);
        let was = state.views[&second].cursor();
        state.apply(Action::GotoLine { tab: second, line: 0 }, &w);
        state.apply(
            Action::Edit {
                tab: second,
                op: EditOp::Insert("hello".into()),
            },
            &w,
        );
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.views[&second].cursor(), was + 5);
    }

    /// Go to Last Edit walks the same trail past the places you only read: a
    /// file browsed on the way back to the thing you were writing is not
    /// somewhere the chord should stop.
    #[test]
    fn the_last_edit_skips_the_places_that_were_only_read() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(300));
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;

        // Written here...
        state.apply(Action::GotoLine { tab, line: 50 }, &w);
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("hello".into()),
            },
            &w,
        );
        // ...then read there, and there.
        state.apply(Action::GotoLine { tab, line: 150 }, &w);
        state.apply(Action::GotoLine { tab, line: 250 }, &w);

        state.apply(
            Action::Navigate { back: true, across_files: false, edits: true },
            &w,
        );
        assert_eq!(
            state.docs[doc].line_of(state.views[&tab].cursor()),
            50,
            "the last place the text was changed, not the last place looked at"
        );
        // And plain back from there is still the trail, in order.
        state.apply(
            Action::Navigate { back: false, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.views[&tab].cursor(), line(&state, 150));
    }

    /// A window putting its tabs back is not somebody going anywhere. Each
    /// restored file lands as the active tab, so without this the trail comes
    /// back holding the restore rather than the work it was keeping.
    #[test]
    fn a_window_coming_back_writes_no_places() {
        let (mut state, w, _tab) = with_a_file();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(50)),
        ));
        // As a restore leaves it: the window is waiting to be told which tab
        // was active, which is true for exactly as long as it is coming back.
        state.win_mut().pending_active = Some(0);
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::GotoLine { tab: second, line: 40 }, &w);

        state.win_mut().pending_active = None;
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(
            state.win().status, "no earlier place",
            "nothing the restore did is a place"
        );
    }

    /// Arriving somewhere by a jump that had to *read* the file first is
    /// still arriving: the place you jumped from has to be behind you the
    /// moment you land, not one action later.
    #[test]
    fn a_jump_that_waits_for_a_read_still_leaves_a_way_back() {
        let (mut state, w, first) = with_a_file();
        state.apply(Action::GotoLine { tab: first, line: 0 }, &w);
        let path = PathBuf::from("/tmp/jumped-to.rs");

        // A definition, a diagnostic, a symbol: somewhere in a file nobody
        // here holds yet, so the caret stays put until the read lands.
        state.apply(
            Action::RevealLocation { path: path.clone(), line: 30, col: 0, utf16: false },
            &w,
        );
        assert!(state.pending_goto.is_some(), "still on its way");
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "line\n".repeat(60),
                disk: None,
            },
            &w,
        );
        assert!(state.pending_goto.is_none(), "landed");
        let landed = state.active_tab_id().unwrap();
        assert_ne!(landed, first, "in the file we jumped to");

        // And back, right away, with nothing else having happened.
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(
            state.active_tab_id(),
            Some(first),
            "the place we jumped from"
        );
    }

    /// A file rewritten under us — by a formatter, by git, by another
    /// program — moves the places you were working in it, exactly as it moves
    /// the carets. A place that kept its offset would send you back to a line
    /// that is no longer the one you were on.
    #[test]
    fn a_reload_moves_the_places_in_that_file() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let path = state.docs[doc].path.clone().unwrap();
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;

        state.apply(Action::GotoLine { tab, line: 100 }, &w);
        state.apply(Action::GotoLine { tab, line: 10 }, &w);

        // Ten lines arrive above everything, from outside the editor.
        let text = format!("{}{}", "new\n".repeat(10), "line\n".repeat(200));
        state.apply(
            Action::FileReloaded { path, text, disk: Some(1) },
            &w,
        );

        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(
            state.docs[doc].line_of(state.views[&tab].cursor()),
            110,
            "the line we were on, where it is now"
        );
        assert_eq!(state.views[&tab].cursor(), line(&state, 110));
    }

    /// Going back while a peek is up takes the peek down. A peek is a look at
    /// something without leaving, and going back is leaving — and while one is
    /// up it holds the keyboard, so a caret moved into the tab underneath it
    /// would be a caret nobody is typing into.
    #[test]
    fn going_back_from_a_peek_takes_the_peek_down() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let here = state.docs[doc].path.clone().unwrap();
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;

        // Two places in the file, so there is somewhere to go back to.
        state.apply(Action::GotoLine { tab, line: 10 }, &w);
        state.apply(Action::GotoLine { tab, line: 150 }, &w);

        // And a peek at a third, which takes the keyboard.
        let one = ask(&mut state, tab, Ask::Definition, true);
        state.apply(
            Action::LspReply {
                request: one,
                reply: LspReply::Locations(vec![Loc { path: here, line: 80, character: 0 }]),
            },
            &w,
        );
        assert_eq!(state.win().popups.len(), 1, "peeking");

        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert!(state.win().popups.is_empty(), "and no longer peeking");
        assert_eq!(
            state.views[&tab].carets().len(),
            1,
            "arriving is a place, not an arrangement of carets"
        );
        assert_eq!(
            state.views[&tab].cursor(),
            line(&state, 150),
            "back in the file, where the keyboard now is"
        );
    }

    /// An afternoon's work, walked. The pieces are tested one at a time
    /// above; this is the thing itself — write something, read two places,
    /// go and work in another file, and then find your way back through all
    /// of it — because what the trail is worth is decided by what it holds
    /// after a hundred actions, not by any one of them.
    #[test]
    fn a_session_of_work_walks_back_the_way_it_was_worked() {
        let (mut state, w, a) = with_a_file();
        let doc_a = state.views[&a].doc;
        state.docs[doc_a].text = Rope::from_str(&"line\n".repeat(500));
        let doc_b = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(300)),
        ));
        let line_a = |state: &AppState, n: usize| state.docs[doc_a].line_range(n).0;
        let at = |state: &AppState, tab: TabId| {
            let doc = state.views[&tab].doc;
            state.docs[doc].line_of(state.views[&tab].cursor())
        };
        let typing = |tab: TabId| Action::Edit {
            tab,
            op: EditOp::Insert("x".into()),
        };
        let go = |back: bool, edits: bool| Action::Navigate {
            back,
            across_files: false,
            edits,
        };

        // Written at the top of the file...
        state.apply(Action::GotoLine { tab: a, line: 10 }, &w);
        state.apply(typing(a), &w);
        // ...then read two other parts of it, jumping between them.
        state.apply(Action::GotoLine { tab: a, line: 200 }, &w);
        state.apply(Action::GotoLine { tab: a, line: 400 }, &w);
        // ...and moving about within the second changes nothing: it is one
        // place, and it is where the caret got to.
        state.apply(Action::GotoLine { tab: a, line: 410 }, &w);

        // Then off to another file, and worked in. The tab is made the way
        // the editor makes one — the switch to it is an action, because
        // every way a file is opened runs through `apply`, and it is that
        // action which notices the place being left.
        state.open_doc_tab(doc_b);
        let b = state.active_tab_id().unwrap();
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(typing(b), &w);

        // Back through all of it, one place per press, newest first.
        state.apply(go(true, false), &w);
        assert_eq!(state.active_tab_id(), Some(a), "the file we left");
        assert_eq!(at(&state, a), 410, "where we had got to in it");
        state.apply(go(true, false), &w);
        assert_eq!(at(&state, a), 200);
        state.apply(go(true, false), &w);
        assert_eq!(at(&state, a), 10, "where the writing was");
        state.apply(go(true, false), &w);
        assert_eq!(state.win().status, "no earlier place", "and that is all of it");
        assert_eq!(at(&state, a), 10, "which leaves the caret where it was");

        // And forward again, the same way.
        state.apply(go(false, false), &w);
        assert_eq!(at(&state, a), 200);
        state.apply(go(false, false), &w);
        assert_eq!(at(&state, a), 410);
        state.apply(go(false, false), &w);
        assert_eq!(state.active_tab_id(), Some(b), "back to the work");

        // The last edit is neither of the places that were only read.
        state.apply(go(true, true), &w);
        assert_eq!(state.active_tab_id(), Some(a));
        assert_eq!(at(&state, a), 10);

        // Working somewhere else from here is the other branch: what was
        // ahead was the way back to the file we were in, and we did not take
        // it.
        state.apply(Action::GotoLine { tab: a, line: 400 }, &w);
        state.apply(typing(a), &w);
        state.apply(go(false, false), &w);
        assert_eq!(state.win().status, "no later place");
        assert_eq!(at(&state, a), 400, "still where we are working");
        // But the way back to where the writing was is untouched.
        state.apply(go(true, false), &w);
        assert_eq!(at(&state, a), 10);
        assert_eq!(state.views[&a].cursor(), line_a(&state, 10) + 1, "after what was typed there");
    }

    /// Going back from the palette is going back. A command run by name
    /// arrives wrapped in `RunCommand`, and the walk it does is still the
    /// trail moving its own cursor — not somewhere the user went, which would
    /// be recorded in front of where they had just gone and take the way
    /// forward with it.
    #[test]
    fn going_back_by_name_is_not_somewhere_you_went() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(300));
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;
        let by_name = |back: bool| {
            Action::RunCommand(crate::keymap::Command::Navigate {
                back,
                across_files: false,
                edits: false,
            })
        };

        state.apply(Action::GotoLine { tab, line: 10 }, &w);
        state.apply(Action::GotoLine { tab, line: 200 }, &w);

        state.apply(by_name(true), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 10), "back, from the palette");
        state.apply(by_name(false), &w);
        assert_eq!(
            state.views[&tab].cursor(),
            line(&state, 200),
            "and forward still leads back to where we were"
        );
    }

    /// The trail belongs to the window it was walked in. One list for the
    /// program meant going back in the window you were reading in could raise
    /// the *other* window and move a caret nobody was looking at.
    #[test]
    fn the_trail_is_this_windows() {
        let (mut state, w, first) = with_a_file();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(50)),
        ));
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        // A trail in the first window: two tabs, and a step between them.
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        let one = state.win().id;

        state.apply(Action::NewWindow, &w);
        let two = state.win().id;
        assert_ne!(one, two);
        // Nothing has been walked here, so there is nowhere to go back to —
        // and going back must not reach into the window next door.
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.win().id, two, "still in the window that asked");
        assert_eq!(
            state.win_by(one).unwrap().active_tab_id(),
            Some(second),
            "and the other window is showing what it was showing"
        );

        // Back in the window that has the trail, it still walks.
        state.window = one;
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.active_tab_id(), Some(first));
    }

    /// A file you closed is still somewhere you were working: the place is
    /// kept as the file and the line it was on, so going back asks for that
    /// file — the same way anything is opened — rather than losing the place
    /// with the tab.
    #[test]
    fn back_asks_for_a_file_whose_tab_was_closed() {
        let (mut state, w, _first) = with_a_file();
        let path = PathBuf::from("/tmp/closed-but-worked-in.rs");
        let doc = state.docs.insert(Document::new(
            Some(path.clone()),
            Rope::from_str(&"line\n".repeat(50)),
        ));
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::GotoLine { tab: second, line: 40 }, &w);
        state.apply(Action::SelectTab(0), &w);

        // The tab holding it goes, and the rope with it: the place it named
        // becomes the file and the line, which is what can be opened again.
        state.apply(Action::CloseTab(1), &w);
        assert!(state.doc_by_path(&path).is_none(), "nothing holds it now");

        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(
            state.pending_goto,
            Some((path, 40, 0, false)),
            "the file we were working in, at the line we were on"
        );
    }

    /// The wheel stops with the last line at the bottom of the window, not at
    /// the top of it — and says so again when the window changes shape.
    #[test]
    fn scrolling_stops_at_the_end_of_the_file() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"x\n".repeat(100));
        // The stop at the end is what this is about, so it is asked for here
        // rather than taken from whichever way the preference ships.
        state.settings_mut().scroll_past_end = false;

        state.apply(Action::ViewportRows { tab, rows: 30, tail: -1.0 }, &w);
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 9_999.0 }, &w);
        assert_eq!(state.views[&tab].scroll_y, 71.0);

        // A taller window shows more, so there is less left to scroll to, and
        // the view is pulled back rather than left past the end.
        state.apply(Action::ViewportRows { tab, rows: 90, tail: -1.0 }, &w);
        assert_eq!(state.views[&tab].scroll_y, 11.0);

        // And with scrolling past the end allowed, the last line may sit at
        // the top like any other.
        state.settings_mut().scroll_past_end = true;
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 9_999.0 }, &w);
        assert_eq!(state.views[&tab].scroll_y, 100.0);
    }

    fn ask(state: &mut AppState, view: TabId, kind: Ask, peek: bool) -> u64 {
        let doc = state.views[&view].doc;
        let version = state.docs[doc].version;
        let request = state.next_ask;
        state.next_ask += 1;
        state.asks.insert(
            request,
            PendingAsk {
                kind,
                view,
                anchor: 3,
                doc,
                version,
                peek,
                auto: false,
                // The tests hand a reply straight in; the formatter round trip
                // is a worker, and not what any of them are about.
                formatted: true,
            },
        );
        request
    }

    /// A hover answer becomes a popup: a read-only document of its own, a view
    /// of its own in the same map tabs use, and a fenced signature that kept
    /// the language it was tagged with.
    #[test]
    fn a_hover_reply_opens_a_popup_that_is_an_editor() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover, false);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("```rust\nfn main()\n```\n\nThe entry point.".into()),
            },
            &w,
        );

        assert_eq!(state.win().popups.len(), 1);
        let popup = &state.win().popups[0];
        assert_eq!(popup.origin, tab);
        assert_eq!(popup.anchor, 3);
        // It is a view like any other: the keyboard follows it, and the editor
        // widget finds it exactly where it finds a tab's.
        assert_eq!(state.focus(), Some(popup.id));
        let doc = &state.docs[state.views[&popup.id].doc];
        assert!(doc.read_only);
        // The fence markers are gone and the code kept its own language: the
        // signature is Rust and the prose around it is markdown.
        assert_eq!(doc.text.to_string(), "fn main()\n\nThe entry point.");
        assert_eq!(doc.segments[0].language, Language::Rust);
        assert_eq!(doc.segments[1].language, Language::Markdown);
        // And it is not a tab.
        assert_eq!(state.win().tabs.len(), 1);
    }

    /// Lazy, never stale: an answer about text that has been edited since is
    /// dropped rather than shown against text it does not describe.
    #[test]
    fn a_reply_about_an_edited_document_is_dropped() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover, false);
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("x".into()),
            },
            &w,
        );
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("stale".into()),
            },
            &w,
        );
        assert!(state.win().popups.is_empty());
        // And the request is not left waiting forever either.
        assert!(state.asks.is_empty());
    }

    /// Popups chain, and a chain is replaced from the point it forks: asking
    /// again from the same view takes down what the old answer opened, and the
    /// documents behind them go with it.
    #[test]
    fn asking_again_replaces_the_chain_below() {
        let (mut state, w, tab) = with_a_file();
        let docs_before = state.docs.len();

        let first = ask(&mut state, tab, Ask::Hover, false);
        state.apply(
            Action::LspReply {
                request: first,
                reply: LspReply::Hover("one".into()),
            },
            &w,
        );
        let inner_origin = state.win().popups[0].id;
        // A hover asked from inside the popup: the chain grows.
        let nested = ask(&mut state, inner_origin, Ask::Hover, false);
        state.apply(
            Action::LspReply {
                request: nested,
                reply: LspReply::Hover("two".into()),
            },
            &w,
        );
        assert_eq!(state.win().popups.len(), 2);
        assert_eq!(state.docs.len(), docs_before + 2);

        // Asking the tab again replaces both.
        let again = ask(&mut state, tab, Ask::Hover, false);
        state.apply(
            Action::LspReply {
                request: again,
                reply: LspReply::Hover("three".into()),
            },
            &w,
        );
        assert_eq!(state.win().popups.len(), 1);
        assert_eq!(state.docs.len(), docs_before + 1);
        assert_eq!(state.views.len(), 2);

        // Closing it leaves nothing behind.
        state.apply(Action::CloseAllPopups, &w);
        assert!(state.win().popups.is_empty());
        assert_eq!(state.docs.len(), docs_before);
        assert_eq!(state.views.len(), 1);
        assert_eq!(state.focus(), Some(tab));
    }

    /// One render pass, with a popup up.
    ///
    /// There is no window here — egui runs perfectly well against a `RawInput`
    /// — so this is the whole UI pass: the menu bar, the tab bar, the editor,
    /// and the popup drawn over it through the editor's own code. It is the
    /// test that a popup is really just a view: if it were not, laying one out
    /// inside the editor that owns it is where that would fall apart.
    /// What an editor with nothing happening in it asks the frame loop for.
    ///
    /// This is the whole of idle cost: eframe sleeps until the shortest delay
    /// the frame asked for, so a frame that asks for zero is an editor pinned
    /// at the refresh rate for as long as it is open. It has been one: the
    /// caret's fade asked for its next step 16 ms out, egui subtracts its
    /// predicted frame time from every deadline, and 16 ms became "now".
    ///
    /// A real file, drawn at a window's size, through the whole UI — the
    /// cheapest way to ask the question is to run a frame and read the answer.
    #[test]
    fn an_idle_frame_lets_the_editor_sleep() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let text = std::fs::read_to_string("src/tabs/editor.rs").unwrap();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/idle.rs")),
            Rope::from_str(&text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::ViewportRows { tab, rows: 40, tail: 0.0 }, &workers);

        let frame = |state: &mut AppState, ctx: &egui::Context, time: f64, focused: bool| {
            let mut viewports = egui::ViewportIdMap::default();
            viewports.insert(
                egui::ViewportId::ROOT,
                egui::ViewportInfo { focused: Some(focused), ..Default::default() },
            );
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 880.0),
                )),
                viewports,
                time: Some(time),
                ..Default::default()
            };
            let mut actions = Vec::new();
            let out = ctx.run_ui(raw, |ui| actions = crate::ui::render(state, ui));
            for action in actions {
                state.apply(action, &workers);
            }
            out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };

        // A cycle of the caret's blink, each frame arriving when the one
        // before it asked to be woken. The first frames are a view learning
        // its size and asking for its colours; from then on nothing but the
        // caret is moving, and it is worth a couple of dozen frames a second
        // at its busiest — not the hundreds an immediate repaint would take.
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frames = 0;
        for _ in 0..4 {
            time += frame(&mut state, &ctx, time, true).as_secs_f64();
        }
        while time < 2.0 {
            let delay = frame(&mut state, &ctx, time, true);
            assert!(
                delay > std::time::Duration::ZERO,
                "an idle frame asked to be drawn again immediately: {:?}",
                ctx.repaint_causes()
            );
            time += delay.as_secs_f64();
            frames += 1;
        }
        assert!(frames < 60, "{frames} frames in two idle seconds");

        // And a window the keyboard is not in asks for nothing at all: there
        // is no caret to blink there, so the process sleeps until the user
        // comes back to it.
        let ctx = egui::Context::default();
        frame(&mut state, &ctx, 9.0, false);
        let delay = frame(&mut state, &ctx, 9.0, false);
        assert_eq!(
            delay,
            std::time::Duration::MAX,
            "an unfocused window kept painting: {:?}",
            ctx.repaint_causes()
        );
    }

    fn render_with(
        state: &AppState,
        events: Vec<egui::Event>,
    ) -> (Vec<Action>, egui::Context) {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            // A window's worth of room, or everything lands in a 0×0 rect.
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let _ = ctx.run_ui(raw, |ui| {
            actions = crate::ui::render(state, ui);
        });
        (actions, ctx)
    }

    #[test]
    fn a_popup_draws_over_the_editor_and_escape_takes_it_down() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover, false);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("```rust\nfn main()\n```\n\nthe entry point".into()),
            },
            &w,
        );
        assert_eq!(state.win().popups.len(), 1);

        // A frame with the popup up, and nothing else happening. It really is
        // on screen: the editor laid it out where the text it points at is.
        let (actions, ctx) = render_with(&state, Vec::new());
        // A view that has never been drawn does not know how many rows it
        // fits, text that has never been coloured has to ask for colours, and
        // a view seeing its caret for the first time starts following it.
        // Nothing else happens.
        assert!(
            actions.iter().all(|a| matches!(
                a,
                Action::ViewportRows { .. }
                    | Action::HighlightWindow { .. }
                    | Action::FollowCaret { .. }
            )),
            "an idle frame did something"
        );
        let area = ctx
            .memory(|m| m.area_rect(egui::Id::new(("popup", state.win().popups[0].id))))
            .expect("the popup was not drawn");
        assert!(area.width() > 100.0 && area.height() > 20.0, "{area:?}");

        // Escape closes the popup rather than collapsing carets: both are bound
        // to it, and the popup is what is in front.
        let escape = vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let (actions, _) = render_with(&state, escape);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::ClosePopup)),
            "escape with a popup up should close it"
        );
        for action in actions {
            state.apply(action, &w);
        }
        assert!(state.win().popups.is_empty());
    }

    /// Wrapping the text moves the rows out from under the caret without
    /// touching the caret, and the frame that lays them out again is the only
    /// thing that can see it has gone off screen. This is the bug word wrap
    /// had: the follow counted *document* lines, so a view whose caret was
    /// twenty lines down thought it was showing it while wrapping had pushed
    /// it a hundred rows below the bottom edge.
    #[test]
    fn wrapping_the_text_brings_the_caret_back_onto_the_screen() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        // Lines far wider than the window, so each is many rows once wrapped.
        let text: String = (0..80)
            .map(|n| format!("{n} {}\n", "word ".repeat(60)))
            .collect();
        state.docs[doc].text = Rope::from_str(&text);
        let at = state.docs[doc].line_range(20).0;
        state.apply(Action::PlaceCursor { tab, pos: at, extend: false }, &w);

        // Drawn once unwrapped, with the caret comfortably on screen: the view
        // learns its height, and asks for no scroll.
        let settle = |state: &mut AppState| {
            let (actions, _) = render_with(state, Vec::new());
            let scrolled = actions
                .iter()
                .any(|a| matches!(a, Action::ScrollTo { .. }));
            for action in actions {
                state.apply(action, &w);
            }
            scrolled
        };
        settle(&mut state);
        assert!(!settle(&mut state), "an unwrapped view followed a caret it was already showing");
        assert!(state.views[&tab].follow_cursor, "a view showing its caret follows it");
        let before = state.views[&tab].scroll_y;

        // Wrap it. The caret's line is still twenty lines down and now a
        // hundred-odd rows down, so the view has to come with it.
        state.apply(Action::ToggleWordWrap, &w);
        assert!(settle(&mut state), "wrapping left the caret off screen");
        assert!(state.views[&tab].scroll_y > before);
        // And it settles: the caret is on screen, so the next frame asks for
        // nothing rather than the two ends of the window pulling at each other.
        assert!(!settle(&mut state), "the follow disagreed with itself");
    }

    /// Scrolling away from the caret is the one thing allowed to leave it off
    /// screen — a wheel notch means "show me somewhere else", and a view that
    /// snapped back would be a view that cannot be read. Scrolling back to it
    /// starts the following again.
    #[test]
    fn a_view_scrolled_off_its_caret_stays_where_it_was_put() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(400));
        let settle = |state: &mut AppState| {
            let (actions, _) = render_with(state, Vec::new());
            let scrolled = actions
                .iter()
                .any(|a| matches!(a, Action::ScrollTo { .. }));
            for action in actions {
                state.apply(action, &w);
            }
            scrolled
        };
        settle(&mut state);
        assert!(state.views[&tab].follow_cursor);

        state.apply(Action::Scroll { tab, dx: 0.0, dy: 300.0 }, &w);
        assert!(!state.views[&tab].follow_cursor, "a wheel notch keeps following");
        assert!(!settle(&mut state), "the view was dragged back to the caret");
        assert_eq!(state.views[&tab].scroll_y, 300.0);

        // Back where the caret is: the view follows it again, and still does
        // not scroll — it is already showing it.
        state.apply(Action::Scroll { tab, dx: 0.0, dy: -300.0 }, &w);
        assert!(!settle(&mut state));
        assert!(state.views[&tab].follow_cursor, "the caret came back and was not picked up");
    }

    /// And sideways, which is the same thing on the other axis: dragging the
    /// horizontal bar away from the caret leaves it off screen across while its
    /// row is still perfectly on screen down. A re-arm that only asked about
    /// the row armed the follow on the very next frame and yanked the view
    /// straight back to the caret's column.
    #[test]
    fn a_view_scrolled_sideways_off_its_caret_stays_where_it_was_put() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"word ".repeat(200).repeat(20));
        state.apply(Action::PlaceCursor { tab, pos: 20, extend: false }, &w);
        let settle = |state: &mut AppState| {
            let (actions, _) = render_with(state, Vec::new());
            let scrolled = actions
                .iter()
                .any(|a| matches!(a, Action::ScrollTo { .. }));
            for action in actions {
                state.apply(action, &w);
            }
            scrolled
        };
        settle(&mut state);
        assert!(state.views[&tab].follow_cursor);

        // What dragging the bar asks for.
        state.apply(Action::ScrollTo { tab, y: 0.0, x: 100.0, follow: false }, &w);
        assert!(!settle(&mut state), "the view was dragged back to the caret");
        assert_eq!(state.views[&tab].scroll_x, 100.0);
        assert!(!state.views[&tab].follow_cursor);

        // Back where the caret is: following again, and still no scroll.
        state.apply(Action::ScrollTo { tab, y: 0.0, x: 0.0, follow: false }, &w);
        assert!(!settle(&mut state));
        assert!(state.views[&tab].follow_cursor, "the caret came back and was not picked up");
    }

    /// The offer names what was looked for and shows the exact argv, as shell,
    /// and running it is a separate step the user has to take.
    #[test]
    fn a_missing_server_is_offered_as_a_command_to_read_first() {
        let (mut state, w, tab) = with_a_file();
        state.apply(
            Action::LspStatusChanged {
                language: Language::Rust,
                status: LspStatus::NotInstalled("rust-analyzer".into()),
            },
            &w,
        );
        // Asking a server that was never installed offers the install instead
        // of failing quietly.
        state.apply(
            Action::LspQuery {
                view: tab,
                kind: Ask::Hover,
                at: None,
                peek: false,
                auto: false,
            },
            &w,
        );

        let popup = state.win().popups.first().expect("no offer");
        let plan = match &popup.kind {
            PopupKind::Install {
                language,
                plan,
                running,
            } => {
                assert_eq!(*language, Language::Rust);
                assert!(!*running, "nothing may run before it is asked for");
                plan.clone().expect("rust-analyzer can be installed")
            }
            _ => panic!("expected an install offer"),
        };
        assert_eq!(
            plan.steps[0].argv,
            ["rustup", "component", "add", "rust-analyzer"]
        );

        let doc = &state.docs[state.views[&popup.id].doc];
        let text = doc.text.to_string();
        // Every candidate is named, and the command that would run is in the
        // document verbatim — what is on screen is what runs.
        assert!(text.contains("rust-analyzer"), "{text}");
        assert!(text.contains(&plan.steps[0].argv.join(" ")), "{text}");
        assert!(
            doc.segments.iter().any(|s| s.language == Language::Bash),
            "the command should read as shell"
        );

        // It draws, chrome and all, and nothing runs from drawing it.
        let (actions, ctx) = render_with(&state, Vec::new());
        assert!(!actions.iter().any(|a| matches!(a, Action::RunInstall { .. })));
        assert!(
            ctx.memory(|m| m.area_rect(egui::Id::new(("popup", popup.id))))
                .is_some(),
            "the offer was not drawn"
        );
    }

    /// Output lands in the same document, and a successful install re-announces
    /// the open files — the point was to make it work now.
    #[test]
    fn install_output_streams_into_the_popup_and_success_retries_the_server() {
        let (mut state, w, tab) = with_a_file();
        state.apply(Action::OfferInstall { view: tab }, &w);
        let popup = state.win().popups[0].id;
        let doc = state.views[&popup].doc;

        state.apply(
            Action::InstallOutput {
                job: Job::Server(Language::Rust),
                line: "downloading…".into(),
            },
            &w,
        );
        assert!(state.docs[doc].text.to_string().contains("downloading…"));

        // The file was announced to a server that could not start — that is
        // what `lsp_open` records — and after a successful install it has to
        // be announced again, or nothing would ever reach the new server.
        state
            .docs
            .get_mut(state.views[&tab].doc)
            .unwrap()
            .lsp_open = true;
        state.apply(
            Action::InstallFinished {
                job: Job::Server(Language::Rust),
                ok: true,
                detail: String::new(),
            },
            &w,
        );
        assert!(
            state.docs[state.views[&tab].doc].lsp_open,
            "the document is open with the server again"
        );
        assert!(state.docs[doc].text.to_string().contains("starting the server"));
        assert!(!state.lsp.contains_key(&Language::Rust));
    }

    /// Diagnostics are an opinion about a version of the text, and the one
    /// about the text on screen wins however late it is — a publish for three
    /// keystrokes ago arriving second used to replace it, and paint marks in
    /// the columns the words used to be in.
    #[test]
    fn a_complaint_about_older_text_does_not_replace_one_about_this_text() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        let complaint = |message: &str| document::Diagnostic {
            line: 0,
            start_u16: 0,
            end_line: 0,
            end_u16: 2,
            severity: document::Severity::Error,
            message: message.into(),
            source: None,
        };

        state.apply(
            Action::Diagnostics { path: path.clone(), version: Some(5), items: vec![complaint("now")] },
            &w,
        );
        state.apply(
            Action::Diagnostics { path: path.clone(), version: Some(3), items: vec![complaint("then")] },
            &w,
        );
        let items = state.docs[doc].diagnostics.get().expect("something was said");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].message, "now", "the older answer lost the race");

        // The newer one still lands, and a server that names no version at all
        // is taken at its word, as it always has been.
        state.apply(
            Action::Diagnostics { path: path.clone(), version: Some(6), items: vec![complaint("later")] },
            &w,
        );
        assert_eq!(state.docs[doc].diagnostics.get().unwrap()[0].message, "later");
    }

    /// The pointer moves along a line of code and each word supersedes the one
    /// before it. Only the newest question is still worth an answer — the
    /// others are called off rather than left running, because a server asked
    /// forty questions nobody will read answers all forty.
    #[test]
    fn a_question_asked_again_replaces_the_one_before_it() {
        let (mut state, w, tab) = with_a_file();
        for at in 0..6 {
            state.apply(
                Action::LspQuery { view: tab, kind: Ask::Hover, at: Some(at), peek: false, auto: true },
                &w,
            );
        }
        assert_eq!(state.asks.len(), 1, "one question outstanding, not six");

        // A different question about the same view is a different question:
        // asking where something is defined does not call off asking what it
        // is.
        state.apply(
            Action::LspQuery { view: tab, kind: Ask::Definition, at: Some(3), peek: false, auto: false },
            &w,
        );
        assert_eq!(state.asks.len(), 2);
    }

    /// What the server has been told is tracked by the numbers, not by a flag:
    /// a splice bumps the version and records a change, so the two agree — and
    /// anything that replaced the rope instead leaves them disagreeing, which
    /// is what says the next message has to be the whole file.
    #[test]
    fn what_the_server_has_been_told_is_kept_by_the_numbers() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.notify_lsp_open(doc, &w);
        assert_eq!(state.docs[doc].lsp_synced, state.docs[doc].version);

        state.docs[doc].apply_edit(&document::Edit {
            start: 0,
            removed: String::new(),
            inserted: "x".into(),
        });
        assert_eq!(state.docs[doc].lsp_changes.len(), 1);
        assert_eq!(
            state.docs[doc].lsp_synced + 1,
            state.docs[doc].version,
            "one splice, one version, one change to describe it"
        );

        state.notify_lsp_change(doc, &w);
        assert!(state.docs[doc].lsp_changes.is_empty(), "the changes went with the message");
        assert_eq!(state.docs[doc].lsp_synced, state.docs[doc].version);

        // A reload replaces the rope: the version moves and no change
        // describes it, which is the disagreement that means "send the file".
        state.docs[doc].text = Rope::from_str("everything else\n");
        state.docs[doc].version += 1;
        assert_ne!(
            state.docs[doc].lsp_synced + state.docs[doc].lsp_changes.len() as u64,
            state.docs[doc].version
        );
        state.notify_lsp_change(doc, &w);
        assert_eq!(state.docs[doc].lsp_synced, state.docs[doc].version);

        // And announcing it again is a clean slate at both ends.
        state.docs[doc].apply_edit(&document::Edit {
            start: 0,
            removed: String::new(),
            inserted: "y".into(),
        });
        state.docs[doc].lsp_open = false;
        state.notify_lsp_open(doc, &w);
        assert!(state.docs[doc].lsp_changes.is_empty());
        assert_eq!(state.docs[doc].lsp_synced, state.docs[doc].version);
    }

    /// A squiggle says what it says in the popup, never in a tooltip beside
    /// it — including when there is no server to add anything to it, which is
    /// exactly when the tooltip used to be the only thing that appeared.
    #[test]
    fn a_squiggle_answers_in_the_popup_with_no_server_to_ask() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        // Plain text: nothing claims to have a language server for it, so the
        // query gets no further than the complaint.
        let path = PathBuf::from("/tmp/does-not-need-to-exist.txt");
        let doc = state.docs.insert(Document::new(
            Some(path.clone()),
            Rope::from_str("teh cat sat\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(
            Action::Diagnostics {
                path,
                version: None,
                items: vec![document::Diagnostic {
                    line: 0,
                    start_u16: 0,
                    end_u16: 3,
                    end_line: 0,
                    severity: document::Severity::Error,
                    message: "unknown word".into(),
                    source: Some("tester".into()),
                }],
            },
            &workers,
        );

        state.apply(
            Action::LspQuery { view: tab, kind: Ask::Hover, at: Some(1), peek: false, auto: true },
            &workers,
        );
        let popup = state.win().popups.last().expect("the complaint opened no popup");
        assert!(matches!(popup.kind, PopupKind::Info));
        let text = state.docs[state.views[&popup.id].doc].text.to_string();
        assert!(text.contains("unknown word"), "the popup says {text:?}");

        // A word with nothing said about it still has nothing to show.
        state.apply(Action::ClosePopupsOf { view: tab }, &workers);
        state.apply(
            Action::LspQuery { view: tab, kind: Ask::Hover, at: Some(9), peek: false, auto: true },
            &workers,
        );
        assert!(state.win().popups.is_empty());
    }

    /// An answer is text, not a file — and asking about a word in one used to
    /// be "no file: a language server has nothing to answer about". The words
    /// a server names in an answer carry where they were declared, and that is
    /// a place a server can be asked about in its turn.
    #[test]
    fn a_word_in_an_answer_is_asked_about_where_it_was_declared() {
        let (mut state, w, _tab) = with_a_file();
        let answer = state.docs.insert(Document::new(
            None,
            Rope::from_str("(method) String.replace(searchValue: string): string\n"),
        ));
        let at = state.docs[answer].text.to_string().find("searchValue").unwrap();
        state.docs[answer].links = vec![crate::syntax::Link {
            line: 0,
            start: at as u32,
            end: (at + "searchValue".len()) as u32,
            url: "file:///usr/lib/typescript/lib.es5.d.ts#L1234%2C33".into(),
        }];
        state.open_doc_tab(answer);
        let view = state.active_tab_id().unwrap();

        // The linked word: a question, filed and waiting for an answer.
        state.apply(
            Action::LspQuery { view, kind: Ask::Hover, at: Some(at + 3), peek: false, auto: false },
            &w,
        );
        assert_eq!(state.asks.len(), 1, "the linked word was not asked about");
        assert!(!state.win().status.starts_with("no file"));

        // The prose around it links nowhere, so there is still nothing to ask
        // — and a pointer merely crossing it is not a question, so it says so
        // only when somebody actually asked.
        state.set_status("");
        state.apply(
            Action::LspQuery { view, kind: Ask::Hover, at: Some(1), peek: false, auto: true },
            &w,
        );
        assert_eq!(state.asks.len(), 1);
        assert_eq!(state.win().status, "");
        state.apply(
            Action::LspQuery { view, kind: Ask::Hover, at: Some(1), peek: false, auto: false },
            &w,
        );
        assert!(state.win().status.starts_with("no file"));
    }

    /// A server that dies takes its idea of what is open with it, so the file
    /// has to be announced again — the crash used to leave the document marked
    /// as announced to a process that no longer existed, and every keystroke
    /// after it went nowhere.
    #[test]
    fn a_crashed_server_gets_the_open_files_announced_again() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.notify_lsp_open(doc, &w);
        let language = state.docs[doc].language;
        let root = state.docs[doc].lsp_root.clone();
        assert!(state.docs[doc].lsp_open);

        state.apply(
            Action::LspServerLost { language, root: root.clone(), reopen: true },
            &w,
        );
        assert!(
            state.docs[doc].lsp_open,
            "the file is announced to the replacement"
        );

        // Dying faster than it starts: the file is left closed rather than fed
        // back to a server that cannot keep it, and the next query announces
        // it — one respawn per question asked, never a loop.
        state.apply(
            Action::LspServerLost { language, root, reopen: false },
            &w,
        );
        assert!(
            !state.docs[doc].lsp_open,
            "a server that keeps crashing is not handed the file again"
        );
    }

    /// A hand resting on a mouse is never still, and a tremor of a pixel is
    /// not a new question: it used to cross a character boundary, ask again,
    /// and get a second popup for the word already on screen — a flash, every
    /// frame, for as long as the pointer stayed put.
    #[test]
    fn a_resting_pointer_asks_once_however_much_the_hand_shakes() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/does-not-need-to-exist.rs")),
            Rope::from_str("fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        // The caret on one line, the pointer on another: they are different
        // questions, and the popup belongs to the pointer.
        state.apply(Action::GotoLine { tab, line: 2 }, &workers);

        // Where line 4's word is on screen: a popup anchored to it hangs just
        // under its row, which is geometry the editor computed rather than
        // geometry this test guessed.
        let anchor = state.docs[doc].line_range(3).0 + 4;
        let request = state.next_ask;
        state.next_ask += 1;
        state.asks.insert(
            request,
            PendingAsk {
                kind: Ask::Hover,
                view: tab,
                anchor,
                doc,
                version: state.docs[doc].version,
                peek: false,
                auto: true,
                formatted: true,
            },
        );
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("what it is".into()),
            },
            &workers,
        );
        let ctx = egui::Context::default();
        let frame = |state: &AppState, ctx: &egui::Context, time: f64, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = ctx.run_ui(raw, |ui| actions = crate::ui::render(state, ui));
            actions
        };
        frame(&state, &ctx, 0.0, Vec::new());
        let area = ctx
            .memory(|m| m.area_rect(egui::Id::new(("popup", state.win().popups[0].id))))
            .expect("the popup was not drawn");
        let point = egui::Pos2::new(area.left() + 4.0, area.top() - 8.0);
        state.apply(Action::CloseAllPopups, &workers);

        // The pointer arrives, and then shakes in place for a while.
        let mut asked = Vec::new();
        let mut time = 0.0;
        for step in 0..12 {
            time += 0.5;
            let jitter = if step % 2 == 0 { 1.0 } else { -1.0 };
            let events = vec![egui::Event::PointerMoved(
                point + egui::vec2(if step == 0 { 0.0 } else { jitter }, 0.0),
            )];
            for action in frame(&state, &ctx, time, events) {
                if let Action::LspQuery { at: Some(at), auto: true, .. } = &action {
                    asked.push(*at);
                }
                state.apply(action, &workers);
            }
        }
        assert_eq!(asked.len(), 1, "asked {asked:?} — one word, one question");
    }

    /// The caret comes to rest inside a name, and the server is asked where
    /// else that name is used — once, however many frames it stands there.
    #[test]
    fn a_caret_standing_in_a_name_asks_where_else_it_is_used() {
        let (_workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/does-not-need-to-exist.rs")),
            Rope::from_str("fn total() {}\nfn other() { total() }\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.views.get_mut(&tab).unwrap().set_cursor(5, false);
        let ctx = egui::Context::default();
        let frame = |state: &AppState, ctx: &egui::Context, time: f64| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                time: Some(time),
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = ctx.run_ui(raw, |ui| actions = crate::ui::render(state, ui));
            actions
        };

        let mut asked = 0;
        let mut time = 1.0;
        for _ in 0..12 {
            time += 0.1;
            for action in frame(&state, &ctx, time) {
                if let Action::LspQuery { kind: Ask::Occurrences, .. } = &action {
                    asked += 1;
                }
            }
        }
        // Standing still is not asking again: the answer has not arrived, and
        // a question per frame would be sixty a second.
        assert_eq!(asked, 1, "one rest, one question");
    }

    /// What the answer does, and how it goes away. Nothing is drawn for a word
    /// the caret is no longer in, and nothing is drawn against text that has
    /// been edited since — both decided at the read, so neither survives the
    /// frame that changed it.
    #[test]
    fn underlines_last_exactly_as_long_as_the_caret_is_in_the_name() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let text = "fn total() {}\nfn other() { total() }\n";
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/does-not-need-to-exist.rs")),
            Rope::from_str(text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let inside = text.find("total").unwrap() + 2;
        state.views.get_mut(&tab).unwrap().set_cursor(inside, false);

        let request = state.next_ask;
        state.next_ask += 1;
        state.asks.insert(
            request,
            PendingAsk {
                kind: Ask::Occurrences,
                view: tab,
                anchor: inside,
                doc,
                version: state.docs[doc].version,
                peek: false,
                auto: true,
                formatted: true,
            },
        );
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Ranges(vec![
                    crate::workers::lsp::Span { line: 0, character: 3, end_line: 0, end_character: 8 },
                    crate::workers::lsp::Span { line: 1, character: 13, end_line: 1, end_character: 18 },
                ]),
            },
            &workers,
        );
        let found = state.caret_occurrences(tab).expect("both places are underlined");
        assert_eq!(found.ranges, vec![(3, 8), (27, 32)]);
        assert_eq!(&text[27..32], "total", "the second use, in offsets");

        // Somewhere else in the line: the same buffer, a different name, and
        // there is nothing to draw until that one has been asked about.
        state.views.get_mut(&tab).unwrap().set_cursor(1, false);
        assert!(state.caret_occurrences(tab).is_none(), "a caret elsewhere underlines nothing");
        // Back in the name it was asked about, and the answer is still good:
        // nothing was thrown away, it simply stopped being drawn.
        state.views.get_mut(&tab).unwrap().set_cursor(inside, false);
        assert!(state.caret_occurrences(tab).is_some());

        // An edit moves the text the answer was about.
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &workers);
        assert!(
            state.caret_occurrences(tab).is_none(),
            "an answer about the text before the edit is not drawn against the text after it"
        );
    }

    /// The pointer goes from one symbol to another in one movement and stops.
    /// The answer for the second one has to arrive without being asked twice:
    /// what makes a hover happen is the pointer being *still*, and a pointer
    /// that is still generates no events at all.
    #[test]
    fn a_pointer_that_jumps_to_another_symbol_and_stops_still_gets_an_answer() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/does-not-need-to-exist.rs")),
            Rope::from_str("fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let ctx = egui::Context::default();
        let frame = |state: &AppState, ctx: &egui::Context, time: f64, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = ctx.run_ui(raw, |ui| actions = crate::ui::render(state, ui));
            actions
        };

        // Where a word is on screen, in the editor's own geometry rather than
        // this test's arithmetic: a popup anchored to it hangs just under its
        // row, so the row is just above the popup.
        let point_of = |state: &mut AppState, anchor: usize| {
            let request = state.next_ask;
            state.next_ask += 1;
            state.asks.insert(
                request,
                PendingAsk {
                    kind: Ask::Hover,
                    view: tab,
                    anchor,
                    doc,
                    version: state.docs[doc].version,
                    peek: false,
                    auto: true,
                    formatted: true,
                },
            );
            state.apply(
                Action::LspReply { request, reply: LspReply::Hover("what it is".into()) },
                &workers,
            );
            frame(state, &ctx, 0.0, Vec::new());
            let area = ctx
                .memory(|m| m.area_rect(egui::Id::new(("popup", state.win().popups[0].id))))
                .expect("the popup was not drawn");
            state.apply(Action::CloseAllPopups, &workers);
            egui::Pos2::new(area.left() + 4.0, area.top() - 8.0)
        };
        // Two words, the second one *above* the first: nothing to do with a
        // popup covering anything, this is about the clock alone.
        let on_third = state.docs[doc].line_range(3).0 + 4;
        let on_first = state.docs[doc].line_range(1).0 + 4;
        let first = point_of(&mut state, on_third);
        let second = point_of(&mut state, on_first);

        // Rest on the first word until it is asked about, and answer it.
        let mut time = 1.0;
        let mut asked_at = None;
        for step in 0..8 {
            time += 0.2;
            let events = (step == 0)
                .then(|| vec![egui::Event::PointerMoved(first)])
                .unwrap_or_default();
            for action in frame(&state, &ctx, time, events) {
                if let Action::LspQuery { at: Some(at), auto: true, .. } = &action {
                    asked_at = Some(*at);
                }
                state.apply(action, &workers);
            }
        }
        // The hover's own question, by name: the caret standing in a word asks
        // one of its own (`Ask::Occurrences`) from the same frames, and which
        // of the two a map hands over first is not a thing to depend on.
        let request = *state
            .asks
            .iter()
            .find(|(_, ask)| ask.kind == Ask::Hover)
            .map(|(id, _)| id)
            .expect("the first word was asked about");
        assert!(asked_at.is_some());
        state.apply(
            Action::LspReply { request, reply: LspReply::Hover("the first one".into()) },
            &workers,
        );
        assert_eq!(state.win().popups.len(), 1, "the first answer is on screen");

        // Now the pointer jumps to the other word in a single movement and
        // stops dead. Nothing else happens: no more events, and only the
        // frames the editor asked for.
        let mut asked = Vec::new();
        for step in 0..30 {
            time += 0.05;
            let events = (step == 0)
                .then(|| vec![egui::Event::PointerMoved(second)])
                .unwrap_or_default();
            for action in frame(&state, &ctx, time, events) {
                if let Action::LspQuery { at: Some(at), auto: true, .. } = &action {
                    asked.push(*at);
                }
                state.apply(action, &workers);
            }
        }
        let (start, end) = state.docs[doc].line_range(1);
        assert!(
            asked.iter().any(|at| (start..end).contains(at)),
            "the second word was never asked about: {asked:?}"
        );
    }


    /// A hover the pointer asked for stays out of the way: it never takes the
    /// keyboard, so typing goes on into the document underneath — and clicking
    /// it says you are reading it, which makes it an ordinary popup.
    #[test]
    fn a_hover_nobody_asked_for_does_not_take_the_keyboard() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover, false);
        if let Some(ask) = state.asks.get_mut(&request) {
            ask.auto = true;
        }
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("`fn main()`".into()),
            },
            &w,
        );
        let popup = state.win().popups[0].id;
        assert!(state.win().popups[0].transient);
        assert_eq!(state.focus(), Some(tab), "the tab still has the keyboard");
        assert!(state.is_transient(popup));

        // Typing lands in the document, not in the popup.
        state.apply(
            Action::Edit {
                tab: state.focus().unwrap(),
                op: EditOp::Insert("x".into()),
            },
            &w,
        );
        assert!(state.docs[state.views[&tab].doc].text.to_string().starts_with('x'));

        state.apply(Action::PinPopup { view: popup }, &w);
        assert_eq!(state.focus(), Some(popup));
        assert!(!state.is_transient(popup));
    }

    /// Resting the pointer on a word in a language with no server must not put
    /// an install offer on screen: that is a conversation, and nobody started
    /// it.
    #[test]
    fn hovering_never_opens_the_install_offer() {
        let (mut state, w, tab) = with_a_file();
        state.apply(
            Action::LspStatusChanged {
                language: Language::Rust,
                status: LspStatus::NotInstalled("rust-analyzer".into()),
            },
            &w,
        );
        state.apply(
            Action::LspQuery {
                view: tab,
                kind: Ask::Hover,
                at: Some(3),
                peek: false,
                auto: true,
            },
            &w,
        );
        assert!(state.win().popups.is_empty());
        // Asking for it deliberately still does.
        state.apply(
            Action::LspQuery {
                view: tab,
                kind: Ask::Hover,
                at: Some(3),
                peek: false,
                auto: false,
            },
            &w,
        );
        assert_eq!(state.win().popups.len(), 1);
    }

    /// Several places is a list to choose from, one place is a jump — and with
    /// `peek`, one place is a popup onto the real file.
    #[test]
    fn locations_become_a_list_a_jump_or_a_peek() {
        let (mut state, w, tab) = with_a_file();
        let here = state.docs[state.views[&tab].doc].path.clone().unwrap();
        let loc = |line: usize| Loc {
            path: here.clone(),
            line,
            character: 0,
        };

        let many = ask(&mut state, tab, Ask::References, false);
        state.apply(
            Action::LspReply {
                request: many,
                reply: LspReply::Locations(vec![loc(0), loc(1)]),
            },
            &w,
        );
        assert!(matches!(
            state.win().popups[0].kind,
            PopupKind::Locations(ref l) if l.len() == 2
        ));
        let listed = state.docs[state.views[&state.win().popups[0].id].doc].text.to_string();
        assert_eq!(listed.lines().count(), 2);
        state.apply(Action::CloseAllPopups, &w);

        // One place, peeked: a live view onto the same document, not a copy.
        let one = ask(&mut state, tab, Ask::Definition, true);
        state.apply(
            Action::LspReply {
                request: one,
                reply: LspReply::Locations(vec![loc(0)]),
            },
            &w,
        );
        assert!(matches!(state.win().popups[0].kind, PopupKind::Peek(_)));
        assert_eq!(
            state.views[&state.win().popups[0].id].doc,
            state.views[&tab].doc,
            "a peek shows the document itself, not a second copy of it"
        );
    }

    /// Closing a tab with changes in it does not close it: the question goes
    /// to a dialog, and until it is answered the tab — and the work in it — is
    /// exactly where it was. A tab with nothing to lose closes at once, and
    /// the window goes with the last of them.
    #[test]
    fn closing_a_modified_tab_asks_before_it_closes() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let first = state.win().tabs[0].id;
        assert_eq!(state.win().tabs.len(), 2);

        // Untouched: nothing to ask about.
        state.apply(Action::CloseTab(1), &w);
        assert_eq!(state.win().tabs.len(), 1);

        state.apply(
            Action::Edit {
                tab: first,
                op: EditOp::Insert("asd".into()),
            },
            &w,
        );
        state.apply(Action::CloseTab(0), &w);
        assert_eq!(
            state.win().tabs.len(),
            1,
            "the tab stays up while the question is out"
        );

        // "Don't Save" is what actually closes it — and it was the last tab,
        // so the window it was in goes too. This is the only window, which
        // makes that the editor going.
        state.apply(Action::CloseView(first), &w);
        assert!(state.win().tabs.is_empty());
        assert!(state.should_quit);
    }

    /// A tab is where it was looking as much as it is its file: the scroll,
    /// every caret and the per-view preferences come back with it, both from
    /// "reopen closed tab" and from a session written on the way out.
    #[test]
    fn a_reopened_tab_comes_back_where_it_was_looking() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let path = state.docs[doc].path.clone().unwrap();

        {
            let view = state.views.get_mut(&tab).unwrap();
            view.scroll_y = 120.0;
            view.set_carets(vec![Caret::at(10), Caret::at(40)]);
            view.word_wrap = true;
            view.minimap = false;
        }
        // What a session would write, before anything is closed.
        let written = state.session();
        assert_eq!(written.tabs.len(), 1);
        assert_eq!(written.tabs[0].view.carets.len(), 2);

        state.apply(Action::CloseTab(0), &w);
        assert!(state.win().tabs.is_empty());

        // Reopened by hand. The file is not on disk, so the document is put
        // back the way the open path would have — what matters here is that
        // the view state was waiting for it.
        assert_eq!(state.reopening.len(), 0);
        state.apply(Action::ReopenClosedTab, &w);
        assert!(
            state.reopening.contains_key(&path),
            "the view is waiting for the file it belongs to"
        );
        let doc = state.docs.insert(Document::new(
            Some(path.clone()),
            Rope::from_str(&"line\n".repeat(200)),
        ));
        state.open_doc_tab(doc);
        let back = state.active_tab_id().unwrap();
        let view = &state.views[&back];
        assert_eq!(view.scroll_y, 120.0);
        assert_eq!(view.carets().len(), 2);
        assert_eq!(view.carets()[0].cursor, 10);
        assert!(view.word_wrap && !view.minimap);
        assert!(
            state.reopening.is_empty(),
            "it is taken, so the next view of the same file starts fresh"
        );
    }

    /// Closing a tab is something you did *here*. Undoing it brings the file
    /// back to the window that lost it, the window next door has nothing to
    /// undo — and both stacks are still there after a restart.
    #[test]
    fn a_closed_tab_belongs_to_the_window_that_closed_it() {
        let (mut state, w, tab) = with_a_file();
        let path = state.docs[state.views[&tab].doc].path.clone().unwrap();
        let first = state.win().id;
        state.views.get_mut(&tab).unwrap().scroll_y = 33.0;

        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.apply(Action::FocusWindow(first), &w);
        state.apply(Action::CloseTab(0), &w);

        assert_eq!(state.win_by(first).unwrap().closed.len(), 1);
        assert!(
            state.win_by(second).unwrap().closed.is_empty(),
            "the other window did not close anything"
        );

        // The window that never closed anything has nothing to reopen, and
        // does not reach into the one that did.
        state.apply(Action::FocusWindow(second), &w);
        state.apply(Action::ReopenClosedTab, &w);
        assert!(state.reopening.is_empty());
        assert_eq!(state.win_by(first).unwrap().closed.len(), 1);

        // Written out and read back: the stack comes back where it was, with
        // the view it was closed at.
        let written = state.session();
        assert_eq!(written.closed.len(), 1);
        assert_eq!(written.closed[0].path, Some(path.clone()));
        assert_eq!(written.closed[0].view.scroll_y, 33.0);
        assert!(written.windows[0].closed.is_empty());

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(written)), &w);
        assert_eq!(back.win().closed.len(), 1);
        back.apply(Action::ReopenClosedTab, &w);
        assert_eq!(
            back.reopening.get(&path).map(|v| v.scroll_y),
            Some(33.0),
            "reopening it lands where the tab was looking when it went"
        );
    }

    /// A file opened long after it was closed still comes back where it was:
    /// `closed` holds the last thirty-two tabs, and this holds the file
    /// itself, for as long as the ceiling lets it.
    #[test]
    fn a_file_reopened_from_scratch_lands_where_it_was_left() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let path = state.docs[doc].path.clone().unwrap();
        {
            let view = state.views.get_mut(&tab).unwrap();
            view.scroll_y = 90.0;
            view.set_carets(vec![Caret::at(25), Caret::at(60)]);
            view.word_wrap = true;
        }
        state.apply(Action::CloseTab(0), &w);

        // Far more files than the undo-close list holds go by, so nothing of
        // that tab is left anywhere but `places`.
        for i in 0..40 {
            let other = state.docs.insert(Document::new(
                Some(PathBuf::from(format!("/tmp/filler-{i}.rs"))),
                Rope::from_str("x\n"),
            ));
            state.open_doc_tab(other);
            state.apply(Action::CloseTab(0), &w);
        }
        assert!(
            !state.win().closed.iter().any(|c| c.path.as_deref() == Some(path.as_path())),
            "the tab itself is long gone from the undo-close list"
        );

        // Opened again the ordinary way — a read that produced a document.
        let doc = state.docs.insert(Document::new(
            Some(path.clone()),
            Rope::from_str(&"line\n".repeat(200)),
        ));
        state.open_doc_tab(doc);
        let view = &state.views[&state.active_tab_id().unwrap()];
        assert_eq!(view.scroll_y, 90.0);
        assert_eq!(view.carets().len(), 2);
        assert_eq!(view.carets()[1].cursor, 60);
        assert!(view.word_wrap);

        // A *second* view of the file that is now open starts where a new view
        // starts: the place is where the file was left, and it has not been
        // left — it is on screen.
        state.open_doc_tab(doc);
        let second = &state.views[&state.active_tab_id().unwrap()];
        assert_eq!(second.scroll_y, 0.0);
        assert_eq!(second.carets().len(), 1);
    }

    /// The places survive the round trip through the file the editor writes on
    /// the way out, and a file that is still open is in it too — the session
    /// is not always read, and a tab open at the end is the freshest look
    /// anyone had at that file.
    #[test]
    fn what_is_open_at_the_end_is_remembered_as_a_place() {
        let (mut state, _w, tab) = with_a_file();
        let path = state.docs[state.views[&tab].doc].path.clone().unwrap();
        state.views.get_mut(&tab).unwrap().scroll_y = 42.0;

        let places = crate::user::places::decode(&state.places().encode());
        assert_eq!(places.get(&path).unwrap().scroll_y, 42.0);
    }

    /// The tree is per window: a second window comes up showing what the first
    /// one showed, and from then on the two disagree freely. What the disk
    /// said stays shared — one listing and one watch per folder, however many
    /// windows are looking at it.
    #[test]
    fn each_window_has_its_own_tree_over_one_set_of_listings() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = std::env::temp_dir();
        state.apply(Action::AddTreeRoot(here.clone()), &w);
        let first = state.win().id;

        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        assert_eq!(
            state.win_by(second).unwrap().tree.roots,
            state.win_by(first).unwrap().tree.roots,
            "a new window opens on the folders the one it came from was showing"
        );
        assert!(
            state.win_by(second).unwrap().tree.selection().is_empty(),
            "what is picked is a gesture, and the new window has had none"
        );

        // The second window closes the root. The first still has it, so the
        // listings and the watch under it are as live as they were.
        state.apply(Action::RemoveTreeRoot(here.clone()), &w);
        assert!(state.win_by(second).unwrap().tree.roots.is_empty());
        assert_eq!(state.win_by(first).unwrap().tree.roots, vec![here.clone()]);
        assert!(state.covered_anywhere(&here));

        // And a session carries each window's sidebar separately.
        let session = state.session();
        assert_eq!(session.tree_roots, vec![here]);
        assert!(session.windows[0].tree_roots.is_empty());
    }

    /// A root the user shut comes back shut. Roots arrive expanded — asking to
    /// see a folder is asking to see what is in it — so the session saying
    /// nothing about one has to mean "closed", not "however it happens to
    /// arrive".
    #[test]
    fn a_root_that_was_collapsed_stays_collapsed_across_a_restart() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = std::env::temp_dir();
        state.apply(Action::AddTreeRoot(here.clone()), &w);
        assert!(state.win().tree.is_expanded(&here, &here));
        state.apply(Action::ToggleDir { root: None, path: here.clone() }, &w);
        assert!(!state.win().tree.is_expanded(&here, &here));

        let session = state.session();
        assert_eq!(session.tree_roots, vec![here.clone()]);
        assert!(!session.open.iter().any(|(root, path)| *root == here && *path == here));

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        assert_eq!(back.win().tree.roots, vec![here.clone()]);
        assert!(
            !back.win().tree.is_expanded(&here, &here),
            "the root was closed, so it opens closed"
        );

        // And the other way round: one left open comes back open.
        back.apply(Action::ToggleDir { root: None, path: here.clone() }, &w);
        let session = back.session();
        assert!(session.open.iter().any(|(root, path)| *root == here && *path == here));
        let mut again = AppState::default();
        again.apply(Action::RestoreSession(Box::new(session)), &w);
        assert!(again.win().tree.is_expanded(&here, &here));
    }

    /// The rest of what a window was doing comes back too: the folder its
    /// dialogs open on, what its sidebar had picked, and how far its tab strip
    /// was pushed along. Without them a restored window is one where the first
    /// Save As lands somewhere unrelated and nothing is selected.
    #[test]
    fn a_window_comes_back_where_it_was_looking() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = std::env::temp_dir();
        let inside = here.join("a-file-that-need-not-exist.rs");
        state.apply(Action::AddTreeRoot(here.clone()), &w);
        state.win_mut().last_dir = Some(here.clone());
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new(here.clone(), inside.clone())]);
        state.win_mut().tab_scroll = 120.0;

        // Through the file, comments and all, rather than the struct alone.
        let text = serde_json::to_string(&state.session()).unwrap();
        let session: Session = crate::user::jsonc::from_str(&text).unwrap();
        assert_eq!(session.picked, vec![(here.clone(), inside.clone())]);

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        assert_eq!(back.win().last_dir, Some(here.clone()));
        assert_eq!(
            back.win().tree.selection(),
            [Place::new(here.clone(), inside.clone())]
        );
        assert_eq!(
            back.win().tree.anchor(),
            Some(&Place::new(here.clone(), inside)),
            "and a shift-click has somewhere to measure from"
        );
        // The strip has no width in a test, so the offset waits rather than
        // being clamped to nothing by a bar that has not drawn a tab yet.
        assert_eq!(back.win().tab_scroll, 120.0);
    }

    /// A selection nothing in the sidebar leads to is not restored: the user
    /// could neither see it nor clear it, and every command that acts on the
    /// selection would be acting on a row that is not there.
    #[test]
    fn a_selection_outside_the_roots_is_dropped() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = std::env::temp_dir();
        state.apply(Action::AddTreeRoot(here.clone()), &w);
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new("/somewhere", "/somewhere/else.rs")]);

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(state.session())), &w);
        assert!(
            back.win().tree.selection().is_empty(),
            "and nothing is picked in its place: adding a root does not select it"
        );
    }

    /// Locating a file says where it is. It scrolls the row into view and
    /// tints it, and the rows the user had gathered are still gathered — a
    /// question about one file is not an answer about the selection.
    #[test]
    fn locating_a_file_says_where_it_is_without_picking_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = std::env::temp_dir().canonicalize().unwrap();
        let picked = here.join("what-the-user-was-doing.rs");
        let wanted = here.join("where-is-this.rs");
        state.win_mut().tree.reset(here.clone());
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new(here.clone(), picked.clone())]);

        state.apply(Action::RevealInTree(wanted.clone()), &w);
        assert_eq!(
            state.win().tree.selection(),
            [Place::new(here.clone(), picked)],
            "the selection is untouched"
        );
        // The panel is asked to centre that row and point at it — one
        // request, which is also what says the answer is on screen.
        assert_eq!(
            state.win().tree.asked(),
            Some((crate::state::filetree::Ask::Locate, wanted.as_path()))
        );

        // And it stands until the panel says it has been answered.
        state.apply(Action::TreeAskDone, &w);
        assert!(state.win().tree.asked().is_none());
    }

    /// The sidebar's chords mean the sidebar, and only while it has the
    /// keyboard. Unresolved they are `None`, which is what leaves the key
    /// unconsumed for the editor — a bare Down is a row here and a line there,
    /// and neither file has to know about the other.
    #[test]
    fn the_trees_chords_are_the_trees_only_while_it_has_the_keyboard() {
        use crate::keymap::Command;
        use crate::state::filetree::{DirListing, FsEntry};
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let root = PathBuf::from("/p");
        state.win_mut().tree.reset(root.clone());
        state.tree_cache.listings.insert(
            root.clone(),
            DirListing {
                entries: ["a.rs", "b.rs"]
                    .into_iter()
                    .map(|name| FsEntry {
                        path: root.join(name),
                        name: name.into(),
                        is_dir: false,
                        is_link: false,
                    })
                    .collect(),
                error: None,
            },
        );

        // Working in the editor: the tree's commands resolve to nothing, so
        // the chords they are on are never eaten.
        assert_eq!(state.win().pane, Pane::Editor);
        assert!(!state.tree_has_keyboard());
        let down = Command::TreeMove { back: false, extend: false };
        assert!(down.to_action(&state).is_none());

        // Going there is a command like any other, and the keyboard follows.
        state.apply(
            Action::RunCommand(Command::Focus(Pane::Sidebar)),
            &w,
        );
        assert!(state.tree_has_keyboard());
        assert!(down.to_action(&state).is_some());

        // Down from nothing lands on the first row — the root — and picks it.
        state.apply(Action::TreeMove { back: false, extend: false }, &w);
        assert_eq!(
            state.win().tree.cursor().map(|at| at.path.clone()),
            Some(root.clone())
        );
        // Right steps into a folder that is already open, which is the same
        // key doing the same thing one level down.
        state.apply(Action::TreeExpand, &w);
        assert_eq!(
            state.win().tree.selection(),
            [Place::new(root.clone(), root.join("a.rs"))]
        );
        state.apply(Action::TreeMove { back: false, extend: false }, &w);
        assert_eq!(
            state.win().tree.selection(),
            [Place::new(root.clone(), root.join("b.rs"))]
        );

        // Shift extends from the anchor rather than moving it, exactly as a
        // shift-click does: two rows picked, and the cursor on the far end.
        state.apply(Action::TreeMove { back: true, extend: true }, &w);
        assert_eq!(
            state.win().tree.selection(),
            [
                Place::new(root.clone(), root.join("a.rs")),
                Place::new(root.clone(), root.join("b.rs")),
            ]
        );
        assert_eq!(
            state.win().tree.cursor().map(|at| at.path.clone()),
            Some(root.join("a.rs"))
        );

        // And the keyboard goes back to the editor when asked, which puts the
        // tree's chords out of reach again.
        state.apply(Action::FocusPane(Pane::Editor), &w);
        assert!(!state.tree_has_keyboard());
        assert!(down.to_action(&state).is_none());
    }

    /// Where each of the three clipboard events belongs, which is the whole of
    /// why pasting text in the editor once stopped working.
    ///
    /// The backend hands them to us instead of the key press. The sidebar has
    /// no other way to hear them, so its map reads them as chords. The
    /// editor's map must not: `Event::Paste` carries the text the buffer is
    /// waiting for, and a map that claimed it would eat the text *and* send
    /// `paste` off to ask the clipboard for files, find none, ask the backend
    /// to paste again, and be handed the same event back — a document that
    /// never receives what was pasted into it.
    #[test]
    fn the_clipboard_events_belong_to_the_sidebar_and_never_to_the_text() {
        use crate::keymap::command::Target;
        use crate::keymap::{Command, Keymap};
        let mut state = AppState::default();
        let root = PathBuf::from("/p");
        state.win_mut().tree.reset(root.clone());
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new(root.clone(), root.join("a.rs"))]);

        let fire = |state: &AppState, keymap: &Keymap, event: egui::Event, target: &Target| {
            let ctx = egui::Context::default();
            ctx.begin_pass(egui::RawInput {
                events: vec![event],
                ..Default::default()
            });
            let actions = keymap.dispatch_for(state, &ctx, target);
            let left = ctx.input(|i| i.events.clone());
            let _ = ctx.end_pass();
            (actions, left)
        };

        // The editor's map leaves all three alone — text pasted into a document
        // reaches the document.
        for event in [
            egui::Event::Paste("hello".into()),
            egui::Event::Cut,
            egui::Event::Copy,
        ] {
            let (actions, left) = fire(&state, &Keymap::default(), event.clone(), &Target::None);
            assert!(actions.is_empty(), "{event:?} was claimed by the editor's map");
            assert_eq!(
                left,
                [event.clone()],
                "{event:?} was eaten before the buffer saw it"
            );
        }

        // The sidebar's map takes all three, because nothing else in the
        // sidebar is listening for them and there is no key press to bind.
        for (event, op) in [
            (egui::Event::Cut, ClipOp::Cut),
            (egui::Event::Copy, ClipOp::Copy),
            (egui::Event::Paste("hello".into()), ClipOp::Paste),
        ] {
            let (actions, left) = fire(&state, &Keymap::tree(), event, &Target::Selection);
            assert!(left.is_empty(), "the sidebar claimed it and left it behind");
            assert!(matches!(
                actions.as_slice(),
                [Action::FileClipboard { op: fired, .. }] if *fired == op
            ));
        }

        // And with nothing picked the sidebar has nothing to act on, so it does
        // not claim them either — the chord goes on to whatever wants it.
        state.win_mut().tree.set_selection(Vec::new());
        let (actions, left) = fire(&state, &Keymap::tree(), egui::Event::Cut, &Target::Selection);
        assert!(actions.is_empty());
        assert_eq!(left.len(), 1);

        // The key press, meanwhile, is the case the patched backend creates: a
        // clipboard with files and no text at all. That one *is* bound, in both
        // maps, and resolves to a paste that asks what the clipboard holds.
        assert!(matches!(
            Command::parse("paste", &serde_json::Value::Null),
            Ok(Command::Paste)
        ));
    }

    /// What was cut is drawn as leaving — the rows named, and everything a cut
    /// folder holds, since those are going with it. A copy replaces the cut, a
    /// paste spends it, and a file that moves takes its mark along.
    #[test]
    fn what_was_cut_is_marked_until_it_is_pasted() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let cut = |state: &mut AppState, op: ClipOp, paths: &[&str]| {
            state.apply(
                Action::FileClipboard {
                    op,
                    paths: paths.iter().map(PathBuf::from).collect(),
                },
                &w,
            );
        };

        cut(&mut state, ClipOp::Cut, &["/p/src", "/p/z.rs"]);
        assert!(state.is_cut(Path::new("/p/src")));
        assert!(state.is_cut(Path::new("/p/z.rs")));
        // A folder takes what is under it, however deep.
        assert!(state.is_cut(Path::new("/p/src/deep/a.rs")));
        // And nothing else, including a name that merely starts the same way.
        assert!(!state.is_cut(Path::new("/p/srcs.rs")));
        assert!(!state.is_cut(Path::new("/p")));
        assert!(!state.is_cut(Path::new("/p/a.rs")));

        // A file that moves keeps its mark, at the name it has now — the row
        // that is leaving is the same row wherever it got to.
        state.apply(
            Action::PathMoved {
                from: PathBuf::from("/p/src"),
                to: PathBuf::from("/p/lib"),
            },
            &w,
        );
        assert!(state.is_cut(Path::new("/p/lib/deep/a.rs")));
        assert!(!state.is_cut(Path::new("/p/src/deep/a.rs")));

        // A copy is not a move: the clipboard holds one thing, and the rows
        // that were leaving are not any more.
        cut(&mut state, ClipOp::Copy, &["/p/a.rs"]);
        assert!(!state.is_cut(Path::new("/p/lib")));
        assert!(!state.is_cut(Path::new("/p/a.rs")));

        // And a paste spends a cut, as it does in a file manager.
        cut(&mut state, ClipOp::Cut, &["/p/z.rs"]);
        assert!(state.is_cut(Path::new("/p/z.rs")));
        cut(&mut state, ClipOp::Paste, &["/p/elsewhere"]);
        assert!(!state.is_cut(Path::new("/p/z.rs")));
    }

    /// Something in front of the tree has the keyboard before the tree does.
    /// A palette answers to its own arrows and a dialog is modal, and both come
    /// up over a sidebar the user was working in — so "the pane is the sidebar"
    /// is not enough to make Delete mean the rows behind them.
    #[test]
    fn nothing_reaches_the_tree_through_what_is_in_front_of_it() {
        use crate::keymap::Command;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.win_mut().tree.reset(std::env::temp_dir());
        state.apply(Action::FocusPane(Pane::Sidebar), &w);
        assert!(state.tree_has_keyboard());

        // The palette is a list with its own up and down.
        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        assert!(!state.tree_has_keyboard());
        assert!(Command::TreeMove { back: false, extend: false }
            .to_action(&state)
            .is_none());
        state.apply(Action::ClosePalette, &w);
        assert!(state.tree_has_keyboard());

        // And a dialog is modal: what is behind it is not being worked in,
        // whatever the pane last said.
        state.win_mut().dialog = Some(crate::state::dialog::Dialog::confirm(
            "Delete?",
            "Delete these rows?",
            crate::state::dialog::Button::cancel("Delete"),
        ));
        assert!(!state.tree_has_keyboard());

        // A hidden sidebar and a sidebar showing something else are the same
        // question: there are no rows to be talking about.
        state.win_mut().dialog = None;
        state.settings_mut().sidebar_visible = false;
        assert!(!state.tree_has_keyboard());
        state.settings_mut().sidebar_visible = true;
        state.settings_mut().panel = crate::panels::PanelId::Search;
        assert!(!state.tree_has_keyboard());
    }

    /// A click on a row is data too: the tree looks up the chord in its own
    /// mousemap and resolves what it finds against the row that was hit. The
    /// row and not the path — a folder promoted out of a root you are still
    /// showing is on screen twice, and picking one of them is not picking the
    /// other.
    #[test]
    fn a_click_on_a_row_resolves_through_the_trees_mousemap() {
        use crate::keymap::command::Target;
        use crate::keymap::{Button, Command};
        use egui::Modifiers;
        let mut state = AppState::default();
        let root = PathBuf::from("/p");
        let inside = PathBuf::from("/p/nested");
        state.win_mut().tree.reset(root.clone());
        state.win_mut().tree.add_root(inside.clone(), false);
        let deep = inside.join("a.rs");

        // The three gestures, as the shipped map has them.
        let chord = |modifiers: Modifiers, count: u8| {
            state
                .tree_keymap
                .click(modifiers, Button::Left, count)
                .cloned()
                .expect("nothing bound")
        };
        assert_eq!(chord(Modifiers::NONE, 1), Command::Select(SelectMode::Replace));
        assert_eq!(
            chord(Modifiers::COMMAND, 1),
            Command::Select(SelectMode::Toggle)
        );
        assert_eq!(
            chord(Modifiers::SHIFT, 1),
            Command::Select(SelectMode::Range)
        );
        assert_eq!(chord(Modifiers::NONE, 2), Command::Open);

        // Resolved against the row: the root travels with the path, so the
        // copy of the file that was clicked is the copy that is picked.
        let target = Target::Row(Place::new(inside.clone(), &deep));
        assert!(matches!(
            chord(Modifiers::NONE, 1).to_action_for(&state, &target),
            Some(Action::SelectPath { root: Some(root), path, mode: SelectMode::Replace })
                if root == inside && path == deep
        ));
        // And a double click opens that one file — not the selection, which is
        // what the same command means when a key fires it in the sidebar.
        assert!(matches!(
            chord(Modifiers::NONE, 2).to_action_for(&state, &target),
            Some(Action::OpenPaths(paths)) if paths == [deep.clone()]
        ));

        // The same command with no row named still means the selection, which
        // is how a chord in `keymap-tree.json` reaches the rows that are
        // picked without naming any of them.
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new(root.clone(), root.join("b.rs"))]);
        assert!(matches!(
            Command::Open.to_action_for(&state, &Target::Selection),
            Some(Action::OpenPaths(paths)) if paths == [root.join("b.rs")]
        ));
    }

    /// "New file here" from a chord needs a *here*: one picked row, which is
    /// the folder itself or the folder holding the file. With nothing picked or
    /// with several there is nothing to mean, so the command resolves to
    /// nothing — and a chord that resolves to nothing is not eaten, which is
    /// how Ctrl+N goes on making a new buffer.
    #[test]
    fn new_file_here_needs_one_row_to_mean_here() {
        use crate::keymap::command::Target;
        use crate::keymap::Command;
        use crate::state::filetree::{DirListing, FsEntry};
        let mut state = AppState::default();
        let root = PathBuf::from("/p");
        state.win_mut().tree.reset(root.clone());
        state.tree_cache.listings.insert(
            root.clone(),
            DirListing {
                entries: [("src", true), ("a.rs", false), ("b.rs", false)]
                    .into_iter()
                    .map(|(name, is_dir)| FsEntry {
                        path: root.join(name),
                        name: name.into(),
                        is_dir,
                        is_link: false,
                    })
                    .collect(),
                error: None,
            },
        );
        let pick = |state: &mut AppState, names: &[&str]| {
            let places = names
                .iter()
                .map(|name| Place::new(root.clone(), root.join(name)))
                .collect();
            state.win_mut().tree.set_selection(places);
        };
        let here = |state: &AppState| {
            Command::NewFileHere.to_action_for(state, &Target::Selection)
        };

        // Nothing picked: nothing to mean.
        assert!(here(&state).is_none());

        // A folder is itself…
        pick(&mut state, &["src"]);
        assert!(matches!(here(&state), Some(Action::NewFileIn(dir)) if dir == root.join("src")));

        // …and a file is the folder it is in. Answered from the listing that
        // put the row on screen, so the UI thread never stats a path.
        pick(&mut state, &["a.rs"]);
        assert!(matches!(here(&state), Some(Action::NewFileIn(dir)) if dir == root));

        // Several rows: no saying which, so the chord is left alone.
        pick(&mut state, &["a.rs", "b.rs"]);
        assert!(here(&state).is_none());
        assert!(Command::NewFolderHere
            .to_action_for(&state, &Target::Selection)
            .is_none());
    }

    /// A preference belongs to the window it was changed in. A second window
    /// opens wearing the first one's, and from then on the two disagree
    /// freely — the sidebar on the right here and on the left there.
    #[test]
    fn each_window_keeps_its_own_preferences() {
        use crate::state::action::Side;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.win().id;
        state.apply(Action::SetSidebarSide(Side::Left), &w);

        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        assert_eq!(
            state.settings().sidebar_side,
            Side::Left,
            "a new window opens looking like the one it came from"
        );

        // The second window branches out.
        state.apply(Action::SetSidebarSide(Side::Right), &w);
        state.apply(Action::SetFontSize(22.0), &w);
        state.apply(Action::ToggleWordWrap, &w);
        assert_eq!(state.win_by(second).unwrap().settings.sidebar_side, Side::Right);
        assert_eq!(
            state.win_by(first).unwrap().settings.sidebar_side,
            Side::Left,
            "and the window it came from is left exactly as it was"
        );
        assert_eq!(state.win_by(first).unwrap().settings.font_size, 14.0);
        assert!(!state.win_by(first).unwrap().settings.word_wrap);

        // The file is the first window's, not whichever one was last touched.
        assert_eq!(state.file_settings().sidebar_side, Side::Left);
        assert_eq!(state.file_settings().font_size, 14.0);
    }

    /// And it survives a restart: a window that moved its sidebar off the side
    /// the file names comes back with it there, while everything it never disagreed with
    /// follows `settings.json` as it stands *now* — including a hand edit made
    /// in between.
    #[test]
    fn a_windows_own_preferences_come_back_with_it() {
        use crate::state::action::Side;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewWindow, &w);
        // The side the file does *not* say, so it is a thing this window said
        // for itself rather than one it inherited.
        state.apply(Action::SetSidebarSide(Side::Left), &w);
        state.apply(Action::SetFontSize(22.0), &w);

        let session = state.session();
        let second = &session.windows[0];
        assert_eq!(
            second.settings.keys().cloned().collect::<Vec<_>>(),
            vec!["font_size".to_string(), "sidebar_side".to_string()],
            "only what it said for itself, so the rest still follows the file"
        );

        // Start again, with a `settings.json` that has been edited since.
        let mut back = AppState::default();
        let mut file = Settings::default();
        file.tab_width = 8;
        file.font_size = 11.0;
        back.apply_settings(file);
        back.restore_session(session, &w);

        let second = back.windows[1].id;
        assert_eq!(
            back.win_by(second).unwrap().settings.sidebar_side,
            Side::Left,
            "what the window said for itself"
        );
        assert_eq!(
            back.win_by(second).unwrap().settings.font_size,
            22.0,
            "including where it disagreed with a value the file also changed"
        );
        assert_eq!(
            back.win_by(second).unwrap().settings.tab_width,
            8,
            "and the hand edit reaches everything it never disagreed with"
        );
    }

    /// Re-reading `settings.json` — a save, a watcher event, another of our
    /// files changing — must not put the file back over a window that has
    /// said otherwise. That is the sixth rule, per window.
    #[test]
    fn a_reload_reaches_the_windows_that_never_disagreed() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewWindow, &w);
        // One preference of its own; everything else still the file's.
        state.apply(Action::SetFontSize(22.0), &w);
        let second = state.win().id;

        let mut file = Settings::default();
        file.font_size = 9.0;
        file.tab_width = 8;
        state.apply_settings(file);

        assert_eq!(
            state.win_by(second).unwrap().settings.font_size,
            22.0,
            "a read may not undo what the user set in this window"
        );
        assert_eq!(
            state.win_by(second).unwrap().settings.tab_width,
            8,
            "but everything it never touched is still the file's to say"
        );
        assert_eq!(
            state.win_by(FIRST_WINDOW).unwrap().settings.font_size,
            9.0,
            "and the first window is the file, always"
        );
    }

    /// Two windows are two projects. Opening a folder in one leaves the other
    /// where it was working — its tree, its searches and its language servers
    /// — and each file talks to the server rooted at the project it is in,
    /// whichever window happens to be showing it.
    #[test]
    fn each_window_works_in_its_own_project() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.win().id;
        state.win_mut().workspace = Some(PathBuf::from("/a"));

        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        assert_eq!(
            state.win().workspace,
            Some(PathBuf::from("/a")),
            "a new window opens on the project the one it came from was in"
        );
        state.win_mut().workspace = Some(PathBuf::from("/b"));
        assert_eq!(
            state.win_by(first).unwrap().workspace,
            Some(PathBuf::from("/a")),
            "and the window it came from stays where it was working"
        );

        // A file is filed under the project that holds it, not under the
        // window that is in front.
        assert_eq!(state.root_for(Path::new("/a/src/x.rs")), Some(PathBuf::from("/a")));
        assert_eq!(state.root_for(Path::new("/b/src/x.rs")), Some(PathBuf::from("/b")));
        // Under neither: the project of the window in front.
        assert_eq!(state.root_for(Path::new("/elsewhere/x.rs")), Some(PathBuf::from("/b")));
        // And the innermost of two that both hold it — a folder opened inside
        // another one is its own project.
        state.win_mut().workspace = Some(PathBuf::from("/a/inner"));
        assert_eq!(
            state.root_for(Path::new("/a/inner/x.rs")),
            Some(PathBuf::from("/a/inner"))
        );

        // The document keeps the root it was announced under, so a change can
        // never land on a server that never heard of the file.
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/a/src/x.rs")),
            Rope::from_str("fn main() {}\n"),
        ));
        state.notify_lsp_open(doc, &w);
        assert_eq!(state.docs[doc].lsp_root, Some(PathBuf::from("/a")));
        state.window = second;
        state.notify_lsp_change(doc, &w);
        assert_eq!(
            state.docs[doc].lsp_root,
            Some(PathBuf::from("/a")),
            "looking at it from the other window does not move it"
        );

        // And a session carries a project per window.
        let session = state.session();
        assert_eq!(session.workspace, Some(PathBuf::from("/a")));
        assert_eq!(session.windows[0].workspace, Some(PathBuf::from("/a/inner")));
    }

    /// A second window comes and goes; the file in the first one keeps talking
    /// to the server it has been talking to all along.
    ///
    /// This is what "the language server stops working when you close the
    /// other window" was: a file under no project took its root from whichever
    /// window was in front, so opening a folder in a second window moved it
    /// there and closing that window moved it back — and the question went to
    /// a server that had never been told about the file, which spawned an
    /// empty one to answer nothing.
    #[test]
    fn a_file_in_no_project_keeps_its_server_when_a_window_comes_and_goes() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        // A window with no folder open: a file was opened on its own.
        let path = PathBuf::from("/x/a.js");
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("let a = 1\n")));
        state.open_doc_tab(doc);
        state.notify_lsp_open(doc, &w);
        assert_eq!(state.docs[doc].lsp_root, None);
        assert_eq!(state.query_root(doc, &path), None);

        // A second window, working in a project of its own.
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.win_mut().workspace = Some(PathBuf::from("/y"));
        state.resync_lsp_roots(&w);
        assert_eq!(
            state.docs[doc].lsp_root, None,
            "another window's project is not this file's"
        );

        // And gone again. The file never moved, so neither does the question.
        state.apply(Action::CloseWindow(second), &w);
        assert!(state.docs[doc].lsp_open, "the file is still announced");
        assert_eq!(
            state.query_root(doc, &path),
            None,
            "the question goes to the server that has the file"
        );

        // A file that really is inside the new project does move into it —
        // that is the case the re-announcing exists for.
        let inside = PathBuf::from("/z/b.js");
        let other = state
            .docs
            .insert(Document::new(Some(inside.clone()), Rope::from_str("let b = 2\n")));
        state.open_doc_tab(other);
        state.notify_lsp_open(other, &w);
        state.win_mut().workspace = Some(PathBuf::from("/z"));
        state.resync_lsp_roots(&w);
        assert_eq!(state.docs[other].lsp_root, Some(PathBuf::from("/z")));
        assert_eq!(state.docs[doc].lsp_root, None, "and the one outside it stays put");

        // A document announced under a project that has since been closed is
        // still asked of that server: it is the one holding the file. What the
        // windows would say about the path now is not the question.
        state.docs[doc].lsp_root = Some(PathBuf::from("/gone"));
        assert_eq!(state.root_for(&path), Some(PathBuf::from("/z")));
        assert_eq!(state.query_root(doc, &path), Some(PathBuf::from("/gone")));
    }

    /// A tab dragged out of its window goes to the window it was dropped on —
    /// the same view, carets and scroll and all — and nothing at all happens
    /// until some window says it has the pointer.
    #[test]
    fn a_dropped_tab_goes_to_the_window_that_has_the_pointer() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let first = state.win().id;
        let moving = state.win().tabs[1].id;
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.apply(Action::FocusWindow(first), &w);

        state.apply(Action::DropTab(1), &w);
        assert_eq!(
            state.win().tabs.len(),
            2,
            "a drop moves nothing until a window claims it"
        );

        state.apply(Action::TakeDropped(second), &w);
        assert_eq!(state.win_by(first).unwrap().tabs.len(), 1);
        assert_eq!(state.win_by(second).unwrap().tabs.len(), 1);
        assert_eq!(state.win_by(second).unwrap().tabs[0].id, moving);
        assert!(
            state.views.contains_key(&moving),
            "the same view moved, it was not rebuilt"
        );
    }

    /// Dropped back over the window it came from, it stays where it was.
    #[test]
    fn a_tab_dropped_back_home_does_not_move() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let first = state.win().id;
        state.apply(Action::DropTab(1), &w);
        state.apply(Action::TakeDropped(first), &w);
        assert_eq!(state.windows().len(), 1);
        assert_eq!(state.win().tabs.len(), 2);
    }

    /// Dropped where no window is, it becomes one.
    #[test]
    fn a_tab_dropped_on_nothing_becomes_a_window() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let moving = state.win().tabs[1].id;
        state.apply(Action::DropTab(1), &w);
        state.apply(Action::DropGaveUp, &w);
        assert_eq!(state.windows().len(), 2);
        assert_eq!(state.windows()[0].tabs.len(), 1);
        assert_eq!(state.windows()[1].tabs[0].id, moving);
    }

    /// A tab in the air lights up the window it is over, and only that one:
    /// never the window it came from, which is drawing it under the pointer
    /// already, and — where the desktop does say where windows are — never a
    /// window the pointer is not over.
    #[test]
    fn a_carried_tab_lights_up_the_window_it_is_over() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let first = state.win().id;
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;

        let here = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 100.0));
        assert!(!state.carrying_here(Some(here)), "nothing is being carried");

        // Out of the first window, over a point inside the second.
        state.apply(
            Action::Carrying(Some(Carried { from: first, at: Some(egui::pos2(50.0, 50.0)) })),
            &w,
        );
        assert!(state.carrying_here(Some(here)));
        assert!(
            !state.carrying_here(Some(here.translate(egui::vec2(200.0, 0.0)))),
            "a window the pointer is not over says nothing"
        );
        state.apply(Action::FocusWindow(first), &w);
        assert!(
            !state.carrying_here(Some(here)),
            "and never the window it is leaving"
        );

        // Wayland: nobody knows where any window is, so every window but that
        // one says it will take it.
        state.apply(Action::FocusWindow(second), &w);
        state.apply(Action::Carrying(Some(Carried { from: first, at: None })), &w);
        assert!(state.carrying_here(None));

        state.apply(Action::Carrying(None), &w);
        assert!(!state.carrying_here(None), "and it goes out when let go of");
    }

    /// Rows dragged out of one window's tree and let go over another: the
    /// folder joins that window's sidebar, the file is opened there, and the
    /// window they came from is left exactly as it was — a drag is a way of
    /// showing something somewhere else, not of moving it.
    #[test]
    fn dropped_rows_land_in_the_window_they_were_dropped_on() {
        let dir = std::env::temp_dir().join(format!("te-droprows-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(dir.join("inside")).unwrap();
        std::fs::write(dir.join("one.txt"), "one\n").unwrap();
        let dir = dir.canonicalize().unwrap();

        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.win().id;
        state.win_mut().tree.reset(dir.clone());
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.apply(Action::FocusWindow(first), &w);

        state.apply(
            Action::DropPaths(vec![dir.join("inside"), dir.join("one.txt")]),
            &w,
        );
        assert!(state.dropped_waiting(), "nothing lands until a window claims it");
        state.apply(Action::TakeDropped(second), &w);

        assert_eq!(
            state.win_by(second).unwrap().tree.roots.first(),
            Some(&dir.join("inside")),
            "the folder is a root of the window it was dropped on"
        );
        assert_eq!(
            state.win_by(first).unwrap().tree.roots,
            vec![dir.clone()],
            "and the tree it came out of is untouched"
        );
        // The file is claimed before it is read, and the claim remembers the
        // window that asked — which is the one it was dropped on.
        assert_eq!(
            state.opening.get(&dir.join("one.txt")).map(|w| w.as_slice()),
            Some([second].as_slice())
        );
        assert_eq!(state.should_raise, Some(second));

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// Let go of where no window is, they open one — the same answer a tab
    /// dropped on the desktop gets.
    #[test]
    fn dropped_rows_with_nowhere_to_land_open_a_window() {
        let dir = std::env::temp_dir().join(format!("te-droprows-none-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();

        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::DropPaths(vec![dir.clone()]), &w);
        state.apply(Action::DropGaveUp, &w);
        assert_eq!(state.windows().len(), 2);
        assert_eq!(state.windows()[1].tree.roots, vec![dir.clone()]);

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The cursor's promise and the drop's answer are one question: the only
    /// tab of the only window has nowhere to go, and both say so.
    #[test]
    fn the_only_tab_of_the_only_window_cannot_leave() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        assert!(!state.tab_can_leave());
        state.apply(Action::DropTab(0), &w);
        assert!(!state.dropped_waiting(), "and the drop is refused");

        state.apply(Action::NewFile, &w);
        assert!(state.tab_can_leave(), "a second tab has somewhere to be");
    }

    /// A buffer nobody saved is part of what was open: quitting with `asd`
    /// typed into an untitled tab and starting again brings `asd` back, still
    /// unsaved. The session file is the only place that text ever was.
    #[test]
    fn an_untitled_buffer_comes_back_with_its_text() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.win().tabs[0].id;
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("asd".into()),
            },
            &w,
        );

        let session = state.session();
        assert_eq!(session.tabs.len(), 1);
        assert!(session.tabs[0].path.is_none());
        assert_eq!(session.tabs[0].text.as_deref(), Some("asd"));
        assert_eq!(session.active, Some(0));
        // And nothing else: an untitled buffer is its text and nowhere else.
        assert!(session.tabs[0].git.is_none());

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        let tab = back.win().tabs[0].id;
        let doc = back.doc_of(tab).unwrap();
        assert_eq!(doc.text.to_string(), "asd");
        assert!(doc.is_dirty(), "it was never saved, and still is not");
    }

    /// One of the editor's own files changing re-reads *that* file. It used to
    /// re-read the lot, so ignoring a word — which rewrites
    /// `language-tool.json` — pulled `settings.json` back off disk over
    /// preferences the user had changed with a chord, and their zoom silently
    /// went back to what it was when the editor started.
    #[test]
    fn re_reading_one_of_our_files_leaves_the_others_alone() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::SetZoom(1.6), &w);
        state.apply(Action::ToggleWordWrap, &w);
        let wrapped = state.settings().word_wrap;

        state.reload_user_file(crate::user::UserFile::LanguageTool, &w);
        state.reload_user_file(crate::user::UserFile::Keymap, &w);
        state.reload_user_file(crate::user::UserFile::Menus, &w);
        state.reload_user_file(crate::user::UserFile::Folders, &w);
        state.reload_user_file(crate::user::UserFile::Theme, &w);

        assert_eq!(state.settings().zoom, 1.6, "none of those files is where the zoom lives");
        assert_eq!(state.settings().word_wrap, wrapped);
    }

    /// Turning the prose checker back on asks for the colours again.
    ///
    /// The prose runs are part of the highlight map, so switching the checker
    /// off and on changes what the colourer is looking for and every map in
    /// hand is marked stale. Nothing else asks for the pass, though: the editor
    /// widget sends `HighlightWindow` only when the map cannot cover the lines
    /// it is about to paint, and a stale map still covers them. So the checker
    /// came back on and no report ever appeared — not until the user scrolled
    /// somewhere new or typed. The request has to be made here.
    #[test]
    fn turning_the_prose_checker_on_asks_for_the_colours_again() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        let mut config = (*state.language_tool).clone();
        config.enabled = false;
        // `set_language_tool` rather than the command, which would also write
        // the user's `language-tool.json` — the file is not what is under test.
        state.set_language_tool(config.clone(), &w);
        // Whatever the new document already asked for is not the answer here.
        state.docs.get_mut(doc).unwrap().highlights.inflight = false;

        config.enabled = true;
        state.set_language_tool(config, &w);
        assert!(
            state.docs.get(doc).unwrap().highlights.inflight,
            "a pass is on its way, so the prose runs it carries can be checked"
        );
    }

    /// The session's "this tab was showing" is spent on the restore and never
    /// again. It used to sit there unconsumed when every restored tab was
    /// synchronous, and then fire on the *next* file the user opened — which
    /// looked like double-clicking a file in the tree and having the tab open
    /// without the keyboard, because the blank tab had taken it back.
    #[test]
    fn the_restored_active_tab_does_not_steal_a_later_open() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let session = state.session();
        assert_eq!(session.active, Some(0));

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        assert_eq!(back.win().active_tab, Some(0));
        assert_eq!(back.win().pending_active, None, "spent on the restore");

        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("pending-active-test.rs");
        back.apply(Action::OpenPath(path.clone()), &w);
        back.apply(Action::FileLoaded { path, text: "hello\n".into(), disk: None }, &w);
        assert_eq!(back.win().tabs.len(), 2);
        assert_eq!(
            back.win().active_tab,
            Some(1),
            "the file the user just opened is the one that has the keyboard"
        );
    }

    /// The same for a file with unsaved changes in it: the tab comes back as
    /// what was typed, not as what the file on disk still says, and it is not
    /// read from disk at all.
    #[test]
    fn a_modified_file_comes_back_modified() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("session-unsaved-test.rs");
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "on disk\n".into(),
                disk: None,
            },
            &w,
        );
        let tab = state.win().tabs[0].id;
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("asd".into()),
            },
            &w,
        );

        let session = state.session();
        assert_eq!(session.tabs[0].path.as_deref(), Some(path.as_path()));
        assert_eq!(session.tabs[0].text.as_deref(), Some("asdon disk\n"));


        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        // Claimed like any other open — and then answered from the session
        // rather than from the disk.
        back.apply(
            Action::PathClaimed {
                path: path.clone(),
                elsewhere: false,
            },
            &w,
        );
        let tab = back.win().tabs[0].id;
        let doc = back.doc_of(tab).unwrap();
        assert_eq!(doc.text.to_string(), "asdon disk\n");
        assert!(doc.is_dirty());
    }

    /// A tab that is exactly its file carries no text: the file is where it
    /// lives, and reading it is fresher than a copy taken on the way out.
    #[test]
    fn an_unmodified_file_is_only_a_path() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("session-saved-test.rs");
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "on disk\n".into(),
                disk: None,
            },
            &w,
        );
        let session = state.session();
        assert_eq!(session.tabs[0].path.as_deref(), Some(path.as_path()));
        assert_eq!(session.tabs[0].text, None);
    }

    /// A second view onto the same rope holds the changes, so closing one of
    /// them loses nothing and asks nothing.
    #[test]
    fn closing_one_of_two_views_asks_nothing() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let first = state.win().tabs[0].id;
        state.apply(
            Action::Edit {
                tab: first,
                op: EditOp::Insert("asd".into()),
            },
            &w,
        );
        state.apply(Action::CloneTab(0), &w);
        assert_eq!(state.win().tabs.len(), 2);
        state.apply(Action::CloseTab(1), &w);
        assert_eq!(state.win().tabs.len(), 1);
        assert!(!state.should_quit);
    }

    /// One press per occurrence, and the carets already there survive it.
    fn occur(text: &str, carets: &[(usize, usize)], mode: Occurrence) -> Vec<(usize, usize)> {
        let rope = Rope::from_str(text);
        let mut view = EditorView::new(crate::state::document::DocId::default());
        view.set_carets(
            carets
                .iter()
                .enumerate()
                .map(|(index, &(anchor, cursor))| Caret {
                    anchor,
                    cursor,
                    goal_col: None,
                    primary: index == 0,
                })
                .collect(),
        );
        let seps = crate::user::settings::DEFAULT_WORD_SEPARATORS;
        let found = occurrences(&rope, &view, mode, seps).unwrap();
        view.set_carets(found);
        view.carets().iter().map(|c| c.range()).collect()
    }

    /// The first press has nothing to look for yet: it takes the word under the
    /// caret. The second is the one that starts finding the others.
    #[test]
    fn the_first_press_selects_a_word_and_the_next_finds_another() {
        let text = "foo bar foo";
        assert_eq!(occur(text, &[(1, 1)], Occurrence::Next), vec![(0, 3)]);
        assert_eq!(
            occur(text, &[(0, 3)], Occurrence::Next),
            vec![(0, 3), (8, 11)]
        );
    }

    /// A selection that is a whole word matches whole words: `foo` does not
    /// land inside `foobar`. One that cuts through a word matches anywhere,
    /// which is the only difference between the two ways of asking.
    #[test]
    fn a_whole_word_matches_whole_words_and_a_fragment_matches_anywhere() {
        let text = "foo foobar foo";
        assert_eq!(
            occur(text, &[(0, 3)], Occurrence::Next),
            vec![(0, 3), (11, 14)]
        );
        // "oo" inside "foo" is not word-bounded, so it finds the one in
        // "foobar" that whole-word matching skipped.
        assert_eq!(
            occur(text, &[(1, 3)], Occurrence::Next),
            vec![(1, 3), (5, 7)]
        );
        assert_eq!(
            occur(text, &[(0, 3)], Occurrence::All),
            vec![(0, 3), (11, 14)]
        );
        assert_eq!(
            occur(text, &[(1, 3)], Occurrence::All),
            vec![(1, 3), (5, 7), (12, 14)]
        );
    }

    /// Searching wraps, and an occurrence already under a caret is not found
    /// twice — a third press on a word that appears twice changes nothing.
    #[test]
    fn the_search_wraps_and_never_lands_on_a_caret_already_there() {
        let text = "foo bar foo";
        assert_eq!(
            occur(text, &[(8, 11)], Occurrence::Next),
            vec![(0, 3), (8, 11)]
        );
        assert_eq!(
            occur(text, &[(0, 3), (8, 11)], Occurrence::Next),
            vec![(0, 3), (8, 11)]
        );
    }

    /// Skipping drops the one just found and takes the next instead, leaving
    /// the earlier carets alone.
    #[test]
    fn skipping_moves_the_last_one_on() {
        let text = "foo foo foo";
        // Primary is the first listed, so this is "found 0..3, now skip it".
        assert_eq!(occur(text, &[(0, 3)], Occurrence::Skip), vec![(4, 7)]);
        assert_eq!(
            occur(text, &[(4, 7), (0, 3)], Occurrence::Skip),
            vec![(0, 3), (8, 11)]
        );
    }

    /// Every caret takes its own word when nothing is selected: the gesture is
    /// multi-caret before it has found anything.
    #[test]
    fn a_bare_press_grows_every_caret_to_its_word() {
        let text = "foo bar";
        assert_eq!(
            occur(text, &[(1, 1), (5, 5)], Occurrence::Next),
            vec![(0, 3), (4, 7)]
        );
    }

    // ---- git ---------------------------------------------------------------

    /// A repository with one commit in it, or `None` when there is no `git` on
    /// this machine to build one with.
    fn a_repository(name: &str) -> Option<PathBuf> {
        let root = std::env::temp_dir().join(format!("te-git-state-{}-{name}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(&root).ok()?;
        std::fs::write(root.join("a.txt"), "one\n").ok()?;
        let git = |args: &[&str]| -> bool {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@e")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@e")
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
        };
        if !git(&["init", "-q"]) {
            let _ = crate::workers::delete::dir_all(&root);
            return None;
        }
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "first"]);
        Some(root)
    }

    /// Drain the worker channel into the state until it says what we are
    /// waiting for, or until it has plainly not going to.
    fn pump(
        state: &mut AppState,
        w: &Workers,
        rx: &crossbeam_channel::Receiver<Action>,
        mut done: impl FnMut(&AppState) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            if done(state) {
                return true;
            }
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(action) => state.apply(action, w),
                Err(_) => continue,
            }
        }
        done(state)
    }

    /// Output to read opens a tab; asking the same question again lands back
    /// in that tab rather than stacking a second one beside it, and reloading
    /// it re-runs the command instead of looking for a file that is not there.
    #[test]
    fn git_output_is_one_tab_that_can_be_run_again() {
        let Some(root) = a_repository("status") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(
            pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()),
            "the run never ended"
        );
        assert_eq!(state.win().tabs.len(), 1);

        let doc = state.views[&state.win().tabs[0].id].doc;
        let text = state.docs[doc].text.to_string();
        assert!(text.starts_with("git status -- a.txt"), "{text}");
        assert!(text.contains("a.txt"), "{text}");
        // Composed, so it is never dirty and closing it asks nothing — and it
        // remembers the run, which is what makes it re-runnable.
        assert!(state.docs[doc].read_only);
        assert!(!state.docs[doc].is_dirty());
        assert!(state.docs[doc].git.is_some());
        assert_eq!(state.docs[doc].title(), "Status: a.txt");

        // The same question again is the same tab, with the new answer in it.
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        state.apply(
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| {
            state.git_jobs.is_empty() && state.win().tabs.len() == 1
        }));
        assert_eq!(state.win().tabs.len(), 1, "a second tab for the same answer");
        assert_eq!(state.views[&state.win().tabs[0].id].doc, doc, "a second buffer");

        // And reloading it asks git again rather than reading a file that is
        // not there. The document is the same one; only what it says changes.
        state.apply(Action::ReloadTab(0), &w);
        assert!(!state.git_jobs.is_empty(), "reload did not re-run the command");
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 1);
        assert_eq!(state.views[&state.win().tabs[0].id].doc, doc);

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A diff is coloured as a patch, which it can only be told by name:
    /// there is no file under it for the colourer to read one off.
    #[test]
    fn a_diff_is_coloured_as_a_patch() {
        let Some(root) = a_repository("diff") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\nchanged\n").unwrap();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Diff { whitespace: false },
                paths: vec![file],
                confirmed: false,
            },
            &w,
        );
        // The tab is there at once; the answer arrives into it, so what is
        // waited for is the run ending rather than the tab appearing.
        assert_eq!(state.win().tabs.len(), 1);
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        let doc = state.views[&state.win().tabs[0].id].doc;
        assert_eq!(state.docs[doc].syntax_choice.as_deref(), Some("Diff"));
        assert!(state.docs[doc].text.to_string().contains("+changed"));

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// What throws work away asks first, and asks once — the answer carries
    /// the operation, so pressing the button does not raise the question a
    /// second time. And a path in no repository has nothing to ask about.
    #[test]
    fn git_asks_before_it_discards_and_says_so_when_there_is_no_repository() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let outside = std::env::temp_dir().join("te-git-not-a-repo.txt");
        std::fs::write(&outside, "x").unwrap();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![outside.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(state.win().dialog.is_none());
        assert_eq!(state.win().status, "no git repository here");
        assert!(state.git_jobs.is_empty(), "nothing was run");

        let Some(root) = a_repository("revert") else {
            let _ = crate::workers::delete::file(&outside);
            return;
        };
        state.apply(
            Action::GitRun {
                op: crate::git::Op::Revert,
                paths: vec![root.join("a.txt")],
                confirmed: false,
            },
            &w,
        );
        let dialog = state.win().dialog.as_ref().expect("it asked first");
        assert!(dialog.message.contains("a.txt"), "{}", dialog.message);
        assert!(state.git_jobs.is_empty(), "it ran before the answer");

        let _ = crate::workers::delete::dir_all(&root);
        let _ = crate::workers::delete::file(&outside);
    }

    /// A commit is written in a buffer, and saving it is the commit: the
    /// instructions are at the top, the message goes under them, the comments
    /// are not part of it, and the tab goes when the commit lands.
    #[test]
    fn a_commit_is_written_in_a_buffer_and_saving_it_commits() {
        let Some(root) = a_repository("message") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        let op = crate::git::Op::Commit {
            message: String::new(),
            add: true,
        };
        state.apply(
            Action::GitRun {
                op: op.clone(),
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(state.git_jobs.is_empty(), "it committed without a message");
        assert!(state.win().palette.is_none(), "a field, not a buffer");
        assert_eq!(state.win().tabs.len(), 1);

        let tab = state.win().tabs[0].id;
        let doc = state.views[&tab].doc;
        assert!(state.docs[doc].commit.is_some());
        assert_eq!(state.docs[doc].title(), "Add & Commit: a.txt");
        // A buffer like any other — editable, no file — and the caret waiting
        // under the instructions rather than on top of them.
        assert!(!state.docs[doc].read_only);
        assert!(state.docs[doc].path.is_none());
        assert!(state.docs[doc].text.to_string().starts_with('#'));
        assert_eq!(state.views[&tab].cursor(), state.docs[doc].len_chars());
        // Closing it abandons the commit, so it does not ask to be saved.
        assert!(!state.would_lose_work(tab));
        // Nor does it come back after a restart: it is a commit half-made.
        assert!(state.session().tabs.is_empty());

        // Saving with nothing written is nothing to commit.
        state.apply(Action::Save, &w);
        assert!(state.git_jobs.is_empty());
        assert!(state.win().status.contains("message is empty"));

        // Written, and saved: the comments are not part of it, and the tab
        // goes when the commit lands.
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("Fix the thing\n\nIt was broken.\n".into()),
            },
            &w,
        );
        state.apply(Action::Save, &w);
        assert_eq!(state.git_jobs.len(), 1, "the save did not commit");
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert!(
            !state.docs.contains_key(doc),
            "the message outlived the commit it was for"
        );

        let log = std::process::Command::new("git")
            .args(["log", "-1", "--pretty=format:%B"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&log.stdout).trim(),
            "Fix the thing\n\nIt was broken."
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A name in git output is a file you can open: the repository it ran in
    /// is where its names are looked for, and in a patch the line under the
    /// pointer is a line of the file the hunk is about.
    #[test]
    fn what_git_printed_points_at_the_files_it_is_about() {
        let Some(root) = a_repository("links") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\nchanged\nthree\n").unwrap();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Diff { whitespace: false },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        let tab = state.win().tabs[0].id;
        let doc = state.views[&tab].doc;
        let text = state.docs[doc].text.to_string();

        // The repository is one of the places a name in this buffer is looked
        // for — it has no folder of its own to look in.
        assert!(state.link_bases(tab).contains(&root));

        // The `+changed` line is line two of a.txt, and pointing at it says so
        // — with the file taken from the header above and the line counted
        // down from the `@@`.
        let at = text.find("+changed").expect("the patch shows the change");
        let at = state.docs[doc].text.byte_to_char(at);
        let Some(Action::RevealLocation { path, line, .. }) = state.git_place_at(tab, at) else {
            panic!("a line of a patch pointed at nothing")
        };
        assert_eq!(path, file);
        assert_eq!(line, 1, "0-based: the second line of the file");

        // The header points at the file and no line in it — and the `b/` git
        // writes in front of it is not part of the name.
        let at = text.find("+++ b/").expect("the patch names the file");
        let at = state.docs[doc].text.byte_to_char(at + 4);
        assert!(matches!(
            state.git_place_at(tab, at),
            Some(Action::OpenPath(p)) if p == file
        ));

        // The command line at the top is not a patch line, so it falls through
        // to the ordinary business of finding a name in the text.
        assert!(state.git_place_at(tab, 0).is_none());

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The branch on the status line is the way off it: clicking it asks the
    /// repository of the file you are looking at what branches it has.
    #[test]
    fn the_branch_on_the_status_line_offers_the_others() {
        let Some(root) = a_repository("statusline") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        let doc = state
            .docs
            .insert(Document::new(Some(file.clone()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);

        // What the click resolves to: the command, against whatever is
        // focused — which is the file the line is about.
        state.apply(
            Action::RunCommand(crate::keymap::Command::Git(
                crate::git::Op::BranchSwitch(String::new()),
            )),
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.win().palette.is_some()));
        let palette = state.win().palette.as_ref().expect("the list went up");
        let captions: Vec<&str> = palette.rows.iter().map(|r| r.caption.as_str()).collect();
        assert!(
            captions.iter().any(|c| *c == "master" || *c == "main"),
            "{captions:?}"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A git tab comes back after a restart as the *command* it was, run
    /// again — what it said stopped being true when the editor closed, and
    /// what it ran can say it again. A tab holding what a write said does not
    /// come back at all: running one on the way in is the last thing anybody
    /// wants.
    #[test]
    fn a_git_tab_comes_back_as_the_command_it_was() {
        let Some(root) = a_repository("session") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        // And a write's output beside it, which is a record rather than a
        // question: it is not written down.
        state.apply(
            Action::GitRun {
                op: crate::git::Op::Checkout {
                    to: "no-such-branch".into(),
                    repo: true,
                },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 2);

        let session = state.session();
        let written: Vec<&crate::user::session::TabSession> =
            session.tabs.iter().filter(|tab| tab.git.is_some()).collect();
        assert_eq!(written.len(), 1, "a write's output was written down");
        let git = written[0].git.as_ref().unwrap();
        assert_eq!(git.op, "git_status");
        assert_eq!(git.root, root);
        assert_eq!(git.rel, vec!["a.txt"]);
        // The text is not kept: it is something the command can print again.
        assert!(written[0].text.is_none());
        assert!(written[0].path.is_none());

        // Back it comes, running rather than remembering.
        let mut back = AppState::default();
        back.restore_session(session, &w);
        assert_eq!(back.win().tabs.len(), 1);
        let doc = back.views[&back.win().tabs[0].id].doc;
        assert_eq!(back.docs[doc].title(), "Status: a.txt");
        assert!(back.docs[doc].git.is_some());
        assert!(pump(&mut back, &w, &rx, |back| back.git_jobs.is_empty()));
        assert!(back.docs[doc].text.to_string().contains("a.txt"));

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// "Reopen closed tab" brings a git tab back, as the command it was — the
    /// same two ways `session.json` keeps one, because it is the same
    /// question asked over a shorter interval. A tab with no file behind it is
    /// exactly the one a path-only stack cannot bring back.
    #[test]
    fn a_closed_git_tab_is_reopened_by_running_it_again() {
        let Some(root) = a_repository("undo-close") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Diff { whitespace: false },
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 1);

        state.apply(Action::CloseTab(0), &w);
        assert_eq!(state.win().tabs.len(), 0);
        // The command, not a path: there is no file this tab could be read
        // back from, which is what used to leave the stack with nothing to
        // pop and reopen showing something else entirely.
        let closed = state.win().closed.last().expect("the git tab was remembered");
        assert!(closed.path.is_none());
        let git = closed.git.as_ref().expect("its command was remembered");
        assert_eq!(git.op, "git_diff");
        assert_eq!(git.root, root);
        assert_eq!(git.rel, vec!["a.txt"]);

        state.apply(Action::ReopenClosedTab, &w);
        assert_eq!(state.win().tabs.len(), 1, "the git tab did not come back");
        let doc = state.views[&state.win().tabs[0].id].doc;
        assert_eq!(state.docs[doc].title(), "Diff: a.txt");
        assert!(state.docs[doc].git.is_some());
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert!(state.docs[doc].text.to_string().contains("a.txt"));
        assert!(state.win().closed.is_empty(), "reopening did not take it off the stack");

        // A write's output is a record of something that happened, not a
        // question to ask again: closing it remembers nothing, exactly as the
        // session file keeps nothing.
        state.apply(
            Action::GitRun {
                op: crate::git::Op::Checkout {
                    to: "no-such-branch".into(),
                    repo: true,
                },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        let last = state.win().tabs.len() - 1;
        state.apply(Action::CloseTab(last), &w);
        assert!(state.win().closed.is_empty(), "a write's output was remembered");

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A branch switched from a terminal reaches the status line: the
    /// repository's `HEAD` is watched for the files that are open in it, and
    /// what it says is asked again when it is written.
    #[test]
    fn a_branch_switched_outside_the_editor_is_noticed() {
        let Some(root) = a_repository("head") else {
            return;
        };
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        let doc = state
            .docs
            .insert(Document::new(Some(file.clone()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);
        state.sync_doc_watches(&w);

        // One watch per repository, on the directory `HEAD` is in — not on the
        // working tree, and not recursively.
        let watched = state
            .watching
            .get(&WatchScope::Repos)
            .expect("the repository is watched");
        assert_eq!(watched.0, vec![root.join(".git")]);
        // And the one file in it that is worth waking anybody for.
        assert_eq!(watched.1, vec![root.join(".git/HEAD")]);

        // The write to it is what asks again, for the folders of the files
        // open under that repository.
        state.git_asks.clear();
        state.apply(Action::FsChanged(vec![root.join(".git/HEAD")]), &w);
        assert!(
            state.git_asks.contains(&root),
            "the branch was not asked for again"
        );

        // Everything else written in a `.git` is not news: a fetch writes
        // objects and an index constantly, and a question per file of it is
        // a question per file of it.
        state.git_asks.clear();
        state.apply(Action::FsChanged(vec![root.join(".git/index")]), &w);
        assert!(state.git_asks.is_empty());

        // And the watch goes when the last file in the repository closes.
        state.apply(Action::CloseTab(0), &w);
        state.sync_doc_watches(&w);
        assert!(state.watching[&WatchScope::Repos].0.is_empty());

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The chrome's text size is the application's and the code's font does not
    /// reach it: alt+wheel over a document turns the code up and leaves the
    /// tabs, the sidebar, the status line and the menus exactly where they
    /// were. What *is* said about a word follows the word.
    #[test]
    fn the_chrome_does_not_follow_the_editors_font() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        let chrome = state.ui_font_size();
        assert_eq!(chrome, state.metrics().ui_font_size);
        let note = state.note_font_size();
        assert_eq!(note, state.settings().font_size * 0.75);

        state.apply(Action::AdjustFontSize(4.0), &w);
        assert_eq!(state.ui_font_size(), chrome, "the chrome went with the code");
        assert!(state.note_font_size() > note, "the complaint was left behind");
        assert_eq!(state.note_font_size(), state.settings().font_size * 0.75);

        // Both are metrics, so a theme may say the chrome is bigger and that
        // what is said about a word is the size of the word — but never larger
        // than what it annotates.
        state.metrics_mut().ui_font_size = 200.0;
        state.metrics_mut().note_font_scale = 4.0;
        let clamped = state.metrics().clone().clamped();
        *state.metrics_mut() = clamped;
        assert_eq!(state.ui_font_size(), 32.0);
        assert_eq!(state.note_font_size(), state.settings().font_size);
    }

    /// Two writes to one repository go one at a time. Git locks the index, so
    /// sending both at once is one of them failing on `index.lock` in a way
    /// that reads as the editor's fault rather than as two things having been
    /// asked for at once. Reads never wait.
    #[test]
    fn writes_to_one_repository_go_one_at_a_time() {
        let Some(root) = a_repository("queue") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Add,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        state.apply(
            Action::GitRun {
                op: crate::git::Op::Commit {
                    message: "Fix the thing".into(),
                    add: false,
                },
                paths: vec![file.clone()],
                confirmed: true,
            },
            &w,
        );
        // The second is waiting, not running — and the window says something
        // is going on either way.
        assert_eq!(state.git_jobs.len(), 1, "both writes went at once");
        assert_eq!(state.git_queue.len(), 1);
        assert_eq!(state.git_running().map(|(_, n)| n), Some(2));

        // A read does not wait for either of them.
        state.apply(
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert_eq!(state.git_jobs.len(), 2, "a read waited for a write");

        // The commit goes when the add is done, and lands.
        assert!(pump(&mut state, &w, &rx, |state| {
            state.git_jobs.is_empty() && state.git_queue.is_empty()
        }));
        let log = std::process::Command::new("git")
            .args(["log", "-1", "--pretty=format:%s"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "Fix the thing");
        assert!(state.git_running().is_none());

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The tab is there while the command is still running, filling as the
    /// answer arrives — and while it runs, the window says what it is doing
    /// and can be told to stop.
    #[test]
    fn a_run_is_visible_while_it_runs_and_can_be_stopped() {
        let Some(root) = a_repository("running") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Log { long: false },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        // Before anything has come back: the tab exists, holding the command
        // line and nothing else, and the window says what is running.
        assert_eq!(state.win().tabs.len(), 1);
        let doc = state.views[&state.win().tabs[0].id].doc;
        assert_eq!(
            state.docs[doc].text.to_string(),
            "git log -n 1000 --pretty=format:%h %<(12,trunc)%an %ad %s --date=short --graph --no-color\n\n"
        );
        let (what, count) = state.git_running().expect("something is running");
        assert!(what.starts_with("Log:"), "{what}");
        assert_eq!(count, 1);

        // It belongs to the window that asked: the one next door has its own
        // work going on and is not doing this.
        state.apply(Action::NewWindow, &w);
        assert!(state.git_running().is_none());
        state.apply(Action::CloseWindow(state.win().id), &w);

        // Cancel is a store into an atomic, and the worker's reply is what
        // clears the job — never this thread deciding it has stopped.
        state.apply(Action::CancelGit, &w);
        for job in state.git_jobs.values() {
            match job {
                GitJob::Run { cancel, .. } => {
                    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed))
                }
                GitJob::Branches { .. } => panic!("nothing was being listed"),
            }
        }
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert!(state.git_running().is_none());
        // Stopped or finished, what arrived is still there to read.
        assert!(state.docs[doc].text.to_string().starts_with("git log"));

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// What went wrong is output, and output goes where output goes: a tab
    /// you can scroll, select and copy out of — not a box with an OK button.
    #[test]
    fn a_failure_is_a_tab_you_can_read() {
        let Some(root) = a_repository("failure") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::Checkout {
                    to: "no-such-branch".into(),
                    repo: true,
                },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 1);
        assert!(state.win().dialog.is_none(), "a modal, not a tab");

        let doc = state.views[&state.win().tabs[0].id].doc;
        let text = state.docs[doc].text.to_string();
        assert!(text.contains("no-such-branch"), "{text}");
        assert!(text.starts_with("git checkout no-such-branch"), "{text}");
        assert!(state.win().status.contains("failed"), "{}", state.win().status);
        // It is what happened, not something to happen again: reloading it
        // must not re-run a write.
        state.apply(Action::ReloadTab(0), &w);
        assert!(state.git_jobs.is_empty(), "reload re-ran a failed checkout");
        assert!(state.win().status.contains("not something to run again"));
        // But it is remembered, so failing the same way twice is the same tab
        // rather than a pile of them.
        state.apply(
            Action::GitRun {
                op: crate::git::Op::Checkout {
                    to: "no-such-branch".into(),
                    repo: true,
                },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 1);

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// What only means something in one repository refuses a selection
    /// spanning two, rather than picking one of them and being wrong about
    /// which checkout ends up on which branch.
    #[test]
    fn a_branch_is_switched_in_one_repository_at_a_time() {
        let (Some(alpha), Some(beta)) = (a_repository("alpha"), a_repository("beta")) else {
            return;
        };
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::BranchSwitch(String::new()),
                paths: vec![alpha.join("a.txt"), beta.join("a.txt")],
                confirmed: false,
            },
            &w,
        );
        assert!(state.git_jobs.is_empty(), "it asked one of them anyway");
        assert!(state.win().palette.is_none());
        assert!(
            state.win().status.contains("one repository at a time"),
            "{}",
            state.win().status
        );

        // The same selection is fine for something that is per-file: two
        // repositories, two commands, two answers.
        state.apply(
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![alpha.join("a.txt"), beta.join("a.txt")],
                confirmed: false,
            },
            &w,
        );
        assert_eq!(state.git_jobs.len(), 2);

        let _ = crate::workers::delete::dir_all(&alpha);
        let _ = crate::workers::delete::dir_all(&beta);
    }

    /// A switch with no branch asks the repository what it has and offers the
    /// answer as a list — and picking one is the operation running, which is
    /// the same thing typing into the field does.
    #[test]
    fn a_switch_with_no_branch_offers_the_repositorys_own() {
        let Some(root) = a_repository("branches") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();

        state.apply(
            Action::GitRun {
                op: crate::git::Op::BranchSwitch(String::new()),
                paths: vec![root.join("a.txt")],
                confirmed: false,
            },
            &w,
        );
        assert!(state.win().palette.is_none(), "it asked before it listed");
        assert!(pump(&mut state, &w, &rx, |state| state.win().palette.is_some()));

        let palette = state.win().palette.as_ref().expect("a list went up");
        assert!(!palette.kind.takes_the_query(), "a branch is picked, not typed");
        let captions: Vec<&str> = palette.rows.iter().map(|r| r.caption.as_str()).collect();
        assert!(
            captions.iter().any(|c| *c == "master" || *c == "main"),
            "{captions:?}"
        );
        // And the row carries the operation, so picking it is the switch.
        match palette.rows[0].action() {
            Action::GitRun { op, confirmed, .. } => {
                assert!(confirmed);
                assert!(matches!(op, crate::git::Op::BranchSwitch(name) if !name.is_empty()));
            }
            _ => panic!("not a git run"),
        }

        let _ = crate::workers::delete::dir_all(&root);
    }
}
