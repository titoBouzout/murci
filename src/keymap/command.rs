//! The command vocabulary a keymap can bind to.
//!
//! A command is a *name plus arguments* — the stable, serializable surface that
//! `keymap.json` talks to. `Action` is the internal one, and stays free to
//! carry things (`TabId`, `DocId`) that no config file could name. Resolving a
//! command reads state (which tab is active, what the current zoom is) and
//! produces at most one action.
//!
//! Adding a command: see "everything is a command" in `AGENTS.md`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::state::action::{Action, ClipOp, Side};
use crate::state::filetree::SelectMode;
use crate::state::groups::{self, GroupId};
use crate::state::shelf;
use crate::state::conflict::Keep;
use crate::state::document::Severity;
use crate::state::tab::{Case, EditOp, Motion, Occurrence, TabId, Transform, Transpose};
use crate::state::AppState;
use crate::syntax::Language;
use crate::user::menus::MenuId;
use crate::user::settings::{AutoEdits, CaretStyle, StatusItem, TreeOrder, TAB_WIDTHS};
use crate::workers::lsp::{Ask, ServerOp};

/// What is known of a box when its menu opens.
#[derive(Clone, PartialEq, Debug)]
pub struct Field {
    pub id: egui::Id,
    pub has_selection: bool,
    /// What a search is for: what is selected in it, or all of it.
    pub words: String,
}

/// What a command was invoked *on*. A keyboard chord has no target and acts on
/// whatever is active; a context menu entry acts on the row or tab that was
/// right-clicked, which is not necessarily the active one.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Target {
    #[default]
    None,
    Tab(usize),
    /// Several tabs, chosen together.
    Tabs(Vec<TabId>),
    /// What was pointed at in the file tree: the whole selection when the click
    /// landed inside it, and just the row otherwise — already collapsed, so a
    /// selected folder stands for everything under it. Commands that can only
    /// mean one thing (rename, duplicate) take the first.
    Paths(Vec<PathBuf>),
    /// One row of the file tree, as a row: the path and the root it hangs
    /// under. What a click on the tree resolves against — a folder promoted out
    /// of a root you are still showing is on screen twice, and picking one of
    /// them is not picking the other, so a path alone cannot say which was hit.
    Row(crate::state::filetree::Place),
    /// What the file tree has picked. Not a list of paths but a *reference* to
    /// the selection, because it is what the sidebar's map is dispatched with
    /// and the map does not know what is picked — a keystroke points at
    /// nothing, and in the sidebar "nothing in particular" means the rows that
    /// are. So `delete` bound in `keymap-tree.json` is the selection there,
    /// while the same command from the same name in `keymap.json` is still the
    /// file in front of you.
    Selection,
    /// Where a click landed: the view that was clicked, and the character
    /// under the pointer. Only the widget that laid the text out can work
    /// either out, so it resolves the command itself rather than dispatch
    /// doing it — and it carries the view because the thing clicked is not
    /// always the thing that had the keyboard a moment ago.
    Char { view: TabId, pos: usize },
    /// Words a widget offered, which are not in any document: a tooltip's
    /// whole caption, a complaint the prose checker made about a sentence.
    /// What the widget menu resolves against — the text *is* the target, and
    /// there is nothing behind it to look anything up in.
    Text(String),
    /// Something typed into that is not a document: a find row's box, the
    /// palette's, one on the settings page.
    Field(Field),
    /// The box a question is typed in has the keyboard.
    Question,
    /// One of the boxes beside it does: a key about the question means nothing there.
    Beside,
}

/// How far `move` walks a caret.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Step {
    Characters,
    Words,
    Lines,
    Pages,
}

/// Where `move_to` puts a caret.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Edge {
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
}

/// The tab widths there is a row for.
pub const OFFERED_WIDTHS: [usize; 4] = [2, 3, 4, 8];

#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    /// Bound to nothing on purpose: shadows an earlier binding on that chord.
    None,

    // ---- files and tabs --------------------------------------------------
    NewFile,
    OpenFile,
    OpenFolder,
    /// Add a folder to the sidebar without disturbing the ones already there —
    /// the picker behind the folder-list button.
    AddFolder,
    /// The folder list as a palette: every root this editor has ever been
    /// pointed at, picked by name. It used to be a menu hanging off a button
    /// in the sidebar; a list of names belongs in the thing that finds names.
    RecentFolders,
    /// Forget the folders in the list that are not there any more.
    ClearMissingFolders,
    /// Open `folders.json` itself: the list is a file, so editing it is
    /// editing a file, and there is nothing else to learn.
    EditFolders,
    /// Open the target in a second window. The file is not read again: a
    /// window is a shell, so what opens there is a clone of the one buffer,
    /// with its own carets and scroll.
    OpenInNewWindow,
    /// A second window with nothing in it.
    NewWindow,
    /// Close the window the command came from, and every tab in it.
    CloseWindow,
    /// The window the command came from, filling the screen — and back.
    ToggleFullscreen,
    /// Out of the way, and the other one: filling the work area, or back to the
    /// shape it had. The two buttons a title bar has beside the close cross,
    /// and — since there is no title bar — the two beside ours.
    MinimizeWindow,
    MaximizeWindow,
    Save,
    /// Write the file exactly as it is on the screen, with the formatter left
    /// out — the way past `format.on_save` for the one save where the
    /// formatter would be wrong: a file the project does not format, a
    /// half-written line, a server that lays it out badly. The same command
    /// with the setting off is simply Save.
    SaveNoFormat,
    SaveAs,
    SaveAll,
    CloseTab,
    /// Close the other tabs; `force` closes the modified ones too.
    CloseOtherTabs { force: bool },
    CloseAllTabs,
    /// Keep a tab from what closes many at once, or stop keeping it.
    ToggleTabPin,
    /// Reopen the file of the tab closed most recently.
    ReopenClosedTab,
    /// A second tab onto the same document.
    CloneTab,
    /// Move this tab into a window of its own, carets, scroll and selection
    /// intact — it is the same view, in a different shell. What dragging a tab
    /// off the bar and dropping it on the desktop means.
    TearOffTab,
    /// Put this tab wherever it was let go of: into the window the pointer is
    /// over, or into a window of its own when that is nowhere at all. What
    /// dragging a tab off the bar means, and the only thing that resolves it —
    /// it is a *drop*, so it has no meaning without a pointer, which is why it
    /// is not in the catalogue. `tear_off_tab` is the name to bind for the
    /// half of it a keyboard can ask for.
    DropTab,
    /// Re-read the file from disk, discarding unsaved changes.
    Reload,
    NextTab,
    PrevTab,
    /// Focus a tab by position, 1-based; negative counts from the end, so
    /// `-1` is the last tab.
    SelectTab(isize),
    /// Drag the active tab along the bar by that many places.
    MoveTab(isize),
    /// Split the page, with this tab in the new part, on that side. What letting
    /// go of a tab near a side of a page means.
    Split(groups::Edge),
    /// Move this tab to the split that many further on, round from the last.
    TabToSplit(isize),
    /// Work in the split that many further on.
    FocusSplit(isize),
    /// Slide the tab strip by that many narrowest tabs; negative is left.
    ScrollTabs(f32),
    Quit,
    /// Open the target: a file in a tab, a folder by expanding it.
    Open,
    /// Hand the target to the desktop: a file to its application, a folder to
    /// a terminal.
    OsOpen,
    /// The same, through the desktop's "open with" chooser, so the application
    /// is picked rather than assumed.
    OpenWith,
    /// Open the file's address in the browser.
    OpenInBrowser,
    /// Run one of the tools in `settings.json` on the target; with no name,
    /// pick one from the palette.
    RunTool { name: Option<String> },
    /// A unified diff of the two selected paths, in a tab. Two files, or two
    /// folders — `--no-index` walks a pair of directories and answers with one
    /// patch over everything under them, which is the same question asked of
    /// bigger things, so the entry is simply "Compare". Not a `git::Op` on the
    /// Git menu even though git runs it: it is about two paths, works on files
    /// no repository has heard of, and belongs where the two of them were
    /// picked.
    Compare,
    /// The same for one that is picked or open, asking for the other.
    CompareWith,
    /// Show the target in the desktop's file manager.
    Reveal,
    /// Show the target folder — or the folder a target file is in — in the
    /// sidebar, beside what is already there. Nearly [`Command::Promote`],
    /// and separate for the one difference: Promote is about *the row*, and
    /// says nothing where the row is already a root or is not a folder, while
    /// this one answers on a file by taking the folder it is in.
    AddFolderHere,
    /// Give the target folder a top-level row of its own in the sidebar.
    Promote,
    /// Take a root folder back out of the sidebar's top level.
    Unpromote,
    CopyPath,
    /// The target's path from the folder it is shown under, percent-encoded —
    /// with a `/` in front of it while Shift is held, which reads it from the
    /// root of the project rather than from where the paste lands.
    CopyRelativePath,
    CopyName,
    /// Expand the tree down to the target, select it and scroll to it.
    Locate,
    /// Select the target in the tree: replacing what was selected, adding or
    /// removing it, or taking the run back to where the last click landed.
    Select(SelectMode),
    /// Expand the target folder, or fold it back up.
    ToggleDir,

    // ---- the sidebar's keyboard ------------------------------------------
    //
    // These mean something only while the file tree has the keyboard, and they
    // say so by resolving to nothing when it does not — which is also what
    // leaves the key for whatever else wants it, since a chord with nothing to
    // do is not consumed. That is why a bare Down can move a row here and a
    // caret in the editor without either knowing about the other, and why they
    // are bound in a file of their own.
    /// Move the tree's cursor a row, picking what it lands on. `extend` takes
    /// the run from the anchor, as a shift-click does.
    TreeMove { back: bool, extend: bool },
    /// Open a shut folder, or step into an open one.
    TreeExpand,
    /// Shut an open folder, or go up to the folder holding it.
    TreeCollapse,
    /// Enter on the selection: files open, folders open and shut.
    TreeOpen,
    /// Pick every row the tree is showing.
    TreeSelectAll,
    /// Hand the keyboard to one half of the window.
    Focus(crate::state::window::Pane),
    NewFileHere,
    NewFolderHere,
    Rename,
    Duplicate,
    Delete,
    /// Cut/copy/paste files, through the desktop's clipboard.
    ClipboardFiles(ClipOp),
    SetLanguage(Language),
    /// Colour this file with a named `.sublime-syntax`; `None` puts it back to
    /// being worked out from the file name and the first line. The name is not
    /// checked here — the set that could check it lives on the highlight
    /// worker, and a name nothing answers to simply falls through to the
    /// guessing, which is also what happens to a definition the user has since
    /// taken out of their folder.
    SetSyntax(Option<String>),
    /// The same, for every file with this one's extension, remembered in
    /// `settings.json`.
    PinSyntax(Option<String>),
    /// Offer the definitions by name, for whichever of those two questions:
    /// the palette, listing syntaxes instead of commands. What the status
    /// bar's syntax button resolves to — the list is three hundred rows long
    /// and wants a query, which is a palette rather than a menu.
    SyntaxPalette,
    /// The same list, for the answer that outlives this tab: the one you want
    /// when you notice that *every* `.json` is being read wrong. Nothing to do
    /// when what is focused has no extension to pin a syntax to.
    PinSyntaxPalette,
    /// Turn one of the automatic edits — Return's indent, the dedent under the
    /// hand, the list marker carried down — on or off in one language.
    ///
    /// `syntax` is the language it is about, and `None` is the file in front of
    /// you, which is what the status bar's whitespace menu and the palette rows
    /// both mean. Naming one is for a binding that is about a language wherever
    /// you are: `{"command": "toggle_auto_edit", "syntax": "Markdown",
    /// "setting": "auto_indent"}`.
    ToggleAutoEdit { syntax: Option<String>, setting: String },
    /// Whether a save lays out files of one language; the language in front of
    /// you when none is named.
    ToggleSyntaxFormat { syntax: Option<String> },
    /// Whether files of one language wrap, where a view has not said; the
    /// language in front of you when none is named.
    ToggleSyntaxWrap { syntax: Option<String> },
    /// The same for the headers pinned over the text.
    ToggleSyntaxStickyHeaders { syntax: Option<String> },
    /// What files of one language indent with, when the file itself has said
    /// nothing: tabs, spaces, or no answer at all (`None`, which is the usual
    /// one — a language has an opinion about this only where the language has
    /// one). `syntax` is `None` for the file in front of you.
    SetSyntaxIndent { syntax: Option<String>, tabs: Option<bool> },
    /// How wide a tab is drawn in files of one language, `None` being the
    /// editor's own width. Unlike the above this answers whatever the file
    /// holds: it is about looking at the file, not about what goes into it.
    SetSyntaxTabWidth { syntax: Option<String>, width: Option<usize> },
    /// Rewrite this file's line terminators. What the status bar's line-ending
    /// menu resolves to, and one undoable change to the buffer like any other.
    SetLineEnding(crate::state::document::LineEnding),
    /// What this file indents with from here on, leaving the text as it is.
    SetIndent { tabs: bool },
    /// Rewrite every line's indentation to tabs, or to spaces.
    ConvertIndent { tabs: bool },
    /// How wide a tab stop is, everywhere.
    SetTabWidth(usize),

    // ---- shell -----------------------------------------------------------
    ToggleSidebar,
    ToggleMinimap,
    /// Draw the plain scrollbar beside the minimap as well, or leave the
    /// minimap on its own. Says nothing about a view with no minimap, which
    /// always has the bar.
    ToggleMinimapScrollbar,
    ToggleCurrentLine,
    /// Draw a dot where a space is and an arrow where a tab is, or stop.
    ToggleWhitespace,
    /// Rule a hairline down each level of indentation, or stop.
    ToggleIndentGuides,
    /// The lines that are not as git has them.
    ToggleChanges,
    ToggleInlayHints,
    ToggleSemanticColors,
    /// Show or hide the strip down the left edge of the editor.
    ToggleGutter,
    /// Show or hide the numbers in it, leaving the strip.
    ToggleLineNumbers,
    /// Whether there is a screenful of room to scroll into after the last
    /// line. The editor's, not a view's.
    ToggleScrollPastEnd,
    /// Slide into place on a notch of the wheel, or land there.
    ToggleSmoothScrolling,
    /// Keep the folders a sidebar row is inside pinned to the top of the tree
    /// as it scrolls, or let them go.
    ToggleTreeStickyParents,
    /// What the rows of the file tree are in order of.
    TreeOrder(TreeOrder),
    /// Folders before files in it, or among them.
    ToggleTreeFoldersFirst,
    /// The numbers in names in their order, or a digit at a time.
    ToggleTreeNumbers,
    /// Show one of the things on the status line, or leave it out.
    ToggleStatusItem(StatusItem),
    /// What shape the caret is: a line, a block, or a bar underneath.
    CaretStyle(CaretStyle),
    ToggleWordWrap,
    SidebarSide(Side),
    RefreshTree,
    /// Put the find-and-replace row over the view in front: the search that is
    /// about *this file*, where the answer is the text itself and not a list
    /// of places. [`Command::Find`] is the same question asked of a folder.
    FindInFile,
    /// The next match after the caret, and the one before it. With the row up
    /// they are its query; without it they are the word under the caret, which
    /// is what makes them worth a chord of their own.
    FindNext,
    FindPrevious,
    /// Replace the match the caret is on and go to the next. About the row on
    /// screen, since the replacement is the box on it.
    ReplaceNext,
    /// Whether a match has to be a whole word.
    ShelfWholeWord,
    /// Whether the query on a find row — in files or in this file — is a regex.
    ShelfRegex,
    /// Whether a search in files shows the lines around a match.
    ShelfContext,
    /// One of the other boxes of a find row.
    ShelfChoice(shelf::Choice),
    /// Whether the search in this file is of what is selected and nothing else.
    ShelfInSelection,
    /// Whether a replacement wears the capitals of what it replaces.
    ShelfPreserveCase,
    /// Walk the query box back through the searches already made, and forward
    /// again. About the row on screen, like everything else aimed at it.
    ShelfHistoryOlder,
    ShelfHistoryNewer,
    /// Begin a line in the field of a find row being typed in: Enter is the search.
    ShelfLineBreak,
    /// Open the tab that answers "what is in these files", scoped to the
    /// target folder. A tab and not a panel, for the reason find-files is one:
    /// the answer is a document, one hit a line, and the question is the row
    /// above it.
    Find,
    /// Open the tab that lists the files called something, scoped to the
    /// target folder. A tab and not a panel: the answer is a document, one
    /// path a line, and the question is the row above it.
    FindFilesNamed,
    /// How the find-files field matches what is in it. About the shelf on
    /// screen, so it means nothing when there is not one — like every other
    /// shelf command.
    ShelfMode(shelf::Match),
    /// Whether that field matches the capitals as written. About the shelf on
    /// screen, like the modes beside it.
    ShelfCase,
    /// Rewrite every match the shelf on screen would find. About that row, so
    /// it means nothing when there is not one.
    ReplaceAll,

    // ---- zoom ------------------------------------------------------------
    /// Whole-UI zoom: editor text, chrome, spacing, everything.
    AdjustZoom(f32),
    SetZoom(f32),
    /// Editor text only, in points, independent of the UI zoom.
    AdjustFontSize(f32),
    SetFontSize(f32),

    // ---- editor ----------------------------------------------------------
    Undo,
    Redo,
    SelectAll,
    ToggleComment,
    ToggleBlockComment,
    Indent,
    Outdent,
    /// Every caret a step along, selecting on the way when `extend`.
    Move { by: Step, forward: bool, extend: bool },
    /// Every caret to an edge of its line or of the document.
    MoveTo { to: Edge, extend: bool },
    /// Backspace and Delete: the character before or after every caret, or
    /// what it has selected.
    LeftDelete,
    RightDelete,
    /// A line break at every caret, indented as the line it leaves.
    Newline,
    Cut,
    Copy,
    /// Ctrl+V: whichever of the two below `paste_indents` says, so the
    /// keystroke is the one the user set and the other two are still there to
    /// be asked for by name.
    Paste,
    /// Paste, and lay the text out for where it lands: what the language's
    /// `preserveIndent` and `indentOnPaste` ask for. Separate from `Paste`
    /// because a paste that rewrote what it was given could not be undone by
    /// copying the text back out again.
    PasteAndIndent,
    /// Paste exactly what was copied, whatever the preference says — the other
    /// half of the pair, for when the preference is the laying-out one.
    PastePlain,
    /// Recase the selection, or the word under the caret.
    Recase(Case),
    /// Encode, decode or digest the selection — the word under the caret when
    /// there is none. Palette-only on purpose: a developer reaches for these
    /// by name, a few times a week, and a menu with sixteen of them in it is a
    /// menu nobody can find anything else in.
    Transform(Transform),
    /// Type a fresh random uuid (version 4) at every caret, a different one at
    /// each, over whatever is selected there.
    InsertUuid,
    /// Sort the selected lines and drop the repeats; the whole file when
    /// nothing is selected.
    SortLines,
    /// Swap the quotes on every line a caret touches: `"a"` becomes `'a'`,
    /// and again brings it back.
    SwapQuotes,
    /// Write the closing tag of whatever is still open at each caret.
    CloseTag,
    /// Copy the caret's line — or every line the selection touches — below.
    DuplicateLine,
    /// Delete those lines outright.
    DeleteLine,
    /// Swap them with the line above or below.
    MoveLines { down: bool },
    /// Swap the characters, words or lines either side of each caret; with a
    /// selection at every caret, rotate the selections instead.
    Transpose(Transpose),
    /// Pull the next line up onto each caret's, or join a selection's lines.
    JoinLines,
    /// Delete to the edge of the word beside each caret, either way.
    DeleteWord { forward: bool, part: bool },
    /// Delete to the start of each caret's line, or to its end.
    DeleteToLine { end: bool },
    /// Type a number at every caret, counting from `start` by `step` in caret
    /// order: 1, 2, 3 down a column.
    InsertNumbers { start: isize, step: isize },
    /// Wrap each selection, or each caret's line, in a tag, a caret on each
    /// name. The tag may carry attributes; only its name closes it.
    WrapInTag(String),
    /// Scroll the view by this many lines, leaving every caret where it is.
    ScrollLines(f32),
    /// Scroll the caret's line into the middle of the view.
    CenterCaret,
    /// Hide the block at each caret, show it again, or swap the two. Pointed
    /// at a character — the arrow in the gutter, a right click — the block at
    /// that line instead.
    Fold,
    Unfold,
    ToggleFold,
    /// The same with every block inside it: what Alt and a click on the arrow
    /// in the gutter does.
    ToggleFoldInside,
    /// Every block so many deep, wherever the caret is.
    FoldLevel(usize),
    /// Everything the view is hiding, back on screen.
    UnfoldAll,
    /// Go to the next thing the language server complained about — the one
    /// before it when `back` — wrapping at the end of the file. `severity`
    /// picks the errors, the warnings or the notices alone, which is what each
    /// count on the status line is about; `None` takes them all.
    NextDiagnostic { severity: Option<Severity>, back: bool },
    /// Show another way to call what the popup up is about.
    TurnOverload { back: bool },
    /// List what the servers complain about, in the files open and the rest.
    ShowProblems,
    /// Look for them in the whole project this file is in, or stop looking.
    CheckProject,
    /// Go to the next misspelling the prose checker marked, or the one before.
    NextMisspelling { back: bool },
    /// Whether this window folds at all — the arrows, the commands and the
    /// mark in the text. Off shows everything.
    ToggleFolding,
    /// Whether this view pins the lines heading the blocks its top is inside.
    ToggleStickyHeaders,
    /// Select the lines the selection touches, terminator included. Pointed at
    /// a character, the line that holds it — as another caret when `add`.
    SelectLine { add: bool },
    /// Select the word each caret sits in — or the one that was pointed at,
    /// as another caret when `add`.
    SelectWord { add: bool },
    /// Select the same text somewhere else, as another caret: the next
    /// occurrence, the previous, every one, or the one after the one just found.
    SelectOccurrence(Occurrence),
    /// Put the caret where it was pointed, dropping every other caret.
    PlaceCursor,
    /// Stretch the selection to where it was pointed, leaving other carets be.
    ExtendCursor,
    /// The same by whole lines: what `extend_cursor` means over the line
    /// numbers, where there is no column to point at.
    ExtendCursorLines,
    /// Another caret where it was pointed, or one fewer when one is already
    /// there. This is what a modified click is for.
    AddCaret,
    /// Another caret a line above or below the outermost one.
    AddCaretVertical { down: bool },
    /// Back to a single caret.
    CollapseCarets,
    /// The context menu of what the keyboard is in: the text at the caret, or
    /// the row the tree is on.
    ShowMenu,
    /// Paste what was last selected, in any program, where it was clicked. Only
    /// a click has it: X11 and Wayland hand it over with the press.
    PasteSelection,
    /// A caret at the end of every line the selection covers.
    SplitIntoLines,
    /// Select what is not selected, and let go of what is.
    InvertSelection,
    /// Go back to the place you were working before this one, or forward
    /// again. One trail, whichever file the place is in; `across_files` reads
    /// past the places in the file you are in, so the same pair of buttons
    /// means "back" and "back to the file I came from" depending on the
    /// modifier, and `edits` reads past the places you only looked at.
    Navigate {
        back: bool,
        across_files: bool,
        edits: bool,
    },
    /// Put the caret at a line number, 1-based; negative counts from the end.
    GotoLine(isize),
    /// Ask for one. The palette with nothing to list: the number typed into it
    /// is the answer, and it resolves to `GotoLine`, so the field and a chord
    /// with a number baked into it are one code path.
    GotoLinePrompt,
    /// Everything this file declares, listed to pick from — the language
    /// server's answer, in the palette, in the file's own order. Picking one
    /// goes there and marks the name it landed on.
    GotoSymbol,
    /// What the whole project declares, asked of the language server as the
    /// name is typed into the palette.
    GotoSymbolInProject,
    /// Put back what git has staged for the changes the carets are in.
    RevertHunk,
    /// Stage it instead, and nothing else of the file.
    StageHunk,
    /// Read the file again in an encoding, by name; with none, pick one.
    ReopenWithEncoding(Option<String>),
    /// Write the file in an encoding from now on, by name; with none, pick one.
    SaveWithEncoding(Option<String>),
    /// Grow each selection to the next unit holding it: word, string,
    /// brackets, line, block, paragraph, file.
    ExpandSelection,
    /// Back one step of that.
    ShrinkSelection,
    /// A file by name, then `:line:col`, `@symbol` or `#text`; opened with
    /// `prefix` typed.
    GotoAnything { prefix: String },
    /// The file's symbols in a tab of their own, kept on the one the caret is in.
    ShowOutline,
    /// Everything the status line has said this session, in a tab.
    ShowLog,
    /// Open `murci.log`, which has what was said in the runs before too.
    OpenLogFile,
    /// Stop the newest of what the indicator lists that can be.
    StopTask,
    /// What the file on disk holds against the buffer, as a patch.
    CompareWithDisk,
    /// The file that goes with this one: header and source, test and tested.
    SwitchCompanion,
    /// Take a side of the merge conflict each caret is in.
    ResolveConflict(Keep),
    /// Open whatever every caret is standing on: the file name, folder or URL
    /// written in the text there. Multi-caret, so a list of names selected
    /// down a column opens all of them.
    ///
    /// A selection is read as a list, a name per line, and each line is tried
    /// whole before the part of it that was selected — so selecting a block of
    /// paths opens the block, and a selection that stops halfway through one
    /// still opens the file. `AppState::open_under_cursors` says why.
    OpenUnderCursor,

    /// Open the link the pointer is on with whatever the desktop opens links
    /// with. Nothing at all when what was pointed at is not one, which is what
    /// leaves the click to whoever else wants it.
    OpenLink,

    /// What the syntax definition says the caret is standing inside of: the
    /// scope stack, which is where every colour on screen ultimately comes
    /// from. The one way to find out why a piece of text is the colour it is,
    /// and the name to write a rule about in a colour scheme.
    ShowScope,
    /// Open the colour wheel on what the scheme draws the innermost scope under
    /// the caret in, and write what is picked as a rule in the scheme's
    /// overrides — Sublime's `.sublime-color-scheme` beside it.
    PickScopeColor,

    // ---- spelling and grammar ----------------------------------------------
    /// Turn the prose checker on or off. A checkbox in the editor's menu:
    /// `checked` is what puts the tick there.
    ToggleLanguageTool,
    /// Open the colour wheel on the value under the pointer — a hex code, an
    /// `rgb(…)`, a colour keyword — or on the one under the caret from a
    /// chord. Absent where there is no colour to pick, which is what keeps it
    /// out of the menu everywhere but on one.
    PickColor,
    /// Show what the checker said about the word under the pointer, or under
    /// the caret from a chord: the whole complaint, what kind it is, what it
    /// suggests instead, and the three ways to never be asked again.
    ShowReport,
    /// Put the checker's *n*th suggestion in place of the text it is about —
    /// pointed at a character from a right-click, and at the caret from a
    /// chord, so "fix this" is one keystroke away without a menu.
    ApplyCorrection { index: usize },
    /// Never complain about this word again.
    IgnoreWord,
    /// Never run the rule that produced this complaint again.
    IgnoreRule,
    /// Stop checking the prose in this file, or start again.
    ToggleFileChecked,
    /// Read what other programs write to this file, or leave the text as it is.
    ToggleFollowFile,
    /// The system's list of emoji and signs. Only a Mac has one to be asked for.
    ShowEmoji,
    /// Bring the picture in the tab closer by so many notches, or further.
    ZoomPicture(f32),
    /// See the whole of it again.
    FitPicture,
    /// Stop checking every file coloured by this one's syntax, or start
    /// again: the entry in `syntaxes` in `language-tool.json`, which is what
    /// says a language is worth reading the prose of at all.
    ToggleSyntaxChecked,
    /// Stop checking the kind of text this was found in — the scope, added to
    /// `skip_scopes` in `language-tool.json`.
    SkipScope,

    // ---- language server ---------------------------------------------------
    /// Ask what is under the caret and show the answer in a popup.
    Hover,
    /// Where a symbol is defined, typed, implemented, declared, or used. One
    /// result is a jump; several are a list, and a list to pick from is the
    /// palette.
    Goto { kind: Ask },
    /// Look up what is selected — or the word that was clicked — in whatever
    /// `web_search` in `settings.json` names.
    SearchWeb,
    /// Take down the popup on top, or all of them.
    ClosePopup { all: bool },
    /// Ask what could be typed here and show the list. The same list typing
    /// opens on its own; this is how it is opened where nothing would have
    /// opened it — mid-word, after a bracket, with `complete_while_typing`
    /// turned off.
    Complete,
    /// Walk that list. Bound to the bare arrows, and resolving to nothing when
    /// there is no list — which is what leaves Down a line in the editor for
    /// all the time there is not one.
    CompletionMove { by: isize },
    /// Type the row the list is on. Bound to Enter and Tab the same way: with
    /// no list up they are a newline and an indent, and neither is eaten.
    AcceptCompletion,
    /// Take the list down and type nothing.
    CancelCompletion,
    /// Show the call the caret is inside and which argument it is at. The same
    /// box typing opens on its own after a bracket or a comma; this is how it
    /// is opened in the middle of an argument, or at all when
    /// `signature_while_typing` is off.
    SignatureHelp,
    /// Rename what the caret is on, everywhere it is used.
    ///
    /// Two round trips behind one name: the server is asked what the name here
    /// *is*, a field opens on it, and what is typed goes back as the rename.
    /// The command is the first of those, because a command is a thing the
    /// user asks for and the second is a thing the field answers.
    ///
    /// `RenameSymbol` rather than `Rename`, which is the file tree's and
    /// renames a *file*: the two are one word in English and two different
    /// things, and the sidebar's has had the short name since before there
    /// was a language server to ask.
    RenameSymbol,
    /// What can be done about the text here: the fix for a squiggle, the
    /// import that is missing, the refactor for what is selected. Answered
    /// with a list in the palette, and picking a row is that thing happening.
    CodeActions,
    /// Something the server offers for the whole file rather than a place in
    /// it: its imports put in order, every automatic fix, its code lenses.
    AskOfFile { kind: Ask },
    /// Lay this file out as the project itself lays it out: the formatter
    /// named in `format.json` that matches this file, and the language server
    /// where none does. A command line formatter is handed the whole document;
    /// the server takes what is selected when something is, which is the one
    /// thing it can do that a formatter reading stdin cannot.
    Format,
    /// Turn "lay a file out every time it is saved" on or off — `on_save` in
    /// `format.json`, which is the one switch for both ways of doing it. A
    /// preference, so it is written back to the file rather than held until
    /// exit (the sixth rule).
    FormatOnSaveToggle,
    /// Install the language server missing for what is being edited. Where none
    /// is missing, or none can be installed from here, a tab lists the ones
    /// there are.
    InstallLanguageServer,
    /// Pick which language servers what is being edited has, of those there are.
    ChooseLanguageServers,
    /// On an install offer, pick the server at this place in its list as the
    /// one Install runs.
    PickServer(usize),
    /// Kill the language server this file talks to and start it again, which
    /// is also how a changed `lsp.json` reaches one already running.
    RestartLanguageServer,
    /// Kill it, to have the memory back; it stays stopped until restarted.
    StopLanguageServer,
    /// What the language server has written lately, in a tab.
    ShowLanguageServerLog,
    UpdateSyntaxes,
    /// Download LanguageTool, for spelling and grammar, or delete it.
    InstallLanguageTool,
    UninstallLanguageTool,
    /// Run what the shelf under the tab bar is offering — the install it is
    /// showing the plan for, the fetch it has just finished. A command rather
    /// than a press on that button alone, so it is bindable and findable by
    /// name like everything else (see "everything is a command" in AGENTS.md).
    RunShelf,
    /// Stop what the shelf is waiting on, keeping what it has said so far.
    StopShelf,
    /// Put that shelf away. Whatever it was reporting carries on.
    DismissShelf,

    /// Show the command palette: every command by name, fuzzily searched. It
    /// is the menu bar's replacement, so it is how a command with no chord is
    /// reached at all.
    ///
    /// Named after the thing rather than shortened to fit the enum: there are
    /// four palettes here — this one, the syntax one, its pinning one and the
    /// one that closes whichever is up — and `Palette` alone would be the
    /// least clear of the four.
    #[expect(clippy::enum_variant_names, reason = "it is what it is called, here and in every other editor")]
    CommandPalette,
    /// Take it down again. Nothing to do when it is not up, which leaves
    /// Escape for whoever else wants it.
    ClosePalette,
    /// Move the pick in the palette, by rows or by pages of them.
    PaletteMove { by: isize, pages: bool },
    /// Run the picked row, or submit what was typed when the field is the answer.
    PaletteAccept,

    // ---- the user folder ---------------------------------------------------
    /// The colour-scheme switcher: the palette, listing schemes instead of
    /// commands. Not a setting to type by hand — the point of a switcher is
    /// seeing the names you have.
    SelectColorScheme,
    /// Pick the font of the text, of those installed.
    SelectFont,
    /// Pick what the titles of the windows say.
    SelectWindowTitle,
    /// Dark, light, or as the desktop is.
    SetAppearance(crate::user::settings::Appearance),
    /// Open the overrides of the scheme in force — Sublime's "Customize Color
    /// Scheme" — creating an empty one first.
    CustomizeColorScheme,
    /// The settings window: the four files the editor keeps about itself —
    /// what it does, how it is laid out, what it is drawn in — as one page of
    /// checkboxes, numbers and colours. A window of its own, with no tabs and
    /// no sidebar, because it is about the program rather than about a file.
    Settings,
    /// Close that window, with what was changed in it kept, or undone.
    SaveSettings,
    DiscardSettings,
    /// Every answer in it back to the editor's own, until it is closed.
    ResetSettings,
    /// Open `settings.json`: how the application behaves. The file, as text —
    /// `Settings` is the same answers with widgets on them.
    OpenSettings,
    /// Open `editor.json`: how the code is drawn and what typing in it does.
    /// A file of its own because it is the half a person tunes while they are
    /// working, and the other half is about the window around it.
    OpenEditorSettings,
    /// The two again, of this system alone.
    OpenOsSettings,
    OpenOsEditorSettings,
    /// Open `theme.json`: every padding and margin in the interface.
    OpenTheme,
    /// Open `colors.json`: what the interface is drawn in, every colour of it
    /// listed under the line that says what it paints. The settings window
    /// picks them with a wheel; this is the same answers as text.
    OpenColors,
    /// The same for the light look: `colors-light.json`.
    OpenColorsLight,
    OpenKeymap,
    /// Open this platform's keymap overlay: what differs from `keymap.json` here.
    OpenOsKeymap,
    OpenMousemap,
    /// Open one of the context menu files.
    OpenMenu(MenuId),
    /// Show the built-in answers of one of the user folder's files, read-only:
    /// what the user's file is read over (or, for a menu, replaces).
    OpenDefault(&'static str),
    /// Open the user's own file of this name, which holds only what differs.
    OpenUserFile(&'static str),
    /// Show the user folder in the file tree.
    OpenUserFolder,
    /// Whose the syntax definitions and the colour schemes are: the licences
    /// that ask to be carried with what is compiled in, in a tab.
    Acknowledgements,
    ReloadSettings,
    /// Remove the user folder's copies of the built-in files. The way out of a
    /// keymap that will not parse, and the one command here that discards what
    /// the user wrote — so it asks first.
    RestoreDefaultConfig,

    /// Something to ask `git` about what was pointed at — the whole Git menu,
    /// as one command carrying which operation it is.
    ///
    /// One variant rather than twenty-five, because they differ only in the
    /// argv they become and `git::Op` is where that is written down: adding an
    /// operation is a row in `Op::catalogue`, and it is bindable, listed in the
    /// palette and available from a right-click without another arm here.
    ///
    /// An operation with an empty field — a commit with no message, a switch
    /// with no branch — is one that asks first. Binding it *with* the field
    /// filled in (`{"command": "git_commit", "message": "wip"}`) is a chord
    /// that does not ask.
    Git(crate::git::Op),
    /// Stop what git is doing in this window. Not a `git::Op`: it does not run
    /// anything, it stops what is running — and it is only there while there
    /// is something to stop, so a menu never offers it into an idle window.
    CancelGit,
}

impl Command {
    /// Every command with a name a person would look for, and the caption they
    /// would look for it under. This is what the command palette lists, which
    /// makes it the editor's menu: there is no menu bar, so a command that is
    /// not here can only be reached by binding it.
    ///
    /// One row per entry, in the order a menu would have shown them — near
    /// enough that muscle memory for "File, then Save As" still finds it by
    /// typing. Adding a command means adding a row here as well; it is a
    /// constant-sized list either way, so building it costs the same whatever
    /// is open.
    pub fn catalogue() -> Vec<(String, Command)> {
        let mut out: Vec<(String, Command)> = vec![
            ("New File".into(), Command::NewFile),
            ("Open File…".into(), Command::OpenFile),
            ("Open Folder…".into(), Command::OpenFolder),
            ("Open Recent Folder…".into(), Command::RecentFolders),
            ("Add Folder to Sidebar…".into(), Command::AddFolder),
            ("Edit Folder List…".into(), Command::EditFolders),
            (
                "Clear Missing Folders".into(),
                Command::ClearMissingFolders,
            ),
            ("New Window".into(), Command::NewWindow),
            ("Open in New Window".into(), Command::OpenInNewWindow),
            ("Close Window".into(), Command::CloseWindow),
            ("Toggle Fullscreen".into(), Command::ToggleFullscreen),
            ("Minimize Window".into(), Command::MinimizeWindow),
            ("Maximize Window".into(), Command::MaximizeWindow),
            ("Save".into(), Command::Save),
            ("Save Without Formatting".into(), Command::SaveNoFormat),
            ("Save As…".into(), Command::SaveAs),
            ("Save All".into(), Command::SaveAll),
            ("Revert File".into(), Command::Reload),
            ("Reveal in File Manager".into(), Command::Reveal),
            ("Open With…".into(), Command::OpenWith),
            ("Open in Browser".into(), Command::OpenInBrowser),
            ("Run Tool…".into(), Command::RunTool { name: None }),
            ("Compare With…".into(), Command::CompareWith),
            ("Compare With Saved".into(), Command::CompareWithDisk),
            ("Open Log".into(), Command::ShowLog),
            ("Open Log File".into(), Command::OpenLogFile),
            ("Stop the Latest Task".into(), Command::StopTask),
            ("Reopen with Encoding…".into(), Command::ReopenWithEncoding(None)),
            ("Save with Encoding…".into(), Command::SaveWithEncoding(None)),
            ("Git: Revert Change Under Cursor".into(), Command::RevertHunk),
            ("Git: Stage Change Under Cursor".into(), Command::StageHunk),
            // What the file tree's menu does, by name. A command that acts on
            // paths falls back to the file that is open when nothing was
            // pointed at (`paths()` above), so each of these means "this file"
            // from the palette and "the rows I picked" from the sidebar — the
            // same command, which is why there is no second entry point for
            // deleting a file. The captions carry "File" where the editor has
            // an entry of its own under that word: Cut/Copy/Paste are the
            // text's in the palette, and Duplicate/Rename/Delete would read as
            // being about lines or symbols.
            ("Open / Run".into(), Command::OsOpen),
            ("New File Here…".into(), Command::NewFileHere),
            ("New Folder Here…".into(), Command::NewFolderHere),
            ("Duplicate File…".into(), Command::Duplicate),
            ("Rename File…".into(), Command::Rename),
            ("Delete File…".into(), Command::Delete),
            ("Cut Files".into(), Command::ClipboardFiles(ClipOp::Cut)),
            ("Copy Files".into(), Command::ClipboardFiles(ClipOp::Copy)),
            ("Paste Files".into(), Command::ClipboardFiles(ClipOp::Paste)),
            ("Copy Name".into(), Command::CopyName),
            ("Copy Path".into(), Command::CopyPath),
            ("Copy Relative Path".into(), Command::CopyRelativePath),
            ("Open File Under Cursor".into(), Command::OpenUnderCursor),
            ("Switch to Companion File".into(), Command::SwitchCompanion),
            ("Locate in Sidebar".into(), Command::Locate),
            // The two halves, by name: the motions inside the tree are not
            // here — nobody looks up "move down a row" — but "put the keyboard
            // over there" is a thing to ask for, and it is how the sidebar is
            // reached without the pointer.
            (
                "Focus Sidebar".into(),
                Command::Focus(crate::state::window::Pane::Sidebar),
            ),
            (
                "Focus Editor".into(),
                Command::Focus(crate::state::window::Pane::Editor),
            ),
            ("Next Tab".into(), Command::NextTab),
            ("Previous Tab".into(), Command::PrevTab),
            ("Move Tab Left".into(), Command::MoveTab(-1)),
            ("Move Tab Right".into(), Command::MoveTab(1)),
            ("Scroll Tabs Left".into(), Command::ScrollTabs(-2.0)),
            ("Scroll Tabs Right".into(), Command::ScrollTabs(2.0)),
            ("Clone Tab".into(), Command::CloneTab),
            ("Move Tab to New Window".into(), Command::TearOffTab),
            ("Split Right".into(), Command::Split(groups::Edge::Right)),
            ("Split Down".into(), Command::Split(groups::Edge::Down)),
            ("Split Left".into(), Command::Split(groups::Edge::Left)),
            ("Split Up".into(), Command::Split(groups::Edge::Up)),
            ("Move Tab to Next Split".into(), Command::TabToSplit(1)),
            ("Move Tab to Previous Split".into(), Command::TabToSplit(-1)),
            ("Focus Next Split".into(), Command::FocusSplit(1)),
            ("Focus Previous Split".into(), Command::FocusSplit(-1)),
            ("Close Tab".into(), Command::CloseTab),
            (
                "Close Other Tabs".into(),
                Command::CloseOtherTabs { force: false },
            ),
            ("Close All Tabs".into(), Command::CloseAllTabs),
            ("Pin or Unpin Tab".into(), Command::ToggleTabPin),
            ("Reopen Closed Tab".into(), Command::ReopenClosedTab),
            ("Quit".into(), Command::Quit),
            ("Undo".into(), Command::Undo),
            ("Redo".into(), Command::Redo),
            ("Cut".into(), Command::Cut),
            ("Copy".into(), Command::Copy),
            ("Paste".into(), Command::Paste),
            ("Paste And Indent".into(), Command::PasteAndIndent),
            ("Paste Plain".into(), Command::PastePlain),
            ("Fold".into(), Command::Fold),
            ("Unfold".into(), Command::Unfold),
            ("Toggle Fold".into(), Command::ToggleFold),
            ("Toggle Fold With Everything Inside".into(), Command::ToggleFoldInside),
            ("Unfold All".into(), Command::UnfoldAll),
            ("Fold Level 1".into(), Command::FoldLevel(1)),
            ("Fold Level 2".into(), Command::FoldLevel(2)),
            ("Fold Level 3".into(), Command::FoldLevel(3)),
            ("Fold Level 4".into(), Command::FoldLevel(4)),
            ("Fold Level 5".into(), Command::FoldLevel(5)),
            (
                "Next Problem".into(),
                Command::NextDiagnostic { severity: None, back: false },
            ),
            (
                "Previous Problem".into(),
                Command::NextDiagnostic { severity: None, back: true },
            ),
            (
                "Next Error".into(),
                Command::NextDiagnostic { severity: Some(Severity::Error), back: false },
            ),
            (
                "Previous Error".into(),
                Command::NextDiagnostic { severity: Some(Severity::Error), back: true },
            ),
            (
                "Next Warning".into(),
                Command::NextDiagnostic { severity: Some(Severity::Warning), back: false },
            ),
            (
                "Previous Warning".into(),
                Command::NextDiagnostic { severity: Some(Severity::Warning), back: true },
            ),
            ("Next Notice".into(), Command::NextDiagnostic { severity: Some(Severity::Info), back: false }),
            ("Previous Notice".into(), Command::NextDiagnostic { severity: Some(Severity::Info), back: true }),
            ("Show Problems…".into(), Command::ShowProblems),
            ("Check Whole Project for Problems".into(), Command::CheckProject),
            ("Next Misspelling".into(), Command::NextMisspelling { back: false }),
            ("Previous Misspelling".into(), Command::NextMisspelling { back: true }),
            ("Toggle Word Wrap for This Syntax".into(), Command::ToggleSyntaxWrap { syntax: None }),
            ("Toggle Folding".into(), Command::ToggleFolding),
            ("Toggle Sticky Headers".into(), Command::ToggleStickyHeaders),
            ("Toggle Sticky Headers for This Syntax".into(), Command::ToggleSyntaxStickyHeaders { syntax: None }),
            ("Select All".into(), Command::SelectAll),
            ("Expand Selection".into(), Command::ExpandSelection),
            ("Shrink Selection".into(), Command::ShrinkSelection),
            ("Invert Selection".into(), Command::InvertSelection),
            ("Select Line".into(), Command::SelectLine { add: false }),
            ("Select Word".into(), Command::SelectWord { add: false }),
            (
                "Select Next Occurrence".into(),
                Command::SelectOccurrence(Occurrence::Next),
            ),
            (
                "Select Previous Occurrence".into(),
                Command::SelectOccurrence(Occurrence::Previous),
            ),
            (
                "Select All Occurrences".into(),
                Command::SelectOccurrence(Occurrence::All),
            ),
            (
                "Skip This Occurrence".into(),
                Command::SelectOccurrence(Occurrence::Skip),
            ),
            ("Toggle Comment".into(), Command::ToggleComment),
            ("Toggle Block Comment".into(), Command::ToggleBlockComment),
            ("Indent".into(), Command::Indent),
            ("Outdent".into(), Command::Outdent),
            // What the indentation menu on the status line offers, by name.
            // That menu was the only way to reach any of these, which makes
            // them a feature reachable by clicking one particular pixel — and
            // "Convert Indentation to Spaces" is a thing somebody goes looking
            // for by name rather than by remembering where it lives. Its tab
            // widths are below; one nobody offers is still bindable in
            // `keymap.json`, which is what the argument is for.
            ("Indent Using Tabs".into(), Command::SetIndent { tabs: true }),
            ("Indent Using Spaces".into(), Command::SetIndent { tabs: false }),
            (
                "Convert Indentation to Tabs".into(),
                Command::ConvertIndent { tabs: true },
            ),
            (
                "Convert Indentation to Spaces".into(),
                Command::ConvertIndent { tabs: false },
            ),
            ("Duplicate Line".into(), Command::DuplicateLine),
            ("Delete Line".into(), Command::DeleteLine),
            ("Sort Lines and Remove Duplicates".into(), Command::SortLines),
            ("Swap Quotes".into(), Command::SwapQuotes),
            ("Close Tag".into(), Command::CloseTag),
            ("Move Line Up".into(), Command::MoveLines { down: false }),
            ("Move Line Down".into(), Command::MoveLines { down: true }),
            ("Transpose Characters".into(), Command::Transpose(Transpose::Chars)),
            ("Transpose Words".into(), Command::Transpose(Transpose::Words)),
            ("Transpose Lines".into(), Command::Transpose(Transpose::Lines)),
            ("Join Lines".into(), Command::JoinLines),
            ("Conflict: Take Mine".into(), Command::ResolveConflict(Keep::Mine)),
            ("Conflict: Take Theirs".into(), Command::ResolveConflict(Keep::Theirs)),
            ("Conflict: Take Both".into(), Command::ResolveConflict(Keep::Both)),
            ("Delete Word Forward".into(), Command::DeleteWord { forward: true, part: false }),
            ("Delete Part of Word".into(), Command::DeleteWord { forward: false, part: true }),
            ("Delete Part of Word Forward".into(), Command::DeleteWord { forward: true, part: true }),
            ("Delete to Start of Line".into(), Command::DeleteToLine { end: false }),
            ("Delete to End of Line".into(), Command::DeleteToLine { end: true }),
            ("Insert Numbers at Carets".into(), Command::InsertNumbers { start: 1, step: 1 }),
            ("Wrap in Tag".into(), Command::WrapInTag("p".into())),
            ("Center Caret Line".into(), Command::CenterCaret),
            ("Title Case".into(), Command::Recase(Case::Title)),
            ("lowercase".into(), Command::Recase(Case::Lower)),
            ("UPPERCASE".into(), Command::Recase(Case::Upper)),
            ("camelCase".into(), Command::Recase(Case::Camel)),
            ("snake_case".into(), Command::Recase(Case::Snake)),
            ("kebab-case".into(), Command::Recase(Case::Kebab)),
            // The developer's conversions. Each caption leads with the word
            // somebody would type looking for it — "URL", "Base64", "MD5" —
            // and the JavaScript names are there because that is what the
            // encoding is called in the file being edited.
            (
                "URL Encode (encodeURIComponent)".into(),
                Command::Transform(Transform::UrlEncode),
            ),
            (
                "URL Decode (decodeURIComponent)".into(),
                Command::Transform(Transform::UrlDecode),
            ),
            (
                "Base64 Encode".into(),
                Command::Transform(Transform::Base64Encode),
            ),
            (
                "Base64 Decode".into(),
                Command::Transform(Transform::Base64Decode),
            ),
            (
                "Base64 Encode (URL-safe)".into(),
                Command::Transform(Transform::Base64UrlEncode),
            ),
            ("Hex Encode".into(), Command::Transform(Transform::HexEncode)),
            ("Hex Decode".into(), Command::Transform(Transform::HexDecode)),
            (
                "HTML Encode (escape entities)".into(),
                Command::Transform(Transform::HtmlEncode),
            ),
            (
                "HTML Decode (unescape entities)".into(),
                Command::Transform(Transform::HtmlDecode),
            ),
            (
                "JSON Escape String".into(),
                Command::Transform(Transform::JsonEscape),
            ),
            (
                "JSON Unescape String".into(),
                Command::Transform(Transform::JsonUnescape),
            ),
            ("MD5 Hash".into(), Command::Transform(Transform::Md5)),
            ("SHA-1 Hash".into(), Command::Transform(Transform::Sha1)),
            ("SHA-256 Hash".into(), Command::Transform(Transform::Sha256)),
            ("SHA-512 Hash".into(), Command::Transform(Transform::Sha512)),
            ("CRC32 Checksum".into(), Command::Transform(Transform::Crc32)),
            ("Insert UUID".into(), Command::InsertUuid),
            (
                "Add Caret Above".into(),
                Command::AddCaretVertical { down: false },
            ),
            (
                "Add Caret Below".into(),
                Command::AddCaretVertical { down: true },
            ),
            ("Collapse Carets".into(), Command::CollapseCarets),
            ("Show Context Menu".into(), Command::ShowMenu),
            ("Split Selection into Lines".into(), Command::SplitIntoLines),
            (
                "Go Back".into(),
                Command::Navigate { back: true, across_files: false, edits: false },
            ),
            (
                "Go Forward".into(),
                Command::Navigate { back: false, across_files: false, edits: false },
            ),
            (
                "Go Back to Another File".into(),
                Command::Navigate { back: true, across_files: true, edits: false },
            ),
            (
                "Go Forward to Another File".into(),
                Command::Navigate { back: false, across_files: true, edits: false },
            ),
            (
                "Go to Last Edit".into(),
                Command::Navigate { back: true, across_files: false, edits: true },
            ),
            ("Find and Replace…".into(), Command::FindInFile),
            ("Find Next".into(), Command::FindNext),
            ("Find Previous".into(), Command::FindPrevious),
            ("Replace Next".into(), Command::ReplaceNext),
            // The boxes on the find row, all by name; the rest are added below.
            ("Match Case".into(), Command::ShelfCase),
            ("Match Whole Words".into(), Command::ShelfWholeWord),
            ("Find: Regexp".into(), Command::ShelfRegex),
            ("Find in Files: Context".into(), Command::ShelfContext),
            ("Find: In Selection".into(), Command::ShelfInSelection),
            ("Preserve Case on Replace".into(), Command::ShelfPreserveCase),
            ("Find in Files…".into(), Command::Find),
            ("Find Files Named…".into(), Command::FindFilesNamed),
            // How a find-files row reads what is typed in it. An answer, like
            // the tab widths, so it is named rather than only clickable.
            (
                "Find Files: Plain".into(),
                Command::ShelfMode(shelf::Match::Plain),
            ),
            (
                "Find Files: Regex".into(),
                Command::ShelfMode(shelf::Match::Regex),
            ),
            (
                "Find Files: Fuzzy".into(),
                Command::ShelfMode(shelf::Match::Fuzzy),
            ),
            ("Replace All".into(), Command::ReplaceAll),
            (
                "Line Endings: LF (Linux)".into(),
                Command::SetLineEnding(crate::state::document::LineEnding::Lf),
            ),
            (
                "Line Endings: CRLF (Windows)".into(),
                Command::SetLineEnding(crate::state::document::LineEnding::Crlf),
            ),
            (
                "Line Endings: CR (Classic Mac)".into(),
                Command::SetLineEnding(crate::state::document::LineEnding::Cr),
            ),
            ("Show Scope Name".into(), Command::ShowScope),
            ("Pick Scope Color…".into(), Command::PickScopeColor),
            ("Language Tool".into(), Command::ToggleLanguageTool),
            ("Install LanguageTool".into(), Command::InstallLanguageTool),
            ("Uninstall LanguageTool".into(), Command::UninstallLanguageTool),
            ("Pick Color…".into(), Command::PickColor),
            ("Spelling and Grammar Report".into(), Command::ShowReport),
            (
                "Fix Spelling".into(),
                Command::ApplyCorrection { index: 0 },
            ),
            ("Ignore Word".into(), Command::IgnoreWord),
            ("Ignore Rule".into(), Command::IgnoreRule),
            ("Check This File".into(), Command::ToggleFileChecked),
            ("Follow This File When It Changes on Disk".into(), Command::ToggleFollowFile),
            ("Emoji & Symbols".into(), Command::ShowEmoji),
            ("Zoom Picture In".into(), Command::ZoomPicture(1.0)),
            ("Zoom Picture Out".into(), Command::ZoomPicture(-1.0)),
            ("Fit Picture".into(), Command::FitPicture),
            ("Check This Syntax".into(), Command::ToggleSyntaxChecked),
            ("Stop Checking This Scope".into(), Command::SkipScope),
            ("Go To Line…".into(), Command::GotoLinePrompt),
            ("Go To Symbol…".into(), Command::GotoSymbol),
            ("Go To Symbol in Project…".into(), Command::GotoSymbolInProject),
            ("Go To Anything…".into(), Command::GotoAnything { prefix: String::new() }),
            ("Go To Text in File…".into(), Command::GotoAnything { prefix: "#".into() }),
            ("Show Outline".into(), Command::ShowOutline),
            ("Show Type".into(), Command::Hover),
            ("Autocomplete".into(), Command::Complete),
            ("Signature Help".into(), Command::SignatureHelp),
            ("Next Overload".into(), Command::TurnOverload { back: false }),
            ("Previous Overload".into(), Command::TurnOverload { back: true }),
            ("Rename Symbol".into(), Command::RenameSymbol),
            ("What Can Be Done Here".into(), Command::CodeActions),
            ("Format".into(), Command::Format),
            ("Format On Save: Toggle".into(), Command::FormatOnSaveToggle),
            ("Format On Save: Toggle for This Syntax".into(), Command::ToggleSyntaxFormat { syntax: None }),
            (
                "Go to Definition".into(),
                Command::Goto { kind: Ask::Definition },
            ),
            (
                "Go to Type Definition".into(),
                Command::Goto { kind: Ask::TypeDefinition },
            ),
            (
                "Go to Implementation".into(),
                Command::Goto { kind: Ask::Implementation },
            ),
            (
                "Go to Declaration".into(),
                Command::Goto { kind: Ask::Declaration },
            ),
            (
                "Find References".into(),
                Command::Goto { kind: Ask::References },
            ),
            ("Find Callers".into(), Command::Goto { kind: Ask::Callers }),
            ("Find Calls Made Here".into(), Command::Goto { kind: Ask::Callees }),
            ("Find Supertypes".into(), Command::Goto { kind: Ask::Supertypes }),
            ("Find Subtypes".into(), Command::Goto { kind: Ask::Subtypes }),
            ("Organize Imports".into(), Command::AskOfFile { kind: Ask::OrganizeImports }),
            ("Add Missing Imports".into(), Command::AskOfFile { kind: Ask::AddImports }),
            ("Fix All".into(), Command::AskOfFile { kind: Ask::FixAll }),
            ("Code Lenses…".into(), Command::AskOfFile { kind: Ask::Lenses }),
            (
                "Install Language Server".into(),
                Command::InstallLanguageServer,
            ),
            ("Choose Language Servers…".into(), Command::ChooseLanguageServers),
            ("Restart Language Server".into(), Command::RestartLanguageServer),
            ("Stop Language Server".into(), Command::StopLanguageServer),
            ("Show Language Server Log".into(), Command::ShowLanguageServerLog),
            (
                "Update Sublime Syntaxes…".into(),
                Command::UpdateSyntaxes,
            ),
            (
                "Run What the Shelf Offers".into(),
                Command::RunShelf,
            ),
            ("Stop What the Shelf Is Waiting On".into(), Command::StopShelf),
            ("Dismiss the Shelf".into(), Command::DismissShelf),
            ("Search the Web".into(), Command::SearchWeb),
            ("Toggle Sidebar".into(), Command::ToggleSidebar),
            ("Toggle Minimap".into(), Command::ToggleMinimap),
            (
                "Toggle Scrollbar With Minimap".into(),
                Command::ToggleMinimapScrollbar,
            ),
            ("Toggle Current Line".into(), Command::ToggleCurrentLine),
            ("Toggle Whitespace".into(), Command::ToggleWhitespace),
            ("Toggle Indentation Guides".into(), Command::ToggleIndentGuides),
            ("Toggle Changes Since Git".into(), Command::ToggleChanges),
            ("Toggle Inlay Hints".into(), Command::ToggleInlayHints),
            ("Toggle Semantic Colors".into(), Command::ToggleSemanticColors),
            ("Toggle Scroll Past End".into(), Command::ToggleScrollPastEnd),
            ("Toggle Gutter".into(), Command::ToggleGutter),
            ("Toggle Line Numbers".into(), Command::ToggleLineNumbers),
            ("Toggle Smooth Scrolling".into(), Command::ToggleSmoothScrolling),
            (
                "Toggle Sticky Folders".into(),
                Command::ToggleTreeStickyParents,
            ),
            ("Sort File Tree by Name".into(), Command::TreeOrder(TreeOrder::Name)),
            ("Sort File Tree by Extension".into(), Command::TreeOrder(TreeOrder::Extension)),
            ("Sort File Tree by Date".into(), Command::TreeOrder(TreeOrder::Modified)),
            ("Toggle Folders First in File Tree".into(), Command::ToggleTreeFoldersFirst),
            ("Toggle Numbers in Order in File Tree".into(), Command::ToggleTreeNumbers),
            ("Caret Thin".into(), Command::CaretStyle(CaretStyle::Thin)),
            ("Caret Line".into(), Command::CaretStyle(CaretStyle::Line)),
            ("Caret Block".into(), Command::CaretStyle(CaretStyle::Block)),
            (
                "Caret Underline".into(),
                Command::CaretStyle(CaretStyle::Underline),
            ),
            ("Toggle Word Wrap".into(), Command::ToggleWordWrap),
            ("Sidebar Left".into(), Command::SidebarSide(Side::Left)),
            ("Sidebar Right".into(), Command::SidebarSide(Side::Right)),
            ("Refresh File Tree".into(), Command::RefreshTree),
            ("Zoom In".into(), Command::AdjustZoom(0.1)),
            ("Zoom Out".into(), Command::AdjustZoom(-0.1)),
            ("Reset Zoom".into(), Command::SetZoom(1.0)),
            ("Bigger Editor Font".into(), Command::AdjustFontSize(1.0)),
            ("Smaller Editor Font".into(), Command::AdjustFontSize(-1.0)),
            ("Reset Editor Font".into(), Command::SetFontSize(14.0)),
            ("Open User Folder".into(), Command::OpenUserFolder),
            ("Acknowledgements".into(), Command::Acknowledgements),
            ("Select Color Scheme…".into(), Command::SelectColorScheme),
            ("Select Font…".into(), Command::SelectFont),
            ("Window Title…".into(), Command::SelectWindowTitle),
            ("Appearance: Dark".into(), Command::SetAppearance(crate::user::settings::Appearance::Dark)),
            ("Appearance: Light".into(), Command::SetAppearance(crate::user::settings::Appearance::Light)),
            ("Appearance: Follow the System".into(), Command::SetAppearance(crate::user::settings::Appearance::System)),
            ("Customize Color Scheme".into(), Command::CustomizeColorScheme),
            ("Syntax…".into(), Command::SyntaxPalette),
            (
                "Open This Extension As…".into(),
                Command::PinSyntaxPalette,
            ),
            // The three automatic edits, about the file in front of you — the
            // same rows the status bar's whitespace menu carries, by name.
            ("Indent This Syntax Automatically".into(), Command::SetSyntaxIndent {
                syntax: None,
                tabs: None,
            }),
            ("Indent This Syntax Using Tabs".into(), Command::SetSyntaxIndent {
                syntax: None,
                tabs: Some(true),
            }),
            ("Indent This Syntax Using Spaces".into(), Command::SetSyntaxIndent {
                syntax: None,
                tabs: Some(false),
            }),
            ("Tab Width for This Syntax: Automatic".into(), Command::SetSyntaxTabWidth {
                syntax: None,
                width: None,
            }),
            ("Settings…".into(), Command::Settings),
            ("Edit Settings…".into(), Command::OpenSettings),
            ("Edit Editor Settings…".into(), Command::OpenEditorSettings),
            (format!("Edit Settings ({})…", crate::user::OS_NAME), Command::OpenOsSettings),
            (format!("Edit Editor Settings ({})…", crate::user::OS_NAME), Command::OpenOsEditorSettings),
            ("Edit Theme…".into(), Command::OpenTheme),
            ("Edit Window Colors…".into(), Command::OpenColors),
            ("Edit Window Colors (Light)…".into(), Command::OpenColorsLight),
            ("Edit Keymap…".into(), Command::OpenKeymap),
            (format!("Edit Keymap ({})…", crate::user::OS_NAME), Command::OpenOsKeymap),
            ("Edit Mousemap…".into(), Command::OpenMousemap),
            ("Edit Tab Menu…".into(), Command::OpenMenu(MenuId::Tab)),
            ("Edit Editor Menu…".into(), Command::OpenMenu(MenuId::Editor)),
            ("Edit File Tree Menu…".into(), Command::OpenMenu(MenuId::Tree)),
            ("Edit Widget Menu…".into(), Command::OpenMenu(MenuId::Widget)),
            ("Edit Status Line Menu…".into(), Command::OpenMenu(MenuId::Status)),
            ("Edit File Tree Order Menu…".into(), Command::OpenMenu(MenuId::Order)),
            ("Edit Input Menu…".into(), Command::OpenMenu(MenuId::Field)),
        ];
        for width in OFFERED_WIDTHS {
            out.push((format!("Tab Width: {width}"), Command::SetTabWidth(width)));
            out.push((format!("Tab Width for This Syntax: {width}"), Command::SetSyntaxTabWidth { syntax: None, width: Some(width) }));
        }
        out.extend(AutoEdits::GROUPS.iter().copied().flatten().map(|setting| {
            (format!("{} Here", AutoEdits::caption(setting)), Command::ToggleAutoEdit { syntax: None, setting: (*setting).into() })
        }));
        // The rest of the files, which have no command of their own.
        let opened: Vec<&str> = out.iter().filter_map(|(_, command)| command.user_file()).collect();
        let others = crate::user::BUILT_IN.iter().filter(|file| !opened.contains(&file.name));
        out.extend(others.map(|file| (format!("Edit {}…", file.caption), Command::OpenUserFile(file.name))).collect::<Vec<_>>());
        out.extend(shelf::Choice::ALL.map(|choice| (choice.title().into(), Command::ShelfChoice(choice))));
        out.extend(
            StatusItem::ALL
                .iter()
                .map(|item| (format!("Toggle on Status Line: {}", item.caption()), Command::ToggleStatusItem(*item))),
        );
        out.extend(
            crate::user::BUILT_IN
                .iter()
                .map(|file| (format!("Default {}", file.caption), Command::OpenDefault(file.name))),
        );
        out.extend([
            ("Reload Settings".into(), Command::ReloadSettings),
            (
                "Restore Default Config…".into(),
                Command::RestoreDefaultConfig,
            ),
        ]);
        // The Git menu, which is a table in `git::Op` for the same reason the
        // languages are one below: the operations, their captions and the argv
        // they become belong together, and this list reads that one.
        out.extend(
            crate::git::Op::catalogue()
                .into_iter()
                .map(|(caption, op)| (format!("Git: {caption}"), Command::Git(op))),
        );
        out.push(("Git: Cancel".into(), Command::CancelGit));
        // The languages, which is the one part of the list that is a table
        // somewhere else. Bounded by the enum, like everything here.
        out.extend(
            Language::ALL
                .iter()
                .map(|language| (format!("Language: {}", language.name()), Command::SetLanguage(*language))),
        );
        out
    }

    /// The caption the palette lists this command under, if it lists it at
    /// all — and the way back from one.
    ///
    /// A caption rather than a `parse` name, because the thing being written
    /// down is *a row of the palette*: the round trip has to land on the entry
    /// the user picked, and the catalogue is what has entries. A command that
    /// is not in it — a line number typed into the palette — has no caption,
    /// so nothing is written and the palette opens at the top, which is where
    /// it would have opened anyway. Both directions scan the catalogue, which
    /// is a fixed list built the same way for the palette itself.
    pub fn caption(&self) -> Option<String> {
        Command::catalogue()
            .into_iter()
            .find(|(_, command)| command == self)
            .map(|(caption, _)| caption)
    }

    /// The command a caption names, or `None` when nothing is listed under it
    /// — a session written by a build that spelled the entry differently, or
    /// by one that had a command this build does not.
    pub fn by_caption(caption: &str) -> Option<Command> {
        Command::catalogue()
            .into_iter()
            .find(|(name, _)| name == caption)
            .map(|(_, command)| command)
    }

    /// What the view the keyboard is in has said about how it draws — and
    /// `None` when there is no view, which is what leaves a switch about a
    /// view unticked in a window with nothing open.
    fn view_pref(
        state: &AppState,
        view: Option<TabId>,
        read: fn(&crate::user::session::ViewPrefs, &crate::user::settings::Settings) -> bool,
    ) -> Option<bool> {
        let view = state.views.get(&view?)?;
        Some(read(&view.prefs, state.settings_for(state.syntax_of(view.doc))))
    }

    /// What this row says when what it will do depends on what is under the
    /// carets — the line and block comment toggles, which comment, uncomment,
    /// or swap one style for the other.
    ///
    /// `None`, for every other command and whenever the answer is not clear,
    /// is the caption the menu file gave. So a menu is still what the file
    /// says: this replaces the words on two rows with what those two rows are
    /// about to do, and never invents a row or hides one.
    pub fn caption_for(&self, state: &AppState, target: &Target) -> Option<String> {
        let view = match target {
            // The view that was clicked, which is not always the one that had
            // the keyboard a moment ago.
            Target::Char { view, .. } => Some(*view),
            _ => state.focus(),
        }?;
        match self {
            Command::ToggleComment => state.comment_caption(view, false),
            Command::ToggleBlockComment => state.comment_caption(view, true),
            _ => None,
        }
    }

    /// The user's file this opens, for those that do nothing else.
    fn user_file(&self) -> Option<&'static str> {
        Some(match self {
            Command::OpenSettings => crate::user::SETTINGS,
            Command::OpenEditorSettings => crate::user::EDITOR,
            Command::OpenOsSettings => crate::user::SETTINGS_OS,
            Command::OpenOsEditorSettings => crate::user::EDITOR_OS,
            Command::OpenKeymap => crate::user::KEYMAP,
            Command::OpenOsKeymap => crate::user::KEYMAP_OS,
            Command::OpenMousemap => crate::user::MOUSEMAP,
            Command::OpenTheme => crate::user::THEME,
            Command::OpenColors => crate::user::COLORS,
            Command::OpenColorsLight => crate::user::COLORS_LIGHT,
            Command::OpenMenu(id) => id.file_name(),
            Command::OpenUserFile(name) => name,
            _ => return None,
        })
    }

    /// Whether this command is a *switch*, and which way it is set.
    ///
    /// `None` is the ordinary case of a command that does something rather
    /// than being on or off; `Some` puts a tick in front of the entry in a
    /// menu, so "Language Tool" reads as a checkbox instead of as a verb
    /// whose current state you have to remember.
    pub fn checked(&self, state: &AppState, target: &Target) -> Option<bool> {
        let view = state.focus();
        Some(match self {
            Command::ToggleTabPin => match self.to_action_for(state, target)? {
                Action::PinTabs { tabs, .. } => state.are_pinned(&tabs),
                _ => return None,
            },
            Command::ToggleFollowFile => match self.to_action_for(state, target)? {
                Action::ToggleFollowFile(doc) => !state.docs.get(doc)?.is_held,
                _ => return None,
            },
            Command::ToggleLanguageTool => state.language_tool.enabled,
            // Shown the way round the caption reads: ticked means this file is
            // being checked, which is the default and the common case.
            Command::ToggleFileChecked => {
                let path = view
                    .and_then(|v| state.views.get(&v))
                    .and_then(|v| state.docs.get(v.doc))
                    .and_then(|d| d.path.as_deref())?;
                !state.language_tool.skips_file(path)
            }
            // The same, one step out: ticked means files of this syntax are
            // read at all, which is the answer the file's own is inside of.
            Command::ToggleSyntaxChecked => {
                let syntax = view
                    .and_then(|v| state.views.get(&v))
                    .and_then(|v| state.docs.get(v.doc))
                    .and_then(|d| d.syntax.clone())?;
                state.language_tool.checks_syntax(Some(&syntax))
            }
            // Ticked means this language still does it, which is the default
            // and the way the caption reads.
            Command::ToggleAutoEdit { syntax, setting } => {
                let syntax = match syntax {
                    Some(syntax) => syntax.clone(),
                    None => state.active_doc().and_then(|doc| doc.syntax.as_deref())?.to_string(),
                };
                state.settings_for(Some(&syntax)).auto_edits().get(setting)?
            }
            Command::ToggleSyntaxFormat { syntax } => state.format_settings.is_on_save(Some(&about(state, syntax)?)),
            Command::ToggleSyntaxWrap { syntax } => {
                state.settings_for(Some(&about(state, syntax)?)).word_wrap
            }
            Command::ToggleSyntaxStickyHeaders { syntax } => {
                state.settings_for(Some(&about(state, syntax)?)).sticky_headers
            }
            Command::ToggleSidebar => state.sidebar_visible(),
            Command::ToggleFolding => Self::view_pref(state, view, crate::user::session::ViewPrefs::folding)?,
            Command::ToggleStickyHeaders => {
                Self::view_pref(state, view, crate::user::session::ViewPrefs::sticky_headers)?
            }
            Command::ToggleMinimap => {
                Self::view_pref(state, view, crate::user::session::ViewPrefs::minimap)?
            }
            Command::ToggleMinimapScrollbar => state.settings().minimap_scrollbar,
            Command::ToggleCurrentLine => {
                Self::view_pref(state, view, crate::user::session::ViewPrefs::current_line)?
            }
            Command::ToggleWhitespace => {
                Self::view_pref(state, view, crate::user::session::ViewPrefs::show_whitespace)?
            }
            Command::ToggleInlayHints => Self::view_pref(state, view, crate::user::session::ViewPrefs::inlay_hints)?,
            Command::ToggleSemanticColors => {
                Self::view_pref(state, view, crate::user::session::ViewPrefs::semantic_colors)?
            }
            Command::ToggleChanges => Self::view_pref(state, view, crate::user::session::ViewPrefs::show_changes)?,
            Command::ToggleIndentGuides => {
                Self::view_pref(state, view, crate::user::session::ViewPrefs::indent_guides)?
            }
            Command::ToggleScrollPastEnd => state.settings().scroll_past_end,
            Command::ToggleGutter => Self::view_pref(state, view, crate::user::session::ViewPrefs::show_gutter)?,
            Command::ToggleLineNumbers => {
                Self::view_pref(state, view, crate::user::session::ViewPrefs::show_line_numbers)?
            }
            Command::ToggleSmoothScrolling => state.settings().smooth_scrolling,
            Command::ToggleTreeStickyParents => state.settings().tree_sticky_parents,
            Command::TreeOrder(order) => state.settings().tree_order == *order,
            Command::ToggleTreeFoldersFirst => state.settings().tree_folders_first,
            Command::ToggleTreeNumbers => state.settings().tree_natural_numbers,
            Command::ToggleStatusItem(item) => item.shown(state.settings()),
            Command::CaretStyle(style) => state.settings().caret_style == *style,
            Command::ToggleWordWrap => Self::view_pref(state, view, crate::user::session::ViewPrefs::word_wrap)?,
            _ => return None,
        })
    }

    pub fn parse(name: &str, args: &Value) -> Result<Command, String> {
        let number = |key: &str, default: f64| -> Result<f32, String> {
            match args.get(key) {
                None => Ok(default as f32),
                Some(Value::Number(n)) => Ok(n.as_f64().unwrap_or(default) as f32),
                Some(other) => Err(format!("`{key}` must be a number, got {other}")),
            }
        };
        let integer = |key: &str, default: i64| -> Result<isize, String> {
            match args.get(key) {
                None => Ok(default as isize),
                Some(Value::Number(n)) => Ok(n.as_i64().unwrap_or(default) as isize),
                Some(other) => Err(format!("`{key}` must be a number, got {other}")),
            }
        };
        let flag = |key: &str| -> Result<bool, String> {
            match args.get(key) {
                None => Ok(false),
                Some(Value::Bool(b)) => Ok(*b),
                Some(other) => Err(format!("`{key}` must be true or false, got {other}")),
            }
        };
        let string = |key: &str| -> Result<String, String> {
            match args.get(key) {
                Some(Value::String(s)) => Ok(s.to_lowercase()),
                Some(other) => Err(format!("`{key}` must be a string, got {other}")),
                None => Err(format!("`{name}` needs a `{key}` argument")),
            }
        };

        Ok(match name {
            "none" => Command::None,

            "new_file" => Command::NewFile,
            "open_file" => Command::OpenFile,
            "open_folder" => Command::OpenFolder,
            "add_folder" | "load_folder" => Command::AddFolder,
            "recent_folders" | "recent_folder" => Command::RecentFolders,
            "clear_missing_folders" => Command::ClearMissingFolders,
            "edit_folders" | "open_folders" => Command::EditFolders,
            "open_in_new_window" => Command::OpenInNewWindow,
            "new_window" => Command::NewWindow,
            "close_window" => Command::CloseWindow,
            "toggle_fullscreen" => Command::ToggleFullscreen,
            "minimize_window" | "minimize" => Command::MinimizeWindow,
            "maximize_window" | "maximize" => Command::MaximizeWindow,
            "save" => Command::Save,
            "save_without_formatting" | "save_no_format" => Command::SaveNoFormat,
            "save_as" => Command::SaveAs,
            "save_all" => Command::SaveAll,
            "close_tab" => Command::CloseTab,
            "close_other_tabs" => Command::CloseOtherTabs { force: false },
            "close_other_tabs_forced" => Command::CloseOtherTabs { force: true },
            "close_all_tabs" => Command::CloseAllTabs,
            "toggle_tab_pin" | "pin_tab" => Command::ToggleTabPin,
            "undo_close_tab" | "reopen_closed_tab" => Command::ReopenClosedTab,
            "clone_tab" | "clone" => Command::CloneTab,
            "tear_off_tab" | "move_tab_to_new_window" => Command::TearOffTab,
            "drop_tab" => Command::DropTab,
            // Two names, one operation: you *revert* a file you edited and
            // *reload* one that changed under you, and both re-read the disk.
            "reload" | "revert" => Command::Reload,
            "next_tab" => Command::NextTab,
            "prev_tab" => Command::PrevTab,
            "select_tab" | "goto_tab" => Command::SelectTab(integer("index", 1)?),
            "move_tab" => Command::MoveTab(integer("by", 1)?),
            "move_tab_left" => Command::MoveTab(-1),
            "move_tab_right" => Command::MoveTab(1),
            "split_right" => Command::Split(groups::Edge::Right),
            "split_down" => Command::Split(groups::Edge::Down),
            "split_left" => Command::Split(groups::Edge::Left),
            "split_up" => Command::Split(groups::Edge::Up),
            "move_tab_to_split" => Command::TabToSplit(integer("by", 1)?),
            "focus_split" => Command::FocusSplit(integer("by", 1)?),
            "scroll_tabs" => Command::ScrollTabs(number("by", 1.0)?),
            "scroll_tabs_left" => Command::ScrollTabs(-2.0),
            "scroll_tabs_right" => Command::ScrollTabs(2.0),
            "quit" => Command::Quit,

            "open" => Command::Open,
            "os_open" | "open_with_os" | "run" => Command::OsOpen,
            "open_with" | "open_with_app" => Command::OpenWith,
            "open_in_browser" => Command::OpenInBrowser,
            "run_tool" => Command::RunTool {
                name: match args.get("name") {
                    None => None,
                    Some(Value::String(name)) => Some(name.clone()),
                    Some(other) => return Err(format!("`name` must be a tool's name, got {other}")),
                },
            },
            "compare_files" | "compare" | "diff_files" => Command::Compare,
            "compare_with" => Command::CompareWith,
            "reveal" => Command::Reveal,
            "add_folder_here" => Command::AddFolderHere,
            "promote" | "add_folder_to_sidebar" => Command::Promote,
            "unpromote" | "remove_folder_from_sidebar" => Command::Unpromote,
            "copy_path" => Command::CopyPath,
            "copy_relative_path" => Command::CopyRelativePath,
            "copy_name" => Command::CopyName,
            "locate" | "reveal_in_tree" => Command::Locate,
            "select_path" | "select_file" => Command::Select(SelectMode::Replace),
            "toggle_path_selection" | "add_to_selection" => Command::Select(SelectMode::Toggle),
            "extend_path_selection" | "select_to" => Command::Select(SelectMode::Range),
            "toggle_dir" | "toggle_folder" => Command::ToggleDir,
            // `by` is a direction, not a distance: a row is a row, and paging
            // is a different question from stepping.
            "tree_move" => Command::TreeMove {
                back: integer("by", 1)? < 0,
                extend: flag("extend")?,
            },
            "tree_expand" | "tree_in" => Command::TreeExpand,
            "tree_collapse" | "tree_out" => Command::TreeCollapse,
            "tree_open" => Command::TreeOpen,
            "tree_select_all" => Command::TreeSelectAll,
            "focus_sidebar" | "focus_tree" => {
                Command::Focus(crate::state::window::Pane::Sidebar)
            }
            "focus_editor" => Command::Focus(crate::state::window::Pane::Editor),
            "new_file_here" => Command::NewFileHere,
            "new_folder_here" => Command::NewFolderHere,
            "rename" => Command::Rename,
            "duplicate" => Command::Duplicate,
            "delete" => Command::Delete,
            "cut_files" => Command::ClipboardFiles(ClipOp::Cut),
            "copy_files" => Command::ClipboardFiles(ClipOp::Copy),
            "paste_files" => Command::ClipboardFiles(ClipOp::Paste),
            // No `syntax` argument means "work it out again", which is the
            // only way back once a file has been told what it is.
            "set_syntax" => Command::SetSyntax(match args.get("syntax") {
                None | Some(Value::Null) => None,
                Some(Value::String(name)) => Some(name.clone()),
                Some(other) => return Err(format!("`syntax` must be a string, got {other}")),
            }),
            "pin_syntax" => Command::PinSyntax(match args.get("syntax") {
                None | Some(Value::Null) => None,
                Some(Value::String(name)) => Some(name.clone()),
                Some(other) => return Err(format!("`syntax` must be a string, got {other}")),
            }),
            "set_language" => {
                let id = string("language")?;
                Command::SetLanguage(
                    Language::from_id(&id).ok_or_else(|| format!("unknown language `{id}`"))?,
                )
            }

            "toggle_sidebar" => Command::ToggleSidebar,
            "toggle_minimap" => Command::ToggleMinimap,
            "toggle_minimap_scrollbar" | "minimap_scrollbar" => Command::ToggleMinimapScrollbar,
            "toggle_current_line" | "current_line" => Command::ToggleCurrentLine,
            "toggle_whitespace" | "show_whitespace" => Command::ToggleWhitespace,
            "toggle_inlay_hints" | "inlay_hints" => Command::ToggleInlayHints,
            "toggle_semantic_colors" | "semantic_colors" => Command::ToggleSemanticColors,
            "toggle_changes" => Command::ToggleChanges,
            "toggle_indent_guides" | "indent_guides" => Command::ToggleIndentGuides,
            "toggle_scroll_past_end" | "scroll_past_end" => Command::ToggleScrollPastEnd,
            "toggle_gutter" | "gutter" => Command::ToggleGutter,
            "toggle_line_numbers" | "line_numbers" => Command::ToggleLineNumbers,
            "toggle_smooth_scrolling" | "smooth_scrolling" => Command::ToggleSmoothScrolling,
            "toggle_sticky_folders" | "sticky_folders" | "tree_sticky_parents" => {
                Command::ToggleTreeStickyParents
            }
            "tree_order" => Command::TreeOrder(match string("by")?.as_str() {
                "name" => TreeOrder::Name,
                "extension" => TreeOrder::Extension,
                "modified" => TreeOrder::Modified,
                other => return Err(format!("the file tree has no order called `{other}`")),
            }),
            "toggle_tree_folders_first" => Command::ToggleTreeFoldersFirst,
            "toggle_tree_natural_numbers" => Command::ToggleTreeNumbers,
            "toggle_status_item" => {
                let wanted = string("item")?;
                let item = StatusItem::ALL.iter().find(|item| item.name() == wanted);
                Command::ToggleStatusItem(*item.ok_or_else(|| format!("nothing on the status line is called `{wanted}`"))?)
            }
            "caret_style" => Command::CaretStyle(match string("style")?.as_str() {
                "thin" | "hairline" => CaretStyle::Thin,
                "line" | "bar" | "beam" => CaretStyle::Line,
                "block" => CaretStyle::Block,
                "underline" | "underscore" => CaretStyle::Underline,
                other => return Err(format!("unknown caret style `{other}`")),
            }),
            "toggle_word_wrap" | "word_wrap" => Command::ToggleWordWrap,
            "find" | "find_and_replace" | "find_replace" | "find_in_file" => Command::FindInFile,
            "find_next" | "find_under" => Command::FindNext,
            "find_previous" | "find_prev" | "find_under_prev" => Command::FindPrevious,
            "replace_next" | "replace" => Command::ReplaceNext,
            "shelf_whole_word" | "whole_word" => Command::ShelfWholeWord,
            "shelf_regex" | "find_regex" => Command::ShelfRegex,
            "shelf_context" | "find_context" => Command::ShelfContext,
            "shelf_choice" | "find_choice" => {
                let name = string("choice")?;
                Command::ShelfChoice(shelf::Choice::from_name(&name).ok_or_else(|| format!("unknown choice `{name}`"))?)
            }
            "shelf_in_selection" | "find_in_selection" => Command::ShelfInSelection,
            "shelf_preserve_case" | "preserve_case" => Command::ShelfPreserveCase,
            "shelf_history_older" | "shelf_history_previous" => Command::ShelfHistoryOlder,
            "shelf_line_break" => Command::ShelfLineBreak,
            "shelf_history_newer" | "shelf_history_next" => Command::ShelfHistoryNewer,
            "find_in_files" | "search_in_files" => Command::Find,
            "find_files_named" | "find_files" => Command::FindFilesNamed,
            "shelf_case" | "find_files_case" => Command::ShelfCase,
            "shelf_mode" | "find_files_mode" => Command::ShelfMode(match string("mode")?.as_str() {
                "plain" | "substring" | "text" => shelf::Match::Plain,
                "regex" | "regexp" => shelf::Match::Regex,
                "fuzzy" => shelf::Match::Fuzzy,
                other => return Err(format!("unknown match mode `{other}`")),
            }),
            "replace_all" => Command::ReplaceAll,
            "sidebar_side" => Command::SidebarSide(match string("side")?.as_str() {
                "left" => Side::Left,
                "right" => Side::Right,
                other => return Err(format!("unknown side `{other}`")),
            }),
            "refresh_tree" => Command::RefreshTree,

            "adjust_zoom" => Command::AdjustZoom(number("delta", 0.1)?),
            "set_zoom" => Command::SetZoom(number("zoom", 1.0)?),
            "adjust_font_size" => Command::AdjustFontSize(number("delta", 1.0)?),
            "set_font_size" => Command::SetFontSize(number("size", 14.0)?),

            "undo" => Command::Undo,
            "redo" => Command::Redo,
            "select_all" => Command::SelectAll,
            "toggle_comment" => Command::ToggleComment,
            "toggle_block_comment" => Command::ToggleBlockComment,
            "indent" => Command::Indent,
            "move" => Command::Move {
                by: match string("by")?.as_str() {
                    "characters" => Step::Characters,
                    "words" => Step::Words,
                    "lines" => Step::Lines,
                    "pages" => Step::Pages,
                    other => {
                        return Err(format!(
                            "`by` is characters, words, lines or pages, not `{other}`"
                        ))
                    }
                },
                forward: flag("forward")?,
                extend: flag("extend")?,
            },
            "move_to" => Command::MoveTo {
                to: match string("to")?.as_str() {
                    "bol" | "line_start" => Edge::LineStart,
                    "eol" | "line_end" => Edge::LineEnd,
                    "bof" | "doc_start" => Edge::DocStart,
                    "eof" | "doc_end" => Edge::DocEnd,
                    other => return Err(format!("`to` is bol, eol, bof or eof, not `{other}`")),
                },
                extend: flag("extend")?,
            },
            "left_delete" | "backspace" => Command::LeftDelete,
            "right_delete" => Command::RightDelete,
            "newline" | "insert_newline" => Command::Newline,
            "outdent" => Command::Outdent,
            "cut" => Command::Cut,
            "copy" => Command::Copy,
            "paste" => Command::Paste,
            "paste_and_indent" => Command::PasteAndIndent,
            "paste_plain" => Command::PastePlain,
            "duplicate_line" | "duplicate_lines" => Command::DuplicateLine,
            "delete_line" | "delete_lines" => Command::DeleteLine,
            "sort_lines" => Command::SortLines,
            "swap_quotes" => Command::SwapQuotes,
            "close_tag" => Command::CloseTag,
            "move_line_up" | "move_lines_up" => Command::MoveLines { down: false },
            "move_line_down" | "move_lines_down" => Command::MoveLines { down: true },
            "transpose" | "transpose_chars" => Command::Transpose(Transpose::Chars),
            "transpose_words" => Command::Transpose(Transpose::Words),
            "transpose_lines" => Command::Transpose(Transpose::Lines),
            "join_lines" => Command::JoinLines,
            "take_mine" | "take_ours" => Command::ResolveConflict(Keep::Mine),
            "take_theirs" => Command::ResolveConflict(Keep::Theirs),
            "take_both" => Command::ResolveConflict(Keep::Both),
            "delete_word" => Command::DeleteWord { forward: flag("forward")?, part: flag("sub_words")? },
            "delete_to_line_start" | "delete_to_hard_bol" => Command::DeleteToLine { end: false },
            "delete_to_line_end" | "delete_to_hard_eol" => Command::DeleteToLine { end: true },
            "insert_numbers" => Command::InsertNumbers {
                start: integer("start", 1)?,
                step: integer("step", 1)?,
            },
            // Not `string`, which lowercases: a component's tag keeps its capitals.
            "wrap_in_tag" | "wrap_with_tag" => Command::WrapInTag(match args.get("tag") {
                None => "p".into(),
                Some(Value::String(tag)) if !tag.trim().is_empty() => tag.trim().to_string(),
                Some(other) => return Err(format!("`tag` must be a tag name, got {other}")),
            }),
            "scroll_lines" => Command::ScrollLines(number("amount", 1.0)?),
            "center_caret" | "show_at_center" => Command::CenterCaret,
            "fold" => Command::Fold,
            "unfold" => Command::Unfold,
            "toggle_fold" => Command::ToggleFold,
            "toggle_fold_inside" => Command::ToggleFoldInside,
            "unfold_all" => Command::UnfoldAll,
            "fold_level" => Command::FoldLevel(usize::try_from(integer("level", 1)?).ok().filter(|level| *level > 0).ok_or("`level` counts from 1")?),
            "next_diagnostic" | "next_problem" => {
                Command::NextDiagnostic { severity: None, back: false }
            }
            "prev_diagnostic" | "prev_problem" => {
                Command::NextDiagnostic { severity: None, back: true }
            }
            "next_overload" => Command::TurnOverload { back: false },
            "prev_overload" => Command::TurnOverload { back: true },
            "next_error" => Command::NextDiagnostic { severity: Some(Severity::Error), back: false },
            "prev_error" => Command::NextDiagnostic { severity: Some(Severity::Error), back: true },
            "next_warning" => {
                Command::NextDiagnostic { severity: Some(Severity::Warning), back: false }
            }
            "prev_warning" => {
                Command::NextDiagnostic { severity: Some(Severity::Warning), back: true }
            }
            "next_notice" => Command::NextDiagnostic { severity: Some(Severity::Info), back: false },
            "prev_notice" => Command::NextDiagnostic { severity: Some(Severity::Info), back: true },
            "show_problems" | "problems" => Command::ShowProblems,
            "check_project" => Command::CheckProject,
            "next_misspelling" => Command::NextMisspelling { back: false },
            "prev_misspelling" => Command::NextMisspelling { back: true },
            "toggle_folding" | "folding" => Command::ToggleFolding,
            "toggle_sticky_headers" | "sticky_headers" => Command::ToggleStickyHeaders,
            "select_line" | "select_lines" => Command::SelectLine { add: flag("add")? },
            "select_word" => Command::SelectWord { add: flag("add")? },
            "select_next_occurrence" | "find_under_expand" => {
                Command::SelectOccurrence(Occurrence::Next)
            }
            "select_previous_occurrence" | "select_prev_occurrence" => {
                Command::SelectOccurrence(Occurrence::Previous)
            }
            "select_all_occurrences" | "find_all_under" => {
                Command::SelectOccurrence(Occurrence::All)
            }
            "skip_occurrence" | "find_under_expand_skip" => {
                Command::SelectOccurrence(Occurrence::Skip)
            }
            "place_cursor" | "move_cursor_to" => Command::PlaceCursor,
            "extend_cursor" | "extend_selection" => Command::ExtendCursor,
            "extend_cursor_lines" | "extend_selection_lines" => Command::ExtendCursorLines,
            "add_caret" | "add_cursor" | "toggle_caret" => Command::AddCaret,
            "add_caret_above" | "add_cursor_above" => Command::AddCaretVertical { down: false },
            "add_caret_below" | "add_cursor_below" => Command::AddCaretVertical { down: true },
            "collapse_carets" | "single_caret" | "single_cursor" => Command::CollapseCarets,
            "show_menu" | "context_menu" => Command::ShowMenu,
            "paste_selection" => Command::PasteSelection,
            "split_into_lines" | "split_selection_into_lines" => Command::SplitIntoLines,
            "invert_selection" => Command::InvertSelection,
            "navigate_back" | "go_back" | "jump_back" => Command::Navigate {
                back: true,
                across_files: flag("across_files")?,
                edits: false,
            },
            "navigate_forward" | "go_forward" | "jump_forward" => Command::Navigate {
                back: false,
                across_files: flag("across_files")?,
                edits: false,
            },
            "last_edit" | "goto_last_edit" | "go_to_last_edit" => Command::Navigate {
                back: true,
                across_files: false,
                edits: true,
            },
            "goto_line" | "go_to_line" => Command::GotoLine(integer("line", 1)?),
            "goto_line_prompt" | "go_to_line_prompt" | "ask_line" => Command::GotoLinePrompt,
            "goto_symbol" | "go_to_symbol" | "symbols" => Command::GotoSymbol,
            "goto_symbol_in_project" | "workspace_symbols" => Command::GotoSymbolInProject,
            "switch_file" | "switch_companion" => Command::SwitchCompanion,
            "compare_with_disk" | "compare_with_saved" => Command::CompareWithDisk,
            "open_log_file" => Command::OpenLogFile,
            "show_log" | "show_console" | "console" => Command::ShowLog,
            "stop_task" | "cancel_task" => Command::StopTask,
            "show_outline" | "outline" => Command::ShowOutline,
            "goto_anything" | "show_overlay" => Command::GotoAnything {
                prefix: match args.get("text") {
                    None => String::new(),
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => return Err(format!("`text` must be a string, got {other}")),
                },
            },
            "expand_selection" => Command::ExpandSelection,
            "shrink_selection" => Command::ShrinkSelection,
            "reopen_with_encoding" | "save_with_encoding" => {
                let named = match args.get("encoding") {
                    None => None,
                    Some(Value::String(label)) => match crate::state::encoding::named(label) {
                        Some(enc) => Some(enc.name().to_string()),
                        None => return Err(format!("no encoding called {label}")),
                    },
                    Some(other) => return Err(format!("`encoding` must be an encoding's name, got {other}")),
                };
                match name {
                    "reopen_with_encoding" => Command::ReopenWithEncoding(named),
                    _ => Command::SaveWithEncoding(named),
                }
            }
            "stage_hunk" => Command::StageHunk,
            "revert_hunk" | "revert_modification" => Command::RevertHunk,
            "open_link" | "open_url" => Command::OpenLink,
            "open_under_cursor" | "open_path_under_cursor" | "open_file_under_cursor" => {
                Command::OpenUnderCursor
            }
            "show_scope" | "show_scope_name" | "scope" => Command::ShowScope,
            "pick_scope_color" | "pick_scope_colour" => Command::PickScopeColor,

            "toggle_language_tool" | "language_tool" | "toggle_spellcheck" => {
                Command::ToggleLanguageTool
            }
            "install_language_tool" => Command::InstallLanguageTool,
            "uninstall_language_tool" => Command::UninstallLanguageTool,
            "pick_color" | "color_picker" => Command::PickColor,
            "show_report" | "correction_report" | "spelling_report" => Command::ShowReport,
            "apply_correction" | "apply_suggestion" | "fix_spelling" => Command::ApplyCorrection {
                index: integer("index", 0)?.max(0) as usize,
            },
            "ignore_word" => Command::IgnoreWord,
            "ignore_rule" => Command::IgnoreRule,
            "toggle_file_checked" | "skip_file" => Command::ToggleFileChecked,
            "toggle_follow_file" => Command::ToggleFollowFile,
            "show_emoji" => Command::ShowEmoji,
            "zoom_picture" => Command::ZoomPicture(number("delta", 1.0)?),
            "fit_picture" => Command::FitPicture,
            "toggle_syntax_checked" | "skip_syntax" => Command::ToggleSyntaxChecked,
            "skip_scope" | "stop_checking_scope" => Command::SkipScope,
            "indent_using_tabs" => Command::SetIndent { tabs: true },
            "indent_using_spaces" => Command::SetIndent { tabs: false },
            "convert_indent_to_tabs" => Command::ConvertIndent { tabs: true },
            "convert_indent_to_spaces" => Command::ConvertIndent { tabs: false },
            "set_tab_width" => Command::SetTabWidth((integer("width", 4)?.max(0) as usize).clamp(*TAB_WIDTHS.start(), *TAB_WIDTHS.end())),
            "set_line_ending" | "line_endings" => Command::SetLineEnding(
                match string("ending")?.to_ascii_lowercase().as_str() {
                    "lf" | "unix" | "linux" => crate::state::document::LineEnding::Lf,
                    "crlf" | "windows" | "dos" => crate::state::document::LineEnding::Crlf,
                    "cr" | "mac" => crate::state::document::LineEnding::Cr,
                    other => return Err(format!("no line ending is called `{other}`")),
                },
            ),

            // Every position query is the same command with a different name.
            "hover" | "show_hover" | "show_type" => Command::Hover,
            "signature_help" | "show_signature" => Command::SignatureHelp,
            "rename_symbol" | "rename_at_caret" => Command::RenameSymbol,
            "code_actions" | "code_action" | "quick_fix" => Command::CodeActions,
            "format" | "format_document" | "format_selection" => Command::Format,
            "format_on_save_toggle" | "toggle_format_on_save" => Command::FormatOnSaveToggle,
            "goto_definition" | "go_to_definition" => Command::Goto { kind: Ask::Definition },
            "goto_type_definition" | "go_to_type" | "goto_type" => Command::Goto { kind: Ask::TypeDefinition },
            "goto_implementation" | "go_to_implementation" => Command::Goto { kind: Ask::Implementation },
            "goto_declaration" | "go_to_declaration" => Command::Goto { kind: Ask::Declaration },
            "find_references" | "goto_references" | "references" => Command::Goto { kind: Ask::References },
            "find_callers" | "incoming_calls" => Command::Goto { kind: Ask::Callers },
            "find_callees" | "outgoing_calls" => Command::Goto { kind: Ask::Callees },
            "find_supertypes" | "supertypes" => Command::Goto { kind: Ask::Supertypes },
            "find_subtypes" | "subtypes" => Command::Goto { kind: Ask::Subtypes },
            "organize_imports" => Command::AskOfFile { kind: Ask::OrganizeImports },
            "add_missing_imports" => Command::AskOfFile { kind: Ask::AddImports },
            "fix_all" => Command::AskOfFile { kind: Ask::FixAll },
            "code_lenses" => Command::AskOfFile { kind: Ask::Lenses },
            "install_language_server" | "install_lsp" => Command::InstallLanguageServer,
            "pick_server" | "pick_language_server" => Command::PickServer(
                usize::try_from(integer("index", 0)?).map_err(|_| "`index` must not be negative".to_string())?,
            ),
            "choose_language_servers" => Command::ChooseLanguageServers,
            "restart_language_server" | "restart_lsp" => Command::RestartLanguageServer,
            "stop_language_server" | "stop_lsp" => Command::StopLanguageServer,
            "show_language_server_log" | "lsp_log" => Command::ShowLanguageServerLog,
            "update_syntaxes" | "update_syntax_definitions" => Command::UpdateSyntaxes,
            "run_shelf" | "run_what_the_shelf_offers" => Command::RunShelf,
            "stop_shelf" | "cancel_shelf" => Command::StopShelf,
            "dismiss_shelf" | "close_shelf" => Command::DismissShelf,
            "search_web" | "search_the_web" | "web_search" => Command::SearchWeb,
            "complete" | "autocomplete" | "show_completions" => Command::Complete,
            "completion_next" | "next_completion" => Command::CompletionMove { by: 1 },
            "completion_previous" | "previous_completion" => Command::CompletionMove { by: -1 },
            "accept_completion" | "insert_completion" => Command::AcceptCompletion,
            "cancel_completion" | "close_completions" => Command::CancelCompletion,
            "close_popup" => Command::ClosePopup { all: false },
            "close_popups" | "close_all_popups" => Command::ClosePopup { all: true },
            "uppercase" | "upper_case" => Command::Recase(Case::Upper),
            "lowercase" | "lower_case" => Command::Recase(Case::Lower),
            "title_case" | "titlecase" => Command::Recase(Case::Title),
            "camel_case" | "camelcase" => Command::Recase(Case::Camel),
            "snake_case" | "snakecase" => Command::Recase(Case::Snake),
            "kebab_case" | "kebabcase" => Command::Recase(Case::Kebab),

            "url_encode" | "encode_uri_component" => Command::Transform(Transform::UrlEncode),
            "url_decode" | "decode_uri_component" => Command::Transform(Transform::UrlDecode),
            "base64_encode" => Command::Transform(Transform::Base64Encode),
            "base64_decode" => Command::Transform(Transform::Base64Decode),
            "base64url_encode" | "base64_url_encode" => {
                Command::Transform(Transform::Base64UrlEncode)
            }
            "hex_encode" => Command::Transform(Transform::HexEncode),
            "hex_decode" => Command::Transform(Transform::HexDecode),
            "html_encode" | "html_escape" => Command::Transform(Transform::HtmlEncode),
            "html_decode" | "html_unescape" => Command::Transform(Transform::HtmlDecode),
            "json_escape" => Command::Transform(Transform::JsonEscape),
            "json_unescape" => Command::Transform(Transform::JsonUnescape),
            "md5" | "md5_hash" => Command::Transform(Transform::Md5),
            "sha1" | "sha1_hash" => Command::Transform(Transform::Sha1),
            "sha256" | "sha256_hash" => Command::Transform(Transform::Sha256),
            "sha512" | "sha512_hash" => Command::Transform(Transform::Sha512),
            "insert_uuid" | "uuid" => Command::InsertUuid,
            "crc32" | "crc32_checksum" => Command::Transform(Transform::Crc32),

            "command_palette" | "show_command_palette" | "commands" => Command::CommandPalette,
            "close_palette" | "close_command_palette" => Command::ClosePalette,
            "palette_move" => Command::PaletteMove {
                by: integer("by", 1)?,
                pages: flag("pages")?,
            },
            "palette_accept" => Command::PaletteAccept,

            "select_color_scheme" => Command::SelectColorScheme,
            "select_font" => Command::SelectFont,
            "select_window_title" => Command::SelectWindowTitle,
            "set_appearance" => Command::SetAppearance(match string("appearance")?.to_ascii_lowercase().as_str() {
                "light" => crate::user::settings::Appearance::Light,
                "system" => crate::user::settings::Appearance::System,
                "dark" => crate::user::settings::Appearance::Dark,
                other => return Err(format!("no appearance is called `{other}`")),
            }),
            "customize_color_scheme" | "customise_colour_scheme" => {
                Command::CustomizeColorScheme
            }
            "syntax" | "syntax_palette" | "set_syntax_palette" => Command::SyntaxPalette,
            "pin_syntax_palette" | "open_extension_as" => Command::PinSyntaxPalette,
            "set_syntax_indent" => Command::SetSyntaxIndent {
                syntax: syntax_argument(args)?,
                // No `tabs` at all is the language saying nothing, which is
                // what puts a file back on its own answer.
                tabs: match args.get("tabs") {
                    None | Some(Value::Null) => None,
                    Some(Value::Bool(tabs)) => Some(*tabs),
                    Some(other) => return Err(format!("`tabs` must be true or false, got {other}")),
                },
            },
            "set_syntax_tab_width" => Command::SetSyntaxTabWidth {
                syntax: syntax_argument(args)?,
                width: match args.get("width") {
                    None | Some(Value::Null) => None,
                    Some(Value::Number(n)) => Some(
                        (n.as_u64().ok_or_else(|| format!("`width` must be a whole number, got {n}"))? as usize)
                            .clamp(*TAB_WIDTHS.start(), *TAB_WIDTHS.end()),
                    ),
                    Some(other) => return Err(format!("`width` must be a number, got {other}")),
                },
            },
            "toggle_syntax_format_on_save" => Command::ToggleSyntaxFormat { syntax: syntax_argument(args)? },
            "toggle_syntax_wrap" => Command::ToggleSyntaxWrap { syntax: syntax_argument(args)? },
            "toggle_syntax_sticky_headers" => Command::ToggleSyntaxStickyHeaders { syntax: syntax_argument(args)? },
            "toggle_auto_edit" => Command::ToggleAutoEdit {
                syntax: syntax_argument(args)?,
                setting: match args.get("setting") {
                    Some(Value::String(setting)) => setting.clone(),
                    Some(other) => return Err(format!("`setting` must be a string, got {other}")),
                    None => return Err(format!("`{name}` needs a `setting` argument")),
                },
            },
            "acknowledgements" => Command::Acknowledgements,
            "save_settings" => Command::SaveSettings,
            "discard_settings" => Command::DiscardSettings,
            "reset_settings_page" => Command::ResetSettings,
            "open_settings" => Command::OpenSettings,
            "open_editor_settings" => Command::OpenEditorSettings,
            "open_os_settings" => Command::OpenOsSettings,
            "open_os_editor_settings" => Command::OpenOsEditorSettings,
            "open_theme" => Command::OpenTheme,
            "open_colors" | "open_colours" => Command::OpenColors,
            "open_colors_light" | "open_colours_light" => Command::OpenColorsLight,
            "open_keymap" => Command::OpenKeymap,
            "open_os_keymap" => Command::OpenOsKeymap,
            "open_mousemap" => Command::OpenMousemap,
            "open_menu" => Command::OpenMenu(match string("menu")?.as_str() {
                "tab" | "tabs" => MenuId::Tab,
                "editor" | "file" => MenuId::Editor,
                "tree" | "filetree" | "sidebar" => MenuId::Tree,
                "widget" | "popup" | "tooltip" => MenuId::Widget,
                "status" | "status_line" => MenuId::Status,
                "order" => MenuId::Order,
                "field" | "input" => MenuId::Field,
                other => return Err(format!("unknown menu `{other}`")),
            }),
            "open_default" | "open_user_file" => {
                let file = string("file")?;
                let file = crate::user::built_in(&file).ok_or_else(|| format!("nothing built in is called `{file}`"))?.name;
                match name {
                    "open_default" => Command::OpenDefault(file),
                    _ => Command::OpenUserFile(file),
                }
            }
            "settings" | "preferences" | "settings_window" => Command::Settings,
            "open_user_folder" => Command::OpenUserFolder,
            "reload_keymap" | "reload_settings" => Command::ReloadSettings,
            "restore_default_config" | "restore_defaults" | "reset_settings" => {
                Command::RestoreDefaultConfig
            }

            // Before the prefix arm below, which would otherwise take it for
            // an operation and not find one.
            "git_cancel" | "cancel_git" => Command::CancelGit,

            // The Git menu, by name. The list lives in `git::Op`, so an
            // operation added there is bindable here, listed in the palette and
            // available from a right-click without another arm in this match.
            git if git.starts_with("git_") => {
                let op = crate::git::Op::parse(git)
                    .ok_or_else(|| format!("unknown command `{git}`"))?;
                // A binding that fills the field in is a chord that does not
                // stop to ask — the same operation, already answered. Taken
                // raw rather than through `string`, which lowercases: a branch
                // name and a commit message are not ours to change.
                let filled = ["text", "message", "branch", "url", "to"]
                    .iter()
                    .find_map(|key| args.get(*key))
                    .and_then(|value| match value {
                        Value::String(text) => Some(text.clone()),
                        _ => None,
                    });
                match filled {
                    Some(text) => Command::Git(op.with_text(&text)),
                    None => Command::Git(op),
                }
            }

            other => return Err(format!("unknown command `{other}`")),
        })
    }

    /// Scale a relative command by how far the input moved. Anything absolute
    /// or discrete is unaffected: half a wheel notch still opens one file.
    pub fn scaled(&self, factor: f32) -> Command {
        match self {
            Command::AdjustZoom(delta) => Command::AdjustZoom(delta * factor),
            Command::ZoomPicture(delta) => Command::ZoomPicture(delta * factor),
            Command::AdjustFontSize(delta) => Command::AdjustFontSize(delta * factor),
            Command::ScrollTabs(by) => Command::ScrollTabs(by * factor),
            other => other.clone(),
        }
    }

    /// Resolve against the current state, with no target: what a keyboard
    /// chord or a menu bar entry does.
    pub fn to_action(&self, state: &AppState) -> Option<Action> {
        self.to_action_for(state, &Target::None)
    }

    /// What this does to several tabs. Nothing, for what is about one alone.
    fn for_tabs(&self, state: &AppState, tabs: &[TabId]) -> Option<Action> {
        let places = || tabs.iter().filter_map(|id| state.win().tabs.iter().position(|tab| tab.id == *id));
        Some(match self {
            Command::CloseAllTabs | Command::SaveAll => return self.to_action_for(state, &Target::Tab(places().next()?)),
            Command::CloseTab => Action::CloseTabs(tabs.to_vec()),
            Command::CloseOtherTabs { force } => Action::CloseOtherTabs { keep: tabs.to_vec(), force: *force },
            Command::ToggleTabPin => Action::PinTabs { tabs: tabs.to_vec(), is_pinned: !state.are_pinned(tabs) },
            Command::Split(edge) => Action::SplitTabs { tabs: tabs.to_vec(), beside: *state.win().groups_of(tabs).first()?, edge: *edge },
            Command::TabToSplit(by) => Action::TabsToGroup { tabs: tabs.to_vec(), group: split_after(state, *state.win().groups_of(tabs).first()?, *by)?, before: None },
            Command::TearOffTab if places().count() < state.win().tabs.len() => Action::TabsToNewWindow(tabs.to_vec()),
            // Those that are not saved. One without a file asks where it goes.
            Command::Save | Command::SaveNoFormat => {
                let is_due = |index: &usize| state.doc_of(state.win().tabs[*index].id).is_some_and(|doc| doc.is_dirty() && !doc.read_only && doc.commit.is_none() && doc.linked.is_none());
                Action::Each(places().filter(is_due).map(|index| Action::SaveTab { index, format: *self == Command::Save }).collect())
            }
            Command::Reload => Action::Each(places().map(Action::ReloadTab).collect()),
            Command::Git(_) => {
                let paths: Vec<PathBuf> = tabs.iter().filter_map(|tab| state.doc_of(*tab)?.path.clone()).collect();
                return (!paths.is_empty()).then(|| self.to_action_for(state, &Target::Paths(paths)))?;
            }
            _ => return None,
        })
    }

    /// What it does in a box, where that is not what it does anywhere. Nothing to
    /// do is an empty `Each`, which a menu greys.
    fn for_field(&self, state: &AppState, field: &Field) -> Option<Action> {
        let when = |can: bool, action: Action| if can { action } else { Action::Each(Vec::new()) };
        Some(match self {
            Command::Cut => when(field.has_selection, Action::Clipboard(ClipOp::Cut)),
            Command::Copy => when(field.has_selection, Action::Clipboard(ClipOp::Copy)),
            Command::Paste => Action::Clipboard(ClipOp::Paste),
            Command::SelectAll => Action::SelectField(field.id),
            Command::SearchWeb => when(!field.words.trim().is_empty(), Action::OsOpenUrl(state.web_search_url(&field.words))),
            _ => return None,
        })
    }

    /// Resolve against the current state and what was right-clicked. `None`
    /// means "nothing to do right now" — no active tab, no path to act on, or
    /// a deliberately unbound chord.
    pub fn to_action_for(&self, state: &AppState, target: &Target) -> Option<Action> {
        if let Target::Tabs(tabs) = target {
            return self.for_tabs(state, tabs);
        }
        if let Target::Field(field) = target
            && let Some(action) = self.for_field(state, field)
        {
            return Some(action);
        }
        // With the tab in front among those chosen, a key is about them all.
        if *target == Target::None
            && matches!(self, Command::CloseTab | Command::ToggleTabPin | Command::TearOffTab | Command::Split(_) | Command::TabToSplit(_))
            && let Some(Target::Tabs(tabs)) = state.win().active_tab.map(|index| state.win().tab_target(index))
        {
            return self.for_tabs(state, &tabs);
        }
        // A targeted command falls back to the active tab, so the same entry
        // works from a context menu and from the keyboard.
        let index = match target {
            Target::Tab(index) if *index < state.win().tabs.len() => Some(*index),
            _ => state.win().active_tab,
        };
        let tab = index.and_then(|i| state.win().tabs.get(i)).map(|t| t.id);
        // Which *view* an editing command acts on. Not the same question as
        // which tab: a popup is an editor too, and while one is up it is what
        // the keyboard belongs to. A command aimed at a named tab still means
        // that tab.
        let view = match target {
            Target::Tab(_) => tab,
            // A click acts on what was clicked, focused or not: clicking into
            // a popup that appeared on its own must not type into the tab
            // behind it.
            Target::Char { view, .. } => Some(*view),
            _ => state.focus(),
        };
        let edit = |op: EditOp| view.map(|tab| Action::Edit { tab, op });
        // The files a command acts on: the tree selection that was clicked,
        // else the clicked or active tab's document — one file, but the same
        // shape, so nothing downstream needs to know which it was.
        //
        // The *view* first, then the tab: the same menu entry hangs off a row
        // of the file tree and off the text of a file, and in the text the
        // thing pointed at is the view that was clicked — a popup showing
        // another file is that file, not the tab behind it. `tab` is the
        // fallback for a command resolved with nothing focused at all.
        let paths = || -> Vec<PathBuf> {
            match target {
                Target::Paths(paths) if !paths.is_empty() => paths.clone(),
                Target::Row(place) => vec![place.path.clone()],
                Target::Selection => state.tree().targets(),
                _ => view
                    .or(tab)
                    .and_then(|t| state.doc_of(t))
                    .and_then(|d| d.path.clone())
                    .into_iter()
                    .collect(),
            }
        };
        // The one file a command that cannot mean several acts on.
        let path = || -> Option<PathBuf> { paths().into_iter().next() };
        // The row that was clicked, when a click on the tree is what resolved
        // this command.
        let row = || -> Option<crate::state::filetree::Place> {
            match target {
                Target::Row(place) => Some(place.clone()),
                _ => None,
            }
        };
        // Same, as a non-empty list, or nothing to do.
        let some_paths = || -> Option<Vec<PathBuf>> {
            let paths = paths();
            (!paths.is_empty()).then_some(paths)
        };
        // The character that was pointed at, when a click is what resolved
        // this command. Nothing to do with the caret: a command that needs a
        // position and was not given one says so by returning `None`.
        let at = || -> Option<usize> {
            match target {
                Target::Char { pos, .. } => Some(*pos),
                _ => None,
            }
        };
        // The character a command about a *place in the text* acts on: the one
        // pointed at, and the caret when nothing was pointed at. The plain
        // `at` above stays for the commands that mean "nothing was pointed
        // at" literally.
        let at_or_caret = |view: TabId| -> Option<usize> {
            at().or_else(|| state.views.get(&view).map(|v| v.cursor()))
        };
        // Where a "new file here" lands: the folder itself, or the folder the
        // clicked file is in.
        // A row on screen was listed by its folder, unless it is a root or one
        // of the folder list. What nothing here knows is a file: a tab's, or a line's.
        let is_folder = |path: &std::path::Path| {
            state.tree().is_root(path)
                || state.tree_cache.is_listed_dir(path) == Some(true)
                || state.folders.iter().any(|folder| folder == path)
        };
        let dir = || -> Option<PathBuf> {
            let path = path()?;
            if is_folder(&path) {
                Some(path)
            } else {
                path.parent().map(|p| p.to_path_buf())
            }
        };
        // The same asked by a chord in the sidebar, where nothing was pointed
        // at: *one* row, or there is no "here" and the chord is not ours. With
        // nothing picked there is no folder to mean, and with several there is
        // no saying which — Ctrl+N falls through to making a new buffer, which
        // is what it does everywhere else in the editor.
        //
        // Asked of the listing rather than of the disk: the row is on screen,
        // so the folder that put it there has already answered this, and the
        // UI thread does not stat.
        let dir_here = || -> Option<PathBuf> {
            let Target::Selection = target else {
                return dir();
            };
            let picked = state.tree().targets();
            let [path] = picked.as_slice() else {
                return None;
            };
            match state.tree_cache.is_dir(path) {
                true => Some(path.clone()),
                false => path.parent().map(|parent| parent.to_path_buf()),
            }
        };

        // Right-clicked in text that has no file yet, where nothing of git's or a
        // server's is about it: what needs no file is in the palette.
        let is_in_untitled = matches!(target, Target::Char { view, .. } if state.doc_of(*view).is_some_and(|doc| doc.is_untitled()));

        Some(match self {
            Command::None => return None,
            Command::ShowProblems | Command::Git(_) if is_in_untitled => return None,

            Command::NewFile => Action::NewFile,
            Command::OpenFile => Action::OpenFileDialog,
            Command::OpenFolder => Action::OpenFolderDialog,
            Command::AddFolder => Action::AddFolderDialog,
            Command::RecentFolders => Action::OpenPalette(crate::state::palette::Kind::Folder),
            Command::ClearMissingFolders => Action::ClearMissingFolders,
            Command::EditFolders => {
                Action::OpenUserFile(crate::user::folders::FOLDERS)
            }
            Command::OpenInNewWindow => Action::OpenInNewWindow(path()),
            Command::NewWindow => Action::NewWindow,
            Command::CloseWindow => Action::CloseWindow(state.win().id),
            Command::ToggleFullscreen => Action::ToggleFullscreen(state.win().id),
            Command::MinimizeWindow => Action::MinimizeWindow(state.win().id),
            Command::MaximizeWindow => Action::MaximizeWindow(state.win().id),
            Command::Save => match target {
                Target::Tab(_) => Action::SaveTab { index: index?, format: true },
                _ => Action::Save { format: true },
            },
            Command::SaveNoFormat => match target {
                Target::Tab(_) => Action::SaveTab { index: index?, format: false },
                _ => Action::Save { format: false },
            },
            Command::SaveAs => Action::SaveAs(index?),
            Command::SaveAll => Action::SaveAllTabs,
            Command::CloseTab => Action::CloseTab(index?),
            Command::ToggleTabPin => Action::PinTabs { tabs: vec![tab?], is_pinned: !state.win().tabs[index?].is_pinned },
            Command::CloseOtherTabs { force } => Action::CloseOtherTabs {
                keep: vec![tab?],
                force: *force,
            },
            Command::CloseAllTabs => Action::CloseAllTabs,
            Command::ReopenClosedTab => Action::ReopenClosedTab,
            Command::CloneTab => Action::CloneTab(index?),
            // A window whose only tab was torn off is an empty shell, which is
            // not what anyone meant by dragging one out.
            Command::TearOffTab => {
                if state.win().tabs.len() < 2 {
                    return None;
                }
                Action::TabToNewWindow(index?)
            }
            Command::DropTab => Action::DropTab(index?),
            Command::Split(_) | Command::TabToSplit(_) => return self.for_tabs(state, &[tab?]),
            Command::FocusSplit(by) => Action::FocusGroup(split_after(state, state.win().group(), *by)?),
            Command::Reload => Action::ReloadTab(index?),

            Command::Open => Action::OpenPaths(some_paths()?),
            Command::OsOpen => Action::OsOpen(some_paths()?),
            Command::OpenWith => Action::OsOpenWith(some_paths()?),
            Command::OpenInBrowser => Action::OpenInBrowser(some_paths()?),
            Command::RunTool { name } => match name {
                Some(name) => Action::RunTool { name: name.clone(), paths: some_paths()? },
                // No row in a menu for tools there are none of; the palette's says where they go.
                None if state.settings().tools_here().next().is_none() && matches!(target, Target::Paths(_) | Target::Row(_)) => return None,
                None => Action::OpenPalette(crate::state::palette::Kind::Tools { paths: some_paths()? }),
            },
            // Two, exactly: a diff has two sides, so the entry is there to
            // press when two rows are picked and greyed out when they are not.
            Command::Compare => {
                let paths = some_paths()?;
                if paths.len() != 2 {
                    return None;
                }
                Action::GitRun {
                    op: crate::git::Op::Compare,
                    paths,
                    confirmed: false,
                }
            }
            Command::CompareWith => Action::CompareWith(paths()),
            Command::Reveal => Action::RevealInFileManager(some_paths()?),
            Command::AddFolderHere => Action::AddTreeRoot(dir()?),
            // Promoting is for a folder that is not one already, unpromoting
            // for one that is: each is greyed out where it would do nothing,
            // so the pair reads as the state of the row it was opened on.
            Command::Promote => {
                let path = path()?;
                if state.tree().is_root(&path) || !is_folder(&path) {
                    return None;
                }
                Action::AddTreeRoot(path)
            }
            Command::Unpromote => {
                let path = path()?;
                if !state.tree().is_root(&path) {
                    return None;
                }
                Action::RemoveTreeRoot(path)
            }
            // Several paths copy as several lines — what every other program
            // that puts a list on the clipboard does.
            Command::CopyPath => Action::CopyText(join(
                some_paths()?.iter().map(|p| p.display().to_string()),
            )),
            // What a link in a document or a build file wants: the part below
            // the folder the file is shown under, so it still means that file
            // in someone else's checkout, and escaped so a name with a space
            // or a `#` in it survives being pasted into a URL. Held with Shift
            // it starts at the root of the project — `/src/main.rs`, what a
            // link in a page wants — rather than at the folder the paste is
            // going into. Still never this machine's path: that is Copy Path.
            Command::CopyRelativePath => Action::CopyText(join(
                some_paths()?
                    .iter()
                    .map(|path| encode_path(&state.relative_path(path))),
            )),
            Command::CopyName => Action::CopyText(join(
                some_paths()?
                    .iter()
                    .filter_map(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned()),
            )),
            Command::Locate => Action::RevealInTree(path()?),
            Command::NewFileHere => Action::NewFileIn(dir_here()?),
            Command::NewFolderHere => Action::NewFolderIn(dir_here()?),
            Command::Rename => Action::RenamePath(path()?),
            Command::Duplicate => Action::DuplicatePath(path()?),
            Command::Delete => Action::DeletePaths(some_paths()?),
            Command::ClipboardFiles(op) => Action::FileClipboard {
                op: *op,
                paths: some_paths()?,
            },
            // A command that pointed at a row means *that* row; one that only
            // names a path has not, so the row nearest to the path is the one
            // it means (`root: None`, which the tree resolves).
            Command::Select(mode) => Action::SelectPath {
                root: row().map(|place| place.root),
                path: path()?,
                mode: *mode,
            },
            Command::ToggleDir => Action::ToggleDir {
                root: row().map(|place| place.root),
                path: dir()?,
            },
            // Nothing to do unless the tree has the keyboard — which is how a
            // bare Down is a row here and a line in the editor: unresolved, the
            // chord is never consumed, so it reaches whatever else wants it.
            Command::TreeMove { back, extend } => {
                state.tree_has_keyboard().then_some(())?;
                Action::TreeMove { back: *back, extend: *extend }
            }
            Command::TreeExpand => {
                state.tree_has_keyboard().then_some(())?;
                Action::TreeExpand
            }
            Command::TreeCollapse => {
                state.tree_has_keyboard().then_some(())?;
                Action::TreeCollapse
            }
            Command::TreeOpen => {
                state.tree_has_keyboard().then_some(())?;
                Action::TreeOpenSelection
            }
            Command::TreeSelectAll => {
                state.tree_has_keyboard().then_some(())?;
                Action::TreeSelectAll
            }
            // Going to the sidebar also puts it on screen, so it is always
            // something to do. Coming back is nothing to do when the editor
            // already has the keyboard, which leaves Escape there for whatever
            // owns it — a popup, a search bar, the extra carets.
            Command::Focus(pane) => match pane {
                crate::state::window::Pane::Sidebar => {
                    Action::FocusPane(crate::state::window::Pane::Sidebar)
                }
                crate::state::window::Pane::Editor => {
                    (state.win().pane != crate::state::window::Pane::Editor).then_some(())?;
                    Action::FocusPane(crate::state::window::Pane::Editor)
                }
            },
            Command::SetLanguage(language) => Action::SetLanguage(*language),
            Command::SetSyntax(name) => {
                Action::SetSyntax(name.as_deref().map(std::sync::Arc::from))
            }
            Command::PinSyntax(name) => {
                Action::PinSyntax(name.as_deref().map(std::sync::Arc::from))
            }
            Command::NextTab => {
                let (strip, at) = strip_of(state, state.win().active_tab?)?;
                Action::SelectTab(strip[(at + 1) % strip.len()])
            }
            Command::PrevTab => {
                let (strip, at) = strip_of(state, state.win().active_tab?)?;
                Action::SelectTab(strip[(at + strip.len() - 1) % strip.len()])
            }
            // 1-based from the left, or from the right when negative, which is
            // what makes `-1` mean "the last tab" without a second command.
            Command::SelectTab(nth) => {
                let strip = state.win().tabs_in(state.win().group());
                let count = strip.len();
                let index = match nth {
                    n if *n > 0 => (*n as usize).saturating_sub(1),
                    n if *n < 0 => count.checked_sub(n.unsigned_abs())?,
                    _ => return None,
                };
                if index >= count {
                    return None;
                }
                Action::SelectTab(strip[index])
            }
            Command::MoveTab(by) => {
                let from = index?;
                let (strip, at) = strip_of(state, from)?;
                let to = strip[at.saturating_add_signed(*by).min(strip.len() - 1)];
                if to == from {
                    return None;
                }
                Action::MoveTab { from, to }
            }
            // How far there is to go is the tab bar's to say, from the widths
            // it measures; it clamps the offset on the frame it draws.
            Command::ScrollTabs(by) => Action::ScrollTabs {
                group: state.win().group(),
                dx: by * state.theme().metrics.tab_min_width,
            },
            Command::Quit => Action::Quit,

            Command::ToggleSidebar => Action::ToggleSidebar,
            Command::ToggleMinimap => Action::ToggleMinimap,
            Command::ToggleMinimapScrollbar => Action::ToggleMinimapScrollbar,
            Command::ToggleCurrentLine => Action::ToggleCurrentLine,
            Command::ToggleWhitespace => Action::ToggleWhitespace,
            Command::ToggleIndentGuides => Action::ToggleIndentGuides,
            Command::ToggleChanges => Action::ToggleChanges,
            Command::ToggleInlayHints => Action::ToggleInlayHints,
            Command::ToggleSemanticColors => Action::ToggleSemanticColors,
            Command::ToggleScrollPastEnd => Action::ToggleScrollPastEnd,
            Command::ToggleGutter => Action::ToggleGutter,
            Command::ToggleLineNumbers => Action::ToggleLineNumbers,
            Command::ToggleSmoothScrolling => Action::ToggleSmoothScrolling,
            Command::ToggleTreeStickyParents => Action::ToggleTreeStickyParents,
            Command::TreeOrder(order) => Action::SetTreeOrder(*order),
            Command::ToggleTreeFoldersFirst => Action::ToggleTreeFoldersFirst,
            Command::ToggleTreeNumbers => Action::ToggleTreeNumbers,
            Command::CaretStyle(style) => Action::SetCaretStyle(*style),
            Command::ToggleWordWrap => Action::ToggleWordWrap,
            Command::SidebarSide(side) => Action::SetSidebarSide(*side),
            Command::RefreshTree => Action::RefreshTree,
            // Scoped to what was picked in the tree — folders and files alike,
            // all of them — and to the folders on show from anywhere else: a
            // chord in a file is not a request to search that one file.
            Command::Find => Action::StartSearch {
                scopes: match target {
                    Target::Paths(paths) => paths.clone(),
                    Target::Row(place) => vec![place.path.clone()],
                    Target::Selection => state.tree().targets(),
                    _ => Vec::new(),
                },
            },
            // Every folder that was picked, not the first of them: two rows
            // in the sidebar are two places to look, and looking in both is
            // one question with one answer — which is exactly the tab this
            // opens.
            Command::FindFilesNamed => Action::FindFilesNamed {
                scopes: match target {
                    Target::Row(_) | Target::Paths(_) | Target::Selection => paths(),
                    _ => Vec::new(),
                },
            },
            // Aimed at a shelf that is up, never at one behind another tab: a
            // match mode is about a row you can see (`shown_shelf`).
            Command::ShelfMode(mode) => Action::SetShelfMode {
                view: files_shelf(state, tab)?,
                mode: *mode,
            },
            Command::ShelfCase => Action::ToggleShelfCase { view: query_shelf(state, tab)? },
            Command::ShelfWholeWord => Action::ToggleWholeWord { view: replacing_shelf(state, tab)? },
            Command::ShelfRegex => Action::ToggleRegex {
                view: find_shelf(state, tab).or_else(|| buffer_shelf(state, tab))?,
            },
            Command::ShelfContext => Action::ToggleContext { view: find_shelf(state, tab)? },
            Command::ShelfChoice(choice) => Action::ToggleChoice {
                view: match shelf::Choice::OF_A_MATCH.contains(choice) {
                    true => replacing_shelf(state, tab)?,
                    false => find_shelf(state, tab)?,
                },
                choice: *choice,
            },
            Command::ShelfInSelection => Action::ToggleInSelection { view: buffer_shelf(state, tab)? },
            Command::ShelfPreserveCase => {
                Action::TogglePreserveCase { view: replacing_shelf(state, tab)? }
            }
            Command::ShelfHistoryOlder => Action::ShelfHistory { view: walked_shelf(state, tab, target)?, older: true },
            Command::ShelfHistoryNewer => Action::ShelfHistory { view: walked_shelf(state, tab, target)?, older: false },
            Command::ShelfLineBreak => Action::BreakShelfLine {
                view: replacing_shelf(state, tab).filter(|_| matches!(target, Target::Question | Target::Beside))?,
            },
            // The row on screen, and only when it is one that searches files:
            // Replace All is about the query in that field and the text in the
            // box beside it, and there is nothing it could mean without them.
            Command::ReplaceAll => Action::ReplaceAll { view: replacing_shelf(state, tab)? },
            // The view the keyboard is in, and not the shelf on screen: this
            // is the command that *opens* the row, so there is nothing on
            // screen yet for it to be about.
            Command::FindInFile => Action::FindInFile {
                view: view?,
                pick: !matches!(target, Target::Question | Target::Beside),
            },
            // Neither of these needs a row, which is the point of them: with
            // one up they mean its query, and without one they mean the word
            // the caret is standing in.
            Command::FindNext => Action::FindStep {
                view: view?,
                forward: true,
            },
            Command::FindPrevious => Action::FindStep {
                view: view?,
                forward: false,
            },
            Command::ReplaceNext => Action::ReplaceNext { view: buffer_shelf(state, tab)? },

            Command::AdjustZoom(delta) => Action::AdjustZoom(*delta),
            Command::SetZoom(zoom) => Action::SetZoom(*zoom),
            Command::AdjustFontSize(delta) => Action::AdjustFontSize(*delta),
            Command::SetFontSize(size) => Action::SetFontSize(*size),

            Command::Undo => Action::Undo { tab: view? },
            Command::Redo => Action::Redo { tab: view? },
            Command::SelectAll => Action::SelectAll { tab: view? },
            Command::ToggleComment => edit(EditOp::ToggleComment)?,
            // A language with no block comment — Python, every shell — has
            // nothing this command could mean, so it is not a row of the menu
            // there and not a key that quietly does nothing: an entry that will
            // never do anything here is left out, like every other one.
            Command::ToggleBlockComment => {
                let shown = state.views.get(&view?)?;
                let doc = state.docs.get(shown.doc)?;
                shown.comments_at_carets(doc).any(|comments| comments.pair().is_some()).then_some(())?;
                edit(EditOp::ToggleBlockComment)?
            }
            Command::Indent => edit(EditOp::Indent)?,
            Command::Outdent => edit(EditOp::Outdent)?,
            Command::Move { by, forward, extend } => {
                let tab = view?;
                let motion = match (by, forward) {
                    (Step::Characters, false) => Motion::Left,
                    (Step::Characters, true) => Motion::Right,
                    (Step::Words, false) => Motion::WordLeft,
                    (Step::Words, true) => Motion::WordRight,
                    (Step::Lines, false) => Motion::Up,
                    (Step::Lines, true) => Motion::Down,
                    // The rows the view showed last frame: a page is what is on screen.
                    (Step::Pages, forward) => {
                        let rows = state.views.get(&tab)?.rows.max(1);
                        match forward {
                            true => Motion::PageDown(rows),
                            false => Motion::PageUp(rows),
                        }
                    }
                };
                Action::MoveCursor { tab, motion, extend: *extend }
            }
            Command::MoveTo { to, extend } => Action::MoveCursor {
                tab: view?,
                motion: match to {
                    Edge::LineStart => Motion::LineStart,
                    Edge::LineEnd => Motion::LineEnd,
                    Edge::DocStart => Motion::DocStart,
                    Edge::DocEnd => Motion::DocEnd,
                },
                extend: *extend,
            },
            Command::LeftDelete => edit(EditOp::Backspace)?,
            Command::RightDelete => edit(EditOp::Delete)?,
            Command::Newline => edit(EditOp::Newline)?,
            Command::Cut => Action::Clipboard(ClipOp::Cut),
            // Words a widget offered are copied as they stand: there is no
            // view to ask about a selection, and the whole of it is what a
            // right-click on a caption that did not fit is asking for. Text in
            // a *document* still goes the long way round, through egui, so one
            // road serves the chord, the menu entry and every platform's idea
            // of what a copy is.
            Command::Copy => match target {
                Target::Text(text) if text.trim().is_empty() => return None,
                Target::Text(text) => Action::CopyText(text.clone()),
                // Pointed at in text the keyboard is not in, where the clipboard
                // would be given what is selected in the text it is in.
                Target::Char { view, .. } if state.focus() != Some(*view) => {
                    Action::CopyText(state.copied_from(*view, at())?)
                }
                _ => Action::Clipboard(ClipOp::Copy),
            },
            // What is selected, else the word that was clicked — the same
            // answer the hover gives, so "what is this" and "look this up" are
            // asked of the same words. Words a widget offered are themselves
            // the query.
            Command::SearchWeb => Action::OsOpenUrl(state.web_search_url(&match target {
                Target::Text(text) => text.clone(),
                _ => state.words_at(view?, at())?,
            })),
            // Through the fs worker rather than straight to egui: the
            // clipboard may hold *files* and no text at all — which is what a
            // file manager leaves on it — and egui asks it only for text. What
            // comes back is the paths, typed out at the carets; a clipboard
            // with text on it takes egui's road as before.
            Command::Paste => Action::PasteInto(view?, None),
            // The same road, with a note left for the text when it arrives:
            // the clipboard answers a frame or two later and through egui,
            // so what the paste is *for* cannot travel with it.
            Command::PasteAndIndent => Action::PasteInto(view?, Some(true)),
            Command::PastePlain => Action::PasteInto(view?, Some(false)),
            Command::Recase(case) => edit(EditOp::Case(*case))?,
            Command::Transform(what) => edit(EditOp::Transform(*what))?,
            Command::InsertUuid => Action::InsertUuid(view?),
            Command::DuplicateLine => edit(EditOp::DuplicateLines)?,
            Command::DeleteLine => edit(EditOp::DeleteLines)?,
            Command::SortLines => edit(EditOp::SortLines)?,
            Command::SwapQuotes => edit(EditOp::SwapQuotes)?,
            Command::CloseTag => edit(EditOp::CloseTag)?,
            Command::MoveLines { down } => edit(EditOp::MoveLines { down: *down })?,
            Command::Transpose(what) => edit(EditOp::Transpose(*what))?,
            Command::JoinLines => edit(EditOp::JoinLines)?,
            // A row of the tree has no carets, and the file in front is not it.
            Command::ResolveConflict(_) if matches!(target, Target::Paths(_) | Target::Row(_)) => return None,
            // Git leaves conflicts in files, and this buffer is not one.
            Command::ResolveConflict(_) if state.doc_of(view?)?.path.is_none() => return None,
            Command::ResolveConflict(keep) => edit(EditOp::Conflict(*keep))?,
            Command::DeleteWord { forward, part } => edit(EditOp::DeleteWord { forward: *forward, part: *part })?,
            Command::DeleteToLine { end } => edit(EditOp::DeleteToLine { end: *end })?,
            // One number per caret, in caret order, which is what `Fill` takes.
            Command::InsertNumbers { start, step } => {
                let carets = state.views.get(&view?)?.carets().len();
                edit(EditOp::Fill(
                    (0isize..).take(carets).map(|i| start.saturating_add(step.saturating_mul(i)).to_string()).collect(),
                ))?
            }
            Command::WrapInTag(tag) => edit(EditOp::WrapInTag(tag.clone()))?,
            Command::ScrollLines(lines) => Action::Scroll { tab: view?, dx: 0.0, dy: *lines },
            Command::CenterCaret => Action::CenterCaret { tab: view? },
            Command::Fold => Action::Fold {
                tab: view?,
                at: at(),
                how: crate::state::tab::FoldOp::Fold,
            },
            Command::Unfold => Action::Fold {
                tab: view?,
                at: at(),
                how: crate::state::tab::FoldOp::Unfold,
            },
            Command::ToggleFold => Action::Fold {
                tab: view?,
                at: at(),
                how: crate::state::tab::FoldOp::Toggle,
            },
            Command::ToggleFoldInside => Action::Fold {
                tab: view?,
                at: at(),
                how: crate::state::tab::FoldOp::ToggleInside,
            },
            Command::UnfoldAll => Action::UnfoldAll { tab: view? },
            Command::FoldLevel(level) => Action::FoldLevel { tab: view?, level: *level },
            Command::NextDiagnostic { severity, back } => Action::NextDiagnostic {
                tab: view?,
                severity: *severity,
                back: *back,
            },
            Command::TurnOverload { back } => Action::TurnOverload { view: state.overloaded()?, back: *back },
            Command::ShowProblems => Action::ShowProblems,
            Command::CheckProject => {
                let view = view?;
                state.checks_project(view)?;
                Action::CheckProject { view }
            }
            Command::NextMisspelling { back } => Action::NextMisspelling { tab: view?, back: *back },
            Command::ToggleFolding => Action::ToggleFolding,
            Command::ToggleStickyHeaders => Action::ToggleStickyHeaders,
            Command::SelectLine { add } => Action::SelectLine {
                tab: view?,
                pos: at(),
                add: *add,
            },
            Command::SelectWord { add } => Action::SelectWord {
                tab: view?,
                pos: at(),
                add: *add,
            },
            Command::SelectOccurrence(mode) => Action::SelectOccurrence {
                tab: view?,
                mode: *mode,
            },
            Command::PlaceCursor => Action::PlaceCursor {
                tab: view?,
                pos: at()?,
                extend: false,
            },
            Command::ExtendCursor => Action::ExtendCursor {
                tab: view?,
                pos: at()?,
            },
            Command::ExtendCursorLines => Action::ExtendCursorLines {
                tab: view?,
                pos: at()?,
            },
            Command::AddCaret => Action::AddCaret {
                tab: view?,
                pos: at()?,
            },
            Command::AddCaretVertical { down } => Action::AddCaretVertical {
                tab: view?,
                down: *down,
            },
            Command::ShowMenu => {
                if !state.tree_has_keyboard() {
                    view?;
                }
                Action::ShowMenu
            }
            Command::PasteSelection => return None,
            Command::CollapseCarets => {
                let tab = view?;
                // Nothing to collapse means nothing to do — and a chord with
                // nothing to do leaves the key for whoever else wants it.
                if state.view(tab).map(|v| v.carets().len()).unwrap_or(0) < 2 {
                    return None;
                }
                Action::CollapseCarets { tab }
            }
 
            Command::InvertSelection => Action::InvertSelection { tab: view? },
            Command::SplitIntoLines => {
                let tab = view?;
                // Nothing selected is nothing to split, and a chord with
                // nothing to do leaves the key for whoever else wants it.
                if !state.view(tab).is_some_and(|v| v.has_selection()) {
                    return None;
                }
                Action::SplitIntoLines { tab }
            }
            // No view needed: the trail names the place to go to, which may
            // be in a file this window does not currently hold open.
            Command::Navigate {
                back,
                across_files,
                edits,
            } => Action::Navigate {
                back: *back,
                across_files: *across_files,
                edits: *edits,
            },
            Command::GotoLine(line) => Action::GotoLine {
                tab: view?,
                // Lines are 1-based to the user and 0-based inside; a negative
                // number counts back from the end, so `-1` is the last line.
                line: match line {
                    n if *n > 0 => *n as usize - 1,
                    n if *n < 0 => {
                        let lines = state.doc_of(view?).map(|d| d.len_lines()).unwrap_or(0);
                        lines.checked_sub(n.unsigned_abs())?
                    }
                    _ => return None,
                },
            },

            // Pressed again while it is up, it puts it away, like every other
            // thing that appears over the text.
            Command::GotoLinePrompt => match state.win().palette.is_some() {
                true => Action::ClosePalette,
                false => Action::OpenPalette(crate::state::palette::Kind::Line),
            },
            // The chord asks the question; the reply opens the list. There is
            // nothing to show until a server has answered, and a palette that
            // opened empty and filled in a moment later is a list that moves
            // under the hand already picking from it.
            Command::GotoSymbol => match state.win().palette.is_some() {
                true => Action::ClosePalette,
                false => Action::LspQuery {
                    view: view?,
                    kind: Ask::Symbols,
                    at: None,
                    auto: false,
                },
            },

            // Opened before there is an answer, unlike the file's symbols: what
            // is typed in it is the question.
            Command::GotoSymbolInProject => match state.win().palette.is_some() {
                true => Action::ClosePalette,
                false => Action::OpenPalette(crate::state::palette::Kind::ProjectSymbol {
                    view: view?,
                    asked: Vec::new(),
                }),
            },

            // Every caret, not the primary one: the names are pulled out of
            // the text in `apply`, which is the only place that holds the rope.
            Command::OpenUnderCursor => Action::OpenUnderCursors(view?),
            Command::SwitchCompanion => Action::SwitchCompanion(view?),
            Command::CompareWithDisk => Action::DiffWithDisk(path()?),
            Command::ShowLog => Action::ShowLog,
            Command::OpenLogFile => Action::OpenPath(crate::logfile::path()?),
            Command::StopTask => Action::StopTask(state.tasks().last_stoppable(std::time::Instant::now(), state.settings().background_tasks)?),
            Command::ShowOutline => Action::ShowOutline(view?),
            Command::GotoAnything { prefix } => match state.win().palette.is_some() {
                true => Action::ClosePalette,
                false => Action::OpenAnything(prefix.clone()),
            },
            Command::ExpandSelection => Action::ExpandSelection(view?),
            Command::ShrinkSelection => Action::ShrinkSelection(view?),
            Command::ReopenWithEncoding(named) | Command::SaveWithEncoding(named) => {
                let reopen = matches!(self, Command::ReopenWithEncoding(_));
                let view = view?;
                match named {
                    None => Action::OpenPalette(crate::state::palette::Kind::Encoding { view, reopen }),
                    Some(name) => Action::SetEncoding {
                        view,
                        encoding: crate::state::encoding::named(name)?,
                        reopen,
                        confirmed: false,
                    },
                }
            }
            Command::RevertHunk | Command::StageHunk => {
                let view = view?;
                let at = match target {
                    Target::Char { pos, .. } => Some((*pos, *pos)),
                    _ => None,
                };
                match self {
                    Command::StageHunk => Action::StageHunk { view, at },
                    _ => Action::RevertHunk { view, at },
                }
            }

            // A link is a property of the text, not of the view: pointed at
            // one it opens, pointed at anything else it does nothing. Where it
            // goes — the browser, a tab, the file's own application — is
            // decided where the answer is, because a name is only a file if
            // the disk says so and this thread may not ask.
            Command::OpenLink => {
                let doc = state.doc_of(view?)?;
                let at = at().unwrap_or_else(|| {
                    state.view(view.unwrap()).map(|v| v.cursor()).unwrap_or(0)
                });
                // A patch is links all the way down: every line of a hunk is a
                // line of somebody's file, and none of them is spelled like a
                // name in the text. Where it goes is worked out where the
                // buffer is, so this only says that there is somewhere to go.
                if doc.git.as_deref().is_some_and(|run| run.syntax == Some("Diff")) {
                    return Some(Action::OpenLinkAt { view: view?, at });
                }
                match doc.link_at(at)?.2 {
                    // A URL is a link because of how it is spelled, so there is
                    // nothing to find out: it goes to the desktop from here.
                    crate::state::document::LinkTarget::Url(url) => Action::OsOpenUrl(url),
                    crate::state::document::LinkTarget::Path(_) | crate::state::document::LinkTarget::Symbol(_) => {
                        Action::OpenLinkAt { view: view?, at }
                    }
                }
            }

            // Same rule as the queries below: pointed at a character it is
            // about that character, and from a chord it is about the caret.
            Command::SetIndent { tabs } => Action::SetIndentTabs {
                view: view?,
                tabs: *tabs,
            },
            Command::ConvertIndent { tabs } => edit(EditOp::ConvertIndent { tabs: *tabs })?,
            Command::SetTabWidth(width) => Action::SetTabWidth { view, width: *width },
            Command::SetLineEnding(ending) => Action::SetLineEnding {
                view: view?,
                ending: *ending,
            },

            Command::ShowScope => Action::ShowScope {
                view: view?,
                at: at(),
            },
            Command::PickScopeColor => Action::PickScopeColor {
                view: view?,
                at: at(),
            },

            // The value pointed at, and only if it is one: a command that
            // resolves to nothing here is a menu entry that is not drawn, so
            // "Pick Colour…" appears on a colour and nowhere else.
            Command::PickColor => {
                let view = view?;
                let at = at_or_caret(view)?;
                state.color(view, at, true).filter(|swatch| swatch.pickable())?;
                // No pointer: a chord asked, so the wheel hangs under the
                // value the way a popup hangs under the word it is about.
                Action::PickColor {
                    view,
                    at,
                    pointer: None,
                }
            }

            // The prose commands all act on one complaint: the one under the
            // pointer when a right-click resolved them, and the one under the
            // caret when a chord did. A command that finds no complaint there
            // resolves to nothing, which is also what keeps these entries out
            // of the menu when the word under the pointer is spelled right.
            Command::ToggleLanguageTool => Action::ToggleLanguageTool,
            Command::ShowReport => {
                let view = view?;
                let at = at_or_caret(view)?;
                state.correction(view, at)?;
                // No pointer: a chord opened it, so it hangs under the mark.
                Action::ShowReport {
                    view,
                    at,
                    pointer: None,
                }
            }
            Command::ApplyCorrection { index } => {
                let view = view?;
                let at = at_or_caret(view)?;
                // A suggestion that is not there is not a command: "fix with
                // the third suggestion" on a word that has two does nothing
                // rather than something arbitrary.
                state
                    .correction(view, at)
                    .filter(|c| c.replacements.len() > *index)?;
                Action::ApplyCorrection {
                    view,
                    at,
                    index: *index,
                }
            }
            Command::IgnoreWord => {
                let view = view?;
                let at = at_or_caret(view)?;
                state.correction(view, at)?;
                Action::IgnoreWord { view, at }
            }
            Command::IgnoreRule => {
                let view = view?;
                let at = at_or_caret(view)?;
                state.correction(view, at).filter(|c| !c.rule.is_empty())?;
                Action::IgnoreRule { view, at }
            }
            Command::ToggleFileChecked => Action::ToggleFileChecked { view: view? },
            Command::ShowEmoji if cfg!(target_os = "macos") => Action::ShowEmoji,
            Command::ShowEmoji => return None,
            Command::ZoomPicture(_) | Command::FitPicture => {
                let view = view.filter(|view| state.doc_of(*view).is_some_and(|doc| doc.picture.is_some()))?;
                let framing = match self {
                    Command::ZoomPicture(steps) => state.views.get(&view)?.framing.zoomed(*steps, egui::Vec2::ZERO),
                    _ => Default::default(),
                };
                Action::FramePicture { view, framing }
            }
            Command::ToggleFollowFile => Action::ToggleFollowFile(state.views.get(&view?).map(|view| view.doc).filter(|doc| state.docs.get(*doc).is_some_and(|doc| doc.path.is_some()))?),
            Command::ToggleSyntaxChecked => Action::ToggleSyntaxChecked { view: view? },
            Command::SkipScope => {
                let view = view?;
                let at = at_or_caret(view)?;
                state.correction(view, at)?;
                Action::SkipScope { view, at }
            }

            // Pointed at a character — a click — the question is about that
            // character; from a chord it is about the caret.
            Command::Hover => Action::LspQuery {
                view: view?,
                kind: Ask::Hover,
                at: at(),
                auto: false,
            },
            // Nothing to resolve to in a file no server reads, so a menu over
            // one has no rows for them and the key is left to whoever else wants it.
            Command::Goto { kind } => Action::LspQuery {
                view: view.filter(|v| state.could_ask_server(*v))?,
                kind: *kind,
                at: at(),
                auto: false,
            },
            Command::Complete => Action::LspQuery {
                view: view?,
                kind: Ask::Complete,
                at: at(),
                auto: false,
            },
            // The four that are the same shape as the rest: a question about
            // where the caret is, asked out loud. What each of them *needs*
            // beyond the position is worked out where the view is — see
            // `AppState::ask_detail` — so none of it is spelled here.
            Command::SignatureHelp => Action::LspQuery {
                view: view?,
                kind: Ask::Signature,
                at: at(),
                auto: false,
            },
            Command::RenameSymbol => Action::LspQuery {
                view: view.filter(|v| state.could_ask_server(*v))?,
                kind: Ask::Naming,
                at: at(),
                auto: false,
            },
            Command::AskOfFile { kind } => Action::LspQuery {
                view: view.filter(|v| state.could_ask_server(*v))?,
                kind: *kind,
                at: None,
                auto: false,
            },
            Command::CodeActions => Action::LspQuery {
                view: view.filter(|v| state.could_ask_server(*v))?,
                kind: Ask::Actions,
                at: at(),
                auto: false,
            },
            Command::Format => Action::LayOut { view: view? },
            Command::ToggleStatusItem(item) => Action::SetSetting {
                group: crate::state::settings_page::Group::Settings,
                name: item.setting(),
                value: serde_json::Value::Bool(!item.shown(state.settings())),
            },
            Command::FormatOnSaveToggle => Action::SetSetting {
                group: crate::state::settings_page::Group::Format,
                name: "on_save".into(),
                value: serde_json::Value::Bool(!state.format_settings.on_save),
            },
            // All three are nothing to do without a list, and that is the
            // whole of how they share their chords with the editor: an
            // unresolved command never consumes the key, so Down is a line,
            // Enter a newline, Tab an indent and Escape whatever else claims
            // it — until the frame a list is actually up.
            Command::CompletionMove { by } => {
                state.completions()?;
                Action::MoveCompletion { by: *by }
            }
            Command::AcceptCompletion => {
                state.completions()?;
                Action::AcceptCompletion { index: None }
            }
            Command::CancelCompletion => {
                state.completions()?;
                Action::CloseCompletion
            }
            Command::InstallLanguageServer => Action::OfferInstall { view: view? },
            Command::ChooseLanguageServers => Action::OpenPalette(crate::state::palette::Kind::Servers(state.language_served(view?)?)),
            Command::PickServer(index) => Action::PickServer { view: shelved(state, tab)?, index: *index },
            Command::RestartLanguageServer
            | Command::StopLanguageServer
            | Command::ShowLanguageServerLog => Action::LspServer {
                view: view.filter(|v| state.has_server(*v))?,
                op: match self {
                    Command::RestartLanguageServer => ServerOp::Restart,
                    Command::StopLanguageServer => ServerOp::Stop,
                    _ => ServerOp::Log,
                },
            },
            Command::UpdateSyntaxes => Action::UpdateSyntaxes,
            Command::InstallLanguageTool => Action::InstallLanguageTool,
            Command::UninstallLanguageTool => Action::UninstallLanguageTool,
            // The shelf is the tab's, so these mean the tab pointed at and
            // fall back to the active one — never the view the keyboard is in,
            // which may be a popup over it.
            Command::RunShelf => Action::RunShelf { view: shelved(state, tab)? },
            Command::StopShelf => Action::StopShelf { view: query_shelf(state, tab)? },
            Command::DismissShelf => Action::DismissShelf { view: shelved(state, tab)? },
            // Nothing to close means nothing to do, which leaves Escape for
            // whoever else wants it — the extra carets, or a menu.
            Command::ClosePopup { all } => {
                // The report and the colour wheel are the innermost things on
                // screen when they are up, so Escape means them before it
                // means a popup.
                if state.win().picker.is_some() {
                    return Some(Action::ClosePicker);
                }
                if state.win().report.is_some() {
                    return Some(Action::CloseReport);
                }
                if state.win().popups.is_empty() {
                    // Nothing is up, but something may still be *marked*: the
                    // symbol a jump landed on is the last thing Escape has to
                    // answer before it belongs to the carets.
                    if state.win().marked_symbol.is_some() {
                        return Some(Action::ClearSymbolMark);
                    }
                    return None;
                }
                if *all {
                    Action::CloseAllPopups
                } else {
                    Action::ClosePopup
                }
            }

            // Pressed again while it is up, it puts it away: one chord, both
            // directions, like every other thing that appears over the text.
            Command::CommandPalette => match state.win().palette.is_some() {
                true => Action::ClosePalette,
                false => Action::OpenPalette(crate::state::palette::Kind::Command),
            },
            Command::CustomizeColorScheme => Action::CustomizeColorScheme,
            Command::SelectWindowTitle => Action::OpenPalette(crate::state::palette::Kind::WindowTitle),
            Command::SelectFont => Action::OpenPalette(crate::state::palette::Kind::Font),
            Command::SetAppearance(appearance) => Action::SetAppearance(*appearance),
            Command::SelectColorScheme => {
                Action::OpenPalette(crate::state::palette::Kind::ColorScheme)
            }
            Command::SyntaxPalette => {
                Action::OpenPalette(crate::state::palette::Kind::Syntax)
            }
            // The extension is the question, so there is no question without
            // one: an unsaved buffer has nothing every file like it could be
            // opened as.
            Command::PinSyntaxPalette => Action::OpenPalette(
                crate::state::palette::Kind::SyntaxPin(crate::state::pin_key(
                    state.active_doc().and_then(|doc| doc.path.as_deref()),
                )?),
            ),
            // It is about a language, so there is nothing to do until the
            // colourer has said which one this file is.
            Command::ToggleSyntaxFormat { syntax } => Action::ToggleSyntaxFormat(about(state, syntax)?),
            Command::ToggleSyntaxWrap { syntax } => Action::ToggleSyntaxWrap(about(state, syntax)?),
            Command::ToggleSyntaxStickyHeaders { syntax } => Action::ToggleSyntaxStickyHeaders(about(state, syntax)?),
            Command::ToggleAutoEdit { syntax, setting } => Action::ToggleAutoEdit {
                syntax: about(state, syntax)?,
                setting: setting.clone(),
            },
            Command::SetSyntaxIndent { syntax, tabs } => Action::SetSyntaxIndent {
                syntax: about(state, syntax)?,
                tabs: *tabs,
            },
            Command::SetSyntaxTabWidth { syntax, width } => Action::SetSyntaxTabWidth {
                syntax: about(state, syntax)?,
                width: *width,
            },
            Command::ClosePalette => {
                state.win().palette.as_ref()?;
                Action::ClosePalette
            }
            Command::PaletteMove { by, pages } => {
                state.win().palette.as_ref()?;
                let step = match pages {
                    true => state.theme().metrics.palette_rows as isize,
                    false => 1,
                };
                Action::MovePaletteSelection { by: by * step }
            }
            Command::PaletteAccept => {
                state.win().palette.as_ref()?;
                Action::AcceptPalette(None)
            }

            Command::Acknowledgements => Action::Acknowledgements,
            Command::Settings => Action::OpenSettings,
            Command::OpenSettings | Command::OpenEditorSettings | Command::OpenOsSettings | Command::OpenOsEditorSettings | Command::OpenKeymap | Command::OpenOsKeymap | Command::OpenMousemap | Command::OpenTheme | Command::OpenColors | Command::OpenColorsLight | Command::OpenMenu(_) | Command::OpenUserFile(_) => Action::OpenUserFile(self.user_file()?),
            // About the settings window, so nothing in any other.
            Command::SaveSettings | Command::DiscardSettings => {
                state.win().settings.as_ref()?;
                Action::CloseSettings { keep: *self == Command::SaveSettings }
            }
            Command::ResetSettings => {
                state.win().settings.as_ref()?;
                Action::ResetSettings { group: None }
            }
            Command::OpenDefault(name) => {
                let file = crate::user::built_in(name)?;
                Action::ShowText {
                    label: format!("Default {}", file.caption),
                    text: file.text.to_string(),
                    syntax: Some(std::sync::Arc::from("JSON")),
                }
            }
            Command::OpenUserFolder => Action::OpenUserFolder,
            Command::ReloadSettings => Action::ReloadSettings,
            Command::RestoreDefaultConfig => Action::RestoreDefaultConfig,

            // The paths are what was pointed at — the tree selection, the
            // clicked tab, or the file being edited — and `git::repos` is what
            // turns them into repositories. An untitled buffer has no path, so
            // there is nothing to ask git about and the entry does not appear.
            // Nothing running is nothing to stop, so the entry is not there.
            Command::CancelGit => match state.git_running() {
                true => Action::CancelGit,
                false => return None,
            },

            Command::Git(op) => {
                // A tab holding git output has no file — but it does have a
                // repository, and asking another question from one is asking
                // about that repository rather than about nothing.
                let paths = match some_paths() {
                    // A clone goes into a folder that was pointed at, and is
                    // asked for one otherwise: beside the open file is a guess.
                    _ if matches!(op, crate::git::Op::Clone(_)) && !matches!(target, Target::Paths(_) | Target::Row(_) | Target::Selection) => Vec::new(),
                    Some(paths) => paths,
                    None => vec![view
                        .or(tab)
                        .and_then(|t| state.doc_of(t))
                        .and_then(|doc| doc.git.as_ref())
                        .map(|run| run.root.clone())?],
                };
                Action::GitRun {
                    op: op.clone(),
                    paths,
                    confirmed: false,
                }
            }
        })
    }
}

/// The tab a shelf command means: the one pointed at, when it has a shelf.
///
/// `None` when it has none, which is what makes the two shelf commands mean
/// nothing while there is nothing under the tab bar — a chord bound to one of
/// them stays with whatever else wants it, exactly as an unbound chord does.
fn shelved(state: &AppState, tab: Option<TabId>) -> Option<TabId> {
    tab.filter(|id| state.shelves.contains_key(id))
}

/// The shelf on screen that is meant: the one of the tab pointed at, where that
/// is in front of its strip, else the one of the tab worked in.
fn shown_shelf(state: &AppState, tab: Option<TabId>) -> Option<TabId> {
    shelved(state, tab).filter(|view| state.win().fronts().any(|front| front == *view)).or_else(|| state.active_shelf())
}

/// The find-files shelf on screen, if that is what is on screen.
///
/// A row you can see, not whichever tab this command was resolved against — for
/// a chord they are the same thing, and for a right-click on a tab behind
/// another they are not: a match mode is about the field the query is in.
fn files_shelf(state: &AppState, tab: Option<TabId>) -> Option<TabId> {
    shown_shelf(state, tab)
        .filter(|view| state.shelves.get(view).is_some_and(|shelf| shelf.files().is_some()))
}

/// The find-in-files shelf on screen, if that is what is on screen. The same
/// question as [`files_shelf`], about the other search.
fn find_shelf(state: &AppState, tab: Option<TabId>) -> Option<TabId> {
    shown_shelf(state, tab)
        .filter(|view| state.shelves.get(view).is_some_and(|shelf| shelf.find().is_some()))
}

/// The find-in-this-file shelf on screen, if that is what is on screen.
fn buffer_shelf(state: &AppState, tab: Option<TabId>) -> Option<TabId> {
    shown_shelf(state, tab)
        .filter(|view| state.shelves.get(view).is_some_and(|shelf| shelf.buffer().is_some()))
}

/// Any of the three shelves you can type a search into: the case box, Stop and
/// the history keys mean the same thing on all of them, and a command that
/// means one of them means it about whichever row is up.
fn query_shelf(state: &AppState, tab: Option<TabId>) -> Option<TabId> {
    files_shelf(state, tab).or_else(|| find_shelf(state, tab)).or_else(|| buffer_shelf(state, tab))
}

/// The one whose history Up and Down walk. Typed in several lines they go from
/// one to the next, unless the history is what brought those.
fn walked_shelf(state: &AppState, tab: Option<TabId>, target: &Target) -> Option<TabId> {
    query_shelf(state, tab)
        .filter(|_| !matches!(target, Target::Beside))
        .filter(|view| state.shelves.get(view).is_some_and(|shelf| shelf.history.is_some() || !shelf.query().contains('\n')))
}

/// The two that have a replacement box: what Replace All and the capitals box
/// beside it are about. A find-files row has no second field and neither
/// command means anything there.
fn replacing_shelf(state: &AppState, tab: Option<TabId>) -> Option<TabId> {
    find_shelf(state, tab).or_else(|| buffer_shelf(state, tab))
}

/// The strip a tab is in, and its place there.
fn strip_of(state: &AppState, index: usize) -> Option<(Vec<usize>, usize)> {
    let strip = state.win().tabs_in(state.win().tabs.get(index)?.group);
    let at = strip.iter().position(|other| *other == index)?;
    Some((strip, at))
}

/// The split that many after this one, round from the last to the first.
fn split_after(state: &AppState, group: GroupId, by: isize) -> Option<GroupId> {
    let groups = state.win().groups.ids();
    let at = groups.iter().position(|other| *other == group)?;
    let to = groups[(at as isize + by).rem_euclid(groups.len() as isize) as usize];
    (to != group).then_some(to)
}

fn join(parts: impl Iterator<Item = String>) -> String {
    parts.collect::<Vec<_>>().join("\n")
}

/// A path escaped the way `encodeURIComponent` escapes a string — one segment
/// at a time.
///
/// Per segment because the separators are the one part of a path that has to
/// stay legible: a path whose slashes came out as `%2F` is a string that no
/// longer names a file to anything that reads it. So `a b/c#d.rs` becomes
/// `a%20b/c%23d.rs`, which is what a URL, a Markdown link and a shell all want,
/// and a leading `/` survives as a leading `/`.
fn encode_path(path: &Path) -> String {
    let mut out = String::new();
    // `Path::components` normalises away the root and the separators, so the
    // text is split rather than parsed: what is copied is the path as written.
    for (index, segment) in crate::state::paths::slashed(path).split('/').enumerate() {
        if index > 0 {
            out.push('/');
        }
        for byte in segment.bytes() {
            // The unreserved set `encodeURIComponent` leaves alone, exactly.
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => out.push(byte as char),
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => {
                    out.push(byte as char)
                }
                other => out.push_str(&format!("%{other:02X}")),
            }
        }
    }
    out
}

/// The `syntax` argument of a command that is about a language: the name
/// exactly as written, or `None` for "the file in front of you".
///
/// Not through `string`, which lower-cases: a syntax is named the way the
/// status bar spells it, and `markdown` is not a language anything is filed
/// under.
fn syntax_argument(args: &Value) -> Result<Option<String>, String> {
    match args.get("syntax") {
        Some(Value::String(syntax)) => Ok(Some(syntax.clone())),
        None | Some(Value::Null) => Ok(None),
        Some(other) => Err(format!("`syntax` must be a string, got {other}")),
    }
}

/// Which language one of those is about: the one it names, or the one the
/// active document is coloured with. `None` before the colourer has answered,
/// which is a command with nothing to act on rather than one to guess at.
fn about(state: &AppState, syntax: &Option<String>) -> Option<String> {
    match syntax {
        Some(syntax) => Some(syntax.clone()),
        None => Some(state.active_doc().and_then(|doc| doc.syntax.as_deref())?.to_string()),
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    /// The other hard rule: anything the user can invoke is a `Command`
    /// first, bindable in `keymap.json` and `mousemap.json` by name. A
    /// catalogue entry with no name to `parse` is an entry that can be picked
    /// from the palette and never bound to a chord — which is exactly the
    /// half-a-feature the rule exists to stop.
    ///
    /// The names are not derivable from the variants, so this asks the other
    /// way round: for each command that this file gives a name to, the name
    /// has to come back as that command. What it cannot see is a variant
    /// nobody named, so the ones added in this change are listed too.
    #[test]
    fn the_settings_files_are_all_reachable_by_name() {
        let nothing = serde_json::Value::Null;
        for (name, expected) in [
            ("settings", Command::Settings),
            ("preferences", Command::Settings),
            ("open_settings", Command::OpenSettings),
            ("open_editor_settings", Command::OpenEditorSettings),
            ("open_theme", Command::OpenTheme),
            ("open_colors", Command::OpenColors),
            ("open_colours", Command::OpenColors),
            ("open_colors_light", Command::OpenColorsLight),
            ("select_font", Command::SelectFont),
            ("select_window_title", Command::SelectWindowTitle),
            ("select_color_scheme", Command::SelectColorScheme),
            ("customize_color_scheme", Command::CustomizeColorScheme),
            ("pick_scope_color", Command::PickScopeColor),
            ("acknowledgements", Command::Acknowledgements),
        ] {
            assert_eq!(
                Command::parse(name, &nothing).ok(),
                Some(expected.clone()),
                "`{name}` does not parse"
            );
            // And every one of them is in the list the palette shows, which
            // is this editor's menu bar.
            assert!(
                expected.caption().is_some(),
                "{expected:?} is bindable but not listed"
            );
        }
    }

    /// A word that names nothing is said, and never taken for one that would
    /// change every line of a file.
    #[test]
    fn a_misspelled_ending_or_appearance_is_an_error() {
        for (name, argument, right, wrong) in [
            ("set_line_ending", "ending", ["lf", "crlf", "CR"], "crfl"),
            ("set_appearance", "appearance", ["dark", "light", "System"], "drak"),
        ] {
            let parse = |value: &str| Command::parse(name, &serde_json::json!({ argument: value }));
            for value in right {
                assert!(parse(value).is_ok(), "{value}");
            }
            assert!(parse(wrong).unwrap_err().contains(wrong));
        }
    }

    /// Both pastes are reachable by name and both are listed, because the
    /// preference decides only which of them Ctrl+V is — whichever it is not
    /// has to be a name away.
    #[test]
    fn both_pastes_are_reachable_by_name() {
        let nothing = serde_json::Value::Null;
        for (name, expected) in [
            ("paste", Command::Paste),
            ("paste_and_indent", Command::PasteAndIndent),
            ("paste_plain", Command::PastePlain),
        ] {
            assert_eq!(
                Command::parse(name, &nothing).ok(),
                Some(expected.clone()),
                "`{name}` does not parse"
            );
            assert!(expected.caption().is_some(), "{expected:?} is not listed");
        }
    }

    /// Each of the four files a window is dressed and driven by has a way in.
    /// One of them gaining a second file and nobody noticing is how you end
    /// up with a file the editor writes and nothing can open.
    #[test]
    fn every_file_the_editor_keeps_can_be_opened_from_the_palette() {
        let state = AppState::default();
        let opens: Vec<&str> = Command::catalogue()
            .into_iter()
            .filter_map(|(_, command)| match command.to_action(&state) {
                Some(Action::OpenUserFile(name)) => Some(name),
                _ => None,
            })
            .collect();
        for wanted in [
            crate::user::SETTINGS,
            crate::user::EDITOR,
            crate::user::THEME,
            crate::user::COLORS,
            crate::user::COLORS_LIGHT,
            crate::user::KEYMAP,
            crate::user::KEYMAP_OS,
            crate::user::KEYMAP_TREE,
            crate::user::KEYMAP_PALETTE,
            crate::user::KEYMAP_FIELD,
            crate::user::MOUSEMAP,
            crate::user::MOUSEMAP_TREE,
        ] {
            assert_eq!(opens.iter().filter(|name| **name == wanted).count(), 1, "{wanted}");
        }
    }

    /// Every switch of what typing does by itself, and every width there is a
    /// row for, is found by name; and no name is on two rows.
    #[test]
    fn the_palette_has_each_switch_once() {
        let rows = Command::catalogue();
        for setting in AutoEdits::GROUPS.iter().copied().flatten() {
            let of_it = |(_, command): &&(String, Command)| matches!(command, Command::ToggleAutoEdit { syntax: None, setting: named } if named == setting);
            assert_eq!(rows.iter().filter(of_it).count(), 1, "{setting}");
        }
        let mut names: Vec<&str> = rows.iter().map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        let twice: Vec<_> = names.windows(2).filter(|pair| pair[0] == pair[1]).collect();
        assert!(twice.is_empty(), "{twice:?}");
    }

    /// The buttons of the settings window are commands, which mean nothing where
    /// there is none.
    #[test]
    fn the_settings_window_is_answered_by_name() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let named = |name: &str| Command::parse(name, &Value::Null).unwrap();
        for name in ["save_settings", "discard_settings", "reset_settings_page"] {
            assert!(named(name).to_action(&state).is_none(), "{name}");
        }
        state.apply(Action::OpenSettings, &w);
        assert!(matches!(named("save_settings").to_action(&state), Some(Action::CloseSettings { keep: true })));
        assert!(matches!(named("discard_settings").to_action(&state), Some(Action::CloseSettings { keep: false })));
        assert!(matches!(named("reset_settings_page").to_action(&state), Some(Action::ResetSettings { group: None })));
    }

    /// A row of the tree is what is searched under, however it was pointed at.
    #[test]
    fn files_are_looked_for_under_the_row_pointed_at() {
        let state = AppState::default();
        let row = crate::state::filetree::Place::new("/orchard", "/orchard/pears");
        for target in [Target::Row(row), Target::Paths(vec!["/orchard/pears".into()])] {
            let Some(Action::FindFilesNamed { scopes }) = Command::FindFilesNamed.to_action_for(&state, &target) else { panic!("nothing") };
            assert_eq!(scopes, [PathBuf::from("/orchard/pears")]);
        }
    }
}
