//! The sidebar: the folders in it, moving about them, and what is done to files there.

use super::*;

impl AppState {
    pub(super) fn remember_folder(&mut self, folder: PathBuf, w: &Workers) {
                // Already in the list is the common case — every folder opened
                // twice — and `remember` writes nothing then. Off the UI thread
                // either way, because it reads and may write a file.
                let tx = w.actions.clone();
                std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Remembering the folder").passing().start(&tx);
                    let told = crate::user::folders::remember(folder, |folders| {
                        let _ = tx.send(Action::FolderRemembered(folders));
                    });
                    if let Err(why) = told {
                        task.failed(why);
                    }
                });
    }

    /// The list of folders is this now. One taken off it leaves the sidebar of
    /// every window; one that was never on it is about to be, and stays.
    pub(super) fn folders_changed(&mut self, folders: Vec<PathBuf>, w: &Workers) {
        let was = std::mem::replace(&mut self.folders, folders);
        let here = self.window;
        for folder in was {
            if self.folders.contains(&folder) {
                continue;
            }
            let showing: Vec<WindowId> = self.windows.iter().filter(|win| win.tree.is_root(&folder)).map(|win| win.id).collect();
            for window in showing {
                self.window = window;
                self.remove_tree_root(folder.clone(), w);
            }
        }
        self.window = here;
    }

    pub(super) fn add_folder_dialog(&mut self, w: &Workers) {
                // Adds a root beside the ones already there: this is the
                // "and this one too" door, so what is already in the sidebar
                // stays where it is.
                let tx = w.actions.clone();
                let start = self.cwd();
                ask_the_desktop(&w.actions, move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.pick_folder() {
                        let _ = tx.send(Action::AddTreeRoot(path));
                    }
                });
    }

    pub(super) fn on_add_tree_root(&mut self, path: PathBuf, w: &Workers) {
        self.find_tree_root(path, None, w);
    }

    /// Show the folder a path is, or with `reveal` the folder that file is in,
    /// once a thread that may ask the disk has its real name.
    fn find_tree_root(&mut self, path: PathBuf, reveal: Option<PathBuf>, w: &Workers) {
        let (tx, window) = (w.actions.clone(), Some(self.window));
        std::thread::spawn(move || { let _task = crate::state::progress::Work::new(format!("Looking for {}", path.display())).passing().start(&tx);
            let reveal = reveal.map(|file| crate::disk::real(&file).unwrap_or(file));
            let folder = reveal.as_deref().and_then(Path::parent).map_or(path, Path::to_path_buf);
            let path = crate::disk::real(&folder).unwrap_or(folder);
            let _ = tx.send(Action::ShowTreeRoot { path, window, reveal });
        });
    }

    pub(super) fn on_show_tree_root(&mut self, path: PathBuf, window: Option<WindowId>, reveal: Option<PathBuf>, w: &Workers) {
        let here = self.window;
        let shown = self.show_tree_root_in(window.unwrap_or(here), path, w);
        if let Some(file) = reveal.filter(|_| shown) {
            self.locate_in_tree(file, w);
        }
        self.window = here;
    }

    /// Into a window that has a sidebar to show it in: the settings window has
    /// none, and the user folder is reachable from the page in it. `false` when
    /// the window has gone.
    pub(super) fn show_tree_root_in(&mut self, window: WindowId, path: PathBuf, w: &Workers) -> bool {
        let Some(settings) = self.win_by(window).map(|win| win.settings.is_some()) else { return false };
        self.window = window;
        if settings
            && let Some(to) = self.work_window()
        {
            self.window = to;
            self.should_raise = Some(to);
            self.show_sidebar();
        }
        self.show_tree_root(path, true, true, w);
        true
    }

    pub(super) fn remove_tree_root(&mut self, path: PathBuf, w: &Workers) {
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

    pub(super) fn file_clipboard(&mut self, op: ClipOp, paths: Vec<PathBuf>, w: &Workers) {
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

    pub(super) fn ask_for_folder(&mut self, then: Box<Action>, w: &Workers) {
                let tx = w.actions.clone();
                let start = self.cwd();
                ask_the_desktop(&w.actions, move || {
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

    pub(super) fn open_folder_dialog(&mut self, w: &Workers) {
                let tx = w.actions.clone();
                let start = self.cwd();
                ask_the_desktop(&w.actions, move || {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.pick_folder() {
                        let _ = tx.send(Action::OpenFolder(path));
                    }
                });
    }

    pub(super) fn open_folder(&mut self, root: PathBuf, w: &Workers) {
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

    /// Watches follow what is on screen: one per visible directory,
    /// dropped again on collapse. Nothing here walks the tree.
    pub(super) fn toggle_dir(&mut self, root: Option<PathBuf>, path: PathBuf, w: &Workers) {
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
                    self.opened_dirs(&[path], w);
                    return;
                }
                self.sync_tree_watches(w);
    }

    /// The keyboard's three gestures, which are the pointer's three
    /// gestures: the cursor moves and then clicks where it landed, with
    /// shift making it a shift-click. So `select` stays the one place a
    /// selection changes, and a run picked with the keyboard is the same
    /// run the mouse would have picked.
    pub(super) fn tree_move(&mut self, back: bool, extend: bool) {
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

    pub(super) fn tree_expand(&mut self, w: &Workers) {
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

    pub(super) fn tree_collapse(&mut self, w: &Workers) {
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

    pub(super) fn tree_seek(&mut self, prefix: String, restart: bool) {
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

    pub(super) fn tree_select_all(&mut self) {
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

    pub(super) fn reveal_in_tree(&mut self, path: PathBuf, w: &Workers) {
                self.show_sidebar();
                // Nothing in the sidebar contains it, by this name: rather than
                // fail to locate what the user asked for, its folder becomes a
                // root of its own. One added row, no walk.
                if !self.tree().covered(&path)
                    && let Some(dir) = path.parent().map(Path::to_path_buf)
                {
                    self.find_tree_root(dir, Some(path), w);
                    return;
                }
                self.locate_in_tree(path, w);
    }

    /// Open the folders above a row the sidebar has, and go to it.
    fn locate_in_tree(&mut self, path: PathBuf, w: &Workers) {
                // Expand every ancestor that is inside a root we already show,
                // which is a walk *up* a single path — never a walk down a tree.
                let mut opened = Vec::new();
                for dir in self.tree_mut().ancestors_within_roots(&path) {
                    let Some(place) = self.tree().place(&dir) else {
                        continue;
                    };
                    if self.tree_mut().expand(&place) {
                        opened.push(dir);
                    }
                }
                self.opened_dirs(&opened, w);
                // Blinked, not selected: the user asked where a file is, not to
                // throw away the rows they had picked. The row does not exist
                // until the listings arrive, so this is a standing request the
                // panel fills when it can — it centres the row and blinks it,
                // which is what says *which* row the list moved to.
                self.tree_mut()
                    .ask_for(crate::state::filetree::Ask::Locate, path);
    }

    pub(super) fn rename_path(&mut self, path: PathBuf, w: &Workers) {
                let tx = w.actions.clone();
                let dir = path.parent().map(|p| p.to_path_buf());
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ask_the_desktop(&w.actions, move || {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(format!("Rename {name}"))
                        .set_file_name(&name);
                    if let Some(dir) = dir {
                        dialog = dialog.set_directory(dir);
                    }
                    // Not the name itself made real: it may differ from the one
                    // there is only in its capitals.
                    if let Some(to) = dialog.save_file().map(|to| crate::disk::real_folder(&to))
                        && to != path {
                            let _ = tx.send(Action::MovePath { from: path, to });
                        }
                });
    }

    pub(super) fn duplicate_path(&mut self, path: PathBuf, w: &Workers) {
                let tx = w.actions.clone();
                let dir = path.parent().map(|p| p.to_path_buf());
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // Copies want a name of their own, so this asks for one the
                // same way a rename does — off the UI thread.
                ask_the_desktop(&w.actions, move || {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(format!("Duplicate {name}"))
                        .set_file_name(suggest_copy_name(&name));
                    if let Some(dir) = dir {
                        dialog = dialog.set_directory(dir);
                    }
                    // Not the name itself made real: it may differ from the one
                    // there is only in its capitals.
                    if let Some(to) = dialog.save_file().map(|to| crate::disk::real_folder(&to))
                        && to != path {
                            let _ = tx.send(Action::CopyPathTo { from: path, to });
                        }
                });
    }

    pub(super) fn delete_paths(&mut self, paths: Vec<PathBuf>) {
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

    pub(super) fn trash_unavailable(&mut self, paths: Vec<PathBuf>, reason: String) {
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

    pub(super) fn paste_paths(&mut self, cut: bool, items: Vec<(PathBuf, PathBuf)>, conflicts: Vec<Landing>, w: &Workers) {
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
                match cut {
                    true => self.move_files(items, w),
                    false => items.into_iter().for_each(|(from, to)| w.fs.copy(from, to)),
                }
                if !conflicts.is_empty() {
                    self.ask_paste_conflict(cut, conflicts);
                }
    }

    pub(super) fn refresh_tree(&mut self, w: &Workers) {
                // Re-arm the watches first: a directory that was deleted and
                // recreated keeps its path and its row, and loses its watch
                // with the inode the old one pointed at.
                self.sync_tree_watches(w);
                self.doc_watches_due = true;
                w.fs.rewatch();
                self.list_shown(|_| true, w);
    }
}
