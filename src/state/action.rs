//! The single vocabulary of change.
//!
//! UI code returns these; workers send these. Nothing anywhere mutates
//! `AppState` directly — `AppState::apply` is the only mutation point in the
//! program, so when something is wrong there is exactly one place to look.

use std::path::PathBuf;

use crate::panels::PanelId;
use crate::state::document::{DocId, Diagnostic};
use crate::state::filetree::{DirListing, SearchHit};
use crate::state::tab::{EditOp, Motion, TabId};
use crate::syntax::{HighlightMap, Language};
use crate::workers::lsp::LspStatus;

#[derive(Copy, Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
}

/// A clipboard operation to ask the backend for.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum ClipOp {
    Cut,
    Copy,
    Paste,
}

pub enum Action {
    // ---- shell -----------------------------------------------------------
    ToggleSidebar,
    /// Show or hide the minimap strip in every editor tab.
    ToggleMinimap,
    /// Show or hide the band marking the line the caret is on.
    ToggleCurrentLine,
    SetSidebarSide(Side),
    SetSidebarWidth(f32),
    ActivatePanel(PanelId),
    /// Editor text size, in points.
    SetFontSize(f32),
    AdjustFontSize(f32),
    /// Whole-UI zoom factor: chrome, spacing and editor text together.
    SetZoom(f32),
    AdjustZoom(f32),
    /// Soft-wrap long lines in every editor tab, instead of scrolling sideways.
    ToggleWordWrap,
    /// Re-read settings, keymap, mousemap and menus from the user folder.
    ReloadSettings,
    /// Open a file from the user folder as a tab, creating the folder from the
    /// templates first if it is not there yet. Carries the file name.
    OpenUserFile(&'static str),
    /// Show the user folder in the file tree, creating it if needed.
    OpenUserFolder,
    /// Add a folder to the tree beside the workspace root.
    AddTreeRoot(PathBuf),
    /// Put back what `session.json` remembered. Boxed: it is the one large
    /// action, and every other variant would pay for its size.
    RestoreSession(Box<crate::user::session::Session>),
    Status(String),
    Quit,

    /// Ask the backend for a clipboard event. The editor already handles
    /// `Event::Cut`/`Copy`/`Paste`, so a menu entry routes through the same
    /// path a keystroke does instead of growing a second one.
    Clipboard(ClipOp),
    /// Put text on the clipboard directly (a path, a name).
    CopyText(String),
    /// Cut/copy/paste *files*, through the desktop's own clipboard so the
    /// selection is shared with the file manager.
    FileClipboard { op: ClipOp, path: PathBuf },

    // ---- tabs ------------------------------------------------------------
    SelectTab(usize),
    CloseTab(usize),
    /// Close every tab but this one. `force` closes tabs with unsaved changes
    /// too; without it a modified tab stays open.
    CloseOtherTabs { keep: usize, force: bool },
    CloseAllTabs,
    /// Save one tab by index, not whichever happens to be active — a context
    /// menu acts on the thing that was right-clicked.
    SaveTab(usize),
    /// Save every tab that has a file and unsaved changes.
    SaveAllTabs,
    /// A second tab onto the same document, with the same cursor and scroll.
    CloneTab(usize),
    /// Reopen the most recently closed file.
    ReopenClosedTab,
    /// Re-read one tab's file from disk, discarding unsaved changes and keeping
    /// the cursor and scroll position.
    ReloadTab(usize),
    MoveTab { from: usize, to: usize },
    NewFile,
    OpenPath(PathBuf),
    /// Open a path (or nothing) in a second instance of the editor.
    OpenInNewWindow(Option<PathBuf>),
    /// Hand a path to the desktop: a file to its default application, a folder
    /// to a terminal opened there.
    OsOpen(PathBuf),
    /// Show a path in the desktop's file manager — the containing folder for a
    /// file, the folder itself for a folder.
    RevealInFileManager(PathBuf),
    /// Open (or focus) a file and put the caret at a location.
    RevealLocation { path: PathBuf, line: usize, col: usize },
    OpenFileDialog,
    OpenFolderDialog,
    SetWorkspace(PathBuf),
    Save,
    SaveAs,
    SetLanguage(Language),

    // ---- editor ----------------------------------------------------------
    Edit { tab: TabId, op: EditOp },
    MoveCursor { tab: TabId, motion: Motion, extend: bool },
    /// Place the caret at a character index (from a click or a jump),
    /// discarding any extra carets.
    PlaceCursor { tab: TabId, pos: usize, extend: bool },
    /// Stretch the primary caret's selection to a character index, leaving the
    /// other carets where they are — a shift-click, or a drag in progress.
    ExtendCursor { tab: TabId, pos: usize },
    /// Add a caret at a character index, or take away the one already there.
    AddCaret { tab: TabId, pos: usize },
    /// Add a caret one line above or below the outermost one, same column.
    AddCaretVertical { tab: TabId, down: bool },
    /// Back to a single caret.
    CollapseCarets { tab: TabId },
    SelectAll { tab: TabId },
    /// Select the lines the selection touches, terminator included. With a
    /// character index, the line holding it — added to the carets already
    /// there when `add`, replacing them otherwise.
    SelectLine { tab: TabId, pos: Option<usize>, add: bool },
    /// Select the word each caret sits in, or the one holding a character
    /// index — what a double click means. `add` as above.
    SelectWord { tab: TabId, pos: Option<usize>, add: bool },
    Undo { tab: TabId },
    Redo { tab: TabId },
    Scroll { tab: TabId, dx: f32, dy: f32 },
    ScrollTo { tab: TabId, y: f32, x: f32 },
    GotoLine { tab: TabId, line: usize },

    // ---- file tree -------------------------------------------------------
    ToggleDir(PathBuf),
    SelectPath(PathBuf),
    RefreshTree,
    /// Expand the tree down to a path and select it.
    RevealInTree(PathBuf),
    /// Ask for a name, then create. The dialog runs off the UI thread.
    NewFileIn(PathBuf),
    NewFolderIn(PathBuf),
    RenamePath(PathBuf),
    /// Ask for a name, then copy the path beside itself.
    DuplicatePath(PathBuf),
    /// Ask for confirmation, then delete.
    DeletePath(PathBuf),
    /// The answers to the four above, once the user has replied.
    CreatePath { path: PathBuf, dir: bool },
    MovePath { from: PathBuf, to: PathBuf },
    CopyPathTo { from: PathBuf, to: PathBuf },
    RemovePath(PathBuf),

    // ---- search ----------------------------------------------------------
    SetSearchQuery(String),
    SetSearchReplacement(String),
    ToggleSearchCase,
    /// Show the search panel, scoped to a folder (or the workspace), in either
    /// contents or file-name mode.
    StartSearch { scope: Option<PathBuf>, names: bool },
    RunSearch,
    /// Rewrite every match in the current scope, on the fs worker.
    ReplaceAll,

    // ---- worker replies --------------------------------------------------
    DirListed { path: PathBuf, listing: DirListing },
    FileLoaded { path: PathBuf, text: String },
    /// A file re-read from disk for a document that is already open.
    FileReloaded { path: PathBuf, text: String },
    FileSaved { path: PathBuf },
    FsChanged(Vec<PathBuf>),
    SearchResults { generation: u64, hits: Vec<SearchHit>, done: bool, truncated: bool },
    Highlights { doc: DocId, version: u64, map: HighlightMap },
    Diagnostics { path: PathBuf, items: Vec<Diagnostic> },
    LspStatusChanged { language: Language, status: LspStatus },
    Error(String),
}
