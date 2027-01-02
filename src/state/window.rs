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
use crate::state::filetree::FileTree;
use crate::state::groups::{GroupId, Groups};
use crate::state::jumps::Trail;
use crate::state::palette::Palette;
use crate::state::popup::{Popup, Report};
use crate::state::tab::{Tab, TabId};

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct WindowId(pub u64);

/// One tab of a session that is coming back, and where it was.
#[derive(Clone, Debug)]
pub struct Slot {
    pub what: Restored,
    pub group: GroupId,
    /// Its group was showing it.
    pub is_front: bool,
    /// It has been put in its group.
    pub is_placed: bool,
}

impl Slot {
    pub fn is_awaited(&self) -> bool {
        !self.is_placed && !matches!(self.what, Restored::Missing)
    }
}

/// What came of one tab of a session.
#[derive(Clone, Debug)]
pub enum Restored {
    /// Already in the strip.
    Tab(crate::state::tab::TabId),
    /// A file on its way: the first tab onto it is this one.
    Path(std::path::PathBuf),
    /// One more view of what the slot at `of` is for, made once that is here.
    Copy { of: usize, view: crate::user::session::ViewSession, is_pinned: bool },
    /// Nothing came of it.
    Missing,
}

/// The window the editor starts as, and the one the platform's own window is
/// built for before there is an `AppState` to ask.
#[cfg(target_os = "linux")]
pub const FIRST: WindowId = WindowId(1);

impl WindowId {
    /// What the compositor calls this window, where it keeps such a thing —
    /// `xdg-session-management-v1`, which is the only way a window comes back
    /// where it was left on Wayland (see `main`).
    ///
    /// The id rather than the position in the list, because the id is what
    /// survives a restart: a session is restored in order, so the second
    /// window of this run is the second window of the last one, and a window
    /// this run has that the next one does not — the settings window — takes
    /// its own name with it rather than shifting everybody else's.
    #[cfg(target_os = "linux")]
    pub fn session_name(self) -> String {
        format!("window-{}", self.0)
    }
}

/// Which half of the window the user is working in — and so which half the
/// keyboard belongs to.
///
/// It answers two questions, and they are the same question. What "here" means
/// to a dialog: where a new file is offered to be saved, where an open dialog
/// starts. And what a keystroke means: with the sidebar working in,
/// `keymap-tree.json` is tried first and a bare Down is a row in the tree; in
/// the editor it is a line. Nothing sets it directly — `pane_of` reads it off
/// the actions the user causes, so clicking a row puts the keyboard in the
/// tree and clicking in the text takes it back, without either widget saying
/// so.
///
/// Still not the same as `Window::focus`, which is *which view* a keystroke
/// aimed at the editor lands in — a popup is an editor too. This says which
/// half; that says which of the things in it.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum Pane {
    #[default]
    Editor,
    Sidebar,
}

/// What the editor calls itself where a person reads it: the title bar and
/// the settings window. Short for *murciélago* — a bat, which is what the icon
/// is, and now the name of everything else too: the crate, the binary, the
/// folder the user folder lives next to, and the `MURCI_*` variables. It was
/// `text-editor` until the rename, which is why this constant existed before
/// any of those did.
///
/// Capitalised, because this is the name and not an identifier. The lowercase
/// `murci` is the *app id* — `eframe::run_native` in `main.rs`, matched by
/// `StartupWMClass` in the desktop entry so the launcher and the window are
/// the same application to the desktop — and those two must not be confused:
/// changing this one is a rename, changing that one breaks the match.
pub const NAME: &str = "Murci";

pub struct Window {
    pub id: WindowId,
    /// Every tab here, whichever group it is in.
    pub tabs: Vec<Tab>,
    /// How the window is split between groups of them.
    pub groups: Groups,
    /// What each file open here is called on its tab: the shortest tail of its
    /// path that no other tab in this window shares, worked out for all of
    /// them at once.
    ///
    /// Derived from the paths this window has open, and kept here because that
    /// is what it is about — the same file is `main.rs` in one window and
    /// `src/main.rs` in another that also has a `tests/main.rs` open.
    ///
    /// It has to be worked out against every other tab, so asking per tab is
    /// quadratic in the tabs — and the tab bar asks twice per tab per frame,
    /// once to measure and once to paint. Now it is asked when the paths
    /// change, and read the rest of the time.
    pub labels: std::collections::HashMap<std::path::PathBuf, String>,
    /// What those labels were worked out from: every tab's path, in order. A
    /// hash rather than a revision because it cannot be forgotten — a tab
    /// opened, closed, moved or renamed anywhere in the program changes it,
    /// including in code written after this.
    pub labels_from: u64,
    pub active_tab: Option<usize>,
    /// The tabs that have been in front, the latest last, each once.
    pub visited: Vec<TabId>,
    /// The popup chain, innermost last. The last one is what has the keyboard.
    /// Per window because a popup hangs off a view, and a view is in a window.
    pub popups: Vec<Popup>,
    /// Which folders this window shows, which of them are open, and what is
    /// picked. Per window like the tabs: two windows are two places you are
    /// working, and one of them opening a folder is not the other one saying
    /// anything. What the disk said is *not* here — that is one shared cache
    /// and one shared set of watches, in `AppState.tree_cache`.
    pub tree: FileTree,
    /// Whether that sidebar is shown and how wide, where this window has said:
    /// a wide screen's is no answer for the narrow one beside it.
    pub sidebar: crate::user::session::SidebarPrefs,
    pub status: String,
    /// The chords of a key sequence struck so far here, waiting for the next
    /// one (`keymap`); empty when none is under way.
    pub pending_keys: Vec<crate::keymap::Chord>,
    /// A key asked for the context menu, which the next frame opens.
    pub is_menu_due: bool,
    /// Which tab a restored session wants showing, applied as its files arrive:
    /// an index into `pending_order` when there is one, into `tabs` otherwise.
    pub pending_active: Option<usize>,
    /// The tab the restore itself put in front last. Another one in front is where
    /// somebody went meanwhile, and they are left there.
    pub restored_front: Option<crate::state::tab::TabId>,
    /// The restored tabs in the session's order. A tab made on the spot (git,
    /// find, a buffer with its own text) is in the strip before a file whose
    /// read is still on its way, so the order is put back once the last lands.
    pub pending_order: Vec<Slot>,
    /// And how far each strip was scrolled. It cannot simply be assigned: the
    /// tab bar clamps the offset to what the tabs it has actually take up, and
    /// a restored window has none of them yet — the first frame would clamp
    /// the remembered offset to zero. So it waits with `pending_active`, for
    /// the same reason and until the same moment.
    pub pending_tab_scroll: Vec<(GroupId, f32)>,
    /// The command palette, while one is up over this window. There is no menu
    /// bar, so this is where commands are looked up by name.
    pub palette: Option<Palette>,
    /// The question this window is waiting on an answer to, if any. One at a
    /// time: it is modal, so nothing that could raise a second one can be
    /// reached while it is up.
    pub dialog: Option<Dialog>,
    /// Questions raised while that one was up, oldest first.
    pub questions: std::collections::VecDeque<Dialog>,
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
    /// What could be typed where the caret is, while the list is up. One at a
    /// time, like the report and the wheel: it belongs to the caret being
    /// typed at, and there is only ever one of those being typed at.
    ///
    /// Per window rather than per view because it is a thing on the screen —
    /// the other window's list is not this window's business, and a view that
    /// stops being looked at should not keep one alive behind a tab.
    pub completion: Option<crate::state::completion::Session>,
    /// The colour wheel, while one is open over this window. One at a time,
    /// like the report and for the same reason: it is opened by pointing at a
    /// value, and pointing at another one is asking about that one.
    pub picker: Option<crate::state::popup::ColorPick>,
    /// The symbol picked out of the list of what this file declares, marked in
    /// the text where it was found. One at a time, and per window rather than
    /// per view: it is the answer to a question this window asked, and asking
    /// again is asking about something else.
    pub marked_symbol: Option<crate::state::popup::SymbolMark>,
    /// Tabs closed in this window lately, newest last — what
    /// `undo_close_tab` reopens, each with the scroll, carets and per-view
    /// preferences it had when it went.
    ///
    /// A file is its path, and git output is the command that printed it —
    /// the same two ways a tab is written to `session.json`, for the same
    /// reason: what a command said stopped being true the moment the tab
    /// went, and the command can say it again. A tab that is neither — a
    /// composed buffer, an untitled one — has nothing to come back from and
    /// is not kept.
    ///
    /// Per window because closing a tab is something you did *here*: undoing
    /// it in the window next door would pull a file onto a screen it was never
    /// on, and leave the window that lost it with nothing to undo. Bounded by
    /// `session::MAX_CLOSED`, so a long session cannot accumulate a list.
    pub closed: Vec<crate::user::session::ClosedSession>,
    /// The command the palette last ran *here*. What it opens on next time, so
    /// a command you use twice in a row is the chord and Enter.
    ///
    /// Per window, and carried across a restart in `session.json`, because it
    /// is a fact about the work going on in this window: the one you keep on
    /// the notes is running the prose checker and the other is running the
    /// build, and neither of them is the answer to what the other last did.
    /// The same reason `closed` is per window — repeating what you last did is
    /// no use if "you" means whichever window you happened to type in.
    pub last_command: Option<crate::keymap::Command>,
    /// The places you have been working in this window — what back and forward
    /// walk. One trail, whether the place you want is in this file or another:
    /// which list an entry landed on is not something anyone should have to
    /// know before pressing a key.
    ///
    /// Per window because going back is going back where *you* were: one list
    /// for the program meant Alt+Left in the window you were reading in could
    /// throw you into the other window's tab, raising it and moving a caret
    /// nobody was looking at.
    ///
    /// Carried across a restart, as paths and lines: the views are gone by
    /// then, but the work is not, and "where was I on Friday" is the question
    /// this answers best.
    pub jumps: Trail,
    /// Where this window is on the desktop and how big it is, as of the last
    /// frame that could see — the frame loop reads it off the viewport and
    /// says so only when it changed, so a still frame costs nothing and the
    /// answer is never a frame stale on the way out.
    ///
    /// The size here is the *restored* one: while the window is maximized or
    /// filling the screen only `maximized` moves, and what it un-maximizes to
    /// is left alone. Written to `session.json`, and it is what the window is
    /// built with next start.
    pub geometry: crate::user::session::Geometry,
    /// And what it was *built* with, for a window a session brought back: the
    /// builder of a second window is rebuilt every frame, so this has to be
    /// the same answer every time or the window would be shoved back where it
    /// started the moment the user moved it. Set once, when the window is
    /// restored, and never again — `geometry` above is the live one.
    pub placed: Option<crate::user::session::Geometry>,
    /// Opened by a drop: `placed` is the size of the window it came from, whose
    /// position is not this one's.
    pub dropped: bool,
    /// What this window is: `None` is a window you work in — tabs, a sidebar,
    /// a status line — and `Some` is the settings window, which has none of
    /// those and shows the four files as a page instead.
    ///
    /// Here rather than in `AppState` because it is what this window is
    /// *showing*, which is the one thing a window owns (the eighth rule). What
    /// it holds is the snapshot Cancel puts back and nothing else: the values
    /// being edited are the editor's, in `settings`, `theme` and `colors`,
    /// where every other window reads them from — which is what makes a
    /// change in here visible everywhere the moment it is made.
    pub settings: Option<crate::state::settings_page::SettingsPage>,
    /// The tabs chosen together, as they stand in the strip: what is done to one
    /// of them from its menu, or by dragging it, is done to all.
    pub chosen: Vec<TabId>,
}

impl crate::state::AppState {
    /// Whether every one of these tabs is pinned.
    pub fn are_pinned(&self, tabs: &[TabId]) -> bool {
        self.win().tabs.iter().filter(|tab| tabs.contains(&tab.id)).all(|tab| tab.is_pinned)
    }
}

impl Window {
    /// Whether a view is a page about a row of this window's completions.
    pub fn has_page(&self, view: TabId) -> bool {
        self.completion.as_ref().is_some_and(|list| list.pages().any(|page| page == view))
    }

    /// The tabs a gesture on this one is about: those chosen with it, or itself.
    pub fn chosen_with(&self, index: usize) -> Vec<TabId> {
        let Some(id) = self.tabs.get(index).map(|tab| tab.id) else { return Vec::new() };
        match self.chosen.contains(&id) {
            true => self.chosen.clone(),
            false => vec![id],
        }
    }

    /// What a menu on this tab is about.
    pub fn tab_target(&self, index: usize) -> crate::keymap::command::Target {
        use crate::keymap::command::Target;
        let tabs = self.chosen_with(index);
        if tabs.len() > 1 { Target::Tabs(tabs) } else { Target::Tab(index) }
    }

    /// Notice which tab is in front, but for one only there until another is back.
    pub fn note_visit(&mut self) {
        if self.is_coming_back() {
            return;
        }
        if let Some(id) = self.active_tab_id().filter(|id| self.visited.last() != Some(id)) {
            self.visited.retain(|other| *other != id && self.tabs.iter().any(|tab| tab.id == *other));
            self.visited.push(id);
        }
    }

    /// Take a tab out of its strip. The one in front stays there, and when it
    /// is the one leaving, its neighbour comes forward, or the last one used:
    /// of its group, and of any once that has no other.
    pub fn take_tab(&mut self, index: usize, to_last_used: bool) -> Tab {
        let was_in_front = self.active_tab == Some(index);
        let tab = self.tabs.remove(index);
        self.visited.retain(|id| *id != tab.id);
        self.chosen.retain(|id| *id != tab.id);
        if !was_in_front {
            self.active_tab = self.active_tab.map(|at| if at > index { at - 1 } else { at });
            return tab;
        }
        let beside = self.tabs_in(tab.group);
        let last_used = self.last_visited(|at| beside.contains(at)).filter(|_| to_last_used);
        let neighbour = beside.iter().copied().find(|at| *at >= index).or(beside.last().copied());
        let anywhere = || self.last_visited(|_| true).or(self.tabs.len().checked_sub(1));
        self.active_tab = last_used.or(neighbour).or_else(anywhere);
        tab
    }

    /// The newest of what this window can reopen, once in the list however
    /// often it is closed.
    pub fn remember_closed(&mut self, closed: crate::user::session::ClosedSession) {
        use crate::user::session::MAX_CLOSED;
        self.closed.retain(|other| (&other.path, &other.git) != (&closed.path, &closed.git));
        self.closed.push(closed);
        if self.closed.len() > MAX_CLOSED {
            self.closed.remove(0);
        }
    }

    /// A window is a shell and nothing more: how it is drawn and how it
    /// behaves are the program's, not its own — one answer for the editor,
    /// read through `AppState::settings`. What is *in* it starts empty.
    pub fn new(id: WindowId) -> Self {
        Window {
            id,
            tabs: Vec::new(),
            groups: Groups::default(),
            labels: std::collections::HashMap::new(),
            labels_from: 0,
            active_tab: None,
            visited: Vec::new(),
            chosen: Vec::new(),
            popups: Vec::new(),
            tree: FileTree::default(),
            sidebar: Default::default(),
            status: String::new(),
            pending_keys: Vec::new(),
            is_menu_due: false,
            pending_active: None,
            restored_front: None,
            pending_order: Vec::new(),
            pending_tab_scroll: Vec::new(),
            palette: None,
            dialog: None,
            questions: Default::default(),
            report: None,
            completion: None,
            picker: None,
            marked_symbol: None,
            pane: Pane::default(),
            last_dir: None,
            closed: Vec::new(),
            last_command: None,
            jumps: Trail::default(),
            geometry: Default::default(),
            placed: None,
            dropped: false,
            settings: None,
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

    /// The title bar, as `template` says it (`Settings::window_title`). Every
    /// window says what *it* is showing, or two of them are indistinguishable
    /// in the task switcher.
    pub fn title(&self, template: &str, shown: Shown) -> String {
        let folder = self.tree.roots().first().and_then(|root| root.file_name()).map(|name| name.to_string_lossy().into_owned());
        title(template, &shown, folder.as_deref())
    }
}

/// What the tab in front is called, and the file it shows.
#[derive(Default)]
pub struct Shown {
    pub name: Option<String>,
    pub path: Option<String>,
}

/// The titles offered by name, the first of them being the one there is until
/// another is chosen.
pub const TITLES: &[(&str, &str)] = &[
    ("File, Folder, Murci", "{file} — {folder} — Murci"),
    ("File, Murci", "{file} — Murci"),
    ("File", "{file}"),
    ("Whole Path, Murci", "{path} — Murci"),
    ("Whole Path", "{path}"),
    ("Folder, File, Murci", "{folder} — {file} — Murci"),
    ("Folder, Murci", "{folder} — Murci"),
];

/// A template with what it names filled in. One with nothing to say takes the
/// signs after it along, or those before it when it is the last.
fn title(template: &str, shown: &Shown, folder: Option<&str>) -> String {
    let is_sign = |c: char| !c.is_alphanumeric() && c != '{';
    let mut out = String::new();
    let mut rest = template;
    while let Some(c) = rest.chars().next() {
        let known = [
            ("{file}", shown.name.as_deref()),
            // A tab without a file is still called something.
            ("{path}", shown.path.as_deref().or(shown.name.as_deref())),
            ("{folder}", folder),
        ];
        let Some((name, value)) = known.into_iter().find(|(name, _)| rest.starts_with(name)) else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        rest = &rest[name.len()..];
        match value.filter(|value| !value.is_empty()) {
            Some(value) => out.push_str(value),
            None => {
                rest = rest.trim_start_matches(is_sign);
                if rest.is_empty() {
                    out.truncate(out.trim_end_matches(is_sign).len());
                }
            }
        }
    }
    match out.trim() {
        "" => NAME.to_string(),
        said => said.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_says_what_there_is_to_say() {
        let of = |template: &str, name: &str, path: &str, folder: &str| {
            let some = |text: &str| (!text.is_empty()).then(|| text.to_string());
            title(template, &Shown { name: some(name), path: some(path) }, some(folder).as_deref())
        };
        let usual = TITLES[0].1;
        assert_eq!(of(usual, "a.rs", "/p/a.rs", "p"), "a.rs — p — Murci");
        assert_eq!(of(usual, "a.rs", "/p/a.rs", ""), "a.rs — Murci");
        assert_eq!(of(usual, "", "", "p"), "p — Murci");
        assert_eq!(of(usual, "", "", ""), "Murci");
        assert_eq!(of("Murci — {file}", "", "", "p"), "Murci");
        assert_eq!(of("{file} ({folder})", "a", "/a", ""), "a");
        assert_eq!(of("{path}", "untitled", "", ""), "untitled", "one never saved has a name");
        assert_eq!(of("{file}{folder}", "{folder}", "", "p"), "{folder}p", "a file may be called like one");
        assert_eq!(of("{nothing} x", "a", "", ""), "{nothing} x");
        for nothing in ["", "  ", "{file}"] {
            assert_eq!(of(nothing, "", "", ""), NAME, "{nothing:?}");
        }
        for (_, template) in TITLES {
            assert!(of(template, "", "", "").starts_with(NAME), "{template}");
        }
    }
}
