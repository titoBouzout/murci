//! The single vocabulary of change.
//!
//! UI code returns these; workers send these. Nothing anywhere mutates
//! `AppState` directly — `AppState::apply` is the only mutation point in the
//! program, so when something is wrong there is exactly one place to look.

use std::path::PathBuf;

use crate::state::document::{Channel, Correction, DocId, Diagnostic, Severity};
use crate::state::filetree::{DirListing, SelectMode};
use crate::state::groups::{Edge, GroupId};
use crate::state::shelf::{self, Job};
use crate::state::tab::{EditOp, FoldOp, Motion, Occurrence, TabId};
use crate::syntax::{HighlightMap, Language};
use crate::workers::lsp::{Ask, Key, LspReply, LspStatus, Root, ServerOp, ServerQuestion};

#[derive(Copy, Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
}

/// One name from under a caret, and what the filesystem says it is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Resolved {
    pub path: PathBuf,
    pub dir: bool,
    /// 1-based, when the text named a place inside the file.
    pub line: Option<usize>,
    pub col: Option<usize>,
}

/// Where one pasted file wants to go, and where it could go instead: `to` is
/// the name it came with, `free` the first name beside it that nothing is
/// using. Answering the question is picking one of the two.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Landing {
    pub from: PathBuf,
    pub to: PathBuf,
    pub free: PathBuf,
}

/// Why the colourer is being asked what a character is standing inside of.
///
/// The question is the same one either way — resume from the nearest
/// checkpoint, hand back the stack — and only the answer differs, so it
/// travels with the request rather than forking it.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum ScopeAsk {
    /// Show the stack in a popup at that character: the user asked what this
    /// is.
    Show,
    /// Add what the word is to `skip_scopes`: the user asked to stop being
    /// told about text like it. Asked on the click rather than held from when
    /// the report opened — the stack describes the text as it was, and text
    /// typed over since is text this answer says nothing about.
    SkipProse,
    /// Open the colour wheel on the innermost scope, writing what is picked
    /// into the scheme's overrides.
    PickColor,
    /// Hand the stack to the report that is open on that word, so its "Disable
    /// Scope" button can offer the terms it is made of by name. Asked when the
    /// report opens, which is the one case where holding the stack is safe:
    /// an edit under the box takes the box down (`close_report_of_doc`), so a
    /// held stack cannot outlive the text it describes.
    ProseScopes,
    /// Whether typing here opens the completion list: `letters` for a word
    /// reaching `complete_after_chars`, `typed` for a character that may be a
    /// trigger of `complete_triggers`.
    Complete { typed: Option<char>, letters: bool },
}

/// A clipboard operation to ask the backend for.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum ClipOp {
    Cut,
    Copy,
    Paste,
}

/// The other end of a launch that waits, which goes on when this is dropped.
pub struct Waiter {
    pub _stream: Box<dyn Send>,
}

pub enum Action {
    // ---- shell -----------------------------------------------------------
    ToggleSidebar,
    /// How the view the keyboard is in draws — each of these lands on that
    /// view and nowhere else, and none of them is written to `settings.json`.
    /// The file says what a view that has not been told anything looks like;
    /// changing it is editing the file, and it reaches every view that never
    /// disagreed. See `ViewPrefs`.
    ToggleMinimap,
    /// Draw the plain scrollbar beside the minimap as well, or leave the
    /// minimap alone on the right. Not per view: it is about what the strip on
    /// the right is made of, and a view without a minimap keeps its scrollbar
    /// either way.
    ToggleMinimapScrollbar,
    /// Show or hide the band marking the line the caret is on.
    ToggleCurrentLine,
    /// Draw a dot where a space is and an arrow where a tab is, or stop.
    ToggleWhitespace,
    /// Rule a hairline down each level of indentation, or stop.
    ToggleIndentGuides,
    ToggleChanges,
    ToggleInlayHints,
    ToggleSemanticColors,
    /// Show or hide the strip down the left edge: the line numbers and the
    /// band that says which lines the carets are on.
    ToggleGutter,
    /// Show or hide the numbers in that strip, leaving the strip itself.
    ToggleLineNumbers,
    /// Whether there is a screenful of room after the last line to scroll
    /// into. Not per view, unlike the ones above: it is about writing rather
    /// than about one view of one file.
    ToggleScrollPastEnd,
    /// Whether this view folds at all. Turning it off unfolds it: a fold that
    /// is remembered but not in force is a second answer to what is on screen.
    ToggleFolding,
    ToggleStickyHeaders,
    /// How many of those lines this view pins at most, from dragging the line
    /// under them.
    SetStickyHeaderLines { view: TabId, lines: usize },
    /// Slide into place on a notch of the wheel, or land there — in the
    /// editor and in every list, menu and panel alike.
    ToggleSmoothScrolling,
    /// Pin the folders a sidebar row hangs under to the top of the tree, or
    /// let them scroll away like any other row.
    ToggleTreeStickyParents,
    SetTreeOrder(crate::user::settings::TreeOrder),
    ToggleTreeFoldersFirst,
    ToggleTreeNumbers,
    /// What shape the caret is drawn as.
    SetCaretStyle(crate::user::settings::CaretStyle),
    /// The width the minimap strip was dragged to, in points.
    SetMinimapWidth(f32),
    /// The width the colour picker was dragged to, in points — its whole size,
    /// since everything in it is measured from that.
    SetPickerWidth(f32),
    SetSidebarSide(Side),
    SetSidebarWidth(f32),
    /// Editor text size, in points.
    SetFontSize(f32),
    AdjustFontSize(f32),
    /// Whole-UI zoom factor: chrome, spacing and editor text together.
    SetZoom(f32),
    AdjustZoom(f32),
    /// Soft-wrap long lines in the focused view instead of scrolling sideways.
    /// A property of the view, so a clone of the same file keeps its own answer.
    ToggleWordWrap,
    /// Re-read settings, keymap, mousemap and menus from the user folder.
    ReloadSettings,
    /// The startup made folders of the user folder that were missing, so the
    /// watches declared on them have to be armed again.
    UserFoldersMade,
    /// Show the settings window — one of it, raised if it is already up. A
    /// window with no tabs, no sidebar and no status line: the four files the
    /// editor keeps about itself, laid out as a page.
    OpenSettings,
    /// One setting moved from the settings window: the file it is in, its name
    /// in that file, and what it now says. Applied to the editor at once —
    /// that is the preview — and remembered as this window's doing, so Cancel
    /// knows which answers are its to put back.
    ///
    /// A `Value` rather than a variant per setting because the page is built
    /// from the same tables the files are written from: one arm here is what
    /// keeps a new preference from needing a second one.
    SetSetting {
        group: crate::state::settings_page::Group,
        name: String,
        value: serde_json::Value,
    },
    /// The same for the files of one syntax only. `None` leaves them to the
    /// setting again.
    SetSettingIn { syntax: String, name: String, value: Option<serde_json::Value> },
    /// Put everything in one of the four files — or in all of them — back to
    /// what the editor ships with, from the settings window.
    ///
    /// One action rather than one `SetSetting` per field: it is a hundred and
    /// sixty answers, every one of them marked as this window's doing so that
    /// Cancel still takes the whole thing back. `group` is `None` for the
    /// Defaults button at the bottom of the page, which means all of them.
    ResetSettings {
        group: Option<crate::state::settings_page::Group>,
    },
    /// The settings window is finished with: `keep` is Save, which applies the
    /// two settings that could not be previewed and leaves everything else
    /// where it is, and `!keep` is Cancel, which puts back every answer this
    /// window moved. Either way the window closes.
    CloseSettings { keep: bool },


    // ---- the command palette ---------------------------------------------
    /// Show the palette over this window, asking whichever question the kind
    /// names — commands, colour schemes, whatever is added next.
    OpenPalette(crate::state::palette::Kind),
    ClosePalette,
    SetPaletteQuery(String),
    /// Move the pick by `by` rows, wrapping round the rows that match.
    MovePaletteSelection { by: isize },
    /// Take the palette down, then run what it answered: the pick for Enter,
    /// the row that was clicked for a click.
    AcceptPalette(Option<usize>),
    /// Run a command by name, from the palette. It closes first: a command
    /// resolves against what is focused, and while the palette is up the thing
    /// focused is the palette.
    RunCommand(crate::keymap::Command),
    /// Colour the code with this scheme from now on: it becomes the window's,
    /// and `editor.json` remembers it.
    SetColorScheme(String),
    /// Colour the code with this scheme *for now*: the window shows it and
    /// nothing is written. What walking the colour palette does — the only way
    /// to know whether a scheme suits the file you are reading is to see the
    /// file in it — and what dismissing that palette undoes.
    PreviewColorScheme(String),
    // ---- the modal dialog -------------------------------------------------
    /// Press one of its buttons, by index — the dialog goes away and whatever
    /// that button carries is applied. An index past the end simply dismisses.
    AnswerDialog(usize),

    /// Open a file from the user folder as a tab, making it first if the user
    /// has none yet (`BuiltIn::first_text`). Carries the file name.
    OpenUserFile(&'static str),
    /// Show the user folder in the file tree, creating it if needed.
    OpenUserFolder,
    /// Remove the user's copy of every file with a built-in answer, so the
    /// built-in ones stand. Asks first — it is the one thing here that throws away what the
    /// user wrote — and reloads afterwards, so the defaults are in force
    /// without a restart.
    RestoreDefaultConfig,
    /// The answer to that question: do it, without asking again.
    RestoreDefaultConfigNow,
    /// The user's copies are gone. Read again, into *every* window: a
    /// restore is the user saying the editor should be as it ships, which a
    /// window that had disagreed with the file would otherwise sit out.
    DefaultsRestored(PathBuf),
    /// Show a folder as a root of the tree, beside the ones already there.
    AddTreeRoot(PathBuf),
    /// The same by the folder's real name, found on a thread: in the window
    /// that asked, and with the row to go to once it is there.
    ShowTreeRoot { path: PathBuf, window: Option<crate::state::window::WindowId>, reveal: Option<PathBuf> },
    /// Take a folder back out of the tree's roots.
    RemoveTreeRoot(PathBuf),
    /// Put back what `session.json` remembered. Boxed: it is the one large
    /// action, and every other variant would pay for its size.
    RestoreSession(Box<crate::user::session::Session>),
    /// The editor's memory of where it was in files that are *not* open. Read
    /// once, at start; boxed for the same reason.
    RestorePlaces(Box<crate::user::places::Places>),
    /// The colours the files that were open were last drawn in. Read once, at
    /// start, and boxed for the same reason.
    RestoreHighlights(Box<crate::user::highlights::Store>),
    /// And its memory of how the files that *are* open got that way, from the
    /// fs worker — asked for by the first undo that finds an empty stack, and
    /// boxed for the same reason as the other two.
    UndoHistoryLoaded(Box<crate::user::undo::Store>),
    Status(String),
    /// A job that outlives a frame saying how it is getting on: it has begun,
    /// it has got this far, it is over. Sent by whichever worker is doing the
    /// work, through a `progress::Reporter` which throttles them — the status
    /// line's button and the list behind it are the whole of what reads them.
    Task { id: u64, step: crate::state::progress::Step },
    /// Ask a listed task to stop, or say more about the language server at it.
    StopTask(u64),
    ShowTaskLog(u64),
    /// Let go of a run of git still waiting for its repository.
    GitUnqueue { req: u64 },
    /// Let go of a question a language server has not answered.
    CallOff { request: u64 },
    /// Call off the walk answering under this generation, of either search.
    StopFind { generation: u64 },
    StopFindFiles { generation: u64 },
    Quit,
    /// Go without asking: the answer to the question `Quit` may raise.
    QuitNow { restart: bool },
    /// The unsaved work handed over to be written down has been, or why not.
    Journaled(Result<(), String>),

    /// Ask the backend for a clipboard event. The editor already handles
    /// `Event::Cut`/`Copy`/`Paste`, so a menu entry routes through the same
    /// path a keystroke does instead of growing a second one.
    Clipboard(ClipOp),
    /// Put text on the clipboard directly (a path, a name).
    CopyText(String),
    /// Cut/copy/paste *files*, through the desktop's own clipboard so the
    /// selection is shared with the file manager. A paste lands in the first
    /// path's folder; a cut or copy carries all of them.
    FileClipboard { op: ClipOp, paths: Vec<PathBuf> },

    // ---- tabs ------------------------------------------------------------
    SelectTab(usize),
    /// Close a tab, asking first when closing it is how the work in it would
    /// be lost — a modified document no other view is holding.
    CloseTab(usize),
    /// Close a view outright, unsaved changes and all: what "Don't Save"
    /// answers. By view rather than by index because the question is answered
    /// on another thread, and by then the tab may have moved or the window it
    /// was in may not be the focused one any more.
    CloseView(crate::state::tab::TabId),
    /// Write the document under a view, then close it once the write has
    /// landed: what "Save" answers. The write belongs to a worker, so the
    /// close waits for the reply rather than racing it.
    SaveAndCloseView(crate::state::tab::TabId),
    /// A second shell — its own tab bar, sidebar and status line — sharing
    /// every document with the first. Not a second process: that could not
    /// share a rope, and two ropes for one file is what this editor refuses.
    NewWindow,
    /// The window commands act on. The frame loop sets it before rendering a
    /// window and again at the end of the frame for the one the desktop says
    /// is focused, so a worker's reply lands where the user is looking.
    FocusWindow(crate::state::window::WindowId),
    CloseWindow(crate::state::window::WindowId),
    /// Where a window is on the desktop and how big it is, as the frame loop
    /// read it off the viewport. Sent only when it changed, since a window
    /// that is not being moved reports the same rectangle every frame — and it
    /// is the state, not the window manager, that `session.json` is written
    /// from on the way out.
    WindowGeometry(crate::state::window::WindowId, crate::user::session::Geometry),
    /// Hand the window to the window manager to be moved: what dragging blank
    /// tab bar means. There is no title bar to drag — the tab bar is it.
    DragWindow(crate::state::window::WindowId),
    /// Hand the window to the window manager to be *resized*, from the edge
    /// named. The other half of having no title bar: a window with no frame
    /// has no frame to drag either, so the outermost points of the shell are
    /// the frame, and this is what they say.
    ResizeWindow(crate::state::window::WindowId, egui::ResizeDirection),
    /// Fill the screen with this window, or give it its shape back. The window
    /// manager owns the answer, so the state carries what was asked for and
    /// the frame loop is what tells it.
    ToggleFullscreen(crate::state::window::WindowId),
    /// The chords of a key sequence struck so far in this window; empty ends it.
    PendingKeys(crate::state::window::WindowId, Vec<crate::keymap::Chord>),
    /// Put the window out of the way, into whatever the desktop uses for
    /// windows that are out of the way.
    MinimizeWindow(crate::state::window::WindowId),
    /// Fill the work area with this window, or give it its shape back — the
    /// other half of the pair every window's corner has. A toggle rather than a
    /// state to set, because which way round it is is the window manager's
    /// answer and not ours to remember.
    MaximizeWindow(crate::state::window::WindowId),
    /// Close every tab but this one. `force` closes tabs with unsaved changes
    /// too; without it a modified tab stays open.
    /// A pinned tab stays either way.
    CloseOtherTabs { keep: Vec<TabId>, force: bool },
    /// Every tab that is not pinned.
    CloseAllTabs,
    CloseTabs(Vec<TabId>),
    /// The answer to the question those may raise.
    CloseTabsNow { tabs: Vec<TabId>, save: bool },
    PinTabs { tabs: Vec<TabId>, is_pinned: bool },
    /// These, and no others, are chosen together.
    ChooseTabs(Vec<TabId>),
    /// Put the tabs chosen with this one beside it.
    GatherTabs(usize),
    /// Move these into one new window, the first in front.
    TabsToNewWindow(Vec<TabId>),
    /// What one row of a menu does to each of several tabs.
    Each(Vec<Action>),
    /// Save one tab by index, not whichever happens to be active — a context
    /// menu acts on the thing that was right-clicked. `format` as in
    /// [`Action::Save`].
    SaveTab { index: usize, format: bool },
    /// Save every tab that has a file and unsaved changes.
    SaveAllTabs,
    /// A second tab onto the same document, with the same cursor and scroll.
    CloneTab(usize),
    /// Move a tab into a window of its own. Not a clone and not a re-open: the
    /// *same* view moves, so its carets, selection and scroll arrive with it.
    TabToNewWindow(usize),
    /// A tab let go of outside the window it was in.
    ///
    /// Where it lands is not something this frame can know: while a drag is on,
    /// the pointer belongs to the window it started in, and the window it was
    /// let go over does not hear about the pointer until that ends — a frame or
    /// two later. So the tab waits, every window says when it has the pointer,
    /// and a tab nobody claims becomes a window of its own.
    DropTab(usize),
    /// Rows out of the file tree, let go of outside the window they were in.
    /// They wait exactly as a dropped tab does, and land as a folder dropped
    /// from the desktop does: roots into the sidebar, files into the editor.
    DropPaths(Vec<PathBuf>),
    /// The same rows, let go of somewhere inside the window they came from —
    /// but out of the tree: over the tabs, the document, the status line. There
    /// is nothing to wait for, since the window under the pointer is the one
    /// that already has them, so they go straight into a window of their own.
    PathsToNewWindow(Vec<PathBuf>),
    /// And the same rows let go of on the blank under the last row: this
    /// window's tree is being given them, so a folder becomes a root of it and
    /// a file opens here. Exactly what another window does with rows dropped on
    /// it — the sidebar's own empty space is the nearest thing it has to being
    /// dropped on.
    TakePaths(Vec<PathBuf>),
    /// Something is being carried outside the window it belongs to, right now,
    /// with the button still down — or `None` the moment it stops being. What
    /// the other windows light up on: while the drag is on they cannot see the
    /// pointer at all (the window it started in has it), so the window carrying
    /// it is the one that says where it is.
    Carrying(Option<crate::state::Carried>),
    /// This window has the pointer and a drop is looking for a home. The window
    /// it came from claiming it back means the drop is off.
    TakeDropped(crate::state::window::WindowId),
    /// Long enough: no window has the pointer, so the drop was onto the desktop
    /// — a tab becomes a window of its own, and dropped rows open one.
    ///
    /// `at_top` is the display server saying it was the top edge of a screen;
    /// where it says where the pointer is instead, the drop already knows.
    DropGaveUp { at_top: bool },
    /// Make a window of a tab still in the air, its corner there, and have the
    /// system go on moving it: what arranges windows as they are moved, as
    /// FancyZones does with Shift, knows no other way.
    #[cfg(any(windows, test))]
    TearOff { from: crate::state::window::WindowId, index: usize, corner: egui::Pos2 },
    /// It was for the program it was let go of over: nothing opens here.
    #[cfg_attr(not(any(target_os = "linux", all(any(windows, target_os = "macos"), test))), expect(dead_code, reason = "only a compositor carries a drag"))]
    DropHandedOver,
    /// Reopen the most recently closed file.
    ReopenClosedTab,
    /// Re-read one tab's file from disk, discarding unsaved changes and keeping
    /// the cursor and scroll position.
    ReloadTab(usize),
    /// Re-read a file from disk by path rather than by tab. What the "changed
    /// on disk" question resolves to: it is answered on the user's own time,
    /// by which point the tab may have moved or be in another window, but the
    /// file it was about is still that file.
    ReloadPath(PathBuf),
    /// "Keep Mine": the other answer to that question. Nothing is re-read; the
    /// file simply stops being one we have already asked about, so the *next*
    /// change to it asks again.
    KeepBuffer(PathBuf),
    /// A path moved on disk: renamed here, or renamed by something else while
    /// the watcher was looking. Everything open at it — or under it, when it
    /// is a folder — follows, keeping its rope, its history and its carets.
    PathMoved { from: PathBuf, to: PathBuf },
    /// A Save As said where the buffer goes. The buffer becomes the file at
    /// that path — a retarget, not a second open — and is then written by the
    /// ordinary save, so the formatter runs over it like it does over Ctrl+S.
    /// Nothing has been written when this arrives. `close` is a view that goes
    /// once the write has landed.
    SavedAs { doc: DocId, path: PathBuf, close: Option<TabId> },
    MoveTab { from: usize, to: usize },
    /// Slide the tab strip. How far it can go is the bar's to say — only it
    /// measures the tabs — and it clamps the offset on the frame it draws.
    ScrollTabs { group: GroupId, dx: f32 },
    /// Work in another group of tabs of this window.
    FocusGroup(GroupId),
    /// Split a group on one of its sides, with these tabs in the new part.
    SplitTabs { tabs: Vec<TabId>, beside: GroupId, edge: Edge },
    /// Move tabs to a group of this window, before one of its own or to the end.
    TabsToGroup { tabs: Vec<TabId>, group: GroupId, before: Option<TabId> },
    /// How much of a split the part before `after` has.
    ShareSplit { after: GroupId, share: f32 },
    NewFile,
    /// Text the editor made rather than read: an answer that is worth a whole
    /// tab to look at, with a name in the strip and a syntax to colour it by.
    ///
    /// A document like any other, so it scrolls, searches, folds and copies
    /// like any other — the alternative is a panel that can do a tenth of
    /// that. It belongs to no file, and it is read-only: editing it would
    /// only lose the edit, since there is nowhere to write it.
    ShowText {
        label: String,
        text: String,
        syntax: Option<std::sync::Arc<str>>,
    },
    /// Whose the compiled-in syntax definitions and colour schemes are. Built
    /// off the UI thread — it is a few hundred kilobytes of licence text —
    /// and it arrives as a [`Action::ShowText`].
    Acknowledgements,
    /// A buffer back from the session with unsaved changes in it: the text is
    /// what it said when the editor was closed, not what the file says, and it
    /// opens still marked as unsaved. With a path it is that file's buffer —
    /// claimed like any other open, but never read, because the session file
    /// holds the newer text.
    /// `disk` is the mark of what its file held when the text was kept.
    RestoreBuffer { path: Option<PathBuf>, text: String, disk: Option<u64> },
    /// What another launch of the editor asked for, and the one waiting for it.
    Launched { launch: Box<crate::launch::Launch>, held: Option<Waiter> },
    OpenPath(PathBuf),
    /// Open several at once — what the sidebar's selection resolves to.
    OpenPaths(Vec<PathBuf>),
    /// Open a path (or nothing) in a second instance of the editor.
    OpenInNewWindow(Option<PathBuf>),
    /// Hand paths to the desktop: a file to its default application, a folder
    /// to a terminal opened there.
    OsOpen(Vec<PathBuf>),
    /// Hand a URL to the desktop — what ctrl-clicking a link in the text does.
    OsOpenUrl(String),
    /// The same as `OsOpen`, but through the desktop's application chooser:
    /// "open this with something I pick", not "open this with whatever usually
    /// opens it".
    OsOpenWith(Vec<PathBuf>),
    /// Open each file's address in the browser `settings.browser` names.
    OpenInBrowser(Vec<PathBuf>),
    /// Run the tool of this name from `settings.tools` on each file.
    RunTool { name: String, paths: Vec<PathBuf> },
    /// Show paths in the desktop's file manager — the containing folder for a
    /// file, the folder itself for a folder.
    RevealInFileManager(Vec<PathBuf>),
    /// Open (or focus) a file and put the caret at a location. `utf16` says
    /// which coordinate system `col` is in: a language server counts UTF-16
    /// code units, everything of ours counts characters, and the file is the
    /// only thing that can convert between them.
    ///
    /// `from` is the server that named this place, where one did: a definition
    /// in a dependency — `~/.cargo/registry/.../serde-1.0.219/src/lib.rs`, a
    /// file in Go's module cache — is under no folder on the sidebar, and the
    /// server that sent us there is the one that can answer about it. Without
    /// this the file would be announced to a *second* server worked out from
    /// its own path, which has never seen a manifest and knows nothing, and
    /// there would be one of those per dependency looked into. `None` where
    /// nothing was asked: a search hit, a git line, a place come back to.
    RevealLocation {
        path: PathBuf,
        line: usize,
        col: usize,
        utf16: bool,
        from: Option<PathBuf>,
    },
    /// Open whatever the carets are standing on. What is a file, a folder or
    /// a URL is a question for the filesystem, so this only says *where to
    /// look*: the names are pulled out of the text here — bounded by the
    /// carets and the length of their lines — and the fs worker answers with
    /// [`Action::PathsResolved`].
    OpenUnderCursors(TabId),
    /// The same for one character rather than every caret: what following a
    /// link in the text means, the name being whatever is written around that
    /// character. Answered by [`Action::PathsResolved`] like any other.
    OpenLinkAt { view: TabId, at: usize },
    /// The worker's answer: the names that turned out to be something, and the
    /// ones that turned out to be nothing.
    PathsResolved { found: Vec<Resolved>, missed: Vec<String> },
    /// Ask whether the name written across this run is really a file, so that
    /// the pointer resting on it can underline it — or not, which is the
    /// commoner answer. One question at a time, replaced as the pointer moves.
    ProbeLink { view: TabId, start: usize, end: usize },
    /// The answer to that, carrying the run and the version it was asked
    /// about: a reply about text that has since been edited is dropped.
    LinkProbed { view: TabId, start: usize, end: usize, version: u64, found: bool },
    /// Ask which of the names written on a view's screen are files or folders:
    /// what underlines them. One question a view at a time.
    AskNames { view: TabId, names: Vec<String> },
    /// The answer, with what the names were looked up from.
    NamesFound { view: TabId, from: crate::state::tab::NamesFrom, found: Vec<(String, bool)> },
    /// Where a word turned out to be written in a declaration, or `None` when
    /// it is not there after all — the filesystem's half of chasing a name in
    /// a language server's answer to a real position, which the state started
    /// by asking where the answer came from.
    WordLocated { request: u64, path: PathBuf, at: Option<(usize, usize)> },
    /// Nothing looked in declares it.
    WordUndeclared { request: u64 },
    /// The comment of the name an answer is about, where there is one.
    CommentFound { request: u64, comment: Option<String> },
    OpenFileDialog,
    /// Pick the folder to work in *instead* of what the sidebar shows: the
    /// reply is [`Action::OpenFolder`], which closes the roots first. The
    /// dialog that only adds is [`Action::AddFolderDialog`].
    OpenFolderDialog,
    /// Pick a folder to *add* to the sidebar, leaving the roots already there.
    /// This is the common one: every route a folder arrives by — a launch
    /// argument, a drop, a folder handed over by another process, a row in the
    /// tree — adds, and only `OpenFolderDialog` replaces.
    AddFolderDialog,
    /// Ask for a folder, and do this once it is on the sidebar.
    ///
    /// What "there is nowhere to search" should mean: noticing that no folder
    /// is open *is* the reason to ask which one, so the picker goes up instead
    /// of a status line the user has to translate back into an action. The
    /// held action travels in the dialog's own thread, so cancelling drops it
    /// — there is nothing left behind to fire at the next folder added.
    AskForFolder(Box<Action>),
    /// Put a folder in `folders.json`, the list of every root ever opened.
    RememberFolder(PathBuf),
    /// Drop the entries in that list whose folders no longer exist.
    ClearMissingFolders,
    /// The list as it now stands, from the worker that read or wrote it.
    FoldersChanged(Vec<PathBuf>),
    /// The same after a folder was added to it, which takes none off.
    FolderRemembered(Vec<PathBuf>),
    /// Close every folder this window is showing and show this one instead.
    /// The one place the sidebar is reset, and it is only ever reached by
    /// asking for `Command::OpenFolder` by name: nothing else resets, because
    /// a folder arriving is a folder arriving beside the others, not a claim
    /// that the rest were a mistake. The tabs are untouched — closing a folder
    /// has never closed a file.
    OpenFolder(PathBuf),
    /// Write the active tab. `format` is whether the formatter is allowed to
    /// run first when `format.on_save` is on — `false` is the save that says
    /// "as I wrote it", and is the only way past a setting that is otherwise
    /// about every save.
    Save { format: bool },
    /// Ask where to write a tab.
    SaveAs(usize),
    SetLanguage(Language),
    /// Colour the focused document with this `.sublime-syntax`, by name.
    /// `None` puts it back to whatever the file name and the first line say.
    SetSyntax(Option<std::sync::Arc<str>>),
    /// Colour *every* file with the focused one's extension this way, from now
    /// on. `None` unpins it. The key is a file name when the file has no
    /// extension worth the name — `Makefile`, `.bashrc` — and the extension
    /// otherwise.
    PinSyntax(Option<std::sync::Arc<str>>),
    /// Turn one automatic edit — Return's indent, the dedent under the hand,
    /// the list marker carried down — on or off in one language, by the name
    /// the setting has and the name the status bar spells the syntax with.
    /// It flips: what is on here goes off, what is off comes back on.
    ToggleAutoEdit { syntax: String, setting: String },
    /// Flip whether a save lays out this language's files, in `not_on_save`.
    ToggleSyntaxFormat(String),
    /// Flip whether this language's files wrap, in `by_syntax`.
    ToggleSyntaxWrap(String),
    /// The same for whether they pin the headers of the blocks above.
    ToggleSyntaxStickyHeaders(String),
    /// What files of one language indent with when the file has said nothing:
    /// tabs, spaces, or `None` for no answer at all, which puts those files
    /// back on their own.
    SetSyntaxIndent { syntax: String, tabs: Option<bool> },
    /// How wide a tab is drawn in files of one language, `None` being the
    /// editor's own width.
    SetSyntaxTabWidth { syntax: String, width: Option<usize> },
    /// What the highlight worker can colour with, by name and by where the
    /// definition came from. Sent once when the set is built and again whenever
    /// it is rebuilt, with what identifies the set (`Syntaxes::identity`).
    SyntaxesListed {
        names: Vec<crate::syntax::sublime::SyntaxName>,
        identity: Option<u64>,
        /// What is wrong with the user's own (`Syntaxes::warnings`).
        warnings: Vec<String>,
    },

    // ---- editor ----------------------------------------------------------
    Edit { tab: TabId, op: EditOp },
    MoveCursor { tab: TabId, motion: Motion, extend: bool },
    /// Place the caret at a character index (from a click or a jump),
    /// discarding any extra carets.
    PlaceCursor { tab: TabId, pos: usize, extend: bool },
    /// Stretch the primary caret's selection to a character index, leaving the
    /// other carets where they are — a shift-click, or a drag in progress.
    ExtendCursor { tab: TabId, pos: usize },
    /// The same, by whole lines: the primary caret covers every line between
    /// the one it started on and the one holding this character, terminator
    /// included, in whichever direction that is. A drag down the line numbers.
    ExtendCursorLines { tab: TabId, pos: usize },
    /// The same, by whole words: the primary caret covers every word between
    /// the one it started on and the one holding this character. A drag out of
    /// a double click, which took a word and then kept going.
    ExtendCursorWords { tab: TabId, pos: usize },
    /// Add a caret at a character index, or take away the one already there.
    AddCaret { tab: TabId, pos: usize },
    /// Add a caret one line above or below the outermost one, same column.
    AddCaretVertical { tab: TabId, down: bool },
    /// Back to a single caret.
    CollapseCarets { tab: TabId },
    /// Open the context menu of what the keyboard is in, on the next frame.
    ShowMenu,
    /// That frame was drawn.
    MenuShown,
    /// Text selected somewhere, pasted where the pointer clicked.
    PasteSelection { tab: TabId, pos: usize, text: String },
    /// The selection `held` is in, dragged to `to`: moved there, or copied.
    DropSelection { tab: TabId, held: usize, to: usize, copy: bool },
    /// One caret at the end of every line the selection touches, and the
    /// selection gone: the way a column of carets is made out of a block of
    /// text that was selected with the mouse.
    SplitIntoLines { tab: TabId },
    /// Walk the trail of places you have been working: `back` towards where
    /// you came from, forward again otherwise. `across_files` steps past the
    /// places in the file you are already in — what the mouse's side buttons
    /// do with a modifier. `edits` steps past the places you only read.
    Navigate {
        back: bool,
        across_files: bool,
        edits: bool,
    },
    SelectAll { tab: TabId },
    /// Select the lines the selection touches, terminator included. With a
    /// character index, the line holding it — added to the carets already
    /// there when `add`, replacing them otherwise.
    SelectLine { tab: TabId, pos: Option<usize>, add: bool },
    /// Select the word each caret sits in, or the one holding a character
    /// index — what a double click means. `add` as above.
    SelectWord { tab: TabId, pos: Option<usize>, add: bool },
    /// Select somewhere else the same text appears: the next one, all of them,
    /// or the one after the last found. What is searched for is what the
    /// primary caret has selected — the word it sits in when nothing is.
    SelectOccurrence { tab: TabId, mode: Occurrence },
    /// Hide the block at a place in the text, show it again, or swap the two.
    /// `at` is the character that was pointed at — a click on the gutter's
    /// arrow — and every caret's line when nothing was pointed at, because a
    /// view holds carets and a command acts on all of them.
    Fold { tab: TabId, at: Option<usize>, how: FoldOp },
    /// Select what is not selected.
    InvertSelection { tab: TabId },
    /// Show everything this view is hiding. Costs nothing: it is a list being
    /// emptied, not a document being read.
    UnfoldAll { tab: TabId },
    /// Fold every block so many deep, the outermost being the first.
    FoldLevel { tab: TabId, level: usize },
    LevelFound { tab: TabId, version: u64, level: usize, blocks: Vec<(usize, usize)> },
    /// Put the caret on the next problem the server reported in this view's
    /// document — the previous one when `back` — wrapping at the end of the
    /// file so the counts on the status line can be clicked round and round.
    /// `severity` narrows it to the one those counts are each about; `None`
    /// takes whatever comes next.
    NextDiagnostic { tab: TabId, severity: Option<Severity>, back: bool },
    ShowProblems,
    /// Have a view's server look through its whole project for problems, or
    /// stop it where it is at it.
    CheckProject { view: TabId },
    /// How that stands.
    ProjectChecked { by: crate::workers::lsp::Key, checking: crate::workers::lsp::Checking },
    /// The same walk over the prose checker's misspellings.
    NextMisspelling { tab: TabId, back: bool },
    /// Open the file that goes with this view's: header and source, a test
    /// and what it tests.
    SwitchCompanion(TabId),
    /// Read this view's file again in an encoding, or save it in one.
    /// `confirmed` once the loss of unsaved work has been agreed to.
    SetEncoding { view: TabId, encoding: crate::state::encoding::Enc, reopen: bool, confirmed: bool },
    /// Put back what git has staged, where this view's carets are.
    /// `at` is a place pointed at; without one it is every caret's.
    RevertHunk { view: TabId, at: Option<(usize, usize)> },
    /// Stage them instead.
    StageHunk { view: TabId, at: Option<(usize, usize)> },
    HunksStaged { doc: DocId, count: usize },
    /// The lines of a buffer that are not as git has them, and what git has.
    GitCompared { doc: DocId, path: PathBuf, version: u64, base: Option<std::sync::Arc<str>>, changed: Vec<crate::state::diff::Changed> },
    /// What differs from git's copy, for the buffer at `version`.
    BaseHunks { view: TabId, at: Option<(usize, usize)>, version: u64, hunks: Result<Vec<crate::state::diff::Hunk>, String> },
    /// Grow each selection in this view to the next unit that holds it.
    ExpandSelection(TabId),
    /// Undo the last of those, if nothing else has moved the carets since.
    ShrinkSelection(TabId),
    /// Open Go To Anything with this typed into it.
    OpenAnything(String),
    /// Go to a file — the one in front of you when `None` — and where in it.
    GoAnywhere { path: Option<PathBuf>, rest: crate::state::anything::Rest },
    /// A tab listing this view's file's symbols, following its caret.
    ShowOutline(TabId),
    /// The tab of everything the status line has said.
    ShowLog,
    /// Show what the disk holds against this open file's buffer.
    DiffWithDisk(PathBuf),
    /// That patch, disk first, or why there is none.
    DiskDiffed { path: PathBuf, patch: Result<String, String> },
    /// Which companion is on disk, if any.
    CompanionFound { from: PathBuf, found: Option<PathBuf> },
    Undo { tab: TabId },
    Redo { tab: TabId },
    /// Ask the language server about a position: hover text, or where a
    /// definition lives. `at` is the character that was pointed at, and the
    /// caret when nothing was.
    /// `auto` marks a question nobody asked out loud — the pointer paused on a
    /// word — whose answer appears without taking the keyboard and goes away
    /// on its own.
    LspQuery { view: TabId, kind: Ask, at: Option<usize>, auto: bool },
    /// What laying a whole document out came to, from the formatter the
    /// project itself uses: *edits*, computed on the worker against the text it
    /// was given. The save that may be waiting behind it happens whichever way
    /// it went.
    LaidOut { request: u64, laid: crate::workers::format::Laid },
    /// Lay this view's document out now, because somebody asked by name. The
    /// formatter the project uses if one matches the file, the language server
    /// if not.
    LayOut { view: TabId },
    /// Walk the list of completions, wrapping. Nothing to do when there is no
    /// list, which is what leaves the arrow keys to the carets.
    MoveCompletion { by: isize },
    /// Type the completion in force at every caret. `index` is the row that
    /// was clicked; from the keyboard it is `None`, which means the one the
    /// list is on.
    AcceptCompletion { index: Option<usize> },
    /// Take the list down without typing anything — Escape, a click in the
    /// text, a caret that walked out of the word it was filtering.
    CloseCompletion,
    /// Find out what the row under the pick is, `index` counting the rows as
    /// the server sent them.
    DescribeCompletion { view: TabId, index: usize },
    /// Take down the popup on top — what Escape means while one is up.
    ClosePopup,
    CloseAllPopups,
    /// Take down what a view opened, and everything opened from that: a click
    /// back in the text is a click outside the answer it was given.
    ClosePopupsOf { view: TabId },
    /// Say what is wrong with a line: the pointer rests on its mark in the gutter.
    ShowLineProblems { view: TabId, line: usize },
    /// Keep a popup the pointer opened: clicking in one means it is being
    /// read, not passed over.
    PinPopup { view: TabId },
    /// Show the next overload of what a popup is about, or the one before.
    TurnOverload { view: TabId, back: bool },
    /// What a popup was dragged to: the width it now is, and the tallest one
    /// may be. `above` is which side of its word it is on, which it keeps.
    ResizePopup { view: TabId, w: Option<f32>, h: Option<f32>, above: bool },
    /// Install the language server this view's file is missing, or list the
    /// ones there are where none is.
    OfferInstall { view: TabId },
    /// Pick which of the servers an install offer lists Install will run.
    PickServer { view: TabId, index: usize },
    /// Restart, stop or read the log of the language server this view's file
    /// talks to.
    LspServer { view: TabId, op: ServerOp },
    /// A server's recent log, by the name it is started under, asked for
    /// by `ServerOp::Log`; `None` when it has not run in that project.
    LspLog { by: Key, server: String, log: Option<String> },
    /// A server asks for something it wrote to be given a name.
    LspRenameAt { path: PathBuf, line: usize, character: usize },
    /// A server asking the user something (`window/showMessageRequest`), with
    /// the answers it offers in its order. `id` is the protocol's, handed back.
    LspQuestion { asked: ServerQuestion, message: String, choices: Vec<String> },
    /// The user's answer to one, by title; `None` dismissed it.
    LspAnswer { asked: ServerQuestion, choice: Option<String> },
    /// A server's process has gone, by pid: what it asked the user is moot.
    LspProcessEnded(u32),
    /// Fetch the current Sublime syntax definitions into the user's folder and
    /// reload the colourer with them. Reports into a tab of its own.
    UpdateSyntaxes,
    /// Download LanguageTool and the Java it runs on, or delete them.
    InstallLanguageTool,
    UninstallLanguageTool,
    /// Whether text to check found no LanguageTool installed.
    LanguageToolMissing(bool),
    /// Run what the shelf on this view is offering — the install whose plan is
    /// on the screen above it, the fetch it is reporting. What runs is what the
    /// shelf holds, so it is what was read first.
    RunShelf { view: TabId },
    /// What is typed in the shelf's field. The field is the one place the
    /// query lives, so this is what changes it — nothing runs until the shelf
    /// is asked to (`RunShelf`), which is what Enter and the Search button do.
    SetShelfQuery { view: TabId, text: String },
    /// What is typed in the second box, on the one row that has two: what each
    /// match becomes when Replace All is pressed. Nothing is rewritten until
    /// it is.
    SetShelfReplacement { view: TabId, text: String },
    /// Which files a search in files looks in, as typed in its third box.
    SetShelfInclude { view: TabId, text: String },
    /// How many lines are shown around a match in a search in files; `None`
    /// follows the settings.
    SetShelfContext { view: TabId, lines: Option<usize> },
    /// How that field's words are matched: plainly, as a regex, or fuzzily.
    SetShelfMode { view: TabId, mode: shelf::Match },
    /// Whether the capitals in the field have to be the capitals in the path.
    ToggleShelfCase { view: TabId },
    /// The field has the keyboard now, so it stops asking for it — otherwise
    /// it would take back every click that lands anywhere else in the window.
    ShelfFieldFocused { view: TabId },
    /// Call off the walk the shelf is waiting on. What it found stays: it is a
    /// true answer to the question, just not the whole of it.
    StopShelf { view: TabId },
    /// Put the shelf away. The job behind it, if there is one, carries on: this
    /// is about the row of controls, not about the work.
    DismissShelf { view: TabId },
    /// A line the installer printed, and how it ended.
    InstallOutput { job: Job, line: String },
    /// `stopped` is the user having called it off, which is not `ok` either.
    InstallFinished { job: Job, ok: bool, stopped: bool, detail: String },
    /// How many whole rows of text the view can show, and the furthest line it
    /// may scroll to, reported by the editor when either changes. Together
    /// they are what "the last line at the bottom" means, and nothing outside
    /// the widget knows them: the height says how many rows fit, and the width
    /// says how many rows the wrapped end of the file takes.
    ViewportRows { tab: TabId, rows: usize, tail: f64, cols: usize },
    /// The lines the editor is about to draw — text rows and minimap rows
    /// together, end exclusive. Colouring is worth what is on screen, so this
    /// is what says what that is; the state layer answers it only when the
    /// colours in hand do not already cover it. `reach` is how many
    /// characters into a line the furthest of them goes.
    HighlightWindow { tab: TabId, lines: super::highlights::Lines },
    Scroll { tab: TabId, dx: f32, dy: f32 },
    /// Scroll the line the view follows into the middle of it, moving no caret.
    CenterCaret { tab: TabId },
    /// Put the view here. `follow` says whose idea it was: the editor
    /// following its caret keeps the view following it, and a scroll the user
    /// asked for — the rail, the wheel's glide — stops it, which is the only
    /// thing that may leave a caret off screen.
    ScrollTo { tab: TabId, y: f64, x: f32, follow: bool },
    /// The caret is on screen again in a view that had been scrolled away from
    /// it, so that view follows it from here on. Only the frame that lays the
    /// text out knows this, which is why it is an action and not a rule in
    /// `apply`. `y`/`x` are the scroll it was worked out from: a scroll that
    /// has moved since means the answer is about a screen that no longer
    /// exists, and it is dropped rather than fighting whatever moved it.
    FollowCaret { tab: TabId, y: f64, x: f32 },
    GotoLine { tab: TabId, line: usize },
    /// Go to a symbol picked out of the list of what a file declares, and mark
    /// the name it lands on so the answer is visible once the list has gone.
    /// The protocol's coordinates, resolved against the document once it is
    /// open — the file may not have been.
    GotoSymbol {
        path: PathBuf,
        line: usize,
        character: usize,
        end_line: usize,
        end_character: usize,
        /// The server that named the place, where one did — see
        /// [`Action::RevealLocation`], which this resolves to.
        from: Option<PathBuf>,
    },
    /// Take that mark off again. What Escape means once nothing else wants it.
    ClearSymbolMark,

    // ---- file tree -------------------------------------------------------
    /// Open or shut a folder. `root` is the row it was asked of — the sidebar
    /// can show one folder under two roots, and opening the row you clicked is
    /// not a statement about the other one. `None` from everything that names
    /// a path without having pointed at a row (a command, a menu, a locate),
    /// which means the row nearest to it: see `FileTree::place`.
    ToggleDir { root: Option<PathBuf>, path: PathBuf },
    /// What a click in the tree means, modifiers included. `root` says which
    /// row was clicked, for the same reason as `ToggleDir`.
    SelectPath { root: Option<PathBuf>, path: PathBuf, mode: SelectMode },
    RefreshTree,
    /// Expand the tree down to a path, tint that row, and scroll it into view.
    /// The selection is left alone: locating a file says where it is, it does
    /// not say the user has stopped working on what they had picked.
    RevealInTree(PathBuf),
    /// Paste into this view, whatever the clipboard turns out to hold. Asked
    /// of the fs worker first, because a clipboard holding files says nothing
    /// to egui — it reads text and a file manager offers none — and pasting
    /// files into a document means typing out their paths.
    ///
    /// `indent` is what the text does when it lands: laid out for where it
    /// arrives, or put back exactly as it was copied. `None` is Ctrl+V, which
    /// follows `paste_indents`; `Some` is one of the two commands that say so
    /// themselves, whatever the preference is.
    ///
    /// It marks the view rather than carrying the answer along, because the
    /// clipboard is read by egui, a frame or more later, and what comes back
    /// is an ordinary paste event with nothing on it to say what asked for it.
    PasteInto(TabId, Option<bool>),
    /// The panel has done what the tree asked of it — scrolled to the row, or
    /// finished pointing at it — or there is no such row to do it to. Either
    /// way the request is no longer standing.
    TreeAskDone,
    /// Move the tree's keyboard cursor one row, and pick what it lands on.
    /// `extend` takes the run from the anchor instead, exactly as a shift-click
    /// does — the keyboard and the pointer are the same three gestures.
    TreeMove { back: bool, extend: bool },
    /// Right on a row: open a shut folder, step into an open one, and do
    /// nothing on a file.
    TreeExpand,
    /// Left on a row: shut an open folder, else go up to the folder holding it.
    TreeCollapse,
    /// Enter on the selection: files open, folders open and shut.
    TreeOpenSelection,
    /// Pick every row the tree is showing. Proportional to what is expanded,
    /// which is what the answer is proportional to.
    TreeSelectAll,
    /// Go to the next row whose name begins with what has just been typed at
    /// the sidebar. `restart` says the letters are a new word rather than one
    /// more letter of the last, which is what makes pressing the same key again
    /// step to the next match instead of finding the same row.
    TreeSeek { prefix: String, restart: bool },
    /// What was looked for through a text too big to do it in a frame.
    CaretsFound { view: TabId, version: u64, was: Vec<super::tab::Caret>, found: Result<super::file_search::Landing, String> },
    /// What the keyboard's modifiers are, as the frame loop read them. Applied
    /// once a pass, before anything is drawn, and only when they changed: a
    /// command that means a second thing while Shift is down — copy the whole
    /// path rather than the part below the folder — has to be able to ask, and
    /// `AppState` is mutated in one place, so it is asked as an action.
    SetModifiers(egui::Modifiers),
    /// Give the keyboard to one half of the window. What arrows and Enter mean
    /// depends on which half has it, so it is a thing the user can say.
    FocusPane(crate::state::window::Pane),
    /// Ask for a name, then create. The dialog runs off the UI thread.
    NewFileIn(PathBuf),
    NewFolderIn(PathBuf),
    RenamePath(PathBuf),
    /// Ask for a name, then copy the path beside itself.
    DuplicatePath(PathBuf),
    /// Ask for confirmation once, then move every one of them to the trash.
    DeletePaths(Vec<PathBuf>),
    /// The answer to that question: to the trash with them, without asking
    /// again.
    TrashPaths(Vec<PathBuf>),
    /// The worker's answer about the ones the trash would not take, with the
    /// first refusal's reason. They are still on disk: this asks the second
    /// question, the only one whose answer cannot be taken back.
    TrashUnavailable { paths: Vec<PathBuf>, reason: String },
    /// The answer to *that* question: off the disk, for good.
    DeletePathsPermanently(Vec<PathBuf>),
    /// What the worker actually deleted, whichever of the two ways it went.
    /// The tabs onto those files have nothing left to show: the ones with no
    /// unsaved work in them close, and the ones holding work stay, because a
    /// buffer is the last copy of it once the file is gone.
    PathsDeleted(Vec<PathBuf>),
    /// These were made here, by name or as copies.
    PathsCreated(Vec<PathBuf>),
    /// The answers to the naming questions above, once the user has replied.
    CreatePath { path: PathBuf, dir: bool },
    MovePath { from: PathBuf, to: PathBuf },
    CopyPathTo { from: PathBuf, to: PathBuf },
    /// A paste into a folder, as the desktop worker planned it: `items` land on
    /// free names, `conflicts` on names already taken. Unconfirmed, it asks
    /// first — a stray Ctrl+V into the tree drops files into somebody's
    /// project unseen. Confirmed, it runs, and asks about `conflicts` then.
    PastePaths {
        cut: bool,
        items: Vec<(PathBuf, PathBuf)>,
        conflicts: Vec<Landing>,
        confirmed: bool,
    },

    // ---- search ----------------------------------------------------------
    /// Open — or come back to — the tab that answers "what is in these files",
    /// scoped to the folders and files picked, or to every folder on show when
    /// none were. The question is the shelf above it, and the answer is the
    /// document under it, a block of lines per file.
    /// What a file is *called* is `FindFilesNamed`, which is a different
    /// question with a different answer and no replacement.
    StartSearch { scopes: Vec<PathBuf> },
    /// Open — or come back to — the tab that answers "which files are called
    /// something like this", scoped to a folder or to every folder on show. The
    /// question is the shelf above it; the answer is the document under it.
    FindFilesNamed { scopes: Vec<PathBuf> },
    /// Put the find-and-replace row over *this* view, or — when it is already
    /// there — put the caret back in its field. What is selected becomes the
    /// query, because the thing being looked for is nearly always the thing
    /// just pointed at.
    /// `pick` is off when the key was pressed in the row itself.
    FindInFile { view: TabId, pick: bool },
    /// The next match after the primary caret, or the one before it. With a
    /// row up it is that row's query; without one it is what is selected, and
    /// with nothing selected it is the word the caret is in — which is what
    /// makes "find what is under the cursor" cost nothing but the chord.
    FindStep { view: TabId, forward: bool },
    /// Replace the match the carets are sitting on and go to the next one.
    /// Nothing is rewritten when they are not on one: the first press of it is
    /// then the same as pressing Next, which is what every editor does and the
    /// only answer that cannot rewrite the wrong text.
    ReplaceNext { view: TabId },
    /// Whether a match has to be a whole word, on a row that searches text.
    ToggleWholeWord { view: TabId },
    /// Whether the query on such a row is a regex.
    ToggleRegex { view: TabId },
    /// One of the other boxes of such a row.
    ToggleChoice { view: TabId, choice: shelf::Choice },
    /// Whether a search in files shows the lines around a match.
    ToggleContext { view: TabId },
    /// Whether the search is of what is selected and nothing else.
    ToggleInSelection { view: TabId },
    /// Whether a replacement wears the capitals of the match it lands on.
    /// About the row on screen, whichever of the two searches it is asking.
    TogglePreserveCase { view: TabId },
    /// Walk the field back through the searches already made, or forward again
    /// towards what was being typed. `older` is Up, which is the one that
    /// starts the walk.
    ShelfHistory { view: TabId, older: bool },
    /// Begin a line in the field of this shelf that has the keyboard, and that it
    /// has been: where in the text it goes, only the widget knows.
    BreakShelfLine { view: TabId },
    ShelfLineBroken,
    /// Find every match in this document, on the find worker — what the bands,
    /// the minimap marks and the count are drawn from. Asked by the view that
    /// wants it, which is the one place that knows the answer on hand is no
    /// longer about the text on screen.
    FindMatches { view: TabId },
    /// Replace every match the row is about. Over a file it is done at once;
    /// over folders it is asked first, since it changes many files, and only
    /// for hits found for the question the row is asking now.
    ReplaceAll { view: TabId },
    /// The answer to that question: every match the tab of results shows is
    /// replaced in its file, which is left unsaved.
    ConfirmReplaceAll { view: TabId },
    /// Whether a walk that has found a great many matches goes on.
    ResumeSearch { view: TabId, go: bool },

    // ---- worker replies --------------------------------------------------
    /// Every match in one document, for one version of it and one question.
    /// Dropped when either has moved on.
    Matched { view: TabId, version: u64, matches: crate::state::tab::Matches },
    /// The first match from `from`, where the row's look started, for one
    /// version of the document and one question; `None` when there is none.
    Sought { view: TabId, version: u64, query: crate::state::needle::Query, from: usize, hit: Option<(usize, usize)> },
    DirListed { path: PathBuf, listing: DirListing },
    /// Every folder inside the user folder, itself included, and the files in
    /// them that the editor holds the contents of (`user::user_file`).
    UserFoldersFound { folders: Vec<PathBuf>, files: Vec<PathBuf>, links: std::collections::HashMap<PathBuf, PathBuf> },
    /// The fonts the settings name, read off the UI thread (`workers::fonts`).
    /// Carries what it is the answer *for*, so a reply about a name the user
    /// has since typed past is dropped rather than installed.
    FontRead { wanted: crate::workers::fonts::Wanted, faces: crate::workers::fonts::Faces },
    /// Every family installed, listed off the UI thread for the palette.
    FontsListed(Vec<String>),
    /// Which servers of a language are on this machine, for the list to pick from.
    ServersListed { language: crate::syntax::Language, here: std::collections::HashSet<String> },
    /// Use this server for a language, or not any more. One that is `missing` is
    /// then offered.
    PickLanguageServer { language: crate::syntax::Language, pick: crate::workers::lsp::Pick, missing: bool },
    /// Draw text with the font of this name from now on.
    SetFont(String),
    /// Wear this look from now on.
    SetAppearance(crate::user::settings::Appearance),
    /// What the titles of the windows say, as `window_title` says it.
    SetWindowTitle(String),
    /// The virtual desktop a window of ours is on (`workers::desktops`).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    WindowDesktop(crate::state::window::WindowId, crate::user::session::Desktop),
    /// The one the user is looking at.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    DesktopShown(Option<crate::user::session::Desktop>),
    /// The desktop is in its light mode, or not, or has nothing to say.
    SystemAppearance(Option<bool>),
    /// A font for characters nothing installed could draw, found by
    /// `workers::glyphs`. Kept for the process, in the order found.
    GlyphFont(egui::epaint::text::FontInsert),
    /// The text is a `Rope` and not a `String` on purpose: building one is
    /// O(n) — a tenth of a second for a fifty megabyte file — and the UI
    /// thread is the one place that must never pay it. The worker reads the
    /// file straight into the rope, and this hands it over as a move. The
    /// write path has always worked this way round (`FsRequest::WriteFile`).
    FileLoaded { path: PathBuf, text: ropey::Rope, disk: Option<u64> },
    /// A read that never produced a document. It carries the path because the
    /// claim taken on that path has to be given back — a file nobody managed
    /// to open must not stay held by the window that failed to.
    FileFailed { path: PathBuf, error: String },
    /// A read that came back with a binary — an image, an archive, an
    /// executable. There is no document in it, so it is handed to the desktop
    /// and the claim on the path is given back, exactly as for a read that
    /// failed: this editor never held it.
    FileIsBinary { path: PathBuf },
    /// The picture a file holds. One nobody is waiting for is what an open one
    /// has become.
    PictureRead { path: PathBuf, picture: Box<crate::workers::pictures::Picture> },
    /// A file re-read from disk for a document that is already open.
    /// `compared` is how it differs from the text the document held when it was asked for.
    FileReloaded { path: PathBuf, text: ropey::Rope, disk: Option<u64>, compared: Option<crate::state::document::Compared> },
    /// What a file holds, for a buffer that has never agreed with it: a
    /// document put back from the session with unsaved work in it. Nothing is
    /// read into the buffer — this is only what makes "has it changed since?"
    /// answerable at all.
    FileMark { path: PathBuf, mark: u64 },
    /// One of the editor's own files has been written, and this is the mark of
    /// what was written. What the watcher is about to report is *this*, and
    /// recognising it by its contents is what keeps a preference the user just
    /// changed from being read straight back off disk over the top of itself.
    UserFileWritten { path: PathBuf, mark: u64 },
    /// The application's icon, drawn on a plate of this colour (`sync_icon`).
    IconDrawn { plate: egui::Color32, icon: std::sync::Arc<egui::IconData> },
    /// One of the user's files, read off the UI thread (`reload_user_file`);
    /// `None` when reading it failed outright.
    UserFileRead { kind: crate::user::UserFile, read: Option<Box<crate::user::Read>> },
    /// Every color scheme there is, listed off the UI thread for the switcher.
    SchemesListed(Vec<crate::user::color_scheme::Entry>),
    /// A color scheme, read off the UI thread (`AppState::sync_scheme`), and
    /// whether to say on the status line that it is in force.
    SchemeLoaded {
        /// The name asked for, which a scheme that could not be read does
        /// not answer to.
        asked: String,
        scheme: Box<crate::user::color_scheme::ColorScheme>,
        errors: Vec<String>,
        announce: bool,
    },
    /// The watcher missed something: the kernel's event queue overflowed, or a
    /// watch failed. What was missed is unknowable, so what is *on screen* is
    /// asked again — the folders the tree shows and the files that are open,
    /// which is the same bound everything else here works to. Neither costs
    /// anything when nothing changed: a listing is one call per visible folder,
    /// and a re-read that finds the same text is answered with silence.
    FsLostTrack,
    /// The file at this path is no longer what the buffer holding it last
    /// agreed with it on, and that buffer has been edited here — so this is a
    /// question, not a reload. Carries no text: what to do about it is the
    /// user's answer, and the file is read again when they give it.
    FileDiffers { path: PathBuf, disk: Option<u64> },
    /// A file open in a buffer was looked for and is not there. The buffer
    /// keeps its text and becomes unsaved work: it is the only copy left.
    FileGone { path: PathBuf },
    /// The blocks a fold command asked the colourer for, first and last line.
    BlocksFound { doc: DocId, version: u64, view: TabId, blocks: Vec<(usize, usize)> },
    /// Of the lines a save asked about, those that end in a string, or may.
    StringsFound { doc: DocId, version: u64, lines: Vec<usize> },
    /// What branch the repository holding `dir` is on — `None` when there is
    /// no repository above it. Answered by folder rather than by document,
    /// because the question is about where the file *is*: every open document
    /// in that folder gets the same answer, and one folder is one read.
    GitBranch { dir: PathBuf, branch: Option<String> },
    /// `save` is the number the write went out under.
    /// `made` when there was no file of that name: the folders made for it, the
    /// one it is in first.
    FileSaved { save: u64, path: PathBuf, disk: Option<u64>, made: Option<Vec<PathBuf>> },
    /// A write that did not land. Named, like a failed read, because things
    /// wait on a save by path — a tab closing after it, in particular, which
    /// must not close later on the back of some other successful write.
    /// `is_denied` when an administrator could write it.
    SaveFailed { save: u64, path: PathBuf, error: String, is_denied: bool },
    /// Write it with an administrator's rights, and close these once it is.
    SaveAsAdministrator { path: PathBuf, close: Vec<TabId> },
    /// There was nothing to choose a file or a folder with, and why.
    #[cfg(target_os = "linux")]
    NoFileDialog(String),
    /// What the `.editorconfig` files above a file say of it.
    ConfigRead { path: PathBuf, config: crate::user::editor_config::EditorConfig },
    /// What a file nobody named an encoding for turned out to be written in.
    /// Sent ahead of its text, and only when it is news: not UTF-8, or `None`
    /// for one that was something else and is UTF-8 now.
    EncodingFound { path: PathBuf, encoding: Option<crate::state::encoding::Enc> },
    /// The answer to asking the other windows for a file. `elsewhere` means
    /// one of them already holds it and has been told to show it — this window
    /// must not read it, because a second buffer onto one file is two ideas of
    /// what the file says and one of them would win the next save.
    PathClaimed { path: PathBuf, elsewhere: bool },
    /// The same for a path somebody asked to open, with what the disk says it
    /// is: a folder, or a file by the one name it is known by here.
    PathFound { asked: PathBuf, path: PathBuf, folder: bool, elsewhere: bool },
    FsChanged(Vec<(PathBuf, crate::workers::lsp::Touch)>),
    /// Files that hold the query, with their lines, in walk order.
    SearchResults { generation: u64, files: Vec<crate::state::found::FileHits>, left_out: crate::state::found::LeftOut, done: bool },
    /// The walk has found this many matches and waits to be told whether to
    /// go on.
    SearchPaused { generation: u64, matches: usize },
    /// Paths whose name matched, relative to the folder walked, in walk order.
    /// `generation` is which run they belong to: an answer to a question that
    /// has been retyped is dropped rather than appended under the new one.
    FilesNamed { generation: u64, paths: Vec<String>, done: bool },
    /// Colours for a window of lines, and the name of the Sublime syntax they
    /// came out of — `None` for a composed document, which is several.
    ///
    /// `rules` rides along for the same reason the name does: what a language
    /// calls a comment and how it indents comes out of the `.tmPreferences`
    /// filed under the scope the colourer just resolved, so the worker is the
    /// only thing that can answer it — and an edit has to have the answer
    /// already, not ask for it. `None` for a composed document.
    Highlights {
        doc: DocId,
        version: u64,
        syntax: Option<std::sync::Arc<str>>,
        rules: Option<std::sync::Arc<crate::syntax::SyntaxRules>>,
        map: HighlightMap,
        /// `false` for what the window has come to while the colourer reads
        /// a long line on: the request is still in flight.
        done: bool,
    },
    /// The syntax a document is read through and what it says about comments,
    /// ahead of its colours: for a request whose colours are already drawn
    /// (`HighlightRequest::drawn`), whose walk waits for an idle thread.
    SyntaxNamed {
        doc: DocId,
        syntax: std::sync::Arc<str>,
        rules: std::sync::Arc<crate::syntax::SyntaxRules>,
        /// Whether the walk follows with `Action::Highlights`. It does not when
        /// it would add nothing to the colours drawn — no prose looked for in
        /// this syntax, no swatches — and then this is the whole answer.
        walking: bool,
    },
    /// Put a sidebar root at another place in the list: what dragging one up
    /// or down the tree means. Nothing is listed again — the roots are a list
    /// of paths and this reorders it.
    MoveRoot { path: std::path::PathBuf, to: usize },
    /// What this file indents with, from here on. The file's own answer, like
    /// its terminators — not a preference, which is what a *new* file starts
    /// as.
    SetIndentTabs { view: TabId, tabs: bool },
    /// How wide a tab stop is: in the file of this view when that says so
    /// itself, and else everywhere, as a preference written to its file.
    SetTabWidth { view: Option<TabId>, width: usize },
    /// Text went from a view to the clipboard, in these parts.
    Copied(crate::state::tab::Copied),
    /// Stop checking the prose in this view's file — or start again. Written
    /// to `language-tool.json`, so it outlives the tab.
    ToggleFileChecked { view: TabId },
    /// Select all there is in a box that is not a document.
    SelectField(egui::Id),
    /// See this much of the picture in a view.
    FramePicture { view: TabId, framing: crate::state::tab::Framing },
    /// The system's list of emoji, where it has one to show.
    ShowEmoji,
    /// What the system has replaced as it is typed, and by what.
    #[cfg(any(test, target_os = "macos"))]
    TextReplacements(Vec<(String, String)>),
    /// Follow what other programs write to this file, or stop.
    ToggleFollowFile(DocId),
    /// How much larger than usual the desktop has text drawn.
    #[cfg(any(test, not(target_os = "macos")))]
    SystemTextScale(f32),
    /// Stop checking every file of this view's *syntax* — or start again.
    /// Written to `language-tool.json` beside the file's own answer, and the
    /// coarser of the two: "not markdown" rather than "not this one".
    ToggleSyntaxChecked { view: TabId },
    /// Rewrite a document's line terminators, as one undoable change.
    SetLineEnding {
        view: TabId,
        ending: crate::state::document::LineEnding,
    },
    /// Ask the colourer what the caret is standing inside of. Answered by
    /// `ScopeAt`, and by a popup at that character.
    ShowScope { view: TabId, at: Option<usize> },
    /// Open the wheel on the colour of the innermost scope there, the caret's
    /// when `at` is `None`.
    PickScopeColor { view: TabId, at: Option<usize> },
    /// Open the scheme's overrides file, creating it if there is none.
    CustomizeColorScheme,
    /// A fresh uuid at every caret of this view.
    InsertUuid(TabId),
    /// What the colourer says the caret is standing inside of: the scope stack
    /// a `.sublime-syntax` built at that character, outermost first.
    ScopeAt {
        doc: DocId,
        version: u64,
        view: TabId,
        at: usize,
        syntax: Option<std::sync::Arc<str>>,
        scopes: Vec<String>,
        ask: ScopeAsk,
    },
    /// What a server thinks is wrong with a file, and which version of it that
    /// was about — `None` from a server that does not say. Versioned like
    /// everything else derived: an opinion about text that has been typed over
    /// since must not replace one about the text that is there.
    /// By the server that has the file, or it is dropped.
    Diagnostics { by: crate::workers::lsp::Key, path: PathBuf, version: Option<u64>, said: Channel, items: Vec<Diagnostic> },

    // ---- spelling and grammar --------------------------------------------
    /// What the prose checker made of the window it was given. Versioned like
    /// every other derived thing: an answer about text that has since been
    /// typed over is dropped, never drawn.
    Corrections { doc: DocId, version: u64, items: Vec<Correction> },
    /// Show what the checker said about the mark at this character: the whole
    /// complaint, and the three or four things that can be done about it.
    /// `pointer` is where the mouse was, so the box can put its first
    /// suggestion under it.
    ///
    /// It is always asked for — a click on the mark, a chord, the menu — and
    /// so it stays until it is answered or dismissed. Nothing opens one by
    /// accident, so nothing has to take one away on its own.
    ShowReport {
        view: TabId,
        at: usize,
        pointer: Option<(f32, f32)>,
    },
    /// Put it away.
    CloseReport,
    /// Open the colour wheel on the value at `at` — a hex code, an `rgb(…)`, a
    /// keyword. Nothing happens where there is no colour, or where the
    /// notation is one that cannot be written back (a relative colour).
    PickColor {
        view: TabId,
        at: usize,
        pointer: Option<(f32, f32)>,
    },
    /// The wheel moved: write this colour where the picker is pointing, in the
    /// notation that was there. Live, so the value is seen in its place while
    /// it is chosen, and one undo for the whole drag.
    ColorPicked { rgba: [u8; 4] },
    /// Put the wheel away.
    ClosePicker,
    /// Turn the prose checker on or off. Writes `language-tool.json`, because a
    /// checker switched off in the middle of something has to still be off
    /// tomorrow.
    ToggleLanguageTool,
    /// Replace what a correction points at with one of the things the server
    /// suggested, by rank. Not always a word: "remove the duplicate space"
    /// arrives as a replacement of two spaces by one.
    ApplyCorrection { view: TabId, at: usize, index: usize },
    /// Never complain about this word again — the one the correction is about.
    IgnoreWord { view: TabId, at: usize },
    /// Never run this rule again, whatever it is about.
    IgnoreRule { view: TabId, at: usize },
    /// Stop checking this kind of text — the scope the correction was found
    /// in, added to `skip_scopes`.
    SkipScope { view: TabId, at: usize },
    /// The same, for a term the user picked out of the stack by name in the
    /// report's "Disable Scope" menu. No `Command` for it, for the reason
    /// `ApplyCorrection` has none: the term is not a name anybody could bind a
    /// key to — it is one row of a list built from the text under the pointer,
    /// and it exists only while that list is on screen.
    SkipScopeTerm { term: String },
    // ---- git ---------------------------------------------------------------
    /// A context menu came up, on this.
    MenuOpened { target: crate::keymap::command::Target, is_about_git: bool },
    /// A row of it is drawn that turns on what git says of the files.
    MenuAsksGit,
    /// The repositories of what a menu was opened on, and how it stands in them.
    MenuRepos { request: u64, repos: Vec<crate::git::Repo> },
    MenuStanding { request: u64, standing: crate::git::Standing },
    /// Compare these two, asking for whichever is missing.
    CompareWith(Vec<PathBuf>),
    /// Do something to the repositories the selection touches. `confirmed`
    /// marks the second arrival of one that asks first — the dialog's button
    /// carries it, so the question is asked once and not again by the answer.
    ///
    /// The paths are what was pointed at, unresolved: one action covers a tab,
    /// a row, and a run of rows in three repositories, because
    /// [`crate::git::repos`] is what turns them into repositories and it does
    /// it in one place.
    GitRun {
        op: crate::git::Op,
        paths: Vec<PathBuf>,
        confirmed: bool,
    },
    /// The same, once a thread that may look at the disk has said which
    /// repositories they are in.
    GitRunIn {
        op: crate::git::Op,
        paths: Vec<PathBuf>,
        repos: Vec<crate::git::Repo>,
        confirmed: bool,
        /// The message buffer it came out of, for a commit.
        from: Option<crate::state::document::DocId>,
        window: crate::state::window::WindowId,
    },
    /// Something a run printed, as it printed it. Chunks rather than lines: a
    /// patch is fifteen thousand lines and one message each would be fifteen
    /// thousand messages.
    GitOutput { req: u64, chunk: String },
    /// How it ended. The text is already in — this only says whether what
    /// arrived is an answer, a failure, or as far as it got before the user
    /// stopped it.
    GitFinished {
        req: u64,
        outcome: crate::git::Outcome,
    },
    /// Stop what git is doing for this window. A `pull` against a host that is
    /// not answering is otherwise the editor's business for as long as TCP
    /// feels like it, and there was no way to say so.
    CancelGit,
    /// The branches a repository has, for the list the user picks from. The
    /// operation waiting on the pick is filed under the same request id.
    GitBranchesListed {
        req: u64,
        branches: Vec<String>,
        ok: bool,
        detail: String,
    },
    /// The project a file is in, or none: what `FsHandle::find_project` found.
    /// With the servers beside its main one it is set up for, and the folders it
    /// was looked for in.
    ProjectFound { path: PathBuf, language: Language, root: Root, set_up: Vec<&'static str>, inside: Vec<PathBuf> },
    /// What a server is doing.
    LspStatusChanged { by: Key, status: LspStatus },
    /// A server nobody was using has been let go of: nothing runs there now.
    LspRetired(Key),
    /// What a server can be asked unasked, from what it said it can do: read to
    /// decide whether a keystroke, a save or a rest is worth a round trip.
    LspAble { by: Key, able: std::sync::Arc<crate::workers::lsp::Abilities> },
    /// A server died with documents announced to it — tsserver runs out of
    /// heap on a big enough project and node aborts. Nothing on our side
    /// noticed before: the documents stayed marked as announced, so every
    /// later `didChange` was dropped for want of a server and the replacement,
    /// spawned by the next query, had never been told about a single file.
    ///
    /// So the crash is reported as what it is — the server knows about nothing
    /// now — and the documents that were on it are announced again, which is
    /// what starts the replacement. `reopen` is false when it has been dying
    /// faster than it can start (see `MAX_CRASHES`): re-announcing then is a
    /// respawn loop, and the file is left for the next query to announce.
    /// An announcement no server was there to take.
    LspNotOpened { by: Key, path: PathBuf },
    /// Something a server wants the user to know.
    LspSaid { by: crate::workers::lsp::Key, text: String },
    /// The user is back from another program.
    Returned,
    LspServerLost { by: Key, reopen: bool },
    /// A language server answered a query. The request id is what says which
    /// document and which version it was about — an answer whose document has
    /// moved on since is dropped, never shown.
    LspReply { request: u64, reply: LspReply },
    /// Rename what the caret is on, once there is a name to rename it to.
    ///
    /// Two steps rather than one because the server is asked twice: first what
    /// there is to rename here, which is what the field opens on, and then to
    /// do it. This is the second, and it is an `Action` of its own because
    /// what fills the gap between them is the user typing into the palette.
    LspRenameTo { view: TabId, at: usize, name: String },
    /// Run one of the code actions the server offered: `answer` is the request
    /// its list came back on and `index` is the row. Neither is a description
    /// of what it does — see [`crate::workers::lsp::LspMessage::Invoke`] for
    /// why an offer is given back rather than understood.
    LspInvoke { view: TabId, answer: u64, index: usize },
    /// Changes a server has asked to be made: what a rename answers, what a
    /// code action carrying an edit comes to, and what a server that ran a
    /// command of its own sends back afterwards.
    ///
    /// The last of those is why this is an `Action` rather than a reply to a
    /// question: it arrives unasked, at whatever moment the server finished.
    LspApplyEdit { asked: crate::workers::lsp::ServerQuestion, fixes: Vec<crate::workers::lsp::Fix> },
    /// Make the changes a file having moved asks for, worked out at
    /// `asked` and held while the user was asked.
    FollowMove { fixes: Vec<crate::workers::lsp::Fix>, asked: std::time::SystemTime },
    /// What a server would draw between and over the names may have changed
    /// everywhere: every view of a file of this project asks again.
    LspDecorationsStale,
    /// Ask for what a server would draw on the lines a view has on screen, or
    /// for what it says of the whole file.
    LspDecorate { view: TabId, kind: Ask, lines: (usize, usize) },
    Error(String),
}
