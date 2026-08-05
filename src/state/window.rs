//! A window is a shell: a tab bar, a sidebar, a status line and the popups
//! hanging off whatever it is showing. It is *not* a place documents live.
//!
//! Documents are in `AppState.docs` and views are in `AppState.views`, both of
//! them one map for the whole program, so a file open in two windows is one
//! rope with two sets of carets — the same thing two tabs in one window have
//! always been. That is the only arrangement in which a second window can edit
//! a file at all: windows that were separate processes could not share a rope,
//! and two ropes for one file is two ideas of what the file says.
//!
//! Everything here is what the *shell* owns and nothing else: which tabs are in
//! this window, which one is showing, how its sidebar is shaped, what its
//! status line says.

use crate::state::dialog::Dialog;
use crate::state::palette::Palette;
use crate::state::popup::{Popup, Report};
use crate::state::tab::Tab;
use crate::state::{Sidebar, filetree::FileTree};

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct WindowId(pub u64);

/// Which half of the window the user is working in.
///
/// The only thing it answers is what "here" means to a dialog — where a new
/// file is offered to be saved, where an open dialog starts. Not what has the
/// keyboard: that is `Window::focus`, and it is about a view.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum Pane {
    #[default]
    Editor,
    Sidebar,
}

pub struct Window {
    pub id: WindowId,
    pub tabs: Vec<Tab>,
    pub active_tab: Option<usize>,
    /// The popup chain, innermost last. The last one is what has the keyboard.
    /// Per window because a popup hangs off a view, and a view is in a window.
    pub popups: Vec<Popup>,
    pub sidebar: Sidebar,
    /// Which folders this window shows, which of them are open, and what is
    /// picked. Per window like the tabs: two windows are two places you are
    /// working, and one of them opening a folder is not the other one saying
    /// anything. What the disk said is *not* here — that is one shared cache
    /// and one shared set of watches, in `AppState.tree_cache`.
    pub tree: FileTree,
    /// The project this window is working in: what its file tree was rooted at,
    /// what a search with no folder named searches, and which language server
    /// its files talk to. Per window, because two windows are two places you
    /// are working — one of them opening a folder must not re-root the other
    /// one's servers under it.
    pub workspace: Option<std::path::PathBuf>,
    pub status: String,
    /// Whether this window has been asked to fill the screen. Ours to
    /// remember, because the window manager will not be asked twice for the
    /// same answer and F11 has to know which way it is toggling.
    pub fullscreen: bool,
    /// Which tab a restored session wants showing, applied as its files arrive.
    pub pending_active: Option<usize>,
    /// The command palette, while one is up over this window. There is no menu
    /// bar, so this is where commands are looked up by name.
    pub palette: Option<Palette>,
    /// The question this window is waiting on an answer to, if any. One at a
    /// time: it is modal, so nothing that could raise a second one can be
    /// reached while it is up.
    pub dialog: Option<Dialog>,
    /// Which half of the window was last worked in, and the folder of the last
    /// file on disk it showed. Together they are what a dialog opens on: the
    /// folder the user is in, rather than the one the project happens to be
    /// rooted at. Per window, because the two halves are this window's.
    pub pane: Pane,
    pub last_dir: Option<std::path::PathBuf>,
    /// The prose checker's report, while one is up over this window. One at a
    /// time, like the dialog: it is opened by pointing at a mark, and pointing
    /// at another one is asking about that one instead.
    pub report: Option<Report>,
    /// The symbol picked out of the list of what this file declares, marked in
    /// the text where it was found. One at a time, and per window rather than
    /// per view: it is the answer to a question this window asked, and asking
    /// again is asking about something else.
    pub marked_symbol: Option<crate::state::popup::SymbolMark>,
    /// How far the tab strip is scrolled, in points.
    ///
    /// Only ever non-zero once the tabs have shrunk as far as they may and
    /// still do not fit — the bar has no scrollbar, so this is what the wheel
    /// moves. It belongs to the window because the strip does.
    pub tab_scroll: f32,
}

impl Window {
    pub fn new(id: WindowId) -> Self {
        Window {
            id,
            tabs: Vec::new(),
            active_tab: None,
            popups: Vec::new(),
            sidebar: Sidebar::default(),
            tree: FileTree::default(),
            workspace: None,
            status: String::new(),
            fullscreen: false,
            pending_active: None,
            palette: None,
            dialog: None,
            report: None,
            marked_symbol: None,
            pane: Pane::default(),
            last_dir: None,
            tab_scroll: 0.0,
        }
    }

    pub fn active_tab_id(&self) -> Option<crate::state::tab::TabId> {
        self.active_tab.and_then(|i| self.tabs.get(i)).map(|t| t.id)
    }

    /// The view the keyboard belongs to in this window: the innermost popup
    /// that was actually asked for, else the tab on show.
    pub fn focus(&self) -> Option<crate::state::tab::TabId> {
        self.popups
            .iter()
            .rev()
            // A popup that appeared because the pointer paused has not been
            // asked for, so it does not get the keyboard: typing carries on
            // into the document underneath.
            .find(|p| !p.transient)
            .map(|p| p.id)
            .or_else(|| self.active_tab_id())
    }

    /// The title bar: what is on show, and the folder it is in. Every window
    /// says what *it* is showing, or two of them are indistinguishable in the
    /// task switcher.
    pub fn title(&self, doc_title: impl Fn(usize) -> Option<String>) -> String {
        let shown = self.active_tab.and_then(&doc_title);
        let root = self
            .tree
            .roots
            .first()
            .and_then(|r| r.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        match (shown, root) {
            (Some(file), Some(root)) => format!("{file} — {root} — text-editor"),
            (Some(file), None) => format!("{file} — text-editor"),
            (None, Some(root)) => format!("{root} — text-editor"),
            (None, None) => "text-editor".to_string(),
        }
    }
}
