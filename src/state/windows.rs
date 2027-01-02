//! Windows, the tabs that move between them, and the settings page.

use super::*;
use action::Waiter;

impl AppState {
    /// A view onto a document, with nothing yet to say about how it draws.
    ///
    /// A new view follows the settings for everything — that is what `None`
    /// in `ViewPrefs` means — so there is nothing to copy into it here. The
    /// few views that are *pinned* (a hover always wraps, a scope name never
    /// does) say so themselves, right after asking for one.
    pub(super) fn new_view(&self, doc: DocId) -> EditorView {
        EditorView::new(doc)
    }

    pub(super) fn open_doc_tab(&mut self, doc: DocId) {
        let id = self.next_tab();
        let mut view = self.new_view(doc);
        let mut was_at = None;
        let mut is_pinned = false;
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
            let reopening = self.reopening.remove(&(self.window, path));
            was_at = reopening.as_ref().and_then(|reopening| reopening.at);
            is_pinned = reopening.as_ref().is_some_and(|reopening| reopening.is_pinned);
            let is_held = reopening.as_ref().is_some_and(|reopening| reopening.is_held);
            if let Some(doc) = self.docs.get_mut(doc).filter(|_| is_held) {
                doc.is_held = true;
            }
            if let Some(session) = reopening.map(|reopening| reopening.view).or(remembered)
                && let Some(document) = self.docs.get(doc)
            {
                let tab_width = self.tab_width(document);
                view.restore(&session, document, tab_width);
            }
        }
        self.views.insert(id, view);
        // Beside what it came from, not at the far end of the strip: a file
        // opened while reading another one belongs next to it, and a tab that
        // appears past the edge of a full bar is a tab nobody saw open.
        // A restored session still lands in order — each tab arrives active,
        // so the next one goes after it. One reopened goes where it was.
        let content = crate::tabs::content_of(self.docs.get(doc));
        let at = was_at.or(self.win().active_tab.map(|index| index + 1)).unwrap_or(usize::MAX).min(self.win().tabs.len());
        self.win_mut().insert_tab(at, Tab { id, content, is_pinned, group: GroupId::default() });
        self.win_mut().active_tab = Some(at);
    }

    /// Move a tab into a window of its own.
    ///
    /// The view is not rebuilt, it is carried: `views` is one map for the whole
    /// program, so the entry the tab points at is already where the new window
    /// will look for it, and the carets, selection and scroll come along
    /// without anyone copying them. Nothing is read from disk, and the document
    /// is the same rope it always was.
    pub(super) fn tab_to_new_window(&mut self, index: usize, w: &Workers) {
        if index >= self.win().tabs.len() {
            return;
        }
        // What the tab opened hangs off a view in *this* window's chain, and
        // the view is leaving. Take it down rather than strand it.
        let id = self.win().tabs[index].id;
        self.apply(Action::ClosePopupsOf { view: id }, w);

        let to_last_used = self.settings().close_to_last_used;
        let tab = self.win_mut().take_tab(index, to_last_used);

        let to = self.open_window();
        self.window = to;
        self.win_mut().insert_tab(0, tab);
        self.win_mut().active_tab = Some(0);
    }

    /// The same for several, in their order, with the first in front.
    pub(super) fn tabs_to_new_window(&mut self, tabs: &[TabId], w: &Workers) {
        let Some((window, index)) = tabs.first().and_then(|first| self.locate_view(*first)) else { return };
        self.window = window;
        self.tab_to_new_window(index, w);
        let to = self.window;
        for tab in &tabs[1..] {
            self.move_view_to_window(*tab, to, w);
        }
        self.window = to;
        self.win_mut().active_tab = Some(0);
        self.choose_moved(tabs);
    }

    /// Several tabs that came to this window together stay chosen, to be moved
    /// again when this was not the place.
    fn choose_moved(&mut self, tabs: &[TabId]) {
        if tabs.len() > 1 {
            self.win_mut().chosen = tabs.to_vec();
        }
    }

    /// Bring the tabs chosen with one that was dragged along the strip to it, in
    /// the order they were chosen in.
    pub(super) fn gather_tabs(&mut self, index: usize) {
        let chosen = self.win().chosen_with(index);
        let front = self.win().active_tab_id();
        let win = self.win_mut();
        let is_chosen = |tab: &Tab| chosen.contains(&tab.id);
        let at = win.tabs[..index.min(win.tabs.len())].iter().filter(|tab| !is_chosen(tab)).count();
        let (mut held, mut rest): (Vec<Tab>, Vec<Tab>) = win.tabs.drain(..).partition(is_chosen);
        held.sort_by_key(|tab| chosen.iter().position(|id| *id == tab.id));
        rest.splice(at..at, held);
        win.tabs = rest;
        win.active_tab = front.and_then(|id| win.tabs.iter().position(|tab| tab.id == id));
    }

    pub(super) fn pin_tabs(&mut self, tabs: &[TabId], is_pinned: bool) {
        for tab in self.windows.iter_mut().flat_map(|win| &mut win.tabs).filter(|tab| tabs.contains(&tab.id)) {
            tab.is_pinned = is_pinned;
        }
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
    /// adding a root to its sidebar, and `open_path` on the window recorded
    /// against the claim, which is answered later.
    pub(super) fn take_paths(&mut self, paths: Vec<PathBuf>, to: WindowId, w: &Workers) {
        if self.win_by(to).is_none() {
            return;
        }
        self.window = to;
        for path in paths {
            self.apply(Action::OpenPath(path), w);
        }
        // It was dropped there on purpose: that is the window to be looking at.
        self.window = to;
        self.should_raise = Some(to);
    }

    pub(super) fn move_view_to_window(&mut self, view: TabId, to: WindowId, w: &Workers) {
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
        let to_last_used = self.settings().close_to_last_used;
        let tab = self.win_mut().take_tab(index, to_last_used);
        // A window left with nothing is one more window to close by hand —
        // unless it is the only one, where closing it would be quitting, which
        // is not what dragging a tab somewhere else meant.
        let empty = self.win().tabs.is_empty() && self.windows.len() > 1;

        self.window = to;
        let last = self.win().tabs.len();
        self.win_mut().insert_tab(last, tab);
        self.win_mut().active_tab = Some(last);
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
    pub(super) fn open_window(&mut self) -> WindowId {
        let id = WindowId(self.next_window_id);
        self.next_window_id += 1;
        // Nothing about how the editor looks or behaves is copied, because
        // there is nothing to copy: preferences are the program's, and a
        // window is a place you are working rather than an opinion about the
        // editor. Its sidebar is the one thing it has a say about, and starts
        // as this one's. What a *view* draws is the view's, and a new window has no
        // views yet.
        let mut window = Window::new(id);
        // And showing the same folders, opened the same way: a second window
        // onto the project you are in is the common case, and one that came up
        // with an empty sidebar would be a folder to find again. The selection
        // is not carried — what is picked is a gesture, not a place, and the
        // new window has had no gestures. Nothing is read: the listings are
        // shared, so this is two windows over one set of watches.
        window.sidebar = self.win().sidebar;
        window.tree = self.win().tree.clone();
        window.tree.set_selection(Vec::new());
        window.tree.set_anchor(None);
        window.tree.set_cursor(None);
        window.tree.ask_done();
        // A Mac puts one it is told nothing about right over the last.
        if cfg!(target_os = "macos") {
            window.placed = self.win().geometry.beside();
        }
        self.windows.push(window);
        id
    }

    // ---- another launch ----------------------------------------------------

    /// Do what another launch of the editor asked for, here. A folder gets a
    /// window of its own, or the one already showing it; a file goes where it
    /// is open, or where its folder is on show.
    pub(super) fn launched(&mut self, launch: crate::launch::Launch, held: Option<Waiter>, w: &Workers) {
        let files: Vec<PathBuf> = launch.files().map(|named| named.path.clone()).collect();
        let has_folder = launch.folders().next().is_some();
        for folder in launch.folders() {
            let shows = |win: &Window| !launch.new_window && win.tree.is_root(folder);
            let showing = self.recent_window(|win| self.is_in_sight(win) && shows(win)).or_else(|| self.recent_window(shows));
            match showing {
                Some(id) => self.window = id,
                None => {
                    self.window = self.open_window();
                    self.open_folder(folder.to_path_buf(), w);
                }
            }
        }
        if !has_folder && (launch.new_window || launch.is_bare()) {
            self.window = self.open_window();
        }
        let is_placed = has_folder || launch.new_window;
        // Another launch's places still hold: its files may be on their way.
        self.pending_goto.retain(|goto| !files.contains(&goto.0));
        for named in launch.files() {
            if !is_placed {
                self.window = self.window_for(&named.path).unwrap_or_else(|| self.open_window());
            }
            self.open_named(named, w);
        }
        if let Some(text) = launch.text {
            if !is_placed {
                self.window = self.window_here().unwrap_or_else(|| self.open_window());
            }
            self.apply(Action::RestoreBuffer { path: None, text, disk: None }, w);
        }
        self.held.extend(held.map(|waiter| Awaited { files, _waiter: waiter }));
        self.release_held();
        self.activation = launch.token;
        self.should_raise = Some(self.window);
    }

    /// Open a file named by a launch, at the place it named.
    pub fn open_named(&mut self, named: &crate::launch::Named, w: &Workers) {
        match named.what {
            crate::launch::What::Missing => self.open_new(named.path.clone(), w),
            _ => self.open_path(named.path.clone(), w),
        }
        if let Some((line, col)) = named.place {
            self.pending_goto.push((named.path.clone(), line.saturating_sub(1), col.saturating_sub(1), false));
            self.resolve_pending_goto();
        }
    }

    /// Whether a window is on the virtual desktop the user is looking at.
    fn is_in_sight(&self, win: &Window) -> bool {
        win.geometry.desktop.is_none_or(|desktop| desktop.is_shown(self.desktop_shown))
    }

    /// The window a file from outside belongs in: one it is open in, else, of
    /// those on this desktop, the one whose folder is nearest above it or where
    /// the user works. `None` when there is none on this desktop.
    fn window_for(&self, path: &Path) -> Option<WindowId> {
        let doc = self.doc_by_path(path);
        let has_it = |win: &Window| win.tabs.iter().any(|tab| doc.is_some() && self.views.get(&tab.id).map(|view| view.doc) == doc);
        self.recent_window(|win| self.is_in_sight(win) && has_it(win))
            .or_else(|| self.recent_window(has_it))
            .or_else(|| {
                let root = self.folder_containing(path)?;
                self.recent_window(|win| self.is_in_sight(win) && win.tree.is_root(&root))
            })
            .or_else(|| self.window_here())
    }

    fn window_here(&self) -> Option<WindowId> {
        self.recent_window(|win| self.is_in_sight(win))
    }

    /// The window last used of those like this.
    fn recent_window(&self, is_like: impl Fn(&Window) -> bool) -> Option<WindowId> {
        self.focus_order
            .iter()
            .copied()
            .chain(self.windows.iter().map(|win| win.id))
            .find(|id| self.win_by(*id).is_some_and(|win| win.settings.is_none() && is_like(win)))
    }

    // ---- the settings window ---------------------------------------------

    /// Which window is the settings window, if one is up. One of it: it is a
    /// page about the program, and the program has one set of answers.
    pub fn settings_window(&self) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|win| win.settings.is_some())
            .map(|win| win.id)
    }

    /// A window a file can go in: the one worked in most recently that is not
    /// the settings window. `None` only while the settings window is the only
    /// one there is, which `close_window` does not allow to happen.
    pub(super) fn work_window(&self) -> Option<WindowId> {
        self.recent_window(|_| true)
    }

    /// Show the settings window, or raise the one that is already up.
    ///
    /// A window rather than a tab: what is in it is not a document — there is
    /// no rope, no carets and nothing to save — and it is read with two hands
    /// while the editor it is changing stays on the screen beside it. It opens
    /// with the four files as they are *now*, which is what Cancel puts back.
    pub(super) fn open_settings(&mut self) {
        if let Some(id) = self.settings_window() {
            self.should_raise = Some(id);
            self.window = id;
            return;
        }
        let id = self.open_window();
        let page = crate::state::settings_page::SettingsPage::new(
            crate::state::settings_page::Was {
                settings: self.settings.clone(),
                metrics: self.theme.metrics.clone(),
                colors: Shade::ALL.map(|shade| self.theme.colors(shade).clone()),
                lsp: (*self.lsp_settings).clone(),
                language_tool: (*self.language_tool).clone(),
                git: (*self.git_settings).clone(),
                find: (*self.find_settings).clone(),
                format: (*self.format_settings).clone(),
                external: (*self.external).clone(),
                scheme: (self.scheme.custom_name().to_string(), self.scheme.custom.globals.clone()),
            },
        );
        if let Some(win) = self.win_by_mut(id) {
            win.settings = Some(page);
            win.placed = None;
            // It is not a place you are working: no folders, no project, no
            // sidebar. `open_window` copies both because the common case is a
            // second window onto the same work, and this is the case that is
            // not.
            win.tree = FileTree::default();
        }
        self.window = id;
        self.should_raise = Some(id);
    }

    /// Note that the settings window moved this answer, so Cancel knows to put
    /// it back. Nothing else is recorded: the value itself is in the file's
    /// struct, where every window reads it from.
    pub(super) fn touch_setting(&mut self, group: SettingsGroup, name: String) {
        if let Some(id) = self.settings_window()
            && let Some(page) = self.win_by_mut(id).and_then(|win| win.settings.as_mut())
        {
            page.touched.insert((group, name));
        }
    }

    /// Note that one of the four files the settings window also edits has
    /// moved, so `sync_settings` writes it once the hand stops. The value is
    /// already in force — this is only the file catching up (the sixth rule:
    /// state and file agree, always).
    pub(super) fn user_file_touched(&mut self, file: crate::user::UserFile) {
        self.user_files_touched.insert(file);
        self.user_files_at = Some(std::time::Instant::now());
    }

    /// One setting, from the settings window: applied to the editor now, which
    /// is the preview, and written back to its file by `sync_settings` like
    /// every other preference the editor changes at runtime.
    ///
    /// Through `serde_json` rather than a field per setting: the page is built
    /// from the same `DOCS` tables the files are written from, so a preference
    /// added tomorrow is a line in a table and nothing here.
    pub(super) fn set_setting(
        &mut self,
        group: SettingsGroup,
        name: String,
        value: serde_json::Value,
        w: &Workers,
    ) {
        match group {
            SettingsGroup::Settings => {
                // The two that are decided when a window is made are not
                // applied at all until Save: applying one restarts the editor,
                // and a restart in the middle of a preview would take the
                // window doing the previewing with it.
                if crate::user::settings::restart_field(&name) {
                    if let Some(id) = self.settings_window()
                        && let Some(page) =
                            self.win_by_mut(id).and_then(|win| win.settings.as_mut())
                    {
                        page.pending.insert(name, value);
                    }
                    return;
                }
                let Ok(serde_json::Value::Object(mut map)) = serde_json::to_value(&*self.settings)
                else {
                    return;
                };
                map.insert(name.clone(), value);
                let Ok(next) =
                    serde_json::from_value::<Settings>(serde_json::Value::Object(map))
                else {
                    // A value the struct will not take — a colour name where a
                    // number goes. The widget that produced it is the bug, and
                    // the answer is to change nothing.
                    return;
                };
                let scheme = next.scheme(self.theme.shade) != self.settings.scheme(self.theme.shade);
                let was = std::mem::replace(&mut *self.settings, next.clamped());
                self.recolour_since(&was, w);
                // Which scheme the code is coloured with is a preference like
                // any other, and it is the one that has something behind it to
                // re-read.
                if scheme {
                    self.show_own_colors();
                }
            }
            SettingsGroup::Theme => {
                let Ok(serde_json::Value::Object(mut map)) =
                    serde_json::to_value(&self.theme.metrics)
                else {
                    return;
                };
                map.insert(name.clone(), value);
                let Ok(next) = serde_json::from_value::<crate::user::theme::Metrics>(
                    serde_json::Value::Object(map),
                ) else {
                    return;
                };
                self.theme.metrics = next.clamped();
                // The parts egui draws for itself are dressed from this, and
                // only when the number says it moved.
                self.theme_rev += 1;
            }
            SettingsGroup::Colors(shade) => {
                let Some(color) = value.as_str().and_then(crate::user::colors::parse) else {
                    return;
                };
                if !self.theme.colors_mut(shade).set(&name, color) {
                    return;
                }
                self.theme_rev += 1;
            }
            // The four files that are not the editor's own behaviour but are
            // still a list of answers: what the language server is asked, how
            // prose is checked, what the Git menu runs, what a walk goes past.
            // Each is merged the same way — the struct out to JSON, the one
            // name replaced, and back — and then applied through whatever
            // already applies it when the file is read, so the settings window
            // is not a second way to put one of them in force.
            SettingsGroup::Lsp => {
                let Some(next) = merged(&*self.lsp_settings, &name, value) else {
                    return;
                };
                self.set_lsp_settings(next, w);
                self.user_file_touched(crate::user::UserFile::Lsp);
            }
            SettingsGroup::LanguageTool => {
                let Some(next) = merged(&*self.language_tool, &name, value) else {
                    return;
                };
                self.set_language_tool(next, w);
                self.user_file_touched(crate::user::UserFile::LanguageTool);
            }
            SettingsGroup::Git => {
                let Some(next) = merged(&*self.git_settings, &name, value) else {
                    return;
                };
                self.git_settings = std::sync::Arc::new(next);
                self.user_file_touched(crate::user::UserFile::Git);
            }
            SettingsGroup::Find => {
                let Some(next) = merged(&*self.find_settings, &name, value) else {
                    return;
                };
                self.find_settings = std::sync::Arc::new(next);
                self.user_file_touched(crate::user::UserFile::Find);
            }
            SettingsGroup::Format => {
                let Some(next) = merged(&*self.format_settings, &name, value) else {
                    return;
                };
                self.format_settings = std::sync::Arc::new(next.clamped());
                self.user_file_touched(crate::user::UserFile::Format);
            }
            SettingsGroup::External => {
                let Some(next) = merged(&*self.external, &name, value) else {
                    return;
                };
                self.external = std::sync::Arc::new(next);
                self.user_file_touched(crate::user::UserFile::External);
            }
            // Into the customization of the scheme in force, as Sublime's
            // "Customize Color Scheme" would have it; `null` leaves it to the
            // scheme again.
            SettingsGroup::ColorScheme => {
                self.scheme_rev += 1;
                let changed = self.scheme.with_global(&name, Some(value).filter(|v| !v.is_null()), self.scheme_rev);
                self.scheme_changed(changed);
            }
        }
        self.touch_setting(group, name);
    }

    /// The same for the files of one syntax. `None` takes back what was said.
    pub(super) fn set_setting_in(&mut self, syntax: String, name: String, value: Option<serde_json::Value>) {
        self.settings_mut().say_in(&syntax, &name, value);
        if let Some(id) = self.settings_window()
            && let Some(page) = self.win_by_mut(id).and_then(|win| win.settings.as_mut())
        {
            page.touched_in.insert((syntax, name));
        }
    }

    /// Everything in one file — or in all four — back to what the editor
    /// ships with. Every answer that actually moves is marked as this window's
    /// doing, so Cancel takes the whole thing back in one press.
    ///
    /// Bounded by the tables, which are the editor's own and a fixed size.
    pub(super) fn reset_settings(&mut self, group: Option<SettingsGroup>, w: &Workers) {
        let wanted = |g: SettingsGroup| group.is_none_or(|only| only == g);
        if wanted(SettingsGroup::Settings) {
            let defaults = serde_json::to_value(Settings::default()).unwrap_or_default();
            let now = serde_json::to_value(&*self.settings).unwrap_or_default();
            for (name, value) in defaults.as_object().into_iter().flatten() {
                // How big things are drawn is set by eye, for this screen, and
                // is not what a reset is asking about. Their own rows still
                // put them back.
                if KEPT_ON_RESET.contains(&name.as_str()) {
                    continue;
                }
                if now.get(name) != Some(value) {
                    self.set_setting(SettingsGroup::Settings, name.clone(), value.clone(), w);
                }
            }
        }
        if wanted(SettingsGroup::Theme) {
            let defaults =
                serde_json::to_value(crate::user::theme::Metrics::default()).unwrap_or_default();
            let now = serde_json::to_value(&self.theme.metrics).unwrap_or_default();
            for (name, value) in defaults.as_object().into_iter().flatten() {
                if now.get(name) != Some(value) {
                    self.set_setting(SettingsGroup::Theme, name.clone(), value.clone(), w);
                }
            }
        }
        // The scheme's globals go back to what the scheme says, each one that
        // says something else.
        if wanted(SettingsGroup::ColorScheme) {
            let moved: Vec<String> = crate::user::color_scheme::Globals::DOCS
                .iter()
                .map(|(name, _)| *name)
                .filter(|name| self.scheme.globals_written().get(name) != self.scheme.own_globals().get(name))
                .map(str::to_string)
                .collect();
            for name in moved {
                self.set_setting(SettingsGroup::ColorScheme, name, serde_json::Value::Null, w);
            }
        }
        for shade in Shade::ALL.into_iter().filter(|shade| wanted(SettingsGroup::Colors(*shade))) {
            let defaults =
                serde_json::to_value(crate::user::colors::Colors::built_in(shade)).unwrap_or_default();
            let now = serde_json::to_value(self.theme.colors(shade)).unwrap_or_default();
            for (name, value) in defaults.as_object().into_iter().flatten() {
                if now.get(name) != Some(value) {
                    self.set_setting(SettingsGroup::Colors(shade), name.clone(), value.clone(), w);
                }
            }
        }
        // And the four beside them, each compared against its own defaults the
        // same way: an entry that already says what the editor ships with is
        // not set, so it is not marked as this window's doing either and
        // Cancel has nothing to put back for it.
        for (group, defaults, now) in [
            (
                SettingsGroup::Lsp,
                serde_json::to_value(crate::user::lsp::Lsp::default()).unwrap_or_default(),
                serde_json::to_value(&*self.lsp_settings).unwrap_or_default(),
            ),
            (
                SettingsGroup::LanguageTool,
                serde_json::to_value(crate::user::language_tool::LanguageTool::default())
                    .unwrap_or_default(),
                serde_json::to_value(&*self.language_tool).unwrap_or_default(),
            ),
            (
                SettingsGroup::Git,
                serde_json::to_value(crate::user::git::Git::default()).unwrap_or_default(),
                serde_json::to_value(&*self.git_settings).unwrap_or_default(),
            ),
            (
                SettingsGroup::Find,
                serde_json::to_value(crate::user::find::Find::default()).unwrap_or_default(),
                serde_json::to_value(&*self.find_settings).unwrap_or_default(),
            ),
            (
                SettingsGroup::Format,
                serde_json::to_value(crate::user::format::Format::default()).unwrap_or_default(),
                serde_json::to_value(&*self.format_settings).unwrap_or_default(),
            ),
            (
                SettingsGroup::External,
                serde_json::to_value(crate::user::external::External::default()).unwrap_or_default(),
                serde_json::to_value(&*self.external).unwrap_or_default(),
            ),
        ] {
            if !wanted(group) {
                continue;
            }
            for (name, value) in defaults.as_object().into_iter().flatten() {
                if now.get(name) != Some(value) {
                    self.set_setting(group, name.clone(), value.clone(), w);
                }
            }
        }
    }

    /// Save or Cancel, and the window goes either way.
    ///
    /// Save is nearly nothing, because the editing already happened: the file
    /// is already what the screen says (`sync_settings` wrote it a moment
    /// after each change), so all that is left is the two settings that could
    /// not be previewed — and applying one of those is what asks for the
    /// restart.
    ///
    /// Cancel walks what this window moved, and only that: a preference some
    /// other window changed while this one was open is not this window's to
    /// take back.
    pub(super) fn close_settings(&mut self, keep: bool, w: &Workers) {
        let Some(id) = self.settings_window() else {
            return;
        };
        let Some(page) = self.win_by_mut(id).and_then(|win| win.settings.take()) else {
            return;
        };
        match keep {
            true => {
                let was = self.settings.clone();
                for (name, value) in page.pending {
                    let Ok(serde_json::Value::Object(mut map)) =
                        serde_json::to_value(&*self.settings)
                    else {
                        continue;
                    };
                    map.insert(name, value);
                    if let Ok(next) =
                        serde_json::from_value::<Settings>(serde_json::Value::Object(map))
                    {
                        *self.settings = next.clamped();
                    }
                }
                // The same judgement `apply_settings` makes when the file is
                // read: what a window is made of is decided when it is made,
                // so the editor comes back rather than leaving the file saying
                // one thing and the window doing another. Everything is on
                // disk before the process goes — see `App::on_exit`.
                if crate::user::settings::needs_restart(&was, &self.settings) {
                    self.set_status("restarting: that setting is decided when a window is made");
                    self.quit(true);
                }
            }
            false => {
                let settings = serde_json::to_value(&page.was.settings).unwrap_or_default();
                let metrics = serde_json::to_value(&page.was.metrics).unwrap_or_default();
                let colors = page.was.colors.each_ref().map(|colors| serde_json::to_value(colors).unwrap_or_default());
                let lsp = serde_json::to_value(&page.was.lsp).unwrap_or_default();
                let prose = serde_json::to_value(&page.was.language_tool).unwrap_or_default();
                let git = serde_json::to_value(&page.was.git).unwrap_or_default();
                let find = serde_json::to_value(&page.was.find).unwrap_or_default();
                let format = serde_json::to_value(&page.was.format).unwrap_or_default();
                let external = serde_json::to_value(&page.was.external).unwrap_or_default();
                // Only while the scheme is the one the window opened on: the
                // globals it held belong to that scheme's file.
                let scheme = (page.was.scheme.0 == self.scheme.custom_name()).then_some(&page.was.scheme.1);
                for (syntax, name) in &page.touched_in {
                    let was = page.was.settings.said_in(syntax, name).cloned();
                    self.settings_mut().say_in(syntax, name, was);
                }
                for (group, name) in &page.touched {
                    if *group == SettingsGroup::ColorScheme {
                        if let Some(said) = scheme {
                            let was = said.get(name).cloned().unwrap_or(serde_json::Value::Null);
                            self.set_setting(*group, name.clone(), was, w);
                        }
                        continue;
                    }
                    let was = match group {
                        SettingsGroup::Settings => settings.get(name),
                        SettingsGroup::Theme => metrics.get(name),
                        SettingsGroup::Colors(shade) => colors[*shade as usize].get(name),
                        SettingsGroup::Lsp => lsp.get(name),
                        SettingsGroup::LanguageTool => prose.get(name),
                        SettingsGroup::Git => git.get(name),
                        SettingsGroup::Find => find.get(name),
                        SettingsGroup::Format => format.get(name),
                        SettingsGroup::External => external.get(name),
                        SettingsGroup::ColorScheme => None,
                    };
                    if let Some(was) = was.cloned() {
                        self.set_setting(*group, name.clone(), was, w);
                    }
                }
            }
        }
        self.close_window(id, w);
    }

    /// Close a window and everything in it. Its documents survive exactly as
    /// long as some other window is still looking at them.
    pub(super) fn close_window(&mut self, id: WindowId, w: &Workers) {
        if self.win_by(id).is_none() {
            return;
        }
        // The settings window with changes in it is not closed by its corner
        // cross without a word: the preview is already in force everywhere, so
        // "close" has to say whether it is keeping that or putting it back.
        // Keep first because it is the answer that loses nothing (the tenth
        // rule), and Escape leaves the window where it is.
        if self
            .win_by(id)
            .is_some_and(|win| win.settings.as_ref().is_some_and(|page| page.dirty()))
        {
            self.window = id;
            self.ask(dialog::Dialog {
                title: "Settings".into(),
                paths: Vec::new(),
                message: "Keep the settings you changed?".into(),
                buttons: vec![
                    dialog::Button::new("Keep", Action::CloseSettings { keep: true }),
                    dialog::Button::new("Discard", Action::CloseSettings { keep: false }),
                    dialog::Button::cancel("Cancel"),
                ],
                default: 0,
                cancel: 2,
            });
            return;
        }
        // The last window is the editor: there is nowhere for its tabs to go
        // and nothing left to look at, so closing it is quitting. Every other
        // window closes on its own terms, whichever it is and whichever one
        // opened it — a window is a place you are working, not a child.
        //
        // The settings window does not count as somewhere left to look: it is
        // a page about the editor, with no tabs, no sidebar and nowhere for a
        // buffer to go. So closing the last window you work in is quitting
        // even with it up, and it goes with everything else.
        let elsewhere = |state: &AppState, other: WindowId| {
            other != id && state.win_by(other).is_some_and(|win| win.settings.is_none())
        };
        if !self.windows.iter().any(|win| elsewhere(self, win.id)) {
            self.quit(false);
            return;
        }
        // Where its work goes: the window worked in most recently of the ones
        // that are staying — never the settings window, which has no tab bar
        // to put a rescued buffer in.
        let to = self
            .focus_order
            .iter()
            .copied()
            .find(|other| elsewhere(self, *other))
            .or_else(|| self.windows.iter().map(|win| win.id).find(|w| elsewhere(self, *w)))
            .expect("a window that is worked in");
        // A buffer with unsaved work in it is not this window's to throw away.
        // It moves next door, keeping its carets, its scroll and its undo,
        // and the user is asked about it whenever *that* window closes — so
        // unsaved work walks from window to window as they close, and the last
        // one to go is the one that asks.
        //
        // Only where this is the *last* view of that document, which is the
        // whole reason to move it. A rope some other window is also showing is
        // not at risk from this window going, and moving a second view of it
        // next door would leave the same file open twice there for nothing.
        // Bounded by this window's tabs, and the check by the views of one
        // document.
        // Every view this window is about to drop, popups included: a popup
        // onto the same file is one of *this* window's views, and counting it
        // as somebody else's would leave the work behind.
        let leaving: Vec<TabId> = self
            .win_by(id)
            .into_iter()
            .flat_map(|win| {
                win.tabs
                    .iter()
                    .map(|tab| tab.id)
                    .chain(win.popups.iter().map(|popup| popup.id))
            })
            .collect();
        let lost: HashSet<DocId> =
            self.left_alone(&leaving).into_iter().filter(|doc| self.docs.get(*doc).is_some_and(|d| d.is_dirty())).collect();
        let tabs = self.win_by(id).into_iter().flat_map(|win| win.tabs.iter());
        let shown: Vec<(TabId, DocId)> = tabs.filter_map(|tab| Some((tab.id, self.views.get(&tab.id)?.doc))).collect();
        let in_tabs: HashSet<DocId> = shown.iter().map(|(_, doc)| *doc).collect();
        let rescue: Vec<TabId> = shown
            .into_iter()
            .filter(|(_, doc)| match self.docs.get(*doc).and_then(|d| d.linked.as_deref()) {
                // A tab of results carries the files no tab here shows.
                Some(linked) => linked.views.keys().any(|doc| lost.contains(doc) && !in_tabs.contains(doc)),
                None => lost.contains(doc),
            })
            .map(|(tab, _)| tab)
            .collect();
        for tab in rescue {
            self.move_view_to_window(tab, to, w);
        }
        // Moving the last tab out closes the window by itself, which is this
        // function, one level down: it has already done everything below.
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
        // here. Tabs only: a popup is a view too, and a look taken through one
        // is not where you were in the file.
        let remember: Vec<(PathBuf, session::ViewSession)> = self.windows[index]
            .tabs
            .iter()
            .filter_map(|tab| {
                let view = self.views.get(&tab.id)?;
                let doc = self.docs.get(view.doc)?;
                (!doc.is_composed())
                    .then(|| doc.path.clone())
                    .flatten()
                    .map(|path| (path, view.session(&doc.text)))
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
        // A server's question up in this window is still owed an answer: it
        // goes back to the front of the queue, for a window that stays.
        let standing = self.windows[index].dialog.take();
        let owed = standing.as_ref().and_then(|dialog| {
            let asked = dialog.server_question()?;
            let choices = dialog
                .buttons
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != dialog.cancel)
                .map(|(_, b)| b.caption.clone())
                .collect();
            Some((asked.clone(), dialog.message.clone(), choices))
        });
        if let Some(owed) = owed {
            self.server_questions.push_front(owed);
        }
        self.end_completions(|win| win.id == id, w);
        self.windows.remove(index);
        self.focus_order.retain(|other| *other != id);
        // The one asymmetry between windows, and it is the platform's, not
        // ours: egui's root viewport is the window winit made at startup. It
        // cannot be hidden — the Wayland backend says so in as many words —
        // and closing it ends the process, so when it is the window that has
        // just gone, another one has to be drawn in it. The frame loop sends
        // it that window's size and title on the frame it takes over.
        if self.root == id {
            self.root = to;
            // And it is that window's shape, not the one the root window
            // happens to be wearing: the survivor is about to be drawn in a
            // frame the user sized for the window that has gone. The frame
            // loop is the only place that can say so to the window manager,
            // and it is the shape read back from the window it is living in
            // this very frame — the one the user made it.
            self.should_place = self.win_by(to).map(|win| Placing {
                window: to,
                geometry: win.geometry,
                asked: false,
                until: std::time::Instant::now() + std::time::Duration::from_secs(2),
            });
        }
        self.window = match closing == id {
            true => to,
            false => closing,
        };
        // The folders this window was working in may be nobody's now: the files
        // that had one of them for a project are in another, and a server
        // rooted there is indexing a folder for nothing.
        self.resync_lsp_roots(w);
        self.ask_server_questions();
        // A file was open in this window and nowhere else: nobody watches its
        // folder for it any more.
        self.doc_watches_due = true;
        // And the folders its sidebar was showing are nobody's either. The
        // watch set is the union of every window's, so a window that has gone
        // leaves its folders in it — watched, and letting everything written in
        // them through — until something else happens to redeclare the set.
        self.sync_tree_watches(w);
    }

    /// Which window egui's root viewport is drawing. See `close_window` for
    /// why one window is special and nothing else about it is.
    pub fn root_window(&self) -> WindowId {
        self.root
    }
}

impl AppState {
    pub(super) fn answer_dialog(&mut self, index: usize, w: &Workers) {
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

    pub(super) fn select_tab(&mut self, index: usize, w: &Workers) {
                if index < self.win().tabs.len() {
                    // A popup hangs off a view in the tab being left; it would
                    // still hold the keyboard while being nowhere on screen.
                    if self.win().active_tab != Some(index) {
                        self.close_popups_from(0, w);
                    }
                    self.win_mut().active_tab = Some(index);
                    self.win_mut().chosen.clear();
                }
    }

    pub(super) fn close_other_tabs(&mut self, keep: &[TabId], force: bool, w: &Workers) {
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
                let front = self.win().active_tab_id().filter(|front| keep.contains(front)).or(keep.first().copied());
                let groups = self.win().groups_of(keep);
                for index in (0..self.win().tabs.len()).rev() {
                    let Tab { id, is_pinned, group, .. } = self.win().tabs[index];
                    // Those of another strip are not beside it.
                    if is_pinned || keep.contains(&id) || !groups.contains(&group) {
                        continue;
                    }
                    if !force && self.would_lose_work(id) {
                        continue;
                    }
                    self.close_tab(index, w);
                }
                self.win_mut().active_tab = front.and_then(|id| self.win().tabs.iter().position(|t| t.id == id));
    }

    pub(super) fn close_all_tabs(&mut self, w: &Workers) {
        let tabs = self.win().tabs.iter().filter(|tab| !tab.is_pinned).map(|tab| tab.id).collect();
        self.close_tabs(tabs, w);
    }

    pub(super) fn close_tabs(&mut self, views: Vec<TabId>, w: &Workers) {
                let mut at_risk: Vec<String> =
                    self.work_lost(&views).into_iter().filter_map(|doc| self.docs.get(doc)).map(|doc| doc.title()).collect();
                at_risk.sort();
                if at_risk.is_empty() {
                    self.apply(Action::CloseTabsNow { tabs: views, save: false }, w);
                    return;
                }
                let mut question = dialog::Dialog::confirm(
                    "Unsaved changes",
                    "Save the changes to these before closing them?",
                    dialog::Button::new("Save", Action::CloseTabsNow { tabs: views.clone(), save: true }),
                )
                .about(at_risk);
                question.buttons.insert(1, dialog::Button::new("Don't Save", Action::CloseTabsNow { tabs: views, save: false }));
                question.default = 0;
                question.cancel = 2;
                self.ask(question);
    }

    pub(super) fn close_tabs_now(&mut self, views: Vec<TabId>, save: bool, w: &Workers) {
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

    pub(super) fn clone_tab(&mut self, index: usize) {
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

    pub(super) fn drop_tab(&mut self, index: usize) {
                let tabs = self.win().chosen_with(index);
                if tabs.is_empty() || !self.tab_can_leave() {
                    return;
                }
                self.pending_drop = Some(PendingDrop {
                    what: Dropped::Tabs(tabs),
                    from: self.win().id,
                    at: std::time::Instant::now(),
                    at_top: self.carried_to_top(),
                });
    }

    pub(super) fn drop_paths(&mut self, paths: Vec<PathBuf>) {
                if paths.is_empty() {
                    return;
                }
                self.pending_drop = Some(PendingDrop {
                    what: Dropped::Paths(paths),
                    from: self.win().id,
                    at: std::time::Instant::now(),
                    at_top: self.carried_to_top(),
                });
    }

    pub(super) fn take_dropped(&mut self, to: crate::state::window::WindowId, w: &Workers) {
                let Some(drop) = self.pending_drop.take() else { return };
                // Back over the window it came from: it never left.
                if drop.from == to {
                    return;
                }
                match drop.what {
                    Dropped::Tabs(tabs) => {
                        for tab in &tabs {
                            self.move_view_to_window(*tab, to, w);
                        }
                        self.choose_moved(&tabs);
                    }
                    Dropped::Paths(paths) => self.take_paths(paths, to, w),
                }
    }

    /// A pointer pushed against the top edge stops on its first row.
    fn carried_to_top(&self) -> bool {
        self.carrying.and_then(|carried| carried.at).is_some_and(|at| at.y <= 1.0)
    }

    #[cfg(any(windows, test))]
    pub(super) fn tear_off(&mut self, from: WindowId, index: usize, corner: egui::Pos2, w: &Workers) {
        let Some(win) = self.win_by(from) else { return };
        let tabs = win.chosen_with(index);
        // All of them would leave an empty window behind.
        if tabs.is_empty() || tabs.len() >= win.tabs.len() {
            return;
        }
        let like = win.geometry;
        self.carrying = None;
        self.tabs_to_new_window(&tabs, w);
        // Its tab under the pointer, as the one in the air was.
        let beside = match self.sidebar_visible() && self.settings().sidebar_side == super::action::Side::Left {
            true => self.sidebar_width(),
            false => 0.0,
        };
        let zoom = self.zoom();
        let shape = crate::user::session::Geometry { x: (corner.x - beside) * zoom, y: corner.y * zoom, maximized: false, desktop: None, ..like };
        let win = self.win_mut();
        win.placed = Some(shape);
        win.geometry = shape;
        self.should_carry = Some(self.window);
    }

    pub(super) fn drop_gave_up(&mut self, at_top: bool, w: &Workers) {
                let Some(drop) = self.pending_drop.take() else { return };
                let like = self.win_by(drop.from).map(|win| win.geometry).unwrap_or_default();
                match drop.what {
                    Dropped::Tabs(tabs) => {
                        let Some((window, _)) = tabs.first().and_then(|first| self.locate_view(*first)) else {
                            return;
                        };
                        // A window whose only tab was dropped on the desktop
                        // would be an empty shell and a new window saying the
                        // same thing.
                        if self.win_by(window).map(|w| w.tabs.len()).unwrap_or(0) <= tabs.len() {
                            return;
                        }
                        self.tabs_to_new_window(&tabs, w);
                    }
                    // Rows dropped where no window is: a window is what they
                    // were dropped *into*, so one is opened for them. The same
                    // answer a tab gets, and the same one the desktop gives when
                    // a folder is dropped on a program that is not running —
                    // and the same one rows let go of over the window they came
                    // from get, which is why it is one arm and not two.
                    Dropped::Paths(paths) => self.apply(Action::PathsToNewWindow(paths), w),
                }
                // The size of the window it came from — what that one un-maximizes
                // to, if it is maximized: only the top edge opens one that is.
                let shape = crate::user::session::Geometry { maximized: at_top || drop.at_top, desktop: None, ..like };
                let win = self.win_mut();
                win.placed = Some(shape);
                win.geometry = shape;
                win.dropped = true;
    }

    pub(super) fn focus_window(&mut self, id: crate::state::window::WindowId) {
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

    pub(super) fn open_in_new_window(&mut self, path: Option<PathBuf>, w: &Workers) {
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
                    .and_then(|p| self.doc_by_path(p))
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

    pub(super) fn dismiss_shelf(&mut self, view: TabId) {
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
}
